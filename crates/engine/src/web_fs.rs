//! The web build's file system (Emscripten's WasmFS), set up before the game starts:
//!
//! - `/game`: the player's game data, read through `aphelion serve` on demand. WasmFS's fetch
//!   backend turns each read into an HTTP range request for just the chunk it needs, so the
//!   disc's gigabytes are never copied into the browser. The tree comes from the server's
//!   `/game/.index` (one `SIZE PATH` line per file), itself read through the same backend.
//! - `/hdd0`: the console's hard drive (saves, the installed update's data copies, settings),
//!   in the browser's origin-private file system (OPFS), which persists between visits.
//!
//! Both calls block until WasmFS's helper workers start, so this runs on a pthread (the game's
//! main thread under `PROXY_TO_PTHREAD`), never on the browser's main thread.
//!
//! Built for the web build, and for host tests of its index parsing.

#![cfg_attr(not(target_os = "emscripten"), allow(dead_code, unused_imports))]

#[cfg(target_os = "emscripten")]
use std::ffi::{CString, c_char};
use std::ffi::{c_int, c_void};
use std::fmt;

type Backend = *mut c_void;

#[cfg(target_os = "emscripten")]
unsafe extern "C" {
    fn wasmfs_create_fetch_backend(base_url: *const c_char, chunk_size: u32) -> Backend;
    fn wasmfs_create_opfs_backend() -> Backend;
    fn wasmfs_create_directory(path: *const c_char, mode: u32, backend: Backend) -> c_int;
    fn wasmfs_create_file(path: *const c_char, mode: u32, backend: Backend) -> c_int;
}

/// Where the server serves the game data, relative to the page.
#[cfg(target_os = "emscripten")]
const GAME_URL: &str = "game";
/// Range request size: big enough that streaming a level's archive takes few round trips,
/// small enough that a header read doesn't pull megabytes.
#[cfg(target_os = "emscripten")]
const CHUNK: u32 = 1 << 20;

/// Why the file system couldn't be set up.
#[derive(Debug)]
pub enum Error {
    Backend(&'static str),
    Create { path: String, code: c_int },
    Index(std::io::Error),
    BadIndexLine(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Backend(what) => write!(f, "the browser gave no {what} storage"),
            Self::Create { path, code } => write!(f, "couldn't create {path} (error {code})"),
            Self::Index(e) => write!(
                f,
                "couldn't read the game data's file list from the local server ({e}); is `aphelion serve` running?"
            ),
            Self::BadIndexLine(line) => write!(f, "the file list has a line it can't read: {line}"),
        }
    }
}

#[cfg(target_os = "emscripten")]
fn c_path(path: &str) -> CString {
    // Paths come from the server's index, which never holds NUL; one that did names nothing.
    CString::new(path).unwrap_or_default()
}

#[cfg(target_os = "emscripten")]
fn create_dir(path: &str, backend: Backend) -> Result<(), Error> {
    // SAFETY: a NUL-terminated path and a backend WasmFS made.
    let code = unsafe { wasmfs_create_directory(c_path(path).as_ptr(), 0o777, backend) };
    // An existing directory is fine: the index lists files, so parents repeat.
    if code == 0 || code == -libc::EEXIST {
        Ok(())
    } else {
        Err(Error::Create {
            path: path.to_owned(),
            code,
        })
    }
}

#[cfg(target_os = "emscripten")]
fn create_file(path: &str, backend: Backend) -> Result<(), Error> {
    // SAFETY: as in `create_dir`.
    let code = unsafe { wasmfs_create_file(c_path(path).as_ptr(), 0o444, backend) };
    if code == 0 || code == -libc::EEXIST {
        Ok(())
    } else {
        Err(Error::Create {
            path: path.to_owned(),
            code,
        })
    }
}

/// The relative paths in an index (`SIZE PATH` lines), checked: no absolute paths, no `..`.
fn index_paths(index: &str) -> Result<Vec<&str>, Error> {
    index
        .lines()
        .filter(|l| !l.is_empty())
        .map(|line| {
            let (size, path) = line
                .split_once(' ')
                .ok_or_else(|| Error::BadIndexLine(line.to_owned()))?;
            let sane = size.parse::<u64>().is_ok()
                && !path.is_empty()
                && !path.starts_with('/')
                && path
                    .split('/')
                    .all(|p| !p.is_empty() && p != "." && p != "..");
            if sane {
                Ok(path)
            } else {
                Err(Error::BadIndexLine(line.to_owned()))
            }
        })
        .collect()
}

/// Every directory the files in `paths` need, parents first.
fn parent_dirs<'a>(paths: &[&'a str]) -> Vec<&'a str> {
    let mut dirs: Vec<&str> = paths
        .iter()
        .flat_map(|p| p.match_indices('/').map(move |(i, _)| &p[..i]))
        .collect();
    dirs.sort_unstable();
    dirs.dedup();
    dirs
}

/// Mounts `/game` (the server's game data, fetched on demand) and `/hdd0` (OPFS).
///
/// # Errors
/// When the browser lacks the storage, the server's index can't be read, or a file can't be
/// created.
#[cfg(target_os = "emscripten")]
pub fn mount() -> Result<(), Error> {
    let url = c_path(GAME_URL);
    // SAFETY: a NUL-terminated URL; WasmFS copies it.
    let fetch = unsafe { wasmfs_create_fetch_backend(url.as_ptr(), CHUNK) };
    if fetch.is_null() {
        return Err(Error::Backend("fetch"));
    }
    create_dir("/game", fetch)?;
    create_file("/game/.index", fetch)?;
    let index = std::fs::read_to_string("/game/.index").map_err(Error::Index)?;
    let paths = index_paths(&index)?;
    for dir in parent_dirs(&paths) {
        create_dir(&format!("/game/{dir}"), fetch)?;
    }
    for path in &paths {
        create_file(&format!("/game/{path}"), fetch)?;
    }
    // SAFETY: no arguments.
    let opfs = unsafe { wasmfs_create_opfs_backend() };
    if opfs.is_null() {
        return Err(Error::Backend("private file (OPFS)"));
    }
    create_dir("/hdd0", opfs)
}

/// `int aph_web_mount(void)`: [`mount`] for the game's startup (main.cpp, web build). 0 when
/// done, -1 after printing why not.
#[cfg(target_os = "emscripten")]
#[unsafe(no_mangle)]
pub extern "C" fn aph_web_mount() -> c_int {
    match std::panic::catch_unwind(mount) {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => {
            eprintln!("[web] {e}");
            -1
        }
        Err(_) => {
            eprintln!("[web] setting up the file system failed");
            -1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_is_checked() {
        let paths = index_paths("10 PS3_GAME/USRDIR/a.bin\n3 PS3_GAME/PARAM.SFO\n").unwrap();
        assert_eq!(paths, ["PS3_GAME/USRDIR/a.bin", "PS3_GAME/PARAM.SFO"]);
        assert!(index_paths("10 ../x").is_err());
        assert!(index_paths("10 /etc/x").is_err());
        assert!(index_paths("x a").is_err());
        assert!(index_paths("10 a//b").is_err());
    }

    #[test]
    fn parents_come_first() {
        let dirs = parent_dirs(&["A/B/c", "A/d", "e"]);
        assert_eq!(dirs, ["A", "A/B"]);
    }
}
