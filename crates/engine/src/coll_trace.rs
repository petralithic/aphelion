//! `APH_COLL_TRACE=<file>[:<start s>[:<secs>]]`: a timeline of the collision commands, to see
//! where the main thread's wait at 002A8904 (1.20; 1.00 002A887C) goes (docs/spu-jobs.md, broad-phase collision).
//!
//! Off by default (the switch is read once, with the recorder's). When on, every run of
//! B9B580's command function 0x1128, its static query 0x4B80 (S0/S1) and B8A980's 0xF830 (through the recorder's wrappers) and
//! every main-thread wait at 002A8904 (acit/waits.rs, with `APH_WAIT_STATS=1`) adds a
//! begin and an end event with the command's EA, from `start` seconds after the first event
//! (default 60) for `secs` seconds (default 10). Then the events are written to the file, one
//! line each: nanoseconds, kind (`B0`/`B1` broad, `N0`/`N1` narrow, `W0`/`W1` the wait), the
//! lane (the SPU context, or 0 for the main thread) and the command's EA.

use std::cell::UnsafeCell;
use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicUsize,
    Ordering::{Relaxed, SeqCst},
};
use std::time::Instant;

use crate::replay::Job;

use crate::bridge::aph_vm_read32;

/// The event kinds, by their index in `KINDS`; each end is its begin plus one.
const KINDS: [&str; 11] = [
    "??", "B0", "B1", "N0", "N1", "W0", "W1", "S0", "S1", "H0", "H1",
];
const B0: u8 = 1;
const N0: u8 = 3;
const W0: u8 = 5;
const S0: u8 = 7;
/// B9B580's deferred hand-over (`jobs::bp_pipe`): its start, and its PUTLLC (lane = the loop's
/// passes).
pub const H0: u8 = 9;
pub const H1: u8 = 10;

const CAP: usize = 1 << 22;

/// An event: nanoseconds into the window, kind, lane and command.
#[derive(Clone, Copy, Default)]
struct Ev(u64, u8, u32, u32);

pub(crate) struct Trace {
    path: String,
    start_ns: u64,
    end_ns: u64,
    epoch: Instant,
    evs: Box<[UnsafeCell<Ev>]>,
    next: AtomicUsize,
    /// Writers between their window check and their slot write.
    busy: AtomicUsize,
    done: AtomicBool,
}

// SAFETY: each slot is written by the one thread that claimed its index, inside a `busy`
// section entered before the `done` check. The dump thread reads slots only after setting
// `done` and then seeing `busy` at zero (both SeqCst), so every writer either saw `done` and
// wrote nothing, or finished its write before the read.
unsafe impl Sync for Trace {}

/// The trace, when it's on (read once).
pub(crate) fn trace() -> Option<&'static Trace> {
    static T: OnceLock<Option<Trace>> = OnceLock::new();
    T.get_or_init(|| {
        let v = std::env::var("APH_COLL_TRACE").ok()?;
        let mut it = v.split(':');
        let path = it.next()?.to_string();
        let mut num = |d: f64| it.next().and_then(|s| s.parse().ok()).unwrap_or(d);
        let (start, secs): (f64, f64) = (num(60.0), num(10.0));
        let _ = writeln!(
            std::io::stderr(),
            "[coll-trace] {path}: from {start} s for {secs} s"
        );
        Some(Trace::new(
            path,
            (start * 1e9) as u64,
            ((start + secs) * 1e9) as u64,
            CAP,
        ))
    })
    .as_ref()
}

impl Trace {
    fn new(path: String, start_ns: u64, end_ns: u64, cap: usize) -> Self {
        Self {
            path,
            start_ns,
            end_ns,
            epoch: Instant::now(),
            evs: (0..cap).map(|_| UnsafeCell::default()).collect(),
            next: AtomicUsize::new(0),
            busy: AtomicUsize::new(0),
            done: AtomicBool::new(false),
        }
    }
}

/// The EA of the control line Q the broad lane uses (its local store caches it at 0xDE80).
static Q: AtomicU32 = AtomicU32::new(0);

fn begin_kind(job: Job) -> u8 {
    match job {
        Job::BpCmd => B0,
        Job::NpCmd => N0,
        _ => S0,
    }
}

/// A traced job function's start: B9B580's command (r3; its local store gives Q), B8A980's
/// (Q + 0x0C), or the static query.
///
/// # Safety
/// `ls` and `gpr` are the job's local store and registers.
pub unsafe fn begin(job: Job, lane: usize, ls: *const u8, gpr: *const [u32; 4]) {
    let cmd = match job {
        // SAFETY: the caller's contract; a word in local store, and r3.
        Job::BpCmd => unsafe {
            Q.store(
                u32::from_be_bytes(*ls.add(0xDE80).cast::<[u8; 4]>()),
                Relaxed,
            );
            (*gpr.add(3))[0]
        },
        Job::NpCmd => match Q.load(Relaxed) {
            q @ 1..0x4000_0000 => unsafe { aph_vm_read32(q + 0x0C) }, // SAFETY: a guest word.
            _ => 0,
        },
        _ => 0,
    };
    event(begin_kind(job), lane, cmd);
}

/// A traced job function's end.
pub fn end(job: Job) {
    event(begin_kind(job) + 1, 0, 0);
}

pub fn event(kind: u8, lane: usize, cmd: u32) {
    if let Some(tr) = trace() {
        tr.event(kind, lane, cmd);
    }
}

impl Trace {
    fn event(&'static self, kind: u8, lane: usize, cmd: u32) {
        let t = self.epoch.elapsed().as_nanos() as u64;
        if t >= self.end_ns {
            self.dump();
            return;
        }
        if t < self.start_ns {
            return;
        }
        // SeqCst pairs with `dump`: it sets `done` then waits for `busy` to reach zero.
        self.busy.fetch_add(1, SeqCst);
        if !self.done.load(SeqCst) {
            let i = self.next.fetch_add(1, Relaxed);
            if let Some(slot) = self.evs.get(i) {
                // SAFETY: index i is this thread's alone, and `dump` won't read it until
                // `busy` drops (see the `Sync` impl).
                unsafe { *slot.get() = Ev(t - self.start_ns, kind, lane as u32, cmd) };
            }
        }
        self.busy.fetch_sub(1, SeqCst);
    }

    /// Hands the write to its own thread, so the game thread that crosses the window's end
    /// doesn't stall formatting millions of lines.
    fn dump(&'static self) {
        if self.done.swap(true, SeqCst) {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("coll-trace".into())
            .spawn(move || self.write());
        if let Err(e) = spawned {
            let _ = writeln!(std::io::stderr(), "[coll-trace] no writer thread: {e}");
        }
    }

    fn write(&self) {
        while self.busy.load(SeqCst) != 0 {
            std::thread::yield_now();
        }
        let n = self.next.load(SeqCst).min(self.evs.len());
        let mut out = String::with_capacity(n * 24);
        for e in &self.evs[..n] {
            // SAFETY: no writer is mid-write and none will start (see the `Sync` impl).
            let Ev(t, k, lane, cmd) = unsafe { *e.get() };
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!("{t} {} {lane:x} {cmd:08X}\n", KINDS[k as usize]),
            );
        }
        let (path, r) = (&self.path, std::fs::write(&self.path, out));
        let _ = writeln!(
            std::io::stderr(),
            "[coll-trace] wrote {n} events to {path}: {r:?}"
        );
    }
}

/// The main thread's wait at 002A8904 (acit/waits.rs): `begin` 1 at its start, 0 at its end.
pub fn aph_coll_trace_wait(begin: i32, cmd: u32) {
    let _ = std::panic::catch_unwind(|| event(if begin != 0 { W0 } else { W0 + 1 }, 0, cmd));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writers_racing_the_dump_leave_whole_lines() {
        let path = std::env::temp_dir().join(format!("aph-coll-trace-{}.txt", std::process::id()));
        let tr: &'static Trace = Box::leak(Box::new(Trace::new(
            path.to_string_lossy().into_owned(),
            0,
            u64::MAX,
            1 << 16,
        )));
        std::thread::scope(|s| {
            for lane in 1..5 {
                s.spawn(move || {
                    for i in 0..5000 {
                        tr.event(B0, lane, i);
                    }
                });
            }
            s.spawn(|| tr.dump());
        });
        // The dump thread is detached; wait for its whole file.
        let n = tr.next.load(SeqCst).min(1 << 16);
        let text = (0..500)
            .find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(10));
                std::fs::read_to_string(&path)
                    .ok()
                    .filter(|t| t.lines().count() == n)
            })
            .expect("trace written");
        let _ = std::fs::remove_file(&path);
        assert!(text.lines().all(|l| l.split(' ').nth(1) == Some("B0")));
        // Events after the dump are dropped.
        let before = tr.next.load(SeqCst);
        tr.event(B0, 1, 0);
        assert_eq!(tr.next.load(SeqCst), before);
    }
}
