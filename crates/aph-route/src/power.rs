//! Package power through a run's timed window: `sudo -n powermetrics` samples CPU, GPU and
//! ANE power every second, and the run records their mean combined power in mW, so the
//! battery saver's cuts can be judged by watts and not only by FPS. Power is skipped, with a
//! note, when `sudo -n` can't run powermetrics or off macOS.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

/// The most samples one meter takes (two hours at one a second): a powermetrics that outlives
/// its stop (sudo not relaying the signal) still exits on its own.
const MAX_SAMPLES: &str = "7200";
/// How long `finish` waits for the stream to end after the stop.
const READ_GRACE: Duration = Duration::from_secs(3);

/// Combined CPU + GPU + ANE power in mW from one powermetrics plist sample: its
/// `combined_power`, or the sum of the parts when that key is missing.
pub fn parse_sample(plist: &str) -> Option<f64> {
    let value = |key: &str| -> Option<f64> {
        let at = plist.find(&format!("<key>{key}</key>"))?;
        let rest = plist[at..].split_once("</key>")?.1.trim_start();
        let rest = rest
            .strip_prefix("<real>")
            .or_else(|| rest.strip_prefix("<integer>"))?;
        rest[..rest.find('<')?].trim().parse().ok()
    };
    value("combined_power").or_else(|| {
        let parts = ["cpu_power", "gpu_power", "ane_power"].map(value);
        parts
            .iter()
            .any(Option::is_some)
            .then(|| parts.iter().flatten().sum())
    })
}

/// The mean and count of the samples in a powermetrics plist stream (documents split by NUL).
/// Only complete documents count: the one the stop cut off mid-write may hold the CPU part
/// without the rest, which would pull the mean down.
pub fn mean_of_stream(bytes: &[u8]) -> Option<(f64, usize)> {
    let v: Vec<f64> = bytes
        .split(|b| *b == 0)
        .map(String::from_utf8_lossy)
        .filter(|doc| doc.contains("</plist>"))
        .filter_map(|doc| parse_sample(&doc))
        .collect();
    (!v.is_empty()).then(|| (v.iter().sum::<f64>() / v.len() as f64, v.len()))
}

/// A running powermetrics child; dropping it stops and reaps the child.
pub struct Meter {
    child: Option<Child>,
    /// The stream, once the pipe closes. Never joined: a root powermetrics the stop could not
    /// end keeps the pipe open, and waiting on it would hang the run.
    reader: Option<Receiver<Vec<u8>>>,
}

impl Meter {
    /// Starts sampling, or says why power is skipped.
    pub fn start() -> Result<Self, String> {
        if !cfg!(target_os = "macos") {
            return Err("power: skipped (not macOS)".into());
        }
        let mut child = Command::new("sudo")
            .args(["-n", "powermetrics", "--samplers", "cpu_power,gpu_power"])
            .args(["-i", "1000", "-n", MAX_SAMPLES, "-f", "plist"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("power: skipped (sudo: {e})"))?;
        let mut out = child.stdout.take().ok_or("power: skipped (no stdout)")?;
        let (tx, reader) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = out.read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
        Ok(Self {
            child: Some(child),
            reader: Some(reader),
        })
    }

    /// Stops the child and returns (mean mW, samples), or a note when nothing was read
    /// (`sudo -n` refused, or the window was shorter than a sample).
    pub fn finish(mut self) -> Result<(f64, usize), String> {
        let status = self.stop();
        let bytes = self
            .reader
            .take()
            .and_then(|r| r.recv_timeout(READ_GRACE).ok())
            .unwrap_or_default();
        mean_of_stream(&bytes).ok_or_else(|| match status {
            Some(s) if !s.success() && bytes.is_empty() => {
                format!("power: skipped (sudo -n powermetrics failed: {s})")
            }
            _ => "power: skipped (no samples read)".into(),
        })
    }

    fn stop(&mut self) -> Option<std::process::ExitStatus> {
        let mut child = self.child.take()?;
        if let Ok(Some(s)) = child.try_wait() {
            return Some(s);
        }
        // powermetrics runs as root: signal it through sudo, which relays SIGTERM, so it
        // exits; kill the sudo child if that fails.
        let _ = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status();
        for _ in 0..40 {
            if let Ok(Some(s)) = child.try_wait() {
                return Some(s);
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        child.wait().ok()
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        // The reader ends with the pipe; it is not waited on.
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed from a real `powermetrics --samplers cpu_power,gpu_power -f plist` sample.
    const SAMPLE: &str = r"<?xml version='1.0' encoding='UTF-8'?>
<!DOCTYPE plist PUBLIC '-//Apple//DTD PLIST 1.0//EN' 'http://www.apple.com/DTDs/PropertyList-1.0.dtd'>
<plist version='1.0'>
<dict>
<key>is_delta</key><true/>
<key>elapsed_ns</key><integer>503121375</integer>
<key>processor</key>
<dict>
<key>clusters</key>
<array>
</array>
<key>ane_energy</key><integer>0</integer>
<key>cpu_energy</key><integer>1219</integer>
<key>gpu_energy</key><integer>22</integer>
<key>cpu_power</key>
<real>2423.38</real>
<key>gpu_power</key>
<real>45.2416</real>
<key>ane_power</key>
<real>0</real>
<key>combined_power</key>
<real>2468.62</real>
</dict>
</dict>
</plist>
";

    #[test]
    fn reads_combined_power() {
        assert_eq!(parse_sample(SAMPLE), Some(2468.62));
    }

    #[test]
    fn sums_parts_without_combined() {
        let no_combined = SAMPLE.replace("combined_power", "other");
        let p = parse_sample(&no_combined).unwrap();
        assert!((p - 2468.6216).abs() < 1e-3);
        assert_eq!(parse_sample("<plist></plist>"), None);
    }

    #[test]
    fn averages_a_nul_split_stream() {
        let second = SAMPLE.replace("2468.62", "3468.62");
        let stream = format!("{SAMPLE}\0{second}\0");
        let (mean, n) = mean_of_stream(stream.as_bytes()).unwrap();
        assert_eq!(n, 2);
        assert!((mean - 2968.62).abs() < 1e-9);
        assert_eq!(mean_of_stream(b""), None);
    }

    #[test]
    fn a_sample_cut_off_by_the_stop_is_left_out() {
        let cut = &SAMPLE[..SAMPLE.find("<key>gpu_power</key>").unwrap()];
        let stream = format!("{SAMPLE}\0{cut}");
        let (mean, n) = mean_of_stream(stream.as_bytes()).unwrap();
        assert_eq!(n, 1);
        assert!((mean - 2468.62).abs() < 1e-9);
    }
}
