//! Contention during a run: the idle gate only checks before a run starts, so a background
//! thread samples the machine every few seconds through the timed window (owner input, a call,
//! another game, the load average) and the route judges the run from those samples.

use crate::sys;
use std::env;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Process names (`pgrep -x`, macOS truncates them to 16 characters) that mean a game is
/// running: Aphelion's game binary (`ACIT`, `ACIT_compat`, CMake OUTPUT_NAME), the
/// `aphelion` command (`aphelion play`) and launcher, plus the older Aphelion player names the
/// owner may still use, and the RACiT-era names of builds and releases installed before the
/// rename (#280), which still run under them. The route's own game is `acit` too, so the
/// sampler leaves its pid out.
pub const GAME_PROCS: &str = concat!(
    "ACIT|ACIT_compat|aphelion|aphelion-launch.*|acit-player|play-acit|acit",
    "|RaCACiT|RaCACiT_compat|RaCACiTRecomp|racit-player|play-racit",
);

/// How often the sampler looks during the timed window.
pub const INTERVAL: Duration = Duration::from_secs(3);

/// The 1-minute load average (`vm.loadavg` prints `{ 1m 5m 15m }`); 0 when unreadable.
pub fn load1() -> f64 {
    parse_load1(&sys::sysctl("vm.loadavg"))
}

pub fn parse_load1(s: &str) -> f64 {
    s.trim_matches(|c: char| c == '{' || c == '}' || c.is_whitespace())
        .split_whitespace()
        .next()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0)
}

/// Highest GPU utilization, in percent, a run starts under: `APH_MAX_GPU`, default 40. The
/// game isn't running yet when the gate looks, so this is the owner's apps and other jobs.
/// Reading, browsing and editing stay well under it; games, video work and 3D apps don't.
pub fn max_gpu() -> u64 {
    env::var("APH_MAX_GPU")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(40)
}

/// Highest 1-minute load average a measured run starts under: `APH_MAX_LOAD`, default 6.
/// Background load from builds, agents or other apps moved the same binary by up to 7 FPS
/// between runs (load 7 to 10, 2026-12-01), so runs wait for a quiet machine too.
pub fn max_load() -> f64 {
    env::var("APH_MAX_LOAD")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6.0)
}

/// One look at the machine during the timed window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    /// Owner input since the previous sample (HID idle time shorter than the gap).
    pub input: bool,
    /// `av-busy` said the owner is on a call or the camera or microphone is in use.
    pub call: bool,
    /// A game process other than the route's own was running.
    pub game: bool,
    /// The 1-minute load average.
    pub load: f64,
    /// GPU utilization in percent, the route's own game included; `None` without a reading.
    pub gpu: Option<u64>,
}

/// What the samples add up to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Verdict {
    pub samples: usize,
    pub input: usize,
    pub call: usize,
    pub game: usize,
    /// Samples with load above `APH_MAX_LOAD`, and above twice that.
    pub high_load: usize,
    pub very_high_load: usize,
    pub worst_load: f64,
    pub max_load: f64,
    /// GPU utilization over the samples that had a reading: (median, max). The game's own
    /// use is in it, so no fixed limit applies; a run whose max sits far above its median
    /// had something else on the GPU for a while (a video, a 3D app), which load doesn't show.
    pub gpu: Option<(u64, u64)>,
    /// Why the run is invalid (`call`, `game`, `load`); empty when it isn't. Owner input is
    /// counted but doesn't invalidate: the owner may use the Mac for light work during a run,
    /// and heavy use shows up as load.
    pub invalid: Vec<&'static str>,
}

/// (median, max) of the samples' GPU readings, `None` when none had one.
fn gpu_spread(samples: &[Sample]) -> Option<(u64, u64)> {
    let mut g: Vec<u64> = samples.iter().filter_map(|s| s.gpu).collect();
    g.sort_unstable();
    Some((*g.get(g.len() / 2)?, *g.last()?))
}

/// A call or another game in any sample makes the run invalid. Load above
/// `max_load` is only a warning, unless it was above twice that in more than 20% of samples.
pub fn judge(samples: &[Sample], max_load: f64) -> Verdict {
    let count = |f: fn(&Sample) -> bool| samples.iter().filter(|s| f(s)).count();
    let mut v = Verdict {
        samples: samples.len(),
        input: count(|s| s.input),
        call: count(|s| s.call),
        game: count(|s| s.game),
        high_load: samples.iter().filter(|s| s.load > max_load).count(),
        very_high_load: samples.iter().filter(|s| s.load > 2.0 * max_load).count(),
        worst_load: samples.iter().map(|s| s.load).fold(0.0, f64::max),
        max_load,
        gpu: gpu_spread(samples),
        invalid: Vec::new(),
    };
    for (n, why) in [(v.call, "call"), (v.game, "game")] {
        if n > 0 {
            v.invalid.push(why);
        }
    }
    if v.very_high_load * 5 > v.samples {
        v.invalid.push("load");
    }
    v
}

impl Verdict {
    /// The `contention:` summary line.
    pub fn line(&self) -> String {
        let warn = if self.high_load > 0 && !self.invalid.contains(&"load") {
            " (warning)"
        } else {
            ""
        };
        let gpu = self.gpu.map_or("GPU n/a".to_string(), |(m, x)| {
            format!("GPU median {m}% max {x}%")
        });
        format!(
            "contention: {} samples; owner input {}, call {}, other game {}; load above {:.1} in {}{warn}, above {:.1} in {}; worst load {:.2}; {gpu}",
            self.samples,
            self.input,
            self.call,
            self.game,
            self.max_load,
            self.high_load,
            2.0 * self.max_load,
            self.very_high_load,
            self.worst_load,
        )
    }
}

/// What agentq's job class (`AGENTQ_CLASS`) means for a run's numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClassCheck {
    /// Appended to the `contention:` line; `None` when there's nothing to say.
    pub note: Option<String>,
    /// The run is `INVALID(not-exclusive)`.
    pub invalid: bool,
}

/// agentq only runs a job alone with `--exclusive` (or a bench/fps/perf/timing label), so a
/// measured run (`ab`, `rescheck`, a `route` benchmark) in any other class shared the machine
/// with compiles and its numbers don't count, unless `APH_ALLOW_SHARED=1` turns that into a
/// warning. Outside agentq (no class) it only warns. Pass/fail runs just print the class.
pub fn class_check(class: Option<&str>, measured: bool, allow_shared: bool) -> ClassCheck {
    let note = |s: String, invalid| ClassCheck {
        note: Some(s),
        invalid,
    };
    match class.filter(|c| !c.is_empty()) {
        None if measured => note(
            "not under agentq, exclusivity unknown (warning)".into(),
            false,
        ),
        None => ClassCheck::default(),
        Some(c) if c == "exclusive" || !measured => note(format!("class {c}"), false),
        Some(c) if allow_shared => note(
            format!("not-exclusive (class={c}) (warning, APH_ALLOW_SHARED)"),
            false,
        ),
        Some(c) => note(format!("not-exclusive (class={c})"), true),
    }
}

/// [`class_check`] from `AGENTQ_CLASS` and `APH_ALLOW_SHARED`.
pub fn class_from_env(measured: bool) -> ClassCheck {
    class_check(
        env::var("AGENTQ_CLASS").ok().as_deref(),
        measured,
        env::var("APH_ALLOW_SHARED").is_ok_and(|v| v == "1"),
    )
}

/// The background sampler for one timed window.
pub struct Sampler {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<Vec<Sample>>,
}

impl Sampler {
    /// Starts sampling every [`INTERVAL`]; `own_game` is the route's game pid, which isn't
    /// "another game".
    pub fn start(own_game: Option<i32>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = thread::spawn(move || {
            let mut samples = Vec::new();
            let mut last = Instant::now();
            loop {
                let due = last + INTERVAL;
                while Instant::now() < due {
                    if flag.load(Ordering::SeqCst) {
                        return samples;
                    }
                    thread::sleep(Duration::from_millis(250));
                }
                let gap = last.elapsed();
                let idle = sys::hid_idle_ns();
                last = Instant::now();
                samples.push(Sample {
                    input: idle.is_some_and(|ns| ns < gap.as_nanos() as u64),
                    call: sys::av_busy(),
                    game: sys::pgrep_exact_pids(GAME_PROCS)
                        .iter()
                        .any(|&p| !ours(p, own_game, sys::parent_and_group)),
                    load: load1(),
                    gpu: sys::gpu_util_pct(),
                });
            }
        });
        Self { stop, handle }
    }

    /// Stops the sampler and returns its samples.
    pub fn finish(self) -> Vec<Sample> {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().unwrap_or_default()
    }
}

/// Whether game-named process `pid` belongs to the route's own game `own` (pid of the
/// game, which the runner starts as its own process-group leader): the game itself, a
/// process in its group, or a descendant of it. The PPU call recorder forks copies of the
/// game (`APH_PPU_RECORD`) that are named like it; counting them as "another game" marked
/// every recording run INVALID(game). `info` gives a pid's (parent pid, process group).
pub fn ours(pid: i32, own: Option<i32>, info: impl Fn(i32) -> Option<(i32, i32)>) -> bool {
    let Some(own) = own else {
        return false;
    };
    if pid == own {
        return true;
    }
    let mut p = pid;
    // A parent chain is short; the bound only guards against a cycle in a racy read.
    for _ in 0..64 {
        let Some((parent, group)) = info(p) else {
            return false;
        };
        if group == own || parent == own {
            return true;
        }
        if parent <= 1 {
            return false;
        }
        p = parent;
    }
    false
}

/// The game's pid from the run's `game-pid.txt`.
pub fn game_pid(run: &Path) -> Option<i32> {
    fs::read_to_string(run.join("game-pid.txt"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_names_include_builds_from_before_the_rename() {
        let names: Vec<&str> = GAME_PROCS.split('|').collect();
        for n in ["acit", "ACIT", "RaCACiT", "RaCACiTRecomp", "RaCACiT_compat"] {
            assert!(names.contains(&n), "{n}");
        }
    }

    fn quiet(load: f64) -> Sample {
        Sample {
            load,
            ..Sample::default()
        }
    }

    #[test]
    fn recorder_forks_are_our_game_and_others_are_not() {
        // pid -> (parent, group). 500 is our game (its own group leader, child of runner 400);
        // 501 a recorder fork of it; 502 a fork that left the group, child of 501; 900 the
        // owner's own game in another group, under launchd.
        let table = |pid| match pid {
            500 => Some((400, 500)),
            501 => Some((500, 500)),
            502 => Some((501, 502)),
            400 => Some((300, 300)),
            300 => Some((1, 300)),
            900 => Some((1, 900)),
            _ => None,
        };
        assert!(ours(500, Some(500), table));
        assert!(ours(501, Some(500), table));
        assert!(ours(502, Some(500), table));
        assert!(!ours(900, Some(500), table));
        // Exited between pgrep and the read: not provably ours, so still counted.
        assert!(!ours(777, Some(500), table));
        // No game pid known: everything is another game, as before.
        assert!(!ours(501, None, table));
        // A cycle in a racy read ends.
        assert!(!ours(10, Some(500), |p| Some((
            if p == 10 { 11 } else { 10 },
            p
        ))));
    }

    #[test]
    fn own_process_reads_its_parent_and_group() {
        let (parent, group) = sys::parent_and_group(std::process::id() as i32).unwrap();
        // SAFETY: getppid and getpgrp only return values.
        assert_eq!((parent, group), unsafe {
            (libc::getppid(), libc::getpgrp())
        });
    }

    #[test]
    fn quiet_run_is_valid() {
        let v = judge(&[quiet(2.0); 40], 6.0);
        assert!(v.invalid.is_empty());
        assert_eq!(
            v.line(),
            "contention: 40 samples; owner input 0, call 0, other game 0; load above 6.0 in 0, above 12.0 in 0; worst load 2.00; GPU n/a"
        );
    }

    #[test]
    fn gpu_use_during_the_run_shows_on_the_line() {
        let mut s = vec![quiet(2.0); 40];
        for (i, x) in s.iter_mut().enumerate() {
            x.gpu = Some(if i < 30 { 45 } else { 95 });
        }
        let v = judge(&s, 6.0);
        assert_eq!(v.gpu, Some((45, 95)));
        assert!(v.line().ends_with("GPU median 45% max 95%"));
    }

    #[test]
    fn call_and_game_invalidate_but_input_does_not() {
        let mut s = vec![quiet(2.0); 40];
        s[3].input = true;
        s[4].input = true;
        s[10].call = true;
        s[20].game = true;
        let v = judge(&s, 6.0);
        assert_eq!(v.invalid, vec!["call", "game"]);
        assert_eq!((v.input, v.call, v.game), (2, 1, 1));
    }

    #[test]
    fn high_load_alone_warns() {
        let mut s = vec![quiet(2.0); 40];
        for x in &mut s[..30] {
            x.load = 11.9;
        }
        let v = judge(&s, 6.0);
        assert!(v.invalid.is_empty());
        assert_eq!((v.high_load, v.very_high_load), (30, 0));
        assert!(v.line().contains("above 6.0 in 30 (warning)"));
        assert_eq!(v.worst_load, 11.9);
    }

    #[test]
    fn very_high_load_invalidates_past_a_fifth() {
        let mut s = vec![quiet(2.0); 40];
        for x in &mut s[..8] {
            x.load = 13.0;
        }
        // Exactly 20%: still only a warning.
        assert!(judge(&s, 6.0).invalid.is_empty());
        s[8].load = 13.0;
        let v = judge(&s, 6.0);
        assert_eq!(v.invalid, vec!["load"]);
        assert!(!v.line().contains("warning"));
    }

    #[test]
    fn no_samples_is_valid() {
        let v = judge(&[], 6.0);
        assert!(v.invalid.is_empty() && v.samples == 0 && v.worst_load == 0.0);
    }

    #[test]
    fn measured_run_needs_exclusive_class() {
        let c = class_check(Some("normal"), true, false);
        assert!(c.invalid);
        assert_eq!(c.note.as_deref(), Some("not-exclusive (class=normal)"));
        let c = class_check(Some("exclusive"), true, false);
        assert!(!c.invalid);
        assert_eq!(c.note.as_deref(), Some("class exclusive"));
        assert!(class_check(Some("gpu"), true, false).invalid);
    }

    #[test]
    fn allow_shared_and_no_agentq_only_warn() {
        let c = class_check(Some("normal"), true, true);
        assert!(!c.invalid);
        assert_eq!(
            c.note.as_deref(),
            Some("not-exclusive (class=normal) (warning, APH_ALLOW_SHARED)")
        );
        for class in [None, Some("")] {
            let c = class_check(class, true, false);
            assert!(!c.invalid);
            assert!(c.note.unwrap().contains("not under agentq"));
        }
    }

    #[test]
    fn pass_fail_runs_only_print_the_class() {
        assert_eq!(
            class_check(Some("normal"), false, false),
            ClassCheck {
                note: Some("class normal".into()),
                invalid: false
            }
        );
        assert_eq!(class_check(None, false, false), ClassCheck::default());
    }

    #[test]
    fn load_average_first_field() {
        assert_eq!(parse_load1("{ 4.87 6.73 8.15 }"), 4.87);
        assert_eq!(parse_load1(""), 0.0);
    }
}
