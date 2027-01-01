//! Saves the player deleted, so that a delete holds on every device (docs/save-sync.md,
//! "Deleting a save").
//!
//! A slot that is missing says nothing: a new install and a wiped folder miss them all. What says
//! that a save is to go is a [`Mark`], made only when the player deletes one, in the game or in a
//! launcher. Every store holds the latest mark of each slot, and so does the savedata folder, in
//! [`JOURNAL`]: what was done here, whether or not a store has heard of it yet.
//!
//! A mark names the version that was deleted. It takes that version and older ones of the same save,
//! never one saved later. A slot that is here after its mark was dealt with was saved again or put
//! back, whatever its date says; it stays, and a mark that says so ([`Mark::gone`] is none)
//! replaces the first.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::games::is_slot_name;
use crate::one_game::{hex, unhex};
use crate::{Slot, Transport, lock_dir, move_dir, read_savedata, read_slot, saved_ms, unused};

type Hash = [u8; 32];

/// The savedata folder's own marks, and which of the game's deletes were read already.
const JOURNAL: &str = ".savesync.deleted";
/// A folder store's marks. Not the journal's name: a store can be a copy of another savedata folder,
/// whose journal is not addressed to anyone.
const STORED: &str = ".deleted-saves";
/// Where the console runtime moves a save the player deletes in the game, beside the savedata
/// folder, as `SLOT_YYYYMMDD_HHMMSS`.
const BY_THE_GAME: &str = "savedata_deleted";
/// The folder in a run's backups that deleted saves go to.
pub const BACKUPS: &str = "deleted";

/// The version that was deleted.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Gone {
    pub hash: Hash,
    /// When it was saved, in ms since 1970; none when that isn't known.
    pub saved: Option<u64>,
}

/// The last word on whether a slot is deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    /// When it was said, in ms since 1970: of two marks the later counts.
    pub at: u64,
    /// What was deleted; none once there is a save in the slot again.
    pub gone: Option<Gone>,
}

/// The latest mark of each slot.
pub type Marks = BTreeMap<String, Mark>;

impl Mark {
    /// Later first by time; at the same time the save stays.
    fn beats(&self, other: &Self) -> bool {
        let rank = |m: &Self| (m.at, m.gone.is_none(), m.gone.clone());
        rank(self) > rank(other)
    }

    /// One line, without the slot.
    pub(crate) fn to_text(&self) -> String {
        self.gone.as_ref().map_or_else(
            || format!("{} kept", self.at),
            |g| format!("{} {} {}", self.at, hex(&g.hash), g.saved.unwrap_or(0)),
        )
    }

    /// None for what isn't a mark; what a later version adds at the end is left out.
    pub(crate) fn from_text(text: &str) -> Option<Self> {
        let mut words = text.split_ascii_whitespace();
        let at = words.next()?.parse().ok()?;
        let gone = match words.next()? {
            "kept" => None,
            hash => Some(Gone {
                hash: unhex(hash)?,
                saved: words.next()?.parse().ok().filter(|&ms| ms > 0),
            }),
        };
        Some(Self { at, gone })
    }

    /// Whether a store's copy is the deleted version or an older one.
    fn covers(&self, hash: &Hash, saved: Option<u64>) -> bool {
        self.gone.as_ref().is_some_and(|g| {
            if g.hash == *hash {
                // The same save put back since carries the time it was put back.
                saved.is_none_or(|t| t <= self.at)
            } else {
                matches!((saved, g.saved), (Some(t), Some(gone)) if t <= gone)
            }
        })
    }
}

/// Puts `mark` in `marks` unless a later one is there.
pub(crate) fn join(marks: &mut Marks, name: &str, mark: Mark) {
    if marks.get(name).is_none_or(|m| mark.beats(m)) {
        marks.insert(name.to_owned(), mark);
    }
}

fn read_marks(text: &str) -> Marks {
    let mut marks = Marks::new();
    for line in text.lines() {
        if let Some((name, rest)) = line.split_once(' ')
            && is_slot_name(name)
            && let Some(mark) = Mark::from_text(rest)
        {
            join(&mut marks, name, mark);
        }
    }
    marks
}

fn write_marks(marks: &Marks) -> String {
    marks.iter().fold(String::new(), |mut s, (name, m)| {
        let _ = writeln!(s, "{name} {}", m.to_text());
        s
    })
}

/// A file's text; none when there is no such file.
fn read_text(file: &Path) -> io::Result<Option<String>> {
    match fs::read(file) {
        Ok(b) => Ok(Some(String::from_utf8_lossy(&b).into_owned())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The whole file or, when it fails, the one before.
fn write_text(file: &Path, text: &str) -> io::Result<()> {
    let mut part = file.as_os_str().to_owned();
    part.push(".part");
    fs::write(&part, text)?;
    fs::rename(&part, file)
}

/// The marks of the folder store `root`.
pub(crate) fn stored(root: &Path) -> io::Result<Marks> {
    Ok(read_marks(
        &read_text(&root.join(STORED))?.unwrap_or_default(),
    ))
}

/// Makes `marks` the marks of the folder store `root`.
pub(crate) fn set_stored(root: &Path, marks: &Marks) -> io::Result<()> {
    if stored(root)? == *marks {
        return Ok(());
    }
    fs::create_dir_all(root)?;
    write_text(&root.join(STORED), &write_marks(marks))
}

pub(crate) fn now_ms() -> u64 {
    ms(SystemTime::now()).unwrap_or(0)
}

fn ms(t: SystemTime) -> Option<u64> {
    u64::try_from(t.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()
}

/// The slot a folder in [`BY_THE_GAME`] was; none for what lies beside it.
fn slot_of_stamped(name: &str) -> Option<&str> {
    let (slot, stamp) = name.split_at_checked(name.len().checked_sub(16)?)?;
    let stamped = stamp.bytes().enumerate().all(|(i, b)| match i {
        0 | 9 => b == b'_',
        _ => b.is_ascii_digit(),
    });
    (stamped && is_slot_name(slot)).then_some(slot)
}

/// The deletes there are in the folder beside `savedata`; none when it can't be listed.
pub(crate) fn by_the_game(savedata: &Path) -> Option<BTreeSet<String>> {
    let entries = fs::read_dir(savedata.with_file_name(BY_THE_GAME)).ok()?;
    let names = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok());
    Some(names.filter(|n| slot_of_stamped(n).is_some()).collect())
}

/// What this savedata folder knows of deletes ([`JOURNAL`]).
#[derive(Clone, Default, PartialEq, Eq)]
struct Journal {
    marks: Marks,
    /// The game's deletes that were read.
    seen: BTreeSet<String>,
}

impl Journal {
    /// None: there is none yet.
    fn read(savedata: &Path) -> io::Result<Option<Self>> {
        Ok(read_text(&savedata.join(JOURNAL))?.map(|text| Self {
            marks: read_marks(&text),
            seen: text
                .lines()
                .filter_map(|l| l.strip_prefix("seen "))
                .map(str::to_owned)
                .collect(),
        }))
    }

    fn write(&self, savedata: &Path) -> io::Result<()> {
        let mut text = write_marks(&self.marks);
        for name in &self.seen {
            let _ = writeln!(text, "seen {name}");
        }
        write_text(&savedata.join(JOURNAL), &text)
    }

    /// A mark for `name` that counts over the one there.
    fn next(&self, name: &str, at: u64, gone: Option<Gone>) -> Mark {
        let after = self.marks.get(name).map_or(0, |m| m.at.saturating_add(1));
        // A clock that is behind the save's: the version deleted is not one saved later.
        let saved = gone.as_ref().and_then(|g| g.saved).unwrap_or(0);
        Mark {
            at: at.max(after).max(saved),
            gone,
        }
    }
}

/// The marks of a savedata folder and of the store it syncs with, for one pull or push. The
/// folder's lock is held.
pub(crate) struct Deletes {
    dir: PathBuf,
    written: Option<Journal>,
    mine: Journal,
    theirs: Marks,
}

impl Deletes {
    /// Reads both, and notes what the player deleted in the game since the last time.
    pub(crate) fn open(dir: &Path, t: &dyn Transport) -> io::Result<Self> {
        let mut d = Self::here(dir, None)?;
        d.theirs = t.marks()?;
        Ok(d)
    }

    /// The folder's alone. `before`: the game's deletes from before anything of ours looked, when
    /// there is no journal yet. Without it, all there are: an old delete may have been undone since.
    fn here(dir: &Path, before: Option<&BTreeSet<String>>) -> io::Result<Self> {
        let written = Journal::read(dir)?;
        let mine = written.clone().unwrap_or_else(|| Journal {
            marks: Marks::new(),
            seen: before
                .cloned()
                .or_else(|| by_the_game(dir))
                .unwrap_or_default(),
        });
        let mut d = Self {
            dir: dir.to_path_buf(),
            written,
            mine,
            theirs: Marks::new(),
        };
        d.note();
        d.save()?;
        Ok(d)
    }

    /// Makes a mark for each save the game deleted that wasn't read yet.
    fn note(&mut self) {
        // A folder that can't be listed must not make old deletes look new later.
        let Some(there) = by_the_game(&self.dir) else {
            return;
        };
        let folder = self.dir.with_file_name(BY_THE_GAME);
        // Its last change is its last delete.
        let last = fs::metadata(&folder).and_then(|m| m.modified()).ok();
        let at = last.and_then(ms).unwrap_or(u64::MAX).min(now_ms());
        for name in there.difference(&self.mine.seen.clone()) {
            let (Some(slot), Ok(s)) = (slot_of_stamped(name), read_slot(&folder.join(name))) else {
                continue;
            };
            self.mine.seen.insert(name.clone());
            // Saved again already: that save goes out as any other.
            if !self.dir.join(slot).is_dir() {
                let gone = Gone {
                    hash: s.hash,
                    saved: saved_ms(&folder.join(name)),
                };
                let mark = self.mine.next(slot, at, Some(gone));
                self.mine.marks.insert(slot.to_owned(), mark);
            }
        }
        self.mine.seen.retain(|n| there.contains(n));
    }

    fn save(&mut self) -> io::Result<()> {
        if self.written.as_ref() != Some(&self.mine) {
            self.mine.write(&self.dir)?;
            self.written = Some(self.mine.clone());
        }
        Ok(())
    }

    /// The later of the folder's and the store's mark.
    fn latest(&self, name: &str) -> Option<&Mark> {
        match (self.mine.marks.get(name), self.theirs.get(name)) {
            (Some(a), Some(b)) => Some(if b.beats(a) { b } else { a }),
            (a, b) => a.or(b),
        }
    }

    /// Whether our copy `ours` goes: its mark is new here, and names it or, when it is a version
    /// the store had (`known`), a later one of the same save.
    fn takes(&self, ours: &Slot, known: bool) -> bool {
        let Some(m) = self.latest(&ours.name) else {
            return false;
        };
        let same = m.gone.as_ref().is_some_and(|g| g.hash == ours.hash);
        self.mine.marks.get(&ours.name) != Some(m)
            && (same || known)
            && m.covers(&ours.hash, saved_ms(&self.dir.join(&ours.name)))
    }

    /// The mark of `name` has been dealt with here.
    fn settle(&mut self, name: &str) {
        let Some(m) = self.latest(name).cloned() else {
            return;
        };
        let here = self.dir.join(name).is_dir();
        self.mine.marks.insert(name.to_owned(), m.clone());
        if here && m.gone.is_some() {
            let kept = self.mine.next(name, now_ms(), None);
            self.mine.marks.insert(name.to_owned(), kept);
        }
    }

    /// Does what the other devices' marks say with our copies `ours`: those deleted, which are in
    /// `backups` then. `wait` names those to leave for now, `known` says whether the store had that
    /// version.
    pub(crate) fn apply(
        &mut self,
        ours: &[Slot],
        backups: &Path,
        wait: &dyn Fn(&str) -> bool,
        known: &dyn Fn(&Slot) -> bool,
    ) -> io::Result<Vec<Slot>> {
        let mut gone = Vec::new();
        let theirs: Vec<String> = self.theirs.keys().cloned().collect();
        for name in theirs {
            if let Some(o) = ours.iter().find(|o| o.name == name)
                && self.takes(o, known(o))
            {
                if wait(&name) {
                    continue;
                }
                back_up(&self.dir, &name, backups)?;
                gone.push(o.clone());
            }
            self.settle(&name);
            self.save()?;
        }
        // The folder's own, where a save has come back.
        let mut own: Vec<String> = self.mine.marks.keys().cloned().collect();
        own.retain(|n| !self.theirs.contains_key(n));
        for name in own {
            self.settle(&name);
        }
        self.save()?;
        Ok(gone)
    }

    /// Whether the store's copy of slot `name` counts as deleted.
    pub(crate) fn hides(&self, name: &str, hash: &Hash, saved: Option<u64>) -> bool {
        [self.mine.marks.get(name), self.theirs.get(name)]
            .into_iter()
            .flatten()
            .any(|m| m.covers(hash, saved))
    }

    /// Takes the store's deleted slots out of `theirs`, its slots.
    pub(crate) fn hide(&self, t: &dyn Transport, theirs: &mut Vec<Slot>) {
        let place = t.place();
        theirs.retain(|s| {
            let saved = place.as_ref().and_then(|p| saved_ms(&p.join(&s.name)));
            !self.hides(&s.name, &s.hash, saved)
        });
    }

    /// Before a push of `slots`: takes out those a mark is about to delete here, and settles the
    /// marks of the others.
    pub(crate) fn before_push(
        &mut self,
        slots: &mut Vec<Slot>,
        known: &dyn Fn(&Slot) -> bool,
    ) -> io::Result<()> {
        slots.retain(|s| !self.takes(s, known(s)));
        for s in &*slots {
            self.settle(&s.name);
        }
        self.save()
    }

    /// Whether the store hasn't heard of a delete made here.
    pub(crate) fn unsent(&self, wanted: &dyn Fn(&str) -> bool) -> bool {
        !self.untold(wanted).is_empty()
    }

    fn untold(&self, wanted: &dyn Fn(&str) -> bool) -> Marks {
        let mut new = self.mine.marks.clone();
        new.retain(|name, m| {
            m.gone.is_some()
                && wanted(name)
                && !self.dir.join(name).is_dir()
                && self.theirs.get(name).is_none_or(|t| m.beats(t))
        });
        new
    }

    /// Tells the store what was deleted here, for the slots `wanted` names: those.
    pub(crate) fn send(
        &mut self,
        t: &dyn Transport,
        wanted: &dyn Fn(&str) -> bool,
    ) -> io::Result<Vec<(String, Hash)>> {
        let new = self.untold(wanted);
        let sent = new
            .iter()
            .filter_map(|(name, m)| Some((name.clone(), m.gone.as_ref()?.hash)))
            .collect();
        self.tell(t, new)?;
        Ok(sent)
    }

    /// Tells the store that `slots`, which it has now, are saves again.
    pub(crate) fn send_kept(&mut self, t: &dyn Transport, slots: &[Slot]) -> io::Result<()> {
        let mut new = Marks::new();
        for s in slots {
            if self.theirs.get(&s.name).is_some_and(|m| m.gone.is_some())
                && let Some(m) = self.mine.marks.get(&s.name).filter(|m| m.gone.is_none())
            {
                new.insert(s.name.clone(), m.clone());
            }
        }
        self.tell(t, new)
    }

    fn tell(&mut self, t: &dyn Transport, new: Marks) -> io::Result<()> {
        if !new.is_empty() {
            t.mark(&new)?;
            for (name, m) in new {
                join(&mut self.theirs, &name, m);
            }
        }
        Ok(())
    }
}

/// Moves slot `name` out of `dir` into `backups`.
fn back_up(dir: &Path, name: &str, backups: &Path) -> io::Result<()> {
    let to = backups.join(BACKUPS);
    fs::create_dir_all(&to)?;
    move_dir(&dir.join(name), &unused(&to.join(name)))
}

/// Notes the deletes there are in the game's folder, so that later ones are told from them:
/// whether there are saves yet to do it for.
pub(crate) fn look(savedata: &Path, before: Option<&BTreeSet<String>>) -> io::Result<bool> {
    if !savedata.is_dir() {
        return Ok(false);
    }
    let _lock = lock_dir(savedata)?;
    Deletes::here(savedata, before).map(|_| true)
}

/// The player deletes slot `name`, the version `hash` of it: it goes to `backups`, and the next sync
/// tells the other devices.
pub(crate) fn delete(savedata: &Path, backups: &Path, name: &str, hash: &Hash) -> io::Result<()> {
    if !is_slot_name(name) {
        return Err(io::Error::other("not a save"));
    }
    let _lock = lock_dir(savedata)?;
    let mut d = Deletes::here(savedata, None)?;
    let at = savedata.join(name);
    if read_slot(&at)?.hash != *hash {
        return Err(io::Error::other("it was saved again meanwhile"));
    }
    let gone = Gone {
        hash: *hash,
        saved: saved_ms(&at),
    };
    let mark = d.mine.next(name, now_ms(), Some(gone));
    back_up(savedata, name, backups)?;
    d.mine.marks.insert(name.to_owned(), mark);
    d.save()
}

/// Another folder's saves were copied over these, with what was deleted there: none of that is a
/// delete made here, and every save there is now stays.
pub(crate) fn brought_over(savedata: &Path) -> io::Result<()> {
    let _lock = lock_dir(savedata)?;
    let mut journal = Journal::read(savedata)?.unwrap_or_default();
    journal
        .seen
        .extend(by_the_game(savedata).unwrap_or_default());
    journal.write(savedata)?;
    let here = read_savedata(savedata)?;
    came_back(savedata, here.iter().map(|s| s.name.as_str()))
}

/// The player put the slots `names` back in `savedata` (a restore, an import): no delete from before
/// now takes them. The folder's lock is held.
pub(crate) fn came_back<'a>(
    savedata: &Path,
    names: impl IntoIterator<Item = &'a str>,
) -> io::Result<()> {
    let mut d = Deletes::here(savedata, None)?;
    for name in names.into_iter().filter(|n| is_slot_name(n)) {
        let kept = d.mine.next(name, now_ms(), None);
        d.mine.marks.insert(name.to_owned(), kept);
    }
    d.save()
}
