//! `aphelion import-profiles USER-DATA`: copies the profiles of an old Aphelion user-data folder
//! (`USER-DATA/versions/1.20/profiles/NAME`; the old disc 1.00 profiles are left behind) into
//! Aphelion's profiles. Only while no game runs and every source profile's lock is free; the
//! copy is checked byte for byte before it is published, and the originals are only read.

use crate::home::{self, Home};
use crate::session;
use crate::tree;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Game process names (`pgrep -x`): the play builds and the release, and the RACiT-era names
/// of builds and releases installed before the rename (#280), which still run under them.
const GAME_PROCS: &str = "acit|ACIT|ACIT_compat|RaCACiTRecomp|RaCACiT|RaCACiT_compat";

/// Errs while a game process runs (or pgrep cannot tell).
pub fn refuse_while_playing() -> io::Result<()> {
    let running = Command::new("/usr/bin/pgrep")
        .args(["-x", GAME_PROCS])
        .output()?;
    if running.status.code() != Some(1) {
        return Err(io::Error::other(
            "a game is running; import once it has closed",
        ));
    }
    Ok(())
}

pub fn main(args: &[OsString]) -> io::Result<()> {
    let [source] = args else {
        return Err(io::Error::other(
            "usage: aphelion import-profiles USER-DATA (an old user-data/racit folder)",
        ));
    };
    let source = Path::new(source).canonicalize()?;
    let home = Home::load().or_else(|_| {
        // Profiles need no game data; let an import run before setup.
        Ok::<_, io::Error>(Home {
            root: home::root(),
            game_data: PathBuf::new(),
        })
    })?;
    let mut jobs = Vec::new();
    let dir = source.join("versions/1.20/profiles");
    if dir.is_dir() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let dest = home.profile(&name);
            if dest.exists() {
                println!("profile {name}: already at {}, left as is", dest.display());
                continue;
            }
            jobs.push((name, entry.path(), dest));
        }
    }
    if jobs.is_empty() {
        println!("Nothing to import from {}", source.display());
        return Ok(());
    }
    refuse_while_playing()?;
    // Hold every source profile's lock for the whole import. Opened read only: a lock never
    // changes the file.
    let mut locks = Vec::new();
    for (name, src, _) in &jobs {
        let lock = src.join("session.lock");
        if lock.exists() {
            let file = fs::File::open(&lock)?;
            if !session::try_lock(&file) {
                return Err(io::Error::other(format!(
                    "the profile {name} is running; import once it has closed"
                )));
            }
            locks.push(file);
        }
    }
    let mut notes = String::new();
    for (name, src, dest) in &jobs {
        let parent = dest.parent().unwrap();
        fs::create_dir_all(parent)?;
        let stage = parent.join(format!(".import-{name}-{}", std::process::id()));
        let result = tree::copy(src, &stage).and_then(|()| tree::verify(src, &stage));
        let verified = match result {
            Ok(v) => v,
            Err(e) => {
                let _ = fs::remove_dir_all(&stage);
                return Err(e);
            }
        };
        fs::rename(&stage, dest)?;
        let line = format!(
            "{} profiles/{name} copied from {} ({} files, {} bytes, {} symlinks; verified byte for byte, originals untouched)\n",
            local_time(),
            src.display(),
            verified.files,
            verified.bytes,
            verified.links
        );
        print!("{line}");
        notes.push_str(&line);
    }
    drop(locks);
    let mut note = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.root.join("profiles/IMPORTED.txt"))?;
    note.write_all(notes.as_bytes())?;
    Ok(())
}

pub use crate::os::local_time;

#[cfg(test)]
mod tests {
    use super::GAME_PROCS;

    #[test]
    fn a_build_from_before_the_rename_counts_as_a_running_game() {
        let names: Vec<&str> = GAME_PROCS.split('|').collect();
        for n in ["acit", "ACIT", "RaCACiTRecomp", "RaCACiT"] {
            assert!(names.contains(&n), "{n}");
        }
    }
}
