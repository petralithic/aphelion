//! The game's sound starts and stops (patch-lift #12) for the DualSense: its speaker carries the
//! player's own weapons and a few rewards, its actuators the hits and landings, its triggers
//! follow the weapon. Diagnostics:
//! APH_SND_TRACE, APH_DS_NAMES, APH_FRAMELOG_ON_SOUND.
//!
//! Tags: 0 func_00577ED8 (play a sound spec), 1 func_0057AEC0 (the backend virtual it ends in),
//! 2 a sound instance's start (r3 the instance: +0xC its name in the level's sound table),
//! 3 SCREAM's start (func_00979CF0: r3 bank, r4 sound) inside an instance's start.
//!
//! A routed sound is played by the controller's own player (ds_player.c) from the bank's grain
//! script at one steady level per kind, and ends when the game stops its instance.

use perihelion_runtime::libs::input::pad;
use std::cell::{Cell, RefCell};
use std::ffi::{CString, c_char, c_int};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::misc::qpc_us;
use super::{env_is1, log, low32, mem, profile, switch};
use crate::ppu_native::Ctx;

unsafe extern "C" {
    fn ds_player_enabled() -> c_int;
    fn ds_player_scream(
        bank: u32,
        sound: u32,
        spk: f32,
        felt: f32,
        owner: u32,
        name: *const c_char,
    );
    fn ds_player_stop(owner: u32);
    fn ds_player_bind(owner: u32, handle: u32, globals: u32);
    fn aph_ds_stream_expect(owner: u32, level: f32, name: *const c_char);
    fn cellGcm_flip_request_count() -> u32;
}

/// `name` matches the comma list `list`: a token is a substring, or with `^` a prefix.
pub fn ds_match(name: &str, list: &str) -> bool {
    list.split(',').any(|t| {
        !t.is_empty()
            && t.len() < 64
            && t.strip_prefix('^')
                .map_or_else(|| name.contains(t), |p| name.starts_with(p))
    })
}

/// A list from the environment, or the default.
fn list(cell: &'static OnceLock<String>, var: &str, default: &str) -> &'static str {
    cell.get_or_init(|| std::env::var(var).unwrap_or_else(|_| default.to_string()))
}

const ROUTE: &str = "^wep_,^mag_net_,^sub_new_,^proj_pistol_,^proj_ryno_,^proj_rift_,^proj_dynamo_,\
^proj_buzz_blade_,^proj_xbox_,zoni,^veh_aphelion_fire,^veh_aphelion_missilefire,\
^veh_aphelion_kinetic,^veh_aphelion_swarm,^veh_aphelion_plasma,helpdesk,\
^disconapoli_,^restlessdancer_,^teknokrat_,^chainfree_,^checkeredflag_,^copkiller_,^girlrules_,^metalfuture_,\
^ui_upgrade_";

/// Enemies' weapons with wep_ names, the wrench and Clank's staff, loops that only hum, a
/// deployed minion's cries, idle loops; the Hydrodisplacer's held tank and Nefarious Station's
/// Zoni force field (constant churning loops).
const SKIP: &str = "wep_turret_,wep_krell,wep_pirateturret_,wep_vis_,wep_nef_,wep_thrown_,mrzurkon_hover,\
handloop,activeloop,lavaloop,beeploop,motorloop,windloop,alarm_clock,\
wep_wrench_,wep_clank_,damage,death,idle,flyby,ricochet,debris,\
proximity_beep,proximitylatch,zoom_amb,_amb_,tracking,connector,\
supsoakalive,force_field";

const HAPTIC_ROUTE: &str = "^wep_,^mag_net_,^sub_new_,^proj_,^veh_aphelion_fire,^veh_aphelion_missile,^veh_aphelion_kinetic,\
^veh_aphelion_swarm,^veh_aphelion_plasma,explo,impact,_hit,hit_,land,crash,smash,break";

/// Never characters' or enemy projectiles' sounds (cha_*, hca_*).
const HAPTIC_SKIP: &str = "wep_turret_,wep_krell,wep_pirateturret_,wep_vis_,wep_nef_,wep_thrown_,mrzurkon_hover,\
loop,idle,flyby,ricochet,equip,emptied,wep_gen_,wep_wrench_whoosh,_vox,vocal,ui_,^cha_,^hca_,\
zoom_amb,_amb_,tracking,connector,proximity_beep,proximitylatch,supsoakalive";

/// The speaker carries it (APH_DS_ROUTE / APH_DS_SKIP).
fn speaker(name: &str) -> bool {
    static R: OnceLock<String> = OnceLock::new();
    static S: OnceLock<String> = OnceLock::new();
    ds_match(name, list(&R, "APH_DS_ROUTE", ROUTE))
        && !ds_match(name, list(&S, "APH_DS_SKIP", SKIP))
}

/// The actuators carry it (APH_DS_HAPTIC_ROUTE / APH_DS_HAPTIC_SKIP).
fn haptic(name: &str) -> bool {
    static R: OnceLock<String> = OnceLock::new();
    static S: OnceLock<String> = OnceLock::new();
    ds_match(name, list(&R, "APH_DS_HAPTIC_ROUTE", HAPTIC_ROUTE))
        && !ds_match(name, list(&S, "APH_DS_HAPTIC_SKIP", HAPTIC_SKIP))
}

/// The speaker level of a routed sound, one ceiling per kind (ds_player.c holds each sample to a
/// fixed loudness first): Mr. Zurkon above the guns, the RYNO's rockets under its music, small
/// mechanical sounds low, rewards just above a shot, hits and blasts, the Groovitron's music,
/// and a gun's shot. Before APH_DS_LEVEL_SCALE.
pub fn level(name: &str) -> f32 {
    const T: [(&str, f32); 19] = [
        ("zurk", 0.70),
        ("ryno", 0.30),
        ("beep", 0.15),
        ("latch", 0.15),
        ("equip", 0.15),
        ("_arm", 0.15),
        ("click", 0.15),
        ("reload", 0.15),
        ("emptied", 0.15),
        ("^wep_gen_", 0.15),
        ("helpdesk", 0.25),
        ("zoni", 0.60),
        ("^ui_upgrade_", 0.60),
        ("explo", 0.45),
        ("impact", 0.45),
        ("blast", 0.45),
        ("shockwave", 0.45),
        ("_hit", 0.45),
        ("inf_ab_loop", 0.40),
    ];
    T.iter()
        .find(|(k, _)| ds_match(name, k))
        .map_or(0.55, |t| t.1)
}

fn level_scale() -> f32 {
    static S: OnceLock<f32> = OnceLock::new();
    *S.get_or_init(|| std::env::var("APH_DS_LEVEL_SCALE").map_or(1.0, |v| atof(&v)))
}

/// C's atof: the longest leading float, 0 when none.
#[allow(clippy::cast_possible_truncation)]
fn atof(s: &str) -> f32 {
    let s = s.trim_start();
    (1..=s.len())
        .rev()
        .filter(|&n| s.is_char_boundary(n))
        .find_map(|n| s[..n].parse::<f64>().ok())
        .unwrap_or(0.0) as f32
}

/// The routed sound being started on this thread.
#[derive(Default)]
struct Start {
    inst: u32,
    speaker: bool,
    haptic: bool,
    level: f32,
    name: CString,
}

thread_local! {
    static START: RefCell<Option<Start>> = const { RefCell::new(None) };
    static IN_START: Cell<bool> = const { Cell::new(false) };
}

/// SCREAM's globals (the word at r2 - 0x48D8), read at the first start.
static SND_GLOBALS: AtomicU32 = AtomicU32::new(0);

/// The start returned: the instance holds its SCREAM handle at +0x14 (0 when it didn't start).
#[unsafe(no_mangle)]
pub extern "C" fn acit_snd_start_end() {
    let s = START.take();
    IN_START.set(false);
    let g = SND_GLOBALS.load(Ordering::Relaxed);
    if let Some(s) = s
        && s.inst != 0
        && g != 0
    {
        // SAFETY: a runtime call.
        unsafe { ds_player_bind(s.inst, mem::r32(s.inst + 0x14), g) };
    }
}

/// A sound instance stopped (func_006DE478 sets its stopping flag, func_006DDC58 stops it at
/// once; r3 the instance): the controller's copy ends with it.
///
/// # Safety
/// `ctx` is the calling thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_snd_stop_hook(ctx: *mut Ctx, _tag: c_int) {
    // SAFETY: as the caller promises.
    let inst = low32(unsafe { (*ctx).gpr[3] });
    // SAFETY: a runtime call.
    unsafe { ds_player_stop(inst) };
}

/// A shot counts while fire is held or within 250 ms of a press.
fn dsw_sound(name: &str) {
    let (fp, held) = pad::fire();
    let now = qpc_us() / 1000;
    let mine = held || (fp != 0 && now - fp < 250);
    let c = CString::new(name).unwrap_or_default();
    // SAFETY: a C string for the call.
    unsafe {
        crate::ds_weapons::acit_dsw_event(
            c.as_ptr(),
            mem::r32(profile::addrs().weapon_id),
            i32::from(mine),
        )
    };
}

// ---- once-per-key logs ----------------------------------------------------------------------

/// Keys seen so far, at most `cap`; true the first time. Keys past the cap aren't kept, so they
/// say nothing rather than the same thing every time.
fn first(set: &Mutex<Vec<u32>>, key: u32, cap: usize) -> bool {
    let mut s = set.lock().unwrap_or_else(PoisonError::into_inner);
    if s.contains(&key) || s.len() >= cap {
        return false;
    }
    s.push(key);
    true
}

/// The (weapon, name) key the C used.
fn weapon_key(wid: u32, name: &str) -> u32 {
    name.bytes().fold(wid.wrapping_mul(2_654_435_761), |h, b| {
        h.wrapping_mul(31).wrapping_add(u32::from(b))
    })
}

/// FNV-1a.
fn fnv(name: &str) -> u32 {
    name.bytes().fold(2_166_136_261, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16_777_619)
    })
}

/// The sound instance's name (+0xC: its entry in the level's sound table).
fn inst_name(inst: u32) -> String {
    let desc = mem::r32(inst + 0xC);
    if desc != 0 && desc < 0x4000_0000 {
        mem::cstr(desc, 63)
    } else {
        String::new()
    }
}

/// # Safety
/// `ctx` is the calling thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_snd_play_hook(ctx: *mut Ctx, tag: c_int) {
    // SAFETY: as the caller promises.
    let ctx = unsafe { &*ctx };
    // SAFETY: runtime queries and cellPad's atomic.
    let ds_on = unsafe { ds_player_enabled() } != 0;
    let ds_pad = pad::ds_pad();
    let inst = low32(ctx.gpr[3]);
    if tag == 2 {
        // Triggers only, or any pad's weapon rumble: just the weapon events.
        // SAFETY: a runtime query.
        if !ds_on && (ds_pad || perihelion_runtime::pad::snapshot(0).is_some()) {
            dsw_sound(&inst_name(inst));
        }
        framelog_on_sound(inst);
        if ds_on {
            route_start(ctx, inst, ds_pad);
        }
    }
    if tag == 3 && ds_on && IN_START.get() {
        START.with_borrow(|s| {
            if let Some(s) = s.as_ref().filter(|s| s.speaker || s.haptic) {
                // SAFETY: a runtime call with a C string.
                unsafe {
                    ds_player_scream(
                        low32(ctx.gpr[3]),
                        low32(ctx.gpr[4]),
                        if s.speaker { s.level } else { 0.0 },
                        if s.haptic { 0.5 } else { 0.0 },
                        s.inst,
                        s.name.as_ptr(),
                    );
                }
            }
        });
    }
    static TRACE: OnceLock<bool> = OnceLock::new();
    if switch(&TRACE, || env_is1("APH_SND_TRACE")) {
        trace(ctx, tag);
    }
}

/// APH_FRAMELOG_ON_SOUND=<substring> (test hook): a sound with that in its name arms the draw
/// engine's frame log (RSX_ENG_FRAMELOG_GATE).
fn framelog_on_sound(inst: u32) {
    static CFG: OnceLock<Option<(String, std::path::PathBuf)>> = OnceLock::new();
    let Some((fs, gate)) = CFG.get_or_init(|| {
        Some((
            std::env::var("APH_FRAMELOG_ON_SOUND").ok()?,
            std::env::var_os("RSX_ENG_FRAMELOG_GATE")?.into(),
        ))
    }) else {
        return;
    };
    let nm = inst_name(inst);
    if nm.contains(fs.as_str()) {
        let _ = std::fs::File::create(gate);
        log!("[framelog] armed by sound {nm}");
    }
}

/// An instance start with the controller's player on: classify by name.
fn route_start(ctx: &Ctx, inst: u32, ds_pad: bool) {
    let name = inst_name(inst);
    IN_START.set(true);
    if SND_GLOBALS.load(Ordering::Relaxed) == 0 {
        SND_GLOBALS.store(
            mem::r32(low32(ctx.gpr[2]).wrapping_sub(0x48D8)),
            Ordering::Relaxed,
        );
    }
    let (spk, hap) = if name.is_empty() {
        (false, false)
    } else {
        (speaker(&name), haptic(&name))
    };
    let lvl = if spk {
        level(&name) * level_scale()
    } else {
        1.0
    };
    let short: String = name.chars().take(47).collect();
    START.set(Some(Start {
        inst,
        speaker: spk,
        haptic: hap,
        level: lvl,
        name: CString::new(short).unwrap_or_default(),
    }));
    let wid = mem::r32(profile::addrs().weapon_id);
    // What each gun plays: every sound (but ambience, UI and characters) that starts within
    // 60 ms of a fire press, once per (equipped weapon, name): a gun whose shots never reach the
    // controller shows up as "stays on the TV".
    let f = pad::fire().0;
    let now = qpc_us() / 1000;
    if f != 0
        && now - f < 60
        && !name.is_empty()
        && !name.starts_with("amb_")
        && !name.starts_with("ui_")
        && !name.starts_with("cha_")
    {
        static SAID: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let key = weapon_key(wid, &name);
        if first(&SAID, key, 256) {
            log!(
                "[ds-gun] weapon {wid}: {name} {} ms after fire -> {}",
                now - f,
                if spk { "controller" } else { "stays on the TV" }
            );
        }
    }
    if ds_pad {
        dsw_sound(&name);
    }
    if spk
        && (name.len() > 7 && name.ends_with("_stream")
            || name.len() > 11 && name.ends_with("inf_ab_loop"))
    {
        // A streamed sound (or the Groovitron's tracks): its stream's data is read next.
        let c = CString::new(name.as_str()).unwrap_or_default();
        // SAFETY: a runtime call with a C string.
        unsafe { aph_ds_stream_expect(inst, lvl, c.as_ptr()) };
    }
    static NAMES: OnceLock<bool> = OnceLock::new();
    if switch(&NAMES, || env_is1("APH_DS_NAMES")) {
        // Every distinct sound once (choosing routes).
        static SEEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        if first(&SEEN, fnv(&name), 4096) {
            log!("[ds-name] {name}{}", if spk { "  (routed)" } else { "" });
        }
    }
    if name.starts_with("wep_") || name.starts_with("mag_net_") || name.starts_with("sub_new_") {
        // Which weapon makes which sounds.
        static SAID: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        if first(&SAID, weapon_key(wid, &name), 512) {
            log!("[ds-weapon] equipped {wid}: {name}");
        }
    }
    if spk {
        static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let k: String = name.chars().take(39).collect();
        let mut s = SAID.lock().unwrap_or_else(PoisonError::into_inner);
        if !s.contains(&k) && s.len() < 256 {
            log!("[ds-route] {name} -> controller speaker");
            s.push(k);
        }
    }
}

/// The guest call chain: PPC64 ELF back chain at 0(r1), the caller's LR at 16(frame).
fn chain(ctx: &Ctx, n: usize) -> Vec<u32> {
    let mut out = vec![0; n];
    let mut fp = low32(ctx.gpr[1]);
    for o in &mut out {
        if fp == 0 || fp >= 0xF000_0000 {
            break;
        }
        let next = mem::r32(fp + 4); // low word of the 64-bit slot
        if next == 0 || next <= fp || next - fp > 0x10_0000 {
            break;
        }
        *o = mem::r32(next + 16 + 4);
        fp = next;
    }
    out
}

/// APH_SND_TRACE=1: each new (tag, r4, caller chain) the first time it plays, with the flip
/// count, and the busiest every 5 s; for instance starts, the instance and its spec once per
/// (index, spec).
fn trace(ctx: &Ctx, tag: c_int) {
    // SAFETY: a runtime query.
    let flip = unsafe { cellGcm_flip_request_count() };
    if tag == 2 {
        let inst = low32(ctx.gpr[3]);
        let spec = mem::r32(inst + 0x8);
        #[allow(clippy::cast_possible_truncation)]
        let idx = i32::from((mem::r32(inst + 0x4) & 0xFFFF) as u16 as i16);
        static SEEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        if !first(&SEEN, (spec << 12) ^ (idx.cast_unsigned() & 0xFFF), 2048) {
            return;
        }
        let c = chain(ctx, 6);
        let mut line = format!(
            "[snd-inst] flip {flip} idx={idx} inst={inst:08X} spec={spec:08X} chain {:06X}<{:06X}<{:06X}<{:06X}<{:06X}<{:06X} |",
            c[0], c[1], c[2], c[3], c[4], c[5]
        );
        for o in (0..0x60).step_by(4) {
            let _ = write!(line, " {:08X}", mem::r32(inst + o));
        }
        line.push_str(" | spec");
        for o in (0..0xA0).step_by(4) {
            let _ = write!(line, " {:08X}", mem::r32(spec + o));
        }
        log!("{line}");
        return;
    }
    struct Ent {
        key: [u32; 5],
        n: u32,
    }
    struct Tab {
        ents: Vec<Ent>,
        last: u64,
    }
    static TAB: Mutex<Tab> = Mutex::new(Tab {
        ents: Vec::new(),
        last: 0,
    });
    let mut ch = vec![low32(ctx.lr)];
    ch.extend(chain(ctx, 6));
    let a4 = low32(ctx.gpr[4]);
    let key = [tag.cast_unsigned(), a4, ch[0], ch[1], ch[2]];
    let mut t = TAB.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(e) = t.ents.iter_mut().find(|e| e.key == key) {
        e.n += 1;
    } else if t.ents.len() < 2048 {
        t.ents.push(Ent { key, n: 1 });
        log!(
            "[snd-new] flip {flip} t{tag} r3={:08X} r4={a4:08X} r5={:08X} r6={:08X} r7={:08X} chain {:06X}<{:06X}<{:06X}<{:06X}<{:06X}<{:06X}<{:06X}",
            low32(ctx.gpr[3]),
            low32(ctx.gpr[5]),
            low32(ctx.gpr[6]),
            low32(ctx.gpr[7]),
            ch[0],
            ch[1],
            ch[2],
            ch[3],
            ch[4],
            ch[5],
            ch[6]
        );
    }
    let now = qpc_us() / 1000;
    if t.last == 0 {
        t.last = now;
    }
    if now - t.last >= 5000 {
        t.last = now;
        let mut line = format!("[snd-top] flip {flip}:");
        let mut order: Vec<usize> = (0..t.ents.len()).filter(|&i| t.ents[i].n != 0).collect();
        order.sort_by(|&a, &b| t.ents[b].n.cmp(&t.ents[a].n));
        for &i in order.iter().take(16) {
            let e = &t.ents[i];
            let _ = write!(
                line,
                " t{}/{:08X}/{:06X}<{:06X} x{}",
                e.key[0], e.key[1], e.key[2], e.key[3], e.n
            );
        }
        for e in &mut t.ents {
            e.n = 0;
        }
        log!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_set_says_nothing_twice() {
        let set = Mutex::new(Vec::new());
        assert!(first(&set, 1, 2) && first(&set, 2, 2));
        assert!(!first(&set, 1, 2) && !first(&set, 3, 2) && !first(&set, 3, 2));
    }

    #[test]
    fn lists_match_substrings_and_prefixes() {
        assert!(ds_match("wep_pistol_fire", "^wep_,zoni"));
        assert!(!ds_match("cha_wep_x", "^wep_"));
        assert!(ds_match("item_collected_zoni_cro", "^wep_,zoni"));
        assert!(!ds_match("anything", ""));
    }

    #[test]
    fn routes_follow_the_default_lists() {
        assert!(speaker("wep_constructo_pistol_fire"));
        assert!(!speaker("wep_turret_fire")); // an enemy's
        assert!(!speaker("wep_wrench_swing"));
        assert!(speaker("disconapoli_127inf_ab_loop"));
        assert!(haptic("proj_ryno_explode"));
        assert!(!haptic("cha_robot_hit"));
    }

    #[test]
    fn levels_per_kind() {
        assert!((level("mrzurkon_shot") - 0.70).abs() < 1e-6);
        assert!((level("wep_gen_equip") - 0.15).abs() < 1e-6);
        assert!((level("proj_pistol_explode_dko") - 0.45).abs() < 1e-6);
        assert!((level("wep_pistol_fire") - 0.55).abs() < 1e-6);
        assert!((atof("1.5x") - 1.5).abs() < 1e-6);
        assert!(atof("x").abs() < 1e-6);
    }
}
