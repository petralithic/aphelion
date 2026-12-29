//! The iPhone and iPad app's game data checks, for its Swift shell (games/acit/ios). The player
//! picks their own dump in the app (`ios_game.rs`), or copies it into the app's Documents folder
//! themselves (the Files app shows it as "Aphelion"), laid out as on Android:
//!
//! ```text
//! Documents/PS3_GAME/                       the disc's game folder
//! Documents/dev_hdd0/game/BCUS98124/        update 1.20 (PARAM.SFO, USRDIR with EBOOT.ELF)
//! Documents/dev_hdd0/home/00000001/savedata the game's saves
//! ```
//!
//! [`aph_files_prepare`] checks it and builds the update 1.20 VFS ([`update::build_vfs`]) in the
//! app's private storage. The shell then points the game at the VFS, the update's program and
//! `dev_hdd0`.

use std::ffi::{CStr, c_char};
use std::path::{Path, PathBuf};

use crate::{eboot, game_import, pick, update};

/// Checks the game data in `documents` and builds the VFS in `vfs`. Returns the program's path.
fn prepare(documents: &Path, vfs: &Path) -> crate::Result<PathBuf> {
    let hdd0 = documents.join("dev_hdd0");
    let install = hdd0.join(update::INSTALL_DIR);
    // What an app closed in the middle of a swap had moved away.
    game_import::recover(documents)?;
    update::recover(&install)?;
    let program = update_here(&install)?;
    pick::check_folder(&documents.join("PS3_GAME"))?;
    update::build_vfs(documents, &hdd0, vfs)?;
    // The game came another way than the copy that was stopped.
    let _ = game_import::discard(documents);
    Ok(program)
}

/// The program of the update in `install`, when both are update 1.20's.
pub(crate) fn update_here(install: &Path) -> crate::Result<PathBuf> {
    update::validate(install)?;
    let program = update::program(install).ok_or_else(|| {
        crate::invalid("Update 1.20 is here without its program: a decrypted EBOOT.elf goes in its USRDIR folder.")
    })?;
    if eboot::is_known(&program) {
        return Ok(program);
    }
    eboot::validate(&program)?;
    Err(crate::invalid(
        "The EBOOT.elf here isn't update 1.20's. The disc's own is version 1.00 and doesn't work.",
    ))
}

/// The path in a C string from Swift; `None` for a null or one that isn't UTF-8.
///
/// # Safety
/// `p` is null or a NUL-terminated string.
#[must_use]
pub unsafe fn path(p: *const c_char) -> Option<PathBuf> {
    if p.is_null() {
        return None;
    }
    // SAFETY: as the caller promised.
    unsafe { CStr::from_ptr(p) }
        .to_str()
        .ok()
        .map(PathBuf::from)
}

/// Copies `text` and its terminating NUL into `out`. Returns `Err(needed)`, the byte count with
/// the NUL, and writes nothing when it doesn't fit: a cut path would name a different file.
///
/// # Errors
/// The size it needs.
///
/// # Safety
/// `out` is null or points to `len` writable bytes.
pub unsafe fn put(out: *mut c_char, len: usize, text: &str) -> Result<(), usize> {
    let needed = text.len() + 1;
    if out.is_null() || needed > len {
        return Err(needed);
    }
    // SAFETY: the caller gives `len` writable bytes at `out`, and text.len() < len.
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast::<u8>(), text.len());
        *out.add(text.len()) = 0;
    }
    Ok(())
}

/// [`put`]'s answer as [`aph_files_prepare`] returns it: `code`, or minus the bytes needed.
#[must_use]
pub fn status(put: Result<(), usize>, code: i32) -> i32 {
    put.map_or_else(
        |needed| i32::try_from(needed).map_or(i32::MIN, |n| -n),
        |()| code,
    )
}

/// Checks the game data in `documents` and builds the update 1.20 VFS in `vfs`. On success
/// returns 0 and writes the program's path to `out`; otherwise returns 1 and writes what is
/// wrong, in words for the player. When the answer doesn't fit in `out_len` bytes it writes
/// nothing and returns minus the bytes needed: call again with a buffer that size.
///
/// # Safety
/// `documents` and `vfs` are NUL-terminated UTF-8 paths; `out` is null or points to `out_len`
/// writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_files_prepare(
    documents: *const c_char,
    vfs: *const c_char,
    out: *mut c_char,
    out_len: usize,
) -> i32 {
    // SAFETY: the caller passes NUL-terminated strings.
    let path = |p| unsafe { path(p) };
    let result = std::panic::catch_unwind(|| match (path(documents), path(vfs)) {
        (Some(d), Some(v)) => prepare(&d, &v).map_err(|e| e.to_string()),
        _ => Err("bad path".to_owned()),
    })
    .unwrap_or_else(|_| Err("the game data check failed".to_owned()));
    match result {
        Ok(program) => {
            // SAFETY: as the caller promised for `out`.
            status(unsafe { put(out, out_len, &program.to_string_lossy()) }, 0)
        }
        Err(e) => {
            // SAFETY: as above.
            status(unsafe { put(out, out_len, &e) }, 1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{prepare, put, status};
    use std::fs;

    #[test]
    fn missing_update_says_what_to_copy() {
        let dir = std::env::temp_dir().join(format!("aph-ios-api-{}", std::process::id()));
        fs::create_dir_all(dir.join("PS3_GAME")).unwrap();
        let e = prepare(&dir, &dir.join("vfs")).unwrap_err().to_string();
        assert!(e.contains("PARAM.SFO"), "{e}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn too_small_buffer_asks_for_the_size_and_writes_nothing() {
        let mut buf = [7_i8; 4];
        // SAFETY: four writable bytes.
        let r = unsafe { put(buf.as_mut_ptr(), buf.len(), "/abc") };
        assert_eq!(r, Err(5));
        assert_eq!(status(r, 0), -5);
        assert_eq!(buf, [7; 4]);
        let mut big = [7_i8; 5];
        // SAFETY: five writable bytes.
        assert_eq!(unsafe { put(big.as_mut_ptr(), big.len(), "/abc") }, Ok(()));
        assert_eq!(big, [47, 97, 98, 99, 0]);
    }
}
