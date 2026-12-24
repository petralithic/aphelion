//! Game version layout: owner profiles, the 1.20 update's private VFS and installed data.

use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Version {
    Disc100,
    Update120,
}

impl Version {
    /// The owner profile `name`, read only: the runner copies from it. `project` is Aphelion's
    /// data home (`profiles/NAME` for 1.20 and `legacy/1.00/profiles/NAME` since Aphelion plays
    /// only 1.20; `profiles/1.20/NAME` and `profiles/1.00/NAME` before the launcher moves them)
    /// or an old RACiT project (`user-data/racit/profiles/NAME`,
    /// `user-data/racit/versions/1.20/profiles/NAME`).
    pub fn profile(self, project: &Path, name: &str) -> PathBuf {
        if project.join("profiles").is_dir() {
            // As the launcher's `Home::profile`: the moved profile wins, and the old one only
            // when it alone exists (a stale `profiles/1.20` left beside moved ones is ignored).
            let flat = match self {
                Self::Update120 => project.join("profiles").join(name),
                Self::Disc100 => project.join("legacy/1.00/profiles").join(name),
            };
            let old = project.join("profiles").join(self.label()).join(name);
            return if !flat.exists() && old.exists() {
                old
            } else {
                flat
            };
        }
        project
            .join(match self {
                Self::Disc100 => "user-data/racit/profiles",
                Self::Update120 => "user-data/racit/versions/1.20/profiles",
            })
            .join(name)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Disc100 => "1.00",
            Self::Update120 => "1.20",
        }
    }

    pub fn elf(self, scratch: &Path) -> PathBuf {
        scratch.join(match self {
            Self::Disc100 => "acit1832/source/input/EBOOT.ELF",
            Self::Update120 => "update/EBOOT.ELF",
        })
    }
}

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
        let path = parent.join(format!(".aph-import-{}-{seq}", std::process::id()));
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

/// Brings forward installed disc data without replacing files already there.
pub fn import_installed_data(source: &Path, dest: &Path) -> io::Result<usize> {
    if !source.is_dir() {
        return Ok(0);
    }
    fs::create_dir_all(dest)?;
    let mut copied = 0;
    for e in fs::read_dir(source)? {
        let e = e?;
        let target = dest.join(e.file_name());
        let kind = e.file_type()?;
        if kind.is_dir() {
            if !target.exists() || target.is_dir() {
                copied += import_installed_data(&e.path(), &target)?;
            } else {
                return Err(io::Error::other(
                    "installed data directory conflicts with an existing file",
                ));
            }
        } else if kind.is_file() {
            copied += usize::from(copy_missing_file(&e.path(), &target)?);
        } else {
            return Err(io::Error::other(
                "installed data import expects ordinary files and directories",
            ));
        }
    }
    Ok(copied)
}

/// A string field from a PARAM.SFO.
pub fn sfo_string<'a>(bytes: &'a [u8], key: &str) -> &'a str {
    assert_eq!(&bytes[..4], b"\0PSF");
    let u32at = |p: usize| u32::from_le_bytes(bytes[p..p + 4].try_into().unwrap()) as usize;
    let keys = u32at(8);
    let data = u32at(12);
    for i in 0..u32at(16) {
        let p = 20 + i * 16;
        let k = keys + u16::from_le_bytes(bytes[p..p + 2].try_into().unwrap()) as usize;
        let end = k + bytes[k..].iter().position(|&b| b == 0).unwrap();
        if &bytes[k..end] == key.as_bytes() {
            let start = data + u32at(p + 12);
            let end = start + u32at(p + 4);
            return std::str::from_utf8(&bytes[start..end])
                .unwrap()
                .trim_end_matches('\0');
        }
    }
    panic!("missing update SFO field {key}");
}

fn copy_update_tree(source: &Path, dest: &Path, inputs: &mut Vec<PathBuf>) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    for e in fs::read_dir(source)? {
        let e = e?;
        let kind = e.file_type()?;
        let target = dest.join(e.file_name());
        if kind.is_dir() {
            copy_update_tree(&e.path(), &target, inputs)?;
        } else {
            if !kind.is_file() {
                return Err(io::Error::other("update input must be a regular file"));
            }
            let source = e.path();
            copy_missing_file(&source, &target)?;
            inputs.push(source);
        }
    }
    Ok(())
}

/// A copy-on-write clone of a directory tree (`cp -c -R`: APFS clones, no data copied).
fn clone_tree(source: &Path, dest: &Path) -> io::Result<()> {
    if dest.exists() {
        return Ok(());
    }
    let status = std::process::Command::new("cp")
        .arg("-c")
        .arg("-R")
        .arg(source)
        .arg(dest)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "cloning {} failed",
            source.display()
        )))
    }
}

fn link(source: &Path, dest: &Path) -> io::Result<()> {
    if let Ok(existing) = fs::symlink_metadata(dest) {
        if !existing.file_type().is_symlink() || fs::read_link(dest)? != source {
            return Err(io::Error::other(format!(
                "existing asset mapping differs: {}",
                dest.display()
            )));
        }
        return Ok(());
    }
    symlink(source, dest)
}

/// Builds the 1.20 run's private VFS in `out`: the disc's files linked, the update's PARAM.SFO
/// and USRDIR copied into a private HDD. Returns the VFS root and the update inputs to hash.
pub fn update_vfs(scratch: &Path, out: &Path) -> io::Result<(PathBuf, Vec<PathBuf>)> {
    let update = scratch.join("update");
    let bytes = fs::read(update.join("PARAM.SFO"))?;
    assert_eq!(sfo_string(&bytes, "APP_VER"), "01.20");
    assert_eq!(sfo_string(&bytes, "TITLE_ID"), "BCUS98124");
    let vfs = out.join("vfs");
    let game = vfs.join("PS3_GAME");
    fs::create_dir_all(&game)?;
    let disc = scratch.join("game");
    for e in fs::read_dir(&disc)? {
        let e = e?;
        if e.file_name() == "cache" {
            // /dev_hdd1 (the game's HDD cache) maps to <vfs>/cache and the game writes it: each
            // run gets its own APFS clone of the seed, so a crashed run can't leave a broken
            // cache for the next one or change the game-data folder.
            clone_tree(&e.path(), &vfs.join("cache"))?;
        } else if e.file_name() != "PS3_GAME" {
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
    let install = out.join("hdd0/game/BCUS98124");
    fs::create_dir_all(&install)?;
    copy_missing_file(&update.join("PARAM.SFO"), &install.join("PARAM.SFO"))?;
    let mut inputs = vec![update.join("EBOOT.ELF"), update.join("PARAM.SFO")];
    copy_update_tree(&update.join("USRDIR"), &install.join("USRDIR"), &mut inputs)?;
    inputs.sort();
    fs::write(
        out.join("version.txt"),
        "update 01.20 ELF and PARAM.SFO; separate HDD update assets; base disc assets referenced without copying\n",
    )?;
    Ok((vfs, inputs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_racit_project_keeps_its_racit_folders() {
        let project = Path::new("/nonexistent/rccit-recomp");
        assert_eq!(
            Version::Update120.profile(project, "default"),
            project.join("user-data/racit/versions/1.20/profiles/default")
        );
        assert_eq!(
            Version::Disc100.profile(project, "default"),
            project.join("user-data/racit/profiles/default")
        );
    }
}
