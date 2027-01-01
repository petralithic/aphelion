//! The game's log on Android: stdout and stderr go through a pipe that one thread drains, a block
//! per read (a byte per read was a syscall per character, and a writer blocks once the pipe is
//! full), into log.txt when the launcher's Logging is on, else logcat (tag "acit"). The lines that
//! announce host threads name them on the way ([`super::threads::named`]). Every run also writes
//! `runs/run-<date>-<time>.txt`, so the log the launcher sends says how the game ran without a
//! cable or a guess: the first 800 lines whole (device, driver, settings, boot), then the lines a
//! diagnosis reads and the thread stacks after a stall, each with the seconds since start; the 3 newest runs are kept.

use super::plan;
use std::ffi::{CString, c_char, c_int};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::Path;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Instant;

const RUN_HEAD_LINES: u32 = 800;
/// The lines after a stall kept whole: every thread's stack.
const STALL_LINES: u32 = 400;
/// A run log past this is cut to its start and its newest lines.
const RUN_MAX_BYTES: u64 = 8 << 20;
const RUN_KEEPS: [usize; 2] = [512 << 10, 4 << 20];

struct RunLog {
    file: File,
    lines: u32,
    /// Up to this line everything is kept.
    whole: u32,
    bytes: u64,
    t0: Instant,
}

impl RunLog {
    /// Cuts the file; when that fails, the next try comes after as many bytes again.
    fn trim(&mut self) {
        self.bytes = 0;
        let Some(path) = run_log() else { return };
        let Ok(all) = std::fs::read(&path) else {
            return;
        };
        let keep = plan::trimmed(&all, RUN_KEEPS[0], RUN_KEEPS[1]);
        // Beside it, then over it: the old file stays whole if this one ends early.
        let new = path.with_extension("new");
        if std::fs::write(&new, &keep).is_ok()
            && std::fs::rename(&new, &path).is_ok()
            && let Ok(file) = File::options().append(true).open(&path)
        {
            self.file = file;
            self.bytes = keep.len() as u64;
        }
    }
}

struct Sinks {
    run: Option<RunLog>,
    /// log.txt while the launcher's Logging is on; else logcat.
    file: Option<File>,
}

static SINKS: Mutex<Sinks> = Mutex::new(Sinks {
    run: None,
    file: None,
});
/// This run's file in `runs`.
static RUN: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);

/// This run's log, for the player to save.
pub fn run_log() -> Option<std::path::PathBuf> {
    RUN.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

static PUMP: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

fn sinks() -> std::sync::MutexGuard<'static, Sinks> {
    SINKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

unsafe extern "C" {
    fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}
const ANDROID_LOG_INFO: c_int = 4;

/// Opens this run's log in `<base>/runs`, after deleting all but the 2 newest earlier ones.
pub fn open_run_log(base: &Path) {
    let dir = base.join("runs");
    let _ = std::fs::create_dir(&dir);
    let mut old: Vec<_> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("run-") && n.contains(".txt"))
        .collect();
    old.sort(); // run-YYYYMMDD-HHMMSS.txt: oldest first
    for n in old.iter().take(old.len().saturating_sub(2)) {
        let _ = std::fs::remove_file(dir.join(n));
    }
    // SAFETY: time and localtime_r into a zeroed tm.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&raw const now, &raw mut tm);
        tm
    };
    let name = format!(
        "run-{:04}{:02}{:02}-{:02}{:02}{:02}.txt",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    );
    let path = dir.join(name);
    if let Ok(file) = File::create(&path) {
        *RUN.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(path);
        sinks().run = Some(RunLog {
            file,
            lines: 0,
            whole: RUN_HEAD_LINES,
            bytes: 0,
            t0: Instant::now(),
        });
    }
}

/// A line to the run log, log.txt or logcat. Lines from the pump itself are written here, past
/// the pipe it drains, which a write to stderr could fill and block on.
pub fn direct(line: &str) {
    let mut s = sinks();
    if let Some(r) = s.run.as_mut() {
        if r.bytes > RUN_MAX_BYTES {
            r.trim();
        }
        r.lines += 1;
        if line.contains("[stall]") {
            r.whole = r.whole.max(r.lines + STALL_LINES);
        }
        if r.lines <= r.whole || plan::run_log_wants(line) {
            let text = format!("{:7.1} {line}\n", r.t0.elapsed().as_secs_f64());
            if r.file.write_all(text.as_bytes()).is_ok() {
                r.bytes += text.len() as u64;
            }
        }
    }
    if let Some(f) = s.file.as_mut() {
        let _ = writeln!(f, "{line}");
    } else {
        let text = CString::new(line.replace('\0', " ")).unwrap_or_default();
        // SAFETY: NUL-terminated tag and text.
        unsafe { __android_log_write(ANDROID_LOG_INFO, c"acit".as_ptr(), text.as_ptr()) };
    }
}

fn pumped(line: &[u8], to_file: bool) {
    let line = String::from_utf8_lossy(line);
    if let Some(a) = plan::announcement(&line) {
        super::threads::announced(a);
    }
    // The runtime logs every allocation; logcat gets those only in log.txt.
    if to_file || !line.contains("sys_memory] allocate") {
        direct(&line);
    }
}

/// Starts draining `read` into the sinks (`file`: log.txt, or None for logcat). False when the
/// thread could not start; then nothing is written to `file`.
pub fn start_pump(read: OwnedFd, file: Option<File>) -> bool {
    let to_file = file.is_some();
    sinks().file = file;
    let started = std::thread::Builder::new()
        .name("log pump".into())
        .spawn(move || {
            let mut pipe = File::from(read);
            let mut line = Vec::with_capacity(1024);
            let mut chunk = [0u8; 4096];
            loop {
                let got = match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                for &c in &chunk[..got] {
                    if c != b'\n' && line.len() < 1023 {
                        line.push(c);
                        continue;
                    }
                    pumped(&line, to_file);
                    line.clear();
                    if c != b'\n' {
                        line.push(c);
                    }
                }
            }
            if !line.is_empty() {
                direct(&String::from_utf8_lossy(&line));
            }
        });
    match started {
        Ok(h) => {
            *PUMP
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(h);
            true
        }
        Err(_) => {
            sinks().file = None;
            false
        }
    }
}

/// The log so far, written out before a fatal message box: stdout and stderr go to /dev/null
/// (other game threads can still write during startup, so their descriptors stay valid until the
/// process exits) and the pump drains what the pipe holds, then ends.
pub fn drain() {
    crate::boot::sys::flush_all();
    let mut pump = PUMP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(h) = pump.take() else { return };
    // SAFETY: plain descriptor calls; the duplicates keep 1 and 2 open.
    let closed = unsafe {
        let sink = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if sink < 0 {
            *pump = Some(h);
            return;
        }
        let ok = libc::dup2(sink, 1) >= 0 && libc::dup2(sink, 2) >= 0;
        libc::close(sink);
        ok
    };
    if !closed {
        *pump = Some(h);
        return;
    }
    let _ = h.join();
    if let Some(f) = sinks().file.as_mut() {
        let _ = f.flush();
    }
}

/// stdout and stderr into the pump (or, if it can't start, straight into log.txt).
pub fn redirect(log_txt: Option<&Path>) {
    let file = log_txt.and_then(|p| File::create(p).ok());
    let mut fds = [0; 2];
    // SAFETY: pipe into a two-int array.
    let piped = unsafe { libc::pipe(fds.as_mut_ptr()) } == 0;
    let mut pumping = false;
    if piped {
        // SAFETY: both ends are new descriptors this function owns.
        let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        if start_pump(read, file.as_ref().and_then(|f| f.try_clone().ok())) {
            pumping = true;
            // SAFETY: dup2 onto stdout and stderr, then line buffering for C's stdio.
            unsafe {
                use std::os::fd::AsRawFd;
                libc::dup2(write.as_raw_fd(), 1);
                libc::dup2(write.as_raw_fd(), 2);
                line_buffered();
            }
            if let Ok(label) = std::env::var("APH_BUILD_LABEL") {
                crate::boot::sys::err(&format!("[android] {label}\n"));
            }
        }
    }
    if !pumping && let (Some(f), Some(_)) = (file, log_txt) {
        // No pump: write log.txt directly.
        use std::os::fd::AsRawFd;
        // SAFETY: dup2 onto stdout and stderr; `f` stays open through the duplicates.
        unsafe {
            libc::dup2(f.as_raw_fd(), 1);
            libc::dup2(f.as_raw_fd(), 2);
            line_buffered();
        }
    }
}

/// C's stdout and stderr line-buffered, as a pipe or a file would otherwise make them
/// block-buffered.
unsafe fn line_buffered() {
    unsafe extern "C" {
        static stdout: *mut libc::FILE;
        static stderr: *mut libc::FILE;
    }
    // SAFETY: bionic's standard streams, before anything else writes to them.
    unsafe {
        libc::setvbuf(stdout, std::ptr::null_mut(), libc::_IOLBF, 0);
        libc::setvbuf(stderr, std::ptr::null_mut(), libc::_IOLBF, 0);
    }
}

/// `aph_android_drain_startup_log()`: [`drain`] for main.cpp's shader prepare.
#[unsafe(no_mangle)]
pub extern "C" fn aph_android_drain_startup_log() {
    drain();
}
