//! Memory growth over a benchmark's timed window: whether the game's footprint keeps
//! climbing through the steady route (a leak) or levels off (a shader or pipeline cache and
//! other caches filling, which is allowed). Peak memory alone can't tell them apart.

/// Growth above this (MiB a minute) through the second half of the window, still above it
/// in the last quarter, is flagged as a possible leak. 10 MiB/min is 600 MiB an hour: well
/// above allocator churn over a minute's regression, and a real leak at that rate matters.
/// Provisional until runs record their `memory-window.tsv`; `APH_LEAK_MIB_PER_MIN` overrides.
pub const LEAK_MIB_PER_MIN: f64 = 10.0;

/// The leak threshold from `APH_LEAK_MIB_PER_MIN`'s text: a finite number above zero, else
/// [`LEAK_MIB_PER_MIN`]. "NaN" made every comparison false (no run ever flagged) and a
/// negative value flagged every run, both without a word.
pub fn leak_threshold(text: Option<&str>) -> f64 {
    text.and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(LEAK_MIB_PER_MIN)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Growth {
    /// Least-squares slope of the footprint over the second half of the window.
    pub mib_per_min: f64,
    /// The same over the last quarter: still climbing at the end, or levelled off.
    pub late_mib_per_min: f64,
    pub possible_leak: bool,
}

/// Least-squares slope of `(seconds, bytes)` points in MiB a minute; `None` under 3 points.
fn slope(p: &[(f64, u64)]) -> Option<f64> {
    if p.len() < 3 {
        return None;
    }
    let n = p.len() as f64;
    let mt = p.iter().map(|x| x.0).sum::<f64>() / n;
    let mb = p.iter().map(|x| x.1 as f64).sum::<f64>() / n;
    let (mut num, mut den) = (0.0, 0.0);
    for &(t, b) in p {
        num += (t - mt) * (b as f64 - mb);
        den += (t - mt) * (t - mt);
    }
    (den > 0.0).then_some(num / den * 60.0 / (1u64 << 20) as f64)
}

/// The growth of footprint samples `(seconds into the window, bytes)` in time order, judged
/// against `leak_mib_per_min`. `None` with too few samples (a short or failed run).
pub fn growth(samples: &[(f64, u64)], leak_mib_per_min: f64) -> Option<Growth> {
    let (t0, t1) = (samples.first()?.0, samples.last()?.0);
    let from = |f: f64| {
        let start = t0 + (t1 - t0) * f;
        &samples[samples.partition_point(|s| s.0 < start)..]
    };
    let mib_per_min = slope(from(0.5))?;
    let late_mib_per_min = slope(from(0.75))?;
    Some(Growth {
        mib_per_min,
        late_mib_per_min,
        possible_leak: mib_per_min > leak_mib_per_min && late_mib_per_min > leak_mib_per_min,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: f64 = (1u64 << 20) as f64;

    /// A 130 s window sampled every 2 s from `f(seconds) -> MiB`.
    fn series(f: impl Fn(f64) -> f64) -> Vec<(f64, u64)> {
        (0..66)
            .map(|i| {
                let t = i as f64 * 2.0;
                (t, (f(t) * MIB) as u64)
            })
            .collect()
    }

    #[test]
    fn steady_climb_is_a_leak() {
        // 3 GiB plus 30 MiB a minute the whole way, with ±4 MiB of churn.
        let g = growth(
            &series(|t| {
                3072.0
                    + 0.5 * t
                    + if (t as u64 / 2).is_multiple_of(2) {
                        4.0
                    } else {
                        -4.0
                    }
            }),
            LEAK_MIB_PER_MIN,
        )
        .unwrap();
        assert!((g.mib_per_min - 30.0).abs() < 3.0, "{g:?}");
        assert!(g.possible_leak);
    }

    #[test]
    fn a_cache_that_levels_off_is_not() {
        // 400 MiB of shader and pipeline cache filling over the first 40 s, then flat.
        let g = growth(
            &series(|t| 3072.0 + 400.0 * (t / 40.0).min(1.0)),
            LEAK_MIB_PER_MIN,
        )
        .unwrap();
        assert!(g.mib_per_min.abs() < 0.5, "{g:?}");
        assert!(!g.possible_leak);
    }

    #[test]
    fn growth_that_stops_late_is_not() {
        // Climbing 30 MiB/min until 100 s, flat after: the last quarter has levelled off.
        let g = growth(&series(|t| 3072.0 + 0.5 * t.min(100.0)), LEAK_MIB_PER_MIN).unwrap();
        assert!(
            g.mib_per_min > LEAK_MIB_PER_MIN && g.late_mib_per_min < LEAK_MIB_PER_MIN,
            "{g:?}"
        );
        assert!(!g.possible_leak);
    }

    #[test]
    fn too_few_samples() {
        assert_eq!(growth(&[], LEAK_MIB_PER_MIN), None);
        assert_eq!(leak_threshold(Some("NaN")), LEAK_MIB_PER_MIN);
        assert_eq!(leak_threshold(Some("-5")), LEAK_MIB_PER_MIN);
        assert_eq!(leak_threshold(Some("inf")), LEAK_MIB_PER_MIN);
        assert_eq!(leak_threshold(None), LEAK_MIB_PER_MIN);
        assert_eq!(leak_threshold(Some(" 25 ")), 25.0);
        assert_eq!(
            growth(&[(0.0, 1), (2.0, 2), (4.0, 3)], LEAK_MIB_PER_MIN),
            None
        );
    }
}
