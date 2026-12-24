//! Built-in benchmark (`APH_BENCHMARK=1`), on every platform and both game versions.
//!
//! Was games/acit/game/benchmark.cpp. The game boots straight to the main menu, presses Cross
//! (Continue, so it loads the latest save), waits for the level to come up, then strafes left and
//! right for two minutes and times every frame. The result goes to `benchmark.txt` next to
//! settings.txt (or the file the launcher names in `APH_BENCHMARK_RESULT`) and the game quits.
//! Saves are never touched: the run plays from a copy of the save folder (`PS3_HDD0_HOME_ROOT`,
//! which both 1.00 and update 1.20 read their saves through).
//!
//! It drives the same pieces the headless test runner does: the `PAD_FILE` scripted pad (real
//! controllers and touch controls are ignored while it runs), [`crate::frame_times`] for the frame
//! intervals, and the runtime's `cellKbInit` hook, since the game sets the keyboard up again once
//! a level is playable. Average FPS and the 1% and 0.1% lows are worked out the way the runner
//! does: the lows are the average frame rate over the slowest 1% and 0.1% of frames.

use std::ffi::{c_char, c_int, c_void};
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SECONDS: u64 = 120;
const LEAD: u64 = 10;

unsafe extern "C" {
    /// The runtime's `cellKbInit` hook (libs/input/cellKb.c), read with acquire ordering.
    static g_kb_init_hook: AtomicPtr<c_void>;
    /// Leaves without running exit handlers, while the game's threads still run.
    fn _Exit(code: c_int) -> !;
}

/// The launcher looks for this text in the game program before it offers a benchmark run
/// (crates/launcher-gui store launch): an older build would ignore `APH_BENCHMARK` and play from
/// the real saves. [`setup`] reads it, so no linker drops it. Version 2: the result
/// goes to the file the launcher names in `APH_BENCHMARK_RESULT`.
#[unsafe(no_mangle)]
#[used]
#[allow(non_upper_case_globals)]
pub static acit_feature_benchmark: [u8; 24] = *b"APH-FEATURE:benchmark-2\0";

static MENU: AtomicBool = AtomicBool::new(false);
static KB_INITS: AtomicU32 = AtomicU32::new(0);
static DONE: AtomicBool = AtomicBool::new(false);

/// Whether `APH_BENCHMARK=1` (read once).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("APH_BENCHMARK")
            .is_some_and(|v| v.as_encoded_bytes().first() == Some(&b'1'))
    })
}

/// The run is over and its result written: the frame clock quits.
pub fn done() -> bool {
    DONE.load(Ordering::Acquire)
}

/// The main menu is open (acit/front_end.rs, after PRESS START is skipped).
pub fn acit_benchmark_menu_open() {
    if on() {
        MENU.store(true, Ordering::Release);
    }
}

extern "C" fn on_kb_init() {
    KB_INITS.fetch_add(1, Ordering::Release);
}

/// A run holds an exclusive lock on its folder's `.acit-benchmark-live` for as long as the game
/// is running, and the system lets it go when the process ends, however it ends. A later run
/// removes a folder only when it can take that lock itself.
fn live_lock(p: &Path) -> Option<File> {
    let mut o = OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(0);
        o.open(p).ok()
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o644);
        let f = o.open(p).ok()?;
        // SAFETY: flock on a descriptor this function owns.
        (unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(f)
    }
    #[cfg(not(any(unix, windows)))]
    {
        o.open(p).ok()
    }
}

/// The run's files, fixed by [`setup`].
struct Run {
    result: PathBuf,
    pad: PathBuf,
    frames: PathBuf,
}

static RUN: OnceLock<Run> = OnceLock::new();
/// This run's lock, held until the process ends.
static LIVE: OnceLock<File> = OnceLock::new();

fn write_result(result: &Path, text: &str) {
    let _ = fs::write(result, text);
    eprint!("[benchmark] {text}");
}

/// Before the game starts: write the failed result and leave.
fn fail_setup(result: &Path, why: &str) -> ! {
    write_result(result, &format!("failed: {why}\n"));
    // SAFETY: _Exit ends the process at once.
    unsafe { _Exit(1) }
}

/// Writes the result and lets main() leave the way it does when the window is closed. If its
/// loop is not pumping for some reason, leaves anyway once the result is written.
fn finish(run: &Run, text: &str) -> ! {
    write_result(&run.result, text);
    DONE.store(true, Ordering::Release);
    std::thread::sleep(Duration::from_secs(20));
    // SAFETY: _Exit ends the process at once.
    unsafe { _Exit(0) }
}

fn wait_for(done: impl Fn() -> bool, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    while !done() {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

impl Run {
    fn pad(&self, line: &str) {
        let _ = fs::write(&self.pad, format!("{line}\n"));
    }

    fn pad_consumed(&self) -> bool {
        fs::metadata(&self.pad).is_ok_and(|m| m.len() == 0)
    }
}

/// Average FPS and the 1% and 0.1% lows (the frame rate over the slowest 1% and 0.1% of frames).
#[allow(clippy::cast_precision_loss)]
fn report(intervals: &[u64]) -> String {
    let mut sorted = intervals.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    let total: u64 = sorted.iter().sum();
    let (k1, k01) = (n.div_ceil(100), n.div_ceil(1000));
    let tail1: u64 = sorted[n - k1..].iter().sum();
    let tail01: u64 = sorted[n - k01..].iter().sum();
    format!(
        "average {:.1} FPS, 1% low {:.1} FPS, 0.1% low {:.1} FPS, {n} frames in {:.1} s\n",
        n as f64 * 1e9 / total as f64,
        k1 as f64 * 1e9 / tail1 as f64,
        k01 as f64 * 1e9 / tail01 as f64,
        total as f64 / 1e9
    )
}

/// Checks the finished frame timing against its record and works out the result.
fn evaluate(meta: &str, frames: &str) -> Result<String, &'static str> {
    // frame_times marks a recording it couldn't write whole complete:false.
    if !meta.contains("\"complete\":true") {
        return Err("failed: the frame timing was cut short\n");
    }
    let mut lines = 0u64;
    let mut intervals = Vec::new();
    for ns in frames
        .split_ascii_whitespace()
        .map_while(|w| w.parse::<u64>().ok())
    {
        lines += 1;
        if ns != 0 {
            intervals.push(ns);
        }
    }
    let count = meta.find("\"interval_count\":").map(|at| {
        let rest = &meta[at + 17..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        rest[..digits].parse::<u64>().unwrap_or(0)
    });
    if count != Some(lines) {
        return Err("failed: the frame timing file doesn't match its record\n");
    }
    if intervals.len() < 100 {
        return Err("failed: too few frames were timed\n");
    }
    Ok(report(&intervals))
}

fn run_benchmark(run: &Run) -> ! {
    if !wait_for(|| MENU.load(Ordering::Acquire), Duration::from_secs(300)) {
        finish(run, "failed: the main menu never opened\n");
    }
    std::thread::sleep(Duration::from_secs(10));
    let inits = KB_INITS.load(Ordering::Acquire);
    run.pad("0x4000"); // Cross on Continue
    if !wait_for(
        || KB_INITS.load(Ordering::Acquire) > inits,
        Duration::from_secs(300),
    ) {
        finish(run, "failed: no level came up after Continue\n");
    }
    std::thread::sleep(Duration::from_secs(10));

    let _ = fs::write(
        with_suffix(&run.frames, ".request"),
        format!("{SECONDS} {LEAD}\n"),
    );
    let meta = with_suffix(&run.frames, ".meta");
    let end = Instant::now() + Duration::from_secs(SECONDS + LEAD + 60);
    let mut left = true;
    while !meta.exists() {
        if Instant::now() >= end {
            run.pad("0 1 128 128 128 128");
            finish(run, "failed: the frame timing never finished\n");
        }
        if run.pad_consumed() {
            run.pad(if left {
                "0 24 64 128 128 128"
            } else {
                "0 24 192 128 128 128"
            });
            left = !left;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    run.pad("0 1 128 128 128 128");
    let m = fs::read(&meta)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let frames = fs::read_to_string(&run.frames).unwrap_or_default();
    match evaluate(&m, &frames) {
        Ok(text) => finish(run, &text),
        Err(why) => finish(run, why),
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    s.into()
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// `std::filesystem::weakly_canonical`: the longest existing prefix resolved, the rest appended.
fn weakly_canonical(p: &Path) -> PathBuf {
    let p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut base = p.as_path();
    let mut rest = Vec::new();
    loop {
        if let Ok(c) = fs::canonicalize(base) {
            return rest
                .iter()
                .rev()
                .fold(c, |acc: PathBuf, part| acc.join(part));
        }
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                base = parent;
            }
            _ => return p,
        }
    }
}

/// Copies a folder tree, following links as `std::filesystem::copy(recursive)` does.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    for e in fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if fs::metadata(&src)?.is_dir() {
            fs::create_dir(&dst)?;
            copy_tree(&src, &dst)?;
        } else {
            fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Where the saves are, in the runtime's order (cellSaveData.c save_root): `PS3_HDD0_HOME_ROOT`,
/// then `PS3_HDD0_ROOT/home`, then `PS3_GAMEDATA_ROOT` (or ./gamedata) `/dev_hdd0/home`.
fn save_home() -> PathBuf {
    env_path("PS3_HDD0_HOME_ROOT")
        .or_else(|| env_path("PS3_HDD0_ROOT").map(|h| h.join("home")))
        .unwrap_or_else(|| {
            env_path("PS3_GAMEDATA_ROOT")
                .unwrap_or_else(|| "./gamedata".into())
                .join("dev_hdd0")
                .join("home")
        })
}

/// Removes earlier runs' folders, only when this mode made them (the marker) and no game holds
/// them: a run still going in another game window, even one stopped in a debugger for days,
/// keeps its lock and its files.
fn sweep_old_runs(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for d in entries.flatten() {
        let p = d.path();
        if !d.file_type().is_ok_and(|t| t.is_dir())
            || !d
                .file_name()
                .as_encoded_bytes()
                .starts_with(b"benchmark-run-")
            || !p.join(".acit-benchmark-run").exists()
            || !p.join(".acit-benchmark-live").exists()
        {
            continue;
        }
        let Some(other) = live_lock(&p.join(".acit-benchmark-live")) else {
            continue;
        };
        drop(other);
        let _ = fs::remove_dir_all(&p);
    }
}

fn set_env(key: &str, value: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: called from the boot before the game starts its threads (setup).
    unsafe { std::env::set_var(key, value) };
}

/// From the boot, once every platform has read its settings and before the game starts.
pub fn setup() {
    if !on() {
        return;
    }
    // SAFETY: reads the marker so no linker drops it.
    if unsafe { std::ptr::read_volatile(acit_feature_benchmark.as_ptr().cast::<c_char>()) } == 0 {
        return;
    }
    let dir = env_path("APH_SETTINGS_FILE")
        .and_then(|s| s.parent().map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    // The launcher names a result file per run. Run by hand, it goes beside settings.txt.
    let result = env_path("APH_BENCHMARK_RESULT").unwrap_or_else(|| dir.join("benchmark.txt"));

    // Each run works in a new folder of its own: the scripted pad, the frame timing and the copy
    // of the saves it plays from. A save home inside one of these is refused.
    let from = save_home();
    let real = weakly_canonical(&from);
    let stem = weakly_canonical(&dir).join("benchmark-run-");
    if real
        .as_os_str()
        .as_encoded_bytes()
        .starts_with(stem.as_os_str().as_encoded_bytes())
    {
        fail_setup(
            &result,
            &format!(
                "the saves are in {}, a benchmark run's copy; set the real save folder",
                real.display()
            ),
        );
    }
    sweep_old_runs(&dir);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let run_dir = dir.join(format!("benchmark-run-{stamp}"));
    if fs::create_dir(&run_dir).is_err() {
        fail_setup(
            &result,
            &format!(
                "could not make a new folder for the run at {}",
                run_dir.display()
            ),
        );
    }
    match live_lock(&run_dir.join(".acit-benchmark-live")) {
        Some(f) => {
            let _ = LIVE.set(f);
        }
        None => fail_setup(
            &result,
            &format!("could not lock the run's folder {}", run_dir.display()),
        ),
    }
    let _ = fs::write(
        run_dir.join(".acit-benchmark-run"),
        "made by APH_BENCHMARK\n",
    );
    let copy = run_dir.join("home");
    if fs::create_dir(&copy).is_err() {
        fail_setup(&result, &format!("could not make {}", copy.display()));
    }
    // Without a full copy the run could reach the real saves: stop before the game starts.
    if from.is_dir()
        && let Err(e) = copy_tree(&from, &copy)
    {
        fail_setup(
            &result,
            &format!("could not copy the saves to {} ({e})", copy.display()),
        );
    }
    set_env("PS3_HDD0_HOME_ROOT", &copy);

    let run = Run {
        result,
        pad: run_dir.join("pad.txt"),
        frames: run_dir.join("frames.txt"),
    };
    run.pad("");
    set_env("PAD_FILE", &run.pad);
    set_env("PAD_IGNORE_REAL", "1");
    set_env("APH_FRAME_INTERVALS", &run.frames);
    set_env("APH_SKIP_INTRO", "1");
    set_env("APH_SKIP_PRESS_START", "1");
    // SAFETY: the hook is a plain function pointer the runtime loads with acquire ordering.
    unsafe { g_kb_init_hook.store(on_kb_init as *mut c_void, Ordering::Release) };
    eprintln!(
        "[benchmark] on: {SECONDS} s of strafing after the level loads, saves from a copy in {}",
        copy.display()
    );
    let run = RUN.get_or_init(|| run);
    std::thread::spawn(move || run_benchmark(run));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected strings are benchmark.cpp's `report()` output for the same intervals.
    #[test]
    fn report_matches_the_old_numbers() {
        // 990 frames at 16 ms and 10 at 50 ms: the slowest 1% is the ten 50 ms frames.
        let mut v = vec![16_000_000u64; 990];
        v.extend([50_000_000; 10]);
        assert_eq!(
            report(&v),
            "average 61.2 FPS, 1% low 20.0 FPS, 0.1% low 20.0 FPS, 1000 frames in 16.3 s\n"
        );
        // A PCG-style sequence of 8 to 38 ms frames.
        let mut x = 12345u64;
        let v: Vec<u64> = (0..7213)
            .map(|_| {
                x = x
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                8_000_000 + (x >> 33) % 30_000_000
            })
            .collect();
        assert_eq!(
            report(&v),
            "average 43.4 FPS, 1% low 26.4 FPS, 0.1% low 26.3 FPS, 7213 frames in 166.1 s\n"
        );
    }

    #[test]
    fn evaluate_checks_the_record() {
        let frames = "0\n".to_string() + &"16000000\n".repeat(150);
        let meta = |n: usize, c: bool| crate::frame_times::meta_json(n, 0, 1, c);
        assert!(
            evaluate(&meta(151, true), &frames)
                .unwrap()
                .contains("150 frames")
        );
        assert_eq!(
            evaluate(&meta(150, true), &frames),
            Err("failed: the frame timing file doesn't match its record\n")
        );
        assert_eq!(
            evaluate(&meta(151, false), &frames),
            Err("failed: the frame timing was cut short\n")
        );
        assert_eq!(
            evaluate(&meta(51, true), &"16000000\n".repeat(51)),
            Err("failed: too few frames were timed\n")
        );
    }

    #[test]
    fn weakly_canonical_keeps_missing_tails() {
        let tmp = fs::canonicalize(std::env::temp_dir()).unwrap();
        assert_eq!(
            weakly_canonical(&tmp.join("no-such-dir/x")),
            tmp.join("no-such-dir/x")
        );
    }
}
