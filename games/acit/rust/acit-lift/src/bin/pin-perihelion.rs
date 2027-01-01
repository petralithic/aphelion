//! pin-perihelion: moves Aphelion's Perihelion pin in one step.
//!
//! `pin-perihelion REV [--root DIR] [--accept-lock-changes]`, run from anywhere in the Aphelion
//! checkout (or with `--root` at it), sets every place that pins Perihelion to REV: `games/acit/perihelion.rev`,
//! every `perihelion-*` rev in every tracked `Cargo.toml` (`perihelion-runtime` in
//! `crates/engine/Cargo.toml` and `crates/lifted-replay/Cargo.toml`, `perihelion-mesh` and any
//! other crate pinned the same way) and their entries in `Cargo.lock`. It fails if any Perihelion
//! pin is left on another commit afterwards, since Cargo would then build two Perihelion copies
//! (duplicate `#[no_mangle]` symbols, state split between them). A short REV is resolved to the
//! full commit with `gh api`. Merge conflicts in the pinning files (a pin branch merging a main whose pin moved)
//! are settled by keeping the first side and then setting REV, but only where the sides differ
//! in nothing but the pin line; any other conflict stops it. A conflicted `Cargo.lock` is taken
//! from the same side (Git's "ours": in a merge the branch, in a rebase the commit being
//! rebased onto). In the locks (the root one and the own lock of any manifest outside the
//! workspace, acit-lift) only the revision is replaced. Where the new Perihelion needs other
//! packages, Cargo writes them, and the tool names each change and stops so that they can be
//! read first; `--accept-lock-changes` names them and goes on. The settled files are staged, so
//! the merge or rebase can go on. Last it runs `android-build check`, which compares them all.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

type Result<T> = std::result::Result<T, String>;

const CARGO_FILES: &[&str] = &[
    "crates/engine/Cargo.toml",
    "crates/lifted-replay/Cargo.toml",
];
const REV_FILE: &str = "games/acit/perihelion.rev";
const CRATE_LINE: &str =
    "perihelion-runtime = { git = \"https://github.com/petralithic/perihelion\", rev = \"";
/// What follows a Perihelion crate's name on its pin line: every `perihelion-*` crate pinned
/// this way moves with perihelion-runtime.
const PIN: &str = " = { git = \"https://github.com/petralithic/perihelion\", rev = \"";

/// A Perihelion pin line split before its commit: (`name = { ... rev = "`, the rest).
fn pin_split(line: &str) -> Option<(&str, &str)> {
    let at = line.find(PIN)? + PIN.len();
    line.starts_with("perihelion-").then(|| line.split_at(at))
}

fn run(dir: &Path, cmd: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(cmd)
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("{cmd}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{cmd} {}: {}{}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A `Cargo.lock` with every Perihelion source set to `sha`, and nothing else changed.
fn lock_at(text: &str, sha: &str) -> String {
    regex::Regex::new(r"(petralithic/perihelion\?rev=)[0-9a-f]+#[0-9a-f]{40}")
        .expect("lock pattern")
        .replace_all(text, format!("${{1}}{sha}#{sha}"))
        .into_owned()
}

/// Moves the root lock (or `manifest`'s own) to `sha` and lets Cargo check it, which keeps every
/// locked version that still fits. `cargo update -p` is no way to do this: it picks the
/// dependencies of the packages it is given anew, and once moved five `windows-sys` 0.61.2
/// entries down to 0.52.0, which broke the Windows link. When the new Perihelion needs a newer
/// version of a dependency the lock holds for another package too (sha2 0.11.1 → 0.11.3 at
/// Perihelion 731e8962), Cargo names it as "previously selected" and can't resolve; only then
/// is that one package updated. Returns what changed beyond the revision.
fn update_lock(root: &Path, manifest: Option<&str>, sha: &str) -> Result<Vec<String>> {
    let lock = manifest.map_or("Cargo.lock".into(), |m| {
        m.replace("Cargo.toml", "Cargo.lock")
    });
    let path = root.join(&lock);
    let read = || std::fs::read_to_string(&path).map_err(|e| format!("{lock}: {e}"));
    let want = lock_at(&read()?, sha);
    std::fs::write(&path, &want).map_err(|e| format!("{lock}: {e}"))?;
    let cargo = |args: &[&str]| {
        let mut args = args.to_vec();
        if let Some(m) = manifest {
            args.extend(["--manifest-path", m]);
        }
        run(root, "cargo", &args)
    };
    let mut names: Vec<String> = Vec::new();
    while let Err(e) = cargo(&["metadata", "-q", "--format-version", "1"]) {
        match held_back(&e) {
            Some(n) if !names.contains(&n) && names.len() < 8 => {
                cargo(&["update", "-q", "-p", &n])?;
                names.push(n);
            }
            _ => return Err(e),
        }
    }
    Ok(lock_changes(&want, &read()?)
        .into_iter()
        .map(|c| format!("{lock}: {c}"))
        .collect())
}

/// A lock's packages: `name version (source)` and the lines of each one's entry.
fn packages(lock: &str) -> BTreeMap<String, BTreeSet<&str>> {
    let mut all = BTreeMap::new();
    for entry in lock.split("[[package]]").skip(1) {
        let lines: BTreeSet<&str> = entry
            .lines()
            .map(|l| l.trim().trim_end_matches(','))
            .filter(|l| !l.is_empty())
            .collect();
        let field = |key: &str| {
            let mut of = lines.iter().filter_map(|l| l.strip_prefix(key));
            of.next().map_or("", |v| v.trim_matches('"'))
        };
        let (name, version) = (field("name = "), field("version = "));
        let id = match field("source = ") {
            "" => format!("{name} {version}"),
            source => format!("{name} {version} ({source})"),
        };
        all.insert(id, lines);
    }
    all
}

/// What differs between two locks, a line for each package.
fn lock_changes(old: &str, new: &str) -> Vec<String> {
    let (old, new) = (packages(old), packages(new));
    let mut out = Vec::new();
    for (id, was) in &old {
        match new.get(id) {
            None => out.push(format!("removed {id}")),
            Some(now) if now != was => {
                let list = |a: &BTreeSet<&str>, b: &BTreeSet<&str>| {
                    a.difference(b).copied().collect::<Vec<_>>().join(", ")
                };
                out.push(format!(
                    "{id}: was [{}], now [{}]",
                    list(was, now),
                    list(now, was)
                ));
            }
            Some(_) => {}
        }
    }
    let added = new.keys().filter(|id| !old.contains_key(*id));
    out.extend(added.map(|id| format!("added {id}")));
    out
}

/// The package Cargo's resolver error says it had locked: "previously selected package `NAME v1.2.3`".
fn held_back(err: &str) -> Option<String> {
    let rest = err.split("previously selected package `").nth(1)?;
    Some(rest.split([' ', '`']).next()?.to_string())
}

/// The full 40-hex commit for `rev`.
fn resolve(root: &Path, rev: &str) -> Result<String> {
    if rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(rev.to_ascii_lowercase());
    }
    let sha = run(
        root,
        "gh",
        &[
            "api",
            &format!("repos/petralithic/perihelion/commits/{rev}"),
            "-q",
            ".sha",
        ],
    )?;
    if sha.len() == 40 {
        Ok(sha)
    } else {
        Err(format!("{rev}: not a Perihelion commit ({sha})"))
    }
}

/// `text` with every conflict block replaced by its first side. A block whose sides differ in
/// more than the pin line is an error: keeping one side would drop the other's change. A
/// diff3 base section (`|||||||`) is left out.
fn keep_ours(text: &str) -> Result<String> {
    #[derive(PartialEq)]
    enum At {
        Out,
        Ours,
        Base,
        Theirs,
    }
    let rest = |side: &[&str]| -> Vec<String> {
        side.iter()
            .filter(|l| pin_split(l).is_none())
            .map(|l| (*l).to_string())
            .collect()
    };
    let mut out = String::with_capacity(text.len());
    let (mut at, mut ours, mut theirs) = (At::Out, Vec::new(), Vec::new());
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end();
        if at == At::Out && line.starts_with("<<<<<<< ") {
            at = At::Ours;
        } else if at == At::Ours && line.starts_with("||||||| ") {
            at = At::Base;
        } else if (at == At::Ours || at == At::Base) && bare == "=======" {
            at = At::Theirs;
        } else if at == At::Theirs && line.starts_with(">>>>>>> ") {
            if rest(&ours) != rest(&theirs) {
                return Err("a conflict there changes more than the pin; settle it by hand".into());
            }
            out.extend(ours.drain(..));
            theirs.clear();
            at = At::Out;
        } else {
            match at {
                At::Out => out.push_str(line),
                At::Ours => ours.push(line),
                At::Base => {}
                At::Theirs => theirs.push(line),
            }
        }
    }
    if at == At::Out {
        Ok(out)
    } else {
        Err("an unfinished conflict block".into())
    }
}

/// `text` with every Perihelion pin line set to `sha`, the number of `perihelion-runtime` lines
/// and of all pin lines.
fn set_pins(text: &str, sha: &str) -> (String, usize, usize) {
    let mut n = 0;
    let mut all = 0;
    let out: String = text
        .split_inclusive('\n')
        .map(|line| {
            if let Some((head, rest)) = pin_split(line) {
                if head == CRATE_LINE {
                    n += 1;
                }
                all += 1;
                let tail = rest.find('"').map_or("", |i| &rest[i..]);
                format!("{head}{sha}{tail}")
            } else {
                line.to_string()
            }
        })
        .collect();
    (out, n, all)
}

/// Lines of a manifest or `Cargo.lock` that pin Perihelion to a commit other than `sha`.
fn stray_pins(text: &str, sha: &str) -> Vec<String> {
    let re = regex::Regex::new(r#"(?:rev = "|\?rev=|#)([0-9a-f]{40})"#).expect("pin pattern");
    text.lines()
        .filter(|l| l.contains("petralithic/perihelion"))
        .filter(|l| re.captures_iter(l).any(|c| &c[1] != sha))
        .map(|l| l.trim().to_string())
        .collect()
}

fn set_cargo(text: &str, sha: &str) -> Result<String> {
    let (out, n, _) = set_pins(text, sha);
    if n == 1 {
        Ok(out)
    } else {
        Err(format!("expected one perihelion-runtime line, found {n}"))
    }
}

/// Distinct lines of `text`, in order; git lists an unmerged path's stages next to each other.
fn unique_lines(text: &str) -> Vec<&str> {
    let mut v: Vec<&str> = text.lines().collect();
    v.dedup();
    v
}

/// Manifest `f` (text `t`) moved to `sha`, and whether its conflict was settled here. Only an
/// unmerged manifest that pins Perihelion is settled; another unmerged manifest's conflict is
/// left for the merge, unless it is one of `CARGO_FILES`, which must pin, so that is an error.
fn settle(f: &str, t: &str, unmerged: bool, sha: &str) -> Result<(String, bool)> {
    let pins = t.lines().any(|l| pin_split(l).is_some());
    let cargo = CARGO_FILES.contains(&f);
    if unmerged && !pins && cargo {
        return Err("conflicted, and no Perihelion pin found to settle; settle it by hand".into());
    }
    let ours = if unmerged && pins {
        keep_ours(t)?
    } else {
        t.to_string()
    };
    let set = if cargo {
        set_cargo(&ours, sha)?
    } else {
        set_pins(&ours, sha).0
    };
    Ok((set, unmerged && pins))
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("pin-perihelion: {e}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut rev = None;
    let mut root = None;
    let mut accept = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--root" => root = args.next().map(PathBuf::from),
            "--accept-lock-changes" => accept = true,
            "-h" | "--help" => {
                println!("usage: pin-perihelion REV [--root DIR] [--accept-lock-changes]");
                return Ok(());
            }
            _ if rev.is_none() => rev = Some(a),
            _ => return Err(format!("unexpected argument {a}")),
        }
    }
    let rev = rev.ok_or("usage: pin-perihelion REV [--root DIR]")?;
    let root = match root {
        Some(r) => r,
        None => PathBuf::from(run(
            Path::new("."),
            "git",
            &["rev-parse", "--show-toplevel"],
        )?),
    };
    let sha = resolve(&root, &rev)?;
    let unmerged = run(&root, "git", &["diff", "--name-only", "--diff-filter=U"])?;
    let unmerged: Vec<&str> = unmerged.lines().collect();
    let tracked_locks = run(&root, "git", &["ls-files", "*Cargo.lock"])?;
    // A conflicted lock (the root one or a manifest's own) is taken from Git's "ours".
    for lock in unique_lines(&tracked_locks) {
        if unmerged.contains(&lock) {
            run(&root, "git", &["checkout", "--ours", lock])?;
        }
    }
    // Plain `ls-files` (`--deduplicate` needs git 2.31) lists an unmerged path once per stage.
    let tracked = run(&root, "git", &["ls-files", "*Cargo.toml"])?;
    let manifests = unique_lines(&tracked);
    // The manifests with a lock of their own.
    let mut own_locks: Vec<String> = Vec::new();
    // The manifests settled here: the only ones staged below.
    let mut kept: Vec<&str> = Vec::new();
    for f in &manifests {
        let p = root.join(f);
        let t = std::fs::read_to_string(&p).map_err(|e| format!("{f}: {e}"))?;
        let (set, settled) =
            settle(f, &t, unmerged.contains(f), &sha).map_err(|e| format!("{f}: {e}"))?;
        if settled {
            kept.push(f);
        }
        if f.ends_with("/Cargo.toml") && set_pins(&set, &sha).2 > 0 {
            let lock = f.replace("Cargo.toml", "Cargo.lock");
            if tracked_locks.lines().any(|l| l == lock) {
                own_locks.push((*f).to_string());
            }
        }
        if set != t {
            std::fs::write(&p, set).map_err(|e| format!("{f}: {e}"))?;
        }
    }
    std::fs::write(root.join(REV_FILE), format!("{sha}\n"))
        .map_err(|e| format!("{REV_FILE}: {e}"))?;
    let mut moved = update_lock(&root, None, &sha)?;
    // A manifest outside the workspace with its own lock (acit-lift) pins Perihelion too.
    let mut locks = vec!["Cargo.lock".to_string()];
    for manifest in &own_locks {
        moved.extend(update_lock(&root, Some(manifest), &sha)?);
        locks.push(manifest.replace("Cargo.toml", "Cargo.lock"));
    }
    // Every Perihelion pin, in every manifest and lock, must now name `sha`.
    let mut stray = Vec::new();
    for f in manifests
        .iter()
        .copied()
        .chain(locks.iter().map(String::as_str))
    {
        let t = std::fs::read_to_string(root.join(f)).map_err(|e| format!("{f}: {e}"))?;
        stray.extend(
            stray_pins(&t, &sha)
                .into_iter()
                .map(|l| format!("{f}: {l}")),
        );
    }
    if !stray.is_empty() {
        return Err(format!(
            "Perihelion pins left off {sha}:\n{}",
            stray.join("\n")
        ));
    }
    if !moved.is_empty() {
        let moved = moved.join("\n");
        if !accept {
            return Err(format!(
                "Perihelion {sha} is set, but Cargo changed more in the locks than its revision:\n\
                 {moved}\nNothing is staged and `android-build check` has not run. If the new \
                 Perihelion needs every change, add --accept-lock-changes; if not, restore the locks."
            ));
        }
        println!("changed in the locks beyond Perihelion's revision:\n{moved}");
    }
    // Stage what was conflicted and settled here, so `git merge --continue` or
    // `git rebase --continue` takes it. A manifest whose conflict was left alone stays unstaged.
    let settled: Vec<&str> = kept
        .into_iter()
        .chain(
            std::iter::once(REV_FILE)
                .chain(locks.iter().map(String::as_str))
                .filter(|f| unmerged.contains(f)),
        )
        .collect();
    if !settled.is_empty() {
        let mut args = vec!["add", "--"];
        args.extend(&settled);
        run(&root, "git", &args)?;
    }
    let acit = root.join("games/acit");
    let check = run(
        &acit,
        "cargo",
        &[
            "run",
            "-q",
            "--release",
            "--manifest-path",
            "rust/acit-lift/Cargo.toml",
            "--bin",
            "android-build",
            "--",
            "check",
        ],
    )?;
    println!("pinned Perihelion {sha}\n{check}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settles_a_pin_conflict() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let c = "c".repeat(40);
        let t = format!(
            "[dependencies]\n<<<<<<< HEAD\n{CRATE_LINE}{a}\" }}\n=======\n{CRATE_LINE}{b}\" }}\n>>>>>>> origin/main\nx = 1\n"
        );
        let out = set_cargo(&keep_ours(&t).unwrap(), &c).unwrap();
        assert_eq!(
            out,
            format!("[dependencies]\n{CRATE_LINE}{c}\" }}\nx = 1\n")
        );
    }

    #[test]
    fn keeps_diff3_base_out() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let t = format!(
            "<<<<<<< HEAD\n{CRATE_LINE}{a}\" }}\n||||||| base\n{CRATE_LINE}{b}\" }}\n=======\n{CRATE_LINE}{b}\" }}\n>>>>>>> main\n"
        );
        assert_eq!(keep_ours(&t).unwrap(), format!("{CRATE_LINE}{a}\" }}\n"));
    }

    /// Another Perihelion crate's pin line in the block is a pin too, not a change to keep.
    #[test]
    fn every_perihelion_pin_line_is_a_pin() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let mesh = format!("perihelion-mesh{PIN}");
        let t = format!(
            "<<<<<<< HEAD\n{CRATE_LINE}{a}\" }}\n{mesh}{a}\" }}\n=======\n{CRATE_LINE}{b}\" }}\n{mesh}{b}\" }}\n>>>>>>> main\n"
        );
        assert_eq!(
            keep_ours(&t).unwrap(),
            format!("{CRATE_LINE}{a}\" }}\n{mesh}{a}\" }}\n")
        );
        let c = "c".repeat(40);
        assert_eq!(
            set_cargo(&keep_ours(&t).unwrap(), &c).unwrap(),
            format!("{CRATE_LINE}{c}\" }}\n{mesh}{c}\" }}\n")
        );
    }

    /// A manifest without perihelion-runtime still has its Perihelion pins moved.
    #[test]
    fn moves_pins_in_any_manifest() {
        let (a, c) = ("a".repeat(40), "c".repeat(40));
        let mesh = format!("perihelion-mesh{PIN}");
        let (out, n, all) = set_pins(&format!("[dependencies]\n{mesh}{a}\" }}\n"), &c);
        assert_eq!(out, format!("[dependencies]\n{mesh}{c}\" }}\n"));
        assert_eq!((n, all), (0, 1));
    }

    /// A pin left on another commit, in a manifest or the lock, is reported; matching ones aren't.
    #[test]
    fn finds_pins_left_behind() {
        let (a, c) = ("a".repeat(40), "c".repeat(40));
        let toml = format!("{CRATE_LINE}{c}\" }}\nperihelion-mesh{PIN}{a}\" }}\nx = 1\n");
        assert_eq!(
            stray_pins(&toml, &c),
            vec![format!("perihelion-mesh{PIN}{a}\" }}")]
        );
        let lock = |r: &str| {
            format!(
                "source = \"git+https://github.com/petralithic/perihelion?rev={r}#{r}\"\n"
            )
        };
        assert!(stray_pins(&(lock(&c) + &lock(&c)), &c).is_empty());
        assert_eq!(stray_pins(&(lock(&c) + &lock(&a)), &c).len(), 1);
    }

    #[test]
    fn lists_each_unmerged_path_once() {
        assert_eq!(unique_lines("a\nb\nb\nb\nc"), vec!["a", "b", "c"]);
    }

    /// The locked package Cargo's resolver names is the one added to the update.
    #[test]
    fn reads_the_held_back_package() {
        let err = "error: failed to select a version for `sha2`.\n  previously selected package \
                   `sha2 v0.11.1`\n    ... which satisfies dependency `sha2 = \"^0.11.1\"`";
        assert_eq!(held_back(err).as_deref(), Some("sha2"));
        assert_eq!(held_back("error: no matching package"), None);
    }

    /// Only Perihelion's revision moves in a lock, line endings included, and what Cargo moves
    /// beyond it is named: here the `windows-sys` step down that `cargo update -p` once made.
    #[test]
    fn names_what_else_moved_in_a_lock() {
        let (a, c) = ("a".repeat(40), "c".repeat(40));
        let lock = |r: &str, sys: &str| {
            format!(
                "version = 4\r\n\r\n[[package]]\r\nname = \"perihelion-mesh\"\r\nversion = \"0.1.0\"\r\n\
                 source = \"git+https://github.com/petralithic/perihelion?rev={r}#{r}\"\r\n\r\n\
                 [[package]]\r\nname = \"rustix\"\r\nversion = \"1.1.2\"\r\ndependencies = [\r\n \"libc\",\r\n \
                 \"windows-sys {sys}\",\r\n]\r\n"
            )
        };
        let want = lock_at(&lock(&a, "0.61.2"), &c);
        assert_eq!(want, lock(&c, "0.61.2"));
        assert!(lock_changes(&want, &want.replace("\r\n", "\n")).is_empty());
        assert_eq!(
            lock_changes(&want, &lock(&c, "0.52.0")),
            ["rustix 1.1.2: was [\"windows-sys 0.61.2\"], now [\"windows-sys 0.52.0\"]"]
        );
        let more = format!("{want}\r\n[[package]]\r\nname = \"sha2\"\r\nversion = \"0.11.3\"\r\n");
        assert_eq!(lock_changes(&want, &more), ["added sha2 0.11.3"]);
        assert_eq!(lock_changes(&more, &want), ["removed sha2 0.11.3"]);
    }

    /// A conflicted engine manifest with no recognisable pin is refused, not passed through.
    #[test]
    fn refuses_a_cargo_conflict_without_a_pin() {
        let c = "c".repeat(40);
        let t = "<<<<<<< HEAD\ncc = \"1\"\n=======\ncc = \"2\"\n>>>>>>> main\n";
        assert!(settle(CARGO_FILES[0], t, true, &c).is_err());
        let (out, settled) = settle("x/Cargo.toml", t, true, &c).unwrap();
        assert_eq!((out.as_str(), settled), (t, false));
    }

    #[test]
    fn refuses_a_conflict_beyond_the_pin() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let t = format!(
            "<<<<<<< HEAD\n{CRATE_LINE}{a}\" }}\ncc = \"1\"\n=======\n{CRATE_LINE}{b}\" }}\ncc = \"2\"\n>>>>>>> main\n"
        );
        assert!(keep_ours(&t).is_err());
    }
}
