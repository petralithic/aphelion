//! The Settings menu's rows, from the one table (`aphelion_settings::menu`), registered with
//! Perihelion, which draws the menu and keeps the values.

use aphelion_settings::menu::{Does, Row, in_build};
use perihelion_runtime::host_ui::items::{self, Act, Device, Done, Holder, Item, Page, Sub};

use crate::acit::options;

fn get(key: &str) -> Option<String> {
    let v = options::get(key)?;
    // A volume goes in tenths; the game may keep it a hair off.
    Some(((v * 100.0).round() / 100.0).to_string())
}

fn set(key: &str, value: &str) {
    if let Ok(v) = value.parse() {
        options::set(key, v);
    }
}

/// Opens photo mode, or says why it can't.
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
        "photo" => photo,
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

/// The rows on this device.
fn rows() -> Vec<Item> {
    in_build()
        .filter(|r| r.here(1) && !aphelion_settings::hidden(r.key))
        .filter(|r| r.key != "photo" || crate::acit::photo::on())
        .filter_map(item)
        .collect()
}

/// Battery saver decides some of the settings while it is on.
const SAVER: Holder = Holder {
    key: "APH_BATTERY_SAVER",
    on: "1",
    why: "Battery saver decides this while it's on.",
    sets: aphelion_settings::BATTERY_SAVER,
};

/// Adds the rows (once, at the first frame).
pub fn install() {
    if let Some(words) = aphelion_settings::words::lookup(crate::acit::start::language_now().0) {
        perihelion_runtime::host_ui::words::translate_with(words);
    }
    items::register(rows(), Some(SAVER));
}

#[cfg(test)]
mod tests {
    use super::*;
    use aphelion_settings::menu::MENU;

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
        // Not the game's: the Android launcher's update check, and a switch nothing reads yet.
        let launcher_only = ["APH_AUTO_UPDATE", "APH_COLL_FIBER"];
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
