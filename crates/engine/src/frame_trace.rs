//! Per-frame trace of the benchmark window (`APH_FRAME_TRACE=<file>`), for the frame-time tail.
//!
//! The benchmark's frame times are the intervals between guest presents on the frame clock
//! (crate::frame_times). A slow interval can come from the main thread (more
//! work, a longer SPU job wait, time off the CPU) or from the present side (the walker
//! reaching the flip late, a slow present). This records, for every frame of the measured
//! window, both ends on one clock:
//!
//! - `M`: the main thread reaching the frame limiter (its frame end), with its own CPU time so
//!   far, the time it spent in the game's SPU job waits so far and the CPU it was on;
//! - `P`: each guest present's start and end on the frame clock, with the frame clock's
//!   (the FIFO walker's) own CPU time so far.
//!
//! Every record is a few stores into a buffer allocated when the trace is first asked about;
//! the file is written once, on a thread of its own, after the window closes. Off (the
//! variable unset), each hook is one relaxed load. `frame-tail` (crates/frame-profile) reads
//! the file.

use std::cell::UnsafeCell;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Room for about 9 minutes at 240 FPS: main frame ends and presents.
const CAP: usize = 1 << 18;

/// Kind (`M`, `P`, `L`), core, time and two values.
type Rec = (u8, u8, u64, u64, u64);

struct Trace {
    path: String,
    base: Instant,
    recs: Box<[Slot]>,
    next: AtomicUsize,
}

/// One record, published by `ready` (Release after the record is stored; the writer reads it
/// with Acquire and skips a slot that is not ready yet).
#[derive(Default)]
struct Slot {
    ready: AtomicU8,
    rec: UnsafeCell<Rec>,
}

// SAFETY: each slot's record is written by exactly one thread (the one that claimed its index
// with `next.fetch_add`) before it sets `ready`, and read only after `ready` is seen set.
unsafe impl Sync for Trace {}

/// 0 unknown, 1 off, 2 armed (waiting for the window), 3 recording, 4 written.
static STATE: AtomicU8 = AtomicU8::new(0);
static TRACE: OnceLock<Trace> = OnceLock::new();
/// Nanoseconds the main thread spent in the game's SPU job waits (`aph_wait_end`).
static WAIT_NS: AtomicU64 = AtomicU64::new(0);
/// The benchmark window as the present hook last saw it (crate::frame_times's
/// [`crate::frame_times::WINDOW`]): 1 while measured, 2 once closed.
static WINDOW: AtomicI32 = AtomicI32::new(0);

fn state() -> u8 {
    let s = STATE.load(Ordering::Relaxed);
    if s != 0 {
        return s;
    }
    let s = match std::env::var("APH_FRAME_TRACE") {
        Ok(path) if !path.is_empty() => {
            let recs = std::iter::repeat_with(Slot::default).take(CAP).collect();
            let next = AtomicUsize::new(0);
            let _ = TRACE.set(Trace {
                path,
                base: Instant::now(),
                recs,
                next,
            });
            2
        }
        _ => 1,
    };
    // Two threads can get here first: only one value is kept, so a later state (recording)
    // is never set back to armed.
    STATE
        .compare_exchange(0, s, Ordering::Relaxed, Ordering::Relaxed)
        .map_or_else(|now| now, |_| s)
}

/// Whether the trace is on (armed or recording): the wait hooks time their waits then.
pub fn aph_ftr_on() -> i32 {
    i32::from(matches!(state(), 2 | 3))
}

#[cfg(unix)]
fn thread_cpu_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec out-pointer.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &raw mut ts) };
    u64::try_from(ts.tv_sec).unwrap_or(0) * 1_000_000_000 + u64::try_from(ts.tv_nsec).unwrap_or(0)
}

#[cfg(target_vendor = "apple")]
fn cpu_number() -> u8 {
    unsafe extern "C" {
        fn pthread_cpu_number_np(out: *mut usize) -> i32;
    }
    let mut n = 0usize;
    // SAFETY: a valid out-pointer; macOS 11 and later.
    if unsafe { pthread_cpu_number_np(&raw mut n) } == 0 {
        u8::try_from(n).unwrap_or(u8::MAX)
    } else {
        u8::MAX
    }
}
/// Neither is read on Windows, whose game build has no frame trace hooks beyond these.
#[cfg(not(unix))]
const fn thread_cpu_ns() -> u64 {
    0
}
/// WebAssembly has no way to ask which core a thread runs on.
#[cfg(any(not(unix), target_family = "wasm"))]
const fn cpu_number() -> u8 {
    u8::MAX
}
#[cfg(all(unix, not(target_vendor = "apple"), not(target_family = "wasm")))]
fn cpu_number() -> u8 {
    // SAFETY: no arguments.
    u8::try_from(unsafe { libc::sched_getcpu() }).unwrap_or(u8::MAX)
}

fn push(kind: u8, t: u64, a: u64, b: u64) {
    let Some(tr) = TRACE.get() else { return };
    let i = tr.next.fetch_add(1, Ordering::Relaxed);
    if i >= CAP {
        return;
    }
    let slot = &tr.recs[i];
    // SAFETY: index i was claimed by this thread alone, and nobody reads the record before
    // `ready` is set below.
    unsafe { *slot.rec.get() = (kind, cpu_number(), t, a, b) };
    slot.ready.store(1, Ordering::Release);
}

/// Whether the window is being recorded, moving armed to recording when it opens.
fn recording() -> bool {
    match state() {
        3 => true,
        2 if WINDOW.load(Ordering::Relaxed) == 1 => {
            STATE.store(3, Ordering::Relaxed);
            true
        }
        _ => false,
    }
}

/// Nanoseconds on the trace's clock (0 while it is off).
pub fn now() -> u64 {
    TRACE.get().map_or(0, |tr| {
        u64::try_from(tr.base.elapsed().as_nanos()).unwrap_or(0)
    })
}

/// The main thread at its frame end (the frame limiter's entry).
pub fn aph_ftr_main_frame() {
    if recording() {
        push(
            b'M',
            now(),
            thread_cpu_ns(),
            WAIT_NS.load(Ordering::Relaxed),
        );
    }
}

/// A native SPU job run on a lane, recorded when it ends (`L t_ns cpu end_ns tag`): which
/// core it finished on and how long it took. `tag` names the job (the caller's constant).
pub struct LaneRun(u64, u64);

/// Starts timing a native job run on this lane; the record is pushed when the guard drops.
pub fn lane_run(tag: u64) -> Option<LaneRun> {
    recording().then(|| LaneRun(now(), tag))
}

impl Drop for LaneRun {
    fn drop(&mut self) {
        push(b'L', self.0, now(), self.1);
    }
}

/// One of the game's SPU job waits on the main thread ended after `ns`.
pub fn aph_ftr_wait(ns: u64) {
    WAIT_NS.fetch_add(ns, Ordering::Relaxed);
}

/// A guest present on the frame clock, `begin_ns` and `end_ns` from [`now`], and the
/// benchmark window's state after it (crate::frame_times).
pub fn present(begin_ns: u64, end_ns: u64, window_state: i32) {
    if STATE.load(Ordering::Relaxed) == 1 {
        return;
    }
    WINDOW.store(window_state, Ordering::Relaxed);
    if recording() {
        push(b'P', begin_ns, end_ns, thread_cpu_ns());
        if window_state == 2 {
            STATE.store(4, Ordering::Relaxed);
            // On a thread of its own: the present thread is the frame clock, and a sleep plus a
            // file write here would be a hitch in the frames after the window. The sleep lets
            // a main-thread record that claimed its slot finish its stores.
            let _ = std::thread::Builder::new()
                .name("frame trace".into())
                .spawn(|| {
                    std::thread::sleep(Duration::from_millis(5));
                    write();
                });
        }
    }
}

fn write() {
    let Some(tr) = TRACE.get() else { return };
    let n = tr.next.load(Ordering::Relaxed).min(CAP);
    let Ok(f) = File::create(&tr.path) else {
        eprintln!("[frame-trace] cannot write {}", tr.path);
        return;
    };
    let mut w = BufWriter::new(f);
    let _ = writeln!(
        w,
        "# aphelion frame trace: M t_ns cpu thread_cpu_ns wait_ns | P t_ns cpu end_ns thread_cpu_ns | L t_ns cpu end_ns job"
    );
    for slot in &tr.recs[..n] {
        if slot.ready.load(Ordering::Acquire) == 0 {
            continue; // claimed by a straggler that has not finished its record
        }
        // SAFETY: `ready` was set (Acquire above) after the record was stored, and nothing
        // writes a slot twice.
        let (kind, cpu, t, a, b) = unsafe { *slot.rec.get() };
        let _ = writeln!(w, "{} {t} {cpu} {a} {b}", char::from(kind));
    }
    let _ = w.flush();
    eprintln!("[frame-trace] wrote {n} records to {}", tr.path);
}
