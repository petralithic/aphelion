//! When save sync runs ([`crate::save_sync`]): before Play, and beside the window once a game has
//! ended or when a closed launcher left something to send. Never beside a game or another job.

use super::{App, OvType};
use crate::helper;
use crate::save_sync::{self, GameSync};
use crate::util::Progress;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

/// Play waits this long for the other devices.
const PLAY_WAIT: Duration = Duration::from_secs(4);
/// Beside the window nobody waits.
const QUIET_WAIT: Duration = Duration::from_secs(60);
/// How often to look for something to send, and how long after a failure.
const LOOK: Duration = Duration::from_secs(5);
const AGAIN: Duration = Duration::from_mins(5);
/// A closing window waits no longer than this for a sync to end.
const CLOSING: Duration = Duration::from_secs(5);

/// A sync beside the window.
pub struct Job {
    p: Arc<Progress>,
    rx: Receiver<bool>,
}

impl Job {
    /// Ends its network waits, and returns once it has let go of the saves and the sync home.
    pub fn finish(self) {
        self.p.cancel.store(true, Ordering::Relaxed);
        let _ = self.rx.recv();
    }
}

pub struct Sync {
    pub job: Option<Job>,
    next: Instant,
    /// The window closes once the job has ended, or at this time.
    closing: Option<Instant>,
    /// When the helper is next looked after ([`helper::ensure`]).
    helper: Instant,
    /// The device the player was asked about in a dialog.
    asked: String,
    /// What Home says about sync.
    standing: Option<&'static str>,
}

impl Default for Sync {
    fn default() -> Self {
        Self {
            job: None,
            next: Instant::now(),
            closing: None,
            helper: Instant::now(),
            asked: String::new(),
            standing: None,
        }
    }
}

/// The window wants to close: true when a sync has to end first.
pub fn hold_close(a: &mut App) -> bool {
    let Some(job) = &a.sync.job else { return false };
    job.p.cancel.store(true, Ordering::Relaxed);
    let until = *a
        .sync
        .closing
        .get_or_insert_with(|| Instant::now() + CLOSING);
    Instant::now() < until
}

/// The helper, and what it has to say. Not from a window out of sight: the helper pairs with new
/// devices only while the player would see it, and its news would come up after the game.
fn look_after(a: &mut App) {
    if a.closing || super::direct::hidden(a) || Instant::now() < a.sync.helper {
        return;
    }
    a.sync.helper = Instant::now() + Duration::from_secs(2);
    helper::ensure(a.r());
    let standing = helper::standing(a.r());
    if standing != a.sync.standing {
        a.sync.standing = standing;
        if a.ov.ty == OvType::None {
            a.refresh();
        }
        a.changed = true;
    }
    if a.ov.ty != OvType::None || a.task.is_some() || a.game.is_some() {
        return;
    }
    if let Some(text) = helper::news(a.r()) {
        let text = format!(
            "{text}\n\nYou can carry on on either device. If one isn't yours, remove it in Saves, Save sync."
        );
        a.refresh();
        a.message("Save sync", text);
        a.changed = true;
    } else if let Some((id, name)) = helper::question(a.r()).filter(|q| q.0 != a.sync.asked) {
        a.sync.asked.clone_from(&id);
        a.refresh();
        a.confirm(
            format!("Is {name} yours?"),
            super::sync_page::ASKS,
            "Yes, it's mine",
            move |a| super::sync_page::answer(a, &id, true),
        );
        a.ov.no = "Not now".into();
        a.changed = true;
    }
}

/// Now and then. True when the window may close now.
pub fn tick(a: &mut App) -> bool {
    look_after(a);
    if let Some(job) = &a.sync.job {
        match job.rx.try_recv() {
            Err(TryRecvError::Empty) => {
                return a.sync.closing.is_some_and(|t| Instant::now() >= t);
            }
            ok => {
                a.sync.job = None;
                a.sync.next = Instant::now() + if ok == Ok(true) { LOOK } else { AGAIN };
                tell(a);
                return a.sync.closing.is_some();
            }
        }
    }
    if a.task.is_some() || a.game.is_some() || a.closing || Instant::now() < a.sync.next {
        return false;
    }
    a.sync.next = Instant::now() + LOOK;
    tell(a);
    let Some(game) = a.games.iter().find(|s| save_sync::due(s)) else {
        return false;
    };
    if a.playing() {
        return false;
    }
    if let Some(sync) = GameSync::of(game, a.r()) {
        let p = Arc::new(Progress::default());
        let (tx, rx) = channel();
        let pw = p.clone();
        std::thread::spawn(move || {
            let _ = tx.send(sync.run(false, QUIET_WAIT, &pw));
        });
        a.sync.job = Some(Job { p, rx });
    } else {
        a.sync.next = Instant::now() + AGAIN;
    }
    false
}

/// Nothing is being sent, and nothing will be soon.
pub fn idle(a: &App) -> bool {
    a.sync.job.is_none()
        && (a.sync.next > Instant::now() + LOOK || !a.games.iter().any(save_sync::due))
}

/// The game ended: its saves go out now.
pub fn game_ended(a: &mut App) {
    a.sync.next = Instant::now();
}

/// What a sync beside the window found, when no other dialog is open.
fn tell(a: &mut App) {
    if a.ov.ty != OvType::None {
        return;
    }
    let said = a
        .games
        .iter()
        .find_map(|s| save_sync::news(s).map(|t| (s.prof.name, t)));
    if let Some((name, text)) = said {
        a.message(title(name), text);
        a.changed = true;
    }
}

fn title(game: &str) -> String {
    format!("{game}: a save changed on two devices")
}

/// Runs `play` once the saves are in and nobody has the sync home open: at once when there is
/// nothing to sync. A failure or an absent device never keeps the game from starting.
pub fn before_play(a: &mut App, benchmark: bool, play: impl Fn(&mut App) + 'static) {
    // A game that already runs has these saves open, and a benchmark plays from a copy.
    let sync = if benchmark || a.playing() {
        None
    } else {
        GameSync::of(a.s(), a.r())
    };
    if a.sync.job.is_none() && sync.is_none() {
        play(a);
        return;
    }
    // The job ends a sync beside the window first, as every job does (`run_task_on`).
    a.run_task(
        "Checking your other devices for newer saves",
        move |_, p| {
            if let Some(sync) = sync {
                sync.run(true, PLAY_WAIT, p);
            }
        },
        move |a, ()| {
            if a.closing {
                return;
            }
            let Some(text) = save_sync::news(a.s()) else {
                play(a);
                return;
            };
            a.confirm(title(a.s().prof.name), text, "Play", play);
            a.ov.focus = 0;
        },
    );
    a.ov.no = "Skip".into();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::Gfx;
    use crate::save_sync::tests::{TOD_SLOT, device, has, save, scratch};
    use std::cell::Cell;
    use std::fs;
    use std::path::Path;
    use std::rc::Rc;

    const TOD: usize = 2;

    fn app(root: &Path, store: &Path) -> App {
        App::new(Gfx::new(1280.0, 720.0, 1.0), device(root, store), TOD)
    }

    fn until(a: &mut App, done: impl Fn(&App) -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !done(a) {
            assert!(Instant::now() < end, "never came");
            a.tick();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Presses Play: how often the game has started.
    fn press(a: &mut App, benchmark: bool) -> Rc<Cell<u32>> {
        let started = Rc::new(Cell::new(0));
        let n = started.clone();
        before_play(a, benchmark, move |_| n.set(n.get() + 1));
        started
    }

    #[test]
    fn saves_come_in_before_play_and_what_was_left_goes_out_beside_the_window() {
        let t = scratch("ui");
        let store = t.join("store");
        let mut a = app(&t.join("a"), &store);
        save(&store, TOD_SLOT, "1");
        let started = press(&mut a, false);
        assert_eq!(started.get(), 0, "not before the saves are in");
        until(&mut a, |a| a.task.is_none());
        assert_eq!(started.get(), 1);
        assert_eq!(has(&a.s().saves(), TOD_SLOT), "1");

        // The game was played with the launcher closed.
        save_sync::game_starts(a.s());
        save(&a.s().saves(), TOD_SLOT, "2");
        let mut a = App::new(Gfx::new(1280.0, 720.0, 1.0), a.games, 0);
        until(&mut a, |a| !save_sync::due(&a.games[TOD]));
        until(&mut a, |a| a.sync.job.is_none());
        assert_eq!(has(&store, TOD_SLOT), "2");
        assert!(a.ov.ty == OvType::None && a.task.is_none());

        // A Crack in Time, and a benchmark, start at once.
        assert_eq!(press(&mut a, false).get(), 1);
        a.cur = TOD;
        assert_eq!(press(&mut a, true).get(), 1);
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn a_save_changed_on_two_devices_is_said_before_the_game_starts() {
        let t = scratch("ui-both");
        let store = t.join("store");
        let mut a = app(&t.join("a"), &store);
        save(&store, TOD_SLOT, "theirs");
        save(&a.s().saves(), TOD_SLOT, "ours");
        let started = press(&mut a, false);
        until(&mut a, |a| a.task.is_none());
        assert!(a.ov.ty == OvType::Confirm && a.ov.text.contains("Both are kept"));
        assert_eq!(started.get(), 0);
        a.overlay_key(super::super::Key::Enter);
        assert_eq!(started.get(), 1);
        assert_eq!(has(&a.s().saves(), TOD_SLOT), "ours");
        fs::remove_dir_all(&t).unwrap();
    }

    /// Another job, Play included, first waits for a sync beside the window; so does closing.
    #[test]
    fn a_sync_beside_the_window_ends_before_anything_else() {
        let t = scratch("ui-ends");
        let mut a = app(&t.join("a"), &t.join("store"));
        a.cur = 0;
        let job = |a: &mut App| {
            let p = Arc::new(Progress::default());
            let (tx, rx) = channel();
            let pw = p.clone();
            std::thread::spawn(move || {
                while !pw.cancel.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::thread::sleep(Duration::from_millis(100));
                let _ = tx.send(true);
            });
            a.sync.job = Some(Job { p, rx });
        };
        job(&mut a);
        let started = press(&mut a, false);
        assert_eq!(started.get(), 0);
        assert!(a.sync.job.is_none() && a.task.is_some());
        until(&mut a, |a| a.task.is_none());
        assert_eq!(started.get(), 1);

        job(&mut a);
        assert!(!a.close_requested());
        until(&mut a, |a| a.win.contains(&super::super::WinReq::Quit));
        assert!(a.close_requested());
        fs::remove_dir_all(&t).unwrap();
    }
}
