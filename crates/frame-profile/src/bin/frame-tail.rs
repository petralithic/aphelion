//! frame-tail: what the slow frames of a benchmark window are made of, from an
//! `APH_FRAME_TRACE` file (crates/engine/src/frame_trace.rs).
//!
//! The benchmark's frame time is the interval between two guest presents (`P`). Each present
//! is paired with the main thread's last frame end (`M`) before it started. For every frame the
//! tool then has: the present interval, the main thread's interval between the paired frame
//! ends, its CPU time and SPU job wait time in that interval (the rest, wall minus CPU, is time
//! off the CPU: sleeping, blocked or preempted), the lag from the frame end to the present and
//! the present's own duration. It prints the distribution of each, and the same split for
//! frames over the present interval's p95 and p99 against the median band, so a slow frame can
//! be put down to the main thread's work, its waits, the scheduler or the present side. The
//! `L` records (native SPU job runs) are summarized per job: run time and the cores they ended
//! on, so runs on efficiency cores show up.
//!
//! Usage: frame-tail TRACE...   (several files: one summary line each, then the pooled table)

use std::collections::BTreeMap;
use std::fs;
use std::process::ExitCode;

#[derive(Clone, Copy, Default)]
struct Frame {
    /// Present interval (the benchmark's frame time), ms.
    present: f64,
    /// Main thread frame-end interval, ms.
    main: f64,
    /// Main thread CPU in that interval, ms.
    cpu: f64,
    /// SPU job waits in that interval, ms.
    wait: f64,
    /// Frame end to present start, ms.
    lag: f64,
    /// Present duration, ms.
    pdur: f64,
    /// The frame clock's (FIFO walker's) CPU time between the two presents, ms.
    wcpu: f64,
    /// Main-thread frame ends between the two presents (1 normally).
    ends: usize,
    /// The CPU the main thread was on at the frame end.
    core: u64,
}

/// One per-frame quantity: its name in the percentile table, its column in the group table.
type Column = (&'static str, &'static str, fn(&Frame) -> f64);

const COLUMNS: [Column; 8] = [
    ("present interval", "present", |f| f.present),
    ("main interval", "main", |f| f.main),
    ("main CPU", "cpu", |f| f.cpu),
    ("main SPU job waits", "waits", |f| f.wait),
    ("main off CPU", "offcpu", |f| (f.main - f.cpu).max(0.0)),
    ("frame end to present", "lag", |f| f.lag),
    ("present duration", "pdur", |f| f.pdur),
    ("walker CPU", "walker", |f| f.wcpu),
];

/// Native job runs by job tag: durations in µs and run counts by core.
type Lanes = BTreeMap<u64, (Vec<f64>, [u32; 16])>;

fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}

fn parse(path: &str, lanes: &mut Lanes) -> Result<Vec<Frame>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let out = frames(&text, lanes);
    if out.is_empty() {
        return Err(format!("{path}: no paired frames"));
    }
    Ok(out)
}

/// The frames of one trace's text. Each present is paired by time with the main thread's last
/// frame end before it started; the ends between two presents are that frame's `ends` (more
/// than one when the main thread ran ahead, none when the walker presented without a new end).
fn frames(text: &str, lanes: &mut Lanes) -> Vec<Frame> {
    // M: [t, core, cpu, wait]; P: [t, core, end, walker cpu].
    let (mut ms_, mut ps) = (Vec::new(), Vec::new());
    for line in text.lines() {
        let mut f = line.split_whitespace();
        let kind = f.next();
        let v: Vec<u64> = f.filter_map(|s| s.parse().ok()).collect();
        let Ok(r) = <[u64; 4]>::try_from(v) else {
            continue;
        };
        match kind {
            Some("M") => ms_.push(r),
            Some("P") => ps.push(r),
            Some("L") => {
                let e = lanes.entry(r[3]).or_default();
                e.0.push(r[2].saturating_sub(r[0]) as f64 / 1e3);
                e.1[usize::try_from(r[1]).unwrap_or(15).min(15)] += 1;
            }
            _ => {}
        }
    }
    ms_.sort_unstable();
    ps.sort_unstable();
    // How many frame ends came before each present started (the last one is its pair).
    let before: Vec<usize> = ps
        .iter()
        .map(|p| ms_.partition_point(|m| m[0] < p[0]))
        .collect();
    (1..ps.len())
        .filter(|&i| before[i - 1] > 0 && before[i] > 0)
        .map(|i| {
            let (m0, m1, p0, p1) = (ms_[before[i - 1] - 1], ms_[before[i] - 1], ps[i - 1], ps[i]);
            Frame {
                present: ms(p1[0] - p0[0]),
                main: ms(m1[0] - m0[0]),
                cpu: ms(m1[2].saturating_sub(m0[2])),
                wait: ms(m1[3].saturating_sub(m0[3])),
                lag: ms(p1[0].saturating_sub(m1[0])),
                pdur: ms(p1[2].saturating_sub(p1[0])),
                wcpu: ms(p1[3].saturating_sub(p0[3])),
                ends: before[i] - before[i - 1],
                core: m1[1],
            }
        })
        .collect()
}

/// The values at quantiles `qs` (0 to 1, nearest rank); NaN for an empty `v`.
fn pcts(mut v: Vec<f64>, qs: &[f64]) -> Vec<f64> {
    v.sort_by(f64::total_cmp);
    qs.iter()
        .map(|q| {
            let i = ((v.len() as f64 * q) as usize).min(v.len().saturating_sub(1));
            v.get(i).copied().unwrap_or(f64::NAN)
        })
        .collect()
}

fn report(frames: &[Frame]) {
    let col = |f: fn(&Frame) -> f64| -> Vec<f64> { frames.iter().map(f).collect() };
    println!("{} frames", frames.len());
    println!(
        "{:<22} {:>7} {:>7} {:>7} {:>7} {:>7}",
        "per frame (ms)", "p50", "p95", "p99", "p99.9", "max"
    );
    for (name, _, f) in COLUMNS {
        let p = pcts(col(f), &[0.5, 0.95, 0.99, 0.999, 1.0]);
        println!(
            "{name:<22} {:>7.3} {:>7.3} {:>7.3} {:>7.3} {:>7.2}",
            p[0], p[1], p[2], p[3], p[4]
        );
    }
    let p = pcts(col(|f| f.present), &[0.5, 0.95, 0.99]);
    let over = frames.iter().filter(|f| f.present > 33.0).count();
    println!("frames over 33 ms: {over}");
    let groups = [
        ("median band", p[0] * 0.95, p[0] * 1.05),
        ("p95 to p99", p[1], p[2]),
        ("over p99", p[2], f64::INFINITY),
    ];
    let names: String = COLUMNS.iter().map(|c| format!(" {:>8}", c.1)).collect();
    println!(
        "{:<12} {:>6}{names} {:>6} {:>6}",
        "group", "n", "ends>1", "Ecore"
    );
    for (name, lo, hi) in groups {
        let g: Vec<&Frame> = frames
            .iter()
            .filter(|f| f.present >= lo && f.present < hi)
            .collect();
        let n = g.len().max(1) as f64;
        let means: String = COLUMNS
            .iter()
            .map(|c| format!(" {:>8.3}", g.iter().map(|f| c.2(f)).sum::<f64>() / n))
            .collect();
        let ends = g.iter().filter(|f| f.ends != 1).count();
        let ecore = g.iter().filter(|f| f.core < 2).count();
        println!("{name:<12} {:>6}{means} {ends:>6} {ecore:>6}", g.len());
    }
    // How much of the present tail the main thread's own interval explains.
    let two = frames
        .windows(2)
        .map(|w| (w[0].present + w[1].present) / 2.0)
        .collect();
    println!(
        "p99 present {:.3} ms; p99 main interval {:.3} ms; p99 of the mean of two consecutive present intervals {:.3} ms",
        p[2],
        pcts(col(|f| f.main), &[0.99])[0],
        pcts(two, &[0.99])[0]
    );
}

fn main() -> ExitCode {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        eprintln!("usage: frame-tail TRACE...");
        return ExitCode::from(2);
    }
    let (mut all, mut lanes) = (Vec::new(), Lanes::new());
    for p in &paths {
        match parse(p, &mut lanes) {
            Ok(f) => {
                if paths.len() > 1 {
                    let q = pcts(f.iter().map(|x| x.present).collect(), &[0.5, 0.99]);
                    println!(
                        "{p}: {} frames, p50 {:.3} p99 {:.3} ms",
                        f.len(),
                        q[0],
                        q[1]
                    );
                }
                all.extend(f);
            }
            Err(e) => {
                eprintln!("frame-tail: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    report(&all);
    for (tag, (d, cores)) in lanes {
        let n = d.len();
        let q = pcts(d, &[0.5, 0.95, 0.99]);
        let hist: Vec<String> = (0..16)
            .filter(|&c| cores[c] > 0)
            .map(|c| format!("{c}:{}", cores[c]))
            .collect();
        println!(
            "job {tag}: {n} runs, us p50 {:.1} p95 {:.1} p99 {:.1}; cores {}",
            q[0],
            q[1],
            q[2],
            hist.join(" ")
        );
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A trace of presents every 10 ms, each 4 ms after a main frame end, with `skip` ends left
    /// out.
    fn trace(skip: &[u64]) -> String {
        let mut t = String::new();
        for k in 0..10u64 {
            if !skip.contains(&k) {
                t += &format!("M {} 3 {} 0\n", k * 10_000_000, k * 9_000_000);
            }
            t += &format!(
                "P {} 3 {} 0\n",
                k * 10_000_000 + 4_000_000,
                k * 10_000_000 + 4_200_000
            );
        }
        t
    }

    #[test]
    fn a_missing_frame_end_shifts_no_later_pair() {
        let f = frames(&trace(&[4]), &mut Lanes::new());
        assert_eq!(f.len(), 9);
        // The present after the missing end has no end of its own; the later ones keep theirs.
        assert_eq!(
            f.iter().map(|x| x.ends).collect::<Vec<_>>(),
            [1, 1, 1, 0, 1, 1, 1, 1, 1]
        );
        // Every other frame still sees its own end 4 ms before the present.
        for (i, x) in f.iter().enumerate().filter(|(i, _)| *i != 3) {
            assert!((x.lag - 4.0).abs() < 1e-9, "frame {i}: lag {}", x.lag);
        }
    }

    #[test]
    fn one_paired_frame_reports_without_panicking() {
        let f = frames(
            "M 0 3 0 0\nP 1000 3 2000 0\nM 5000 3 0 0\nP 6000 3 7000 0\n",
            &mut Lanes::new(),
        );
        assert_eq!(f.len(), 1);
        report(&f);
        assert!(pcts(Vec::new(), &[0.5])[0].is_nan());
    }
}
