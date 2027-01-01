//! The Settings menu's rows, from the one table (`aphelion_settings::menu`), registered with
//! Perihelion, which draws the menu and keeps the values. A game other than A Crack in Time has
//! those the runtime answers by itself ([`aphelion_settings::menu::any_game`]).

use aphelion_settings::menu::{Does, Row, in_build};
#[cfg(feature = "game-acit")]
use perihelion_runtime::host_ui::items::Holder;
use perihelion_runtime::host_ui::items::{self, Act, Device, Done, Item, Page, Sub};

#[cfg(feature = "game-acit")]
use crate::acit::options;

#[cfg(feature = "game-acit")]
fn get(key: &str) -> Option<String> {
    let v = options::get(key)?;
    // A volume goes in tenths; the game may keep it a hair off.
    Some(((v * 100.0).round() / 100.0).to_string())
}

#[cfg(feature = "game-acit")]
fn set(key: &str, value: &str) {
    if let Ok(v) = value.parse() {
        options::set(key, v);
    }
}

/// Another game's own options stay in its own menu.
#[cfg(not(feature = "game-acit"))]
const fn get(_: &str) -> Option<String> {
    None
}

#[cfg(not(feature = "game-acit"))]
const fn set(_: &str, _: &str) {}

/// Opens photo mode, or says why it can't.
#[cfg(feature = "game-acit")]
fn photo() -> Done {
    crate::acit::photo::menu_refusal().map_or_else(
        || Done {
            say: String::new(),
            close: perihelion_runtime::photo::open(),
        },
        |why| Done {
            say: why.to_owned(),
            close: false,
        },
    )
}

/// What a row to press does.
fn run(key: &str) -> fn() -> Done {
    match key {
        "prepare" => perihelion_runtime::host_ui::prepare_graphics,
        #[cfg(feature = "game-acit")]
        "photo" => photo,
        #[cfg(feature = "game-acit")]
        "skip-part" => || Done {
            say: crate::acit::skip_part::pressed().into(),
            close: false,
        },
        "save-log" => || Done {
            say: crate::save_log::save().into(),
            close: false,
        },
        _ => Done::default,
    }
}

fn item(r: &Row) -> Option<Item> {
    Some(Item {
        sub: r.sub,
        help: r.help,
        default: r
            .default_mac
            .filter(|_| cfg!(target_os = "macos"))
            .unwrap_or(r.default),
        choices: r.choices,
        bar: r.bar,
        restart: r.restart,
        when: r.when,
        bundle: r.bundle,
        act: match r.does {
            Does::Setting => Act::Setting,
            Does::Game => Act::Game { get, set },
            Does::Rows(s) => Act::Open(Sub::Rows(s)),
            Does::Trophies => Act::Open(Sub::Trophies),
            Does::Sync => Act::Open(Sub::Sync),
            Does::Cheats => Act::Open(Sub::Cheats),
            Does::Keys => Act::Bind(Device::Keys),
            Does::Buttons => Act::Bind(Device::Pad),
            Does::Run => Act::Run(run(r.key)),
            Does::Note => Act::Note,
        },
        ..Item::setting(Page::named(r.page)?, r.key, r.label)
    })
}

#[cfg(feature = "game-acit")]
fn in_game(r: &Row) -> bool {
    r.key != "photo" || crate::acit::photo::on()
}

#[cfg(not(feature = "game-acit"))]
fn in_game(r: &Row) -> bool {
    aphelion_settings::menu::any_game(r)
}

/// The rows on this device.
fn rows() -> Vec<Item> {
    let rows = in_build()
        .filter(|r| r.here(1) && !aphelion_settings::hidden(r.key))
        .filter(|r| in_game(r))
        .filter_map(item);
    #[cfg(all(windows, feature = "game-acit"))]
    let rows = rows.chain(crate::upscaler_rows::rows());
    rows.collect()
}

#[cfg(feature = "game-acit")]
/// Battery saver decides some of the settings while it is on.
const SAVER: Holder = Holder {
    key: "APH_BATTERY_SAVER",
    on: "1",
    why: "Cooler or Coolest, under Heat and battery, decides this.",
    sets: aphelion_settings::BATTERY_SAVER,
};

/// Adds the rows, once: before the game's own code runs.
#[cfg(not(feature = "game-acit"))]
pub fn install() {
    items::register(rows(), None);
}

/// Adds the rows (once, at the first frame).
#[cfg(feature = "game-acit")]
pub fn install() {
    if let Some(words) = aphelion_settings::words::lookup(crate::acit::start::language_now().0) {
        perihelion_runtime::host_ui::words::translate_with(words);
    }
    items::register(rows(), Some(SAVER));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "game-acit")]
    use aphelion_settings::menu::MENU;

    /// Another game's menu is never empty, and has nothing that needs A Crack in Time's code.
    #[cfg(not(feature = "game-acit"))]
    #[test]
    fn another_game_has_the_settings_the_runtime_answers() {
        let rows = rows();
        assert!(rows.iter().any(|r| r.key == "APH_RES_SCALE"));
        assert!(rows.iter().all(|r| !matches!(r.act, Act::Game { .. })));
    }

    #[cfg(feature = "game-acit")]
    #[test]
    fn every_row_has_a_page_and_the_games_own_an_option() {
        // Not through `item`: its functions need the game linked in.
        assert!(MENU.iter().all(|r| Page::named(r.page).is_some()));
        for r in MENU.iter().filter(|r| r.does == Does::Game) {
            assert!(
                options::OPTIONS.iter().any(|o| o.name == r.key),
                "{}",
                r.key
            );
        }
        // And every option of the game's has a row of its own: its own pages of them are gone,
        // and one that shares a row can hold another value unseen (the hoverboot camera did).
        for o in &options::OPTIONS {
            let has = MENU.iter().any(|r| r.does == Does::Game && r.key == o.name);
            assert!(has, "{} has no row", o.name);
        }
    }

    /// The runtime's hidden list (Perihelion `release`) and the launchers' (`aphelion_settings`)
    /// agree: whatever the in-game menu and options hide, the launchers hide too, under one switch.
    #[test]
    fn runtime_and_launchers_hide_the_same_settings() {
        use perihelion_runtime::release;
        assert_eq!(release::HIDE_UNFINISHED, aphelion_settings::HIDE_UNFINISHED);
        for k in release::HIDDEN {
            assert!(
                aphelion_settings::hidden(k),
                "{k}: hidden in the game, shown by the launchers"
            );
        }
        // And the other way: a key the launchers hide but the game still reads would act on
        // a stale settings.txt line with no row left to change it.
        // Not the game's: the Android launcher's update check, a switch nothing reads yet, and the upscaler,
        // whose files the launcher hands the game.
        let launcher_only = [
            "APH_AUTO_UPDATE",
            "APH_COLL_FIBER",
            "APH_UPSCALER",
            "APH_SPRINT",
            "APH_SPRINT_MODE",
        ];
        for (k, _) in aphelion_settings::HIDDEN_IN_RELEASE
            .iter()
            .filter(|(k, _)| !launcher_only.contains(k))
        {
            assert!(
                release::hidden(k),
                "{k}: hidden by the launchers, still read by the game"
            );
        }
    }
}
