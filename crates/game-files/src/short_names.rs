//! Copies of a disc made by its short ISO 9660 names. Those hold one dot, no space and 31
//! characters, so `frontend.us.tph` came out as `FRONTEND_US.TPH`, the folder `rykan v` as
//! `RYKAN_V`, and one long movie name ends in `.BI`. The game then finds no such file and the
//! screen stays black. A copy with the disc's Joliet names, as [`crate::iso`] makes it, needs none
//! of this.

use std::ffi::OsStr;
use std::path::Path;
use std::{fs, io};

/// The files outside a movie's folder whose language was set off by a dot.
const OTHERS: [&str; 2] = ["FRONTEND", "CORE_TEXT_TAGS"];

/// The levels of Tools of Destruction with spaces in their names; no other game's have any.
const SPACED: [&str; 12] = [
    "APOGEE SPACE STATION",
    "CRAGMITE RUINS",
    "IMPERIAL FIGHT FEST",
    "KERCHU CITY",
    "MERIDIAN CITY",
    "PIRATE BASE",
    "RYKAN V",
    "SPACE COMBAT I",
    "SPACE COMBAT II",
    "SPACE COMBAT III",
    "STRATUS CITY",
    "ZORDOOM PRISON",
];

/// The level folder `short` as the disc has it, if that has spaces.
#[must_use]
pub fn spaced(short: &str) -> Option<&'static str> {
    let same = |long: &&str| long.contains(' ') && long.replace(' ', "_") == short;
    SPACED.into_iter().find(same)
}

/// The name a file in `folder` had, if `short` lost part of it. A language is set off by a dot in
/// a movie's own folder (`NAME/NAME.XX.EXT`) and in [`OTHERS`].
fn file_name(folder: &str, short: &str) -> Option<String> {
    let (stem, ext) = short.rsplit_once('.')?;
    if let Some(long) = spaced(stem) {
        return Some(format!("{long}.{ext}"));
    }
    let (name, language) = stem.rsplit_once('_')?;
    let two_letters = language.len() == 2 && language.bytes().all(|b| b.is_ascii_alphabetic());
    let known = name.eq_ignore_ascii_case(folder)
        || OTHERS.iter().any(|other| name.eq_ignore_ascii_case(other));
    let ext = if ext.eq_ignore_ascii_case("BI") {
        "BIK"
    } else {
        ext
    };
    (two_letters && known).then(|| format!("{name}.{language}.{ext}"))
}

fn utf8(name: &OsStr) -> &str {
    name.to_str().unwrap_or_default()
}

/// Whether the copy `disc` (the folder with `PS3_GAME`) lost names the game asks for.
///
/// # Errors
/// A folder can't be read.
pub fn lost(disc: &Path) -> io::Result<bool> {
    let folder = disc.file_name().unwrap_or_default();
    for e in fs::read_dir(disc)? {
        let e = e?;
        let name = e.file_name();
        let found = if e.file_type()?.is_dir() {
            spaced(utf8(&name)).is_some() || lost(&e.path())?
        } else {
            file_name(utf8(folder), utf8(&name)).is_some()
        };
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Makes the folder `out` with hard links to `disc`'s files, under their names there and the ones
/// they lost. `disc` is only read. `out` must be new and on the same drive.
///
/// # Errors
/// `out` is there already, a folder can't be read, or a link can't be made.
pub fn link(disc: &Path, out: &Path) -> io::Result<()> {
    fs::create_dir(out)?;
    let folder = disc.file_name().unwrap_or_default();
    for e in fs::read_dir(disc)? {
        let e = e?;
        let (from, name) = (e.path(), e.file_name());
        if e.file_type()?.is_dir() {
            // The system software: no game reads it.
            if name.eq_ignore_ascii_case("PS3_UPDATE") {
                continue;
            }
            link(&from, &out.join(&name))?;
            if let Some(long) = spaced(utf8(&name)) {
                link(&from, &out.join(long))?;
            }
            continue;
        }
        fs::hard_link(&from, out.join(&name))?;
        if let Some(long) = file_name(utf8(folder), utf8(&name)) {
            fs::hard_link(&from, out.join(long))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_that_lost_something_change() {
        for (folder, short, long) in [
            ("LEGAL_SEQUENCE", "FRONTEND_US.TPH", "FRONTEND.US.TPH"),
            (
                "L01_S01_NTRO_FMV",
                "L01_S01_NTRO_FMV_DE.PKG",
                "L01_S01_NTRO_FMV.DE.PKG",
            ),
            (
                "ATTR_FMV_TEXTLESS",
                "ATTR_FMV_TEXTLESS_JP.BI",
                "ATTR_FMV_TEXTLESS.JP.BIK",
            ),
            ("LEVELS", "RYKAN_V.DAT", "RYKAN V.DAT"),
        ] {
            assert_eq!(file_name(folder, short).as_deref(), Some(long));
        }
        // Right as they are, the first three in Into the Nexus.
        for (folder, name) in [
            ("pri_ship_fmv_jp", "pri_ship_fmv_jp.bik"),
            ("pri_ship_fmv_jp", "pri_ship_fmv_jp.us.pkg"),
            ("game", "global_sound_jp.psarc"),
            ("USRDIR", "EBOOT.BIN"),
            ("LEGAL_SEQUENCE", "FRONTEND.US.TPH"),
        ] {
            assert_eq!(file_name(folder, name), None);
        }
        assert_eq!(spaced("RYKAN_V"), Some("RYKAN V"));
        assert_eq!(spaced("RYKAN V"), None);
        assert_eq!(spaced("FASTOON_RETURN"), None);
    }

    #[test]
    fn a_copy_with_short_names_gets_both() {
        let t = std::env::temp_dir().join(format!("aphelion-short-names-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let level = t.join("disc/PS3_GAME/USRDIR/PACKED/LEVELS/RYKAN_V");
        let legal = t.join("disc/PS3_GAME/USRDIR/DISC_ONLY/LEGAL_SEQUENCE");
        for d in [&level, &legal, &t.join("disc/PS3_UPDATE")] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(level.join("LEVEL_CACHED.PSARC"), "level").unwrap();
        fs::write(legal.join("FRONTEND_US.TPH"), "font").unwrap();
        assert!(lost(&t.join("disc")).unwrap());
        link(&t.join("disc"), &t.join("out")).unwrap();
        let usr = t.join("out/PS3_GAME/USRDIR");
        for (file, holds) in [
            ("PACKED/LEVELS/RYKAN_V/LEVEL_CACHED.PSARC", "level"),
            ("PACKED/LEVELS/RYKAN V/LEVEL_CACHED.PSARC", "level"),
            ("DISC_ONLY/LEGAL_SEQUENCE/FRONTEND_US.TPH", "font"),
            ("DISC_ONLY/LEGAL_SEQUENCE/FRONTEND.US.TPH", "font"),
        ] {
            assert_eq!(fs::read_to_string(usr.join(file)).unwrap(), holds);
        }
        assert!(!t.join("out/PS3_UPDATE").exists());
        assert_eq!(fs::read_dir(&legal).unwrap().count(), 1, "only read");
        fs::remove_file(legal.join("FRONTEND_US.TPH")).unwrap();
        fs::remove_dir_all(&level).unwrap();
        assert!(!lost(&t.join("disc")).unwrap());
        fs::remove_dir_all(&t).unwrap();
    }
}
