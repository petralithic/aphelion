//! Update 1.20, the only version Aphelion plays. The player's PS3 downloads it for the 1.00 disc
//! and installs it to `/dev_hdd0/game/BCUS98124` (`PARAM.SFO` and `USRDIR`); the Android
//! launcher copies that folder into its own `dev_hdd0`. The game then runs from a VFS that
//! links the disc's files and takes `PS3_GAME/PARAM.SFO` from the update, as the desktop
//! launcher's `versions::update_vfs` does.

use std::fs;
use std::path::{Path, PathBuf};

use aphelion_games::ACIT_UPDATE;

use crate::game_import::sfo_field;
use crate::{Result, eboot, invalid};

/// Where the update is installed, under `dev_hdd0`.
pub const INSTALL_DIR: &str = ACIT_UPDATE.install_dir;
/// The update's decrypted program, in the update's folder.
pub const PROGRAM: &str = "USRDIR/EBOOT.ELF";

/// The program in the update folder `dir`, however its name is spelled: RPCS3 writes
/// `EBOOT.elf`, and an iPhone's files are told apart by case.
#[must_use]
pub fn program(dir: &Path) -> Option<PathBuf> {
    let plain = dir.join(PROGRAM);
    if plain.is_file() {
        return Some(plain);
    }
    let mut files = fs::read_dir(dir.join("USRDIR")).ok()?.flatten();
    files.find_map(|e| {
        let named = e.file_name().eq_ignore_ascii_case("EBOOT.ELF");
        (named && e.path().is_file()).then(|| e.path())
    })
}

/// `install` holds update 1.20 and its program, the one with this SHA-256
/// ([`eboot::KNOWN_SHA256`] but in tests).
#[must_use]
pub fn is_ready(install: &Path, sha256: &str) -> bool {
    validate(install).is_ok() && program(install).is_some_and(|p| eboot::is(&p, sha256))
}

fn beside(install: &Path, what: &str) -> Result<PathBuf> {
    let (Some(parent), Some(name)) = (install.parent(), install.file_name()) else {
        return Err(invalid("The update's folder has no place to go."));
    };
    Ok(parent.join(format!(".{}.{what}", name.to_string_lossy())))
}

/// An empty folder beside `install` to put a new update together in, for [`swap`].
pub fn incoming(install: &Path) -> Result<PathBuf> {
    forget_incoming(install)?;
    let dir = beside(install, "incoming")?;
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Clears away what a stopped [`incoming`] left, if anything.
pub fn forget_incoming(install: &Path) -> Result<()> {
    let dir = beside(install, "incoming")?;
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

/// Clears away the copies of the program a stopped [`put_program`] left in `install`.
pub fn forget_staged(install: &Path) {
    let files = fs::read_dir(install.join("USRDIR"));
    for e in files.into_iter().flatten().flatten() {
        if eboot::is_staged(&e.file_name()) {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Puts back the update a [`swap`] that was cut short had moved away.
pub fn recover(install: &Path) -> Result<()> {
    let old = beside(install, "old")?;
    if old.exists() {
        if install.exists() {
            fs::remove_dir_all(&old)?;
        } else {
            fs::rename(&old, install)?;
        }
    }
    Ok(())
}

/// Swaps the whole, checked update in `incoming` in at `install`. The one there stays until then,
/// and comes back when it fails.
pub fn swap(incoming: &Path, install: &Path) -> Result<()> {
    recover(install)?;
    let old = beside(install, "old")?;
    if install.exists() {
        fs::rename(install, &old)?;
    }
    if let Err(e) = fs::rename(incoming, install) {
        recover(install)?;
        return Err(e.into());
    }
    // Left behind, it goes at the next start.
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

/// Copies update 1.20's program at `from` into the update folder `install`, checked against its
/// SHA-256, in place of the one there.
pub fn put_program(from: &Path, install: &Path, sha256: &str) -> Result<()> {
    let dir = install.join("USRDIR");
    let (part, hash) = eboot::stage(&mut fs::File::open(from)?, &dir)?;
    if hash != sha256 {
        let _ = fs::remove_file(&part);
        return Err(invalid("This program isn't update 1.20's."));
    }
    name_program(&part, install)
}

/// Names the checked copy `part` as `install`'s program. The one there before goes after that, so
/// there is one whatever cuts this short.
fn name_program(part: &Path, install: &Path) -> Result<()> {
    fs::rename(part, install.join(PROGRAM))?;
    let files = fs::read_dir(install.join("USRDIR"))?.flatten();
    let named: Vec<_> = files
        .filter(|e| e.file_name().eq_ignore_ascii_case("EBOOT.ELF") && e.path().is_file())
        .collect();
    // Where case doesn't tell files apart there is only the new one, maybe still spelled as the old.
    if named.len() > 1 {
        for old in named.iter().filter(|e| e.file_name() != "EBOOT.ELF") {
            fs::remove_file(old.path())?;
        }
    }
    Ok(())
}

/// Checks an update folder: `PARAM.SFO` of BCUS98124 version 01.20 and a `USRDIR` folder.
pub fn validate(dir: &Path) -> Result<()> {
    let sfo = fs::read(dir.join("PARAM.SFO")).map_err(|_| {
        invalid("No PARAM.SFO in the update folder. Pick the BCUS98124 folder your PS3 installed the update to.")
    })?;
    check_param_sfo(&sfo)?;
    if !dir.join("USRDIR").is_dir() {
        return Err(invalid("The update folder has no USRDIR."));
    }
    Ok(())
}

/// Checks an update's `PARAM.SFO`: BCUS98124, version 01.20.
pub fn check_param_sfo(sfo: &[u8]) -> Result<()> {
    let title = sfo_field(sfo, "TITLE_ID")?;
    let version = sfo_field(sfo, "APP_VER")?;
    if title.as_deref() != Some(ACIT_UPDATE.title_id) {
        return Err(invalid(format!(
            "This update is for {}, not A Crack in Time (BCUS98124).",
            title.as_deref().unwrap_or("another game")
        )));
    }
    if version.as_deref() != Some(ACIT_UPDATE.app_ver) {
        return Err(invalid(format!(
            "This is update {}; Aphelion plays update 01.20.",
            version.as_deref().unwrap_or("of an unknown version")
        )));
    }
    Ok(())
}

/// Builds the game's VFS in `out` (made again each time; it holds only links and one small
/// file): the disc's entries in `game_root` linked, `PS3_GAME`'s entries linked except
/// `PARAM.SFO`, which comes from the update installed in `hdd0`. `out` must be on a filesystem
/// with symbolic links (Android's app-internal storage, not its external files folder).
/// Returns `out`.
pub fn build_vfs(game_root: &Path, hdd0: &Path, out: &Path) -> Result<PathBuf> {
    let update = hdd0.join(INSTALL_DIR);
    validate(&update)?;
    let disc_game = game_root.join("PS3_GAME");
    if !disc_game.is_dir() {
        return Err(invalid("No game imported yet."));
    }
    if fs::symlink_metadata(out).is_ok() {
        fs::remove_dir_all(out)?;
    }
    let game = out.join("PS3_GAME");
    fs::create_dir_all(&game)?;
    for e in fs::read_dir(game_root)? {
        let e = e?;
        let name = e.file_name();
        if name == "PS3_GAME" || name.to_string_lossy().starts_with('.') {
            continue;
        }
        if e.file_type()?.is_dir() || name == "PS3_DISC.SFB" {
            link(&e.path(), &out.join(&name))?;
        }
    }
    for e in fs::read_dir(&disc_game)? {
        let e = e?;
        if e.file_name() != "PARAM.SFO" {
            link(&e.path(), &game.join(e.file_name()))?;
        }
    }
    fs::copy(update.join("PARAM.SFO"), game.join("PARAM.SFO"))?;
    Ok(out.to_path_buf())
}

#[cfg(unix)]
fn link(source: &Path, dest: &Path) -> Result<()> {
    Ok(std::os::unix::fs::symlink(source, dest)?)
}

#[cfg(not(unix))]
fn link(_source: &Path, _dest: &Path) -> Result<()> {
    Err(invalid("The update VFS needs symbolic links."))
}

#[cfg(all(test, unix))]
pub mod tests {
    use super::{INSTALL_DIR, build_vfs, name_program, program, validate};
    use std::fs;

    #[must_use]
    pub fn sfo(fields: &[(&str, &str)]) -> Vec<u8> {
        let mut keys = Vec::new();
        let mut data = Vec::new();
        let mut index = Vec::new();
        for (k, v) in fields {
            let (ko, dof) = (keys.len(), data.len());
            keys.extend_from_slice(k.as_bytes());
            keys.push(0);
            data.extend_from_slice(v.as_bytes());
            data.push(0);
            let len = u32::try_from(v.len() + 1).unwrap();
            index.extend_from_slice(&u16::try_from(ko).unwrap().to_le_bytes());
            index.extend_from_slice(&0x0204u16.to_le_bytes());
            index.extend_from_slice(&len.to_le_bytes());
            index.extend_from_slice(&len.to_le_bytes());
            index.extend_from_slice(&u32::try_from(dof).unwrap().to_le_bytes());
        }
        let key_off = 20 + index.len();
        let data_off = key_off + keys.len();
        let mut d = b"\0PSF".to_vec();
        d.extend_from_slice(&0x101u32.to_le_bytes());
        d.extend_from_slice(&u32::try_from(key_off).unwrap().to_le_bytes());
        d.extend_from_slice(&u32::try_from(data_off).unwrap().to_le_bytes());
        d.extend_from_slice(&u32::try_from(fields.len()).unwrap().to_le_bytes());
        d.extend(index);
        d.extend(keys);
        d.extend(data);
        d
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("aph-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn only_update_120_of_the_usa_game_passes() {
        let d = tmp("validate");
        fs::create_dir_all(d.join("USRDIR")).unwrap();
        for (title, ver, ok) in [
            ("BCUS98124", "01.20", true),
            ("BCUS98124", "01.00", false),
            ("BCES00511", "01.20", false),
        ] {
            fs::write(
                d.join("PARAM.SFO"),
                sfo(&[("APP_VER", ver), ("TITLE_ID", title)]),
            )
            .unwrap();
            assert_eq!(validate(&d).is_ok(), ok, "{title} {ver}");
        }
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_old_program_goes_only_once_the_new_one_is_there() {
        let d = tmp("program");
        let usrdir = d.join("USRDIR");
        fs::create_dir_all(&usrdir).unwrap();
        fs::write(usrdir.join("EBOOT.elf"), b"old").unwrap();
        let part = usrdir.join(".eboot-1-2.pending");
        assert!(name_program(&part, &d).is_err(), "there is no new one");
        assert_eq!(fs::read(program(&d).unwrap()).unwrap(), b"old");
        fs::write(&part, b"new").unwrap();
        name_program(&part, &d).unwrap();
        assert_eq!(fs::read(program(&d).unwrap()).unwrap(), b"new");
        assert_eq!(fs::read_dir(&usrdir).unwrap().count(), 1);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_vfs_links_the_disc_and_takes_the_updates_param_sfo() {
        let d = tmp("vfs");
        let (disc, hdd0, out) = (d.join("disc"), d.join("hdd0"), d.join("vfs"));
        fs::create_dir_all(disc.join("PS3_GAME/USRDIR/packed")).unwrap();
        fs::write(disc.join("PS3_GAME/PARAM.SFO"), b"disc").unwrap();
        fs::write(disc.join("PS3_DISC.SFB"), b"sfb").unwrap();
        let up = hdd0.join(INSTALL_DIR);
        fs::create_dir_all(up.join("USRDIR")).unwrap();
        let param = sfo(&[("APP_VER", "01.20"), ("TITLE_ID", "BCUS98124")]);
        fs::write(up.join("PARAM.SFO"), &param).unwrap();
        for _ in 0..2 {
            build_vfs(&disc, &hdd0, &out).unwrap();
        }
        assert_eq!(fs::read(out.join("PS3_GAME/PARAM.SFO")).unwrap(), param);
        assert!(out.join("PS3_GAME/USRDIR/packed").is_dir());
        assert_eq!(fs::read(out.join("PS3_DISC.SFB")).unwrap(), b"sfb");
        assert!(
            fs::symlink_metadata(out.join("PS3_GAME/USRDIR"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        fs::remove_dir_all(&d).unwrap();
    }
}
