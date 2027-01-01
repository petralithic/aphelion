//! Keeping the saves in step while no game runs: what the desktop launcher's helper does
//! (`aphelion-launcher --save-sync`), a quarter of a second at a time.
//!
//! One program has the sync home at a time. The helper has it for as long as nobody else wants
//! it, and lets go at once when a game or a launcher does.

use crate::{host, peers};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// How often [`Standby::tick`] should be called.
pub const TICK: Duration = Duration::from_millis(250);
/// How often the saves are looked at, as in a running game.
const LOOK: Duration = Duration::from_secs(2);
/// How often every device is asked, and how soon again when one wasn't reached. Between that a
/// device that saves tells the others itself.
const ASK: Duration = Duration::from_mins(10);
const ASK_AGAIN: Duration = Duration::from_mins(2);
/// Whoever wanted the sync home has it for this long before it is taken back.
const AWAY: Duration = Duration::from_secs(20);

/// The helper's state between two ticks.
pub struct Standby {
    savedata: PathBuf,
    settings: String,
    home: PathBuf,
    open: bool,
    /// Not before this time: somebody else's turn.
    from: Instant,
    look: Instant,
    ask: Instant,
    choices: Vec<Option<SystemTime>>,
    state: String,
    end: Arc<AtomicBool>,
}

impl Standby {
    /// `settings` as for [`host::watch_start`], with the sync home in it.
    #[must_use]
    pub fn new(savedata: &Path, settings: &str, home: &Path) -> Self {
        let now = Instant::now();
        let end = Arc::new(AtomicBool::new(false));
        // A tick may be waiting for a device: whoever wants the sync home ends that wait.
        let (dir, over) = (home.to_path_buf(), end.clone());
        let _ = std::thread::Builder::new()
            .name("savesync-wanted".to_owned())
            .spawn(move || {
                // Relaxed: nothing else is read after it.
                while !over.load(Ordering::Relaxed) {
                    if peers::wanted(&dir) {
                        host::hurry(true);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
        Self {
            savedata: savedata.to_path_buf(),
            settings: settings.to_owned(),
            home: home.to_path_buf(),
            open: false,
            from: now,
            look: now,
            ask: now,
            choices: Vec::new(),
            state: String::new(),
            end,
        }
    }

    /// The last answer of the devices, as [`host::fetch`] words it; empty before the first.
    #[must_use]
    pub fn state(&self) -> &str {
        &self.state
    }

    /// Asks the devices at the next tick.
    pub fn ask_now(&mut self) {
        self.ask = Instant::now();
    }

    /// Lets go of the sync home.
    pub fn let_go(&mut self) {
        if self.open {
            host::watch_stop();
            self.open = false;
        }
    }

    fn answered(&mut self, state: String) {
        let reached = state == "ok" || state == "off";
        self.ask = Instant::now() + if reached { ASK } else { ASK_AGAIN };
        self.state = state;
    }

    /// One step: the saves sent and brought in, one line each. `playing`: a game runs, and syncs
    /// these saves itself.
    pub fn tick(&mut self, playing: bool) -> String {
        let now = Instant::now();
        if playing || (self.open && peers::wanted(&self.home)) {
            self.let_go();
            self.from = now + AWAY;
            self.ask = now;
            return String::new();
        }
        if self.open && self.choices != choices(&self.home) {
            // Paired by hand, removed or answered elsewhere: open it as it is now.
            self.let_go();
            self.ask = now;
        }
        if !self.open {
            if now < self.from || peers::in_use(&self.home) {
                return String::new();
            }
            host::hurry(false);
            self.choices = choices(&self.home);
            let _ = host::watch_start(&self.savedata, &self.settings);
            self.open = true;
        }
        if now >= self.ask {
            let (state, lines) = host::watch_refresh();
            self.answered(state);
            return lines;
        }
        if now < self.look {
            return String::new();
        }
        self.look = now + LOOK;
        let lines = host::watch_poll();
        if let Some(state) = host::watch_answer() {
            self.answered(state);
        }
        lines
    }
}

impl Drop for Standby {
    fn drop(&mut self) {
        self.end.store(true, Ordering::Relaxed);
        self.let_go();
    }
}

/// When the player's choices in the sync home were last changed.
fn choices(home: &Path) -> Vec<Option<SystemTime>> {
    ["mine", "refused", "auto-off", "cloud"]
        .iter()
        .map(|f| {
            std::fs::metadata(home.join(f))
                .and_then(|m| m.modified())
                .ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Transport, cloud, peers::PeerTransport};
    use std::fs;

    fn save(dir: &Path, name: &str) {
        fs::create_dir_all(dir.join(name)).unwrap();
        fs::write(dir.join(name).join("PARAM.SFO"), name).unwrap();
        let game = crate::acit::test_save(500, 10);
        fs::write(dir.join(name).join("GAME.SAV"), game).unwrap();
    }

    fn until(s: &mut Standby, what: &str, f: impl Fn(&Standby) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !f(s) {
            assert!(Instant::now() < end, "never: {what}");
            s.tick(false);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The computer is on its own, with a cloud copy: saves go both ways through it, and a game
    /// or a launcher gets the sync home at once.
    #[test]
    fn saves_go_through_the_cloud_copy_and_the_home_is_let_go() {
        let _alone = host::alone();
        let root = std::env::temp_dir().join(format!("savesync-standby-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (saves, home) = (root.join("savedata"), root.join("sync"));
        let drive = root.join("drive");
        fs::create_dir_all(&drive).unwrap();
        let file = drive.join(cloud::NAME);
        save(&saves, "BCUS98124_SAVE_1");
        let settings = format!(
            "APH_SAVESYNC_HOME={}\nAPH_SAVESYNC_DEVICE=PC\nAPH_SAVESYNC_RELAYS=off\n",
            home.display()
        );
        assert_eq!(host::set_cloud(&settings, file.to_str().unwrap()), "");
        assert_eq!(host::cloud(&settings), file.display().to_string());

        let mut pc = Standby::new(&saves, &settings, &home);
        until(&mut pc, "the save is in the copy", |_| file.exists());
        until(&mut pc, "an answer", |pc| pc.state() == "ok");

        // The phone was never on at the same time.
        let there = root.join("phone");
        cloud::set(&there, Some(&file)).unwrap();
        let phone = PeerTransport::open(&there, "Phone", Some("off")).unwrap();
        assert_eq!(phone.slots().unwrap()[0].name, "BCUS98124_SAVE_1");
        save(&root.join("theirs"), "BCUS98124_SAVE_2");
        phone
            .store("BCUS98124_SAVE_2", &root.join("theirs/BCUS98124_SAVE_2"))
            .unwrap();
        pc.ask_now();
        until(&mut pc, "the phone's save is here", |_| {
            saves.join("BCUS98124_SAVE_2").is_dir()
        });

        // A save that couldn't be sent is said at once, not when the devices are next asked.
        fs::rename(&drive, root.join("away")).unwrap();
        save(&saves, "BCUS98124_SAVE_3");
        until(&mut pc, "the miss is said", |pc| pc.state() == "missed 0");
        fs::rename(root.join("away"), &drive).unwrap();
        pc.ask_now();
        until(&mut pc, "it is sent after all", |pc| pc.state() == "ok");

        // Somebody wants it: they have it within a tick or two, and it isn't taken back.
        assert!(peers::in_use(&home));
        let dir = home.clone();
        let other = std::thread::spawn(move || PeerTransport::open(&dir, "game", Some("off")));
        let start = Instant::now();
        while !other.is_finished() {
            pc.tick(false);
            std::thread::sleep(Duration::from_millis(20));
        }
        let game = other.join().unwrap().unwrap();
        assert!(start.elapsed() < Duration::from_secs(3));
        pc.tick(false);
        drop(game);
        pc.tick(false);
        assert!(!peers::in_use(&home), "not at once");

        // While a game runs it stays away.
        pc.from = Instant::now();
        pc.tick(true);
        assert!(!peers::in_use(&home));
        pc.from = Instant::now();
        until(&mut pc, "it is back after", |_| peers::in_use(&home));
        drop(pc);
        assert!(!peers::in_use(&home));
        host::hurry(false);
        let _ = fs::remove_dir_all(&root);
    }
}
