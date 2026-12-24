//! Base runs shared between A/Bs.
//!
//! Every faster-code chain A/Bs its change against a base build, and several chains often
//! use the same base binary within minutes of each other. After a fresh base run that is VALID
//! (a load warning travels with it), `ab` stores its metrics.json and frame intervals in agentq's
//! memo store under a key of the base binary, the route, the run settings, the host model and
//! this runner (`agentq memo key`). A later `ab` whose base matches and finds a run for each
//! of its rounds stored within [`MAX_AGE_S`] pairs its variants with those instead of running
//! the base again. It is opt-in (`APH_AB_REUSE_BASE=1`): on 2026-12-09 the reused-base
//! A/B's variant ran under outside load the stored base never saw, and its one valid pair read
//! median frame -0.8% where fresh pairing read -4.3%. Without agentq every base run is fresh.
//!
//! The window is short because the machine drifts: the same base binary read a median frame
//! of 5.58 to 6.14 ms through the afternoon of 2026-12-08 and 6.60 to 6.65 ms that night, and
//! moved 5% in 11 minutes under load, while back-to-back quiet runs stayed within about 1%
//! over 30 minutes.

use crate::sys::agentq;
use std::fs;
use std::path::Path;
use std::process::Command;

/// How old a stored base run may be and still pair with a new variant run (30 minutes).
pub const MAX_AGE_S: u64 = 1800;

/// One stored base run.
#[derive(Clone, Debug, PartialEq)]
pub struct Stored {
    /// Unix seconds when it finished.
    pub finished: u64,
    pub name: String,
    pub metrics: serde_json::Value,
}

/// The memo key, or `None` when agentq can't make one.
pub fn key(base: &Path, runner: &Path, text: &str) -> Option<String> {
    let out = Command::new(agentq()?)
        .args(["memo", "key", "--file"])
        .arg(base)
        .arg("--file")
        .arg(runner)
        .args(["--text", text])
        .output()
        .ok()?;
    let k = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !k.is_empty() && !k.contains(char::is_whitespace)).then_some(k)
}

/// Reads the runs in a restored entry: `<finished>-<name>.json` files, newest first, none
/// older than [`MAX_AGE_S`] at `now`.
pub fn read_runs(dir: &Path, now: u64) -> Vec<Stored> {
    let mut runs: Vec<Stored> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let stem = name.strip_suffix(".json")?;
            let (t, run) = stem.split_once('-')?;
            let finished: u64 = t.parse().ok()?;
            let metrics = serde_json::from_str(&fs::read_to_string(e.path()).ok()?).ok()?;
            Some(Stored {
                finished,
                name: run.to_string(),
                metrics,
            })
        })
        .filter(|s| now.saturating_sub(s.finished) <= MAX_AGE_S)
        .collect();
    runs.sort_by_key(|s| std::cmp::Reverse(s.finished));
    runs
}

/// Restores the entry for `key` into `tmp` (emptied first); false on a miss.
fn get(key: &str, tmp: &Path, max_age: Option<u64>) -> bool {
    let _ = fs::remove_dir_all(tmp);
    let Some(agentq) = agentq() else {
        return false;
    };
    let mut cmd = Command::new(agentq);
    cmd.args(["memo", "get", key]).arg(tmp);
    if let Some(a) = max_age {
        cmd.args(["--max-age", &a.to_string()]);
    }
    cmd.output().is_ok_and(|o| o.status.success()) && tmp.is_dir()
}

/// The stored base runs for `key` still fresh at `now`, newest first.
pub fn fetch(key: &str, tmp: &Path, now: u64) -> Vec<Stored> {
    let runs = if get(key, tmp, Some(MAX_AGE_S)) {
        read_runs(tmp, now)
    } else {
        Vec::new()
    };
    let _ = fs::remove_dir_all(tmp);
    runs
}

/// Adds a fresh base run to the entry for `key`, dropping runs past [`MAX_AGE_S`], with
/// its intervals beside it (`<finished>-<name>.intervals-ns.txt`) for later replays.
pub fn store(key: &str, tmp: &Path, run: &Stored, intervals: &Path) {
    if !get(key, tmp, None) {
        let _ = fs::remove_dir_all(tmp);
        if fs::create_dir_all(tmp).is_err() {
            return;
        }
    }
    let keep: Vec<String> = read_runs(tmp, run.finished)
        .iter()
        .map(|s| format!("{}-{}", s.finished, s.name))
        .collect();
    for e in fs::read_dir(tmp)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
    {
        let name = e.file_name().to_string_lossy().into_owned();
        if !keep.iter().any(|k| name.starts_with(k.as_str())) {
            let _ = fs::remove_file(e.path());
        }
    }
    let stem = format!("{}-{}", run.finished, run.name);
    let _ = fs::write(
        tmp.join(format!("{stem}.json")),
        format!("{}\n", run.metrics),
    );
    let _ = fs::copy(intervals, tmp.join(format!("{stem}.intervals-ns.txt")));
    if let Some(agentq) = agentq() {
        let _ = Command::new(agentq)
            .args(["memo", "put", key])
            .arg(tmp)
            .output();
    }
    let _ = fs::remove_dir_all(tmp);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_fresh_runs_are_read_newest_first() {
        let dir = std::env::temp_dir().join(format!("aph-shared-base-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let now = 10_000;
        for (t, n) in [
            (now - 100, "ab1-s0-x"),
            (now - 50, "ab2-s0-x"),
            (now - MAX_AGE_S - 1, "old"),
        ] {
            fs::write(dir.join(format!("{t}-{n}.json")), "{\"average_fps\":1}").unwrap();
            fs::write(dir.join(format!("{t}-{n}.intervals-ns.txt")), "1\n").unwrap();
        }
        let runs = read_runs(&dir, now);
        assert_eq!(
            runs.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["ab2-s0-x", "ab1-s0-x"]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
