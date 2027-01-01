//! Sync for a launcher in another language, and for the game process.
//!
//! Settings come in as `KEY=value` text, results go out as one line per slot that changed. The Android launcher reaches these through JNI
//! (`crates/game-files`, `savesync_jni.rs`); they are plain Rust so they are tested here.
//!
//! While a game runs, its process owns sync: [`watch_start`] remembers its savedata and
//! settings, [`watch_poll`] pushes the saves the game finishes, and the in-game menu's Saves page
//! ([`menu`]) syncs and pairs through the same store, so one process never has two nodes open on
//! one sync home.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use crate::{Step, Transport, Watcher, configured, describe};

/// The saves these functions sync: A Crack in Time's, the only game whose process and phone
/// launchers sync through here. A sync home holds every game's slots.
const IDS: &[&str] = aphelion_games::ACIT.save_ids;

/// How long a slot's files must be still before a copy of it is sent, or before Sync now
/// replaces it: the game writes a save's files in place, in well under a second.
pub const QUIET: Duration = Duration::from_secs(3);

/// The value of `key` in `KEY=value` lines.
fn lookup(settings: &str, key: &str) -> Option<String> {
    settings.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == key).then(|| v.trim().to_owned())
    })
}

fn transport(settings: &str) -> Option<Box<dyn Transport>> {
    configured(&|k| lookup(settings, k))
}

/// The lines a launcher shows: one per slot that changed, or the error.
fn report(what: &str, steps: io::Result<Vec<Step>>) -> String {
    match steps {
        Ok(steps) => steps
            .iter()
            .filter(|s| !matches!(s, Step::Same(_)))
            .map(|s| format!("{what}: {}", describe(s)))
            .collect::<Vec<_>>()
            .join("\n"),
        Err(e) => format!("{what} failed: {e}"),
    }
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Pulls the other devices' saves into `savedata` before play. Empty when sync is off or
/// nothing changed.
#[must_use]
pub fn pull(savedata: &Path, backups: &Path, settings: &str) -> String {
    transport(settings).map_or_else(String::new, |t| {
        report("pull", crate::pull_only(savedata, backups, t.as_ref(), IDS))
    })
}

/// The network half of a [`pull`].
///
/// Asks the paired devices for their saves and keeps them in the sync home. No save slot is touched, so it can run while the launcher waits for Play;
/// [`apply`] then brings them in.
///
/// It also looks for devices on this network and pairs with them, unless that is off ([`auto`]).
///
/// Returns `off` (nothing paired; a shared folder needs no fetch), `ok`, `missed N` (N paired
/// devices weren't reached; 0: only the cloud copy wasn't), `cloud N` (the same, but the cloud copy was read), `ask`, an id and
/// a name with tabs between (is this device the player's? see [`answer_device`]) or `error: ...`.
#[must_use]
pub fn fetch(settings: &str) -> String {
    #[cfg(feature = "net")]
    if lookup(settings, "APH_SAVESYNC_HOME").is_some() && (paired(settings) || auto(settings)) {
        // Without the folder it counts as having saves, so the player is asked.
        let saves = lookup(settings, "APH_SAVESYNC_SAVEDATA")
            .filter(|s| !s.is_empty())
            .is_none_or(|s| has_saves(Path::new(&s)));
        let Some(Open::Devices(t)) = Open::new(settings, saves) else {
            return "error: another program is syncing the saves".to_owned();
        };
        let asking = meet_first(&t, settings);
        if !paired(settings) {
            return asking.map_or_else(
                || "off".to_owned(),
                |(id, name)| format!("ask\t{}\t{name}", hex(&id)),
            );
        }
        let met = refresh(&t);
        return asking
            .filter(|_| !met.starts_with("error"))
            .map_or(met, |(id, name)| format!("ask\t{}\t{name}", hex(&id)));
    }
    let _ = settings;
    "off".to_owned()
}

/// The devices' answer, as [`fetch`] words it, when [`watch_poll`] has sent a save since the last
/// call.
#[must_use]
pub fn watch_answer() -> Option<String> {
    locked(&WATCH).as_mut()?.answer.take()
}

/// Syncs with every device and the cloud copy: what [`fetch`] returns about it.
#[cfg(feature = "net")]
fn refresh(t: &crate::peers::PeerTransport) -> String {
    match (t.refresh(), t.cloud()) {
        (Err(e), _) => format!("error: {e}"),
        (Ok(0), Some(false)) => "missed 0".to_owned(),
        (Ok(0), _) => "ok".to_owned(),
        (Ok(n), Some(true)) => format!("cloud {n}"),
        (Ok(n), _) => format!("missed {n}"),
    }
}

/// Gives the devices on this network a moment to be heard and paired: the one the player has to
/// be asked about. [`hurry`] ends it.
#[cfg(feature = "net")]
fn meet_first(t: &crate::peers::PeerTransport, settings: &str) -> Option<([u8; 32], String)> {
    /// How long a device takes to be heard, and at most until it is paired.
    const HEARD: Duration = Duration::from_millis(2500);
    const MOST: Duration = Duration::from_secs(8);
    let around = t.around().filter(|_| auto(settings))?;
    // A launcher with nothing paired yet can look for as long as it is open.
    let look = lookup(settings, "APH_SAVESYNC_LOOK")
        .and_then(|s| s.parse().ok())
        .map_or(HEARD, Duration::from_secs);
    let start = Instant::now();
    while !crate::peers::in_a_hurry() {
        let asking = around.asking();
        let gone = start.elapsed();
        let looked = if paired(settings) {
            gone >= HEARD
        } else {
            gone >= look
        };
        if asking.is_some() || (looked && (gone >= MOST.max(look) || !around.settling())) {
            return asking;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// The player's answer in a launcher about the device `id` a [`fetch`] asked about. The next
/// fetch goes on from it.
#[cfg(feature = "net")]
#[must_use]
pub fn answer_device(settings: &str, id: &str, yes: bool) -> String {
    lookup(settings, "APH_SAVESYNC_HOME")
        .ok_or_else(|| io::Error::other("no sync home"))
        .and_then(|home| crate::around::answer(Path::new(&home), id, yes))
        .map_or_else(|e| format!("error: {e}"), |()| String::new())
}

/// Brings what the last [`fetch`] got into `savedata`, with no network: the lines [`pull`]
/// returns. With a shared folder instead of paired devices it is a whole [`pull`].
#[must_use]
pub fn apply(savedata: &Path, backups: &Path, settings: &str) -> String {
    #[cfg(feature = "net")]
    if paired(settings) {
        let home = lookup(settings, "APH_SAVESYNC_HOME").unwrap_or_default();
        let mirror = crate::peers::mirror(Path::new(&home));
        if !mirror.is_dir() {
            return String::new(); // never synced yet
        }
        let t = crate::DirTransport { root: mirror };
        return report("pull", crate::pull_only(savedata, backups, &t, IDS));
    }
    pull(savedata, backups, settings)
}

/// `true` when a game is about to start: network waits in this process end now and none begin
/// until `false`. What was not sent or fetched goes with the next sync.
pub fn hurry(on: bool) {
    #[cfg(feature = "net")]
    crate::peers::hurry(on);
    let _ = on;
}

/// Pushes `savedata`'s saves after play.
#[must_use]
pub fn push(savedata: &Path, settings: &str) -> String {
    #[cfg(feature = "net")]
    if paired(settings)
        && let Some(Open::Devices(t)) = Open::new(settings, has_saves(savedata))
    {
        let steps = crate::push_only(savedata, &t.here(), IDS);
        let moved = |s: &Step| !matches!(s, Step::Same(_));
        if steps.as_ref().is_ok_and(|s| s.iter().any(moved)) {
            let _ = refresh(&t);
        }
        return report("push", steps);
    }
    transport(settings).map_or_else(String::new, |t| {
        report("push", crate::push_only(savedata, t.as_ref(), IDS))
    })
}

/// The open store of a sync: the paired devices', or a shared folder.
enum Open {
    #[cfg(feature = "net")]
    Devices(Box<crate::peers::PeerTransport>),
    Folder(Box<dyn Transport>),
}

impl Open {
    /// What `settings` say to sync with. With the devices it also looks for others on this
    /// network, and pairs with them unless that is off ([`auto`]). `saves`: this device has some.
    fn new(settings: &str, saves: bool) -> Option<Self> {
        #[cfg(feature = "net")]
        if let Some(home) = lookup(settings, "APH_SAVESYNC_HOME").filter(|h| !h.is_empty())
            && (paired(settings) || auto(settings))
        {
            let device = lookup(settings, "APH_SAVESYNC_DEVICE")
                .filter(|d| !d.is_empty())
                .unwrap_or_else(crate::host_name);
            let relays = lookup(settings, "APH_SAVESYNC_RELAYS");
            // Tests must not meet the Aphelion of whoever runs them.
            let announce = !cfg!(test) && lookup(settings, "APH_SAVESYNC_ALONE").is_none();
            match crate::peers::PeerTransport::open_around(
                Path::new(&home),
                &device,
                relays.as_deref(),
                auto(settings),
                saves,
                announce,
            ) {
                Ok(t) => return Some(Self::Devices(Box::new(t))),
                Err(e) => {
                    eprintln!("save sync: {home}: {e}");
                    return None;
                }
            }
        }
        transport(settings).map(Self::Folder)
    }

    fn transport(&self) -> &dyn Transport {
        match self {
            #[cfg(feature = "net")]
            Self::Devices(t) => t.as_ref(),
            Self::Folder(t) => t.as_ref(),
        }
    }

    #[cfg(feature = "net")]
    fn around(&self) -> Option<&crate::around::Around> {
        match self {
            Self::Devices(t) => t.around(),
            Self::Folder(_) => None,
        }
    }
}

/// Whether devices on one network pair by themselves: unless the player turned it off
/// ([`set_auto`]), `APH_SAVESYNC_AUTO` is 0, or this device syncs through a shared folder.
#[cfg(feature = "net")]
#[must_use]
pub fn auto(settings: &str) -> bool {
    lookup(settings, "APH_SAVESYNC_AUTO").as_deref() != Some("0")
        && lookup(settings, "APH_SAVESYNC_DIR").is_none_or(|d| d.is_empty())
        && lookup(settings, "APH_SAVESYNC_HOME").is_some_and(|h| crate::around::auto(Path::new(&h)))
}

/// Turns pairing by itself on or off. The error, or nothing.
#[cfg(feature = "net")]
#[must_use]
pub fn set_auto(settings: &str, on: bool) -> String {
    let Some(home) = lookup(settings, "APH_SAVESYNC_HOME") else {
        return "error: no sync home".to_owned();
    };
    let r = crate::around::set_auto(Path::new(&home), on);
    // An open store goes on as it was: open it again.
    hold_store(false);
    r.map_or_else(|e| format!("error: {e}"), |()| String::new())
}

/// Whether `savedata` holds a save of the game's.
fn has_saves(savedata: &Path) -> bool {
    std::fs::read_dir(savedata).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            crate::games::is_slot_name(&name) && crate::games::is_under(IDS, &name)
        })
    })
}

/// What the game process syncs.
struct Watch {
    savedata: PathBuf,
    backups: PathBuf,
    settings: String,
    watcher: Option<Watcher>,
    /// The store, opened when sync is on; closed while a pairing has the sync home's key.
    store: Option<Open>,
    /// When the store may be opened again after it couldn't be.
    open_at: Option<Instant>,
    pairing: bool,
    last: Option<SystemTime>,
    /// A slot was being saved when the others' came in: bring them in again.
    again: bool,
    /// A game runs in this process. The helper, which asks the devices itself ([`watch_refresh`]),
    /// has none, and compares the saves here with the store once.
    playing: bool,
    /// The device the player was told is asking.
    asked: Option<String>,
    /// Lines for the player, until [`notices`] takes them.
    notices: Vec<String>,
    /// The game's deletes from before it started, until they are told from later ones.
    deleted: Option<BTreeSet<String>>,
    /// What the devices answered when a save made here was last sent, until [`watch_answer`].
    answer: Option<String>,
}

impl Watch {
    /// The store, opened if sync has come on since (a device paired from the menu).
    fn open(&mut self) -> Option<&dyn Transport> {
        if self.pairing {
            return None;
        }
        if self.store.is_none() && self.open_at.is_none_or(|t| Instant::now() >= t) {
            self.store = Open::new(&self.settings, has_saves(&self.savedata));
            self.open_at = Some(Instant::now() + OPEN_AGAIN);
        }
        self.store.as_ref().map(Open::transport)
    }

    /// Tells the deletes the player made before this from later ones, with sync on or off.
    fn look_at_deletes(&mut self) {
        let Some(before) = &self.deleted else { return };
        match crate::deleted::look(&self.savedata, Some(before)) {
            Ok(true) => self.deleted = None,
            Ok(false) => {} // no saves yet
            Err(e) => eprintln!("save sync: the deleted saves: {e}"),
        }
    }

    /// Whether there is anything to sync with.
    fn on(&self) -> bool {
        paired(&self.settings)
            || lookup(&self.settings, "APH_SAVESYNC_DIR").is_some_and(|d| !d.is_empty())
    }

    /// What the devices around did since the last pass: whether to bring saves in now.
    #[cfg(feature = "net")]
    fn meet(&mut self) -> bool {
        use crate::around::News;
        let Some(Open::Devices(t)) = self.store.as_ref() else {
            return false;
        };
        let Some(around) = t.around() else {
            return false;
        };
        around.set_saves(has_saves(&self.savedata));
        let mut bring = t.arrived();
        for news in around.news() {
            bring = true;
            if let News::Paired(name) = news {
                self.notices.push(format!(
                    "Your saves now sync with {name}.\nNot yours? Remove it in the menu, under Saves."
                ));
                if let Some(w) = self.watcher.as_mut() {
                    w.forget();
                }
            }
        }
        let asking = around.asking().map(|(_, name)| name);
        if asking != self.asked {
            if let Some(name) = &asking {
                self.notices.push(format!(
                    "{name} is on your network and has saves too.\nIs it yours? Answer in the menu, under Saves."
                ));
            }
            self.asked = asking;
        }
        bring
    }

    #[cfg(not(feature = "net"))]
    const fn meet(&mut self) -> bool {
        false
    }

    /// Puts the saves made here into the store. The devices still have to be asked.
    fn send(&mut self) -> io::Result<Vec<Step>> {
        let (Some(open), Some(watcher)) = (self.store.as_ref(), self.watcher.as_mut()) else {
            return Ok(Vec::new());
        };
        match open {
            #[cfg(feature = "net")]
            Open::Devices(t) => watcher.poll(&t.here()),
            Open::Folder(t) => watcher.poll(t.as_ref()),
        }
    }

    /// Brings in the others' saves, but no slot the game may be saving: the lines to show.
    /// `asked`: the devices were just asked, so what is here is all there is.
    fn bring_in(&mut self, asked: bool) -> Vec<String> {
        let here;
        let t = match self.store.as_ref() {
            None => return Vec::new(),
            #[cfg(feature = "net")]
            Some(Open::Devices(_)) if asked => {
                let home = lookup(&self.settings, "APH_SAVESYNC_HOME").unwrap_or_default();
                here = crate::DirTransport {
                    root: crate::peers::mirror(Path::new(&home)),
                };
                &here as &dyn Transport
            }
            Some(open) => open.transport(),
        };
        match crate::pull_quiet(&self.savedata, &self.backups, t, IDS, QUIET, self.playing) {
            Ok((steps, held)) => {
                if let Some(watcher) = self.watcher.as_mut() {
                    watcher.mark_pulled(&steps);
                }
                self.again = !held.is_empty();
                self.last = Some(SystemTime::now());
                let mut lines = vec![report("pull", Ok(steps))];
                lines.extend(held.iter().map(|name| {
                    format!("{name}: the game is saving it, so it syncs after this save.")
                }));
                lines.retain(|l| !l.is_empty());
                lines
            }
            Err(e) => vec![format!("pull failed: {e}")],
        }
    }
}

/// Held by each test that watches or asks another device: there is one watch in a process, and
/// [`hurry`] ends every wait in it.
#[cfg(test)]
pub(crate) fn alone() -> std::sync::MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// How long after the store couldn't be opened it is tried again.
const OPEN_AGAIN: Duration = Duration::from_secs(20);

/// The game process's sync: one game at a time.
static WATCH: Mutex<Option<Watch>> = Mutex::new(None);

/// Where replaced slots go: `APH_SAVESYNC_BACKUPS`, else `save-backups` beside the sync home,
/// else beside the savedata folder.
fn backups(settings: &str, savedata: &Path) -> PathBuf {
    lookup(settings, "APH_SAVESYNC_BACKUPS")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            lookup(settings, "APH_SAVESYNC_HOME")
                .and_then(|h| Path::new(&h).parent().map(|p| p.join("save-backups")))
        })
        .unwrap_or_else(|| savedata.with_file_name("save-backups"))
}

/// How many replaced saves [`replaced`] lists, and how many deleted ones.
const REPLACED: usize = 30;

/// The saves in `savedata` under the title ids `ids`, the last saved first.
///
/// One line each, with tabs between: its slot, where it was made, its minutes played (-1: unknown),
/// when it was saved in ms since 1970, and its version, which [`delete`] asks for.
#[must_use]
pub fn saves(savedata: &Path, ids: &[&str]) -> String {
    let mut all: Vec<_> = crate::read_savedata(savedata)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| crate::games::is_under(ids, &s.name))
        .map(|s| (crate::saved_ms(&savedata.join(&s.name)).unwrap_or(0), s))
        .collect();
    all.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    all.into_iter()
        .map(|(ms, s)| {
            format!(
                "{}\t{}\t{}\t{ms}\t{}",
                s.name,
                plain(s.place),
                s.play_minutes.map_or(-1, i64::from),
                crate::one_game::hex(&s.hash),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A place's name as one field of a line.
fn plain(place: Option<String>) -> String {
    place.unwrap_or_default().replace(char::is_control, " ")
}

/// The player deletes saves in `savedata`.
///
/// `chosen` has a line for each, its slot and its version as [`saves`] gave them, with a tab
/// between. They go to `backups`, where [`replaced`] lists them,
/// and the next sync deletes them on the other devices. The error, or nothing.
#[must_use]
pub fn delete(savedata: &Path, backups: &Path, chosen: &str) -> String {
    let mut failed = Vec::new();
    for line in chosen.lines().filter(|l| !l.is_empty()) {
        let (slot, version) = line.split_once('\t').unwrap_or((line, ""));
        let r = crate::one_game::unhex(version)
            .ok_or_else(|| io::Error::other("not a save"))
            .and_then(|v| crate::deleted::delete(savedata, backups, slot, &v));
        if let Err(e) = r {
            let n = slot.rsplit('_').next().unwrap_or(slot);
            failed.push(format!("slot {n}: {e}"));
        }
    }
    if failed.is_empty() {
        String::new()
    } else {
        format!("error: {}", failed.join("; "))
    }
}

/// The player imported or restored the slots `names` (a line each) into `savedata`: a delete made
/// before now doesn't take them. The error, or nothing.
#[must_use]
pub fn came_back(savedata: &Path, names: &str) -> String {
    let put = || -> io::Result<()> {
        let _lock = crate::lock_dir(savedata)?;
        crate::deleted::came_back(savedata, names.lines())
    };
    put().map_or_else(|e| format!("error: {e}"), |()| String::new())
}

/// Another folder's whole hard drive was copied over `savedata`'s: what was deleted there is no
/// delete made here. The error, or nothing.
#[must_use]
pub fn brought_over(savedata: &Path) -> String {
    if !savedata.is_dir() {
        return String::new();
    }
    crate::deleted::brought_over(savedata)
        .map_or_else(|e| format!("error: {e}"), |()| String::new())
}

/// The saves a sync replaced, set aside or deleted, and those deleted here, under `backups` (each
/// sync has a folder of its own in there), the last saved first and each once.
///
/// One line each, with tabs between: its folder, its slot, where it was made, its minutes played
/// (-1: unknown), when it was saved in ms since 1970, `deleted` or nothing.
#[must_use]
pub fn replaced(backups: &Path) -> String {
    replaced_of(backups, IDS)
}

/// [`replaced`] for the game that saves under the title ids `ids`.
#[must_use]
pub fn replaced_of(backups: &Path, ids: &[&str]) -> String {
    fn find(dir: &Path, depth: u32, all: &mut Vec<(SystemTime, PathBuf)>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = e.path();
            if !path.is_dir() {
                continue;
            }
            if slot_of(&path).is_some() {
                if let Ok(Some(t)) = crate::slot_time(&path) {
                    all.push((t, path));
                }
            } else if depth > 0 {
                find(&path, depth - 1, all);
            }
        }
    }
    let mut all = Vec::new();
    find(backups, 2, &mut all);
    all.sort_by(|a, b| b.cmp(a));
    let mut seen = std::collections::HashSet::new();
    // An old save that was deleted isn't pushed out by the newer ones syncs replace.
    let (mut deleted, mut others) = (0, 0);
    all.iter()
        .filter_map(|(t, path)| {
            let gone = path.parent().and_then(Path::file_name)
                == Some(std::ffi::OsStr::new(crate::deleted::BACKUPS));
            let n = if gone { &mut deleted } else { &mut others };
            let slot = slot_of(path).filter(|s| crate::games::is_under(ids, s))?;
            if *n >= REPLACED {
                return None;
            }
            let s = crate::read_slot(path).ok()?;
            if !crate::games::game_for(slot).complete(path) || !seen.insert(s.hash) {
                return None;
            }
            *n += 1;
            let ms = t.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_millis();
            Some(format!(
                "{}\t{slot}\t{}\t{}\t{ms}\t{}",
                path.display(),
                plain(s.place),
                s.play_minutes.map_or(-1, i64::from),
                if gone { "deleted" } else { "" },
            ))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The slot a folder in the backups was: `BCUS98124_SAVE_3` of `BCUS98124_SAVE_3.other.2`.
fn slot_of(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let slot = name.split('.').next()?;
    crate::games::is_slot_name(slot).then_some(slot)
}

/// Puts the save `from`, a folder [`replaced`] listed, back in its slot in `savedata`; the one
/// there goes to `backups`. It counts as saved now, so it goes to the other devices too. The
/// error, or nothing.
#[must_use]
pub fn restore(savedata: &Path, backups: &Path, from: &Path) -> String {
    let put = || -> io::Result<()> {
        let slot = slot_of(from).ok_or_else(|| io::Error::other("not a save"))?;
        std::fs::create_dir_all(savedata)?;
        let _lock = crate::lock_dir(savedata)?;
        let staged = savedata.join(format!(".restoring-{slot}"));
        if staged.exists() {
            std::fs::remove_dir_all(&staged)?; // our own leftover
        }
        crate::copy_slot_files(from, &staged)?;
        if !crate::games::game_for(slot).complete(&staged) {
            std::fs::remove_dir_all(&staged)?;
            return Err(io::Error::other("that save is damaged"));
        }
        crate::set_slot_time(&staged, SystemTime::now())?;
        crate::swap_in(savedata, slot, &staged, backups)?;
        crate::deleted::came_back(savedata, [slot])
    };
    put().map_or_else(|e| format!("error: {e}"), |()| String::new())
}

/// Starts watching `savedata` for this process's game.
///
/// The saves it finishes are pushed by [`watch_poll`] (once quiet for [`QUIET`]) and the
/// in-game menu syncs and pairs with these settings. Returns whether sync is on now; when it isn't, keep polling anyway: a device
/// paired from the menu turns it on.
#[must_use]
pub fn watch_start(savedata: &Path, settings: &str) -> bool {
    let mut w = Watch {
        savedata: savedata.to_path_buf(),
        backups: backups(settings, savedata),
        settings: settings.to_owned(),
        watcher: Watcher::new(savedata, IDS, QUIET).ok(),
        store: None,
        open_at: None,
        pairing: false,
        last: None,
        // What came while nothing ran, at the first poll.
        again: true,
        playing: true,
        asked: None,
        notices: Vec::new(),
        deleted: crate::deleted::by_the_game(savedata).or_else(|| Some(BTreeSet::new())),
        answer: None,
    };
    w.look_at_deletes();
    // The first poll opens the store: another program may have to let go of it first, and this is
    // the game's start.
    let on = w.on();
    *locked(&WATCH) = Some(w);
    on
}

/// One pass of the watcher: the slots it sent and brought in. Empty when nothing was saved, sync
/// is off, or it isn't started.
#[must_use]
#[allow(
    clippy::significant_drop_tightening,
    reason = "the watcher is held for the whole pass: one sync at a time"
)]
pub fn watch_poll() -> String {
    let mut guard = locked(&WATCH);
    let Some(w) = guard.as_mut() else {
        return String::new();
    };
    if w.watcher.is_none() {
        // No savedata folder yet at the start (a first boot).
        w.watcher = Watcher::new(&w.savedata, IDS, QUIET).ok();
    }
    w.look_at_deletes();
    if w.open().is_none() {
        return String::new();
    }
    let bring = w.meet() || w.again;
    if !w.on() {
        return String::new();
    }
    let steps = w.send();
    if steps.as_ref().is_ok_and(|s| !s.is_empty()) {
        w.last = Some(SystemTime::now());
        #[cfg(feature = "net")]
        if let Some(Open::Devices(t)) = w.store.as_ref() {
            w.answer = Some(refresh(t));
        }
    }
    let mut lines = vec![report("autosave push", steps)];
    if bring {
        lines.extend(w.bring_in(false));
    }
    lines.retain(|l| !l.is_empty());
    lines.join("\n")
}

/// Asks every device now, then does what [`watch_poll`] does: what [`fetch`] returns, and the
/// slots sent and brought in.
#[cfg(feature = "net")]
#[must_use]
#[allow(
    clippy::significant_drop_tightening,
    reason = "the watcher is held for the whole pass: one sync at a time"
)]
pub fn watch_refresh() -> (String, String) {
    let mut guard = locked(&WATCH);
    let Some(w) = guard.as_mut() else {
        return ("off".to_owned(), String::new());
    };
    w.open();
    w.meet();
    if !w.on() {
        return ("off".to_owned(), String::new());
    }
    if w.watcher.is_none() {
        w.watcher = Watcher::new(&w.savedata, IDS, QUIET).ok();
    }
    if std::mem::take(&mut w.playing)
        && let Some(watcher) = w.watcher.as_mut()
    {
        watcher.forget();
    }
    // What was saved here goes first, so no older one takes its place.
    let sent = w.send();
    let state = match w.store.as_ref() {
        Some(Open::Devices(t)) => refresh(t),
        Some(Open::Folder(_)) => "ok".to_owned(),
        None => "error: another program is syncing the saves".to_owned(),
    };
    let mut lines = vec![report("push", sent)];
    lines.extend(w.bring_in(true));
    lines.retain(|l| !l.is_empty());
    (state, lines.join("\n"))
}

/// The file the cloud copy is in ([`crate::cloud`]), or nothing without one.
#[cfg(feature = "net")]
#[must_use]
pub fn cloud(settings: &str) -> String {
    lookup(settings, "APH_SAVESYNC_HOME")
        .and_then(|h| crate::cloud::path(Path::new(&h)))
        .map_or_else(String::new, |p| p.display().to_string())
}

/// Keeps a cloud copy in `file` from now on; an empty name stops that. The error, or nothing.
#[cfg(feature = "net")]
#[must_use]
pub fn set_cloud(settings: &str, file: &str) -> String {
    let Some(home) = lookup(settings, "APH_SAVESYNC_HOME") else {
        return "error: no sync home".to_owned();
    };
    let file = Some(file).filter(|f| !f.is_empty()).map(Path::new);
    let r = crate::cloud::set(Path::new(&home), file);
    hold_store(false);
    r.map_or_else(|e| format!("error: {e}"), |()| String::new())
}

/// The next thing to tell the player, once, in two lines: a device was paired, or one asks.
#[must_use]
pub fn notice() -> Option<String> {
    locked(&WATCH)
        .as_mut()
        .filter(|w| !w.notices.is_empty())
        .map(|w| w.notices.remove(0))
}

/// The device the player is asked about, id and name: is it theirs?
#[cfg(feature = "net")]
#[must_use]
pub fn question() -> Option<(String, String)> {
    let asking = locked(&WATCH).as_ref()?.store.as_ref()?.around()?.asking();
    asking.map(|(id, name)| (hex(&id), name))
}

/// The player's answer about the device `id` from [`question`].
#[cfg(feature = "net")]
#[allow(
    clippy::significant_drop_tightening,
    reason = "the store must not close while its question is answered"
)]
pub fn answer(id: &str, yes: bool) {
    let guard = locked(&WATCH);
    let around = guard
        .as_ref()
        .and_then(|w| w.store.as_ref())
        .and_then(Open::around);
    if let Some(around) = around
        && let Some((asking, _)) = around.asking().filter(|(asking, _)| hex(asking) == id)
        && let Err(e) = around.answer(asking, yes)
    {
        eprintln!("save sync: {e}");
    }
}

/// The paired devices of this game's sync, id and name.
#[cfg(feature = "net")]
#[must_use]
pub fn devices(settings: &str) -> Vec<(String, String)> {
    lookup(settings, "APH_SAVESYNC_HOME")
        .map_or_else(Vec::new, |h| crate::around::paired(Path::new(&h)))
}

/// Unpairs the device `id`; it stays out until it is paired by hand. The error, or nothing.
#[cfg(feature = "net")]
#[must_use]
pub fn remove_device(settings: &str, id: &str) -> String {
    let Some(home) = lookup(settings, "APH_SAVESYNC_HOME") else {
        return "error: no sync home".to_owned();
    };
    hold_store(true);
    let r = crate::around::remove(Path::new(&home), id);
    hold_store(false);
    r.map_or_else(|e| format!("error: {e}"), |()| String::new())
}

/// Stops the watcher.
pub fn watch_stop() {
    *locked(&WATCH) = None;
}

/// Closes the game process's store while a pairing has the sync home's key (two nodes with one
/// key undo each other's writes); `false` opens it again at the next use.
fn hold_store(pairing: bool) {
    if let Some(w) = locked(&WATCH).as_mut() {
        w.pairing = pairing;
        w.store = None;
        w.open_at = None;
    }
}

/// The pairing offer of this process, between [`pair_start`] and [`pair_wait`].
#[cfg(feature = "net")]
static OFFER: Mutex<Option<crate::peers::Offer>> = Mutex::new(None);

/// Starts pairing: returns the one-time ticket to show (or `error: ...`). Needs
/// `APH_SAVESYNC_HOME`.
#[cfg(feature = "net")]
#[must_use]
pub fn pair_start(settings: &str) -> String {
    let Some(home) = lookup(settings, "APH_SAVESYNC_HOME") else {
        return "error: no sync home".to_owned();
    };
    hold_store(true);
    match crate::peers::Offer::start(
        Path::new(&home),
        lookup(settings, "APH_SAVESYNC_RELAYS").as_deref(),
    ) {
        Ok(o) => {
            let ticket = o.ticket.clone();
            *locked(&OFFER) = Some(o);
            ticket
        }
        Err(e) => {
            hold_store(false);
            format!("error: {e}")
        }
    }
}

/// Waits up to `seconds` for the ticket from [`pair_start`] to be used: `paired` or the error.
#[cfg(feature = "net")]
#[must_use]
pub fn pair_wait(seconds: u64) -> String {
    let offer = locked(&OFFER).take();
    let r = match offer.map(|o| o.wait(Duration::from_secs(seconds))) {
        Some(Ok(())) => "paired".to_owned(),
        Some(Err(e)) => format!("error: {e}"),
        None => "error: no pairing started".to_owned(),
    };
    hold_store(false);
    r
}

/// Waits up to `wait` for the ticket from [`pair_start`] to be used: `paired`, `waiting` (the
/// offer stays, ask again) or the error.
#[cfg(feature = "net")]
#[must_use]
pub fn pair_poll(wait: Duration) -> String {
    let mut guard = locked(&OFFER);
    let r = match guard.as_mut().map(|o| o.poll(wait)) {
        Some(Ok(false)) => return "waiting".to_owned(),
        Some(Ok(true)) => "paired".to_owned(),
        Some(Err(e)) => format!("error: {e}"),
        None => "error: no pairing started".to_owned(),
    };
    *guard = None;
    drop(guard);
    hold_store(false);
    r
}

/// Gives up the ticket from [`pair_start`].
#[cfg(feature = "net")]
pub fn pair_cancel() {
    let had = locked(&OFFER).take().is_some();
    if had {
        hold_store(false);
    }
}

/// Pairs with the device that showed `ticket`: `paired` or the error.
#[cfg(feature = "net")]
#[must_use]
pub fn pair_with(settings: &str, ticket: &str) -> String {
    let Some(home) = lookup(settings, "APH_SAVESYNC_HOME") else {
        return "error: no sync home".to_owned();
    };
    let device = lookup(settings, "APH_SAVESYNC_DEVICE").unwrap_or_else(|| "device".to_owned());
    hold_store(true);
    let r = match crate::peers::accept(
        Path::new(&home),
        &device,
        lookup(settings, "APH_SAVESYNC_RELAYS").as_deref(),
        ticket.trim(),
    ) {
        Ok(()) => "paired".to_owned(),
        Err(e) => format!("error: {e}"),
    };
    hold_store(false);
    r
}

/// Pairing on this network, between [`nearby_start`] and [`nearby_stop`].
#[cfg(feature = "net")]
static NEARBY: Mutex<Option<crate::nearby::Nearby>> = Mutex::new(None);

/// Shows this device to the others on the network and starts looking for them. Needs
/// `APH_SAVESYNC_HOME`; the game's store stays closed until [`nearby_stop`].
///
/// # Errors
/// No sync home, `APH_SAVESYNC_RELAYS=off`, or the network can't be opened.
#[cfg(feature = "net")]
pub fn nearby_start(settings: &str) -> Result<(), String> {
    let home = lookup(settings, "APH_SAVESYNC_HOME").ok_or("no sync home")?;
    // A paired device is found by its id, through the lookup this turns off.
    if lookup(settings, "APH_SAVESYNC_RELAYS").as_deref() == Some("off") {
        return Err("Pairing here needs APH_SAVESYNC_RELAYS, which is off. Use a code.".into());
    }
    let device = lookup(settings, "APH_SAVESYNC_DEVICE")
        .filter(|d| !d.is_empty())
        .unwrap_or_else(crate::host_name);
    // An older one goes first: two endpoints must not share the key.
    nearby_stop();
    hold_store(true);
    match crate::nearby::Nearby::start(Path::new(&home), &device) {
        Ok(n) => {
            *locked(&NEARBY) = Some(n);
            Ok(())
        }
        Err(e) => {
            hold_store(false);
            Err(e.to_string())
        }
    }
}

/// A device id as the menu carries it.
#[cfg(feature = "net")]
fn hex(id: &[u8; 32]) -> String {
    use std::fmt::Write;
    id.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Where pairing on this network stands, then one line per device, with tabs between the fields
/// (`CNearby` in Perihelion's `saves_page.rs`). Empty when it isn't on.
#[cfg(feature = "net")]
#[must_use]
pub fn nearby_look() -> String {
    use crate::nearby::Step;
    use std::fmt::Write;
    let Some((devices, step)) = locked(&NEARBY).as_ref().map(crate::nearby::Nearby::look) else {
        return String::new();
    };
    let mut s = match step {
        Step::Looking => "looking".to_owned(),
        Step::Calling(name) => format!("calling\t{name}"),
        Step::Asking {
            name,
            words,
            agreed,
        } => format!("asking\t{name}\t{words}\t{}", u8::from(agreed)),
        Step::Paired(name) => format!("paired\t{name}"),
        Step::Failed(why) => format!("failed\t{}", why.replace(char::is_control, " ")),
    };
    for d in devices {
        let _ = write!(s, "\ndevice\t{}\t{}", hex(&d.id), d.name);
    }
    s
}

/// Asks the device `id` (as [`nearby_look`] wrote it) to pair.
#[cfg(feature = "net")]
pub fn nearby_pick(id: &str) {
    if let Some(n) = locked(&NEARBY).as_ref() {
        let want = n.look().0.into_iter().find(|d| hex(&d.id) == id);
        if let Some(d) = want {
            n.pick(d.id);
        }
    }
}

/// The player's answer: whether `words`, the ones they were shown, match.
#[cfg(feature = "net")]
pub fn nearby_answer(yes: bool, words: &str) {
    if let Some(n) = locked(&NEARBY).as_ref() {
        n.answer(yes, words);
    }
}

/// Stops being seen, ends a pairing that isn't done, and lets the game's store open again.
#[cfg(feature = "net")]
pub fn nearby_stop() {
    let n = locked(&NEARBY).take();
    if n.is_some() {
        drop(n);
        hold_store(false);
    }
}

/// Whether this device is paired with another, or keeps a cloud copy.
#[must_use]
pub fn paired(settings: &str) -> bool {
    #[cfg(feature = "net")]
    if let Some(home) = lookup(settings, "APH_SAVESYNC_HOME") {
        return crate::peers::on(Path::new(&home));
    }
    let _ = settings;
    false
}

/// The in-game menu's Saves page, on the settings [`watch_start`] was given: the functions
/// Perihelion's `rsx_sync_api` table holds ([`menu::c_api`]). Each may block; the page calls
/// them from its own threads.
#[cfg(feature = "net")]
pub mod menu {
    use super::{WATCH, locked, lookup, report};
    use std::time::{Duration, SystemTime};

    /// The settings of the running game, or none before [`super::watch_start`].
    fn settings() -> Option<String> {
        locked(&WATCH).as_ref().map(|w| w.settings.clone())
    }

    /// How long ago `t` was, in words.
    fn ago(t: SystemTime) -> String {
        match SystemTime::now()
            .duration_since(t)
            .unwrap_or_default()
            .as_secs()
        {
            s if s < 60 => "just now".to_owned(),
            s if s < 3600 => format!("{} min ago", s / 60),
            s => format!("{} h ago", s / 3600),
        }
    }

    /// Where sync stands: on or off, and the last sync.
    #[must_use]
    pub fn status() -> String {
        let now = locked(&WATCH)
            .as_ref()
            .map(|w| (w.settings.clone(), w.last));
        let Some((settings, last)) = now else {
            return "Save sync isn't set up for this game.".to_owned();
        };
        let mut s = if super::paired(&settings) {
            "Sync is on: this game's saves are the same on all your paired devices, also while you play.".to_owned()
        } else if lookup(&settings, "APH_SAVESYNC_DIR").is_some_and(|d| !d.is_empty()) {
            "Sync is on through a shared folder.".to_owned()
        } else {
            let how = if super::auto(&settings) {
                "Not paired yet: open this game on another device on the same network and they pair by themselves."
            } else {
                "Not paired yet: pair another device below and this game's saves sync with it."
            };
            how.to_owned()
        };
        if let Some(t) = last {
            s = format!("{s} Last sync {}.", ago(t));
        }
        s
    }

    /// Pushes the saves the game finished and pulls the other devices', leaving any save written
    /// in the last few seconds for later. What moved, one line each, or the error.
    #[must_use]
    #[allow(
        clippy::significant_drop_tightening,
        reason = "the watcher is held for the whole pass: one sync at a time"
    )]
    pub fn sync_now() -> String {
        let mut g = locked(&WATCH);
        let Some(w) = g.as_mut() else {
            return "Save sync isn't set up for this game.".to_owned();
        };
        if w.pairing {
            return "Pairing is still going on: sync once it's done.".to_owned();
        }
        w.open();
        if !w.on() {
            return "Save sync is off: pair a device first.".to_owned();
        }
        let Some(t) = w.store.as_ref() else {
            return "Another program is syncing the saves. Try again in a moment.".to_owned();
        };
        let mut lines = Vec::new();
        if let Some(watcher) = w.watcher.as_mut() {
            lines.push(report("push", watcher.poll(t.transport())));
        }
        lines.extend(w.bring_in(false));
        lines.retain(|l| !l.is_empty());
        lines.join("\n")
    }

    /// This device's one-time code, or the error.
    ///
    /// # Errors
    /// No sync home, or the offer couldn't be made.
    pub fn pair_start() -> Result<String, String> {
        let settings = settings().ok_or("Save sync isn't set up for this game.")?;
        let t = super::pair_start(&settings);
        t.strip_prefix("error: ")
            .map_or_else(|| Ok(t.clone()), |e| Err(e.to_owned()))
    }

    /// Pairs with the device showing `code`.
    ///
    /// # Errors
    /// The code is wrong or used, or the device wasn't reached.
    pub fn pair_with(code: &str) -> Result<(), String> {
        let settings = settings().ok_or("Save sync isn't set up for this game.")?;
        let r = super::pair_with(&settings, code);
        r.strip_prefix("error: ")
            .map_or(Ok(()), |e| Err(e.to_owned()))
    }

    /// `rsx_sync_api` (Perihelion `rsx_host_ui.h`): the Saves page's table for these.
    #[repr(C)]
    pub struct CApi {
        pub status: unsafe extern "C" fn(*mut c_char, c_int) -> c_int,
        pub sync_now: unsafe extern "C" fn(*mut c_char, c_int) -> c_int,
        pub pair_start: unsafe extern "C" fn(*mut c_char, c_int) -> c_int,
        pub pair_wait: unsafe extern "C" fn(c_int, *mut c_char, c_int) -> c_int,
        pub pair_cancel: unsafe extern "C" fn(),
        pub pair_with: unsafe extern "C" fn(*const c_char, *mut c_char, c_int) -> c_int,
    }

    use std::ffi::{CStr, c_char, c_int};

    /// Copies `s` into `out` (`n` bytes, NUL-terminated, cut at a character).
    ///
    /// # Safety
    /// `out` is NULL or points to `n` writable bytes.
    unsafe fn put(s: &str, out: *mut c_char, n: c_int) {
        let n = usize::try_from(n).unwrap_or(0);
        if out.is_null() || n == 0 {
            return;
        }
        let mut len = s.len().min(n - 1);
        while !s.is_char_boundary(len) {
            len -= 1;
        }
        // SAFETY: the caller's contract; len + 1 <= n.
        unsafe {
            std::ptr::copy_nonoverlapping(s.as_ptr(), out.cast::<u8>(), len);
            out.add(len).write(0);
        }
    }

    /// Runs `f`, never letting a panic cross the C boundary.
    fn guard<T>(f: impl FnOnce() -> T, fallback: T) -> T {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fallback)
    }

    unsafe extern "C" fn c_status(out: *mut c_char, n: c_int) -> c_int {
        let s = guard(status, String::new());
        // SAFETY: the table's contract (Perihelion calls with its buffer).
        unsafe { put(&s, out, n) };
        1
    }

    unsafe extern "C" fn c_sync_now(out: *mut c_char, n: c_int) -> c_int {
        let s = guard(sync_now, "Sync failed.".to_owned());
        // SAFETY: as above.
        unsafe { put(&s, out, n) };
        1
    }

    unsafe extern "C" fn c_pair_start(out: *mut c_char, n: c_int) -> c_int {
        let (ok, s) = match guard(pair_start, Err("Pairing failed.".to_owned())) {
            Ok(t) => (1, t),
            Err(e) => (0, e),
        };
        // SAFETY: as above.
        unsafe { put(&s, out, n) };
        ok
    }

    unsafe extern "C" fn c_pair_wait(ms: c_int, out: *mut c_char, n: c_int) -> c_int {
        let wait = Duration::from_millis(u64::try_from(ms).unwrap_or(0));
        let r = guard(
            || super::pair_poll(wait),
            "error: pairing failed".to_owned(),
        );
        match r.as_str() {
            "paired" => 1,
            "waiting" => 0,
            e => {
                // SAFETY: as above.
                unsafe { put(e.strip_prefix("error: ").unwrap_or(e), out, n) };
                -1
            }
        }
    }

    unsafe extern "C" fn c_pair_cancel() {
        guard(super::pair_cancel, ());
    }

    unsafe extern "C" fn c_pair_with(code: *const c_char, out: *mut c_char, n: c_int) -> c_int {
        if code.is_null() {
            return 0;
        }
        // SAFETY: Perihelion passes a NUL-terminated code.
        let code = unsafe { CStr::from_ptr(code) }
            .to_string_lossy()
            .into_owned();
        match guard(|| pair_with(&code), Err("Pairing failed.".to_owned())) {
            Ok(()) => 1,
            Err(e) => {
                // SAFETY: as above.
                unsafe { put(&e, out, n) };
                0
            }
        }
    }

    /// `rsx_nearby_api` (`CNearby` in Perihelion's `saves_page.rs`): pairing on the same network.
    #[repr(C)]
    pub struct CNearby {
        pub start: unsafe extern "C" fn(*mut c_char, c_int) -> c_int,
        pub look: unsafe extern "C" fn(*mut c_char, c_int) -> c_int,
        pub pick: unsafe extern "C" fn(*const c_char),
        pub answer: unsafe extern "C" fn(c_int, *const c_char),
        pub stop: unsafe extern "C" fn(),
    }

    unsafe extern "C" fn c_nearby_start(out: *mut c_char, n: c_int) -> c_int {
        let start = || {
            let settings = settings().ok_or("Save sync isn't set up for this game.")?;
            super::nearby_start(&settings)
        };
        match guard(start, Err("Pairing failed.".to_owned())) {
            Ok(()) => 1,
            Err(e) => {
                // SAFETY: the table's contract (Perihelion calls with its buffer).
                unsafe { put(&e, out, n) };
                0
            }
        }
    }

    unsafe extern "C" fn c_nearby_look(out: *mut c_char, n: c_int) -> c_int {
        let s = guard(super::nearby_look, String::new());
        // SAFETY: as above.
        unsafe { put(&s, out, n) };
        1
    }

    unsafe extern "C" fn c_nearby_pick(id: *const c_char) {
        if !id.is_null() {
            // SAFETY: Perihelion passes a NUL-terminated id.
            let id = unsafe { CStr::from_ptr(id) }.to_string_lossy();
            guard(|| super::nearby_pick(&id), ());
        }
    }

    unsafe extern "C" fn c_nearby_answer(yes: c_int, words: *const c_char) {
        if !words.is_null() {
            // SAFETY: Perihelion passes NUL-terminated words.
            let words = unsafe { CStr::from_ptr(words) }.to_string_lossy();
            guard(|| super::nearby_answer(yes != 0, &words), ());
        }
    }

    unsafe extern "C" fn c_nearby_stop() {
        guard(super::nearby_stop, ());
    }

    /// `rsx_devices_api` (`CDevices` in Perihelion's `saves_page.rs`): the paired devices.
    #[repr(C)]
    pub struct CDevices {
        pub read: unsafe extern "C" fn(*mut c_char, c_int) -> c_int,
        pub answer: unsafe extern "C" fn(*const c_char, c_int),
        pub remove: unsafe extern "C" fn(*const c_char, *mut c_char, c_int) -> c_int,
        pub set_auto: unsafe extern "C" fn(c_int, *mut c_char, c_int) -> c_int,
        pub notice: unsafe extern "C" fn(*mut c_char, c_int) -> c_int,
    }

    /// A line each, tabs between fields: `auto 0|1`, `ask ID NAME`, `device ID NAME`.
    #[must_use]
    pub fn devices() -> String {
        use std::fmt::Write;
        let Some(settings) = settings() else {
            return String::new();
        };
        let mut s = format!("auto\t{}\n", u8::from(super::auto(&settings)));
        if let Some((id, name)) = super::question() {
            let _ = writeln!(s, "ask\t{id}\t{name}");
        }
        for (id, name) in super::devices(&settings) {
            let _ = writeln!(s, "device\t{id}\t{name}");
        }
        s
    }

    /// Runs `f` on the settings: 1, or 0 with its error in `out`.
    ///
    /// # Safety
    /// As [`put`].
    unsafe fn change(f: impl FnOnce(&str) -> String, out: *mut c_char, n: c_int) -> c_int {
        let run =
            || settings().map_or_else(|| "error: save sync isn't set up".to_owned(), |s| f(&s));
        let said = guard(run, "error: that didn't work".to_owned());
        let Some(e) = said.strip_prefix("error: ") else {
            return 1;
        };
        // SAFETY: the caller's contract.
        unsafe { put(e, out, n) };
        0
    }

    unsafe extern "C" fn c_devices_read(out: *mut c_char, n: c_int) -> c_int {
        let s = guard(devices, String::new());
        // SAFETY: the table's contract (Perihelion calls with its buffer).
        unsafe { put(&s, out, n) };
        1
    }

    unsafe extern "C" fn c_devices_answer(id: *const c_char, yes: c_int) {
        if !id.is_null() {
            // SAFETY: Perihelion passes a NUL-terminated id.
            let id = unsafe { CStr::from_ptr(id) }.to_string_lossy();
            guard(|| super::answer(&id, yes != 0), ());
        }
    }

    unsafe extern "C" fn c_devices_remove(id: *const c_char, out: *mut c_char, n: c_int) -> c_int {
        if id.is_null() {
            return 0;
        }
        // SAFETY: as above.
        let id = unsafe { CStr::from_ptr(id) }.to_string_lossy();
        // SAFETY: the table's contract.
        unsafe { change(|s| super::remove_device(s, &id), out, n) }
    }

    unsafe extern "C" fn c_devices_set_auto(on: c_int, out: *mut c_char, n: c_int) -> c_int {
        // SAFETY: the table's contract.
        unsafe { change(|s| super::set_auto(s, on != 0), out, n) }
    }

    unsafe extern "C" fn c_devices_notice(out: *mut c_char, n: c_int) -> c_int {
        let Some(s) = guard(super::notice, None) else {
            return 0;
        };
        // SAFETY: the table's contract.
        unsafe { put(&s, out, n) };
        1
    }

    /// The table to register with Perihelion's `rsx_host_ui_set_devices`.
    #[must_use]
    pub const fn devices_api() -> &'static CDevices {
        static API: CDevices = CDevices {
            read: c_devices_read,
            answer: c_devices_answer,
            remove: c_devices_remove,
            set_auto: c_devices_set_auto,
            notice: c_devices_notice,
        };
        &API
    }

    /// The table to register with Perihelion's `rsx_host_ui_set_nearby`.
    #[must_use]
    pub const fn nearby_api() -> &'static CNearby {
        static API: CNearby = CNearby {
            start: c_nearby_start,
            look: c_nearby_look,
            pick: c_nearby_pick,
            answer: c_nearby_answer,
            stop: c_nearby_stop,
        };
        &API
    }

    /// The table to register with Perihelion's `rsx_host_ui_set_sync`.
    #[must_use]
    pub const fn c_api() -> &'static CApi {
        static API: CApi = CApi {
            status: c_status,
            sync_now: c_sync_now,
            pair_start: c_pair_start,
            pair_wait: c_pair_wait,
            pair_cancel: c_pair_cancel,
            pair_with: c_pair_with,
        };
        &API
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_text_picks_the_transport() {
        assert_eq!(
            lookup("A=1\nAPH_SAVESYNC_DIR = /x \n", "APH_SAVESYNC_DIR").as_deref(),
            Some("/x")
        );
        assert!(transport("APH_SAVESYNC_DIR=\n").is_none());
        assert_eq!(
            pull(Path::new("/nonexistent"), Path::new("/nonexistent"), ""),
            ""
        );
    }

    /// An app from before the filter leaves every game's slots in the store and in A Crack in
    /// Time's own folder.
    #[test]
    fn only_a_crack_in_times_saves_move() {
        let root = std::env::temp_dir().join(format!("savesync-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (saves, store) = (root.join("savedata"), root.join("store"));
        let slot = |dir: &Path, name: &str, text: &str| {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("PARAM.SFO"), text).unwrap();
        };
        let has = |dir: &Path, name: &str| dir.join(name).is_dir();
        slot(&store, "BCUS98124_SAVE_0", "from the store");
        slot(&store, "BCES00511_SAVE_0", "from the store");
        slot(&store, "BCUS98127_SAVE_1", "from the store");
        slot(&store, "NPUA80908_SAVE_1", "from the store");
        slot(&saves, "BCUS98124_SAVE_5", "ours");
        slot(&saves, "BCES00301_SAVE_1", "ours");
        slot(&saves, "BCUS98127_SAVE_1", "ours");
        let settings = format!("APH_SAVESYNC_DIR={}\n", store.display());

        for pulled in [
            pull(&saves, &root.join("backups"), &settings),
            apply(&saves, &root.join("backups"), &settings),
        ] {
            assert!(!pulled.contains("BCUS98127") && !pulled.contains("NPUA80908"));
        }
        assert!(has(&saves, "BCUS98124_SAVE_0") && has(&saves, "BCES00511_SAVE_0"));
        assert!(!has(&saves, "NPUA80908_SAVE_1"));
        let kept = std::fs::read(saves.join("BCUS98127_SAVE_1/PARAM.SFO")).unwrap();
        assert_eq!(kept, b"ours");
        assert!(!root.join("backups").exists());

        let pushed = push(&saves, &settings);
        assert!(pushed.contains("BCUS98124_SAVE_5"), "{pushed}");
        assert!(has(&store, "BCUS98124_SAVE_5"));
        assert!(!has(&store, "BCES00301_SAVE_1"));
        let kept = std::fs::read(store.join("BCUS98127_SAVE_1/PARAM.SFO")).unwrap();
        assert_eq!(kept, b"from the store");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The game runs here and another device turns up: they pair, this one's saves go over, and
    /// what the other saves comes in while the game runs.
    #[cfg(feature = "net")]
    #[test]
    fn a_running_game_pairs_and_syncs_both_ways() {
        let _alone = alone();
        let root = std::env::temp_dir().join(format!("savesync-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let slot = |dir: &Path, name: &str, text: &str| {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("PARAM.SFO"), text).unwrap();
            // One the game finds whole: half a save is never sent.
            let save = crate::acit::test_save(500, 10);
            std::fs::write(dir.join(name).join("GAME.SAV"), save).unwrap();
            dir.join(name)
        };
        let saves = root.join("savedata");
        slot(&saves, "BCUS98124_SAVE_1", "ours");
        let settings = format!(
            "APH_SAVESYNC_HOME={}\nAPH_SAVESYNC_DEVICE=Mac\nAPH_SAVESYNC_RELAYS=off\n",
            root.join("sync").display()
        );
        assert!(!watch_start(&saves, &settings), "nothing is paired yet");
        assert_eq!(watch_poll(), "");
        assert!(menu::status().contains("pair by themselves"));

        let home = root.join("phone");
        let open = crate::peers::PeerTransport::open_around;
        let phone = open(&home, "Phone", Some("off"), true, false, false).unwrap();
        let there = phone.around().unwrap();
        {
            let guard = locked(&WATCH);
            let here = guard.as_ref().unwrap().store.as_ref().unwrap();
            here.around().unwrap().hears(there);
            there.hears(here.around().unwrap());
            drop(guard);
        }
        let until = |what: &str, f: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(20);
            while !f() {
                assert!(Instant::now() < end, "never: {what}");
                let _ = watch_poll();
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        until("the phone has the save", &|| {
            phone
                .slots()
                .unwrap()
                .iter()
                .any(|s| s.name == "BCUS98124_SAVE_1")
        });
        assert!(
            notice()
                .unwrap()
                .starts_with("Your saves now sync with Phone.\n")
        );
        assert_eq!(devices(&settings)[0].1, "Phone");
        assert!(menu::devices().starts_with("auto\t1\ndevice\t"));

        let theirs = slot(&root.join("theirs"), "BCUS98124_SAVE_2", "from the phone");
        phone.store("BCUS98124_SAVE_2", &theirs).unwrap();
        until("the phone's save is here", &|| {
            saves.join("BCUS98124_SAVE_2").is_dir()
        });

        // Off, and the other device removed: nothing pairs it again.
        assert_eq!(set_auto(&settings, false), "");
        assert!(!auto(&settings));
        let id = devices(&settings)[0].0.clone();
        assert_eq!(remove_device(&settings, &id), "");
        assert!(!paired(&settings));
        assert_eq!(set_auto(&settings, true), "");
        assert!(auto(&settings));
        watch_stop();
        drop(phone);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A player who syncs through a folder keeps doing so.
    #[cfg(feature = "net")]
    #[test]
    fn a_shared_folder_is_not_left_for_pairing() {
        assert!(auto("APH_SAVESYNC_HOME=/h\n"));
        assert!(!auto("APH_SAVESYNC_HOME=/h\nAPH_SAVESYNC_DIR=/d\n"));
        assert!(!auto("APH_SAVESYNC_HOME=/h\nAPH_SAVESYNC_AUTO=0\n"));
        assert_eq!(fetch("APH_SAVESYNC_HOME=/h\nAPH_SAVESYNC_DIR=/d\n"), "off");
    }

    #[test]
    fn a_save_a_sync_replaced_can_be_put_back() {
        const SLOT: &str = "BCUS98124_SAVE_1";
        let root = std::env::temp_dir().join(format!("savesync-restore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (saves, old) = (root.join("savedata"), root.join("sync-backups"));
        let write = |dir: &Path, bolts: u32, secs: u64| {
            std::fs::create_dir_all(dir).unwrap();
            let sfo = "SUB_TITLE=Axiom City\nDETAIL=2:05 Time Played\n";
            std::fs::write(dir.join("PARAM.SFO"), sfo).unwrap();
            let save = crate::acit::test_save(bolts, 0);
            std::fs::write(dir.join("GAME.SAV"), save).unwrap();
            crate::set_slot_time(dir, SystemTime::UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
        };
        write(&saves.join(SLOT), 1, 100);
        write(&old.join("1700").join(SLOT), 2, 300);
        write(&old.join("1800").join(SLOT), 2, 200); // the same once more
        write(&old.join("in-game").join(format!("{SLOT}.other.2")), 3, 400);
        std::fs::create_dir_all(old.join("1900").join("BCUS98124_SAVE_2")).unwrap(); // empty
        let list = replaced(&old);
        let rows: Vec<Vec<&str>> = list.lines().map(|l| l.split('\t').collect()).collect();
        assert_eq!(rows.len(), 2, "{list}");
        assert_eq!(rows[0][1..], [SLOT, "Axiom City", "125", "400000", ""]);
        assert_eq!(rows[1][4], "300000");

        assert_eq!(
            restore(&saves, &old.join("2000"), Path::new(rows[0][0])),
            ""
        );
        let bolts = |d: &Path| std::fs::read(d.join("GAME.SAV")).unwrap()[crate::acit::BOLTS + 3];
        assert_eq!(bolts(&saves.join(SLOT)), 3);
        assert_eq!(
            bolts(&old.join("2000").join(SLOT)),
            1,
            "the one it replaced"
        );
        assert!(Path::new(rows[0][0]).is_dir(), "still in the list");
        assert!(restore(&saves, &old, &root).starts_with("error"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn backups_default_beside_the_sync_home() {
        let sd = Path::new("/p/hdd0/home/00000001/savedata");
        assert_eq!(
            backups("APH_SAVESYNC_HOME=/p/sync\n", sd),
            Path::new("/p/save-backups")
        );
        assert_eq!(
            backups("APH_SAVESYNC_BACKUPS=/b\nAPH_SAVESYNC_HOME=/p/sync\n", sd),
            Path::new("/b")
        );
    }
}
