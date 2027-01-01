//! The launcher's screens: Home with the ring, whose sun is the next thing to do; the set-up
//! checklist; lists of rows (buttons, and options stepped with Left / Right); and over them the
//! dialogs and the long jobs. The same screens on every system; the window code (window.rs)
//! feeds the input in and draws the frames out, and `--snapshot` draws them with no window.

mod access;
mod bindings_ui;
pub mod direct;
mod draw;
mod games_ui;
pub use draw::zoom;
pub use games_ui::first_screen;
mod get_ui;
pub use get_ui::clean;
mod delete_ui;
mod screens;
mod settings_ui;
mod setup_ui;
mod sync_page;
mod sync_ui;
mod upscaler_ui;

pub use screens::{
    backups_screen, help_screen, logs_screen, mods_screen, saves_screen, updates_screen,
};
pub use settings_ui::{settings_screen, text_size};
pub use setup_ui::{LEAVE_IT, home, setup_screen};
pub use sync_page::sync_screen;

use crate::gfx::{Font, Gfx, Rect, col};
use crate::store::{Outcome, ReleaseInfo, Store, compare_versions, fetch_latest_release};
use crate::util::{Progress, read_text, trim, write_text_atomic};
use std::any::Any;
use std::path::PathBuf;
use std::process::Child;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

pub type Act = Rc<dyn Fn(&mut App)>;
pub type Change = Rc<dyn Fn(&mut App, i32)>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A row with a name and a line under it.
    Button,
    /// A rounded button.
    Pill,
    Option,
    /// A set-up step: its mark, its name and what was found.
    Step,
    Header,
    /// A paragraph.
    Text,
    /// How far along something beside the window is.
    Bar,
}

/// Where an item goes: down the column, in the top right, or on the ring's sun.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Flow,
    Nav,
    Sun,
}

/// A set-up step's mark.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mark {
    Done,
    Wrong,
    Next,
    Later,
}

#[derive(Clone)]
pub struct Item {
    pub kind: Kind,
    pub place: Place,
    pub label: String,
    /// A button's second line; an option's value.
    pub sub: String,
    pub act: Option<Act>,
    /// An option: -1 / +1.
    pub change: Option<Change>,
    pub enabled: bool,
    /// The next thing to do: the one amber button, and focused when the screen opens.
    pub accent: bool,
    pub mark: Mark,
    pub font: Font,
    pub color: u32,
    /// Space above, and from the left.
    pub gap: f32,
    pub indent: f32,
    pub breaks: bool,
    /// A bar: 0 to 1.
    pub at: f32,
    pub rc: Rect,
}

impl Item {
    const fn new(kind: Kind, label: String) -> Self {
        Self {
            kind,
            place: Place::Flow,
            label,
            sub: String::new(),
            act: None,
            change: None,
            enabled: true,
            accent: false,
            mark: Mark::Later,
            font: Font::BODY,
            color: col::CREAM,
            gap: 0.0,
            indent: 0.0,
            breaks: false,
            at: 0.0,
            rc: Rect::new(0.0, 0.0, 0.0, 0.0),
        }
    }

    pub fn focusable(&self) -> bool {
        !matches!(self.kind, Kind::Header | Kind::Text | Kind::Bar)
            && (self.act.is_some() || self.change.is_some())
    }

    #[must_use]
    pub const fn accent(mut self) -> Self {
        self.accent = true;
        self
    }

    #[must_use]
    pub const fn accent_if(mut self, on: bool) -> Self {
        self.accent = on;
        self
    }

    #[must_use]
    pub const fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    #[must_use]
    pub const fn at(mut self, place: Place) -> Self {
        self.place = place;
        self
    }

    #[must_use]
    pub const fn gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }

    /// A pill on a line of its own, not beside the one before.
    #[must_use]
    pub const fn new_line(mut self) -> Self {
        self.breaks = true;
        self
    }

    #[must_use]
    pub const fn indent(mut self, indent: f32) -> Self {
        self.indent = indent;
        self
    }
}

pub fn button(
    label: impl Into<String>,
    sub: impl Into<String>,
    act: impl Fn(&mut App) + 'static,
) -> Item {
    let mut i = Item::new(Kind::Button, label.into());
    i.sub = sub.into();
    i.act = Some(Rc::new(act));
    i
}

pub fn pill(label: impl Into<String>, act: impl Fn(&mut App) + 'static) -> Item {
    let mut i = Item::new(Kind::Pill, label.into());
    i.act = Some(Rc::new(act));
    i
}

pub fn header(label: impl Into<String>) -> Item {
    Item::new(Kind::Header, label.into()).gap(16.0)
}

pub fn text(label: impl Into<String>, font: Font, color: u32) -> Item {
    let mut i = Item::new(Kind::Text, label.into());
    i.font = font;
    i.color = color;
    i
}

/// An option row: Left / Right step it, Enter and a click step it forward.
pub fn option(
    label: impl Into<String>,
    value: impl Into<String>,
    change: impl Fn(&mut App, i32) + 'static,
) -> Item {
    let change: Change = Rc::new(change);
    let fwd = change.clone();
    let mut i = Item::new(Kind::Option, label.into());
    i.sub = value.into();
    i.act = Some(Rc::new(move |a: &mut App| fwd(a, 1)));
    i.change = Some(change);
    i
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Look {
    Home,
    Setup,
    #[default]
    List,
}

#[derive(Default)]
pub struct Screen {
    pub title: String,
    pub look: Look,
    pub items: Vec<Item>,
    /// How far round the ring the ship is (0 to 1), and Set up's words on the sun.
    pub at: f32,
    pub sun: String,
    pub back: Option<Act>,
    pub build: Option<Act>,
    /// The game list: no one game is on screen.
    pub games: bool,
}

impl Screen {
    /// A line about the screen, above its rows: what it is, then the text.
    pub fn info(&mut self, label: impl Into<String>, value: impl Into<String>) {
        self.info_c(label, value, col::CREAM);
    }
    pub fn info_c(&mut self, label: impl Into<String>, value: impl Into<String>, color: u32) {
        let gap = if self.items.is_empty() { 0.0 } else { 8.0 };
        self.items.push(text(label, Font::NOTE, col::MIST).gap(gap));
        self.items.push(text(value, Font::BODY, color));
    }
    pub fn push(&mut self, it: Item) {
        self.items.push(it);
    }
}

/// A line above the set-up checklist, with the step whose "How do I get this?" answers it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Said {
    pub text: String,
    pub help: Option<crate::setup::Step>,
}

impl From<String> for Said {
    fn from(text: String) -> Self {
        Self { text, help: None }
    }
}

impl From<&str> for Said {
    fn from(text: &str) -> Self {
        text.to_string().into()
    }
}

/// A long job as the Working screen shows it.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Working {
    /// On the sun: the percentage, or a word.
    pub sun: String,
    pub step: String,
    /// The time left, once it is known.
    pub left: String,
    pub at: Option<f32>,
    pub log: String,
    pub stopping: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum OvType {
    #[default]
    None,
    Message,
    Confirm,
    Progress,
    /// Waiting for a key or button to bind (`bindings_ui.rs`).
    Capture,
}

#[derive(Default)]
pub struct Overlay {
    pub ty: OvType,
    pub title: String,
    pub text: String,
    pub yes: String,
    pub no: String,
    pub on_yes: Option<Act>,
    /// Progress: a long job, shown on the whole window with the ring.
    pub work: bool,
    pub focus: usize,
    pub btn: [Rect; 2],
}

/// Navigation keys, from the keyboard, the controller and the test script.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    PageUp,
    PageDown,
    Home,
    End,
    Tab,
}

/// The controller on hand.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PadFamily {
    PlayStation,
    Xbox,
    Switch,
}

/// What the screens ask of the window.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum WinReq {
    Quit,
    Minimize,
    Hide,
    Restore,
}

type Done = Box<dyn FnOnce(&mut App, Box<dyn Any + Send>)>;

pub struct Task {
    pub p: Arc<Progress>,
    rx: Receiver<(Store, Box<dyn Any + Send>)>,
    done: Option<Done>,
    game: usize,
}

/// A game that ran this long has started: the launcher closes. One that ends sooner has its reason
/// shown.
const STARTED: Duration = Duration::from_secs(15);

pub struct GameRun {
    /// Which of `App::games`.
    game: usize,
    pub child: Child,
    pub start: Instant,
    stopped: bool,
    benchmark: bool,
}

/// The newest release on GitHub, as far as this session knows.
#[derive(Default)]
pub struct Updates {
    pub rel: Option<ReleaseInfo>,
    /// A newer release than this one is out there.
    pub ready: bool,
    pub status: String,
    pub bad: bool,
    /// A new launcher is in place: start it on the way out.
    pub restart: bool,
    /// Offered once a session.
    asked: bool,
    quiet: Option<Receiver<ReleaseInfo>>,
}

struct Script {
    path: PathBuf,
    next: Instant,
}

pub struct App {
    pub g: Gfx,
    /// The games offered. A Crack in Time is the first.
    pub games: Vec<Store>,
    /// The one on screen.
    pub cur: usize,
    pub scr: Screen,
    pub focus: i32,
    pub scroll: f32,
    pub scroll_to: f32,
    /// The list follows the focused row while the keyboard or a controller moves it; the
    /// wheel and the mouse scroll it freely.
    pub follow_focus: bool,
    pub ov: Overlay,
    pub task: Option<Task>,
    pub game: Option<GameRun>,
    /// A game a closed launcher started was running at the last look, and when that was.
    elsewhere: (bool, Instant),
    pub hover: i32,
    pub t0: Instant,
    pub pad: Option<PadFamily>,
    /// The controller was the input used last.
    pub pad_used: bool,
    pub up: Updates,
    pub win: Vec<WinReq>,
    pub focused: bool,
    pub capture: Option<bindings_ui::Capture>,
    /// Key bindings listed by key, not by button.
    pub bind_by_key: bool,
    /// Closing once the job on screen has stopped.
    closing: bool,
    /// The set-up step opened by hand, instead of the next one.
    pub setup_open: Option<crate::setup::Step>,
    /// What the last add found, shown above the checklist.
    pub added: Vec<Said>,
    /// The game ended badly the last time: what to say on Home.
    pub trouble: Option<Trouble>,
    /// Disc keys added so far, and the image that still needs one.
    pub disc_keys: Vec<PathBuf>,
    pub locked_image: Option<PathBuf>,
    /// Files dropped on the window, a moment ago (they come one by one).
    pub dropped: Vec<PathBuf>,
    dropped_at: Instant,
    /// The ring's ship: where it is drawn, and where from, to and since when it glides.
    pub shown: f32,
    glide: (f32, f32, Instant),
    pub working: Option<Working>,
    pub details: bool,
    /// The job on screen's start, and the place it started from, for the time left.
    eta: Option<(Instant, f64)>,
    pub content_h: f32,
    pub back_hint: Rect,
    apple_at: Instant,
    pub waiting_for_apple: bool,
    /// "The rest of the files", fetched beside the window.
    pub get: get_ui::Get,
    /// Save sync beside the window.
    pub sync: sync_ui::Sync,
    /// Started with `--play`.
    direct: Option<direct::Direct>,
    minute: u64,
    drawn_at: Instant,
    /// Something changed off the input path: draw.
    changed: bool,
    script: Option<Script>,
    last_frame: Instant,
}

impl App {
    pub fn new(g: Gfx, games: Vec<Store>, cur: usize) -> Self {
        let script = std::env::var_os("APH_LAUNCHER_SCRIPT").map(|p| Script {
            path: PathBuf::from(p),
            next: Instant::now(),
        });
        Self {
            g,
            games,
            cur,
            scr: Screen::default(),
            focus: 0,
            scroll: 0.0,
            scroll_to: 0.0,
            follow_focus: true,
            ov: Overlay::default(),
            task: None,
            game: None,
            hover: -1,
            t0: Instant::now(),
            pad: None,
            pad_used: false,
            up: Updates::default(),
            win: Vec::new(),
            focused: true,
            capture: None,
            bind_by_key: false,
            closing: false,
            setup_open: None,
            added: Vec::new(),
            trouble: None,
            disc_keys: Vec::new(),
            locked_image: None,
            dropped: Vec::new(),
            dropped_at: Instant::now(),
            shown: 0.0,
            glide: (0.0, 0.0, Instant::now()),
            working: None,
            details: false,
            eta: None,
            content_h: 0.0,
            back_hint: Rect::default(),
            elsewhere: (false, Instant::now()),
            apple_at: Instant::now(),
            waiting_for_apple: false,
            get: get_ui::Get::default(),
            sync: sync_ui::Sync::default(),
            direct: None,
            minute: 0,
            drawn_at: Instant::now(),
            changed: true,
            script,
            last_frame: Instant::now(),
        }
    }

    /// A window of `w` x `h` pixels at one pixel a point: the design enlarged to fill it.
    pub fn fit(&mut self, w: f32, h: f32) {
        let z = zoom(w, h, text_size(self));
        self.g.resize(w / z, h / z, z);
    }

    /// The game on screen.
    pub fn s(&self) -> &Store {
        &self.games[self.cur]
    }
    pub fn sm(&mut self) -> &mut Store {
        &mut self.games[self.cur]
    }
    /// A Crack in Time's: the launcher's own (updates, launcher.ini).
    pub fn r(&self) -> &Store {
        &self.games[0]
    }
    pub fn rm(&mut self) -> &mut Store {
        &mut self.games[0]
    }

    pub fn is_home(&self) -> bool {
        self.scr.look == Look::Home
    }

    /// Puts game `n` on screen; what was said about the last one goes.
    pub fn show_game(&mut self, n: usize) {
        if n == self.cur {
            return;
        }
        self.cur = n;
        self.setup_open = None;
        self.added.clear();
        self.trouble = None;
        self.disc_keys.clear();
        self.locked_image = None;
    }

    /// Glides the ship to `at`, or puts it there at once.
    fn fly(&mut self, at: f32) {
        if (self.glide.1 - at).abs() < 0.000_5 {
            return;
        }
        let from = if self.r().ini.get_or("animations", "1") == "0" {
            at
        } else {
            self.shown
        };
        self.glide = (from, at, Instant::now());
    }

    /// Puts the ship where it is going, for a picture.
    pub const fn settle(&mut self) {
        self.shown = self.glide.1;
    }

    /// Something on screen is on its way somewhere: draw the next frame soon.
    pub fn moving(&self) -> bool {
        (self.shown - self.glide.1).abs() > f32::EPSILON
            || (self.scroll - self.scroll_to).abs() > f32::EPSILON
            || !self.dropped.is_empty()
    }

    /// Moves the ship along its glide; true while it is still going.
    fn glide_step(&mut self) -> bool {
        const GLIDE: f32 = 0.4;
        let (from, to, since) = self.glide;
        let t = (since.elapsed().as_secs_f32() / GLIDE).min(1.0);
        let eased = (1.0 - t).mul_add(-(1.0 - t) * (1.0 - t), 1.0);
        let at = (to - from).mul_add(eased, from);
        let moved = (at - self.shown).abs() > f32::EPSILON;
        self.shown = at;
        moved
    }

    pub fn set_screen(&mut self, build: Act) {
        build(self);
        self.scr.build = Some(build);
        self.fly(self.scr.at);
        let n = self.scr.items.len();
        self.focus = (0..n)
            .find(|&i| self.scr.items[i].focusable() && self.scr.items[i].enabled)
            .or_else(|| (0..n).find(|&i| self.scr.items[i].focusable()))
            .unwrap_or(n) as i32;
        // The next step.
        if let Some(i) = (0..n).find(|&i| self.scr.items[i].accent && self.scr.items[i].focusable())
        {
            self.focus = i as i32;
        }
        self.scroll = 0.0;
        self.scroll_to = 0.0;
        self.follow_focus = true;
    }

    pub fn go(&mut self, f: fn(&mut Self)) {
        self.set_screen(Rc::new(f));
    }

    pub fn refresh(&mut self) {
        let Some(build) = self.scr.build.clone() else {
            return;
        };
        let f = self.focus;
        build(self);
        self.scr.build = Some(build);
        self.fly(self.scr.at);
        let n = self.scr.items.len() as i32;
        self.focus = f.min(n - 1).max(0);
        while self.focus > 0 && !self.scr.items[self.focus as usize].focusable() {
            self.focus -= 1;
        }
        if !self
            .scr
            .items
            .get(self.focus as usize)
            .is_some_and(Item::focusable)
        {
            self.focus = self.scr.items.iter().position(Item::focusable).unwrap_or(0) as i32;
        }
    }

    pub fn message(&mut self, title: impl Into<String>, text: impl Into<String>) {
        self.ov = Overlay {
            ty: OvType::Message,
            title: title.into(),
            text: text.into(),
            yes: "OK".into(),
            ..Overlay::default()
        };
    }

    /// Cancel is focused first: nothing happens by accident.
    pub fn confirm(
        &mut self,
        title: impl Into<String>,
        text: impl Into<String>,
        yes: impl Into<String>,
        f: impl Fn(&mut Self) + 'static,
    ) {
        self.ov = Overlay {
            ty: OvType::Confirm,
            title: title.into(),
            text: text.into(),
            yes: yes.into(),
            no: "Cancel".into(),
            on_yes: Some(Rc::new(f)),
            focus: 1,
            ..Overlay::default()
        };
    }

    /// A job off the window's thread on a copy of the game's store, with the progress overlay;
    /// `done` runs back on the window's thread with the store handed back.
    pub fn run_task<T: Send + 'static>(
        &mut self,
        title: impl Into<String>,
        f: impl FnOnce(&mut Store, &Progress) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T) + 'static,
    ) {
        let game = self.cur;
        self.run_task_on(game, title, f, done);
    }

    /// A long job on the whole window: `note` says what happens if the player leaves it.
    pub fn run_work<T: Send + 'static>(
        &mut self,
        title: impl Into<String>,
        note: impl Into<String>,
        f: impl FnOnce(&mut Store, &Progress) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T) + 'static,
    ) {
        if self.task.is_some() {
            return;
        }
        self.run_task(title, f, done);
        self.ov.work = true;
        self.ov.text = note.into();
        self.eta = None;
        self.details = false;
        self.working = None;
        self.update_working();
    }

    /// What the Working screen shows now; true when it changed.
    fn update_working(&mut self) -> bool {
        let Some(t) = self.task.as_ref().filter(|_| self.ov.work) else {
            return false;
        };
        let (d, total) = t.p.get();
        let at = (total > 0).then(|| (d as f64 / total as f64).min(1.0));
        let line = t.p.line();
        let (step, log) = line.split_once('\n').unwrap_or((&line, ""));
        let now = Instant::now();
        let mut left = String::new();
        if t.p.uneven() {
            self.eta = None;
        } else if let Some(at) = at {
            let (since, from) = *self.eta.get_or_insert((now, at));
            let (ran, did) = (now.duration_since(since).as_secs_f64(), at - from);
            // Too early to tell: say nothing instead of a wild guess.
            if ran > 20.0 && did > 0.02 {
                left = time_left(ran / did * (1.0 - at));
            }
        }
        let w = Working {
            sun: at.map_or_else(|| "Starting".into(), |a| format!("{}%", (a * 100.0) as u32)),
            step: match t.p.unit() {
                crate::util::Unit::Bytes if total > 0 => format!(
                    "{} of {}",
                    crate::util::format_size(d),
                    crate::util::format_size(total)
                ),
                _ => step.to_string(),
            },
            left,
            at: at.map(|a| a as f32),
            log: log.to_string(),
            stopping: t.p.cancelled(),
        };
        self.fly(at.unwrap_or(0.0) as f32);
        let changed = self.working.as_ref() != Some(&w);
        self.working = Some(w);
        changed
    }

    pub fn run_task_on<T: Send + 'static>(
        &mut self,
        game: usize,
        title: impl Into<String>,
        f: impl FnOnce(&mut Store, &Progress) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T) + 'static,
    ) {
        if self.task.is_some() {
            return;
        }
        let p = Arc::new(Progress::default());
        let (tx, rx) = channel();
        let mut store = self.games[game].clone();
        // A job may change the saves a sync beside the window reads.
        let sync = self.sync.job.take();
        let pw = p.clone();
        std::thread::spawn(move || {
            if let Some(sync) = sync {
                sync.finish();
            }
            let r: Box<dyn Any + Send> = Box::new(f(&mut store, &pw));
            let _ = tx.send((store, r));
        });
        self.ov = Overlay {
            ty: OvType::Progress,
            title: title.into(),
            no: "Cancel".into(),
            ..Overlay::default()
        };
        self.task = Some(Task {
            p,
            rx,
            done: Some(Box::new(move |a: &mut Self, r: Box<dyn Any + Send>| {
                if let Ok(r) = r.downcast::<T>() {
                    done(a, *r);
                }
            })),
            game,
        });
    }

    pub fn done_or_error(&mut self, ok_title: &str, r: Outcome) {
        match r {
            Ok(text) => self.message(ok_title, text),
            Err(e) => self.message("Could not finish", e),
        }
        self.refresh();
    }

    // ---- the game process ---------------------------------------------------------------------

    /// A game runs, started by this launcher or by one that closed since.
    pub fn playing(&self) -> bool {
        self.playing_game().is_some()
    }

    /// Which one. Only one runs at a time.
    pub fn playing_game(&self) -> Option<usize> {
        self.game.as_ref().map(|r| r.game).or_else(|| {
            self.games
                .iter()
                .position(|s| crate::playing::running(&s.playing_lock()))
        })
    }

    pub fn start_game(&mut self, benchmark: bool) {
        if self.game.is_some() {
            return;
        }
        if let Some(other) = self.playing_game().filter(|n| *n != self.cur) {
            self.message(
                format!("{} is open", self.games[other].prof.name),
                "One game runs at a time. Close it first.",
            );
            return;
        }
        if self.playing() {
            self.confirm(
                "The game is already open",
                "Two games at once would write to the same saves.",
                "Play anyway",
                move |a| a.start_game_now(benchmark),
            );
            return;
        }
        self.start_game_now(benchmark);
    }

    fn start_game_now(&mut self, benchmark: bool) {
        sync_ui::before_play(self, benchmark, move |a| a.launch_game(benchmark));
    }

    fn launch_game(&mut self, benchmark: bool) {
        // The controller goes to the game: reading it here would compete with it.
        self.pad = None;
        match self.sm().launch(false, benchmark) {
            Err(r) => {
                self.trouble = Some(Trouble::new("The game didn't start", r));
                self.go(home);
            }
            Ok(child) => {
                self.trouble = None;
                self.game = Some(GameRun {
                    game: self.cur,
                    child,
                    start: Instant::now(),
                    stopped: false,
                    benchmark,
                });
                // `minimize`, the default until 1.0.4, now closes too (`tick`).
                let w = self.s().ini.get_or("while_playing", "close");
                if direct::game_started(self) {
                    // Out of sight, until the game ends.
                } else if w == "hide" {
                    self.win.push(WinReq::Hide);
                } else if w != "stay" {
                    self.win.push(WinReq::Minimize);
                }
                self.refresh();
            }
        }
    }

    pub fn play(&mut self) {
        self.start_game(false);
    }

    pub fn stop_game(&mut self) {
        self.confirm(
            "Stop the game?",
            "Unsaved progress is lost.",
            "Stop it",
            |a| {
                if let Some(g) = a.game.as_mut() {
                    g.stopped = true;
                    let _ = g.child.kill();
                } else if a.playing() {
                    // A launcher that closed since started it.
                    crate::sys::stop_programs_under(&a.s().builds_dir());
                }
            },
        );
    }

    fn game_exited(&mut self, code: u32, run: &GameRun) {
        let on_list = self.scr.games;
        self.show_game(run.game);
        self.sm().collect_log();
        let secs = run.start.elapsed().as_secs();
        let log = read_text(&self.s().log(), 1 << 12);
        self.trouble = trouble(code, run.stopped, secs, &log, crate::sys::cpu_has_avx2());
        if !direct::game_ended(self) {
            self.win.push(WinReq::Restore);
        }
        // What went wrong is said on the game's own page.
        if self.is_home() || (on_list && self.trouble.is_some()) {
            self.go(home);
        } else {
            self.refresh();
        }
        if run.benchmark {
            let f = self.s().bench_result.clone();
            let text = read_text(&f, 1 << 20);
            let _ = std::fs::remove_file(&f); // shown once, then gone
            let text = text.trim_end_matches(['\r', '\n']).to_string();
            self.message(
                "Benchmark",
                if text.is_empty() {
                    "No result: the run did not finish. Help > Logs has the game's log.".to_string()
                } else {
                    text
                },
            );
        }
    }

    // ---- updates ------------------------------------------------------------------------------

    pub fn remember_release(&mut self, rel: ReleaseInfo) {
        self.up.ready = screens::release_newer(self, &rel.tag);
        self.up.bad = false;
        self.up.status = if self.up.ready {
            format!("{} is available.", rel.name)
        } else if compare_versions(&rel.tag, "0").is_lt() {
            format!(
                "The newest release ({}) has no version number in its tag, so it cannot be compared.",
                rel.tag
            )
        } else {
            "You have the newest release.".into()
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let r = self.rm();
        r.ini.put("update_last_check", &now.to_string());
        r.ini.put("update_seen", &rel.tag);
        r.ini.save();
        self.up.rel = Some(rel);
    }

    /// When the launcher opens: one question to GitHub, and a newer release is offered at
    /// once. Off line or refused: nothing happens, nothing is shown.
    pub fn quiet_update_check(&mut self) {
        if self.r().ini.get_or("check_updates", "1") == "0" {
            return;
        }
        let seen = trim(&self.r().ini.get("update_seen")).to_string();
        if !seen.is_empty() && screens::release_newer(self, &seen) {
            self.up.ready = true;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            if let Ok(rel) = fetch_latest_release() {
                let _ = tx.send(rel);
            }
        });
        self.up.quiet = Some(rx);
    }

    fn quiet_update_arrived(&mut self, rel: ReleaseInfo) {
        self.remember_release(rel);
        if self.task.is_none()
            && (self.is_home()
                || self.scr.games
                || self.scr.title == "Updates"
                || self.scr.title == "Help")
        {
            self.refresh();
        }
        let Some(r) = self.up.rel.clone() else { return };
        let inst = self.r().installed_release(crate::profile::LAUNCHER_VERSION);
        let finish = self.up.ready && compare_versions(&r.tag, &inst).is_eq();
        if self.up.ready
            && !self.up.asked
            && self.task.is_none()
            && self.game.is_none()
            && !r.url.is_empty()
            && !(finish && self.r().ini.get("u120_finish_offered") == r.tag)
        {
            self.up.asked = true;
            if finish {
                let rm = self.rm();
                rm.ini.put("u120_finish_offered", &r.tag);
                rm.ini.save();
            }
            let mut text = String::new();
            if finish {
                text = format!(
                    "The launcher you updated from could not install the update 1.20 build. Download {} once more to put it in.\n\n",
                    r.name
                );
            }
            if !r.notes.is_empty() {
                text += &r.notes;
                text += "\n\n";
            }
            text += "Download it now";
            if r.size > 0 {
                text += &format!(" ({})", crate::util::format_size(r.size));
            }
            text +=
                "? You confirm again before anything is installed; your saves are backed up first.";
            let title = if finish {
                format!("Finish the update: {}", r.name)
            } else {
                format!("Update available: {}", r.name)
            };
            self.confirm(title, text, "Download", move |a| {
                screens::download_update(a, r.clone());
            });
        }
    }

    // ---- input --------------------------------------------------------------------------------

    fn move_focus(&mut self, d: i32) {
        let n = self.scr.items.len() as i32;
        let mut f = self.focus;
        for _ in 0..n {
            f += d;
            if f < 0 || f >= n {
                return;
            }
            if self.scr.items[f as usize].focusable() {
                self.focus = f;
                return;
            }
        }
    }

    /// The nearest item in a direction: what the arrows, the d-pad and the stick move to.
    fn move_towards(&mut self, dx: f32, dy: f32) {
        self.layout();
        let mid = |r: &Rect| (f32::midpoint(r.l, r.r), f32::midpoint(r.t, r.b));
        let Some(from) = self.scr.items.get(self.focus as usize).map(|i| i.rc) else {
            return;
        };
        let (fx, fy) = mid(&from);
        let best = self
            .scr
            .items
            .iter()
            .enumerate()
            .filter(|(n, i)| *n as i32 != self.focus && i.focusable())
            .filter_map(|(n, i)| {
                let (x, y) = mid(&i.rc);
                // Up and down: the edges must not overlap, so a wide row under a pill counts.
                let (along, across) = if dy == 0.0 {
                    let beside = i.rc.t < from.b && i.rc.b > from.t;
                    ((x - fx) * dx, if beside { 0.0 } else { (y - fy).abs() })
                } else {
                    let gap = if dy > 0.0 {
                        i.rc.t - from.b
                    } else {
                        from.t - i.rc.b
                    };
                    if gap < -4.0 {
                        return None;
                    }
                    let over = i.rc.l < from.r && i.rc.r > from.l;
                    (gap + 5.0, if over { 0.0 } else { (x - fx).abs() })
                };
                (along > 1.0).then_some((along + 2.0 * across, n))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, n)) = best {
            self.focus = n as i32;
        }
    }

    fn activate(&mut self) {
        let Some(it) = usize::try_from(self.focus)
            .ok()
            .and_then(|i| self.scr.items.get(i))
        else {
            return;
        };
        if !it.enabled {
            return;
        }
        if let Some(f) = it.act.clone() {
            f(self);
        }
    }

    fn change(&mut self, d: i32) {
        let Some(it) = usize::try_from(self.focus)
            .ok()
            .and_then(|i| self.scr.items.get(i))
        else {
            return;
        };
        if it.kind == Kind::Option
            && it.enabled
            && let Some(f) = it.change.clone()
        {
            f(self, d);
        }
    }

    fn go_back(&mut self) {
        if let Some(f) = self.scr.back.clone() {
            f(self);
        }
    }

    fn stop_task(&self) {
        if let Some(t) = &self.task {
            t.p.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn overlay_key(&mut self, k: Key) {
        match self.ov.ty {
            OvType::Progress => match k {
                Key::Left | Key::Right | Key::Tab if self.ov.work => self.ov.focus ^= 1,
                Key::Enter if self.ov.focus == 1 => self.details = !self.details,
                // Esc doesn't stop hours of work by accident.
                Key::Enter => self.stop_task(),
                Key::Esc if !self.ov.work => self.stop_task(),
                _ => {}
            },
            OvType::Confirm => match k {
                Key::Left | Key::Right | Key::Tab => self.ov.focus ^= 1,
                Key::Esc => self.ov = Overlay::default(),
                Key::Enter => {
                    let yes = self.ov.focus == 0;
                    let f = self.ov.on_yes.take();
                    self.ov = Overlay::default();
                    if yes && let Some(f) = f {
                        f(self);
                    }
                }
                _ => {}
            },
            OvType::Message => {
                if matches!(k, Key::Enter | Key::Esc) {
                    let f = self.ov.on_yes.take();
                    self.ov = Overlay::default();
                    if let Some(f) = f {
                        f(self);
                    }
                }
            }
            OvType::Capture if k == Key::Esc => self.end_capture(),
            OvType::Capture | OvType::None => {}
        }
    }

    pub fn key(&mut self, k: Key) {
        if self.ov.ty != OvType::None {
            self.overlay_key(k);
            return;
        }
        if matches!(k, Key::Up | Key::Down | Key::PageUp | Key::PageDown) {
            // After the wheel: start from the first (or last) row on screen, not one scrolled away.
            if !self.follow_focus
                && !self
                    .scr
                    .items
                    .get(self.focus as usize)
                    .is_some_and(|i| self.in_view(i))
            {
                let rc = self.viewport();
                let up = matches!(k, Key::Up | Key::PageUp);
                let n = self.scr.items.len();
                for m in 0..n {
                    let i = if up { n - 1 - m } else { m };
                    let f = self.scr.items[i].rc;
                    if self.scr.items[i].focusable() && f.t >= rc.t - 1.0 && f.b <= rc.b + 1.0 {
                        self.focus = i as i32;
                        break;
                    }
                }
                self.follow_focus = true;
                return;
            }
            self.follow_focus = true;
        }
        match k {
            Key::Up => self.move_towards(0.0, -1.0),
            Key::Down => self.move_towards(0.0, 1.0),
            Key::Left | Key::Right => {
                let d = if k == Key::Left { -1 } else { 1 };
                if self
                    .scr
                    .items
                    .get(self.focus as usize)
                    .is_some_and(|i| i.kind == Kind::Option)
                {
                    self.change(d);
                } else {
                    self.follow_focus = true;
                    self.move_towards(d as f32, 0.0);
                }
            }
            Key::Enter => self.activate(),
            Key::Esc => self.go_back(),
            Key::PageUp => (0..6).for_each(|_| self.move_focus(-1)),
            Key::PageDown => (0..6).for_each(|_| self.move_focus(1)),
            Key::Home => {
                self.follow_focus = true;
                self.focus = 0;
                self.move_focus(1);
                self.move_focus(-1);
            }
            Key::End => {
                self.follow_focus = true;
                self.focus = self.scr.items.len() as i32 - 1;
                self.move_focus(-1);
                self.move_focus(1);
            }
            Key::Tab => self.move_focus(1),
        }
    }

    /// A controller button went down: its SDL name by position ("a" the bottom face button).
    pub fn pad_button(&mut self, name: &str) {
        if !self.focused {
            return;
        }
        self.pad_used = true;
        if self.captured(name, true) {
            return;
        }
        match name {
            "dpup" => self.key(Key::Up),
            "dpdown" => self.key(Key::Down),
            "dpleft" => self.key(Key::Left),
            "dpright" => self.key(Key::Right),
            "a" => self.key(Key::Enter),
            "b" => self.key(Key::Esc),
            "start"
                if self.ov.ty == OvType::None
                    && self.scr.build.is_some()
                    && !self.scr.games
                    && self.game.is_none()
                    && self.s().game().ok
                    && self.s().current_build().version != 0 =>
            {
                self.play();
            }
            _ => {}
        }
    }

    pub fn hit_item(&self, x: f32, y: f32) -> i32 {
        self.scr
            .items
            .iter()
            .position(|i| i.focusable() && i.rc.contains(x, y) && self.in_view(i))
            .map_or(-1, |i| i as i32)
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) {
        if self.ov.ty == OvType::Confirm || (self.ov.ty == OvType::Progress && self.ov.work) {
            for k in 0..2 {
                if self.ov.btn[k].contains(x, y) {
                    self.ov.focus = k;
                }
            }
            return;
        }
        if self.ov.ty != OvType::None {
            return;
        }
        let i = self.hit_item(x, y);
        if i >= 0 && i != self.hover {
            self.hover = i;
            if self.focus != i {
                self.focus = i;
                self.follow_focus = false;
            }
        }
        if i < 0 {
            self.hover = -1;
        }
    }

    pub fn left_click(&mut self, x: f32, y: f32) {
        match self.ov.ty {
            OvType::Progress => {
                if self.ov.btn[0].contains(x, y) {
                    self.stop_task();
                } else if self.ov.work && self.ov.btn[1].contains(x, y) {
                    self.details = !self.details;
                }
                return;
            }
            OvType::Message => {
                if self.ov.btn[0].contains(x, y) {
                    self.overlay_key(Key::Enter);
                }
                return;
            }
            OvType::Confirm => {
                for k in 0..2 {
                    if self.ov.btn[k].contains(x, y) {
                        self.ov.focus = k;
                        self.overlay_key(Key::Enter);
                        return;
                    }
                }
                return;
            }
            OvType::Capture => return,
            OvType::None => {}
        }
        if self.back_hint.contains(x, y) {
            self.go_back();
            return;
        }
        let i = self.hit_item(x, y);
        if i < 0 {
            return;
        }
        self.focus = i;
        let it = &self.scr.items[i as usize];
        if it.kind == Kind::Option && it.change.is_some() {
            self.change(1); // a click steps to the next value
        } else {
            self.activate();
        }
    }

    pub fn right_click(&mut self) {
        if self.ov.ty == OvType::None {
            self.go_back();
        }
    }

    /// A file or folder dropped on the window.
    pub fn drop_file(&mut self, p: PathBuf) {
        self.dropped.push(p);
        self.dropped_at = Instant::now();
    }

    pub fn wheel(&mut self, notches: f32) {
        if self.ov.ty == OvType::None {
            // layout() keeps it within the list.
            self.follow_focus = false;
            self.hover = -1;
            self.scroll_to = (self.scroll_to - notches * 90.0).max(0.0);
        }
    }

    /// The window wants to close: a job on screen stops first (an import or a build keeps what
    /// it has done), then the window closes by itself.
    pub fn close_requested(&mut self) -> bool {
        if let Some(t) = &self.task {
            t.p.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            self.closing = true;
            return false;
        }
        !sync_ui::hold_close(self)
    }

    // ---- the tick -----------------------------------------------------------------------------

    /// Now and then (window.rs says how often): finished jobs, the game ending, the capture timing out, the test script,
    /// the update check's answer, the shader offer. True when the frame should be drawn.
    pub fn tick(&mut self) -> bool {
        if let Some(t) = &self.task
            && let Ok((store, r)) = t.rx.try_recv()
        {
            let mut t = self.task.take().expect("task");
            self.changed = true;
            self.working = None;
            self.games[t.game] = store;
            self.ov = Overlay::default();
            match t.done.take() {
                Some(done) => done(self, r),
                None => self.refresh(),
            }
            if std::mem::take(&mut self.closing) {
                self.win.push(WinReq::Quit);
            }
        }
        if let Some(run) = self.game.as_mut()
            && let Ok(Some(st)) = run.child.try_wait()
        {
            let code = if run.stopped { 1 } else { exit_code(st) };
            let run = self.game.take().expect("game");
            self.changed = true;
            self.game_exited(code, &run);
            sync_ui::game_ended(self);
        }
        // One started by a launcher that closed: Home follows when it starts or ends.
        if self.game.is_none() && self.elsewhere.1.elapsed() > Duration::from_secs(1) {
            let now = self.playing();
            if std::mem::replace(&mut self.elsewhere, (now, Instant::now())).0 != now {
                self.refresh();
                self.changed = true;
            }
        }
        // The game is on its way, so nothing is left to do here. A test script goes on, and a
        // benchmark's result is shown.
        if let Some(run) = &self.game
            && !run.benchmark
            && run.start.elapsed() > STARTED
            && self.task.is_none()
            && self.script.is_none()
            && self.direct.is_none()
            && !matches!(
                self.s().ini.get_or("while_playing", "close").as_str(),
                "hide" | "stay"
            )
        {
            self.win.push(WinReq::Quit);
        }
        if let Some(rx) = &self.up.quiet
            && let Ok(rel) = rx.try_recv()
        {
            self.up.quiet = None;
            self.changed = true;
            self.quiet_update_arrived(rel);
        }
        if sync_ui::tick(self) {
            self.win.push(WinReq::Quit);
        }
        direct::tick(self);
        self.script_poll();
        // The screens that say which games can be built.
        if self.ov.ty == OvType::None
            && (self.scr.games || matches!(self.scr.look, Look::Home | Look::Setup))
            && crate::build_step::kit_news()
        {
            self.refresh();
            self.changed = true;
        }
        let mut draw = std::mem::take(&mut self.changed) | get_ui::tick(self);
        // Files dropped together arrive one by one.
        if !self.dropped.is_empty()
            && self.dropped_at.elapsed() > Duration::from_millis(250)
            && self.ov.ty == OvType::None
            && self.game.is_none()
        {
            let files = std::mem::take(&mut self.dropped);
            setup_ui::add_files(self, files);
            draw = true;
        }
        if crate::sys::dialogs_missing() {
            self.message(
                "No file window",
                "This system has no program that shows one. Install xdg-desktop-portal or zenity, or drop your files on this window.",
            );
            draw = true;
        }
        // Apple's installer runs beside the launcher: go on by itself once it is done.
        if self.waiting_for_apple && self.apple_at.elapsed() > Duration::from_secs(2) {
            self.apple_at = Instant::now();
            if crate::sys::system_tools() {
                self.waiting_for_apple = false;
                self.refresh();
                draw = true;
            }
        }
        if let Some(run) = &self.game {
            // "Playing for 12 min", without drawing in between.
            let m = run.start.elapsed().as_secs() / 60;
            if m != self.minute {
                self.minute = m;
                self.refresh();
                draw = true;
            }
        }
        if self.ov.ty == OvType::Progress && self.drawn_at.elapsed() > Duration::from_millis(150) {
            self.drawn_at = Instant::now();
            draw |= !self.ov.work || self.update_working();
        }
        if self.capture.is_some() && self.drawn_at.elapsed() > Duration::from_millis(250) {
            self.drawn_at = Instant::now();
            draw = true;
            if self.capture_over() {
                self.end_capture();
            }
        }
        draw |= self.glide_step();
        draw || (self.scroll - self.scroll_to).abs() > f32::EPSILON
    }

    /// Eases the scroll toward its target by time, then draws everything.
    pub fn frame(&mut self) {
        let dt = self.last_frame.elapsed().as_secs_f32().min(0.1);
        self.last_frame = Instant::now();
        if (self.scroll - self.scroll_to).abs() > f32::EPSILON {
            self.scroll += (self.scroll_to - self.scroll) * (1.0 - (-dt * 16.0).exp());
            if (self.scroll_to - self.scroll).abs() < 0.5 {
                self.scroll = self.scroll_to;
            }
        }
        self.draw_frame();
    }

    // ---- test hook ----------------------------------------------------------------------------
    // APH_LAUNCHER_SCRIPT=<file>: one command per line, consumed one at a time: key
    // UP|DOWN|LEFT|RIGHT|ENTER|ESC|HOME|END|TAB, pick <path> (the next file or folder dialog
    // answers that), drop <path>, step <name> (opens a set-up step), shot <file.png>, wait <ms>,
    // quit. A job on screen holds the script until it ends, except for
    // lines that start with `!`, which run during it (`!shot`, `!wait`, `!key ESC`, `!quit`).
    fn script_poll(&mut self) {
        let busy = self.task.is_some();
        let Some(s) = &mut self.script else { return };
        if Instant::now() < s.next {
            return;
        }
        s.next = Instant::now() + Duration::from_millis(60);
        let t = read_text(&s.path, 1 << 20);
        if t.is_empty() {
            return;
        }
        let (line, rest) = t.split_once('\n').unwrap_or((&t, ""));
        let line = match trim(line).strip_prefix('!') {
            Some(l) => l.to_string(),
            None if busy => return,
            None => trim(line).to_string(),
        };
        write_text_atomic(&s.path, rest);
        let (cmd, arg) = line
            .split_once(' ')
            .map_or((line.as_str(), ""), |(c, a)| (c, trim(a)));
        let arg = arg.to_string();
        match cmd {
            "key" => match key_named(&arg) {
                Some(k) => self.key(k),
                None => not_understood(&line),
            },
            "drop" => self.drop_file(PathBuf::from(arg)),
            "step" => match setup_ui::step_named(&arg) {
                Some(s) => self.setup_open = Some(s),
                None => not_understood(&line),
            },
            "pick" => crate::sys::queue_pick(PathBuf::from(arg)),
            "shot" => {
                self.update_working();
                self.settle();
                self.draw_frame();
                match self.g.png().map(|png| std::fs::write(&arg, png)) {
                    Some(Ok(())) => {}
                    Some(Err(e)) => eprintln!("script: {arg}: {e}"),
                    None => eprintln!("script: no picture for {arg}"),
                }
            }
            "wait" => match (arg.parse(), &mut self.script) {
                (Ok(ms), Some(s)) => s.next = Instant::now() + Duration::from_millis(ms),
                _ => not_understood(&line),
            },
            "quit" => self.win.push(WinReq::Quit),
            "" => {}
            _ => not_understood(&line),
        }
    }
}

/// A script's key by name, in any case ("Enter" is ENTER).
fn key_named(name: &str) -> Option<Key> {
    const KEYS: [(&str, Key); 9] = [
        ("UP", Key::Up),
        ("DOWN", Key::Down),
        ("LEFT", Key::Left),
        ("RIGHT", Key::Right),
        ("ENTER", Key::Enter),
        ("ESC", Key::Esc),
        ("HOME", Key::Home),
        ("END", Key::End),
        ("TAB", Key::Tab),
    ];
    KEYS.iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|&(_, k)| k)
}

/// A script line that does nothing is said, or a test goes on as if it had worked.
fn not_understood(line: &str) {
    eprintln!("script: not understood: {line}");
}

/// "About 25 minutes left", from a guess in seconds.
fn time_left(secs: f64) -> String {
    let m = (secs / 60.0).ceil() as u64;
    match m {
        0 | 1 => "About a minute left".into(),
        2..=9 => format!("About {m} minutes left"),
        10..=89 => format!("About {} minutes left", (m + 2) / 5 * 5),
        _ => format!("About {} hours left", (m + 30) / 60),
    }
}

/// What went wrong with the last game, for Home.
#[derive(Debug, PartialEq, Eq)]
pub struct Trouble {
    pub title: String,
    pub why: String,
    /// Building the game again on this computer puts it right.
    pub rebuild: bool,
}

impl Trouble {
    fn new(title: &str, why: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            why: why.into(),
            rebuild: false,
        }
    }
}

/// What Home says after the game ended badly; `None` after a normal end or Stop the game.
/// `log`: the start of the game's log, `avx2`: this processor has it.
fn trouble(code: u32, stopped: bool, secs: u64, log: &str, avx2: bool) -> Option<Trouble> {
    const NEEDS_AVX2: u32 = 2401;
    const NEEDS_SSE42: u32 = 2402;
    if code == 0 || stopped {
        return None;
    }
    // The game's own check (crates/engine cpu_check.rs) says why in the log. On Windows it runs
    // before there is a log, and says it by its exit code (boot/entry.rs).
    let refused = |what: &str| log.contains(&format!("This build needs a CPU with {what}"));
    if code == NEEDS_SSE42 || refused("SSE4.2") {
        return Some(Trouble::new(
            "This computer can't run the game",
            "Its processor lacks SSE4.2, which the game needs (Intel Core i from 2008, or AMD FX, and newer).",
        ));
    }
    // An illegal instruction: Windows' code for one, and Linux's signal 4.
    let illegal = matches!(code, 0xC000_001D | 132);
    if code == NEEDS_AVX2 || refused("AVX2") || (illegal && !avx2) {
        return Some(Trouble {
            rebuild: true,
            ..Trouble::new(
                "The game was built for a newer processor",
                "This computer's processor can't run this build. Build the game again here, and it is made for this one.",
            )
        });
    }
    Some(if secs < 15 {
        Trouble::new(
            "The game didn't start",
            "Try again. If it keeps happening, the log says why: send it with a report.",
        )
    } else {
        Trouble::new(
            "The game closed unexpectedly",
            "Your saves are safe up to the last time it saved. If it keeps happening, send the log with a report.",
        )
    })
}

/// A process's exit code as the launcher reports it: Windows' own; elsewhere the status, or
/// 128 + the signal that ended it.
fn exit_code(st: std::process::ExitStatus) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = st.signal() {
            return 128 + sig as u32;
        }
    }
    st.code().map_or(1, |c| c as u32)
}

/// A progress overlay with no job behind it (the snapshot run).
pub fn show_progress(a: &mut App, title: &str, line: &str, done: u64, total: u64) {
    let p = Arc::new(Progress::default());
    p.set(done, total);
    p.set_line(line);
    let (_tx, rx) = channel();
    a.ov = Overlay {
        ty: OvType::Progress,
        title: title.into(),
        text: LEAVE_IT.into(),
        work: true,
        ..Overlay::default()
    };
    a.task = Some(Task {
        p,
        rx,
        done: None,
        game: a.cur,
    });
    a.update_working();
    a.settle();
}

#[cfg(test)]
mod trouble_tests {
    use super::trouble;

    #[test]
    fn says_what_the_processor_lacks_only_when_it_does() {
        let t = |code, secs, log, avx2| trouble(code, false, secs, log, avx2).unwrap();
        let avx2 = "This build needs a CPU with AVX2, FMA and BMI2 (Intel Haswell";
        // Linux: the game's check, in the log. Windows: its exit code.
        assert!(t(1, 0, avx2, false).rebuild);
        assert!(t(2401, 9, "", false).rebuild);
        assert!(!t(2402, 9, "", false).rebuild);
        assert!(t(0xC000_001D, 60, "[boot]", false).rebuild);
        // Nothing to build again for: the processor is too old for any build.
        let old = t(
            1,
            0,
            "This build needs a CPU with SSE4.2 (Intel Core i",
            false,
        );
        assert!(!old.rebuild && old.why.contains("SSE4.2"));
        // An ordinary crash, on an old processor and on a new one.
        assert_eq!(
            t(1, 60, "[boot]", false).title,
            "The game closed unexpectedly"
        );
        assert_eq!(t(1, 2, "", true).title, "The game didn't start");
        assert_eq!(
            t(0xC000_001D, 60, "[boot]", true).title,
            "The game closed unexpectedly"
        );
        assert_eq!(trouble(0, false, 60, avx2, false), None);
        assert_eq!(trouble(137, true, 60, "", false), None);
    }
}

#[cfg(test)]
mod script_tests {
    use super::*;

    #[test]
    fn keys_are_known_in_any_case_and_others_are_not() {
        assert!(matches!(key_named("ENTER"), Some(Key::Enter)));
        assert!(matches!(key_named("Enter"), Some(Key::Enter)));
        assert!(matches!(key_named("esc"), Some(Key::Esc)));
        assert!(key_named("Escape").is_none());
        assert!(key_named("").is_none());
    }
}
