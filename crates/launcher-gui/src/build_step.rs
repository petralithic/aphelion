//! "Build the game": runs `aphelion build --progress-json --no-install` (crates/launcher) on
//! the player's own copy, shows its progress, and installs the result as `builds/vNN-u120`.
//! Another game is `aphelion build --game ID --program EBOOT.elf`, and its builds are `vNN` in
//! its own folder; which games there are is the build kit's to say ([`makes`]).
//!
//! `aphelion build` reads its game data from `APHELION_HOME/aphelion.toml` (`game_data =
//! "DIR"`), laid out as `game/PS3_GAME`, `update/{PARAM.SFO, USRDIR, EBOOT.ELF}` and
//! `libsre.prx`. The launcher keeps the game where the player put it, so it points
//! `APHELION_HOME` at `data/aphelion-build` and builds that layout there from links to the
//! game folder, `data/update` and `data/libsre.prx`; its tools and work tree stay there too.
//! Every game is built there, so the compiler is downloaded once.
//! libsre.prx also goes as `--libsre`, so the build reads the file the player picked.

use crate::app::{App, LEAVE_IT};
use crate::profile::{GameProfile, LAUNCHER_VERSION};
use crate::setup::{BUILD_SPACE, Setup, State, no_room};
use crate::store::{BuildInfo, Store};
use crate::util::{Progress, Unit, copy_tree, delete_tree, u8p, write_text_atomic};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

/// In a build's folder: the version of Aphelion that made it.
const BUILT_WITH: &str = "built-with.txt";

/// Which local build Play starts, if it is one: its commit and day.
pub fn local(b: &BuildInfo) -> Option<String> {
    let what = crate::util::read_text(&b.dir.join(crate::local_build::MARK), 64);
    Some(crate::util::trim(&what).to_owned()).filter(|w| !w.is_empty())
}

/// Asks, then takes the local builds out again, so Play starts the one before.
pub fn go_back(a: &mut App) {
    let Some(v) = crate::local_build::before(&a.s().root) else {
        a.message(
            "There is no version before",
            "This build is the only one here. Build the game first; then you can go back to that one.",
        );
        return;
    };
    a.confirm(
        "Go back to the version before?",
        format!("Play then starts build v{v} again. Your saves and settings stay as they are now."),
        "Go back",
        |a| {
            a.run_task(
                "Going back to the version before",
                |s, _| back_before(s),
                |a, r| {
                    let ok = r.is_ok();
                    a.done_or_error("The version before", r);
                    if ok {
                        a.go(crate::app::home);
                    }
                },
            );
        },
    );
}

/// `entry` is the one in the list of mods for a local build that is still in `builds/`.
pub fn stands_for_local(s: &Store, entry: &Path) -> bool {
    let build = |b: &BuildInfo| local(b).is_some();
    entry == s.root.join(crate::local_build::MOD) && s.builds().iter().any(build)
}

fn back_before(s: &mut Store) -> Result<String, String> {
    // Held meanwhile, so no shortcut starts the game.
    let hold = crate::playing::take(&s.playing_lock()).map_err(|e| e.to_string())?;
    if hold.is_none() {
        return Err("Close the game first.".into());
    }
    let said = crate::local_build::back(&s.root)?;
    let entry = crate::local_build::MOD.trim_start_matches("mods/");
    s.set_mod_enabled(entry, false);
    Ok(said)
}

/// The game was built by an earlier Aphelion than this one: building again brings it up to
/// date. A build that doesn't say (an old release's) counts as current.
pub fn outdated(s: &Store) -> bool {
    let with = crate::util::read_text(&s.current_build().dir.join(BUILT_WITH), 64);
    let with = crate::util::trim(&with);
    !with.is_empty() && crate::store::compare_versions(with, LAUNCHER_VERSION).is_lt()
}

/// What the build kit says it can make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kit {
    /// The games' ids.
    Makes(Vec<String>),
    /// There is no `aphelion`, or it found no whole kit.
    Broken,
}

static KIT: OnceLock<Kit> = OnceLock::new();
/// The answer came and no screen shows it yet.
static KIT_NEWS: AtomicBool = AtomicBool::new(false);

/// Asks the build kit which games it makes, beside the window. Only for a launcher that offers
/// more than A Crack in Time, which every kit makes.
pub fn ask_kit() {
    std::thread::spawn(|| {
        let kit = find_aphelion().map_or(Kit::Broken, |a| list_games(&a));
        if KIT.set(kit).is_ok() {
            KIT_NEWS.store(true, Ordering::Release);
        }
    });
}

/// True once, when the kit has answered: the screen on show may say something else now.
pub fn kit_news() -> bool {
    KIT_NEWS.swap(false, Ordering::AcqRel)
}

/// `aphelion build --list-games --json`.
fn list_games(aphelion: &Path) -> Kit {
    let mut cmd = Command::new(aphelion);
    cmd.args(["build", "--list-games", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    crate::sys_hidden(&mut cmd);
    match cmd.output() {
        Ok(out) if out.status.success() => parse_games(&out.stdout),
        _ => Kit::Broken,
    }
}

fn parse_games(json: &[u8]) -> Kit {
    serde_json::from_slice::<serde_json::Value>(json)
        .ok()
        .and_then(|v| {
            let ids = v["games"].as_array()?.iter();
            Some(ids.filter_map(|g| Some(g.as_str()?.to_owned())).collect())
        })
        .map_or(Kit::Broken, Kit::Makes)
}

#[cfg(not(test))]
fn kit() -> Option<Kit> {
    KIT.get().cloned()
}

#[cfg(test)]
fn kit() -> Option<Kit> {
    tests::KIT.with_borrow(Clone::clone)
}

/// `aphelion build` can make `game`.
pub fn makes(game: &GameProfile) -> bool {
    game.is_acit()
        || matches!(kit(), Some(Kit::Makes(ids)) if ids.iter().any(|id| id == game.game.id))
}

/// Why it can't.
pub fn cannot_make(game: &GameProfile) -> String {
    match kit() {
        None => format!("Checking whether this Aphelion can build {}.", game.name),
        Some(Kit::Makes(_)) => format!("This version of Aphelion can't build {} yet.", game.name),
        Some(Kit::Broken) => PART_MISSING.into(),
    }
}

const PART_MISSING: &str = "Part of Aphelion is missing: what it builds games with. Download Aphelion again and keep its files together.";

/// Builds made here start at this version, above every release build.
pub const FIRST_VERSION: u32 = 200;

/// `aphelion build`'s arguments.
fn build_args(s: &Store) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = ["build", "--progress-json", "--no-install"]
        .iter()
        .map(Into::into)
        .collect();
    if s.prof.is_acit() {
        args.extend(["--libsre".into(), s.libsre().into()]);
    } else {
        args.extend(["--game".into(), s.prof.game.id.into()]);
        args.extend(["--program".into(), s.disc_elf().into()]);
    }
    args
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
        /// What it is, in a word that stays (crates/launcher `build::Code`).
        code: String,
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
            code: s("code"),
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
    build_home(s).join("work").join(s.prof.work_name()).is_dir()
}

/// Where `aphelion build` keeps its tools and work: one for every game, in the launcher's data.
fn build_home(s: &Store) -> PathBuf {
    s.launcher_dir().join("data").join("aphelion-build")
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

/// `data/aphelion-build`: aphelion.toml and A Crack in Time's game data laid out the way
/// `aphelion build` reads it. Another game's program is an argument, and nothing of A Crack in
/// Time's is touched for it.
fn prepare_home(s: &Store) -> Result<PathBuf, String> {
    let home = build_home(s);
    let gd = home.join("game-data");
    let upd = gd.join("update");
    std::fs::create_dir_all(&upd).map_err(|e| format!("Cannot create {}: {e}", u8p(&upd)))?;
    if s.prof.is_acit() {
        link_game_data(s, &gd, &upd)?;
    }
    let toml = format!("game_data = {}\n", serde_json::Value::String(u8p(&gd)));
    if !write_text_atomic(&home.join("aphelion.toml"), &toml) {
        return Err(format!("Cannot write {}", u8p(&home.join("aphelion.toml"))));
    }
    Ok(home)
}

fn link_game_data(s: &Store, gd: &Path, upd: &Path) -> Result<(), String> {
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
    Ok(())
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

/// The bundle `aphelion build` made (the program and its lib/) as builds/vNN-u120, or builds/vNN
/// for a game without an update.
fn install(s: &Store, binary: &Path, p: &Progress) -> Result<u32, String> {
    let bundle = binary.parent().ok_or("The build named no folder.")?;
    let v = next_version(s);
    let updated = s.supports_update120();
    let name = format!("v{v}{}", if updated { "-u120" } else { "" });
    let dst = s.builds_dir().join(&name);
    let tmp = s.builds_dir().join(format!(".{name}.new"));
    delete_tree(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("Cannot create {}: {e}", u8p(&tmp)))?;
    let put = || -> Result<(), String> {
        std::fs::copy(binary, tmp.join(s.prof.discs[0].exe))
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
            &format!(
                "{}, {}: built on this computer from your own copy by aphelion build.\r\n",
                s.prof.name,
                version_words(s.prof)
            ),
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
    // Older builds made here go: they are the same game, made again. A local one isn't.
    for b in s.builds() {
        if local(&b).is_none()
            && b.update120 == updated
            && b.version >= FIRST_VERSION
            && b.version != v
        {
            delete_tree(&b.dir);
        }
    }
    Ok(v)
}

/// "update 1.20", or "version 1.00" where the disc's own is played.
fn version_words(p: &GameProfile) -> String {
    let what = p.game.update.map_or("version", |_| "update");
    format!("{what} {}", p.version())
}

/// Runs the build in a job; Ok(summary) or why it made nothing.
fn run(s: &Store, aphelion: &Path, p: &Progress) -> Result<String, BuildError> {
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
    cmd.args(build_args(s))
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
                    Some(Event::Error {
                        stage,
                        code,
                        message,
                    }) => {
                        let why = plain_error(&stage, &code, &message);
                        result = Some(Err(BuildError::Failed(why)));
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
    p.set_line("Putting the build in place");
    let v = install(s, &binary, p)?;
    Ok(format!(
        "The game is built (v{v}, {}). Press Play.",
        version_words(s.prof)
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
fn plain_error(stage: &str, code: &str, message: &str) -> String {
    let known = match code {
        "apple-tools" => "Building needs Apple's free Command Line Tools. Set up installs them.",
        "disk-full" => {
            "The drive filled up. Free some space, then carry on: what was done is kept."
        }
        "busy" => {
            "A build is already running, maybe from a launcher that closed. Wait for it to stop, then carry on."
        }
        "download" => {
            "The tools couldn't be downloaded. Check the internet connection, then carry on: the download goes on from where it stopped. After this step the build doesn't need the internet."
        }
        "processor" => {
            "This computer's processor is too old for this version of Aphelion: it has no AVX2. A newer Aphelion may have what it needs."
        }
        "no-game" => "This version of Aphelion can't build this game. A newer one may.",
        "kit" => PART_MISSING,
        "program" => {
            "The game's program, EBOOT.elf, isn't the one of this game's disc any more. Add it again in Set up."
        }
        // "failed", and any a newer build has: the stage says where.
        _ => "",
    };
    if !known.is_empty() {
        return known.into();
    }
    if stage == "verify" {
        return "The game was built, but it didn't start here. Update your graphics driver, then build again: that is quick now. If it stops at the same place, send the log with a report.".into();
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
    let Some(aph) = ready(a) else {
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
        move |s, p| run(s, &aph, p),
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

/// The checks every build starts with; the aphelion command when they pass.
fn ready(a: &mut App) -> Option<PathBuf> {
    let title = "Build the game";
    if a.playing() {
        a.message(title, "Close the game first.");
        return None;
    }
    if !makes(a.s().prof) {
        a.message(title, crate::setup::cannot_build(a.s().prof));
        return None;
    }
    if let Some(m) = missing(a.s()) {
        a.message(title, m);
        return None;
    }
    let aph = find_aphelion();
    if aph.is_none() {
        a.message(title, PART_MISSING);
    }
    aph
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::carry_over::{empty_archive, everything};
    use crate::profile::{ACIT, ALL, ELF_120, GameProfile, NEXUS, NEXUS_ELF, QFB, TOD};
    use crate::setup::tests::disc_of;
    use crate::store::tests::sfo as sfo_file;
    use aphelion_files::level_check;
    use std::cell::RefCell;
    use std::ffi::OsString;

    thread_local! {
        /// What the kit said, in this test.
        pub static KIT: RefCell<Option<Kit>> = const { RefCell::new(None) };
    }

    pub fn kit_makes(ids: &[&str]) {
        let ids = ids.iter().map(ToString::to_string).collect();
        KIT.set(Some(Kit::Makes(ids)));
    }

    fn tmp(name: &str) -> PathBuf {
        let t = std::env::temp_dir().join(format!("aph-build-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        t
    }

    #[test]
    fn names_the_game_and_its_files() {
        let t = tmp("args");
        let first = ["build", "--progress-json", "--no-install"].map(OsString::from);
        let s = Store::new(t.clone(), &ACIT);
        let args = build_args(&s);
        assert_eq!(args[..3], first);
        assert_eq!(args[3..], ["--libsre".into(), OsString::from(s.libsre())]);
        let s = Store::new(t.join("nexus"), &NEXUS);
        let args = build_args(&s);
        assert_eq!(args[..3], first);
        assert_eq!(
            args[3..],
            [
                "--game".into(),
                "nexus".into(),
                "--program".into(),
                OsString::from(s.disc_elf())
            ]
        );
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn the_kit_says_which_games_it_makes() {
        assert!(makes(&ACIT) && !makes(&NEXUS));
        assert!(cannot_make(&NEXUS).starts_with("Checking"));
        assert_eq!(
            parse_games(br#"{"games":["acit","nexus"]}"#),
            Kit::Makes(vec!["acit".into(), "nexus".into()])
        );
        assert_eq!(parse_games(b"usage: aphelion build"), Kit::Broken);
        kit_makes(&["acit", "nexus"]);
        assert!(makes(&NEXUS) && !makes(&TOD));
        assert!(cannot_make(&TOD).contains("can't build Tools of Destruction yet"));
        KIT.set(Some(Kit::Broken));
        assert!(makes(&ACIT) && !makes(&NEXUS));
        assert_eq!(cannot_make(&NEXUS), PART_MISSING);
    }

    /// Makes every file and folder under `root` read-only; returns what they were.
    fn lock(root: &Path) -> Vec<(PathBuf, std::fs::Permissions)> {
        everything(root)
            .into_keys()
            .map(|n| root.join(n))
            .chain([root.to_path_buf()])
            .map(|p| {
                let was = std::fs::metadata(&p).unwrap().permissions();
                let mut now = was.clone();
                now.set_readonly(true);
                std::fs::set_permissions(&p, now).unwrap();
                (p, was)
            })
            .collect()
    }

    /// A disc's folder whose levels pass the check.
    fn whole_disc(at: &Path, prof: &GameProfile) {
        disc_of(at, prof.game.title_id(), prof);
        for l in prof.game.levels {
            let archive = level_check::level_file(at, l.name);
            std::fs::write(&archive, empty_archive()).unwrap();
            // As on the disc: our list has the name without spaces.
            if let Some(name) = aphelion_files::short_names::spaced(l.name) {
                let folder = archive.parent().unwrap();
                std::fs::rename(folder, folder.with_file_name(name)).unwrap();
            }
        }
    }

    /// A build to play, and A Crack in Time's update.
    fn put_build(s: &Store) {
        let name = if s.prof.is_acit() {
            let sfo = [("APP_VER", "01.20"), ("TITLE_ID", s.prof.game.title_id())];
            std::fs::create_dir_all(s.update_dir().join("USRDIR")).unwrap();
            std::fs::write(s.update_dir().join("PARAM.SFO"), sfo_file(&sfo)).unwrap();
            std::fs::write(s.update_elf(), ELF_120).unwrap();
            "v200-u120"
        } else {
            "v200"
        };
        let build = s.builds_dir().join(name);
        std::fs::create_dir_all(&build).unwrap();
        std::fs::write(build.join(s.prof.discs[0].exe), b"program").unwrap();
    }

    /// Saves made before the cache disk had a folder of its own are the ones the game is given,
    /// for a game in the player's folder and for one in the launcher's.
    #[test]
    fn saves_from_before_are_still_the_games() {
        for (prof, in_place) in ALL.iter().flat_map(|p| [(*p, true), (*p, false)]) {
            let t = tmp(&format!("saves-{}-{in_place}", prof.game.id));
            let root = t.join("Aphelion").join(prof.folder);
            let disc = if in_place {
                t.join("dump")
            } else {
                root.join("game")
            };
            whole_disc(&disc, prof);
            std::fs::write(disc.join("PS3_GAME/USRDIR/EBOOT.elf"), NEXUS_ELF).unwrap();
            // Spelled out: where every version so far has them.
            let saves = root.join("data/dev_hdd0/home/00000001/savedata");
            for id in prof.save_ids {
                crate::save_sync::tests::save(&saves, &format!("{id}_SAVE_1"), "from before");
            }
            let before = everything(&saves);

            let mut s = Store::new(root.clone(), prof);
            if in_place {
                s.use_game_in_place(&disc).unwrap();
            }
            put_build(&s);
            assert_eq!(s.save_slots().len(), prof.save_ids.len(), "{}", prof.name);
            let c = s.command(false, false).unwrap();
            let set = |k: &str| {
                let v = c.get_envs().find(|(n, _)| *n == k).and_then(|(_, v)| v);
                v.filter(|v| !v.is_empty()).map(PathBuf::from)
            };
            // The runtime's order (libs/system/savedata/store.rs); it never asks for /dev_hdd1.
            let home = set("PS3_HDD0_HOME_ROOT")
                .unwrap_or_else(|| set("PS3_HDD0_ROOT").unwrap().join("home"));
            assert_eq!(home.join("00000001/savedata"), saves);
            assert_eq!(everything(&saves), before, "{}", prof.name);
            // The cache disk is another folder; A Crack in Time's own copy keeps it inside.
            let hdd1 = (in_place || !prof.is_acit()).then(|| root.join("data/dev_hdd1"));
            assert_eq!(set("PS3_HDD1_ROOT"), hdd1);
            std::fs::remove_dir_all(&t).unwrap();
        }
    }

    /// A copy whose file names were shortened is read through links with the right ones.
    #[test]
    fn a_copy_with_shortened_names_is_played_with_the_right_ones() {
        for prof in [&TOD, &QFB] {
            let t = tmp(&format!("short-names-{}", prof.game.id));
            let dump = t.join("dump");
            whole_disc(&dump, prof);
            let text = "PS3_GAME/USRDIR/DISC_ONLY/LEGAL_SEQUENCE";
            std::fs::create_dir_all(dump.join(text)).unwrap();
            let mut s = Store::new(t.join("Aphelion").join(prof.folder), prof);
            s.use_game_in_place(&dump).unwrap();
            assert_eq!(s.game().root, dump, "nothing to put right");

            std::fs::write(dump.join(text).join("FRONTEND_US.TPH"), b"font").unwrap();
            let before = everything(&dump);
            // Twice: added again, it is made anew.
            for _ in 0..2 {
                s.use_game_in_place(&dump).unwrap();
                let root = s.game().root;
                assert_eq!(root, s.data().join("disc"));
                assert!(root.join(text).join("FRONTEND.US.TPH").is_file());
                assert!(s.in_place(&root), "a level there is the player's file");
            }
            assert_eq!(
                Path::new(&s.settings.get("GAME")),
                Path::new(prof.folder).join("data/disc")
            );
            assert_eq!(everything(&dump), before);
            std::fs::remove_dir_all(&t).unwrap();
        }
    }

    /// The player's folder may be read-only, or their only copy: from adding it to Play, every
    /// game only reads it.
    #[test]
    fn the_players_folder_is_only_read() {
        for prof in ALL {
            let t = tmp(&format!("read-only-{}", prof.game.id));
            let dump = t.join("dump");
            let usrdir = dump.join("PS3_GAME/USRDIR");
            whole_disc(&dump, prof);
            std::fs::write(usrdir.join("EBOOT.BIN"), NEXUS_ELF).unwrap();
            // The cache an earlier version's game made there.
            let old = dump.join("cache").join(prof.game.title_id());
            std::fs::create_dir_all(&old).unwrap();
            std::fs::write(old.join("cache.idx"), b"old").unwrap();
            let were = lock(&dump);
            let before = everything(&dump);

            let mut s = Store::new(t.join("Aphelion").join(prof.folder), prof);
            s.use_game_in_place(&dump).unwrap();
            assert_eq!(s.disc_program_file(), usrdir.join("EBOOT.BIN"));
            // Read-only as it is there, and twice: the copy can be replaced.
            for _ in 0..2 {
                s.add_elf(&usrdir.join("EBOOT.BIN")).unwrap();
            }
            assert_eq!(s.disc_elf(), s.data().join("EBOOT.elf"));
            let home = prepare_home(&s).unwrap();
            if !prof.is_acit() {
                assert_eq!(build_args(&s).last(), Some(&s.own_elf().into()));
            }
            s.check_levels(&s.game().root).unwrap();
            assert!(s.level_record().is_file());

            put_build(&s);
            let c = s.command(false, false).unwrap();
            let program = if prof.is_acit() {
                s.update_elf()
            } else {
                s.own_elf()
            };
            assert_eq!(c.get_args().collect::<Vec<_>>(), [program]);
            let set = |k: &str| c.get_envs().find(|(n, _)| *n == k).and_then(|(_, v)| v);
            assert_eq!(set("PS3_VFS_ROOT"), Some(dump.as_os_str()));
            let hdd1 = s.data().join("dev_hdd1");
            assert_eq!(set("PS3_HDD1_ROOT"), Some(hdd1.as_os_str()));
            assert!(hdd1.is_dir());

            // The build's folder has a link to it, which goes alone.
            assert!(crate::util::delete_tree(&home));
            assert!(everything(&dump) == before, "{}'s changed", prof.name);
            for (p, was) in were {
                std::fs::set_permissions(p, was).unwrap();
            }

            // One that came with the game is used where it is, unless ours is the right one.
            if prof == &NEXUS {
                std::fs::write(usrdir.join("EBOOT.elf"), NEXUS_ELF).unwrap();
                assert_eq!(s.disc_elf(), s.own_elf());
                std::fs::write(s.own_elf(), b"\x7fELF another").unwrap();
                assert_eq!(s.disc_elf(), usrdir.join("EBOOT.elf"));
                std::fs::remove_file(s.own_elf()).unwrap();
                assert!(s.disc_program_ok() && s.game().ok);
                assert_eq!(build_args(&s).last(), Some(&s.disc_elf().into()));
            }
            std::fs::remove_dir_all(&t).unwrap();
        }
    }

    /// Another game's build shares the tools, and leaves A Crack in Time's files and builds alone.
    #[test]
    fn another_game_is_built_and_put_in_its_own_folder() {
        let t = tmp("nexus");
        let acit = Store::new(t.clone(), &ACIT);
        write(
            acit.builds_dir().join("v200-u120").join(ACIT.discs[0].exe),
            b"acit",
        );
        write(acit.libsre(), b"library");
        std::fs::create_dir_all(acit.game().root).unwrap();
        prepare_home(&acit).unwrap();
        let mut s = Store::new(t.join("nexus"), &NEXUS);
        s.create();
        write(s.own_elf(), NEXUS_ELF);
        let home = prepare_home(&s).unwrap();
        assert_eq!(home, t.join("data/aphelion-build"));
        assert!(home.join("aphelion.toml").is_file());
        assert!(home.join("game-data/libsre.prx").is_file());

        assert!(!part_built(&s));
        let bundle = home.join("work/BCUS99245-1.00/bundle");
        let program = bundle.join(NEXUS.discs[0].exe);
        write(program.clone(), b"program");
        write(bundle.join("lib/a library"), b"lib");
        assert!(part_built(&s) && !part_built(&acit));
        let p = Progress::default();
        assert_eq!(install(&s, &program, &p), Ok(200));
        assert_eq!(install(&s, &program, &p), Ok(201));
        let builds = s.builds();
        assert_eq!(builds.len(), 1, "the older one went");
        let b = s.current_build();
        assert_eq!((b.version, b.update120), (201, false));
        assert_eq!(b.dir, s.builds_dir().join("v201"));
        assert!(b.dir.join("lib/a library").is_file());
        assert!(
            b.notes_first_line
                .starts_with("Into the Nexus, version 1.00")
        );
        assert_eq!(acit.current_build().version, 200);

        // One of our own stays, and says what it is.
        assert_eq!(local(&b), None);
        write(
            b.dir.join(crate::local_build::MARK),
            b"0123456 of 2026-12-29\r\n",
        );
        assert_eq!(local(&b).as_deref(), Some("0123456 of 2026-12-29"));
        assert_eq!(install(&s, &program, &p), Ok(202));
        assert_eq!(install(&s, &program, &p), Ok(203));
        let left: Vec<_> = s.builds().iter().map(|b| b.version).collect();
        assert_eq!(left, [203, 201]);
        std::fs::remove_dir_all(&t).unwrap();
    }

    fn write(p: PathBuf, d: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, d).unwrap();
    }

    /// "Go back to the version before": not while the game runs, and saves stay.
    #[test]
    fn the_way_back_from_a_local_build() {
        use crate::local_build::{BEFORE, KEPT, MARK, MOD};
        let t = std::env::temp_dir().join(format!("aphelion-way-back-{}", std::process::id()));
        let mut s = Store::new(t.clone(), &ACIT);
        s.create();
        let exe = ACIT.discs[0].exe;
        write(s.builds_dir().join("v200-u120").join(exe), b"theirs");
        write(s.data().join("cache/shaders"), b"later");
        let save = s.saves().join("BCUS98124_SAVE_0/GAME.SAV");
        write(save.clone(), b"later");
        let entry = t.join(MOD);
        write(entry.join("mod.json"), b"{\"name\": \"Local build\"}");
        std::fs::create_dir_all(entry.join("files")).unwrap();
        assert!(!stands_for_local(&s, &entry), "no build: it can just go");

        let ours = s.builds_dir().join("v201-u120");
        write(ours.join(exe), b"ours");
        write(ours.join(MARK), b"0123456 of 2026-12-29\r\n");
        write(t.join(KEPT).join(BEFORE), b"backup-1");
        write(t.join(KEPT).join("backup-1/data/cache/shaders"), b"before");
        assert!(stands_for_local(&s, &entry));
        assert!(!stands_for_local(&s, &t.join("mods/another")));
        s.set_mod_enabled("local-build", true);

        let game = crate::playing::take(&s.playing_lock()).unwrap();
        assert_eq!(back_before(&mut s), Err("Close the game first.".into()));
        assert_eq!(s.current_build().version, 201);
        drop(game);
        let said = back_before(&mut s).unwrap();
        assert!(said.contains("Play starts build v200 again"), "{said}");
        assert_eq!(s.current_build().version, 200);
        assert!(!ours.exists() && !entry.exists() && s.enabled_mods().is_empty());
        assert_eq!(
            std::fs::read(s.data().join("cache/shaders")).unwrap(),
            b"before"
        );
        assert_eq!(std::fs::read(save).unwrap(), b"later");
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// Every way `aphelion build --game` ends early (crates/launcher/src/build), as it says it.
    #[test]
    fn says_what_stopped_another_game() {
        for (stage, code, says) in [
            ("check", "program", "Add it again"),
            ("check", "no-game", "can't build this game"),
            ("check", "kit", "Part of Aphelion is missing"),
            ("check", "busy", "already running"),
            ("check", "processor", "has no AVX2"),
            ("toolchain", "download", "internet"),
            ("toolchain", "apple-tools", "Command Line Tools"),
            ("compile", "disk-full", "drive filled up"),
            ("lift", "failed", "send the log"),
            ("compile", "failed", "send the log"),
            ("compile", "one-of-a-newer-build", "send the log"),
            ("verify", "failed", "didn't start here"),
        ] {
            let message = "pipeline or cmake at /x failed: https://example.org, SHA-256 00";
            let said = plain_error(stage, code, message);
            assert!(said.contains(says), "{stage}, {code}\n{said}");
            for word in ["SHA-256", "pipeline", "cmake", "http", "/x"] {
                assert!(!said.contains(word), "{said}");
            }
        }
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
            parse_event(r#"{"event":"error","stage":"compile","code":"disk-full","message":"x"}"#),
            Some(Event::Error { code, .. }) if code == "disk-full"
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
