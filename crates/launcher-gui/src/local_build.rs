//! The builds of A Crack in Time that `local-build` (src/bin) puts into a launcher, and the way back
//! from them. In both programs.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub type Res<T> = Result<T, String>;

const EXE: &str = std::env::consts::EXE_SUFFIX;
/// In a build's folder: it is one of these (`build_step.rs` reads it).
pub const MARK: &str = "local.txt";
/// In the launcher's folder: a copy of each build, and what was there before the first.
pub const KEPT: &str = "local-builds";
/// In [`KEPT`]: the backup made when Play still started another build.
pub const BEFORE: &str = "before.txt";
/// The entry in the list of mods.
pub const MOD: &str = "mods/local-build";

pub fn game() -> String {
    format!("ACIT{EXE}")
}

pub fn at<T>(p: &Path, r: io::Result<T>) -> Res<T> {
    r.map_err(|e| format!("{}: {e}", p.display()))
}

/// The folders of `builds/` the launcher can start: number, folder.
pub fn builds(root: &Path) -> Vec<(u32, PathBuf)> {
    let mut all: Vec<_> = fs::read_dir(root.join("builds"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let v = name
                .strip_prefix('v')?
                .strip_suffix("-u120")?
                .parse()
                .ok()?;
            e.path().join(game()).is_file().then(|| (v, e.path()))
        })
        .collect();
    all.sort();
    all
}

/// `from` copied to `to`, a file or a folder with all in it, and read back.
pub fn copy(from: &Path, to: &Path) -> Res<()> {
    if from.is_dir() {
        at(to, fs::create_dir_all(to))?;
        for e in at(from, fs::read_dir(from))? {
            let e = at(from, e)?;
            copy(&e.path(), &to.join(e.file_name()))?;
        }
        return Ok(());
    }
    at(from, fs::copy(from, to))?;
    if at(from, fs::read(from))? == at(to, fs::read(to))? {
        Ok(())
    } else {
        Err(format!("The copy {} isn't right.", to.display()))
    }
}

/// The build Play starts after [`back`], if there is one.
pub fn before(root: &Path) -> Option<u32> {
    let mut all = builds(root).into_iter().rev();
    all.find(|b| !b.1.join(MARK).is_file()).map(|b| b.0)
}

/// Takes every local build out of `builds/`, so Play starts the build before them, with its shader
/// caches. The caller makes sure that the game doesn't run.
pub fn back(root: &Path) -> Res<String> {
    let Some(next) = before(root) else {
        return Err("There is no other build Play could start.".into());
    };
    let mut ours = builds(root);
    ours.retain(|b| b.1.join(MARK).is_file());
    let kept = root.join(KEPT);
    let backup = fs::read_to_string(kept.join(BEFORE));
    if ours.is_empty() && backup.is_err() {
        return Err(format!("No local build is in use: Play starts v{next}."));
    }
    let played = ours.last().is_some_and(|b| b.0 > next);
    for (v, b) in &ours {
        // Out of the launcher's sight in one step, then gone.
        let old = root.join(format!("builds/.v{v}-u120.old"));
        let _ = fs::remove_dir_all(&old);
        at(b, fs::rename(b, &old))?;
        let _ = fs::remove_dir_all(&old);
    }
    let _ = fs::remove_dir_all(root.join(MOD));
    // The other build's shader caches, so it doesn't make them again.
    let mut caches = "";
    if let Ok(backup) = backup {
        let (now, then) = (
            root.join("data/cache"),
            kept.join(backup.trim()).join("data/cache"),
        );
        let aside = root.join("data/cache.local");
        let _ = fs::remove_dir_all(&aside);
        if played && then.is_dir() && fs::rename(&now, &aside).is_ok() {
            if copy(&then, &now).is_ok() {
                let _ = fs::remove_dir_all(&aside);
                caches = " Its shader caches are back too.";
            } else {
                let _ = fs::remove_dir_all(&now);
                let _ = fs::rename(&aside, &now);
            }
        }
        let _ = fs::remove_file(kept.join(BEFORE));
    }
    Ok(format!(
        "Play starts build v{} again.{caches} Saves and settings stay as they are now; the copies and the local builds stay in {}.",
        next,
        kept.display()
    ))
}
