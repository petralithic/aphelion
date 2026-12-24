//! Boot without the logos (APH_SKIP_INTRO=1), without PRESS START (APH_SKIP_PRESS_START=1),
//! and into the latest save (APH_AUTO_CONTINUE=1). All off by default; all in the Settings menu.
//!
//! The title's cards (the Insomniac and Sony logos, the autosave notice, the seizure warning) are
//! the Scaleform main menu's own ActionScript (mainmenu.swf): CardController shows the entries of
//! `<startMode>Cards` one by one and calls CreateMenu (the PRESS START screen) once the list is
//! done or empty. func_004C8898 (1.20: func_004C9018) tells the movie its startMode through
//! SetVariable (vtable +0x30: r3 movie, r4 name, r5 a GFxValue, type at +0 and value at +8,
//! r6 1), then invokes the movie's Init through the game's Invoke helper.
//!
//! [`acit_front_end_cards`] runs right after the startMode SetVariable: for "regular" and
//! "afterInstall" it sets that mode's card list to "" so the first CardController goes straight
//! to CreateMenu. The install mode's cards are left alone. [`acit_front_end_menu`] runs right
//! after Init and, with PRESS START skipped too, does what the movie itself does: CreateMenu
//! (introPause 0, so no CardController), then what onKeyDown does for START on that screen
//! (RemoveTitle, RemoveStartPrompt, tempTimer 10, tempFunc "CreateOptions"). No input is
//! injected. With the logos shown, PRESS START stays: no hook here sees the last card.

use std::ffi::{c_char, c_int};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use super::{Scratch, call, call_ctr, env_is1, log, low32, mem, profile, switch};
use crate::ppu_native::Ctx;
use perihelion_runtime::libs::input::pad;

unsafe extern "C" {
    fn aph_save_autopick_once();
    fn aph_save_autopick_cancel();
    fn aph_save_autopick_pending() -> c_int;
    fn aph_save_autopick_taken() -> c_int;
    fn aph_save_any(prefix: *const c_char) -> c_int;
    /// Perihelion's prewarm: the game held for the shader compile.
    fn phl_prewarm_input_held() -> c_int;
}

/// The movie handle whose PRESS START is skipped after Init.
static MENU: AtomicU32 = AtomicU32::new(0);

fn auto_continue() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    // The benchmark presses LOAD itself.
    switch(&ON, || {
        env_is1("APH_AUTO_CONTINUE") && !env_is1("APH_BENCHMARK")
    })
}

fn skip_intro() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    // Off unless chosen: the seizure warning shows.
    switch(&ON, || env_is1("APH_SKIP_INTRO")) || auto_continue()
}

/// The movie from its handle, as func_004C8898 gets it.
fn movie(ctx: &mut Ctx, handle: u32) -> u32 {
    ctx.gpr[3] = u64::from(handle);
    call(ctx, profile::addrs().f_movie);
    low32(ctx.gpr[3])
}

/// A GFxValue's type and value.
#[derive(Clone, Copy)]
enum Gfx {
    Number(f64),
    Str(u32),
}

/// The movie's SetVariable with a GFxValue built from `like` (0x18 bytes, or zero).
fn set(ctx: &mut Ctx, s: &mut Scratch, movie: u32, name: &str, v: Gfx, like: u32) -> bool {
    let nm = s.str(name);
    let val = s.alloc(0x20);
    for k in (0..0x18).step_by(4) {
        mem::w32(val + k, if like != 0 { mem::r32(like + k) } else { 0 });
    }
    match v {
        Gfx::Number(d) => {
            mem::w32(val, 3);
            mem::wr64(val + 8, d.to_bits()); // big-endian double
        }
        Gfx::Str(ea) => {
            mem::w32(val, 4);
            mem::w32(val + 8, ea);
        }
    }
    let opd = mem::r32(mem::r32(movie) + 0x30); // SetVariable
    ctx.gpr[3] = u64::from(movie);
    ctx.gpr[4] = u64::from(nm);
    ctx.gpr[5] = u64::from(val);
    ctx.gpr[6] = 1;
    ctx.gpr[2] = u64::from(mem::r32(opd + 4));
    ctx.ctr = u64::from(mem::r32(opd));
    ctx.lr = u64::from(low32(s.saved.lr()));
    call_ctr(ctx);
    ctx.gpr[2] = s.saved.gpr(2);
    ctx.gpr[3] & 0xFF != 0
}

/// The movie's Invoke(method, "") through the game's own helper, as Init is called.
fn invoke(ctx: &mut Ctx, s: &mut Scratch, movie: u32, method: &str) {
    let m = s.str(method);
    let fmt = s.str("");
    ctx.gpr[3] = u64::from(movie);
    ctx.gpr[4] = u64::from(m);
    ctx.gpr[5] = u64::from(fmt);
    ctx.lr = u64::from(low32(s.saved.lr()));
    call(ctx, profile::addrs().f_invoke);
    ctx.gpr[2] = s.saved.gpr(2);
}

/// # Safety
/// `ctx` is the calling thread's context (patch-lift's call).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_front_end_cards(ctx: *mut Ctx) {
    if !skip_intro() {
        return;
    }
    // SAFETY: as the caller promises.
    let ctx = unsafe { &mut *ctx };
    let val = low32(ctx.gpr[1]) + 0x90;
    if mem::r32(val) != 4 {
        return; // not a string: leave it
    }
    let mode = mem::cstr_vm(mem::r32(val + 8), 15);
    if mode != "regular" && mode != "afterInstall" {
        return;
    }
    let mut s = Scratch::enter(ctx);
    let nm = format!("{mode}Cards");
    let empty = s.str("");
    let handle = low32(s.saved.gpr(27));
    let mv = movie(ctx, handle);
    let ok = set(ctx, &mut s, mv, &nm, Gfx::Str(empty), val); // the game's own string GFxValue
    s.leave(ctx);
    log!(
        "[front-end] startMode {mode}: {nm} = \"\" (intro cards skipped, APH_SKIP_INTRO){}",
        if ok { "" } else { " -- SetVariable said no" }
    );
    static SKIP_START: OnceLock<bool> = OnceLock::new();
    let skip = switch(&SKIP_START, || env_is1("APH_SKIP_PRESS_START"));
    // Relaxed: the main game thread runs both hooks.
    MENU.store(
        if ok && (skip || auto_continue()) {
            handle
        } else {
            0
        },
        Ordering::Relaxed,
    );
}

/// # Safety
/// As [`acit_front_end_cards`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_front_end_menu(ctx: *mut Ctx) {
    let handle = MENU.swap(0, Ordering::Relaxed);
    if handle == 0 {
        return;
    }
    // SAFETY: as the caller promises.
    let ctx = unsafe { &mut *ctx };
    let mut s = Scratch::enter(ctx);
    let mv = movie(ctx, handle);
    let mut ok = set(ctx, &mut s, mv, "introPause", Gfx::Number(0.0), 0); // no CardController
    invoke(ctx, &mut s, mv, "CreateMenu");
    // The movie's onKeyDown for START on the PRESS START screen.
    invoke(ctx, &mut s, mv, "RemoveTitle");
    invoke(ctx, &mut s, mv, "RemoveStartPrompt");
    ok &= set(ctx, &mut s, mv, "tempTimer", Gfx::Number(10.0), 0);
    let f = s.str("CreateOptions");
    ok &= set(ctx, &mut s, mv, "tempFunc", Gfx::Str(f), 0);
    s.leave(ctx);
    log!(
        "[front-end] PRESS START skipped: main menu opens (APH_SKIP_PRESS_START){}",
        if ok { "" } else { " -- SetVariable said no" }
    );
    crate::benchmark::acit_benchmark_menu_open();
    if ok && auto_continue() {
        // SAFETY: a runtime query with a C string.
        if unsafe { aph_save_any(c"BCUS98124".as_ptr()) } != 0 {
            std::thread::spawn(continue_run);
        } else {
            log!("[front-end] continue at start: no save yet, staying on the menu");
        }
    }
    #[cfg(target_vendor = "apple")]
    {
        use crate::boot::load_stats::{on, since_start_ms};
        if on() {
            log!(
                "[load-stats] {:8.0} ms: main menu (CreateOptions in 10 frames)",
                since_start_ms()
            );
        }
    }
}

/// Continue at start: once the main menu is up, Cross on LOAD (its first focus when there are
/// saves) through the pad, and the load list that follows takes the newest save without showing
/// (the runtime's autopick). A player who touches any control first stops it there.
fn continue_run() {
    let t0 = Instant::now();
    let ms = || t0.elapsed().as_millis();
    let sleep = |ms| std::thread::sleep(Duration::from_millis(ms));
    let stay = || log!("[front-end] continue at start: a control was used, staying on the menu");
    // SAFETY (whole function): plain runtime calls on the pad and save layers, made for this
    // thread from the start.
    unsafe {
        // Compiling shaders before play holds the pad at rest until it ends or is skipped.
        while phl_prewarm_input_held() != 0 {
            sleep(100);
        }
        // CreateOptions runs ten frames after Init; give the menu time to take input.
        sleep(1500);
        // Armed once: a retry only presses Cross again while that same request still waits.
        let taken = aph_save_autopick_taken();
        aph_save_autopick_once();
        let took = |ms: u128| {
            pad::host_clear();
            log!(
                "[front-end] continue at start: the Load list took the press ({ms} ms after the menu)"
            );
        };
        for _ in 0..8 {
            if pad::player_active() {
                aph_save_autopick_cancel();
                stay();
                return;
            }
            if aph_save_autopick_taken() != taken || aph_save_autopick_pending() == 0 {
                took(ms());
                return;
            }
            pad::host_press(0x4000, 6); // Cross
            if pad::player_active() {
                // Settings or a control in between: undo it.
                pad::host_cancel();
                aph_save_autopick_cancel();
                stay();
                return;
            }
            log!(
                "[front-end] continue at start: Cross on LOAD at {} ms",
                ms()
            );
            for _ in 0..20 {
                sleep(100);
                if aph_save_autopick_pending() == 0 {
                    took(ms());
                    return;
                }
            }
        }
        pad::host_clear(); // the press and the pick expire together
        aph_save_autopick_cancel();
    }
    log!("[front-end] continue at start: the load list never came, staying on the menu");
}
