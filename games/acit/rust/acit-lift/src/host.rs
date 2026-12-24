//! What the setup and the pipeline share: Git in a pinned checkout, the Perihelion pin, and
//! hash-checked downloads.

use crate::Result;
use crate::package::run;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Git in `dir`'s own repository, line endings as committed. Run from a Git hook (the pre-push
/// check), the hook's GIT_DIR and friends would point every call at the Aphelion repository
/// instead, so they are dropped.
pub fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    for v in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_PREFIX",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        c.env_remove(v);
    }
    c.arg("-C")
        .arg(dir)
        .args(["-c", "core.autocrlf=false", "-c", "core.eol=lf"]);
    c
}

/// Whether a Git command succeeds, its output dropped.
pub fn git_ok(dir: &Path, args: &[&str]) -> bool {
    git(dir)
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A Git command's first line of output, if it succeeds.
pub fn git_line(dir: &Path, args: &[&str]) -> Option<String> {
    let o = git(dir).args(args).output().ok()?;
    o.status.success().then(|| {
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned()
    })
}

/// The commit in perihelion.rev's text: one line of 40 lowercase hex digits, surrounding
/// whitespace allowed (the pre-push hook applies the same rule).
pub fn pin_text(text: &str) -> Result<String> {
    let c = text.trim();
    Some(c.to_string())
        .filter(|c| c.len() == 40 && c.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .ok_or_else(|| "perihelion.rev does not hold a commit".to_string())
}

/// The desktop runtime pin, perihelion.rev under `root` (games/acit).
pub fn runtime_pin(root: &Path) -> Result<String> {
    let text = fs::read_to_string(root.join("perihelion.rev"))
        .map_err(|e| format!("perihelion.rev: {e}"))?;
    pin_text(&text)
}

/// `url` into `dest` unless it is there already, checked against `sha256` either way. curl
/// resumes a partial download (`dest.part`) and retries.
pub fn download(url: &str, dest: &Path, sha256: &str) -> Result<()> {
    if !dest.is_file() {
        let part = PathBuf::from(format!("{}.part", dest.display()));
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        run(Command::new("curl")
            .args(["-fsSL", "-C", "-", "--retry", "3", "-o"])
            .arg(&part)
            .arg(url))?;
        fs::rename(&part, dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    }
    let have = crate::sha256_hex(&crate::read(dest)?);
    if have != sha256 {
        let _ = fs::remove_file(dest);
        return Err(format!(
            "{}: sha256 {have}, expected {sha256} (removed; run again to download it afresh)",
            dest.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_text_takes_one_commit() {
        const C: &str = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(pin_text(&format!("{C}\n")).unwrap(), C);
        assert_eq!(pin_text(&format!("  {C} \r\n")).unwrap(), C);
        assert!(pin_text(&format!("{} {}", &C[..20], &C[20..])).is_err());
        assert!(pin_text(&C.to_uppercase()).is_err());
        assert!(pin_text("").is_err());
    }
}
