//! "Build the game": runs `aphelion build --progress-json --no-install` (crates/launcher) on
//! the player's own copy, shows its progress, and installs the result as `builds/vNN-u120`.
//!
//! `aphelion build` reads its game data from `APHELION_HOME/aphelion.toml` (`game_data =
//! "DIR"`), laid out as `game/PS3_GAME`, `update/{PARAM.SFO, USRDIR, EBOOT.ELF}` and
//! `libsre.prx`. The launcher keeps the game where the player put it, so it points
//! `APHELION_HOME` at `data/aphelion-build` and builds that layout there from links to the
//! game folder, `data/update` and `data/libsre.prx`; its tools and work tree stay there too.
//! libsre.prx also goes as `--libsre`, so the build reads the file the player picked.
//!
//! "Make the game file for Android" runs `aphelion build --android --game-file` the same way: it lands in
//! `data/aphelion-build/android`, and the folder opens. Its first build downloads Google's NDK,
//! build-tools and platform, which come under the Android SDK License: the launcher shows it
//! and passes `--accept-android-sdk-license` only once the player has pressed Accept
//! (remembered in `data/aphelion-build/android-sdk-license-accepted`).

use crate::app::{App, LEAVE_IT};
use crate::profile::{GAME_EXE, LAUNCHER_VERSION};
use crate::setup::{BUILD_SPACE, Setup, State, no_room};
use crate::store::Store;
use crate::util::{Progress, Unit, copy_tree, delete_tree, u8p, write_text_atomic};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

/// In a build's folder: the version of Aphelion that made it.
const BUILT_WITH: &str = "built-with.txt";

/// The game was built by an earlier Aphelion than this one: building again brings it up to
/// date. A build that doesn't say (an old release's) counts as current.
pub fn outdated(s: &Store) -> bool {
    let with = crate::util::read_text(&s.current_build().dir.join(BUILT_WITH), 64);
    let with = crate::util::trim(&with);
    !with.is_empty() && crate::store::compare_versions(with, LAUNCHER_VERSION).is_lt()
}

/// Builds made here start at this version, above every release build.
pub const FIRST_VERSION: u32 = 200;

/// Google's terms for the Android SDK, NDK and tools.
const ANDROID_LICENSE_URL: &str = "https://developer.android.com/studio/terms";

/// What a build makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The game for this computer, installed as builds/vNN-u120.
    Desktop,
    /// The Android app (an APK) to copy to a phone.
    Android,
}

/// `aphelion build`'s arguments for `target`.
fn build_args(libsre: &Path, target: Target, license_accepted: bool) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = ["build", "--progress-json", "--no-install"]
        .iter()
        .map(Into::into)
        .collect();
    args.push("--libsre".into());
    args.push(libsre.into());
    if target == Target::Android {
        // The APK is saved under the build's data home; --no-install would leave it in the
        // work tree.
        args.retain(|a| a != "--no-install");
        args.push("--android".into());
        args.push("--game-file".into());
        if license_accepted {
            args.push("--accept-android-sdk-license".into());
        }
    }
    args
}

fn license_marker(s: &Store) -> PathBuf {
    s.data()
        .join("aphelion-build")
        .join("android-sdk-license-accepted")
}

fn license_accepted(s: &Store) -> bool {
    license_marker(s).is_file()
}

/// One line of `aphelion build --progress-json`.
#[derive(Debug, PartialEq)]
pub enum Event {
    Stage {
        stage: String,
        index: u32,
        total: u32,
        title: String,
    },
    Progress {
        stage: String,
        percent: f64,
        overall: f64,
    },
    Log {
        stage: String,
        line: String,
    },
    Skipped {
        stage: String,
        reason: String,
    },
    Done {
        binary: PathBuf,
        seconds: f64,
    },
    Error {
        stage: String,
        message: String,
    },
}

pub fn parse_event(line: &str) -> Option<Event> {
    let v: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let n = |k: &str| v[k].as_f64().unwrap_or(0.0);
    let u = |k: &str| u32::try_from(v[k].as_u64().unwrap_or(0)).unwrap_or(0);
    Some(match v["event"].as_str()? {
        "stage" => Event::Stage {
            stage: s("stage"),
            index: u("index"),
            total: u("total"),
            title: s("title"),
        },
        "progress" => Event::Progress {
            stage: s("stage"),
            percent: n("percent"),
            overall: n("overall"),
        },
        "log" => Event::Log {
            stage: s("stage"),
            line: s("line"),
        },
        "skipped" => Event::Skipped {
            stage: s("stage"),
            reason: s("reason"),
        },
        "done" => Event::Done {
            binary: PathBuf::from(s("binary")),
            seconds: n("seconds"),
        },
        "error" => Event::Error {
            stage: s("stage"),
            message: s("message"),
        },
        _ => return None,
    })
}

/// What the build still needs, in the player's words; `None` when everything is there.
pub fn missing(s: &Store) -> Option<String> {
    let set = Setup::read(s);
    if set.can_build() {
        return None;
    }
    Some(match set.next().and_then(|n| set.state(n)) {
        Some(State::Wrong(why)) => why.clone(),
        _ => "Some files are still missing. Set up shows which.".into(),
    })
}

/// A build was started here and hasn't finished: the next one goes on from what is there.
pub fn part_built(s: &Store) -> bool {
    s.data()
        .join("aphelion-build")
        .join("work")
        .join("BCUS98124-1.20")
        .is_dir()
}

/// A decrypted libsre.prx (an ELF64 big-endian module; a .sprx still starts with SCE) copied
/// to data/libsre.prx.
pub fn add_libsre(s: &Store, p: &Path) -> Result<(), String> {
    if !crate::setup::is_library(p) {
        return Err(format!(
            "{} can't be read. It may still be encrypted: in RPCS3, use Utilities > Decrypt PS3 Binaries on libsre.sprx.",
            crate::util::name_of(p)
        ));
    }
    crate::util::copy_over(p, &s.libsre()).map_err(|e| format!("Copying it failed: {e}"))
}

/// The `aphelion` command: beside the launcher (a release folder holds both), inside the .app,
/// or on PATH.
fn find_aphelion() -> Option<PathBuf> {
    let name = format!("aphelion{}", crate::profile::EXE);
    let exe = crate::sys::exe_path();
    let mut dirs = vec![crate::sys::launcher_root()];
    if let Some(d) = exe.parent() {
        dirs.push(d.to_path_buf());
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter()
        .map(|d| d.join(&name))
        .find(|p| p.is_file())
}

/// A link at `at` to `target`, over whatever is there.
pub fn link(target: &Path, at: &Path) -> std::io::Result<()> {
    delete_tree(at);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, at)
    }
    #[cfg(windows)]
    {
        // Folders as junctions and files as hard links: neither needs administrator rights.
        if target.is_dir() {
            // Not cmd's mklink: it breaks on paths with & ^ or %, and flashes a console.
            // Junctions don't lead to network drives, though making one there can still succeed; a
            // symbolic link does, where Windows allows it.
            junction::create(target, at)
                .and_then(|()| std::fs::read_dir(at).map(|_| ()))
                .or_else(|e| {
                    delete_tree(at);
                    std::os::windows::fs::symlink_dir(target, at).map_err(|_| e)
                })
        } else {
            std::fs::hard_link(target, at).or_else(|_| std::fs::copy(target, at).map(|_| ()))
        }
    }
}

/// `data/aphelion-build`: aphelion.toml and the game data laid out the way `aphelion build`
/// reads it.
fn prepare_home(s: &Store) -> Result<PathBuf, String> {
    let home = s.data().join("aphelion-build");
    let gd = home.join("game-data");
    let upd = gd.join("update");
    std::fs::create_dir_all(&upd).map_err(|e| format!("Cannot create {}: {e}", u8p(&upd)))?;
    let g = s.game();
    let fail = |what: &Path, e: std::io::Error| format!("Cannot link {}: {e}", u8p(what));
    link(&g.root, &gd.join("game")).map_err(|e| fail(&g.root, e))?;
    let ud = s.update_dir();
    for (from, to) in [
        (ud.join("PARAM.SFO"), upd.join("PARAM.SFO")),
        (ud.join("USRDIR"), upd.join("USRDIR")),
        (s.update_elf(), upd.join("EBOOT.ELF")),
        (s.libsre(), gd.join("libsre.prx")),
    ] {
        if from.exists() {
            link(&from, &to).map_err(|e| fail(&from, e))?;
        }
    }
    let toml = format!("game_data = {}\n", serde_json::Value::String(u8p(&gd)));
    if !write_text_atomic(&home.join("aphelion.toml"), &toml) {
        return Err(format!("Cannot write {}", u8p(&home.join("aphelion.toml"))));
    }
    Ok(home)
}

/// The next build number: one past every installed build, at least [`FIRST_VERSION`].
fn next_version(s: &Store) -> u32 {
    s.builds()
        .iter()
        .map(|b| b.version + 1)
        .max()
        .unwrap_or(0)
        .max(FIRST_VERSION)
}

/// The bundle `aphelion build` made (the program and its lib/) as builds/vNN-u120.
fn install(s: &Store, binary: &Path, p: &Progress) -> Result<u32, String> {
    let bundle = binary.parent().ok_or("The build named no folder.")?;
    let v = next_version(s);
    let dst = s.builds_dir().join(format!("v{v}-u120"));
    let tmp = s.builds_dir().join(format!(".v{v}-u120.new"));
    delete_tree(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("Cannot create {}: {e}", u8p(&tmp)))?;
    let put = || -> Result<(), String> {
        std::fs::copy(binary, tmp.join(GAME_EXE))
            .map_err(|e| format!("Copying the game failed: {e}"))?;
        for e in std::fs::read_dir(bundle)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            let (from, name) = (e.path(), e.file_name());
            if from == binary {
                continue;
            }
            if from.is_dir() {
                copy_tree(&from, &tmp.join(&name), p)?;
            } else {
                std::fs::copy(&from, tmp.join(&name))
                    .map_err(|e| format!("Copying {} failed: {e}", u8p(&from)))?;
            }
        }
        write_text_atomic(&tmp.join("version.txt"), &format!("{v}\r\n"));
        write_text_atomic(&tmp.join(BUILT_WITH), LAUNCHER_VERSION);
        write_text_atomic(
            &tmp.join("README.txt"),
            "A Crack in Time, update 1.20: built on this computer from your own copy by aphelion build.\r\n",
        );
        Ok(())
    };
    if let Err(e) = put() {
        delete_tree(&tmp);
        return Err(e);
    }
    delete_tree(&dst);
    std::fs::rename(&tmp, &dst).map_err(|e| {
        delete_tree(&tmp);
        format!("Could not put the build in place: {e}")
    })?;
    // Older builds made here go: they are the same game, made again.
    for b in s.builds() {
        if b.update120 && b.version >= FIRST_VERSION && b.version != v {
            delete_tree(&b.dir);
        }
    }
    Ok(v)
}

/// Runs the build in a job; Ok(summary) or why it made nothing.
fn run(s: &Store, aphelion: &Path, target: Target, p: &Progress) -> Result<String, BuildError> {
    let home = prepare_home(s)?;
    p.set_unit(Unit::Permille);
    p.set(0, 1000);
    // Everything the build says, for the log button and a report.
    let _ = std::fs::create_dir_all(s.logs());
    // A damaged level is worth knowing before the build, not after it.
    p.set_line("Checking the game's files");
    s.check_levels(&s.game().root).map_err(BuildError::Failed)?;
    if p.cancelled() {
        return Err(BuildError::Stopped);
    }
    p.set_line("Starting");
    let mut log = std::fs::File::create(build_log(s)).ok();
    let mut cmd = Command::new(aphelion);
    cmd.args(build_args(&s.libsre(), target, license_accepted(s)))
        .env("APHELION_HOME", &home)
        .current_dir(&home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::sys_hidden(&mut cmd);
    // Its own process group, so Stop takes the compilers it started too.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Cannot start {}: {e}", u8p(aphelion)))?;
    let out = child
        .stdout
        .take()
        .ok_or("No output from aphelion build.")?;
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut title = String::new();
    let mut result: Option<Result<PathBuf, BuildError>> = None;
    loop {
        if p.cancelled() {
            stop_tree(&mut child);
            return Err(BuildError::Stopped);
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            // Only asking whether this launcher is still here.
            Ok(line) if line.is_empty() => {}
            Ok(line) => {
                if let Some(l) = &mut log {
                    let _ = writeln!(l, "{line}");
                }
                match parse_event(&line) {
                    Some(Event::Stage {
                        stage,
                        index,
                        total,
                        title: t,
                    }) => {
                        title = format!(
                            "Step {index} of {total}: {}",
                            plain_stage(&stage).unwrap_or(&t)
                        );
                        p.set_line(title.clone());
                        p.set_uneven(before_the_compile(&stage));
                    }
                    Some(Event::Progress { overall, .. }) => {
                        p.set((overall * 10.0).clamp(0.0, 1000.0) as u64, 1000);
                    }
                    Some(Event::Log { line, .. }) => {
                        p.set_line(format!("{title}\n{line}"));
                    }
                    Some(Event::Skipped { reason, .. }) => p.set_line(format!("{title}\n{reason}")),
                    Some(Event::Done { binary, .. }) => result = Some(Ok(binary)),
                    Some(Event::Error { stage, message }) => {
                        result = Some(Err(BuildError::Failed(plain_error(&stage, &message))));
                    }
                    None => {}
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let binary = match result {
        Some(Ok(b)) if status.success() => b,
        Some(Err(e)) => return Err(e),
        _ => {
            return Err(BuildError::Failed(format!(
                "The build ended early ({status}). Carry on goes on from what is done; if it stops again, the log says why."
            )));
        }
    };
    if target == Target::Android {
        if let Some(dir) = binary.parent() {
            crate::sys::shell_open(dir);
        }
        return Ok(format!(
            "The game file is {}. Copy it to your phone, then open Aphelion there and choose it under Set up. The Android app itself is on Aphelion's download page. The file holds the game's program, so keep it to yourself.",
            crate::util::short_path(&binary)
        ));
    }
    p.set_line("Putting the build in place");
    let v = install(s, &binary, p)?;
    Ok(format!(
        "The game is built (v{v}, update 1.20). Press Play."
    ))
}

/// Why a build made nothing.
#[derive(Debug, PartialEq, Eq)]
pub enum BuildError {
    /// The player stopped it; what was done is kept.
    Stopped,
    Failed(String),
}

impl From<String> for BuildError {
    fn from(e: String) -> Self {
        Self::Failed(e)
    }
}

impl From<&str> for BuildError {
    fn from(e: &str) -> Self {
        Self::Failed(e.into())
    }
}

pub fn build_log(s: &Store) -> PathBuf {
    s.logs().join("build.log")
}

/// The build and everything it started.
fn stop_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: signals the group `process_group(0)` made for this child, which is not yet
        // waited for, so its id can't belong to another process.
        unsafe { libc::killpg(pid, libc::SIGKILL) };
    }
    #[cfg(windows)]
    {
        let mut kill = Command::new("taskkill");
        kill.args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        crate::sys_hidden(&mut kill);
        let _ = kill.status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// The compile is most of a build and runs at its own speed, one file at a time where memory is
/// short, so the time left can only be told from the compile itself.
fn before_the_compile(stage: &str) -> bool {
    matches!(stage, "check" | "toolchain" | "lift")
}

/// `aphelion build`'s stages (crates/launcher progress.rs) in the player's words.
fn plain_stage(stage: &str) -> Option<&'static str> {
    Some(match stage {
        "check" => "Checking your files",
        "toolchain" => "Getting the tools it needs",
        "lift" => "Turning the game's code into a program for this computer",
        "compile" => "Putting it together, the longest part",
        "verify" => "Checking the result",
        "install" => "Putting the game in place",
        _ => return None,
    })
}

/// What stopped the build and what to do, without the build's own terms: those are in the log.
fn plain_error(stage: &str, message: &str) -> String {
    let m = message.to_ascii_lowercase();
    if m.contains("command line tools") {
        return "Building needs Apple's free Command Line Tools. Set up installs them.".into();
    }
    if m.contains("no space left") || m.contains("not enough space") || m.contains("os error 28") {
        return "The drive filled up. Free some space, then carry on: what was done is kept."
            .into();
    }
    if m.contains("another build") {
        return "A build is already running, maybe from a launcher that closed. Wait for it to stop, then carry on.".into();
    }
    if stage == "toolchain" && m.contains("download") {
        return "The tools couldn't be downloaded. Check the internet connection, then carry on: the download goes on from where it stopped. After this step the build doesn't need the internet.".into();
    }
    if stage == "check" {
        return format!("One of your files isn't right: {message}");
    }
    let step = plain_stage(stage).map_or_else(|| stage.to_string(), str::to_lowercase);
    format!(
        "It stopped while {step}. Try again: it goes on from what is done. If it stops at the same place, send the log with a report."
    )
}

/// The Build button.
pub fn start(a: &mut App) {
    let Some(aph) = ready(a, "Build the game") else {
        return;
    };
    if !part_built(a.s())
        && let Some(why) = no_room(&a.s().data(), BUILD_SPACE, "Building the game")
    {
        a.message("Not enough space", why);
        return;
    }
    a.added.clear();
    // About the build this one replaces.
    a.trouble = None;
    a.run_work(
        "Building the game",
        LEAVE_IT,
        move |s, p| run(s, &aph, Target::Desktop, p),
        |a, r| {
            if let Err(BuildError::Failed(e)) = r {
                build_failed(a, e);
            }
            a.go(crate::app::home);
        },
    );
}

/// What went wrong, with the log one press away.
fn build_failed(a: &mut App, why: String) {
    a.confirm("The build stopped", why, "Open the log", |a| {
        let log = build_log(a.s());
        crate::sys::shell_open(&log);
    });
    a.ov.no = "Close".into();
}

/// The button for Android's game file: Google's license first (once), then the build.
pub fn start_android(a: &mut App) {
    if ready(a, "Game file for Android").is_none() {
        return;
    }
    if license_accepted(a.s()) {
        confirm_android(a);
        return;
    }
    crate::sys::shell_open(Path::new(ANDROID_LICENSE_URL));
    android_license(a);
}

/// Google's license with its Accept button; Accept records it and goes on to the build.
pub fn android_license(a: &mut App) {
    a.confirm(
        "Android SDK License",
        format!(
            "Making the game file for Android downloads Google's Android NDK (about 1 GB, once). Google offers it only under the Android Software Development Kit License Agreement, which just opened in your browser ({ANDROID_LICENSE_URL}).\n\nPress Accept if you have read it and agree to it. Cancel builds nothing."
        ),
        "Accept",
        |a| {
            let marker = license_marker(a.s());
            if let Some(dir) = marker.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if write_text_atomic(&marker, "accepted in the launcher\r\n") {
                confirm_android(a);
            } else {
                a.message(
                    "Android SDK License",
                    format!("Cannot write {}", u8p(&marker)),
                );
            }
        },
    );
}

fn confirm_android(a: &mut App) {
    let Some(aph) = find_aphelion() else {
        return;
    };
    a.confirm(
        "Make the game file for Android?",
        "This makes one file for Aphelion on your phone (64-bit phones) from your own copy of the game. The first time it downloads Google's Android compiler. It takes from ten minutes to a few hours.",
        "Make it",
        move |a| {
            let aph = aph.clone();
            a.run_work(
                "Making the game file for Android",
                LEAVE_IT,
                move |s, p| run(s, &aph, Target::Android, p),
                |a, r| match r {
                    Ok(t) => a.message("Made for Android", t),
                    Err(BuildError::Stopped) => {}
                    Err(BuildError::Failed(e)) => build_failed(a, e),
                },
            );
        },
    );
}

/// The checks every build starts with; the aphelion command when they pass.
fn ready(a: &mut App, title: &str) -> Option<PathBuf> {
    if a.game.is_some() {
        a.message(title, "Close the game first.");
        return None;
    }
    if let Some(m) = missing(a.s()) {
        a.message(title, m);
        return None;
    }
    let aph = find_aphelion();
    if aph.is_none() {
        a.message(
            title,
            "Part of Aphelion is missing: the aphelion program that belongs beside the launcher. Download Aphelion again and keep its files together.",
        );
    }
    aph
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_libsre_and_the_license_only_once_accepted() {
        let lib = Path::new("/d/libsre.prx");
        let s = |t, ok| -> Vec<String> {
            build_args(lib, t, ok)
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            s(Target::Desktop, true),
            [
                "build",
                "--progress-json",
                "--no-install",
                "--libsre",
                "/d/libsre.prx"
            ]
        );
        assert_eq!(
            s(Target::Android, false),
            [
                "build",
                "--progress-json",
                "--libsre",
                "/d/libsre.prx",
                "--android",
                "--game-file"
            ]
        );
        assert!(s(Target::Android, true).contains(&"--accept-android-sdk-license".to_string()));
    }

    #[test]
    fn the_time_left_waits_for_the_compile() {
        assert!(
            ["check", "toolchain", "lift"]
                .into_iter()
                .all(before_the_compile)
        );
        assert!(
            !["compile", "verify", "install"]
                .into_iter()
                .any(before_the_compile)
        );
    }

    #[test]
    fn says_what_stopped_a_build_in_plain_words() {
        let offline = plain_error(
            "toolchain",
            "downloading https://example.org/cmake.tar.gz failed (io: failed to lookup address)",
        );
        assert!(offline.contains("internet") && !offline.contains("http"));
        assert!(plain_error("compile", "x: No space left on device").contains("drive filled up"));
        let other = plain_error(
            "lift",
            "lift-libsre failed (exit status: 1); its output is above",
        );
        assert!(!other.contains("lift") && other.contains("log"));
    }

    #[test]
    fn reads_every_event() {
        assert_eq!(
            parse_event(
                r#"{"event":"stage","stage":"lift","index":3,"total":6,"title":"Lifting the game's code"}"#
            ),
            Some(Event::Stage {
                stage: "lift".into(),
                index: 3,
                total: 6,
                title: "Lifting the game's code".into()
            })
        );
        assert_eq!(
            parse_event(r#"{"event":"progress","stage":"lift","percent":42.5,"overall":51.3}"#),
            Some(Event::Progress {
                stage: "lift".into(),
                percent: 42.5,
                overall: 51.3
            })
        );
        assert_eq!(
            parse_event(r#"{"event":"done","binary":"/w/bundle/acit","seconds":12.5}"#),
            Some(Event::Done {
                binary: "/w/bundle/acit".into(),
                seconds: 12.5
            })
        );
        assert!(matches!(
            parse_event(r#"{"event":"error","stage":"compile","message":"x"}"#),
            Some(Event::Error { .. })
        ));
        assert!(matches!(
            parse_event(r#"{"event":"skipped","stage":"lift","reason":"same"}"#),
            Some(Event::Skipped { .. })
        ));
        assert!(matches!(
            parse_event(r#"{"event":"log","stage":"lift","line":"a"}"#),
            Some(Event::Log { .. })
        ));
        assert_eq!(parse_event("  plain text"), None);
        assert_eq!(parse_event(r#"{"event":"other"}"#), None);
    }
}
