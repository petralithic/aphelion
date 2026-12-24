//! Update 1.20, the only version Aphelion plays. The player's PS3 downloads it for the 1.00 disc
//! and installs it to `/dev_hdd0/game/BCUS98124` (`PARAM.SFO` and `USRDIR`); the Android
//! launcher copies that folder into its own `dev_hdd0`. The game then runs from a VFS that
//! links the disc's files and takes `PS3_GAME/PARAM.SFO` from the update, as the desktop
//! launcher's `versions::update_vfs` does.

use std::fs;
use std::path::{Path, PathBuf};

use crate::game_import::sfo_field;
use crate::{Result, invalid};

/// Where the update is installed, under `dev_hdd0`.
pub const INSTALL_DIR: &str = "game/BCUS98124";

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
    if title.as_deref() != Some("BCUS98124") {
        return Err(invalid(format!(
            "This update is for {}, not A Crack in Time (BCUS98124).",
            title.as_deref().unwrap_or("another game")
        )));
    }
    if version.as_deref() != Some("01.20") {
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
mod tests {
    use super::{INSTALL_DIR, build_vfs, validate};
    use std::fs;

    fn sfo(fields: &[(&str, &str)]) -> Vec<u8> {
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
