//! Gets the player's game ready to build without the player hunting for files: update 1.20 from
//! Sony's own server ([`download`]), and the PS3 system software from the player's own disc
//! ([`system`]). Every file is checked against a hash pinned in this source ([`expected`]),
//! never against what a server says about it. Nothing about the player is sent anywhere.

pub mod download;
pub mod expected;
pub mod keys;
pub mod prepare;
pub mod system;
pub mod text;
pub mod upscalers;
pub mod words;

use sha2::{Digest, Sha256};
use std::fmt::{self, Write as _};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::Duration;

/// What is being done, for the player's screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    /// Update 1.20, from Sony.
    DownloadUpdate,
    /// The system software, out of the player's disc.
    ReadDisc,
    /// Update 1.20, made ready for the build.
    UnlockUpdate,
    /// `libsre.prx`, out of the system software.
    UnlockLibrary,
}

/// Told the step and its bytes done of a total (0 of 0 when there is nothing to count), often
/// enough to redraw; answers false to cancel.
pub type Tick<'a> = dyn FnMut(Step, u64, u64) -> bool + 'a;

/// What went wrong. `Display` is what the player reads.
#[derive(Debug)]
pub enum Error {
    /// The server never answered.
    Offline,
    /// The transfer kept stopping; what came is kept for the next try.
    Interrupted,
    /// The server no longer has the file.
    Gone,
    /// The answer pointed somewhere else: usually a network's sign-in page.
    Redirected,
    Http(u16),
    /// The server asked for a pause (429 or 403) too long to sit through, or kept asking; how
    /// long, when it said.
    Busy(Option<Duration>),
    /// Whole, but not the file pinned here.
    WrongFile,
    DiskFull,
    Cancelled,
    /// Something else, already in the player's words.
    Failed(String),
    Io(io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn failed(message: impl Into<String>) -> Error {
    Error::Failed(message.into())
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::DiskFull,
            _ => Self::Io(e),
        }
    }
}

impl From<aphelion_files::Error> for Error {
    fn from(e: aphelion_files::Error) -> Self {
        match e {
            aphelion_files::Error::Io(e) => e.into(),
            aphelion_files::Error::Cancelled => Self::Cancelled,
            other => Self::Failed(other.to_string()),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Offline => {
                "Couldn't reach the server. Check the internet connection, or add the file yourself."
            }
            Self::Interrupted => {
                "The download kept stopping. Try again and it carries on where it stopped."
            }
            Self::Gone => "The server no longer has this file. Add it yourself instead.",
            Self::Redirected => {
                "This network sent the download somewhere else. If it has a sign-in page, sign in first, then try again."
            }
            Self::Http(code) => {
                return write!(f, "The server refused the download (error {code}). Try again later.");
            }
            Self::Busy(_) => {
                "The server is asking everyone on this network to slow down. Try again in an hour, or add the files yourself."
            }
            Self::WrongFile => {
                "What arrived isn't the expected file, so it was thrown away. Try again, on another network if it happens again."
            }
            Self::DiskFull => "The disk is full. Free some space, then try again.",
            Self::Cancelled => "Cancelled.",
            Self::Failed(m) => m,
            Self::Io(e) => return write!(f, "{e}"),
        })
    }
}

impl std::error::Error for Error {}

/// `path` is a file with this SHA-256 (lowercase hex).
#[must_use]
pub fn is(path: &Path, sha256: &str) -> bool {
    let hash = || {
        let mut file = File::open(path)?;
        let mut digest = Sha256::new();
        let mut buffer = vec![0u8; 1 << 18];
        loop {
            match file.read(&mut buffer)? {
                0 => return Ok::<_, io::Error>(hex(&digest.finalize())),
                n => digest.update(&buffer[..n]),
            }
        }
    };
    hash().is_ok_and(|h| h == sha256)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[cfg(test)]
pub(crate) fn scratch(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("aph-prep-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
