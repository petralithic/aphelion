//! The host threads' names as the Android log pump (crates/engine/src/boot/android) announces them, and which of them go into
//! the performance hint session.
//!
//! Android renames a thread "Thread-N" when it first attaches to Java (SDL does, on the PPU
//! main and RSX threads), so the profiler asks here before /proc. Entries are immutable once
//! published: [`Labels::get`] never locks, [`Labels::announce`] runs under the caller's lock.

use std::cell::UnsafeCell;
use std::ffi::CStr;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

const MAX: usize = 256;
/// The hint session takes at most this many threads.
pub const HINT_MAX: usize = 16;

pub struct Labels {
    count: AtomicUsize,
    /// (tid, name up to 15 bytes and a NUL), published by `count` with release.
    slots: [UnsafeCell<(i32, [u8; 16])>; MAX],
}

// Slots below `count` are never written again; the one at `count` is written only by
// `announce`, whose callers serialize it.
unsafe impl Sync for Labels {}

/// The threads for the hint session, as they are announced. The SPU lanes, which make the sound
/// too, start after the first frames: the session is made again when the list has grown.
#[derive(Default)]
pub struct HintThreads {
    pub tids: Vec<i32>,
}

impl HintThreads {
    /// Forgets the threads that ended (a session with one of them is refused) and gives the ones
    /// a session takes.
    pub fn live(&mut self, alive: impl Fn(i32) -> bool) -> Vec<i32> {
        self.tids.retain(|&t| alive(t));
        self.tids[..self.tids.len().min(HINT_MAX)].to_vec()
    }
}

/// The PPU main thread's id, once announced (0 until then).
pub static MAIN_TID: AtomicI32 = AtomicI32::new(0);

impl Labels {
    pub const fn new() -> Self {
        Labels {
            count: AtomicUsize::new(0),
            slots: [const { UnsafeCell::new((0, [0; 16])) }; MAX],
        }
    }

    /// The newest name announced for `tid`.
    pub fn get(&self, tid: i32) -> Option<&CStr> {
        let n = self.count.load(Ordering::Acquire);
        self.slots[..n].iter().rev().find_map(|s| {
            // SAFETY: published slots are immutable.
            let (t, name) = unsafe { &*s.get() };
            if *t == tid {
                CStr::from_bytes_until_nul(name).ok()
            } else {
                None
            }
        })
    }

    /// A host thread got its name. Callers hold one lock around every call (with `hints`).
    pub fn announce(&self, tid: i32, name: &[u8], hints: &mut HintThreads) {
        let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())];
        let short = &name[..name.len().min(15)];
        let n = self.count.load(Ordering::Relaxed);
        // A duplicate only when the thread's newest name is this one: A, B, A must store A again.
        let duplicate = self.slots[..n]
            .iter()
            // SAFETY: published slots are immutable.
            .map(|s| unsafe { &*s.get() })
            .rev()
            .find(|(t, _)| *t == tid)
            .is_some_and(|(_, stored)| {
                CStr::from_bytes_until_nul(stored).is_ok_and(|c| c.to_bytes() == short)
            });
        if !duplicate && n < MAX {
            let mut stored = [0u8; 16];
            stored[..short.len()].copy_from_slice(short);
            // SAFETY: slot n isn't published yet and the caller's lock keeps other writers out.
            unsafe { *self.slots[n].get() = (tid, stored) };
            self.count.store(n + 1, Ordering::Release);
        }
        if name.starts_with(b"PPU main") {
            MAIN_TID.store(tid, Ordering::Relaxed);
        }
        if hints.tids.len() >= MAX || hints.tids.contains(&tid) {
            return;
        }
        if [&b"PPU main"[..], b"rsx", b"spu w", b"spurs kernel"]
            .iter()
            .any(|p| name.starts_with(p))
        {
            hints.tids.push(tid);
        }
    }
}

impl Default for Labels {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_kept_short_and_newest_wins() {
        let l = Labels::new();
        let mut h = HintThreads::default();
        l.announce(5, b"a very long thread name", &mut h);
        assert_eq!(l.get(5).unwrap().to_bytes(), b"a very long thr");
        l.announce(5, b"a very long thread, again", &mut h); // same first 15 bytes
        assert_eq!(l.count.load(Ordering::Relaxed), 1);
        l.announce(5, b"renamed", &mut h);
        assert_eq!(l.get(5).unwrap().to_bytes(), b"renamed");
        assert!(l.get(6).is_none());
        // Renamed back: the old name is stored again and wins.
        l.announce(5, b"a very long thread name", &mut h);
        assert_eq!(l.get(5).unwrap().to_bytes(), b"a very long thr");
    }

    #[test]
    fn busy_threads_go_into_the_hints_whenever_they_start() {
        let l = Labels::new();
        let mut h = HintThreads::default();
        l.announce(10, b"PPU main", &mut h);
        l.announce(11, b"rsx render", &mut h);
        l.announce(12, b"audio", &mut h);
        l.announce(11, b"rsx render", &mut h);
        assert_eq!(h.tids, [10, 11]);
        assert_eq!(MAIN_TID.load(Ordering::Relaxed), 10);
        assert_eq!(h.live(|_| true), [10, 11]);
        l.announce(13, b"spu worker 0", &mut h);
        assert_eq!(h.live(|t| t != 11), [10, 13], "an ended thread leaves");
        assert_eq!(h.tids, [10, 13]);
        assert_eq!(l.get(13).unwrap().to_bytes(), b"spu worker 0");
    }

    #[test]
    fn full_table_keeps_the_first() {
        let l = Labels::new();
        let mut h = HintThreads::default();
        for t in 0..300 {
            l.announce(t, format!("spu w{t}").as_bytes(), &mut h);
        }
        assert_eq!(l.count.load(Ordering::Relaxed), MAX);
        assert!(l.get(299).is_none());
        assert_eq!(h.live(|_| true).len(), HINT_MAX);
    }
}
