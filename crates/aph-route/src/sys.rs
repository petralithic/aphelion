//! Process, signal and file helpers shared by the runner and the route driver.
//!
//! The only `unsafe` in the tool is here: libc calls for signals, process groups, `flock`,
//! `statvfs`, the local clock and the host CPU ticks. Each wrapper documents what it relies on.

use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Set by SIGINT or SIGTERM. Read with SeqCst everywhere; it only ever goes false to true.
pub static CANCEL: AtomicBool = AtomicBool::new(false);
/// The process group of the game, once the runner starts it, so the signal handler can stop
/// it at once and it cannot outlive a runner that is killed outright after the signal.
pub static CHILD_GROUP: AtomicI32 = AtomicI32::new(0);
/// Set by the owner-play watcher before it stops the game: a run it cut short is never
/// recorded as a finished A/B round.
pub static STEPPING_ASIDE: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    // Only async-signal-safe work: two atomics and kill(2).
    CANCEL.store(true, Ordering::SeqCst);
    let group = CHILD_GROUP.load(Ordering::SeqCst);
    if group > 0 {
        // SAFETY: kill is async-signal-safe and takes plain integers.
        unsafe { libc::kill(-group, libc::SIGTERM) };
    }
}

pub fn install_handlers() {
    for sig in [libc::SIGINT, libc::SIGTERM] {
        let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        // SAFETY: the handler only touches atomics and calls kill(2).
        assert_ne!(unsafe { libc::signal(sig, handler) }, libc::SIG_ERR);
    }
    watch_owner_play();
}

/// Under agentq (0.5.71+), `AGENTQ_OWNER_PLAYING_FILE` exists while the owner plays a game
/// agentq didn't start. A run then steps aside: the game is stopped and aph-route exits 75,
/// which jobs submitted with `--requeue-on 75` turn into a requeue, so a paused game doesn't
/// hold gigabytes of memory while the owner plays (2026-12-08: 8-22 s freezes in the owner's
/// game while a suspended A/B held its RAM). Finished A/B rounds are kept (`ab` resume state).
fn watch_owner_play() {
    let Some(flag) = std::env::var_os("AGENTQ_OWNER_PLAYING_FILE") else {
        return;
    };
    let flag = std::path::PathBuf::from(flag);
    thread::spawn(move || {
        loop {
            if flag.exists() {
                eprintln!(
                    "aph-route: the owner started playing; stopping this run for a requeue (exit 75)"
                );
                STEPPING_ASIDE.store(true, Ordering::SeqCst);
                let group = CHILD_GROUP.load(Ordering::SeqCst);
                if group > 0 {
                    kill_group(group, libc::SIGTERM);
                    for _ in 0..50 {
                        if absent(group) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                    kill_group(group, libc::SIGKILL);
                }
                std::process::exit(75);
            }
            thread::sleep(Duration::from_secs(2));
        }
    });
}

/// Sends `sig` to every process in `group`.
pub fn kill_group(group: i32, sig: i32) {
    // SAFETY: plain integer arguments; a stale group only yields ESRCH.
    unsafe { libc::kill(-group, sig) };
}

/// True once no process is left in `group`.
pub fn absent(group: i32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    let r = unsafe { libc::kill(-group, 0) };
    r < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Tries to take an exclusive, non-blocking `flock` on `file`. The lock goes with the file.
pub fn try_lock_exclusive(file: &fs::File) -> bool {
    // SAFETY: the descriptor stays open for the call; flock takes integers only.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// Free KiB available to unprivileged users on the volume holding `path` (df's "Available").
pub fn free_kib(path: &Path) -> u64 {
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: statvfs is plain old data; zeroed is a valid initial value.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c is a valid NUL-terminated path and st is a valid out pointer.
    assert_eq!(
        unsafe { libc::statvfs(c.as_ptr(), &mut st) },
        0,
        "statvfs {}",
        path.display()
    );
    st.f_bavail as u64 * st.f_frsize as u64 / 1024
}

/// Local wall-clock time as HH:MM:SS (what `date +%T` prints).
pub fn local_hms() -> String {
    // SAFETY: time with a null pointer only returns the time; localtime_r writes into tm.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
    }
}

/// Local date and time, `YYYY-MM-DD HH:MM:SS`.
pub fn local_date_time() -> String {
    // SAFETY: as in local_hms.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        format!(
            "{}-{:02}-{:02} {:02}:{:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

/// `sysctl -n NAME`, trimmed.
pub fn sysctl(name: &str) -> String {
    Command::new("/usr/sbin/sysctl")
        .args(["-n", name])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default()
}

unsafe extern "C" {
    /// libSystem's `mach_host_self` (libc marks its binding deprecated in favour of the mach2
    /// crate; the symbol itself is stable).
    fn mach_host_self() -> libc::mach_port_t;
}

/// The machine's CPU ticks since boot, all cores together, per state (user, system, idle,
/// nice). Two readings a few seconds apart give the share of the machine in use over just
/// those seconds ([`busy_cores`]), unlike the load average, which lags a minute behind.
pub fn cpu_ticks() -> Option<[u32; 4]> {
    static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
    // SAFETY: mach_host_self takes nothing and returns a send right to the host port; it is
    // fetched once and kept for the process's life.
    let host = *HOST.get_or_init(|| unsafe { mach_host_self() });
    let mut info = libc::host_cpu_load_info {
        cpu_ticks: [0; libc::CPU_STATE_MAX as usize],
    };
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    // SAFETY: `info` is a host_cpu_load_info, HOST_CPU_LOAD_INFO_COUNT integers long, and
    // `count` says so; the kernel writes at most that many.
    let r = unsafe {
        libc::host_statistics(
            host,
            libc::HOST_CPU_LOAD_INFO,
            (&raw mut info).cast(),
            &raw mut count,
        )
    };
    (r == libc::KERN_SUCCESS).then_some(info.cpu_ticks)
}

/// Cores busy on average between two [`cpu_ticks`] readings, on a machine of `cores`. Each
/// counter is a 32-bit total over all cores, which wraps after weeks of uptime, so the
/// differences wrap too.
pub fn busy_cores(from: [u32; 4], to: [u32; 4], cores: u32) -> Option<f64> {
    let d = |s: libc::c_int| u64::from(to[s as usize].wrapping_sub(from[s as usize]));
    let busy = d(libc::CPU_STATE_USER) + d(libc::CPU_STATE_SYSTEM) + d(libc::CPU_STATE_NICE);
    let total = busy + d(libc::CPU_STATE_IDLE);
    (total > 0).then(|| busy as f64 / total as f64 * f64::from(cores))
}

/// Logical CPUs (`hw.logicalcpu`), at least 1.
pub fn logical_cpus() -> u32 {
    sysctl("hw.logicalcpu").parse().unwrap_or(1).max(1)
}

/// `shasum -a 256` style lines ("hex  path\n") for each path, in order.
pub fn hashes(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = String::new();
    for path in paths {
        let bytes = fs::read(path).unwrap_or_else(|e| panic!("hash {}: {e}", path.display()));
        for b in Sha256::digest(&bytes) {
            write!(out, "{b:02x}").unwrap();
        }
        writeln!(out, "  {}", path.display()).unwrap();
    }
    out.into_bytes()
}

/// Nanoseconds since the last keyboard, mouse or trackpad input (IOHIDSystem's HIDIdleTime).
pub fn hid_idle_ns() -> Option<u64> {
    let out = Command::new("/usr/sbin/ioreg")
        .args(["-c", "IOHIDSystem", "-d", "4"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find(|l| l.contains("\"HIDIdleTime\""))
        .and_then(|l| l.rsplit('=').next())
        .and_then(|v| v.trim().parse().ok())
}

/// The GPU's utilization in percent (IOAccelerator's "Device Utilization %"), all processes;
/// `None` when ioreg has no reading.
pub fn gpu_util_pct() -> Option<u64> {
    let out = Command::new("/usr/sbin/ioreg")
        .args(["-r", "-d", "1", "-c", "IOAccelerator"])
        .output()
        .ok()?;
    parse_gpu_util(&String::from_utf8_lossy(&out.stdout))
}

/// The busiest accelerator's "Device Utilization %" in ioreg's text: with more than one, the
/// first listed may be the idle one.
pub fn parse_gpu_util(text: &str) -> Option<u64> {
    let key = "\"Device Utilization %\"=";
    text.match_indices(key)
        .filter_map(|(at, _)| {
            let digits: String = text[at + key.len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse::<u64>().ok()
        })
        .max()
}

/// True while someone is on a call or the camera or microphone is in use, where the optional
/// `~/.local/bin/av-busy` can tell.
pub fn av_busy() -> bool {
    Command::new(home().join(".local/bin/av-busy"))
        .arg("--quiet")
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME"))
}

/// Where the test driver keeps its builds, game runs and test saves: `APH_DEV_DIR`, else
/// `~/Library/Caches/aphelion-dev`. Resolved when it is a symlink, so logs and comparisons see
/// one path.
pub fn dev_dir() -> PathBuf {
    resolved(
        std::env::var_os("APH_DEV_DIR")
            .filter(|d| !d.is_empty())
            .map_or_else(|| home().join("Library/Caches/aphelion-dev"), PathBuf::from),
    )
}

/// `path` with its symlinks resolved, or as it is when it doesn't exist yet.
pub fn resolved(path: PathBuf) -> PathBuf {
    fs::canonicalize(&path).unwrap_or(path)
}

/// agentq, a job queue some machines run heavy work through: on PATH or in `~/.local/bin`.
/// Everything here works without it.
pub fn agentq() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain([home().join(".local/bin")])
        .map(|d| d.join("agentq"))
        .find(|p| p.is_file())
}

/// True if a process whose name matches the extended regex `pattern` exactly is running.
pub fn pgrep_exact(pattern: &str) -> bool {
    Command::new("/usr/bin/pgrep")
        .args(["-xq", pattern])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Whether a process named by `pattern` (as [`pgrep_exact`]) is running rather than stopped. A
/// game agentq has paused (SIGSTOP, state T) draws no CPU or GPU, so it does not keep a measured
/// run from starting; before 2026-12-20 such a game sent every exclusive A/B back to the queue
/// (exit 75) for as long as its job stayed paused.
pub fn game_running(pattern: &str) -> bool {
    let pids = pgrep_exact_pids(pattern);
    if pids.is_empty() {
        return false;
    }
    let list = pids
        .iter()
        .map(i32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    Command::new("/bin/ps")
        .args(["-o", "stat=", "-p", &list])
        .output()
        .map_or(true, |o| {
            any_not_stopped(&String::from_utf8_lossy(&o.stdout))
        })
}

/// Whether any `ps -o stat=` line is a state other than stopped (T).
fn any_not_stopped(stats: &str) -> bool {
    stats
        .lines()
        .map(str::trim)
        .any(|st| !st.is_empty() && !st.starts_with('T'))
}

/// The pids of the processes whose names match the extended regex `pattern` exactly.
pub fn pgrep_exact_pids(pattern: &str) -> Vec<i32> {
    Command::new("/usr/bin/pgrep")
        .args(["-x", pattern])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .filter_map(|p| p.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Rechecks agentq's measured used-RAM ceiling (pressure is reported, not gated). The caller
/// already holds its queue slot; this is a recheck, not a reservation. The raw status and the
/// parsed numbers go to `log_root`. Without agentq nothing is checked.
pub fn memory_admitted(log_root: &Path) -> bool {
    let Some(agentq) = agentq() else {
        eprintln!("Memory not checked: agentq isn't installed");
        return true;
    };
    let out = Command::new(agentq)
        // `--full`: agentq 0.5.56 trimmed plain `status` to 8 KB and it no longer carries
        // `max_memory_percent`, so every run read as refused (2026-12-05).
        .args(["status", "--full"])
        .stdin(Stdio::null())
        .output()
        .expect("agentq status");
    assert!(out.status.success(), "agentq status failed");
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stem = format!(
        "status-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    );
    fs::write(log_root.join(format!("{stem}.json")), &out.stdout).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("agentq status JSON");
    let used = v["memory"]["used_percent"].as_f64();
    let ceiling = v["max_memory_percent"].as_f64();
    let pressure = v["memory"]["pressure_level"].as_f64();
    let (Some(used), Some(ceiling), Some(pressure)) = (used, ceiling, pressure) else {
        panic!("missing measured admission data in agentq status");
    };
    assert!((0.0..=100.0).contains(&used) && ceiling > 0.0 && ceiling <= 100.0);
    assert!(
        [1.0, 2.0, 4.0].contains(&pressure),
        "pressure level {pressure}"
    );
    let line = format!(
        "Measured admission: used_ram_percent={used:.3} ceiling_percent={ceiling:.3} pressure_level={pressure} (reported separately)"
    );
    eprintln!("{line}");
    fs::write(log_root.join(format!("{stem}.log")), format!("{line}\n")).unwrap();
    used < ceiling
}

struct Owned {
    child: Child,
    group: i32,
    settled: bool,
}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.settled {
            kill_group(self.group, libc::SIGKILL);
            let _ = self.child.wait();
        }
    }
}

/// Runs `cmd` in its own process group with stdout and stderr to `log`, for at most `seconds`,
/// and returns its exit code (124 on timeout, 130 when cancelled). The group is gone on return.
pub fn run_logged(cmd: &mut Command, log: &Path, seconds: u64) -> i32 {
    assert!(!log.exists());
    fs::write(log.with_extension("command.txt"), format!("{cmd:?}\n")).unwrap();
    if CANCEL.load(Ordering::SeqCst) {
        return 130;
    }
    let output = fs::File::create(log).unwrap();
    cmd.process_group(0);
    let child = cmd
        .stdout(Stdio::from(output.try_clone().unwrap()))
        .stderr(Stdio::from(output))
        .spawn()
        .unwrap();
    let group = child.id() as i32;
    let mut owned = Owned {
        child,
        group,
        settled: false,
    };
    let start = Instant::now();
    let code = loop {
        if let Some(s) = owned.child.try_wait().unwrap() {
            break s.code().unwrap_or(-1);
        }
        let interrupted = CANCEL.load(Ordering::SeqCst);
        if interrupted || start.elapsed() > Duration::from_secs(seconds) {
            kill_group(group, libc::SIGINT);
            let grace = Instant::now();
            loop {
                if owned.child.try_wait().unwrap().is_some() {
                    break;
                }
                if grace.elapsed() > Duration::from_secs(3) {
                    kill_group(group, libc::SIGKILL);
                    owned.child.wait().unwrap();
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            break if interrupted { 130 } else { 124 };
        }
        thread::sleep(Duration::from_millis(20));
    };
    if !absent(group) {
        kill_group(group, libc::SIGKILL);
        for _ in 0..100 {
            if absent(group) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(absent(group), "owned process group survived");
    owned.settled = true;
    code
}

/// Creates `path` as a private directory (mode 0700).
pub fn private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    let m = path.symlink_metadata()?;
    assert!(m.is_dir() && m.mode() & 0o777 == 0o700);
    Ok(())
}

/// True if any process's full command line matches the extended regex `pattern`.
pub fn pgrep_full(pattern: &str) -> bool {
    Command::new("/usr/bin/pgrep")
        .args(["-f", pattern])
        .stdout(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// A process's peak memory footprint (the figure Activity Monitor shows as Memory, the most
/// it has used since it started) and its CPU time so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub peak_footprint: u64,
    /// The footprint now (the same measure, not the lifetime peak).
    pub footprint: u64,
    pub user_ns: u64,
    pub system_ns: u64,
}

/// mach_timebase_info_data_t, declared here because libc's copy is deprecated.
#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_timebase_info(info: *mut Timebase) -> libc::c_int;
}

/// [`Usage`] of a running process, or `None` once it has exited or isn't ours to read.
pub fn usage(pid: i32) -> Option<Usage> {
    let mut ri: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    // SAFETY: proc_pid_rusage fills at most one rusage_info_v4 for RUSAGE_INFO_V4, and `ri` is
    // one, zeroed and writable; it returns nonzero (and writes nothing) for a bad pid.
    let rc = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V4,
            (&mut ri as *mut libc::rusage_info_v4).cast(),
        )
    };
    if rc != 0 {
        return None;
    }
    // ri_user_time and ri_system_time are in mach absolute time units.
    let mut tb = Timebase { numer: 0, denom: 0 };
    // SAFETY: fills the two fields of `tb`, laid out as mach_timebase_info_data_t; it can't
    // fail on macOS.
    unsafe { mach_timebase_info(&mut tb) };
    let ns = |t: u64| (t as u128 * tb.numer as u128 / tb.denom.max(1) as u128) as u64;
    Some(Usage {
        peak_footprint: ri.ri_lifetime_max_phys_footprint,
        footprint: ri.ri_phys_footprint,
        user_ns: ns(ri.ri_user_time),
        system_ns: ns(ri.ri_system_time),
    })
}

/// A Mach-O binary's file size and its `__TEXT` segment size (the code and read-only data the
/// recompiler emits), from `size -m`'s segment lines. `None` for the segment if `size` fails.
pub fn binary_size(path: &Path) -> (u64, Option<u64>) {
    let file = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let text = Command::new("/usr/bin/size")
        .arg("-m")
        .arg(path)
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout).lines().find_map(|l| {
                l.trim()
                    .strip_prefix("Segment __TEXT: ")
                    .and_then(|v| v.split_whitespace().next()?.parse().ok())
            })
        });
    (file, text)
}

/// Removes `path` (a whole tree if it is a directory) as cleanup: already gone is fine, and
/// any other failure is a warning on stderr rather than a panic, so a folder something else
/// removed under a live run (scratch cleanup, say) can't kill the run or the A/B around it.
/// Never follows a symlink: a link is removed, not its target. Returns true if `path` is
/// gone afterwards.
pub fn remove_quietly(path: &Path) -> bool {
    let result = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return true,
        Err(e) => Err(e),
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    };
    match result {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(e) => {
            eprintln!(
                "aph-route: warning: couldn't remove {}: {e}",
                path.display()
            );
            false
        }
    }
}

/// Starts `binary` once with no arguments, stdin, stdout and stderr closed, and returns the
/// seconds until it exits (killed after 60 s). The game prints its usage and exits at the top
/// of `main` without arguments; what this times is macOS's first-run scan of a new file.
pub fn first_exec(binary: &Path) -> f64 {
    let t = Instant::now();
    let Ok(mut child) = Command::new(binary)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return 0.0;
    };
    while t.elapsed() < Duration::from_secs(60) {
        if let Ok(Some(_)) = child.try_wait() {
            return t.elapsed().as_secs_f64();
        }
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    t.elapsed().as_secs_f64()
}

/// One thread of a process: its id, name, and user plus system CPU time so far in ns.
#[derive(Clone, Debug)]
pub struct ThreadTime {
    pub id: u64,
    pub name: String,
    pub cpu_ns: u64,
}

/// From <sys/proc_info.h>, which the libc crate does not export: the list of a process's
/// thread ids (the ids `pthread_threadid_np` and the game log's `hosttid=` give), and one
/// thread's info by that id. (`PROC_PIDLISTTHREADS` lists internal handles instead.)
const PROC_PIDLISTTHREADIDS: libc::c_int = 28;
const PROC_PIDTHREADID64INFO: libc::c_int = 15;

/// Every thread of `pid` with its CPU time, from libproc (no task port, nothing suspended).
/// Empty once the process has exited.
pub fn thread_times(pid: i32) -> Vec<ThreadTime> {
    let mut handles = vec![0u64; 512];
    let bytes = (handles.len() * 8) as i32;
    // SAFETY: the kernel writes at most `bytes` bytes of u64 thread handles into `handles`.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            PROC_PIDLISTTHREADIDS,
            0,
            handles.as_mut_ptr().cast(),
            bytes,
        )
    };
    if n <= 0 {
        return Vec::new();
    }
    handles.truncate(n as usize / 8);
    let size = std::mem::size_of::<libc::proc_threadinfo>() as i32;
    handles
        .into_iter()
        .filter_map(|h| {
            let mut info: libc::proc_threadinfo = unsafe { std::mem::zeroed() };
            // SAFETY: `info` is a plain C struct of exactly `size` bytes; the kernel writes at
            // most that, and nothing for a thread that has exited since the list.
            let r = unsafe {
                libc::proc_pidinfo(pid, PROC_PIDTHREADID64INFO, h, (&raw mut info).cast(), size)
            };
            (r == size).then(|| {
                let name: Vec<u8> = info
                    .pth_name
                    .iter()
                    .take_while(|&&c| c != 0)
                    .map(|&c| c as u8)
                    .collect();
                ThreadTime {
                    id: h,
                    name: String::from_utf8_lossy(&name).into_owned(),
                    // pth_user_time and pth_system_time are in nanoseconds.
                    cpu_ns: info.pth_user_time + info.pth_system_time,
                }
            })
        })
        .collect()
}

/// A process's (parent pid, process group), or `None` once it has exited.
pub fn parent_and_group(pid: i32) -> Option<(i32, i32)> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: `info` is a plain C struct of exactly `size` bytes; the kernel writes at most that.
    let n =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    (n == size).then_some((info.pbi_ppid as i32, info.pbi_pgid as i32))
}

#[cfg(test)]
mod remove_tests {
    use super::remove_quietly;
    use std::fs;

    #[test]
    fn removes_trees_files_and_missing_paths() {
        let root = std::env::temp_dir().join(format!("aph-route-rm-{}", std::process::id()));
        let tree = root.join("tree");
        fs::create_dir_all(tree.join("a/b")).unwrap();
        fs::write(tree.join("a/b/f"), "x").unwrap();
        fs::write(root.join("file"), "x").unwrap();
        assert!(remove_quietly(&tree) && !tree.exists());
        assert!(remove_quietly(&root.join("file")) && !root.join("file").exists());
        // Already gone, twice: no panic, and reported as gone.
        assert!(remove_quietly(&tree));
        assert!(remove_quietly(&root.join("never-there/deeper")));
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn a_link_goes_but_not_its_target() {
        let root = std::env::temp_dir().join(format!("aph-route-rml-{}", std::process::id()));
        fs::create_dir_all(root.join("target")).unwrap();
        fs::write(root.join("target/keep"), "x").unwrap();
        std::os::unix::fs::symlink(root.join("target"), root.join("link")).unwrap();
        assert!(remove_quietly(&root.join("link")));
        assert!(root.join("target/keep").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod gpu_tests {
    use super::parse_gpu_util;

    #[test]
    fn takes_the_busiest_accelerator_and_none_without_a_reading() {
        let two = r#"+-o AGXAcceleratorG13X  <class AGXAcceleratorG13X>
    "PerformanceStatistics" = {"Device Utilization %"=3,"Renderer Utilization %"=2}
+-o AGXAcceleratorG13X  <class AGXAcceleratorG13X>
    "PerformanceStatistics" = {"Device Utilization %"=71,"Tiler Utilization %"=40}"#;
        assert_eq!(parse_gpu_util(two), Some(71));
        assert_eq!(parse_gpu_util(r#""Device Utilization %"=x"#), None);
        assert_eq!(parse_gpu_util(""), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_cores_is_the_busy_share_of_the_machine() {
        // user, system, idle, nice
        assert_eq!(busy_cores([0, 0, 0, 0], [200, 50, 700, 50], 10), Some(3.0));
        assert_eq!(busy_cores([5, 5, 5, 5], [5, 5, 5, 5], 10), None);
        // A counter that wrapped still gives its true difference.
        assert_eq!(
            busy_cores([u32::MAX - 99, 0, u32::MAX - 599, 0], [200, 0, 100, 0], 10),
            Some(3.0)
        );
    }

    #[test]
    fn cpu_ticks_count_up() {
        let a = cpu_ticks().expect("host_statistics");
        // The counters move in scheduler ticks; wait until they have.
        let cores = (0..40)
            .find_map(|_| {
                thread::sleep(Duration::from_millis(100));
                busy_cores(a, cpu_ticks().expect("host_statistics"), logical_cpus())
            })
            .expect("CPU ticks never moved in 4 s");
        assert!((0.0..=f64::from(logical_cpus())).contains(&cores));
    }
}

#[cfg(test)]
mod game_state_tests {
    use super::any_not_stopped;

    #[test]
    fn only_stopped_games_leave_the_gate_open() {
        assert!(!any_not_stopped(""));
        assert!(!any_not_stopped("T\nTs\n"));
        assert!(any_not_stopped("T\nR\n"));
        assert!(any_not_stopped("S+\n"));
    }
}
