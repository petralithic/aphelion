//! Guest frame times for benchmarks (the headless runner's average FPS and 1% lows).
//!
//! Was games/acit/game/frame_times.cpp. Off unless `APH_FRAME_INTERVALS` names a file: then each
//! guest present costs one cached environment check. With it set, the game looks for
//! `<file>.request` (`seconds lead-in`) twice a second. When one appears it waits the lead-in,
//! records every guest frame's interval for that many seconds (one clock read and one store per
//! frame into a buffer allocated when the request is accepted, no IO), then writes the intervals
//! to `<file>` and a summary to `<file>.meta` once. The runner (and [`crate::benchmark`]) compute
//! the statistics.

use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// 1 while the window is being measured, 2 once it closed. Written by the present thread only;
/// the spike sampler and the frame trace read it.
pub static WINDOW: AtomicI32 = AtomicI32::new(0);

/// Most intervals one window records (about 18 minutes at 240 FPS).
const CAP: usize = 262_144;
const SEC: u64 = 1_000_000_000;

#[derive(Default)]
enum State {
    /// Waiting for a request; the next file check is due at this time.
    #[default]
    Idle,
    /// A request was accepted: measuring starts at `ready_at`.
    LeadIn {
        ready_at: u64,
        duration: u64,
    },
    Measuring {
        begin: u64,
        previous: u64,
        duration: u64,
        intervals: Vec<u64>,
    },
    Finished,
}

struct Recorder {
    path: PathBuf,
    next_check: u64,
    state: State,
}

fn recorder() -> Option<&'static Mutex<Recorder>> {
    static R: OnceLock<Option<Mutex<Recorder>>> = OnceLock::new();
    R.get_or_init(|| {
        let path = std::env::var_os("APH_FRAME_INTERVALS").filter(|p| !p.is_empty())?;
        Some(Mutex::new(Recorder {
            path: path.into(),
            next_check: 0,
            state: State::Idle,
        }))
    })
    .as_ref()
}

/// Nanoseconds on the monotonic clock, from an arbitrary fixed origin.
fn now_ns() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let origin = *ORIGIN.get_or_init(Instant::now);
    u64::try_from(origin.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    s.into()
}

/// A request is `seconds lead-in`: 10 to 180 s measured after up to 30 s.
fn parse_request(text: &str) -> Option<(u64, u64)> {
    let mut it = text.split_ascii_whitespace().map(str::parse::<u32>);
    let (Some(Ok(seconds)), Some(Ok(lead))) = (it.next(), it.next()) else {
        return None;
    };
    ((10..=180).contains(&seconds) && lead <= 30).then(|| (u64::from(seconds), u64::from(lead)))
}

/// The window's summary, as the runner reads it.
pub(crate) fn meta_json(count: usize, begin: u64, end: u64, complete: bool) -> String {
    format!(
        "{{\"scope\":\"completed-headless-guest-flip-present-call\",\"interval_count\":{count},\"start_ns\":{begin},\"end_ns\":{end},\"complete\":{complete}}}\n"
    )
}

/// Writes the intervals (a new file only) and then the summary, renamed into place.
fn write_window(path: &Path, intervals: &[u64], fits: bool, begin: u64, end: u64) -> bool {
    let raw = (|| {
        let mut w = BufWriter::new(OpenOptions::new().write(true).create_new(true).open(path)?);
        for ns in intervals {
            writeln!(w, "{ns}")?;
        }
        w.flush()
    })();
    let complete = fits && raw.is_ok();
    let meta = with_suffix(path, ".meta");
    let pending = with_suffix(&meta, ".tmp");
    if let Ok(mut f) = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&pending)
        && f.write_all(meta_json(intervals.len(), begin, end, complete).as_bytes())
            .is_ok()
    {
        drop(f);
        let _ = fs::rename(&pending, &meta);
    }
    complete
}

impl Recorder {
    fn present(&mut self, now: u64) {
        loop {
            match &mut self.state {
                State::Finished => return,
                State::Idle => {
                    if now < self.next_check {
                        return;
                    }
                    self.next_check = now + SEC / 2;
                    let Ok(text) = fs::read_to_string(with_suffix(&self.path, ".request")) else {
                        return;
                    };
                    let Some((seconds, lead)) = parse_request(&text) else {
                        return;
                    };
                    self.state = State::LeadIn {
                        ready_at: now + lead * SEC,
                        duration: seconds * SEC,
                    };
                }
                &mut State::LeadIn { ready_at, duration } => {
                    if now < ready_at {
                        return;
                    }
                    self.state = State::Measuring {
                        begin: now,
                        previous: now,
                        duration,
                        intervals: Vec::with_capacity(CAP),
                    };
                    WINDOW.store(1, Ordering::Relaxed);
                    return;
                }
                State::Measuring {
                    begin,
                    previous,
                    duration,
                    intervals,
                } => {
                    let fits = intervals.len() < CAP;
                    if fits {
                        intervals.push(now - *previous);
                    }
                    *previous = now;
                    if fits && now - *begin < *duration {
                        return;
                    }
                    let (begin, intervals) = (*begin, std::mem::take(intervals));
                    self.state = State::Finished;
                    WINDOW.store(2, Ordering::Relaxed);
                    let complete = write_window(&self.path, &intervals, fits, begin, now);
                    eprintln!(
                        "[acit frame times] window closed: {} intervals, complete={}",
                        intervals.len(),
                        i32::from(complete)
                    );
                    return;
                }
            }
        }
    }
}

/// Called once per guest present (the frame clock's guest present).
pub fn record_present() {
    let Some(r) = recorder() else { return };
    let now = now_ns();
    // Only the present thread calls this, so the lock is never contended.
    if let Ok(mut r) = r.lock() {
        r.present(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_file(p: &Path) -> String {
        fs::read_to_string(p).unwrap()
    }

    #[test]
    fn requests_are_bounded() {
        assert_eq!(parse_request("120 10\n"), Some((120, 10)));
        assert_eq!(parse_request("10 0"), Some((10, 0)));
        assert_eq!(parse_request("9 10"), None);
        assert_eq!(parse_request("181 10"), None);
        assert_eq!(parse_request("120 31"), None);
        assert_eq!(parse_request("120"), None);
        assert_eq!(parse_request("x 1"), None);
    }

    #[test]
    fn meta_matches_the_old_format() {
        assert_eq!(
            meta_json(7, 100, 200, true),
            "{\"scope\":\"completed-headless-guest-flip-present-call\",\"interval_count\":7,\"start_ns\":100,\"end_ns\":200,\"complete\":true}\n"
        );
    }

    #[test]
    fn records_one_window() {
        let dir = std::env::temp_dir().join(format!("aph-ft-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("frames.txt");
        fs::write(with_suffix(&path, ".request"), "10 1\n").unwrap();
        let mut r = Recorder {
            path: path.clone(),
            next_check: 0,
            state: State::Idle,
        };
        r.present(5); // reads the request: lead-in until 5 + 1 s
        r.present(SEC); // still in the lead-in
        let start = SEC + 5;
        r.present(start); // window opens
        let mut t = start;
        while t - start < 10 * SEC {
            t += 16_000_000;
            r.present(t);
        }
        assert!(matches!(r.state, State::Finished));
        let lines = read_file(&path);
        let n = lines.lines().count();
        assert_eq!(n, 625);
        assert!(lines.lines().all(|l| l == "16000000"));
        assert_eq!(
            read_file(&with_suffix(&path, ".meta")),
            meta_json(n, start, t, true)
        );
        r.present(t + SEC); // finished: nothing more
        let _ = fs::remove_dir_all(&dir);
    }
}
