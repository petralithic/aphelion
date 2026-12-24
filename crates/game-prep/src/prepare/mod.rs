//! Turns the player's own files into the two the build reads: update 1.20's package into its
//! files and `EBOOT.elf` ([`update`]), and the system software of the player's disc into
//! `libsre.prx` ([`library`]).
//!
//! It does this for one game only. What goes in and what comes out are compared with the hashes
//! in [`crate::expected`], and anything else is refused before it is written.
//!
//! The key values come from the caller as text, both files of [`has_keys`] joined. Only the
//! values a step needs are read out of it, into memory that is cleared after use, and no error
//! says anything about them. The caller owns the text and should clear it too.
//!
//! Written from the PS3 developer wiki's pages on PKG files, Certified Files, SELF/SPRX, NPDRM,
//! NPD, key IDs, program types and PUP files. To remove it, delete this folder and its line in
//! `lib.rs`; nothing else here depends on it.

mod bytes;
mod certified;
mod keys;
mod package;
mod program;
mod system_software;

use crate::expected;
use crate::{Error, Result, Step, Tick, failed, hex};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

pub use keys::{has_constants, has_keys, has_revisions};

/// The most this reads of a package; update 1.20 is 14.6 MB.
const LARGEST_PACKAGE: u64 = 32 << 20;

/// What is wrong with a file whose insides make no sense.
fn damaged() -> Error {
    failed("This file is damaged, or it isn't one Aphelion can use.")
}

fn no_keys() -> Error {
    failed(
        "The list that opens the game's files has changed, so Aphelion can't read it. Update Aphelion, or add the files yourself.",
    )
}

fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Keeps the caller's screen alive for one step.
struct Progress<'a, 'b> {
    step: Step,
    done: u64,
    total: u64,
    tick: &'a mut Tick<'b>,
}

impl Progress<'_, '_> {
    /// Says where the step is now; an error when the player cancelled.
    fn at(&mut self, done: u64) -> Result<()> {
        self.done = done.min(self.total);
        self.again()
    }

    fn again(&mut self) -> Result<()> {
        if (self.tick)(self.step, self.done, self.total) {
            Ok(())
        } else {
            Err(Error::Cancelled)
        }
    }
}

/// Writes update 1.20's files into `into`: [`expected::UPDATE_FILES`] as the package has them,
/// and `USRDIR/EBOOT.elf`, each checked before it is written. `package` is the file
/// [`crate::download::UPDATE_120`] describes; any other gives [`Error::WrongFile`].
pub fn update(package: &Path, keys: &str, into: &Path, tick: &mut Tick<'_>) -> Result<()> {
    let mut file = Vec::new();
    File::open(package)?
        .take(LARGEST_PACKAGE + 1)
        .read_to_end(&mut file)?;
    if sha256(&file) != crate::download::UPDATE_120.sha256 {
        return Err(Error::WrongFile);
    }
    let mut progress = Progress {
        step: Step::UnlockUpdate,
        done: 0,
        total: file.len() as u64 * 2,
        tick,
    };
    progress.again()?;
    let names = expected::UPDATE_FILES.map(|(name, _)| name);
    let files = package::files(&file, &names, keys, &mut progress)?;
    drop(file);
    let mut ready: Vec<(&str, Vec<u8>)> = Vec::new();
    for ((name, hash), bytes) in expected::UPDATE_FILES.into_iter().zip(files) {
        if sha256(&bytes) != hash {
            return Err(Error::WrongFile);
        }
        if name == "USRDIR/EBOOT.BIN" {
            let elf = program::elf(&bytes, keys, &mut progress)?;
            if sha256(&elf) != expected::PROGRAM {
                return Err(Error::WrongFile);
            }
            ready.push(("USRDIR/EBOOT.elf", elf));
        }
        ready.push((name, bytes));
    }
    write_all(into, &ready)?;
    progress.at(u64::MAX)
}

/// Writes the `libsre.prx` of system software 3.01 into `into` and says where. `pup` is the
/// disc's `PS3UPDAT.PUP`. Another version's is refused: no build has been played with it.
pub fn library(pup: &Path, keys: &str, into: &Path, tick: &mut Tick<'_>) -> Result<PathBuf> {
    library_like(
        pup,
        keys,
        into,
        tick,
        [expected::LIBRARY_LOCKED, expected::LIBRARY],
    )
}

fn library_like(
    pup: &Path,
    keys: &str,
    into: &Path,
    tick: &mut Tick<'_>,
    [locked, unlocked]: [&str; 2],
) -> Result<PathBuf> {
    let mut file = File::open(pup)?;
    let mut progress = Progress {
        step: Step::UnlockLibrary,
        done: 0,
        total: file.metadata()?.len(),
        tick,
    };
    progress.again()?;
    let found = system_software::library(&mut file, keys, &mut progress)?;
    if sha256(&found) != locked {
        return Err(failed(
            "This PS3 system software isn't version 3.01, the one on the game's disc. Add PS3UPDAT.PUP from your own disc's PS3_UPDATE folder.",
        ));
    }
    let prx = program::elf(&found, keys, &mut progress)?;
    if sha256(&prx) != unlocked {
        return Err(damaged());
    }
    write_all(into, &[("libsre.prx", prx)])?;
    progress.at(u64::MAX)?;
    Ok(into.join("libsre.prx"))
}

/// Writes every file or, when one fails, none. The names are this module's own, never a
/// package's, so nothing lands outside `into`.
fn write_all(into: &Path, files: &[(&str, Vec<u8>)]) -> Result<()> {
    let mut written = Vec::new();
    for (name, bytes) in files {
        let to = into.join(name);
        let result = to
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(&to, bytes));
        written.push(to);
        if let Err(e) = result {
            for path in written {
                let _ = fs::remove_file(path);
            }
            return Err(e.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
