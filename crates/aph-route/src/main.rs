//! aph-route: A Crack in Time's benchmark harness on macOS.
//!
//! Runs the 150 s Zolar Forest route on a fresh copy of owner save slot 2, offscreen and muted,
//! while the machine is free for it (the owner may be at it, but not on a call, playing a game or
//! loading the CPU or GPU), and
//! prints the same summary lines as the shell scripts it replaces (route.sh, ab.sh, aphroute.sh,
//! mbcheck.sh) and Aphelion's acit-route and acit-headless, whose behavior it ports.
//! Also drives per-level warp test saves for Classic/Remastered side-by-side tours (`tour`) and
//! leave-one-out Remastered effect bisects (`bisect`).
//! See docs/replay-benchmarks.md.

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod ab_state;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod ab_stats;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod audio;
#[cfg(target_os = "macos")]
mod bisect;
#[cfg(target_os = "macos")]
mod contention;
#[cfg(target_os = "macos")]
mod drive;
#[cfg(target_os = "macos")]
mod install;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod memory;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod metrics;
#[cfg(target_os = "macos")]
mod mousecheck;
#[cfg(target_os = "macos")]
mod phases;
#[cfg(target_os = "macos")]
mod playcheck;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod power;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod preflight;
#[cfg(target_os = "macos")]
mod runner;
#[cfg(target_os = "macos")]
mod shared_base;
#[cfg(target_os = "macos")]
mod sys;
#[cfg(target_os = "macos")]
mod tour;
#[cfg(target_os = "macos")]
mod versions;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod visual;

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("aph-route drives the macOS build only");
    std::process::exit(2);
}

#[cfg(target_os = "macos")]
fn main() {
    harness::main();
}

#[cfg(target_os = "macos")]
mod harness {
    use crate::ab_stats;
    use crate::contention::{GAME_PROCS, load1, max_gpu, max_load};
    use crate::drive::{self, Route};
    use crate::sys::{self, CANCEL};
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, exit};
    use std::sync::atomic::Ordering;
    use std::thread;
    use std::time::{Duration, Instant};

    const USAGE: &str = "\
aph-route [--stack DIR] [--scratch DIR] [--project DIR] [--res-scale N] COMMAND
  --project DIR                   where the owner profile is: Aphelion's data home (default,
                                  ~/Library/Application Support/Aphelion) or an old Aphelion project
  --res-scale N                   internal resolution 1 to 4 for route, ab, check, mbcheck, tour and bisect (default 1)
  route NAME:BINARY[:u120] ...   idle-gated: up to 4 routes in order (route.sh)
  ab TAG BASE VAR... [ROUNDS]     idle-gated A/B of STACK/bin binaries against BASE, up to 4 variants in one job,
                                  each round every side once in rotated order (ABBA for one variant); TAG u120 or d100;
                                  BASE or VAR may be BIN%K=V[,K=V] to add game env (ab.sh)
  train TAG BIN [RUNS]            idle-gated benchmark routes of an APH_PGO=generate build (default 2), for its profile
  check NAME                      idle-gated benchmark of STACK/bin/NAME-100 and NAME-120 (aphroute.sh)
  rescheck NAME                   idle-gated 1.20 benchmarks of STACK/bin/NAME-120 at 2x, 3x and 4x internal resolution
  mbcheck NAME                    idle-gated 1.20 then 1.00 benchmark with every Rust SPU kernel and native PPU function in check mode
  mousecheck --player BIN --elf ELF --game DISC --save SAVE --work DIR [...]
                                  headless mouse-camera regression (src/mousecheck.rs)
  playcheck                       idle-gated: `aphelion play` on a throwaway copy of each version's
                                  default profile, offscreen and muted, to the main menu and a clean exit
  visref NAME [NAME...]           make run NAME's still captures (1 menu, 2 Zolar before motion) the
                                  reference for its version and visual settings (look at them first);
                                  tiles that differ in the other runs named are marked volatile
  vischeck NAME                   compare run NAME's still captures with that reference (every route does this
                                  after its run; a capture that differs fails the route)
  tour BINARY OUT [LEVELS] [WAIT_S]  every level's warp test save (test-saves/warp-NN-*) in the Classic and
                                  Remastered looks: full-size captures, side-by-side pairs and sheet.png in OUT;
                                  LEVELS like 2,7,11 (default all), WAIT_S after Cross (default 45);
                                  APH_TOUR_ENV adds game env to the Remastered run;
                                  APH_TOUR_LOOKS=remastered takes that look alone (default both);
                                  APH_TOUR_SEEDS is another folder of warp-NN-slug seeds;
                                  APH_TOUR_STEPS pad inputs after Cross (tour.rs parse_steps)
  bisect BINARY OUT [LEVELS] [WAIT_S]  leave-one-out Remastered effect bisect on each level's warp test save:
                                  Classic, Remastered, then Remastered with one effect off at a time; writes
                                  OUT/<level>/<NN-name>.png, labelled sheet.png and noise.tsv (same LEVELS,
                                  WAIT_S and APH_TOUR_* env as tour)
  tourref OUT [OUT...]            make tour OUT's captures the golden set (STACK/reference/tour-xSCALE); tiles
                                  differing in the other tours named (same build, run again) are volatile
  tourcheck OUT                   compare tour OUT's captures with the golden set
  lookcheck BINARY OUT [LEVEL] [WAIT_S]  one seed (default 1, Great Clock A) in Remastered with the
                                  default settings plus APH_TOUR_ENV, one capture after WAIT_S (20):
                                  fails if its mean luma is under 12 (black) or over 60% of it
                                  differs from the golden at this scale; about a minute
  gate                            the idle gate alone (exit 0 once idle, 75 if never): a light agentq job for exclusive runs to wait --after
  preflight COMMAND ARGS...       check a command's specs, binaries and disk floor without gating or a game
  install-shared [REPO]           build origin/main's aph-route (light lane) and install it at
                                  bin/aph-route in APH_DEV_DIR if it changed
  audio GAME.LOG ...              the audio: line (dropouts, jumps, long frames) of finished runs' logs
  headless PROJECT SCRATCH RUN-NAME --player PATH [...]   the game runner the routes use
Environment: APH_ROUTE_REQUEST (route: rehearse or benchmark), RCCIT_GAME_ENV, ROUTE_EXTRA
(extra runner options), HEADLESS (a different runner binary), RCCIT_PASS_ENV, RCCIT_EXTRA_ENV,
APH_IDLE_WAIT_S (how long the in-job idle gate waits; 10 hours, or 120 s under agentq's --away-gate),
APH_HEALTH_FILE, APH_MAX_LOAD, APH_DEV_DIR (default ~/Library/Caches/aphelion-dev: stack/ has
the builds and their logs, scratch/ the game image and runs, test-saves/ the tour's saves).";

    /// The game env every benchmark runs with: 240 FPS cap and vblank (the final goal; a 120 cap hid the headroom), no present pacing,
    /// CPU usage Efficient.
    const BENCH_ENV: &str =
        "APH_FPS_CAP=240,APH_VBLANK_HZ=240,APH_PRESENT_PACE=0,APH_CPU_MODE=efficient";

    struct Paths {
        stack: PathBuf,
        scratch: PathBuf,
        project: PathBuf,
        /// Internal resolution scale the routes run at (`--res-scale`, 1 to 4; default 1).
        scale: u32,
        /// The command's numbers are measurements (`ab`, `rescheck`, `route` with
        /// APH_ROUTE_REQUEST=benchmark), so runs outside an exclusive agentq job are invalid.
        measured: bool,
    }

    pub fn main() {
        let mut args: Vec<String> = env::args().skip(1).collect();
        if args.first().map(String::as_str) == Some("headless") {
            crate::runner::main(&args[1..]);
        }
        if args.first().map(String::as_str) == Some("mousecheck") {
            exit(crate::mousecheck::main(&args[1..]));
        }
        sys::install_handlers();
        let home = sys::home();
        let dev = sys::dev_dir();
        let mut paths = Paths {
            stack: dev.join("stack"),
            scratch: sys::resolved(dev.join("scratch")),
            project: env::var_os("APHELION_HOME")
                .filter(|h| !h.is_empty())
                .map_or_else(
                    || home.join("Library/Application Support/Aphelion"),
                    PathBuf::from,
                ),
            scale: 1,
            measured: false,
        };
        while let Some(flag) = args.first().filter(|a| a.starts_with("--")).cloned() {
            args.remove(0);
            let value = PathBuf::from(if args.is_empty() {
                usage()
            } else {
                args.remove(0)
            });
            match flag.as_str() {
                "--stack" => paths.stack = value,
                "--scratch" => paths.scratch = value,
                "--project" => paths.project = value,
                "--res-scale" => {
                    paths.scale = value
                        .to_str()
                        .and_then(|v| v.parse().ok())
                        .filter(|s| (1..=4).contains(s))
                        .unwrap_or_else(|| usage())
                }
                _ => usage(),
            }
        }
        let Some(command) = args.first().cloned() else {
            usage()
        };
        let rest = &args[1..];
        paths.measured = match command.as_str() {
            "ab" | "rescheck" => true,
            "route" => env::var("APH_ROUTE_REQUEST").is_ok_and(|r| r == "benchmark"),
            _ => false,
        };
        if paths.measured
            && let Some(why) = refuse_shared(env::var("AGENTQ_CLASS").ok().as_deref())
        {
            eprintln!("{why}");
            exit(2);
        }
        let ok = match command.as_str() {
            "route" => {
                if rest.is_empty() || rest.len() > 4 {
                    eprintln!("route takes 1 to 4 runs");
                    exit(2);
                }
                let request = env::var("APH_ROUTE_REQUEST").unwrap_or_else(|_| "rehearse".into());
                let mut ok = true;
                for spec in rest {
                    wait_idle();
                    ok &= route(&paths, spec, &request, None, &mut |_| true);
                }
                ok
            }
            "ab" if rest.len() >= 3 => match ab_stats::ab_args(&rest[1..]) {
                Ok((sides, rounds)) => ab(&paths, &rest[0], &sides, rounds),
                Err(e) => {
                    eprintln!("{e}");
                    exit(2);
                }
            },
            "train" if (2..=3).contains(&rest.len()) => {
                let runs = rest.get(2).map(|r| r.parse().expect("RUNS")).unwrap_or(2);
                train(&paths, &rest[0], &rest[1], runs)
            }
            "check" if rest.len() == 1 => check(&paths, &rest[0]),
            "mbcheck" if rest.len() == 1 => mbcheck(&paths, &rest[0]),
            "rescheck" if rest.len() == 1 => rescheck(&paths, &rest[0]),
            // The idle gate alone, as a light job that exclusive runs wait for (`--after`),
            // so the wait for the owner holds no exclusive slot.
            "playcheck" if rest.is_empty() => {
                wait_idle();
                health(&serde_json::json!({ "phase": "playcheck" }));
                let ok = crate::playcheck::run(&aphelion_bin(), &paths.project);
                if CANCEL.load(Ordering::SeqCst) {
                    exit(130);
                }
                health(&serde_json::json!({ "phase": "done" }));
                ok
            }
            "visref" if !rest.is_empty() => {
                let runs: Vec<PathBuf> = rest.iter().map(|n| run_dir(&paths, n)).collect();
                match crate::visual::bless(&runs, &paths.stack, run_ver(&runs[0])) {
                    Ok(dir) => {
                        println!("visual reference: {}", dir.display());
                        true
                    }
                    Err(e) => {
                        eprintln!("visref: {e}");
                        false
                    }
                }
            }
            "vischeck" if rest.len() == 1 => {
                let mut ok = true;
                visual_check(&paths, &rest[0], &mut |l| {
                    ok &= !l.starts_with("visual: FAIL");
                    println!("{l}");
                });
                ok
            }
            "tour" if (2..=4).contains(&rest.len()) => {
                let tour = tour_from_args(&paths, rest);
                // Still captures, not timing: no idle gate, so another app's GPU use doesn't
                // send the job back to the queue.
                crate::tour::run(&tour, &mut |l| println!("{l}"))
            }
            "bisect" if (2..=4).contains(&rest.len()) => {
                let tour = tour_from_args(&paths, rest);
                // Still captures, not timing: no idle gate, like `tour`.
                crate::bisect::run(&tour, &mut |l| println!("{l}"))
            }
            "tourref" if !rest.is_empty() => {
                let outs: Vec<PathBuf> = rest.iter().map(PathBuf::from).collect();
                let dir = paths.stack.join(format!("reference/tour-x{}", paths.scale));
                match crate::tour::bless(&outs, &dir) {
                    Ok(n) => {
                        println!("tour reference {}: {n}", dir.display());
                        true
                    }
                    Err(e) => {
                        eprintln!("tourref: {e}");
                        false
                    }
                }
            }
            // The round build's look check: one seed in Remastered, failed if black or another
            // picture than the golden (tour::look_check). BINARY OUT [LEVEL] [WAIT_S].
            "lookcheck" if (2..=4).contains(&rest.len()) => {
                let mut args = rest.to_vec();
                if args.len() < 4 {
                    args.resize(3, "1".to_string());
                    args.push("20".to_string());
                }
                let tour = tour_from_args(&paths, &args);
                let dir = paths.stack.join(format!("reference/tour-x{}", paths.scale));
                crate::tour::look_check(&tour, &dir, &mut |l| println!("{l}"))
            }
            "tourcheck" if rest.len() == 1 => {
                let dir = paths.stack.join(format!("reference/tour-x{}", paths.scale));
                crate::tour::check(&PathBuf::from(&rest[0]), &dir, &mut |l| println!("{l}"))
            }
            "gate" if rest.is_empty() => {
                wait_idle();
                true
            }
            // Build origin/main's aph-route and install it as the shared binary.
            // Check a command's arguments, files and disk without gating or starting a game.
            "preflight" if !rest.is_empty() => preflight(&paths, &rest[0], &rest[1..]),
            // Replays recorded A/B runs at a shorter window: each run's first SECONDS of
            // flip intervals (a run dir or an intervals-ns.txt file), paired A B A B ...,
            // through the `ab` summary. For judging a window change against today's verdicts.
            "window-replay" if rest.len() >= 3 && rest.len() % 2 == 1 => {
                let secs: f64 = rest[0].parse().expect("SECONDS");
                let run = |p: &str| -> ab_stats::Run {
                    let path = Path::new(p);
                    let file = if path.is_dir() {
                        path.join("intervals-ns.txt")
                    } else {
                        path.to_path_buf()
                    };
                    let all: Vec<u64> = fs::read_to_string(&file)
                        .unwrap_or_else(|e| panic!("{}: {e}", file.display()))
                        .lines()
                        .map(|v| v.parse().unwrap())
                        .collect();
                    ab_stats::Run::from_intervals(&crate::metrics::window(&all, secs))
                        .expect("intervals")
                };
                let pairs: Vec<_> = rest[1..]
                    .chunks(2)
                    .map(|c| (run(&c[0]), run(&c[1])))
                    .collect();
                for line in ab_stats::summary(&pairs, 0) {
                    println!("{line}");
                }
                true
            }
            // The audio: line of logs from finished runs; no game, no gate.
            "audio" if !rest.is_empty() => rest.iter().all(|p| match fs::read(p) {
                Ok(b) => {
                    print!(
                        "{p}: {}",
                        crate::audio::summarize(&String::from_utf8_lossy(&b)).line()
                    );
                    true
                }
                Err(e) => {
                    eprintln!("{p}: {e}");
                    false
                }
            }),
            "install-shared" if rest.len() <= 1 => {
                let repo = rest
                    .first()
                    .map_or_else(|| home.join("Projects/aphelion"), PathBuf::from);
                crate::install::install_shared(&repo)
            }
            _ => usage(),
        };
        exit(if ok { 0 } else { 1 });
    }

    /// A measured command in an agentq job that isn't exclusive would mark every run
    /// `INVALID(not-exclusive)` at its end: three 2x A/Bs on 2026-12-08 spent about an hour
    /// each that way (agentq didn't see `aph-route --res-scale 2 ab` as a game run, so it
    /// classed them normal). Refuse at the start instead, unless `APH_ALLOW_SHARED=1`.
    fn refuse_shared(class: Option<&str>) -> Option<String> {
        let check = crate::contention::class_check(
            class,
            true,
            env::var("APH_ALLOW_SHARED").is_ok_and(|v| v == "1"),
        );
        check.invalid.then(|| {
            format!(
                "aph-route: this agentq job's class is {}, so every run would be INVALID(not-exclusive); \
                 submit it with --exclusive (or set APH_ALLOW_SHARED=1 to measure anyway)",
                class.unwrap_or("?")
            )
        })
    }

    fn usage() -> ! {
        eprintln!("{USAGE}");
        exit(2);
    }

    /// Parses `BINARY OUT [LEVELS] [WAIT_S]` and the `APH_TOUR_*` environment shared by `tour`
    /// and `bisect`.
    fn tour_from_args(paths: &Paths, rest: &[String]) -> crate::tour::Tour {
        let levels = rest
            .get(2)
            .map(|l| l.split(',').filter_map(|n| n.trim().parse().ok()).collect())
            .unwrap_or_default();
        let wait_s = rest.get(3).and_then(|w| w.parse().ok()).unwrap_or(45);
        crate::tour::Tour {
            bin: PathBuf::from(&rest[0]),
            out: PathBuf::from(&rest[1]),
            seeds: env::var_os("APH_TOUR_SEEDS")
                .map_or_else(|| sys::dev_dir().join("test-saves"), PathBuf::from),
            scratch: paths.scratch.clone(),
            scale: paths.scale,
            levels,
            remaster_env: env::var("APH_TOUR_ENV").unwrap_or_default(),
            looks: match crate::tour::parse_looks(&env::var("APH_TOUR_LOOKS").unwrap_or_default()) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("APH_TOUR_LOOKS: {e}");
                    std::process::exit(2);
                }
            },
            steps: match crate::tour::parse_steps(&env::var("APH_TOUR_STEPS").unwrap_or_default()) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("APH_TOUR_STEPS: {e}");
                    std::process::exit(2);
                }
            },
            wait_s,
            runner: runner(),
        }
    }

    /// The runner command: HEADLESS if set, otherwise this binary's `headless` mode.
    fn runner() -> Vec<String> {
        match env::var("HEADLESS") {
            Ok(path) if !path.is_empty() => vec![path],
            _ => vec![
                env::current_exe().unwrap().display().to_string(),
                "headless".into(),
            ],
        }
    }

    /// One route of `NAME:BINARY[:u120]` (route.sh): a private clone of the binary, the
    /// `=== NAME time load` header, the driver's output minus request and capture lines (and
    /// whatever `keep` drops), then the clone removed. The run's directory stays.
    fn route(
        paths: &Paths,
        spec: &str,
        request: &str,
        game_env: Option<&str>,
        keep: &mut dyn FnMut(&str) -> bool,
    ) -> bool {
        let mut parts = spec.splitn(3, ':');
        let name = parts.next().unwrap();
        let bin = parts
            .next()
            .unwrap_or_else(|| panic!("NAME:BINARY[:u120], got {spec}"));
        let ver = parts.next().unwrap_or("");
        plain_name(name);
        // A bare build name is one of the stack's builds, as in `ab`.
        let bin = if bin.contains('/') {
            PathBuf::from(bin)
        } else {
            paths.stack.join("bin").join(bin)
        };
        let bin = bin.as_path();
        let stk = paths.scratch.join(format!("stk-{name}"));
        fs::create_dir_all(&stk).unwrap();
        let player = stk.join("acit");
        let _ = fs::remove_file(&player);
        assert!(
            Command::new("/bin/cp")
                .arg("-c")
                .arg(bin)
                .arg(&player)
                .status()
                .unwrap()
                .success(),
            "copy {}",
            bin.display()
        );
        let mut runner_args: Vec<String> = ["--owner-slot", "2", "--res-scale"]
            .map(String::from)
            .into();
        runner_args.push(paths.scale.to_string());
        runner_args.push("--player".into());
        runner_args.push(format!("stk-{name}/acit"));
        runner_args.extend(
            env::var("ROUTE_EXTRA")
                .unwrap_or_default()
                .split_whitespace()
                .map(String::from),
        );
        if ver == "u120" {
            runner_args.push("--update120".into());
        }
        let mut emit = |line: &str| {
            if !line.starts_with("[route] requested") && !line.starts_with("Capture") && keep(line)
            {
                println!("{line}");
            }
        };
        let scale = if paths.scale == 1 {
            String::new()
        } else {
            format!(" res-scale {}", paths.scale)
        };
        emit(&format!(
            "=== {name}{scale} {} load {}",
            sys::local_hms(),
            sys::sysctl("vm.loadavg")
        ));
        let (file, text) = sys::binary_size(&player);
        let mb = |b: u64| b as f64 / 1e6;
        emit(&format!(
            "binary: {:.1} MB file, __TEXT {}",
            mb(file),
            text.map_or("n/a".into(), |t| format!("{:.1} MB", mb(t)))
        ));
        // macOS scans an executable the first time each new file runs (XprotectService, about
        // 3 s for the 210 MB game, whatever its contents), and the copy above is a new file
        // every run. A player pays that once per installed build, so it is not boot time: start
        // the copy once without arguments (the game prints its usage and exits before any
        // setup) so the timed boot starts on a binary already scanned.
        emit(&format!(
            "first exec: {:.1} s (macOS scan of the new copy, not counted in boot)",
            sys::first_exec(&player)
        ));
        let run_name = format!("acit-headless-stk-{name}");
        let runner = runner();
        let passed = drive::drive(
            &Route {
                runner: &runner,
                project: &paths.project,
                scratch: &paths.scratch,
                name: &run_name,
                runner_args: &runner_args,
                request,
                game_env,
                measured: paths.measured,
            },
            &mut emit,
        );
        // The runner has exited, and with it the game (its process group is gone).
        if let (Some(t), Ok(mut g)) = (sys::cpu_ticks(), GAME_GONE.lock()) {
            *g = Some((Instant::now(), t));
        }
        sys::remove_quietly(&stk);
        let visual_ok = visual_check(paths, name, &mut emit);
        passed && visual_ok
    }

    /// `u120` for a run of update 1.20, `d100` for the disc's 1.00 (the run's version.txt).
    fn run_ver(run: &Path) -> &'static str {
        let v = fs::read_to_string(run.join("version.txt")).unwrap_or_default();
        if v.to_ascii_lowercase().starts_with("update 01.20") {
            "u120"
        } else {
            "d100"
        }
    }

    /// The visual check after a route (visual.rs): the run's still captures against the
    /// reference for its version and visual settings. True when they match or no reference
    /// exists yet (said so, with how to make one).
    fn visual_check(paths: &Paths, name: &str, emit: &mut dyn FnMut(&str)) -> bool {
        let run = run_dir(paths, name);
        let settings = crate::visual::visual_settings(&run);
        let reference = crate::visual::reference_dir(&paths.stack, run_ver(&run), &settings);
        match crate::visual::check_run(&run, &reference, &crate::visual::DEFAULT) {
            Some((line, ok)) => {
                emit(&line);
                ok
            }
            None => {
                emit(&format!(
                    "visual: no reference at {} yet (look at the captures, then `aph-route visref {name}`)",
                    reference.display()
                ));
                true
            }
        }
    }

    /// Run names become file names under the scratch folder, which the route later deletes, so
    /// a name must be one plain path component: letters, digits, `-`, `_` and `.`, not `.`/`..`.
    pub(crate) fn plain_name(n: &str) {
        assert!(
            crate::preflight::is_plain(n),
            "run name {n:?} must be one plain path component (letters, digits, - _ .)"
        );
    }

    fn run_dir(paths: &Paths, n: &str) -> PathBuf {
        plain_name(n);
        paths.scratch.join(format!("acit-headless-stk-{n}"))
    }

    /// `aph-route preflight COMMAND ARGS...` (preflight.rs), plus what the run needs from the
    /// machine: the scratch and project folders, the game's disk floor, the runner and the
    /// request. Prints each problem, or `preflight OK`.
    fn preflight(paths: &Paths, command: &str, rest: &[String]) -> bool {
        let is_binary = |p: &Path| {
            use std::os::unix::fs::PermissionsExt;
            fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        };
        let mut p = crate::preflight::problems(command, rest, &paths.stack, is_binary);
        for (what, dir) in [("scratch", &paths.scratch), ("project", &paths.project)] {
            if !dir.is_dir() {
                p.push(format!("no {what} folder at {}", dir.display()));
            }
        }
        if paths.scratch.is_dir() {
            let kib = sys::free_kib(&paths.scratch);
            if kib < crate::runner::FLOOR_KIB {
                p.push(format!(
                    "{:.1} GiB free on the scratch volume, below the game's {} GiB floor",
                    kib as f64 / (1 << 20) as f64,
                    crate::runner::FLOOR_KIB >> 20
                ));
            }
        }
        if let Ok(h) = env::var("HEADLESS")
            && !h.is_empty()
            && !is_binary(Path::new(&h))
        {
            p.push(format!("HEADLESS {h} is not an executable file"));
        }
        if let Ok(r) = env::var("APH_ROUTE_REQUEST")
            && r != "rehearse"
            && r != "benchmark"
        {
            p.push(format!(
                "APH_ROUTE_REQUEST {r:?} must be rehearse or benchmark"
            ));
        }
        if command == "playcheck" {
            let bin = aphelion_bin();
            if !is_binary(&bin) {
                p.push(format!("no aphelion at {} (APHELION)", bin.display()));
            }
            let owner = crate::playcheck::profiles(&paths.project).join("default");
            if !owner.join("session.lock").is_file() {
                p.push(format!("no played default profile at {}", owner.display()));
            }
        }
        for problem in &p {
            println!("preflight: {problem}");
        }
        if p.is_empty() {
            println!("preflight OK: {command} {}", rest.join(" "));
        }
        p.is_empty()
    }

    /// The `aphelion` command playcheck runs: `APHELION`, else ~/.local/bin/aphelion.
    fn aphelion_bin() -> PathBuf {
        env::var_os("APHELION")
            .filter(|a| !a.is_empty())
            .map_or_else(|| sys::home().join(".local/bin/aphelion"), PathBuf::from)
    }

    /// Removes a run's directory and its route.txt summary.
    fn clear_run(paths: &Paths, n: &str) {
        let dir = run_dir(paths, n);
        assert!(!dir.is_symlink());
        sys::remove_quietly(&dir);
        let _ = fs::remove_file(
            paths
                .scratch
                .join(format!("acit-headless-stk-{n}.route.txt")),
        );
    }

    /// How long the in-job idle gate waits before it gives up with exit 75. An exclusive
    /// agentq job holds the machine's only exclusive slot while it waits, so when something
    /// already waited for the owner before the job was admitted (a light `aph-route gate` job
    /// it runs `--after`, or agentq's own away gate, `--away-gate`, which tells the job through
    /// `AGENTQ_AWAY_GATE_S`), the in-job gate is only a final check: 2 minutes, enough for the
    /// load average to settle after the previous run of an `ab`, then exit 75, which
    /// `--requeue-on 75` puts back in line at the job's ticket. Otherwise it is the only gate
    /// and waits up to 10 hours. `APH_IDLE_WAIT_S` overrides both.
    pub(super) fn idle_wait_s(var: impl Fn(&str) -> Option<String>) -> u64 {
        if let Some(s) = var("APH_IDLE_WAIT_S").and_then(|v| v.parse().ok()) {
            return s;
        }
        // An exclusive agentq job was admitted past agentq's own call, game and --max-load
        // gates, so it never holds the only exclusive slot for hours here.
        if var("AGENTQ_AWAY_GATE_S").is_some_and(|v| !v.is_empty())
            || var("AGENTQ_CLASS").is_some_and(|v| v == "exclusive")
        {
            120
        } else {
            36_000
        }
    }

    /// Waits until the owner isn't on a call, no game is running, the load average is at most
    /// `APH_MAX_LOAD` and the GPU is at most `APH_MAX_GPU`% busy (the owner can use the Mac for
    /// light work such as reading; keyboard and mouse input don't hold a run),
    /// checking once a minute for up to [`idle_wait_s`] (10 hours by default); then exits 75
    /// ("never idle").
    ///
    /// With `APH_HEALTH_FILE` set (pass the same path to `agentq run/submit --health-file`),
    /// it writes `{"phase":"idle gate","blocked":...,"until":...}` while it waits, so agentq
    /// sees a job blocked on the owner rather than a stalled one, and clears `blocked` once
    /// the run starts.
    fn wait_idle() {
        let wait_s = idle_wait_s(|k| env::var(k).ok());
        let end = Instant::now() + Duration::from_secs(wait_s);
        let deadline = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
            + wait_s;
        let mut warned = false;
        let began = Instant::now();
        let cores = sys::logical_cpus();
        loop {
            // The CPU in use over the next few seconds (CPU_WINDOW), read from the host's tick
            // counters around the GPU reads. The 1-minute load average this replaced still
            // carried the previous run's game for a minute after it exited, so every run of an
            // `ab` after the first waited a full recheck (66 s of each 248 s cycle, 2026-12-07)
            // and an exclusive job admitted right after agentq drained its other jobs exited 75
            // on their lingering load (fct-ab-official1, 2026-12-08).
            // A reading taken when the previous route's game had exited (GAME_GONE) starts
            // the window there, so the teardown between runs counts toward it instead of
            // adding to the wait.
            let (window_start, ticks_from) = GAME_GONE
                .lock()
                .ok()
                .and_then(|mut g| g.take())
                .filter(|(t, _)| t.elapsed() < Duration::from_secs(60))
                .map_or_else(|| (Instant::now(), sys::cpu_ticks()), |(t, k)| (t, Some(k)));
            // `Device Utilization %` is a short-window reading: a paused video or a loading
            // screen reads low for a moment, so gate on the highest of three a second apart.
            let reads: Vec<Option<u64>> = (0..3)
                .map(|i| {
                    if i > 0 {
                        thread::sleep(Duration::from_secs(1));
                    }
                    sys::gpu_util_pct()
                })
                .collect();
            if let Some(rest) = CPU_WINDOW.checked_sub(window_start.elapsed()) {
                thread::sleep(rest);
            }
            let busy_cores = ticks_from
                .zip(sys::cpu_ticks())
                .and_then(|(a, b)| sys::busy_cores(a, b, cores));
            let gpu = reads.iter().flatten().copied().max();
            if gpu.is_none() && !warned {
                eprintln!("idle gate: GPU utilisation unreadable (ioreg); the GPU check is off");
                warned = true;
            }
            let gpu = gpu.unwrap_or(0);
            let call = sys::av_busy();
            let game = sys::game_running(GAME_PROCS);
            // Without the tick counters, fall back on the load average.
            let load = busy_cores.unwrap_or_else(load1);
            let busy = load > max_load();
            if gpu <= max_gpu() && !call && !game && !busy {
                let waited = began.elapsed().as_secs_f64();
                if waited > 2.0 * CPU_WINDOW.as_secs_f64() {
                    println!("idle gate: waited {waited:.0} s");
                }
                health(&serde_json::json!({ "phase": "running" }));
                return;
            }
            let why = if game {
                "a game is running".to_string()
            } else if call {
                "owner on a call".to_string()
            } else if gpu > max_gpu() {
                "GPU busy (another app)".to_string()
            } else if busy_cores.is_some() {
                format!("machine busy ({load:.1} cores in use)")
            } else {
                "machine busy (load average)".to_string()
            };
            health(&serde_json::json!({
                "phase": "idle gate",
                "blocked": why,
                "until": deadline,
            }));
            if Instant::now() >= end {
                println!("never idle ({why}); exit 75 to give the slot back and requeue");
                exit(75);
            }
            for _ in 0..GATE_RECHECK_S {
                if CANCEL.load(Ordering::SeqCst) {
                    exit(130);
                }
                thread::sleep(Duration::from_secs(1));
            }
        }
    }

    /// The host's CPU ticks when the last route's game had exited, and when: the idle gate's
    /// next window starts there (one thread writes it after a route, the same thread takes it
    /// in the gate; the mutex is only for the static).
    static GAME_GONE: std::sync::Mutex<Option<(Instant, [u32; 4])>> = std::sync::Mutex::new(None);

    /// How long the idle gate measures the machine's CPU use: long enough that a lull of a
    /// second or two in a busy build doesn't pass it.
    const CPU_WINDOW: Duration = Duration::from_secs(5);
    /// Seconds between the idle gate's checks. A check is cheap (the tick counters, three
    /// `ioreg` reads, `av-busy`, `pgrep`), so a run starts within seconds of the machine going
    /// quiet instead of up to a minute later.
    const GATE_RECHECK_S: u32 = 10;

    /// Writes `v` to `APH_HEALTH_FILE` (atomically, through a temporary file) when it's set.
    fn health(v: &serde_json::Value) {
        let Some(path) = env::var_os("APH_HEALTH_FILE").map(PathBuf::from) else {
            return;
        };
        let tmp = path.with_extension("tmp");
        if fs::write(&tmp, v.to_string()).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }

    fn matches_any(line: &str, starts: &[&str], contains: &[&str]) -> bool {
        starts.iter().any(|s| line.starts_with(s)) || contains.iter().any(|c| line.contains(c))
    }

    /// The lines aphroute.sh and mbcheck.sh keep.
    pub(super) fn check_line(line: &str) -> bool {
        matches_any(
            line,
            &[
                "===",
                "metrics:",
                "audio:",
                "binary:",
                "contention:",
                "visual:",
            ],
            &[
                "moving FPS",
                "validity",
                "exit",
                "panicked",
                "assertion",
                "floor",
            ],
        )
    }

    /// Copies the run's PNG captures to STACK/samples/N-1.png, N-2.png, ... (clones).
    fn keep_samples(paths: &Paths, n: &str) {
        let Ok(entries) = fs::read_dir(run_dir(paths, n)) else {
            return;
        };
        let mut pngs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "png"))
            .collect();
        let index = |p: &Path| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.rsplit('-').next())
                .and_then(|v| v.parse::<u32>().ok())
        };
        pngs.sort_by_key(|p| (index(p), p.clone()));
        let samples = paths.stack.join("samples");
        fs::create_dir_all(&samples).unwrap();
        for (i, p) in pngs.iter().enumerate() {
            let dest = samples.join(format!("{n}-{}.png", i + 1));
            let _ = fs::remove_file(&dest);
            let _ = Command::new("/bin/cp").arg("-c").arg(p).arg(&dest).status();
        }
    }

    /// A side's spec as part of a run name: anything but letters, digits, `-` and `.`
    /// becomes `_`, so env values with paths (`APH_SPIKE_SAMPLES=/x/y`) still make one plain
    /// path component. A name longer than [`RUN_NAME_MAX`] keeps its start and ends in a hash
    /// of the whole spec: a preset's env plus a variant's (Battery saver's is 150 bytes) went
    /// past the 255-byte file name limit in the runner's `acit-headless-stk-NAME.route.txt`.
    pub(super) fn run_name(spec: &str) -> String {
        let plain: String = spec
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if plain.len() <= RUN_NAME_MAX {
            return plain;
        }
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(spec.as_bytes());
        let hex: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
        format!("{}-h{hex}", &plain[..RUN_NAME_MAX - 18])
    }

    /// The longest run name part from a spec: room for `acit-headless-stk-abNN-sN-` and
    /// `.route.txt` around it in a 255-byte file name.
    pub(super) const RUN_NAME_MAX: usize = 200;

    /// `BIN%K=V,K=V` -> (BIN, ",K=V,K=V"); a plain BIN has no extra env.
    pub(super) fn split_env(spec: &str) -> (&str, String) {
        match spec.split_once('%') {
            Some((bin, env)) => (bin, format!(",{env}")),
            None => (spec, String::new()),
        }
    }

    /// A finished run's numbers for the `ab` summary: `None` unless it was VALID and wrote
    /// its metrics. Read before the run's directory and summary are cleared.
    fn valid_run_json(paths: &Paths, n: &str) -> Option<serde_json::Value> {
        (run_validity(paths, n) == "VALID").then_some(())?;
        let json = fs::read_to_string(run_dir(paths, n).join("metrics.json")).ok()?;
        let v: serde_json::Value = serde_json::from_str(&json).ok()?;
        ab_stats::Run::from_json(&v).map(|_| v)
    }

    /// The `validity ...` word of a finished run's summary (`VALID`, `INVALID(load)`,
    /// `UNMEASURED`), empty when there is none. Read before the run's summary is cleared.
    fn run_validity(paths: &Paths, n: &str) -> String {
        fs::read_to_string(
            paths
                .scratch
                .join(format!("acit-headless-stk-{n}.route.txt")),
        )
        .ok()
        .and_then(|s| {
            s.lines().find_map(|l| {
                l.starts_with("captures ")
                    .then(|| l.rsplit_once("; validity "))
                    .flatten()
                    .map(|(_, v)| v.trim().to_string())
            })
        })
        .unwrap_or_default()
    }

    /// Keeps a finished run's game log, frame intervals and metrics in STACK/samples as
    /// `<run>-game.log`, `<run>-intervals-ns.txt` and `<run>-metrics.json` (about 200 KB a
    /// run), so an A/B's numbers can be traced afterwards and its frames replayed (a shorter
    /// or adaptive window has to show it reaches the same verdicts on recorded A/Bs).
    fn keep_run_files(paths: &Paths, n: &str, kept_as: &str) {
        let samples = paths.stack.join("samples");
        if fs::create_dir_all(&samples).is_ok() {
            for f in ["game.log", "intervals-ns.txt", "metrics.json"] {
                let _ = fs::copy(
                    run_dir(paths, n).join(f),
                    samples.join(format!("{kept_as}-{f}")),
                );
            }
        }
    }

    fn now_s() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    /// The shared-base key of this A/B's base (shared_base.rs): its binary, this runner, the
    /// route, every setting that reaches the game and the host model. `None` with
    /// a single side or no agentq.
    fn shared_base_key(paths: &Paths, tag: &str, sides: &[&str]) -> Option<String> {
        if sides.len() < 2 {
            return None;
        }
        let (bin, extra) = split_env(sides[0]);
        let mut settings: Vec<String> = format!("{BENCH_ENV}{extra}")
            .split(',')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        settings.sort();
        let envs: Vec<String> = [
            "ROUTE_EXTRA",
            "HEADLESS",
            "RCCIT_PASS_ENV",
            "RCCIT_EXTRA_ENV",
        ]
        .iter()
        .map(|k| format!("{k}={}", env::var(k).unwrap_or_default()))
        .collect();
        let text = format!(
            "route={tag} settings={} scale={} {} host={}",
            settings.join(","),
            paths.scale,
            envs.join(" "),
            sys::sysctl("hw.model")
        );
        crate::shared_base::key(
            &paths.stack.join("bin").join(bin),
            &env::current_exe().ok()?,
            &text,
        )
    }

    /// The resume state of this A/B (ab_state.rs), keyed by everything that decides its
    /// numbers: the command, every side's binary, this runner, the benchmark and run
    /// environment.
    fn ab_resume_state(
        paths: &Paths,
        tag: &str,
        sides: &[&str],
        rounds: u32,
    ) -> crate::ab_state::State {
        let dir = paths.scratch.join("ab-state");
        crate::ab_state::sweep(&dir);
        let mut files: Vec<PathBuf> = sides
            .iter()
            .map(|s| paths.stack.join("bin").join(split_env(s).0))
            .collect();
        files.sort();
        files.dedup();
        if let Ok(me) = env::current_exe() {
            files.push(me);
        }
        let scale = paths.scale.to_string();
        let envs: Vec<String> = [
            "ROUTE_EXTRA",
            "HEADLESS",
            "RCCIT_PASS_ENV",
            "RCCIT_EXTRA_ENV",
        ]
        .iter()
        .map(|k| format!("{k}={}", env::var(k).unwrap_or_default()))
        .collect();
        let mut parts: Vec<&str> = vec!["ab-v1", tag, &scale, BENCH_ENV];
        parts.extend(sides.iter().copied());
        parts.extend(envs.iter().map(String::as_str));
        let fresh = env::var("APH_AB_FRESH").is_ok_and(|v| v == "1");
        match crate::ab_state::key(&parts, &files) {
            Ok(key) => crate::ab_state::State::open(
                &dir.join(format!("{key}.json")),
                sides.len(),
                rounds,
                now_s(),
                fresh,
            ),
            // A binary that can't be read fails the run itself; resume nothing.
            Err(_) => crate::ab_state::State::in_memory(),
        }
    }

    /// `sides[0]` is the base, the rest variants (a binary, or a binary with extra env), all
    /// in one job: every round runs each side once in the rotated order of
    /// [`ab_stats::order`], and the summary pairs each variant with the base of its round.
    fn ab(paths: &Paths, tag: &str, sides: &[&str], rounds: u32) -> bool {
        let mut ok = true;
        if !ab_stats::balanced(sides.len(), rounds) {
            eprintln!(
                "ab: warning: {rounds} rounds of {} sides don't put each side in each place equally often; drift over the job will favour some variants (use a multiple of {})",
                sides.len(),
                sides.len()
            );
        }
        // Each round's numbers per side, for the paired summary at the end.
        let mut runs: Vec<Vec<Option<ab_stats::Run>>> =
            vec![vec![None; sides.len()]; rounds as usize];
        // Runs whose contention line carries a load warning: still VALID, but 1% lows and
        // hitches from them read the machine, not the change (2026-12-06 edge-wait ABBA).
        let mut loaded: Vec<String> = Vec::new();
        let mut state = ab_resume_state(paths, tag, sides, rounds);
        if !state.records.is_empty() {
            let last = state.records.iter().map(|r| r.finished).max().unwrap_or(0);
            let mut kept: Vec<u32> = state.records.iter().map(|r| r.round).collect();
            kept.sort_unstable();
            kept.dedup();
            println!(
                "ab: resuming: round(s) {kept:?} kept from an earlier attempt of this A/B (last run finished {} s ago); APH_AB_FRESH=1 starts over",
                now_s().saturating_sub(last)
            );
            for r in &state.records {
                ok &= r.passed;
                runs[r.round as usize - 1][r.side] =
                    r.metrics.as_ref().and_then(ab_stats::Run::from_json);
                if r.loaded {
                    loaded.push(r.name.clone());
                }
            }
        }
        // Base runs shared between A/Bs (shared_base.rs): when another A/B stored a run of
        // this base for every round still to run, within the last 30 minutes, the base isn't
        // run again.
        let shared_key = shared_base_key(paths, tag, sides);
        let shared_tmp = paths
            .scratch
            .join(format!("shared-base-{}", std::process::id()));
        // Fresh base runs are always stored; reusing them is opt-in (APH_AB_REUSE_BASE=1):
        // a variant run under load can't be cancelled by a base run made before it.
        if let Some(key) = shared_key
            .as_ref()
            .filter(|_| env::var("APH_AB_REUSE_BASE").is_ok_and(|v| v == "1"))
        {
            let need: Vec<u32> = (1..=rounds).filter(|&p| !state.has(p, 0)).collect();
            let stored = crate::shared_base::fetch(key, &shared_tmp, now_s());
            if need.is_empty() {
                // Every round's base is already in the resume state.
            } else if stored.len() >= need.len() {
                for (&p, s) in need.iter().zip(&stored) {
                    println!(
                        "ab: base for round {p} reused: {} (finished {} s ago, stored by another A/B; unset APH_AB_REUSE_BASE to run it)",
                        s.name,
                        now_s().saturating_sub(s.finished)
                    );
                    runs[p as usize - 1][0] = ab_stats::Run::from_json(&s.metrics);
                    let was_loaded = s.metrics["load_warning"].as_bool() == Some(true);
                    if was_loaded {
                        loaded.push(format!("reused {}", s.name));
                    }
                    state.push(crate::ab_state::Record {
                        round: p,
                        side: 0,
                        metrics: Some(s.metrics.clone()),
                        loaded: was_loaded,
                        passed: true,
                        name: format!("reused-{}", s.name),
                        finished: s.finished,
                    });
                }
            } else {
                println!(
                    "ab: base runs from other A/Bs: {} within 30 minutes, {} needed; running the base",
                    stored.len(),
                    need.len()
                );
            }
        }
        // Reruns of runs made INVALID by contention alone (load, a call, another game), so a
        // burst of outside load costs one run rather than its pair (APH_AB_RERUNS, default 2
        // an A/B).
        let rerun_budget: u32 = env::var("APH_AB_RERUNS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2);
        for (p, side) in ab_stats::order(sides.len(), rounds) {
            if state.has(p, side) {
                continue;
            }
            let spec = sides[side];
            // The side's index keeps names apart when two sides share a spec.
            let n = format!("ab{p}-s{side}-{}", run_name(spec));
            let (bin, extra) = split_env(spec);
            let game_env = format!("{BENCH_ENV}{extra}");
            let bin = paths.stack.join("bin").join(bin);
            let spec = format!("{n}:{}:{tag}", bin.display());
            loop {
                wait_idle();
                clear_run(paths, &n);
                let passed = route(paths, &spec, "benchmark", Some(&game_env), &mut |l| {
                    matches_any(
                        l,
                        &[
                            "===",
                            "metrics:",
                            "power:",
                            "audio:",
                            "binary:",
                            "contention:",
                            "visual:",
                        ],
                        &["moving FPS", "validity"],
                    )
                });
                let validity = run_validity(paths, &n);
                if state.reruns < rerun_budget
                    && crate::ab_state::contention_only(&validity)
                    && !CANCEL.load(Ordering::SeqCst)
                {
                    state.note_rerun();
                    // The invalid run's files stay too, as <run>-rerunN-*, for judging the
                    // contention that cost it.
                    keep_run_files(paths, &n, &format!("{n}-rerun{}", state.reruns));
                    println!(
                        "ab: {n} was {validity}; running it again ({} rerun(s) left)",
                        rerun_budget - state.reruns
                    );
                    clear_run(paths, &n);
                    continue;
                }
                keep_run_files(paths, &n, &n);
                ok &= passed;
                let metrics = valid_run_json(paths, &n);
                runs[p as usize - 1][side] = metrics.as_ref().and_then(ab_stats::Run::from_json);
                let is_loaded = loaded_run(paths, &n);
                if is_loaded {
                    loaded.push(n.clone());
                }
                // Runs with a load warning are shared too (the game's own threads put most
                // runs over the limit at times); the reusing A/B lists them in its warning.
                if side == 0
                    && let (Some(key), Some(m)) = (&shared_key, &metrics)
                {
                    let mut m = m.clone();
                    m["load_warning"] = is_loaded.into();
                    crate::shared_base::store(
                        key,
                        &shared_tmp,
                        &crate::shared_base::Stored {
                            finished: now_s(),
                            name: n.clone(),
                            metrics: m,
                        },
                        &run_dir(paths, &n).join("intervals-ns.txt"),
                    );
                }
                if !CANCEL.load(Ordering::SeqCst)
                    && !crate::sys::STEPPING_ASIDE.load(Ordering::SeqCst)
                {
                    state.push(crate::ab_state::Record {
                        round: p,
                        side,
                        metrics,
                        loaded: is_loaded,
                        passed,
                        name: n.clone(),
                        finished: now_s(),
                    });
                }
                break;
            }
            clear_run(paths, &n);
            if CANCEL.load(Ordering::SeqCst) {
                // The rounds done so far still pair up (gaps are left out), so hours of
                // runs don't end with no numbers.
                println!("ab: cancelled after round {p}; summary of the runs so far:");
                for line in ab_stats::variant_summary(sides, &runs[..p as usize]) {
                    println!("{line}");
                }
                return false;
            }
        }
        state.remove();
        for line in ab_stats::variant_summary(sides, &runs) {
            println!("{line}");
        }
        if !loaded.is_empty() {
            println!(
                "ab: warning: load above the limit during {} run(s) ({}); treat 1% low and hitch differences from their pairs as unproven and rerun on a quiet machine",
                loaded.len(),
                loaded.join(", ")
            );
        }
        ok
    }

    /// Whether a route summary's `contention:` line says load passed the limit.
    pub(super) fn has_load_warning(summary: &str) -> bool {
        summary
            .lines()
            .any(|l| l.starts_with("contention:") && l.contains("(warning)"))
    }

    /// Whether a finished run's `contention:` line carries a load warning. Read before the
    /// run's summary is cleared.
    fn loaded_run(paths: &Paths, n: &str) -> bool {
        fs::read_to_string(
            paths
                .scratch
                .join(format!("acit-headless-stk-{n}.route.txt")),
        )
        .is_ok_and(|s| has_load_warning(&s))
    }

    /// PGO training: RUNS idle-gated benchmark routes of one `APH_PGO=generate` build. Each
    /// run covers boot, the menu, the Zolar Forest load and the route, and the binary
    /// writes its counters into its lift's `pgo/raw` as it goes (games/acit/BUILDING.md).
    fn train(paths: &Paths, tag: &str, bin: &str, runs: u32) -> bool {
        let mut ok = true;
        for r in 1..=runs {
            let n = format!("train{r}-{bin}");
            wait_idle();
            clear_run(paths, &n);
            let spec = format!("{n}:{}:{tag}", paths.stack.join("bin").join(bin).display());
            ok &= route(paths, &spec, "benchmark", Some(BENCH_ENV), &mut |l| {
                matches_any(
                    l,
                    &["===", "metrics:", "audio:", "contention:"],
                    &["moving FPS", "validity"],
                )
            });
            clear_run(paths, &n);
            if CANCEL.load(Ordering::SeqCst) {
                return false;
            }
        }
        ok
    }

    fn check(paths: &Paths, name: &str) -> bool {
        wait_idle();
        // Aphelion plays update 1.20 only (2026-12-09).
        let n = format!("route-{name}-120");
        clear_run(paths, &n);
        let bin = paths.stack.join("bin").join(format!("{name}-120"));
        let spec = format!("{n}:{}:u120", bin.display());
        let ok = route(paths, &spec, "benchmark", Some(BENCH_ENV), &mut check_line);
        keep_samples(paths, &n);
        clear_run(paths, &n);
        ok && !CANCEL.load(Ordering::SeqCst)
    }

    /// The res-scale check: one idle-gated 1.20 benchmark of NAME-120 at each of 2x, 3x and 4x
    /// internal resolution (`--res-scale` is ignored here). Run at each batch review and after
    /// rendering or shader changes, not on every A/B.
    fn rescheck(paths: &Paths, name: &str) -> bool {
        let mut ok = true;
        for scale in [2, 3, 4] {
            let at = Paths {
                stack: paths.stack.clone(),
                scratch: paths.scratch.clone(),
                project: paths.project.clone(),
                scale,
                measured: paths.measured,
            };
            wait_idle();
            let n = format!("rescheck-{name}-120-x{scale}");
            clear_run(&at, &n);
            let bin = at.stack.join("bin").join(format!("{name}-120"));
            let spec = format!("{n}:{}:u120", bin.display());
            ok &= route(&at, &spec, "benchmark", Some(BENCH_ENV), &mut check_line);
            keep_samples(&at, &n);
            clear_run(&at, &n);
            if CANCEL.load(Ordering::SeqCst) {
                return false;
            }
        }
        ok
    }

    /// Every native SPU kernel: its check-mode log tag, its switch, and its job's GUID word.
    /// The inline transform check runs the transform kernel in Rust on the PPU thread against
    /// the queued job, which it makes run lifted, so `[aph-xform]` stays quiet and
    /// `[aph-inline-xform]` reports the transform kernel's Rust-against-lifted comparison.
    const KERNELS: [(&str, &str, &str); 6] = [
        ("[aph-bounds]", "APH_NATIVE_BOUNDS", "429de002"),
        ("[aph-xform]", "APH_NATIVE_XFORM", "43f00602"),
        ("[aph-inline-xform]", "APH_INLINE_XFORM", "43f00602"),
        ("[aph-collide]", "APH_NATIVE_COLLIDE", "4248d602"),
        ("[aph-mats]", "APH_NATIVE_MATS", "4244aa02"),
        ("[aph-narrow-mesh]", "APH_NATIVE_NARROW", "43593402"),
    ];

    /// Check mode for every native kernel and native PPU function, on 1.20 (the one version
    /// Aphelion plays since 2026-12-09).
    fn mbcheck(paths: &Paths, name: &str) -> bool {
        mbcheck_one(paths, name, "120", "u120")
    }

    fn mbcheck_one(paths: &Paths, name: &str, v: &str, tag: &str) -> bool {
        wait_idle();
        let switches: String = KERNELS.iter().map(|k| format!(",{}=check", k.1)).collect();
        // The native PPU functions (crates/engine ppu_native) too: they run in Rust by
        // default on both versions, through each lift's own hook addresses.
        let game_env = format!("{BENCH_ENV}{switches},APH_NATIVE_PPU=check,SPU_JOB_STATS=1");
        let n = format!("mbcheck-{name}-{v}");
        clear_run(paths, &n);
        let bin = paths.stack.join("bin").join(format!("{name}-{v}"));
        let spec = if tag.is_empty() {
            format!("{n}:{}", bin.display())
        } else {
            format!("{n}:{}:{tag}", bin.display())
        };
        let ok = route(paths, &spec, "benchmark", Some(&game_env), &mut check_line);
        let log = run_dir(paths, &n).join("game.log");
        let text = fs::read(&log)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let tail = |lines: Vec<&str>, k: usize| {
            for l in &lines[lines.len().saturating_sub(k)..] {
                println!("{l}");
            }
        };
        // Each kernel's own last lines, so a chatty kernel can't push another's final count out.
        for k in KERNELS.iter() {
            tail(text.lines().filter(|l| l.contains(k.0)).collect(), 20);
        }
        // `[aph-ppu KEY]`: each native PPU function's counts and any differences.
        tail(
            text.lines().filter(|l| l.contains("[aph-ppu ")).collect(),
            40,
        );
        // `[aph-guard]`: a job whose lanes keep other DMA guard windows than another's.
        tail(
            text.lines().filter(|l| l.contains("[aph-guard]")).collect(),
            8,
        );
        tail(
            text.lines()
                .filter(|l| {
                    let l = l.to_ascii_lowercase();
                    KERNELS.iter().any(|k| l.contains(k.2))
                })
                .collect(),
            3 * KERNELS.len(),
        );
        let samples = paths.stack.join("samples");
        fs::create_dir_all(&samples).unwrap();
        let _ = fs::copy(&log, samples.join(format!("{n}-game.log")));
        keep_samples(paths, &n);
        clear_run(paths, &n);
        ok
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::harness::{
        RUN_NAME_MAX, check_line, has_load_warning, idle_wait_s, plain_name, run_name, split_env,
    };

    #[test]
    fn in_job_gate_is_short_after_an_outside_gate() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|p| p.0 == k).map(|p| p.1.to_string())
        };
        assert_eq!(idle_wait_s(env(&[])), 36_000);
        assert_eq!(idle_wait_s(env(&[("AGENTQ_AWAY_GATE_S", "300")])), 120);
        assert_eq!(idle_wait_s(env(&[("AGENTQ_CLASS", "exclusive")])), 120);
        assert_eq!(
            idle_wait_s(env(&[
                ("AGENTQ_AWAY_GATE_S", "300"),
                ("APH_IDLE_WAIT_S", "60")
            ])),
            60
        );
        assert_eq!(idle_wait_s(env(&[("APH_IDLE_WAIT_S", "900")])), 900);
        assert_eq!(idle_wait_s(env(&[("APH_IDLE_WAIT_S", "x")])), 36_000);
    }

    #[test]
    fn plain_names_pass() {
        plain_name("ab1-col1-120");
        plain_name("route-br2-120");
    }

    #[test]
    #[should_panic(expected = "one plain path component")]
    fn path_names_fail() {
        plain_name("x/../../../Projects/rccit-recomp/user-data");
    }

    #[test]
    #[should_panic(expected = "one plain path component")]
    fn dot_dot_fails() {
        plain_name("..");
    }

    #[test]
    fn run_names_with_paths_are_plain() {
        let n = format!(
            "ab1-{}",
            run_name("pgu-120%APH_SPIKE_SAMPLES=/x/y/s-pgu,K=1")
        );
        assert_eq!(n, "ab1-pgu-120_APH_SPIKE_SAMPLES__x_y_s-pgu_K_1");
        plain_name(&n);
    }

    #[test]
    fn long_run_names_end_in_a_hash() {
        let base = format!("b-120%{}", "APH_K=1,".repeat(40));
        let (a, b) = (
            run_name(&format!("{base}X=1")),
            run_name(&format!("{base}X=2")),
        );
        assert_eq!(a.len(), RUN_NAME_MAX);
        assert_ne!(a, b);
        assert_eq!(a, run_name(&format!("{base}X=1")));
        assert!(a.starts_with("b-120_APH_K_1_"));
        plain_name(&a);
    }

    #[test]
    fn game_env_suffix() {
        assert_eq!(
            split_env("col1-120%APH_NATIVE_BOUNDS=0,X=1"),
            ("col1-120", ",APH_NATIVE_BOUNDS=0,X=1".into())
        );
        assert_eq!(split_env("col1-120"), ("col1-120", String::new()));
    }

    #[test]
    fn load_warning_is_read_from_contention() {
        assert!(has_load_warning(
            "x\ncontention: 41 samples; owner input 0, call 0, other game 0; load above 6.0 in 14 (warning), above 12.0 in 0; worst load 6.53"
        ));
        assert!(!has_load_warning(
            "contention: 41 samples; owner input 0, call 0, other game 0; load above 6.0 in 0, above 12.0 in 0; worst load 5.20"
        ));
    }

    #[test]
    fn check_keeps_contention() {
        assert!(check_line(
            "contention: 40 samples; owner input 0, call 0, other game 0; load above 6.0 in 0, above 12.0 in 0; worst load 2.00"
        ));
    }
}
