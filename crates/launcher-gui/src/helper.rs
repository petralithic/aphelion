//! The save sync helper: this program with `--save-sync`, no window. It keeps the saves in step
//! with the player's other devices while no game runs ([`aphelion_savesync::standby`]). The
//! launcher starts it, and with "Sync in the background" on it stays when the window closes and
//! starts with the computer.
//!
//! The two talk through small files in `data`: the helper writes where sync stands, what to tell
//! the player and the device it has to ask about; the window writes the player's choices into the
//! sync home, which the helper follows.

use crate::save_sync::{GameSync, append, due, sync_text};
use crate::settings_file::SettingsFile;
use crate::store::Store;
use crate::util::{Progress, read_text, stamp_now, write_text_atomic};
use crate::{autostart, playing, sys};
use aphelion_savesync::host;
use aphelion_savesync::standby::{Standby, TICK};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

/// In launcher.ini: the helper stays when the window closes, and starts with the computer.
pub const BACKGROUND: &str = "sync_in_background";

/// How often the other games' saves are synced.
const OTHERS: Duration = Duration::from_mins(10);

fn helper_lock(first: &Store) -> PathBuf {
    first.data().join("save-sync-helper.lock")
}

fn window_lock(first: &Store) -> PathBuf {
    first.data().join("save-sync-window.lock")
}

fn state_file(first: &Store) -> PathBuf {
    first.data().join("save-sync.state")
}

fn news_file(first: &Store) -> PathBuf {
    first.data().join("save-sync.news")
}

fn ask_file(first: &Store) -> PathBuf {
    first.data().join("save-sync.ask")
}

fn now_file(first: &Store) -> PathBuf {
    first.data().join("save-sync.now")
}

pub fn in_background(ini: &SettingsFile) -> bool {
    ini.get_or(BACKGROUND, "1") != "0"
}

/// The program to start for the helper: in its original place, not where Gatekeeper runs it.
fn program() -> PathBuf {
    let exe = sys::exe_path();
    let app = sys::app_bundle_path();
    match exe.file_name() {
        Some(name) if app != exe => app.join("Contents").join("MacOS").join(name),
        _ => exe,
    }
}

/// Whether the helper stays when the window closes. Only with another device or a cloud copy:
/// before that there is nothing to do without the window. Both are read from the disk each time.
fn stays(ini: &SettingsFile, text: &str) -> bool {
    in_background(ini) && host::paired(text)
}

// ---- the window's side ------------------------------------------------------------------------

/// The window is open: the helper stays until it closes, at least.
static WINDOW: OnceLock<File> = OnceLock::new();

/// Starts the helper unless it runs, and has it start with the computer or not. Now and then,
/// from the window. Nothing before the game is added, or with sync set up another way.
pub fn ensure(first: &Store) {
    let alone = ["APH_SAVESYNC_ALONE", "APH_LAUNCHER_SCRIPT"]
        .iter()
        .any(|k| std::env::var_os(k).is_some());
    if cfg!(test) || sys::headless() || alone || !first.exists() {
        return;
    }
    let text = sync_text(first);
    if text.contains("APH_SAVESYNC_DIR=") {
        return;
    }
    if WINDOW.get().is_none()
        && let Ok(Some(f)) = playing::take(&window_lock(first))
    {
        let _ = WINDOW.set(f);
    }
    let exe = program();
    let root = first.launcher_dir();
    let stay = stays(&first.ini, &text);
    if let Err(e) = autostart::set(stay, &exe, &root) {
        append(
            &log(first),
            &format!("{}  can't start with the computer: {e}\r\n", stamp_now()),
        );
    }
    if playing::running(&helper_lock(first)) {
        return;
    }
    let mut c = Command::new(exe);
    c.arg("--save-sync")
        .arg("--root")
        .arg(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::sys_hidden(&mut c);
    if let Ok(mut child) = c.spawn() {
        // It usually outlives the window; when it doesn't, nothing of it is left behind.
        std::thread::spawn(move || child.wait());
    }
}

/// Asks the other devices now.
pub fn ask_now(first: &Store) {
    let _ = fs::write(now_file(first), "");
}

/// Where sync stands, in a line for Home. None while nothing is paired.
pub fn standing(first: &Store) -> Option<&'static str> {
    if !host::paired(&sync_text(first)) {
        return None;
    }
    let said = read_text(&state_file(first), 256);
    if said == "missed 0" {
        return Some("Your cloud copy can't be reached, so your latest save may not be in it.");
    }
    Some(match said.split([' ', ':']).next().unwrap_or_default() {
        "ok" => "You have the latest saves from your other devices.",
        "cloud" => {
            "You have the latest saves from your cloud copy. Another device can't be reached."
        }
        "missed" => "Another device can't be reached, so its latest save may not be here.",
        "error" => "Save sync has a problem. Saves has more.",
        _ => "Looking for newer saves...",
    })
}

/// The problem, when there is one.
pub fn problem(first: &Store) -> Option<String> {
    let said = read_text(&state_file(first), 1024);
    said.strip_prefix("error: ").map(|e| e.trim().to_owned())
}

/// What the helper has for the player, once.
pub fn news(first: &Store) -> Option<String> {
    let f = news_file(first);
    let text = read_text(&f, 1 << 12);
    let _ = fs::remove_file(f);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The device the player is asked about, id and name.
pub fn question(first: &Store) -> Option<(String, String)> {
    let said = read_text(&ask_file(first), 1024);
    let (id, name) = said.trim().split_once('\t')?;
    Some((id.to_owned(), name.to_owned()))
}

pub fn answer(first: &Store, id: &str, yes: bool) {
    let said = host::answer_device(&sync_text(first), id, yes);
    if !said.is_empty() {
        append(&log(first), &format!("{}  {said}\r\n", stamp_now()));
    }
    let _ = fs::remove_file(ask_file(first));
}

// ---- the helper's side ------------------------------------------------------------------------

fn log(first: &Store) -> PathBuf {
    first.logs().join("save-sync.txt")
}

/// The program's file, to notice that an update replaced it.
fn stamp(exe: &Path) -> Option<(u64, SystemTime)> {
    let m = fs::metadata(exe).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// The settings the helper syncs with. New devices pair by themselves only while the window is
/// open: nobody would see it otherwise, and the network may be a stranger's.
fn helper_text(first: &Store, window: bool) -> String {
    let text = sync_text(first);
    if window {
        return text;
    }
    text.lines()
        .filter(|l| !l.starts_with("APH_SAVESYNC_AUTO="))
        .chain(["APH_SAVESYNC_AUTO=0"])
        .collect::<Vec<_>>()
        .join("\n")
}

/// Writes `text` when it isn't there already; no text, no file.
fn say(f: &Path, text: &str, was: &mut String) {
    if text == was {
        return;
    }
    text.clone_into(was);
    if text.is_empty() {
        let _ = fs::remove_file(f);
    } else {
        write_text_atomic(f, text);
    }
}

/// Runs until the window has closed and it isn't to stay ([`stays`]), the launcher is updated or its folder
/// goes. Another helper for the same folder ends at once.
pub fn run(games: &[Store]) {
    let first = &games[0];
    let Ok(Some(_held)) = playing::take(&helper_lock(first)) else {
        return;
    };
    let exe = sys::exe_path();
    let me = stamp(&exe);
    let mut ini = SettingsFile::new(first.ini.path.clone());
    let mut others = Instant::now();
    let (mut state, mut asks) = (String::from("\0"), String::from("\0"));
    // A launcher that starts the helper has its window a moment later.
    let grace = Instant::now() + Duration::from_secs(5);
    loop {
        let settings = first.reloaded();
        let open = playing::running(&window_lock(first));
        let text = helper_text(&settings, open);
        let home = settings.sync_home();
        let mut standby = Standby::new(&first.saves(), &text, &home);
        let mut n = 0u32;
        loop {
            std::thread::sleep(TICK);
            n = n.wrapping_add(1);
            if n.is_multiple_of(8) {
                ini.load();
                let open = playing::running(&window_lock(first));
                let stay = open || stays(&ini, &text);
                if stamp(&exe) != me || !first.exists() || (!stay && Instant::now() > grace) {
                    drop(standby);
                    say(&ask_file(first), "", &mut asks);
                    return;
                }
                if helper_text(&first.reloaded(), open) != text {
                    break;
                }
            }
            if fs::remove_file(now_file(first)).is_ok() {
                standby.ask_now();
            }
            let lines = standby.tick(playing::running(&first.playing_lock()));
            for l in lines.lines() {
                append(&log(first), &format!("{}  {l}\r\n", stamp_now()));
            }
            say(&state_file(first), standby.state(), &mut state);
            while let Some(t) = host::notice() {
                // The question has a file of its own.
                if t.starts_with("Your saves now sync") {
                    let (what, _) = t.split_once('\n').unwrap_or((&t, ""));
                    append(&news_file(first), &format!("{what}\n"));
                    standby.ask_now();
                }
            }
            let ask =
                host::question().map_or_else(String::new, |(id, name)| format!("{id}\t{name}"));
            say(&ask_file(first), &ask, &mut asks);
            if n.is_multiple_of(20) && games.len() > 1 {
                sync_others(games, &mut standby, &mut others);
            }
        }
    }
}

/// The games that don't sync themselves: what was played goes out soon, the rest now and then.
fn sync_others(games: &[Store], standby: &mut Standby, next: &mut Instant) {
    let all = Instant::now() >= *next;
    if all {
        *next = Instant::now() + OTHERS;
    }
    if games.iter().any(|s| playing::running(&s.playing_lock())) {
        return;
    }
    for s in games.iter().filter(|s| s.exists() && (all || due(s))) {
        if let Some(sync) = GameSync::of(s, &games[0]) {
            standby.let_go();
            sync.run(all, Duration::from_secs(30), &Progress::default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::ALL;

    fn device(name: &str) -> (PathBuf, Vec<Store>) {
        let t = std::env::temp_dir().join(format!("aph-helper-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        fs::create_dir_all(t.join("data")).unwrap();
        let set = "APH_SAVESYNC_RELAYS=off\nAPH_SAVESYNC_AUTO=0\nAPH_SAVESYNC_DEVICE=PC\n";
        fs::write(t.join("data/settings.txt"), set).unwrap();
        let games = ALL
            .into_iter()
            .map(|p| Store::new(t.join(p.folder), p))
            .collect();
        (t, games)
    }

    #[test]
    fn with_the_window_closed_it_pairs_with_nobody_new() {
        let (t, games) = device("closed");
        let first = &games[0];
        fs::write(
            first.data().join("settings.txt"),
            "APH_SAVESYNC_DEVICE=PC\n",
        )
        .unwrap();
        let first = first.reloaded();
        assert!(host::auto(&helper_text(&first, true)));
        assert!(!host::auto(&helper_text(&first, false)));
        fs::remove_dir_all(&t).unwrap();
    }

    /// What the helper says comes out as the window's words, and only once something is paired.
    #[test]
    fn home_says_where_sync_stands() {
        let (t, games) = device("says");
        let first = &games[0];
        fs::write(state_file(first), "ok").unwrap();
        assert_eq!(standing(first), None, "nothing is paired");
        let copy = t.join(aphelion_savesync::cloud::NAME);
        let text = sync_text(first);
        assert_eq!(host::set_cloud(&text, copy.to_str().unwrap()), "");
        for (said, shown) in [
            ("ok", "You have the latest saves from your other"),
            ("cloud 1", "You have the latest saves from your cloud"),
            ("missed 0", "Your cloud copy can't be reached"),
            ("missed 2", "Another device can't be reached"),
            ("", "Looking for newer saves"),
        ] {
            fs::write(state_file(first), said).unwrap();
            assert!(standing(first).unwrap().starts_with(shown), "{said}");
            assert_eq!(problem(first), None);
        }
        fs::write(state_file(first), "error: the disk is full").unwrap();
        assert_eq!(problem(first).as_deref(), Some("the disk is full"));
        fs::write(news_file(first), "Your saves now sync with Phone.\n").unwrap();
        assert_eq!(
            news(first).as_deref(),
            Some("Your saves now sync with Phone.")
        );
        assert_eq!(news(first), None, "once");
        fs::write(ask_file(first), "ab12\tPhone").unwrap();
        assert_eq!(question(first), Some(("ab12".into(), "Phone".into())));
        answer(first, "ab12", false);
        assert_eq!(question(first), None);
        fs::remove_dir_all(&t).unwrap();
    }

    /// With "Sync in the background" on, as it is from the start.
    #[test]
    fn it_stays_without_the_window_only_when_paired() {
        let _one = playing::ONE_GAME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (t, games) = device("stays");
        let first = games[0].clone();
        assert!(in_background(&first.ini));
        let text = sync_text(&first);
        let ended = |helper: &std::thread::JoinHandle<()>, secs| {
            let end = Instant::now() + Duration::from_secs(secs);
            while !helper.is_finished() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(50));
            }
            helper.is_finished()
        };
        let start = |games: &[Store]| {
            let games = games.to_vec();
            std::thread::spawn(move || run(&games))
        };
        let window = playing::take(&window_lock(&first)).unwrap().unwrap();
        let helper = start(&games);
        assert!(!ended(&helper, 7), "the window is open");
        drop(window);
        assert!(ended(&helper, 20), "nothing is paired");
        helper.join().unwrap();

        // Paired while the window is open: it stays, until that ends too.
        let window = playing::take(&window_lock(&first)).unwrap().unwrap();
        let helper = start(&games);
        let copy = t.join(aphelion_savesync::cloud::NAME);
        assert_eq!(host::set_cloud(&text, copy.to_str().unwrap()), "");
        drop(window);
        assert!(!ended(&helper, 8), "it is paired");
        assert_eq!(host::set_cloud(&text, ""), "");
        assert!(ended(&helper, 20), "it no longer is");
        helper.join().unwrap();
        fs::remove_dir_all(&t).unwrap();
    }

    /// It keeps the saves in step with the cloud copy while the window is open, and ends with it
    /// when it isn't to stay.
    #[test]
    fn it_syncs_while_the_window_is_open_and_ends_after() {
        let _one = playing::ONE_GAME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (t, games) = device("runs");
        let first = games[0].clone();
        let copy = t.join(aphelion_savesync::cloud::NAME);
        assert_eq!(
            host::set_cloud(&sync_text(&first), copy.to_str().unwrap()),
            ""
        );
        let mut ini = first.ini.clone();
        ini.put(BACKGROUND, "0");
        assert!(ini.save());
        let window = playing::take(&window_lock(&first)).unwrap().unwrap();
        let helper = std::thread::spawn(move || run(&games));
        let until = |what: &str, f: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(20);
            while !f() {
                assert!(Instant::now() < end, "never: {what}");
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        until("it answers", &|| read_text(&state_file(&first), 64) == "ok");
        assert!(playing::running(&helper_lock(&first)));
        std::thread::sleep(Duration::from_secs(5));
        assert!(!helper.is_finished(), "the window is open");
        drop(window);
        until("it ends", &|| helper.is_finished());
        helper.join().unwrap();
        fs::remove_dir_all(&t).unwrap();
    }
}
