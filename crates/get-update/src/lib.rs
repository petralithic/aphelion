//! Update 1.20 on the phone itself: downloaded from Sony's server, checked, opened and left in a
//! folder for the app to put in place. The work is `game-prep`'s, as in the desktop launcher; this
//! is its order, its progress and its endings for one screen.
//!
//! On Android, a library of its own (`libaphelion_update.so`): the app needs it before the game's
//! library is there, and `libaphelion_files.so` can't hold it, since `game-prep` builds on that crate.
//! On iPhone and iPad ([`ios_api`]) it is in the engine library, and has the job ([`job`]) and the
//! last step ([`place`]) too, which are Kotlin on Android.

#[cfg(any(feature = "ios-ffi", test))]
pub mod ios_api;
#[cfg(feature = "android-jni")]
mod jni_api;
pub mod job;
pub mod place;

use game_prep::{Error, Result, Step, Tick, download, keys, prepare, words};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;
use zeroize::Zeroizing;

/// What a run writes at its largest: the package, and all that comes out of it.
pub const NEEDS: u64 = 100_000_000;

/// Where the two halves come from. Tests put made-up ones here.
pub trait Source {
    fn download(&self, dir: &Path, tick: &mut Tick<'_>) -> Result<PathBuf>;
    fn keys(&self, waiting: &mut dyn FnMut(Duration) -> bool) -> Result<Zeroizing<String>>;
    /// `dir` is the installed update, whole, with its program still locked.
    fn is_installed(&self, dir: &Path) -> bool;
    /// `pkg` is the package, or the folder of [`Source::is_installed`].
    fn open(&self, pkg: &Path, keys: &str, into: &Path, tick: &mut Tick<'_>) -> Result<()>;
}

/// Sony's server and RPCS3's public source code.
pub struct Real;

impl Source for Real {
    fn download(&self, dir: &Path, tick: &mut Tick<'_>) -> Result<PathBuf> {
        download::get(&download::UPDATE_120, dir, Step::DownloadUpdate, tick)
    }
    fn keys(&self, waiting: &mut dyn FnMut(Duration) -> bool) -> Result<Zeroizing<String>> {
        keys::fetch(waiting)
    }
    fn open(&self, pkg: &Path, keys: &str, into: &Path, tick: &mut Tick<'_>) -> Result<()> {
        if pkg.is_dir() {
            prepare::installed(pkg, keys, into, tick)
        } else {
            prepare::update(pkg, keys, into, tick)
        }
    }
    fn is_installed(&self, dir: &Path) -> bool {
        prepare::is_installed(dir)
    }
}

/// The player's own copy of Sony's package, read from `from`: checked, and left in `work` where [`run`]
/// finds it instead of downloading. `name` is the file's, for what is wrong with it.
pub fn give(from: &mut dyn Read, name: &str, work: &Path) -> std::result::Result<(), String> {
    download::given(&download::UPDATE_120, from, work).map_err(|e| match e {
        Error::WrongFile => words::another_package(name),
        e => e.to_string(),
    })
}

/// Why a run ended before the update was ready, in the player's words.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum End {
    Stopped,
    /// Doing it again can help.
    Again(String),
    /// GitHub asked for a pause this long.
    Wait(Duration),
    /// Only a newer Aphelion, or adding the files by hand, is left.
    ByHand(String),
}

impl End {
    /// For the app: what kind of ending, the seconds to wait, and the words, a line each. The
    /// words for a wait are the app's own: they name the time of day.
    #[must_use]
    pub fn told(&self) -> String {
        let (kind, seconds, said) = match self {
            Self::Stopped => ("stopped", 0, words::STOPPED),
            Self::Again(t) => ("again", 0, t.as_str()),
            Self::Wait(d) => ("wait", d.as_secs(), ""),
            Self::ByHand(t) => ("hand", 0, t.as_str()),
        };
        format!("{kind}\n{seconds}\n{said}")
    }
}

fn from_sony(e: &Error) -> End {
    match e {
        Error::Cancelled => End::Stopped,
        Error::Offline => End::Again(words::SONY_OFFLINE.into()),
        Error::Interrupted => End::Again(words::SONY_CUT.into()),
        Error::Gone => End::ByHand(words::SONY_GONE.into()),
        e => End::Again(e.to_string()),
    }
}

fn from_rpcs3(e: &Error) -> End {
    match e {
        Error::Cancelled => End::Stopped,
        Error::Offline | Error::Interrupted => End::Again(words::GITHUB_OFFLINE.into()),
        Error::Busy(asked) => End::Wait(
            asked
                .unwrap_or(Duration::from_mins(15))
                .clamp(Duration::from_secs(10), Duration::from_hours(24)),
        ),
        Error::Redirected => End::Again(e.to_string()),
        _ => End::ByHand(words::KEYS_CHANGED.into()),
    }
}

fn from_opening(e: &Error) -> End {
    match e {
        Error::Cancelled => End::Stopped,
        Error::DiskFull => End::Again(e.to_string()),
        // What it says is for a log, not for the player.
        _ => End::Again(words::CANT_PREPARE.into()),
    }
}

fn full(free: u64) -> End {
    let megabytes = |b: u64| b.div_ceil(1_000_000);
    End::Again(format!(
        "Getting the update needs {} MB free on this device. Free {} MB more, then try again.",
        megabytes(NEEDS),
        megabytes(NEEDS.saturating_sub(free)).max(10)
    ))
}

/// Gets the update into `work` and returns the folder that holds its files, all checked.
///
/// `installed` is where the game reads the update: when the player put it there with its program still
/// locked, that is opened and nothing is downloaded. What was downloaded stays in `work` for the next try until the app clears it. `say` is told the line
/// for the screen and how far along the whole is (0 to 1), and answers false to stop.
pub fn run(
    work: &Path,
    installed: &Path,
    free: u64,
    from: &dyn Source,
    say: &mut dyn FnMut(&str, f64) -> bool,
) -> std::result::Result<PathBuf, End> {
    const KEYS_AT: f64 = 0.7;
    if free < NEEDS {
        return Err(full(free));
    }
    let ready = work.join("ready");
    // Half of an earlier run's: made again from the package.
    let _ = std::fs::remove_dir_all(&ready);
    std::fs::create_dir_all(&ready).map_err(|e| End::Again(Error::from(e).to_string()))?;
    let mut tick = |step: Step, done: u64, total: u64| match step {
        Step::DownloadUpdate => {
            // Both far below 2^52.
            #[allow(clippy::cast_precision_loss)]
            let part = done as f64 / total.max(1) as f64;
            say(&words::downloading(done, total), part * 0.6)
        }
        _ => say(words::PREPARING_UPDATE, 0.8),
    };
    let pkg = if from.is_installed(installed) {
        installed.to_owned()
    } else {
        from.download(work, &mut tick).map_err(|e| from_sony(&e))?
    };
    // Nothing is asked of GitHub until there is something to open.
    if !say(words::READING_KEYS, KEYS_AT) {
        return Err(End::Stopped);
    }
    let keys = from
        .keys(&mut |left| say(&words::short_wait(left), KEYS_AT))
        .map_err(|e| from_rpcs3(&e))?;
    let mut tick = |_: Step, _: u64, _: u64| say(words::PREPARING_UPDATE, 0.8);
    from.open(&pkg, &keys, &ready, &mut tick)
        .map_err(|e| from_opening(&e))?;
    Ok(ready)
}

#[cfg(test)]
mod tests;
