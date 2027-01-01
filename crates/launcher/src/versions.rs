//! The game Aphelion plays, NA BCUS98124 with update 1.20: its executable in the game data
//! and the update's private VFS.

use crate::os::symlink;
use aphelion_games::ACIT_UPDATE;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The game's executable in the game data: update 1.20, the one version Aphelion plays.
pub fn elf(game_data: &Path) -> PathBuf {
    game_data.join("update/EBOOT.ELF")
}

/// SHA-256 of the update's executable, checked before every launch.
pub const ELF_SHA256: &str = aphelion_games::ACIT.program_sha256;

/// Copies `source` to `target` unless `target` exists, publishing the finished copy with a
/// hard link so a file created at the same time is never replaced. True if it copied.
pub fn copy_missing_file(source: &Path, target: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(target) {
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = target.parent().unwrap();
    let staging = loop {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".aphelion-import-{}-{seq}", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => break path,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let published =
        fs::copy(source, &staging).and_then(|_| match fs::hard_link(&staging, target) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(e),
        });
    let cleanup = fs::remove_file(staging);
    published.and_then(|copied| cleanup.map(|()| copied))
}

/// A string field from a PARAM.SFO, or None if the file isn't one or lacks the field.
pub fn sfo_string<'a>(bytes: &'a [u8], key: &str) -> Option<&'a str> {
    if bytes.get(..4)? != b"\0PSF" {
        return None;
    }
    let u32at = |p: usize| -> Option<usize> {
        Some(u32::from_le_bytes(bytes.get(p..p + 4)?.try_into().ok()?) as usize)
    };
    let keys = u32at(8)?;
    let data = u32at(12)?;
    for i in 0..u32at(16)? {
        let p = 20 + i * 16;
        let k = keys + u16::from_le_bytes(bytes.get(p..p + 2)?.try_into().ok()?) as usize;
        let end = k + bytes.get(k..)?.iter().position(|&b| b == 0)?;
        if &bytes[k..end] == key.as_bytes() {
            let start = data + u32at(p + 12)?;
            let end = start + u32at(p + 4)?;
            return std::str::from_utf8(bytes.get(start..end)?)
                .ok()
                .map(|s| s.trim_end_matches('\0'));
        }
    }
    None
}

/// True if `game_data/update/PARAM.SFO` is BCUS98124's update 1.20.
pub fn is_update_120(game_data: &Path) -> io::Result<bool> {
    let bytes = fs::read(game_data.join("update/PARAM.SFO"))?;
    Ok(sfo_string(&bytes, "TITLE_ID") == Some(ACIT_UPDATE.title_id)
        && sfo_string(&bytes, "APP_VER") == Some(ACIT_UPDATE.app_ver))
}

fn copy_update_tree(source: &Path, dest: &Path) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    for e in fs::read_dir(source)? {
        let e = e?;
        let kind = e.file_type()?;
        let target = dest.join(e.file_name());
        if kind.is_dir() {
            copy_update_tree(&e.path(), &target)?;
        } else {
            if !kind.is_file() {
                return Err(io::Error::other("update input must be a regular file"));
            }
            copy_missing_file(&e.path(), &target)?;
        }
    }
    Ok(())
}

fn link(source: &Path, dest: &Path) -> io::Result<()> {
    if let Ok(existing) = fs::symlink_metadata(dest) {
        if existing.file_type().is_symlink() && fs::read_link(dest)? == source {
            return Ok(());
        }
        if !cfg!(windows) {
            return Err(io::Error::other(format!(
                "existing asset mapping differs: {}",
                dest.display()
            )));
        }
        // Windows' fallbacks (a junction, or a copy of a small file) don't read back as the
        // same link: make them again. remove_dir takes only the junction, never its target.
        // A junction reads back as a symlink, not a folder, yet only remove_dir deletes it.
        #[cfg(windows)]
        let folder = {
            use std::os::windows::fs::FileTypeExt;
            existing.is_dir() || existing.file_type().is_symlink_dir()
        };
        #[cfg(not(windows))]
        let folder = existing.is_dir();
        if folder {
            fs::remove_dir(dest)?;
        } else {
            fs::remove_file(dest)?;
        }
    }
    symlink(source, dest)
}

/// Makes `cache` a folder of the profile's own. Older versions linked it to the game data's, so
/// every profile wrote to one cache; the link goes, and what it leads to stays.
fn own_cache(cache: &Path) -> io::Result<()> {
    // A junction reads as a symlink too.
    if fs::symlink_metadata(cache).is_ok_and(|m| m.file_type().is_symlink()) {
        if cfg!(windows) {
            fs::remove_dir(cache)?;
        } else {
            fs::remove_file(cache)?;
        }
    }
    fs::create_dir_all(cache)
}

/// Builds the 1.20 profile's VFS in `out`: the disc's files linked, the update's PARAM.SFO and
/// USRDIR copied into the profile's HDD. Returns the VFS root.
pub fn update_vfs(game_data: &Path, out: &Path) -> io::Result<PathBuf> {
    if !is_update_120(game_data)? {
        return Err(io::Error::other(
            "expected actual BCUS98124 update 1.20 assets",
        ));
    }
    let update = game_data.join("update");
    let vfs = out.join("vfs");
    let game = vfs.join("PS3_GAME");
    fs::create_dir_all(&game)?;
    let disc = game_data.join("game");
    own_cache(&vfs.join("cache"))?;
    for e in fs::read_dir(&disc)? {
        let e = e?;
        // /dev_hdd1 (the game's writable HDD cache) is <vfs>/cache: each profile keeps its own,
        // never a link to a `cache` folder in the game data.
        if e.file_name() != "PS3_GAME" && e.file_name() != "cache" {
            link(&e.path(), &vfs.join(e.file_name()))?;
        }
    }
    for e in fs::read_dir(disc.join("PS3_GAME"))? {
        let e = e?;
        if e.file_name() != "PARAM.SFO" {
            link(&e.path(), &game.join(e.file_name()))?;
        }
    }
    copy_missing_file(&update.join("PARAM.SFO"), &game.join("PARAM.SFO"))?;
    let install = out.join(format!("hdd0/{}", ACIT_UPDATE.install_dir));
    fs::create_dir_all(&install)?;
    copy_missing_file(&update.join("PARAM.SFO"), &install.join("PARAM.SFO"))?;
    copy_update_tree(&update.join("USRDIR"), &install.join("USRDIR"))?;
    fs::write(
        out.join("version.txt"),
        "actual update01.20 ELF and PARAM.SFO; separate HDD update assets; base disc assets referenced without copying\n",
    )?;
    Ok(vfs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sfo(fields: &[(&str, &str)]) -> Vec<u8> {
        let mut keys = Vec::new();
        let mut data = Vec::new();
        let mut index = Vec::new();
        for (k, v) in fields {
            let key_off = keys.len() as u16;
            keys.extend_from_slice(k.as_bytes());
            keys.push(0);
            let data_off = data.len() as u32;
            data.extend_from_slice(v.as_bytes());
            data.push(0);
            index.extend_from_slice(&key_off.to_le_bytes());
            index.extend_from_slice(&0x0204u16.to_le_bytes());
            index.extend_from_slice(&(v.len() as u32 + 1).to_le_bytes());
            index.extend_from_slice(&(v.len() as u32 + 1).to_le_bytes());
            index.extend_from_slice(&data_off.to_le_bytes());
        }
        let keys_at = 20 + index.len() as u32;
        let data_at = keys_at + keys.len() as u32;
        let mut out = b"\0PSF".to_vec();
        out.extend_from_slice(&0x0101u32.to_le_bytes());
        out.extend_from_slice(&keys_at.to_le_bytes());
        out.extend_from_slice(&data_at.to_le_bytes());
        out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        out.extend(index);
        out.extend(keys);
        out.extend(data);
        out
    }

    #[cfg(unix)]
    #[test]
    fn a_cache_linked_to_the_game_data_becomes_the_profiles_own() {
        let d = std::env::temp_dir().join(format!("aphelion-cache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let (shared, cache) = (d.join("game/cache"), d.join("vfs/cache"));
        fs::create_dir_all(&shared).unwrap();
        fs::create_dir_all(d.join("vfs")).unwrap();
        fs::write(shared.join("f"), "x").unwrap();
        std::os::unix::fs::symlink(&shared, &cache).unwrap();
        own_cache(&cache).unwrap();
        assert!(fs::symlink_metadata(&cache).unwrap().is_dir());
        assert!(shared.join("f").is_file(), "what it led to stays");
        fs::write(cache.join("mine"), "x").unwrap();
        own_cache(&cache).unwrap();
        assert!(cache.join("mine").is_file());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn reads_sfo_fields() {
        let bytes = sfo(&[("APP_VER", "01.20"), ("TITLE_ID", "BCUS98124")]);
        assert_eq!(sfo_string(&bytes, "APP_VER"), Some("01.20"));
        assert_eq!(sfo_string(&bytes, "TITLE_ID"), Some("BCUS98124"));
        assert_eq!(sfo_string(&bytes, "MISSING"), None);
        assert_eq!(sfo_string(b"nope", "APP_VER"), None);
        assert_eq!(sfo_string(&bytes[..30], "TITLE_ID"), None);
    }
}
