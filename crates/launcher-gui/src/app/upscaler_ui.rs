//! Which maker's upscaler the game uses. The makers' files are never part of Aphelion: the player reads the maker's
//! terms here and agrees, then the launcher gets the file from the maker, or takes a copy the player has.

use super::settings_ui::settings_screen;
use super::{App, Screen, button, header, text};
use crate::gfx::{Font, col};
use crate::sys::{pick_open_file, shell_open};
use crate::util::Progress;
use game_prep::upscalers::{self, KEY, Upscaler};
use game_prep::{Error, download};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The ones the game's build has our part of, so the only ones it can use. The makers' files are for Windows.
fn offered(a: &App) -> Vec<&'static Upscaler> {
    let s = a.s();
    let build = s.build_for(s.plays_update_for(&s.game().title_id));
    upscalers::ALL
        .into_iter()
        .filter(|u| cfg!(windows) && build.version > 0 && build.dir.join(u.ours).is_file())
        .collect()
}

fn chosen(a: &App) -> Option<&'static Upscaler> {
    upscalers::of(&a.s().settings.get(KEY))
}

fn choose(a: &mut App, key: &str) {
    let s = &mut a.sm().settings;
    s.put(KEY, key);
    s.save();
    a.go(upscaler_screen);
}

/// The row that opens this page, where there is something to choose.
pub fn row(a: &App) -> Option<super::Item> {
    if aphelion_settings::hidden(KEY) || offered(a).is_empty() {
        return None;
    }
    let now = chosen(a).map_or("Off", |u| u.name);
    Some(button("Upscaler", now, |a| a.go(upscaler_screen)))
}

fn upscaler_screen(a: &mut App) {
    let all = offered(a);
    list(a, all);
}

fn list(a: &mut App, all: Vec<&'static Upscaler>) {
    let (now, dir) = (chosen(a), upscalers::dir(&a.s().data()));
    a.scr = Screen {
        title: "Upscaler".into(),
        back: Some(Rc::new(|a: &mut App| a.go(settings_screen))),
        ..Default::default()
    };
    let scr = &mut a.scr;
    scr.push(text(
        "The game is drawn with fewer pixels than your screen has. An upscaler fills in the rest from the last few frames. It starts the next time you play.",
        Font::BODY,
        col::CREAM,
    ));
    let off = if now.is_none() { "In use" } else { "" };
    scr.push(button("Off", off, |a| choose(a, "off")));
    for u in all {
        let there = u.is_in(&dir);
        let says = match (there, now.is_some_and(|n| n.key == u.key)) {
            (true, true) => "In use".to_string(),
            (true, false) => format!("Ready. {}", u.cards),
            (false, _) => format!("{}. {} from {}", u.cards, u.megabytes(), u.maker),
        };
        scr.push(button(u.name, says, move |a| {
            if there {
                choose(a, u.key);
            } else {
                a.set_screen(Rc::new(move |a| terms_screen(a, u)));
            }
        }));
    }
}

fn terms_screen(a: &mut App, u: &'static Upscaler) {
    a.scr = Screen {
        title: u.name.into(),
        back: Some(Rc::new(|a: &mut App| a.go(upscaler_screen))),
        ..Default::default()
    };
    let (name, maker) = (u.name, u.maker);
    let scr = &mut a.scr;
    scr.push(text(
        format!("{name} is {maker}'s and isn't part of Aphelion. To use it, you agree to {maker}'s terms."),
        Font::BODY,
        col::CREAM,
    ));
    scr.push(button(
        format!("Read {maker}'s terms"),
        "Opens in your browser",
        |_| shell_open(Path::new(u.terms)),
    ));
    scr.push(header(format!("If you agree to {maker}'s terms")));
    scr.push(button(
        "Agree and download",
        format!("{} from {maker}'s page on GitHub", u.megabytes()),
        move |a| fetch(a, u),
    ));
    scr.push(button(
        "Agree and choose a file you have",
        format!("{}, version {}", u.file.name, u.version),
        move |a| take(a, u),
    ));
    if let Some((site, page)) = u.page {
        scr.push(button(
            format!("Find it on {site}"),
            format!("Get version {} there, then choose the file here", u.version),
            move |_| shell_open(Path::new(page)),
        ));
    }
}

fn fetch(a: &mut App, u: &'static Upscaler) {
    let dir = upscalers::dir(&a.s().data());
    a.run_task(
        format!("Getting {}", u.name),
        move |_, p: &Progress| {
            upscalers::get(u, &dir, &mut |done, total| {
                p.set(done, total);
                p.set_line(upscalers::downloading(u, done, total));
                !p.cancelled()
            })
            .map(drop)
        },
        move |a, got| arrived(a, u, &got),
    );
}

fn take(a: &mut App, u: &'static Upscaler) {
    let Some(from) = pick_open_file(&format!("Choose {}", u.file.name), "Library", &["dll"]) else {
        return;
    };
    let got = given(u, &from, &upscalers::dir(&a.s().data()));
    arrived(a, u, &got);
}

fn given(u: &Upscaler, from: &PathBuf, dir: &Path) -> game_prep::Result<()> {
    download::given(&u.file, &mut std::fs::File::open(from)?, dir)
}

fn arrived(a: &mut App, u: &'static Upscaler, got: &game_prep::Result<()>) {
    match got {
        Ok(()) => {
            choose(a, u.key);
            a.message(
                format!("{} is on", u.name),
                "The game uses it the next time you play.",
            );
        }
        Err(Error::Cancelled) => {}
        Err(e) => a.message(u.name, upscalers::ended(u, e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::Gfx;
    use crate::store::Store;

    fn press(a: &mut App, label: &str) {
        let i = a.scr.items.iter().find(|i| i.label == label);
        let act = i.unwrap_or_else(|| panic!("no {label}")).act.clone();
        act.unwrap()(a);
    }

    #[test]
    fn nothing_is_fetched_or_chosen_before_the_player_agrees() {
        let t = std::env::temp_dir().join(format!("aph-upscaler-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let s = Store::new(t.clone(), &crate::profile::ACIT);
        let mut a = App::new(Gfx::new(1280.0, 720.0, 1.0), vec![s], 0);
        // No build, so nothing to choose and no row.
        assert!(offered(&a).is_empty() && row(&a).is_none());
        let u = &upscalers::FSR;
        a.go(|a| terms_screen(a, &upscalers::FSR));
        let dir = upscalers::dir(&a.s().data());
        assert!(chosen(&a).is_none() && !dir.exists() && a.task.is_none());

        // Another file than the maker's is refused, and nothing is chosen.
        let other = t.join("other.dll");
        std::fs::write(&other, b"not it").unwrap();
        crate::sys::set_headless();
        crate::sys::queue_pick(other);
        press(&mut a, "Agree and choose a file you have");
        assert!(a.ov.text.contains("version of FSR"), "{}", a.ov.text);
        assert!(chosen(&a).is_none() && !u.is_in(&dir));

        arrived(&mut a, u, &Ok(()));
        assert_eq!(chosen(&a).map(|c| c.key), Some("fsr"));
        press(&mut a, "Off");
        assert!(chosen(&a).is_none());
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// `APH_SHOTS=DIR cargo test -p aphelion-launcher-gui upscaler_pictures -- --ignored`
    #[test]
    #[ignore = "draws the pages to PNGs"]
    fn upscaler_pictures() {
        let out = std::path::PathBuf::from(std::env::var_os("APH_SHOTS").unwrap());
        let t = std::env::temp_dir().join(format!("aph-upscaler-shots-{}", std::process::id()));
        let s = Store::new(t.clone(), &crate::profile::ACIT);
        let mut a = App::new(Gfx::new(1280.0, 720.0, 1.0), vec![s], 0);
        let dir = upscalers::dir(&a.s().data());
        std::fs::create_dir_all(&dir).unwrap();
        // As large as FSR's, and nothing in it.
        let u = &upscalers::FSR;
        let there = std::fs::File::create(dir.join(u.file.name)).unwrap();
        there.set_len(u.file.size).unwrap();
        a.sm().settings.put(KEY, u.key);
        let shot = |a: &mut App, name: &str| {
            a.settle();
            a.draw_frame();
            std::fs::write(out.join(format!("{name}.png")), a.g.png().unwrap()).unwrap();
        };
        a.set_screen(Rc::new(|a| list(a, upscalers::ALL.to_vec())));
        shot(&mut a, "list");
        a.set_screen(Rc::new(|a| terms_screen(a, &upscalers::DLSS)));
        shot(&mut a, "dlss");
        arrived(&mut a, &upscalers::XESS, &Err(Error::Offline));
        shot(&mut a, "offline");
        std::fs::remove_dir_all(&t).unwrap();
    }
}
