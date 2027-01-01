//! Everything a change can break, in one command, with a line for each check:
//!
//! ```text
//! cargo run -q -p aphelion-check -- [--base REF] [--only LIST]
//! ```
//!
//! It takes the files changed since `--base` (`origin/main`), the uncommitted ones too, finds the crates they are in
//! and every crate that uses those, and checks all of them: a change to the launcher's settings runs the engine's
//! tests as well. `--only` is a comma-separated part of:
//!
//! - `base`: the branch has all of `--base`, so what is checked is what will be merged.
//! - `fmt`; `host`, `windows`, `linux`, `android`: clippy with warnings as errors for each. `android` has only the
//!   crates its app is made of.
//! - `other`: the engine as the other games have it, without A Crack in Time's part: clippy for Windows, and tests.
//! - `test`: the crates' tests here.
//! - `lift`: clippy and tests of `games/acit/rust/acit-lift`, if it changed.
//! - `repo`: `check-repo` and `android-build -- check`. Perihelion has to be at the pin in `games/acit/tools`.
//!
//! The full output of each is in `target/check/NAME.txt`. A check whose tools are missing has failed: a platform that
//! wasn't looked at isn't a pass.

use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;
use std::{env, fs};

const ALL: [&str; 10] = [
    "base", "fmt", "host", "windows", "linux", "android", "other", "test", "lift", "repo",
];
const ENGINE: &str = "aphelion-engine";
/// What goes into the Android app.
const ON_ANDROID: [&str; 8] = [
    ENGINE,
    "aphelion-companion",
    "aphelion-game-files",
    "aphelion-get-update",
    "aphelion-profiler",
    "aphelion-savesync",
    "aphelion-settings",
    "aphelion-touch",
];
const LIFT: &str = "games/acit/rust/acit-lift";
/// Problems shown for a failed check.
const SHOWN: usize = 10;

struct Crate {
    name: String,
    /// From the workspace's folder, as git names it.
    dir: String,
    uses: Vec<String>,
}

fn output(c: &mut Command) -> Result<String, String> {
    let o = c.output().map_err(|e| e.to_string())?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).into())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).into())
    }
}

/// The workspace's crates, from `cargo metadata`.
fn crates(meta: &str) -> Result<Vec<Crate>, String> {
    let v: Value = serde_json::from_str(meta).map_err(|e| e.to_string())?;
    let root = PathBuf::from(v["workspace_root"].as_str().unwrap_or_default());
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let list = v["packages"].as_array().ok_or("no packages")?;
    let one = |p: &Value| {
        let manifest = PathBuf::from(text(&p["manifest_path"]));
        let dir = manifest.parent()?.strip_prefix(&root).ok()?;
        let uses = p["dependencies"].as_array()?.iter();
        Some(Crate {
            name: text(&p["name"]),
            dir: dir.to_string_lossy().replace('\\', "/"),
            uses: uses
                .filter(|d| d["path"].is_string())
                .map(|d| text(&d["name"]))
                .collect(),
        })
    };
    Ok(list.iter().filter_map(one).collect())
}

/// The crates `files` can break: those they are in, and all that use those.
fn affected(all: &[Crate], files: &[String]) -> Vec<String> {
    let mut hit = BTreeSet::new();
    for f in files {
        if ["Cargo.toml", "Cargo.lock"].contains(&f.as_str()) || f.starts_with(".cargo/") {
            hit.extend(all.iter().map(|c| c.name.clone()));
        } else if let Some(c) = all.iter().find(|c| {
            f.strip_prefix(c.dir.as_str())
                .is_some_and(|r| r.starts_with('/'))
        }) {
            hit.insert(c.name.clone());
        } else if f.starts_with("games/") && !f.starts_with(LIFT) && !is_text(f) {
            // The game's own files are the engine's: some are built into it.
            hit.insert(ENGINE.into());
        }
    }
    loop {
        let more: Vec<String> = (all.iter())
            .filter(|c| !hit.contains(&c.name) && c.uses.iter().any(|u| hit.contains(u)))
            .map(|c| c.name.clone())
            .collect();
        if more.is_empty() {
            return hit.into_iter().collect();
        }
        hit.extend(more);
    }
}

fn is_text(file: &str) -> bool {
    Path::new(file).extension().is_some_and(|e| e == "md")
}

fn changed(base: &str) -> Result<Vec<String>, String> {
    let since = output(Command::new("git").args(["merge-base", base, "HEAD"]))?;
    let old = output(Command::new("git").args(["diff", "--name-only", since.trim()]))?;
    let new = output(Command::new("git").args(["ls-files", "--others", "--exclude-standard"]))?;
    Ok(old.lines().chain(new.lines()).map(String::from).collect())
}

/// The Android NDK's compilers: of `ANDROID_NDK_HOME`, else of the newest installed.
fn ndk() -> Option<PathBuf> {
    let newest = || {
        let sdk = env::var_os("ANDROID_HOME").map_or_else(
            || env::home_dir().map(|h| h.join("Library/Android/sdk")),
            |p| Some(p.into()),
        )?;
        let version = |p: &PathBuf| -> Vec<u32> {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            name.split('.').filter_map(|n| n.parse().ok()).collect()
        };
        let all = fs::read_dir(sdk.join("ndk")).ok()?.flatten();
        all.map(|e| e.path()).max_by_key(version)
    };
    let home = env::var_os("ANDROID_NDK_HOME").map_or_else(newest, |p| Some(p.into()))?;
    let mut hosts = fs::read_dir(home.join("toolchains/llvm/prebuilt")).ok()?;
    Some(hosts.next()?.ok()?.path().join("bin"))
}

fn cargo(args: &[&str]) -> Command {
    let mut c = Command::new("cargo");
    c.args(args);
    c
}

fn clippy(target: Option<&str>) -> Command {
    let mut c = Command::new(if target.is_some_and(|t| !t.contains("android")) {
        "cargo-zigbuild"
    } else {
        "cargo"
    });
    c.args(["clippy", "--locked", "--message-format", "short"]);
    if let Some(t) = target {
        c.args(["--target", t]);
    }
    c
}

/// `c` for `crates`, with warnings as errors.
fn strict(mut c: Command, crates: &[String], what: &str) -> Command {
    c.args(crates.iter().flat_map(|n| ["-p", n.as_str()]))
        .args([what, "--", "-D", "warnings"]);
    c
}

const WINDOWS: &str = "x86_64-pc-windows-gnu";
const LINUX: &str = "x86_64-unknown-linux-gnu";

/// Clippy for Linux. Controllers need libudev, which only a Linux machine has; nothing is linked here, so its
/// description is enough.
fn linux(crates: &[String]) -> Result<Command, String> {
    let dir = env::current_dir()
        .map_err(|e| e.to_string())?
        .join("target/check/pkgconfig");
    let text = "Name: libudev\nDescription: for clippy\nVersion: 255\nLibs: -ludev\n";
    fs::create_dir_all(&dir)
        .and_then(|()| fs::write(dir.join("libudev.pc"), text))
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut c = clippy(Some(LINUX));
    c.env("PKG_CONFIG_ALLOW_CROSS_x86_64_unknown_linux_gnu", "1")
        .env("PKG_CONFIG_LIBDIR_x86_64_unknown_linux_gnu", dir);
    Ok(strict(c, crates, "--all-targets"))
}

/// The commands of a check, or why it can't be made. None: nothing in it changed.
fn commands(
    name: &str,
    crates: &[String],
    a: &Args,
    lifter_changed: bool,
) -> Result<Vec<Command>, String> {
    let engine = [ENGINE.to_owned()];
    let has_engine = crates.contains(&engine[0]);
    let any = !crates.is_empty();
    let lifter = |args: &[&str]| {
        let mut c = cargo(args);
        c.current_dir(LIFT);
        c
    };
    let on = |t| strict(clippy(t), crates, "--all-targets");
    Ok(match name {
        "base" => {
            let mut c = Command::new("git");
            c.args(["merge-base", "--is-ancestor", &a.base, "HEAD"]);
            vec![c]
        }
        "fmt" => vec![cargo(&["fmt", "--all", "--check"])],
        "host" if any => vec![on(None)],
        "windows" if any => vec![on(Some(WINDOWS))],
        "linux" if any => vec![linux(crates)?],
        "android" => {
            let there: Vec<_> = (crates.iter())
                .filter(|c| ON_ANDROID.contains(&c.as_str()))
                .cloned()
                .collect();
            if there.is_empty() {
                return Ok(Vec::new());
            }
            let bin = ndk().ok_or("no Android NDK (ANDROID_NDK_HOME)")?;
            let mut c = clippy(Some("aarch64-linux-android"));
            for (tool, file) in [
                ("CC", "aarch64-linux-android30-clang"),
                ("CXX", "aarch64-linux-android30-clang++"),
                ("AR", "llvm-ar"),
            ] {
                c.env(format!("{tool}_aarch64_linux_android"), bin.join(file));
            }
            vec![strict(c, &there, "--lib")]
        }
        "other" if has_engine => {
            let mut lint = clippy(Some(WINDOWS));
            lint.arg("--no-default-features");
            vec![
                strict(lint, &engine, "--lib"),
                cargo(&[
                    "test",
                    "--locked",
                    "-q",
                    "-p",
                    ENGINE,
                    "--lib",
                    "--no-default-features",
                ]),
            ]
        }
        "test" if any => {
            let mut c = cargo(&["test", "--locked", "-q"]);
            c.args(crates.iter().flat_map(|n| ["-p", n.as_str()]));
            vec![c]
        }
        "lift" if lifter_changed => vec![
            lifter(&["fmt", "--check"]),
            lifter(&[
                "clippy",
                "--locked",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ]),
            lifter(&["test", "--locked", "-q"]),
        ],
        "repo" => [&["check-repo"][..], &["android-build", "--", "check"]]
            .map(|bin| {
                let mut c = cargo(&["run", "--locked", "-q", "--manifest-path"]);
                c.args(["rust/acit-lift/Cargo.toml", "--bin"]).args(bin);
                c.current_dir("games/acit");
                c
            })
            .into(),
        _ => Vec::new(),
    })
}

/// Runs them until one fails: whether all passed, and all they printed.
fn run(list: Vec<Command>) -> (bool, String) {
    let mut text = String::new();
    for mut c in list {
        match c.output() {
            Ok(o) => {
                text += &String::from_utf8_lossy(&[o.stdout, o.stderr].concat());
                if !o.status.success() {
                    return (false, text);
                }
            }
            Err(e) => {
                let program = c.get_program().display().to_string();
                text.extend(["error: ", &program, " didn't start: ", &e.to_string(), "\n"]);
                return (false, text);
            }
        }
    }
    (true, text)
}

/// The problems in a check's output, each once, in order.
fn problems(text: &str) -> Vec<&str> {
    let mut seen = BTreeSet::new();
    // Clippy's warnings are errors here; cargo's own (an unused dependency) fail nothing.
    let signs = ["error:", "error[", "panicked at", "FAILED"];
    let bad = |l: &&str| signs.iter().any(|s| l.contains(s)) || l.starts_with("Diff in ");
    let sum = |l: &&str| !l.contains("could not compile") && !l.contains("generated");
    let lines = text.lines().map(str::trim).filter(bad).filter(sum);
    lines.filter(|l| seen.insert(*l)).collect()
}

/// Tests that ran and passed, from cargo's sums.
fn passed(text: &str) -> usize {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("test result: ok. "))
        .filter_map(|l| l.split(' ').next()?.parse::<usize>().ok())
        .sum()
}

struct Args {
    base: String,
    only: Vec<String>,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        base: "origin/main".into(),
        only: ALL.map(String::from).to_vec(),
    };
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--base" => out.base = value()?,
            "--only" => out.only = value()?.split(',').map(String::from).collect(),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    if let Some(bad) = out.only.iter().find(|n| !ALL.contains(&n.as_str())) {
        return Err(format!("--only: no check {bad:?}, only {}", ALL.join(",")));
    }
    Ok(out)
}

fn check() -> Result<bool, String> {
    let a = parse(env::args().skip(1))?;
    let top = output(Command::new("git").args(["rev-parse", "--show-toplevel"]))?;
    env::set_current_dir(top.trim()).map_err(|e| e.to_string())?;
    let files = changed(&a.base)?;
    let all = crates(&output(&mut cargo(&[
        "metadata",
        "--no-deps",
        "--format-version",
        "1",
    ]))?)?;
    let crates = affected(&all, &files);
    let lifter_changed = files.iter().any(|f| f.starts_with(LIFT) && !is_text(f));
    println!("{} files changed; {}", files.len(), crates.join(" "));
    let logs = Path::new("target/check");
    fs::create_dir_all(logs).map_err(|e| format!("{}: {e}", logs.display()))?;
    let mut good = true;
    for name in ALL.iter().filter(|n| a.only.iter().any(|o| o == *n)) {
        let t = Instant::now();
        let (ok, text) = match commands(name, &crates, &a, lifter_changed) {
            Ok(list) if list.is_empty() => {
                println!("{name:<8}-");
                continue;
            }
            Ok(list) => run(list),
            Err(why) => (false, format!("error: not checked: {why}")),
        };
        let log = logs.join(format!("{name}.txt"));
        fs::write(&log, &text).map_err(|e| format!("{}: {e}", log.display()))?;
        let tests = match passed(&text) {
            0 => String::new(),
            n => format!(", {n} tests"),
        };
        let word = if ok { "ok" } else { "FAILED" };
        println!(
            "{name:<8}{word} ({:.0} s{tests})",
            t.elapsed().as_secs_f64()
        );
        if ok {
            continue;
        }
        good = false;
        if *name == "base" {
            println!(
                "  the branch hasn't all of {}: merge or rebase first",
                a.base
            );
            continue;
        }
        let list = problems(&text);
        for l in list.iter().take(SHOWN) {
            println!("  {}", l.chars().take(200).collect::<String>());
        }
        if list.is_empty() || list.len() > SHOWN {
            println!("  {} problems, all in {}", list.len(), log.display());
        }
    }
    Ok(good)
}

fn main() -> ExitCode {
    match check() {
        Ok(good) => ExitCode::from(u8::from(!good)),
        Err(why) => {
            eprintln!("check: {why}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn krate(name: &str, dir: &str, uses: &[&str]) -> Crate {
        Crate {
            name: name.into(),
            dir: dir.into(),
            uses: uses.iter().map(|u| (*u).into()).collect(),
        }
    }

    /// The upscaler setting (#1046) was the settings crate's and the launcher's, and broke a test of the engine's.
    #[test]
    fn a_change_reaches_whatever_uses_it_and_nothing_else() {
        let all = [
            krate("settings", "crates/settings", &[]),
            krate("mid", "crates/mid", &["settings"]),
            krate(ENGINE, "crates/engine", &["mid"]),
            krate("alone", "crates/settings-too", &[]),
        ];
        let of = |f: &str| affected(&all, &[f.into()]);
        assert_eq!(
            of("crates/settings/src/table.rs"),
            [ENGINE, "mid", "settings"]
        );
        assert_eq!(of("crates/settings-too/src/lib.rs"), ["alone"]);
        assert_eq!(of("Cargo.lock").len(), 4);
        assert_eq!(of("games/acit/hooks.txt"), [ENGINE]);
        let none: [String; 0] = [];
        for f in [
            "games/acit/rust/acit-lift/src/lib.rs",
            "games/acit/README.md",
            "README.md",
        ] {
            assert_eq!(of(f), none, "{f}");
        }
    }

    #[test]
    fn crates_are_named_from_the_workspace_as_git_names_files() {
        let root = env::temp_dir().join("w");
        let manifest = root.join("crates").join("a").join("Cargo.toml");
        let meta = serde_json::json!({
            "workspace_root": root,
            "packages": [{"name": "a", "manifest_path": manifest, "dependencies":
                [{"name": "b", "path": "/w/crates/b"}, {"name": "serde", "path": null}]}],
        });
        let got = crates(&meta.to_string()).unwrap();
        assert_eq!(
            (got[0].dir.as_str(), &got[0].uses),
            ("crates/a", &vec!["b".into()])
        );
    }

    #[test]
    fn a_misspelt_check_is_refused_rather_than_skipped() {
        let args = |l: &str| parse(l.split_whitespace().map(String::from));
        assert!(args("--only fmt,widnows").is_err() && args("--base").is_err());
        assert_eq!(args("--only fmt,test").unwrap().only, ["fmt", "test"]);
    }

    #[test]
    fn a_failed_test_is_shown_and_passes_are_counted() {
        let text = "test result: ok. 487 passed; 0 failed\n\ntest result: ok. 4 passed; 0 failed\n\
                    Compiling thiserror v2.0.21\nwarning: unused dependency `libc`\n\
                    thread 'a' panicked at crates/a.rs:1:2:\ntest result: FAILED. 0 passed\n";
        assert_eq!(passed(text), 491);
        assert_eq!(problems(text).len(), 2);
    }
}
