//! The launcher's own short Settings: what is needed before the game starts. Every other
//! setting is in the game's menu, which edits the same `data/settings.txt`.

use super::bindings_ui::{bindings_screen, pad_bindings_screen};
use super::setup_ui::home;
use super::{App, Screen, button, header, option, text};
use crate::gfx::{Font, col};
use crate::sys::shell_open;
use crate::util::{lower, short_path, trim};
use aphelion_settings::{GROUPS, Only, Setting};
use std::rc::Rc;

type Choices = Vec<(String, String)>;

/// The game's settings shown here: for when its picture can't be seen, so its own menu can't
/// either. Which display it opens on isn't one: the desktop game doesn't read `APH_MONITOR`.
const HERE: [&str; 1] = ["APH_DISPLAY_MODE"];

/// Shown until the game's own menu has them: without these rows a player could only change them
/// in settings.txt. They go together with the key and button pages.
const GAMEPLAY: [&str; 6] = [
    "APH_LONG_RANGE_SHOTS",
    "APH_SHOW_HELMET",
    "APH_ZURKON_COMPANION",
    "APH_ZURKON_COUNT",
    "APH_ZURKON_LIFETIME",
    "APH_ZURKON_SHOTS",
];
const CONTROLS: &[&str] = &[
    "APH_AIM_ASSIST",
    "APH_PROMPT_SWAP",
    "APH_KBM_CLICK_ACTIONS",
    #[cfg(target_os = "macos")]
    "APH_TRACKPAD",
];

fn setting(key: &str) -> Option<&'static Setting> {
    aphelion_settings::shown().find(|s| s.key == key)
}

/// The rows of a game with no Settings menu of ours in it, group by group: here is the only
/// place to change them. A setting with no choices to step through stays in settings.txt.
fn all_rows() -> impl Iterator<Item = (&'static str, Vec<&'static Setting>)> {
    GROUPS.iter().filter_map(|group| {
        let rows: Vec<_> = aphelion_settings::shown()
            .filter(|s| s.group == *group && s.only != Only::Android && !s.choices.is_empty())
            .filter(|s| aphelion_settings::shared(s.key) && s.key != "APH_MONITOR")
            .filter(|s| s.key != "APH_TRACKPAD" || cfg!(target_os = "macos"))
            .collect();
        (!rows.is_empty()).then_some((*group, rows))
    })
}

fn default_of(o: &Setting) -> &'static str {
    if cfg!(target_os = "macos") {
        o.default_macos.unwrap_or(o.default)
    } else {
        o.default
    }
}

/// The setting's choices, the place of its value among them, and how the value reads.
fn read(a: &App, o: &Setting) -> (Choices, Option<usize>, String) {
    let value = trim(&a.s().settings.get_or(o.key, default_of(o))).to_string();
    let choices: Choices = o
        .choices
        .iter()
        .map(|(v, l)| ((*v).to_string(), (*l).to_string()))
        .collect();
    let at = choices.iter().position(|(v, _)| lower(v) == lower(&value));
    let label = at.map_or_else(|| value.clone(), |i| choices[i].1.clone());
    (choices, at, label)
}

fn step(a: &mut App, o: &'static Setting, d: i32) {
    let (choices, at, _) = read(a, o);
    let n = choices.len() as i32;
    if n == 0 {
        return;
    }
    let i = at.map_or(0, |i| (i as i32 + d).rem_euclid(n)) as usize;
    let v = choices[i].0.clone();
    let s = &mut a.sm().settings;
    if v.is_empty() {
        s.remove(o.key);
    } else {
        s.put(o.key, &v);
    }
    s.save();
    a.refresh();
}

/// The launcher's text sizes, in percent.
const TEXT_SIZES: [u32; 3] = [100, 125, 150];

pub fn text_size(a: &App) -> f32 {
    let v: u32 = a.r().ini.get_or("text_size", "100").parse().unwrap_or(100);
    v.clamp(100, 150) as f32 / 100.0
}

fn put_ini(a: &mut App, key: &str, v: &str) {
    let r = a.rm();
    r.ini.put(key, v);
    r.ini.save();
    a.refresh();
}

pub fn settings_screen(a: &mut App) {
    let rows = |keys: &[&str]| -> Vec<_> {
        keys.iter()
            .filter_map(|k| setting(k))
            .map(|o| (o, read(a, o).2))
            .map(|(o, v)| option(o.label, v, move |a: &mut App, d| step(a, o, d)))
            .collect()
    };
    // A Crack in Time has the rest in its own Settings menu.
    let in_game = a.s().prof.settings == aphelion_games::Settings::All;
    let groups: Vec<_> = if in_game {
        vec![
            ("Before the game starts", rows(&HERE)),
            ("Gameplay", rows(&GAMEPLAY)),
            ("Controls", rows(CONTROLS)),
        ]
    } else {
        all_rows()
            .map(|(group, set)| (group, rows(&set.iter().map(|s| s.key).collect::<Vec<_>>())))
            .collect()
    };
    let upscaler = in_game.then(|| super::upscaler_ui::row(a)).flatten();
    let size = (text_size(a) * 100.0).round() as u32;
    let moves = a.r().ini.get_or("animations", "1") != "0";
    let updates = a.r().ini.get_or("check_updates", "1") != "0";
    let (root, saves) = (a.s().root.clone(), a.s().saves());
    let game = a.s().game().root;
    let idle = !a.playing();
    a.scr = Screen {
        title: "Settings".into(),
        back: Some(Rc::new(|a: &mut App| a.go(home))),
        ..Default::default()
    };
    let scr = &mut a.scr;
    for (group, rows) in groups {
        scr.push(header(group));
        for r in rows {
            scr.push(r);
        }
    }
    if let Some(r) = upscaler {
        scr.push(header("Graphics"));
        scr.push(r);
    }
    // Until the game's menu has them (bindings_ui.rs).
    scr.push(button("Key bindings", "", |a| a.go(bindings_screen)));
    scr.push(button("Controller buttons", "", |a| {
        a.go(pad_bindings_screen);
    }));
    scr.push(header("This launcher"));
    scr.push(option("Text size", format!("{size}%"), move |a, d| {
        let n = TEXT_SIZES.len() as i32;
        let at = TEXT_SIZES.iter().position(|s| *s == size).unwrap_or(0) as i32;
        let v = TEXT_SIZES[(at + d).rem_euclid(n) as usize];
        put_ini(a, "text_size", &v.to_string());
    }));
    scr.push(option(
        "Animation",
        if moves { "On" } else { "Off" },
        move |a, _| put_ini(a, "animations", if moves { "0" } else { "1" }),
    ));
    scr.push(option(
        "Look for updates when it opens",
        if updates { "On" } else { "Off" },
        move |a, _| put_ini(a, "check_updates", if updates { "0" } else { "1" }),
    ));
    scr.push(header("When something is wrong"));
    scr.push(button(
        "Logs, for a report",
        "What the game wrote the last time it ran",
        |a| a.go(super::screens::logs_screen),
    ));
    scr.push(header("Folders"));
    for (name, dir) in [("Aphelion", root), ("The game", game), ("Saves", saves)] {
        scr.push(button(name, short_path(&dir), move |_| shell_open(&dir)));
    }
    scr.push(header("Start over"));
    scr.push(
        button(
            "Reset game settings",
            "Everything back to how it was at first. Your saves and files stay",
            |a| {
                a.confirm(
                    "Reset game settings?",
                    "Every setting of the game goes back to its default, key bindings too. A copy of the ones you have now is kept beside them.",
                    "Reset",
                    |a| {
                        match a.sm().reset_settings() {
                            Ok(kept) => a.message(
                                "Game settings reset",
                                format!("The old ones are in {kept}, in Aphelion's data folder."),
                            ),
                            Err(e) => a.message("Reset game settings", e),
                        }
                        a.refresh();
                    },
                );
            },
        )
        .enabled(idle),
    );
    if in_game {
        scr.push(
            text(
                "Everything else is in the game: choose Settings in its main menu or pause menu.",
                Font::BODY,
                col::CREAM,
            )
            .gap(16.0),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::Gfx;
    use crate::store::Store;

    /// Into the Nexus shows what it reads and nothing of A Crack in Time's, on screen or in a new
    /// settings.txt.
    #[test]
    fn another_game_has_only_the_settings_it_reads() {
        let t = std::env::temp_dir().join(format!("aph-settings-other-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let mut s = Store::new(t.join("nexus"), &crate::profile::NEXUS);
        s.create();
        let new = std::fs::read_to_string(&s.settings.path).unwrap();
        assert!(!new.lines().any(|l| l.starts_with("APH_")), "{new}");
        let mut a = App::new(Gfx::new(1280.0, 720.0, 1.0), vec![s], 0);
        a.go(settings_screen);
        let shown = |label: &str| a.scr.items.iter().any(|i| i.label == label);
        for (_, rows) in all_rows() {
            for o in rows {
                assert!(shown(o.label), "{}", o.key);
                assert!(
                    read(&a, o).1.is_some(),
                    "{}: its default isn't a choice",
                    o.key
                );
            }
        }
        assert!(shown(setting("APH_RES_SCALE").unwrap().label));
        for k in GAMEPLAY {
            assert!(!shown(setting(k).unwrap().label), "{k}");
        }
        assert!(
            !a.scr
                .items
                .iter()
                .any(|i| i.label.contains("Everything else"))
        );
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn a_step_changes_only_its_own_setting() {
        let t = std::env::temp_dir().join(format!("aph-settings-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let s = Store::new(t.clone(), &crate::profile::ACIT);
        let mut a = App::new(Gfx::new(1280.0, 720.0, 1.0), vec![s], 0);
        a.sm().settings.put("APH_FOV", "110");
        a.sm().settings.put("APH_MONITOR", "TV");
        a.sm().settings.put("GAME", "/games/crack");
        let o = setting("APH_DISPLAY_MODE").unwrap();
        let before = read(&a, o).2;
        step(&mut a, o, 1);
        assert_ne!(read(&a, o).2, before);
        step(&mut a, o, -1);
        assert_eq!(read(&a, o).2, before);
        // An older release's choice of display stays, unread, for the day the game takes it.
        assert_eq!(a.s().settings.get("APH_MONITOR"), "TV");
        assert_eq!(a.s().settings.get("APH_FOV"), "110");
        // Every row named here is in the table, and has choices to step through.
        for k in HERE.iter().chain(&GAMEPLAY).chain(CONTROLS) {
            let o = setting(k).unwrap_or_else(|| panic!("{k} isn't in the table"));
            assert!(
                read(&a, o).1.is_some(),
                "{k}: its default isn't one of its choices"
            );
        }
        // A reset keeps a copy, and where the game is.
        let kept = a.sm().reset_settings().unwrap();
        assert_eq!(a.s().settings.get("APH_FOV"), "");
        assert_eq!(a.s().settings.get("GAME"), "/games/crack");
        let old = std::fs::read_to_string(a.s().data().join(kept)).unwrap();
        assert!(old.contains("APH_FOV=110"));
        std::fs::remove_dir_all(&t).unwrap();
    }
}
