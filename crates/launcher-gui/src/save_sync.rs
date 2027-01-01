//! Save sync for the games that don't sync by themselves (docs/launcher-games.md, "Save sync"):
//! their saves come in before Play and go out after the game. They share the one pairing, made in
//! A Crack in Time, whose sync home is `data/sync`. A Crack in Time syncs itself while it runs, and
//! only one program may have that home open, so this never runs beside a game.

use crate::store::Store;
use crate::util::{Progress, read_text, stamp_now};
use aphelion_savesync::one_game::{Done, Memory, OneGame, What};
use aphelion_savesync::{configured, host};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// There since the game was last started, until its saves have been sent: the launcher usually
/// closes while the game runs.
fn due_file(s: &Store) -> PathBuf {
    s.data().join("save-sync.due")
}

/// What the player has yet to be told.
fn tell_file(s: &Store) -> PathBuf {
    s.data().join("save-sync.tell")
}

/// The game is about to start: its saves are to be sent once it has ended.
pub fn game_starts(s: &Store) {
    if !s.prof.syncs_itself() {
        let _ = fs::write(due_file(s), "");
    }
}

/// A save was deleted or put back in the launcher: the other devices hear of it soon.
pub fn saves_changed(s: &Store, first: &Store) {
    if s.prof.syncs_itself() {
        crate::helper::ensure(first);
        crate::helper::ask_now(first);
    } else {
        game_starts(s);
    }
}

/// The game was played and its saves haven't been sent yet.
pub fn due(s: &Store) -> bool {
    !s.prof.syncs_itself() && due_file(s).exists()
}

/// What to tell the player about this game's saves, once.
pub fn news(s: &Store) -> Option<String> {
    let f = tell_file(s);
    let text = read_text(&f, 1 << 16);
    let _ = fs::remove_file(f);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// One game's saves and the store they sync with.
pub struct GameSync {
    saves: PathBuf,
    backups: PathBuf,
    ids: &'static [&'static str],
    due: PathBuf,
    tell: PathBuf,
    log: PathBuf,
    /// Held while the sync home is open: another launcher waits its turn.
    lock: PathBuf,
    settings: BTreeMap<&'static str, String>,
}

/// The settings [`configured`] asks for, as A Crack in Time gets them: from its settings.txt, else
/// the environment. The home is the launcher's own unless settings.txt names another.
fn settings(first: &Store) -> BTreeMap<&'static str, String> {
    let mut set = BTreeMap::new();
    for key in [
        "APH_SAVESYNC_AUTO",
        "APH_SAVESYNC_HOME",
        "APH_SAVESYNC_DEVICE",
        "APH_SAVESYNC_RELAYS",
        "APH_SAVESYNC_DIR",
    ] {
        let own = Some(first.settings.get(key)).filter(|v| !v.trim().is_empty());
        let value = own.or_else(|| match key {
            "APH_SAVESYNC_HOME" => Some(first.data().join("sync").to_string_lossy().into_owned()),
            // Without a name the crate asks a console program, whose window would show.
            "APH_SAVESYNC_DEVICE" if cfg!(windows) => std::env::var(key)
                .or_else(|_| std::env::var("COMPUTERNAME"))
                .ok(),
            _ => std::env::var(key).ok(),
        });
        if let Some(v) = value.filter(|v| !v.trim().is_empty()) {
            set.insert(key, v);
        }
    }
    set
}

/// The same as the lines [`host`] takes, with A Crack in Time's saves.
pub fn sync_text(first: &Store) -> String {
    let mut set = settings(first);
    let backups = first.data().join("save-backups");
    set.insert(
        "APH_SAVESYNC_SAVEDATA",
        first.saves().to_string_lossy().into_owned(),
    );
    set.insert(
        "APH_SAVESYNC_BACKUPS",
        backups.to_string_lossy().into_owned(),
    );
    let lines: Vec<String> = set.iter().map(|(k, v)| format!("{k}={v}")).collect();
    lines.join("\n")
}

impl Store {
    /// The sync home, for the first game's store.
    pub fn sync_home(&self) -> PathBuf {
        PathBuf::from(&settings(self)["APH_SAVESYNC_HOME"])
    }
}

impl GameSync {
    /// `None`: the game syncs itself, or no sync is set up. `first` is A Crack in Time's store.
    pub fn of(s: &Store, first: &Store) -> Option<Self> {
        if s.prof.syncs_itself() {
            return None;
        }
        let settings = settings(first);
        let home = format!("APH_SAVESYNC_HOME={}", settings["APH_SAVESYNC_HOME"]);
        if !settings.contains_key("APH_SAVESYNC_DIR") && !host::paired(&home) {
            return None;
        }
        Some(Self {
            saves: s.saves(),
            backups: s.data().join("save-backups"),
            ids: s.prof.save_ids,
            due: due_file(s),
            tell: tell_file(s),
            log: s.logs().join("save-sync.txt"),
            lock: first.data().join("save-sync.lock"),
            settings,
        })
    }

    /// Sends what is due and, with `pull`, brings in what the other devices saved. After `wait`, or
    /// when `p` is cancelled, it stops asking the network: what is on this device is still dealt
    /// with, and the rest goes with the next sync. The home is closed when this returns.
    /// False when something failed; the log has it, and the saves are as they were.
    pub fn run(&self, pull: bool, wait: Duration, p: &Progress) -> bool {
        host::hurry(false);
        let end = Instant::now() + wait;
        let r = std::thread::scope(|scope| {
            let job = scope.spawn(|| self.sync(pull));
            while !job.is_finished() {
                if p.cancel.load(Ordering::Relaxed) || Instant::now() >= end {
                    host::hurry(true);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            job.join()
        });
        match r {
            Ok(Ok(())) => true,
            Ok(Err(e)) => {
                self.log(&format!("failed: {e}"));
                false
            }
            Err(_) => {
                self.log("failed: the sync stopped unexpectedly");
                false
            }
        }
    }

    fn sync(&self, pull: bool) -> io::Result<()> {
        let Some(_held) = crate::playing::take(&self.lock)? else {
            return Err(io::Error::other("another launcher is syncing"));
        };
        let setting = |key: &str| self.settings.get(key).cloned();
        let t = configured(&setting)
            .ok_or_else(|| io::Error::other("the sync folder can't be opened"))?;
        let mut memory = Memory::configured(&setting, &self.backups);
        let game = OneGame {
            dir: &self.saves,
            backups: &self.backups,
            ids: self.ids,
        };
        // What was played goes first, before anything comes in.
        if self.due.exists() {
            self.report(&game.push(t.as_ref(), &mut memory)?);
            fs::remove_file(&self.due)?;
        }
        if pull {
            self.report(&game.pull(t.as_ref(), &mut memory)?);
        }
        Ok(())
    }

    fn report(&self, done: &[Done]) {
        for d in done {
            let Some(line) = d.line() else { continue };
            self.log(&line);
            if d.what == What::BothChanged {
                append(&self.tell, &format!("{line}.\n\n"));
            }
        }
    }

    fn log(&self, line: &str) {
        append(&self.log, &format!("{}  {line}\r\n", stamp_now()));
    }
}

pub fn append(f: &Path, text: &str) {
    if let Some(dir) = f.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(f) {
        let _ = f.write_all(text.as_bytes());
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::profile::{ACIT, ALL, NEXUS, QFB, TOD};

    pub const TOD_SLOT: &str = "BCUS98127_SAVE_1";
    const NEXUS_SLOT: &str = "NPUA80908_SAVE_1";
    const QFB_SLOT: &str = "BCES00301_SAVE_1";
    const ACIT_SLOT: &str = "BCUS98124_SAVE_1";

    /// A launcher folder with every game, syncing through the shared folder `store`.
    pub fn device(root: &Path, store: &Path) -> Vec<Store> {
        fs::create_dir_all(root.join("data")).unwrap();
        fs::create_dir_all(store).unwrap();
        let set = format!("APH_SAVESYNC_DIR={}\n", store.display());
        fs::write(root.join("data/settings.txt"), set).unwrap();
        ALL.into_iter()
            .map(|p| {
                let s = Store::new(root.join(p.folder), p);
                fs::create_dir_all(s.data()).unwrap();
                s
            })
            .collect()
    }

    /// A made-up save.
    pub fn save(savedata: &Path, slot: &str, game: &str) {
        let dir = savedata.join(slot);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("GAME.SAV"), game).unwrap();
        fs::write(dir.join("PARAM.SFO"), "DETAIL=\n").unwrap();
    }

    pub fn has(savedata: &Path, slot: &str) -> String {
        fs::read_to_string(savedata.join(slot).join("GAME.SAV")).unwrap_or_default()
    }

    pub fn scratch(name: &str) -> PathBuf {
        let t = std::env::temp_dir().join(format!("aph-sync-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        t
    }

    fn sync(d: &[Store], game: usize, pull: bool) {
        let g = GameSync::of(&d[game], &d[0]).expect("set up");
        assert!(g.run(pull, Duration::from_secs(60), &Progress::default()));
    }

    /// The game is played, saves, and ends.
    fn play(s: &Store, slot: &str, game: &str) {
        game_starts(s);
        save(&s.saves(), slot, game);
    }

    #[test]
    fn each_game_syncs_its_own_saves_into_its_own_folder() {
        let t = scratch("own");
        let store = t.join("store");
        let (a, b) = (device(&t.join("a"), &store), device(&t.join("b"), &store));
        assert_eq!(
            [a[0].prof, a[1].prof, a[2].prof, a[3].prof],
            [&ACIT, &NEXUS, &TOD, &QFB]
        );
        // An older app has put A Crack in Time's there; a stray one lies in the wrong folder.
        save(&store, ACIT_SLOT, "acit");
        save(&a[2].saves(), ACIT_SLOT, "stray");
        let games = [(1, NEXUS_SLOT), (2, TOD_SLOT), (3, QFB_SLOT)];
        for (n, slot) in games {
            play(&a[n], slot, slot);
            sync(&a, n, false);
            assert!(!due(&a[n]));
        }
        assert_eq!(has(&store, ACIT_SLOT), "acit");
        for (n, slot) in games {
            sync(&b, n, true);
            let there: Vec<_> = fs::read_dir(b[n].saves())
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .filter(|f| !f.starts_with('.'))
                .collect();
            assert_eq!(there, [slot]);
            assert_eq!(has(&b[n].saves(), slot), slot);
            assert_eq!(news(&b[n]), None);
        }
        assert!(!b[0].saves().exists() && !a[0].saves().exists());
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn what_a_closed_launcher_left_is_sent_before_anything_comes_in() {
        let t = scratch("left");
        let store = t.join("store");
        let (a, b) = (device(&t.join("a"), &store), device(&t.join("b"), &store));
        play(&a[2], TOD_SLOT, "1");
        sync(&a, 2, false);
        sync(&b, 2, true);
        // Played on b, with the launcher closed; the next Play sends it, and a gets it.
        play(&b[2], TOD_SLOT, "2");
        assert!(due(&b[2]));
        sync(&b, 2, true);
        assert!(!due(&b[2]));
        assert_eq!(has(&b[2].saves(), TOD_SLOT), "2");
        sync(&a, 2, true);
        assert_eq!(has(&a[2].saves(), TOD_SLOT), "2");
        // The replaced one is in this game's backups.
        assert_eq!(has(&a[2].data().join("save-backups"), TOD_SLOT), "1");
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn a_save_changed_on_both_stays_and_the_player_hears_it_once() {
        let t = scratch("both");
        let store = t.join("store");
        let (a, b) = (device(&t.join("a"), &store), device(&t.join("b"), &store));
        play(&a[2], TOD_SLOT, "a");
        play(&b[2], TOD_SLOT, "b");
        sync(&a, 2, true);
        sync(&b, 2, true);
        assert_eq!(has(&b[2].saves(), TOD_SLOT), "b");
        assert_eq!(has(&store, TOD_SLOT), "a");
        let other = b[2].data().join("save-backups");
        assert_eq!(has(&other, &format!("{TOD_SLOT}.other")), "a");
        let said = news(&b[2]).unwrap();
        assert!(said.contains(TOD_SLOT) && said.contains("Both are kept"));
        sync(&b, 2, true);
        assert_eq!(news(&b[2]), None);
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn a_sync_that_fails_is_tried_again_and_leaves_the_saves() {
        let t = scratch("fails");
        let store = t.join("store");
        let a = device(&t.join("a"), &store);
        play(&a[2], TOD_SLOT, "1");
        fs::remove_dir_all(&store).unwrap();
        fs::write(&store, "not a folder").unwrap();
        let g = GameSync::of(&a[2], &a[0]).unwrap();
        assert!(!g.run(true, Duration::from_secs(60), &Progress::default()));
        assert!(due(&a[2]));
        assert_eq!(has(&a[2].saves(), TOD_SLOT), "1");
        assert!(read_text(&a[2].logs().join("save-sync.txt"), 1 << 12).contains("failed"));
        fs::remove_dir_all(&t).unwrap();
    }

    /// One pairing, made in A Crack in Time, for every game; the other device is off.
    #[test]
    fn a_paired_device_that_is_off_does_not_hold_play_up() {
        let t = scratch("paired");
        let a = device(&t.join("a"), &t.join("unused"));
        let set = "APH_SAVESYNC_RELAYS=off\nAPH_SAVESYNC_DEVICE=a\n";
        fs::write(a[0].data().join("settings.txt"), set).unwrap();
        let first = Store::new(t.join("a"), &ACIT);
        assert!(GameSync::of(&a[2], &first).is_none(), "not paired yet");
        let home = |d: &str| format!("{set}APH_SAVESYNC_HOME={}\n", t.join(d).display());
        let code = host::pair_start(&home("a/data/sync"));
        assert!(code.starts_with("meld1"), "{code}");
        assert_eq!(host::pair_with(&home("b"), &code), "paired");
        assert_eq!(host::pair_wait(60), "paired");

        play(&a[2], TOD_SLOT, "1");
        let g = GameSync::of(&a[2], &first).expect("paired");
        let from = Instant::now();
        assert!(g.run(true, Duration::from_millis(500), &Progress::default()));
        assert!(
            from.elapsed() < Duration::from_secs(5),
            "{:?}",
            from.elapsed()
        );
        // It waits in the shared home for the other device.
        assert!(!due(&a[2]));
        assert_eq!(has(&a[0].data().join("sync/mirror"), TOD_SLOT), "1");
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn only_with_a_store_and_never_for_a_game_that_syncs_itself() {
        let t = scratch("off");
        let a = device(&t.join("a"), &t.join("store"));
        assert!(GameSync::of(&a[0], &a[0]).is_none());
        game_starts(&a[0]);
        assert!(!due(&a[0]));
        fs::write(a[0].data().join("settings.txt"), "").unwrap();
        let first = Store::new(t.join("a"), &ACIT);
        assert!(GameSync::of(&a[2], &first).is_none());
        fs::remove_dir_all(&t).unwrap();
    }
}
