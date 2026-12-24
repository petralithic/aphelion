//! `aph-route install-shared`: one current aph-route for every worktree.
//!
//! A copy built in each worktree falls behind main. This builds aph-route from origin/main in
//! a dedicated detached worktree (`.worktrees/aph-route-shared`, kept between builds so they're
//! incremental), in agentq's light lane where there is one, and installs it at
//! `bin/aph-route` in [`sys::dev_dir`] by copying to a temporary file
//! and renaming over the old one, so a run already going keeps its open inode. Beside it,
//! `aph-route.commit` records the commit it was built from and the key it skips on.

use crate::sys;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The worktree name the shared build uses (in the scratch cleanup's KEEP list).
pub const WORKTREE: &str = "aph-route-shared";

/// The shared binary's folder.
pub fn bin_dir() -> PathBuf {
    sys::dev_dir().join("bin")
}

fn git(repo: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// What a build depends on at `rev`: the aph-route and frame-profile sources and the lock
/// file. A merge that touches none of them needs no rebuild.
fn key(repo: &Path, rev: &str) -> Option<String> {
    let mut parts = Vec::new();
    for p in ["crates/aph-route", "crates/frame-profile", "Cargo.lock"] {
        parts.push(git(repo, &["rev-parse", &format!("{rev}:{p}")])?);
    }
    Some(parts.join(" "))
}

/// The `key ...` line of a recorded `aph-route.commit`.
pub fn recorded_key(commit_file: &str) -> Option<&str> {
    commit_file.lines().find_map(|l| l.strip_prefix("key "))
}

/// Writes `bytes` to `dest` through a temporary file in the same folder and a rename.
fn replace(dest: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    let tmp = dest.with_file_name(format!(
        ".{}.tmp-{}",
        dest.file_name().unwrap().to_string_lossy(),
        std::process::id()
    ));
    fs::write(&tmp, bytes)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))?;
    fs::rename(&tmp, dest).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Builds origin/main's aph-route and installs it unless the installed one already matches.
/// `repo` is the main Aphelion checkout. True on success (installed or already current).
pub fn install_shared(repo: &Path) -> bool {
    let dir = bin_dir();
    let dest = dir.join("aph-route");
    let commit_file = dir.join("aph-route.commit");
    if git(repo, &["fetch", "-q", "origin", "main"]).is_none() {
        eprintln!("install-shared: git fetch failed");
        return false;
    }
    let (Some(head), Some(want)) = (
        git(repo, &["rev-parse", "origin/main"]),
        key(repo, "origin/main"),
    ) else {
        eprintln!("install-shared: can't read origin/main");
        return false;
    };
    let have = fs::read_to_string(&commit_file).unwrap_or_default();
    if dest.exists() && recorded_key(&have) == Some(want.as_str()) {
        println!(
            "aph-route at {} is current ({})",
            dest.display(),
            &head[..12]
        );
        return true;
    }
    let wt = repo.join(".worktrees").join(WORKTREE);
    let checked_out = if wt.is_dir() {
        git(&wt, &["checkout", "-q", "--force", "--detach", &head])
    } else {
        git(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &wt.to_string_lossy(),
                &head,
            ],
        )
    };
    if checked_out.is_none() {
        eprintln!(
            "install-shared: couldn't check out {head} in {}",
            wt.display()
        );
        return false;
    }
    let mut build = if let Some(agentq) = sys::agentq() {
        let mut c = Command::new(agentq);
        c.args(["run", "--light", "--label", "aph-route-shared-build"])
            .arg("--project")
            .arg(repo)
            .args(["--", "cargo"]);
        c
    } else {
        Command::new("cargo")
    };
    let built = build
        .args(["build", "-q", "--release", "-p", "aph-route"])
        .current_dir(&wt)
        .stdin(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !built {
        eprintln!("install-shared: build of {head} failed");
        return false;
    }
    let installed = fs::create_dir_all(&dir)
        .and_then(|()| fs::read(wt.join("target/release/aph-route")))
        .and_then(|bin| replace(&dest, &bin, 0o755))
        .and_then(|()| {
            let record = format!(
                "commit {head}\nkey {want}\nbuilt {}\n",
                sys::local_date_time()
            );
            replace(&commit_file, record.as_bytes(), 0o644)
        });
    match installed {
        Ok(()) => {
            println!("installed aph-route {} at {}", &head[..12], dest.display());
            true
        }
        Err(e) => {
            eprintln!("install-shared: install failed: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_recorded_key() {
        let f = "commit abc\nkey t1 t2 t3\nbuilt 2026-12-02 12:00:00\n";
        assert_eq!(recorded_key(f), Some("t1 t2 t3"));
        assert_eq!(recorded_key(""), None);
    }

    #[test]
    fn replace_swaps_atomically_and_keeps_open_readers() {
        let dir = std::env::temp_dir().join(format!("aph-route-inst-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("bin");
        replace(&dest, b"old", 0o755).unwrap();
        let open = fs::File::open(&dest).unwrap();
        replace(&dest, b"new", 0o755).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new");
        // The handle opened before the swap still reads the old inode.
        assert_eq!(std::io::read_to_string(open).unwrap(), "old");
        assert_eq!(
            fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no temporary left");
        fs::remove_dir_all(&dir).unwrap();
    }
}
