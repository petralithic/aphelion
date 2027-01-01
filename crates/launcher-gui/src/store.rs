//! The launcher's data: where everything lives, the settings file, the game, builds and
//! updates, mods, saves, logs, and starting the game.
//!
//! ```text
//! <launcher folder>
//!   Aphelion.app / .exe  the launcher (profile.rs)
//!   launcher.ini              the launcher's own options
//!   builds/v65/               ACIT (+ README.txt, version.txt) per installed build
//!   builds/vNN-u120/local.txt one of our own, put in by `local-build` (src/bin); local-builds/
//!                             has its copy and the backups
//!   builds/release.txt        the release last installed through the launcher
//!   .update/                  a release being downloaded and unpacked; removed after
//!   data/settings.txt         game settings: NAME=value; the in-game menu and the launcher
//!                             both edit it
//!   data/dev_hdd0/            the PS3 hard drive; saves in home/00000001/savedata
//!   data/cache/               shader and pipeline caches
//!   data/log.txt              the last session's log; earlier ones in data/logs/
//!   data/sync/                save sync's pairing; saves it replaced in data/save-backups/
//!   data/EBOOT.elf            the disc's program, opened (one beside its EBOOT.BIN works too)
//!   data/dev_hdd1/            the game's own cache, unless it is in game/
//!   data/levels-checked.txt   the levels already checked in a folder of the player's
//!   data/update/              update 1.20 (PARAM.SFO, USRDIR, EBOOT.elf)
//!   data/libsre.prx           the firmware library `aphelion build` lifts with the game
//!   game/                     the game, when it was copied in (else GAME= points at a folder of
//!                             the player's, which is only read)
//!   mods/<id>/mod.json        mods: files/ mirrors the game folder (PS3_GAME/USRDIR/...)
//!   backups/                  save backups, one per Play
//!   nexus/, tod/, qfb/        another game's data, game, builds, mods and backups, from when
//!                             its files are first added
//! ```

use crate::profile::GameProfile;
use crate::settings_file::SettingsFile;
use std::path::{Path, PathBuf};

#[derive(Clone, Default, Debug)]
pub struct GameInfo {
    pub ok: bool,
    /// The right game, but no decrypted EBOOT.elf yet.
    pub need_decrypt: bool,
    /// Played from a folder the player chose, not from the launcher's own copy.
    pub picked: bool,
    /// "Ready", or what is wrong.
    pub status: String,
    /// The folder holding `PS3_GAME`.
    pub root: PathBuf,
    pub title: String,
    pub title_id: String,
    pub app_ver: String,
}

#[derive(Clone, Default, Debug)]
pub struct ModInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    /// Why it can't be used, or empty.
    pub problem: String,
    pub dir: PathBuf,
    /// A files/ folder to overlay.
    pub has_files: bool,
    /// mod.json "code": the code mod built into the game it turns on, if any.
    pub code: Option<String>,
    /// mod.json "settings".
    pub settings: Vec<(String, String)>,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct BuildInfo {
    pub version: u32,
    /// builds/vNN-u120: made from update 1.20's EBOOT.elf.
    pub update120: bool,
    pub dir: PathBuf,
    pub notes_first_line: String,
}

impl BuildInfo {
    /// Built on this computer, so for its processor; a release's build has a lower number.
    pub const fn made_here(&self) -> bool {
        self.version >= crate::build_step::FIRST_VERSION
    }

    pub fn shader_tag(&self) -> String {
        if self.version == 0 {
            String::new()
        } else {
            format!(
                "v{}{}",
                self.version,
                if self.update120 { "-u120" } else { "" }
            )
        }
    }
}

#[derive(Clone, Default, Debug)]
pub struct ReleaseInfo {
    /// v0.9, its title, its text, its page on GitHub.
    pub tag: String,
    pub name: String,
    pub notes: String,
    pub page: String,
    /// The launcher .zip; empty = the release has none for this system.
    pub asset: String,
    pub url: String,
    pub sha256: String,
    /// What it has instead, for the message.
    pub other_assets: String,
    pub size: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShaderStatus {
    Ready,
    None,
    Never,
    Driver,
    Build,
}

/// A finished job's outcome: Ok(summary shown to the player) or Err(what went wrong).
pub type Outcome = Result<String, String>;

pub struct Store {
    pub root: PathBuf,
    pub prof: &'static GameProfile,
    pub settings: SettingsFile,
    pub ini: SettingsFile,
    /// The build folder the last launch ran from.
    pub launched_dir: PathBuf,
    /// This launch's benchmark result file (`APH_BENCHMARK_RESULT`), empty before one.
    pub bench_result: PathBuf,
}

/// A job off the window's thread works on a copy, handed back when it ends.
impl Clone for Store {
    fn clone(&self) -> Self {
        Self {
            root: self.root.clone(),
            prof: self.prof,
            settings: self.settings.clone(),
            ini: self.ini.clone(),
            launched_dir: self.launched_dir.clone(),
            bench_result: self.bench_result.clone(),
        }
    }
}

mod imp;
#[allow(unused_imports)]
pub use imp::*;

impl Store {
    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }
    pub fn hdd(&self) -> PathBuf {
        self.data().join("dev_hdd0")
    }
    pub fn saves(&self) -> PathBuf {
        self.hdd().join("home").join("00000001").join("savedata")
    }
    pub fn cache(&self) -> PathBuf {
        self.data().join("cache")
    }
    pub fn log(&self) -> PathBuf {
        self.data().join("log.txt")
    }
    /// Held by the game while it runs (playing.rs).
    pub fn playing_lock(&self) -> PathBuf {
        self.data().join("playing.lock")
    }
    pub fn logs(&self) -> PathBuf {
        self.data().join("logs")
    }
    pub fn builds_dir(&self) -> PathBuf {
        self.root.join("builds")
    }
    pub fn mods_dir(&self) -> PathBuf {
        self.root.join("mods")
    }
    pub fn backups(&self) -> PathBuf {
        self.root.join("backups")
    }
    pub fn game_copy(&self) -> PathBuf {
        self.root.join("game")
    }
    /// The disc's program, opened: ours, never put into the player's folder.
    pub fn own_elf(&self) -> PathBuf {
        self.data().join("EBOOT.elf")
    }
    /// The levels checked in a folder that is the player's.
    pub fn level_record(&self) -> PathBuf {
        self.data().join("levels-checked.txt")
    }
    pub fn update_dir(&self) -> PathBuf {
        self.data().join("update")
    }
    pub fn update_elf(&self) -> PathBuf {
        self.update_dir().join("EBOOT.elf")
    }
    /// Update 1.20's own game data; saves shared.
    pub fn hdd_update(&self) -> PathBuf {
        self.data().join("dev_hdd0_u120")
    }
    pub fn prepare_log(&self) -> PathBuf {
        self.data().join("prepare_log.txt")
    }
    /// The firmware library `aphelion build` needs beside the game (Set up step 4).
    pub fn libsre(&self) -> PathBuf {
        self.data().join("libsre.prx")
    }
    /// The launcher folder: the root, or its parent for a game in a folder of its own.
    pub fn launcher_dir(&self) -> PathBuf {
        if self.prof.folder.is_empty() {
            self.root.clone()
        } else {
            self.root
                .parent()
                .map_or_else(PathBuf::new, Path::to_path_buf)
        }
    }
}
