//! Getting the update, from the button to the files in place: what Android's `UpdateJob`
//! (`GetUpdate.kt`) does, for the iPhone and iPad app.
//!
//! What is downloaded stays in the job's folder until the update is in place, so stopping, closing
//! the app or losing the connection costs nothing. A note in there says it was under way, and the
//! app carries on when it is next open. iOS stops an app that isn't on screen in the middle of
//! whatever it does and takes its connections: to the job that is a lost connection ([`Pulse`]),
//! never a failure to show the player.

use crate::End;
use game_prep::{Error, words};
use std::cell::{Cell, RefCell};
use std::fs;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

const DAY_MS: u64 = 86_400_000;
/// How long it waits for a connection, in seconds the app is running.
const PATIENCE: u32 = 600;

const STARTING: &str = "Starting";
const FOR_NETWORK: &str = "Waiting for a connection. It carries on by itself";
const FOR_WIFI: &str = "Waiting for Wi-Fi. To use mobile data, stop and then carry on";
const BROKEN: &str =
    "Something went wrong while getting the update. Try again, or add the files yourself.";
const NOT_PUT: &str =
    "The update is downloaded, but it couldn't be put in place. Restart the device and try again.";
const NO_ROOM: &str = "The app's storage can't be written to. Free some space, then try again.";

/// The connection the phone has now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Network {
    Off,
    /// It may cost money: mobile data, or another phone's.
    Costly,
    Free,
}

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    Off,
    /// `part`: 0 to 1.
    Going {
        line: String,
        part: f64,
    },
    /// GitHub asked for a pause until then, in milliseconds since 1970.
    Waiting(u64),
    /// The player's own Stop.
    Stopped,
    /// Doing it again can help.
    Failed(String),
    /// Only a newer Aphelion, or adding the files by hand, is left.
    ByHand(String),
    Done,
}

/// What an app that was just opened has to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Next {
    Nothing,
    /// Ask again then, in milliseconds since 1970.
    Wait(u64),
    CarryOn {
        any_network: bool,
    },
}

/// The phone's side of the job.
pub trait Io {
    /// [`crate::run`].
    fn run(&self, say: &mut dyn FnMut(&str, f64) -> bool) -> Result<PathBuf, End>;
    fn network(&self) -> Network;
    /// How many times the connection was lost so far.
    fn drops(&self) -> u32;
    fn pause(&self, time: Duration);
    /// Milliseconds since 1970.
    fn now(&self) -> u64;
    /// The update or its program is missing or wrong.
    fn needed(&self) -> bool;
    fn put(&self, ready: &Path) -> game_prep::Result<()>;
    /// For the screen, a few times a second at most.
    fn told(&self, line: &str, part: f64);
}

/// Notices that the app stood still: suspended, its connections are gone when it runs again.
/// Something has to call [`Pulse::beat`] every second.
pub struct Pulse {
    last: AtomicU64,
    missed: AtomicU32,
}

impl Pulse {
    const STILL_MS: u64 = 3000;

    #[must_use]
    pub const fn new(now: u64) -> Self {
        Self {
            last: AtomicU64::new(now),
            missed: AtomicU32::new(0),
        }
    }

    /// Returns how many times the app stood still so far. The wall clock tells: the others stop too.
    pub fn beat(&self, now: u64) -> u32 {
        let last = self.last.swap(now, Ordering::AcqRel);
        let missed = u32::from(now.abs_diff(last) > Self::STILL_MS);
        self.missed.fetch_add(missed, Ordering::AcqRel) + missed
    }
}

/// The one job of the process.
pub struct Job {
    work: PathBuf,
    state: Mutex<State>,
    stopped: AtomicBool,
}

impl Job {
    /// `work` is the job's own folder: it goes when the update is in place.
    #[must_use]
    pub const fn new(work: PathBuf) -> Self {
        Self {
            work,
            state: Mutex::new(State::Off),
            stopped: AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn work(&self) -> &Path {
        &self.work
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use]
    pub fn state(&self) -> State {
        self.lock().clone()
    }

    /// False when it is under way. Else it counts as under way from here, and [`Self::go`] (or
    /// [`Self::not_begun`]) has to follow.
    pub fn begin(&self) -> bool {
        let mut state = self.lock();
        if matches!(*state, State::Going { .. }) {
            return false;
        }
        self.stopped.store(false, Ordering::Release);
        *state = State::Going {
            line: STARTING.into(),
            part: 0.0,
        };
        drop(state);
        true
    }

    /// [`Self::go`] can't follow.
    pub fn not_begun(&self) {
        *self.lock() = State::Failed(BROKEN.into());
    }

    /// The player's Stop, also of a pause GitHub asked for. Under way, it ends within a moment.
    pub fn stop(&self) {
        let mut state = self.lock();
        match *state {
            State::Going { .. } => self.stopped.store(true, Ordering::Release),
            State::Waiting(_) => {
                self.forget();
                *state = State::Stopped;
            }
            _ => {}
        }
    }

    /// For an app that was just opened, or is on screen again: whether there is something to carry
    /// on with that a closed app, a lost connection or GitHub's pause cut short.
    #[must_use]
    pub fn next(&self, now: u64) -> Next {
        let mut state = self.lock();
        if matches!(*state, State::Going { .. }) {
            return Next::Nothing;
        }
        let note = fs::read_to_string(self.note()).unwrap_or_default();
        let kept = |key: &str| {
            let value = |l: &str| l.strip_prefix(key)?.strip_prefix('=')?.parse::<u64>().ok();
            note.lines().find_map(value)
        };
        let Some(any) = kept("any") else {
            return Next::Nothing;
        };
        // A clock set back must not make it wait for longer than GitHub can ask for.
        let until = kept("until").filter(|&t| t > now && t <= now.saturating_add(DAY_MS));
        let Some(until) = until else {
            return Next::CarryOn {
                any_network: any == 1,
            };
        };
        *state = State::Waiting(until);
        drop(state);
        Next::Wait(until)
    }

    /// The files came another way: what was downloaded isn't needed any more.
    pub fn tidy(&self) {
        let mut state = self.lock();
        if !matches!(*state, State::Going { .. }) {
            let _ = fs::remove_dir_all(&self.work);
            *state = State::Off;
        }
    }

    /// To the end, on a worker thread, after [`Self::begin`]. No panic comes out.
    pub fn go(&self, any_network: bool, io: &dyn Io) -> State {
        let run = Run {
            job: self,
            io,
            any_network,
            part: Cell::new(0.0),
            told: RefCell::default(),
        };
        let end = catch_unwind(AssertUnwindSafe(|| run.to_the_end())).unwrap_or_else(|_| {
            self.forget();
            Ok(State::Failed(BROKEN.into()))
        });
        let mut end = end.unwrap_or_else(|_| State::Failed(NO_ROOM.into()));
        let mut state = self.lock();
        // A Stop that came after the run last looked. The next one finds the end, not a run.
        if self.is_stopped() && matches!(end, State::Waiting(_) | State::Failed(_)) {
            self.forget();
            end = State::Stopped;
        }
        state.clone_from(&end);
        drop(state);
        end
    }

    fn note(&self) -> PathBuf {
        self.work.join("going")
    }

    fn remember(&self, any_network: bool, until: u64) -> io::Result<()> {
        fs::create_dir_all(&self.work)?;
        let any = u8::from(any_network);
        fs::write(self.note(), format!("any={any}\nuntil={until}\n"))
    }

    fn forget(&self) {
        let _ = fs::remove_file(self.note());
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

/// One go at it.
struct Run<'a> {
    job: &'a Job,
    io: &'a dyn Io,
    any_network: bool,
    part: Cell<f64>,
    /// The kind of line last told, and when.
    told: RefCell<(String, u64)>,
}

impl Run<'_> {
    fn to_the_end(&self) -> io::Result<State> {
        self.job.remember(self.any_network, 0)?;
        let mut said = words::SONY_OFFLINE.to_owned();
        let mut more = 0;
        loop {
            if !self.io.needed() {
                return Ok(self.done());
            }
            if !self.usable() && !self.connected() {
                // The note stays: the app carries on when it is next open.
                return Ok(if self.job.is_stopped() {
                    self.end(State::Stopped)
                } else {
                    State::Failed(said)
                });
            }
            let drops = self.io.drops();
            // On a connection that costs money without the player's word, it stops at once.
            let mut say = |line: &str, part: f64| self.say(line, part) && !self.unasked();
            let mut lost = false;
            match self.io.run(&mut say) {
                Ok(ready) => {
                    return Ok(match self.io.put(&ready) {
                        Ok(()) => self.done(),
                        Err(e @ Error::DiskFull) => self.end(State::Failed(e.to_string())),
                        Err(_) => self.end(State::Failed(NOT_PUT.into())),
                    });
                }
                Err(_) if self.job.is_stopped() => return Ok(self.end(State::Stopped)),
                Err(End::Wait(time)) => {
                    let time = u64::try_from(time.as_millis()).unwrap_or(DAY_MS);
                    let until = self.io.now() + time.clamp(10_000, DAY_MS);
                    self.job.remember(self.any_network, until)?;
                    return Ok(State::Waiting(until));
                }
                Err(End::ByHand(said)) => return Ok(self.end(State::ByHand(said))),
                // Not the player: the connection became one it may not use.
                Err(End::Stopped) => lost = true,
                Err(End::Again(why)) => said = why,
            }
            // The connection went: not worth a question. It can take a moment to work once it is
            // back.
            if lost || self.io.drops() != drops || !self.usable() {
                more = 3;
                if !self.connected() && !self.job.is_stopped() {
                    return Ok(State::Failed(said));
                }
            } else if more == 0 {
                return Ok(self.end(State::Failed(said)));
            } else {
                more -= 1;
                self.io.pause(Duration::from_secs(3));
            }
            if self.job.is_stopped() {
                return Ok(self.end(State::Stopped));
            }
        }
    }

    /// An ending there is nothing to carry on with after.
    fn end(&self, state: State) -> State {
        self.job.forget();
        state
    }

    fn done(&self) -> State {
        let _ = fs::remove_dir_all(&self.job.work);
        State::Done
    }

    fn unasked(&self) -> bool {
        !self.any_network && self.io.network() == Network::Costly
    }

    fn usable(&self) -> bool {
        self.io.network() != Network::Off && !self.unasked()
    }

    /// Waits for a connection that has been there for three seconds. Time the app is suspended
    /// doesn't count.
    fn connected(&self) -> bool {
        let mut there = 0;
        for _ in 0..PATIENCE {
            there = if self.usable() { there + 1 } else { 0 };
            if there > 3 {
                return true;
            }
            let line = if self.unasked() {
                FOR_WIFI
            } else {
                FOR_NETWORK
            };
            if !self.say(line, self.part.get()) {
                return false;
            }
            self.io.pause(Duration::from_secs(1));
        }
        false
    }

    /// False once the player stopped it.
    fn say(&self, line: &str, part: f64) -> bool {
        if self.job.is_stopped() {
            return false;
        }
        self.part.set(part);
        *self.job.lock() = State::Going {
            line: line.into(),
            part,
        };
        let kind = line.split(|c: char| c.is_ascii_digit()).next();
        let kind = kind.unwrap_or_default();
        let now = self.io.now();
        let mut told = self.told.borrow_mut();
        if told.0 != kind || now.abs_diff(told.1) > 200 {
            *told = (kind.into(), now);
            drop(told);
            self.io.told(line, part);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::scratch;
    use std::collections::VecDeque;

    /// What one run of the fake does.
    type Turn = Box<dyn Fn(&Fake<'_>, &mut dyn FnMut(&str, f64) -> bool) -> Result<PathBuf, End>>;

    /// A phone with a clock of its own: a pause takes no time.
    struct Fake<'a> {
        job: &'a Job,
        turns: RefCell<VecDeque<Turn>>,
        runs: Cell<u32>,
        network: Cell<Network>,
        /// The connection from this time on.
        later: Cell<Option<(u64, Network)>>,
        drops: Cell<u32>,
        now: Cell<u64>,
        /// The player stops it then.
        stop_at: Cell<u64>,
        /// Or as soon as the job asks for the time.
        stop_next: Cell<bool>,
        good: Cell<bool>,
        cant_put: Cell<bool>,
        told: RefCell<Vec<String>>,
    }

    const START: u64 = 1_800_000_000_000;

    impl<'a> Fake<'a> {
        fn new(job: &'a Job, turns: Vec<Turn>) -> Self {
            Self {
                job,
                turns: RefCell::new(turns.into()),
                runs: Cell::new(0),
                network: Cell::new(Network::Free),
                later: Cell::new(None),
                drops: Cell::new(0),
                now: Cell::new(START),
                stop_at: Cell::new(u64::MAX),
                stop_next: Cell::new(false),
                good: Cell::new(false),
                cant_put: Cell::new(false),
                told: RefCell::default(),
            }
        }
        fn go(&self, any_network: bool) -> State {
            assert!(self.job.begin());
            assert!(!self.job.begin(), "one at a time");
            let end = self.job.go(any_network, self);
            assert_eq!(self.job.state(), end);
            end
        }
    }

    impl Io for Fake<'_> {
        fn run(&self, say: &mut dyn FnMut(&str, f64) -> bool) -> Result<PathBuf, End> {
            self.runs.set(self.runs.get() + 1);
            fs::write(self.job.work.join("u.pkg.part"), b"some of it").unwrap();
            let turn = self.turns.borrow_mut().pop_front();
            turn.expect("one run too many")(self, say)
        }
        fn network(&self) -> Network {
            if let Some((_, then)) = self.later.get().filter(|l| l.0 <= self.now.get()) {
                self.network.set(then);
            }
            self.network.get()
        }
        fn drops(&self) -> u32 {
            self.drops.get()
        }
        fn pause(&self, time: Duration) {
            self.now
                .set(self.now.get() + u64::try_from(time.as_millis()).unwrap());
            if self.now.get() >= self.stop_at.get() {
                self.job.stop();
            }
        }
        fn now(&self) -> u64 {
            if self.stop_next.take() {
                self.job.stop();
            }
            self.now.get()
        }
        fn needed(&self) -> bool {
            !self.good.get()
        }
        fn put(&self, ready: &Path) -> game_prep::Result<()> {
            assert_eq!(ready, Path::new("ready"));
            if self.cant_put.get() {
                return Err(Error::WrongFile);
            }
            self.good.set(true);
            Ok(())
        }
        fn told(&self, line: &str, _: f64) {
            self.told.borrow_mut().push(line.into());
        }
    }

    fn works() -> Turn {
        Box::new(|_, say| {
            assert!(say("Downloading update 1.20, 1 of 15 MB", 0.1));
            Ok("ready".into())
        })
    }
    fn fails(end: End) -> Turn {
        Box::new(move |_, _| Err(end.clone()))
    }
    fn cut() -> End {
        End::Again(words::SONY_CUT.into())
    }

    /// A job in a folder of its own, which goes with it.
    struct Folder(Job);
    impl Folder {
        fn new(name: &str) -> Self {
            Self(Job::new(scratch(name)))
        }
        fn begun(&self) -> bool {
            self.0.work.join("u.pkg.part").exists()
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0.work);
        }
    }

    const CARRY_ON: Next = Next::CarryOn { any_network: false };

    #[test]
    fn from_the_button_to_the_files_in_place() {
        let f = Folder::new("job-done");
        let io = Fake::new(&f.0, vec![works()]);
        assert_eq!(io.go(false), State::Done);
        assert!(!f.0.work.exists(), "nothing is left behind");
        assert_eq!(f.0.next(START), Next::Nothing);
        // Already in place: nothing is asked of anybody.
        let io = Fake::new(&f.0, vec![]);
        io.good.set(true);
        io.network.set(Network::Off);
        assert_eq!(io.go(false), State::Done);
    }

    #[test]
    fn a_lost_connection_is_waited_for_and_never_shown_as_a_failure() {
        let f = Folder::new("job-lost");
        let lost: Turn = Box::new(|io, _| {
            io.network.set(Network::Off);
            io.later.set(Some((io.now() + 540_000, Network::Free)));
            Err(cut())
        });
        // Just back, it doesn't work at once.
        let turns = vec![lost, fails(cut()), fails(cut()), works()];
        let io = Fake::new(&f.0, turns);
        assert_eq!(io.go(false), State::Done);
        assert_eq!(io.runs.get(), 4);
        assert!(io.told.borrow().contains(&FOR_NETWORK.to_owned()));
        // After ten minutes it leaves off, and carries on when the app is next open.
        let gone: Turn = Box::new(|io, _| {
            io.network.set(Network::Off);
            Err(cut())
        });
        let io = Fake::new(&f.0, vec![gone]);
        assert_eq!(io.go(false), State::Failed(words::SONY_CUT.into()));
        assert_eq!(io.now() - START, 600_000);
        assert!(f.begun());
        assert_eq!(f.0.next(io.now()), CARRY_ON);
    }

    #[test]
    fn a_suspended_app_lost_its_connection() {
        let pulse = Pulse::new(START);
        assert_eq!(pulse.beat(START + 1000), 0);
        assert_eq!(pulse.beat(START + 2100), 0);
        // Suspended for an hour; asked before the next beat too.
        assert_eq!(pulse.beat(START + 3_600_000), 1);
        assert_eq!(pulse.beat(START + 3_601_000), 1);

        let f = Folder::new("job-suspended");
        let suspended = || -> Turn {
            Box::new(|io, _| {
                io.now.set(io.now() + 3_600_000);
                io.drops.set(io.drops() + 1);
                Err(cut())
            })
        };
        let turns = vec![suspended(), suspended(), suspended(), suspended(), works()];
        assert_eq!(Fake::new(&f.0, turns).go(false), State::Done);
    }

    #[test]
    fn a_failure_with_a_connection_is_told_at_once() {
        let f = Folder::new("job-fails");
        let io = Fake::new(&f.0, vec![fails(cut())]);
        assert_eq!(io.go(false), State::Failed(words::SONY_CUT.into()));
        assert!(f.begun(), "what came is kept");
        assert_eq!(f.0.next(START), Next::Nothing);
        let io = Fake::new(&f.0, vec![fails(End::ByHand("gone".into()))]);
        assert_eq!(io.go(false), State::ByHand("gone".into()));
        let io = Fake::new(&f.0, vec![works()]);
        io.cant_put.set(true);
        assert_eq!(io.go(false), State::Failed(NOT_PUT.into()));
        let io = Fake::new(&f.0, vec![Box::new(|_, _| panic!("a bug"))]);
        assert_eq!(io.go(false), State::Failed(BROKEN.into()));
        assert_eq!(f.0.next(START), Next::Nothing);
    }

    #[test]
    fn mobile_data_is_used_only_with_the_players_word() {
        let f = Folder::new("job-costly");
        let io = Fake::new(&f.0, vec![works()]);
        io.network.set(Network::Costly);
        io.later.set(Some((START + 60_000, Network::Free)));
        assert_eq!(io.go(false), State::Done);
        assert!(io.now() > START + 60_000);
        assert_eq!(io.told.borrow()[0], FOR_WIFI);
        // Out of the Wi-Fi's reach in the middle: it stops there, and waits.
        let leaves: Turn = Box::new(|io, say| {
            assert!(say("Downloading", 0.1));
            io.network.set(Network::Costly);
            io.later.set(Some((io.now() + 60_000, Network::Free)));
            assert!(!say("Downloading", 0.2));
            Err(End::Stopped)
        });
        let io = Fake::new(&f.0, vec![leaves, works()]);
        assert_eq!(io.go(false), State::Done);
        // Allowed, it just goes.
        let io = Fake::new(&f.0, vec![works()]);
        io.network.set(Network::Costly);
        assert_eq!(io.go(true), State::Done);
        assert_eq!(io.now(), START);
    }

    #[test]
    fn githubs_pause_is_kept_also_by_a_new_app() {
        let f = Folder::new("job-pause");
        let half_an_hour = START + 1_800_000;
        let wait = || vec![fails(End::Wait(Duration::from_mins(30)))];
        assert_eq!(
            Fake::new(&f.0, wait()).go(true),
            State::Waiting(half_an_hour)
        );
        // The app was closed: another process, the same folder.
        let again = Job::new(f.0.work.clone());
        assert_eq!(again.next(START + 60_000), Next::Wait(half_an_hour));
        assert_eq!(again.state(), State::Waiting(half_an_hour));
        let any = Next::CarryOn { any_network: true };
        assert_eq!(again.next(half_an_hour), any);
        // A clock set back a year.
        assert_eq!(again.next(START - 365 * DAY_MS), any);
        // A pause can be stopped too.
        assert_eq!(again.next(START), Next::Wait(half_an_hour));
        again.stop();
        assert_eq!(again.state(), State::Stopped);
        assert_eq!(again.next(half_an_hour), Next::Nothing);
        assert!(f.begun());
    }

    #[test]
    fn the_players_stop_ends_it_and_keeps_what_came() {
        let f = Folder::new("job-stop");
        let stopped: Turn = Box::new(|io, say| {
            io.job.stop();
            assert!(!say("Downloading", 0.2));
            Err(End::Stopped)
        });
        assert_eq!(Fake::new(&f.0, vec![stopped]).go(false), State::Stopped);
        assert!(f.begun());
        assert_eq!(f.0.next(START), Next::Nothing);
        // While it waits for a connection.
        let io = Fake::new(&f.0, vec![]);
        io.network.set(Network::Off);
        io.stop_at.set(START + 5000);
        assert_eq!(io.go(false), State::Stopped);
        assert_eq!(f.0.next(START), Next::Nothing);
        // Just as it ends for GitHub's pause, after it last looked.
        let late: Turn = Box::new(|io, _| {
            io.stop_next.set(true);
            Err(End::Wait(Duration::from_mins(30)))
        });
        assert_eq!(Fake::new(&f.0, vec![late]).go(false), State::Stopped);
        assert_eq!(f.0.next(START), Next::Nothing);
        // Then the files came another way.
        f.0.tidy();
        assert!(!f.0.work.exists());
        assert_eq!(f.0.state(), State::Off);
    }

    #[test]
    fn an_app_closed_in_the_middle_carries_on() {
        let f = Folder::new("job-closed");
        let closed: Turn = Box::new(|io, _| {
            // What another process would find now.
            let again = Job::new(io.job.work.clone());
            assert_eq!(again.next(START), CARRY_ON);
            assert_eq!(io.job.next(START), Next::Nothing, "it is under way here");
            Ok("ready".into())
        });
        assert_eq!(Fake::new(&f.0, vec![closed]).go(false), State::Done);
    }

    #[test]
    fn a_folder_that_cant_be_written_is_said() {
        let f = Folder::new("job-room");
        fs::write(&f.0.work, b"a file").unwrap();
        assert_eq!(
            Fake::new(&f.0, vec![]).go(false),
            State::Failed(NO_ROOM.into())
        );
        fs::remove_file(&f.0.work).unwrap();
    }
}
