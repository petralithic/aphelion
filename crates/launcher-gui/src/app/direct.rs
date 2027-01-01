//! A game started with `--play ID`, from a shortcut or Steam: what Play does, with the window out
//! of sight unless there is something to say or ask. This launcher stays until the game has ended
//! and its saves are sent, so Steam sees it as running and a crash is explained.

use super::{App, OvType, WinReq, get_ui, home, sync_ui};
use std::fs::File;
use std::time::{Duration, Instant};

/// A sync that takes longer than this is shown, with its way to skip it.
const PATIENCE: Duration = Duration::from_secs(1);
/// The saves have this long to go out once the game has ended. The next launcher sends the rest.
const SENDING: Duration = Duration::from_secs(15);
/// Started again this soon, it was a second click.
const CLICKS: Duration = Duration::from_secs(10);

pub struct Direct {
    /// The window is out of sight.
    hidden: bool,
    began: Instant,
    /// The game ran, and ended then.
    ended: Option<Instant>,
    /// Held until the game has ended or the window shows, so a second click starts no second game.
    one: Option<File>,
}

/// Starts game `id`. False when another launcher has just done that.
pub fn start(a: &mut App, id: &str) -> bool {
    let Some(n) = a.games.iter().position(|s| s.prof.game.id == id) else {
        super::first_screen(a);
        a.message(
            "This game isn't here",
            "The shortcut is for a game this version of Aphelion doesn't play.",
        );
        return true;
    };
    a.show_game(n);
    a.go(home);
    if !get_ui::steps(a).ready() {
        // Home says what is missing, and its button goes on from there.
        return true;
    }
    let lock = a.s().data().join("starting.lock");
    let one = match crate::playing::take(&lock) {
        Ok(None) => {
            let taken = std::fs::metadata(&lock).and_then(|m| m.modified());
            let ago = taken.ok().and_then(|t| t.elapsed().ok());
            if !a.playing() || ago.is_some_and(|t| t < CLICKS) {
                return false;
            }
            None
        }
        Ok(one) => one,
        Err(_) => None,
    };
    if let Some(f) = &one {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
    a.direct = Some(Direct {
        hidden: true,
        began: Instant::now(),
        ended: None,
        one,
    });
    a.start_game(false);
    true
}

pub fn hidden(a: &App) -> bool {
    a.direct.as_ref().is_some_and(|d| d.hidden)
}

/// The game has the screen now. False when it wasn't started this way.
pub fn game_started(a: &mut App) -> bool {
    let Some(d) = &mut a.direct else { return false };
    d.ended = None;
    if !std::mem::replace(&mut d.hidden, true) {
        a.win.push(WinReq::Hide);
    }
    true
}

/// False when it wasn't started this way.
pub fn game_ended(a: &mut App) -> bool {
    let Some(d) = &mut a.direct else { return false };
    d.ended = Some(Instant::now());
    d.one = None;
    true
}

/// Now and then: shows the window when there is something on it, and leaves when all is done.
pub fn tick(a: &mut App) {
    let busy = a.task.is_some() || a.game.is_some();
    let sent = sync_ui::idle(a);
    let Some(d) = a.direct.as_mut().filter(|d| d.hidden) else {
        return;
    };
    let show = match a.ov.ty {
        // Neither a game nor anything on the way to one: never stay unseen.
        OvType::None => a.trouble.is_some() || (!busy && d.ended.is_none()),
        OvType::Progress => d.began.elapsed() > PATIENCE,
        _ => true,
    };
    if show {
        d.hidden = false;
        d.one = None;
        a.win.push(WinReq::Restore);
        a.changed = true;
    } else if !busy && d.ended.is_some_and(|t| sent || t.elapsed() > SENDING) {
        a.win.push(WinReq::Quit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Trouble;
    use crate::gfx::Gfx;
    use crate::save_sync::tests::{device, scratch};

    fn app(name: &str) -> (App, std::path::PathBuf) {
        let t = scratch(name);
        let games = device(&t.join("a"), &t.join("store"));
        (App::new(Gfx::new(1280.0, 720.0, 1.0), games, 0), t)
    }

    fn unseen(a: &mut App, ended: bool) {
        a.win.clear();
        a.direct = Some(Direct {
            hidden: true,
            began: Instant::now(),
            ended: ended.then(Instant::now),
            one: None,
        });
    }

    #[test]
    fn a_game_that_cannot_start_is_shown_with_the_reason() {
        let (mut a, t) = app("direct-not");
        assert!(start(&mut a, "nexus"));
        assert!(a.is_home() && a.s().prof.game.id == "nexus" && !hidden(&a));
        assert!(start(&mut a, "another"));
        assert!(a.ov.ty == OvType::Message && !hidden(&a));
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn the_window_shows_only_what_needs_the_player() {
        let (mut a, t) = app("direct-window");
        a.go(home);
        // Over, with nothing to send: it leaves without having been seen.
        unseen(&mut a, true);
        tick(&mut a);
        assert!(a.win == [WinReq::Quit] && hidden(&a));
        // The sync helper's news waits for a window the player opens.
        let news = a.r().data().join("save-sync.news");
        std::fs::write(&news, "Your saves now sync with Phone.").unwrap();
        sync_ui::tick(&mut a);
        assert!(a.ov.ty == OvType::None && news.exists());
        // A crash, and a question, are shown, and stay until the player closes the window.
        unseen(&mut a, true);
        a.trouble = Some(Trouble::new("It ended", String::new()));
        tick(&mut a);
        tick(&mut a);
        assert!(a.win == [WinReq::Restore] && !hidden(&a));
        a.trouble = None;
        unseen(&mut a, false);
        a.confirm("Two devices", "", "Play", |_| {});
        tick(&mut a);
        assert!(a.win == [WinReq::Restore] && !hidden(&a));
        // Answered with Play: out of sight again.
        a.win.clear();
        a.ov = super::super::Overlay::default();
        assert!(game_started(&mut a) && a.win == [WinReq::Hide] && hidden(&a));
        // Nothing going on at all is never out of sight.
        unseen(&mut a, false);
        tick(&mut a);
        assert_eq!(a.win, [WinReq::Restore]);
        // Neither is a wait that takes long, a short one is.
        a.ov.ty = OvType::Progress;
        unseen(&mut a, false);
        tick(&mut a);
        assert_eq!(a.win, []);
        a.direct.as_mut().unwrap().began -= PATIENCE * 2;
        tick(&mut a);
        assert_eq!(a.win, [WinReq::Restore]);
        std::fs::remove_dir_all(&t).unwrap();
    }
}
