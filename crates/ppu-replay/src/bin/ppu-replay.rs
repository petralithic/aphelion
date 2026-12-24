//! ppu-replay [--reps N] [--ignore-volatile-cr] [--subtree] [FUNC...] : replays every recorded call (or those of the given
//! functions) through the lifted code once and checks it bit for bit, then times each
//! verified call N times (default 20) and reports the best time per call, per function and
//! weighted by how often the game called each function (calls.txt): a quick A/B number
//! for codegen changes without criterion. Records come from `APH_PPU_REPLAY_DIR` or the
//! folder the bench was built from. Exit code 1 when any call doesn't verify. `--prune`
//! moves the calls that need something the stub runtime doesn't do into an `unsupported`
//! folder beside them (calls that differ stay: they are bugs). A function the engine has a
//! Rust version of (crates/engine ppu_native) also replays every call through that, checked
//! against the same recording and timed the same way, on a `rust` line under it; a Rust
//! call that differs counts as a failure too. `--subtree` checks every call as a whole
//! subtree: guest memory outside the stack scratch below the entry stack pointer, the
//! returns (r3, f1, v2) and the callee-saved registers (r1, r2, r13-r31, f14-f31, v20-v31,
//! CR fields 2-4), for Rust versions that replace a function and everything it calls.
//! `--ignore-volatile-cr` keeps the exact check (every register, all of guest memory, the
//! stack included) but for the CR fields the ABI calls volatile (cr0, cr1, cr5, cr6, cr7),
//! which a lift with compare-and-branch fusion leaves unwritten where they are dead.

use std::collections::BTreeMap;
use std::time::Duration;

use aphelion_ppu_replay::{Call, Corpus, Fail, Replay, weights};

fn main() {
    let mut reps = 20usize;
    let mut prune = false;
    let mut subtree = false;
    let mut ignore_volatile_cr = false;
    let mut only = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--prune" {
            prune = true;
        } else if a == "--subtree" {
            subtree = true;
        } else if a == "--ignore-volatile-cr" {
            ignore_volatile_cr = true;
        } else if a == "--reps" {
            reps = args.next().and_then(|v| v.parse().ok()).unwrap_or(reps);
        } else if let Ok(f) = u32::from_str_radix(a.trim_start_matches("0x"), 16) {
            only.push(f);
        }
    }
    let Some(mut r) = Replay::new() else {
        eprintln!(
            "no lifted code compiled in (see the build warnings and docs/replay-benchmarks.md)"
        );
        std::process::exit(2);
    };
    r.set_subtree(subtree);
    r.set_ignore_volatile_cr(ignore_volatile_cr);
    let dir = Corpus::default_dir();
    // One call in memory at a time: each is read, verified, timed and dropped before the
    // next, so the bench's footprint is the arena and one record, not the whole corpus.
    let files = Corpus::index(&dir, &only).unwrap_or_else(|e| {
        eprintln!("{}: {e}", dir.display());
        std::process::exit(2)
    });
    let w = weights(&dir, |f| files.contains_key(&f));
    let mut bad = 0;
    let mut total_ns = 0.0;
    println!(
        "{:<10} {:>6} {:>6} {:>6} {:>6} {:>8} {:>10} {:>10} {:>9}",
        "func", "calls", "ok", "unsup", "differ", "pages", "best us", "mean us", "ms/s"
    );
    for (func, paths) in &files {
        let native = Replay::has_native(*func);
        let (mut n, mut ok, mut unsup, mut differ, mut pages) = (0usize, 0usize, 0, 0, 0usize);
        let mut rust_ok = 0usize;
        let mut why: BTreeMap<String, usize> = BTreeMap::new();
        // Best of `reps` per call; the mean over calls is this function's time.
        let (mut sum, mut rsum) = (Duration::ZERO, Duration::ZERO);
        for path in paths {
            let Some(c) = Call::load(path) else { continue };
            n += 1;
            pages += c.pages().0;
            match r.verify(&c) {
                Ok(_) => ok += 1,
                Err(Fail::Unsupported(w)) => {
                    unsup += 1;
                    *why.entry(w).or_default() += 1;
                    if prune {
                        // Out of the corpus, kept beside it for a look.
                        let d = c.path.parent().unwrap().join("unsupported");
                        let _ = std::fs::create_dir_all(&d);
                        let _ = std::fs::rename(&c.path, d.join(c.path.file_name().unwrap()));
                    }
                    continue;
                }
                Err(e) => {
                    differ += 1;
                    if differ <= 3 {
                        eprintln!("{func:08X} {}: {e}", c.path.display());
                    }
                    continue;
                }
            }
            sum += best_of(reps, || {
                r.load(&c).unwrap();
                r.run(&c).unwrap()
            });
            if native {
                if let Err(e) = r.verify_native(&c) {
                    eprintln!("{func:08X} rust {}: {e}", c.path.display());
                    continue;
                }
                rust_ok += 1;
                rsum += best_of(reps, || {
                    r.load(&c).unwrap();
                    r.run_native(&c).unwrap()
                });
            }
        }
        if n == 0 {
            continue;
        }
        // Every verified call of a function with a Rust version ran it too.
        let rust_bad = if native { ok - rust_ok } else { 0 };
        bad += differ + rust_bad + if prune { 0 } else { unsup };
        // No call verified: sum is 0, and so is the mean.
        let mean_us = sum.as_secs_f64() * 1e6 / ok.max(1) as f64;
        let pages = pages / n;
        let ms_s = w.get(func).map_or(0.0, |w| w * mean_us / 1e3);
        total_ns += ms_s;
        println!(
            "{func:08X}   {n:>6} {ok:>6} {unsup:>6} {differ:>6} {pages:>8} {:>10.2} {mean_us:>10.2} {ms_s:>9.3}",
            sum.as_secs_f64() * 1e6,
        );
        for (w, n) in why {
            println!("           {n} unsupported: {w}");
        }
        if native && ok > 0 {
            let rust_us = rsum.as_secs_f64() * 1e6 / ok as f64;
            println!(
                "  rust     {:>6} {rust_ok:>6} {:>6} {:>6} {:>8} {:>10.2} {rust_us:>10.2} {:>9.3}  {:.2}x",
                ok,
                0,
                ok - rust_ok,
                "",
                rsum.as_secs_f64() * 1e6,
                w.get(func).map_or(0.0, |w| w * rust_us / 1e3),
                mean_us / rust_us.max(1e-9),
            );
        }
    }
    println!(
        "weighted: {total_ns:.3} ms of main-thread time per game second (outermost recorded functions)"
    );
    std::process::exit(if bad == 0 { 0 } else { 1 });
}

/// The best of `reps` runs.
fn best_of(reps: usize, mut run: impl FnMut() -> Duration) -> Duration {
    (0..reps).map(|_| run()).min().unwrap_or(Duration::MAX)
}
