//! The C functions of the iPhone and iPad app's set-up screen for the player's own files
//! (`games/acit/ios/shell/aphelion_ios.h`): what is here, what a pick holds, and bringing it in
//! ([`crate::pick`]).
//!
//! They run on the caller's thread, and the app picks one of its own for a long copy. Words for the
//! player go to the app's `said` while the call lasts. No panic crosses either way.

use std::ffi::{CString, c_char, c_int, c_void};
use std::fs;
use std::io::{self, ErrorKind};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use crate::ios_api::{path, update_here};
use crate::pick::{self, Cost};
use crate::{Error, Result, game_import, update};

/// The answers, as the header names them (`APH_PICK_*`).
const FINE: c_int = 0;
const WRONG: c_int = 1;
const KEY: c_int = 2;
const STOPPED: c_int = 3;
const BROKE_OFF: c_int = 4;
/// `aph_files_check`'s (`APH_FILES_*`): here, not here yet, or here and wrong.
const NOT_YET: c_int = 1;
const UNFIT: c_int = 2;

const BROKEN: &str = "Something went wrong in Aphelion. Try again.";

/// What a call tells the app. `context` comes back with every call.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Told {
    pub context: *mut c_void,
    /// The bytes so far and in all; false stops. Null when nothing is copied.
    pub progress: Option<extern "C" fn(*mut c_void, u64, u64) -> bool>,
    /// What is wrong, in words for the player. Gone when it returns.
    pub said: Option<extern "C" fn(*mut c_void, *const c_char)>,
}

impl Told {
    fn say(&self, words: &str) {
        if let Some(said) = self.said {
            let words = CString::new(words.replace('\0', "")).unwrap_or_default();
            said(self.context, words.as_ptr());
        }
    }
}

/// What a pick holds.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Holds {
    /// The game's size, and what of it is still to be copied: less when a stopped copy of the same
    /// file or folder carries on, and none when the copy shares its storage.
    pub bytes: u64,
    pub left: u64,
    pub game: bool,
    /// Update 1.20, or its program.
    pub update: bool,
    /// The update's package as Sony sends it, for `aph_update_give`.
    pub package: bool,
}

fn words(e: &Error) -> String {
    const GONE: &str = "Aphelion can't reach those files any more. If they are on a drive, plug it in again, then try again.";
    match e {
        Error::Io(e) if pick::drive_is_gone(e) => GONE.into(),
        Error::Io(e) => match e.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
                "There is no more room on this device. Free some, then try again.".into()
            }
            ErrorKind::NotFound | ErrorKind::PermissionDenied | ErrorKind::NotConnected => {
                GONE.into()
            }
            _ => format!("The files couldn't be read or copied ({e}). Try again."),
        },
        Error::KeyRequired => {
            "This disc image is encrypted. Choose its key too: a .dkey file, or the small .zip it came in."
                .into()
        }
        e => e.to_string(),
    }
}

/// Runs `f`, tells the app what went wrong and returns the answer.
fn answer(told: Option<&Told>, f: impl FnOnce() -> Result<()>) -> c_int {
    let (code, said) = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => return FINE,
        Ok(Err(Error::Cancelled)) => return STOPPED,
        Ok(Err(e)) => {
            let key = matches!(e, Error::KeyRequired);
            (if key { KEY } else { WRONG }, words(&e))
        }
        Err(_) => (WRONG, BROKEN.to_owned()),
    };
    if let Some(told) = told {
        told.say(&said);
    }
    code
}

/// The picked paths, spelled one way: a stopped copy knows its source by its path.
///
/// # Safety
/// `paths` is null or points to `count` NUL-terminated strings.
#[must_use]
pub unsafe fn picked(paths: *const *const c_char, count: usize) -> Vec<PathBuf> {
    if paths.is_null() {
        return Vec::new();
    }
    // SAFETY: as the caller promised.
    let each = unsafe { std::slice::from_raw_parts(paths, count) };
    each.iter()
        // SAFETY: as above.
        .filter_map(|p| unsafe { path(*p) })
        .map(|p| fs::canonicalize(&p).unwrap_or(p))
        .collect()
}

fn look(picked: &[PathBuf], documents: &Path) -> Result<Holds> {
    let found = pick::look(picked, documents)?;
    let Cost { bytes, shared } = pick::cost(&found, documents)?;
    let have = game_import::pending(documents)
        .filter(|p| {
            found
                .game
                .as_ref()
                .is_some_and(|g| g.path() == p.source.path())
        })
        .map_or(0, |p| p.done);
    Ok(Holds {
        bytes,
        left: if shared {
            0
        } else {
            bytes.saturating_sub(have)
        },
        game: found.game.is_some(),
        update: found.update.is_some() || found.program.is_some(),
        package: found.package.is_some(),
    })
}

/// Whether the update (`part` 0) or the game (`part` 1) is in `documents` and right.
///
/// Returns 0 when it is, 1 when it isn't there yet, and 2 when what is there is wrong, which `told`
/// then hears. Not while a copy or the update's job is at work.
///
/// # Safety
/// `documents` is null or NUL-terminated; `told` is null or points to a [`Told`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_files_check(
    part: c_int,
    documents: *const c_char,
    told: *const Told,
) -> c_int {
    // SAFETY: as the caller promised.
    let (documents, told) = unsafe { (path(documents), told.as_ref()) };
    let mut there = true;
    let code = answer(told, || {
        let documents = documents.ok_or_else(no_path)?;
        if part == 0 {
            let install = documents.join("dev_hdd0").join(update::INSTALL_DIR);
            there = install.join("PARAM.SFO").exists() || update::program(&install).is_some();
            if there {
                update_here(&install)?;
            }
        } else {
            let game = documents.join("PS3_GAME");
            there = fs::read_dir(&game).is_ok_and(|mut d| d.next().is_some());
            if there {
                pick::check_folder(&game)?;
            }
        }
        Ok(())
    });
    match code {
        FINE if there => FINE,
        FINE => NOT_YET,
        _ => UNFIT,
    }
}

fn no_path() -> Error {
    io::Error::from(ErrorKind::NotFound).into()
}

/// What the player picked: files, a folder, or an image and its key together.
///
/// Returns 0 and fills `holds` when there is something of use in it, 1 when not, and 2 when it is an
/// encrypted disc image without its key; `told` hears the words of a 1 or a 2.
///
/// # Safety
/// `paths` is null or points to `count` NUL-terminated strings, `documents` is null or
/// NUL-terminated, `told` is null or points to a [`Told`], `holds` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_pick_look(
    paths: *const *const c_char,
    count: usize,
    documents: *const c_char,
    told: *const Told,
    holds: *mut Holds,
) -> c_int {
    // SAFETY: as the caller promised.
    let (picked, documents, told) =
        unsafe { (picked(paths, count), path(documents), told.as_ref()) };
    answer(told, || {
        let found = look(&picked, &documents.ok_or_else(no_path)?)?;
        if !holds.is_null() {
            // SAFETY: as the caller promised.
            unsafe { holds.write(found) };
        }
        Ok(())
    })
}

/// Copies what the player picked into `documents`, which takes minutes for the game.
///
/// `free`: the bytes free for the app. `told` hears the progress, from this thread, and stops it.
/// Returns 0 when it is in place, 1 or 2 as `aph_pick_look`, 3 when it was stopped, and 4 when a
/// read or a write failed on the way, which `told` hears: after a 3 or a 4 the same pick carries on.
/// The game there before stays until the new one is whole.
///
/// # Safety
/// As `aph_pick_look`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_pick_bring(
    paths: *const *const c_char,
    count: usize,
    documents: *const c_char,
    free: u64,
    told: *const Told,
) -> c_int {
    // SAFETY: as the caller promised.
    let (picked, documents, told) =
        unsafe { (picked(paths, count), path(documents), told.as_ref()) };
    let mut broke_off = false;
    let code = answer(told, || {
        let documents = documents.as_deref().ok_or_else(no_path)?;
        let found = pick::look(&picked, documents)?;
        let mut progress = |_: &str, done: u64, total: u64| {
            let tell = told.and_then(|t| Some((t.context, t.progress?)));
            tell.is_none_or(|(context, progress)| progress(context, done, total))
        };
        let hdd0 = documents.join("dev_hdd0");
        let brought = pick::bring(&found, documents, &hdd0, free, &mut progress);
        // The half copy there can be of another pick.
        broke_off = brought.as_ref().is_err_and(game_import::can_carry_on)
            && found
                .game
                .is_some_and(|g| game_import::half_copied(documents, g.path()));
        brought
    });
    if code == WRONG && broke_off {
        BROKE_OFF
    } else {
        code
    }
}

/// A copy of the game that was stopped, or cut short by a closed app: 1 when the same pick carries on.
///
/// The app has to have the picked file open to it again before. `done` and `total` are the bytes the
/// half copy keeps and its bytes in all, also when its source can't be reached; without a half copy
/// they stay as they are.
///
/// # Safety
/// `documents` is null or NUL-terminated; `done` and `total` are null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_pick_pending(
    documents: *const c_char,
    done: *mut u64,
    total: *mut u64,
) -> c_int {
    // SAFETY: as the caller promised.
    let documents = unsafe { path(documents) };
    let half = catch_unwind(|| {
        let documents = documents?;
        let kept = game_import::kept(&documents)?;
        Some((kept, game_import::pending(&documents).is_some()))
    });
    let Some(((have, all), carries_on)) = half.ok().flatten() else {
        return 0;
    };
    for (at, value) in [(done, have), (total, all)] {
        if !at.is_null() {
            // SAFETY: as the caller promised.
            unsafe { at.write(value) };
        }
    }
    c_int::from(carries_on)
}

#[cfg(all(test, unix))]
mod tests;
