//! pgo-profile: keeps a lift's Clang PGO profile tied to the lift it was trained on.
//!
//! `pgo-profile merge OUT [--sparse]` merges `OUT/pgo/raw/*.profraw` (written by an
//! `APH_PGO=generate` build as it runs) into `OUT/pgo/game.profdata`, records the lift's
//! stamp (`OUT/.lift-stamp`, written by lift-stamp) beside it as `OUT/pgo/lift-stamp` and
//! removes the raw files. `--sparse` leaves out functions that never ran, so the optimized
//! build treats them as unprofiled rather than cold.
//!
//! `pgo-profile select OUT` prints `use` when `OUT/pgo/game.profdata` was trained on the
//! lift that is there now (same stamp), and nothing otherwise, with the reason on stderr.
//! acit-lift's pipeline asks it when APH_PGO is `auto`. A profile from another lift is never
//! used: the lift or the lifter changed, so it has to be trained again.
//!
//! The merge runs the llvm-profdata that matches the compiler (profile formats are
//! versioned): the `APH_PGO=generate` configure writes its path to
//! `OUT/pgo/llvm-profdata.txt`. LLVM_PROFDATA names another one.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

type Result<T> = std::result::Result<T, String>;

fn read(path: &Path) -> Option<Vec<u8>> {
    fs::read(path).ok().filter(|b| !b.is_empty())
}

/// Why the profile can't be used, or None when it can.
fn unusable(out: &Path) -> Option<&'static str> {
    let pgo = out.join("pgo");
    if !pgo.join("game.profdata").is_file() {
        return Some("no profile");
    }
    let Some(trained) = read(&pgo.join("lift-stamp")) else {
        return Some("the profile doesn't say which lift it was trained on");
    };
    match read(&out.join(".lift-stamp")) {
        None => Some("the lift has no stamp"),
        Some(current) if current != trained => {
            Some("the profile is from another lift (the lift or the lifter changed since)")
        }
        Some(_) => None,
    }
}

/// The llvm-profdata that matches the compiler of the instrumented build, which the
/// generate configure recorded in `pgo/llvm-profdata.txt` (LLVM_PROFDATA overrides it).
fn profdata(pgo: &Path) -> Result<PathBuf> {
    if let Some(tool) = std::env::var_os("LLVM_PROFDATA") {
        return Ok(tool.into());
    }
    let record = pgo.join("llvm-profdata.txt");
    let text = fs::read_to_string(&record).map_err(|e| {
        format!(
            "{}: {e} (the APH_PGO=generate build records which llvm-profdata matches its compiler)",
            record.display()
        )
    })?;
    match text.trim() {
        "" => Err(format!("{} is empty", record.display())),
        tool => Ok(tool.into()),
    }
}

fn merge(out: &Path, sparse: bool) -> Result<()> {
    let pgo = out.join("pgo");
    let raw_dir = pgo.join("raw");
    let mut raw: Vec<PathBuf> = fs::read_dir(&raw_dir)
        .map_err(|e| format!("{}: {e}", raw_dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "profraw"))
        .collect();
    if raw.is_empty() {
        return Err(format!(
            "no raw profiles in {} (run the APH_PGO=generate build first)",
            raw_dir.display()
        ));
    }
    raw.sort();
    let stamp = read(&out.join(".lift-stamp"))
        .ok_or_else(|| format!("{} has no lift stamp", out.display()))?;
    let pending = pgo.join("game.profdata.tmp");
    let mut cmd = Command::new(profdata(&pgo)?);
    cmd.arg("merge").arg("-o").arg(&pending);
    if sparse {
        cmd.arg("--sparse");
    }
    let status = cmd
        .args(&raw)
        .status()
        .map_err(|e| format!("llvm-profdata: {e}"))?;
    if !status.success() {
        let _ = fs::remove_file(&pending);
        return Err(format!("llvm-profdata merge failed ({status})"));
    }
    // The stamp goes first and the profile last, so a profile is never newer than the
    // record of the lift it belongs to.
    fs::write(pgo.join("lift-stamp"), &stamp).map_err(|e| e.to_string())?;
    fs::rename(&pending, pgo.join("game.profdata")).map_err(|e| e.to_string())?;
    for p in &raw {
        let _ = fs::remove_file(p);
    }
    eprintln!(
        "pgo-profile: merged {} raw profile(s) into {}{}",
        raw.len(),
        pgo.join("game.profdata").display(),
        if sparse { " (sparse)" } else { "" }
    );
    Ok(())
}

fn run() -> Result<()> {
    let usage = "usage: pgo-profile merge OUT [--sparse] | pgo-profile select OUT";
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [mode, out] if mode == "select" => {
            match unusable(Path::new(out)) {
                None => println!("use"),
                Some(why) => eprintln!("pgo-profile: building without PGO: {why}"),
            }
            Ok(())
        }
        [mode, out] if mode == "merge" => merge(Path::new(out), false),
        [mode, out, flag] if mode == "merge" && flag == "--sparse" => merge(Path::new(out), true),
        _ => Err(usage.into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("pgo-profile: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pgo-profile-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("pgo")).unwrap();
        d
    }

    #[test]
    fn select_needs_a_profile_from_this_lift() {
        let d = tree("select");
        assert_eq!(unusable(&d), Some("no profile"));
        fs::write(d.join("pgo/game.profdata"), b"x").unwrap();
        assert!(unusable(&d).unwrap().contains("doesn't say"));
        fs::write(d.join("pgo/lift-stamp"), b"lift A").unwrap();
        assert_eq!(unusable(&d), Some("the lift has no stamp"));
        fs::write(d.join(".lift-stamp"), b"lift B").unwrap();
        assert!(unusable(&d).unwrap().contains("another lift"));
        fs::write(d.join(".lift-stamp"), b"lift A").unwrap();
        assert_eq!(unusable(&d), None);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn merge_without_raw_profiles_fails_and_writes_nothing() {
        let d = tree("merge");
        fs::create_dir_all(d.join("pgo/raw")).unwrap();
        fs::write(d.join(".lift-stamp"), b"lift A").unwrap();
        assert!(merge(&d, false).unwrap_err().contains("no raw profiles"));
        assert!(!d.join("pgo/lift-stamp").exists());
        assert!(!d.join("pgo/game.profdata").exists());
        fs::remove_dir_all(&d).unwrap();
    }
}
