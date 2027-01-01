//! The player's own game files, read for the launcher: ISO images with the disc key
//! ([`iso`], [`disc_key`], [`game_import`]), PSARC archives ([`psarc`]), the EBOOT ([`eboot`]), PARAM.SFO,
//! the font's button icons and the weapon icons ([`font`]), the level archives' check and repair ([`level_check`]) and the companion's level maps
//! ([`level_map`]), update 1.20's files and VFS ([`update`]), the draw engine's texture hash
//! ([`rsxhash`]), zips of the game or update ([`zip`]), and whatever of these the player picked
//! ([`pick`]). Pure Rust with no platform code: the Android launcher calls it over JNI
//! (`android-jni`, `src/jni_api.rs`), and desktop tools can use it directly.

use std::fmt;
use std::io;

pub mod disc_key;
pub mod eboot;
pub mod font;
pub mod game_import;
pub mod iso;
pub mod level_check;
pub mod level_map;
pub mod pick;
pub mod psarc;
pub mod rsxhash;
pub mod short_names;
pub mod update;
pub mod zip;

#[cfg(any(feature = "ios-ffi", test))]
pub mod ios_api;
#[cfg(any(feature = "ios-ffi", test))]
pub mod ios_game;
#[cfg(feature = "android-jni")]
mod jni_api;
#[cfg(feature = "android-jni")]
mod savesync_jni;

#[derive(Debug)]
pub enum Error {
    /// What is wrong, in words for the player.
    Invalid(String),
    Io(io::Error),
    /// The image's game files are encrypted and no disc key was given.
    KeyRequired,
    Cancelled,
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(m) => f.write_str(m),
            Self::Io(e) => write!(f, "{e}"),
            Self::KeyRequired => f.write_str(
                "The image's game files are encrypted. Select the .dkey from your own dump.",
            ),
            Self::Cancelled => f.write_str("Import cancelled."),
        }
    }
}

impl std::error::Error for Error {}

/// A long copy's progress: `update` returns false to cancel.
pub trait Progress {
    fn update(&mut self, path: &str, done: u64, total: u64) -> bool;
}

impl<F: FnMut(&str, u64, u64) -> bool> Progress for F {
    fn update(&mut self, path: &str, done: u64, total: u64) -> bool {
        self(path, done, total)
    }
}

pub(crate) fn be16(d: &[u8], o: usize) -> u32 {
    u32::from(u16::from_be_bytes([d[o], d[o + 1]]))
}

pub(crate) const fn be32(d: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}
