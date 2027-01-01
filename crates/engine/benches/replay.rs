//! The Rust SPU kernels on recorded game runs (docs/replay-benchmarks.md).
//!
//! For each job with a recording and a kernel ([`replay::rust_kernel`]) it loads 64 runs spread
//! over the recording (all of them with `APH_REPLAY_FULL=1`), replays each once and checks it
//! against the recorded result (local store, kept registers, PUTs): any difference fails the
//! benchmark. Then it times whole passes over those runs, reported per run. Only the kernel
//! call is timed, not putting the local store back between runs.
//!
//! No recordings (CI, a fresh clone): nothing to time, and it says so.

use std::ops::Range;
use std::time::{Duration, Instant};

use aphelion_engine::replay::{self, Bench, Job, Kernel, Placed, Recording, ReplayMfc};
use criterion::{BenchmarkId, Criterion, SamplingMode, criterion_group, criterion_main};
use perihelion_runtime::spu::ls::Ls;

/// Replays `runs` of `rec` through `k`, `iters` runs in all, and returns the time in `k`.
fn time_runs(
    rec: &Recording,
    k: Kernel,
    runs: usize,
    iters: u64,
    b: &mut Bench,
    placed: Option<&[Placed]>,
    scratch: Option<&Range<u32>>,
) -> Duration {
    replay::per_run(iters, runs, |i| {
        let run = &rec.runs[i];
        let mut regs = b.prepare(rec, run);
        let p = b.ls_ptr();
        // SAFETY: the bench's own local store, on this thread.
        let mut mfc = unsafe { ReplayMfc::new(p, run) };
        if let Some(p) = placed {
            mfc.from_placed(&p[i]);
        }
        if let Some(s) = scratch {
            mfc.in_place(s.clone());
        }
        // SAFETY: as above.
        let mut ls = unsafe { Ls::from_ptr(p) };
        let t = Instant::now();
        k(&mut ls, &mut regs, &mut mfc);
        let d = t.elapsed();
        std::hint::black_box(&regs);
        d
    })
}

fn kernels(c: &mut Criterion) {
    let dir = replay::default_dir();
    for job in Job::ALL {
        let Some(k) = replay::rust_kernel(job) else {
            continue;
        };
        let Some(all) = replay::load_job(&dir, job) else {
            eprintln!(
                "replay {}: no recording at {}, skipped",
                job.name(),
                job.file(&dir).display()
            );
            continue;
        };
        // Runs the game would give the lifted code (an unsupported box test) are left out.
        let recorded = all.runs.len();
        let rec = all.into_rust();
        if rec.runs.is_empty() {
            eprintln!(
                "replay {}: the kernel takes none of the {} runs",
                job.name(),
                recorded
            );
            continue;
        }
        let bad = replay::with_spu_float_mode(|| replay::verify(&rec, |ls, r, m| k(ls, r, m)));
        let game_us =
            rec.runs.iter().map(|r| r.game_ns).sum::<u64>() as f64 / rec.runs.len() as f64 / 1e3;
        eprintln!(
            "replay {}: {} of {} runs, {} differ; {game_us:.1} us a run in the game (lifted)",
            job.name(),
            rec.runs.len(),
            recorded,
            bad.len()
        );
        for (i, why) in bad.iter().take(8) {
            eprintln!("  run {i}:{why}");
        }
        assert!(
            bad.is_empty(),
            "{}: the Rust kernel differs from the recording",
            job.name()
        );
        let mut g = c.benchmark_group(format!("rust/{}", job.name()));
        // Each sample is whole passes over the loaded runs (a quick sample or all of them).
        g.sampling_mode(SamplingMode::Flat);
        let n = rec.runs.len();
        let mut time = |name, placed, scratch| {
            let mut b = Bench::default();
            g.bench_with_input(BenchmarkId::new(name, n), &n, |bn, &n| {
                bn.iter_custom(|iters| {
                    replay::with_spu_float_mode(|| {
                        time_runs(&rec, k, n, iters, &mut b, placed, scratch)
                    })
                });
            });
        };
        time("runs", None, None);
        // The same runs with main memory read in place, for a job that does: checked first, too.
        if let Some(scratch) = replay::scratch(job) {
            // Main memory laid out as the game's is.
            let placed: Vec<Placed> = rec.runs.iter().map(Placed::of).collect();
            let bad = replay::with_spu_float_mode(|| {
                let mut placed = placed.iter();
                replay::verify(&rec, |ls, r, m| {
                    m.from_placed(placed.next().expect("each run's"));
                    m.in_place(scratch.clone());
                    k(ls, r, m);
                })
            });
            eprintln!(
                "replay {} in place: {n} runs, {} differ",
                job.name(),
                bad.len()
            );
            assert!(bad.is_empty(), "{}: {}", job.name(), bad[0].1);
            // Brought by GETs, and in place.
            time("aligned", Some(&placed), None);
            time("in-place", Some(&placed), Some(&scratch));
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
    targets = kernels
}
criterion_main!(benches);
