//! Sync for a game whose saves can't be merged: whole slots, one game at a time.
//!
//! Play time doesn't say which copy of such a slot is newer (the games leave `DETAIL` in
//! `PARAM.SFO` empty). Instead a device remembers, per slot, which of the store's versions it
//! has already dealt with ([`Memory`]). What is not among them is new to this device, so:
//!
//! - only the store's copy changed: it replaces ours, which goes to the backups;
//! - only ours changed: it is sent;
//! - both changed: ours stays, the other goes to the backups and the player is told
//!   ([`Done::line`]). Ours is sent once the game has saved to the slot again, so a copy nobody
//!   went on with doesn't replace another device's.
//!
//! A slot on both sides that this device remembers nothing about (the first sync) counts as
//! changed on both, unless the copies are equal.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::deleted::Deletes;
use crate::games::{game_for, is_under};
use crate::{
    Slot, Transport, copy_slot_files, kept, lock_dir, move_dir, read_savedata, saved_ms, stage,
    swap_in, unused,
};

type Hash = [u8; 32];

/// What this device remembers about one slot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Seen {
    /// The store's versions this device has dealt with.
    known: Vec<Hash>,
    /// Our copy as it was when both sides had changed: not sent until it changes again.
    held: Option<Hash>,
}

/// What this device remembers about one store, in a small text file.
///
/// It belongs to that store: another store's versions say nothing about this one, so a file
/// written for another store, or one that can't be read, counts as empty.
pub struct Memory {
    file: PathBuf,
    store: String,
    slots: BTreeMap<String, Seen>,
}

pub(crate) fn hex(h: &Hash) -> String {
    h.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

pub(crate) fn unhex(s: &str) -> Option<Hash> {
    let mut out = [0; 32];
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

impl Memory {
    /// The memory in `file` about the store named `store` (one line of text).
    #[must_use]
    pub fn open(file: &Path, store: &str) -> Self {
        let text = fs::read_to_string(file).unwrap_or_default();
        let mut lines = text.lines();
        let mut slots = BTreeMap::new();
        if lines.next() == Some(store) {
            for line in lines {
                let mut words = line.split(' ');
                let (Some(name), Some(held)) = (words.next(), words.next()) else {
                    continue;
                };
                let seen = Seen {
                    known: words.filter_map(unhex).collect(),
                    held: unhex(held),
                };
                slots.insert(name.to_owned(), seen);
            }
        }
        Self {
            file: file.to_path_buf(),
            store: store.to_owned(),
            slots,
        }
    }

    /// The memory about the store [`crate::configured`] opens with the same settings: in the
    /// sync home, or beside the save backups for a shared folder.
    #[must_use]
    pub fn configured(setting: &dyn Fn(&str) -> Option<String>, backups: &Path) -> Self {
        let get = |k: &str| {
            setting(k)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        #[cfg(feature = "net")]
        if let Some(home) = get("APH_SAVESYNC_HOME").filter(|h| crate::peers::on(Path::new(h))) {
            return Self::open(&Path::new(&home).join("seen.txt"), "sync home");
        }
        let dir = get("APH_SAVESYNC_DIR").unwrap_or_default();
        Self::open(&backups.join(".seen.txt"), &format!("folder {dir}"))
    }

    /// What [`crate::pull`] and [`crate::push`] remember for the savedata folder `dir` about the store
    /// at `place`: which version of a slot both sides last had.
    pub(crate) fn of_folder(dir: &Path, place: &Path) -> Self {
        let store = place.display().to_string();
        let id = hex(&Sha256::digest(store.as_bytes()).into());
        Self::open(&dir.join(format!(".savesync.{}", &id[..16])), &store)
    }

    /// The versions of slot `name` that were dealt with.
    pub(crate) fn known(&self, name: &str) -> &[Hash] {
        self.slots.get(name).map_or(&[], |s| &s.known)
    }

    fn seen(&self, name: &str) -> Seen {
        self.slots.get(name).cloned().unwrap_or_default()
    }

    pub(crate) fn remember(
        &mut self,
        name: &str,
        known: Vec<Hash>,
        held: Option<Hash>,
    ) -> io::Result<()> {
        let seen = Seen { known, held };
        if self.slots.get(name) == Some(&seen) {
            return Ok(());
        }
        self.slots.insert(name.to_owned(), seen);
        let mut text = format!("{}\n", self.store);
        for (name, s) in &self.slots {
            let held = s.held.as_ref().map_or_else(|| "-".to_owned(), hex);
            let _ = write!(text, "{name} {held}");
            for h in &s.known {
                let _ = write!(text, " {}", hex(h));
            }
            text.push('\n');
        }
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir)?;
        }
        let part = self.file.with_extension("part");
        fs::write(&part, text)?;
        fs::rename(part, &self.file)
    }
}

/// What a sync did with one slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// Both sides have the same copy.
    Same,
    /// Only the store had it: it was added.
    Added,
    /// Only the store's copy had changed: it replaced ours, which went to the backups.
    Took,
    /// Only ours had changed, or only we had it: it was sent.
    Sent,
    /// Both had changed: ours stays, and the other is in the backups.
    BothChanged,
    /// Ours is newer and this was a pull, or it isn't a whole save: not sent.
    OursIsNewer,
    /// The store's copy is newer and this was a push: the next pull takes it.
    TheirsIsNewer,
    /// Both had changed earlier, and the game hasn't saved to the slot since.
    Waiting,
    /// The player deleted it on another device: ours went to the backups.
    Deleted,
    /// The player deleted it here: the store was told.
    DeleteSent,
}

/// One slot after a sync.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done {
    pub slot: Slot,
    pub what: What,
    /// After [`What::BothChanged`]: where the other copy is.
    pub other: Option<PathBuf>,
}

impl Done {
    const fn of(slot: Slot, what: What) -> Self {
        Self {
            slot,
            what,
            other: None,
        }
    }

    /// What to tell the player, if anything.
    #[must_use]
    pub fn line(&self) -> Option<String> {
        let what = match self.what {
            What::Added => "added from another device".to_owned(),
            What::Took => {
                "replaced by the newer copy from another device; the old one is in the save backups"
                    .to_owned()
            }
            What::Sent => "sent to your other devices".to_owned(),
            What::BothChanged => {
                let other = self.other.as_ref().map_or_else(
                    || "the save backups".to_owned(),
                    |p| p.display().to_string(),
                );
                format!(
                    "this save changed here and on another device. Both are kept: this device \
                     still has its own, and the other one is in {other}. Play on and save in \
                     this slot to make this device's save the current one everywhere"
                )
            }
            What::Deleted => {
                "deleted on another device; the copy from here is in the save backups".to_owned()
            }
            What::DeleteSent => "deleted here, and your other devices are told".to_owned(),
            What::Same | What::OursIsNewer | What::TheirsIsNewer | What::Waiting => return None,
        };
        let place = self.slot.place.as_deref().unwrap_or_default().trim();
        Some(if place.is_empty() {
            format!("{}: {what}", self.slot.name)
        } else {
            format!("{} ({place}): {what}", self.slot.name)
        })
    }
}

/// What to do with our copy `ours` when the store holds `theirs` (more than one version when
/// devices saved apart).
fn decide(ours: Hash, theirs: &[Hash], seen: &Seen) -> What {
    let held = seen.held == Some(ours);
    if theirs == [ours] {
        What::Same
    } else if theirs.iter().all(|t| seen.known.contains(t)) {
        if held {
            What::Waiting
        } else {
            What::OursIsNewer
        }
    } else if theirs.len() == 1 && seen.known.contains(&ours) && !held {
        What::TheirsIsNewer
    } else {
        What::BothChanged
    }
}

/// One game's saves on this device.
pub struct OneGame<'a> {
    /// Its savedata folder.
    pub dir: &'a Path,
    /// Where replaced and set aside copies go.
    pub backups: &'a Path,
    /// The title ids it saves under (`aphelion_games::Game::save_ids`). Every other slot, in
    /// the folder or in the store, is left alone.
    pub ids: &'a [&'a str],
}

/// The store's versions of a slot: the slot, and its folder when there is more than one.
type Versions = Vec<(Slot, Option<PathBuf>)>;

fn versions(t: &dyn Transport, slot: &Slot) -> io::Result<Versions> {
    let mut all: Versions = Vec::new();
    for (v, dir) in t.versions(&slot.name)? {
        if all.iter().all(|(have, _)| have.hash != v.hash) {
            all.push((v, Some(dir)));
        }
    }
    Ok(if all.len() > 1 {
        all.sort_by_key(|(v, _)| v.hash != slot.hash);
        all
    } else {
        vec![(slot.clone(), None)]
    })
}

/// Those of `all` that the player hasn't deleted; the store's own pick first.
fn live(t: &dyn Transport, deletes: &Deletes, mut all: Versions) -> Versions {
    let place = t.place();
    all.retain(|(v, dir)| {
        let at = dir
            .clone()
            .or_else(|| place.as_ref().map(|p| p.join(&v.name)));
        let saved = at.and_then(|d| saved_ms(&d));
        !deletes.hides(&v.name, &v.hash, saved)
    });
    all
}

/// A version of slot `slot` from its folder, staged as [`stage`] does.
fn stage_copy(from: &Path, dir: &Path, slot: &Slot) -> io::Result<PathBuf> {
    let staged = dir.join(format!(".incoming-{}", slot.name));
    if staged.exists() {
        fs::remove_dir_all(&staged)?; // our own leftover from an interrupted pull
    }
    copy_slot_files(from, &staged)?;
    Ok(staged)
}

fn hashes(versions: &Versions) -> Vec<Hash> {
    versions.iter().map(|(v, _)| v.hash).collect()
}

impl OneGame<'_> {
    fn ours(&self) -> io::Result<Vec<Slot>> {
        let mut slots = read_savedata(self.dir)?;
        slots.retain(|s| is_under(self.ids, &s.name));
        Ok(slots)
    }

    fn theirs(&self, t: &dyn Transport) -> io::Result<Vec<Slot>> {
        let mut slots = t.slots()?;
        slots.retain(|s| is_under(self.ids, &s.name));
        Ok(slots)
    }

    /// Puts the store's versions other than `ours` in the backups, each once: where the last
    /// one is.
    fn set_aside(
        &self,
        t: &dyn Transport,
        all: &Versions,
        ours: Hash,
    ) -> io::Result<Option<PathBuf>> {
        let mut other = None;
        for (v, dir) in all {
            if v.hash == ours {
                continue;
            }
            if let Some(there) = kept(self.backups, v) {
                other = Some(there);
                continue;
            }
            fs::create_dir_all(self.backups)?;
            let to = unused(&self.backups.join(format!("{}.other", v.name)));
            match dir {
                Some(dir) => copy_slot_files(dir, &to)?,
                None => move_dir(&stage(t, self.dir, v)?, &to)?,
            }
            other = Some(to);
        }
        Ok(other)
    }

    /// Brings in the slots only the store has or changed.
    ///
    /// # Errors
    /// A slot can't be read, copied or moved. What was done before that stays done.
    pub fn pull(&self, t: &dyn Transport, memory: &mut Memory) -> io::Result<Vec<Done>> {
        fs::create_dir_all(self.dir)?;
        let _lock = lock_dir(self.dir)?;
        let theirs = self.theirs(t)?;
        let mut ours = self.ours()?;
        let mut deletes = Deletes::open(self.dir, t)?;
        let had = |s: &Slot| memory.known(&s.name).contains(&s.hash);
        let wait = |name: &str| !is_under(self.ids, name);
        let gone = deletes.apply(&ours, self.backups, &wait, &had)?;
        ours.retain(|o| gone.iter().all(|g| g.name != o.name));
        let mut done: Vec<Done> = gone
            .into_iter()
            .map(|s| Done::of(s, What::Deleted))
            .collect();
        for slot in theirs {
            let all = live(t, &deletes, versions(t, &slot)?);
            let Some((slot, from)) = all.first().cloned() else {
                continue; // deleted
            };
            // Among several the store's own pick, when that one isn't deleted.
            let stage = || {
                from.as_ref().map_or_else(
                    || stage(t, self.dir, &slot),
                    |from| stage_copy(from, self.dir, &slot),
                )
            };
            let known = hashes(&all);
            let name = slot.name.clone();
            let mut other = None;
            let what = match ours.iter().find(|o| o.name == name) {
                None => {
                    swap_in(self.dir, &name, &stage()?, self.backups)?;
                    self.set_aside(t, &all, slot.hash)?;
                    let held = (all.len() > 1).then_some(slot.hash);
                    memory.remember(&name, known, held)?;
                    What::Added
                }
                Some(o) => match decide(o.hash, &known, &memory.seen(&name)) {
                    What::TheirsIsNewer => {
                        swap_in(self.dir, &name, &stage()?, self.backups)?;
                        memory.remember(&name, known, None)?;
                        What::Took
                    }
                    w => {
                        other = self.settle(t, o, &all, w, memory)?;
                        w
                    }
                },
            };
            done.push(Done { slot, what, other });
        }
        Ok(done)
    }

    /// Sends the slots only we have or changed.
    ///
    /// # Errors
    /// A slot can't be read or stored. What was done before that stays done.
    pub fn push(&self, t: &dyn Transport, memory: &mut Memory) -> io::Result<Vec<Done>> {
        if !self.dir.is_dir() {
            return Ok(Vec::new());
        }
        let _lock = lock_dir(self.dir)?;
        let theirs = self.theirs(t)?;
        let mut ours = self.ours()?;
        let mut deletes = Deletes::open(self.dir, t)?;
        let had = |s: &Slot| memory.known(&s.name).contains(&s.hash);
        deletes.before_push(&mut ours, &had)?;
        let told = crate::send_deletes(&mut deletes, t, &theirs, &|n| is_under(self.ids, n))?;
        let told = told.into_iter().filter_map(|s| match s {
            crate::Step::Delete(s) => Some(Done::of(s, What::DeleteSent)),
            _ => None,
        });
        let mut done: Vec<Done> = told.collect();
        for slot in &ours {
            let slot = slot.clone();
            let mut other = None;
            let all = match theirs.iter().find(|s| s.name == slot.name) {
                Some(s) => live(t, &deletes, versions(t, s)?),
                None => Vec::new(),
            };
            let what = if all.is_empty() {
                What::OursIsNewer
            } else {
                let w = decide(slot.hash, &hashes(&all), &memory.seen(&slot.name));
                other = self.settle(t, &slot, &all, w, memory)?;
                w
            };
            let from = self.dir.join(&slot.name);
            let what = if what == What::OursIsNewer && game_for(&slot.name).complete(&from) {
                t.store(&slot.name, &from)?;
                memory.remember(&slot.name, vec![slot.hash], None)?;
                What::Sent
            } else {
                what
            };
            done.push(Done { slot, what, other });
        }
        deletes.send_kept(t, &ours)?;
        Ok(done)
    }

    /// The part of a decision that is the same for a pull and a push: where the other copy is
    /// when both had changed.
    fn settle(
        &self,
        t: &dyn Transport,
        ours: &Slot,
        all: &Versions,
        what: What,
        memory: &mut Memory,
    ) -> io::Result<Option<PathBuf>> {
        let mut other = None;
        match what {
            What::Same => memory.remember(&ours.name, hashes(all), None)?,
            What::BothChanged => {
                other = self.set_aside(t, all, ours.hash)?;
                memory.remember(&ours.name, hashes(all), Some(ours.hash))?;
            }
            _ => {}
        }
        Ok(other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DirTransport;

    const TOD: &str = "BCUS98127_SAVE_1";
    const NEXUS: &str = "NPUA80908_SAVE_1";

    struct Device {
        root: PathBuf,
        memory: Memory,
    }

    impl Device {
        fn new(root: &Path, name: &str) -> Self {
            let root = root.join(name);
            let memory = Memory::open(&root.join("seen.txt"), "store");
            Self { root, memory }
        }

        fn save(&self, slot: &str, game: &str) {
            write(&self.root.join("savedata"), slot, game);
        }

        fn has(&self, slot: &str) -> String {
            read(&self.root.join("savedata"), slot)
        }

        /// The set aside and replaced copies, by folder name.
        fn backups(&self) -> Vec<(String, String)> {
            let dir = self.root.join("backups");
            let mut all: Vec<_> = fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .map(|n| (n.clone(), read(&dir, &n)))
                .collect();
            all.sort();
            all
        }

        fn sync(&mut self, t: &dyn Transport, ids: &[&str], push: bool) -> Vec<What> {
            // What is remembered lasts between runs.
            self.memory = Memory::open(&self.memory.file, &self.memory.store);
            let game = OneGame {
                dir: &self.root.join("savedata"),
                backups: &self.root.join("backups"),
                ids,
            };
            let done = if push {
                game.push(t, &mut self.memory)
            } else {
                game.pull(t, &mut self.memory)
            };
            done.unwrap().iter().map(|d| d.what).collect()
        }

        fn pull(&mut self, t: &dyn Transport) -> Vec<What> {
            self.sync(t, aphelion_games::TOD.save_ids, false)
        }

        fn push(&mut self, t: &dyn Transport) -> Vec<What> {
            self.sync(t, aphelion_games::TOD.save_ids, true)
        }
    }

    fn write(dir: &Path, slot: &str, game: &str) {
        fs::create_dir_all(dir.join(slot)).unwrap();
        fs::write(dir.join(slot).join("GAME.SAV"), game).unwrap();
        // As the games write it: no play time.
        fs::write(dir.join(slot).join("PARAM.SFO"), "DETAIL=\n").unwrap();
    }

    fn read(dir: &Path, slot: &str) -> String {
        fs::read_to_string(dir.join(slot).join("GAME.SAV")).unwrap_or_default()
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("savesync-one-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn pair(s: &str, game: &str) -> (String, String) {
        (s.to_owned(), game.to_owned())
    }

    #[test]
    fn a_change_on_one_side_moves_to_the_other() {
        let root = scratch("one-side");
        let store = DirTransport {
            root: root.join("store"),
        };
        let (mut a, mut b) = (Device::new(&root, "a"), Device::new(&root, "b"));
        a.save(TOD, "1");
        assert_eq!(a.push(&store), [What::Sent]);
        assert_eq!(a.push(&store), [What::Same]);
        assert_eq!(b.pull(&store), [What::Added]);
        b.save(TOD, "2");
        assert_eq!(b.pull(&store), [What::OursIsNewer]);
        assert_eq!(b.push(&store), [What::Sent]);
        assert_eq!(a.push(&store), [What::TheirsIsNewer]);
        assert_eq!(a.pull(&store), [What::Took]);
        assert_eq!(
            (a.has(TOD), a.backups()),
            ("2".into(), vec![pair(TOD, "1")])
        );
        assert_eq!(a.pull(&store), [What::Same]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_first_sync_of_a_slot_on_both_sides_keeps_ours() {
        for push_first in [false, true] {
            let root = scratch("first");
            let store = DirTransport {
                root: root.join("store"),
            };
            write(&store.root, TOD, "theirs");
            let mut a = Device::new(&root, "a");
            a.save(TOD, "ours");
            let first = a.sync(&store, aphelion_games::TOD.save_ids, push_first);
            assert_eq!(first, [What::BothChanged]);
            // Ours stays and isn't sent; theirs is in the backups, once.
            assert_eq!(a.pull(&store), [What::Waiting]);
            assert_eq!(a.push(&store), [What::Waiting]);
            assert_eq!(a.has(TOD), "ours");
            assert_eq!(read(&store.root, TOD), "theirs");
            let theirs = pair("BCUS98127_SAVE_1.other", "theirs");
            assert_eq!(a.backups(), [theirs]);
            // The game saves again: that copy is the one the player goes on with.
            a.save(TOD, "ours, played on");
            assert_eq!(a.push(&store), [What::Sent]);
            assert_eq!(read(&store.root, TOD), "ours, played on");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn equal_copies_at_the_first_sync_are_the_same() {
        let root = scratch("equal");
        let store = DirTransport {
            root: root.join("store"),
        };
        write(&store.root, TOD, "1");
        let mut a = Device::new(&root, "a");
        a.save(TOD, "1");
        assert_eq!(a.pull(&store), [What::Same]);
        write(&store.root, TOD, "2");
        assert_eq!(a.pull(&store), [What::Took]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_change_on_both_sides_keeps_ours_and_tells() {
        let root = scratch("both");
        let store = DirTransport {
            root: root.join("store"),
        };
        let mut a = Device::new(&root, "a");
        a.save(TOD, "1");
        a.push(&store);
        a.save(TOD, "a2");
        write(&store.root, TOD, "b2");
        assert_eq!(a.push(&store), [What::BothChanged]);
        assert_eq!(a.has(TOD), "a2");
        assert_eq!(read(&store.root, TOD), "b2");
        assert_eq!(a.backups(), [pair("BCUS98127_SAVE_1.other", "b2")]);
        // The other device goes on before we do: still ours.
        write(&store.root, TOD, "b3");
        assert_eq!(a.pull(&store), [What::BothChanged]);
        assert_eq!(a.has(TOD), "a2");

        // The player is told where the other copy is, once.
        write(&store.root, TOD, "b4");
        let (dir, backups) = (a.root.join("savedata"), a.root.join("backups"));
        let game = OneGame {
            dir: &dir,
            backups: &backups,
            ids: aphelion_games::TOD.save_ids,
        };
        let mut memory = Memory::open(&a.memory.file, "store");
        let told = game.pull(&store, &mut memory).unwrap().remove(0);
        let other = told.other.clone().unwrap();
        assert_eq!(fs::read_to_string(other.join("GAME.SAV")).unwrap(), "b4");
        let line = told.line().unwrap();
        assert!(line.contains(&other.display().to_string()), "{line}");
        let again = game.pull(&store, &mut memory).unwrap().remove(0);
        assert_eq!(again.line(), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn what_is_remembered_of_another_store_does_not_count() {
        let root = scratch("other-store");
        let (one, two) = (root.join("one"), root.join("two"));
        let mut a = Device::new(&root, "a");
        a.save(TOD, "1");
        a.push(&DirTransport { root: one });
        write(&two, TOD, "2");
        a.memory.store = "store two".into();
        assert_eq!(a.pull(&DirTransport { root: two }), [What::BothChanged]);
        assert_eq!(a.has(TOD), "1");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn two_games_share_a_store_and_leave_each_other_alone() {
        let root = scratch("two-games");
        let store = DirTransport {
            root: root.join("store"),
        };
        let (mut tod, mut nexus) = (Device::new(&root, "tod"), Device::new(&root, "nexus"));
        write(&store.root, "BCUS98124_SAVE_0", "A Crack in Time's");
        tod.save(TOD, "tod");
        nexus.save(NEXUS, "nexus");
        // Left in ToD's folder by an app that synced every slot.
        tod.save(NEXUS, "old");
        assert_eq!(tod.push(&store), [What::Sent]);
        let ids = aphelion_games::NEXUS.save_ids;
        assert_eq!(nexus.sync(&store, ids, true), [What::Sent]);
        assert_eq!(tod.pull(&store), [What::Same]);
        assert_eq!(nexus.sync(&store, ids, false), [What::Same]);
        assert_eq!(tod.has(NEXUS), "old");
        assert_eq!(nexus.has(TOD), "");
        assert_eq!(read(&store.root, NEXUS), "nexus");
        assert!(!tod.root.join("savedata/BCUS98124_SAVE_0").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_save_cut_short_is_not_sent() {
        let root = scratch("cut");
        let store = DirTransport {
            root: root.join("store"),
        };
        let mut a = Device::new(&root, "a");
        a.save(TOD, "1");
        fs::remove_file(a.root.join("savedata").join(TOD).join("PARAM.SFO")).unwrap();
        assert_eq!(a.push(&store), [What::OursIsNewer]);
        assert!(!store.root.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
