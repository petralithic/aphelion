//! The game list: the first screen when more than one game is offered. With one there is no
//! list, and Home is the first screen.

use super::setup_ui::home;
use super::{Act, App, Place, Screen, button, pill, text};
use crate::build_step;
use crate::gfx::{Font, col};
use crate::setup::{Setup, State, Step};
use crate::store::Store;
use crate::sys::pick_anything;
use aphelion_games::Readiness;
use std::rc::Rc;

/// What the launcher opens with.
pub fn first_screen(a: &mut App) {
    a.go(if a.games.len() > 1 {
        games_screen
    } else {
        home
    });
}

/// The way from a game's page to the list.
pub fn back(a: &App) -> Option<Act> {
    (a.games.len() > 1).then(|| Rc::new(|a: &mut App| a.go(games_screen)) as Act)
}

/// One line on how far a game is.
fn status(s: &Store) -> String {
    let set = Setup::read(s);
    let game = matches!(set.state(Step::Game), Some(State::Done(_)));
    let line = if set.ready() {
        "Ready to play".to_string()
    } else if s.pending_import().is_some() {
        "Part way in".into()
    } else if let Some(State::Wrong(_)) = set.state(Step::Game) {
        "Something is wrong with its files".into()
    } else if !game {
        "Not added".into()
    } else if !build_step::makes(s.prof) {
        "Can't be built yet".into()
    } else if set.next() == Some(Step::Build) {
        "Ready to build".into()
    } else {
        let (done, of) = set.count();
        format!("{done} of {of} steps done")
    };
    if s.prof.game.readiness == Readiness::Ready {
        line
    } else {
        format!("{line}. Early version")
    }
}

pub fn games_screen(a: &mut App) {
    let playing = a.playing_game();
    let update = a.up.ready && playing.is_none();
    let rows: Vec<_> = a
        .games
        .iter()
        .enumerate()
        .map(|(n, s)| {
            let line = if playing == Some(n) {
                "Playing".into()
            } else {
                status(s)
            };
            button(s.prof.name, line, move |a: &mut App| {
                a.show_game(n);
                a.go(home);
            })
        })
        .collect();
    a.scr = Screen {
        title: "Your games".into(),
        games: true,
        ..Default::default()
    };
    let scr = &mut a.scr;
    scr.items.extend(rows);
    scr.push(
        text(
            "Drop your files or folders anywhere here. Aphelion works out which game they are for.",
            Font::BODY,
            col::MIST,
        )
        .gap(16.0),
    );
    scr.push(pill("Add files", |a| {
        let p = pick_anything("Choose your files and folders");
        if !p.is_empty() {
            super::setup_ui::add_files(a, p);
        }
    }));
    if update {
        scr.push(pill("See the update", super::screens::open_updates));
    }
    scr.push(button("Quit", "", |a| a.win.push(super::WinReq::Quit)).at(Place::Nav));
}
