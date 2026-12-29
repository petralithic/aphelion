//! The FIFO walker's idle wait: short sleeps that poll for new work before the event wait.
//!
//! A Crack in Time moves the FIFO's `put` for a whole frame once, right after its flip request,
//! with a plain store that does not wake the walker ([`crate::boot::frame_clock`]).
//! After its short spin the walker slept on its wake event with a 1 ms timeout, so the frame's
//! drain started 0.62 ms after the flip request at the median and 1.39 ms at p95 (a 2x route's
//! `PS3_FTRACE`, 2026-12-08). The present comes at the end of that drain, so the spread went
//! straight into the present intervals the frame times are taken from. A gameplay frame leaves
//! the walker idle for about 1.6 ms, so polling every 25 us for the first 4 ms of an idle
//! period starts the drain within one step of the store, and a long idle (menus, loads, a
//! paused game) still ends in the event wait.
//!
//! `APH_WALKER_FINE_US` (default 4000) sets the window and `APH_WALKER_STEP_US` (default 25;
//! 0 turns the polling off) the step.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Microseconds from `v`, or `default` when it is missing or not a number.
fn us(v: Option<&str>, default: u64) -> Duration {
    Duration::from_micros(v.and_then(|s| s.trim().parse().ok()).unwrap_or(default))
}

/// (window, step) from the environment, read once.
pub(crate) fn config() -> (Duration, Duration) {
    static C: OnceLock<(Duration, Duration)> = OnceLock::new();
    *C.get_or_init(|| {
        let var = |k| std::env::var(k).ok();
        (
            us(var("APH_WALKER_FINE_US").as_deref(), 4000),
            us(var("APH_WALKER_STEP_US").as_deref(), 25),
        )
    })
}

/// Polls `pending` every `step`, asleep in between, until it says there is work or `window`
/// has passed. Returns whether work came.
pub(crate) fn fine_wait(
    (window, step): (Duration, Duration),
    mut pending: impl FnMut() -> bool,
) -> bool {
    let start = Instant::now();
    while !step.is_zero() && start.elapsed() < window {
        std::thread::sleep(step);
        if pending() {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_overrides() {
        assert_eq!(us(None, 4000), Duration::from_micros(4000));
        assert_eq!(us(Some("0"), 25), Duration::ZERO);
        assert_eq!(us(Some("x"), 4000), Duration::from_micros(4000));
    }

    #[test]
    fn returns_when_work_comes_and_gives_up_after_the_window() {
        let c = (Duration::from_millis(20), Duration::from_micros(25));
        let mut n = 0;
        // Work ends the wait, so a busy machine only makes this window go unused.
        assert!(fine_wait((Duration::from_secs(60), c.1), || {
            n += 1;
            n == 3
        }));
        assert_eq!(n, 3);
        let t = Instant::now();
        assert!(!fine_wait(c, || false));
        assert!(t.elapsed() >= Duration::from_millis(20));
        assert!(!fine_wait((c.0, Duration::ZERO), || true));
    }
}
