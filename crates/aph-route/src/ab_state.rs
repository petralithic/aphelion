//! An `ab` that resumes where it stopped.
//!
//! An exclusive agentq job whose idle gate gives up exits 75 and goes back in line, and the
//! `ab` used to start again from its first run: fct-ab-official1 (2026-12-08) took eight
//! attempts over 100 minutes and threw away a valid run or two each time. After every run the
//! `ab` now writes what it got to `SCRATCH/ab-state/KEY.json`, KEY a hash of everything that
//! decides the numbers (the command, the binaries' contents, the runner, the run environment).
//! A later attempt of the same A/B keeps the rounds that finished whole, so each kept pair
//! still ran back to back, and redoes the rest. The file goes once the summary is printed, and
//! a state older than [`MAX_AGE_S`] is ignored.

use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// A kept round older than this (6 hours) is stale: the machine, the owner's apps and the
/// thermal state have moved on too far for it to pair with new rounds.
pub const MAX_AGE_S: u64 = 6 * 3600;

/// One finished run of the A/B.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    /// Round, from 1.
    pub round: u32,
    pub side: usize,
    /// metrics.json of a VALID run that wrote one; `None` leaves its pair out.
    pub metrics: Option<serde_json::Value>,
    /// The `contention:` line warned about load.
    pub loaded: bool,
    /// The route passed its own checks (a failed run fails the A/B when it is resumed too).
    pub passed: bool,
    pub name: String,
    /// Unix seconds.
    pub finished: u64,
}

impl Record {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "round": self.round,
            "side": self.side,
            "metrics": self.metrics,
            "loaded": self.loaded,
            "passed": self.passed,
            "name": self.name,
            "finished": self.finished,
        })
    }

    fn from_json(v: &serde_json::Value) -> Option<Self> {
        Some(Self {
            round: u32::try_from(v.get("round")?.as_u64()?).ok()?,
            side: usize::try_from(v.get("side")?.as_u64()?).ok()?,
            metrics: v.get("metrics").filter(|m| !m.is_null()).cloned(),
            loaded: v.get("loaded")?.as_bool()?,
            passed: v.get("passed")?.as_bool()?,
            name: v.get("name")?.as_str()?.to_string(),
            finished: v.get("finished")?.as_u64()?,
        })
    }
}

/// SHA-256 of `parts` (each followed by a NUL) and of each file's contents, as 16 hex digits.
pub fn key(parts: &[&str], files: &[PathBuf]) -> std::io::Result<String> {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0]);
    }
    let mut buf = vec![0u8; 1 << 20];
    for f in files {
        let mut file = fs::File::open(f)?;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        h.update([0]);
    }
    let mut out = String::new();
    for b in &h.finalize()[..8] {
        write!(out, "{b:02x}").unwrap();
    }
    Ok(out)
}

/// The records worth keeping from an earlier attempt: those of rounds every side finished,
/// none older than [`MAX_AGE_S`] at `now`, each (round, side) once.
pub fn complete_rounds(records: Vec<Record>, sides: usize, rounds: u32, now: u64) -> Vec<Record> {
    let fresh: Vec<Record> = records
        .into_iter()
        .filter(|r| r.side < sides && (1..=rounds).contains(&r.round))
        .filter(|r| now.saturating_sub(r.finished) <= MAX_AGE_S)
        .collect();
    let whole = |round: u32| {
        (0..sides).all(|s| {
            fresh
                .iter()
                .filter(|r| r.round == round && r.side == s)
                .count()
                == 1
        })
    };
    fresh.iter().filter(|r| whole(r.round)).cloned().collect()
}

/// The state file of one A/B.
pub struct State {
    /// `None`: kept in memory only (the binaries could not be read for a key).
    path: Option<PathBuf>,
    pub records: Vec<Record>,
    /// Contention reruns this A/B has used, over all its attempts.
    pub reruns: u32,
}

impl State {
    /// Reads `path` (a missing or unreadable file is an empty state) and keeps only
    /// [`complete_rounds`]. `fresh` (APH_AB_FRESH=1) ignores what is there.
    pub fn open(path: &Path, sides: usize, rounds: u32, now: u64, fresh: bool) -> Self {
        let v = if fresh {
            None
        } else {
            fs::read_to_string(path)
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        };
        let records = v
            .as_ref()
            .and_then(|v| {
                v.get("runs")?
                    .as_array()
                    .map(|a| a.iter().filter_map(Record::from_json).collect())
            })
            .unwrap_or_default();
        let reruns = v
            .as_ref()
            .and_then(|v| v.get("reruns")?.as_u64())
            .and_then(|r| u32::try_from(r).ok())
            .unwrap_or(0);
        let records = complete_rounds(records, sides, rounds, now);
        Self {
            path: Some(path.to_path_buf()),
            // A state with nothing kept starts its rerun budget again.
            reruns: if records.is_empty() { 0 } else { reruns },
            records,
        }
    }

    /// A state that is never written.
    pub fn in_memory() -> Self {
        Self {
            path: None,
            records: Vec::new(),
            reruns: 0,
        }
    }

    pub fn has(&self, round: u32, side: usize) -> bool {
        self.records
            .iter()
            .any(|r| r.round == round && r.side == side)
    }

    /// Adds a finished run and writes the file.
    pub fn push(&mut self, rec: Record) {
        self.records
            .retain(|r| !(r.round == rec.round && r.side == rec.side));
        self.records.push(rec);
        self.save();
    }

    /// Counts a contention rerun and writes the file.
    pub fn note_rerun(&mut self) {
        self.reruns += 1;
        self.save();
    }

    /// Writes the file through a temporary file and a rename, so a job killed mid-write
    /// leaves the previous state.
    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let v = serde_json::json!({
            "runs": self.records.iter().map(Record::to_json).collect::<Vec<_>>(),
            "reruns": self.reruns,
        });
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("tmp");
        if fs::write(&tmp, format!("{v}\n")).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }

    /// The A/B finished: nothing to resume.
    pub fn remove(&self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
        }
    }
}

/// Removes state files in `dir` not touched for [`MAX_AGE_S`] (A/Bs that never came back),
/// and temporary files a killed job left.
pub fn sweep(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.filter_map(Result::ok) {
        let stale = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() > MAX_AGE_S);
        if stale
            && e.path()
                .extension()
                .is_some_and(|x| x == "json" || x == "tmp")
        {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Whether a run's validity (`INVALID(load,call)` and the like) comes only from the machine
/// being in use during it: load, a call or another game. Those are worth one more try; a run
/// that failed or measured nothing is not.
pub fn contention_only(validity: &str) -> bool {
    validity
        .strip_prefix("INVALID(")
        .and_then(|v| v.strip_suffix(')'))
        .is_some_and(|reasons| {
            reasons
                .split(',')
                .all(|r| matches!(r, "load" | "call" | "game"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(round: u32, side: usize, finished: u64) -> Record {
        Record {
            round,
            side,
            metrics: Some(serde_json::json!({"average_fps": 1.0})),
            loaded: false,
            passed: true,
            name: format!("ab{round}-s{side}"),
            finished,
        }
    }

    #[test]
    fn only_whole_recent_rounds_are_kept() {
        let now = 100_000;
        let records = vec![
            rec(1, 0, now - 600),
            rec(1, 1, now - 400),
            rec(2, 1, now - 200),
            rec(3, 0, now - MAX_AGE_S - 1),
            rec(3, 1, now - 100),
        ];
        let kept = complete_rounds(records, 2, 3, now);
        assert_eq!(kept, vec![rec(1, 0, now - 600), rec(1, 1, now - 400)]);
    }

    #[test]
    fn out_of_range_records_are_dropped() {
        let kept = complete_rounds(vec![rec(1, 0, 10), rec(1, 2, 10), rec(4, 0, 10)], 1, 2, 20);
        assert_eq!(kept, vec![rec(1, 0, 10)]);
    }

    #[test]
    fn state_round_trips_and_resumes() {
        let dir = std::env::temp_dir().join(format!("aph-ab-state-{}", std::process::id()));
        let path = dir.join("k.json");
        let now = 50_000;
        let mut s = State::open(&path, 2, 2, now, false);
        assert!(s.records.is_empty());
        s.push(rec(1, 0, now));
        s.push(rec(1, 1, now));
        s.note_rerun();
        s.push(Record {
            metrics: None,
            ..rec(2, 1, now)
        });
        let again = State::open(&path, 2, 2, now + 60, false);
        assert!(again.has(1, 0) && again.has(1, 1) && !again.has(2, 1));
        assert_eq!(again.reruns, 1);
        assert!(State::open(&path, 2, 2, now, true).records.is_empty());
        again.remove();
        assert!(State::open(&path, 2, 2, now, false).records.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_follow_contents() {
        let dir = std::env::temp_dir().join(format!("aph-ab-key-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("bin");
        fs::write(&f, b"one").unwrap();
        let a = key(&["ab", "u120"], std::slice::from_ref(&f)).unwrap();
        assert_eq!(a.len(), 16);
        assert_eq!(a, key(&["ab", "u120"], std::slice::from_ref(&f)).unwrap());
        assert_ne!(a, key(&["ab", "d100"], std::slice::from_ref(&f)).unwrap());
        fs::write(&f, b"two").unwrap();
        assert_ne!(a, key(&["ab", "u120"], &[f]).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_contention_is_retried() {
        assert!(contention_only("INVALID(load)"));
        assert!(contention_only("INVALID(load,call)"));
        assert!(contention_only("INVALID(game)"));
        assert!(!contention_only("INVALID(load,not-exclusive)"));
        assert!(!contention_only("VALID"));
        assert!(!contention_only("UNMEASURED"));
    }
}
