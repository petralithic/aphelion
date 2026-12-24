//! Frame-time statistics over one benchmark window: average FPS and the 1% and 0.1% lows,
//! where a low is the mean of the slowest 1% (0.1%) of intervals, not a percentile.

pub const MAX_INTERVALS: usize = 262_144;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Report {
    pub sample_count: u64,
    pub sum_ns: u64,
    pub tail_1pct_count: u64,
    pub tail_0_1pct_count: u64,
    pub average_fps: f64,
    pub average_frametime_ms: f64,
    pub low_1pct_fps: f64,
    pub tail_1pct_frametime_ms: f64,
    pub low_0_1pct_fps: f64,
    pub tail_0_1pct_frametime_ms: f64,
    /// The longest single interval: the worst stall in the window.
    pub worst_frametime_ms: f64,
    /// The median and 99th percentile interval (nearest rank). Unlike the average and the
    /// lows, one long stall barely moves them, so they separate small changes better.
    pub median_frametime_ms: f64,
    pub p99_frametime_ms: f64,
    /// Hitches: frames longer than [`HITCH_NS`] (a missed 30 FPS frame) and frames longer
    /// than twice the run's median. Shader-compile stutter shows up here, not in the average.
    pub hitches_33ms: u64,
    pub hitches_2x_median: u64,
}

/// A frame longer than this (one 30 FPS frame, 33.3 ms) is a hitch.
pub const HITCH_NS: u64 = 33_333_333;

/// How many of sorted `v` are longer than `limit`.
fn over(v: &[u64], limit: u64) -> u64 {
    (v.len() - v.partition_point(|&x| x <= limit)) as u64
}

/// The nearest-rank `p` quantile (0 < p <= 1) of sorted, nonempty `v`.
fn quantile(v: &[u64], p: f64) -> u64 {
    let rank = ((p * v.len() as f64).ceil() as usize).clamp(1, v.len());
    v[rank - 1]
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Empty,
    TooManyIntervals,
    ZeroInterval,
    DurationOverflow,
}

/// CPU time spent between `start` and `end` (ns on the game's steady clock), from
/// `(clock ns, cumulative CPU ns)` samples in time order, each end linearly interpolated
/// between the two samples around it. `None` unless the samples cover the whole window.
pub fn cpu_between(samples: &[(u64, u64)], start: u64, end: u64) -> Option<u64> {
    let at = |t: u64| -> Option<f64> {
        let i = samples.iter().position(|s| s.0 >= t)?;
        let (t1, c1) = samples[i];
        if t1 == t {
            return Some(c1 as f64);
        }
        let (t0, c0) = *samples.get(i.checked_sub(1)?)?;
        Some(c0 as f64 + c1.saturating_sub(c0) as f64 * (t - t0) as f64 / (t1 - t0) as f64)
    };
    (end > start).then_some(())?;
    Some((at(end)? - at(start)?).round().max(0.0) as u64)
}

/// The leading intervals that fit in the first `seconds` of a window.
pub fn window(intervals: &[u64], seconds: f64) -> Vec<u64> {
    let limit = (seconds * 1e9) as u64;
    let mut sum = 0u64;
    intervals
        .iter()
        .copied()
        .take_while(|&ns| {
            sum += ns;
            sum <= limit
        })
        .collect()
}

/// Summarizes positive nanosecond intervals between consecutive flips of one stream.
/// Stalls are kept whole; nothing is clipped or resampled.
pub fn summarize(intervals: &[u64]) -> Result<Report, Error> {
    let n = intervals.len();
    if n == 0 {
        return Err(Error::Empty);
    }
    if n > MAX_INTERVALS {
        return Err(Error::TooManyIntervals);
    }
    let mut total = 0u64;
    for &ns in intervals {
        if ns == 0 {
            return Err(Error::ZeroInterval);
        }
        total = total.checked_add(ns).ok_or(Error::DurationOverflow)?;
    }
    let mut sorted = intervals.to_vec();
    sorted.sort_unstable();
    let k1 = n.div_ceil(100);
    let k01 = n.div_ceil(1000);
    let tail1: u64 = sorted[n - k1..].iter().sum();
    let tail01: u64 = sorted[n - k01..].iter().sum();
    Ok(Report {
        sample_count: n as u64,
        sum_ns: total,
        tail_1pct_count: k1 as u64,
        tail_0_1pct_count: k01 as u64,
        average_fps: n as f64 * 1e9 / total as f64,
        average_frametime_ms: total as f64 / n as f64 / 1e6,
        low_1pct_fps: k1 as f64 * 1e9 / tail1 as f64,
        tail_1pct_frametime_ms: tail1 as f64 / k1 as f64 / 1e6,
        low_0_1pct_fps: k01 as f64 * 1e9 / tail01 as f64,
        tail_0_1pct_frametime_ms: tail01 as f64 / k01 as f64 / 1e6,
        worst_frametime_ms: sorted[n - 1] as f64 / 1e6,
        median_frametime_ms: quantile(&sorted, 0.5) as f64 / 1e6,
        p99_frametime_ms: quantile(&sorted, 0.99) as f64 / 1e6,
        hitches_33ms: over(&sorted, HITCH_NS),
        hitches_2x_median: over(&sorted, 2 * quantile(&sorted, 0.5)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() <= 1e-12 * b.abs().max(1.0), "{a} != {b}");
    }

    #[test]
    fn window_keeps_the_leading_seconds() {
        let w = window(&[400_000_000; 10], 1.0);
        assert_eq!(w, vec![400_000_000; 2]);
        assert!(window(&[2_000_000_000], 1.0).is_empty());
    }

    #[test]
    fn constant_intervals() {
        let r = summarize(&[20_000_000; 2000]).unwrap();
        assert_eq!(
            (
                r.sample_count,
                r.sum_ns,
                r.tail_1pct_count,
                r.tail_0_1pct_count
            ),
            (2000, 40_000_000_000, 20, 2)
        );
        for x in [r.average_fps, r.low_1pct_fps, r.low_0_1pct_fps] {
            near(x, 50.0);
        }
        for x in [
            r.average_frametime_ms,
            r.tail_1pct_frametime_ms,
            r.tail_0_1pct_frametime_ms,
        ] {
            near(x, 20.0);
        }
    }

    #[test]
    fn average_is_count_over_time() {
        let r = summarize(&[10_000_000, 30_000_000]).unwrap();
        near(r.average_fps, 50.0);
        near(r.low_1pct_fps, 1_000.0 / 30.0);
    }

    #[test]
    fn tails_are_means_and_stalls_stay_whole() {
        let mut v = vec![10_000_000; 1001];
        v[0] = 1_000_000_000;
        v[1] = 3_000_000_000;
        let r = summarize(&v).unwrap();
        assert_eq!((r.tail_1pct_count, r.tail_0_1pct_count), (11, 2));
        near(r.average_fps, 1001.0 / 13.99);
        near(r.low_0_1pct_fps, 0.5);
        near(r.tail_0_1pct_frametime_ms, 2000.0);
        near(r.worst_frametime_ms, 3000.0);
        near(r.low_1pct_fps * r.tail_1pct_frametime_ms, 1000.0);
    }

    #[test]
    fn ceil_tail_counts() {
        for n in [1usize, 99, 100, 101, 999, 1000, 1001] {
            let v: Vec<u64> = (1..=n as u64).collect();
            let r = summarize(&v).unwrap();
            assert_eq!(
                (r.tail_1pct_count, r.tail_0_1pct_count),
                (n.div_ceil(100) as u64, n.div_ceil(1000) as u64)
            );
        }
    }

    #[test]
    fn median_and_p99_by_nearest_rank() {
        // 1..=1000 ms: the median is the 500th, p99 the 990th; one 5 s stall moves neither.
        let mut v: Vec<u64> = (1..=1000).map(|ms| ms * 1_000_000).collect();
        let r = summarize(&v).unwrap();
        near(r.median_frametime_ms, 500.0);
        near(r.p99_frametime_ms, 990.0);
        v[999] = 5_000_000_000;
        let r = summarize(&v).unwrap();
        near(r.median_frametime_ms, 500.0);
        near(r.p99_frametime_ms, 990.0);
        let one = summarize(&[7_000_000]).unwrap();
        near(one.median_frametime_ms, 7.0);
        near(one.p99_frametime_ms, 7.0);
    }

    #[test]
    fn hitches_in_a_recorded_run() {
        // 10,532 flip intervals from a 1.20 benchmark route (acs1304, 2026-12-02). Expected
        // values counted separately with sort and awk.
        let v: Vec<u64> = include_str!("../tests/fixtures/intervals-acs1304.txt")
            .lines()
            .map(|l| l.parse().unwrap())
            .collect();
        let r = summarize(&v).unwrap();
        assert_eq!(r.sample_count, 10_532);
        near(r.median_frametime_ms, 11.258708);
        near(r.p99_frametime_ms, 17.902916);
        assert_eq!((r.hitches_33ms, r.hitches_2x_median), (1, 18));
    }

    #[test]
    fn hitch_limits_are_strict() {
        let r = summarize(&[
            10_000_000,
            10_000_000,
            20_000_000,
            10_000_000,
            HITCH_NS,
            HITCH_NS + 1,
        ])
        .unwrap();
        // Median 10 ms: 20 ms is exactly twice it, so only the two 33 ms frames count there.
        assert_eq!((r.hitches_33ms, r.hitches_2x_median), (1, 2));
    }

    #[test]
    fn cpu_window_interpolates_and_needs_cover() {
        let s = [(100, 0), (200, 50), (300, 150)];
        assert_eq!(cpu_between(&s, 150, 250), Some(75));
        assert_eq!(cpu_between(&s, 100, 300), Some(150));
        assert_eq!(cpu_between(&s, 50, 250), None);
        assert_eq!(cpu_between(&s, 150, 350), None);
        assert_eq!(cpu_between(&s, 250, 250), None);
        assert_eq!(cpu_between(&[], 1, 2), None);
    }

    #[test]
    fn errors() {
        assert_eq!(summarize(&[]), Err(Error::Empty));
        assert_eq!(summarize(&[1, 0]), Err(Error::ZeroInterval));
        assert_eq!(summarize(&[u64::MAX, 1]), Err(Error::DurationOverflow));
        assert_eq!(
            summarize(&vec![1; MAX_INTERVALS + 1]),
            Err(Error::TooManyIntervals)
        );
    }
}
