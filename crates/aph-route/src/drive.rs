//! The route driver: takes one runner session through the Zolar Forest route and judges it.
//!
//! Main menu, ten seconds, a capture, Cross on LOAD, wait for Zolar Forest to load and then to
//! be playable (the keyboard's second init), ten seconds, a capture, then the request
//! (`rehearse` by default, `benchmark` for frame-time numbers) and `stop` when the runner says
//! the controlled motion finished. A background thread samples the machine through the measured
//! part: a call or another game there (or load above twice `APH_MAX_LOAD` in more
//! than a fifth of the samples) marks the run INVALID. The summary goes to the caller's output
//! and to SCRATCH/RUN-NAME.route.txt.

use crate::contention::{self, Sampler};
use crate::memory;
use crate::phases::{self, Snapshot};
use crate::sys::{self, CANCEL};
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

fn request(run: &Path, text: &str, emit: &mut dyn FnMut(&str)) -> io::Result<()> {
    let req = run.join("request.txt");
    let deadline = Instant::now() + Duration::from_secs(10);
    while req.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }
    if req.exists() {
        return Err(io::Error::other(
            "runner did not consume the previous request",
        ));
    }
    fs::write(run.join("request.new"), format!("{text}\n"))?;
    fs::rename(run.join("request.new"), req)?;
    emit(&format!("[route] requested {text}"));
    Ok(())
}

/// Whether a log line says the title screen's shader compile started (true) or ended (false).
fn compile_line(line: &str) -> Option<bool> {
    let (_, state) = line.split_once("[shaders] compile up front: ")?;
    Some(
        !["done", "skipped", "nothing"]
            .iter()
            .any(|e| state.starts_with(e)),
    )
}

/// Whether the main menu is up and reads its pad, from the whole game log: a press while the
/// title screen is held for the shader compile is lost, so no script may press on a timer.
pub fn menu_takes_input(log: &str) -> bool {
    (log.contains("main menu opens") || log.contains("PRESS START skipped"))
        && log.lines().filter_map(compile_line).next_back() != Some(true)
}

/// The game log, read incrementally: route markers and `[rsx-stats]` samples.
#[derive(Default)]
pub struct RouteLog {
    offset: u64,
    identity: Option<(u64, u64)>,
    partial: Vec<u8>,
    pub menu: bool,
    /// The title screen is held while shaders compile ("Compile shaders: Before playing", on
    /// any profile that lacks some): the game reads its pad at rest until that ends.
    pub compiling: bool,
    pub zolar: bool,
    pub ready: bool,
    pub samples: Vec<(u64, u64)>,
    pub discontinuous: bool,
    /// When set, every line up to Zolar Forest ready goes to `timeline` with the seconds
    /// since this instant at which the route read it (the game flushes its log every 50 ms and
    /// the route reads it every 50 ms until then): when each step of boot and the load ran.
    pub timeline_from: Option<Instant>,
    pub timeline: String,
    /// The level the route waits for after Cross, as `levels/NAME` in the game log; empty
    /// means Zolar Forest (owner slot 2). `APH_ROUTE_LEVEL` sets it for other saves.
    pub level: String,
}

impl RouteLog {
    fn level_name(&self) -> &str {
        if self.level.is_empty() {
            "zolar_forest"
        } else {
            &self.level
        }
    }

    fn line(&mut self, bytes: &[u8]) {
        let line = String::from_utf8_lossy(bytes);
        self.menu |= line.contains("PRESS START skipped") || line.contains("main menu opens");
        if let Some((_, state)) = line.split_once("[shaders] compile up front: ") {
            self.compiling = !["done", "skipped", "nothing"]
                .iter()
                .any(|e| state.starts_with(e));
        }
        if self.zolar {
            self.ready |= line.contains("[cellKb] Init");
        } else if let Some(at) = line.find(&format!("levels/{}", self.level_name())) {
            self.zolar = true;
            // An earlier keyboard init on the same line doesn't count.
            self.ready |= line[at..].contains("[cellKb] Init");
        }
        self.samples.extend(stats(&line));
        if let Some(t0) = self.timeline_from {
            let _ = writeln!(self.timeline, "{:7.2} {line}", t0.elapsed().as_secs_f64());
            if self.ready || self.timeline.len() > 4 << 20 {
                self.timeline_from = None;
            }
        }
    }

    /// Reads what was appended since the last poll; returns the bytes read.
    pub fn poll(&mut self, path: &Path) -> io::Result<u64> {
        let mut file = match fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound && self.identity.is_none() => {
                return Ok(0);
            }
            Err(e) => return Err(e),
        };
        let m = file.metadata()?;
        let identity = (m.dev(), m.ino());
        if self.identity.is_some_and(|old| old != identity) || m.len() < self.offset {
            // Never join an old partial line or rehearsal indices to a replacement log.
            *self = Self {
                discontinuous: true,
                ..Self::default()
            };
        }
        self.identity = Some(identity);
        file.seek(SeekFrom::Start(self.offset))?;
        let start_offset = self.offset;
        // Only the bytes present now, so a busy writer can't prolong a poll forever.
        let mut available = file.take(m.len() - self.offset);
        let mut buffer = [0; 8192];
        loop {
            let n = available.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            self.offset += n as u64;
            let mut start = 0;
            for (at, &byte) in buffer[..n].iter().enumerate() {
                if byte == b'\n' {
                    if self.partial.is_empty() {
                        self.line(&buffer[start..at]);
                    } else {
                        let mut line = std::mem::take(&mut self.partial);
                        line.extend_from_slice(&buffer[start..at]);
                        self.line(&line);
                        line.clear();
                        self.partial = line;
                    }
                    start = at + 1;
                }
            }
            self.partial.extend_from_slice(&buffer[start..n]);
        }
        Ok(self.offset - start_offset)
    }
}

fn update_log(log: &mut RouteLog, run: &Path, notes: &mut Vec<String>) {
    let was = log.discontinuous;
    if let Err(e) = log.poll(&run.join("game.log")) {
        if !was {
            notes.push(format!("FAIL: reading game log: {e}"));
        }
        log.discontinuous = true;
    } else if log.discontinuous && !was {
        notes.push("FAIL: game log was truncated or replaced; rehearsal indices discarded".into());
    }
}

/// (gcmflips, us) for every `[rsx-stats]` line.
pub fn stats(text: &str) -> Vec<(u64, u64)> {
    text.lines()
        .filter(|l| l.starts_with("[rsx-stats]"))
        .filter_map(|l| {
            let f = |k: &str| {
                l.split_whitespace()
                    .find_map(|w| w.strip_prefix(k))
                    .and_then(|v| v.parse::<u64>().ok())
            };
            Some((f("gcmflips=")?, f("us=")?))
        })
        .collect()
}

pub struct Route<'a> {
    /// The runner program and any arguments before PROJECT.
    pub runner: &'a [String],
    pub project: &'a Path,
    pub scratch: &'a Path,
    pub name: &'a str,
    pub runner_args: &'a [String],
    /// `rehearse` or `benchmark`.
    pub request: &'a str,
    /// RCCIT_GAME_ENV for the runner, when the caller sets it.
    pub game_env: Option<&'a str>,
    /// The run's numbers are a measurement (`ab`, `rescheck`, a `route` benchmark), so it
    /// must run as an exclusive agentq job (contention::class_check).
    pub measured: bool,
}

/// Runs one route; true if it passed. Every output line goes through `emit`.
pub fn drive(r: &Route, emit: &mut dyn FnMut(&str)) -> bool {
    let run = r.scratch.join(r.name);
    let mut notes: Vec<String> = Vec::new();
    assert!(
        !sys::pgrep_full("[a]cit-player|[p]lay-acit|[a]phelion play|[p]lay-racit"),
        "a game player is running"
    );
    assert!(!sys::av_busy(), "owner is on a call (av-busy)");

    let mut command = Command::new(&r.runner[0]);
    command
        .args(&r.runner[1..])
        .arg(r.project)
        .arg(r.scratch)
        .arg(r.name)
        .args(r.runner_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(env) = r.game_env {
        command.env("RCCIT_GAME_ENV", env);
    }
    let mut child = command.spawn().expect("start the runner");
    // (line, from stdout). Only stdout lines drive the route; stderr is passed through.
    let (tx, rx) = mpsc::channel::<(String, bool)>();
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let tx2 = tx.clone();
    let readers = [
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send((line, true));
            }
        }),
        thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                let _ = tx2.send((line, false));
            }
        }),
    ];

    let start = Instant::now();
    // 0 boot, 1 menu seen, 2 Cross sent, 3 level seen, 6 level ready, 4 measuring, 5 stop sent
    let mut stage = 0u8;
    let mut log = RouteLog {
        timeline_from: Some(start),
        level: std::env::var("APH_ROUTE_LEVEL").unwrap_or_default(),
        ..RouteLog::default()
    };
    let mut t_stage = Instant::now();
    let mut rehearsal_from = 0usize;
    let mut rehearsal_to = 0usize;
    // The timed window is watched from a background thread (contention.rs).
    let mut sampler: Option<Sampler> = None;
    let mut window: Option<Vec<contention::Sample>> = None;
    // Package power through the timed window (power.rs); a dropped meter is reaped.
    let mut meter: Option<crate::power::Meter> = None;
    let mut power: Option<Result<(f64, usize), String>> = None;
    let mut result_line = String::new();
    // Metrics beyond FPS: boot to the main menu, Cross to Zolar Forest ready, and the game's
    // peak memory footprint and CPU time, sampled every 2 s (the last sample before it exits).
    let mut boot_s: Option<f64> = None;
    let mut load_s: Option<f64> = None;
    let mut cross_at: Option<Instant> = None;
    let mut usage = sys::Usage::default();
    // The game's footprint through the timed window (seconds into it, bytes), for the
    // memory growth (memory.rs).
    let mut mem: Vec<(f64, u64)> = Vec::new();
    let mut window_at: Option<Instant> = None;
    let mut last_usage = Instant::now();
    // Per-thread CPU at the game's start, the menu, Cross and Zolar Forest ready (phases.rs).
    let mut game_pid: Option<i32> = None;
    let mut at_start: Option<Snapshot> = None;
    let mut at_cross: Option<Snapshot> = None;
    let mut phase_spans: Vec<(&str, Snapshot, Snapshot)> = Vec::new();
    // APH_PHASE_SAMPLE=<ms>: macOS `sample` through boot and the load (phases::sample).
    let mut samplers: Vec<std::process::Child> = Vec::new();
    let req = |text: &str, emit: &mut dyn FnMut(&str)| request(&run, text, emit).unwrap();
    let runner_status = loop {
        if stage != 4
            && let Some(s) = sampler.take()
        {
            window = Some(s.finish());
        }
        if stage != 4
            && let Some(m) = meter.take()
        {
            power = Some(m.finish());
        }
        update_log(&mut log, &run, &mut notes);
        while let Ok((line, from_stdout)) = rx.try_recv() {
            emit(&line);
            if !from_stdout {
                continue;
            }
            if line.contains("Controlled motion finished") && stage == 4 {
                update_log(&mut log, &run, &mut notes);
                rehearsal_to = log.samples.len();
                req("stop", emit);
                stage = 5;
            }
            if line.contains("process group absent") || line.contains("requested shutdown") {
                result_line = line.clone();
            }
        }
        if let Some(status) = child.try_wait().expect("wait for the runner") {
            notes.push(format!("runner exit {status}"));
            break status;
        }
        if log.discontinuous && stage < 5 {
            req("stop", emit);
            stage = 5;
        }
        if CANCEL.load(Ordering::SeqCst) && stage < 5 {
            if run.is_dir() {
                fs::write(run.join("stop"), "").unwrap();
                notes.push("route interrupted".into());
                stage = 5;
            }
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        let el = start.elapsed();
        if el > Duration::from_secs(1500) && stage < 5 {
            notes.push(format!("FAIL: route timeout at stage {stage}"));
            req("stop", emit);
            stage = 5;
        }
        if run.join("game-pid.txt").exists() {
            if game_pid.is_none() {
                game_pid = fs::read_to_string(run.join("game-pid.txt"))
                    .ok()
                    .and_then(|s| s.trim().parse::<i32>().ok());
                at_start = game_pid.map(phases::snapshot);
                if let Some(pid) = game_pid {
                    samplers.extend(phases::sample(pid, &run.join("boot-sample.txt"), 12));
                }
            }
            if last_usage.elapsed() >= Duration::from_secs(2)
                && let Some(pid) = fs::read_to_string(run.join("game-pid.txt"))
                    .ok()
                    .and_then(|s| s.trim().parse::<i32>().ok())
                && let Some(u) = sys::usage(pid)
            {
                usage = u;
                if stage == 4
                    && let Some(w) = window_at
                {
                    mem.push((w.elapsed().as_secs_f64(), u.footprint));
                }
                last_usage = Instant::now();
            }
            match stage {
                0 if log.menu => {
                    boot_s = Some(el.as_secs_f64());
                    if let (Some(pid), Some(s)) = (game_pid, &at_start) {
                        phase_spans.push(("boot", s.clone(), phases::snapshot(pid)));
                    }
                    stage = 1;
                    t_stage = Instant::now();
                }
                // The ten seconds run from the compile's end: a press during it is lost.
                1 if log.compiling => t_stage = Instant::now(),
                1 if t_stage.elapsed() > Duration::from_secs(10) => {
                    req("capture", emit);
                    thread::sleep(Duration::from_secs(3));
                    req("input 0x4000", emit);
                    notes.push(format!("Cross at {:.0} s", el.as_secs_f64()));
                    cross_at = Some(Instant::now());
                    let _ = writeln!(
                        log.timeline,
                        "{:7.2} [route] Cross on LOAD",
                        start.elapsed().as_secs_f64()
                    );
                    at_cross = game_pid.map(phases::snapshot);
                    if let Some(pid) = game_pid {
                        samplers.extend(phases::sample(pid, &run.join("load-sample.txt"), 20));
                    }
                    stage = 2;
                    t_stage = Instant::now();
                }
                2 if log.zolar => {
                    notes.push(format!("Zolar load seen at {:.0} s", el.as_secs_f64()));
                    stage = 3;
                    t_stage = Instant::now();
                }
                // The load line comes from the dialogue index, long before the level plays: the
                // game initialises the keyboard again once the level is up.
                3 if log.ready => {
                    notes.push(format!(
                        "Zolar Forest ready at {:.0} s ({:.0} s after the load began)",
                        el.as_secs_f64(),
                        t_stage.elapsed().as_secs_f64()
                    ));
                    load_s = cross_at.map(|t| t.elapsed().as_secs_f64());
                    if let (Some(pid), Some(s)) = (game_pid, &at_cross) {
                        phase_spans.push(("load", s.clone(), phases::snapshot(pid)));
                    }
                    stage = 6;
                    t_stage = Instant::now();
                }
                3 if t_stage.elapsed() > Duration::from_secs(300) => {
                    notes.push(
                        "FAIL: Zolar Forest never became ready (still loading after 300 s)".into(),
                    );
                    req("capture", emit);
                    thread::sleep(Duration::from_secs(5));
                    req("stop", emit);
                    stage = 5;
                }
                2 if t_stage.elapsed() > Duration::from_secs(90) => {
                    notes.push("FAIL: Zolar Forest never loaded after Cross".into());
                    req("capture", emit);
                    thread::sleep(Duration::from_secs(5));
                    req("stop", emit);
                    stage = 5;
                }
                6 if t_stage.elapsed() > Duration::from_secs(10) => {
                    req("capture", emit);
                    thread::sleep(Duration::from_secs(3));
                    update_log(&mut log, &run, &mut notes);
                    if log.discontinuous {
                        continue;
                    }
                    rehearsal_from = log.samples.len();
                    req(r.request, emit);
                    stage = 4;
                    window_at = Some(Instant::now());
                    sampler = Some(Sampler::start(contention::game_pid(&run)));
                    match crate::power::Meter::start() {
                        Ok(m) => meter = Some(m),
                        Err(note) => power = Some(Err(note)),
                    }
                }
                _ => {}
            }
        }
        // Every 50 ms through boot and the load, so the timeline places each step closely.
        thread::sleep(Duration::from_millis(if matches!(stage, 0 | 2 | 3) {
            50
        } else {
            250
        }));
    };
    if let Some(s) = sampler.take() {
        window = Some(s.finish());
    }
    if let Some(m) = meter.take() {
        power = Some(m.finish());
    }
    match &power {
        Some(Ok((mw, n))) => emit(&format!(
            "power: {mw:.0} mW package mean over {n} sample(s)"
        )),
        Some(Err(note)) => emit(note),
        None => {}
    }
    for reader in readers {
        let _ = reader.join();
    }
    while let Ok((line, from_stdout)) = rx.try_recv() {
        emit(&line);
        if from_stdout
            && (line.contains("process group absent") || line.contains("requested shutdown"))
        {
            result_line = line;
        }
    }

    update_log(&mut log, &run, &mut notes);
    let text = fs::read(run.join("game.log"))
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let st = stats(&text);
    let mut summary = String::new();
    let complete =
        !log.discontinuous && rehearsal_to > rehearsal_from + 1 && rehearsal_to <= st.len();
    if complete {
        let w = &st[rehearsal_from..rehearsal_to];
        let (f0, u0) = w[0];
        let (f1, u1) = w[w.len() - 1];
        let avg = (f1 - f0) as f64 / ((u1 - u0) as f64 / 1e6);
        let worst = w
            .windows(2)
            .map(|p| (p[1].0 - p[0].0) as f64 / ((p[1].1 - p[0].1) as f64 / 1e6))
            .fold(f64::MAX, f64::min);
        summary.push_str(&format!(
            "guest FPS {avg:.1} over {:.0} s of rehearsal (rsx-stats gcmflips), worst stats window {worst:.1}\n",
            (u1 - u0) as f64 / 1e6
        ));
    } else {
        summary.push_str("guest FPS n/a (no complete rehearsal window)\n");
    }
    let fpsm = text
        .lines()
        .filter(|l| l.starts_with("[fpsm]"))
        .filter(|l| {
            l.split_whitespace()
                .nth(1)
                .and_then(|v| v.parse::<f64>().ok())
                .is_some()
        })
        .count();
    if fpsm > 0 {
        summary.push_str(&format!("[fpsm] lines: {fpsm}\n"));
    }
    let crashes = text
        .lines()
        .filter(|l| {
            (l.contains("SIGSEGV")
                || l.contains("SIGBUS")
                || l.contains("SIGABRT")
                || l.contains("FATAL")
                || l.contains("Assertion"))
                && !l.contains("cellMsgDialog")
        })
        .count();
    let shots = (1..=12)
        .filter(|i| run.join(format!("capture-{i}.png")).exists())
        .count();
    let result = fs::read_to_string(run.join("result.txt")).unwrap_or_default();
    let outcome = result.lines().next().unwrap_or("none");
    let saves_same = run.join("save-after.sha256").exists()
        && fs::read(run.join("save-before.sha256")).ok()
            == fs::read(run.join("save-after.sha256")).ok();
    let benchmark = r.request == "benchmark";
    let actions_passed =
        complete && (shots >= 7 || (benchmark && run.join("metrics.json").exists()));
    let passed = runner_status.success()
        && actions_passed
        && !log.discontinuous
        && !CANCEL.load(Ordering::SeqCst)
        && outcome == "requested shutdown"
        && saves_same;
    let class = contention::class_from_env(r.measured);
    let verdict = window.map(|w| {
        let mut v = contention::judge(&w, contention::max_load());
        if class.invalid {
            v.invalid.push("not-exclusive");
        }
        v
    });
    let invalid = verdict.as_ref().map_or(&[][..], |v| &v.invalid[..]);
    let validity = if !complete {
        "UNMEASURED".to_string()
    } else if invalid.is_empty() {
        "VALID".to_string()
    } else {
        format!("INVALID({})", invalid.join(","))
    };
    let leak_at = memory::leak_threshold(env::var("APH_LEAK_MIB_PER_MIN").ok().as_deref());
    let growth = memory::growth(&mem, leak_at);
    if !mem.is_empty() {
        let tsv: String = mem.iter().map(|(t, b)| format!("{t:.1}\t{b}\n")).collect();
        let _ = fs::write(
            run.join("memory-window.tsv"),
            format!("seconds\tfootprint_bytes\n{tsv}"),
        );
    }
    // The peak on every run that wrote metrics, the growth only where it was measured: a key
    // that appears on some runs and not others reads as missing data.
    if let Ok(text) = fs::read_to_string(run.join("metrics.json"))
        && let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text)
    {
        v["peak_footprint_bytes"] = usage.peak_footprint.into();
        if let Some(Ok((mw, n))) = &power {
            v["package_power_mw"] = (*mw).into();
            v["power_samples"] = (*n).into();
        }
        if let Some(g) = growth {
            v["memory_growth_mib_per_min"] = g.mib_per_min.into();
            v["memory_growth_late_mib_per_min"] = g.late_mib_per_min.into();
            v["possible_leak"] = g.possible_leak.into();
        }
        let _ = fs::write(run.join("metrics.json"), format!("{v}\n"));
    }
    let frame = fs::read_to_string(run.join("metrics.json"))
        .ok()
        .and_then(|j| serde_json::from_str(&j).ok())
        .and_then(|v| crate::ab_stats::Run::from_json(&v));
    summary.push_str(&metrics_line(boot_s, load_s, usage, growth, frame));
    summary.push_str(&crate::audio::summarize(&text).line());
    for mut s in samplers {
        let _ = s.wait();
    }
    let names = phases::host_thread_names(&text);
    for (name, from, to) in &phase_spans {
        summary.push_str(&phases::line(name, from, to, &names, 8));
    }
    if let Some(v) = &verdict {
        summary.push_str(&v.line());
        if let Some(note) = &class.note {
            summary.push_str("; ");
            summary.push_str(note);
        }
        summary.push('\n');
    }
    summary.push_str(&format!(
        "route {}\ncaptures {shots}; crash lines {crashes}; saves unchanged {saves_same}; validity {validity}\nresult: {outcome}\nrunner: {result_line}\nnotes: {}\n",
        if passed { "PASS" } else { "FAIL" },
        notes.join("; ")
    ));
    for line in summary.lines() {
        emit(line);
    }
    fs::write(r.scratch.join(format!("{}.route.txt", r.name)), summary).unwrap();
    let _ = fs::write(run.join("timeline.txt"), &log.timeline);
    passed
}

/// The `metrics:` summary line: boot to the main menu, Cross to Zolar Forest ready (the level
/// load), the game's peak memory footprint and its CPU time over the whole run, and for a
/// benchmark the lower-noise numbers over its timed window: the median and p99 frame time and
/// the main game thread's CPU time a frame and busy share. After peak memory, its growth over
/// the second half of the timed window (memory.rs), flagged when it looks like a leak.
fn metrics_line(
    boot_s: Option<f64>,
    load_s: Option<f64>,
    u: sys::Usage,
    growth: Option<memory::Growth>,
    frame: Option<crate::ab_stats::Run>,
) -> String {
    let secs = |v: Option<f64>| v.map_or("n/a".into(), |s| format!("{s:.1} s"));
    let growth = growth.map_or(String::new(), |g| {
        format!(
            " (growth {:+.1} MiB/min in the timed window's second half{})",
            g.mib_per_min,
            if g.possible_leak {
                ", possible leak"
            } else {
                ""
            }
        )
    });
    let mut line = format!(
        "metrics: boot to menu {}; Zolar load {}; peak memory {:.2} GiB{growth}; game CPU user {:.0} s, system {:.0} s",
        secs(boot_s),
        secs(load_s),
        u.peak_footprint as f64 / (1u64 << 30) as f64,
        u.user_ns as f64 / 1e9,
        u.system_ns as f64 / 1e9,
    );
    if let Some(f) = frame {
        line.push_str(&format!(
            "; frame time median {:.3} ms, p99 {:.3} ms; main thread ",
            f.median_ms, f.p99_ms
        ));
        line.push_str(&match (f.main_cpu_ms, f.main_busy) {
            (Some(ms), Some(busy)) => format!("CPU {ms:.3} ms a frame, busy {busy:.1}%"),
            _ => "CPU n/a".into(),
        });
    }
    line.push('\n');
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn metrics_line_reads_plainly() {
        let u = sys::Usage {
            peak_footprint: 3 << 30,
            footprint: 0,
            user_ns: 412_000_000_000,
            system_ns: 51_000_000_000,
        };
        assert_eq!(
            metrics_line(Some(18.04), Some(16.5), u, None, None),
            "metrics: boot to menu 18.0 s; Zolar load 16.5 s; peak memory 3.00 GiB; game CPU user 412 s, system 51 s\n"
        );
        assert!(
            metrics_line(None, None, sys::Usage::default(), None, None)
                .contains("boot to menu n/a")
        );
        let f = crate::ab_stats::Run {
            median_ms: 11.9,
            p99_ms: 18.25,
            main_cpu_ms: Some(9.5),
            main_busy: Some(78.04),
            ..Default::default()
        };
        let leak = memory::Growth {
            mib_per_min: 31.04,
            late_mib_per_min: 29.0,
            possible_leak: true,
        };
        assert!(
            metrics_line(None, None, u, Some(leak), None).contains(
                "peak memory 3.00 GiB (growth +31.0 MiB/min in the timed window's second half, possible leak); game CPU"
            )
        );
        assert!(metrics_line(None, None, u, None, Some(f)).ends_with(
            "; frame time median 11.900 ms, p99 18.250 ms; main thread CPU 9.500 ms a frame, busy 78.0%\n"
        ));
    }

    #[test]
    fn own_usage_and_size_read() {
        let me = sys::usage(std::process::id() as i32).unwrap();
        assert!(me.peak_footprint > 0 && me.user_ns > 0);
        let (file, text) = sys::binary_size(&std::env::current_exe().unwrap());
        assert!(file > 0 && text.is_some_and(|t| t > 0 && t <= file));
    }

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "aph-route-log-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> PathBuf {
            self.0.join("game.log")
        }
        fn append(&self, bytes: &[u8]) {
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.path())
                .unwrap()
                .write_all(bytes)
                .unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn byte_by_byte_matches_full_log() {
        let fixture = Fixture::new();
        let mut log = RouteLog::default();
        log.poll(&fixture.path()).unwrap();
        let text = "[cellKb] Init\nmain menu opens\nlevels/zolar_forest\n[cellKb] Init\n[rsx-stats] gcmflips=10 us=1000000\n[rsx-stats] gcmflips=70 us=2000000\n";
        for byte in text.bytes() {
            fixture.append(&[byte]);
            assert_eq!(log.poll(&fixture.path()).unwrap(), 1);
        }
        assert!(log.menu && log.zolar && log.ready);
        assert_eq!(log.samples, stats(text));
        for _ in 0..10 {
            assert_eq!(log.poll(&fixture.path()).unwrap(), 0);
        }
        assert_eq!(log.samples, stats(text));
        assert!(!log.discontinuous);
    }

    #[test]
    fn the_title_screen_compile_holds_the_route() {
        let fixture = Fixture::new();
        let mut log = RouteLog::default();
        fixture.append(b"[shaders] compile up front: nothing listed yet (they are recorded as you play)\nmain menu opens\n");
        log.poll(&fixture.path()).unwrap();
        assert!(log.menu && !log.compiling);
        for (end, start) in [
            (
                "done after 14.8 s, 0 of 0 built",
                "0 listed pipelines and 0 shader-key pairs on 9 threads",
            ),
            (
                "skipped after 2.0 s, 3 of 9 built",
                "9 listed pipelines and 4 shader-key pairs on 9 threads",
            ),
        ] {
            fixture.append(format!("[shaders] compile up front: {start}\n").as_bytes());
            log.poll(&fixture.path()).unwrap();
            assert!(log.compiling, "{start}");
            fixture.append(format!("[shaders] compile up front: {end}\n").as_bytes());
            log.poll(&fixture.path()).unwrap();
            assert!(!log.compiling, "{end}");
        }
        assert!(!menu_takes_input(
            "[shaders] compile up front: nothing listed yet\n"
        ));
        let held = "main menu opens\n[shaders] compile up front: 0 listed pipelines and 0 shader-key pairs on 9 threads\n";
        assert!(!menu_takes_input(held));
        assert!(menu_takes_input(&format!(
            "{held}[shaders] compile up front: done after 14.8 s\n"
        )));
        assert!(menu_takes_input("PRESS START skipped: main menu opens\n"));
    }

    #[test]
    fn another_level_is_ready_only_when_named() {
        let text =
            b"main menu opens\n[fs] levels/space_sector_2\n[fs] levels/axiom_city\n[cellKb] Init\n";
        let fixture = Fixture::new();
        fixture.append(text);
        let mut zolar = RouteLog::default();
        zolar.poll(&fixture.path()).unwrap();
        assert!(!zolar.zolar && !zolar.ready);
        let mut axiom = RouteLog {
            level: "axiom_city".into(),
            ..RouteLog::default()
        };
        axiom.poll(&fixture.path()).unwrap();
        assert!(axiom.menu && axiom.zolar && axiom.ready);
    }

    #[test]
    fn waits_for_complete_lines() {
        let fixture = Fixture::new();
        let mut log = RouteLog::default();
        fixture.append(b"[cellKb] Init levels/zolar_forest\nmain menu op");
        log.poll(&fixture.path()).unwrap();
        assert!(log.zolar && !log.ready && !log.menu);
        fixture.append(b"ens\n[cellKb] In");
        log.poll(&fixture.path()).unwrap();
        assert!(log.menu && !log.ready);
        fixture.append(b"it\n[rsx-stats] gcmflips=60 us=100");
        log.poll(&fixture.path()).unwrap();
        assert!(log.ready && log.samples.is_empty());
        fixture.append(b"0000\n");
        log.poll(&fixture.path()).unwrap();
        assert_eq!(log.samples, vec![(60, 1_000_000)]);
    }

    #[test]
    fn truncation_discards_everything() {
        let fixture = Fixture::new();
        fixture.append(b"main menu opens\nlevels/zolar_forest\n[cellKb] Init\n[rsx-stats] gcmflips=60 us=1000000\npartial");
        let mut log = RouteLog::default();
        log.poll(&fixture.path()).unwrap();
        fs::write(fixture.path(), b"new\n").unwrap();
        log.poll(&fixture.path()).unwrap();
        assert!(log.discontinuous && !log.menu && !log.zolar && !log.ready);
        assert!(log.samples.is_empty());
        fixture.append(b"[rsx-stats] gcmflips=1 us=2\n");
        log.poll(&fixture.path()).unwrap();
        assert_eq!(log.samples, vec![(1, 2)]);
        assert!(log.discontinuous);
    }

    #[test]
    fn replacement_is_detected_even_when_larger() {
        let fixture = Fixture::new();
        fixture.append(b"main menu opens\n");
        let mut log = RouteLog::default();
        log.poll(&fixture.path()).unwrap();
        let replacement = fixture.0.join("replacement");
        fs::write(&replacement, b"levels/zolar_forest\n[cellKb] Init\n").unwrap();
        fs::rename(replacement, fixture.path()).unwrap();
        log.poll(&fixture.path()).unwrap();
        assert!(log.discontinuous && log.zolar && log.ready && !log.menu);
    }
}
