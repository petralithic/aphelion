//! Short pauses for the main thread's two hot poll loops (A Crack in Time): the SPU job
//! handle wait (1.00 func_00696614, 1.20 func_00696400: `sys_timer_usleep(30)` until the
//! job's queue counter passes it) and the RSX label wait (1.00 func_005C50AC, 1.20
//! func_005C594C: `sys_timer_usleep(50)` until the label reaches its value).
//!
//! The runtime's `sys_timer_usleep` honours the guest's 30 or 50 us: a run of polls spins to
//! each deadline for its first 100 us and then sleeps, and `nanosleep` oversleeps short
//! waits (50 us takes about 79). So a job that finishes just after a poll is seen 15 us
//! later on average while spinning and about 37 us later once sleeping, seven or eight
//! times a frame. Both loops time out by the timebase, not by counting polls, so a shorter
//! pause only makes them look again sooner.
//!
//! patch-lift step 10c replaces the usleep's syscall in those two loops with
//! `if (!aph_poll_pause(ctx)) lv2_syscall(ctx);`. `APH_POLL_PAUSE_US` sets the pause (default
//! 2 us); 0 keeps the guest's usleep. On macOS the pause waits in `wfe`, which wakes on the
//! event stream about every microsecond (and on a write to a monitored line), at a fraction
//! of a spin's power; elsewhere it spins.
//!
//! A run of polls pauses only for its first [`RUN_BUDGET`]; after that `aph_poll_pause`
//! returns 0 and the guest's usleep sleeps, as the runtime's own usleep does after its spin.
//! A long wait (a level load, a stalled job) then sleeps instead of holding a core for its
//! whole length, which on a phone costs power and heat and can take the core from the very
//! thread being waited on.
//!
//! **Where fast cores are few** ([`few`]) a waiting thread holds the core the job it waits for
//! needs, so there both loops sleep almost at once ([`rest`]).
//!
//! The physics waits (1.20 func_0055674C and its neighbours) have no usleep: they read a halfword
//! between 32 of the PPU's `db16cyc`, a hint to rest that lifts to nothing, so they spun as hard as
//! a core can. patch-lift step 39 puts `aph_spin_pause();` in place of each such run.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::ppu_native::Ctx;

/// How long one run of polls pauses before it falls back to sleeping: 1 ms where the pause is
/// `wfe` (low power, and in-frame waits keep the faster wake), the runtime's own 100 us spin
/// where it is a plain spin. Platform-specific because only Apple's event stream makes `wfe`
/// wake every microsecond; Linux and Android's wakes every 100 us, too slow for this.
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
const RUN_BUDGET: Duration = Duration::from_millis(1);
#[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
const RUN_BUDGET: Duration = Duration::from_micros(100);

/// A poll this long after the previous one on the thread starts a new run. Longer than a
/// sleeping poll's usleep (30 or 50 us, about 80 with nanosleep's overshoot).
const RUN_GAP: Duration = Duration::from_micros(200);

/// A sleep in [`rest`].
const REST: Duration = Duration::from_micros(20);
/// How long a spin without a clock of its own may go on before it sleeps: hardly at all with few
/// fast cores, else for a wait far longer than a frame's.
const SPIN_FEW: Duration = Duration::from_micros(5);
const SPIN: Duration = Duration::from_millis(2);
/// Two pauses of one spin are closer than this; a wait after it is a new one.
const SPIN_GAP: Duration = Duration::from_micros(3);

/// The pause in microseconds (`APH_POLL_PAUSE_US`, default 2; 0 is off).
fn pause() -> Option<Duration> {
    static P: OnceLock<u64> = OnceLock::new();
    let us = *P.get_or_init(|| {
        std::env::var("APH_POLL_PAUSE_US")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(2)
    });
    (us > 0).then(|| Duration::from_micros(us.min(1000)))
}

/// Whether `wfe` wakes on its own here: always on macOS; on Linux and Android only with the
/// kernel's timer event stream (HWCAP_EVTSTRM), which some kernels and VMs leave off. Without
/// it `wfe` sleeps until the next interrupt, milliseconds past the pause.
#[cfg(all(target_arch = "aarch64", not(windows)))]
fn wfe_wakes() -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        static EVTSTRM: OnceLock<bool> = OnceLock::new();
        // HWCAP_EVTSTRM is bit 2 of AT_HWCAP on arm64.
        // SAFETY: getauxval only reads the process's auxiliary vector.
        *EVTSTRM.get_or_init(|| unsafe { libc::getauxval(libc::AT_HWCAP) } & (1 << 2) != 0)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        cfg!(target_os = "macos")
    }
}

/// A thread's run of polls: when it started and when it last polled.
#[derive(Clone, Copy)]
struct Run {
    start: Instant,
    last: Instant,
}

/// Records a poll at `now` in `run` and says whether it may still pause (false once the run
/// has gone on for `budget`). A poll `gap` after the last is a new run's first.
fn in_budget(run: &mut Option<Run>, now: Instant, budget: Duration, gap: Duration) -> bool {
    let start = match *run {
        Some(r) if now.saturating_duration_since(r.last) <= gap => r.start,
        _ => now,
    };
    *run = Some(Run { start, last: now });
    now.saturating_duration_since(start) < budget
}

/// Whether this device has too few fast cores for a thread to spin on one: `APH_FEW_CORES` (1 or
/// 0, for tests), else a phone or tablet with fewer than four.
fn few() -> bool {
    static F: OnceLock<bool> = OnceLock::new();
    *F.get_or_init(|| {
        std::env::var("APH_FEW_CORES").map_or_else(
            |_| {
                // Not a computer's: its short sleeps are coarse, and it has cores to spare.
                cfg!(target_os = "android") && perihelion_runtime::cpu::fast_cores() < 4
            },
            |v| v.trim() == "1",
        )
    })
}

/// A short sleep that gives the core away.
fn rest() {
    // Timers may be 50 us late unless the thread asks for better, more than the sleep itself.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        thread_local!(static SLACK: () = {
            // SAFETY: sets this thread's timer slack in ns; no memory is passed.
            unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, 1000 as libc::c_ulong) };
        });
        SLACK.with(|()| ());
    }
    std::thread::sleep(REST);
}

/// Wait about `d`, cheaply.
fn wait(d: Duration) {
    #[cfg(all(target_arch = "aarch64", not(windows)))]
    let wfe = wfe_wakes();
    let end = Instant::now() + d;
    while Instant::now() < end {
        // `wfe` at EL0 is allowed on macOS and on Linux and Android (the kernel leaves
        // SCTLR_EL1.nTWE set, and its timer event stream wakes it every 100 µs or so), so
        // those arm64 hosts wait in it rather than spinning when it wakes on its own.
        // Windows on arm64 keeps the hint.
        #[cfg(all(target_arch = "aarch64", not(windows)))]
        if wfe {
            // SAFETY: `wfe` only waits for an event; it touches no memory or registers.
            unsafe { std::arch::asm!("wfe", options(nomem, nostack, preserves_flags)) };
            continue;
        }
        std::hint::spin_loop();
    }
}

/// In place of the poll loop's `sys_timer_usleep`: pause and return 1 with the syscall's
/// result (CELL_OK) in r3, or return 0 so the caller makes the syscall: when off
/// (`APH_POLL_PAUSE_US=0`) or once this run of polls has used its [`RUN_BUDGET`].
///
/// # Safety
/// `ctx` is the calling PPU thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_poll_pause(ctx: *mut c_void) -> i32 {
    thread_local!(static RUN: Cell<Option<Run>> = const { Cell::new(None) });
    let Some(d) = pause() else { return 0 };
    if few() {
        rest();
        // SAFETY: the caller's context (see above).
        unsafe { (*ctx.cast::<Ctx>()).gpr[3] = 0 };
        return 1;
    }
    let go = RUN.with(|r| {
        let mut run = r.get();
        let go = in_budget(&mut run, Instant::now(), RUN_BUDGET, RUN_GAP);
        r.set(run);
        go
    });
    if !go {
        return 0;
    }
    wait(d);
    // SAFETY: the caller's context (see above).
    unsafe { (*ctx.cast::<Ctx>()).gpr[3] = 0 };
    1
}

/// In place of a run of the PPU's `db16cyc` in a loop that waits for another thread: a rest of a
/// few instructions, and once this wait has gone on for a while, a sleep.
#[unsafe(no_mangle)]
pub extern "C" fn aph_spin_pause() {
    thread_local!(static RUN: Cell<Option<Run>> = const { Cell::new(None) });
    let mut run = RUN.get();
    let budget = if few() { SPIN_FEW } else { SPIN };
    if in_budget(&mut run, Instant::now(), budget, SPIN_GAP) {
        for _ in 0..4 {
            std::hint::spin_loop();
        }
    } else {
        rest();
        // The sleep is part of the wait.
        if let Some(r) = &mut run {
            r.last = Instant::now();
        }
    }
    RUN.set(run);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_takes_about_the_pause() {
        let t = Instant::now();
        wait(Duration::from_micros(20));
        let e = t.elapsed();
        assert!(e >= Duration::from_micros(20), "{e:?}");
        assert!(e < Duration::from_millis(5), "{e:?}");
    }

    #[test]
    fn a_long_run_of_polls_falls_back_to_sleeping() {
        let us = Duration::from_micros;
        let t0 = Instant::now();
        let budget = us(100);
        let mut run = None;
        // Polls 2 us apart pause until the run reaches its budget...
        let mut t = t0;
        while t < t0 + budget {
            assert!(in_budget(&mut run, t, budget, RUN_GAP));
            t += us(2);
        }
        // ...then sleep (the guest's usleep, about 80 us a poll) for the rest of the wait.
        for _ in 0..100 {
            assert!(!in_budget(&mut run, t, budget, RUN_GAP));
            t += us(80);
        }
        // The next wait, after a gap, pauses again.
        t += RUN_GAP + us(1);
        assert!(in_budget(&mut run, t, budget, RUN_GAP));
    }

    #[test]
    fn a_long_spin_sleeps_and_a_short_one_does_not() {
        let pauses = |n: u32| {
            let t = Instant::now();
            for _ in 0..n {
                aph_spin_pause();
            }
            t.elapsed()
        };
        // The best of a few: another thread may take the core.
        let short = (0..20).map(|_| {
            std::thread::sleep(SPIN_GAP * 2);
            pauses(1)
        });
        assert!(short.min().unwrap() < REST);
        // One long wait spins for its budget, then its pauses are sleeps.
        let start = Instant::now();
        while pauses(1) < REST {
            assert!(start.elapsed() < Duration::from_secs(5), "it never slept");
        }
    }
}
