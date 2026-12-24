//! The level scripts' Lua (5.1, 8-byte TValues: value, then type; numbers are floats; L->top at
//! +8, L->base at +12): error and call traces, the per-call hook patch-lift puts on the script
//! functions, free landing in space, and running a chunk of our own on the level's state
//! ([`run`]), which the test hook, the cheat menu and the level fixes use.

use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use super::levels::{self, g_acit_level_changes};
use super::misc::qpc_us;
use super::{Saved, call, env_set, fmt_g, log, low32, mem, profile, push_frame, switch};
use crate::ppu_native::Ctx;

unsafe extern "C" {
    fn ds_player_stop_lines(all: c_int);
    #[cfg(target_os = "android")]
    fn acit_companion_take_equip() -> c_int;
}

// ---- error and execute traces ----------------------------------------------------------------

thread_local! {
    /// The last execute() string this thread's scripts ran, for the error trace.
    static LAST_EXEC: RefCell<String> = const { RefCell::new(String::new()) };
}

/// luaD_throw (0x50A83C): the error object (L->top at +8, a TValue of 16 or 8 bytes with its
/// type at +8 or +4, a TString's body at +16).
///
/// # Safety
/// `ctx` is the calling thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_lua_throw_hook(ctx: *mut Ctx) {
    static N: AtomicU32 = AtomicU32::new(0);
    if N.load(Ordering::Relaxed) >= 40 {
        return;
    }
    // SAFETY: as the caller promises.
    let ctx = unsafe { &*ctx };
    let (l, code) = (low32(ctx.gpr[3]), low32(ctx.gpr[4]));
    let top = mem::r32(l + 8);
    N.fetch_add(1, Ordering::Relaxed);
    for sz in [16u32, 8] {
        let o = top.wrapping_sub(sz);
        if mem::r32(o + if sz == 16 { 8 } else { 4 }) == 4 {
            let ts = mem::r32(o);
            let len = mem::r32(ts + 12).min(399);
            let msg = mem::bytes_str(ts + 16, len);
            let last = LAST_EXEC.with_borrow(Clone::clone);
            log!("[lua] error {code} (tv{sz}): {msg}\n      last execute(\"{last}\")");
            return;
        }
    }
    log!("[lua] error {code} (non-string error object, L=0x{l:08X} top=0x{top:08X})");
}

/// execute(<lua string>) (0x5069C): what the scripts run.
///
/// # Safety
/// As [`acit_lua_throw_hook`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_lua_exec_hook(ctx: *mut Ctx) {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(alltrace_init);
    // SAFETY: as the caller promises.
    let p = low32(unsafe { (*ctx).gpr[3] });
    let s = mem::cstr(p, 599);
    static TRACE: OnceLock<bool> = OnceLock::new();
    if switch(&TRACE, || env_set("APH_LUA_EXEC_TRACE")) {
        log!("[lua] execute(\"{s}\")");
    }
    LAST_EXEC.with_borrow_mut(|l| *l = s);
}

/// One Lua value for a trace line: strings cut at `max_str` bytes.
fn val(line: &mut String, o: u32, max_str: u32, userdata: bool) {
    let (v, tt) = (mem::r32(o), mem::r32(o + 4));
    let _ = match tt {
        4 => write!(
            line,
            "\"{}\"",
            mem::bytes_str(v + 16, mem::r32(v + 12).min(max_str))
        ),
        3 => write!(line, "{}", fmt_g(f64::from(f32::from_bits(v)))),
        1 => write!(line, "{}", if v != 0 { "true" } else { "false" }),
        0 => write!(line, "nil"),
        // full userdata: the words after the 16-byte header
        7 if userdata => write!(
            line,
            "<ud 0x{v:08X}: {:08X} {:08X} {:08X} {:08X}>",
            mem::r32(v + 16),
            mem::r32(v + 20),
            mem::r32(v + 24),
            mem::r32(v + 28)
        ),
        _ if userdata => write!(line, "<t{tt} 0x{v:08X}>"),
        _ => write!(line, "<t{tt} {v:08X}>"),
    };
}

/// The first 8 of a name, then powers of two.
const fn thinned(c: u32) -> bool {
    c > 8 && !c.is_power_of_two()
}

// ---- APH_LUA_ALLTRACE=<map file> (diagnostic) -------------------------------------------------
//
// Every call from a script into the engine (the map lists each binding's code address and name,
// out/lua_cfuncs.txt from the EBOOT's registration tables), with its arguments and what it
// returned. Thinned per name like APH_LUA_CTRACE.

struct Map {
    addr: Vec<u32>,
    name: Vec<String>,
    counts: Vec<AtomicU32>,
}

static MAP: OnceLock<Map> = OnceLock::new();

/// A traced call that hasn't returned. Bindings nest: one may run a script that calls others.
#[derive(Clone, Copy)]
struct Traced {
    tgt: u32,
    sp: u32,
    /// The Lua thread; 0 when the call's line was thinned out.
    l: u32,
}

thread_local! {
    static CALLS: RefCell<Vec<Traced>> = const { RefCell::new(Vec::new()) };
}

/// Takes the call of `tgt` made at stack pointer `sp` off `calls`, with any made since that
/// never returned (a Lua error passed over them).
fn returned(calls: &mut Vec<Traced>, tgt: u32, sp: u32) -> Option<Traced> {
    let i = calls.iter().rposition(|c| c.tgt == tgt && c.sp == sp)?;
    calls.drain(i..).next()
}

type Observer = unsafe extern "C" fn(*mut Ctx, u32, c_int);

unsafe extern "C" fn observer(ctx: *mut Ctx, tgt: u32, phase: c_int) {
    let Some(m) = MAP.get() else { return };
    let Ok(i) = m.addr.binary_search(&tgt) else {
        return;
    };
    // SAFETY: the runtime passes the calling thread's context.
    let ctx = unsafe { &*ctx };
    let sp = low32(ctx.gpr[1]);
    if phase == 0 {
        let c = m.counts[i].fetch_add(1, Ordering::Relaxed) + 1;
        let l = if thinned(c) { 0 } else { low32(ctx.gpr[3]) };
        CALLS.with_borrow_mut(|calls| {
            // The stack grows down: a call made lower than this one is over.
            calls.retain(|c| c.sp > sp);
            calls.push(Traced { tgt, sp, l });
        });
        if l == 0 {
            return;
        }
        let (top, base) = (mem::r32(l + 8), mem::r32(l + 12));
        let mut line = format!("[lcall] {} #{c} (", m.name[i]);
        for (k, o) in (base..top).step_by(8).take(5).enumerate() {
            if line.len() >= 380 {
                break;
            }
            if k > 0 {
                line.push_str(", ");
            }
            val(&mut line, o, 48, false);
        }
        log!("{line})");
    } else if let Some(Traced { l, .. }) = CALLS
        .with_borrow_mut(|calls| returned(calls, tgt, sp))
        .filter(|c| c.l != 0)
    {
        let nres = low32(ctx.gpr[3]).cast_signed();
        if (1..8).contains(&nres) {
            let top = mem::r32(l + 8);
            let mut line = format!("[lcall]   -> {}:", m.name[i]);
            for k in (1..=nres.cast_unsigned()).rev() {
                if line.len() >= 240 {
                    break;
                }
                line.push(' ');
                val(&mut line, top.wrapping_sub(8 * k), 48, false);
            }
            log!("{line}");
        }
    }
}

/// Parses the map: `<hex address> <name>` pairs, at most 4096, names cut at 39 bytes.
pub fn parse_map(text: &str) -> Vec<(u32, String)> {
    let mut words = text.split_whitespace();
    let mut out = Vec::new();
    while out.len() < 4096 {
        let (Some(a), Some(n)) = (words.next(), words.next()) else {
            break;
        };
        let Ok(a) = u32::from_str_radix(a.trim_start_matches("0x"), 16) else {
            break;
        };
        out.push((a, n.chars().take(39).collect()));
    }
    out
}

/// At the first script execute(): settings are in the environment by then.
fn alltrace_init() {
    let Some(f) = std::env::var_os("APH_LUA_ALLTRACE") else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(f) else {
        return;
    };
    let mut pairs = parse_map(&text);
    pairs.sort_by_key(|p| p.0);
    let n = pairs.len();
    let _ = MAP.set(Map {
        addr: pairs.iter().map(|p| p.0).collect(),
        counts: pairs.iter().map(|_| AtomicU32::new(0)).collect(),
        name: pairs.into_iter().map(|p| p.1).collect(),
    });
    // SAFETY: an observer function with the runtime's signature; set from a script thread, as
    // the C did.
    unsafe {
        crate::bridge::aph_ppu_icall_observer((observer as Observer as *const c_void).cast())
    };
    log!("[lcall] tracing {n} script bindings");
}

// ---- the per-call hook ------------------------------------------------------------------------

/// patch-lift's call at the entry of the script functions it lists (scenes, speech, cameras,
/// control), with their name.
///
/// # Safety
/// `ctx` is the calling thread's context and `name` a static C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_luac_trace(ctx: *mut Ctx, name: *const c_char) {
    // SAFETY: as the caller promises.
    let (ctx, cname) = (unsafe { &mut *ctx }, unsafe {
        std::ffi::CStr::from_ptr(name)
    });
    let nm = cname.to_bytes();
    // The game ending speech: the controller's copy ends with it.
    match nm {
        // SAFETY: runtime calls.
        b"stop_vo" => unsafe { ds_player_stop_lines(0) },
        b"stop_all_vo" | b"space_land_ship" => unsafe { ds_player_stop_lines(1) },
        _ => {}
    }
    let l = low32(ctx.gpr[3]);
    note_state(l);
    file(ctx, l);
    levels::level_fix(ctx, l, false);
    if nm == b"space_enable_moon" || nm == b"space_enable_planet" {
        free_landing(l, nm);
    }
    static ON: OnceLock<bool> = OnceLock::new();
    if switch(&ON, || env_set("APH_LUA_CTRACE")) {
        ctrace(ctx, name);
    }
}

/// APH_SPACE_FREE_LANDING (default on): every moon and planet in space can be landed on. The
/// space scripts gate them on story progress (space_enable_moon / space_enable_planet(clue,
/// enable, show), false until Vorselon is beaten), and this turns those arguments to true. A
/// planet the game takes off the map (show false: Vorselon's ship once a visit is over) stays
/// off: landing there starts a visit that has already ended.
fn free_landing(l: u32, nm: &[u8]) {
    static ON: OnceLock<bool> = OnceLock::new();
    let (top, base) = (mem::r32(l + 8), mem::r32(l + 12));
    let removed =
        nm[13] == b'p' && top > base + 16 && mem::r32(base + 20) == 1 && mem::r32(base + 16) == 0;
    if !switch(&ON, || super::env_not0("APH_SPACE_FREE_LANDING")) || removed {
        return;
    }
    // args 2 and 3: enable, show
    for o in (base + 8..top.min(base + 24)).step_by(8) {
        mem::w32(o, 1);
        mem::w32(o + 4, 1); // boolean true
    }
    static SAID: AtomicU32 = AtomicU32::new(0);
    if SAID.fetch_add(1, Ordering::Relaxed) < 4 {
        log!(
            "[space] {}: landing allowed (APH_SPACE_FREE_LANDING)",
            String::from_utf8_lossy(nm)
        );
    }
}

/// APH_LUA_CTRACE=1 (diagnostic): the call with up to four arguments; repeats of one name
/// thinned.
fn ctrace(ctx: &Ctx, name: *const c_char) {
    static NAMES: Mutex<Vec<(usize, u32)>> = Mutex::new(Vec::new());
    let c = {
        let mut n = NAMES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(e) = n.iter_mut().find(|e| e.0 == name as usize) {
            e.1 += 1;
            e.1
        } else if n.len() < 64 {
            n.push((name as usize, 1));
            1
        } else {
            return;
        }
    };
    if thinned(c) {
        return;
    }
    // SAFETY: a static C string from the lift.
    let nm = unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy();
    let l = low32(ctx.gpr[3]);
    let (top, base) = (mem::r32(l + 8), mem::r32(l + 12));
    let mut line = format!("[luac] {nm} #{c} (");
    for (k, o) in (base..top).step_by(8).take(4).enumerate() {
        if line.len() >= 300 {
            break;
        }
        if k > 0 {
            line.push_str(", ");
        }
        val(&mut line, o, 60, true);
    }
    log!("{line})");
}

// ---- the level's Lua state, and chunks of our own ---------------------------------------------
//
// APH_LUA_FILE=<path> (test hook): when the file exists, its text runs as a chunk on the level
// scripts' own Lua state, then the file is deleted (e.g. "on_elapsed(1, function() go(9) end)").
// It goes through the game's load-and-pcall (func_005004BC; execute() uses a config state that
// is gone after loading): at a script's call into the engine, or, since a level can go a long
// time without one, at the main thread's per-frame wait on the level's main Lua thread (found
// from the last traced call: L->l_G at +16, G->mainthread at +100, checked by M->l_G == G).

/// The level's main Lua thread, and the level count it was last confirmed at.
static MAIN: AtomicU32 = AtomicU32::new(0);
static MAIN_LEVEL: AtomicU32 = AtomicU32::new(0);

/// The level's main Lua thread, 0 before one is seen.
pub fn main_state() -> u32 {
    MAIN.load(Ordering::Relaxed)
}

/// [`main_state`], when it was seen on the level there is now: one from before may be gone.
pub fn level_state() -> Option<u32> {
    let l = main_state();
    let now = g_acit_level_changes.load(Ordering::Relaxed);
    (l != 0 && MAIN_LEVEL.load(Ordering::Relaxed) == now).then_some(l)
}

fn file_path() -> Option<&'static std::path::Path> {
    static P: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    P.get_or_init(|| std::env::var_os("APH_LUA_FILE").map(Into::into))
        .as_deref()
}

/// The main Lua thread of `l`'s global state, when `l` is a live thread.
pub fn main_of(l: u32) -> Option<u32> {
    let ok = |a: u32| a != 0 && a < 0x4000_0000;
    if !ok(l) {
        return None;
    }
    let g = mem::r32(l + 16);
    if !ok(g) {
        return None;
    }
    let m = mem::r32(g + 100);
    (ok(m) && mem::r32(m + 16) == g).then_some(m)
}

fn note_state(l: u32) {
    // Always: the hooked functions are called now and then, mostly as a level starts, so whoever
    // needs the thread later (a skip to the next part, the cheat menu) can't wait for the next.
    let Some(m) = main_of(l) else { return };
    // Relaxed (all): the main game thread and the script threads it runs read these; a stale
    // value only puts a chunk off to the next call.
    if MAIN.swap(m, Ordering::Relaxed) != m {
        log!(
            "[lua-file] level Lua main thread 0x{m:08X} (global 0x{:08X})",
            mem::r32(l + 16)
        );
    }
    MAIN_LEVEL.store(
        g_acit_level_changes.load(Ordering::Relaxed),
        Ordering::Relaxed,
    );
}

/// The test file's chunk (or on Android a weapon tapped on the second screen), run on `l`.
pub fn file(ctx: &mut Ctx, l: u32) {
    if l == 0 {
        return;
    }
    let mut code = Vec::new();
    #[cfg(target_os = "android")]
    // Not on a Lua state from before a level change: it may be gone.
    if MAIN_LEVEL.load(Ordering::Relaxed) == g_acit_level_changes.load(Ordering::Relaxed) {
        // SAFETY: a plain call into the companion.
        let weapon = unsafe { acit_companion_take_equip() };
        if weapon >= 0 {
            code = format!("hero_equip(get_hero(), {weapon})").into_bytes();
        }
    }
    if code.is_empty() {
        let Some(path) = file_path() else { return };
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let now = qpc_us();
        if now < NEXT.load(Ordering::Relaxed) {
            return;
        }
        NEXT.store(now + 500_000, Ordering::Relaxed);
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let _ = std::fs::remove_file(path);
        code = chunk(bytes);
        if code.is_empty() {
            return;
        }
    }
    run_bytes(ctx, l, &code, false);
}

/// A test file's chunk: its first 1,023 bytes, to the first NUL, as they are (a Lua string holds
/// any bytes).
fn chunk(mut file: Vec<u8>) -> Vec<u8> {
    file.truncate(1023);
    if let Some(z) = file.iter().position(|&b| b == 0) {
        file.truncate(z);
    }
    file
}

/// `code` run on Lua state `l` through the game's load-and-pcall, every register put back
/// after; returns the call's status (0 ran, 2 a runtime error), -1 when nothing ran. The chunk
/// sits below the guest stack pointer during the call. `quiet` logs failures only.
pub fn run(ctx: &mut Ctx, l: u32, code: &str, quiet: bool) -> i32 {
    run_bytes(ctx, l, code.as_bytes(), quiet)
}

fn run_bytes(ctx: &mut Ctx, l: u32, code: &[u8], quiet: bool) -> i32 {
    let n = code.len();
    if l == 0 || n == 0 || n > 3000 {
        return -1;
    }
    let saved = Saved::of(ctx);
    let sp = low32(ctx.gpr[1]);
    let s = sp.wrapping_sub(0x1000) & !15;
    let mut b = code.to_vec();
    b.push(0);
    mem::put(s, &b);
    push_frame(ctx, 0x1400);
    ctx.gpr[3] = u64::from(l);
    ctx.gpr[4] = u64::from(s);
    call(ctx, profile::addrs().f_lua_run);
    let status = low32(ctx.gpr[3]).cast_signed();
    saved.restore(ctx);
    if !quiet || status != 0 {
        log!(
            "[lua-file] ran \"{}\" on 0x{l:08X}: status {status}",
            String::from_utf8_lossy(code)
        );
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_map_is_address_name_pairs() {
        let m = parse_map("0x5069C execute\n50a83c luaD_throw\nzz bad");
        assert_eq!(
            m,
            [(0x5069C, "execute".into()), (0x50A83C, "luaD_throw".into())]
        );
    }

    #[test]
    fn nested_calls_return_to_their_own_lua_thread() {
        let call = |tgt, sp, l| Traced { tgt, sp, l };
        let mut calls = vec![call(1, 0x900, 10), call(2, 0x800, 20), call(2, 0x700, 30)];
        // The innermost never returned: an error passed over it.
        assert_eq!(returned(&mut calls, 2, 0x800).unwrap().l, 20);
        assert!(returned(&mut calls, 2, 0x700).is_none());
        assert_eq!(returned(&mut calls, 1, 0x900).unwrap().l, 10);
        assert!(calls.is_empty());
    }

    #[test]
    fn a_chunk_keeps_its_bytes() {
        assert_eq!(chunk(b"x('\xE9')\0rest".to_vec()), b"x('\xE9')");
        assert_eq!(chunk(vec![0xE9; 2000]), [0xE9; 1023]);
    }

    #[test]
    fn repeats_are_thinned_to_powers_of_two() {
        let kept: Vec<u32> = (1..=40).filter(|c| !thinned(*c)).collect();
        assert_eq!(kept, [1, 2, 3, 4, 5, 6, 7, 8, 16, 32]);
    }
}
