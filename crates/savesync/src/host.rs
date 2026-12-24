//! Sync for a launcher in another language, and for the game process.
//!
//! Settings come in as `KEY=value` text, results go out as one line per slot that changed. The Android launcher reaches these through JNI
//! (`crates/game-files`, `savesync_jni.rs`); they are plain Rust so they are tested here.
//!
//! While a game runs, its process owns sync: [`watch_start`] remembers its savedata and
//! settings, [`watch_poll`] pushes the saves the game finishes, and the in-game menu's Saves page
//! ([`menu`]) syncs and pairs through the same store, so one process never has two nodes open on
//! one sync home.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use crate::{Step, Transport, Watcher, configured, describe};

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
        report("pull", crate::pull(savedata, backups, t.as_ref()))
    })
}

/// The network half of a [`pull`].
///
/// Asks the paired devices for their saves and keeps them in the sync home. No save slot is touched, so it can run while the launcher waits for Play;
/// [`apply`] then brings them in.
///
/// Returns `off` (nothing paired; a shared folder needs no fetch), `ok`, `missed N` (N paired
/// devices weren't reached) or `error: ...`.
#[must_use]
pub fn fetch(settings: &str) -> String {
    #[cfg(feature = "net")]
    if paired(settings) {
        let get = |k: &str| lookup(settings, k).filter(|v| !v.is_empty());
        let device = get("APH_SAVESYNC_DEVICE").unwrap_or_else(crate::host_name);
        let home = get("APH_SAVESYNC_HOME").unwrap_or_default();
        return match crate::peers::PeerTransport::open(
            Path::new(&home),
            &device,
            get("APH_SAVESYNC_RELAYS").as_deref(),
        )
        .and_then(|t| t.refresh())
        {
            Ok(0) => "ok".to_owned(),
            Ok(n) => format!("missed {n}"),
            Err(e) => format!("error: {e}"),
        };
    }
    let _ = settings;
    "off".to_owned()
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
        return report("pull", crate::pull(savedata, backups, &t));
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
    transport(settings).map_or_else(String::new, |t| {
        report("push", crate::push(savedata, t.as_ref()))
    })
}

/// What the game process syncs.
struct Watch {
    savedata: PathBuf,
    backups: PathBuf,
    settings: String,
    watcher: Option<Watcher>,
    /// The store, opened when sync is on; closed while a pairing has the sync home's key.
    store: Option<Box<dyn Transport>>,
    pairing: bool,
    last: Option<SystemTime>,
}

impl Watch {
    /// The store, opened if sync has come on since (a device paired from the menu).
    fn open(&mut self) -> Option<&dyn Transport> {
        if self.pairing {
            return None;
        }
        if self.store.is_none() {
            self.store = transport(&self.settings);
        }
        self.store.as_deref()
    }
}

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
        watcher: Watcher::new(savedata, QUIET).ok(),
        store: None,
        pairing: false,
        last: None,
    };
    let on = w.open().is_some();
    *locked(&WATCH) = Some(w);
    on
}

/// One pass of the watcher: the slots it sent. Empty when nothing was saved, sync is off, or
/// it isn't started.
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
        w.watcher = Watcher::new(&w.savedata, QUIET).ok();
    }
    if w.open().is_none() {
        return String::new();
    }
    let (Some(t), Some(watcher)) = (w.store.as_deref(), w.watcher.as_mut()) else {
        return String::new();
    };
    let steps = watcher.poll(t);
    if steps.as_ref().is_ok_and(|s| !s.is_empty()) {
        w.last = Some(SystemTime::now());
    }
    report("autosave push", steps)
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

/// Whether this device is paired with another.
#[must_use]
pub fn paired(settings: &str) -> bool {
    #[cfg(feature = "net")]
    if let Some(home) = lookup(settings, "APH_SAVESYNC_HOME") {
        return crate::peers::paired(Path::new(&home));
    }
    let _ = settings;
    false
}

/// The in-game menu's Saves page, on the settings [`watch_start`] was given: the functions
/// Perihelion's `rsx_sync_api` table holds ([`menu::c_api`]). Each may block; the page calls
/// them from its own threads.
#[cfg(feature = "net")]
pub mod menu {
    use super::{QUIET, WATCH, locked, lookup, report};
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
            "Sync is on: saves go to your paired devices as the game saves them, and come in when it starts and on Sync now.".to_owned()
        } else if lookup(&settings, "APH_SAVESYNC_DIR").is_some_and(|d| !d.is_empty()) {
            "Sync is on through a shared folder.".to_owned()
        } else {
            "Not paired yet: pair another device below and this game's saves sync with it."
                .to_owned()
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
        if w.open().is_none() {
            return "Save sync is off: pair a device first.".to_owned();
        }
        let Some(t) = w.store.as_deref() else {
            return String::new();
        };
        let mut lines = Vec::new();
        if let Some(watcher) = w.watcher.as_mut() {
            lines.push(report("push", watcher.poll(t)));
        }
        match crate::pull_quiet(&w.savedata, &w.backups, t, QUIET) {
            Ok((steps, held)) => {
                if let Some(watcher) = w.watcher.as_mut() {
                    watcher.mark_pulled(&steps);
                }
                lines.push(report("pull", Ok(steps)));
                for name in held {
                    lines.push(format!(
                        "{name}: the game is saving it, so it syncs after this save."
                    ));
                }
            }
            Err(e) => lines.push(format!("pull failed: {e}")),
        }
        w.last = Some(SystemTime::now());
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
