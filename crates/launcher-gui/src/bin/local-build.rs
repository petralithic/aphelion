//! Puts a build of A Crack in Time made here into an installed launcher, for this computer only:
//!
//! - `local-build add BUILD --to LAUNCHER`: BUILD is a folder with the game's program, its SDL
//!   libraries and `from.txt`, whose first word is the commit it was built from. The saves,
//!   settings and shader caches are copied first, to `LAUNCHER/local-builds`. The build is then
//!   added to `builds/` with the highest number, so Play starts it; those already there stay.
//! - `local-build back --to LAUNCHER`: takes every such build out of `builds/` again, so Play
//!   starts what it did before. Saves and settings stay as they are now. The launcher has it too,
//!   under the build on the game's page.
//!
//! Both refuse while the launcher, the game or a build of it runs; that is seen on Windows and
//! Linux only. The launcher shows the commit on Home, and 1.0.4 and older ones in their list of
//! mods. An update of the launcher leaves `builds/` alone. If the player then has the game built
//! again, that build plays; 1.0.4 and older ones also clear the others out of `builds/`. The copy
//! in `local-builds/` stays, and is a BUILD to add again.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, SystemTime};

/// In a build's folder, written by the game: what its shaders were translated from. With it, a build
/// that translates them another way gets the ones in `data/cache` ready before play.
const PROGRAMS: &str = "programlist.bin";
/// Builds made here start above this (`build_step.rs`, `FIRST_VERSION`).
const LOWEST: u32 = 200;

#[path = "../local_build.rs"]
mod local_build;
use local_build::{BEFORE, KEPT, MARK, MOD, Res, at, back, builds, copy, game};

/// What Git knows of a commit.
struct Commit {
    hash: String,
    /// `2026-12-29`.
    day: String,
    time: SystemTime,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let to = args.iter().position(|a| a == "--to");
    let to = to.and_then(|i| args.get(i + 1)).map(PathBuf::from);
    let done = match (args.first().map(String::as_str), to) {
        _ if cfg!(target_os = "macos") => Err("This is for Windows and Linux.".into()),
        (Some("add"), Some(to)) if args.len() == 4 => add(Path::new(&args[1]), &to, &git),
        (Some("back"), Some(to)) if args.len() == 3 => way_back(&to),
        _ => Err("local-build add BUILD --to LAUNCHER, or local-build back --to LAUNCHER".into()),
    };
    match done {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("Not done. {why}");
            ExitCode::FAILURE
        }
    }
}

fn git(hash: &str) -> Res<Commit> {
    let out = Command::new("git")
        .args(["-C", env!("CARGO_MANIFEST_DIR"), "show", "-s"])
        .args(["--format=%H %ct %cs", &format!("{hash}^{{commit}}")])
        .output()
        .map_err(|e| format!("git: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut words = text.split_whitespace();
    let mut found = || -> Option<Commit> {
        let hash = words.next()?.to_owned();
        let secs = words.next()?.parse().ok()?;
        Some(Commit {
            hash,
            time: SystemTime::UNIX_EPOCH + Duration::from_secs(secs),
            day: words.next()?.to_owned(),
        })
    };
    found().ok_or_else(|| format!("{hash} is no commit this repository has."))
}

/// A program that runs can't be opened to write (Windows, Linux). Nothing is written.
fn runs(p: &Path) -> bool {
    p.is_file() && File::options().write(true).open(p).is_err()
}

/// A lock of the launcher's (`playing.rs`) that a program holds.
fn held(lock: &Path) -> bool {
    lock.is_file()
        && File::options().write(true).open(lock).map_or(true, |f| {
            matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock))
        })
}

/// `root` holds a launcher that has been used, and nothing of it runs.
fn ready(root: &Path) -> Res<()> {
    if !root.join("data/settings.txt").is_file() || !root.join("builds").is_dir() {
        return Err(format!("{} isn't a launcher's folder.", root.display()));
    }
    let lock = |name: &str| held(&root.join("data").join(name));
    // The helper has no window to close, and is the launcher's own program.
    if lock("save-sync-helper.lock") && !lock("save-sync-window.lock") && !lock("playing.lock") {
        return Err(format!(
            "Save sync still runs in the background for {}. If the launcher was closed just now, try again in 10 seconds. Otherwise open it, turn off \"Sync in the background\" under Saves > Save sync, close it and try again. Turn it on again afterwards.",
            root.display()
        ));
    }
    let mut programs: Vec<PathBuf> = at(root, fs::read_dir(root))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "exe") || p.ends_with("aphelion-launcher"))
        .collect();
    for (_, b) in builds(root) {
        programs.extend([b.join(game()), b.join("ACIT_compat.exe")]);
    }
    // Held open by the game (`playing.rs`).
    programs.push(root.join("data/playing.lock"));
    programs.iter().find(|p| runs(p)).map_or(Ok(()), |p| {
        Err(format!(
            "{} is in use: close the game and the launcher first.",
            p.display()
        ))
    })
}

/// The commit `build` says it is from, and its note without it. Refused when the program is older.
fn made_from(build: &Path, commit: &dyn Fn(&str) -> Res<Commit>) -> Res<(Commit, String)> {
    let exe = build.join(game());
    if !exe.is_file() {
        return Err(format!("There is no {} in {}.", game(), build.display()));
    }
    let from = build.join("from.txt");
    let note = at(&from, fs::read_to_string(&from))?;
    let note = note.trim();
    let (hash, rest) = note.split_once(' ').unwrap_or((note, ""));
    if hash.len() != 40 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{} doesn't start with a commit.", from.display()));
    }
    if build.join("TEST-ONLY.txt").exists() {
        return Err(format!("This build is for tests only: {note}"));
    }
    let c = commit(hash)?;
    if at(&exe, fs::metadata(&exe).and_then(|m| m.modified()))? < c.time {
        return Err(format!(
            "{} is older than the commit it names, {}.",
            exe.display(),
            c.hash
        ));
    }
    Ok((c, rest.lines().next().unwrap_or("").to_owned()))
}

fn way_back(root: &Path) -> Res<String> {
    ready(root)?;
    back(root)
}

fn add(build: &Path, root: &Path, commit: &dyn Fn(&str) -> Res<Commit>) -> Res<String> {
    let (c, note) = made_from(build, commit)?;
    ready(root)?;
    let (short, kept) = (&c.hash[..7], root.join(KEPT));
    let there = builds(root);
    let local = |b: &Path| b.join(MARK).is_file();

    // What is the player's, first.
    let secs = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let backup = format!("backup-{}", secs.map_or(0, |d| d.as_secs()));
    let safe = kept.join(&backup);
    if safe.exists() {
        return Err(format!("{} is there already.", safe.display()));
    }
    at(&safe, fs::create_dir_all(&safe))?;
    for f in [
        "data/dev_hdd0/home",
        "data/settings.txt",
        "launcher.ini",
        "data/cache",
    ] {
        if root.join(f).exists() {
            let to = safe.join(f);
            at(&to, fs::create_dir_all(to.parent().unwrap_or(&safe)))?;
            copy(&root.join(f), &to)?;
        }
    }

    // A copy that stays, then the same files in builds/: hard links, so they take no more room.
    let home = kept.join(short);
    let v = there.iter().map(|b| b.0).max().unwrap_or(0).max(LOWEST) + 1;
    let (new, dst) = (
        root.join(format!("builds/.v{v}-u120.new")),
        root.join(format!("builds/v{v}-u120")),
    );
    let _ = fs::remove_dir_all(&new); // left by a run that was cut off
    at(&home, fs::create_dir_all(&home))?;
    at(&new, fs::create_dir_all(&new))?;
    for f in [game().as_str(), "SDL2.dll", "SDL3.dll", "from.txt", "lib"] {
        let from = build.join(f);
        if !from.exists() {
            continue;
        }
        if from.canonicalize().ok() != home.join(f).canonicalize().ok() {
            // Another build of this commit may be linked in builds/: don't write through it.
            let _ = fs::remove_file(home.join(f));
            copy(&from, &home.join(f))?;
        }
        if from.is_dir() || fs::hard_link(home.join(f), new.join(f)).is_err() {
            copy(&home.join(f), &new.join(f))?;
        }
    }
    // The player's own list goes with their caches. A copy: the game adds to it.
    let lists = there.last().map(|b| b.1.join(PROGRAMS));
    let mut lists = lists.into_iter().chain([build.join(PROGRAMS)]);
    if let Some(list) = lists.find(|l| l.is_file()) {
        copy(&list, &new.join(PROGRAMS))?;
    }
    let what = format!("{short} of {}", c.day);
    for (f, text) in [
        (MARK, what.clone()),
        ("version.txt", v.to_string()),
        (
            "README.txt",
            format!(
                "A Crack in Time, update 1.20: local build {what}, for this computer only. {note}"
            ),
        ),
    ] {
        at(&new.join(f), fs::write(new.join(f), text + "\r\n"))?;
    }
    // Where `back` gets the shader caches from.
    if !there.iter().any(|b| local(&b.1)) {
        at(&kept, fs::write(kept.join(BEFORE), &backup))?;
    }
    at(&dst, fs::rename(&new, &dst))?;

    // Launchers up to 1.0.4 say it only here. The empty files/ is what makes it a mod.
    let entry = root.join(MOD);
    let _ = fs::create_dir_all(entry.join("files"));
    let _ = fs::write(
        entry.join("mod.json"),
        format!(
            "{{\"name\": \"Local build {what}\", \"description\": \"Play starts this build of the game. This entry only says so; turning it on changes nothing.\"}}\r\n"
        ),
    );
    Ok(format!(
        "Play starts build v{v}: {what} ({}). {note}\nSaves, settings and caches are copied to {}.\nTo go back: local-build back --to \"{}\"",
        c.hash,
        safe.display(),
        root.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    #[allow(clippy::unnecessary_wraps, reason = "stands in for `git`")]
    fn known(hash: &str) -> Res<Commit> {
        Ok(Commit {
            hash: hash.into(),
            day: "2026-12-29".into(),
            time: SystemTime::now() - Duration::from_secs(60),
        })
    }

    fn put(p: PathBuf, d: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, d).unwrap();
    }

    fn all(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut out = BTreeMap::new();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(d) = dirs.pop() {
            for e in fs::read_dir(d).unwrap().flatten() {
                if e.path().is_dir() {
                    dirs.push(e.path());
                } else {
                    out.insert(e.path(), fs::read(e.path()).unwrap());
                }
            }
        }
        out
    }

    fn all_of(files: &BTreeMap<PathBuf, Vec<u8>>, folder: &str) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut some = files.clone();
        some.retain(|f, _| f.components().any(|c| c.as_os_str() == folder));
        some
    }

    /// A launcher that played, and a build made here.
    fn folders(name: &str) -> (PathBuf, PathBuf) {
        let t = std::env::temp_dir().join(format!("aph-local-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let (root, build) = (t.join("launcher"), t.join("build"));
        for (f, d) in [
            ("Aphelion Launcher.exe", "launcher"),
            ("launcher.ini", "keep_logs=10"),
            ("data/settings.txt", "APH_FPS_CAP=60"),
            ("data/cache/shadercache.bin", "theirs"),
            (
                "data/dev_hdd0/home/00000001/savedata/BCUS98124_SAVE_0/GAME.SAV",
                "save",
            ),
            ("builds/v200-u120/README.txt", "from 1.0.2"),
        ] {
            put(root.join(f), d);
        }
        put(root.join("builds/v200-u120").join(game()), "MZ 1.0.2");
        put(build.join(game()), "MZ ours");
        put(build.join("SDL3.dll"), "sdl");
        put(build.join("ACIT.pdb"), "big");
        put(build.join(PROGRAMS), "of a test");
        put(build.join("from.txt"), &format!("{HASH} Perihelion abc\n"));
        (root, build)
    }

    #[test]
    fn a_build_is_added_and_taken_out_again() {
        let (root, build) = folders("both");
        put(root.join("builds/v200-u120").join(PROGRAMS), "theirs");
        let before = all(&root);
        let said = add(&build, &root, &known).unwrap();
        assert!(said.contains("v201: 0123456 of 2026-12-29"), "{said}");
        let now = all(&root);
        assert!(before.iter().all(|(k, v)| now.get(k) == Some(v)));
        let dst = root.join("builds/v201-u120");
        assert_eq!(fs::read(dst.join(game())).unwrap(), b"MZ ours");
        // The game adds to its list: the other build's stays as it is.
        assert_eq!(fs::read(dst.join(PROGRAMS)).unwrap(), b"theirs");
        fs::write(dst.join(PROGRAMS), "theirs, and more").unwrap();
        assert_eq!(
            all(&root.join("builds/v200-u120")),
            all_of(&before, "v200-u120")
        );
        assert!(!dst.join("ACIT.pdb").exists() && !dst.join("built-with.txt").exists());
        assert_eq!(
            fs::read_to_string(dst.join(MARK)).unwrap().trim(),
            "0123456 of 2026-12-29"
        );
        let entry = fs::read(root.join(MOD).join("mod.json")).unwrap();
        let entry: serde_json::Value = serde_json::from_slice(&entry).unwrap();
        assert_eq!(entry["name"], "Local build 0123456 of 2026-12-29");

        // Played: a new save, a changed setting, other caches. Then a second one, from the first's
        // copy.
        let save = root.join("data/dev_hdd0/home/00000001/savedata/BCUS98124_SAVE_0/GAME.SAV");
        fs::write(&save, "later").unwrap();
        fs::write(root.join("data/settings.txt"), "APH_FPS_CAP=120").unwrap();
        fs::write(root.join("data/cache/shadercache.bin"), "ours").unwrap();
        std::thread::sleep(Duration::from_millis(1100)); // backups are named by the second
        add(&root.join(KEPT).join("0123456"), &root, &known).unwrap();
        assert_eq!(builds(&root).last().unwrap().0, 202);

        let said = way_back(&root).unwrap();
        assert!(said.contains("Play starts build v200 again"), "{said}");
        assert_eq!(builds(&root).len(), 1);
        assert!(!root.join(MOD).exists());
        let read = |p: &str| fs::read_to_string(root.join(p)).unwrap();
        assert_eq!(read("data/cache/shadercache.bin"), "theirs");
        assert_eq!(read("data/settings.txt"), "APH_FPS_CAP=120");
        assert_eq!(fs::read_to_string(&save).unwrap(), "later");
        assert!(way_back(&root).unwrap_err().contains("No local build"));
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn what_cannot_be_right_is_refused() {
        let (root, build) = folders("refused");
        let before = all(&root);
        let no = |commit: &dyn Fn(&str) -> Res<Commit>, why: &str| {
            let e = add(&build, &root, commit).unwrap_err();
            assert!(e.contains(why), "{e}");
            assert_eq!(all(&root), before);
        };
        no(&|_| Err("no commit".into()), "no commit");
        let later = |h: &str| {
            known(h).map(|c| Commit {
                time: SystemTime::now() + Duration::from_secs(60),
                ..c
            })
        };
        no(&later, "is older than the commit");
        fs::write(build.join("TEST-ONLY.txt"), "").unwrap();
        no(&known, "for tests only");
        fs::remove_file(build.join("TEST-ONLY.txt")).unwrap();
        fs::write(build.join("from.txt"), "some/branch Perihelion abc").unwrap();
        no(&known, "doesn't start with a commit");
        fs::write(build.join("from.txt"), HASH).unwrap();
        // The helper alone: what to do is another thing than with the window open.
        let helper = File::create(root.join("data/save-sync-helper.lock")).unwrap();
        helper.lock().unwrap();
        for e in [
            add(&build, &root, &known).unwrap_err(),
            way_back(&root).unwrap_err(),
        ] {
            assert!(e.contains("Save sync still runs in the background"), "{e}");
        }
        drop(helper);
        fs::remove_file(root.join("data/save-sync-helper.lock")).unwrap();
        assert_eq!(all(&root), before);

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // As the running game holds its lock, and Windows a running program.
            let exe = root.join("builds/v200-u120").join(game());
            for f in [
                root.join("data/playing.lock"),
                root.join("Aphelion Launcher.exe"),
                exe,
            ] {
                let mut open = File::options();
                let held = open
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .share_mode(1)
                    .open(&f);
                assert!(
                    add(&build, &root, &known)
                        .unwrap_err()
                        .contains("is in use")
                );
                assert!(way_back(&root).unwrap_err().contains("is in use"));
                drop(held);
            }
            fs::remove_file(root.join("data/playing.lock")).unwrap();
            assert_eq!(all(&root), before);
        }
        assert!(
            add(&build, &build, &known)
                .unwrap_err()
                .contains("isn't a launcher's")
        );
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }
}
