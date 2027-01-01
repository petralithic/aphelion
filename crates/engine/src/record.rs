//! The replay recorder: `APH_RECORD` writes runs of SPU job functions for the replay
//! benchmarks ([`crate::replay`] has the format, docs/replay-benchmarks.md how to use it).
//!
//! The lifter wraps each recorded function (games/acit/rust/acit-lift, `patch_record`): with
//! [`g_aph_record`] non-zero it calls [`aph_record_begin`] first, which decides whether to
//! keep this run and if so snapshots the local store and registers; while the run is kept,
//! the runtime's transfer hook ([`on_xfer`]) notes every GET, PUT and lock-line command the SPU
//! thread makes and its channel hook ([`on_chan`]) the channel reads,
//! and [`aph_record_end`] snapshots the exit state and appends the run to the job's file.
//! Whatever path runs the function (lifted code or a Rust kernel) is what gets recorded.
//!
//! `APH_JOB_TIME` (same job names) times every run of those functions instead, nothing
//! recorded: wall time, instructions and cycles a run, `[aph-jobtime]` every 4,096 runs.
//!
//! Switches (read once): `APH_RECORD` the jobs, separated by `,` or `+` (`bounds`, `xform`,
//! `collide`, `bp-start`, `bp-ring`, `bp-cmd`, `np-cmd`, `tie`, `prerender`, `vtx`, `vtx-xf`,
//! `vtx-cull`, or `all`); `APH_RECORD_DIR` where the files go (default `replay`, relative to
//! the game's working directory); `APH_RECORD_RUNS` the most runs per job (3000);
//! `APH_RECORD_MB` the most megabytes per job file (400); `APH_RECORD_GAP_MS` the least time
//! between two kept runs of a job (20, so a route run's samples spread over the route).

use std::cell::RefCell;
use std::ffi::c_void;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use perihelion_runtime::spu::ls::LS_SIZE;

use crate::coll_trace::{self, trace};
use crate::replay::{self, Job, Regs, Xfer};

use crate::bridge::{aph_chan_hook_set, aph_xfer_hook_set};

/// -1 until the switches are read, then 0 (off: the wrappers skip the recorder) or 1. The
/// lifted wrappers read it with a relaxed atomic load: it only gates whether they call in.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static g_aph_record: AtomicI32 = AtomicI32::new(-1);

struct Config {
    jobs: [bool; Job::ALL.len()],
    dir: PathBuf,
    max_runs: u32,
    max_bytes: u64,
    gap_ns: u64,
}

fn env_num(k: &str, default: u64) -> u64 {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn config() -> &'static Config {
    static C: OnceLock<Config> = OnceLock::new();
    C.get_or_init(|| {
        let want = std::env::var("APH_RECORD").unwrap_or_default();
        let jobs = Job::ALL.map(|j| {
            want.split([',', '+'])
                .any(|w| w.trim() == j.name() || w.trim() == "all")
        });
        let c = Config {
            jobs,
            dir: std::env::var_os("APH_RECORD_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| "replay".into()),
            max_runs: env_num("APH_RECORD_RUNS", 3000) as u32,
            max_bytes: env_num("APH_RECORD_MB", 400) << 20,
            gap_ns: env_num("APH_RECORD_GAP_MS", 20) * 1_000_000,
        };
        let on = c.jobs.iter().any(|&j| j) || timed_jobs().iter().any(|&j| j) || trace().is_some();
        if on {
            let _ = writeln!(
                std::io::stderr(),
                "[aph-record] recording {want} into {}",
                c.dir.display()
            );
        }
        g_aph_record.store(on as i32, Ordering::Relaxed);
        c
    })
}

/// Whether the lifted job functions are recorded, timed or traced, which needs them to run.
pub fn on() -> bool {
    match g_aph_record.load(Ordering::Relaxed) {
        -1 => {
            config();
            g_aph_record.load(Ordering::Relaxed) != 0
        }
        n => n != 0,
    }
}

/// One job's file and counters.
struct Slot {
    /// When the last kept run started (ns from [`epoch`]).
    last: AtomicU64,
    full: AtomicBool,
    out: Mutex<Option<Out>>,
}

struct Out {
    file: File,
    /// The first run's entry local store: what later runs' entry states are stored against.
    base: Box<[u8; LS_SIZE]>,
    runs: u32,
    bytes: u64,
}

static SLOTS: [Slot; Job::ALL.len()] = [const {
    Slot {
        last: AtomicU64::new(0),
        full: AtomicBool::new(false),
        out: Mutex::new(None),
    }
}; Job::ALL.len()];

fn epoch() -> Instant {
    static E: OnceLock<Instant> = OnceLock::new();
    *E.get_or_init(Instant::now)
}

/// The run this thread is recording.
struct Active {
    id: u32,
    ctx: usize,
    ls: *const u8,
    entry_ls: Box<[u8; LS_SIZE]>,
    entry_regs: Regs,
    xfers: Vec<Xfer>,
    chans: Vec<(u32, u32)>,
    start: Instant,
}

/// How long a run can be active before a new one on the same thread replaces it (ns).
const NESTED_NS: u128 = 2_000_000_000;

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

/// The runtime's transfer hook: notes the GETs and PUTs of the run this thread records.
extern "C" fn on_xfer(spu: *const c_void, cmd: u32, lsa: u32, ea: u32, size: u32) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ACTIVE.with(|a| {
            let Ok(mut a) = a.try_borrow_mut() else {
                return;
            };
            let Some(a) = a.as_mut().filter(|a| a.ctx == spu as usize) else {
                return;
            };
            let mask = LS_SIZE as u32 - 1;
            let data = (0..size)
                // SAFETY: the context's local store, masked, on its own thread.
                .map(|k| unsafe { *a.ls.add((lsa.wrapping_add(k) & mask) as usize) })
                .collect::<Vec<u8>>();
            a.xfers.push(Xfer {
                put: cmd & 0x40 == 0,
                lsa: lsa & mask,
                ea,
                data: data.into(),
            });
        })
    }));
}

/// The runtime's channel hook: notes the channel reads of the run this thread records, all but
/// the tag ones (MFC_RdTagMask, MFC_RdTagStat, MFC_RdListStallStat), which a replay answers
/// itself with every transfer done.
extern "C" fn on_chan(spu: *const c_void, channel: u32, value: u32) {
    if matches!(channel, 12 | 24 | 25) {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ACTIVE.with(|a| {
            let Ok(mut a) = a.try_borrow_mut() else {
                return;
            };
            if let Some(a) = a.as_mut().filter(|a| a.ctx == spu as usize) {
                a.chans.push((channel, value));
            }
        })
    }));
}

/// # Safety
/// `ls` is [`LS_SIZE`] bytes and `gpr` 128 registers, this SPU thread's.
unsafe fn read_state(ls: *const u8, gpr: *const [u32; 4]) -> (Box<[u8; LS_SIZE]>, Regs) {
    let mut b = replay::zeroed_ls();
    // SAFETY: the caller's contract.
    unsafe {
        std::ptr::copy_nonoverlapping(ls, b.as_mut_ptr(), LS_SIZE);
        (b, std::ptr::read(gpr as *const Regs))
    }
}

/// Whether to record this run of job `id`: 1 to record it (the wrapper then calls
/// [`aph_record_end`] after the function), 0 not to.
///
/// # Safety
/// `ctx` is the SPU context, `ls` its local store and `gpr` its registers, on its thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_record_begin(
    id: i32,
    ctx: *mut c_void,
    ls: *const u8,
    gpr: *const [u32; 4],
    int_enable: u32,
) -> i32 {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let c = config();
        if let Some(job) = Job::from_id(id as u32).filter(|j| !c.jobs[j.id() as usize])
            && timed_begin(job)
        {
            return 1;
        }
        if let Some(job) = traced(id) {
            // SAFETY: the caller's contract.
            unsafe { coll_trace::begin(job, ctx as usize, ls, gpr) };
            return 1;
        }
        let Some(job) = Job::from_id(id as u32).filter(|j| c.jobs[j.id() as usize]) else {
            return 0;
        };
        // With interrupts on the function can stop partway: those runs aren't replayable. The
        // sound programs are the exception: their job manager calls them with interrupts on.
        let slot = &SLOTS[job.id() as usize];
        let stops = int_enable != 0 && !matches!(job, Job::Synth | Job::Reverb);
        if stops || slot.full.load(Ordering::Relaxed) {
            return 0;
        }
        // A recorded function called inside a run this thread is recording (B9B580's update
        // handler inside its start) runs unrecorded: the outer run already holds its transfers.
        // A run left active for longer than NESTED_NS is one the SPU stopped inside, replaced below.
        let nested = ACTIVE.with(|a| {
            a.borrow()
                .as_ref()
                .is_some_and(|a| a.start.elapsed().as_nanos() < NESTED_NS)
        });
        if nested {
            return 0;
        }
        let now = epoch().elapsed().as_nanos() as u64;
        let last = slot.last.load(Ordering::Relaxed);
        if last != 0 && now < last + c.gap_ns {
            return 0;
        }
        // One thread wins each slot; the others run unrecorded.
        if slot
            .last
            .compare_exchange(last, now.max(1), Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return 0;
        }
        static HOOK: std::sync::Once = std::sync::Once::new();
        // SAFETY: installs a hook that only reads this thread's recording state.
        HOOK.call_once(|| unsafe {
            aph_xfer_hook_set(on_xfer);
            aph_chan_hook_set(on_chan);
        });
        // SAFETY: the caller's contract.
        let (entry_ls, entry_regs) = unsafe { read_state(ls, gpr) };
        // A run before this one that never ended (the SPU stopped inside it) is dropped here.
        ACTIVE.with(|a| {
            *a.borrow_mut() = Some(Active {
                id: job.id(),
                ctx: ctx as usize,
                ls,
                entry_ls,
                entry_regs,
                xfers: Vec::new(),
                chans: Vec::new(),
                start: Instant::now(),
            })
        });
        1
    }));
    r.unwrap_or(0)
}

/// The collision job functions [`coll_trace`] times, when it's on and the job isn't recorded.
fn traced(id: i32) -> Option<Job> {
    Job::from_id(id as u32).filter(|&j| {
        trace().is_some()
            && matches!(j, Job::BpCmd | Job::NpCmd | Job::Collide)
            && !config().jobs[j.id() as usize]
    })
}

/// After a recorded run: appends it to the job's file. `pending` is non-zero when the function
/// left through a cross-function transfer still to run, which isn't a whole run: dropped.
///
/// # Safety
/// As for [`aph_record_begin`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_record_end(
    id: i32,
    ls: *const u8,
    gpr: *const [u32; 4],
    pending: i32,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if timed_end(id as u32) {
            return;
        }
        if let Some(job) = traced(id) {
            coll_trace::end(job);
            return;
        }
        let Some(a) = ACTIVE.with(|a| a.borrow_mut().take()) else {
            return;
        };
        let game_ns = a.start.elapsed().as_nanos() as u64;
        if a.id != id as u32 || pending != 0 {
            return;
        }
        // SAFETY: the caller's contract.
        let (exit_ls, exit_regs) = unsafe { read_state(ls, gpr) };
        let job = Job::from_id(a.id).unwrap();
        let c = config();
        let slot = &SLOTS[job.id() as usize];
        let mut out = slot.out.lock().unwrap_or_else(|p| p.into_inner());
        if out.is_none() {
            let path = job.file(&c.dir);
            let opened = std::fs::create_dir_all(&c.dir).and_then(|_| {
                let mut f = File::create(&path)?;
                f.write_all(&replay::header(job))?;
                Ok(f)
            });
            match opened {
                Ok(file) => {
                    *out = Some(Out {
                        file,
                        base: a.entry_ls.clone(),
                        runs: 0,
                        bytes: 0,
                    })
                }
                Err(e) => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "[aph-record] {}: {e}; not recording {}",
                        path.display(),
                        job.name()
                    );
                    slot.full.store(true, Ordering::Relaxed);
                    return;
                }
            }
        }
        let o = out.as_mut().unwrap();
        let zero;
        let base: &[u8; LS_SIZE] = if o.runs == 0 {
            zero = replay::zeroed_ls();
            &zero
        } else {
            &o.base
        };
        let rec = replay::encode(
            game_ns,
            base,
            &a.entry_regs,
            &a.entry_ls,
            &a.xfers,
            &a.chans,
            &exit_regs,
            &exit_ls,
        );
        if o.runs >= c.max_runs || o.bytes + rec.len() as u64 > c.max_bytes {
            slot.full.store(true, Ordering::Relaxed);
            let _ = writeln!(
                std::io::stderr(),
                "[aph-record] {}: done, {} runs, {} MB",
                job.name(),
                o.runs,
                o.bytes >> 20
            );
            return;
        }
        // One write a run, so a game that exits mid-route leaves whole runs behind.
        if o.file.write_all(&rec).is_err() {
            slot.full.store(true, Ordering::Relaxed);
            return;
        }
        o.runs += 1;
        o.bytes += rec.len() as u64;
        if o.runs.is_power_of_two() || o.runs.is_multiple_of(500) {
            let _ = writeln!(
                std::io::stderr(),
                "[aph-record] {}: {} runs, {} MB",
                job.name(),
                o.runs,
                o.bytes >> 20
            );
        }
    }));
}

// ---- APH_JOB_TIME: time the recorded functions' runs in the game, without recording ----
//
// `APH_JOB_TIME=tie,prerender` (job names as for APH_RECORD, or `all`): every run of those
// functions is timed through the same wrappers, with nothing copied, and every 4,096 runs of a
// job `[aph-jobtime]` prints its mean wall time, instructions and cycles a run (from the
// thread's own counters, `thread_selfcounts`, on Apple), so the effective clock and IPC of the
// lane that ran it show whether a job is slow in the game for its code, its core or its clock.

/// Per job: runs, wall ns, instructions, cycles.
static TIMED: [[AtomicU64; 4]; Job::ALL.len()] =
    [const { [const { AtomicU64::new(0) }; 4] }; Job::ALL.len()];

/// Runs between two `[aph-jobtime]` lines of a job.
const TIMED_EVERY: u64 = 4096;

thread_local! {
    /// The run this thread is timing: job, start, instructions and cycles at the start.
    static TIMING: std::cell::Cell<Option<(u32, Instant, [u64; 2])>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(target_vendor = "apple")]
unsafe extern "C" {
    /// libsystem_kernel: this thread's counters; kind 1 fills (instructions, cycles).
    fn thread_selfcounts(kind: i32, buf: *mut c_void, size: usize) -> i32;
}

/// This thread's (instructions, cycles) so far, or zeros where the counters aren't there.
pub fn counts() -> [u64; 2] {
    #[cfg(target_vendor = "apple")]
    {
        let mut c = [0u64; 2];
        // SAFETY: kind 1 writes two u64s into a buffer of that size.
        if unsafe { thread_selfcounts(1, c.as_mut_ptr().cast(), 16) } == 0 {
            return c;
        }
    }
    [0, 0]
}

fn timed_jobs() -> &'static [bool; Job::ALL.len()] {
    static T: OnceLock<[bool; Job::ALL.len()]> = OnceLock::new();
    T.get_or_init(|| {
        let want = std::env::var("APH_JOB_TIME").unwrap_or_default();
        Job::ALL.map(|j| {
            want.split([',', '+'])
                .any(|w| w.trim() == j.name() || w.trim() == "all")
        })
    })
}

/// Starts timing a run of `job` on this thread when APH_JOB_TIME names it.
fn timed_begin(job: Job) -> bool {
    if !timed_jobs()[job.id() as usize] {
        return false;
    }
    TIMING.with(|t| t.set(Some((job.id(), Instant::now(), counts()))));
    true
}

/// Ends the run this thread is timing, if any: adds it to its job's sums.
fn timed_end(id: u32) -> bool {
    let Some((job, start, c0)) = TIMING.with(|t| t.take()) else {
        return false;
    };
    if job != id {
        return true;
    }
    let ns = start.elapsed().as_nanos() as u64;
    let c1 = counts();
    let s = &TIMED[job as usize];
    let n = s[0].fetch_add(1, Ordering::Relaxed) + 1;
    s[1].fetch_add(ns, Ordering::Relaxed);
    s[2].fetch_add(c1[0].wrapping_sub(c0[0]), Ordering::Relaxed);
    s[3].fetch_add(c1[1].wrapping_sub(c0[1]), Ordering::Relaxed);
    if n.is_multiple_of(TIMED_EVERY) {
        let [n, ns, ins, cyc] = s.each_ref().map(|a| a.load(Ordering::Relaxed) as f64);
        let name = Job::from_id(job).map_or("?", |j| j.name());
        let _ = writeln!(
            std::io::stderr(),
            "[aph-jobtime] {name}: {n:.0} runs, {:.1} us a run, {:.2} M instructions, {:.2} M cycles, IPC {:.2}, {:.2} GHz while running",
            ns / n / 1e3,
            ins / n / 1e6,
            cyc / n / 1e6,
            ins / cyc.max(1.0),
            cyc / ns.max(1.0),
        );
    }
    true
}
