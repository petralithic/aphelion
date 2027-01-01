//! Under Saves: deleting several saves at once, and putting back what was deleted or what a sync
//! replaced. One for all the games.

use super::{App, button, option, saves_screen, text};
use crate::gfx::{Font, col};
use crate::save_sync;
use crate::store::SaveLine;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

/// The folders' names of the saves chosen.
type Chosen = Rc<RefCell<BTreeSet<String>>>;

/// Shows the saves to choose from, none chosen.
pub fn open(a: &mut App) {
    let chosen = Chosen::default();
    a.set_screen(Rc::new(move |a: &mut App| delete_screen(a, &chosen)));
}

/// All but the save made last; `all` has that one first.
fn all_but_the_newest(all: &[SaveLine]) -> BTreeSet<String> {
    all.iter().skip(1).map(|s| s.name.clone()).collect()
}

fn delete_screen(a: &mut App, chosen: &Chosen) {
    let all = a.s().saves_here();
    let playing = a.playing();
    // One that is gone since isn't chosen any more.
    chosen
        .borrow_mut()
        .retain(|n| all.iter().any(|s| s.name == *n));
    let picked: Vec<SaveLine> = all
        .iter()
        .filter(|s| chosen.borrow().contains(&s.name))
        .cloned()
        .collect();
    a.scr = super::Screen {
        title: "Delete saves".into(),
        back: Some(Rc::new(|a: &mut App| a.go(saves_screen))),
        ..Default::default()
    };
    let scr = &mut a.scr;
    scr.push(text(
        if all.is_empty() {
            "No saves yet."
        } else {
            "Choose the saves to delete. With save sync they go on your other devices too, unless they are played on there after that."
        },
        Font::BODY,
        col::CREAM,
    ));
    let rest = all_but_the_newest(&all);
    if !rest.is_empty() {
        let n = rest.len();
        let c = chosen.clone();
        scr.push(button(
            "All but the newest",
            format!("Chooses {n} save{}", if n == 1 { "" } else { "s" }),
            move |a| {
                let on = *c.borrow() == rest;
                *c.borrow_mut() = if on { BTreeSet::new() } else { rest.clone() };
                a.refresh();
            },
        ));
    }
    for s in &all {
        let (c, name) = (chosen.clone(), s.name.clone());
        let on = chosen.borrow().contains(&s.name);
        scr.push(option(
            s.text(),
            if on { "Delete" } else { "Keep" },
            move |a, _| {
                if !c.borrow_mut().remove(&name) {
                    c.borrow_mut().insert(name.clone());
                }
                a.refresh();
            },
        ));
    }
    let n = picked.len();
    scr.push(
        button(
            format!("Delete {n} save{}", if n == 1 { "" } else { "s" }),
            if playing {
                "Quit the game first"
            } else if n == 0 {
                "Choose at least one"
            } else {
                ""
            },
            move |a| ask(a, &picked),
        )
        .enabled(n > 0 && !playing),
    );
}

fn ask(a: &mut App, picked: &[SaveLine]) {
    let lines: Vec<String> = picked.iter().map(SaveLine::text).collect();
    let picked = picked.to_vec();
    a.confirm(
        match picked.len() {
            1 => "Delete this save?".to_owned(),
            n => format!("Delete these {n} saves?"),
        },
        format!("{}\n\nYour saves are backed up first.", lines.join("\n")),
        "Delete",
        move |a| {
            if a.playing() {
                a.message(
                    "The game is still running",
                    "Quit it first, then try again.",
                );
                return;
            }
            let picked = picked.clone();
            a.run_task(
                "Deleting",
                move |s, _| {
                    s.delete_saves(&picked)
                        .map(|()| "Deleted. Undo a sync, under Saves, brings them back.".into())
                },
                done,
            );
        },
    );
    a.ov.no = "Keep".into();
}

fn done(a: &mut App, r: Result<String, String>) {
    // Also after an error: some may be gone.
    save_sync::saves_changed(a.s(), a.r());
    a.go(saves_screen);
    a.done_or_error("Saves", r);
}

/// What syncs replaced and what was deleted.
pub fn undo_screen(a: &mut App) {
    let all = a.s().replaced_saves();
    let playing = a.playing();
    a.scr = super::Screen {
        title: "Undo a sync".into(),
        back: Some(Rc::new(|a: &mut App| a.go(saves_screen))),
        ..Default::default()
    };
    let scr = &mut a.scr;
    scr.push(text(
        if playing {
            "Quit the game first."
        } else {
            "The save you choose takes the place of the one in its slot, here and on your other devices. That one is kept in this list."
        },
        Font::BODY,
        col::CREAM,
    ));
    for s in all {
        let sub = if s.deleted { "Deleted" } else { "Replaced" };
        let row = button(s.text(), sub, move |a| {
            let s = s.clone();
            a.confirm("Go back to this save?", s.text(), "Put it back", move |a| {
                let s = s.clone();
                a.run_task(
                    "Putting it back",
                    move |st, _| st.put_back(&s).map(|()| "That save is back.".into()),
                    done,
                );
            });
        });
        scr.push(row.enabled(!playing));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Key, OvType};
    use crate::gfx::Gfx;
    use crate::save_sync::tests::{device, has, save, scratch};
    use std::fs;
    use std::time::{Duration, Instant};

    const TOD: usize = 2;
    const SLOTS: [&str; 3] = ["BCUS98127_SAVE_1", "BCUS98127_SAVE_2", "BCUS98127_SAVE_3"];

    fn press(a: &mut App, label: &str) {
        let at = a.scr.items.iter().position(|i| i.label.starts_with(label));
        a.focus = i32::try_from(at.unwrap_or_else(|| panic!("no {label}"))).unwrap();
        a.key(Key::Enter);
    }

    fn finish(a: &mut App) {
        let end = Instant::now() + Duration::from_secs(60);
        while a.task.is_some() {
            assert!(Instant::now() < end, "never came");
            a.tick();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// With the keys alone, as a controller does it.
    #[test]
    fn several_saves_are_chosen_named_backed_up_and_deleted_and_one_comes_back() {
        let t = scratch("ui-delete");
        let games = device(&t.join("a"), &t.join("store"));
        let mut a = App::new(Gfx::new(1280.0, 720.0, 1.0), games, TOD);
        let saves = a.s().saves();
        for (n, slot) in (1u64..).zip(SLOTS) {
            save(&saves, slot, slot);
            let at = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + n * 86_400);
            for f in ["GAME.SAV", "PARAM.SFO"] {
                let f = fs::File::options()
                    .write(true)
                    .open(saves.join(slot).join(f));
                f.unwrap().set_modified(at).unwrap();
            }
        }
        a.go(saves_screen);
        press(&mut a, "Delete saves");
        press(&mut a, "Delete 0");
        assert_eq!(a.ov.ty, OvType::None, "nothing is chosen");
        press(&mut a, "All but the newest");
        press(&mut a, "Slot 1");
        let values: Vec<_> = a.scr.items.iter().map(|i| i.sub.clone()).collect();
        assert_eq!(values[2..5], ["Keep", "Delete", "Keep"], "the newest first");
        press(&mut a, "All but the newest");
        press(&mut a, "Delete 2 saves");
        assert_eq!(a.ov.ty, OvType::Confirm);
        assert!(a.ov.text.contains("Slot 1, saved ") && a.ov.text.contains("Slot 2, saved "));
        assert!(!a.ov.text.contains("Slot 3"));
        // Enter alone keeps them.
        a.key(Key::Enter);
        assert_eq!(has(&saves, SLOTS[0]), SLOTS[0]);

        press(&mut a, "Delete 2 saves");
        a.ov.focus = 0;
        a.key(Key::Enter);
        finish(&mut a);
        assert_eq!(SLOTS.map(|s| saves.join(s).exists()), [false, false, true]);
        assert_eq!(a.s().backup_list().len(), 1);
        a.key(Key::Enter);
        // The other devices are told beside the window.
        let marks = t.join("store/.deleted-saves");
        let end = Instant::now() + Duration::from_secs(60);
        while !fs::read_to_string(&marks).is_ok_and(|m| m.contains(SLOTS[0])) {
            assert!(Instant::now() < end, "never told");
            a.tick();
            std::thread::sleep(Duration::from_millis(5));
        }

        press(&mut a, "Undo a sync");
        press(&mut a, "Slot 2");
        a.ov.focus = 0;
        a.key(Key::Enter);
        finish(&mut a);
        assert_eq!(has(&saves, SLOTS[1]), SLOTS[1]);
        fs::remove_dir_all(&t).unwrap();
    }
}
