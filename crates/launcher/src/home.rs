//! Aphelion's data home (or `APHELION_HOME`): `~/Library/Application Support/Aphelion` on macOS,
//! `%APPDATA%\Aphelion` on Windows, `$XDG_DATA_HOME/aphelion` (`~/.local/share/aphelion`) on Linux.
//!
//! - `aphelion.toml`: `game_data = "DIR"`, the folder with the player's game data (the disc's
//!   `game/`, the update's `update/`, the keyboard-menu archive and the
//!   Vulkan driver manifest). Large game data stays where it is and is referenced from here.
//! - `profiles/NAME`: saves, settings, shader caches and logs, one folder per profile.
//!   `profiles/IMPORTED.txt` says where imported ones came from.
//! - `builds/{latest,previous}/acit`: the play builds (`install-build`). The file keeps the game's process name, which game checks look for.
//! - `builds/release`: an unpacked Mac release folder for `--release` (`install-release`).
//! - `legacy/1.00`: profiles and builds of the disc version from before Aphelion played only
//!   update 1.20, set aside untouched by [`Home::load`]'s one-time move.

use crate::session;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const CONFIG: &str = "aphelion.toml";

pub fn root() -> PathBuf {
    match env::var_os("APHELION_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => default_root(),
    }
}

#[cfg(target_os = "macos")]
fn default_root() -> PathBuf {
    PathBuf::from(env::var_os("HOME").expect("HOME is set"))
        .join("Library/Application Support/Aphelion")
}

#[cfg(windows)]
fn default_root() -> PathBuf {
    let appdata = env::var_os("APPDATA")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(|u| PathBuf::from(u).join("AppData\\Roaming")))
        .expect("APPDATA is set");
    appdata.join("Aphelion")
}

#[cfg(all(unix, not(target_os = "macos")))]
fn default_root() -> PathBuf {
    // XDG: an absolute $XDG_DATA_HOME, else ~/.local/share.
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|d| d.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("HOME").expect("HOME is set")).join(".local/share")
        })
        .join("aphelion")
}

pub struct Home {
    pub root: PathBuf,
    pub game_data: PathBuf,
}

impl Home {
    pub fn load() -> io::Result<Home> {
        let root = root();
        let path = root.join(CONFIG);
        let text = fs::read_to_string(&path).map_err(|e| {
            io::Error::other(format!(
                "no configuration at {} ({e}); run `aphelion setup --game-data DIR` first",
                path.display()
            ))
        })?;
        let game_data = value(&text, "game_data")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other(format!("{} has no game_data", path.display())))?;
        let home = Home { root, game_data };
        if let Err(e) = home.flatten_versions() {
            eprintln!(
                "Aphelion: couldn't move the old version folders yet ({e}); using them as they are."
            );
        }
        Ok(home)
    }

    pub fn profile(&self, name: &str) -> PathBuf {
        let flat = self.root.join("profiles").join(name);
        let old = self.root.join("profiles/1.20").join(name);
        if !flat.exists() && old.exists() {
            old
        } else {
            flat
        }
    }

    /// `builds/SLOT/acit` (`acit.exe`), SLOT `latest` or `previous`.
    pub fn build(&self, slot: &str) -> PathBuf {
        self.builds().join(slot).join(crate::os::game_exe())
    }

    pub fn builds(&self) -> PathBuf {
        let old = self.root.join("builds/1.20");
        if old.is_dir() {
            old
        } else {
            self.root.join("builds")
        }
    }

    /// One-time move from the layout with a folder per game version: `profiles/1.20/NAME` to
    /// `profiles/NAME` and `builds/1.20/SLOT` to `builds/SLOT`, and the disc version's
    /// `profiles/1.00` and `builds/1.00` to `legacy/1.00/`. Renames only, nothing is copied or
    /// deleted, and only while no 1.20 profile is running; until then the old folders are used
    /// in place.
    fn flatten_versions(&self) -> io::Result<()> {
        let old_profiles = self.root.join("profiles/1.20");
        let old_builds = self.root.join("builds/1.20");
        if !old_profiles.is_dir() && !old_builds.is_dir() {
            return Ok(());
        }
        let mut names = Vec::new();
        let mut locks = Vec::new();
        if old_profiles.is_dir() {
            for entry in fs::read_dir(&old_profiles)? {
                let entry = entry?;
                let name = entry.file_name();
                if self.root.join("profiles").join(&name).exists() {
                    return Err(io::Error::other(format!(
                        "profiles/{} exists in both layouts",
                        name.to_string_lossy()
                    )));
                }
                let lock = entry.path().join("session.lock");
                if lock.exists() {
                    let file = fs::File::open(&lock)?;
                    if !session::try_lock(&file) {
                        return Err(io::Error::other("a profile is running"));
                    }
                    locks.push(file);
                }
                names.push(name);
            }
        }
        let legacy = self.root.join("legacy/1.00");
        for (old, new) in [("profiles/1.00", "profiles"), ("builds/1.00", "builds")] {
            let old = self.root.join(old);
            if old.is_dir() {
                fs::create_dir_all(&legacy)?;
                fs::rename(&old, legacy.join(new))?;
            }
        }
        for name in &names {
            fs::rename(
                old_profiles.join(name),
                self.root.join("profiles").join(name),
            )?;
        }
        if old_profiles.is_dir() {
            fs::remove_dir(&old_profiles)?;
        }
        if old_builds.is_dir() {
            for entry in fs::read_dir(&old_builds)? {
                let entry = entry?;
                let dest = self.root.join("builds").join(entry.file_name());
                if !dest.exists() {
                    fs::rename(entry.path(), dest)?;
                }
            }
            fs::remove_dir(&old_builds)?;
        }
        drop(locks);
        println!(
            "Aphelion plays update 1.20 only now: moved its profiles to {} and set the disc version's aside in {}.",
            self.root.join("profiles").display(),
            legacy.display()
        );
        Ok(())
    }

    pub fn release(&self) -> PathBuf {
        self.root.join("builds/release")
    }
}

/// The string value of `key = "value"` in a flat TOML file (comments and blank lines skipped).
pub fn value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.trim();
        if line.starts_with('#') {
            return None;
        }
        let (k, v) = line.split_once('=')?;
        let v = v.trim();
        (k.trim() == key && v.len() >= 2 && v.starts_with('"') && v.ends_with('"')).then(|| {
            v[1..v.len() - 1]
                .replace("\\\"", "\"")
                .replace("\\\\", "\\")
        })
    })
}

/// `aphelion setup --game-data DIR`: writes aphelion.toml.
pub fn setup(args: &[OsString]) -> io::Result<()> {
    let [flag, dir] = args else {
        return Err(io::Error::other("usage: aphelion setup --game-data DIR"));
    };
    if flag != "--game-data" {
        return Err(io::Error::other("usage: aphelion setup --game-data DIR"));
    }
    let dir = crate::os::canonical(Path::new(dir))?;
    if !dir.join("game/PS3_GAME/PARAM.SFO").is_file() {
        return Err(io::Error::other(format!(
            "{} has no game/PS3_GAME/PARAM.SFO",
            dir.display()
        )));
    }
    let text = dir
        .to_str()
        .ok_or_else(|| io::Error::other("the game data path must be UTF-8"))?;
    let root = root();
    fs::create_dir_all(&root)?;
    let config = format!(
        "# Aphelion's configuration (aphelion setup). Game data is referenced here, never copied.\ngame_data = \"{}\"\n",
        text.replace('\\', "\\\\").replace('"', "\\\"")
    );
    fs::write(root.join(CONFIG), config)?;
    println!(
        "Game data: {}\nConfiguration: {}",
        dir.display(),
        root.join(CONFIG).display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Home, value};
    use std::fs;

    /// A Crack in Time keeps the folders it had before there were more games.
    #[test]
    fn a_players_profile_and_builds_stay_where_they_are() {
        let root = std::env::temp_dir().join(format!("aph-home-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let exe = crate::os::game_exe();
        let files = [
            "profiles/default/settings.txt".to_string(),
            "profiles/default/hdd0/home/00000001/savedata/BCUS98124_SAVE_0/GAME.SAV".into(),
            format!("builds/latest/{exe}"),
            format!("builds/previous/{exe}"),
        ];
        for f in &files {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, f).unwrap();
        }
        let home = Home {
            game_data: root.join("game-data"),
            root: root.clone(),
        };
        home.flatten_versions().unwrap();
        assert_eq!(home.profile("default"), root.join("profiles/default"));
        for slot in ["latest", "previous"] {
            assert_eq!(home.build(slot), root.join("builds").join(slot).join(&exe));
        }
        for f in &files {
            assert_eq!(&fs::read_to_string(root.join(f)).unwrap(), f);
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_quoted_values() {
        let text = "# c\ngame_data = \"/a b/\\\"q\\\"\"\nother = 1\n";
        assert_eq!(value(text, "game_data").as_deref(), Some("/a b/\"q\""));
        assert_eq!(value(text, "other"), None);
        assert_eq!(value("# game_data = \"x\"", "game_data"), None);
    }
}
