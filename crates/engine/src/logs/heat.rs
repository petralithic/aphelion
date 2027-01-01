//! The `[heat]` line: temperature, power, clocks, memory and the busiest threads.
//!
//! A value the system does not give an app reads `unknown`; none is worked out from another.
//! Android is where most of it comes from ([`crate::boot::android::power`]).

#[cfg(target_os = "android")]
use crate::boot::android::{busy, power};

/// What the looks between two lines add up to.
#[derive(Default)]
pub struct Watch {
    #[cfg(target_os = "android")]
    busy: Option<busy::Last>,
    #[cfg(target_os = "android")]
    clocks: power::Clocks,
    #[cfg(target_os = "android")]
    battery: power::Way,
    cpu: Option<(std::time::Instant, f64)>,
}

/// ` cpu=312 rss_mb=2100`: the process's CPU time as a share of one core, and its memory.
fn process(share: Option<f64>, rss_mb: Option<u64>) -> String {
    let text = |v: Option<String>| v.unwrap_or_else(|| "unknown".into());
    format!(
        " cpu={} rss_mb={}",
        text(share.map(|s| format!("{s:.0}"))),
        text(rss_mb.map(|m| m.to_string()))
    )
}

/// The CPU seconds the process has used.
#[cfg(unix)]
fn cpu_seconds() -> Option<f64> {
    // SAFETY: getrusage fills a zeroed struct.
    let u = unsafe {
        let mut u: libc::rusage = std::mem::zeroed();
        (libc::getrusage(libc::RUSAGE_SELF, &raw mut u) == 0).then_some(u)?
    };
    let s = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    Some(s(u.ru_utime) + s(u.ru_stime))
}
#[cfg(not(unix))]
const fn cpu_seconds() -> Option<f64> {
    None
}

/// The memory the process holds now.
#[cfg(any(target_os = "android", target_os = "linux"))]
fn rss_mb() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = text.split_ascii_whitespace().nth(1)?.parse().ok()?;
    // SAFETY: a plain query.
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
    Some((pages * page) >> 20)
}
#[cfg(not(any(target_os = "android", target_os = "linux")))]
const fn rss_mb() -> Option<u64> {
    None
}

impl Watch {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Once a second: the clocks go up and down much faster than a line comes.
    pub fn look(&mut self) {
        #[cfg(target_os = "android")]
        self.clocks.look();
    }

    pub fn line(&mut self) -> String {
        let now = cpu_seconds().map(|s| (std::time::Instant::now(), s));
        let share = self
            .cpu
            .zip(now)
            .map(|((t0, s0), (t1, s1))| (s1 - s0) * 100.0 / (t1 - t0).as_secs_f64());
        self.cpu = now;
        let mut s = String::from("[heat]");
        #[cfg(target_os = "android")]
        {
            s += &self.battery.fields(&power::battery());
            s += &power::thermal();
            s += &self.clocks.fields();
        }
        #[cfg(not(target_os = "android"))]
        {
            s += " thermal=";
            s += crate::thermal::read_state().name();
        }
        s += &process(share, rss_mb());
        #[cfg(target_os = "android")]
        {
            s += &busy::since_last(&mut self.busy);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_cannot_be_read_says_so() {
        assert_eq!(process(Some(311.6), Some(2100)), " cpu=312 rss_mb=2100");
        assert_eq!(process(None, None), " cpu=unknown rss_mb=unknown");
    }

    #[test]
    fn a_line_starts_with_its_tag() {
        assert!(Watch::new().line().starts_with("[heat] "));
    }
}
