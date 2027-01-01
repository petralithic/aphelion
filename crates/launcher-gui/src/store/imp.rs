//! store.cpp, ported: the settings templates, the game and its import (disc image, EBOOT.elf,
//! update 1.20), the art, bringing over older installs and launchers, and the builds. Updates,
//! mods and saves, shader caches and starting the game are in the files beside this one.
#![allow(dead_code)]

use super::{BuildInfo, GameInfo, Outcome, Store};
use crate::profile::{ALL, ELF_120_SHA256, GameProfile, LAUNCHER_FILE};
use crate::settings_file::{SettingsFile, line_key, same_key};
use crate::util::{
    Progress, copy_tree, delete_tree, format_size, name_of, read_text, same_file, sha256_file,
    stamp_now, tree_size, trim, u8p, write_text_atomic,
};
use aphelion_files::disc_key::{self, DiscKey};
use aphelion_files::game_import::{self, OnStop, Pending, StageOptions};
use aphelion_files::iso::IsoImage;
use aphelion_files::level_check::Recorded;
use aphelion_files::zip::GameZip;
use aphelion_games::ACIT_UPDATE;
use aphelion_savesync::host;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A sync note that couldn't be made: the saves themselves are in place.
fn note_saves(said: &str) {
    if !said.is_empty() {
        eprintln!("save sync: {said}");
    }
}

mod launch;
mod mods;
mod release;
mod shaders;

// The screens use these; the allow goes once they do.
#[allow(unused_imports)]
pub use mods::{SaveLine, sanitize_id};
#[allow(unused_imports)]
pub use release::{
    compare_versions, fetch_latest_release, looks_like_macos_program, looks_like_program_head,
    looks_like_windows_program, plain_notes, release_asset_for, release_asset_here, release_part,
};
#[allow(unused_imports)]
pub use shaders::{merge_pipeline_list, merge_shader_cache};

const SETTINGS_TEMPLATE_REST: &str = "# NAME=value lines, the same names as a release's settings.txt. The launcher's\r\n\
# Settings screen and the in-game menu (F1) both edit this file; lines you add\r\n\
# by hand are kept.\r\n\
#\r\n\
# GAME = the folder that contains your disc dump's PS3_GAME folder (set by Import).\r\n\
# A relative GAME path starts in the launcher folder.\r\n";

/// ...and A Crack in Time's own.
const CUTSCENES: &str = "# --- Cutscenes ---\r\n\
APH_START_SKIPS_MOVIES=1\r\n\
APH_ALL_CUTSCENES_SKIPPABLE=1\r\n";

/// A new settings.txt.
fn new_settings(prof: &GameProfile, kind: &str) -> String {
    let own = if prof.has_setting("APH_START_SKIPS_MOVIES") {
        CUTSCENES
    } else {
        ""
    };
    format!(
        "# {}{kind} -- game settings\r\n{SETTINGS_TEMPLATE_REST}{own}",
        prof.full_name
    )
}

const INI_TEMPLATE: &str = "# Aphelion Launcher options (NAME=value)\r\n\
# Look for a new release on GitHub when the launcher opens (at most every 6 hours): 1 = yes\r\n\
check_updates=1\r\n\
# 1: saves sync with your other devices while the launcher is closed, once one is paired\r\n\
sync_in_background=1\r\n\
# The launcher once the game runs: close, hide or stay\r\n\
while_playing=close\r\n\
# Back up the saves each time Play is pressed: 1 = yes\r\n\
backup_on_play=1\r\n\
# How many save backups and old logs to keep\r\n\
keep_backups=8\r\n\
keep_logs=10\r\n";

/// The settings the launcher sets itself: never taken from settings.txt or a mod.
const LAUNCHER_OWNED: [&str; 12] = [
    "PS3_HDD0_ROOT",
    "PS3_HDD0_HOME_ROOT",
    "PS3_UPDATE_PARAM_SFO",
    "PS3_VFS_ROOT",
    "RSX_SHADER_CACHE",
    "RSX_PIPELINE_CACHE",
    "RSX_PIPELINE_LIST",
    "APH_SETTINGS_FILE",
    "APH_LOG_FILE",
    "APH_MODS",
    "APH_CODE_MODS",
    "APH_GAME_VERSION",
];

pub fn launcher_owned_key(k: &str) -> bool {
    LAUNCHER_OWNED.iter().any(|o| same_key(k, o))
}

const CACHE_FILES: [&str; 3] = ["shadercache.bin", "pipelinecache.bin", "pipelinelist.bin"];

/// Up to `max` bytes of a file, as they are; empty when it can't be read.
pub fn read_bytes(p: &Path, max: u64) -> Vec<u8> {
    let mut out = Vec::new();
    if let Ok(f) = File::open(p) {
        let _ = f.take(max).read_to_end(&mut out);
    }
    out
}

/// The readable entries of a folder; none when it can't be read.
pub fn entries(d: impl AsRef<Path>) -> Vec<fs::DirEntry> {
    fs::read_dir(d).map_or_else(|_| Vec::new(), |rd| rd.flatten().collect())
}

/// The number at the start of `s` (C's atoi: leading digits only, 0 for none).
pub fn atoi(s: &str) -> u32 {
    let s = s.trim_start();
    let digits: String = s.chars().take_while(char::is_ascii_digit).take(9).collect();
    digits.parse().unwrap_or(0)
}

/// A `PARAM.SFO`'s text values (`TITLE`, `TITLE_ID`, `APP_VER`...).
#[allow(clippy::many_single_char_names)] // the format's own field names, shortened
pub fn parse_sfo(d: &[u8]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if d.len() < 20 || !d.starts_with(b"\0PSF") {
        return out;
    }
    let le32 = |at: usize| u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]]) as usize;
    let le16 = |at: usize| u16::from_le_bytes([d[at], d[at + 1]]) as usize;
    let (keys, vals, n) = (le32(8), le32(12), le32(16));
    for i in 0..n {
        let e = 20 + i * 16;
        if e + 16 > d.len() {
            break;
        }
        let ko = keys + le16(e);
        let fmt = le16(e + 2);
        let len = le32(e + 4);
        let vo = vals + le32(e + 12);
        if ko >= d.len() || vo + len > d.len() {
            continue;
        }
        let kend = d[ko..]
            .iter()
            .position(|&c| c == 0)
            .map_or(d.len(), |p| ko + p);
        let k = String::from_utf8_lossy(&d[ko..kend]).into_owned();
        if fmt == 0x0204 || fmt == 0x0004 {
            let mut v = &d[vo..vo + len];
            while let [rest @ .., 0] = v {
                v = rest;
            }
            out.insert(k, String::from_utf8_lossy(v).into_owned());
        }
    }
    out
}

pub fn read_sfo(p: &Path) -> BTreeMap<String, String> {
    parse_sfo(&read_bytes(p, 1 << 20))
}

pub fn sfo_get(m: &BTreeMap<String, String>, k: &str) -> String {
    m.get(k).cloned().unwrap_or_default()
}

/// `ACIT_v65`, `v65`, `65` -> 65.
pub fn version_of_name(name: &str) -> u32 {
    let b = name.as_bytes();
    for i in 0..b.len() {
        if (b[i] == b'v' || b[i] == b'V') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            return atoi(&name[i + 1..]);
        }
    }
    if b.first().is_some_and(u8::is_ascii_digit) {
        atoi(name)
    } else {
        0
    }
}

/// Which version's decrypted program a file is, by its SHA-256: update 1.20's (120), a disc's
/// (100), or neither.
pub fn program_version(elf: &Path) -> Option<u32> {
    let sum = sha256_file(elf, None);
    if sum == ELF_120_SHA256 {
        return Some(120);
    }
    ALL.iter()
        .flat_map(|p| p.discs)
        .any(|d| sum == d.elf_sha256)
        .then_some(100)
}

/// The game that is built from this opened program of its disc, by its SHA-256. A Crack in Time
/// isn't: it is built from its update's.
pub fn program_game(elf: &Path) -> Option<&'static GameProfile> {
    let sum = sha256_file(elf, None);
    ALL.into_iter()
        .find(|p| p.game.update.is_none() && p.discs.iter().any(|d| sum == d.elf_sha256))
}

/// The bytes only: `fs::copy` would make the copy read-only when the original is.
fn copy_bytes(from: &Path, to: &Path) -> std::io::Result<()> {
    std::io::copy(&mut File::open(from)?, &mut File::create(to)?).map(|_| ())
}

/// `elf` is the program with this SHA-256. The screens ask often, so an unchanged file (size
/// and time) is hashed once.
fn is_program(elf: &Path, sha256: &str) -> bool {
    type Seen = BTreeMap<PathBuf, (u64, std::time::SystemTime, String)>;
    static SEEN: Mutex<Seen> = Mutex::new(BTreeMap::new());
    let Ok(m) = fs::metadata(elf) else {
        return false;
    };
    let Ok(mtime) = m.modified() else {
        return sha256_file(elf, None) == sha256;
    };
    let mut seen = SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((len, t, sum)) = seen.get(elf)
        && *len == m.len()
        && *t == mtime
    {
        return sum == sha256;
    }
    let sum = sha256_file(elf, None);
    let ok = sum == sha256;
    seen.insert(elf.to_path_buf(), (m.len(), mtime, sum));
    ok
}

/// The 1.20 build's own copy of the disc's installed data: a clone where the disk can (APFS),
/// so each version writes its own.
fn clone_file(from: &Path, to: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        if let (Ok(a), Ok(b)) = (
            std::ffi::CString::new(from.as_os_str().as_bytes()),
            std::ffi::CString::new(to.as_os_str().as_bytes()),
        ) {
            // SAFETY: two NUL-terminated paths; clonefile only reads them.
            if unsafe { libc::clonefile(a.as_ptr(), b.as_ptr(), 0) } == 0 {
                return true;
            }
        }
    }
    !to.exists() && fs::copy(from, to).is_ok()
}

/// The key an import uses, as a file of the usual form while it starts, whatever form the
/// player's own has.
struct KeyFile(PathBuf);

impl KeyFile {
    fn new(dir: &Path, key: &DiscKey) -> std::io::Result<Self> {
        fs::create_dir_all(dir)?;
        let file = Self(dir.join("import.dkey"));
        let _ = fs::remove_file(&file.0);
        let mut how = fs::OpenOptions::new();
        how.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
        std::io::Write::write_all(&mut how.open(&file.0)?, key.text().as_bytes())?;
        Ok(file)
    }
}

impl Drop for KeyFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Why the game was not imported.
#[derive(Debug, PartialEq, Eq)]
pub enum ImportError {
    /// The player stopped it; what was copied is kept.
    Stopped,
    /// The disc image is encrypted, and no key that unlocks it was there. What to tell the player.
    NeedsKey(String),
    Failed(String),
}

impl Store {
    pub fn new(root: PathBuf, prof: &'static GameProfile) -> Self {
        let mut s = Self {
            root,
            prof,
            settings: SettingsFile::default(),
            ini: SettingsFile::default(),
            launched_dir: PathBuf::new(),
            bench_result: PathBuf::new(),
        };
        s.settings.path = s.data().join("settings.txt");
        // One launcher.ini for every game: the launcher's own options.
        s.ini.path = s.launcher_dir().join("launcher.ini");
        // Another game's folder appears once the player adds that game.
        if prof.folder.is_empty() || s.exists() {
            s.create();
        }
        if !s.ini.load() {
            write_text_atomic(&s.ini.path, INI_TEMPLATE);
            s.ini.load();
        }
        s
    }

    /// This game has its folders. A Crack in Time always does.
    pub fn exists(&self) -> bool {
        self.data().is_dir()
    }

    /// Makes this game's folders and a new settings.txt, where they aren't there yet.
    pub fn create(&mut self) {
        for d in [
            self.data(),
            self.cache(),
            self.logs(),
            self.builds_dir(),
            self.mods_dir(),
            self.backups(),
        ] {
            let _ = fs::create_dir_all(d);
        }
        if !self.settings.load() {
            let new = new_settings(self.prof, " (PC recompilation)");
            write_text_atomic(&self.settings.path, &new);
            self.settings.load();
        }
        // An import cut off between its two renames left the last game set aside: put it back.
        let _ = game_import::recover(&self.game_copy());
    }

    /// This store with its settings as they are on disk now.
    pub fn reloaded(&self) -> Self {
        let mut s = self.clone();
        s.reload();
        s
    }

    pub fn reload(&mut self) {
        self.settings.load();
        self.ini.load();
    }

    /// The game's settings back to a new install's, with the old file kept beside them; where
    /// the game is stays. Returns the copy's name.
    pub fn reset_settings(&mut self) -> Result<String, String> {
        let game = self.settings.get("GAME");
        let kept = format!("settings-before-reset-{}.txt", stamp_now());
        self.settings.save();
        fs::copy(&self.settings.path, self.data().join(&kept))
            .map_err(|e| format!("Nothing was reset: the settings can't be copied ({e})."))?;
        let path = self.settings.path.clone();
        let text = new_settings(self.prof, "");
        if !write_text_atomic(&path, &text) {
            return Err(format!("Could not write {}", u8p(&path)));
        }
        self.settings.load();
        if !game.is_empty() {
            self.settings.put("GAME", &game);
            self.settings.save();
        }
        Ok(kept)
    }

    /// The game has been started from here before.
    pub fn played_before(&self) -> bool {
        self.log().exists()
    }

    fn supported(&self, id: &str) -> bool {
        self.prof.supported(id)
    }

    pub(crate) fn has_game_program(&self, dir: &Path) -> bool {
        self.prof.discs.iter().any(|d| dir.join(d.exe).exists())
    }

    // ---- the game ---------------------------------------------------------------------------
    pub fn game(&self) -> GameInfo {
        let mut g = GameInfo::default();
        let gs = self.settings.get("GAME");
        // Relative to the launcher folder: Into the Nexus's root is its nexus/ folder inside it.
        // (A 1.0.1 setting relative to nexus/ itself still works when only that folder has it.)
        let launcher_dir = self.launcher_dir();
        g.root = if gs.is_empty() {
            self.game_copy()
        } else {
            launcher_dir.join(&gs)
        };
        if !gs.is_empty() && launcher_dir != self.root && Path::new(&gs).is_relative() {
            let holds_this_game = |r: &Path| {
                if !r.join("PS3_GAME").is_dir() {
                    return false;
                }
                let id = sfo_get(&read_sfo(&r.join("PS3_GAME").join("PARAM.SFO")), "TITLE_ID");
                !id.is_empty() && self.supported(&id)
            };
            let inner = self.root.join(&gs);
            if !holds_this_game(&g.root) && holds_this_game(&inner) {
                g.root = inner;
            }
        }
        g.picked = !gs.is_empty();
        if !g.root.join("PS3_GAME").is_dir() {
            g.status = if gs.is_empty() {
                "Not imported yet".into()
            } else {
                format!("PS3_GAME not found in {gs}")
            };
            return g;
        }
        let sfo = read_sfo(&g.root.join("PS3_GAME").join("PARAM.SFO"));
        g.title = sfo_get(&sfo, "TITLE");
        g.title_id = sfo_get(&sfo, "TITLE_ID");
        g.app_ver = sfo_get(&sfo, "APP_VER");
        if !g.title_id.is_empty() && !self.supported(&g.title_id) {
            g.status = format!(
                "This is {} ({}), not {} ({})",
                g.title_id,
                g.title,
                self.prof.name,
                self.prof.disc_list()
            );
            return g;
        }
        if self.supports_update120() {
            // A Crack in Time plays update 1.20 over the disc's data.
            if let Some(why) = crate::setup::game_problem(&g.root, self.prof) {
                g.status = why;
                return g;
            }
            g.ok = self.update_ready();
            g.status = if g.ok {
                "Ready"
            } else {
                "Update 1.20 isn't added yet"
            }
            .into();
            return g;
        }
        let head = read_bytes(&self.elf_for(&g.root), 4);
        if !head.starts_with(b"\x7FELF") {
            g.need_decrypt = true;
            g.status = if head.len() < 4 {
                "No EBOOT.elf yet".into()
            } else {
                "EBOOT.elf is still encrypted".into()
            };
            return g;
        }
        g.ok = true;
        g.status = "Ready".into();
        g
    }

    /// The folder holding `PS3_GAME`, from what the player picked: that folder, `PS3_GAME` or `USRDIR`
    /// itself, or a dump one or two folders further down.
    pub fn game_folder_from_pick(picked: &Path) -> Result<PathBuf, String> {
        let has = |d: &Path| d.join("PS3_GAME").is_dir();
        if has(picked) {
            return Ok(picked.to_path_buf());
        }
        let name = name_of(picked).to_ascii_lowercase();
        let parent = picked.parent().map_or_else(PathBuf::new, Path::to_path_buf);
        if name == "ps3_game" && picked.is_dir() {
            return Ok(parent);
        }
        if name == "usrdir" && parent.join("PARAM.SFO").exists() {
            return Ok(parent.parent().map_or_else(PathBuf::new, Path::to_path_buf));
        }
        if picked.join("PARAM.SFO").exists() && picked.join("USRDIR").is_dir() {
            return Ok(parent);
        }
        // A dump often sits one or two folders further down ("Name (USA)/Name (USA)/PS3_GAME").
        let dirs = |d: &Path| -> Vec<PathBuf> {
            entries(d)
                .into_iter()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        };
        for a in dirs(picked) {
            if has(&a) {
                return Ok(a);
            }
            if let Some(b) = dirs(&a).into_iter().find(|b| has(b)) {
                return Ok(b);
            }
        }
        Err(format!(
            "No PS3_GAME folder in {} (pick the folder that contains PS3_GAME).",
            u8p(picked)
        ))
    }

    pub fn use_game_in_place(&mut self, picked: &Path) -> Result<(), String> {
        let g = Self::game_folder_from_pick(picked)?;
        self.create();
        let g = self.with_whole_names(g)?;
        self.forget_disc();
        self.settings.put("GAME", &u8p(&g));
        if !self.settings.save() {
            return Err(format!("Could not write {}", u8p(&self.settings.path)));
        }
        Ok(())
    }

    /// The player's copy `g` itself, or, if its file names were shortened when it was made, a folder
    /// of links to its files under the names the game asks for. The copy is only read.
    fn with_whole_names(&self, g: PathBuf) -> Result<PathBuf, String> {
        use aphelion_files::short_names::{link, lost};
        // Which names are shortened is known for the other games only.
        if self.supports_update120() || !lost(&g).map_err(|e| format!("{}: {e}", u8p(&g)))? {
            return Ok(g);
        }
        let (dir, new) = (self.data().join("disc"), self.data().join("disc.new"));
        let clear = |d: &Path| {
            if delete_tree(d) {
                Ok(())
            } else {
                Err(format!("Could not replace {}", u8p(d)))
            }
        };
        clear(&new)?;
        if let Err(e) = link(&g, &new) {
            let _ = delete_tree(&new);
            return Err(format!(
                "Some file names in this copy of the game were shortened when it was made, and the game wouldn't find those files. Aphelion can put that right only for a copy on the drive Aphelion is on. Move the copy there, or add the disc image (.iso) instead. ({e})"
            ));
        }
        clear(&dir)?;
        fs::rename(&new, &dir).map_err(|e| format!("{}: {e}", u8p(&dir)))?;
        // Relative to the launcher's folder, so that one can be moved.
        let launcher = self.launcher_dir();
        Ok(dir
            .strip_prefix(&launcher)
            .map_or_else(|_| dir.clone(), Path::to_path_buf))
    }

    /// The game out of the player's disc image (a Redump .iso unlocked with one of `keys`, or a key beside it)
    /// or .zip into game/. It is copied beside the game already there and takes its place only
    /// once it is whole, so a failed, stopped or killed import never costs the player the game
    /// they have; the next import of the same file carries on from what was copied.
    pub fn import_game(
        &mut self,
        source: &Path,
        keys: &[PathBuf],
        p: &Progress,
    ) -> Result<String, ImportError> {
        let failed = |m: String| ImportError::Failed(m);
        let name = name_of(source);
        p.set_line(format!("Reading {name}"));
        let mut f = File::open(source).map_err(|e| failed(format!("Cannot open {name}: {e}")))?;
        let mut magic = [0u8; 4];
        let zipped = f.read_exact(&mut magic).is_ok() && magic == *b"PK\x03\x04";
        f.rewind()
            .map_err(|e| failed(format!("Cannot read {name}: {e}")))?;
        let image = crate::util::canonical(source).unwrap_or_else(|_| source.to_path_buf());
        self.create();
        let copy = self.game_copy();
        fs::create_dir_all(&copy)
            .map_err(|e| failed(format!("Cannot create {}: {e}", u8p(&copy))))?;
        let free_bytes = match crate::sys::free_space(&copy) {
            0 => u64::MAX, // unknown: the copy itself will tell
            n => n,
        };
        let mut tick = |path: &str, done: u64, total: u64| {
            p.set(done, total);
            // The file's name is for Details.
            p.set_line(format!("\n{path}"));
            !p.cancelled()
        };
        let stopped = |e: aphelion_files::Error| match e {
            aphelion_files::Error::Cancelled => ImportError::Stopped,
            aphelion_files::Error::Io(e) if e.kind() == std::io::ErrorKind::StorageFull => {
                ImportError::Failed("The drive filled up. Free some space, then carry on.".into())
            }
            e => ImportError::Failed(format!("{name}: {e}")),
        };
        let (staged, how) = if zipped {
            let mut zip = GameZip::open(f).map_err(stopped)?;
            let record = Recorded::Zip(image);
            let options = StageOptions {
                free_bytes,
                on_stop: OnStop::Keep,
                source: Some(&record),
            };
            let staged =
                aphelion_files::zip::stage(&mut zip, self.prof.game, &copy, &options, &mut tick)
                    .map_err(stopped)?;
            (staged, "a .zip".to_string())
        } else {
            let mut img = IsoImage::open(f).map_err(stopped)?;
            let key = self.unlock_iso(&mut img, source, keys)?;
            let how = if key.is_some() {
                "an encrypted image, unlocked with its key".to_string()
            } else {
                "a decrypted image".to_string()
            };
            // The import keeps a copy, to carry on and to repair a level; this one goes.
            let key = key
                .map(|k| KeyFile::new(&self.data(), &k))
                .transpose()
                .map_err(|e| failed(format!("Could not write to Aphelion's folder: {e}")))?;
            let record = Recorded::Iso {
                image,
                dkey: key.as_ref().map(|k| k.0.clone()),
            };
            let options = StageOptions {
                free_bytes,
                on_stop: OnStop::Keep,
                source: Some(&record),
            };
            let staged = game_import::stage(&img, self.prof.game, &copy, &options, &mut tick)
                .map_err(stopped)?;
            (staged, how)
        };
        let (stage, size) = staged;
        // The disc's EBOOT.elf the player added to the game being replaced is theirs: kept for
        // the new one.
        let old_elf = copy.join("PS3_GAME").join("USRDIR").join("EBOOT.elf");
        if old_elf.exists() && !self.own_elf().exists() && Self::check_elf(&old_elf).is_ok() {
            copy_bytes(&old_elf, &self.own_elf())
                .map_err(|e| failed(format!("Could not keep your EBOOT.elf: {e}")))?;
        }
        game_import::commit(&copy, &stage).map_err(stopped)?;
        self.forget_disc();
        self.settings.remove("GAME"); // the launcher's own copy (game/)
        if !self.settings.save() {
            return Err(failed(format!(
                "Could not write {}",
                u8p(&self.settings.path)
            )));
        }
        let elf_note = if self.own_elf().exists() {
            " EBOOT.elf is in place."
        } else {
            ""
        };
        // A level that is damaged in the image itself is said when the build or Play needs it.
        p.set_line("Checking the game's files");
        let _ = self.check_levels(&copy);
        Ok(format!(
            "Imported {} from {how}.{elf_note}",
            format_size(size)
        ))
    }

    /// Checks the image is a game this launcher plays, and unlocks it when it is encrypted: with
    /// a key the player added, one beside the image, or the copy a stopped import kept. Whose key
    /// it is shows only by what it unlocks. Returns the one it used.
    fn unlock_iso(
        &self,
        img: &mut IsoImage<File>,
        iso: &Path,
        given: &[PathBuf],
    ) -> Result<Option<DiscKey>, ImportError> {
        let failed = ImportError::Failed;
        let name = name_of(iso);
        let sfo = img
            .find("PS3_GAME/PARAM.SFO")
            .cloned()
            .ok_or_else(|| failed(format!("{name} isn't a PS3 game's disc image.")))?;
        // Readable without the key on a real disc, so another game never asks for one.
        let other = |img: &IsoImage<File>| {
            let d = img.read(&sfo, 1 << 20).unwrap_or_default();
            let info = d.starts_with(b"\0PSF").then(|| parse_sfo(&d))?;
            let id = sfo_get(&info, "TITLE_ID");
            Some(
                (!self.supported(&id))
                    .then(|| crate::setup::other_game(&[self.prof], &id, &sfo_get(&info, "TITLE"))),
            )
        };
        let known = other(img);
        if let Some(Some(why)) = known {
            return Err(failed(why));
        }
        if known.is_some() && game_import::reads_plain(img) {
            return Ok(None);
        }
        if !img.has_encryption_regions() {
            return Err(failed(format!(
                "{name} can't be read. It may be damaged or cut short: dump the disc again, or choose another copy."
            )));
        }
        let kept = match self.pending_import().map(|p| p.source) {
            Some(Recorded::Iso {
                image,
                dkey: Some(k),
            }) if same_file(&image, iso) => Some(k),
            _ => None,
        };
        for file in given
            .iter()
            .cloned()
            .chain(disc_key::beside(iso))
            .chain(kept)
        {
            let keys = disc_key::read(&file);
            if let Some(key) = game_import::unlock(img, &keys).cloned() {
                return match other(img) {
                    Some(Some(why)) => Err(failed(why)),
                    _ => Ok(Some(key)),
                };
            }
        }
        let theirs = "Add this one's key file (.dkey, or the small zip it came in).";
        Err(ImportError::NeedsKey(match given {
            [] => "This disc image is encrypted. Add its key file too (.dkey, or the small zip it came in).".into(),
            [one] => format!(
                "{} is the key of another disc: it doesn't unlock this disc image. {theirs}",
                name_of(one)
            ),
            _ => format!("None of the keys you added unlocks this disc image. {theirs}"),
        }))
    }

    /// An import that was stopped, or cut off when the launcher closed, and can carry on.
    pub fn pending_import(&self) -> Option<Pending> {
        game_import::pending(&self.game_copy())
    }

    /// Deletes the half copy of a stopped import; the game in use stays.
    pub fn discard_import(&self) -> Result<(), String> {
        game_import::discard(&self.game_copy()).map_err(|e| format!("Could not delete it: {e}"))
    }

    /// Ok(None): a PS3 program; Ok(Some(100 | 120)): one a build is made from, the disc's or
    /// update 1.20's, told apart by SHA-256.
    pub fn check_elf(elf: &Path) -> Result<Option<u32>, String> {
        let h = read_bytes(elf, 64);
        if h.starts_with(b"SCE\0") {
            return Err("This is a locked EBOOT.BIN, or a copy of one. Add the whole disc in Set up instead, and for A Crack in Time the update's .pkg: Aphelion opens the program itself.".into());
        }
        if h.len() < 20 || !h.starts_with(b"\x7FELF") {
            return Err(format!("{} is not an ELF program.", name_of(elf)));
        }
        if h[4] != 2 || h[5] != 2 || h[18] != 0 || h[19] != 0x15 {
            return Err(format!("{} is not a PS3 program.", name_of(elf)));
        }
        Ok(program_version(elf))
    }

    /// EBOOT.elf, the game's main program, opened: checked, then copied to data/. The game's
    /// folder may be the player's only copy, or read-only, so nothing is put there. A 1.20 one
    /// goes to data/update/ instead.
    pub fn add_elf(&self, elf: &Path) -> Result<(), String> {
        let to = if Self::check_elf(elf)? == Some(120) {
            if !self.supports_update120() {
                return Err("Update 1.20 requires A Crack in Time.".into());
            }
            self.update_elf()
        } else {
            self.own_elf()
        };
        if !(to.exists() && same_file(elf, &to)) {
            if let Some(d) = to.parent() {
                let _ = fs::create_dir_all(d);
            }
            copy_bytes(elf, &to).map_err(|e| format!("Could not copy it to {}: {e}", u8p(&to)))?;
        }
        Ok(())
    }

    // ---- update 1.20 ------------------------------------------------------------------------
    /// update/PARAM.SFO is 1.20's.
    pub fn update_added(&self) -> bool {
        let sfo = read_sfo(&self.update_dir().join("PARAM.SFO"));
        sfo_get(&sfo, "TITLE_ID") == ACIT_UPDATE.title_id
            && sfo_get(&sfo, "APP_VER") == ACIT_UPDATE.app_ver
    }

    /// And its EBOOT.elf is in place.
    pub fn update_ready(&self) -> bool {
        self.update_added() && self.update_program_ok()
    }

    /// update/EBOOT.elf is 1.20's.
    pub fn update_program_ok(&self) -> bool {
        is_program(&self.update_elf(), ELF_120_SHA256)
    }

    /// The disc's opened program: the one in data/, or one that came with the game.
    pub fn disc_elf(&self) -> PathBuf {
        self.elf_for(&self.game().root)
    }

    /// [`Self::disc_elf`] with the game in `root`. A wrong one in data/ doesn't hide it.
    pub(crate) fn elf_for(&self, root: &Path) -> PathBuf {
        let own = self.own_elf();
        let beside = root.join("PS3_GAME/USRDIR/EBOOT.elf");
        if beside.is_file() && !is_program(&own, self.prof.discs[0].elf_sha256) {
            beside
        } else {
            own
        }
    }

    /// The same program as the disc has it, locked.
    pub fn disc_program_file(&self) -> PathBuf {
        self.game().root.join("PS3_GAME/USRDIR/EBOOT.BIN")
    }

    /// Where the game in `root` keeps its cache (`/dev_hdd1`). A Crack in Time's own copy has
    /// always had it inside.
    pub(crate) fn cache_disk(&self, root: &Path) -> PathBuf {
        if self.prof.is_acit() && !self.in_place(root) {
            root.to_path_buf()
        } else {
            self.data().join("dev_hdd1")
        }
    }

    /// What data/ holds about the disc's files that were here before: read from another folder.
    fn forget_disc(&self) {
        let _ = fs::remove_file(self.level_record());
        delete_tree(&self.data().join("dev_hdd1/cache"));
    }

    /// `root` is a folder of the player's, not the launcher's own copy: nothing is written there.
    pub(crate) fn in_place(&self, root: &Path) -> bool {
        let copy = self.game_copy();
        root != copy && !same_file(root, &copy)
    }

    /// And it is the one this game's builds are made from.
    pub fn disc_program_ok(&self) -> bool {
        is_program(&self.disc_elf(), self.prof.discs[0].elf_sha256)
    }

    /// Play runs the 1.20 build.
    pub fn plays_update(&self) -> bool {
        self.plays_update_for(&self.game().title_id)
    }

    pub(crate) fn plays_update_for(&self, title_id: &str) -> bool {
        self.supports_update120() && title_id == ACIT_UPDATE.title_id && self.update_ready()
    }

    pub fn supports_update120(&self) -> bool {
        self.prof.is_acit()
    }

    /// Update 1.20: its installed folder (RPCS3's `dev_hdd0/game/BCUS98124`, holding `PARAM.SFO`
    /// and USRDIR) copied to data/update, staged beside it and swapped in.
    pub fn import_update(&self, picked: &Path, p: &Progress) -> Outcome {
        if !self.supports_update120() {
            return Err("Update 1.20 requires A Crack in Time.".into());
        }
        if picked
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pkg"))
        {
            return Err("Add the .pkg in set up: Aphelion opens it there.".into());
        }
        // The installed update: PARAM.SFO and USRDIR. Its USRDIR, or dev_hdd0 / dev_hdd0/game
        // above it, also do.
        let mut cands = vec![picked.to_path_buf()];
        if let Some(par) = picked.parent() {
            cands.push(par.to_path_buf());
        }
        cands.push(picked.join(ACIT_UPDATE.title_id));
        cands.push(picked.join("game").join(ACIT_UPDATE.title_id));
        let Some(d) = cands
            .into_iter()
            .find(|c| c.join("PARAM.SFO").exists() && c.join("USRDIR").is_dir())
        else {
            return Err(format!(
                "Update 1.20 isn't in {}. Choose the folder BCUS98124 (RPCS3 keeps it in dev_hdd0/game).",
                name_of(picked)
            ));
        };
        let sfo = read_sfo(&d.join("PARAM.SFO"));
        let tid = sfo_get(&sfo, "TITLE_ID");
        if tid != ACIT_UPDATE.title_id {
            return Err(if tid.is_empty() {
                "This folder isn't a PS3 game update.".into()
            } else {
                format!(
                    "This is an update for another game ({tid}). Aphelion needs update 1.20 of BCUS98124."
                )
            });
        }
        let ver = sfo_get(&sfo, "APP_VER");
        if ver != ACIT_UPDATE.app_ver {
            return Err(format!(
                "This is version {ver} of the game. Aphelion plays update 1.20: install that update, then add its folder."
            ));
        }
        let (tmp, previous) = self.update_staging()?;
        p.set(0, tree_size(&d));
        if let Err(r) = copy_tree(&d, &tmp, p) {
            delete_tree(&tmp);
            return Err(r);
        }
        self.swap_update(&tmp, &previous)
    }

    /// Update 1.20 from a .zip of its installed folder.
    pub fn import_update_zip(&self, zip: &Path, p: &Progress) -> Outcome {
        let name = name_of(zip);
        let (tmp, previous) = self.update_staging()?;
        let mut z = File::open(zip)
            .map_err(aphelion_files::Error::from)
            .and_then(GameZip::open)
            .map_err(|e| format!("{name}: {e}"))?;
        let free = match crate::sys::free_space(&self.data()) {
            0 => u64::MAX,
            n => n,
        };
        let mut tick = |path: &str, done: u64, total: u64| {
            p.set(done, total);
            // The file's name is for Details.
            p.set_line(format!("\n{path}"));
            !p.cancelled()
        };
        aphelion_files::zip::stage_update(&mut z, &tmp, free, &mut tick)
            .map_err(|e| format!("{name}: {e}"))?;
        self.swap_update(&tmp, &previous)
    }

    /// The folders an update is staged in and the last one set aside in, both cleared.
    fn update_staging(&self) -> Result<(PathBuf, PathBuf), String> {
        let tmp = self.data().join("update.new");
        let previous = self.data().join("update.previous");
        let upd = self.update_dir();
        if previous.exists() && !upd.exists() {
            fs::rename(&previous, &upd)
                .map_err(|e| format!("Could not restore the previous update: {e}"))?;
        }
        if !delete_tree(&tmp) {
            return Err(format!("Could not clear {}", u8p(&tmp)));
        }
        Ok((tmp, previous))
    }

    /// Takes the staged update into use, keeping the last one until it is in place.
    fn swap_update(&self, tmp: &Path, previous: &Path) -> Outcome {
        let upd = self.update_dir();
        let stop = |m: String| -> Outcome {
            delete_tree(tmp);
            Err(m)
        };
        // A decrypted EBOOT.elf in the update's folder (RPCS3 writes it beside EBOOT.BIN) is
        // taken as the 1.20 program, not kept with the update's data.
        let mut elf_note = "";
        let staged_elf = tmp.join("EBOOT.elf");
        let found = tmp.join("USRDIR").join("EBOOT.elf");
        if sha256_file(&staged_elf, None) == ELF_120_SHA256 {
            elf_note = " Its EBOOT.elf was there too.";
        } else if sha256_file(&found, None) == ELF_120_SHA256 {
            if let Err(e) = fs::rename(&found, &staged_elf) {
                return stop(format!("Could not stage the update's EBOOT.elf: {e}"));
            }
            elf_note = " Its EBOOT.elf was there too.";
        } else if sha256_file(&self.update_elf(), None) == ELF_120_SHA256 {
            if let Err(e) = fs::copy(self.update_elf(), &staged_elf) {
                return stop(format!("Could not keep the update's EBOOT.elf: {e}"));
            }
        } else if let Err(e) = fs::remove_file(&staged_elf)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return stop(format!(
                "Could not remove the unmatched EBOOT.elf from the staged update: {e}"
            ));
        }
        let replacing = upd.exists();
        if replacing {
            if !delete_tree(previous) {
                return stop(format!("Could not clear {}", u8p(previous)));
            }
            if let Err(e) = fs::rename(&upd, previous) {
                return stop(format!("Could not move the existing update aside: {e}"));
            }
        }
        if let Err(e) = fs::rename(tmp, &upd) {
            let mut r = format!("Could not put the update in {}: {e}", u8p(&upd));
            if replacing && let Err(e2) = fs::rename(previous, &upd) {
                let _ = write!(r, " The original is still in {}: {e2}", u8p(previous));
            }
            return stop(r);
        }
        if replacing {
            delete_tree(previous);
        }
        Ok(format!("Update 1.20 added.{elf_note}"))
    }

    /// The 1.20 build's `dev_hdd0`: the update's files in `game/BCUS98124`, the disc's installed
    /// data beside them (files the update does not have; cloned, so each version writes its
    /// own), and home (the saves) shared with the disc's `dev_hdd0`.
    pub(crate) fn prepare_update_hdd(&self) -> Result<(), String> {
        let inst = self.hdd_update().join("game").join(ACIT_UPDATE.title_id);
        let _ = fs::create_dir_all(&inst);
        fs::copy(self.update_dir().join("PARAM.SFO"), inst.join("PARAM.SFO"))
            .map_err(|e| format!("cannot copy PARAM.SFO into {}: {e}", u8p(&inst)))?;
        copy_tree(
            &self.update_dir().join("USRDIR"),
            &inst.join("USRDIR"),
            &Progress::default(),
        )?;
        let disc = self.hdd().join("game").join(ACIT_UPDATE.title_id);
        if disc.is_dir() {
            let mut stack = vec![disc.clone()];
            while let Some(dir) = stack.pop() {
                let rd = fs::read_dir(&dir)
                    .map_err(|e| format!("cannot read the disc's installed data: {e}"))?;
                for e in rd {
                    let e = e.map_err(|e| format!("cannot read the disc's installed data: {e}"))?;
                    let from = e.path();
                    let Ok(rel) = from.strip_prefix(&disc) else {
                        continue;
                    };
                    let to = inst.join(rel);
                    let t = e
                        .file_type()
                        .map_err(|e| format!("cannot read the disc's installed data: {e}"))?;
                    if t.is_dir() {
                        let _ = fs::create_dir_all(&to);
                        stack.push(from);
                    } else if t.is_file() && !to.exists() && !clone_file(&from, &to) {
                        return Err(format!("cannot copy {} into {}", u8p(&from), u8p(&to)));
                    }
                }
            }
        }
        let disc_home = self.hdd().join("home");
        fs::create_dir_all(&disc_home)
            .map_err(|e| format!("cannot open the disc's save folder: {e}"))?;
        let home = self.hdd_update().join("home");
        if fs::symlink_metadata(&home).is_ok() && !same_file(&home, &disc_home) {
            return Err(format!(
                "There is a separate save folder at {}. Move it aside before using the disc's saves with update 1.20.",
                u8p(&home)
            ));
        }
        Ok(())
    }

    // ---- an existing release folder ---------------------------------------------------------
    /// Release folders (`ACIT_vNN`) beside this one: the newest three.
    pub fn find_old_installs(&self) -> Vec<PathBuf> {
        let Some(parent) = self.root.parent() else {
            return Vec::new();
        };
        let mut v: Vec<(u32, PathBuf)> = entries(parent)
            .into_iter()
            .map(|e| e.path())
            .filter(|d| {
                d.is_dir()
                    && !same_file(d, &self.root)
                    && self.has_game_program(d)
                    && d.join("settings.txt").exists()
            })
            .map(|d| (version_of_name(&name_of(&d)), d))
            .collect();
        v.sort_by_key(|e| std::cmp::Reverse(e.0));
        v.into_iter().take(3).map(|e| e.1).collect()
    }

    fn adopt_settings(&self, os: &SettingsFile) -> SettingsFile {
        let mut ns = self.settings.clone();
        ns.lines = os
            .lines
            .iter()
            .map(|l| match line_key(l) {
                Some((k, _, false)) if launcher_owned_key(&k) => {
                    format!("# (the launcher sets this) {l}")
                }
                _ => l.clone(),
            })
            .collect();
        ns
    }

    fn copy_caches_from(&self, dir: &Path) -> usize {
        let _ = fs::create_dir_all(self.cache());
        CACHE_FILES
            .iter()
            .filter(|cf| {
                dir.join(cf).exists() && fs::copy(dir.join(cf), self.cache().join(cf)).is_ok()
            })
            .count()
    }

    /// An existing release folder (`ACIT_vNN`): its settings, saves, caches and build.
    pub fn migrate_from(&mut self, old: &Path, p: &Progress) -> Outcome {
        let mut os = SettingsFile::new(old.join("settings.txt"));
        if !os.load() {
            return Err(format!("No settings.txt in {}", u8p(old)));
        }
        let mods_on = self.settings.get("APH_MODS_ENABLED");
        let hdd_src = os.get("PS3_HDD0_ROOT");
        let game_src = os.get("GAME");
        // The old file's lines (its comments too); what the launcher sets itself is a comment.
        let mut ns = self.adopt_settings(&os);
        if !mods_on.is_empty() {
            ns.put("APH_MODS_ENABLED", &mods_on);
        }
        if !game_src.is_empty() {
            ns.put("GAME", &u8p(&old.join(&game_src)));
        }
        self.settings = ns;
        if !self.settings.save() {
            return Err(format!("Could not write {}", u8p(&self.settings.path)));
        }
        let mut s = format!("Settings from {}.", name_of(old));

        // Saves and the rest of the PS3 hard drive.
        let src = if hdd_src.is_empty() {
            old.join("dev_hdd0")
        } else {
            PathBuf::from(&hdd_src)
        };
        if src.is_dir() && !same_file(&src, &self.hdd()) {
            if !self.save_slots().is_empty() {
                let _ = self.backup_saves("before-migrate");
            }
            p.set_line(format!("Measuring {}", u8p(&src)));
            let total = tree_size(&src);
            p.set(0, total);
            copy_tree(&src, &self.hdd(), p)?;
            note_saves(&host::brought_over(&self.saves()));
            let _ = write!(s, " Saves and HDD data copied ({}).", format_size(total));
        } else {
            s += " No dev_hdd0 to copy.";
        }
        if self.import_old_trophies(old, &name_of(old), true) > 0 {
            s += " Its trophies brought along.";
        }
        if self.copy_caches_from(old) > 0 {
            s += " Shader caches copied.";
        }
        // Its build too, unless that version is installed already (the launcher's own copy of
        // it may be newer).
        let have = version_of_name(&name_of(old));
        if self.builds().iter().any(|b| b.version == have) {
            let _ = write!(s, " Build v{have} is installed already (kept).");
        } else if self.has_game_program(old)
            && let Ok(v) = self.install_build_folder(old, self.builds().is_empty())
        {
            let _ = write!(s, " Build v{v} installed.");
        }
        Ok(s)
    }

    // ---- an earlier launcher ----------------------------------------------------------------
    /// Earlier launchers in folders beside this one, played ones first, then the newest. Only
    /// beside it: looking further would go through the player's whole home folder, which macOS
    /// asks them about.
    pub fn find_old_launchers(&self) -> Vec<PathBuf> {
        // RACiT's launcher, by its names on each system, and Aphelion's own.
        const NAMES: [&str; 4] = [
            "ACIT Launcher.exe",
            "ACIT Launcher.app",
            "acit-launcher",
            LAUNCHER_FILE,
        ];
        let Some(parent) = self.root.parent() else {
            return Vec::new();
        };
        let mut v: Vec<(bool, std::time::SystemTime, PathBuf)> = entries(parent)
            .into_iter()
            .map(|e| e.path())
            .filter(|d| {
                NAMES.iter().any(|n| d.join(n).exists())
                    && d.join("data").join("settings.txt").exists()
                    && !same_file(d, &self.root)
            })
            .map(|d| {
                let played = d.join("data/dev_hdd0/home/00000001/savedata").is_dir();
                let when = fs::metadata(d.join("data").join("settings.txt"))
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                (played, when, d)
            })
            .collect();
        v.sort_by(|a, b| b.cmp(a));
        v.into_iter().map(|f| f.2).collect()
    }

    /// An older install's per-build trophy files (builds/vNN/gamedata/trophies/NPWR00941.json)
    /// into this one's trophy import folder, named after where they came from. `dir` holds
    /// build folders, or is one when `single`. How many were copied.
    pub fn import_old_trophies(&self, dir: &Path, from: &str, single: bool) -> usize {
        let imp = self.hdd().join("home/00000001/trophy/NPWR00941_00/import");
        let take = |build: &Path| -> usize {
            let j = build.join("gamedata/trophies/NPWR00941.json");
            if !j.is_file() {
                return 0;
            }
            let _ = fs::create_dir_all(&imp);
            let to = imp.join(format!("{from}_{}.json", name_of(build)));
            usize::from(fs::copy(&j, to).is_ok())
        };
        if single {
            return take(dir);
        }
        entries(dir)
            .into_iter()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| take(&e.path()))
            .sum()
    }

    /// An earlier launcher (Aphelion Launcher 0.8): its settings, saves, caches and save
    /// backups; its game is played where it is. The old folder is not changed.
    pub fn migrate_from_launcher(&mut self, old: &Path, p: &Progress) -> Outcome {
        if same_file(old, &self.root) {
            return Err("That is this launcher's own folder.".into());
        }
        let mut os = SettingsFile::new(old.join("data").join("settings.txt"));
        if !os.load() {
            return Err(format!(
                "{} has no launcher data in it. Choose the folder the earlier launcher is in.",
                u8p(old)
            ));
        }
        let mut s = String::new();

        // Saves and the rest of the PS3 hard drive: this launcher's saves are backed up first,
        // and nothing is overwritten if that fails. Settings come last.
        let src = old.join("data").join("dev_hdd0");
        if src.is_dir() && !same_file(&src, &self.hdd()) {
            if let Err(b) = self.backup_saves("before-migrate") {
                return Err(format!(
                    "Could not back up this launcher's saves first: {b}"
                ));
            }
            p.set_line(format!("Measuring {}", u8p(&src)));
            let total = tree_size(&src);
            p.set(0, total);
            copy_tree(&src, &self.hdd(), p)?;
            note_saves(&host::brought_over(&self.saves()));
            let _ = write!(s, "Saves and HDD data copied ({}).", format_size(total));
        } else {
            s += "No saves to copy.";
        }
        let nt = self.import_old_trophies(&old.join("builds"), &name_of(old), false);
        if nt > 0 {
            let _ = write!(s, " Trophies of {nt} older builds brought along.");
        }
        if self.copy_caches_from(&old.join("data").join("cache")) > 0 {
            s += " Shader caches copied.";
        }

        // Its save backups: zips, and the folders made when a zip could not be.
        let mut nb = 0;
        let _ = fs::create_dir_all(self.backups());
        if let Ok(rd) = fs::read_dir(old.join("backups")) {
            for f in rd.flatten() {
                let fname = f.file_name().to_string_lossy().into_owned();
                let to = self.backups().join(&fname);
                if !fname.starts_with("saves-") || to.exists() {
                    continue;
                }
                if f.file_type().is_ok_and(|t| t.is_dir()) {
                    // Copied beside it first, so a copy that fails part way never shows up as
                    // a backup; not under the saves- prefix, so nothing else sees it.
                    let part = self.backups().join(format!("partial-{fname}"));
                    delete_tree(&part);
                    if copy_tree(&f.path(), &part, &Progress::default()).is_ok()
                        && fs::rename(&part, &to).is_ok()
                    {
                        nb += 1;
                    }
                    delete_tree(&part);
                } else if f.path().extension().is_some_and(|e| e == "zip")
                    && fs::copy(f.path(), &to).is_ok()
                {
                    nb += 1;
                }
            }
        }
        if nb > 0 {
            let _ = write!(s, " {nb} save backups copied.");
        }

        // The options in launcher.ini.
        let mut oi = SettingsFile::new(old.join("launcher.ini"));
        if oi.load() {
            for (k, v) in oi.pairs() {
                self.ini.put(&k, &v);
            }
            self.ini.save();
        }

        // Settings: its lines, what the launcher sets itself left as a comment. The game: this
        // launcher's if it works already; else the old one's GAME; else the old one's own copy,
        // used where it is.
        let here = self.game();
        let here_game = self.settings.get("GAME");
        let mut ns = self.adopt_settings(&os);
        let old_game = os.get("GAME");
        let old_game_root = old.join(&old_game);
        let old_copy = old.join("game");
        if here.ok {
            if here_game.is_empty() {
                ns.remove("GAME");
            } else {
                ns.put("GAME", &here_game);
            }
            s += " Game: this launcher's own, kept.";
        } else if !old_game.is_empty() && old_game_root.join("PS3_GAME").is_dir() {
            ns.put("GAME", &u8p(&old_game_root));
            let _ = write!(s, " Game: {}, as before.", u8p(&old_game_root));
        } else if old_copy.join("PS3_GAME").is_dir() {
            ns.put("GAME", &u8p(&old_copy));
            let _ = write!(
                s,
                " Game: played from {}, not copied. Keep that folder, or import the .iso again here.",
                u8p(&old_copy)
            );
        } else {
            if !old_game.is_empty() {
                ns.remove("GAME");
            }
            s += " No game there: import it in Set up.";
        }
        self.settings = ns;
        if !self.settings.save() {
            return Err(format!("Could not write {}", u8p(&self.settings.path)));
        }
        Ok(format!("From {}: {s}", name_of(old)))
    }

    // ---- builds -----------------------------------------------------------------------------
    /// Installed builds, newest first.
    pub fn builds(&self) -> Vec<BuildInfo> {
        let mut out: Vec<BuildInfo> = entries(self.builds_dir())
            .into_iter()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let dir = e.path();
                if n.len() < 2 || !n.starts_with('v') || !self.has_game_program(&dir) {
                    return None;
                }
                let version = atoi(&n[1..]);
                let rd = read_text(&dir.join("README.txt"), 400);
                let first = rd.split('\n').next().unwrap_or_default();
                (version > 0).then(|| BuildInfo {
                    version,
                    update120: n.to_ascii_lowercase().ends_with("-u120") && n.len() > 5,
                    notes_first_line: trim(first).to_string(),
                    dir,
                })
            })
            .collect();
        out.sort_by(|a, b| b.version.cmp(&a.version).then(a.dir.cmp(&b.dir)));
        out
    }

    /// The build Play starts: update 1.20's for A Crack in Time.
    pub fn current_build(&self) -> BuildInfo {
        self.build_for(self.supports_update120())
    }

    pub fn build_for(&self, update120: bool) -> BuildInfo {
        self.build_for_id(update120, &self.game().title_id)
    }

    /// ...that has this disc's program; a build may hold only one of them.
    pub(crate) fn build_for_id(&self, update120: bool, title_id: &str) -> BuildInfo {
        let program = self.prof.program(title_id, false);
        let mut fallback = None;
        for b in self.builds() {
            if b.update120 != update120 {
                continue;
            }
            if b.dir.join(program).exists() {
                return b;
            }
            if !update120 && fallback.is_none() {
                fallback = Some(b);
            }
        }
        fallback.unwrap_or_default()
    }

    pub fn set_current(&self, version: u32) -> bool {
        write_text_atomic(
            &self.builds_dir().join("current.txt"),
            &format!("{version}\r\n"),
        )
    }

    /// A build folder (the game program, its notes and libraries) copied in as builds/vNN.
    pub fn install_build_folder(&self, from: &Path, make_current: bool) -> Result<u32, String> {
        if !self.has_game_program(from) {
            return Err(format!("No {} in {}", self.prof.discs[0].exe, u8p(from)));
        }
        let mut v = atoi(trim(&read_text(&from.join("version.txt"), 64)));
        if v == 0 {
            v = version_of_name(&name_of(from));
        }
        if v == 0 {
            // "... Windows build v65 ..." in the README
            let rd = read_text(&from.join("README.txt"), 4096);
            if let Some(at) = rd.find("build v") {
                v = atoi(&rd[at + 7..]);
            }
        }
        if v == 0 {
            return Err(format!(
                "Cannot tell which build {} is (no version.txt).",
                u8p(from)
            ));
        }
        let dst = self.builds_dir().join(format!("v{v}"));
        let tmp = self.builds_dir().join(format!(".v{v}.new"));
        delete_tree(&tmp);
        let _ = fs::create_dir_all(&tmp);
        for f in [
            crate::profile::GAME_EXE,
            "ACIT_compat.exe",
            "ACIT_BCES00511.exe",
            "ACIT_BCES00511_compat.exe",
            crate::profile::OLD_NEXUS_EXE,
            "SDL2.dll",
            "README.txt",
            "version.txt",
            "ACIT.map",
        ] {
            if from.join(f).exists()
                && let Err(e) = fs::copy(from.join(f), tmp.join(f))
            {
                delete_tree(&tmp);
                return Err(format!("Copying {f} failed: {e}"));
            }
        }
        // The libraries the macOS and Linux builds run with (Vulkan loader, MoltenVK, SDL),
        // beside them in lib/.
        if !cfg!(windows)
            && from.join("lib").is_dir()
            && let Err(r) = copy_tree(&from.join("lib"), &tmp.join("lib"), &Progress::default())
        {
            delete_tree(&tmp);
            return Err(format!("Copying lib failed: {r}"));
        }
        write_text_atomic(&tmp.join("version.txt"), &format!("{v}\r\n"));
        delete_tree(&dst);
        if let Err(e) = fs::rename(&tmp, &dst) {
            delete_tree(&tmp);
            return Err(format!(
                "Could not put the build in place (is it running?): {e}"
            ));
        }
        if make_current {
            self.set_current(v);
        }
        Ok(v)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn sfo(entries: &[(&str, &str)]) -> Vec<u8> {
        let n = entries.len();
        let mut keys = Vec::new();
        let mut vals = Vec::new();
        let mut table = Vec::new();
        for (k, v) in entries {
            let ko = keys.len() as u16;
            keys.extend_from_slice(k.as_bytes());
            keys.push(0);
            let vo = vals.len() as u32;
            let mut val = v.as_bytes().to_vec();
            val.push(0);
            let len = val.len() as u32;
            vals.extend_from_slice(&val);
            table.extend_from_slice(&ko.to_le_bytes());
            table.extend_from_slice(&0x0204u16.to_le_bytes());
            table.extend_from_slice(&len.to_le_bytes());
            table.extend_from_slice(&len.to_le_bytes());
            table.extend_from_slice(&vo.to_le_bytes());
        }
        let keys_at = (20 + n * 16) as u32;
        let vals_at = keys_at + keys.len() as u32;
        let mut d = b"\0PSF".to_vec();
        d.extend_from_slice(&0x0101u32.to_le_bytes());
        d.extend_from_slice(&keys_at.to_le_bytes());
        d.extend_from_slice(&vals_at.to_le_bytes());
        d.extend_from_slice(&(n as u32).to_le_bytes());
        d.extend_from_slice(&table);
        d.extend_from_slice(&keys);
        d.extend_from_slice(&vals);
        d
    }

    #[test]
    fn parse_sfo_reads_text_values() {
        let m = parse_sfo(&sfo(&[("TITLE_ID", "BCUS98124"), ("APP_VER", "01.20")]));
        assert_eq!(m["TITLE_ID"], "BCUS98124");
        assert_eq!(m["APP_VER"], "01.20");
        assert!(parse_sfo(b"not an sfo at all, really").is_empty());
        let mut cut = sfo(&[("TITLE", "x")]);
        cut.truncate(30);
        assert!(parse_sfo(&cut).is_empty());
    }

    #[test]
    fn names_give_versions() {
        assert_eq!(version_of_name("ACIT_v65"), 65);
        assert_eq!(version_of_name("v7-u120"), 7);
        assert_eq!(version_of_name("65"), 65);
        assert_eq!(version_of_name("game"), 0);
        assert!(launcher_owned_key("aph_log_file") && !launcher_owned_key("APH_FPS_CAP"));
    }

    #[test]
    fn game_folder_from_pick_finds_ps3_game() {
        let t = std::env::temp_dir().join(format!("aph-pick-test-{}", std::process::id()));
        let dump = t.join("Name (USA)").join("Name (USA)");
        fs::create_dir_all(dump.join("PS3_GAME").join("USRDIR")).unwrap();
        fs::write(dump.join("PS3_GAME").join("PARAM.SFO"), b"").unwrap();
        let pick = |p: &Path| Store::game_folder_from_pick(p).unwrap();
        assert_eq!(pick(&t), dump);
        assert_eq!(pick(&dump), dump);
        assert_eq!(pick(&dump.join("PS3_GAME")), dump);
        assert_eq!(pick(&dump.join("PS3_GAME").join("USRDIR")), dump);
        let empty = t.join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(Store::game_folder_from_pick(&empty).is_err());
        fs::remove_dir_all(&t).unwrap();
    }

    /// A zipped disc folder with `n` bytes of level data.
    fn game_zip(at: &Path, n: usize) {
        use std::io::Write as _;
        let mut w = zip::ZipWriter::new(File::create(at).unwrap());
        let plain = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let sfo = sfo(&[("APP_VER", "01.00"), ("TITLE_ID", "BCUS98124")]);
        let level = [b"PSAR".to_vec(), vec![7; n]].concat();
        for (path, data) in [
            ("PARAM.SFO", sfo.as_slice()),
            ("USRDIR/EBOOT.BIN", b"SCE\0rest"),
            ("USRDIR/built/a.bin", b"built"),
            ("USRDIR/packed/a.psarc", &level),
            ("USRDIR/packed/b.psarc", &level),
        ] {
            w.start_file(format!("BCUS98124/PS3_GAME/{path}"), plain)
                .unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }

    pub const KEY: [u8; 16] = [0x5a; 16];

    /// A small disc image of `id`: its PARAM.SFO clear, as on a real disc, the rest encrypted
    /// with [`KEY`].
    pub fn locked_iso(at: &Path, id: &str) {
        use aes::cipher::{BlockCipherEncrypt, KeyInit};
        const S: usize = 2048;
        let both32 = |v: u32| [v.to_le_bytes(), v.to_be_bytes()].concat();
        let both16 = |v: u16| [v.to_le_bytes(), v.to_be_bytes()].concat();
        let rec = |name: &[u8], sector: u32, bytes: usize, flags: u8| {
            let len = 33 + name.len() + (name.len() + 1) % 2;
            let mut r = vec![0u8; len];
            r[0] = len as u8;
            r[2..10].copy_from_slice(&both32(sector));
            r[10..18].copy_from_slice(&both32(bytes as u32));
            r[25] = flags;
            r[28..32].copy_from_slice(&both16(1));
            r[32] = name.len() as u8;
            r[33..33 + name.len()].copy_from_slice(name);
            r
        };
        let sfo = sfo(&[("APP_VER", "01.00"), ("TITLE_ID", id)]);
        // Folders at 18 (root), 19 (PS3_GAME), 20 (USRDIR), 21 (packed), 22 (built); files from 23.
        let dir = |own: u32, up: u32, inside: &[(&str, u32, usize, u8)]| {
            let mut d = [rec(&[0], own, S, 2), rec(&[1], up, S, 2)].concat();
            for (n, at, len, flags) in inside {
                d.extend(rec(n.as_bytes(), *at, *len, *flags));
            }
            d
        };
        let mut img = vec![0u8; 27 * S];
        // Clear: 0 to 23, and the last one.
        img[..4].copy_from_slice(&2u32.to_be_bytes());
        for (i, v) in [0u32, 23, 26, 26].iter().enumerate() {
            img[8 + i * 4..12 + i * 4].copy_from_slice(&v.to_be_bytes());
        }
        let mut put = |sector: usize, d: &[u8]| {
            img[sector * S..sector * S + d.len()].copy_from_slice(d);
        };
        let mut pvd = vec![0u8; S];
        pvd[0] = 1;
        pvd[1..7].copy_from_slice(b"CD001\x01");
        pvd[80..88].copy_from_slice(&both32(27));
        pvd[128..132].copy_from_slice(&both16(2048));
        let root = rec(&[0], 18, S, 2);
        pvd[156..156 + root.len()].copy_from_slice(&root);
        put(16, &pvd);
        put(17, b"\xffCD001\x01");
        put(18, &dir(18, 18, &[("PS3_GAME", 19, S, 2)]));
        put(
            19,
            &dir(
                19,
                18,
                &[("PARAM.SFO;1", 23, sfo.len(), 0), ("USRDIR", 20, S, 2)],
            ),
        );
        put(
            20,
            &dir(
                20,
                19,
                &[
                    ("BUILT", 22, S, 2),
                    ("EBOOT.BIN;1", 24, 8, 0),
                    ("PACKED", 21, S, 2),
                ],
            ),
        );
        put(21, &dir(21, 20, &[("A.PSARC;1", 25, 900, 0)]));
        put(22, &dir(22, 20, &[("A.BIN;1", 26, 5, 0)]));
        put(23, &sfo);
        put(24, b"SCE\0rest");
        put(25, &[b"PSAR".to_vec(), vec![7; 896]].concat());
        put(26, b"built");
        let cipher = aes::Aes128::new(&KEY.into());
        for sector in 24..26usize {
            let mut last = [0u8; 16];
            last[12..].copy_from_slice(&(sector as u32).to_be_bytes());
            for block in img[sector * S..(sector + 1) * S].as_chunks_mut::<16>().0 {
                let mut b = [0u8; 16];
                for i in 0..16 {
                    b[i] = block[i] ^ last[i];
                }
                let mut b = aes::Block::from(b);
                cipher.encrypt_block(&mut b);
                block.copy_from_slice(&b);
                last.copy_from_slice(&b);
            }
        }
        fs::write(at, img).unwrap();
    }

    fn hex(key: u8) -> String {
        format!("{key:02x}").repeat(16)
    }

    #[test]
    fn a_disc_image_opens_with_its_own_key_only() {
        let t = std::env::temp_dir().join(format!("aph-gui-key-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let (dl, keys) = (t.join("Games"), t.join("Disc Keys"));
        fs::create_dir_all(&dl).unwrap();
        fs::create_dir_all(&keys).unwrap();
        let iso = dl.join("Crack (USA).iso");
        locked_iso(&iso, "BCUS98124");
        let mut s = Store::new(t.join("Aphelion"), &crate::profile::ACIT);
        let no = Progress::default;
        let why = |r| match r {
            Err(ImportError::NeedsKey(w)) => w,
            r => panic!("{r:?}"),
        };
        let w = why(s.import_game(&iso, &[], &no()));
        assert!(w.contains("the small zip it came in"), "{w}");
        // Another disc's key with this one's name, then the right one in Redump's zip.
        let wrong = keys.join("Crack (USA).dkey");
        fs::write(&wrong, hex(0x11)).unwrap();
        let w = why(s.import_game(&iso, std::slice::from_ref(&wrong), &no()));
        assert!(
            w.starts_with("Crack (USA).dkey is the key of another disc"),
            "{w}"
        );
        let zip = keys.join("whatever.zip");
        let mut z = zip::ZipWriter::new(File::create(&zip).unwrap());
        z.start_file("Crack (USA).dkey", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut z, hex(0x5a).to_uppercase().as_bytes()).unwrap();
        z.finish().unwrap();
        s.import_game(&iso, &[wrong, zip.clone()], &no()).unwrap();
        let game = s.game_copy().join("PS3_GAME/USRDIR");
        assert_eq!(&fs::read(game.join("EBOOT.BIN")).unwrap(), b"SCE\0rest");
        // Kept once, for repairs, in the usual form; nothing else is left of it.
        assert!(!s.data().join("import.dkey").exists());

        // Beside the image it is found without asking, in a folder with another disc's too.
        fs::write(dl.join("a.txt"), hex(0x22)).unwrap();
        fs::copy(&zip, dl.join("Crack (USA).zip")).unwrap();
        s.import_game(&iso, &[], &no()).unwrap();
        // Another game says so before it asks for a key.
        let eu = t.join("eu.iso");
        locked_iso(&eu, "BCES00511");
        assert!(matches!(
            s.import_game(&eu, &[], &no()),
            Err(ImportError::Failed(w)) if w.contains("European disc")
        ));
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn a_stopped_or_failed_import_keeps_the_game_there() {
        let t = std::env::temp_dir().join(format!("aph-gui-import-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let mut s = Store::new(t.clone(), &crate::profile::ACIT);
        let zip = t.join("été 1.zip");
        game_zip(&zip, 1000);
        s.import_game(&zip, &[], &Progress::default()).unwrap();
        let level = s.game_copy().join("PS3_GAME/USRDIR/packed/a.psarc");
        assert_eq!(fs::metadata(&level).unwrap().len(), 1004);

        // Stopped before the first byte, then a file that isn't a game: the game stays.
        let other = t.join("other.zip");
        game_zip(&other, 5000);
        let stop = Progress::default();
        stop.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(s.import_game(&other, &[], &stop), Err(ImportError::Stopped));
        fs::write(t.join("bad.iso"), b"not a disc").unwrap();
        assert!(matches!(
            s.import_game(&t.join("bad.iso"), &[], &Progress::default()),
            Err(ImportError::Failed(_))
        ));
        assert_eq!(fs::metadata(&level).unwrap().len(), 1004);
        // The half copy waits, survives a new start, and never counts as the game.
        assert_eq!(
            s.pending_import().unwrap().source.path(),
            crate::util::canonical(&other).unwrap()
        );
        fs::remove_dir_all(s.game_copy().join("PS3_GAME")).unwrap();
        let mut s = Store::new(t.clone(), &crate::profile::ACIT);
        assert_eq!(s.game().status, "Not imported yet");
        s.import_game(&other, &[], &Progress::default()).unwrap();
        assert_eq!(fs::metadata(&level).unwrap().len(), 5004);
        assert!(s.pending_import().is_none());
        fs::remove_dir_all(&t).unwrap();
    }
}
