//! What every release has, for the bins that build one and publish it.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::Read;
use std::path::Path;

use regex::Regex;
use sha2::{Digest, Sha256};

use crate::Result;

/// What a release has to have beside its checksums: every platform comes out together, with one
/// version. (iPhone apps are made on the player's own Mac.) The platform that makes each file is
/// the name's first word.
pub const PARTS: &[&str] = &["macos.zip", "windows.zip", "linux.tar.gz", "android.apk"];

pub const PLATFORMS: &[&str] = &["macos", "android", "windows", "linux"];

/// The files `platform` adds to version `v`.
#[must_use]
pub fn files_of(platform: &str, v: &str) -> Vec<String> {
    PARTS
        .iter()
        .filter(|p| p.split(['.', '-']).next() == Some(platform))
        .map(|p| format!("Aphelion-{v}-{p}"))
        .collect()
}

/// Where the source names its version, and what comes before it on the line.
pub const VERSION_FILES: &[(&str, &str)] = &[
    ("crates/launcher/Cargo.toml", "version = "),
    ("crates/launcher-gui/Cargo.toml", "version = "),
    (
        "games/acit/android/app/build.gradle.kts",
        "val appVersionName = ",
    ),
];

/// What is wrong with `text`, a file of [`VERSION_FILES`], for version `v`.
#[must_use]
pub fn wrong_version(file: &str, key: &str, text: &str, v: &str) -> Option<String> {
    let has = text.lines().find_map(|l| l.strip_prefix(key));
    (has != Some(format!("\"{v}\"").as_str()))
        .then(|| format!("{file} has {}", has.unwrap_or("no version")))
}

/// What keeps the notes of version `v` from being published.
#[must_use]
pub fn wrong_notes(text: &str, v: &str) -> Vec<String> {
    let mut bad = Vec::new();
    if text.lines().next() != Some(format!("# Aphelion {v}").as_str()) {
        bad.push(format!("the notes don't start with \"# Aphelion {v}\""));
    }
    if !text.lines().any(|l| l == "## Not tested yet") {
        bad.push("the notes have no \"## Not tested yet\"".into());
    }
    bad
}

/// The merged changes (titles that end in `(#N)`) whose number no message of the release's
/// commits names.
///
/// # Panics
/// Never: the pattern is a constant.
#[must_use]
pub fn left_out<'a>(merged: &'a str, release: &str) -> Vec<&'a str> {
    let number = Regex::new(r"#(\d+)").expect("a valid pattern");
    let has: BTreeSet<&str> = number
        .captures_iter(release)
        .map(|c| c.get(1).expect("one group").as_str())
        .collect();
    merged
        .lines()
        .filter(|l| {
            number
                .captures_iter(l)
                .last()
                .is_none_or(|c| !has.contains(c.get(1).expect("one group").as_str()))
        })
        .collect()
}

/// A file's SHA-256, as hex.
///
/// # Errors
/// When it can't be read.
pub fn sha256(p: &Path) -> Result<String> {
    let mut f = fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_belongs_to_one_platform() {
        let all: Vec<String> = PLATFORMS
            .iter()
            .flat_map(|p| files_of(p, "1.1.0"))
            .collect();
        assert_eq!(all.len(), PARTS.len());
        assert_eq!(files_of("linux", "1.1.0"), ["Aphelion-1.1.0-linux.tar.gz"]);
        // One app for every phone.
        assert_eq!(files_of("android", "1.1.0"), ["Aphelion-1.1.0-android.apk"]);
    }

    #[test]
    fn notes_say_what_was_not_tested() {
        assert!(wrong_notes("# Aphelion 1.1.0\n\n## Not tested yet\n", "1.1.0").is_empty());
        assert_eq!(wrong_notes("# Aphelion 1.0.4\n", "1.1.0").len(), 2);
    }

    /// 1.0.4 was nearly published without #927, which its own notes described.
    #[test]
    fn a_merged_change_the_release_lacks_is_listed() {
        let merged =
            "Launcher: close once the game runs (#927)\nSea in Rust (#979)\nRevert \"x (#5)\" (#6)";
        assert_eq!(
            left_out(
                merged,
                "Desktop files (#995)\n\nThis is #927 on the 1.0.4 branch, and #6."
            ),
            ["Sea in Rust (#979)"]
        );
    }

    #[test]
    fn another_version_is_named() {
        let bad = wrong_version(
            "a.toml",
            "version = ",
            "[package]\nversion = \"1.0.4\"\n",
            "1.1.0",
        );
        assert_eq!(bad.as_deref(), Some("a.toml has \"1.0.4\""));
        assert!(wrong_version("a.toml", "version = ", "version = \"1.1.0\"", "1.1.0").is_none());
    }
}
