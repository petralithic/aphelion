//! The cheat menu (launcher Settings > Game "Cheat menu", APH_CHEATS=1; the in-game Settings
//! menu's Cheats page). The menu only queues; the work is done on the main game thread at its
//! per-frame wait ([`tick`]), with the game's own script calls and functions:
//! - bolts: hero_add_bolts(get_hero(), n)
//! - weapons: the player record's inventory (player +0x10, 0x17 entries of 0x18: +0x0 id, +0x4
//!   experience (float), +0x8 ammo, +0x15 owned, +0x16 level from 0), through the game's own
//!   top level, config, set-experience, max-out, name and ammo-capacity functions
//! - god mode: health_set_invulnerability(get_hero(), true), again every 2 s (a respawn or a new
//!   level brings a new hero), hero_heal once
//! - teleport: set_level(LEVEL_...); a boss then gets the new level's debug go(n) once the hero
//!   has stood alive and free for 2 s (a kill while the ship still lands left Axiom with no
//!   hero, 2026-11-05). God mode is dropped for the kill, and the jump is dropped after 2 min.
//!
//! Cheats never block rewards (owner, 2026-12-18): skill points and trophies count with the menu
//! on. The Insomniac Museum is not a destination (it stays behind the 40 Zoni and Vorselon).

use std::ffi::{c_char, c_int};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use perihelion_runtime::host_cheats::{CheatApi, cmd, rsx_host_ui_set_cheats};

use super::{Saved, call, env_is1, log, low32, lua, mem, profile, push_frame, switch};
use crate::cheats;
use crate::ppu_native::Ctx;

unsafe extern "C" {
    fn sceNpTrophySetUnlockGate(gate: extern "C" fn() -> c_int);
}

/// Commands Aphelion's own cheat rows queue, past the runtime's.
mod aph {
    pub const UNLOCK_EXTRAS: i32 = 100;
    pub const ALL_WEAPONS: i32 = 101;
    pub const SET_ZONI: i32 = 102;
    pub const SET_GOLD_BOLTS: i32 = 103;
    pub const SET_HOLO_PLANS: i32 = 104;
    pub const SET_SKILL_POINTS: i32 = 105;
    pub const COLLECT_ALL: i32 = 106;
}

/// The teleport list: the menu's name, the level, and the boss checkpoint's go() (0 none).
const DESTS: [(&str, &str, i32); 25] = [
    ("Great Clock: Sector A (Clank)", "LEVEL_GREAT_CLOCK_A", 0),
    ("Zolar Forest", "LEVEL_ZOLAR_FOREST", 0),
    ("Space: sector 1", "LEVEL_SPACE_SECTOR_1", 0),
    ("Vorselon's ship", "LEVEL_GALACTON_SHIP", 0),
    ("Great Clock: Sector B (Clank)", "LEVEL_GREAT_CLOCK_B", 0),
    ("Space: sector 2", "LEVEL_SPACE_SECTOR_2", 0),
    ("Molonoth Fields", "LEVEL_MOLONOTH", 0),
    ("Axiom City", "LEVEL_AXIOM_CITY", 0),
    ("Great Clock: Sector C (Clank)", "LEVEL_GREAT_CLOCK_C", 0),
    ("Space: sector 3", "LEVEL_SPACE_SECTOR_3", 0),
    ("Krell Canyon", "LEVEL_KRELL_CANYON", 0),
    ("Agorian Battleplex", "LEVEL_AGORIAN_ARENA", 0),
    ("Tombli Outpost", "LEVEL_TOMBLI", 0),
    ("Great Clock: Sector D (Clank)", "LEVEL_GREAT_CLOCK_D", 0),
    ("Space: sector 4", "LEVEL_SPACE_SECTOR_4", 0),
    ("Valkyrie Fleet", "LEVEL_VALKYRIE_FLEET", 0),
    ("Nefarious Station", "LEVEL_NEFARIOUS_STATION", 0),
    ("Space: sector 5", "LEVEL_SPACE_SECTOR_5", 0),
    ("Gimlick Valley", "LEVEL_GIMLICK", 0),
    ("Great Clock: Sector E", "LEVEL_GREAT_CLOCK_E", 0),
    ("Boss: Great Clock B (Clank)", "LEVEL_GREAT_CLOCK_B", 16),
    ("Boss: Axiom City", "LEVEL_AXIOM_CITY", 9),
    ("Boss: Valkyrie Fleet", "LEVEL_VALKYRIE_FLEET", 16),
    ("Boss: Nefarious Station", "LEVEL_NEFARIOUS_STATION", 17),
    ("Boss: the final battle", "LEVEL_GREAT_CLOCK_E", 5),
];

/// The destinations' names as C strings for the menu.
fn dest_names() -> &'static [std::ffi::CString] {
    static N: OnceLock<Vec<std::ffi::CString>> = OnceLock::new();
    N.get_or_init(|| {
        DESTS
            .iter()
            .map(|d| std::ffi::CString::new(d.0).unwrap_or_default())
            .collect()
    })
}

const WEAPONS: u32 = 0x17;

#[derive(Clone, Default)]
struct Weapon {
    level: i32,
    top: i32,
    name: String,
}

/// What the menu reads and queues, shared between its thread and the main game thread.
struct Shared {
    weapons: Vec<Option<Weapon>>,
    ids: Vec<i32>,
    queue: Vec<(i32, i32)>,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    weapons: Vec::new(),
    ids: Vec::new(),
    queue: Vec::new(),
});
/// God mode as the row shows it (Relaxed: a display value; the queue carries the command).
static GOD: AtomicBool = AtomicBool::new(false);

fn shared() -> std::sync::MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// APH_CHEATS=1.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    switch(&ON, || env_is1("APH_CHEATS"))
}

extern "C" fn trophy_gate() -> c_int {
    0
}

/// patch-lift #20's question before a skill point is awarded: never blocked.
#[unsafe(no_mangle)]
pub extern "C" fn acit_skillpoint_blocked(_id: u32) -> c_int {
    0
}

unsafe extern "C" fn api_weapons(ids: *mut c_int, max: c_int) -> c_int {
    let s = shared();
    let n = s.ids.len().min(usize::try_from(max).unwrap_or(0));
    // SAFETY: the menu passes room for `max` ids.
    unsafe { std::ptr::copy_nonoverlapping(s.ids.as_ptr(), ids, n) };
    c_int::try_from(n).unwrap_or(0)
}

unsafe extern "C" fn api_weapon(
    id: c_int,
    name: *mut c_char,
    n: c_int,
    level: *mut c_int,
    top: *mut c_int,
) -> c_int {
    let s = shared();
    let Some(Some(w)) = usize::try_from(id).ok().and_then(|i| s.weapons.get(i)) else {
        return 0;
    };
    let cap = usize::try_from(n).unwrap_or(0);
    if cap > 0 {
        let b = w.name.as_bytes();
        let k = b.len().min(cap - 1);
        // SAFETY: the menu passes `n` bytes for the name and two ints.
        unsafe {
            std::ptr::copy_nonoverlapping(b.as_ptr().cast::<c_char>(), name, k);
            *name.add(k) = 0;
        }
    }
    // SAFETY: as above.
    unsafe {
        *level = w.level;
        *top = w.top;
    }
    1
}

unsafe extern "C" fn api_n_dests() -> c_int {
    c_int::try_from(DESTS.len()).unwrap_or(0)
}

unsafe extern "C" fn api_dest(i: c_int) -> *const c_char {
    usize::try_from(i)
        .ok()
        .and_then(|i| dest_names().get(i))
        .map_or(c"".as_ptr(), |s| s.as_ptr())
}

unsafe extern "C" fn api_command(c: c_int, arg: c_int) {
    if c == cmd::GOD {
        GOD.store(arg != 0, Ordering::Relaxed); // the row shows it at once
    }
    let mut s = shared();
    if s.queue.len() < 16 {
        s.queue.push((c, arg));
    }
}

unsafe extern "C" fn api_god() -> c_int {
    c_int::from(GOD.load(Ordering::Relaxed))
}

/// At start-up (after the HLE table).
pub fn register() {
    // SAFETY: registration before the game runs.
    unsafe { sceNpTrophySetUnlockGate(trophy_gate) };
    if !on() {
        return;
    }
    static API: CheatApi = CheatApi {
        weapons: Some(api_weapons),
        weapon: Some(api_weapon),
        n_dests: Some(api_n_dests),
        dest: Some(api_dest),
        command: Some(api_command),
        god: Some(api_god),
    };
    // SAFETY: a static table the menu keeps.
    unsafe { rsx_host_ui_set_cheats(&raw const API) };
    log!(
        "[cheats] the cheat menu is on (Settings > Cheats); skill points and trophies still count"
    );
}

/// A guest function called from the main thread at its wait: r3 and f1 in, r3 and f1 out,
/// every register put back.
fn guest(ctx: &mut Ctx, f: u32, r3: u32, f1: f64) -> (u32, f64) {
    let saved = Saved::of(ctx);
    push_frame(ctx, 0x1400);
    ctx.gpr[3] = u64::from(r3);
    ctx.fpr[1] = f1;
    call(ctx, f);
    let out = (low32(ctx.gpr[3]), ctx.fpr[1]);
    saved.restore(ctx);
    out
}

fn player() -> u32 {
    profile::addrs().player
}

/// Inventory entry `id`.
fn entry(id: u32) -> u32 {
    player() + 0x10 + id * 0x18
}

/// Owned and in its own slot.
fn owned(e: u32, id: u32) -> bool {
    mem::byte(e + 0x15) != 0 && mem::r32(e) == id
}

fn player_ptr() -> *mut u8 {
    // SAFETY: the player record is inside the arena.
    unsafe { mem::arena().add(player() as usize) }
}

/// The inventory as the menu shows it: owned weapons that have levels.
fn snapshot(ctx: &mut Ctx) {
    let a = profile::addrs();
    let mut w = vec![None; WEAPONS as usize];
    let mut ids = Vec::new();
    for id in 0..WEAPONS {
        let e = entry(id);
        if !owned(e, id) {
            continue;
        }
        let top = guest(ctx, a.f_wpn_top, e, 0.0).0;
        if top == 0 || top > 16 {
            continue;
        }
        let nm = guest(ctx, a.f_wpn_name, e, 0.0).0;
        let mut name = if nm != 0 && nm < 0x4000_0000 {
            mem::cstr(nm, 63)
        } else {
            String::new()
        };
        if name.is_empty() {
            name = format!("Weapon {id}");
        }
        w[id as usize] = Some(Weapon {
            level: i32::from(mem::byte(e + 0x16)),
            top: top.cast_signed(),
            name,
        });
        ids.push(id.cast_signed());
    }
    let mut s = shared();
    s.weapons = w;
    s.ids = ids;
}

/// Sets a weapon's experience (and so its level) the game's way, keeping its ammo within the
/// new level's capacity.
fn weapon_xp(ctx: &mut Ctx, e: u32, xp: f32) {
    let a = profile::addrs();
    guest(ctx, a.f_wpn_xp, e, f64::from(xp));
    let after = guest(ctx, a.f_wpn_ammo, e, 0.0).1;
    #[allow(clippy::cast_possible_truncation)]
    let cap = after as f32;
    if after > 0.0 && mem::rf(e + 8) > cap {
        mem::wf(e + 8, cap);
    }
}

/// The boss jump's chunk: go(`n`) once the hero has stood alive and free for 2 s.
fn boss_jump(n: i32) -> String {
    format!(
        "__rc_n = 0 __rc_p = nil __rc_t = 0 \
         function __rc_try() \
         __rc_t = __rc_t + 1 \
         if __rc_t > 120 then return end \
         local h = get_hero() \
         if __rc_t < 8 or is_hidden(h) or not is_alive(h) then __rc_n = 0 __rc_p = nil on_elapsed(1, __rc_try) return end \
         local p = get_pos(h) \
         if __rc_p and get_dist(p, __rc_p) < 0.05 then __rc_n = __rc_n + 1 else __rc_n = 0 end \
         __rc_p = p \
         if __rc_n < 2 then on_elapsed(1, __rc_try) return end \
         __rc_hold = true health_set_invulnerability(h, false) go({n}) \
         on_elapsed(15, function() __rc_hold = nil end) \
         end \
         on_elapsed(1, __rc_try)"
    )
}

/// The main game thread's state between ticks.
struct Tick {
    go_n: i32,
    go_from: u32,
    go_t: u64,
    god_t: u64,
    snap_t: u64,
}

static TICK: Mutex<Tick> = Mutex::new(Tick {
    go_n: 0,
    go_from: 0,
    go_t: 0,
    god_t: 0,
    snap_t: 0,
});

/// The main game thread at its per-frame wait: the queued commands, the boss jump, god mode.
pub fn tick(ctx: &mut Ctx) {
    if !on() {
        return;
    }
    let l = lua::main_state();
    if l == 0 {
        return;
    }
    let now = super::misc::qpc_us();
    let queue = std::mem::take(&mut shared().queue);
    let mut t = TICK.lock().unwrap_or_else(PoisonError::into_inner);
    let a = profile::addrs();
    let pp = player_ptr();
    let count = |arg: i32| arg.max(0).cast_unsigned();
    for (c, arg) in queue {
        match c {
            cmd::BOLTS => {
                lua::run(ctx, l, &format!("hero_add_bolts(get_hero(), {arg})"), false);
            }
            cmd::WEAPON_UP if (0..0x17).contains(&arg) => {
                let id = arg.cast_unsigned();
                let e = entry(id);
                let top = guest(ctx, a.f_wpn_top, e, 0.0).0;
                let lv = u32::from(mem::byte(e + 0x16));
                if mem::byte(e + 0x15) == 0 || top == 0 || lv >= top {
                    continue;
                }
                let cfg = guest(ctx, a.f_wpn_cfg, id, 0.0).0;
                if cfg == 0 || cfg >= 0x4000_0000 {
                    continue;
                }
                weapon_xp(ctx, e, mem::rf(cfg + 0x140 + 4 * lv));
                log!(
                    "[cheats] weapon {arg}: level {} -> {}",
                    lv + 1,
                    u32::from(mem::byte(e + 0x16)) + 1
                );
            }
            cmd::WEAPONS_MAX | aph::ALL_WEAPONS => {
                // Unlock all combat weapons (Constructo and RYNO V with all 10 holo-plans
                // included), give them through Lua where available, max every upgrade level and
                // refill ammo to capacity.
                // SAFETY: the player record in the arena.
                unsafe { cheats::aph_cheats_prepare_all_weapons(pp) };
                lua::run(
                    ctx,
                    l,
                    "local h = get_hero() \
                     for _, id in ipairs({2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18}) do \
                     pcall(unlock_weapon, id) pcall(hero_give_weapon, h, id) end",
                    true,
                );
                let mut k = 0;
                for id in 0..WEAPONS {
                    let e = entry(id);
                    if !owned(e, id) || guest(ctx, a.f_wpn_top, e, 0.0).0 == 0 {
                        continue;
                    }
                    guest(ctx, a.f_wpn_max, e, 0.0);
                    let cap = guest(ctx, a.f_wpn_ammo, e, 0.0).1;
                    if cap > 0.0 {
                        #[allow(clippy::cast_possible_truncation)]
                        mem::wf(e + 8, cap as f32);
                    }
                    k += 1;
                }
                log!(
                    "[cheats] {k} weapons unlocked, maxed out and refilled (including Constructo and RYNO V)"
                );
            }
            cmd::WEAPONS_RESET => {
                let mut k = 0;
                for id in 0..WEAPONS {
                    let e = entry(id);
                    if !owned(e, id) || guest(ctx, a.f_wpn_top, e, 0.0).0 == 0 {
                        continue;
                    }
                    weapon_xp(ctx, e, 0.0);
                    k += 1;
                }
                log!("[cheats] {k} weapons back to level 1");
            }
            aph::UNLOCK_EXTRAS => {
                // SAFETY: the player record in the arena.
                let skins = unsafe { cheats::aph_cheats_unlock_extras(pp) };
                lua::run(ctx, l, "pcall(set_global_zoni_collected, 40)", true);
                log!(
                    "[cheats] unlocked extras ({skins} new skins, 40 gold bolts, 40 Zoni, 10 holo-plans, 60 skill points, vendor weapons)"
                );
            }
            aph::SET_ZONI => {
                // SAFETY: as above.
                let n = unsafe { cheats::aph_cheats_set_zoni(pp, count(arg)) };
                lua::run(
                    ctx,
                    l,
                    &format!("pcall(set_global_zoni_collected, {n})"),
                    true,
                );
                log!("[cheats] Zoni set to {n}");
            }
            aph::SET_GOLD_BOLTS => {
                // SAFETY: as above.
                let n = unsafe { cheats::aph_cheats_set_gold_bolts(pp, count(arg)) };
                log!("[cheats] gold bolts set to {n}");
            }
            aph::SET_HOLO_PLANS => {
                // SAFETY: as above.
                let n = unsafe { cheats::aph_cheats_set_holo_plans(pp, count(arg)) };
                log!("[cheats] holo-plans set to {n}");
            }
            aph::SET_SKILL_POINTS => {
                // SAFETY: as above.
                let n = unsafe { cheats::aph_cheats_set_skill_points(pp, count(arg)) };
                log!("[cheats] skill points set to {n}");
            }
            aph::COLLECT_ALL => {
                // SAFETY: as above.
                unsafe {
                    cheats::aph_cheats_set_zoni(pp, 40);
                    cheats::aph_cheats_set_gold_bolts(pp, 40);
                    cheats::aph_cheats_set_holo_plans(pp, 10);
                    cheats::aph_cheats_set_skill_points(pp, 60);
                }
                lua::run(ctx, l, "pcall(set_global_zoni_collected, 40)", true);
                log!(
                    "[cheats] all collectibles granted (40 Zoni, 40 gold bolts, 10 holo-plans, 60 skill points)"
                );
            }
            cmd::GOD => {
                let code = if arg != 0 {
                    "health_set_invulnerability(get_hero(), true); hero_heal(get_hero())"
                } else {
                    "health_set_invulnerability(get_hero(), false)"
                };
                lua::run(ctx, l, code, false);
                t.god_t = now;
            }
            cmd::GO if usize::try_from(arg).is_ok_and(|i| i < DESTS.len()) => {
                let (name, level, go) = DESTS[arg.cast_unsigned() as usize];
                lua::run(ctx, l, &format!("set_level({level})"), false);
                t.go_n = go;
                t.go_from = l;
                t.go_t = 0;
                log!("[cheats] teleport: {name}");
            }
            _ => {}
        }
        t.snap_t = 0; // the menu sees the change at once
    }
    if t.go_n != 0 && l != t.go_from {
        // The new level's scripts are running.
        if t.go_t == 0 {
            t.go_t = now;
        } else if now - t.go_t > 3_000_000 {
            lua::run(ctx, l, &boss_jump(t.go_n), true);
            log!(
                "[cheats] boss jump: go({}) once the hero has stood free for 2 s",
                t.go_n
            );
            t.go_n = 0;
        }
    }
    if GOD.load(Ordering::Relaxed) && now - t.god_t > 2_000_000 {
        // Not while a boss jump respawns him.
        t.god_t = now;
        lua::run(
            ctx,
            l,
            "if not __rc_hold and is_alive(get_hero()) then health_set_invulnerability(get_hero(), true) end",
            true,
        );
    }
    if now - t.snap_t > 1_000_000 {
        t.snap_t = now;
        drop(t);
        snapshot(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations_are_the_menus() {
        assert_eq!(DESTS.len(), 25);
        assert_eq!(dest_names()[21].to_str(), Ok("Boss: Axiom City"));
        assert!(boss_jump(9).contains("go(9)"));
    }
}
