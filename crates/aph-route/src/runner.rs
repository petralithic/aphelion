//! The game runner: one private, offscreen, muted game session on a copy of a save.
//!
//! `aph-route headless PROJECT SCRATCH RUN-NAME --player PATH [options]`
//!
//! It makes SCRATCH/RUN-NAME, copies the save into a private HDD there (from owner slot N of
//! PROJECT's profile with `--owner-slot N`, never writing to the profile), starts the game and
//! serves requests written to RUN-NAME/request.txt: `capture`, `input <mask polls lx ly rx ry>`,
//! `rehearse` (150 s of left/right steps with five captures), `benchmark` (120 s of frame-time
//! intervals after a 10 s lead, summarized into metrics.json) and `stop`. On the way out it stops
//! the game's process group, checks the seed and update inputs are unchanged, and removes the
//! private HDD, VFS and caches.

use crate::metrics;
use crate::sys::{self, CANCEL, CHILD_GROUP};
use crate::versions::{self, Version};
use aphelion_frame_profile::threads;
use std::env;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

const SAVE_FILES: [&str; 4] = ["GAME.SAV", "ICON0.PNG", "PARAM.PFD", "PARAM.SFO"];
/// The game needs this much free space on the scratch volume (KiB). A route run writes
/// a few MB and a GPU capture about 1 GB, so 24 GiB keeps the volume above the
/// workstation's 20 GiB line while other projects' scratch comes and goes.
pub(crate) const FLOOR_KIB: u64 = 24 * 1024 * 1024;

struct Game {
    child: Child,
    group: i32,
}

impl Game {
    fn exited(&mut self) -> Option<(String, bool)> {
        match self.child.try_wait() {
            Ok(status) => status.map(|s| (s.to_string(), s.success())),
            Err(e) if e.raw_os_error() == Some(libc::ECHILD) => {
                sys::absent(self.group).then(|| {
                    (
                        "status unavailable after debugger reparenting".into(),
                        false,
                    )
                })
            }
            Err(e) => panic!("game wait: {e}"),
        }
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        if sys::absent(self.group) {
            return;
        }
        sys::kill_group(self.group, libc::SIGTERM);
        for _ in 0..100 {
            if self.exited().is_some() && sys::absent(self.group) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        sys::kill_group(self.group, libc::SIGKILL);
        let _ = self.child.wait();
        for _ in 0..100 {
            if sys::absent(self.group) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(sys::absent(self.group));
    }
}

/// Removes the run's private HDD, VFS, seed copy and caches, keeping logs and captures.
struct PrivateFiles {
    root: PathBuf,
}

impl Drop for PrivateFiles {
    fn drop(&mut self) {
        for name in ["hdd0", "seed", "vfs"] {
            let dir = self.root.join(name);
            if dir.exists() {
                assert!(!dir.is_symlink());
                // Gone between the check and here is fine; anything else must sit in the run.
                if let Ok(real) = dir.canonicalize() {
                    assert_eq!(real.parent(), Some(self.root.as_path()));
                }
                sys::remove_quietly(&dir);
            }
        }
        for name in [
            "frame.ppm",
            "capture.gate",
            "shaders.bin",
            "pipelines.bin",
            "pipeline-list.bin",
        ] {
            let path = self.root.join(name);
            if path.exists() {
                assert!(!path.is_symlink() && path.is_file());
                sys::remove_quietly(&path);
            }
        }
    }
}

fn plain_relative(path: &Path) -> bool {
    path.is_relative() && path.components().all(|c| matches!(c, Component::Normal(_)))
}

/// Converts the renderer's P6 frame dump to a PNG.
fn png(ppm: &Path, dest: &Path) {
    let d = fs::read(ppm).unwrap();
    // Up to 4x internal resolution: 5120x2880 RGB is 44.2 MB.
    assert!(d.len() < 128 * 1024 * 1024);
    let mut parts = d.splitn(4, |b| *b == b'\n');
    assert_eq!(parts.next().unwrap(), b"P6");
    let dims: Vec<usize> = std::str::from_utf8(parts.next().unwrap())
        .unwrap()
        .split_whitespace()
        .map(|v| v.parse().unwrap())
        .collect();
    assert_eq!(dims.len(), 2);
    let (w, h) = (dims[0], dims[1]);
    assert!(w > 0 && h > 0 && w <= 8192 && h <= 8192);
    assert_eq!(parts.next().unwrap(), b"255");
    let rgb = parts.next().unwrap();
    assert_eq!(rgb.len(), w * h * 3);
    assert!(!dest.exists());
    // Written beside the destination and renamed into place, so anything waiting for the
    // capture (the planet tour) never sees a half-written file.
    let part = dest.with_extension("png.part");
    {
        let file = fs::File::create(&part).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(rgb).unwrap();
        writer.finish().unwrap();
    }
    fs::rename(&part, dest).unwrap();
}

fn capture(out: &Path, game: &mut Game, shots: &mut u32) {
    let frame = out.join("frame.ppm");
    let old = fs::metadata(&frame).ok().and_then(|m| m.modified().ok());
    fs::write(out.join("capture.gate"), "capture\n").unwrap();
    let limit = Instant::now();
    let mut ready = false;
    let stop = out.join("stop");
    let stopping = || CANCEL.load(Ordering::SeqCst) || stop.exists();
    while limit.elapsed() < Duration::from_secs(60) {
        if stopping() || game.exited().is_some() {
            break;
        }
        if let Ok(m) = fs::metadata(&frame)
            && m.len() > 100
            && m.modified().ok() != old
        {
            thread::sleep(Duration::from_millis(150));
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    sys::remove_quietly(&out.join("capture.gate"));
    if stopping() {
        return;
    }
    thread::sleep(Duration::from_millis(150));
    assert!(ready, "no fresh GPU frame within 60 seconds");
    *shots += 1;
    let raw = out.join(format!("capture-{shots}.ppm"));
    fs::copy(frame, &raw).unwrap();
    let image = out.join(format!("capture-{shots}.png"));
    png(&raw, &image);
    sys::remove_quietly(&raw);
    println!("Capture {shots}: {}", image.display());
}

/// Records memory, disk and media-player state around the benchmark; true if memory is under
/// agentq's ceiling and the scratch volume is above the game's floor.
fn context(out: &Path, label: &str) -> bool {
    let memory = sys::memory_admitted(&out.join("admission"));
    let kib = sys::free_kib(out);
    fs::write(
        out.join(format!("{label}-disk.log")),
        format!("available_kib={kib}\n"),
    )
    .unwrap();
    let mut cmd = Command::new("/usr/sbin/sysctl");
    cmd.args(["kern.memorystatus_vm_pressure_level", "vm.swapusage"]);
    assert_eq!(
        sys::run_logged(&mut cmd, &out.join(format!("{label}-memory.log")), 10),
        0
    );
    for app in ["mpv", "IINA", "iina-cli"] {
        let mut cmd = Command::new("/usr/bin/pgrep");
        cmd.args(["-x", app]);
        let code = sys::run_logged(&mut cmd, &out.join(format!("{label}-{app}.log")), 10);
        assert!(code == 0 || code == 1);
    }
    memory && kib >= FLOOR_KIB
}

fn field(text: &str, key: &str) -> u64 {
    let marker = format!("\"{key}\":");
    text.split_once(&marker)
        .unwrap()
        .1
        .trim_start()
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

/// The game's steady clock (libc++'s `steady_clock` on Apple is CLOCK_MONOTONIC_RAW), in ns:
/// the clock of the frame-time window's `start_ns` and `end_ns`.
fn steady_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: fills `ts`; CLOCK_MONOTONIC_RAW always exists on macOS.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC_RAW, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// The game's main PPU thread during the benchmark: its id, and (steady clock ns, its user
/// plus system CPU ns) read every runner tick, so its CPU over the exact frame-time window
/// can be interpolated afterwards.
struct MainThread {
    pid: i32,
    tid: u64,
    samples: Vec<(u64, u64)>,
}

impl MainThread {
    /// Finds the thread from the game's `[hosttid] <tid> PPU main thread` log line, or else
    /// as the process's main thread, which runs the primary PPU thread.
    fn find(out: &Path, pid: i32) -> Option<Self> {
        let log = fs::read(out.join("game.log")).unwrap_or_default();
        let tid = threads::ppu_main_tid(&String::from_utf8_lossy(&log))
            .or_else(|| threads::process_main_tid(pid))?;
        let mut m = Self {
            pid,
            tid,
            samples: Vec::with_capacity(4096),
        };
        m.sample();
        (!m.samples.is_empty()).then_some(m)
    }

    fn sample(&mut self) {
        if let Some(t) = threads::thread(self.pid, self.tid) {
            self.samples.push((steady_ns(), t.user + t.system));
        }
    }
}

fn write_metrics(out: &Path, main: Option<&MainThread>) {
    let raw = fs::read_to_string(out.join("intervals-ns.txt")).unwrap();
    let intervals: Vec<u64> = raw.lines().map(|v| v.parse().unwrap()).collect();
    let meta = fs::read_to_string(out.join("intervals-ns.txt.meta")).unwrap();
    assert!(meta.contains("\"complete\":true"));
    assert_eq!(field(&meta, "interval_count"), intervals.len() as u64);
    let r = metrics::summarize(&intervals).unwrap();
    assert_eq!(r.sum_ns, field(&meta, "end_ns") - field(&meta, "start_ns"));
    let resources = context(out, "after-benchmark");
    let (start_ns, end_ns) = (field(&meta, "start_ns"), field(&meta, "end_ns"));
    // The main thread's CPU over the window: per frame, and as a share of the window.
    let main_cpu = main.and_then(|m| metrics::cpu_between(&m.samples, start_ns, end_ns));
    let cpu_ms_per_frame = main_cpu.map(|c| c as f64 / 1e6 / r.sample_count as f64);
    let busy = main_cpu.map(|c| c as f64 / (end_ns - start_ns) as f64);
    let mut json = serde_json::json!({
        "scope": "completed-headless-guest-flip-present-call",
        "numeric_and_resource_checks_passed": resources,
        "gameplay_review_required": true,
        "interval_count": r.sample_count,
        "omitted_intervals": 0,
        "sum_ns": r.sum_ns,
        "tail_1pct_count": r.tail_1pct_count,
        "tail_0_1pct_count": r.tail_0_1pct_count,
        "average_fps": r.average_fps,
        "low_1pct_fps": r.low_1pct_fps,
        "low_0_1pct_fps": r.low_0_1pct_fps,
        "average_frametime_ms": r.average_frametime_ms,
        "tail_1pct_frametime_ms": r.tail_1pct_frametime_ms,
        "tail_0_1pct_frametime_ms": r.tail_0_1pct_frametime_ms,
        "worst_frametime_ms": r.worst_frametime_ms,
        "median_frametime_ms": r.median_frametime_ms,
        "p99_frametime_ms": r.p99_frametime_ms,
        "hitches_over_33ms": r.hitches_33ms,
        "hitches_over_2x_median": r.hitches_2x_median,
    });
    if let (Some(m), Some(ms), Some(b)) = (main, cpu_ms_per_frame, busy) {
        json["main_thread_tid"] = m.tid.into();
        json["main_thread_cpu_ms_per_frame"] = ms.into();
        json["main_thread_busy"] = b.into();
    }
    fs::write(out.join("metrics.json"), format!("{json}\n")).unwrap();
    println!(
        "Aphelion moving FPS avg {:.6}, 1% {:.6}, 0.1% {:.6}; frame times {:.6}/{:.6}/{:.6} ms; p99 {:.3} ms; worst frame {:.1} ms; hitches {} over 33.3 ms, {} over 2x median; resources={resources}; post-scene review required",
        r.average_fps,
        r.low_1pct_fps,
        r.low_0_1pct_fps,
        r.average_frametime_ms,
        r.tail_1pct_frametime_ms,
        r.tail_0_1pct_frametime_ms,
        r.p99_frametime_ms,
        r.worst_frametime_ms,
        r.hitches_33ms,
        r.hitches_2x_median,
    );
}

struct Motion {
    kind: u8, // 1 rehearsal, 2 benchmark
    start: Instant,
    next_send: Instant,
    left: bool,
    next_photo: u64,
    events: Vec<(u128, u8)>,
    /// The benchmark's main-thread CPU samples (none for a rehearsal, or if the thread
    /// wasn't found).
    main: Option<MainThread>,
}

impl Motion {
    fn new(kind: u8) -> Self {
        Self {
            kind,
            start: Instant::now(),
            next_send: Instant::now(),
            left: true,
            next_photo: 30,
            events: vec![],
            main: None,
        }
    }
}

#[derive(Default)]
struct Options {
    update120: bool,
    owner_slot: Option<u32>,
    owner_all_saves: bool,
    scale: Option<u32>,
    player: Option<PathBuf>,
    seed: Option<PathBuf>,
    motion_mask: u16,
    /// `APH_ASYNC_PIPELINES`: "wait" (the desktop launcher's: background compile, the draw
    /// waits for it), "1" (background, the draw is skipped until ready: Android's) or "0"
    /// (compiled on the render thread).
    pipelines: &'static str,
    static_textures: bool,
    engine_stats: bool,
    /// Shader, pipeline and pipeline-list caches kept here (inside SCRATCH) across runs
    /// instead of in the run directory, for warm-cache runs.
    cache_dir: Option<PathBuf>,
    /// The benchmark's timed window in seconds (`--window`, default 120): longer windows
    /// show whether memory levels off. The game takes 10 to 180 s (engine `frame_times`).
    window: u64,
}

const USAGE: &str = "aph-route headless PROJECT SCRATCH RUN-NAME --player SCRATCH-PATH [--update120] \
[--owner-slot N] [--owner-all-saves] [--save-seed SCRATCH-SUBDIRECTORY] [--res-scale N] \
[--motion-mask HEX] [--sync-pipelines|--skip-pipelines] [--static-textures] [--engine-stats] [--cache-dir SCRATCH-SUBDIRECTORY] \
[--window SECONDS]";

fn parse(args: &[String]) -> Options {
    // Pipelines compile as the desktop launcher sets it (crates/launcher play.rs): in the
    // background, with the draw waiting for its pipeline (2026-12-05).
    let mut o = Options {
        pipelines: "wait",
        window: 120,
        ..Options::default()
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--update120" => o.update120 = true,
            "--owner-all-saves" => o.owner_all_saves = true,
            "--async-pipelines" | "--skip-pipelines" => o.pipelines = "1",
            "--sync-pipelines" => o.pipelines = "0",
            "--static-textures" => o.static_textures = true,
            "--engine-stats" => o.engine_stats = true,
            "--owner-slot" => {
                let n: u32 = it.next().expect("--owner-slot N").parse().unwrap();
                assert!((1..=9).contains(&n));
                o.owner_slot = Some(n);
            }
            "--res-scale" => {
                let n: u32 = it.next().expect("--res-scale N").parse().unwrap();
                assert!((1..=4).contains(&n));
                o.scale = Some(n);
            }
            "--player" => {
                let p = PathBuf::from(it.next().expect("--player SCRATCH-PATH"));
                assert!(
                    plain_relative(&p),
                    "--player must be a plain path inside SCRATCH"
                );
                o.player = Some(p);
            }
            "--cache-dir" => {
                let p = PathBuf::from(it.next().expect("--cache-dir SCRATCH-SUBDIRECTORY"));
                assert!(
                    plain_relative(&p),
                    "--cache-dir must be a plain path inside SCRATCH"
                );
                o.cache_dir = Some(p);
            }
            "--save-seed" => {
                let p = PathBuf::from(it.next().expect("--save-seed SCRATCH-SUBDIRECTORY"));
                assert!(
                    plain_relative(&p),
                    "--save-seed must be a plain path inside SCRATCH"
                );
                o.seed = Some(p);
            }
            "--window" => {
                let n: u64 = it.next().expect("--window SECONDS").parse().unwrap();
                assert!((10..=180).contains(&n), "--window is 10 to 180 seconds");
                o.window = n;
            }
            "--motion-mask" => {
                let v = it.next().expect("--motion-mask HEX");
                let digits = v
                    .strip_prefix("0x")
                    .or_else(|| v.strip_prefix("0X"))
                    .unwrap_or(v);
                o.motion_mask =
                    u16::from_str_radix(digits, 16).expect("motion mask must be a hexadecimal u16");
            }
            _ => panic!("unknown headless option: {arg:?}\n{USAGE}"),
        }
    }
    assert!(
        !o.owner_all_saves || o.owner_slot.is_some(),
        "all-save replay requires an owner snapshot"
    );
    o
}

/// Variables that point the game at its save data or settings. The runner sets them to the
/// run's private copies; the pass-through lists must never override them, or a run could
/// read and write the owner's real saves.
const PRIVATE_KEYS: [&str; 5] = [
    "PS3_HDD0_ROOT",
    "PS3_HDD0_HOME_ROOT",
    "PS3_GAMEDATA_ROOT",
    "PS3_VFS_ROOT",
    "APH_SETTINGS_FILE",
];

/// Variables that keep a run muted, offscreen and on scripted input only. The pass-through
/// lists come after the runner's own settings (RCCIT_GAME_ENV since #115, so a run can turn
/// on APH_KBM), so without this one of them could play sound, open a window or let the
/// owner's pad into the measured part. Audio captures (AUDIO_WAV, AUDIO_STATS) stay allowed:
/// they record, they don't play.
const HARNESS_KEYS: [&str; 8] = [
    "SDL_AUDIODRIVER",
    "APH_AUDIO_NULL",
    "SDL_VIDEODRIVER",
    "SDL_MAC_BACKGROUND_APP",
    "PS3RECOMP_VK_WINDOW",
    "PS3RECOMP_VK_FULLSCREEN",
    "PAD_IGNORE_REAL",
    "PAD_SCRIPT_ONLY",
];

fn not_private(list: &str, k: &str) {
    assert!(
        !PRIVATE_KEYS.contains(&k),
        "{list} may not set {k}: the run uses its own private copy"
    );
    assert!(
        !HARNESS_KEYS.contains(&k),
        "{list} may not set {k}: runs stay muted, offscreen and on scripted input"
    );
}

/// Applies `K=V,K=V` pairs to the game's environment.
fn apply_pairs(cmd: &mut Command, list: &str) {
    for pair in list.split(',').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').expect("entries are NAME=value");
        cmd.env(k, v);
    }
}

pub fn main(args: &[String]) -> ! {
    sys::install_handlers();
    assert!(args.len() >= 3, "{USAGE}");
    let o = parse(&args[3..]);
    let version = if o.update120 {
        Version::Update120
    } else {
        Version::Disc100
    };
    let p = PathBuf::from(&args[0]).canonicalize().unwrap();
    let s = PathBuf::from(&args[1]).canonicalize().unwrap();
    let player = o.player.clone().expect("--player is required");
    let name = args[2].as_str();
    assert!(name.starts_with("acit-headless") && Path::new(name).components().count() == 1);
    let out = s.join(name);
    if out.exists() {
        eprintln!(
            "runner: {} is left from an earlier run with this name; use another name or remove it",
            out.display()
        );
        std::process::exit(2);
    }
    // Before the run folder exists: a run refused for disk space leaves nothing behind, so a
    // retry under the same name can start.
    assert!(
        sys::free_kib(&s) >= FLOOR_KIB,
        "{} GiB game floor",
        FLOOR_KIB >> 20
    );
    sys::private_dir(&out).unwrap();
    let admission = out.join("admission");
    sys::private_dir(&admission).unwrap();
    // Refused (or agentq unreadable): leave no run folder, so a retry under the same name can
    // start, as for the disk floor above. The admission logs are on stderr too.
    let admitted = std::panic::catch_unwind(|| sys::memory_admitted(&admission)).unwrap_or(false);
    if !admitted {
        let _ = fs::remove_dir_all(&out);
        panic!("memory admission refused");
    }

    let slot = o.owner_slot.unwrap_or(1);
    let mut seed = o
        .seed
        .clone()
        .unwrap_or_else(|| PathBuf::from("saved-scene-worker1829/final-savedata"));
    if o.owner_slot.is_some() {
        // Read-only use of the owner's profile: copy the slot out under its session lock and
        // check the originals hash the same afterwards.
        let profile = version.profile(&p, "default");
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(profile.join("session.lock"))
            .unwrap();
        assert!(
            sys::try_lock_exclusive(&lock),
            "owner profile is running; do not compete"
        );
        let original = profile.join(format!("hdd0/home/00000001/savedata/BCUS98124_SAVE_{slot}"));
        let paths: Vec<_> = SAVE_FILES.iter().map(|n| original.join(n)).collect();
        let original_hashes = sys::hashes(&paths);
        let snapshot = out.join("seed");
        fs::create_dir(&snapshot).unwrap();
        for f in &paths {
            fs::copy(f, snapshot.join(f.file_name().unwrap())).unwrap();
        }
        fs::write(
            out.join("settings.txt"),
            fs::read(profile.join("settings.txt")).unwrap(),
        )
        .unwrap();
        let installed = profile.join("hdd0/game/BCUS98124");
        if installed.is_dir() {
            let target = out.join("hdd0/game");
            fs::create_dir_all(&target).unwrap();
            assert!(
                Command::new("/bin/cp")
                    .args(["-c", "-R"])
                    .arg(&installed)
                    .arg(&target)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        assert_eq!(original_hashes, sys::hashes(&paths));
        fs::write(out.join("owner-save-snapshot.sha256"), &original_hashes).unwrap();
        if o.owner_all_saves {
            versions::import_installed_data(
                &profile.join("hdd0/home/00000001/savedata"),
                &out.join("hdd0/home/00000001/savedata"),
            )
            .unwrap();
        }
        drop(lock);
        seed = PathBuf::from(name).join("seed");
    }
    let source = s.join(seed).canonicalize().unwrap();
    assert!(source.starts_with(&s));
    fs::write(
        out.join("seed-source.txt"),
        format!("{}\n", source.display()),
    )
    .unwrap();
    let inputs: Vec<_> = SAVE_FILES.iter().map(|n| source.join(n)).collect();
    let before = sys::hashes(&inputs);
    fs::write(out.join("save-before.sha256"), &before).unwrap();
    let save = out.join(format!("hdd0/home/00000001/savedata/BCUS98124_SAVE_{slot}"));
    fs::create_dir_all(&save).unwrap();
    let private = PrivateFiles { root: out.clone() };
    for f in &inputs {
        fs::copy(f, save.join(f.file_name().unwrap())).unwrap();
    }
    fs::create_dir_all(out.join("hdd0/game")).unwrap();
    fs::write(out.join("pad.txt"), "").unwrap();
    if o.owner_slot.is_none() {
        fs::write(out.join("settings.txt"), "").unwrap();
    }

    let (vfs, version_inputs) = if o.update120 {
        versions::update_vfs(&s, &out).unwrap()
    } else {
        (s.join("game"), vec![])
    };
    let version_hashes = sys::hashes(&version_inputs);
    if o.update120 {
        fs::write(out.join("update-before.sha256"), &version_hashes).unwrap();
    }

    let log = fs::File::create(out.join("game.log")).unwrap();
    let mut cmd = Command::new(s.join(&player));
    cmd.arg(version.elf(&s))
        .current_dir(&out)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(log.try_clone().unwrap())
        .stderr(log);
    for (k, _) in env::vars_os() {
        if k.to_str().is_some_and(|v| {
            [
                "APH_", "PS3", "PAD_", "RSX_", "SPU_", "PPU_", "GCM_", "SDL_",
            ]
            .iter()
            .any(|pre| v.starts_with(pre))
        }) {
            cmd.env_remove(k);
        }
    }
    cmd.env("SDL_VIDEODRIVER", "dummy")
        .env("SDL_AUDIODRIVER", "dummy")
        // Perihelion c89c82b6 and later: muted at the host clock. SDL's dummy device took about
        // 169.5 blocks a second of 187.5, which kept the stretcher at its limit in every run.
        .env("APH_AUDIO_NULL", "1")
        .env("PAD_IGNORE_REAL", "1")
        .env("PAD_FILE", out.join("pad.txt"))
        .env("PS3_HDD0_ROOT", out.join("hdd0"))
        .env("APH_SETTINGS_FILE", out.join("settings.txt"))
        .env("APH_HLE_SPURS", "1")
        .env("PS3RECOMP_VK_GUEST_PROGRAMS", "1")
        .env("APH_AUTOSKIP_MOVIES", "1")
        .env("APH_STALL_PROBE", "0")
        .env("APH_SAVE_UI", "0")
        .env("PS3RECOMP_VK_DUMP", out.join("frame.ppm"))
        .env("PS3RECOMP_VK_DUMP_GATE", out.join("capture.gate"));
    let caches = match &o.cache_dir {
        Some(d) => {
            let d = s.join(d);
            fs::create_dir_all(&d).unwrap();
            d
        }
        None => out.clone(),
    };
    cmd.env("RSX_SHADER_CACHE", caches.join("shaders.bin"))
        .env("RSX_PIPELINE_CACHE", caches.join("pipelines.bin"))
        .env("RSX_PIPELINE_LIST", caches.join("pipeline-list.bin"));
    if o.owner_slot.is_some() {
        let settings = fs::read_to_string(out.join("settings.txt")).unwrap();
        for line in settings.lines() {
            if let Some((k, v)) = line.trim().split_once('=')
                && k.starts_with("APH_")
                && !matches!(k, "APH_SETTINGS_FILE" | "APH_HLE_SPURS" | "APH_START_LEVEL")
            {
                cmd.env(k, v);
            }
        }
    }
    // The route boots straight to the main menu: no logos, no PRESS START.
    cmd.env("APH_SKIP_INTRO", "1")
        .env("APH_SKIP_PRESS_START", "1");
    if let Some(scale) = o.scale {
        cmd.env("APH_RES_SCALE", scale.to_string());
        // The copied settings.txt carries the owner's own scale (2 since 2026-11-30); the
        // run's scale replaces it there too, so nothing that reads the file sees another.
        let sp = out.join("settings.txt");
        if let Ok(text) = fs::read_to_string(&sp) {
            let text: String = text
                .lines()
                .filter(|l| !l.trim().starts_with("APH_RES_SCALE="))
                .map(|l| format!("{l}\n"))
                .collect::<String>()
                + &format!("APH_RES_SCALE={scale}\n");
            fs::write(&sp, text).unwrap();
        }
    }
    let replay_vblank_hz = env::var("RCCIT_REPLAY_VBLANK_HZ").ok().map(|value| {
        let hz: u16 = value
            .parse()
            .expect("RCCIT_REPLAY_VBLANK_HZ must be an integer");
        assert!(
            (10..=1000).contains(&hz),
            "RCCIT_REPLAY_VBLANK_HZ must be 10-1000"
        );
        cmd.env("APH_VBLANK_HZ", hz.to_string());
        cmd.env_remove("RCCIT_REPLAY_VBLANK_HZ");
        hz
    });
    // Always muted: SDL's dummy audio device, no audio taps.
    cmd.env_remove("AUDIO_STATS")
        .env_remove("AUDIO_WAV")
        .env_remove("AUDIO_WAV8");
    // Offscreen and in the background, with only scripted pad input.
    cmd.env("SDL_MAC_BACKGROUND_APP", "1")
        .env("PS3RECOMP_VK_WINDOW", "0")
        .env("PS3RECOMP_VK_FULLSCREEN", "0")
        .env("APH_KBM", "0")
        .env("PAD_SCRIPT_ONLY", "1");
    // Option-driven settings go before RCCIT_GAME_ENV, so a value given there wins.
    let from_options = [
        ("APH_ASYNC_PIPELINES", Some(o.pipelines)),
        ("RSX_FP_DYNAMIC_TEX", o.static_textures.then_some("0")),
        ("RSX_ENG_STATS", o.engine_stats.then_some("1")),
    ];
    for (k, v) in from_options {
        if let Some(v) = v {
            cmd.env(k, v);
        }
    }
    // RCCIT_GAME_ENV="K=V,K=V": extra game variables for an A/B, applied last (after the
    // offscreen defaults above, so a run can turn on APH_KBM for the test hook's keys),
    // and written to settings.txt too because the game re-reads it over its environment.
    if let Ok(extra) = env::var("RCCIT_GAME_ENV") {
        let sp = out.join("settings.txt");
        let mut text = fs::read_to_string(&sp).unwrap_or_default();
        for kv in extra.split(',') {
            if let Some((k, v)) = kv.split_once('=') {
                not_private("RCCIT_GAME_ENV", k);
                if let Some((_, Some(was))) = from_options.iter().find(|(name, _)| *name == k) {
                    eprintln!("RCCIT_GAME_ENV overrides {k} ({was} -> {v})");
                }
                cmd.env(k, v);
                text = text
                    .lines()
                    .filter(|l| {
                        l.trim()
                            .split_once('=')
                            .map(|(a, _)| a != k)
                            .unwrap_or(true)
                    })
                    .map(|l| format!("{l}\n"))
                    .collect::<String>()
                    + &format!("{k}={v}\n");
            }
        }
        fs::write(&sp, text).unwrap();
    }
    cmd.env("VK_DRIVER_FILES", s.join("acit1832/MoltenVK_icd.json"))
        .env("MVK_CONFIG_LOG_LEVEL", "1")
        .env_remove("APH_FRAME_INTERVALS");
    if env::var_os("MVK_CONFIG_FAST_MATH_ENABLED").is_none() {
        cmd.env("MVK_CONFIG_FAST_MATH_ENABLED", "0");
    }
    cmd.env("APH_UI_FILE", out.join("ui.txt"));
    cmd.env("PS3_VFS_ROOT", vfs);
    cmd.env("APH_FRAME_INTERVALS", out.join("intervals-ns.txt"));

    let mut mode = String::from("ordinary headless gameplay\n");
    if o.static_textures {
        mode.push_str("Static texture mode selected. This changes signed/3D texture handling. Terrain isolation only.\n");
    }
    mode.push_str(&format!(
        "Controlled rehearsal/benchmark movement button mask 0x{:04X}. Final neutral input releases all buttons.\n",
        o.motion_mask
    ));
    if o.engine_stats {
        mode.push_str("Renderer engine statistics enabled for diagnostic observation. Performance benchmarking is disabled for this session.\n");
    }
    if o.pipelines != "wait" {
        mode.push_str(&format!(
            "Pipeline mode APH_ASYNC_PIPELINES={}.\n",
            o.pipelines
        ));
    }
    if let Some(hz) = replay_vblank_hz {
        mode.push_str(&format!(
            "Requested guest vblank rate: {hz} Hz. Frame throughput is measured separately.\n"
        ));
    }
    mode.push_str("Audio uses the muted SDL dummy device.\n");
    fs::write(out.join("mode.txt"), mode).unwrap();
    for name in ["acit", "MyGameRecomp-player"] {
        let status = Command::new("/usr/bin/pgrep")
            .args(["-x", name])
            .output()
            .unwrap()
            .status;
        assert_eq!(
            status.code(),
            Some(1),
            "another game is running; do not compete with owner play"
        );
    }
    // RCCIT_PASS_ENV="NAME=value,...": diagnostic settings, applied last so they win.
    if let Ok(list) = env::var("RCCIT_PASS_ENV") {
        for pair in list.split(',').filter(|p| !p.is_empty()) {
            let (k, _) = pair
                .split_once('=')
                .expect("RCCIT_PASS_ENV entries are NAME=value");
            assert!(
                k.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'),
                "bad RCCIT_PASS_ENV name"
            );
            not_private("RCCIT_PASS_ENV", k);
        }
        apply_pairs(&mut cmd, &list);
        cmd.env_remove("RCCIT_PASS_ENV");
    }
    // RCCIT_EXTRA_ENV="K=V,...": private debug variables, after everything else.
    if let Ok(extra) = env::var("RCCIT_EXTRA_ENV") {
        for kv in extra.split(',').filter(|s| !s.is_empty()) {
            let (k, v) = kv.split_once('=').expect("K=V");
            not_private("RCCIT_EXTRA_ENV", k);
            cmd.env(k, v);
            println!("extra env {k}={v}");
        }
    }
    cmd.env_remove("RCCIT_EXTRA_ENV");

    let child = cmd.spawn().unwrap();
    let group = child.id() as i32;
    CHILD_GROUP.store(group, Ordering::SeqCst);
    let mut game = Game { child, group };
    fs::write(out.join("game-pid.txt"), format!("{group}\n")).unwrap();
    println!(
        "Aphelion {group} (offscreen); commands at {}/request.txt: capture, input <mask polls lx ly rx ry>, rehearse, benchmark, stop",
        out.display()
    );
    let start = Instant::now();
    let mut shots = 0;
    let mut gpu_ready = false;
    let mut motion: Option<Motion> = None;
    let mut qualification_failed = false;
    let result: String = loop {
        if let Some((status, success)) = game.exited() {
            qualification_failed = !success || !gpu_ready;
            if success && !gpu_ready {
                break format!("game exited before Vulkan initialized: {status}");
            }
            break format!("game exited: {status}");
        }
        if CANCEL.load(Ordering::SeqCst) || out.join("stop").exists() {
            break "requested shutdown".into();
        }
        if start.elapsed() > Duration::from_secs(3600) {
            qualification_failed = true;
            break "replay deadline exceeded".into();
        }
        if !gpu_ready {
            let text = fs::read_to_string(out.join("game.log")).unwrap_or_default();
            if text.contains("Vulkan init failed -- falling back") {
                qualification_failed = true;
                break "GPU initialization failed; software fallback is not a valid GPU test"
                    .into();
            }
            gpu_ready = text.contains("[rsx] Vulkan backend init OK");
        }
        let request = out.join("request.txt");
        if request.exists() {
            let text = fs::read_to_string(&request).unwrap();
            fs::remove_file(&request).unwrap();
            let text = text.trim();
            if text == "stop" {
                break "requested shutdown".into();
            }
            assert!(
                motion.is_none(),
                "controlled movement must finish before another action"
            );
            if let Some(input) = text.strip_prefix("input ") {
                assert!(
                    input.len() <= 100
                        && input
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() || b == b'x' || b.is_ascii_whitespace())
                );
                fs::write(out.join("pad.txt"), format!("{input}\n")).unwrap();
                println!("Published {input}");
            } else if text == "capture" {
                assert!(gpu_ready);
                capture(&out, &mut game, &mut shots);
            } else if text == "rehearse" {
                assert!(gpu_ready);
                motion = Some(Motion::new(1));
                println!("Rehearsal started: 150 seconds, 24-poll left/right steps, five captures");
            } else if text == "benchmark" {
                assert!(
                    !o.static_textures && !o.engine_stats,
                    "diagnostic capture is analysis only"
                );
                assert!(gpu_ready && context(&out, "before-benchmark"));
                assert!(
                    !out.join("intervals-ns.txt").exists()
                        && !out.join("intervals-ns.txt.meta").exists()
                );
                fs::write(
                    out.join("intervals-ns.txt.request"),
                    format!("{} 10\n", o.window),
                )
                .unwrap();
                let mut m = Motion::new(2);
                m.main = MainThread::find(&out, group);
                if m.main.is_none() {
                    println!("main thread not found: no main-thread CPU for this run");
                }
                motion = Some(m);
                println!(
                    "Moving benchmark armed: {} seconds plus 10-second lead; no captures during timing",
                    o.window
                );
            } else {
                panic!("unknown request");
            }
        }
        if let Some(mut m) = motion.take() {
            let elapsed = m.start.elapsed();
            if m.kind == 1 && elapsed.as_secs() >= m.next_photo && m.next_photo <= 150 {
                capture(&out, &mut game, &mut shots);
                m.next_photo += 30;
            }
            if let Some(main) = &mut m.main {
                main.sample();
            }
            let complete = if m.kind == 1 {
                m.start.elapsed() >= Duration::from_secs(150)
            } else {
                out.join("intervals-ns.txt.meta").exists()
            };
            if complete {
                fs::write(out.join("pad.txt"), "0 1 128 128 128 128\n").unwrap();
                let mut events = String::from("elapsed_ms\tlx\n");
                for (t, lx) in &m.events {
                    events.push_str(&format!("{t}\t{lx}\n"));
                }
                fs::write(
                    out.join(if m.kind == 1 {
                        "rehearsal-motion.tsv"
                    } else {
                        "benchmark-motion.tsv"
                    }),
                    events,
                )
                .unwrap();
                if m.kind == 2 {
                    if let Some(main) = &mut m.main {
                        main.sample();
                    }
                    write_metrics(&out, m.main.as_ref());
                }
                println!(
                    "Controlled motion finished: {} admissions, neutral requested",
                    m.events.len()
                );
            } else {
                assert!(
                    elapsed < Duration::from_secs(if m.kind == 1 { 215 } else { o.window + 60 }),
                    "motion/measurement deadline"
                );
                if Instant::now() >= m.next_send
                    && fs::metadata(out.join("pad.txt")).unwrap().len() == 0
                {
                    let lx = if m.left { 64 } else { 192 };
                    fs::write(
                        out.join("pad.txt"),
                        format!("{} 24 {lx} 128 128 128\n", o.motion_mask),
                    )
                    .unwrap();
                    m.events.push((m.start.elapsed().as_millis(), lx));
                    m.left = !m.left;
                    m.next_send = Instant::now() + Duration::from_millis(250);
                }
                motion = Some(m);
            }
        }
        thread::sleep(Duration::from_millis(50));
    };
    drop(game);
    assert_eq!(before, sys::hashes(&inputs));
    fs::write(out.join("save-after.sha256"), &before).unwrap();
    assert_eq!(version_hashes, sys::hashes(&version_inputs));
    if o.update120 {
        fs::write(out.join("update-after.sha256"), &version_hashes).unwrap();
    }
    drop(private);
    fs::write(
        out.join("result.txt"),
        format!(
            "{result}\nowned process group {group} absent\noriginal seed and version inputs unchanged\nprivate HDD, VFS and disposable caches removed\n"
        ),
    )
    .unwrap();
    println!(
        "{result}; process group absent, original seed/version inputs unchanged, private HDD/VFS/caches removed"
    );
    std::process::exit(if qualification_failed { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::{not_private, parse};

    #[test]
    fn the_window_defaults_to_two_minutes_and_can_be_longer() {
        assert_eq!(parse(&[]).window, 120);
        assert_eq!(parse(&["--window".into(), "180".into()]).window, 180);
    }

    #[test]
    #[should_panic(expected = "10 to 180")]
    fn the_window_has_bounds() {
        parse(&["--window".into(), "600".into()]);
    }

    #[test]
    fn game_env_may_set_ordinary_keys() {
        not_private("RCCIT_GAME_ENV", "APH_KBM");
        not_private("RCCIT_GAME_ENV", "AUDIO_WAV");
    }

    #[test]
    #[should_panic(expected = "muted, offscreen")]
    fn game_env_may_not_unmute() {
        not_private("RCCIT_GAME_ENV", "SDL_AUDIODRIVER");
    }

    #[test]
    #[should_panic(expected = "muted, offscreen")]
    fn pass_env_may_not_open_a_window() {
        not_private("RCCIT_PASS_ENV", "PS3RECOMP_VK_WINDOW");
    }

    #[test]
    #[should_panic(expected = "private copy")]
    fn no_list_may_point_at_saves() {
        not_private("RCCIT_EXTRA_ENV", "PS3_HDD0_ROOT");
    }
}
