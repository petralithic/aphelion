//! Lifted C against Rust kernels on the same recorded game runs (docs/replay-benchmarks.md).
//!
//! For each recorded job whose lifted code is compiled in, it loads 64 runs spread over the
//! recording (all of them with `APH_REPLAY_FULL=1`), replays each once through the lifted code
//! and checks it against the recording (local store, kept registers, PUTs), and the same for
//! the job's Rust kernel when it has one; any difference fails the benchmark. Then
//! `<job>/lifted` and `<job>/rust` time whole passes over those runs, reported per run. Only
//! the function call is timed, not the local store put back between runs.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use aphelion_engine::replay::{self, Bench, Job, Recording, ReplayMfc};
use aphelion_lifted_replay::Lifted;
use criterion::{BenchmarkId, Criterion, SamplingMode, criterion_group, criterion_main};
use perihelion_runtime::spu::ls::Ls;

/// Replays run `run` through the lifted code, in place in the context's local store (`b` is
/// over it), and with `check` compares the result with the recording.
/// `APH_REPLAY_COLD=1`: before each timed run, write a 64 MiB buffer (more than the M1 Pro's
/// 12 MiB L2 and 24 MiB system cache), so the run starts with cold caches, as a job in the game
/// often does. Untimed.
fn scrub() {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("APH_REPLAY_COLD").is_some_and(|v| v != "0")) {
        return;
    }
    static mut BUF: Vec<u64> = Vec::new();
    // SAFETY: the bench is single-threaded; nothing else touches BUF.
    let buf = unsafe { &mut *std::ptr::addr_of_mut!(BUF) };
    if buf.is_empty() {
        buf.resize(64 << 17, 0);
    }
    for (i, w) in buf.iter_mut().enumerate().step_by(8) {
        *w = w.wrapping_add(i as u64);
    }
    std::hint::black_box(&buf);
}

/// Instructions and cycles of the checked runs of the job being verified (the
/// thread's own counters), for comparing with `APH_JOB_TIME` in the game.
static COUNTS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Adds what this thread did since `c0`.
fn count_since(c0: [u64; 2]) {
    let c1 = aphelion_engine::record::counts();
    COUNTS[0].fetch_add(c1[0].wrapping_sub(c0[0]), Ordering::Relaxed);
    COUNTS[1].fetch_add(c1[1].wrapping_sub(c0[1]), Ordering::Relaxed);
}

/// Prints [`COUNTS`] for `runs` runs and clears them.
fn report_counts(job: Job, what: &str, runs: usize) {
    let n = runs.max(1) as f64;
    let [ins, cyc] = COUNTS
        .each_ref()
        .map(|c| c.swap(0, Ordering::Relaxed) as f64);
    eprintln!(
        "replay {} {what}: {:.2} M instructions, {:.2} M cycles a checked run, IPC {:.2}",
        job.name(),
        ins / n / 1e6,
        cyc / n / 1e6,
        ins / cyc.max(1.0)
    );
}

fn lifted_run(
    l: &mut Lifted,
    rec: &Recording,
    run: &replay::Run,
    b: &mut Bench,
    timed: &mut Duration,
    check: bool,
) -> Result<(), String> {
    let mut regs = b.prepare(rec, run);
    scrub();
    // SAFETY: the lifted context's local store, on this thread.
    let mut mfc = unsafe { ReplayMfc::new(b.ls_ptr(), run) };
    let c0 = if check {
        aphelion_engine::record::counts()
    } else {
        [0; 2]
    };
    let t = Instant::now();
    let r = l.call(rec.job, &mut regs, &mut mfc);
    *timed += t.elapsed();
    if check {
        count_since(c0);
    }
    r?;
    if !check {
        return Ok(());
    }
    b.check(rec, run, &regs, &mfc)
}

fn rust_run(
    k: replay::Kernel,
    rec: &Recording,
    run: &replay::Run,
    b: &mut Bench,
    timed: &mut Duration,
) {
    let mut regs = b.prepare(rec, run);
    scrub();
    let p = b.ls_ptr();
    // SAFETY: the bench's own local store, on this thread.
    let mut mfc = unsafe { ReplayMfc::new(p, run) };
    // SAFETY: as above.
    let mut ls = unsafe { Ls::from_ptr(p) };
    let t = Instant::now();
    k(&mut ls, &mut regs, &mut mfc);
    *timed += t.elapsed();
    std::hint::black_box(&regs);
}

fn report(job: Job, what: &str, rec: &Recording, bad: &[(usize, String)]) {
    let n = rec.runs.len().max(1) as f64;
    let game_us = rec.runs.iter().map(|r| r.game_ns).sum::<u64>() as f64 / n / 1e3;
    let xfers = rec.runs.iter().map(|r| r.xfers.len()).sum::<usize>() as f64 / n;
    let bytes = rec
        .runs
        .iter()
        .flat_map(|r| &r.xfers)
        .map(|x| x.data.len())
        .sum::<usize>() as f64
        / n;
    if std::env::var_os("APH_REPLAY_STRIDES").is_some() {
        // How the transfers walk guest memory: next to the last one, within 4 KiB of it, or further.
        let (mut next, mut near, mut far) = (0usize, 0usize, 0usize);
        for r in &rec.runs {
            for w in r.xfers.windows(2) {
                let end = w[0].ea.wrapping_add(w[0].data.len() as u32);
                match w[1].ea.wrapping_sub(end) as i32 {
                    0 => next += 1,
                    d if d.unsigned_abs() < 4096 => near += 1,
                    _ => far += 1,
                }
            }
        }
        eprintln!(
            "replay {}: transfers next {next}, near {near}, far {far}",
            job.name()
        );
    }
    eprintln!(
        "replay {} {what}: {} runs, {} differ; {game_us:.1} us a run in the game (recording on), \
         {xfers:.0} transfers ({bytes:.0} bytes) a run",
        job.name(),
        rec.runs.len(),
        bad.len()
    );
    for (i, why) in bad.iter().take(8) {
        eprintln!("  run {i}: {why}");
    }
}

fn jobs(c: &mut Criterion) {
    let Some(mut l) = Lifted::new() else {
        eprintln!(
            "lifted replay: no lifted SPU code compiled in (docs/replay-benchmarks.md), skipped"
        );
        return;
    };
    let dir = replay::default_dir();
    for job in Job::ALL {
        if !l.has(job) {
            eprintln!("replay {}: no lifted source, skipped", job.name());
            continue;
        }
        let Some(rec) = replay::load_job(&dir, job) else {
            eprintln!(
                "replay {}: no recording at {}, skipped",
                job.name(),
                job.file(&dir).display()
            );
            continue;
        };
        // SAFETY: the context's local store; only this loop uses it, through `b` and the code
        // it replays.
        let mut b = unsafe { Bench::over(l.ls()) };
        let mut sink = Duration::ZERO;
        let bad: Vec<(usize, String)> = replay::with_spu_float_mode(|| {
            rec.runs
                .iter()
                .filter_map(|run| {
                    lifted_run(&mut l, &rec, run, &mut b, &mut sink, true)
                        .err()
                        .map(|e| (run.index, e))
                })
                .collect()
        });
        report(job, "lifted", &rec, &bad);
        report_counts(job, "lifted", rec.runs.len());
        assert!(
            bad.is_empty(),
            "{}: the lifted code differs from the recording",
            job.name()
        );
        // With a Rust kernel, both are timed on the runs it takes (the same inputs).
        let all = rec;
        let kernel = replay::rust_kernel(job);
        let rec = if kernel.is_some() {
            all.into_rust()
        } else {
            all
        };
        if rec.runs.is_empty() {
            eprintln!(
                "replay {}: the Rust kernel takes none of the runs",
                job.name()
            );
            continue;
        }
        if let Some(k) = kernel {
            let bad = replay::with_spu_float_mode(|| {
                replay::verify(&rec, |ls, r, m| {
                    let c0 = aphelion_engine::record::counts();
                    k(ls, r, m);
                    count_since(c0);
                })
            });
            report_counts(job, "rust", rec.runs.len());
            report(job, "rust", &rec, &bad);
            assert!(
                bad.is_empty(),
                "{}: the Rust kernel differs from the recording",
                job.name()
            );
        }
        // Each sample is whole passes over the loaded runs (a quick sample or all of them).
        let mut g = c.benchmark_group(job.name());
        g.sampling_mode(SamplingMode::Flat);
        let n = rec.runs.len();
        {
            g.bench_with_input(BenchmarkId::new("lifted", n), &n, |bn, &n| {
                bn.iter_custom(|iters| {
                    replay::with_spu_float_mode(|| {
                        replay::per_run(iters, n, |i| {
                            let mut t = Duration::ZERO;
                            let _ = lifted_run(&mut l, &rec, &rec.runs[i], &mut b, &mut t, false);
                            t
                        })
                    })
                })
            });
            if let Some(k) = kernel {
                g.bench_with_input(BenchmarkId::new("rust", n), &n, |bn, &n| {
                    bn.iter_custom(|iters| {
                        replay::with_spu_float_mode(|| {
                            replay::per_run(iters, n, |i| {
                                let mut t = Duration::ZERO;
                                rust_run(k, &rec, &rec.runs[i], &mut b, &mut t);
                                t
                            })
                        })
                    })
                });
            }
        }
        g.finish();
    }
}

/// Short runs in the quick mode, longer with `APH_REPLAY_FULL=1`.
fn replay_config() -> Criterion {
    let (warm, measure) = if replay::full() {
        (500, 3000)
    } else {
        (200, 1000)
    };
    Criterion::default()
        .warm_up_time(Duration::from_millis(warm))
        .measurement_time(Duration::from_millis(measure))
        .sample_size(10)
}

criterion_group! {
    name = benches;
    config = replay_config();
    targets = jobs
}
criterion_main!(benches);
