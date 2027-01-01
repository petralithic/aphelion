//! The FIFO walker's sleep between passes, ended by the guest's store to `put`.
//!
//! Games move `put` with a plain store, about once a frame, which nothing told the walker of: it
//! found the frame's commands at the end of its 1 ms sleep (on Windows, whose sleeps are longer
//! still, up to 1.5 ms late). While it sleeps it now watches the line of the FIFO's control
//! words, so the store itself ends the sleep. The limit stays, for a store that isn't announced.
//!
//! `get` and the reference are in the same line and the walker writes them, so the watch is up
//! only while it sleeps, and a store that leaves `put` as it was does not wake it.
//!
//! `APH_WALKER_PUT_WAKE=0` sleeps as before. `RSX_THREAD_STATS=1` counts the sleeps and how long
//! commands lay there during them, with the wake or without.

use super::sys::{elog, now_us};
use perihelion_runtime::hle::guest;
use perihelion_runtime::rsx::gcm::{Game, World};
use perihelion_runtime::spu::coherency::{self, Watch};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// `put` as the walker saw it before it went to sleep.
static SEEN: AtomicU32 = AtomicU32::new(0);
static WAKES: AtomicBool = AtomicBool::new(false);
/// Something asked for the walker since it last went to sleep. The time asleep can't tell: about
/// half of Windows' 1 ms waits end before 1 ms by themselves.
pub(super) static WOKEN: AtomicBool = AtomicBool::new(false);
/// The statistics are on, and when `put` moved during this sleep (us, 0: it didn't).
static TIMED: AtomicBool = AtomicBool::new(false);
static MOVED_US: AtomicU64 = AtomicU64::new(0);

/// A store to the control words' line. The lock-line lock is held.
unsafe extern "C" fn written(_: *mut c_void) {
    if guest::r32(Game.control()) == SEEN.load(Relaxed) {
        return;
    }
    if TIMED.load(Relaxed) {
        let _ = MOVED_US.compare_exchange(0, now_us(), Relaxed, Relaxed);
    }
    if WAKES.load(Relaxed) {
        super::frame_clock::wake();
    }
}

/// What the sleeps of a few seconds came to.
#[derive(Default, Debug, PartialEq, Eq)]
struct Tally {
    sleeps: u32,
    /// Woken with nothing new to read.
    idle_wakes: u32,
    /// `put` moved during it, and for how long the walker slept on.
    moved: u32,
    late_us: u64,
    worst_us: u64,
}

impl Tally {
    /// A sleep that ended at `now`, `woken` or not; `put` moved at `moved` (0: no).
    fn add(&mut self, now: u64, moved: u64, woken: bool) {
        self.sleeps += 1;
        if moved == 0 {
            self.idle_wakes += u32::from(woken);
            return;
        }
        let late = now.saturating_sub(moved);
        self.moved += 1;
        self.late_us += late;
        self.worst_us = self.worst_us.max(late);
    }
}

pub struct Park {
    tally: Tally,
    since: u64,
}

impl Park {
    pub fn from_env() -> Self {
        let off = std::env::var("APH_WALKER_PUT_WAKE").is_ok_and(|v| v.starts_with('0'));
        WAKES.store(!off, Relaxed);
        TIMED.store(std::env::var_os("RSX_THREAD_STATS").is_some(), Relaxed);
        Self {
            tally: Tally::default(),
            since: 0,
        }
    }

    /// Whether a store to `put` ends the sleep, so that nothing has to poll for it.
    #[cfg(not(windows))]
    pub fn wakes(&self) -> bool {
        WAKES.load(Relaxed)
    }

    /// Sleeps until `put` moves or something wakes the walker, at most `limit`.
    pub fn sleep(&mut self, limit: Duration, pending: fn() -> bool) {
        let timed = TIMED.load(Relaxed);
        if !timed && !WAKES.load(Relaxed) {
            std::thread::park_timeout(limit);
            return;
        }
        let control = Game.control();
        SEEN.store(guest::r32(control), Relaxed);
        MOVED_US.store(0, Relaxed);
        let mut watch = Watch::new();
        let node = &raw mut watch;
        // SAFETY: the lock is held, and the node stays in place until it is removed below.
        coherency::locked(|| unsafe {
            coherency::spu_coh_watch_add(node, control, written, std::ptr::null_mut());
        });
        // Again, for a store from before the watch.
        let found = pending();
        if !found {
            std::thread::park_timeout(limit);
        }
        // Before the lock below, which can take a while.
        let now = now_us();
        let idle = !pending();
        // SAFETY: as above.
        coherency::locked(|| unsafe { coherency::spu_coh_watch_remove(node) });
        if timed && !found {
            let woken = WOKEN.swap(false, Relaxed) && idle;
            self.tally.add(now, MOVED_US.load(Relaxed), woken);
            self.report(now);
        }
    }

    fn report(&mut self, now: u64) {
        if self.since == 0 {
            self.since = now;
        }
        let us = now - self.since;
        if us < 5_000_000 {
            return;
        }
        let t = std::mem::take(&mut self.tally);
        self.since = now;
        elog!(
            "[walker-park] {} ms: {} sleeps, {} woken for nothing; put moved in {}, slept on {} us \
             on average, {} at worst",
            us / 1000,
            t.sleeps,
            t.idle_wakes,
            t.moved,
            t.late_us / u64::from(t.moved.max(1)),
            t.worst_us
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tally_tells_new_commands_from_idle_wakes() {
        let mut t = Tally::default();
        t.add(1_000, 0, false);
        t.add(2_000, 0, true);
        t.add(3_000, 2_400, false);
        t.add(4_000, 3_990, true);
        let want = Tally {
            sleeps: 4,
            idle_wakes: 1,
            moved: 2,
            late_us: 610,
            worst_us: 600,
        };
        assert_eq!(t, want);
    }
}
