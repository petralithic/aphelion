//! check-repo: repository rules a build checks before it starts (acit-lift's pipeline)
//! and an agent runs before committing: no game data is tracked. Executables, firmware
//! modules, keys, disc images and packages, the game's audio and video, and nothing over
//! 10 MB. Those can't be redistributed, and once pushed they stay in the history. And every
//! Perihelion revision in the repository's Cargo.toml and Cargo.lock files is perihelion.rev:
//! a crate added beside a pin bump merges without a conflict and then breaks every `--locked`
//! build (twice on 2026-12-21). No file has a conflict marker left in it. Every runtime name
//! the game's Rust and C ask each other for is defined on Android, Linux and Windows
//! (acit_lift::symbols), which a compile without a link doesn't show; tools/perihelion must be
//! at the pinned commit for that. And no file is
//! in C, C++, Objective-C, Java, Python or shell, but for the few in `FOREIGN_KEPT`.
//!
//! (It also checked the ps3recomp patch's line endings until the runtime moved to
//! Perihelion, tools/perihelion/ps3recomp, where runtime changes are ordinary commits.)
//!
//! Usage: check-repo [--root APH]. Exit 0 when it passes, 1 with the problems listed.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_FILE: u64 = 10 * 1024 * 1024;
/// Game and firmware formats that must never be committed.
const FORBIDDEN_EXT: &[&str] = &[
    "elf", "self", "sprx", "prx", "pkg", "rap", "edat", "sdat", "iso", "dkey", "ird", "psarc",
    "pup", "sfo", "at3", "bik", "vag",
];
/// Files of ours that look like game data by name.
const ALLOWED: &[&str] = &["game/menu_keycaps.actions.bin"];

fn tracked_problems(root: &Path) -> Result<Vec<String>, String> {
    // A source download without .git (or no git installed) has nothing tracked to check.
    let out = match Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root)
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => {
            eprintln!("check-repo: not a Git checkout, tracked files not checked");
            return Ok(Vec::new());
        }
    };
    let mut problems = Vec::new();
    for name in out.stdout.split(|&b| b == 0).filter(|n| !n.is_empty()) {
        let name = String::from_utf8_lossy(name).into_owned();
        if ALLOWED.contains(&name.as_str()) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let base = lower.rsplit('/').next().unwrap_or(&lower);
        let ext = base.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
        if FORBIDDEN_EXT.contains(&ext) || base == "eboot.bin" {
            problems.push(format!("{name}: game data can't be committed"));
            continue;
        }
        if let Ok(m) = std::fs::metadata(root.join(&name))
            && m.len() > MAX_FILE
        {
            problems.push(format!(
                "{name}: {} MB, over the 10 MB limit for tracked files",
                m.len() / (1024 * 1024)
            ));
        }
    }
    Ok(problems)
}

/// The Perihelion commits on one line of a Cargo.toml (`rev = "..."`) or Cargo.lock
/// (`?rev=...#...`) that are not `pin`.
fn other_revs<'a>(line: &'a str, pin: &str) -> Vec<&'a str> {
    if !line.contains("petralithic/perihelion") {
        return Vec::new();
    }
    line.split(|c: char| !c.is_ascii_hexdigit())
        .filter(|w| w.len() == 40 && *w != pin)
        .collect()
}

/// Merge conflict markers left at the start of a line in any tracked file.
fn conflict_problems(root: &Path) -> Vec<String> {
    let out = Command::new("git")
        .args(["grep", "-nIE", "--full-name", "^(<{7}|>{7}) ", "--", ":/"])
        .current_dir(root)
        .output();
    let Ok(out) = out else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| {
            let place = l.splitn(3, ':').take(2).collect::<Vec<_>>().join(":");
            format!("{place}: a merge conflict marker")
        })
        .collect()
}

/// Perihelion revisions other than perihelion.rev in any tracked Cargo.toml or Cargo.lock.
fn pin_problems(root: &Path) -> Result<Vec<String>, String> {
    let pin = acit_lift::host::runtime_pin(root)?;
    let out = Command::new("git")
        .args([
            "grep",
            "-n",
            "--full-name",
            "petralithic/perihelion",
            "--",
        ])
        .args([":/*Cargo.toml", ":/*Cargo.lock"])
        .current_dir(root)
        .output();
    // No Git, or a download without .git: nothing to check, as for the tracked files.
    let Ok(out) = out else {
        return Ok(Vec::new());
    };
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !other_revs(l, &pin).is_empty())
        .map(|l| {
            let place = l.splitn(3, ':').take(2).collect::<Vec<_>>().join(":");
            format!("{place}: not Perihelion {pin} (perihelion.rev); run pin-perihelion")
        })
        .collect())
}

/// Our own code is Rust. Kotlin (Android), Swift (Apple) and shaders are written in their own
/// languages; C and its relatives, Java, Python and shell are not used.
const FOREIGN_EXT: &[&str] = &[
    "c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx", "inl", "m", "mm", "java", "py", "pyw", "sh",
    "bash", "zsh", "fish", "ps1", "bat", "cmd",
];
/// The files in those languages that stay, and why. Don't add one without the owner's word.
const FOREIGN_KEPT: &[&str] = &[
    // Swift reads the C functions it calls from a header.
    "games/acit/ios/shell/aphelion_ios.h",
    // Gradle's own launchers, as Gradle writes them.
    "games/acit/android/gradlew",
    "games/acit/android/gradlew.bat",
    // Git runs its hooks as scripts.
    ".githooks/pre-commit",
    ".githooks/pre-push",
    ".githooks/post-checkout",
    ".githooks/post-merge",
    // CMake on Windows takes a compiler as one program; each of these is one call of zig.
    "games/acit/windows/toolchain/zig-ar.cmd",
    "games/acit/windows/toolchain/zig-c++.cmd",
    "games/acit/windows/toolchain/zig-cc.cmd",
    "games/acit/windows/toolchain/zig-ranlib.cmd",
    "games/acit/windows/toolchain/zig-rc.cmd",
];

/// Whether a file is in one of [`FOREIGN_EXT`]'s languages, by its name or a script's `#!` line
/// (Rust's `#![...]` is none).
fn foreign(name: &str, start: &[u8]) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name);
    let ext = base
        .rsplit_once('.')
        .map_or(String::new(), |(_, e)| e.to_ascii_lowercase());
    FOREIGN_EXT.contains(&ext.as_str()) || (start.starts_with(b"#!") && start.get(2) != Some(&b'['))
}

/// Tracked files, anywhere in the repository, that are not in a language we use.
fn language_problems(root: &Path) -> Vec<String> {
    let git = |args: &[&str]| {
        let out = Command::new("git").args(args).current_dir(root).output();
        out.ok().filter(|o| o.status.success()).map(|o| o.stdout)
    };
    // No Git, or a download without .git: nothing to check, as for the game data.
    let (Some(top), Some(files)) = (
        git(&["rev-parse", "--show-toplevel"]),
        git(&["ls-files", "-z", "--full-name", ":/"]),
    ) else {
        return Vec::new();
    };
    let top = PathBuf::from(String::from_utf8_lossy(&top).trim_end());
    files
        .split(|&b| b == 0)
        .filter(|n| !n.is_empty())
        .map(String::from_utf8_lossy)
        .filter(|n| !FOREIGN_KEPT.contains(&n.as_ref()))
        .filter(|n| {
            let mut start = [0; 3];
            let read = std::fs::File::open(top.join(n.as_ref()))
                .and_then(|mut f| f.read(&mut start))
                .unwrap_or(0);
            foreign(n, &start[..read])
        })
        .map(|n| format!("{n}: our code is Rust (Kotlin for Android, Swift for Apple)"))
        .collect()
}

/// The checkout in tools/perihelion when it isn't the pinned commit: the names below would be
/// checked against another runtime. A copy without Git (a player's kit) is what it came with.
fn copy_problem(perihelion: &Path, pin: &str) -> Option<String> {
    if !perihelion.join(".git").exists() {
        return None;
    }
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(perihelion)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let head = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (head != pin).then(|| {
        format!(
            "tools/perihelion is at {head}, not {pin} (perihelion.rev): check that commit out first"
        )
    })
}

fn run() -> Result<Vec<String>, String> {
    let mut root = PathBuf::from(".");
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--root" => root = PathBuf::from(args.next().ok_or("--root needs a directory")?),
            "-h" | "--help" => return Err("usage: check-repo [--root APH]".into()),
            _ => return Err(format!("check-repo: unknown argument {a}")),
        }
    }
    let mut problems = tracked_problems(&root)?;
    problems.extend(pin_problems(&root)?);
    problems.extend(conflict_problems(&root));
    let perihelion = root.join("tools/perihelion");
    if perihelion.join("ps3recomp").is_dir() {
        // Another runtime's names, or files that moved, would only hide this.
        match copy_problem(&perihelion, &acit_lift::host::runtime_pin(&root)?) {
            Some(p) => problems.push(p),
            None => problems.extend(acit_lift::symbols::game_problems(&root, &perihelion)?),
        }
    }
    problems.extend(language_problems(&root));
    Ok(problems)
}

fn main() {
    match run() {
        Ok(p) if p.is_empty() => {}
        Ok(p) => {
            for line in &p {
                eprintln!("check-repo: {line}");
            }
            eprintln!(
                "check-repo: {} problem(s). Game data must leave the index (git rm --cached) and the history.",
                p.len()
            );
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "f619fd69a7d7c4a464ebe5475c3761e4d4830e4f";
    const PIN: &str = "90b3d47d1f0657a03e37576a14253eb7d53a2118";

    #[test]
    fn our_code_is_rust() {
        for bad in [
            "crates/a/stub.c",
            "x/Y.JAVA",
            "tools/a.py",
            "a.cmd",
            "b.hpp",
            "c.mm",
        ] {
            assert!(foreign(bad, b""), "{bad}");
        }
        assert!(foreign("tools/run", b"#!/"));
        for ok in [
            "src/lib.rs",
            "Acit.kt",
            "main.swift",
            "bloom.hlsl",
            "a.cmake",
            "c",
        ] {
            assert!(!foreign(ok, b"//!"), "{ok}");
        }
        assert!(!foreign("src/main.rs", b"#!["));
    }

    #[test]
    fn an_old_runtime_copy_is_a_problem() {
        let d = std::env::temp_dir().join(format!("check-repo-copy-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(copy_problem(&d, PIN), None, "a kit has no Git");
        let git = |args: &[&str]| {
            let id = [
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "core.hooksPath=/dev/null",
            ];
            let o = Command::new("git")
                .args(id)
                .args(args)
                .current_dir(&d)
                .output()
                .unwrap();
            assert!(o.status.success(), "{o:?}");
            String::from_utf8(o.stdout).unwrap().trim().to_string()
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "a"]);
        let head = git(&["rev-parse", "HEAD"]);
        assert_eq!(copy_problem(&d, &head), None);
        assert!(copy_problem(&d, PIN).is_some_and(|p| p.contains(&head)));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_perihelion_line_must_name_the_pin() {
        let toml = |r| {
            format!(
                "m = {{ git = \"https://github.com/petralithic/perihelion\", rev = \"{r}\" }}"
            )
        };
        let lock = |r| {
            format!(
                "source = \"git+https://github.com/petralithic/perihelion?rev={r}#{r}\""
            )
        };
        assert!(other_revs(&toml(PIN), PIN).is_empty() && other_revs(&lock(PIN), PIN).is_empty());
        assert_eq!(other_revs(&toml(OLD), PIN), [OLD]);
        assert_eq!(other_revs(&lock(OLD), PIN), [OLD, OLD]);
        assert!(other_revs(&format!("x = {{ rev = \"{OLD}\" }}"), PIN).is_empty());
    }
}
