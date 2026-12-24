//! `aphelion update [--get [--from FILE]]`: says which of the files a build needs beside the
//! game are here, and with `--get` gets the missing ones (crates/game-prep): update 1.20 from
//! Sony's server, and `libsre.prx` from the PS3 system software on the player's own disc, both
//! opened with keys read from RPCS3's public source code. What is made goes into the game data's
//! `update/` and `libsre.prx`; a file already there is never replaced.

use crate::game::{STOP, stop};
use crate::home::Home;
use crate::versions;
use game_prep::{Error, Step, download, expected, keys, prepare, system};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

const USAGE: &str = "usage: aphelion update [--get [--from PS3UPDAT.PUP|DISC.iso|DISC.zip]]";

/// The game data holds update 1.20 with the program the build is made from.
fn has_update(game_data: &Path) -> bool {
    versions::is_update_120(game_data).unwrap_or(false)
        && game_prep::is(&versions::elf(game_data), expected::PROGRAM)
}

pub fn main(args: &[OsString]) -> io::Result<()> {
    let (get, from) = match args {
        [] => (false, None),
        [a] if a == "--help" || a == "-h" => {
            println!("{USAGE}");
            return Ok(());
        }
        [a] if a == "--get" => (true, None),
        [a, b, f] if a == "--get" && b == "--from" => (true, Some(PathBuf::from(f))),
        _ => return Err(io::Error::other(USAGE)),
    };
    let home = Home::load()?;
    let data = &home.game_data;
    let (update, library) = (has_update(data), data.join("libsre.prx").is_file());
    let here = |b: bool| if b { "here" } else { "missing" };
    println!(
        "Update 1.20: {}. The PS3 system file (libsre.prx): {}.",
        here(update),
        here(library)
    );
    if update && library {
        return Ok(());
    }
    if !get {
        println!(
            "`aphelion update --get` gets what is missing: update 1.20 from Sony's servers (15 MB), the system file from your disc, and the keys they need from RPCS3's public source code on GitHub."
        );
        return Ok(());
    }
    let work = home.root.join("downloads");
    STOP.store(false, Ordering::SeqCst);
    let handler = stop as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    let old = unsafe { libc::signal(libc::SIGINT, handler) };
    let made = fetch(data, &work, from.as_deref(), !update, !library);
    // SAFETY: restores the disposition saved above.
    unsafe { libc::signal(libc::SIGINT, old) };
    eprintln!();
    let _ = fs::remove_dir_all(work.join("ready"));
    made.map_err(|e| io::Error::other(e.to_string()))?;
    println!("Everything is here. `aphelion build` makes the game.");
    Ok(())
}

fn fetch(
    data: &Path,
    work: &Path,
    from: Option<&Path>,
    update: bool,
    library: bool,
) -> game_prep::Result<()> {
    let mut shown = String::new();
    let mut tick = |step: Step, done: u64, total: u64| {
        let line = match step {
            Step::DownloadUpdate => format!(
                "Downloading update 1.20 from Sony, {}%",
                (done * 100).checked_div(total).unwrap_or(0)
            ),
            Step::ReadDisc => "Reading the PS3 system software".into(),
            Step::UnlockUpdate => "Preparing the update".into(),
            Step::UnlockLibrary => "Preparing the PS3 system file".into(),
        };
        if line != shown {
            eprint!("\r{line}\x1b[K");
            let _ = io::stderr().flush();
            shown = line;
        }
        !STOP.load(Ordering::SeqCst)
    };
    let ready = work.join("ready");
    let _ = fs::remove_dir_all(&ready);
    fs::create_dir_all(&ready)?;
    let pkg = if update {
        let step = Step::DownloadUpdate;
        Some(download::get(&download::UPDATE_120, work, step, &mut tick)?)
    } else {
        None
    };
    let pup = match (library, from) {
        (false, _) => None,
        (true, None) => system::of_game(&data.join("game"), work, &mut tick)?,
        (true, Some(f)) => {
            let dkey = f.with_extension("dkey");
            let dkey = dkey.is_file().then_some(dkey.as_path());
            system::in_picked(f, dkey, work, &mut tick)?
        }
    };
    if pkg.is_some() || pup.is_some() {
        let opened = open(data, &ready, pkg.as_deref(), pup.as_ref(), &mut tick);
        let missing = library && pup.is_none();
        if let Some(p) = pup {
            p.done();
        }
        // The package is of no more use once the update is in.
        if let Some(p) = pkg.filter(|_| has_update(data)) {
            let _ = fs::remove_file(p);
        }
        opened?;
        if !missing {
            return Ok(());
        }
    }
    Err(Error::Failed(system::NOT_THERE.into()))
}

fn open(
    data: &Path,
    ready: &Path,
    pkg: Option<&Path>,
    pup: Option<&system::Found>,
    tick: &mut game_prep::Tick<'_>,
) -> game_prep::Result<()> {
    let keys = keys::fetch(&mut |_| !STOP.load(Ordering::SeqCst))?;
    if let Some(pkg) = pkg {
        prepare::update(pkg, &keys, ready, tick)?;
        let to = data.join("update");
        fs::create_dir_all(to.join("USRDIR"))?;
        for (name, _) in expected::UPDATE_FILES {
            versions::copy_missing_file(&ready.join(name), &to.join(name))?;
        }
        versions::copy_missing_file(&ready.join("USRDIR/EBOOT.elf"), &versions::elf(data))?;
        if !has_update(data) {
            return Err(Error::Failed(format!(
                "{} holds other files, and they were left alone. Move that folder away, then try again.",
                to.display()
            )));
        }
    }
    if let Some(pup) = pup {
        let made = prepare::library(pup.path(), &keys, ready, tick)?;
        versions::copy_missing_file(&made, &data.join("libsre.prx"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_with_another_program_is_not_ready() {
        let d = std::env::temp_dir().join(format!("aph-update-cmd-{}", std::process::id()));
        fs::create_dir_all(d.join("update")).unwrap();
        fs::write(versions::elf(&d), b"\x7fELF").unwrap();
        assert!(!has_update(&d));
        fs::remove_dir_all(d).unwrap();
    }
}
