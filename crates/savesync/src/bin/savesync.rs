//! `savesync`: save slots between devices from the command line (docs/save-sync.md).
//!
//! ```text
//! savesync status SAVEDATA
//! savesync sync SAVEDATA --backups DIR
//! savesync pair --home DIR [--ticket TICKET]
//! savesync serve --home DIR --seconds N
//! savesync merge --from OTHER_SAVEDATA --into SAVEDATA --backups DIR [--dry-run]
//! savesync acit-dump GAME.SAV...
//! savesync acit-merge OURS.SAV THEIRS.SAV OUT.SAV
//! savesync test-saves GAME BASE OUT_DIR [LEVEL]
//! savesync test-saves --list GAME
//! savesync test-saves --dump GAME SAVE
//! ```
//!
//! `test-saves` makes a save for every level and area of a game (docs/test-saves.md).
//!
//! `acit-dump` lists the mapped fields of A Crack in Time saves (docs/save-format.md);
//! `acit-merge` merges two of them field by field (docs/save-merge.md).
//!
//! `sync` is what a launcher does around play: pull from the store this machine is set up with
//! (`APH_SAVESYNC_HOME` paired with another device, or `APH_SAVESYNC_DIR`, in the environment, [`aphelion_savesync::configured`]),
//! then push. It prints one line per slot that changed.
//!
//! `merge` first copies the whole of `--into` to `DIR/<time>/before`, then brings in the other
//! side's missing and newer slots ([`aphelion_savesync::pull`]): the one-shot import of a
//! phone's saves pulled over adb. Replaced slots go to `DIR/<time>/replaced`.

use aphelion_savesync::{DirTransport, Step, copy_tree, describe, plan, pull, read_savedata};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

const USAGE: &str = "usage:\n  savesync status SAVEDATA\n  savesync sync SAVEDATA --backups DIR\n  savesync pair --home DIR [--ticket TICKET]\n  savesync serve --home DIR --seconds N\n  savesync merge --from OTHER_SAVEDATA --into SAVEDATA --backups DIR [--dry-run]\n  savesync acit-dump GAME.SAV...\n  savesync acit-merge OURS.SAV THEIRS.SAV OUT.SAV\n  savesync acit-warp IN.SAV OUT.SAV LEVEL (1-21 or a name)\n  savesync acit-warp --list\n  savesync acit-ammo IN.SAV OUT.SAV AMMO [HOLD_ID]\n  savesync acit-vars GAME.SAV\n  savesync acit-story IN.SAV OUT.SAV LEVEL (2-21 or a name)\n  savesync test-saves GAME BASE OUT_DIR [LEVEL]\n  savesync test-saves --list GAME\n  savesync test-saves --dump GAME SAVE";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("savesync: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The value after `name`, unless it is missing or another flag (`--backups --dry-run` has no
/// backups folder, rather than one named `--dry-run`).
fn flag(args: &[String], name: &str) -> Option<PathBuf> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .filter(|v| !v.starts_with("--"))
        .map(PathBuf::from)
}

fn run(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("status") => {
            let dir = args.get(1).ok_or(USAGE)?;
            for s in read_savedata(dir.as_ref()).map_err(|e| e.to_string())? {
                println!(
                    "{}  {}  {}  {}",
                    s.name,
                    s.short_hash(),
                    s.play_minutes
                        .map_or_else(|| "?".to_owned(), |m| format!("{}:{:02}", m / 60, m % 60)),
                    s.place.as_deref().unwrap_or("")
                );
            }
            Ok(())
        }
        Some("sync") => sync(args),
        Some("pair") => pair(args),
        Some("serve") => serve(args),
        Some("merge") => {
            let from = flag(args, "--from").ok_or(USAGE)?;
            let into = flag(args, "--into").ok_or(USAGE)?;
            let backups = flag(args, "--backups").ok_or(USAGE)?;
            let other = DirTransport { root: from };
            if args.iter().any(|a| a == "--dry-run") {
                let ours = read_savedata(&into).map_err(|e| e.to_string())?;
                let theirs =
                    aphelion_savesync::Transport::slots(&other).map_err(|e| e.to_string())?;
                for step in plan(&ours, &theirs) {
                    if let Step::Replace { ours: o, theirs: t }
                    | Step::KeepOurs { ours: o, theirs: t }
                    | Step::Conflict { ours: o, theirs: t } = &step
                    {
                        let game = aphelion_savesync::games::game_for(&o.name);
                        if let Some(m) = game.merge(&into.join(&o.name), &other.root.join(&t.name))
                        {
                            println!(
                                "would: {}: merge field by field: {}",
                                o.name,
                                if m.notes.is_empty() {
                                    "nothing new from the other copy".to_owned()
                                } else {
                                    m.notes.join("; ")
                                }
                            );
                            continue;
                        }
                    }
                    println!("would: {}", describe(&step));
                }
                return Ok(());
            }
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let run_dir = merge_dir(&backups, secs);
            if into.exists() {
                copy_tree(&into, &run_dir.join("before")).map_err(|e| format!("backup: {e}"))?;
                println!(
                    "backed up {} to {}",
                    into.display(),
                    run_dir.join("before").display()
                );
            }
            all_came_back(&into, &other.root)?;
            let steps =
                pull(&into, &run_dir.join("replaced"), &other).map_err(|e| e.to_string())?;
            for step in &steps {
                println!("{}", describe(step));
            }
            let changed = steps
                .iter()
                .filter(|s| matches!(s, Step::Add(_) | Step::Replace { .. } | Step::Merged { .. }))
                .count();
            println!("{changed} slot(s) changed");
            Ok(())
        }
        Some("acit-dump") => dump(args),
        Some("acit-warp") => warp(args),
        Some("acit-ammo") => ammo(args),
        Some("test-saves") => test_saves(&args[1..]),
        Some("acit-vars") => list_vars(args),
        Some("acit-story") => story(args),
        Some("acit-merge") => {
            let [_, ours, theirs, out] = args else {
                return Err(USAGE.to_owned());
            };
            let read = |f: &String| std::fs::read(f).map_err(|e| format!("{f}: {e}"));
            let saved = |f: &String| std::fs::metadata(f).and_then(|m| m.modified()).ok();
            let order = saved(theirs).cmp(&saved(ours));
            let m = aphelion_savesync::acit::merge(&read(ours)?, &read(theirs)?, order)
                .map_err(|e| e.to_string())?;
            for n in &m.notes {
                println!("{n}");
            }
            std::fs::write(out, &m.bytes).map_err(|e| format!("{out}: {e}"))
        }
        _ => Err(USAGE.to_owned()),
    }
}

/// A merge is asked for by hand, so a save deleted in `into` comes back too.
fn all_came_back(into: &Path, from: &Path) -> Result<(), String> {
    let theirs = read_savedata(from).map_err(|e| e.to_string())?;
    let names: Vec<_> = theirs.into_iter().map(|s| s.name).collect();
    std::fs::create_dir_all(into).map_err(|e| e.to_string())?;
    let said = aphelion_savesync::host::came_back(into, &names.join("\n"));
    if said.is_empty() { Ok(()) } else { Err(said) }
}

/// Pull, then push, with the store the environment sets up.
fn sync(args: &[String]) -> Result<(), String> {
    use std::fmt::Write;
    let dir = args.get(1).ok_or(USAGE)?;
    let backups = flag(args, "--backups").ok_or(USAGE)?;
    if aphelion_savesync::configured(&|k| std::env::var(k).ok()).is_none() {
        return Err("sync is off: set APH_SAVESYNC_HOME (paired) or APH_SAVESYNC_DIR".into());
    }
    let settings = std::env::vars().fold(String::new(), |mut s, (k, v)| {
        let _ = writeln!(s, "{k}={v}");
        s
    });
    let dir = std::path::Path::new(dir);
    for out in [
        aphelion_savesync::host::pull(dir, &backups, &settings),
        aphelion_savesync::host::push(dir, &settings),
    ] {
        if !out.is_empty() {
            println!("{out}");
        }
        if out.contains(" failed: ") {
            return Err("sync failed".into());
        }
    }
    Ok(())
}

/// Pairs the sync home with another device: shows a ticket and waits, or uses `--ticket`.
fn pair(args: &[String]) -> Result<(), String> {
    use std::fmt::Write;
    let home = flag(args, "--home").ok_or(USAGE)?;
    let mut settings = format!("APH_SAVESYNC_HOME={}\n", home.display());
    for k in ["APH_SAVESYNC_DEVICE", "APH_SAVESYNC_RELAYS"] {
        if let Ok(v) = std::env::var(k) {
            let _ = writeln!(settings, "{k}={v}");
        }
    }
    let result = if let Some(t) = flag(args, "--ticket") {
        aphelion_savesync::host::pair_with(&settings, &t.display().to_string())
    } else {
        let t = aphelion_savesync::host::pair_start(&settings);
        println!("{t}");
        if t.starts_with("error") {
            return Err(t);
        }
        aphelion_savesync::host::pair_wait(600)
    };
    println!("{result}");
    if result == "paired" {
        Ok(())
    } else {
        Err(result)
    }
}

/// Keeps the sync home reachable for `--seconds`.
fn serve(args: &[String]) -> Result<(), String> {
    let home = flag(args, "--home").ok_or(USAGE)?;
    let secs: u64 = flag(args, "--seconds")
        .and_then(|s| s.to_str()?.parse().ok())
        .ok_or(USAGE)?;
    let relays = std::env::var("APH_SAVESYNC_RELAYS").ok();
    aphelion_savesync::peers::serve(
        &home,
        relays.as_deref(),
        std::time::Duration::from_secs(secs),
    )
    .map_err(|e| e.to_string())
}

/// The backup folder of a merge at `secs`: its own even for a second merge in the same second.
fn merge_dir(backups: &Path, secs: u64) -> PathBuf {
    let first = backups.join(format!("merge-{secs}"));
    if !first.exists() {
        return first;
    }
    (2..=u32::MAX)
        .map(|n| backups.join(format!("merge-{secs}-{n}")))
        .find(|d| !d.exists())
        .unwrap_or(first)
}

fn dump(args: &[String]) -> Result<(), String> {
    for f in &args[1..] {
        let b = std::fs::read(f).map_err(|e| format!("{f}: {e}"))?;
        println!("== {f}\n{}", aphelion_savesync::acit::dump(&b));
    }
    Ok(())
}

/// Makes a game's test saves, or lists its places, or prints a save's mapped fields.
fn test_saves(args: &[String]) -> Result<(), String> {
    use aphelion_savesync::testsave::{game, write_set};
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["--list", name] => {
            for p in game(name)?.places() {
                println!("{:2} {:36} {}", p.level, p.folder(), p.level_name);
            }
        }
        ["--dump", name, file] => {
            let g = game(name)?;
            let b = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
            g.check(&b).map_err(|e| format!("{file}: {e}"))?;
            println!("{}", g.dump(&b));
        }
        [name, base, out] | [name, base, out, _] if !name.starts_with("--") => {
            let n = write_set(
                game(name)?,
                base.as_ref(),
                out.as_ref(),
                args.get(3).copied(),
            )?;
            println!("{n} test save(s) in {out}");
        }
        _ => return Err(USAGE.to_owned()),
    }
    Ok(())
}

fn ammo(args: &[String]) -> Result<(), String> {
    let (input, out, amount, hold) = match args {
        [_, i, o, a] => (i, o, a, None),
        [_, i, o, a, h] => (i, o, a, Some(h)),
        _ => return Err(USAGE.to_owned()),
    };
    let amount: f32 = amount
        .parse()
        .map_err(|_| format!("{amount}: not a number"))?;
    let hold = hold
        .map(|h| h.parse::<u32>().map_err(|_| format!("{h}: not an item id")))
        .transpose()?;
    let mut b = std::fs::read(input).map_err(|e| format!("{input}: {e}"))?;
    aphelion_savesync::warp::arm(&mut b, amount, hold)?;
    let tmp = format!("{out}.tmp");
    std::fs::write(&tmp, &b).map_err(|e| format!("{tmp}: {e}"))?;
    std::fs::rename(&tmp, out).map_err(|e| format!("{out}: {e}"))
}

fn warp(args: &[String]) -> Result<(), String> {
    if args.get(1).map(String::as_str) == Some("--list") {
        for (i, (slug, name)) in aphelion_savesync::warp::LEVELS.iter().enumerate() {
            println!("{:2} {slug:18} {name}", i + 1);
        }
        return Ok(());
    }
    let [_, input, out, level] = args else {
        return Err(USAGE.to_owned());
    };
    let mut b = std::fs::read(input).map_err(|e| format!("{input}: {e}"))?;
    let n = aphelion_savesync::warp::level_index(level)
        .ok_or_else(|| format!("{level}: not a level (see acit-warp --list)"))?;
    aphelion_savesync::warp::warp(&mut b, n)?;
    // Written beside OUT and renamed over it, so a full disk or a crash never leaves a cut save
    // (OUT may be IN, the only copy).
    let tmp = format!("{out}.tmp");
    std::fs::write(&tmp, &b).map_err(|e| format!("{tmp}: {e}"))?;
    std::fs::rename(&tmp, out).map_err(|e| format!("{out}: {e}"))
}

fn list_vars(args: &[String]) -> Result<(), String> {
    use aphelion_savesync::story::{Value, area_level, vars};
    let file = args.get(1).ok_or(USAGE)?;
    let b = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    for v in vars(&b)? {
        let value = match v.value {
            Value::Byte(x) => x.to_string(),
            Value::Float(x) => x.to_string(),
            Value::Text(s) => format!("{:?}", String::from_utf8_lossy(&s)),
        };
        let level = area_level(&v.name).map_or_else(|| "-".to_owned(), |l| l.to_string());
        println!("{level:>2}  {}  {value}", v.name);
    }
    Ok(())
}

fn story(args: &[String]) -> Result<(), String> {
    let [_, input, out, level] = args else {
        return Err(USAGE.to_owned());
    };
    let mut b = std::fs::read(input).map_err(|e| format!("{input}: {e}"))?;
    let n = aphelion_savesync::warp::level_index(level)
        .ok_or_else(|| format!("{level}: not a level (see acit-warp --list)"))?;
    for note in aphelion_savesync::story::rollback(&mut b, n)? {
        println!("{note}");
    }
    let tmp = format!("{out}.tmp");
    std::fs::write(&tmp, &b).map_err(|e| format!("{tmp}: {e}"))?;
    std::fs::rename(&tmp, out).map_err(|e| format!("{out}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flag_followed_by_another_flag_has_no_value() {
        let args: Vec<String> = ["merge", "--into", "--from", "A", "--backups", "--dry-run"]
            .map(String::from)
            .to_vec();
        assert_eq!(flag(&args, "--from"), Some(PathBuf::from("A")));
        assert_eq!(flag(&args, "--into"), None);
        assert_eq!(flag(&args, "--backups"), None);
    }
}
