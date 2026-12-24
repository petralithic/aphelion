//! The device side: a CPU-time timer on every thread of the game, the SIGPROF handler, the
//! profiler thread and its files.

use crate::labels::{HintThreads, Labels, MAIN_TID};
use crate::report::{Host, PcInfo, Reporter};
use crate::ring::Ring;
use std::ffi::{CStr, c_char, c_int, c_ulong, c_void};
use std::os::unix::ffi::OsStrExt;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};
use std::time::{Duration, Instant};

/// Samples kept: two windows of 16 busy threads.
const CAP: usize = 1 << 19;
/// A sample per 2 ms of a thread's CPU time.
const PERIOD_NS: libc::c_long = 2_000_000;
const WINDOW_S: f64 = 30.0;

unsafe extern "C" {
    fn cellGcm_flip_request_count() -> u32;
    /// The engine's Android launch (boot/android/threads.rs): the small cores, low priority.
    fn acit_background_thread(name: *const c_char);
    /// libc++abi.
    fn __cxa_demangle(
        name: *const c_char,
        buf: *mut c_char,
        len: *mut usize,
        status: *mut c_int,
    ) -> *mut c_char;
}

static RING: OnceLock<Ring> = OnceLock::new();
static LABELS: Labels = Labels::new();
/// Guards every [`Labels::announce`] and the hint session's thread list. Held for bounded
/// copies only.
static THREADS: Mutex<HintThreads> = Mutex::new(HintThreads { tids: Vec::new() });

fn threads() -> MutexGuard<'static, HintThreads> {
    THREADS.lock().unwrap_or_else(|p| p.into_inner())
}

/// the engine's Android log pump (boot/android), as host threads are named: kept for the profiler, and the busy ones go into the
/// hint session.
///
/// # Safety
/// `name` is null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_perf_thread(tid: c_ulong, name: *const c_char) {
    if tid == 0 || name.is_null() {
        return;
    }
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    LABELS.announce(tid as i32, name, &mut threads());
}

/// The PPU main thread's id, once announced (crates/companion's stats).
#[unsafe(no_mangle)]
pub extern "C" fn acit_main_tid() -> c_int {
    MAIN_TID.load(Ordering::Relaxed)
}

fn now_us() -> u64 {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000
}

type HintReport = unsafe extern "C" fn(*mut c_void, i64) -> c_int;

/// Performance hints (ADPF, Android 13+): the game's busy threads go into one APerformanceHint
/// session with a 16.7 ms target, made again when more of them have started (taking the list
/// once, 600 flips in, left out every SPU lane where a menu flips fast, 2026-12-22), and each
/// frame reports how long it took, so the CPU governor clocks for 60 fps instead of guessing from bursts. Loaded with
/// dlsym: API 29-32 devices run this APK without these newer APIs.
struct Hint {
    flips: u32,
    at: u64,
    /// The threads in the session, and when they were last looked at.
    tids: Vec<i32>,
    looked_at: u64,
    failed: bool,
    clock_at: u64,
    session: *mut c_void,
    report: Option<HintReport>,
}

// The session pointer is only used under HINT's lock.
unsafe impl Send for Hint {}

static HINT: Mutex<Hint> = Mutex::new(Hint {
    flips: 0,
    at: 0,
    tids: Vec::new(),
    looked_at: 0,
    failed: false,
    clock_at: 0,
    session: std::ptr::null_mut(),
    report: None,
});

unsafe fn sym<T>(lib: *mut c_void, name: &CStr) -> Option<T> {
    let p = unsafe { libc::dlsym(lib, name.as_ptr()) };
    // SAFETY: the caller names a T that is a function pointer of the symbol's signature.
    (!p.is_null()).then(|| unsafe { std::mem::transmute_copy(&p) })
}

/// The pad poll (aph_companion_step), once per call: a new guest flip ends a frame.
#[unsafe(no_mangle)]
pub extern "C" fn acit_hint_tick() {
    // Another pad thread is already reporting this frame.
    let mut h = match HINT.try_lock() {
        Ok(h) => h,
        Err(TryLockError::Poisoned(p)) => p.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    if h.failed {
        return;
    }
    let f = unsafe { cellGcm_flip_request_count() };
    if f == h.flips {
        return;
    }
    let t = now_us();
    let dt = if h.at != 0 { t.wrapping_sub(h.at) } else { 0 };
    h.flips = f;
    h.at = t;
    if t.wrapping_sub(h.looked_at) >= LOOK_US {
        h.looked_at = t;
        let tids =
            threads().live(|t| std::path::Path::new(&format!("/proc/self/task/{t}")).exists());
        if tids.len() < 2 {
            return;
        }
        if tids != h.tids {
            renew(&mut h, tids);
        }
        if h.failed {
            return;
        }
    }
    if dt > 0
        && dt < 1_000_000
        && !h.session.is_null()
        && let Some(report) = h.report
    {
        unsafe { report(h.session, dt as i64 * 1000) };
    }
    // Every 30 s: each core's clock and the GPU's, to see whether the hints raise them (the
    // 2026-12-06 profile had the big cores at 0.88-1.67 GHz while frames took 27-43 ms).
    if t.wrapping_sub(h.clock_at) >= 30_000_000 {
        h.clock_at = t;
        let read = |p: &str| std::fs::read_to_string(p).ok()?.trim().parse::<i64>().ok();
        log(&crate::report::clocks_line(read, dt));
    }
}

/// How often the hint tick looks for threads that started or ended.
const LOOK_US: u64 = 3_000_000;

/// A session over `tids` in place of the one there was, which stays when a new one is refused.
fn renew(h: &mut Hint, tids: Vec<i32>) {
    if std::env::var_os("APH_PERF_HINTS").is_some_and(|v| v.as_bytes().first() == Some(&b'0')) {
        h.failed = true;
        return;
    }
    type GetManager = unsafe extern "C" fn() -> *mut c_void;
    type CreateSession = unsafe extern "C" fn(*mut c_void, *const i32, usize, i64) -> *mut c_void;
    type CloseSession = unsafe extern "C" fn(*mut c_void);
    // SAFETY: libandroid's functions by name with the NDK's signatures; the session is closed
    // once, by its only holder.
    let made = unsafe {
        let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
        let mut find = || {
            if lib.is_null() {
                return None;
            }
            let mgr = sym::<GetManager>(lib, c"APerformanceHint_getManager")?();
            h.report = sym::<HintReport>(lib, c"APerformanceHint_reportActualWorkDuration");
            h.report?;
            let create = sym::<CreateSession>(lib, c"APerformanceHint_createSession")?;
            let new =
                (!mgr.is_null()).then(|| create(mgr, tids.as_ptr(), tids.len(), 16_666_667))?;
            (!new.is_null()).then_some(new)
        };
        let new = find();
        if let Some(new) = new {
            let old = std::mem::replace(&mut h.session, new);
            if !old.is_null()
                && let Some(close) = sym::<CloseSession>(lib, c"APerformanceHint_closeSession")
            {
                close(old);
            }
        }
        new.is_some()
    };
    log(&crate::report::hint_threads_line(made, &tids, |t| {
        LABELS.get(t).map(|n| n.to_string_lossy().into_owned())
    }));
    h.failed = h.session.is_null();
    h.tids = tids;
}

fn gettid() -> i32 {
    unsafe { libc::syscall(libc::SYS_gettid) as i32 }
}

#[cfg(target_arch = "aarch64")]
unsafe fn pc_of(uc: *mut c_void) -> u64 {
    unsafe { (*uc.cast::<libc::ucontext_t>()).uc_mcontext.pc }
}

#[cfg(target_arch = "x86_64")]
unsafe fn pc_of(uc: *mut c_void) -> u64 {
    unsafe { (*uc.cast::<libc::ucontext_t>()).uc_mcontext.gregs[libc::REG_RIP as usize] as u64 }
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
unsafe fn pc_of(_: *mut c_void) -> u64 {
    0
}

extern "C" fn on_sample(_: c_int, _: *mut libc::siginfo_t, uc: *mut c_void) {
    unsafe {
        let errno = libc::__errno();
        let saved = *errno;
        if let Some(ring) = RING.get() {
            ring.record(pc_of(uc), gettid());
        }
        *errno = saved;
    }
}

/// Arms a timer for every thread of the process (but this one) and drops the gone ones.
fn scan(me: i32, armed: &mut Vec<(i32, libc::timer_t)>) {
    let live: Vec<i32> = std::fs::read_dir("/proc/self/task")
        .map(|d| {
            d.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
                .filter(|&t| t > 0)
                .collect()
        })
        .unwrap_or_default();
    armed.retain(|&(tid, t)| {
        let keep = live.contains(&tid);
        if !keep {
            unsafe { libc::timer_delete(t) };
        }
        keep
    });
    for &tid in &live {
        if tid == me || armed.iter().any(|a| a.0 == tid) {
            continue;
        }
        unsafe {
            let mut sev: libc::sigevent = std::mem::zeroed();
            sev.sigev_notify = libc::SIGEV_THREAD_ID;
            sev.sigev_signo = libc::SIGPROF;
            sev.sigev_notify_thread_id = tid;
            // That thread's CPU-time clock.
            let clock = ((!(tid as u32) << 3) | 6) as libc::clockid_t;
            let mut t: libc::timer_t = std::ptr::null_mut();
            if libc::timer_create(clock, &mut sev, &mut t) != 0 {
                continue;
            }
            let mut its: libc::itimerspec = std::mem::zeroed();
            its.it_interval.tv_nsec = PERIOD_NS;
            its.it_value.tv_nsec = PERIOD_NS;
            libc::timer_settime(t, 0, &its, std::ptr::null_mut());
            armed.push((tid, t));
        }
    }
}

/// The exported name of a symbol: demangled, without its parameter list.
fn symbol_name(sname: &CStr) -> String {
    let mut status = 0;
    let dm = unsafe {
        __cxa_demangle(
            sname.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut status,
        )
    };
    let mut name = if status == 0 && !dm.is_null() {
        unsafe { CStr::from_ptr(dm) }.to_string_lossy().into_owned()
    } else {
        sname.to_string_lossy().into_owned()
    };
    unsafe { libc::free(dm.cast()) };
    if let Some(paren) = name.find('(').filter(|&p| p > 0) {
        name.truncate(paren);
    }
    name
}

struct Device;

impl Host for Device {
    fn thread_name(&mut self, tid: i32) -> String {
        if let Some(label) = LABELS.get(tid) {
            return label.to_string_lossy().into_owned();
        }
        let comm = std::fs::read(format!("/proc/self/task/{tid}/comm")).unwrap_or_default();
        let comm = String::from_utf8_lossy(&comm[..comm.len().min(63)]);
        let s = comm.trim_end_matches(['\n', ' ']);
        if s.is_empty() {
            format!("(ended) {tid}")
        } else {
            s.to_owned()
        }
    }

    fn pc_info(&mut self, pc: u64) -> PcInfo {
        let mut w = PcInfo::default();
        let mut di: libc::Dl_info = unsafe { std::mem::zeroed() };
        if unsafe { libc::dladdr(pc as *const c_void, &mut di) } != 0 && !di.dli_fbase.is_null() {
            if !di.dli_fname.is_null() {
                let f = unsafe { CStr::from_ptr(di.dli_fname) }.to_bytes();
                let file = f.rsplit(|&b| b == b'/').next().unwrap_or(f);
                w.lib = String::from_utf8_lossy(file).into_owned();
            }
            w.base = di.dli_fbase as u64;
            if !di.dli_sname.is_null() {
                w.name = symbol_name(unsafe { CStr::from_ptr(di.dli_sname) });
            }
        }
        w
    }

    fn clocks(&mut self) -> String {
        let mut out = String::new();
        for cpu in 0..12 {
            let Ok(s) = std::fs::read_to_string(format!(
                "/sys/devices/system/cpu/cpufreq/policy{cpu}/scaling_cur_freq"
            )) else {
                continue;
            };
            let khz: f64 = s.trim().parse().unwrap_or(0.0);
            let sep = if out.is_empty() { "" } else { ", " };
            out.push_str(&format!("{sep}cpu{cpu} {:.2} GHz", khz / 1e6));
        }
        if out.is_empty() {
            "not readable".into()
        } else {
            out
        }
    }
}

fn write_atomic(path: &str, text: &str) {
    let tmp = format!("{path}.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn log(line: &str) {
    use std::io::Write;
    let _ = std::io::stderr().write_all(line.as_bytes());
}

fn run(ring: &'static Ring, path: String) {
    let me = gettid();
    unsafe { acit_background_thread(c"profiler".as_ptr()) };
    let raw_path = match path.rfind('.') {
        Some(dot) => format!("{}_raw.txt", &path[..dot]),
        None => path.clone(),
    };
    let mut rep = Reporter::new(Device);
    let mut armed = Vec::new();
    let mut t0 = Instant::now();
    let mut from = ring.tickets();
    let mut flips0 = unsafe { cellGcm_flip_request_count() };
    let mut window = 1;
    // New threads get a timer every other second.
    let mut scan_now = true;
    loop {
        if scan_now {
            scan(me, &mut armed);
        }
        scan_now = !scan_now;
        std::thread::sleep(Duration::from_secs(1));
        let t = Instant::now();
        let secs = (t - t0).as_secs_f64();
        if secs < WINDOW_S {
            continue;
        }
        let to = ring.tickets();
        let flips = unsafe { cellGcm_flip_request_count() };
        let start = if to.wrapping_sub(from) > ring.capacity() {
            to.wrapping_sub(ring.capacity())
        } else {
            from
        };
        let w = rep.report(
            window,
            ring.read(start, to).map(|s| (s.tid, s.pc)),
            secs,
            flips.wrapping_sub(flips0),
        );
        log(&w.line);
        write_atomic(&path, &w.profile);
        write_atomic(&raw_path, &w.raw);
        window += 1;
        from = to;
        flips0 = flips;
        t0 = t;
    }
}

/// the Android launch (crates/engine/src/boot/android): only with APH_PROFILE=1 (launcher > Diagnostics > Performance
/// profile), a sample per 2 ms of each thread's CPU time and a report every 30 s in
/// `<files_dir>/profile.txt`.
///
/// # Safety
/// `files_dir` is a NUL-terminated path.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_profiler_start(files_dir: *const c_char) {
    if std::env::var_os("APH_PROFILE").is_none_or(|v| v.as_bytes().first() != Some(&b'1')) {
        return;
    }
    let Some(ring) = Ring::zeroed(CAP) else {
        return;
    };
    if RING.set(ring).is_err() {
        return; // already on
    }
    let ring = RING.get().unwrap();
    let path = format!(
        "{}/profile.txt",
        unsafe { CStr::from_ptr(files_dir) }.to_string_lossy()
    );
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction =
            on_sample as extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) as usize;
        sa.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
        libc::sigemptyset(&mut sa.sa_mask);
        if libc::sigaction(libc::SIGPROF, &sa, std::ptr::null_mut()) != 0 {
            return;
        }
    }
    let msg = format!("[prof] sampling profiler on: a report every {WINDOW_S:.0} s in {path}\n");
    if std::thread::Builder::new()
        .spawn(move || run(ring, path))
        .is_ok()
    {
        log(&msg);
    }
}
