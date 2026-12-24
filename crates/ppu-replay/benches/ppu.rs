//! The lifted PPU code on recorded game calls (docs/replay-benchmarks.md).
//!
//! Every recorded call is replayed once and checked bit for bit against the recording
//! (registers and every guest page it touched); any call that differs fails the benchmark,
//! and calls that need something the stub runtime doesn't do are left out and counted.
//! Then `ppu/<FUNC>` times one call per iteration, cycling through that function's verified
//! calls, and `ppu/weighted` one pass over the outermost functions' calls, each call's time
//! weighted by how often the game called its function per second (calls.txt): its time is
//! an estimate of main-thread milliseconds per game second, the number route FPS follows.
//! Only the lifted call is timed, not putting its pages back before it.

use std::time::Duration;

use aphelion_ppu_replay::{Call, Corpus, Fail, Replay, weights};
use criterion::{Criterion, criterion_group, criterion_main};

fn bench(c: &mut Criterion) {
    let Some(mut r) = Replay::new() else {
        eprintln!(
            "ppu replay: no lifted code compiled in (see build warnings, docs/replay-benchmarks.md)"
        );
        return;
    };
    let dir = Corpus::default_dir();
    let corpus = match Corpus::load(&dir, &[]) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ppu replay: {}: {e}", dir.display());
            return;
        }
    };
    let mut good: Vec<(u32, Vec<&Call>)> = Vec::new();
    let mut differs = 0;
    for (func, calls) in &corpus.funcs {
        let mut ok = Vec::new();
        let mut unsup = 0;
        for call in calls {
            match r.verify(call) {
                Ok(_) => ok.push(call),
                Err(Fail::Unsupported(_)) => unsup += 1,
                Err(e) => {
                    differs += 1;
                    eprintln!("{func:08X} {}: {e}", call.path.display());
                }
            }
        }
        eprintln!(
            "ppu replay {func:08X}: {} of {} calls verify, {unsup} unsupported",
            ok.len(),
            calls.len()
        );
        if !ok.is_empty() {
            good.push((*func, ok));
        }
    }
    assert_eq!(differs, 0, "recorded calls differ from the lifted code");

    let mut g = c.benchmark_group("ppu");
    for (func, calls) in &good {
        let mut i = 0;
        g.bench_function(format!("{func:08X}"), |b| {
            b.iter_custom(|iters| {
                let mut t = Duration::ZERO;
                for _ in 0..iters {
                    let call = calls[i % calls.len()];
                    i += 1;
                    r.load(call).unwrap();
                    t += r.run(call).unwrap();
                }
                t
            })
        });
    }
    let w = weights(&dir, |f| corpus.funcs.contains_key(&f));
    let pass: Vec<(f64, &Call)> = good
        .iter()
        .filter_map(|(f, calls)| w.get(f).map(|w| (w / calls.len() as f64, calls)))
        .flat_map(|(w, calls)| calls.iter().map(move |c| (w, *c)))
        .collect();
    if !pass.is_empty() {
        eprintln!(
            "ppu replay weighted: {} calls of {} functions",
            pass.len(),
            w.len()
        );
        g.bench_function("weighted", |b| {
            b.iter_custom(|iters| {
                let mut ns = 0.0;
                for _ in 0..iters {
                    for (wt, call) in &pass {
                        r.load(call).unwrap();
                        ns += r.run(call).unwrap().as_nanos() as f64 * wt;
                    }
                }
                // Weighted ns per game second, reported as ms by reading the time as µs.
                Duration::from_nanos((ns / 1e3) as u64)
            })
        });
    }
    g.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(20).warm_up_time(Duration::from_secs(1));
    targets = bench
}
criterion_main!(benches);
