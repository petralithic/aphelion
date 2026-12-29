//! One Settings menu in the game: its own Options screen, in the pause menu and on the main menu,
//! with the game's options and ours together on its pages.
//!
//! The menu movies get a script (`games/acit/game/menu_options.as`, put in by
//! [`crate::menu_prepare`]) that puts our pages in the game's table of categories in place of its
//! two pages of options, shown by its own lists, bars and arrows. The rows' text goes in as movie variables with each frame's keycaps
//! ([`publish`], from [`crate::menu_keycaps`]), and a press comes back as the movie's command
//! `AphSet` ([`command`]). What the rows are is the runtime's ([`game_menu`]).

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use perihelion_runtime::host_ui::game_menu::{self, Did, Line, Tab};
use perihelion_runtime::host_ui::menu::{Kind, Press, Row};
use perihelion_runtime::host_ui::words;
use perihelion_runtime::libs::input::pad;

/// The longest value a variable takes, as [`publish`]'s caller has room for.
pub const LONGEST: usize = 700;

/// What a menu movie has been given.
#[derive(Default)]
struct Movie {
    sent: HashMap<String, String>,
    generation: u32,
    /// The rows it was last given ([`Pages::read`]).
    has: u64,
    /// Its last frame: one after a while without is another movie at the same address.
    seen: Option<Instant>,
}

/// The pages as they were last read, and the movies up now, by guest address: the game draws
/// two at a time.
#[derive(Default)]
struct Pages {
    tabs: Vec<(Tab, Vec<Line>)>,
    /// Grows with each reading.
    read: u64,
    when: Option<Instant>,
    changed: u64,
    movies: HashMap<u32, Movie>,
}

static PAGES: Mutex<Option<Pages>> = Mutex::new(None);

/// Rows change by themselves too (a graphics preset, a key that stops being waited for).
const AGAIN: Duration = Duration::from_millis(150);
/// A menu movie without a frame for this long is gone.
const GONE: Duration = Duration::from_millis(400);

/// What a controller's buttons are called, from their settings names.
fn button_names(value: &str) -> String {
    const NAMES: [&str; 21] = [
        "a",
        "b",
        "x",
        "y",
        "back",
        "guide",
        "start",
        "leftstick",
        "rightstick",
        "leftshoulder",
        "rightshoulder",
        "dpup",
        "dpdown",
        "dpleft",
        "dpright",
        "misc1",
        "paddle1",
        "paddle2",
        "paddle3",
        "paddle4",
        "touchpad",
    ];
    let family = pad::family();
    let one = |n: &str| {
        let i = NAMES.iter().position(|k| *k == n).or(match n {
            "lefttrigger" => Some(21),
            "righttrigger" => Some(22),
            _ => None,
        });
        i.and_then(|i| crate::pad_names::input_name(family, i32::try_from(i).ok()?))
            .map_or_else(|| n.to_owned(), str::to_owned)
    };
    let names: Vec<_> = value.split(',').map(one).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    words::joined(&names, "{} or {}").to_uppercase()
}

/// A row as the script reads it: kind, label, value, whether it can change, help, and for one of
/// the game's own options what the game calls it and its number now.
fn text(row: &Row, own: Option<&(&'static str, String)>) -> String {
    // The separator is the script's.
    let clean = |s: &str| s.replace('|', "/");
    let (kind, value) = match row.kind {
        Kind::Bar(part) => ("b", format!("{part:.4}")),
        Kind::Choice => ("c", row.value.to_uppercase()),
        Kind::Keys => ("k", row.value.to_uppercase()),
        Kind::Buttons => ("k", button_names(&row.value)),
        Kind::Head | Kind::Open | Kind::Do | Kind::Note => ("d", row.value.to_uppercase()),
    };
    let mut out = format!(
        "{kind}|{}|{}|{}|{}",
        clean(&row.label.to_uppercase()),
        clean(&value),
        u8::from(row.live),
        clean(&row.help)
    );
    let tail = own.map_or_else(String::new, |(key, v)| format!("|{key}|{v}"));
    let mut n = out.len().min(LONGEST - tail.len());
    while !out.is_char_boundary(n) {
        n -= 1;
    }
    out.truncate(n);
    out + &tail
}

impl Movie {
    /// The variables to set now, in order: the ones that read differently, then the number that
    /// tells the script so.
    fn news(&mut self, pages: &[(Tab, Vec<Line>)]) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut put = |name: String, value: String| {
            if self.sent.get(&name) != Some(&value) {
                self.sent.insert(name.clone(), value.clone());
                out.push((name, value));
            }
        };
        put("__aph_n".into(), pages.len().to_string());
        for (p, (tab, rows)) in pages.iter().enumerate() {
            put(
                format!("__aph_{p}"),
                format!(
                    "{}|{}|{}",
                    tab.name().to_uppercase(),
                    rows.len(),
                    if tab.saves() { "saves" } else { "" }
                ),
            );
            for (r, line) in rows.iter().enumerate() {
                put(format!("__aph_{p}_{r}"), text(&line.row, line.own.as_ref()));
            }
        }
        if !out.is_empty() {
            self.generation += 1;
            out.push(("__aph_gen".into(), self.generation.to_string()));
        }
        out
    }
}

/// Before a menu movie's frame: `set` is given each variable that changed. `movie` is its guest
/// address.
pub fn publish(movie: u32, mut set: impl FnMut(&str, &str) -> bool) {
    let mut lock = PAGES.lock().unwrap_or_else(PoisonError::into_inner);
    let all = lock.get_or_insert_with(Pages::default);
    let now = Instant::now();
    let changed = game_menu::changed();
    if changed != all.changed || all.when.is_none_or(|t| now - t >= AGAIN) {
        (all.changed, all.when) = (changed, Some(now));
        all.read += 1;
        all.tabs = game_menu::tabs()
            .into_iter()
            .map(|t| (t, game_menu::rows(t)))
            .collect();
        all.movies
            .retain(|_, m| m.seen.is_some_and(|t| now - t < GONE));
    }
    let m = all.movies.entry(movie).or_default();
    m.seen = Some(now);
    if m.has != all.read {
        m.has = all.read;
        for (name, value) in m.news(&all.tabs) {
            if !set(&format!("_root.{name}"), &value) {
                // The movie isn't ready for it: again next time, all of it.
                (m.has, m.sent) = (0, HashMap::new());
                return;
            }
        }
    }
    let c = game_menu::clicked();
    // A tap on one of the controls on the screen presses that, and nothing under it.
    if c.finger && aphelion_touch::sdl::on_control(c.x, c.y) {
        return;
    }
    let (x, y) = on_the_menu(c.x, c.y);
    let click = format!("{}:{x:.0}:{y:.0}:{}", c.number, u8::from(c.back));
    if m.sent.get("click") != Some(&click) && set("_root.__aph_click", &click) {
        m.sent.insert("click".into(), click);
    }
}

/// A place in the window on the movie's 1280 by 720 picture, which is fitted into the middle.
fn on_the_menu(x: f32, y: f32) -> (f32, f32) {
    let shape = perihelion_runtime::host_ui::game_menu::window_shape();
    let wide = 16.0 / 9.0;
    let (w, h) = if shape > wide {
        (shape / wide, 1.0)
    } else {
        (1.0, wide / shape)
    };
    (
        ((x - 0.5) * w + 0.5) * 1280.0,
        ((y - 0.5) * h + 0.5) * 720.0,
    )
}

/// What `said` asks for: a page, a row, and what was done to it.
fn parse(said: &str) -> Option<(usize, usize, Did)> {
    let mut w = said.split(':');
    let (page, row) = (w.next()?.parse().ok()?, w.next()?.parse().ok()?);
    let did = match w.next()? {
        "left" => Did::Press(Press::Left),
        "right" => Did::Press(Press::Right),
        "ok" => Did::Press(Press::Ok),
        x => Did::Slide(
            x.strip_prefix('=')?
                .parse()
                .ok()
                .filter(|x| (0.0..=1.0).contains(x))?,
        ),
    };
    Some((page, row, did))
}

/// A menu movie's command: true when it was ours, so the game's handler is skipped.
pub fn command(name: &str, said: &str) -> bool {
    match name {
        // The game's list saves its rows itself; ours are saved already.
        "ChangeOption" => said.starts_with("aph"),
        "AphSet" => {
            match said {
                "up" => game_menu::showing(),
                _ => {
                    let lock = PAGES.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some((page, row, did)) = parse(said)
                        && let Some((tab, rows)) = lock.as_ref().and_then(|m| m.tabs.get(page))
                        && let Some(line) = rows.get(row)
                    {
                        eprintln!("[options] {} row {row}: {did:?}", tab.name());
                        game_menu::press(*tab, line.at, did);
                    }
                }
            }
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: Kind, value: &str) -> Row {
        Row {
            kind,
            label: "Field of view".into(),
            value: value.into(),
            help: "How wide | the camera sees.".into(),
            changed: false,
            live: true,
            warn: false,
        }
    }

    #[test]
    fn rows_read_as_the_script_splits_them() {
        assert_eq!(
            text(&row(Kind::Choice, "Wide"), None),
            "c|FIELD OF VIEW|WIDE|1|How wide / the camera sees."
        );
        assert!(text(&row(Kind::Bar(0.5), "50%"), None).starts_with("b|FIELD OF VIEW|0.5000|1|"));
        let mut long = row(Kind::Do, "");
        long.help = "é".repeat(LONGEST);
        assert!(text(&long, None).len() <= LONGEST);
        // The game's name for an option stays whole.
        let own = text(&long, Some(&("followCamInvertX", "1".into())));
        assert!(own.len() <= LONGEST && own.ends_with("|followCamInvertX|1"));
    }

    #[test]
    fn a_press_names_a_row_and_what_was_done() {
        assert_eq!(parse("3:11:ok"), Some((3, 11, Did::Press(Press::Ok))));
        assert_eq!(parse("0:2:left"), Some((0, 2, Did::Press(Press::Left))));
        assert_eq!(parse("0:2:=0.25"), Some((0, 2, Did::Slide(0.25))));
        assert_eq!(parse("0:2:=7"), None);
        assert_eq!(parse("0:2"), None);
        assert_eq!(parse("up"), None);
    }

    #[test]
    fn the_games_own_changes_are_left_to_it() {
        assert!(!command("ChangeOption", "sfxVolume:0.5"));
        assert!(command("ChangeOption", "aph3_7:0"));
        assert!(!command("LoadGame", ""));
    }

    #[test]
    fn only_what_changed_is_sent_again() {
        let mut m = Movie::default();
        let first = m.news(&[]);
        assert_eq!(first.last(), Some(&("__aph_gen".into(), "1".into())));
        assert!(m.news(&[]).is_empty());
    }
}
