//! Save slots kept in step between devices (docs/save-sync.md).
//!
//! A save slot is one directory under `dev_hdd0/home/<user>/savedata` (`BCUS98124_SAVE_3`):
//! `GAME.SAV`, `PARAM.SFO`, `PARAM.PFD` and `ICON0.PNG`. It moves as one unit: its hash covers
//! the sorted file names and every byte, and a slot is only ever replaced whole, by renaming a
//! fully written copy into place. Files from two versions of a slot are never mixed.
//!
//! Merging never deletes a slot. A slot only the other side has is added. For a slot both sides
//! have with different contents, the savedata folder remembers which version both had last: when
//! only one side changed since, that side's copy is taken whole. When both did, or nothing is
//! remembered, the game's own merge decides, else the longer play time (the `DETAIL=H:MM Time
//! Played` line of `PARAM.SFO`); when that is equal or unknown, ours stays. The copy that is
//! replaced, or theirs when ours stays, goes to the backups folder, so neither is lost.
//!
//! [`pull`] brings another store's newer slots in, [`push`] sends ours out. The other store is a
//! [`Transport`]: [`DirTransport`] is a folder (another device's savedata pulled over adb, a
//! synced folder), and with the `net` feature [`peers::PeerTransport`] syncs directly with paired
//! devices over iroh (meld; docs/save-sync.md).
//!
//! The core knows nothing about any one game. What a game adds (which folders are its slots,
//! how to read a slot's title and play time, an optional field-level merge) sits behind
//! [`games::Game`]; [`games::game_for`] picks it by title id, and unknown games sync whole slots.

pub mod acit;
#[cfg(feature = "net")]
pub mod around;
#[cfg(feature = "net")]
pub mod cloud;
pub mod deleted;
#[cfg(test)]
mod deleted_tests;
pub mod games;
pub mod host;
#[cfg(feature = "net")]
pub mod logs;
#[cfg(feature = "net")]
pub mod nearby;
#[cfg(test)]
mod newest_play;
pub mod nexus;
pub mod one_game;
#[cfg(feature = "net")]
pub mod peers;
pub mod qfb;
#[cfg(feature = "net")]
pub mod standby;
pub mod story;
pub mod testsave;
pub mod tod;
pub mod warp;

use deleted::Deletes;
use games::game_for;
use one_game::Memory;

use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// One save slot as found on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    /// The directory name, `BCUS98124_SAVE_3`.
    pub name: String,
    /// SHA-256 over the sorted file names and contents.
    pub hash: [u8; 32],
    /// The total size of its files in bytes.
    pub size: u64,
    /// Minutes played, from `PARAM.SFO`'s `DETAIL` (or the game's own [`games::Game::meta`]).
    pub play_minutes: Option<u32>,
    /// Where the save was made, from `PARAM.SFO`'s `SUB_TITLE`.
    pub place: Option<String>,
    /// The game's name for it, from `PARAM.SFO`'s `TITLE`.
    pub title: Option<String>,
}

impl Slot {
    /// The first 8 hex digits of the hash, for reports.
    #[must_use]
    pub fn short_hash(&self) -> String {
        use std::fmt::Write;
        self.hash[..4].iter().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
    }
}

/// The files of a slot directory, sorted by name. Dot files (a copy in progress) and anything
/// that isn't a file (a stray subdirectory) are not part of a slot: they are left out of its
/// hash and its copies, and go to the backups with the slot if it is replaced.
pub(crate) fn slot_files(dir: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if !entry.path().is_file() {
            continue;
        }
        files.push((name, entry.path()));
    }
    files.sort();
    Ok(files)
}

/// Reads one slot directory.
///
/// # Errors
/// The directory or a file in it can't be read.
pub fn read_slot(dir: &Path) -> io::Result<Slot> {
    let mut hasher = Sha256::new();
    let mut size = 0;
    for (name, path) in slot_files(dir)? {
        let bytes = fs::read(&path)?;
        hasher.update(name.as_bytes());
        hasher.update([0]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
        size += bytes.len() as u64;
    }
    let name = dir
        .file_name()
        .map_or_default(|n| n.to_string_lossy().into_owned());
    let meta = game_for(&name).meta(dir);
    Ok(Slot {
        name,
        hash: hasher.finalize().into(),
        size,
        play_minutes: meta.play_minutes,
        place: meta.place,
        title: meta.title,
    })
}

/// A `PARAM.SFO` as `KEY=value` lines. The console's binary PSF (`\0PSF`, the format newer
/// runtimes write) has its text entries read out; the runtime's older text form is used as is.
#[must_use]
pub fn sfo_text(bytes: &[u8]) -> String {
    let u16_at = |o: usize| {
        bytes
            .get(o..o + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let u32_at = |o: usize| {
        bytes
            .get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    if !bytes.starts_with(b"\0PSF") {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let (Some(keys), Some(data), Some(count)) = (u32_at(8), u32_at(12), u32_at(16)) else {
        return String::new();
    };
    let mut out = String::new();
    for i in 0..count.min(256) {
        let e = 20 + i * 16;
        let (Some(key_off), Some(fmt), Some(len), Some(data_off)) =
            (u16_at(e), u16_at(e + 2), u32_at(e + 4), u32_at(e + 12))
        else {
            break;
        };
        if fmt != 0x0204 && fmt != 0x0004 {
            continue; // numbers and binary blobs: not needed here
        }
        let key_start = keys + usize::from(key_off);
        let Some(key_bytes) = bytes.get(key_start..) else {
            continue;
        };
        let key = key_bytes.split(|&b| b == 0).next().unwrap_or_default();
        let Some(value) = bytes.get(data + data_off..data + data_off + len) else {
            continue;
        };
        let value = value.split(|&b| b == 0).next().unwrap_or_default();
        out.push_str(&String::from_utf8_lossy(key));
        out.push('=');
        out.push_str(&String::from_utf8_lossy(value).replace('\n', " "));
        out.push('\n');
    }
    out
}

pub(crate) fn sfo_value<'a>(sfo: &'a str, key: &str) -> Option<&'a str> {
    sfo.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim_matches(char::from(0)).trim() == key)
            .then(|| v.trim_end_matches(char::from(0)).trim())
    })
}

/// Minutes played from a `PARAM.SFO` whose `DETAIL` reads `H:MM Time Played`.
#[must_use]
pub fn play_minutes(sfo: &str) -> Option<u32> {
    let detail = sfo_value(sfo, "DETAIL")?;
    let time = detail.split_whitespace().next()?;
    let (h, m) = time.split_once(':')?;
    h.parse::<u32>()
        .ok()?
        .checked_mul(60)?
        .checked_add(m.parse::<u32>().ok()?)
}

/// Every save slot in a savedata directory (every game's: a folder named for a title id), by
/// name. A missing directory has none.
///
/// # Errors
/// The directory or a slot in it can't be read.
pub fn read_savedata(dir: &Path) -> io::Result<Vec<Slot>> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut slots = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if games::is_slot_name(&name) && entry.file_type()?.is_dir() {
            slots.push(read_slot(&entry.path())?);
        }
    }
    slots.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(slots)
}

/// What a merge does with one of the other side's slots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Both sides have the same contents.
    Same(Slot),
    /// Only the other side has it: it is added.
    Add(Slot),
    /// The other side's is newer: it replaces ours, and ours goes to the backups.
    Replace { ours: Slot, theirs: Slot },
    /// Ours is newer: it stays.
    KeepOurs { ours: Slot, theirs: Slot },
    /// They differ and neither is newer (equal or unknown play times): ours stays and theirs is
    /// kept in the backups.
    Conflict { ours: Slot, theirs: Slot },
    /// Both changed and the game's save layout is known (A Crack in Time, [`acit`]): the two
    /// were merged field by field. The merged slot replaced the receiving side's copy, which
    /// went to the backups. `notes` says what came from where.
    Merged {
        ours: Slot,
        theirs: Slot,
        notes: Vec<String>,
    },
    /// The player deleted it on one side ([`deleted`]), so it goes on the receiving side too. A pull
    /// puts our copy in the backups.
    Delete(Slot),
}

/// The steps that bring the other side's slots into ours. Slots only we have are left alone.
#[must_use]
pub fn plan(ours: &[Slot], theirs: &[Slot]) -> Vec<Step> {
    theirs
        .iter()
        .map(|t| match ours.iter().find(|o| o.name == t.name) {
            None => Step::Add(t.clone()),
            Some(o) if o.hash == t.hash => Step::Same(t.clone()),
            Some(o) => {
                let (ours, theirs) = (o.clone(), t.clone());
                match (o.play_minutes, t.play_minutes) {
                    (Some(a), Some(b)) if b > a => Step::Replace { ours, theirs },
                    (Some(a), Some(b)) if b < a => Step::KeepOurs { ours, theirs },
                    _ => Step::Conflict { ours, theirs },
                }
            }
        })
        .collect()
}

/// Another store of slots: another device, a server, a folder.
pub trait Transport: Send {
    /// Every slot it holds.
    ///
    /// # Errors
    /// The store can't be read.
    fn slots(&self) -> io::Result<Vec<Slot>>;
    /// Writes the files of slot `name` into `dest`, an empty directory.
    ///
    /// # Errors
    /// The slot can't be read or written out.
    fn fetch(&self, name: &str, dest: &Path) -> io::Result<()>;
    /// Makes slot `name` the contents of the directory `from`, whole, keeping the version it
    /// replaces.
    ///
    /// # Errors
    /// The store can't be written.
    fn store(&self, name: &str, from: &Path) -> io::Result<()>;
    /// The versions of slot `name` that devices saved apart, with a folder of each, when the
    /// store holds more than one ([`Transport::slots`] then lists one of them). Empty
    /// otherwise.
    ///
    /// # Errors
    /// A version can't be read.
    fn versions(&self, _name: &str) -> io::Result<Vec<(Slot, PathBuf)>> {
        Ok(Vec::new())
    }
    /// The folder the store's slots are in, which names the store: what a savedata folder
    /// remembers is about one store. None: nothing is remembered.
    fn place(&self) -> Option<PathBuf> {
        None
    }
    /// The slots the player deleted, or put back since: the latest mark of each. The store still
    /// has a copy of a deleted slot, for versions that know no marks.
    ///
    /// # Errors
    /// The store can't be read.
    fn marks(&self) -> io::Result<deleted::Marks> {
        Ok(deleted::Marks::new())
    }
    /// Adds `new` to the store's marks; of two for a slot the later counts.
    ///
    /// # Errors
    /// The store can't be written.
    fn mark(&self, _new: &deleted::Marks) -> io::Result<()> {
        Ok(())
    }
}

/// Where a mirror keeps the versions devices saved apart: `.versions/<n>/<slot>`.
const VERSIONS: &str = ".versions";

/// The versions of slot `name` in the mirror `root`.
fn mirror_versions(root: &Path, name: &str) -> io::Result<Vec<(Slot, PathBuf)>> {
    (0..)
        .map(|n| root.join(VERSIONS).join(n.to_string()))
        .take_while(|d| d.is_dir())
        .map(|d| d.join(name))
        .filter(|d| d.is_dir())
        .map(|d| Ok((read_slot(&d)?, d)))
        .collect()
}

/// Copies the files of one slot directory into another (APFS clones them), keeping each file's
/// write time and giving the directory the newest of them: the game lists saves by the
/// directory's time, so a synced slot keeps the time it was saved, not the time it arrived.
pub(crate) fn copy_slot_files(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    let mut newest = None;
    for (name, path) in slot_files(from)? {
        let dest = to.join(&name);
        fs::copy(&path, &dest)?;
        let t = fs::metadata(&path)?.modified()?;
        set_file_time(&dest, t)?;
        newest = newest.max(Some(t));
    }
    if let Some(t) = newest {
        set_dir_time(to, t)?;
    }
    Ok(())
}

/// When a slot was last written: the newest write time of its files.
pub(crate) fn slot_time(dir: &Path) -> io::Result<Option<SystemTime>> {
    let mut newest = None;
    for (_, path) in slot_files(dir)? {
        newest = newest.max(Some(fs::metadata(path)?.modified()?));
    }
    Ok(newest)
}

/// When the slot in `a` was saved compared to the one in `b`, to the millisecond (what a sync
/// keeps); `Equal` when either time isn't known or can't be right (a clock that was never set).
pub(crate) fn saved_order(a: &Path, b: &Path) -> std::cmp::Ordering {
    match (saved_ms(a), saved_ms(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => std::cmp::Ordering::Equal,
    }
}

/// When the slot in `dir` was saved, in ms since 1970; none when that isn't known or can't be right.
pub(crate) fn saved_ms(dir: &Path) -> Option<u64> {
    /// 2020: before any of this could save.
    const SET: u64 = 1_577_836_800_000;
    let t = slot_time(dir).ok()??;
    let ms = t.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_millis();
    u64::try_from(ms).ok().filter(|&ms| ms > SET)
}

/// Gives a slot merged from `a` and `b` the later of their times, the same on every device.
pub(crate) fn set_later_time(out: &Path, a: &Path, b: &Path) -> io::Result<()> {
    slot_time(a)?
        .max(slot_time(b)?)
        .map_or(Ok(()), |t| set_slot_time(out, t))
}

/// Sets the write time of a slot's files and its directory to `t`.
pub(crate) fn set_slot_time(dir: &Path, t: SystemTime) -> io::Result<()> {
    for (_, path) in slot_files(dir)? {
        set_file_time(&path, t)?;
    }
    set_dir_time(dir, t)
}

/// Sets a file's write time without opening it for writing, so a read-only save file (copied
/// off a console or restored from a backup; `fs::copy` keeps its mode) syncs too: Unix sets
/// it through a read handle (`futimens` needs ownership, not write access), Windows through
/// a handle with only attribute-write access.
fn set_file_time(path: &Path, t: SystemTime) -> io::Result<()> {
    #[cfg(windows)]
    let f = {
        use std::os::windows::fs::OpenOptionsExt;
        /// `FILE_WRITE_ATTRIBUTES`.
        const WRITE_ATTRIBUTES: u32 = 0x100;
        fs::File::options()
            .access_mode(WRITE_ATTRIBUTES)
            .open(path)?
    };
    #[cfg(not(windows))]
    let f = fs::File::open(path)?;
    f.set_modified(t)
}

/// Sets a directory's write time. Windows opens a directory only with
/// `FILE_FLAG_BACKUP_SEMANTICS`, and needs no more than attribute-write access for this.
fn set_dir_time(dir: &Path, t: SystemTime) -> io::Result<()> {
    #[cfg(windows)]
    let f = {
        use std::os::windows::fs::OpenOptionsExt;
        /// `FILE_WRITE_ATTRIBUTES`.
        const WRITE_ATTRIBUTES: u32 = 0x100;
        /// `FILE_FLAG_BACKUP_SEMANTICS`.
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        fs::File::options()
            .access_mode(WRITE_ATTRIBUTES)
            .custom_flags(BACKUP_SEMANTICS)
            .open(dir)?
    };
    #[cfg(not(windows))]
    let f = fs::File::open(dir)?;
    f.set_modified(t)
}

/// Copies a whole directory tree (a full backup before a merge).
///
/// # Errors
/// Something in it can't be read or written.
pub fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &dest)?;
        } else {
            fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

/// Puts the fully written slot `staged` in place as `dir/name`, moving the one there (if any)
/// to `backups/name`. Two renames, so not atomic: when the second fails the old slot is put
/// back, and a crash between them leaves it in the backups only.
fn swap_in(dir: &Path, name: &str, staged: &Path, backups: &Path) -> io::Result<()> {
    let target = dir.join(name);
    let moved = if target.exists() {
        fs::create_dir_all(backups)?;
        let backup = unused(&backups.join(name));
        move_dir(&target, &backup)?;
        Some(backup)
    } else {
        None
    };
    fs::rename(staged, &target).inspect_err(|_| {
        if let Some(backup) = &moved {
            let _ = move_dir(backup, &target);
        }
    })?;
    // The slot's directory time is when it was saved (its newest file), not when it arrived.
    // Best effort: the swap has already happened, so a failure here must not report it failed.
    if let Ok(Some(t)) = slot_time(&target) {
        let _ = set_dir_time(&target, t);
    }
    Ok(())
}

/// Renames a directory, or copies it and removes the original when `to` is on another file
/// system (a backups folder on another disk).
fn move_dir(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            copy_tree(from, to)?;
            fs::remove_dir_all(from)
        }
        r => r,
    }
}

/// Where the backups already hold a kept copy (`NAME.other`, `NAME.other.2`, ...) of `slot`
/// as it is now.
fn kept(backups: &Path, slot: &Slot) -> Option<PathBuf> {
    let prefix = format!("{}.other", slot.name);
    fs::read_dir(backups)
        .into_iter()
        .flatten()
        .flatten()
        .find(|e| {
            e.file_name().to_string_lossy().starts_with(&prefix)
                && read_slot(&e.path()).is_ok_and(|s| s.hash == slot.hash)
        })
        .map(|e| e.path())
}

/// Holds the sync lock of the savedata directory `dir` (a `.savesync.lock` file in it) until
/// the file is dropped: one pull or push at a time on a directory, across threads and
/// processes (the launcher's push after play and the game's last autosave push, a Sync now
/// during either). They share the `.incoming-` and `.merged-` directories.
fn lock_dir(dir: &Path) -> io::Result<fs::File> {
    let f = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(".savesync.lock"))?;
    f.lock()?;
    Ok(f)
}

/// `path`, or `path.2`, `path.3` ... if it is taken.
fn unused(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    (2..u32::MAX)
        .map(|n| PathBuf::from(format!("{}.{n}", path.display())))
        .find(|p| !p.exists())
        .unwrap_or_else(|| path.to_path_buf())
}

/// A slot fetched into a staging directory beside its place, checked against the hash it was
/// listed with.
fn stage(t: &dyn Transport, dir: &Path, slot: &Slot) -> io::Result<PathBuf> {
    let staged = dir.join(format!(".incoming-{}", slot.name));
    if staged.exists() {
        fs::remove_dir_all(&staged)?; // our own leftover from an interrupted pull
    }
    fs::create_dir_all(&staged)?;
    t.fetch(&slot.name, &staged)?;
    let got = read_slot(&staged)?;
    if got.hash != slot.hash {
        fs::remove_dir_all(&staged)?;
        return Err(io::Error::other(format!(
            "{}: changed while it was copied ({} listed, {} copied)",
            slot.name,
            slot.short_hash(),
            got.short_hash()
        )));
    }
    Ok(staged)
}

/// What a field merge of two slot directories came to.
enum FieldMerge {
    /// The merge is `a` itself: `b` brought nothing new.
    A,
    /// The merge is `b` itself.
    B,
    /// Something of both: the merged slot is written to the given directory.
    Both(Vec<String>),
}

/// Which side of a slot changed since both had the same version.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Changed {
    Ours,
    Theirs,
    /// Both, or nothing is remembered.
    Both,
}

/// The version of each slot both sides last had, as [`Memory`] keeps it; none for a store with no
/// place.
struct Last(Option<Memory>);

impl Last {
    fn open(dir: &Path, t: &dyn Transport) -> Self {
        Self(t.place().map(|p| Memory::of_folder(dir, &p)))
    }

    fn changed(&self, ours: &Slot, theirs: &Slot) -> Changed {
        let known = self.0.as_ref().map_or(&[][..], |m| m.known(&ours.name));
        if known.contains(&theirs.hash) {
            Changed::Ours
        } else if known.contains(&ours.hash) {
            Changed::Theirs
        } else {
            Changed::Both
        }
    }

    /// Whether `ours` is as the store had it.
    fn had(&self, ours: &Slot) -> bool {
        let known = self.0.as_ref().map_or(&[][..], |m| m.known(&ours.name));
        known.contains(&ours.hash)
    }

    fn set(&mut self, name: &str, known: Vec<[u8; 32]>) -> io::Result<()> {
        self.0
            .as_mut()
            .map_or(Ok(()), |m| m.remember(name, known, None))
    }
}

/// Merges slot directories `a` and `b` of slot `name` field by field into `out` (made only for
/// [`FieldMerge::Both`]): the base side's files with the merged ones written over them. `None`
/// when the slot's game has no field merge or either copy isn't a layout it knows; the caller
/// falls back to the whole-slot rule. On a tie in progress the contents decide, whichever is `a`.
fn field_merge(name: &str, a: &Path, b: &Path, out: &Path) -> io::Result<Option<FieldMerge>> {
    let Some(m) = game_for(name).merge(a, b) else {
        return Ok(None);
    };
    let same_as = |dir: &Path| {
        m.files
            .iter()
            .all(|(f, bytes)| fs::read(dir.join(f)).is_ok_and(|have| have == *bytes))
    };
    match (same_as(a), same_as(b)) {
        // Only their other files differ.
        (true, true) if m.base_is_b => return Ok(Some(FieldMerge::B)),
        (true, _) => return Ok(Some(FieldMerge::A)),
        (false, true) => return Ok(Some(FieldMerge::B)),
        (false, false) => {}
    }
    if out.exists() {
        fs::remove_dir_all(out)?; // our own leftover from an interrupted merge
    }
    copy_slot_files(if m.base_is_b { b } else { a }, out)?;
    for (f, bytes) in &m.files {
        fs::write(out.join(f), bytes)?;
    }
    set_later_time(out, a, b)?;
    Ok(Some(FieldMerge::Both(m.notes)))
}

/// Brings `t`'s newer and missing slots into the savedata directory `dir`.
///
/// A slot both sides changed is merged field by field when its game has a merge for it
/// ([`games::Game::merge`]); otherwise the newer play time wins. Replaced slots and conflicting copies go to `backups` (made only when
/// needed). Returns the steps taken.
///
/// # Errors
/// A slot can't be read, copied or moved. Steps before the failing one stay done.
pub fn pull(dir: &Path, backups: &Path, t: &dyn Transport) -> io::Result<Vec<Step>> {
    pull_except(dir, backups, t, &|_| true, &|_| false, true).map(|(steps, _)| steps)
}

/// [`pull`] for one game: only the slots under its title ids `ids`. A store can hold every
/// game's slots, and the others are not for this game's savedata folder.
///
/// # Errors
/// As [`pull`].
pub fn pull_only(
    dir: &Path,
    backups: &Path,
    t: &dyn Transport,
    ids: &[&str],
) -> io::Result<Vec<Step>> {
    let ours = |name: &str| games::is_under(ids, name);
    pull_except(dir, backups, t, &ours, &|_| false, true).map(|(steps, _)| steps)
}

/// [`pull_only`] while the game runs (Sync now in the in-game menu).
///
/// Our slots whose files changed within `quiet` may be mid-save, so they are left as they are and named in the second list;
/// they sync once the game has finished with them. Same rule as the [`Watcher`].
///
/// `playing`: a game has its save in memory and will write that over what is brought in here, so
/// what is brought in doesn't count as had: the next sync still knows the game's save has none of it.
///
/// # Errors
/// As [`pull`].
pub fn pull_quiet(
    dir: &Path,
    backups: &Path,
    t: &dyn Transport,
    ids: &[&str],
    quiet: std::time::Duration,
    playing: bool,
) -> io::Result<(Vec<Step>, Vec<String>)> {
    let now = std::time::SystemTime::now();
    let ours = |name: &str| games::is_under(ids, name);
    let busy = |name: &str| {
        let slot = dir.join(name);
        slot.is_dir()
            && newest_change(&slot)
                .map_or(true, |t| now.duration_since(t).unwrap_or_default() < quiet)
    };
    pull_except(dir, backups, t, &ours, &busy, !playing)
}

impl Step {
    /// The slot's folder name.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Same(t) | Self::Add(t) | Self::Delete(t) => &t.name,
            Self::Replace { theirs, .. }
            | Self::KeepOurs { theirs, .. }
            | Self::Conflict { theirs, .. }
            | Self::Merged { theirs, .. } => &theirs.name,
        }
    }
}

/// [`pull`] of the slots `wanted` names, leaving those `busy` names as they are: returns the
/// steps taken and the slots left. `remember`: what is here now counts as had.
fn pull_except(
    dir: &Path,
    backups: &Path,
    t: &dyn Transport,
    wanted: &dyn Fn(&str) -> bool,
    busy: &dyn Fn(&str) -> bool,
    remember: bool,
) -> io::Result<(Vec<Step>, Vec<String>)> {
    fs::create_dir_all(dir)?;
    let _lock = lock_dir(dir)?;
    let mut last = Last::open(dir, t);
    let mut held = Vec::new();
    let mut theirs = t.slots()?;
    theirs.retain(|s| wanted(&s.name));
    // Our slots first: one the game deletes in between is then in its deleted folder.
    let mut ours = read_savedata(dir)?;
    let mut deletes = Deletes::open(dir, t)?;
    // A running game has its save open; what was deleted elsewhere goes before the next start.
    let wait = |name: &str| !remember || !wanted(name) || busy(name);
    let gone = deletes.apply(&ours, backups, &wait, &|s| last.had(s))?;
    ours.retain(|o| gone.iter().all(|g| g.name != o.name));
    deletes.hide(t, &mut theirs);
    let mut steps = plan(&ours, &theirs);
    steps.retain(|s| {
        let wait = !matches!(s, Step::Same(_)) && busy(s.name());
        if wait {
            held.push(s.name().to_owned());
        }
        !wait
    });
    for step in &mut steps {
        let theirs = match step {
            Step::Same(t) | Step::Add(t) | Step::Delete(t) => t.hash,
            Step::Replace { theirs, .. }
            | Step::KeepOurs { theirs, .. }
            | Step::Conflict { theirs, .. }
            | Step::Merged { theirs, .. } => theirs.hash,
        };
        pull_one(dir, backups, t, &last, step)?;
        // A conflict stays one until the player goes on with a copy.
        if remember && !matches!(step, Step::Conflict { .. }) {
            last.set(step.name(), vec![theirs])?;
        }
    }
    steps.splice(0..0, gone.into_iter().map(Step::Delete));
    Ok((steps, held))
}

/// One step of a pull, which becomes what was done.
fn pull_one(
    dir: &Path,
    backups: &Path,
    t: &dyn Transport,
    last: &Last,
    step: &mut Step,
) -> io::Result<()> {
    let (Step::Replace { ours, theirs }
    | Step::KeepOurs { ours, theirs }
    | Step::Conflict { ours, theirs }) = step
    else {
        return whole_slot_pull(dir, backups, t, step);
    };
    let (ours, theirs) = (ours.clone(), theirs.clone());
    let changed = last.changed(&ours, &theirs);
    if changed == Changed::Ours {
        *step = Step::KeepOurs { ours, theirs };
        return Ok(());
    }
    let here = dir.join(&ours.name);
    let staged = stage(t, dir, &theirs)?;
    if changed == Changed::Theirs {
        if game_for(&ours.name).put_back(&staged, &here) {
            fs::remove_dir_all(&staged)?;
            *step = Step::KeepOurs { ours, theirs };
        } else {
            swap_in(dir, &theirs.name, &staged, backups)?;
            *step = Step::Replace { ours, theirs };
        }
        return Ok(());
    }
    let merged = dir.join(format!(".merged-{}", theirs.name));
    match field_merge(&ours.name, &here, &staged, &merged)? {
        Some(FieldMerge::A) => {
            fs::remove_dir_all(&staged)?;
            *step = Step::KeepOurs { ours, theirs };
        }
        Some(FieldMerge::B) => {
            swap_in(dir, &theirs.name, &staged, backups)?;
            *step = Step::Replace { ours, theirs };
        }
        Some(FieldMerge::Both(notes)) => {
            fs::remove_dir_all(&staged)?;
            swap_in(dir, &theirs.name, &merged, backups)?;
            *step = Step::Merged {
                ours,
                theirs,
                notes,
            };
        }
        None => {
            fs::remove_dir_all(&staged)?;
            whole_slot_pull(dir, backups, t, step)?;
        }
    }
    Ok(())
}

/// One step of a pull by the whole-slot rule (newer play time wins).
fn whole_slot_pull(dir: &Path, backups: &Path, t: &dyn Transport, step: &Step) -> io::Result<()> {
    match step {
        Step::Add(theirs) | Step::Replace { theirs, .. } => {
            let staged = stage(t, dir, theirs)?;
            swap_in(dir, &theirs.name, &staged, backups)?;
        }
        Step::Conflict { theirs, .. } => {
            // Their copy, checked against its listed hash, kept once: a pull before every
            // start would otherwise add another copy of the same conflict each time.
            if kept(backups, theirs).is_none() {
                let staged = stage(t, dir, theirs)?;
                fs::create_dir_all(backups)?;
                move_dir(
                    &staged,
                    &unused(&backups.join(format!("{}.other", theirs.name))),
                )?;
            }
        }
        Step::Same(_) | Step::KeepOurs { .. } | Step::Merged { .. } | Step::Delete(_) => {}
    }
    Ok(())
}

/// Sends the savedata directory `dir`'s newer and missing slots to `t`.
///
/// A slot both sides changed is merged field by field when its layout is known, and the merge is sent. The
/// steps are from `t`'s side: an [`Step::Add`], [`Step::Replace`] or [`Step::Merged`] is a slot
/// sent.
///
/// # Errors
/// A slot can't be read or stored.
pub fn push(dir: &Path, t: &dyn Transport) -> io::Result<Vec<Step>> {
    let _lock = dir.is_dir().then(|| lock_dir(dir)).transpose()?;
    push_slots(dir, dir, read_savedata(dir)?, t, &|_| true)
}

/// [`push`] for one game: only the slots under its title ids `ids`. Another game's slots in
/// `dir` (an app that synced every slot put them there) stay there and are not sent.
///
/// # Errors
/// As [`push`].
pub fn push_only(dir: &Path, t: &dyn Transport, ids: &[&str]) -> io::Result<Vec<Step>> {
    let _lock = dir.is_dir().then(|| lock_dir(dir)).transpose()?;
    let mut slots = read_savedata(dir)?;
    slots.retain(|s| games::is_under(ids, &s.name));
    push_slots(dir, dir, slots, t, &|name| games::is_under(ids, name))
}

/// [`push`] for the slots `slots` of the savedata folder `savedata`, whose copies to send are
/// `dir/<name>`, and for the deletes of the slots `wanted` names.
fn push_slots(
    savedata: &Path,
    dir: &Path,
    mut slots: Vec<Slot>,
    t: &dyn Transport,
    wanted: &dyn Fn(&str) -> bool,
) -> io::Result<Vec<Step>> {
    let mut theirs = t.slots()?;
    if !savedata.is_dir() {
        return Ok(Vec::new());
    }
    let mut last = Last::open(savedata, t);
    let mut deletes = Deletes::open(savedata, t)?;
    deletes.before_push(&mut slots, &|s| last.had(s))?;
    let mut done = send_deletes(&mut deletes, t, &theirs, wanted)?;
    // The deleted version is no save to merge with.
    deletes.hide(t, &mut theirs);
    let mut steps = plan(&theirs, &slots);
    for step in &mut steps {
        push_one(dir, t, &mut last, step)?;
    }
    deletes.send_kept(t, &slots)?;
    done.append(&mut steps);
    Ok(done)
}

/// Tells the store what was deleted here; `theirs` are its slots.
fn send_deletes(
    deletes: &mut Deletes,
    t: &dyn Transport,
    theirs: &[Slot],
    wanted: &dyn Fn(&str) -> bool,
) -> io::Result<Vec<Step>> {
    let sent = deletes.send(t, wanted)?;
    let slot = |(name, hash): (String, [u8; 32])| {
        let stored = theirs.iter().find(|s| s.name == name && s.hash == hash);
        stored.cloned().unwrap_or(Slot {
            name,
            hash,
            size: 0,
            play_minutes: None,
            place: None,
            title: None,
        })
    };
    Ok(sent.into_iter().map(slot).map(Step::Delete).collect())
}

/// One step of a push, which becomes what was done.
fn push_one(dir: &Path, t: &dyn Transport, last: &mut Last, step: &mut Step) -> io::Result<()> {
    let (stored, ours) = match step {
        Step::Same(s) => return last.set(&s.name, vec![s.hash]),
        Step::Add(ours) => {
            t.store(&ours.name, &dir.join(&ours.name))?;
            return last.set(&ours.name, vec![ours.hash]);
        }
        Step::Merged { .. } | Step::Delete(_) => return Ok(()),
        Step::Replace { ours, theirs }
        | Step::KeepOurs { ours, theirs }
        | Step::Conflict { ours, theirs } => (ours.clone(), theirs.clone()),
    };
    let here = dir.join(&ours.name);
    let merged = dir.join(format!(".merged-{}", ours.name));
    let changed = last.changed(&ours, &stored);
    let result = if changed == Changed::Ours {
        Some(FieldMerge::A)
    } else {
        let staged = stage(t, dir, &stored)?;
        let r = if changed == Changed::Both {
            field_merge(&ours.name, &here, &staged, &merged)
        } else if game_for(&ours.name).put_back(&staged, &here) {
            Ok(Some(FieldMerge::A))
        } else {
            Ok(Some(FieldMerge::B)) // the next pull takes it
        };
        fs::remove_dir_all(&staged)?;
        r?
    };
    let deliver = |last: &mut Last, from: &Path| {
        // Both, until it is sent: killed in between, ours is still the one that changed.
        last.set(&ours.name, vec![stored.hash, ours.hash])?;
        t.store(&ours.name, from)?;
        last.set(&ours.name, vec![ours.hash])
    };
    match result {
        Some(FieldMerge::A) => {
            deliver(last, &here)?;
            *step = Step::Replace {
                ours: stored,
                theirs: ours,
            };
        }
        Some(FieldMerge::B) => {
            last.set(&ours.name, vec![ours.hash])?;
            *step = Step::KeepOurs {
                ours: stored,
                theirs: ours,
            };
        }
        Some(FieldMerge::Both(notes)) => {
            let sent = deliver(last, &merged);
            fs::remove_dir_all(&merged)?;
            sent?;
            *step = Step::Merged {
                ours: stored,
                theirs: ours,
                notes,
            };
        }
        None if matches!(step, Step::Replace { .. }) => deliver(last, &here)?,
        None => {}
    }
    Ok(())
}

/// Pushes slots as the game saves them while it runs, each from a snapshot taken once the
/// slot has been quiet for a while (docs/save-merge.md, "Sync during play").
///
/// The runtime writes a slot's files in place, one after the other, so a copy taken during a
/// save can be torn. A slot is only copied when none of its files changed for `quiet`, and
/// the copy is only sent when the slot's files didn't change while it was copied and its game
/// finds it whole ([`games::Game::complete`]).
pub struct Watcher {
    dir: PathBuf,
    /// The title ids of the game it watches for ([`games::is_under`]).
    ids: &'static [&'static str],
    quiet: std::time::Duration,
    /// Per slot: the newest file time and the hash last sent or seen.
    seen: std::collections::HashMap<String, (std::time::SystemTime, [u8; 32])>,
}

impl Watcher {
    /// Starts watching `dir` for the slots under the title ids `ids`; what is there now counts
    /// as seen.
    ///
    /// # Errors
    /// The directory can't be read.
    pub fn new(
        dir: &Path,
        ids: &'static [&'static str],
        quiet: std::time::Duration,
    ) -> io::Result<Self> {
        let mut w = Self {
            dir: dir.to_path_buf(),
            ids,
            quiet,
            seen: std::collections::HashMap::new(),
        };
        for s in read_savedata(dir)? {
            let newest = newest_change(&dir.join(&s.name))?;
            w.seen.insert(s.name, (newest, s.hash));
        }
        Ok(w)
    }

    /// Counts slots `names` as seen as they are now: a slot a pull just put in place came from
    /// the store, so it isn't sent back.
    pub fn mark_seen<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        for name in names {
            let src = self.dir.join(name);
            if let (Ok(newest), Ok(slot)) = (newest_change(&src), read_slot(&src)) {
                self.seen.insert(name.to_owned(), (newest, slot.hash));
            }
        }
    }

    /// Counts no slot as seen: the next [`Watcher::poll`] sends every one (a device was just
    /// paired).
    pub fn forget(&mut self) {
        self.seen.clear();
    }

    /// Counts the slots a pull put in place from the store (added or replaced) as seen. A slot
    /// the pull left ours (newer, in conflict) or merged still differs from the store, so the
    /// next [`Watcher::poll`] sends it.
    pub fn mark_pulled(&mut self, steps: &[Step]) {
        self.mark_seen(
            steps
                .iter()
                .filter(|s| matches!(s, Step::Add(_) | Step::Replace { .. }))
                .map(Step::name),
        );
    }

    /// Pushes every slot that changed since the last call and has been quiet since, and the
    /// deletes made since. Returns the steps of the slots sent and deleted.
    ///
    /// # Errors
    /// A slot can't be read, copied or stored. A slot that changed while it was copied is not
    /// an error: it is tried again on a later call.
    pub fn poll(&mut self, t: &dyn Transport) -> io::Result<Vec<Step>> {
        let now = std::time::SystemTime::now();
        let snaps = self.dir.join(".snapshots");
        let mut steps = Vec::new();
        let entries = match fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(steps), // no saves yet
            Err(e) => return Err(e),
        };
        // A slot that is gone and comes back as it was is new again.
        self.seen.retain(|name, _| self.dir.join(name).is_dir());
        let ids = self.ids;
        let under = |name: &str| games::is_under(ids, name);
        {
            let _lock = lock_dir(&self.dir)?;
            let mut deletes = Deletes::open(&self.dir, t)?;
            if deletes.unsent(&under) {
                steps = send_deletes(&mut deletes, t, &t.slots()?, &under)?;
            }
        }
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let wanted = games::is_slot_name(&name) && games::is_under(self.ids, &name);
            if !wanted || !entry.file_type()?.is_dir() {
                continue;
            }
            let src = entry.path();
            let before = newest_change(&src)?;
            if self.seen.get(&name).is_some_and(|(t, _)| *t == before) {
                continue;
            }
            if now.duration_since(before).unwrap_or_default() < self.quiet {
                continue; // maybe still saving
            }
            let snap = snaps.join(&name);
            if snap.exists() {
                fs::remove_dir_all(&snap)?;
            }
            copy_slot_files(&src, &snap)?;
            let copied = read_slot(&snap)?;
            let source = read_slot(&src)?;
            let unchanged = newest_change(&src)? == before && source.hash == copied.hash;
            // A copy its game doesn't find whole (a write cut short) is not sent.
            let valid = game_for(&name).complete(&snap);
            if !unchanged || !valid {
                fs::remove_dir_all(&snap)?;
                continue; // a save in progress: next time
            }
            if self.seen.get(&name).is_some_and(|(_, h)| *h == copied.hash) {
                self.seen.insert(name, (before, copied.hash));
                fs::remove_dir_all(&snap)?;
                continue;
            }
            let sent = lock_dir(&self.dir)
                .and_then(|_lock| push_slots(&self.dir, &snaps, vec![copied.clone()], t, &under));
            fs::remove_dir_all(&snap)?;
            steps.extend(sent?);
            self.seen.insert(name, (before, copied.hash));
        }
        let _ = fs::remove_dir(&snaps);
        Ok(steps)
    }
}

/// The newest modification time of a slot's files.
fn newest_change(slot: &Path) -> io::Result<std::time::SystemTime> {
    let mut newest = std::time::SystemTime::UNIX_EPOCH;
    for (_, path) in slot_files(slot)? {
        newest = newest.max(fs::metadata(path)?.modified()?);
    }
    Ok(newest)
}

/// A folder of slots: another device's savedata copied over, or a synced folder. A replaced
/// slot moves to `<root>/.backups/`.
pub struct DirTransport {
    pub root: PathBuf,
}

impl Transport for DirTransport {
    fn slots(&self) -> io::Result<Vec<Slot>> {
        read_savedata(&self.root)
    }

    fn fetch(&self, name: &str, dest: &Path) -> io::Result<()> {
        copy_slot_files(&self.root.join(name), dest)
    }

    fn store(&self, name: &str, from: &Path) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        let staged = self.root.join(format!(".incoming-{name}"));
        if staged.exists() {
            fs::remove_dir_all(&staged)?;
        }
        copy_slot_files(from, &staged)?;
        swap_in(&self.root, name, &staged, &self.root.join(".backups"))
    }

    fn versions(&self, name: &str) -> io::Result<Vec<(Slot, PathBuf)>> {
        mirror_versions(&self.root, name)
    }

    fn place(&self) -> Option<PathBuf> {
        Some(self.root.clone())
    }

    fn marks(&self) -> io::Result<deleted::Marks> {
        deleted::stored(&self.root)
    }

    fn mark(&self, new: &deleted::Marks) -> io::Result<()> {
        let mut marks = deleted::stored(&self.root)?;
        for (name, m) in new {
            deleted::join(&mut marks, name, m.clone());
        }
        deleted::set_stored(&self.root, &marks)
    }
}

/// The other store set up for this device, or `None` when save sync is off.
///
/// `setting` looks a setting up (the launcher's settings.txt, then the environment):
///
/// - `APH_SAVESYNC_HOME`: the sync home of device-to-device sync ([`peers`], with the `net`
///   feature). On once a device is paired there or it has a [`cloud`] copy. `APH_SAVESYNC_DEVICE` names this device
///   (default the host name), `APH_SAVESYNC_RELAYS=off` keeps to direct addresses.
/// - `APH_SAVESYNC_DIR`: a folder of slots ([`DirTransport`]).
///
/// A paired home wins when both are set. The launchers call only this, [`pull`] and [`push`],
/// so a new transport needs no launcher change.
#[must_use]
pub fn configured(setting: &dyn Fn(&str) -> Option<String>) -> Option<Box<dyn Transport>> {
    let get = |k: &str| {
        setting(k)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    #[cfg(feature = "net")]
    if let Some(home) = get("APH_SAVESYNC_HOME").filter(|h| peers::on(Path::new(h))) {
        let device = get("APH_SAVESYNC_DEVICE").unwrap_or_else(host_name);
        // It finds the paired devices on this network too, for a home without internet.
        match peers::PeerTransport::open_around(
            Path::new(&home),
            &device,
            get("APH_SAVESYNC_RELAYS").as_deref(),
            false,
            true,
            !cfg!(test),
        ) {
            Ok(t) => return Some(Box::new(t)),
            Err(e) => eprintln!("save sync: {home}: {e}"),
        }
    }
    let dir = get("APH_SAVESYNC_DIR")?;
    Some(Box::new(DirTransport {
        root: PathBuf::from(dir),
    }))
}

/// This machine's name, or `unknown`.
#[cfg(feature = "net")]
fn host_name() -> String {
    std::process::Command::new("hostname")
        .arg("-s")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

/// One line per step, for a log or the player.
#[must_use]
pub fn describe(step: &Step) -> String {
    let when = |s: &Slot| {
        let t = s.play_minutes.map_or_else(
            || "unknown time".to_owned(),
            |m| format!("{}:{:02} played", m / 60, m % 60),
        );
        match &s.place {
            Some(p) => format!("{t}, {p}"),
            None => t,
        }
    };
    match step {
        Step::Same(s) => format!("{}: same on both", s.name),
        Step::Add(t) => format!("{}: added ({})", t.name, when(t)),
        Step::Replace { ours, theirs } => format!(
            "{}: replaced, {} over {} (the older copy is in the backups)",
            theirs.name,
            when(theirs),
            when(ours)
        ),
        Step::KeepOurs { ours, theirs } => {
            format!(
                "{}: kept, {} is newer than {}",
                ours.name,
                when(ours),
                when(theirs)
            )
        }
        Step::Conflict { ours, theirs } => format!(
            "{}: both changed and neither is newer ({} here, {} there); kept this one, the other is in the backups",
            ours.name,
            when(ours),
            when(theirs)
        ),
        Step::Merged {
            ours,
            theirs,
            notes,
        } => format!(
            "{}: merged ({} here, {} there; the replaced copy is in the backups){}{}",
            ours.name,
            when(ours),
            when(theirs),
            if notes.is_empty() { "" } else { ": " },
            notes.join("; ")
        ),
        Step::Delete(s) => format!(
            "{}: deleted, as on the other side ({}); a copy stays in the backups",
            s.name,
            when(s)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn scratch() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "savesync-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn write_slot(dir: &Path, name: &str, played: &str, game: &[u8]) {
        let _ = fs::remove_dir_all(dir.join(name));
        let s = dir.join(name);
        fs::create_dir_all(&s).unwrap();
        fs::write(
            s.join("PARAM.SFO"),
            format!("TITLE=Ratchet & Clank Future: A Crack in Time\nSUB_TITLE=Zolar Forest\nDETAIL={played} Time Played\n"),
        )
        .unwrap();
        fs::write(s.join("GAME.SAV"), game).unwrap();
    }

    #[test]
    fn play_time_from_param_sfo() {
        assert_eq!(play_minutes("DETAIL=2:37 Time Played\n"), Some(157));
        assert_eq!(play_minutes("DETAIL=12:05 Time Played"), Some(725));
        assert_eq!(play_minutes("DETAIL=New game"), None);
        assert_eq!(play_minutes("TITLE=x"), None);
    }

    /// A binary PSF with the given text entries and one number.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a test file of a few hundred bytes"
    )]
    fn psf(entries: &[(&str, &str)]) -> Vec<u8> {
        let n = entries.len() + 1;
        let (mut keys, mut data, mut table) =
            (Vec::<u8>::new(), Vec::<u8>::new(), Vec::<u8>::new());
        let mut add = |key: &str, fmt: u16, value: &[u8]| {
            table.extend((keys.len() as u16).to_le_bytes());
            table.extend(fmt.to_le_bytes());
            table.extend((value.len() as u32).to_le_bytes());
            table.extend((value.len() as u32).to_le_bytes());
            table.extend((data.len() as u32).to_le_bytes());
            keys.extend(key.as_bytes());
            keys.push(0);
            data.extend(value);
        };
        add("ATTRIBUTE", 0x0404, &0u32.to_le_bytes());
        for (k, v) in entries {
            let mut z = v.as_bytes().to_vec();
            z.push(0);
            add(k, 0x0204, &z);
        }
        let key_off = 20 + 16 * n;
        let data_off = key_off + keys.len();
        let mut out = b"\0PSF".to_vec();
        out.extend(0x101u32.to_le_bytes());
        out.extend((key_off as u32).to_le_bytes());
        out.extend((data_off as u32).to_le_bytes());
        out.extend((n as u32).to_le_bytes());
        out.extend(table);
        out.extend(keys);
        out.extend(data);
        out
    }

    #[test]
    fn binary_param_sfo() {
        let text = sfo_text(&psf(&[
            ("DETAIL", "35:23 Time Played"),
            ("SUB_TITLE", "Zolar Forest"),
        ]));
        assert_eq!(play_minutes(&text), Some(2123));
        assert_eq!(sfo_value(&text, "SUB_TITLE"), Some("Zolar Forest"));
        assert!(!text.contains("ATTRIBUTE"), "numbers are left out: {text}");
        assert_eq!(sfo_text(b"\0PSF\x01"), "", "a cut-off file reads as empty");
    }

    #[test]
    fn the_hash_covers_names_and_bytes() {
        let d = scratch();
        write_slot(&d, "BCUS98124_SAVE_1", "1:00", b"abc");
        write_slot(&d, "BCUS98124_SAVE_2", "1:00", b"abc");
        let a = read_slot(&d.join("BCUS98124_SAVE_1")).unwrap();
        assert_eq!(a.hash, read_slot(&d.join("BCUS98124_SAVE_2")).unwrap().hash);
        fs::write(d.join("BCUS98124_SAVE_2/GAME.SAV"), b"abd").unwrap();
        assert_ne!(a.hash, read_slot(&d.join("BCUS98124_SAVE_2")).unwrap().hash);
        fs::rename(
            d.join("BCUS98124_SAVE_1/GAME.SAV"),
            d.join("BCUS98124_SAVE_1/GAME.BAK"),
        )
        .unwrap();
        assert_ne!(a.hash, read_slot(&d.join("BCUS98124_SAVE_1")).unwrap().hash);
        fs::create_dir_all(d.join("BCUS98124_SAVE_2/stray")).unwrap();
        assert!(
            read_savedata(&d).is_ok(),
            "a stray subdirectory doesn't stop the listing"
        );
        assert_eq!(a.play_minutes, Some(60));
        assert_eq!(a.place.as_deref(), Some("Zolar Forest"));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_pulled_slot_keeps_the_time_it_was_saved() {
        let root = scratch();
        let (mac, phone, backups) = (root.join("mac"), root.join("phone"), root.join("backups"));
        write_slot(&phone, "BCUS98124_SAVE_5", "1:00", b"saved long ago");
        let saved = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        set_slot_time(&phone.join("BCUS98124_SAVE_5"), saved).unwrap();
        pull(&mac, &backups, &DirTransport { root: phone }).unwrap();
        let slot = mac.join("BCUS98124_SAVE_5");
        // The game lists saves by the directory's time.
        assert_eq!(fs::metadata(&slot).unwrap().modified().unwrap(), saved);
        assert_eq!(slot_time(&slot).unwrap(), Some(saved));
    }

    #[test]
    fn pull_adds_replaces_newer_and_never_deletes() {
        let root = scratch();
        let (mac, phone, backups) = (root.join("mac"), root.join("phone"), root.join("backups"));
        write_slot(&mac, "BCUS98124_SAVE_1", "2:00", b"mac 1"); // older than the phone's
        write_slot(&mac, "BCUS98124_SAVE_2", "5:00", b"mac 2"); // newer than the phone's
        write_slot(&mac, "BCUS98124_SAVE_3", "1:00", b"same");
        write_slot(&mac, "BCUS98124_SAVE_9", "1:00", b"mac only");
        write_slot(&phone, "BCUS98124_SAVE_1", "3:10", b"phone 1");
        write_slot(&phone, "BCUS98124_SAVE_2", "4:00", b"phone 2");
        write_slot(&phone, "BCUS98124_SAVE_3", "1:00", b"same");
        write_slot(&phone, "BCUS98124_SAVE_4", "0:30", b"phone only");
        let steps = pull(&mac, &backups, &DirTransport { root: phone }).unwrap();
        let kinds: Vec<_> = steps
            .iter()
            .map(|s| match s {
                Step::Same(_) => "same",
                Step::Add(_) => "add",
                Step::Replace { .. } => "replace",
                Step::KeepOurs { .. } => "keep",
                Step::Conflict { .. } => "conflict",
                Step::Merged { .. } => "merged",
                Step::Delete(_) => "deleted",
            })
            .collect();
        assert_eq!(kinds, ["replace", "keep", "same", "add"]);
        assert_eq!(
            fs::read(mac.join("BCUS98124_SAVE_1/GAME.SAV")).unwrap(),
            b"phone 1"
        );
        assert_eq!(
            fs::read(backups.join("BCUS98124_SAVE_1/GAME.SAV")).unwrap(),
            b"mac 1"
        );
        assert_eq!(
            fs::read(mac.join("BCUS98124_SAVE_2/GAME.SAV")).unwrap(),
            b"mac 2"
        );
        assert_eq!(
            fs::read(mac.join("BCUS98124_SAVE_4/GAME.SAV")).unwrap(),
            b"phone only"
        );
        assert_eq!(
            fs::read(mac.join("BCUS98124_SAVE_9/GAME.SAV")).unwrap(),
            b"mac only"
        );
        assert!(!mac.join(".incoming-BCUS98124_SAVE_1").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_tie_keeps_both() {
        let root = scratch();
        let (mac, phone, backups) = (root.join("mac"), root.join("phone"), root.join("backups"));
        write_slot(&mac, "BCUS98124_SAVE_1", "2:00", b"mac");
        write_slot(&phone, "BCUS98124_SAVE_1", "2:00", b"phone");
        let steps = pull(
            &mac,
            &backups,
            &DirTransport {
                root: phone.clone(),
            },
        )
        .unwrap();
        assert!(matches!(steps[0], Step::Conflict { .. }));
        assert_eq!(
            fs::read(mac.join("BCUS98124_SAVE_1/GAME.SAV")).unwrap(),
            b"mac"
        );
        assert_eq!(
            fs::read(backups.join("BCUS98124_SAVE_1.other/GAME.SAV")).unwrap(),
            b"phone"
        );
        // The same conflict at the next start: no second copy.
        pull(&mac, &backups, &DirTransport { root: phone }).unwrap();
        assert!(!backups.join("BCUS98124_SAVE_1.other.2").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_save_file_still_syncs_with_its_time() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch();
        let (mac, phone, backups) = (root.join("mac"), root.join("phone"), root.join("backups"));
        write_slot(&phone, "BCUS98124_SAVE_6", "1:00", b"read only");
        let src = phone.join("BCUS98124_SAVE_6");
        let saved = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        set_slot_time(&src, saved).unwrap();
        for (_, f) in slot_files(&src).unwrap() {
            fs::set_permissions(&f, fs::Permissions::from_mode(0o444)).unwrap();
        }
        pull(&mac, &backups, &DirTransport { root: phone }).unwrap();
        let slot = mac.join("BCUS98124_SAVE_6");
        assert_eq!(slot_time(&slot).unwrap(), Some(saved));
        set_slot_time(&slot, saved).unwrap();
        for (_, f) in slot_files(&slot)
            .unwrap()
            .into_iter()
            .chain(slot_files(&src).unwrap())
        {
            fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_failed_swap_puts_the_old_slot_back() {
        let root = scratch();
        let (mac, backups) = (root.join("mac"), root.join("backups"));
        write_slot(&mac, "BCUS98124_SAVE_1", "1:00", b"mine");
        let missing = mac.join(".incoming-BCUS98124_SAVE_1");
        assert!(swap_in(&mac, "BCUS98124_SAVE_1", &missing, &backups).is_err());
        assert_eq!(
            fs::read(mac.join("BCUS98124_SAVE_1/GAME.SAV")).unwrap(),
            b"mine"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn play_minutes_past_u32_is_none() {
        assert_eq!(play_minutes("DETAIL=2:05 Time Played\n"), Some(125));
        assert_eq!(play_minutes("DETAIL=99999999:00 Time Played\n"), None);
    }

    #[test]
    fn push_sends_newer_and_keeps_the_replaced_copy() {
        let root = scratch();
        let (mac, store) = (root.join("mac"), root.join("store"));
        write_slot(&mac, "BCUS98124_SAVE_1", "3:00", b"new");
        write_slot(&store, "BCUS98124_SAVE_1", "2:00", b"old");
        write_slot(&store, "BCUS98124_SAVE_2", "9:00", b"store only");
        push(
            &mac,
            &DirTransport {
                root: store.clone(),
            },
        )
        .unwrap();
        assert_eq!(
            fs::read(store.join("BCUS98124_SAVE_1/GAME.SAV")).unwrap(),
            b"new"
        );
        assert_eq!(
            fs::read(store.join(".backups/BCUS98124_SAVE_1/GAME.SAV")).unwrap(),
            b"old"
        );
        assert!(store.join("BCUS98124_SAVE_2").exists());
        fs::remove_dir_all(root).unwrap();
    }

    /// A slot with a real-layout `GAME.SAV`.
    fn write_acit(dir: &Path, name: &str, played: &str, save: &[u8]) {
        write_slot(dir, name, played, save);
    }

    /// [`write_acit`] at `secs`.
    fn write_acit_at(dir: &Path, name: &str, played: &str, save: &[u8], secs: u64) {
        write_slot(dir, name, played, save);
        let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_790_000_000 + secs);
        set_slot_time(&dir.join(name), at).unwrap();
    }

    fn bolts(path: &Path) -> u32 {
        let g = fs::read(path.join("GAME.SAV")).unwrap();
        u32::from_be_bytes(g[acit::BOLTS..acit::BOLTS + 4].try_into().unwrap())
    }

    #[test]
    fn pull_merges_a_known_layout_field_by_field() {
        let root = scratch();
        let (mac, phone, backups) = (root.join("mac"), root.join("phone"), root.join("backups"));
        let mut mac_save = acit::test_save(15_399, 1962);
        mac_save[acit::SKILL_POINTS + 7] = 0b01;
        let mut phone_save = acit::test_save(99_999, 1962);
        phone_save[acit::SKILL_POINTS + 7] = 0b10;
        write_acit_at(&mac, "BCUS98124_SAVE_5", "35:23", &mac_save, 2);
        write_acit_at(&phone, "BCUS98124_SAVE_5", "20:00", &phone_save, 1);
        let steps = pull(&mac, &backups, &DirTransport { root: phone }).unwrap();
        let Step::Merged { notes, .. } = &steps[0] else {
            panic!("{steps:?}")
        };
        assert!(
            notes.iter().any(|n| n.starts_with("bolts: 99999")),
            "{notes:?}"
        );
        let slot = mac.join("BCUS98124_SAVE_5");
        assert_eq!(
            bolts(&slot),
            99_999,
            "the phone's bolts, though the Mac played longer"
        );
        assert_eq!(
            fs::read(slot.join("GAME.SAV")).unwrap()[acit::SKILL_POINTS + 7],
            0b11
        );
        assert_eq!(
            read_slot(&slot).unwrap().play_minutes,
            Some(2123),
            "the base's PARAM.SFO"
        );
        assert_eq!(
            bolts(&backups.join("BCUS98124_SAVE_5")),
            15_399,
            "undo copy"
        );
        assert!(!mac.join(".merged-BCUS98124_SAVE_5").exists());
        assert!(!mac.join(".incoming-BCUS98124_SAVE_5").exists());
        // Pulling again changes nothing.
        let again = pull(
            &mac,
            &backups,
            &DirTransport {
                root: root.join("phone"),
            },
        )
        .unwrap();
        assert!(matches!(again[0], Step::KeepOurs { .. }), "{again:?}");
        fs::remove_dir_all(root).unwrap();
    }

    /// Two devices saved apart and are equally far: both come to the same save, whichever syncs
    /// first, the other one is in the backups, and then nothing is sent any more.
    #[test]
    fn a_tie_ends_the_same_on_both_devices() {
        const SLOT: &str = "BCUS98124_SAVE_1";
        let one = acit::test_save(500, 10);
        let mut two = one.clone();
        *two.last_mut().unwrap() = 1; // nothing the merge knows
        // The saves themselves differ, or only what is beside them.
        for (one, two, times) in [
            (&one, &two, ["1:00", "1:00"]),
            (&one, &one, ["1:00", "1:01"]),
        ] {
            let mut ends = Vec::new();
            for swapped in [false, true] {
                let root = scratch();
                let store = DirTransport {
                    root: root.join("store"),
                };
                let (pc, phone) = (root.join("pc"), root.join("phone"));
                write_acit_at(&pc, SLOT, times[0], one, 1);
                write_acit_at(&phone, SLOT, times[1], two, 1);
                let before = [&pc, &phone].map(|d| read_slot(&d.join(SLOT)).unwrap().hash);
                let mut order = [(&pc, root.join("pc-old")), (&phone, root.join("phone-old"))];
                if swapped {
                    order.reverse();
                }
                for _ in 0..2 {
                    for (dir, backups) in &order {
                        pull(dir, backups, &store).unwrap();
                        push(dir, &store).unwrap();
                    }
                }
                let after = [&pc, &phone].map(|d| read_slot(&d.join(SLOT)).unwrap().hash);
                assert_eq!(after[0], after[1]);
                assert!(before.contains(&after[0]));
                let lost = before.iter().find(|h| **h != after[0]).unwrap();
                let kept = order
                    .iter()
                    .filter(|(_, b)| b.is_dir())
                    .flat_map(|(_, b)| read_savedata(b).unwrap())
                    .chain(read_savedata(&store.root.join(".backups")).unwrap())
                    .any(|s| s.hash == *lost);
                assert!(kept, "the other one is kept");
                for (dir, backups) in &order {
                    let steps = pull(dir, backups, &store).unwrap();
                    assert!(matches!(steps[0], Step::Same(_)), "{steps:?}");
                }
                ends.push(after[0]);
                fs::remove_dir_all(root).unwrap();
            }
            assert_eq!(ends[0], ends[1], "whoever was first");
        }
    }

    #[test]
    fn push_sends_the_merge_and_a_contained_copy_is_left() {
        let root = scratch();
        let (mac, store) = (root.join("mac"), root.join("store"));
        let (here, there) = (acit::test_save(500, 10), acit::test_save(900, 9));
        write_acit_at(&mac, "BCUS98124_SAVE_1", "1:00", &here, 2);
        write_acit_at(&store, "BCUS98124_SAVE_1", "2:00", &there, 1);
        let t = DirTransport {
            root: store.clone(),
        };
        let steps = push(&mac, &t).unwrap();
        assert!(matches!(steps[0], Step::Merged { .. }), "{steps:?}");
        let g = fs::read(store.join("BCUS98124_SAVE_1/GAME.SAV")).unwrap();
        assert_eq!(bolts(&store.join("BCUS98124_SAVE_1")), 900);
        assert_eq!(g[acit::STORY_TAG + 3], 10, "the Mac was played last");
        assert!(store.join(".backups/BCUS98124_SAVE_1").exists());
        assert_eq!(
            bolts(&mac.join("BCUS98124_SAVE_1")),
            500,
            "a push never changes ours"
        );
        // The store now holds everything the Mac has: a second push sends nothing.
        write_acit(&mac, "BCUS98124_SAVE_1", "1:00", &g);
        let steps = push(&mac, &t).unwrap();
        assert!(
            matches!(steps[0], Step::Same(_) | Step::KeepOurs { .. }),
            "{steps:?}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_slot_the_pull_left_ours_is_still_sent() {
        let root = scratch();
        let (mac, store, backups) = (root.join("mac"), root.join("store"), root.join("backups"));
        fs::create_dir_all(&mac).unwrap();
        let t = DirTransport {
            root: store.clone(),
        };
        let mut w = Watcher::new(
            &mac,
            aphelion_games::ACIT.save_ids,
            std::time::Duration::ZERO,
        )
        .unwrap();
        // The store has an older save; ours, played longer, isn't sent yet.
        let (old, new) = (acit::test_save(100, 1), acit::test_save(200, 1));
        write_acit_at(&store, "BCUS98124_SAVE_1", "1:00", &old, 1);
        write_acit_at(&mac, "BCUS98124_SAVE_1", "2:00", &new, 2);
        let (steps, _) = pull_quiet(
            &mac,
            &backups,
            &t,
            aphelion_games::ACIT.save_ids,
            std::time::Duration::ZERO,
            true,
        )
        .unwrap();
        assert!(
            !matches!(
                steps[0],
                Step::Add(_) | Step::Replace { .. } | Step::Same(_)
            ),
            "{steps:?}"
        );
        w.mark_pulled(&steps);
        assert_eq!(w.poll(&t).unwrap().len(), 1, "ours goes to the store");
        assert_eq!(
            bolts(&store.join("BCUS98124_SAVE_1")),
            bolts(&mac.join("BCUS98124_SAVE_1"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_watcher_sends_a_finished_save_and_skips_a_torn_one() {
        let root = scratch();
        let (mac, store) = (root.join("mac"), root.join("store"));
        write_acit(&mac, "BCUS98124_SAVE_1", "1:00", &acit::test_save(1, 1));
        let t = DirTransport {
            root: store.clone(),
        };
        let mut w = Watcher::new(
            &mac,
            aphelion_games::ACIT.save_ids,
            std::time::Duration::ZERO,
        )
        .unwrap();
        assert_eq!(w.poll(&t).unwrap().len(), 0, "nothing saved yet");
        // A save cut short: GAME.SAV only half written.
        let full = acit::test_save(777, 1);
        fs::write(
            mac.join("BCUS98124_SAVE_1/GAME.SAV"),
            &full[..full.len() / 2],
        )
        .unwrap();
        assert_eq!(w.poll(&t).unwrap().len(), 0);
        assert!(!store.join("BCUS98124_SAVE_1").exists());
        // The save finishes.
        fs::write(mac.join("BCUS98124_SAVE_1/GAME.SAV"), &full).unwrap();
        let steps = w.poll(&t).unwrap();
        assert!(matches!(steps[0], Step::Add(_)), "{steps:?}");
        assert_eq!(bolts(&store.join("BCUS98124_SAVE_1")), 777);
        assert_eq!(w.poll(&t).unwrap().len(), 0, "sent once");
        assert!(!mac.join(".snapshots").exists());
        // Another game's save in the same folder is not this watcher's.
        write_slot(&mac, "BCUS98127_SAVE_1", "1:00", b"another game's");
        assert_eq!(w.poll(&t).unwrap().len(), 0);
        assert!(!store.join("BCUS98127_SAVE_1").exists());
        // A slot still being written (changed within the quiet time) waits.
        let mut slow = Watcher::new(
            &mac,
            aphelion_games::ACIT.save_ids,
            std::time::Duration::from_secs(3600),
        )
        .unwrap();
        fs::write(
            mac.join("BCUS98124_SAVE_1/GAME.SAV"),
            acit::test_save(888, 1),
        )
        .unwrap();
        assert_eq!(slow.poll(&t).unwrap().len(), 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_slot_changed_while_copied_is_not_put_in_place() {
        struct Shifty(PathBuf);
        impl Transport for Shifty {
            fn slots(&self) -> io::Result<Vec<Slot>> {
                read_savedata(&self.0)
            }
            fn fetch(&self, name: &str, dest: &Path) -> io::Result<()> {
                copy_slot_files(&self.0.join(name), dest)?;
                fs::write(dest.join("GAME.SAV"), b"half written")
            }
            fn store(&self, _: &str, _: &Path) -> io::Result<()> {
                Ok(())
            }
        }
        let root = scratch();
        let (mac, phone) = (root.join("mac"), root.join("phone"));
        write_slot(&mac, "BCUS98124_SAVE_1", "1:00", b"mac");
        write_slot(&phone, "BCUS98124_SAVE_1", "2:00", b"phone");
        assert!(pull(&mac, &root.join("b"), &Shifty(phone)).is_err());
        assert_eq!(
            fs::read(mac.join("BCUS98124_SAVE_1/GAME.SAV")).unwrap(),
            b"mac"
        );
        assert!(!mac.join(".incoming-BCUS98124_SAVE_1").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unknown_games_sync_whole_slots_newest_wins() {
        let root = scratch();
        let (mac, phone, backups) = (root.join("mac"), root.join("phone"), root.join("backups"));
        write_slot(&mac, "BLUS30001SAVE", "1:00", b"mac");
        write_slot(&phone, "BLUS30001SAVE", "2:00", b"phone");
        assert_eq!(games::game_for("BLUS30001SAVE").name(), "generic");
        let steps = pull(&mac, &backups, &DirTransport { root: phone }).unwrap();
        assert!(matches!(steps[0], Step::Replace { .. }), "{steps:?}");
        assert_eq!(
            fs::read(mac.join("BLUS30001SAVE/GAME.SAV")).unwrap(),
            b"phone"
        );
        assert_eq!(
            fs::read(backups.join("BLUS30001SAVE/GAME.SAV")).unwrap(),
            b"mac"
        );
    }

    /// Three devices that are off and two that are on: those get the save after one wait at most,
    /// and one of them what the other brought.
    #[cfg(feature = "net")]
    #[test]
    fn devices_that_are_off_do_not_hold_the_others_up() {
        let _alone = crate::host::alone();
        let root = scratch();
        let open = |d: &str| peers::PeerTransport::open(&root.join(d), d, Some("off")).unwrap();
        let (mac, phone, tablet) = (open("mac"), open("phone"), open("tablet"));
        let at = |t: &peers::PeerTransport| (t.node().id(), t.node().addrs());
        let mut kept: meld::home::Peers = [at(&phone), at(&tablet)].into();
        for _ in 0..3 {
            let off = *iroh::SecretKey::generate().public().as_bytes();
            kept.insert(off, vec!["192.0.2.1:9".parse().unwrap()]);
        }
        meld::home::Home::new(root.join("mac"))
            .save_peers(&kept)
            .unwrap();
        for id in kept.keys() {
            mac.node().trust(*id);
        }
        for t in [&phone, &tablet] {
            t.node().trust(mac.node().id());
        }
        let slot = root.join("BCUS98127_SAVE_1");
        write_slot(&root, "BCUS98127_SAVE_1", "1:00", b"tablet");
        tablet.store("BCUS98127_SAVE_1", &slot).unwrap(); // paired with nobody: kept there
        let t = std::time::Instant::now();
        assert_eq!(mac.refresh().unwrap(), 3, "those that are off");
        assert!(t.elapsed().as_secs() < 14, "took {:?}", t.elapsed());
        let names = |t: &peers::PeerTransport| t.here().slots().unwrap().len();
        assert_eq!(names(&mac), 1);
        // The phone's own list is made at its next look; it asks nobody.
        assert_eq!(phone.slots().unwrap().len(), 1, "through the Mac");
        drop((mac, phone, tablet));
        let _ = fs::remove_dir_all(&root);
    }

    /// Mac and phone paired over iroh on this machine (relays off): a slot made on the Mac
    /// reaches the phone, then both change it and each ends with the merge.
    #[cfg(feature = "net")]
    #[test]
    fn mac_and_phone_paired_over_iroh() {
        let _alone = crate::host::alone();
        let root = scratch();
        let (mdir, pdir, backups) = (root.join("mac"), root.join("phone"), root.join("backups"));
        let (mac_home, phone_home) = (root.join("mac-sync"), root.join("phone-sync"));
        let mac = peers::PeerTransport::open(&mac_home, "mac", Some("off")).unwrap();
        let ticket = mac.node().ticket().to_text();
        peers::accept(&phone_home, "phone", Some("off"), &ticket).unwrap();
        // The Mac keeps the phone (offer() does this when it runs as its own command).
        let mut kept = meld::home::Home::new(&mac_home).peers();
        for id in mac.node().trusted() {
            kept.entry(id).or_default();
        }
        meld::home::Home::new(&mac_home).save_peers(&kept).unwrap();
        let phone = peers::PeerTransport::open(&phone_home, "phone", Some("off")).unwrap();

        // Made on the Mac, shows up on the phone.
        write_acit(&mdir, "BCUS98124_SAVE_1", "1:00", &acit::test_save(500, 10));
        push(&mdir, &mac).unwrap();
        let got = pull(&pdir, &backups, &phone).unwrap();
        assert!(matches!(got[..], [Step::Add(_)]), "{got:?}");

        // Both play it: the phone earns bolts, then the Mac gets further in the story.
        let (earned, further) = (acit::test_save(9_000, 10), acit::test_save(500, 11));
        write_acit_at(&pdir, "BCUS98124_SAVE_1", "1:30", &earned, 1);
        write_acit_at(&mdir, "BCUS98124_SAVE_1", "1:20", &further, 2);
        push(&mdir, &mac).unwrap(); // the phone isn't reachable from the Mac: kept locally
        push(&pdir, &phone).unwrap(); // the phone reaches the Mac, merges, sends the merge
        let merged = pull(&mdir, &backups, &mac).unwrap();
        assert!(
            merged
                .iter()
                .all(|s| matches!(s, Step::Replace { .. } | Step::Same(_))),
            "{merged:?}"
        );
        let g = fs::read(mdir.join("BCUS98124_SAVE_1/GAME.SAV")).unwrap();
        assert_eq!(
            bolts(&mdir.join("BCUS98124_SAVE_1")),
            9_000,
            "the phone's bolts"
        );
        assert_eq!(g[acit::STORY_TAG + 3], 11, "the Mac's story");
        pull(&pdir, &backups, &phone).unwrap();
        assert_eq!(
            fs::read(pdir.join("BCUS98124_SAVE_1/GAME.SAV")).unwrap(),
            g,
            "same on both"
        );
        drop((mac, phone));
        let _ = fs::remove_dir_all(&root);
    }
}
