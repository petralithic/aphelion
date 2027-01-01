//! Getting the rest of the files: update 1.20 from Sony's server, the PS3 system software from
//! the player's own disc, and what the build needs out of both. A job on a thread of its own
//! that is given paths, never the `Store`; what it made is put in place by the window
//! (`app/get_ui.rs`). Opening the two locked files is a piece of its own, behind [`Prepare`]:
//! without one ([`prepare`] is `None`) set up asks for the files, as it always did.

use game_prep::{Error, Result, Step, Tick, download, keys, prepare as open_files, system, words};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// What opens the locked files.
pub trait Prepare: Send + Sync {
    /// Update 1.20's package, whole and checked, in `dir`.
    fn download(&self, dir: &Path, tick: &mut Tick<'_>) -> Result<PathBuf> {
        download::get(&download::UPDATE_120, dir, Step::DownloadUpdate, tick)
    }
    /// The keys, asked for once a run and kept in memory only. `waiting` is told how long the
    /// server asked to wait, and answers false to stop.
    fn keys(&self, waiting: &mut dyn FnMut(Duration) -> bool) -> Result<Zeroizing<String>>;
    /// `dir` is the installed update, whole, with its program still locked.
    fn is_installed(&self, dir: &Path) -> bool {
        open_files::is_installed(dir)
    }
    /// The update's files and its program in `into`, all checked. `pkg` is the package, or the
    /// folder of [`Prepare::is_installed`].
    fn update(&self, pkg: &Path, keys: &str, into: &Path, tick: &mut Tick<'_>) -> Result<()>;
    /// `libsre.prx` out of the system software, in `into`. A version no game has been played
    /// with is refused with [`Error::Failed`], in words for the player.
    fn library(&self, pup: &Path, keys: &str, into: &Path, tick: &mut Tick<'_>) -> Result<PathBuf>;
    /// The opened program of a game that plays its disc's own. Not checked.
    fn disc_program(&self, locked: &[u8], keys: &str, tick: &mut Tick<'_>) -> Result<Vec<u8>> {
        open_files::disc_program(locked, keys, tick)
    }
}

/// Aphelion's own (crates/game-prep). To take it out, answer `None` in [`prepare`].
struct Ours;

impl Prepare for Ours {
    fn keys(&self, waiting: &mut dyn FnMut(Duration) -> bool) -> Result<Zeroizing<String>> {
        keys::fetch(waiting)
    }
    fn update(&self, pkg: &Path, keys: &str, into: &Path, tick: &mut Tick<'_>) -> Result<()> {
        if pkg.is_dir() {
            open_files::installed(pkg, keys, into, tick)
        } else {
            open_files::update(pkg, keys, into, tick)
        }
    }
    fn library(&self, pup: &Path, keys: &str, into: &Path, tick: &mut Tick<'_>) -> Result<PathBuf> {
        open_files::library(pup, keys, into, tick)
    }
}

/// The one this launcher has.
#[allow(
    clippy::unnecessary_wraps,
    reason = "`None` is how the piece is taken out"
)]
pub fn prepare() -> Option<Arc<dyn Prepare>> {
    Some(Arc::new(Ours))
}

/// What a run is for, and where.
pub struct Want {
    /// Aphelion's own folder for it. The download stays here between runs.
    pub work: PathBuf,
    /// The folder holding `PS3_GAME`.
    pub game: PathBuf,
    /// Where the update's folder is, if the player added one: nothing is downloaded for its program
    /// when that is in there, locked.
    pub installed: PathBuf,
    /// The system software the player pointed at, instead of the disc's.
    pub system: Option<PathBuf>,
    pub update: bool,
    pub library: bool,
}

/// Why a run ended before everything was there, in the player's words.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum End {
    /// The player stopped it.
    Stopped,
    /// Doing it again can help; the button's words.
    Again(String, &'static str),
    /// The system software is missing, or not one that can be used.
    System(String),
    /// GitHub asked for a pause: it goes on by itself then, while the launcher is open.
    Wait(String, Instant),
    /// This Aphelion can't read the keys any more; a newer one may.
    Newer(String),
    /// Only adding the files by hand is left.
    ByHand(String),
}

impl End {
    pub fn text(&self) -> &str {
        match self {
            Self::Stopped => words::STOPPED,
            Self::Again(t, _)
            | Self::Wait(t, _)
            | Self::System(t)
            | Self::Newer(t)
            | Self::ByHand(t) => t,
        }
    }
}

/// What a run made, still in its own folder, and how it ended.
#[derive(Default, Debug)]
pub struct Got {
    pub update: Option<PathBuf>,
    pub library: Option<PathBuf>,
    pub end: Option<End>,
}

/// Where a run is: its line, and how far along the whole of it is (0 to 1).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Now {
    pub line: String,
    pub at: f32,
}

#[derive(Default)]
struct Shared {
    now: Mutex<Now>,
    /// A flag on its own: Relaxed is enough.
    stop: AtomicBool,
}

impl Shared {
    fn say(&self, line: impl Into<String>, at: f32) -> bool {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = Now {
            line: line.into(),
            at,
        };
        !self.stop.load(Ordering::Relaxed)
    }
}

/// A run on its thread.
pub struct Job {
    shared: Arc<Shared>,
    rx: Receiver<Got>,
}

impl Job {
    pub fn start(want: Want, how: Arc<dyn Prepare>) -> Self {
        let shared = Arc::new(Shared::default());
        shared.say("Starting", 0.0);
        let (tx, rx) = channel();
        let there = shared.clone();
        std::thread::spawn(move || {
            let mut got = Got::default();
            let _ = std::fs::create_dir_all(&want.work);
            let free = crate::sys::free_space(&want.work);
            got.end = if free != 0 && free < needs(&want) {
                Some(full(&want))
            } else {
                run(&want, &*how, &there, &mut got).err()
            };
            // It ran out on the way.
            if got.end == Some(End::Again(Error::DiskFull.to_string(), "Try again")) {
                got.end = Some(full(&want));
            }
            let _ = tx.send(got);
        });
        Self { shared, rx }
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }

    pub fn now(&self) -> Now {
        let now = self
            .shared
            .now
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if self.shared.stop.load(Ordering::Relaxed) {
            return Now {
                line: "Stopping".into(),
                ..now
            };
        }
        now
    }

    /// What it made, once it has ended.
    pub fn finished(&self) -> Option<Got> {
        match self.rx.try_recv() {
            Ok(got) => Some(got),
            Err(TryRecvError::Empty) => None,
            // It broke off without a word.
            Err(TryRecvError::Disconnected) => Some(Got {
                end: Some(cant_prepare()),
                ..Got::default()
            }),
        }
    }
}

const CARRY_ON: &str = "Carry on";

fn cant_prepare() -> End {
    End::Again(words::CANT_PREPARE.into(), "Try again")
}

fn from_sony(e: Error) -> End {
    let again = |t: &str| End::Again(t.into(), CARRY_ON);
    match e {
        Error::Cancelled => End::Stopped,
        Error::Offline => again(words::SONY_OFFLINE),
        Error::Interrupted => again(words::SONY_CUT),
        Error::DiskFull => End::Again(e.to_string(), "Try again"),
        Error::Gone => End::ByHand(words::SONY_GONE.into()),
        e => again(&e.to_string()),
    }
}

/// When GitHub is free again, as it said, or a quarter of an hour when it didn't.
fn wait(asked: Option<Duration>) -> End {
    let long = asked
        .unwrap_or(Duration::from_mins(15))
        .clamp(Duration::from_secs(10), Duration::from_hours(24));
    let at = chrono::Local::now() + long;
    End::Wait(
        format!(
            "GitHub is asking this network to wait until {}. Aphelion carries on by itself then, while it is open. Or add the files yourself.",
            at.format("%H:%M")
        ),
        Instant::now() + long,
    )
}

fn from_rpcs3(e: Error) -> End {
    let again = |t: &str| End::Again(t.into(), CARRY_ON);
    match e {
        Error::Cancelled => End::Stopped,
        Error::Offline | Error::Interrupted => again(words::GITHUB_OFFLINE),
        Error::Busy(asked) => wait(asked),
        e @ Error::Redirected => again(&e.to_string()),
        _ => End::Newer(words::KEYS_CHANGED.into()),
    }
}

/// Opens the disc's program `from` as `to`, once it has proved to be the one with this SHA-256.
/// `Ok(false)` when the player stopped it.
pub fn disc_program(
    how: &dyn Prepare,
    from: &Path,
    to: &Path,
    sha256: &str,
    p: &crate::util::Progress,
) -> std::result::Result<bool, String> {
    const ANOTHER: &str = "This disc's program isn't the one Aphelion builds the game from. Another edition of the disc, or a changed copy, can't be used.";
    let said = |end: End| {
        match end {
        End::Stopped => Ok(false),
        // Nothing here goes on by itself.
        End::Wait(..) => Err("GitHub is asking this network to wait. Try again in a while, or add EBOOT.elf yourself.".into()),
        end => Err(end.text().into()),
    }
    };
    let disk = |e: std::io::Error| format!("Couldn't open the disc's program: {}", Error::from(e));

    p.set_line("Reading the disc's program");
    let file = std::fs::read(from).map_err(disk)?;
    // Some copies have it opened already.
    let opened = if file.starts_with(b"\x7fELF") {
        file
    } else {
        p.set_line(words::READING_KEYS);
        let keys = match how.keys(&mut |left| {
            p.set_line(words::short_wait(left));
            !p.cancelled()
        }) {
            Ok(keys) => keys,
            Err(e) => return said(from_rpcs3(e)),
        };
        p.set_line("Opening the disc's program");
        let mut tick = |_: Step, done, total| {
            p.set(done, total);
            !p.cancelled()
        };
        match how.disc_program(&file, &keys, &mut tick) {
            Ok(opened) => opened,
            Err(e) => return said(from_prepare(&e)),
        }
    };
    if p.cancelled() {
        return Ok(false);
    }
    // Whole and checked before it takes its place.
    let part = to.with_extension("elf.part");
    let put = std::fs::write(&part, &opened).map_err(disk).and_then(|()| {
        if game_prep::is(&part, sha256) {
            std::fs::rename(&part, to).map_err(disk)
        } else {
            Err(ANOTHER.into())
        }
    });
    if put.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    put.map(|()| true)
}

fn from_disk(e: Error) -> End {
    match e {
        Error::Cancelled => End::Stopped,
        e @ (Error::DiskFull | Error::Io(_)) => End::Again(e.to_string(), "Try again"),
        e => End::System(e.to_string()),
    }
}

fn from_prepare(e: &Error) -> End {
    match e {
        Error::Cancelled => End::Stopped,
        Error::DiskFull => End::Again(e.to_string(), "Try again"),
        // What it says is for a log, not for the player.
        _ => cant_prepare(),
    }
}

/// The system software was read: what is wrong with it is said in the words that come with it.
fn from_system(e: Error) -> End {
    match e {
        Error::Failed(why) => End::System(why),
        e => from_prepare(&e),
    }
}

/// What a run writes at its largest: the update twice over, and the system software's copy
/// with what comes out of it.
const fn needs(want: &Want) -> u64 {
    let update = if want.update { 100 } else { 0 };
    let library = if want.library { 500 } else { 0 };
    (update + library) * 1_000_000
}

/// The disk, how much it needs, and how much is missing.
fn full(want: &Want) -> End {
    use crate::util::{format_size, short_path};
    let (need, free) = (needs(want), crate::sys::free_space(&want.work));
    let more = need.saturating_sub(free).max(10_000_000);
    End::Again(
        format!(
            "The disk Aphelion is on is full ({}). Getting the files needs {} free. Free {} more, then try again.",
            short_path(&want.work),
            format_size(need),
            format_size(more)
        ),
        "Try again",
    )
}

/// The whole run, in order. Nothing is asked of GitHub until there is something to open.
fn run(
    want: &Want,
    how: &dyn Prepare,
    shared: &Shared,
    got: &mut Got,
) -> std::result::Result<(), End> {
    let mut tick = |step: Step, done: u64, total: u64| {
        let part = if total == 0 {
            0.0
        } else {
            done as f32 / total as f32
        };
        match step {
            Step::DownloadUpdate => shared.say(words::downloading(done, total), part * 0.6),
            Step::ReadDisc => shared.say("Reading the PS3 system software from your disc", 0.65),
            Step::UnlockUpdate => shared.say(words::PREPARING_UPDATE, 0.75),
            Step::UnlockLibrary => shared.say("Preparing the PS3 system file", 0.9),
        }
    };
    let ready = want.work.join("ready");
    crate::util::delete_tree(&ready);
    for d in ["update", "library"] {
        std::fs::create_dir_all(ready.join(d)).map_err(|e| from_disk(e.into()))?;
    }
    let pkg = if want.update && how.is_installed(&want.installed) {
        Some(want.installed.clone())
    } else if want.update {
        Some(how.download(&want.work, &mut tick).map_err(from_sony)?)
    } else {
        None
    };
    // Missing system software doesn't keep the update back.
    let (pup, no_pup) = if want.library {
        match find_system(want, &mut tick) {
            Ok(p) => (Some(p), None),
            Err(End::Stopped) => return Err(End::Stopped),
            Err(end) => (None, Some(end)),
        }
    } else {
        (None, None)
    };
    let opened = if pkg.is_some() || pup.is_some() {
        let locked = (pkg.as_deref(), pup.as_ref().map(system::Found::path));
        open(locked, &ready, how, shared, &mut tick, got)
    } else {
        Ok(())
    };
    // A copy of the disc's system software is a quarter of a gigabyte.
    if let Some(p) = pup {
        p.done();
    }
    opened?;
    no_pup.map_or(Ok(()), Err)
}

/// The keys, then what they open.
fn open(
    (pkg, pup): (Option<&Path>, Option<&Path>),
    ready: &Path,
    how: &dyn Prepare,
    shared: &Shared,
    tick: &mut Tick<'_>,
    got: &mut Got,
) -> std::result::Result<(), End> {
    const KEYS_AT: f32 = 0.7;
    if !shared.say(words::READING_KEYS, KEYS_AT) {
        return Err(End::Stopped);
    }
    let keys = how
        .keys(&mut |left| shared.say(words::short_wait(left), KEYS_AT))
        .map_err(from_rpcs3)?;
    if let Some(pkg) = pkg {
        let into = ready.join("update");
        how.update(pkg, &keys, &into, tick)
            .map_err(|e| from_prepare(&e))?;
        got.update = Some(into);
    }
    if let Some(pup) = pup {
        let made = how.library(pup, &keys, &ready.join("library"), tick);
        got.library = Some(made.map_err(from_system)?);
    }
    Ok(())
}

fn find_system(want: &Want, tick: &mut Tick<'_>) -> std::result::Result<system::Found, End> {
    let found = if let Some(p) = &want.system {
        // An image's key sits beside it, as when the game is added.
        let dkey = p.with_extension("dkey");
        let dkey = dkey.is_file().then_some(dkey.as_path());
        system::in_picked(p, dkey, &want.work, tick)
    } else {
        system::of_game(&want.game, &want.work, tick)
    };
    found
        .map_err(from_disk)?
        .ok_or_else(|| End::System(system::NOT_THERE.into()))
}

/// Stands in for what opens the files: made-up files, and an error where a test wants one.
#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::store::tests::sfo;
    use std::fs;
    use std::sync::atomic::AtomicU32;

    /// The update's program as it is installed, made up.
    pub const LOCKED: &[u8] = b"SCE\0 the update's";

    /// Into the Nexus's program as its disc has it, made up.
    pub const LOCKED_NEXUS: &[u8] = b"SCE\0 Nexus's";

    #[derive(Default)]
    pub struct Fake {
        pub download: Mutex<Option<Error>>,
        pub keys: Mutex<Option<Error>>,
        pub update: Mutex<Option<Error>>,
        pub library: Mutex<Option<Error>>,
        /// Downloads stay under way, at 9 of 15 MB, until this is false; so does opening an
        /// installed update, which downloads nothing.
        pub hold: AtomicBool,
        pub asked_keys: AtomicU32,
    }

    fn wanted(e: &Mutex<Option<Error>>) -> Result<()> {
        e.lock().unwrap().take().map_or(Ok(()), Err)
    }

    impl Prepare for Fake {
        fn download(&self, dir: &Path, tick: &mut Tick<'_>) -> Result<PathBuf> {
            wanted(&self.download)?;
            // The player's own, made up as well.
            let given = dir.join(download::UPDATE_120.name);
            if given.is_file() {
                return Ok(given);
            }
            while tick(Step::DownloadUpdate, 9_100_000, 14_615_824) {
                if !self.hold.load(Ordering::Relaxed) {
                    let p = dir.join("u.pkg");
                    fs::write(&p, b"package")?;
                    return Ok(p);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(Error::Cancelled)
        }
        fn keys(&self, _: &mut dyn FnMut(Duration) -> bool) -> Result<Zeroizing<String>> {
            self.asked_keys.fetch_add(1, Ordering::Relaxed);
            wanted(&self.keys)?;
            Ok(Zeroizing::new("made up".into()))
        }
        fn is_installed(&self, dir: &Path) -> bool {
            fs::read(dir.join("USRDIR/EBOOT.BIN")).is_ok_and(|b| b == LOCKED)
        }
        fn update(&self, pkg: &Path, _: &str, into: &Path, tick: &mut Tick<'_>) -> Result<()> {
            if pkg.is_dir() {
                assert!(self.is_installed(pkg));
                while self.hold.load(Ordering::Relaxed) {
                    if !tick(Step::UnlockUpdate, 0, 0) {
                        return Err(Error::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            } else {
                assert_eq!(fs::read(pkg)?, b"package");
            }
            tick(Step::UnlockUpdate, 0, 0);
            wanted(&self.update)?;
            fs::create_dir_all(into.join("USRDIR"))?;
            fs::write(
                into.join("PARAM.SFO"),
                sfo(&[("APP_VER", "01.20"), ("TITLE_ID", "BCUS98124")]),
            )?;
            fs::write(into.join("USRDIR/EBOOT.elf"), crate::profile::ELF_120)?;
            Ok(())
        }
        fn library(&self, _: &Path, _: &str, into: &Path, tick: &mut Tick<'_>) -> Result<PathBuf> {
            tick(Step::UnlockLibrary, 0, 0);
            wanted(&self.library)?;
            let to = into.join("libsre.prx");
            fs::write(&to, b"\x7fELF\x02\x02 made up")?;
            Ok(to)
        }
        fn disc_program(&self, locked: &[u8], _: &str, tick: &mut Tick<'_>) -> Result<Vec<u8>> {
            assert!(locked.starts_with(b"SCE\0"));
            tick(Step::UnlockUpdate, 1, 1);
            wanted(&self.update)?;
            Ok(if locked == LOCKED_NEXUS {
                crate::profile::NEXUS_ELF.to_vec()
            } else {
                b"\x7fELF made up, another".to_vec()
            })
        }
    }

    /// The disc's `PS3UPDAT.PUP`, made up, beside a game in `game`.
    pub fn system(game: &Path) {
        fs::create_dir_all(game.join("PS3_UPDATE")).unwrap();
        fs::write(game.join(system::ON_DISC), b"SCEUF made up").unwrap();
    }

    #[test]
    fn every_ending_says_who_and_what_next() {
        let again = |e: &End| matches!(e, End::Again(..));
        assert!(from_sony(Error::Offline).text().contains("Sony"));
        assert!(from_rpcs3(Error::Offline).text().contains("GitHub"));
        assert!(matches!(from_rpcs3(Error::Busy(None)), End::Wait(..)));
        assert!(again(&from_sony(Error::WrongFile)));
        // Gone or changed for good: by hand.
        assert!(matches!(from_sony(Error::Gone), End::ByHand(_)));
        assert!(matches!(from_rpcs3(Error::Gone), End::Newer(_)));
        assert!(matches!(from_rpcs3(Error::WrongFile), End::Newer(_)));
        // What goes wrong inside the update stays out of the window; what is wrong with the
        // player's system software is for them.
        let inner = || Error::Failed("inner words".into());
        assert!(!from_prepare(&inner()).text().contains("inner"));
        assert_eq!(from_system(inner()), End::System("inner words".into()));
        for f in [from_sony, from_rpcs3, from_disk, from_system] {
            assert_eq!(f(Error::Cancelled), End::Stopped);
        }
    }

    /// With the player's own copies: folders holding `PS3_GAME`, in `APH_TEST_DISCS` as in `PATH`.
    /// Each program comes out as the one its game is built from. Nothing is written beside them.
    #[test]
    #[ignore = "needs game discs, and asks GitHub for two small files"]
    fn opens_the_programs_of_real_discs() {
        let discs = std::env::var_os("APH_TEST_DISCS").expect("APH_TEST_DISCS");
        let to = std::env::temp_dir().join(format!("aph-real-{}.elf", std::process::id()));
        for disc in std::env::split_paths(&discs) {
            let sfo = crate::store::read_sfo(&disc.join("PS3_GAME/PARAM.SFO"));
            let id = crate::store::sfo_get(&sfo, "TITLE_ID");
            let game = crate::profile::ALL
                .into_iter()
                .find(|g| g.game.title_id() == id)
                .unwrap();
            let opened = disc_program(
                &Ours,
                &disc.join("PS3_GAME/USRDIR/EBOOT.BIN"),
                &to,
                game.game.program_sha256,
                &crate::util::Progress::default(),
            );
            println!("{}: {opened:?}", game.name);
            assert_eq!(opened, Ok(true));
            fs::remove_file(&to).unwrap();
        }
    }

    #[test]
    fn a_job_that_breaks_off_is_an_ending_too() {
        struct Broken;
        impl Prepare for Broken {
            fn download(&self, _: &Path, _: &mut Tick<'_>) -> Result<PathBuf> {
                panic!("made up")
            }
            fn keys(&self, _: &mut dyn FnMut(Duration) -> bool) -> Result<Zeroizing<String>> {
                unreachable!()
            }
            fn update(&self, _: &Path, _: &str, _: &Path, _: &mut Tick<'_>) -> Result<()> {
                unreachable!()
            }
            fn library(&self, _: &Path, _: &str, _: &Path, _: &mut Tick<'_>) -> Result<PathBuf> {
                unreachable!()
            }
        }
        let work = std::env::temp_dir().join(format!("aph-get-broken-{}", std::process::id()));
        let want = Want {
            work: work.clone(),
            game: work.clone(),
            installed: work.clone(),
            system: None,
            update: true,
            library: false,
        };
        let job = Job::start(want, Arc::new(Broken));
        let got = loop {
            if let Some(g) = job.finished() {
                break g;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(got.end, Some(cant_prepare()));
        let _ = fs::remove_dir_all(work);
    }
}
