//! "The rest of the files" on Home and in Set up: one button for update 1.20 and the PS3
//! system file (get.rs), what it is doing, and how it ended. The three by-hand steps stay
//! behind "Add them yourself", and are all there is when this launcher can't open the files.

use super::setup_ui::{add_files, home, how_button, setup_screen};
use super::{App, Item, Kind, Look, OvType, pill, text};
use crate::build_step;
use crate::get::{self, End, Got, Job, Now, Prepare, Want};
use crate::gfx::{Font, col};
use crate::setup::{Setup, State, Step, is_library};
use crate::sys::pick_open_file;
use crate::util::delete_tree;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct Get {
    /// What opens the locked files; `None` leaves only the by-hand steps.
    pub how: Option<Arc<dyn Prepare>>,
    pub job: Option<Job>,
    /// Ended, and waiting for the window to be free to put its files in place.
    got: Option<Got>,
    pub end: Option<End>,
    /// The player chose to add the files themselves.
    pub by_hand: bool,
    /// The system software the player pointed at.
    pub system: Option<PathBuf>,
    shown: Now,
    looked: Instant,
}

impl Default for Get {
    fn default() -> Self {
        Self {
            how: get::prepare(),
            job: None,
            got: None,
            end: None,
            by_hand: false,
            system: None,
            shown: Now::default(),
            looked: Instant::now(),
        }
    }
}

const REST: [Step; 3] = [Step::Update, Step::Program, Step::Library];

fn done(set: &Setup, step: Step) -> bool {
    matches!(set.state(step), Some(State::Done(_)))
}

/// The set-up list as it is shown: the three files as one step, unless the player adds them.
pub fn steps(a: &App) -> Setup {
    let mut set = Setup::read(a.s());
    let g = &a.get;
    // The three files are A Crack in Time's.
    if g.how.is_none() || g.by_hand || !a.s().prof.is_acit() {
        return set;
    }
    let state = if REST.iter().all(|s| done(&set, *s)) {
        State::Done("Update 1.20, checked".into())
    } else if g.job.is_some() || g.got.is_some() {
        State::Running
    } else {
        match &g.end {
            // Stopping isn't something wrong.
            None | Some(End::Stopped) => State::Missing,
            Some(_) => State::Wrong(String::new()),
        }
    };
    set.steps.retain(|(s, _)| !REST[1..].contains(s));
    for (s, st) in &mut set.steps {
        if *s == Step::Update {
            (*s, *st) = (Step::Files, state.clone());
        }
    }
    set
}

/// What pressing the button does and whom it asks, before it is pressed.
fn offer(a: &App) -> String {
    let set = Setup::read(a.s());
    let update = !(done(&set, Step::Update) && done(&set, Step::Program));
    let library = !done(&set, Step::Library);
    let here = can_open(a);
    let (what, both, need) = match (update, library) {
        (true, false) if here => ("The update you added.", "it", "it needs"),
        (true, true) if here => (
            "The update you added, and a PS3 system file from your disc.",
            "both",
            "they need",
        ),
        (true, false) => ("Update 1.20 from Sony's servers (15 MB).", "it", "it needs"),
        (false, _) => ("A PS3 system file from your disc.", "it", "it needs"),
        (true, true) => (
            "Update 1.20 from Sony's servers (15 MB), and a PS3 system file from your disc.",
            "both",
            "they need",
        ),
    };
    format!(
        "{what} Aphelion prepares {both} here, once. It also reads the keys {need} from RPCS3's public source code on GitHub."
    )
}

/// How it ended; missing system software never sounds as if the update were missing too.
pub fn ending(a: &App, e: &End) -> String {
    if matches!(e, End::System(_)) && a.s().update_ready() {
        format!(
            "The game's update is done. One PS3 system file is still missing. {}",
            e.text()
        )
    } else {
        e.text().into()
    }
}

/// Home's words, line and action while this is the next step.
pub fn home_step(a: &App) -> (&'static str, String, String, fn(&mut App)) {
    let open: fn(&mut App) = |a| a.go(setup_screen);
    let begin: fn(&mut App) = start;
    let title = "The rest of the files".to_string();
    match &a.get.end {
        None => ("Get\nthe files", title, offer(a), begin),
        Some(e @ End::Again(_, "Try again")) => ("Try\nagain", title, ending(a, e), begin),
        Some(e @ (End::Stopped | End::Again(..) | End::Wait(..))) => {
            ("Carry on", title, ending(a, e), begin)
        }
        Some(e @ (End::System(_) | End::Newer(_) | End::ByHand(_))) => {
            ("Set up", title, ending(a, e), open)
        }
    }
}

/// How far it is, while it runs.
pub const fn running(a: &App) -> &Now {
    &a.get.shown
}

/// The open step's text and buttons; the first button is the one to press next.
pub fn open_step(a: &App, state: &State, game: bool) -> (Vec<Item>, Vec<Item>) {
    let mist = |t: String| text(t, Font::BODY, col::MIST);
    let by_hand = || {
        pill("Add them yourself", |a: &mut App| {
            a.get.by_hand = true;
            a.setup_open = None;
            a.go(setup_screen);
        })
    };
    let begin = |label: &str| pill(label, start);
    match state {
        State::Done(_) => (
            vec![mist(
                "Update 1.20, its program and the PS3 system file are in Aphelion's folder.".into(),
            )],
            vec![pill("Replace", |a| {
                a.get.by_hand = true;
                a.setup_open = Some(Step::Update);
                a.go(setup_screen);
            })],
        ),
        State::Running => {
            let mut bar = Item::new(Kind::Bar, "Getting the files".into());
            bar.at = a.get.shown.at;
            (
                vec![mist(a.get.shown.line.clone()), bar],
                vec![pill(STOP, |a| {
                    if let Some(j) = &a.get.job {
                        j.stop();
                    }
                })],
            )
        }
        _ if !game => (
            vec![mist(
                "After the game is added, Aphelion can get these for you.".into(),
            )],
            Vec::new(),
        ),
        _ => {
            let buttons = match &a.get.end {
                None => vec![begin("Get the files"), by_hand()],
                Some(End::Stopped) => vec![begin("Carry on"), by_hand()],
                Some(End::Again(_, word)) => vec![begin(word), by_hand()],
                Some(End::System(_)) => {
                    vec![pill("Add it", add_system), how_button(Step::Library)]
                }
                Some(End::Wait(..)) => vec![begin("Carry on now"), by_hand()],
                Some(End::Newer(_)) => vec![
                    pill("Look for a newer Aphelion", super::screens::open_updates),
                    by_hand(),
                ],
                Some(End::ByHand(_)) => vec![by_hand()],
            };
            let line = a.get.end.as_ref().map_or_else(
                || mist(offer(a)),
                |e| text(ending(a, e), Font::BODY, col::CREAM),
            );
            (vec![line], buttons)
        }
    }
}

/// Starts it, or carries it on, and shows it.
pub fn start(a: &mut App) {
    if !begin(a) {
        return;
    }
    a.setup_open = None;
    a.go(setup_screen);
    // Nothing is amber while it runs: the one thing to press is under the player's hand.
    if let Some(n) = a.scr.items.iter().position(|i| i.label == STOP) {
        a.focus = n as i32;
    }
}

const STOP: &str = "Stop";

/// It runs beside the window: set up can be used meanwhile. False when there is nothing to do.
fn begin(a: &mut App) -> bool {
    let Some(how) = a.get.how.clone() else {
        return false;
    };
    if a.get.job.is_some() || a.get.got.is_some() {
        return false;
    }
    let set = Setup::read(a.s());
    if !done(&set, Step::Game) {
        return false;
    }
    let want = Want {
        work: work(a),
        game: a.s().game().root,
        installed: a.s().update_dir(),
        system: a.get.system.clone(),
        update: !(done(&set, Step::Update) && done(&set, Step::Program)),
        library: !done(&set, Step::Library),
    };
    if !want.update && !want.library {
        return false;
    }
    a.added.clear();
    a.get.end = None;
    let job = Job::start(want, how);
    a.get.shown = job.now();
    a.get.job = Some(job);
    true
}

/// When the launcher opens: what a run cut off by closing it left, but for the download, which
/// the next one goes on from.
pub fn clean(s: &crate::store::Store) {
    let work = s.data().join("update.download");
    delete_tree(&work.join("ready"));
    let _ = std::fs::remove_file(work.join("PS3UPDAT.PUP"));
}

fn work(a: &App) -> PathBuf {
    work_of(a.s())
}

fn work_of(s: &crate::store::Store) -> PathBuf {
    s.data().join("update.download")
}

/// The player's own copy of the update's `.pkg`: checked, and put where the download would be, so that
/// only its keys are fetched.
pub fn give(s: &crate::store::Store, pkg: &Path) -> Result<(), String> {
    use game_prep::{Error, download, words};
    let given = std::fs::File::open(pkg)
        .map_err(Error::from)
        .and_then(|mut f| download::given(&download::UPDATE_120, &mut f, &work_of(s)));
    given.map_err(|e| match e {
        Error::WrongFile => words::another_package(&crate::util::name_of(pkg)),
        e => e.to_string(),
    })
}

/// The update's own files are here, locked: opening them needs nothing from Sony.
pub fn can_open(a: &App) -> bool {
    let Some(how) = &a.get.how else { return false };
    !a.s().update_ready()
        && (work(a).join(game_prep::download::UPDATE_120.name).is_file()
            || how.is_installed(&a.s().update_dir()))
}

/// This launcher can open the program on the disc of the game on screen.
pub fn can_open_disc(a: &App) -> bool {
    a.get.how.is_some() && !a.s().prof.is_acit() && a.s().disc_program_file().is_file()
}

/// Opens it, for a game that is built from its disc's own.
pub fn open_disc_program(a: &mut App) {
    let Some(how) = a.get.how.clone().filter(|_| can_open_disc(a)) else {
        return;
    };
    a.added.clear();
    a.run_task(
        "Opening the game's program",
        move |s, p| {
            get::disc_program(
                &*how,
                &s.disc_program_file(),
                &s.own_elf(),
                s.prof.discs[0].elf_sha256,
                p,
            )
        },
        |a, r| {
            match r {
                Ok(true) => {
                    a.setup_open = None;
                    a.added = vec!["The game's program is ready.".into()];
                }
                Ok(false) => {}
                Err(why) => {
                    a.setup_open = Some(Step::DiscProgram);
                    a.added = vec![super::Said {
                        text: why,
                        help: Some(Step::DiscProgram),
                    }];
                }
            }
            a.go(setup_screen);
        },
    );
}

/// The system software from another place, or the finished library itself.
fn add_system(a: &mut App) {
    if let Some(p) = pick_open_file(
        "Choose PS3UPDAT.PUP, the disc's .iso, or libsre",
        "PS3 system software",
        &["pup", "iso", "zip", "prx", "sprx"],
    ) {
        if is_library(&p) {
            add_files(a, vec![p]);
        } else {
            a.get.system = Some(p);
            start(a);
        }
    }
}

/// After the player added files: what they brought wins over what is being fetched.
pub fn files_added(a: &mut App, system: Option<PathBuf>) {
    if let Some(p) = system {
        a.get.system = Some(p);
        if matches!(a.get.end, Some(End::System(_))) {
            a.get.end = None;
        }
    }
    let set = Setup::read(a.s());
    if REST.iter().all(|s| done(&set, *s)) {
        a.get.end = None;
        if let Some(j) = &a.get.job {
            j.stop();
        }
    }
}

/// Every tick: news from the job. True when the window should be drawn.
pub fn tick(a: &mut App) -> bool {
    if let Some(got) = a.get.job.as_ref().and_then(Job::finished) {
        a.get.job = None;
        a.get.got = Some(got);
    }
    // They are A Crack in Time's files: with another game on screen they wait for it.
    if !a.s().prof.is_acit() {
        return false;
    }
    // The files go in place when nothing else is going on, the game least of all.
    if a.get.got.is_some()
        && a.task.is_none()
        && !a.playing()
        && a.ov.ty == OvType::None
        && let Some(got) = a.get.got.take()
    {
        put_in_place(a, got);
        return true;
    }
    // GitHub is free again: once, and not for a player who has turned to adding them by hand.
    if let Some(End::Wait(_, at)) = &a.get.end
        && Instant::now() >= *at
        && !a.get.by_hand
    {
        a.get.end = None;
        begin(a);
        return redraw(a);
    }
    let Some(job) = &a.get.job else { return false };
    if a.get.looked.elapsed() < Duration::from_millis(200) {
        return false;
    }
    a.get.looked = Instant::now();
    let now = job.now();
    if now.line == a.get.shown.line && (now.at - a.get.shown.at).abs() < 0.01 {
        return false;
    }
    a.get.shown = now;
    redraw(a)
}

/// Shows the news where it shows.
fn redraw(a: &mut App) -> bool {
    let seen = a.ov.ty == OvType::None && matches!(a.scr.look, Look::Home | Look::Setup);
    if seen {
        a.refresh();
    }
    seen
}

fn put_in_place(a: &mut App, got: Got) {
    let work = work(a);
    if got.update.is_none() && got.library.is_none() {
        delete_tree(&work.join("ready"));
        ended(a, got.end);
        return;
    }
    let Got {
        update,
        library,
        end,
    } = got;
    a.run_task(
        "Adding the files",
        move |s, p| {
            // Whatever the player added meanwhile stays.
            let update = update.filter(|_| !s.update_ready());
            let library = library.filter(|_| !is_library(&s.libsre()));
            let r = update
                .map_or(Ok(()), |d| s.import_update(&d, p).map(|_| ()))
                .and_then(|()| library.map_or(Ok(()), |l| build_step::add_libsre(s, &l)));
            // The package is of no more use once the update is in.
            delete_tree(&if s.update_ready() {
                work
            } else {
                work.join("ready")
            });
            r
        },
        move |a, r| {
            let end = r.err().map(|e| End::Again(e, "Try again")).or(end);
            ended(a, end);
        },
    );
}

fn ended(a: &mut App, end: Option<End>) {
    let set = Setup::read(a.s());
    let all = REST.iter().all(|s| done(&set, *s));
    a.get.end = end.filter(|_| !all);
    if all {
        a.get.system = None;
        a.added = vec!["The rest of the files are ready.".into()];
    }
    match a.scr.look {
        Look::Setup => {
            a.setup_open = None;
            a.go(setup_screen);
        }
        Look::Home => a.go(home),
        Look::List => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::get::tests::{Fake, system};
    use crate::gfx::Gfx;
    use crate::store::Store;
    use game_prep::Error;
    use std::sync::atomic::Ordering;

    /// The launcher with the USA disc added (made up), and what opens the files standing in.
    fn app(name: &str) -> (App, Arc<Fake>, PathBuf) {
        let t = std::env::temp_dir().join(format!("aph-get-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        let mut s = Store::new(t.join("Aphelion"), &crate::profile::ACIT);
        crate::setup::tests::disc(&t.join("disc"), crate::setup::DISC);
        s.use_game_in_place(&t.join("disc")).unwrap();
        let mut a = App::new(Gfx::new(1280.0, 720.0, 1.0), vec![s], 0);
        let fake = Arc::new(Fake::default());
        a.get.how = Some(fake.clone());
        a.go(setup_screen);
        (a, fake, t)
    }

    /// Until `f` holds, or it has plainly gone wrong.
    fn until(a: &mut App, f: impl Fn(&App) -> bool) {
        let began = Instant::now();
        while !f(a) {
            a.tick();
            assert!(began.elapsed() < Duration::from_secs(60), "{:?}", a.get.end);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Until nothing is under way.
    fn settle(a: &mut App) {
        until(a, |a| {
            a.get.job.is_none() && a.get.got.is_none() && a.task.is_none()
        });
    }

    fn run(a: &mut App) {
        start(a);
        assert!(a.get.job.is_some());
        settle(a);
    }

    fn amber(a: &App) -> Vec<String> {
        a.scr
            .items
            .iter()
            .filter(|i| i.accent && i.enabled)
            .map(|i| i.label.clone())
            .collect()
    }

    fn says(a: &App, what: &str) -> bool {
        a.scr.items.iter().any(|i| i.label.contains(what))
    }

    fn state(a: &App) -> State {
        steps(a).state(Step::Files).unwrap().clone()
    }

    #[test]
    fn one_press_gets_everything() {
        let (mut a, fake, t) = app("all");
        system(&t.join("disc"));
        a.go(setup_screen);
        assert_eq!(amber(&a), ["Get the files"]);
        // Before the press: everyone it will ask.
        assert!(says(&a, "Sony's servers") && says(&a, "GitHub"));
        assert_eq!(steps(&a).count().1, Setup::read(a.s()).steps.len() - 2);
        a.key(super::super::Key::Enter);
        assert!(a.get.job.is_some());
        settle(&mut a);
        assert_eq!(state(&a), State::Done("Update 1.20, checked".into()));
        assert!(a.s().update_ready() && is_library(&a.s().libsre()));
        assert_eq!(fake.asked_keys.load(Ordering::Relaxed), 1);
        // Nothing is left of it, and the player's own files are as they were.
        assert!(!work(&a).exists());
        assert!(t.join("disc").join(game_prep::system::ON_DISC).is_file());
        // Everything is here: nothing is fetched again.
        start(&mut a);
        assert!(a.get.job.is_none());
        std::fs::remove_dir_all(t).unwrap();
    }

    #[test]
    fn each_failure_says_what_to_do_and_carries_on() {
        let (mut a, fake, t) = app("fail");
        system(&t.join("disc"));
        // Which part fails and how, what the player reads, and the button.
        let mut ends = |part: &std::sync::Mutex<Option<Error>>, e: Error, text: &str, b: &str| {
            *part.lock().unwrap() = Some(e);
            run(&mut a);
            assert!(says(&a, text), "{text}: {:?}", a.get.end);
            assert_eq!(amber(&a), [b], "{text}");
            a.go(home);
            assert_eq!(amber(&a).len(), 1);
            assert!(says(&a, text), "Home: {text}");
            a.go(setup_screen);
        };
        let (sony, keys) = (&fake.download, &fake.keys);
        let hand = "Add them yourself";
        ends(sony, Error::Offline, "reach Sony's servers", "Carry on");
        ends(
            sony,
            Error::DiskFull,
            "Getting the files needs",
            "Try again",
        );
        ends(sony, Error::Gone, "don't have update 1.20", hand);
        ends(keys, Error::Offline, "reach GitHub", "Carry on");
        let busy = Error::Busy(Some(Duration::from_mins(20)));
        ends(keys, busy, "carries on by itself then", "Carry on now");
        let newer = "Look for a newer Aphelion";
        ends(keys, Error::WrongFile, "source code has changed", newer);
        ends(
            &fake.update,
            Error::WrongFile,
            "couldn't prepare them",
            "Try again",
        );
        // And then it works.
        run(&mut a);
        assert!(matches!(state(&a), State::Done(_)));
        std::fs::remove_dir_all(t).unwrap();
    }

    #[test]
    fn a_disc_without_the_system_software_still_gets_the_update() {
        let (mut a, fake, t) = app("system");
        run(&mut a);
        assert!(a.s().update_ready());
        // What is missing comes first; a player read "Update 1.20 is ready" as the update failing.
        assert!(says(&a, "One PS3 system file is still missing"));
        assert!(says(&a, "PS3UPDAT.PUP from your own disc (version 3.01)"));
        assert_eq!(amber(&a), ["Add it"]);
        assert!(says(&a, "How do I get this?"));
        // Dropped on the window: used, once the button is pressed again.
        system(&t.join("other"));
        add_files(&mut a, vec![t.join("other").join("PS3_UPDATE")]);
        settle(&mut a);
        assert_eq!(amber(&a), ["Get the files"]);
        assert!(!says(&a, "Sony's servers"), "the update is here already");
        // A version nobody has played with isn't used, and it says so.
        *fake.library.lock().unwrap() = Some(Error::Failed("Made up: another version.".into()));
        run(&mut a);
        assert!(says(&a, "Made up: another version."));
        assert!(!a.s().libsre().exists());
        assert_eq!(amber(&a), ["Add it"]);
        run(&mut a);
        assert!(matches!(state(&a), State::Done(_)));
        std::fs::remove_dir_all(t).unwrap();
    }

    #[test]
    fn set_up_goes_on_while_it_runs_and_stop_keeps_the_rest() {
        let (mut a, fake, t) = app("stop");
        system(&t.join("disc"));
        fake.hold.store(true, Ordering::Relaxed);
        start(&mut a);
        until(&mut a, |a| says(a, "9 of 15 MB"));
        // Nothing to press next: the bar is the amber on this screen.
        let set = steps(&a);
        assert!(set.next().is_none() || set.next() == Some(Step::SystemTools));
        assert!(!set.ready() && !set.can_build());
        assert!(
            a.scr
                .items
                .iter()
                .any(|i| i.kind == Kind::Bar && i.at > 0.3)
        );
        // Home shows how far it is, on the sun and round the ring.
        a.go(home);
        assert_eq!(amber(&a), ["37%"]);
        assert!(says(&a, "9 of 15 MB") && (a.scr.at - 0.37).abs() < 0.01);
        a.go(setup_screen);
        a.get.job.as_ref().unwrap().stop();
        settle(&mut a);
        assert_eq!(state(&a), State::Missing);
        assert!(says(&a, "Stopped. What was downloaded is kept."));
        assert_eq!(amber(&a), ["Carry on"]);
        std::fs::remove_dir_all(t).unwrap();
    }

    #[test]
    fn a_wait_ends_by_itself_and_home_leads_to_the_build() {
        let (mut a, _, t) = app("wait");
        system(&t.join("disc"));
        a.go(home);
        let over = || Some(End::Wait("GitHub".into(), Instant::now()));
        // Not while the player adds them by hand, and only once when there is nothing to do.
        (a.get.end, a.get.by_hand) = (over(), true);
        a.tick();
        assert!(a.get.job.is_none() && a.get.end.is_some());
        a.get.by_hand = false;
        let disc = std::mem::replace(
            &mut a.games[0],
            Store::new(t.join("empty"), &crate::profile::ACIT),
        );
        a.tick();
        assert!(a.get.job.is_none() && a.get.end.is_none());
        a.games[0] = disc;
        a.get.end = over();
        a.tick();
        assert!(a.get.job.is_some() && a.is_home());
        settle(&mut a);
        assert!(matches!(state(&a), State::Done(_)) && a.is_home());
        let next = steps(&a).next();
        assert!(matches!(next, Some(Step::Build | Step::SystemTools)));
        if next == Some(Step::Build) {
            assert_eq!(amber(&a), ["Build\nthe game"]);
        }
        std::fs::remove_dir_all(t).unwrap();
    }

    #[test]
    fn a_file_added_by_hand_wins() {
        let (mut a, fake, t) = app("hand");
        system(&t.join("disc"));
        fake.hold.store(true, Ordering::Relaxed);
        start(&mut a);
        let mine = t.join("mine");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::write(mine.join("libsre.prx"), b"\x7fELF\x02\x02 the player's").unwrap();
        add_files(&mut a, vec![mine]);
        until(&mut a, |a| a.task.is_none());
        fake.hold.store(false, Ordering::Relaxed);
        settle(&mut a);
        assert!(matches!(state(&a), State::Done(_)));
        let lib = std::fs::read(a.s().libsre()).unwrap();
        assert!(lib.ends_with(b"the player's"));
        std::fs::remove_dir_all(t).unwrap();
    }

    /// What [`give`] leaves, made up: the real file is Sony's.
    fn given(a: &App) {
        std::fs::create_dir_all(work(a)).unwrap();
        let to = work(a).join(game_prep::download::UPDATE_120.name);
        std::fs::write(to, b"package").unwrap();
    }

    #[test]
    fn the_update_as_sony_sends_it_needs_no_download() {
        let (mut a, fake, t) = app("given");
        system(&t.join("disc"));
        *fake.download.lock().unwrap() = None;
        fake.hold.store(true, Ordering::Relaxed);
        // Another package: said, and nothing starts.
        let other = t.join("UP9000-other.pkg");
        std::fs::write(&other, b"\x7fPKG made up").unwrap();
        add_files(&mut a, vec![other]);
        until(&mut a, |a| a.task.is_none());
        assert!(
            says(&a, "UP9000-other.pkg isn't update 1.20"),
            "{:?}",
            a.added
        );
        assert!(a.get.job.is_none() && !can_open(&a));
        // The right one: the held download would never end.
        given(&a);
        assert!(can_open(&a) && offer(&a).starts_with("The update you added"));
        run(&mut a);
        assert!(matches!(state(&a), State::Done(_)));
        assert!(!work(&a).exists());
        std::fs::remove_dir_all(t).unwrap();
    }

    #[test]
    fn an_installed_update_is_opened_as_soon_as_it_is_added() {
        let (mut a, fake, t) = app("installed");
        system(&t.join("disc"));
        fake.hold.store(true, Ordering::Relaxed);
        a.get.by_hand = true;
        let mine = t.join("BCUS98124");
        std::fs::create_dir_all(mine.join("USRDIR")).unwrap();
        std::fs::write(mine.join("USRDIR/EBOOT.BIN"), crate::get::tests::LOCKED).unwrap();
        let sfo = crate::store::tests::sfo(&[("APP_VER", "01.20"), ("TITLE_ID", "BCUS98124")]);
        std::fs::write(mine.join("PARAM.SFO"), sfo).unwrap();
        add_files(&mut a, vec![mine.clone()]);
        until(&mut a, |a| a.get.job.is_some());
        assert!(says(&a, "Added update 1.20.") && !a.get.by_hand);
        fake.hold.store(false, Ordering::Relaxed);
        settle(&mut a);
        assert!(matches!(state(&a), State::Done(_)), "{:?}", a.get.end);
        assert!(
            mine.join("USRDIR/EBOOT.BIN").is_file(),
            "the player's own stays"
        );
        std::fs::remove_dir_all(t).unwrap();
    }

    #[test]
    fn by_hand_has_its_three_steps_and_a_way_back() {
        let (mut a, _, t) = app("by-hand");
        a.get.by_hand = true;
        a.go(setup_screen);
        assert_eq!(amber(&a), ["Choose a file"]);
        assert!(says(&a, "The update's program") && says(&a, "Get them for me"));
        // Without what opens the files, that is all there is.
        a.get.how = None;
        a.get.by_hand = false;
        a.go(setup_screen);
        assert!(says(&a, "The update's program") && !says(&a, "Get them for me"));
        start(&mut a);
        assert!(a.get.job.is_none());
        std::fs::remove_dir_all(t).unwrap();
    }

    /// `APH_SHOTS=DIR cargo test -p aphelion-launcher-gui pictures -- --ignored`
    #[test]
    #[ignore = "draws every state to PNGs"]
    fn pictures() {
        let dir = PathBuf::from(std::env::var_os("APH_SHOTS").unwrap());
        let mut n = 0;
        let mut shot = |a: &mut App, name: &str| {
            n += 1;
            a.settle();
            a.draw_frame();
            let png = a.g.png().unwrap();
            std::fs::write(dir.join(format!("{n:02}-{name}.png")), png).unwrap();
        };
        let (mut a, fake, t) = app("pictures");
        let empty = Store::new(t.join("empty"), &crate::profile::ACIT);
        let full = std::mem::replace(&mut a.games[0], empty);
        crate::setup::tests::disc(&t.join("Europe"), "BCES00511");
        add_files(&mut a, vec![t.join("Europe")]);
        settle(&mut a);
        shot(&mut a, "wrong-disc");
        a.added.clear();
        a.setup_open = Some(Step::Files);
        a.go(setup_screen);
        shot(&mut a, "no-disc-yet");
        a.games[0] = full;
        a.setup_open = None;
        a.go(home);
        shot(&mut a, "home-ready-to-start");
        a.go(setup_screen);
        shot(&mut a, "ready-to-start");
        fake.hold.store(true, Ordering::Relaxed);
        start(&mut a);
        until(&mut a, |a| says(a, "9 of 15 MB"));
        shot(&mut a, "working");
        a.go(home);
        shot(&mut a, "home-working");
        a.go(setup_screen);
        a.get.job.as_ref().unwrap().stop();
        settle(&mut a);
        shot(&mut a, "stopped");
        fake.hold.store(false, Ordering::Relaxed);
        for (part, e, name) in [
            (&fake.download, Error::Offline, "sony-offline"),
            (&fake.download, Error::Gone, "sony-gone"),
            (&fake.download, Error::DiskFull, "disk-full"),
            (&fake.keys, Error::Offline, "github-offline"),
            (
                &fake.keys,
                Error::Busy(Some(Duration::from_mins(20))),
                "github-busy",
            ),
            (&fake.keys, Error::WrongFile, "keys-changed"),
            (&fake.update, Error::WrongFile, "cant-prepare"),
        ] {
            *part.lock().unwrap() = Some(e);
            run(&mut a);
            shot(&mut a, name);
        }
        a.go(home);
        shot(&mut a, "home-try-again");
        a.go(setup_screen);
        run(&mut a);
        shot(&mut a, "no-system-software");
        a.get.by_hand = true;
        a.go(setup_screen);
        shot(&mut a, "by-hand");
        a.get.by_hand = false;
        system(&t.join("disc"));
        a.go(setup_screen);
        run(&mut a);
        shot(&mut a, "done");
        std::fs::remove_dir_all(t).unwrap();
    }
}
