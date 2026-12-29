//! Start-up: the lifted libsre, and the firmware answers this game needs changed (system
//! language, bolt trophies). The boot (boot/start.rs) calls the three entry points in order:
//! [`ps3_load_prx_modules`] before the HLE table is filled, the other two after.

use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

use super::{cheat_menu, log, low32, mem};
use crate::ppu_native::Ctx;

type HleFn = unsafe extern "C" fn(*mut Ctx);

unsafe extern "C" {
    fn ps3_hle_override(nid: u32, name: *const c_char, f: HleFn);
    fn ppu_register_function(addr: u64, f: unsafe extern "C" fn(*mut c_void));
    fn prx_load_module(
        m: *const c_void,
        reg: extern "C" fn(u32, unsafe extern "C" fn(*mut c_void)),
    ) -> PrxLoadResult;
    fn prx_export_registry_count() -> u32;
    fn sceNpTrophyHostUnlock(id: c_int, why: *const c_char) -> c_int;
    fn sceNpTrophySetUnlockHook(hook: extern "C" fn(c_int));
}

#[repr(C)]
struct PrxLoadResult {
    ok: c_int,
    funcs_registered: u32,
    base: u32,
    image_size: u32,
}

/// The lifted libsre's `prx_module`, offered by the generated `prx/libsre_module.c` (rust/acit-lift
/// lift-libsre) when the build has it; null means HLE cellSpurs.
static LIBSRE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// The generated module file's constructor hands its module over (before `main`).
#[unsafe(no_mangle)]
pub extern "C" fn aph_prx_offer(m: *const c_void) {
    // Release: the module's fields were written before this.
    LIBSRE.store(m.cast_mut(), Ordering::Release);
}

extern "C" fn prx_register(guest: u32, host: unsafe extern "C" fn(*mut c_void)) {
    // SAFETY: a runtime call registering a lifted function.
    unsafe { ppu_register_function(u64::from(guest), host) }
}

/// The boot, once the lifted function table and the arena are live and before the HLE table
/// is filled.
#[unsafe(no_mangle)]
pub extern "C" fn ps3_load_prx_modules() {
    crate::prompts::start(); // button prompts follow the controller layout
    crate::discord::acit_discord_start(); // optional Rich Presence; off without a client id
    let m = LIBSRE.load(Ordering::Acquire);
    if m.is_null() {
        println!("[prx] libsre not lifted -- using HLE cellSpurs");
        return;
    }
    if super::env_set("APH_HLE_SPURS") {
        println!("[prx] APH_HLE_SPURS set -- skipping real libsre");
        return;
    }
    // SAFETY: `m` is the generated module, alive for the whole run.
    let r = unsafe { prx_load_module(m, prx_register) };
    // SAFETY: a runtime query.
    let n = unsafe { prx_export_registry_count() };
    println!(
        "[prx] libsre LLE: ok={} funcs={} base=0x{:08X} size=0x{:X} exports={n}",
        r.ok, r.funcs_registered, r.base, r.image_size
    );
}

// ---- language -------------------------------------------------------------------------------
//
// APH_LANGUAGE (en, fr, es, de, it, nl: the launcher's Settings > Game). The title has no
// language menu: it reads the PS3's system language (cellSysutilGetSystemParamInt, LANG) and
// loads that translation from the disc, which has all six (patch-lift opens the list past
// en, fr, es). Unset, nothing is registered and the runtime answers with the system's language;
// `en` pins English on any system. The handler answers every other id as the runtime's table
// does.

/// CELL_SYSUTIL_LANG_*, which the game's own language numbers match; 0 until `APH_LANGUAGE` picks
/// one.
static SYS_LANG: AtomicU32 = AtomicU32::new(0);

const LANGS: [(&str, &str, u32); 6] = [
    ("en", "english", 1),
    ("fr", "french", 2),
    ("es", "spanish", 3),
    ("de", "german", 4),
    ("it", "italian", 5),
    ("nl", "dutch", 6),
];

/// The language an APH_LANGUAGE value names: code, name or number, any case.
pub fn language(v: &str) -> Option<(&'static str, u32)> {
    let l: String = v.chars().take(15).collect::<String>().to_ascii_lowercase();
    let num = atoi(&l);
    LANGS
        .iter()
        .find(|(c, n, id)| l == *c || l == *n || num == Some(*id))
        .map(|(_, n, id)| (*n, *id))
}

/// The code and number of the language the game runs in: `APH_LANGUAGE`, else the system's.
/// English for one the disc hasn't.
pub fn language_now() -> (&'static str, u32) {
    let id = match SYS_LANG.load(Ordering::Relaxed) {
        0 => perihelion_runtime::libs::system::param::language().unsigned_abs(),
        id => id,
    };
    LANGS
        .iter()
        .find(|l| l.2 == id)
        .map_or(("en", 1), |l| (l.0, l.2))
}

/// C's atoi on a short string: leading digits, or None when there are none (atoi's 0, which
/// no language has).
fn atoi(s: &str) -> Option<u32> {
    let d: String = s
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    d.parse().ok()
}

/// The value the handler gives for system parameter `id`, None for an unknown one (logged, 0).
pub const fn system_param(id: u32, lang: u32) -> Option<u32> {
    match id {
        0x0111 => Some(lang),
        0x0112 | 0x0141 | 0x0152 => Some(1), // ENTER_BUTTON_ASSIGN (Cross), 0x141, 0x152
        0x0114 | 0x0115 | 0x0116 | 0x0117 | 0x0121 | 0x0123 | 0x0151 | 0x0153 | 0x0156 => Some(0),
        _ => None,
    }
}

unsafe extern "C" fn get_system_param_int(ctx: *mut Ctx) {
    // SAFETY: the HLE layer passes the calling thread's context.
    let ctx = unsafe { &mut *ctx };
    let (id, ea) = (low32(ctx.gpr[3]), low32(ctx.gpr[4]));
    if ea == 0 {
        ctx.gpr[3] = sext(0x8002_B002); // CELL_SYSUTIL_ERROR_VALUE
        return;
    }
    let v = system_param(id, SYS_LANG.load(Ordering::Relaxed)).unwrap_or_else(|| {
        log!("[cellSysutil] GetSystemParamInt: unknown id 0x{id:04X}");
        0
    });
    mem::w32(ea, v);
    ctx.gpr[3] = 0;
}

/// A negative 32-bit error code as the guest's 64-bit return register holds it.
pub const fn sext(code: u32) -> u64 {
    code.cast_signed() as i64 as u64
}

/// The boot, after the HLE table is filled.
#[unsafe(no_mangle)]
pub extern "C" fn acit_register_language() {
    // The game has a brightness of its own, kept in the save: the one row for it is that.
    perihelion_runtime::release::replace("APH_BRIGHTNESS");
    let Some(v) = std::env::var_os("APH_LANGUAGE") else {
        return;
    };
    let v = v.to_string_lossy();
    if v.is_empty() {
        return;
    }
    let Some((name, id)) = language(&v) else {
        return;
    };
    SYS_LANG.store(id, Ordering::Relaxed);
    // SAFETY: registration before the game runs.
    unsafe {
        ps3_hle_override(
            0x40E8_95D3,
            c"cellSysutilGetSystemParamInt".as_ptr(),
            get_system_param_int,
        )
    };
    log!("[acit] language: {name} (system language {id})");
}

// ---- trophies --------------------------------------------------------------------------------
//
// The set and the unlocks live in the runtime (sceNpTrophy). The bolt trophies, 24 (10,000),
// 25 (50,000), 31 (250,000) and 34 (1,000,000), are asked for by func_00169EDC from stat 11
// (bolts collected) for the highest tier the stat is in only. On a console the stat passes each
// tier on its way up; a save already past a tier whose trophy was lost would never ask for the
// lower ones again. A higher tier means the lower counts were reached, so they come with it.

const BOLT_TIERS: [c_int; 4] = [24, 25, 31, 34];

/// The lower bolt trophies trophy `id` brings, highest first.
pub fn lower_tiers(id: c_int) -> impl Iterator<Item = c_int> {
    let i = BOLT_TIERS.iter().position(|t| *t == id).unwrap_or(0);
    BOLT_TIERS[..i].iter().rev().copied()
}

extern "C" fn trophy_unlocked(id: c_int) {
    for t in lower_tiers(id) {
        // SAFETY: a runtime call.
        unsafe {
            sceNpTrophyHostUnlock(t, c"its bolt count is below the one just reached".as_ptr())
        };
    }
}

/// The boot, after the HLE table is filled.
#[unsafe(no_mangle)]
pub extern "C" fn acit_register_trophies() {
    // SAFETY: registration before the game runs.
    unsafe { sceNpTrophySetUnlockHook(trophy_unlocked) };
    cheat_menu::register();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_by_code_name_or_number() {
        assert_eq!(language("FR"), Some(("french", 2)));
        assert_eq!(language("german"), Some(("german", 4)));
        assert_eq!(language("6"), Some(("dutch", 6)));
        assert_eq!(language("jp"), None);
        assert_eq!(language("0"), None);
    }

    #[test]
    fn system_params_match_the_runtime_table() {
        assert_eq!(system_param(0x111, 4), Some(4));
        assert_eq!(system_param(0x112, 4), Some(1));
        assert_eq!(system_param(0x156, 4), Some(0));
        assert_eq!(system_param(0x999, 4), None);
        assert_eq!(sext(0x8002_B002), 0xFFFF_FFFF_8002_B002);
    }

    #[test]
    fn a_bolt_tier_brings_the_lower_ones() {
        assert_eq!(lower_tiers(34).collect::<Vec<_>>(), [31, 25, 24]);
        assert_eq!(lower_tiers(25).collect::<Vec<_>>(), [24]);
        assert_eq!(lower_tiers(24).count(), 0);
        assert_eq!(lower_tiers(7).count(), 0);
    }
}
