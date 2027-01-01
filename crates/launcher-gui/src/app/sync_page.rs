//! The Save sync screen, under Saves: the paired devices, the copy in the player's cloud storage
//! and whether saves sync with the window closed. One for all the games.

use super::{App, button, header, option, text};
use crate::gfx::{Font, col};
use crate::helper;
use crate::save_sync::sync_text;
use crate::sys::pick_folder;
use aphelion_savesync::{cloud, host};
use std::rc::Rc;

/// Does `work` with the save sync settings, shows the screen again, and says what went wrong.
fn change(a: &mut App, work: impl FnOnce(&str) -> String + Send + 'static) {
    let text = sync_text(a.r());
    a.run_task(
        "One moment",
        move |_, _| work(&text),
        |a, said| {
            helper::ask_now(a.r());
            a.refresh();
            if let Some(e) = said.strip_prefix("error: ") {
                a.message("Save sync", format!("That didn't work: {e}."));
            }
        },
    );
}

/// Is the device that asks the player's? From the screen, or the dialog.
pub fn answer(a: &mut App, id: &str, yes: bool) {
    helper::answer(a.r(), id, yes);
    if yes {
        a.message(
            "Say yes there too",
            "The two pair once you have said yes on the other device as well.",
        );
    }
    a.refresh();
}

pub fn sync_screen(a: &mut App) {
    let first = a.r().clone();
    let settings = sync_text(&first);
    let paired = host::devices(&settings);
    let copy = host::cloud(&settings);
    let auto = host::auto(&settings);
    let background = helper::in_background(&first.ini);
    let playing = a.playing();
    a.scr = super::Screen {
        title: "Save sync".into(),
        back: Some(Rc::new(|a: &mut App| a.go(super::saves_screen))),
        ..Default::default()
    };
    let scr = &mut a.scr;
    if settings.contains("APH_SAVESYNC_DIR=") {
        scr.push(text(
            "Your saves sync through the folder APH_SAVESYNC_DIR names in settings.txt. Take that line out to pair devices instead.",
            Font::BODY,
            col::CREAM,
        ));
        return;
    }
    scr.push(text(
        helper::standing(&first).unwrap_or(
            "Open Aphelion on another device on the same network and the two pair by themselves. Your saves are then the same on both, at home and away.",
        ),
        Font::BODY,
        col::CREAM,
    ));
    if let Some(e) = helper::problem(&first) {
        scr.push(text(format!("The last try: {e}."), Font::NOTE, col::CORAL));
    }
    if let Some((id, name)) = helper::question(&first) {
        scr.push(header(format!("Is {name} yours?")));
        scr.push(text(ASKS, Font::NOTE, col::MIST));
        let no = id.clone();
        scr.push(button("Yes, it's mine", "", move |a| answer(a, &id, true)).accent());
        scr.push(button("No", "It isn't asked about again", move |a| {
            answer(a, &no, false);
        }));
    }
    scr.push(header("Paired devices"));
    if paired.is_empty() {
        scr.push(text("None yet.", Font::BODY, col::MIST));
    }
    for (id, name) in paired {
        let about = name.clone();
        scr.push(
            button(name, "Remove it", move |a| {
                let id = id.clone();
                a.confirm(
                    format!("Remove {about}?"),
                    "Your saves stop syncing with it. The saves on both devices stay as they are.",
                    "Remove it",
                    move |a| {
                        let id = id.clone();
                        change(a, move |s| host::remove_device(s, &id));
                    },
                );
            })
            .enabled(!playing),
        );
    }
    scr.push(option(
        "Pair by itself on this network",
        if auto { "On" } else { "Off" },
        move |a, _| change(a, move |s| host::set_auto(s, !auto)),
    ));
    scr.push(text(
        "Elsewhere, pair with a code: in the game's menu, under Saves.",
        Font::NOTE,
        col::MIST,
    ));
    scr.push(header("When your other devices are off"));
    scr.push(text(
        "Keep a copy in your own cloud storage, such as Google Drive, iCloud Drive or Dropbox. Each device you play on that uses the same copy has your latest saves, even when the others are off.",
        Font::NOTE,
        col::MIST,
    ));
    if copy.is_empty() {
        scr.push(button(
            "Keep a copy in the cloud",
            "Choose a folder your cloud storage syncs",
            |a| {
                let Some(d) = pick_folder("Choose a folder your cloud storage syncs") else {
                    return;
                };
                let file = d.join(cloud::NAME).to_string_lossy().into_owned();
                change(a, move |s| host::set_cloud(s, &file));
            },
        ));
    } else {
        scr.info("The copy", copy);
        scr.push(button("Stop using it", "The file stays where it is", |a| {
            change(a, |s| host::set_cloud(s, ""));
        }));
    }
    scr.push(header("On this computer"));
    scr.push(option(
        "Sync in the background",
        if background { "On" } else { "Off" },
        move |a, _| {
            let r = a.rm();
            r.ini
                .put(helper::BACKGROUND, if background { "0" } else { "1" });
            r.ini.save();
            helper::ensure(a.r());
            a.refresh();
        },
    ));
    scr.push(text(
        "On: once a device is paired, a small part of Aphelion starts with your computer and keeps the saves in step while no game runs. Off: they sync while Aphelion or a game is open.",
        Font::NOTE,
        col::MIST,
    ));
    scr.push(button("Sync now", "", |a| {
        helper::ensure(a.r());
        helper::ask_now(a.r());
    }));
}

pub const ASKS: &str = "It is on this network and has saves of its own. If you say yes on both devices, their saves are put together and stay the same on both.";
