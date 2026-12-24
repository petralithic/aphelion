//! The frame-rate unlock's game side: the game clock (patch-lift step 27), the 60 Hz frame
//! counter for code that counts frames as time, and the CPU frame limiter; plus fast loading
//! screens.
//!
//! The engine steps by real elapsed time: Clock_Tick (func_0066A424, r3 the clock at 0xF70D00)
//! advances its timers by the timebase delta clamped to [min_dt, max_dt] (+0x04, +0x08). Every
//! level load sets min_dt to 1/60 s, so above 60 FPS each frame would still advance 1/60 s and
//! the game would run fast; the frame end also sleeps until 0.9 * min_dt has passed. With a cap
//! above 60 (APH_FPS_CAP, or display / unlocked; `aph_fps_cap_game` gives the rate) min_dt is
//! lowered to 1/(2 * cap) at every tick, which also undoes the level-load reset and shortens
//! that sleep. APH_CLOCK_LOG=1 (or a cap) logs game and real time against wall time every 5 s:
//! both must stay 1.000.

use std::ffi::c_int;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use perihelion_runtime::libs::input::pad;
use perihelion_runtime::world;

use super::{env_not0, env_set, log, low32, mem};
use crate::ppu_native::Ctx;

unsafe extern "C" {
    fn ppu_timebase_now() -> u64;
    fn ps3_savedata_busy() -> c_int;
}

/// A save or a load is under way.
fn saving() -> bool {
    // SAFETY: reads a counter.
    unsafe { ps3_savedata_busy() != 0 }
}

/// Where the game stands still while a menu wants it to: the end of a frame, and of a movie's
/// (one that covers a loading screen never gets to a real frame). A save being written is
/// finished first.
pub(super) fn hold_point() {
    if !saving() && !world::held() {
        world::point(pad::poll);
    }
}

fn cap() -> i32 {
    crate::ffi::aph_fps_cap_game()
}

/// The 60 Hz counter: clock+0xD0 counts ticks with dt != 0; this one advances by the unscaled
/// dt (clock+0x44) of each such tick in 1/60 s steps, seeded from +0xD0, so at 60 FPS the two
/// move together (docs/design/frame-unlock-audit.md, 2.A).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Frame60 {
    clk: u32,
    last: u32,
    v: u32,
    acc: f32,
    seeded: bool,
    /// The counter advanced at the last tick ("every N frames" gates, 2.B).
    new: bool,
}

impl Frame60 {
    /// A tick of clock `clk` whose +0xD0 is `d0` and whose last unscaled dt was `dt`.
    pub fn tick(&mut self, clk: u32, d0: u32, dt: f32) {
        self.clk = clk;
        if !self.seeded {
            (self.v, self.last, self.seeded) = (d0, d0, true);
            return;
        }
        if d0 < self.last {
            // Clock_Init reset it (a level load): follow.
            (self.v, self.last, self.acc) = (d0, d0, 0.0);
            self.new = true;
            return;
        }
        if d0 == self.last {
            // Paused: the real counter didn't move either, so the gates stay shut. Left as the
            // last tick had it, a gate would fire on every frame of the pause.
            self.new = false;
            return;
        }
        self.last = d0;
        self.acc += dt;
        let before = self.v;
        while self.acc >= 1.0 / 60.0 {
            self.v += 1;
            self.acc -= 1.0 / 60.0;
        }
        self.new = self.v != before;
    }
}

static F60: Mutex<Frame60> = Mutex::new(Frame60 {
    clk: 0,
    last: 0,
    v: 0,
    acc: 0.0,
    seeded: false,
    new: true,
});
static GATES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

fn f60() -> std::sync::MutexGuard<'static, Frame60> {
    F60.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The game clock's address, once it has ticked.
pub fn address() -> Option<u32> {
    let f = f60();
    f.seeded.then_some(f.clk)
}

/// "Every N frames" gates: 1 on frames where the 60 Hz counter advanced, so a gate fires at most
/// once per 1/60 s of game time; always 1 without a cap above 60.
#[unsafe(no_mangle)]
pub extern "C" fn acit_new60() -> c_int {
    let r = cap() <= 60 || f60().new;
    GATES[0].fetch_add(1, Ordering::Relaxed);
    GATES[1].fetch_add(u64::from(r), Ordering::Relaxed);
    c_int::from(r)
}

/// The 60 Hz counter when `base` is the game clock and a cap above 60 is set, otherwise the
/// plain load of +0xD0 it replaces.
#[unsafe(no_mangle)]
pub extern "C" fn acit_frame60_at(base: u32) -> u32 {
    let f = *f60();
    if cap() <= 60 || base != f.clk || !f.seeded {
        return mem::r32(base + 0xD0);
    }
    if env_set("APH_CLOCK_LOG") {
        static LOG: Mutex<(u64, Option<Instant>)> = Mutex::new((0, None));
        let mut l = LOG.lock().unwrap_or_else(PoisonError::into_inner);
        l.0 += 1;
        let t0 = *l.1.get_or_insert_with(Instant::now);
        if t0.elapsed() >= Duration::from_secs(5) {
            log!(
                "[frame60] v60 {} real {}, {} reads, gates {} due / {} fired in 5 s",
                f.v,
                mem::r32(base + 0xD0),
                l.0,
                GATES[0].swap(0, Ordering::Relaxed),
                GATES[1].swap(0, Ordering::Relaxed)
            );
            *l = (0, Some(Instant::now()));
        }
    }
    f.v
}

/// Clock_Tick's entry, r3 the clock.
///
/// # Safety
/// `ctx` is the calling thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_clock_tick(ctx: *mut Ctx) {
    let cap = cap();
    static LOG: OnceLock<bool> = OnceLock::new();
    let log = *LOG.get_or_init(|| cap > 60 || (cap > 0 && cap < 60) || env_set("APH_CLOCK_LOG"));
    // SAFETY: as the caller promises.
    let clk = low32(unsafe { (*ctx).gpr[3] });
    f60().tick(clk, mem::r32(clk + 0xD0), mem::rf(clk + 0x44));
    super::photo::clock_tick();
    if cap > 60 {
        #[allow(clippy::cast_precision_loss)]
        let want = 1.0 / (2.0 * cap as f32);
        if mem::rf(clk + 0x04) > want {
            mem::wf(clk + 0x04, want);
        }
    }
    if !log {
        return;
    }
    struct Mark {
        at: Instant,
        real: f32,
        game: f32,
        n: u32,
    }
    static MARK: Mutex<Option<Mark>> = Mutex::new(None);
    let (r, g, n) = (
        mem::rf(clk + 0x24),
        mem::rf(clk + 0x84),
        mem::r32(clk + 0xD0),
    );
    let mut m = MARK.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(k) = m.as_ref() else {
        *m = Some(Mark {
            at: Instant::now(),
            real: r,
            game: g,
            n,
        });
        return;
    };
    let dw = k.at.elapsed().as_secs_f64();
    if dw < 5.0 {
        return;
    }
    log!(
        "[clock] 5 s: real {:.3} game {:.3} (x wall), {:.1} ticked frames/s, min_dt {:.5} max_dt {:.4} mode {}",
        f64::from(r - k.real) / dw,
        f64::from(g - k.game) / dw,
        f64::from(n.wrapping_sub(k.n)) / dw,
        mem::rf(clk + 0x04),
        mem::rf(clk + 0x08),
        mem::r32(clk)
    );
    *m = Some(Mark {
        at: Instant::now(),
        real: r,
        game: g,
        n,
    });
}

// ---- loading screens ------------------------------------------------------------------------
//
// The level loader's screen frame (disc func_0032DCC0, 1.20 func_0032DD84) draws the loading
// screen and ends with the frame limiter: profiling a Zolar Forest load put about 83% of the
// main thread in that sleep, so the load moved one step per 1/60 s however fast the disk is.
// The hooks bracket that frame's one call of the frame end (1 before, 0 after), and a limiter
// call inside it keeps loading frames at least 2 ms apart instead. Gameplay, menus and
// cutscenes never run this frame. APH_FAST_LOAD=0 turns it off. Disc and 1.20.

thread_local! {
    static LOADING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The timebase at the last loading frame's end.
    static LOADING_LAST: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[unsafe(no_mangle)]
pub extern "C" fn acit_loading_frame(in_frame_end: c_int) {
    static ON: OnceLock<bool> = OnceLock::new();
    LOADING.set(*ON.get_or_init(|| env_not0("APH_FAST_LOAD")) && in_frame_end != 0);
}

/// The timebase's rate.
const TB_HZ: u64 = 79_800_000;

fn timebase() -> u64 {
    // SAFETY: a runtime clock read.
    unsafe { ppu_timebase_now() }
}

/// Sleeps until timebase `dl`, then spins the last 100 us.
fn sleep_until(dl: u64, mut now: u64) -> u64 {
    while now < dl {
        let left_us = (dl - now) * 1_000_000 / TB_HZ;
        if left_us > 200 {
            std::thread::sleep(Duration::from_micros(left_us - 100));
        }
        now = timebase();
    }
    now
}

/// The limiter's period in seconds for a cap: above 60, `f1` refresh periods of 1/cap (f1 keeps
/// half-rate states at half rate); under 60 (the steady-30 option), at least 1/cap and the
/// game's own f1 refresh periods when those are longer.
pub fn period_secs(cap: i32, f1: f64) -> f64 {
    let c = f64::from(cap);
    if cap > 60 {
        f1 / c
    } else {
        (f1 / 59.94).max(1.0 / c)
    }
}

/// The CPU frame limiter's head (func_005C4C00, 1.20 func_005C54A0): it waits until a timebase
/// deadline at display+0x2D8 (display = TOC-0x5120 -> -0x7FF8), then advances it by
/// f1 x the refresh period, or restarts it from now if the frame was late; display+0x2E0 keeps
/// the slack. With a cap other than 60 this does the same at the cap's period with a host sleep
/// instead of the game's 50 us polls and returns 1; 0 runs the original.
///
/// # Safety
/// `ctx` is the calling thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_frame_limit(ctx: *mut Ctx) -> c_int {
    // SAFETY: as the caller promises.
    let ctx = unsafe { &mut *ctx };
    crate::frame_trace::aph_ftr_main_frame();
    crate::remaster::aph_remaster_frame(low32(ctx.gpr[2]));
    // Code mods' frame and level events; a panicking mod doesn't take the game down.
    let _ = std::panic::catch_unwind(super::mods::frame);
    let _ = std::panic::catch_unwind(super::cutscene::frame);
    let cap = cap();
    let loading = LOADING.replace(false);
    // The settings menu is open: the game stands still here, at the end of a frame, whatever it
    // was doing. A loading screen goes on behind the menu, and stops at its first real frame.
    // A save being written is finished first.
    if !loading {
        hold_point();
        // What the Settings menu changed of the game's own options.
        super::options::run(ctx);
    }
    let disp = mem::r32(mem::r32(low32(ctx.gpr[2]).wrapping_sub(0x5120)).wrapping_sub(0x7FF8));
    if loading {
        // At most 500 loading frames a second, so it doesn't spin the GPU. The deadline then
        // reads as late, so the next normal frame restarts its period from its own start.
        let step = TB_HZ / 500;
        let mut now = timebase();
        let want = LOADING_LAST.get() + step;
        if now < want && want - now <= step {
            now = sleep_until(want, now);
        }
        LOADING_LAST.set(now);
        mem::wr64(disp + 0x2E0, 0);
        mem::wr64(disp + 0x2D8, now);
        return 1;
    }
    if cap <= 0 || cap == 60 {
        return 0;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let period = (period_secs(cap, ctx.fpr[1]) * TB_HZ as f64) as u64;
    let now = timebase();
    let mut dl = mem::rd64(disp + 0x2D8);
    if now < dl {
        mem::wr64(disp + 0x2E0, dl - now);
        sleep_until(dl, now);
        dl += period;
    } else {
        mem::wr64(disp + 0x2E0, 0);
        dl = now + period;
    }
    mem::wr64(disp + 0x2D8, dl);
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_60hz_counter_follows_game_time() {
        let mut f = Frame60::default();
        f.tick(1, 100, 0.0);
        assert_eq!(f.v, 100);
        // 120 FPS: half a 60 Hz frame per tick.
        f.tick(1, 101, 1.0 / 120.0);
        f.tick(1, 102, 1.0 / 120.0);
        assert!(f.v == 100 || f.v == 101);
        f.tick(1, 103, 1.0 / 120.0);
        assert_eq!(f.v, 101);
        // Paused: no change.
        f.tick(1, 104, 1.0 / 60.0);
        assert!(f.v == 102 && f.new);
        f.tick(1, 104, 1.0);
        assert_eq!(f.v, 102);
        assert!(!f.new, "a pause right after an advance fires no gate");
        // A level load resets the real counter: follow it.
        f.tick(1, 5, 0.1);
        assert_eq!(f.v, 5);
        assert!(f.new);
    }

    #[test]
    fn limiter_periods() {
        assert!((period_secs(120, 1.0) - 1.0 / 120.0).abs() < 1e-12);
        assert!((period_secs(30, 1.0) - 1.0 / 30.0).abs() < 1e-12);
        assert!((period_secs(30, 3.0) - 3.0 / 59.94).abs() < 1e-12);
    }
}
