//! Home and Set up: what to do next, and everything the player adds.

use super::get_ui;
use super::screens::{help_screen, open_updates};
use super::settings_ui::settings_screen;
use super::{App, Item, Kind, Look, Mark, Place, Said, Screen, button, pill, text};
use crate::build_step;
use crate::gfx::{Font, col};
use crate::setup::{Found, Setup, State, Step, sort};
use crate::store::{ImportError, Store};
use crate::sys::{pick_anything, pick_folder, pick_open_file, shell_open};
use crate::util::{Progress, file_date, format_size, name_of};
use std::path::PathBuf;
use std::rc::Rc;

/// What the player may do while a long job runs, and what sleep does to it.
pub const LEAVE_IT: &str = "You can use the computer for other things. If it sleeps or you close the lid, this pauses and carries on when it wakes.";

// ---- home ---------------------------------------------------------------------------------

/// The one thing to do next, on the sun.
struct Next {
    word: String,
    title: String,
    lines: Vec<String>,
    act: fn(&mut App),
}

pub fn home(a: &mut App) {
    let set = get_ui::steps(a);
    let (done, of) = set.count();
    let next = home_next(a, &set, done, of);
    let playing = a.playing();
    let ready = set.ready();
    let shaders = ready && super::screens::shaders_offer(a);
    let update = a.up.ready && !playing;
    a.scr = Screen {
        title: a.s().prof.name.into(),
        look: Look::Home,
        at: if ready {
            1.0
        } else if set.running() && set.next().is_none() {
            get_ui::running(a).at
        } else {
            done as f32 / of as f32
        },
        ..Default::default()
    };
    let scr = &mut a.scr;
    scr.push(
        button(next.word, "", next.act)
            .at(Place::Sun)
            .accent()
            .enabled(!playing),
    );
    scr.push(text(next.title, Font::TITLE, col::CREAM));
    for l in next.lines {
        scr.push(text(l, Font::BODY, col::MIST));
    }
    if playing {
        scr.push(pill("Stop the game", App::stop_game).gap(16.0));
    } else if let Some(t) = &a.trouble {
        if t.rebuild {
            scr.push(pill("Build again", build_step::start).gap(16.0));
        }
        scr.push(
            pill("Open the log", |a| {
                let log = a.s().log();
                shell_open(&log);
            })
            .gap(16.0),
        );
    }
    if ready && !playing && build_step::outdated(a.s()) {
        a.scr.push(text(
            "Aphelion was updated since this game was built. Building again brings the game up to date; until then it plays as it is.",
            Font::NOTE,
            col::MIST,
        ));
        a.scr.push(pill("Build again", build_step::start).gap(8.0));
    }
    let scr = &mut a.scr;
    if update {
        scr.push(pill("See the update", open_updates).gap(16.0));
    }
    if shaders {
        scr.push(
            pill("Prepare the graphics", |a| {
                a.go(super::screens::shaders_screen);
            })
            .gap(16.0),
        );
    }
    let nav = |label: &str, f: fn(&mut App)| button(label, "", f).at(Place::Nav);
    scr.push(nav("Settings", |a| a.go(settings_screen)));
    scr.push(nav("Saves", |a| a.go(super::saves_screen)));
    scr.push(nav("Help", |a| a.go(help_screen)));
    scr.push(nav("Quit", |a| a.win.push(super::WinReq::Quit)));
}

fn home_next(a: &App, set: &Setup, done: usize, of: usize) -> Next {
    let name = a.s().prof.name.to_string();
    if let Some(run) = &a.game {
        let m = run.start.elapsed().as_secs() / 60;
        let mut lines = vec![match m {
            0 => "The game has just started.".to_string(),
            1 => "Playing for a minute.".into(),
            m => format!("Playing for {m} minutes."),
        }];
        if !a.s().played_before() {
            lines.push(FIRST_PLAY.into());
        }
        return Next {
            word: "Playing".into(),
            title: name,
            lines,
            act: |_| {},
        };
    }
    if a.playing() {
        return Next {
            word: "Playing".into(),
            title: name,
            lines: vec!["The game is open.".into()],
            act: |_| {},
        };
    }
    if let Some(t) = &a.trouble {
        return Next {
            word: "Try\nagain".into(),
            title: t.title.clone(),
            lines: vec![t.why.clone()],
            act: App::play,
        };
    }
    match set.next() {
        // The last files are on their way, and nothing else is left to add.
        None if !set.ready() => Next {
            word: format!("{}%", (get_ui::running(a).at * 100.0) as u32),
            title: "Getting the rest of the files".into(),
            lines: vec![get_ui::running(a).line.clone()],
            act: |a| a.go(setup_screen),
        },
        Some(Step::Files) => {
            let (word, title, line, act) = get_ui::home_step(a);
            Next {
                word: word.into(),
                title,
                lines: vec![line],
                act,
            }
        }
        None => {
            let mut lines = vec!["Update 1.20".to_string()];
            if let Some(when) = last_saved(a.s()) {
                lines.push(format!("Last saved {when}"));
            } else if !a.s().played_before() {
                lines.push(FIRST_PLAY.into());
            }
            Next {
                word: "Play".into(),
                title: name,
                lines,
                act: App::play,
            }
        }
        Some(Step::Build) if build_step::part_built(a.s()) => Next {
            word: "Carry on\nbuilding".into(),
            title: "The build isn't finished".into(),
            lines: vec!["What was done so far is kept, and the build goes on from there.".into()],
            act: build_step::start,
        },
        Some(Step::Build) => Next {
            word: "Build\nthe game".into(),
            title: "Everything is here".into(),
            lines: vec![BUILD_IS.into()],
            act: build_step::start,
        },
        Some(Step::Game) if a.s().pending_import().is_some() => {
            let (d, t) = a.s().pending_import().map_or((0, 0), |p| (p.done, p.total));
            Next {
                word: "Carry on".into(),
                title: "The game is part way in".into(),
                lines: vec![format!(
                    "{} of {} is copied, and the copy goes on from there.",
                    format_size(d),
                    format_size(t)
                )],
                act: |a| {
                    if let Some(p) = a.s().pending_import() {
                        import_game(a, p.source.path().to_path_buf());
                    }
                },
            }
        }
        Some(step) => Next {
            word: "Set up".into(),
            title: name,
            lines: vec![if done == 0 {
                "Aphelion plays your own copy of the game. Set up asks for your disc, gets the rest, then builds the game on this computer, once.".to_string()
            } else {
                format!("{done} of {of} steps done. Next: {}.", name_in_line(step))
            }],
            act: |a| a.go(setup_screen),
        },
    }
}

const FIRST_PLAY: &str = "The first start prepares the game's graphics at the title screen. Give it a few minutes; later starts are quick.";

const BUILD_IS: &str = "The build turns your files into a program for this computer. It happens once: a few minutes on a fast computer, maybe half an hour on an older one, with about 6 GB of free space. You can stop it and carry on later.";

fn last_saved(s: &Store) -> Option<String> {
    s.save_slots()
        .iter()
        .map(|sl| sl.join("GAME.SAV"))
        .max_by_key(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok())
        .map(|f| file_date(&f))
}

// ---- set up -------------------------------------------------------------------------------

const fn name_in_list(s: Step) -> &'static str {
    match s {
        Step::Game => "The game",
        Step::Update => "Update 1.20",
        Step::Program => "The update's program",
        Step::Library => "A PS3 system file",
        Step::Files => "The rest of the files",
        Step::SystemTools if cfg!(target_os = "macos") => "Apple's tools",
        Step::SystemTools => "SDL2, from your system",
        Step::Build => "Build the game",
    }
}

const fn name_in_line(s: Step) -> &'static str {
    match s {
        Step::Game => "the game",
        Step::Update => "update 1.20",
        Step::Program => "the update's program",
        Step::Library => "a PS3 system file",
        Step::Files => "the rest of the files",
        Step::SystemTools if cfg!(target_os = "macos") => "Apple's tools",
        Step::SystemTools => "SDL2, from your system",
        Step::Build => "building the game",
    }
}

/// The test script's `step`.
pub fn step_named(s: &str) -> Option<Step> {
    Some(match s {
        "game" => Step::Game,
        "update" => Step::Update,
        "program" => Step::Program,
        "library" => Step::Library,
        "files" => Step::Files,
        "build" => Step::Build,
        _ => return None,
    })
}

/// What an open step says, in a line or two.
const fn about(s: Step) -> &'static str {
    match s {
        Step::Game => {
            "Your own copy of the USA disc: a disc image (.iso) with its key file, a .zip, or the folder you dumped."
        }
        Step::Update => {
            "The update as Sony sends it, a .pkg file. The folder it installs into, BCUS98124, works too."
        }
        Step::Program => {
            "It is in the update's .pkg. Or add EBOOT.elf, if you have decrypted it already."
        }
        Step::Library => {
            "Part of the PS3's system software: PS3UPDAT.PUP, from the PS3_UPDATE folder of your disc."
        }
        // It says more than one thing (get_ui.rs).
        Step::Files => "",
        Step::SystemTools if cfg!(target_os = "macos") => {
            "Building needs Apple's free Command Line Tools. Install opens Apple's own installer; this step finishes by itself when it is done."
        }
        Step::SystemTools => {
            "Building needs SDL2's development files. In a terminal, run:\nDebian, Ubuntu: sudo apt install libsdl2-dev\nFedora: sudo dnf install sdl2-compat-devel\nArch: sudo pacman -S sdl2-compat"
        }
        Step::Build => BUILD_IS,
    }
}

pub fn setup_screen(a: &mut App) {
    let set = get_ui::steps(a);
    let next = set.next();
    let game = matches!(set.state(Step::Game), Some(State::Done(_)));
    let files = set
        .state(Step::Files)
        .map(|s| get_ui::open_step(a, s, game));
    let (done, of) = set.count();
    let open = a
        .setup_open
        .or(next)
        .or_else(|| set.running().then_some(Step::Files));
    let can_get = a.get.how.is_some() && a.get.by_hand;
    let news = a.get.end.as_ref().map(|e| get_ui::ending(a, e));
    let line = get_ui::running(a).line.clone();
    let half = a.s().pending_import();
    let old = a
        .s()
        .find_old_launchers()
        .into_iter()
        // Another copy of this version is no source.
        .find(|o| !name_of(o).contains(crate::profile::LAUNCHER_VERSION));
    let added = a.added.clone();
    let apple = a.waiting_for_apple;
    // Nothing added yet: adding everything at once is the thing to do.
    let fresh = done == 0 && half.is_none();
    a.scr = Screen {
        title: "Set up".into(),
        look: Look::Setup,
        at: done as f32 / of as f32,
        sun: format!("{done} of {of}"),
        back: Some(Rc::new(|a: &mut App| {
            a.setup_open = None;
            a.added.clear();
            a.go(home);
        })),
        ..Default::default()
    };
    let scr = &mut a.scr;
    if added.is_empty() {
        scr.push(text(
            "Drop your files or folders anywhere here, all at once if you like. Aphelion works out what each one is.",
            Font::BODY,
            col::CREAM,
        ));
    }
    for l in &added {
        scr.push(text(l.text.clone(), Font::BODY, col::CREAM));
        // Where the right one comes from, beside what was wrong.
        if let Some(step) = l.help {
            scr.push(how_button(step));
        }
    }
    let helped = added.iter().any(|l| l.help.is_some());
    scr.push(
        pill("Add files", pick_files)
            .accent_if(fresh)
            .gap(if helped { 12.0 } else { 4.0 })
            .new_line(),
    );
    if !cfg!(target_os = "macos") {
        // Only macOS has one dialog for files and folders.
        scr.push(pill("Add a folder", |a| {
            if let Some(p) = pick_folder("Choose a folder with your files") {
                add_files(a, vec![p]);
            }
        }));
    }
    if can_get {
        scr.push(pill("Get them for me", |a| {
            a.get.by_hand = false;
            a.setup_open = None;
            a.go(setup_screen);
        }));
    }
    for (n, (step, state)) in set.steps.iter().enumerate() {
        let step = *step;
        let is_open = open == Some(step);
        let mark = match state {
            State::Done(_) => Mark::Done,
            State::Wrong(_) => Mark::Wrong,
            State::Running => Mark::Next,
            State::Missing if next == Some(step) => Mark::Next,
            State::Missing => Mark::Later,
        };
        let sub = match state {
            // Open, it says so under its name.
            State::Wrong(_) if step == Step::Files && !is_open => news.clone().unwrap_or_default(),
            State::Running if !is_open => line.clone(),
            State::Done(what) | State::Wrong(what) => what.clone(),
            State::Missing | State::Running => String::new(),
        };
        let mut row =
            Item::new(Kind::Step, name_in_list(step).into()).gap(if n == 0 { 20.0 } else { 4.0 });
        row.sub = sub;
        row.mark = mark;
        if !is_open {
            row.act = Some(Rc::new(move |a: &mut App| {
                a.setup_open = Some(step);
                a.refresh();
            }));
        }
        scr.push(row);
        if is_open {
            let (texts, buttons) = match &files {
                Some(f) if step == Step::Files => f.clone(),
                _ => (
                    vec![text(about(step), Font::BODY, col::MIST)],
                    step_buttons(step, state, half.as_ref(), apple),
                ),
            };
            for t in texts {
                scr.push(t.indent(40.0));
            }
            let first = !fresh && next == Some(step);
            for (k, p) in buttons.into_iter().enumerate() {
                let on = p.enabled;
                // Room for the outline between the text and the first button.
                let gap = if k == 0 && step == Step::Files {
                    8.0
                } else {
                    p.gap
                };
                scr.push(p.accent_if(k == 0 && first && on).indent(40.0).gap(gap));
            }
        }
    }
    if let Some(old) = old {
        scr.push(
            button(
                if name_of(&old).to_ascii_lowercase().contains("racit") {
                    "Saves from RACiT"
                } else {
                    "Saves from an earlier Aphelion"
                },
                format!(
                    "In {}. Brings its saves, settings and game over; that folder isn't changed",
                    name_of(&old)
                ),
                move |a| super::screens::bring_over_launcher(a, old.clone()),
            )
            .gap(24.0),
        );
    }
}

pub fn how_button(step: Step) -> Item {
    pill("How do I get this?", move |a| {
        a.set_screen(Rc::new(move |a| how_to(a, step)));
    })
}

fn step_buttons(
    step: Step,
    state: &State,
    half: Option<&aphelion_files::game_import::Pending>,
    waiting_for_apple: bool,
) -> Vec<Item> {
    let done = matches!(state, State::Done(_));
    let how = move || how_button(step);
    match step {
        Step::Game => {
            let mut v = Vec::new();
            if let Some(h) = half {
                let source = h.source.path().to_path_buf();
                v.push(pill(
                    format!(
                        "Carry on ({} of {})",
                        format_size(h.done),
                        format_size(h.total)
                    ),
                    move |a| import_game(a, source.clone()),
                ));
                v.push(pill("Delete the unfinished copy", |a| {
                    if let Err(e) = a.s().discard_import() {
                        a.message("The unfinished copy", e);
                    }
                    a.refresh();
                }));
            }
            v.push(pill(if done { "Replace" } else { "Choose a file" }, |a| {
                if let Some(p) = pick_open_file(
                    "Choose your disc image, its key or a .zip",
                    "Disc image, key or .zip",
                    &["iso", "zip", "dkey", "key", "txt"],
                ) {
                    add_files(a, vec![p]);
                }
            }));
            v.push(pill("Choose a folder", |a| {
                if let Some(p) = pick_folder("Choose your dumped game's folder") {
                    add_files(a, vec![p]);
                }
            }));
            v.push(how());
            v
        }
        Step::Update => vec![
            pill(if done { "Replace" } else { "Choose a file" }, |a| {
                if let Some(p) = pick_open_file(
                    "Choose the update's .pkg, or a .zip of its folder",
                    "Update 1.20",
                    &["pkg", "zip"],
                ) {
                    add_files(a, vec![p]);
                }
            }),
            pill("Choose a folder", |a| {
                if let Some(p) = pick_folder("Choose the update's folder, BCUS98124") {
                    add_files(a, vec![p]);
                }
            }),
            how(),
        ],
        Step::Program => vec![
            pill(if done { "Replace" } else { "Choose a file" }, |a| {
                if let Some(p) = pick_open_file(
                    "Choose the update's .pkg, or its EBOOT.elf",
                    "Update 1.20",
                    &["pkg", "elf", "bin"],
                ) {
                    add_files(a, vec![p]);
                }
            }),
            how(),
        ],
        Step::Library => vec![
            pill(if done { "Replace" } else { "Choose a file" }, |a| {
                if let Some(p) = pick_open_file(
                    "Choose PS3UPDAT.PUP from your disc, or libsre",
                    "PS3 system software",
                    &["pup", "prx", "sprx"],
                ) {
                    add_files(a, vec![p]);
                }
            }),
            how(),
        ],
        Step::Files => Vec::new(),
        Step::SystemTools if cfg!(target_os = "linux") => vec![
            pill("Check again", App::refresh),
            pill("Build anyway", build_step::start),
        ],
        Step::SystemTools => vec![
            pill(
                if waiting_for_apple {
                    "Waiting for Apple's installer"
                } else {
                    "Install"
                },
                |a| {
                    crate::sys::install_apple_tools();
                    a.waiting_for_apple = true;
                    a.refresh();
                },
            )
            .enabled(!waiting_for_apple),
        ],
        Step::Build if done => vec![pill("Build it again", build_step::start)],
        Step::Build => vec![pill("Build the game", build_step::start)],
    }
}

/// How to get one file, a step a line.
fn how_to(a: &mut App, step: Step) {
    let lines: &[&str] = match step {
        Step::Game => &[
            "You need the USA disc, BCUS98124 (the number is on the disc and its case), and a way to dump it: a PS3 that can run homebrew, or a computer's Blu-ray drive that can read PS3 discs. RPCS3's quickstart guide lists both.",
            "A dump is either a folder with PS3_GAME in it, or a disc image (.iso). A folder is used where it is. An image or a .zip is copied into Aphelion, about 22 GB.",
            "Most disc images are encrypted, and each has a key of its own: a small .dkey file, often in a zip of the same name. Add it too, before or after the image.",
            "Aphelion can't help you find the game. It has to be your own copy.",
        ],
        Step::Update => &[
            "Update 1.20 is the last one the game got. Your PS3 downloads it the first time you start the game online.",
            "Add it as it comes from Sony: one .pkg file of 14.6 MB, whose name ends in A0120-V0101-PE.pkg. Aphelion opens it here, with keys it reads from the public source code of RPCS3, the PS3 emulator, on GitHub. So it still needs a connection for a moment.",
            "The folder it installs into works too: dev_hdd0/game/BCUS98124, from a PS3 or from RPCS3.",
            "Either is copied, so you can delete yours afterwards.",
        ],
        Step::Program => &[
            "The update's program is in the update itself. Add the update's .pkg, or the BCUS98124 folder with everything in it, and Aphelion opens the program too.",
            "If you have decrypted it already, as EBOOT.elf, add that. The disc has a program of its own, and that one doesn't work: it has to be the update's.",
        ],
        Step::Library => &[
            "It is in the PS3's system software, and your disc has the right version of that, 3.01: the file PS3UPDAT.PUP in the disc's PS3_UPDATE folder. Add that file, or the whole disc's .iso, and Aphelion takes out what it needs.",
            "The newer one PlayStation offers on its support pages doesn't work.",
            "If you have libsre.prx already, decrypted, add that.",
        ],
        Step::Files | Step::SystemTools | Step::Build => &[],
    };
    a.scr = Screen {
        title: name_in_list(step).into(),
        back: Some(Rc::new(|a: &mut App| a.go(setup_screen))),
        ..Default::default()
    };
    for (n, l) in lines.iter().enumerate() {
        a.scr
            .push(text(*l, Font::BODY, col::CREAM).gap(if n == 0 { 0.0 } else { 8.0 }));
    }
    a.scr
        .push(pill("Back to set up", |a| a.go(setup_screen)).gap(16.0));
}

// ---- adding files -------------------------------------------------------------------------

fn pick_files(a: &mut App) {
    let p = pick_anything("Choose your files and folders");
    if !p.is_empty() {
        add_files(a, p);
    }
}

/// Everything a drop or a dialog brought: looked through, then put where it belongs. The big
/// copy (a disc image or a .zip) comes last, on the Working screen.
pub fn add_files(a: &mut App, files: Vec<PathBuf>) {
    if a.playing() {
        a.message("Add files", "Close the game first.");
        return;
    }
    a.run_task(
        "Looking through your files",
        move |s, p| {
            p.set_line("This takes a moment for a big folder.");
            let found = sort(&files, &|| p.cancelled());
            let said = if p.cancelled() {
                Vec::new()
            } else {
                put_in_place(s, &found, p)
            };
            (found, said)
        },
        |a, (found, said)| {
            a.setup_open = None;
            let set = Setup::read(a.s());
            a.added = said;
            if let Some(p) = &found.system {
                a.added.push(if a.get.how.is_some() {
                    "Added the PS3 system software. Get the files uses it.".into()
                } else {
                    Said {
                        text: format!(
                            "{} is the PS3's system software. Set up needs one file out of it, libsre.prx.",
                            name_of(p)
                        ),
                        help: Some(Step::Library),
                    }
                });
            }
            get_ui::files_added(a, found.system.clone());
            // Sony's own files need nothing more from the player: they are opened now, or once the game
            // is there. A disc's software waits for its button unless this is the by-hand list, which has
            // none.
            let by_hand = a.get.by_hand && found.system.is_some();
            let opens = (found.package.is_some() || found.update.is_some() || found.update_zip.is_some())
                && get_ui::can_open(a);
            if opens || by_hand {
                a.get.by_hand = false;
                let said = std::mem::take(&mut a.added);
                get_ui::start(a);
                a.added = said;
            }
            if found.is_empty() && a.added.is_empty() {
                a.added
                    .push("There was nothing in there that set up needs.".into());
            }
            a.go(setup_screen);
            let have_game = matches!(set.state(Step::Game), Some(State::Done(_)));
            let new_key = !found.keys.is_empty();
            for k in found.keys {
                if !a.disc_keys.contains(&k) {
                    a.disc_keys.push(k);
                }
            }
            // An image beside a folder that already works is not copied for nothing. A key added
            // on its own goes to the image that asked for one.
            let image = found
                .game_file
                .or_else(|| a.locked_image.clone().filter(|_| new_key))
                .filter(|_| found.game_folder.is_none());
            if new_key && image.is_none() {
                a.added.push(
                    if have_game {
                        "That is a disc's key, for an encrypted disc image. The game is already here."
                    } else {
                        "Added a disc's key. Now add the disc image it unlocks (.iso)."
                    }
                    .into(),
                );
                a.refresh();
            }
            if let Some(source) = image {
                if have_game {
                    let name = name_of(&source);
                    a.confirm(
                        "Replace the game?",
                        format!("The game is already here. {name} is copied beside it and takes its place once it is whole."),
                        "Replace",
                        move |a| import_game(a, source.clone()),
                    );
                } else {
                    import_game(a, source);
                }
            }
        },
    );
}

/// Puts what was found where it belongs; what to tell the player, a line each.
fn put_in_place(s: &mut Store, f: &Found, p: &Progress) -> Vec<Said> {
    let mut good = Vec::new();
    let mut bad: Vec<Said> = f
        .notes
        .iter()
        .map(|(step, n)| Said {
            text: n.clone(),
            help: Some(*step),
        })
        .collect();
    let mut note = |what: &str, r: Result<(), String>| match r {
        Ok(()) => good.push(what.to_string()),
        Err(e) => bad.push(e.into()),
    };
    if let Some(d) = &f.game_folder {
        note("the game", s.use_game_in_place(d));
    }
    // The program before the update: the update keeps the one that is there.
    if let Some(e) = &f.program {
        note("the update's program", s.add_elf(e));
    }
    if let Some(d) = &f.update {
        p.set_line("Copying update 1.20");
        note("update 1.20", s.import_update(d, p).map(|_| ()));
    } else if let Some(z) = &f.update_zip {
        p.set_line("Unpacking update 1.20");
        note("update 1.20", s.import_update_zip(z, p).map(|_| ()));
    }
    if let Some(l) = &f.library {
        note("the PS3 system file", build_step::add_libsre(s, l));
    }
    if let Some(pkg) = f.package.as_ref().filter(|_| !s.update_ready()) {
        note("Sony's update file", get_ui::give(s, pkg));
    }
    let mut said = Vec::new();
    if let Some((last, first)) = good.split_last() {
        said.push(
            if first.is_empty() {
                format!("Added {last}.")
            } else {
                format!("Added {} and {last}.", first.join(", "))
            }
            .into(),
        );
    }
    said.extend(bad);
    said
}

/// Copies the game in from `source` (a disc image or a .zip), or carries on a stopped copy.
/// An encrypted image tries every key added so far.
pub fn import_game(a: &mut App, source: PathBuf) {
    if a.playing() {
        a.message("Copying the game", "Close the game first.");
        return;
    }
    let keys = a.disc_keys.clone();
    a.run_work(
        "Copying the game",
        LEAVE_IT,
        {
            let source = source.clone();
            move |s, pr| s.import_game(&source, &keys, pr)
        },
        move |a, r| {
            a.locked_image = None;
            match r {
                Err(ImportError::NeedsKey(e)) => {
                    a.locked_image = Some(source);
                    a.added = vec![Said {
                        text: e,
                        help: Some(Step::Game),
                    }];
                }
                Err(ImportError::Stopped) => {
                    a.added = vec![
                        "Stopped. What was copied is kept, and Carry on goes on from there.".into(),
                    ];
                }
                Err(ImportError::Failed(e)) => a.added = vec![e.into()],
                Ok(_) => {
                    a.disc_keys.clear();
                    a.added = vec!["Added the game.".into()];
                }
            }
            a.go(setup_screen);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::Gfx;
    use std::path::Path;

    fn app(t: &Path) -> App {
        let _ = std::fs::remove_dir_all(t);
        std::fs::create_dir_all(t).unwrap();
        App::new(
            Gfx::new(1280.0, 720.0, 1.0),
            vec![Store::new(t.join("Aphelion"), &crate::profile::ACIT)],
            0,
        )
    }

    fn amber(a: &App) -> Vec<String> {
        a.scr
            .items
            .iter()
            .filter(|i| i.accent && i.enabled)
            .map(|i| i.label.clone())
            .collect()
    }

    fn wait(a: &mut App) {
        while a.task.is_some() {
            a.tick();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Every screen of set up has exactly one amber button, it is the focused one, and Home
    /// leads to it.
    fn add(a: &mut App, files: &[&Path]) -> String {
        add_files(a, files.iter().map(|p| p.to_path_buf()).collect());
        while a.task.is_some() {
            a.tick();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        a.added.iter().map(|s| s.text.as_str()).collect()
    }

    /// A launcher opened while a game runs that another one started: Stop the game ends it, and
    /// Play comes back by itself.
    #[cfg(unix)]
    #[test]
    fn a_reopened_launcher_stops_the_game_and_sees_it_end() {
        let _one = crate::playing::ONE_GAME.lock();
        let t = std::env::temp_dir().join(format!("aph-elsewhere-{}", std::process::id()));
        let mut a = app(&t);
        let dir = a.s().builds_dir().join("v200-u120");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(a.s().data()).unwrap();
        // This test's own program stands in for the game, asked for a test that only sleeps.
        let exe = dir.join("acit");
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let mut c = std::process::Command::new(&exe);
        c.args(["--exact", "app::setup_ui::tests::sleeps", "--ignored"])
            .stdout(std::process::Stdio::null());
        let held = crate::playing::hold(&a.s().playing_lock(), &mut c)
            .unwrap()
            .expect("nobody plays");
        let mut game = c.spawn().unwrap();
        drop(held);

        let settle = |a: &mut App| {
            std::thread::sleep(std::time::Duration::from_millis(1100));
            a.tick();
        };
        a.go(home);
        settle(&mut a);
        assert!(a.playing() && a.scr.items.iter().any(|i| i.label == "Playing"));
        a.stop_game();
        let yes = a.ov.on_yes.take().expect("asks first");
        yes(&mut a);
        assert!(!game.wait().unwrap().success(), "it was ended");
        settle(&mut a);
        assert!(!a.playing());
        assert!(
            a.scr
                .items
                .iter()
                .all(|i| i.label != "Playing" && i.label != "Stop the game")
        );
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    #[ignore = "stands in for the game"]
    fn sleeps() {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    #[test]
    fn a_disc_image_and_its_key_come_in_any_order() {
        use crate::store::tests::{KEY, locked_iso};
        let t = std::env::temp_dir().join(format!("aph-keys-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let files = |n: u32| {
            let d = t.join(n.to_string());
            std::fs::create_dir_all(d.join("k")).unwrap();
            let (iso, key, wrong) = (d.join("a.iso"), d.join("k/b.dkey"), d.join("k/c.txt"));
            locked_iso(&iso, "BCUS98124");
            let hex = |b: u8| format!("{b:02x}").repeat(16);
            std::fs::write(&key, hex(KEY[0])).unwrap();
            std::fs::write(&wrong, hex(1)).unwrap();
            (iso, key, wrong)
        };
        // The image, a key of another disc, then its own: the last one is enough to go on.
        let (iso, key, wrong) = files(1);
        let mut a = app(&t.join("one"));
        assert!(add(&mut a, &[&iso]).contains("Add its key file too"));
        assert!(add(&mut a, &[&wrong]).contains("c.txt is the key of another disc"));
        assert_eq!(add(&mut a, &[&key]), "Added the game.");
        assert!(a.disc_keys.is_empty() && a.locked_image.is_none());
        // The key first, and both at once.
        let mut a = app(&t.join("two"));
        assert!(add(&mut a, &[&key]).contains("Now add the disc image"));
        assert_eq!(add(&mut a, &[&iso]), "Added the game.");
        let mut a = app(&t.join("three"));
        assert_eq!(add(&mut a, &[&wrong, &iso, &key]), "Added the game.");
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn one_thing_to_do_on_every_screen() {
        let t = std::env::temp_dir().join(format!("aph-one-next-{}", std::process::id()));
        let mut a = app(&t);
        a.go(home);
        assert_eq!(amber(&a), ["Set up"]);
        a.go(setup_screen);
        assert_eq!(amber(&a), ["Add files"]);
        crate::setup::tests::disc(&t.join("dump"), crate::setup::DISC);
        add_files(&mut a, vec![t.join("dump")]);
        wait(&mut a);
        assert_eq!(a.added, [Said::from("Added the game.")]);
        assert_eq!(amber(&a), ["Get the files"]);
        let f = &a.scr.items[a.focus as usize];
        assert_eq!(f.label, "Get the files");
        a.go(home);
        assert_eq!(amber(&a), ["Get\nthe files"]);
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// Files, then a build, then Play: the 1.20 build made here is the one Home offers. (An
    /// earlier launcher looked for a disc 1.00 build and asked to build for ever.)
    #[test]
    fn a_finished_build_leads_to_play() {
        let t = std::env::temp_dir().join(format!("aph-to-play-{}", std::process::id()));
        let a = app(&t);
        let put = |p: PathBuf, d: &[u8]| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, d).unwrap();
        };
        let build = |a: &App, name: &str| {
            put(
                a.s().builds_dir().join(name).join(crate::profile::GAME_EXE),
                b"program",
            );
        };
        // Everything but the build is there, whatever this test can't make (the real files).
        let word = |a: &App| {
            let mut set = Setup::read(a.s());
            for (step, state) in &mut set.steps {
                if *step != Step::Build {
                    *state = State::Done(String::new());
                }
            }
            home_next(a, &set, 0, 1).word
        };
        build(&a, "v124"); // an old disc 1.00 build doesn't count
        assert_eq!(word(&a), "Build\nthe game");
        build(&a, "v200-u120");
        assert_eq!(a.s().current_build().version, 200);
        assert_eq!(word(&a), "Play");
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// At the smallest window and the biggest text, everything can still be reached, and no
    /// button is wider than its column.
    #[test]
    fn everything_fits_a_small_window_with_big_text() {
        let t = std::env::temp_dir().join(format!("aph-fits-{}", std::process::id()));
        let mut a = app(&t);
        for (w, h, z) in [
            (960.0, 600.0, 1.5),
            (1280.0, 720.0, 1.0),
            (3840.0, 2160.0, 1.0),
        ] {
            let z = super::super::draw::zoom(w, h, z);
            a.g.resize(w / z, h / z, z);
            for f in [
                home as fn(&mut App),
                setup_screen,
                settings_screen,
                help_screen,
            ] {
                a.go(f);
                for _ in 0..80 {
                    a.layout();
                    let i = &a.scr.items[a.focus as usize];
                    a.scroll = a.scroll_to;
                    assert!(
                        i.rc.l >= -1.0 && i.rc.r <= a.g.width() + 1.0,
                        "{} at {w}x{h}: {:?}",
                        i.label,
                        i.rc
                    );
                    a.key(super::super::Key::Down);
                }
                a.layout();
                // The last text on the screen can be read too.
                if a.scr.look != Look::Home {
                    a.key(super::super::Key::End);
                    a.layout();
                    a.scroll = a.scroll_to;
                    a.layout();
                    let end = a.scr.items.iter().map(|i| i.rc.b).fold(0.0, f32::max);
                    assert!(end <= a.viewport().b + 1.0, "{} at {w}x{h}", a.scr.title);
                }
                let i = a.scr.items[a.focus as usize].clone();
                assert!(a.in_view(&i), "{} at {w}x{h}", i.label);
            }
        }
        std::fs::remove_dir_all(&t).unwrap();
    }
}
