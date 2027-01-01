//! The `ab` summary: each metric's paired difference (B minus A within a pair, so drift over
//! the session cancels) and its spread across pairs, so a reader can see which metrics
//! actually separate the two sides and which move about as much between pairs as between
//! A and B.

/// One run's numbers, from its metrics.json.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Run {
    pub fps: f64,
    pub low_1pct_fps: f64,
    pub median_ms: f64,
    pub p99_ms: f64,
    /// The main game thread's CPU ms a frame and its busy share (0 to 1), when it was read.
    pub main_cpu_ms: Option<f64>,
    pub main_busy: Option<f64>,
    /// Frames over 33.3 ms and over twice the median.
    pub hitches_33ms: f64,
    pub hitches_2x_median: f64,
    /// Footprint growth over the second half of the timed window, MiB a minute.
    pub mem_growth: Option<f64>,
    /// Mean CPU + GPU + ANE package power through the timed window, mW (power.rs).
    pub power_mw: Option<f64>,
}

impl Run {
    /// A run's frame numbers straight from its flip intervals (no main-thread CPU or
    /// memory growth), for replaying recorded runs.
    pub fn from_intervals(intervals: &[u64]) -> Option<Self> {
        let r = crate::metrics::summarize(intervals).ok()?;
        Some(Self {
            fps: r.average_fps,
            low_1pct_fps: r.low_1pct_fps,
            median_ms: r.median_frametime_ms,
            p99_ms: r.p99_frametime_ms,
            hitches_33ms: r.hitches_33ms as f64,
            hitches_2x_median: r.hitches_2x_median as f64,
            ..Self::default()
        })
    }

    pub fn from_json(v: &serde_json::Value) -> Option<Self> {
        let f = |k: &str| v.get(k).and_then(serde_json::Value::as_f64);
        Some(Self {
            fps: f("average_fps")?,
            low_1pct_fps: f("low_1pct_fps")?,
            median_ms: f("median_frametime_ms")?,
            p99_ms: f("p99_frametime_ms")?,
            main_cpu_ms: f("main_thread_cpu_ms_per_frame"),
            main_busy: f("main_thread_busy").map(|b| b * 100.0),
            hitches_33ms: f("hitches_over_33ms")?,
            hitches_2x_median: f("hitches_over_2x_median")?,
            mem_growth: f("memory_growth_mib_per_min"),
            power_mw: f("package_power_mw"),
        })
    }
}

type Get = fn(&Run) -> Option<f64>;

/// Name, unit and reader of each metric, in print order.
const METRICS: [(&str, &str, Get); 10] = [
    ("avg FPS", "", |r| Some(r.fps)),
    ("1% low FPS", "", |r| Some(r.low_1pct_fps)),
    ("median frame", " ms", |r| Some(r.median_ms)),
    ("p99 frame", " ms", |r| Some(r.p99_ms)),
    ("main CPU/frame", " ms", |r| r.main_cpu_ms),
    ("main busy", "%", |r| r.main_busy),
    ("hitches >33ms", "", |r| Some(r.hitches_33ms)),
    ("hitches >2x med", "", |r| Some(r.hitches_2x_median)),
    ("memory growth", " MiB/min", |r| r.mem_growth),
    ("package power", " mW", |r| r.power_mw),
];

/// Mean and sample standard deviation (`None` for fewer than two values).
fn mean_sd(v: &[f64]) -> (f64, Option<f64>) {
    let n = v.len() as f64;
    let mean = v.iter().sum::<f64>() / n;
    let sd = (v.len() > 1)
        .then(|| (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt());
    (mean, sd)
}

/// The summary lines for `pairs` of (A, B) runs, `skipped` the pairs left out (a side
/// invalid or without metrics). A metric "separates" when every pair moves the same way and
/// the mean difference is at least twice its spread across pairs.
pub fn summary(pairs: &[(Run, Run)], skipped: usize) -> Vec<String> {
    let mut out = vec![format!(
        "ab summary: {} valid pair(s), {skipped} left out; B - A per pair, mean and spread (sd) across pairs",
        pairs.len()
    )];
    if pairs.is_empty() {
        return out;
    }
    for (name, unit, get) in METRICS {
        let rows: Vec<(f64, f64)> = pairs
            .iter()
            .filter_map(|(a, b)| Some((get(a)?, get(b)?)))
            .collect();
        if rows.len() < pairs.len() {
            out.push(format!("  {name:<15} n/a (not read in every run)"));
            continue;
        }
        let diffs: Vec<f64> = rows.iter().map(|(a, b)| b - a).collect();
        let (a, _) = mean_sd(&rows.iter().map(|r| r.0).collect::<Vec<_>>());
        let (b, _) = mean_sd(&rows.iter().map(|r| r.1).collect::<Vec<_>>());
        let (d, sd) = mean_sd(&diffs);
        let same_sign = diffs.iter().all(|x| *x > 0.0) || diffs.iter().all(|x| *x < 0.0);
        let verdict = match sd {
            Some(sd) if same_sign && d.abs() >= 2.0 * sd => "separates",
            Some(_) => "within noise",
            None => "one pair: no spread",
        };
        let each: Vec<String> = diffs.iter().map(|x| format!("{x:+.3}")).collect();
        out.push(format!(
            "  {name:<15} A {a:.3}{unit}, B {b:.3}{unit}; diff {d:+.3}{unit} ({}), sd {}, pairs [{}]; {verdict}",
            if a.abs() > 0.0 {
                format!("{:+.2}%", 100.0 * d / a)
            } else {
                "n/a %".into()
            },
            sd.map_or("n/a".into(), |s| format!("{s:.3}")),
            each.join(" ")
        ));
    }
    out
}

/// Most variants `ab` takes beside its base.
pub const MAX_VARIANTS: usize = 4;

/// `ab`'s arguments after TAG: BASE, 1 to [`MAX_VARIANTS`] variants, and an optional
/// trailing round count (default [`default_rounds`]). Returns the sides (base first) and the
/// rounds.
pub fn ab_args(rest: &[String]) -> Result<(Vec<&str>, u32), String> {
    let (sides, rounds) = match rest.last().map(|r| r.parse::<u32>()) {
        Some(Ok(n)) => (&rest[..rest.len() - 1], n),
        _ => (rest, default_rounds(rest.len())),
    };
    if rounds == 0 {
        return Err("ROUNDS must be at least 1".into());
    }
    if sides.len() < 2 || sides.len() > MAX_VARIANTS + 1 {
        return Err(format!(
            "ab takes BASE and 1 to {MAX_VARIANTS} variants, got {} side(s)",
            sides.len()
        ));
    }
    Ok((sides.iter().map(String::as_str).collect(), rounds))
}

/// Rounds when none are given: 3 for a plain A/B (the old ABBA default), else one per side,
/// so the rotation of [`order`] puts every side in every place once. With 5 sides and 3
/// rounds the first variant ran before its base on average and the last after it, and drift
/// over the session (warm-up, the cold first run) told them apart.
pub fn default_rounds(sides: usize) -> u32 {
    if sides > 2 { sides as u32 } else { 3 }
}

/// Whether `rounds` rounds of [`order`] put each of `sides` sides in each place equally
/// often. A plain A/B is left out: its 3-round default predates this and is accepted.
pub fn balanced(sides: usize, rounds: u32) -> bool {
    sides <= 2 || rounds.is_multiple_of(sides as u32)
}

/// The run order: `(round, side)` for every run. Round r (from 1) runs every side once,
/// rotated by r - 1 (a cyclic Latin square), so over `sides` rounds each side takes each
/// place once and slow drift over the session falls evenly on all of them. With two sides
/// it is the old ABBA order: A B, B A, A B, ...
pub fn order(sides: usize, rounds: u32) -> Vec<(u32, usize)> {
    (1..=rounds)
        .flat_map(|r| (0..sides).map(move |i| (r, (i + r as usize - 1) % sides)))
        .collect()
}

/// The summary for `runs[round][side]` (None: the run wasn't VALID or wrote no metrics),
/// side 0 the base: with one variant the plain paired summary, with several one block per
/// variant, each paired against the base within the same round.
pub fn variant_summary(specs: &[&str], runs: &[Vec<Option<Run>>]) -> Vec<String> {
    let mut out = Vec::new();
    for v in 1..specs.len() {
        let pairs: Vec<(Run, Run)> = runs.iter().filter_map(|r| Some((r[0]?, r[v]?))).collect();
        if specs.len() > 2 {
            out.push(format!(
                "ab variant {v}: {} against base {}",
                specs[v], specs[0]
            ));
        }
        out.extend(summary(&pairs, runs.len() - pairs.len()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(fps: f64, cpu: Option<f64>) -> Run {
        Run {
            fps,
            low_1pct_fps: fps / 2.0,
            median_ms: 1000.0 / fps,
            p99_ms: 2000.0 / fps,
            main_cpu_ms: cpu,
            main_busy: cpu.map(|c| c * 8.0),
            hitches_33ms: 1.0,
            hitches_2x_median: 0.0,
            mem_growth: None,
            power_mw: None,
        }
    }

    #[test]
    fn rotated_order_balances_places() {
        // Two sides: the old ABBA order.
        assert_eq!(
            order(2, 3),
            vec![(1, 0), (1, 1), (2, 1), (2, 0), (3, 0), (3, 1)]
        );
        // Five sides over five rounds: each side once per round and once in each place.
        let o = order(5, 5);
        assert_eq!(o.len(), 25);
        for r in 1..=5u32 {
            let mut sides: Vec<usize> = o.iter().filter(|x| x.0 == r).map(|x| x.1).collect();
            sides.sort_unstable();
            assert_eq!(sides, vec![0, 1, 2, 3, 4]);
        }
        for place in 0..5 {
            let mut at: Vec<usize> = (0..5).map(|r| o[r * 5 + place].1).collect();
            at.sort_unstable();
            assert_eq!(at, vec![0, 1, 2, 3, 4], "place {place}");
        }
        assert_eq!(
            &order(3, 2)[..],
            &[(1, 0), (1, 1), (1, 2), (2, 1), (2, 2), (2, 0)]
        );
    }

    #[test]
    fn ab_arguments() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let r = a(&["base", "var"]);
        assert_eq!(ab_args(&r).unwrap(), (vec!["base", "var"], 3));
        let r = a(&["b", "v1", "v2%X=1", "v3%Y=1", "2"]);
        assert_eq!(
            ab_args(&r).unwrap(),
            (vec!["b", "v1", "v2%X=1", "v3%Y=1"], 2)
        );
        assert!(ab_args(&a(&["b", "2"])).is_err());
        assert!(ab_args(&a(&["b", "1", "2", "3", "4", "5"])).is_ok());
        assert!(ab_args(&a(&["b", "v1", "v2", "v3", "v4", "v5"])).is_err());
        assert!(ab_args(&a(&["b", "v", "0"])).is_err());
        // Several variants and no count: one round per side, so the order is balanced.
        assert_eq!(ab_args(&a(&["b", "v1", "v2", "v3", "v4"])).unwrap().1, 5);
        assert_eq!(ab_args(&a(&["b", "v1", "v2"])).unwrap().1, 3);
        assert!(balanced(5, 5) && balanced(5, 10) && balanced(2, 3));
        assert!(!balanced(5, 3) && !balanced(4, 2));
    }

    #[test]
    fn each_variant_pairs_with_the_base_of_its_round() {
        let specs = ["base", "faster", "same%X=1"];
        // Three rounds; "faster" is 0.5 ms of main CPU a frame cheaper every round, "same"
        // isn't; round 3's "same" run was invalid.
        let runs = vec![
            vec![
                Some(run(80.0, Some(10.0))),
                Some(run(83.0, Some(9.5))),
                Some(run(79.0, Some(10.0))),
            ],
            vec![
                Some(run(84.0, Some(10.1))),
                Some(run(81.0, Some(9.6))),
                Some(run(85.0, Some(10.1))),
            ],
            vec![
                Some(run(82.0, Some(10.0))),
                Some(run(82.5, Some(9.5))),
                None,
            ],
        ];
        let s = variant_summary(&specs, &runs);
        let block = |v: &str| {
            let at = s
                .iter()
                .position(|l| l.starts_with(&format!("ab variant {v}")))
                .unwrap();
            s[at..]
                .iter()
                .skip(1)
                .take_while(|l| !l.starts_with("ab variant"))
                .cloned()
                .collect::<Vec<_>>()
        };
        let faster = block("1");
        assert!(
            faster[0].contains("3 valid pair(s), 0 left out"),
            "{faster:?}"
        );
        assert!(
            faster
                .iter()
                .any(|l| l.contains("main CPU/frame") && l.ends_with("separates"))
        );
        let same = block("2");
        assert!(same[0].contains("2 valid pair(s), 1 left out"), "{same:?}");
        assert!(
            same.iter()
                .any(|l| l.contains("main CPU/frame") && l.contains("diff +0.000"))
        );
        // One variant: the plain summary, no variant header.
        let two = variant_summary(
            &specs[..2],
            &runs.iter().map(|r| r[..2].to_vec()).collect::<Vec<_>>(),
        );
        assert!(two[0].starts_with("ab summary:"));
    }

    #[test]
    fn reads_metrics_json() {
        let v = serde_json::json!({"average_fps": 80.0, "low_1pct_fps": 40.0,
            "median_frametime_ms": 12.0, "p99_frametime_ms": 20.0,
            "main_thread_cpu_ms_per_frame": 9.5, "main_thread_busy": 0.76,
            "hitches_over_33ms": 2, "hitches_over_2x_median": 17, "memory_growth_mib_per_min": 1.5,
            "package_power_mw": 4200.5});
        let r = Run::from_json(&v).unwrap();
        assert_eq!((r.main_cpu_ms, r.fps), (Some(9.5), 80.0));
        assert_eq!(
            (r.hitches_33ms, r.hitches_2x_median, r.mem_growth),
            (2.0, 17.0, Some(1.5))
        );
        assert!((r.main_busy.unwrap() - 76.0).abs() < 1e-9);
        assert_eq!(r.power_mw, Some(4200.5));
        let old = serde_json::json!({"average_fps": 80.0, "low_1pct_fps": 40.0});
        assert_eq!(Run::from_json(&old), None);
    }

    #[test]
    fn separates_only_consistent_differences() {
        // FPS swings both ways between pairs; main CPU drops by ~0.5 ms in every pair.
        let pairs = [
            (run(80.0, Some(10.0)), run(83.0, Some(9.5))),
            (run(84.0, Some(10.1)), run(81.0, Some(9.6))),
            (run(82.0, Some(10.0)), run(82.5, Some(9.45))),
        ];
        let s = summary(&pairs, 1);
        assert!(s[0].contains("3 valid pair(s), 1 left out"));
        let line = |n: &str| s.iter().find(|l| l.trim_start().starts_with(n)).unwrap();
        assert!(line("avg FPS").ends_with("within noise"), "{s:?}");
        assert!(line("main CPU/frame").ends_with("separates"), "{s:?}");
        assert!(line("main CPU/frame").contains("diff -0.517 ms"), "{s:?}");
    }

    #[test]
    fn missing_cpu_and_single_pair() {
        let s = summary(&[(run(80.0, None), run(81.0, None))], 0);
        assert!(
            s.iter()
                .any(|l| l.contains("main CPU/frame") && l.contains("n/a"))
        );
        assert!(s.iter().any(|l| l.ends_with("one pair: no spread")));
        assert_eq!(summary(&[], 2).len(), 1);
    }
}
