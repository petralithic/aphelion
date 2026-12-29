//! The game data's `global_cached.psarc`, kept the disc's (GitHub #169).
//!
//! The game's first start installs some disc files into its game data
//! (`/dev_hdd0/game/<title>/USRDIR`), `global_cached.psarc` among them. With keyboard menus on,
//! the copy it makes is our prepared archive (17 KB longer than the disc's), and from the next
//! start the game takes its game data for broken: "Game data has become corrupted", a dialog
//! with no buttons on a grey screen. So:
//!
//! - at each start, a game-data copy that is byte for byte one of our prepared archives gets
//!   the disc's file back ([`restore_game_data`]);
//! - and right after an install: the install's write open of the copy is remembered, and at
//!   its next read-only open, before the game reads it, the copy is checked and mended the
//!   same way ([`open`]). Without this a new install was mended only at its second start.
//!
//! Anything else (the disc's own copy, an update's archive) is left alone. The prepared
//! archives are made by [`crate::menu_prepare`]; the runtime's opens of the archive come
//! through [`ffi::aph_menu_archive_path`] (ported from games/acit/game/menu_archive.cpp).
//!
//! The install-time mend is from RACiT (HighDrexler/RACiT 018c0fb, MIT, Copyright (c) 2026
//! HighDrexler).

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Where an open of the archive ends with, any case, either slash.
const SUFFIX: &str = "/packed/game/global_cached.psarc";

/// The disc's archive under a disc folder.
pub(crate) fn original_in(vfs_root: &Path) -> PathBuf {
    vfs_root.join("PS3_GAME/USRDIR/packed/game/global_cached.psarc")
}

/// Whether two files hold the same bytes.
pub fn same_bytes(a: &Path, b: &Path) -> bool {
    let (Ok(mut x), Ok(mut y)) = (File::open(a), File::open(b)) else {
        return false;
    };
    let (mut p, mut q) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let (Ok(n), Ok(m)) = (read_full(&mut x, &mut p), read_full(&mut y, &mut q)) else {
            return false;
        };
        if n != m || p[..n] != q[..m] {
            return false;
        }
        if n < p.len() {
            return true;
        }
    }
}

fn read_full(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// The prepared archives (any build's) made from an original of `size` bytes, in `cache`
/// (`global_cached-<size>-*.psarc`), plus a `APH_MENU_ARCHIVE` file.
pub fn prepared_archives(
    configured: Option<&Path>,
    cache: Option<&Path>,
    size: u64,
) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = configured.map(Path::to_path_buf).into_iter().collect();
    let prefix = format!("global_cached-{size}-");
    if let Some(entries) = cache.and_then(|c| fs::read_dir(c).ok()) {
        found.extend(entries.flatten().map(|e| e.path()).filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.len() > prefix.len() + 6 && n.starts_with(&prefix) && n.ends_with(".psarc")
            })
        }));
    }
    found
}

/// What [`restore_copy`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Restored {
    /// The copy is the disc's size, or not there: nothing to do.
    Fine,
    /// Not one of our prepared archives: left alone.
    Other,
    /// The disc's file is back in place of the named prepared archive.
    Mended(String),
    /// It was one, but the disc's file couldn't be put back.
    Failed(String),
}

/// The disc's `original` in place of `copy` when `copy` is one of `prepared`. Copied beside
/// it, then renamed over it in one step, so a cut copy never replaces it; with the disc
/// file's time, so the game data's copy then finds the archive made from the disc's.
pub fn restore_copy(original: &Path, copy: &Path, prepared: &[PathBuf]) -> Restored {
    let (Ok(original_size), Ok(copy_size)) = (
        fs::metadata(original).map(|m| m.len()),
        fs::metadata(copy).map(|m| m.len()),
    ) else {
        return Restored::Fine;
    };
    if copy_size == original_size {
        return Restored::Fine;
    }
    let Some(matched) = prepared
        .iter()
        .find(|p| fs::metadata(p).is_ok_and(|m| m.len() == copy_size) && same_bytes(p, copy))
    else {
        return Restored::Other;
    };
    let name = matched
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let mut temporary = copy.as_os_str().to_owned();
    temporary.push(".restore.tmp");
    let temporary = PathBuf::from(temporary);
    let put_back = || -> io::Result<()> {
        fs::copy(original, &temporary)?;
        if fs::metadata(&temporary)?.len() != original_size {
            return Err(io::Error::other("short copy"));
        }
        // Not fatal when the time can't be set.
        if let Ok(when) = fs::metadata(original).and_then(|m| m.modified()) {
            let _ = set_mtime(&temporary, when);
        }
        fs::rename(&temporary, copy)
    };
    match put_back() {
        Ok(()) => Restored::Mended(name),
        Err(e) => {
            let _ = fs::remove_file(&temporary);
            Restored::Failed(format!("{name}: {e}"))
        }
    }
}

/// Sets `path`'s modification time without write access to it (`fs::copy` keeps a read-only
/// disc file's permissions, and a prepared archive is named by its original's size and time): owning
/// the file is enough on Unix, the attributes right on Windows.
fn set_mtime(path: &Path, when: std::time::SystemTime) -> io::Result<()> {
    #[cfg(windows)]
    let f = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        File::options()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .open(path)?
    };
    #[cfg(not(windows))]
    let f = File::open(path)?;
    f.set_modified(when)
}

/// Logs what [`restore_copy`] did with `title`'s game data; `when` says which copy it was.
fn restore_and_log(original: &Path, copy: &Path, prepared: &[PathBuf], title: &str, when: &str) {
    let size = |p: &Path| fs::metadata(p).map_or(0, |m| m.len());
    match restore_copy(original, copy, prepared) {
        Restored::Fine => {}
        Restored::Other => println!(
            "[menu-keycaps] {title} game data: global_cached.psarc is {} bytes, the disc's {}; not a prepared archive, left alone",
            size(copy),
            size(original)
        ),
        Restored::Mended(name) => println!(
            "[menu-keycaps] {title} game data: global_cached.psarc was the prepared archive {name} ({when}); put the disc's back"
        ),
        Restored::Failed(why) => println!(
            "[menu-keycaps] {title} game data: global_cached.psarc is the prepared archive {why}; the disc's couldn't be put back, the game may call its data corrupted"
        ),
    }
}

/// This start's disc folder and prepared-archive folder, and the install's target.
struct Start {
    vfs_root: Option<PathBuf>,
    cache: Option<PathBuf>,
    install_target: Option<PathBuf>,
}

static START: Mutex<Start> = Mutex::new(Start {
    vfs_root: None,
    cache: None,
    install_target: None,
});

fn start() -> std::sync::MutexGuard<'static, Start> {
    START
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn configured() -> Option<PathBuf> {
    std::env::var_os("APH_MENU_ARCHIVE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// At each start, before the game runs: every title's game-data copy under `hdd0` that is one
/// of our prepared archives gets the disc's file back. Remembers `vfs_root` and `cache` for
/// the install-time mend. Runs with keyboard menus off too: the copy may be from a start when
/// they were on.
pub fn restore_game_data(vfs_root: &Path, hdd0: &Path, cache: Option<&Path>) {
    {
        let mut s = start();
        s.vfs_root = Some(vfs_root.to_path_buf());
        s.cache = cache.map(Path::to_path_buf);
    }
    let original = original_in(vfs_root);
    let Ok(original_size) = fs::metadata(&original).map(|m| m.len()) else {
        return; // no disc folder on this host (an image): nothing to compare with
    };
    let prepared = prepared_archives(configured().as_deref(), cache, original_size);
    let Ok(titles) = fs::read_dir(hdd0.join("game")) else {
        return;
    };
    for t in titles.flatten() {
        let title = t.file_name().to_string_lossy().into_owned();
        let copy = t.path().join("USRDIR/packed/game/global_cached.psarc");
        restore_and_log(
            &original,
            &copy,
            &prepared,
            &title,
            "copied by an earlier game data install",
        );
    }
}

/// Whether `path` names a `global_cached.psarc` (any case, either slash).
pub fn is_archive(path: &str) -> bool {
    path.len() >= SUFFIX.len()
        && path.is_char_boundary(path.len() - SUFFIX.len())
        && path[path.len() - SUFFIX.len()..]
            .chars()
            .map(|c| {
                if c == '\\' {
                    '/'
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .eq(SUFFIX.chars())
}

/// What an open of a path means here (`aph_menu_archive_path`).
#[derive(Debug, PartialEq, Eq)]
pub enum Open {
    /// Not the archive.
    Other,
    /// The archive, opened for writing: the game data install's target, remembered.
    Install,
    /// The archive, read-only: mended first when it is the install's copy; the caller may send
    /// it to the prepared archive.
    Read,
}

pub fn open(path: &Path, read_only: bool) -> Open {
    if !is_archive(&path.to_string_lossy()) {
        return Open::Other;
    }
    if !read_only {
        start().install_target = Some(path.to_path_buf());
        return Open::Install;
    }
    let (vfs_root, cache) = {
        let mut s = start();
        if s.install_target.as_deref() != Some(path) {
            return Open::Read;
        }
        s.install_target = None;
        (s.vfs_root.clone(), s.cache.clone())
    };
    if let Some(root) = vfs_root {
        let original = original_in(&root);
        // <hdd0>/game/<title>/USRDIR/packed/game/global_cached.psarc
        let title = path
            .ancestors()
            .nth(5)
            .and_then(Path::file_name)
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let size = fs::metadata(&original).map_or(0, |m| m.len());
        let prepared = prepared_archives(configured().as_deref(), cache.as_deref(), size);
        restore_and_log(
            &original,
            path,
            &prepared,
            &title,
            "copied by the game data install just now",
        );
    }
    Open::Read
}

/// Keyboard menus: off, a configured archive (`APH_MENU_ARCHIVE`), or the one the game makes
/// in its menu-keycaps folder at the first open.
enum Keycaps {
    Off,
    Configured(PathBuf),
    Auto(PathBuf),
}

/// Set once by `acit_menu_archive_init`, before the game opens any file.
static KEYCAPS: std::sync::OnceLock<Keycaps> = std::sync::OnceLock::new();
/// The archive the auto mode made or found at the first open (`None`: it couldn't).
static PREPARED: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
/// Whether menus show keyboard keys: stored (Release) after the archive is known, read
/// (Acquire) by the menus.
static ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `APH_MENU_ARCHIVE`, else keyboard menus on unless `APH_MENU_KEYCAPS=0`. False only for a
/// configured archive that can't be used.
pub(crate) fn init() -> bool {
    use crate::menu_prepare::{cache_folder, usable_archive};
    let keycaps = match configured() {
        Some(file) => {
            // Not `canonicalize`: on Windows that gives a `\\?\` path, which the game's open
            // would get as it is.
            let Ok(path) = std::path::absolute(&file).and_then(|p| {
                if p.is_file() {
                    Ok(p)
                } else {
                    Err(io::Error::other("not a file"))
                }
            }) else {
                eprintln!("Menu archive must be a readable prepared file");
                return false;
            };
            if !usable_archive(&path, 0) {
                eprintln!("Menu archive has an invalid PSARC header");
                return false;
            }
            println!("[menu-keycaps] prepared archive {}", path.display());
            ACTIVE.store(true, std::sync::atomic::Ordering::Release);
            Keycaps::Configured(path)
        }
        None if std::env::var_os("APH_MENU_KEYCAPS").is_some_and(|v| v == "0") => Keycaps::Off,
        None => match cache_folder() {
            None => {
                println!(
                    "[menu-keycaps] no settings file or HDD folder to keep the prepared archive in; off"
                );
                Keycaps::Off
            }
            Some(folder) => {
                println!(
                    "[menu-keycaps] keyboard menus on; the prepared archive lives in {}",
                    folder.display()
                );
                Keycaps::Auto(folder)
            }
        },
    };
    let _ = KEYCAPS.set(keycaps);
    true
}

/// The Settings menu is written in the letters of the game's own menus, read from the player's
/// game. Without them it has its own.
fn settings_letters(archive: &Path) {
    use crate::menu_prepare::{PLAIN_LETTERS, WIDE_LETTERS, letters};
    use perihelion_runtime::host_ui::{swf_font::SwfFont, text::use_game};
    let found = std::panic::catch_unwind(|| {
        let movie = letters(archive)?;
        let font = |name| SwfFont::read(&movie, name).ok_or("the menu letters aren't as expected");
        use_game(font(WIDE_LETTERS)?, font(PLAIN_LETTERS)?);
        Ok(())
    })
    .unwrap_or(Err("internal error"));
    match found {
        Ok(()) => println!("[settings] the menu has the game's own letters"),
        Err(e) => println!("[settings] the menu keeps its own letters: {e}"),
    }
}

/// The file a read-only open of `path` uses: the configured or prepared archive for
/// `global_cached.psarc` with keyboard menus on, else `None` (`path` as it is). Mends the
/// install's copy first ([`open`]), with keyboard menus on or off.
pub(crate) fn redirect(path: &Path, read_only: bool) -> Option<PathBuf> {
    if open(path, read_only) != Open::Read {
        return None;
    }
    static LETTERS: std::sync::Once = std::sync::Once::new();
    LETTERS.call_once(|| settings_letters(path));
    match KEYCAPS.get()? {
        Keycaps::Off => None,
        Keycaps::Configured(p) => Some(p.clone()),
        Keycaps::Auto(cache) => PREPARED
            .get_or_init(|| {
                // The first open prepares (or finds) it; later opens reuse the answer.
                let made = std::panic::catch_unwind(|| {
                    let (code, id) = crate::acit::start::language_now();
                    let words = aphelion_settings::words::lookup(code);
                    let words = crate::menu_prepare::RowWords::new(id, words);
                    crate::menu_prepare::prepare(path, cache, &words)
                })
                .unwrap_or(Err("internal error"));
                match made {
                    Ok(p) => {
                        ACTIVE.store(true, std::sync::atomic::Ordering::Release);
                        Some(p)
                    }
                    Err(e) => {
                        println!("[menu-keycaps] can't prepare the menu archive ({e}); menus keep the controller buttons");
                        None
                    }
                }
            })
            .clone(),
    }
}

/// The C side: the runtime's file opens
/// (Perihelion's aph_hooks.h) and the menus (menu_keycaps.rs).
pub mod ffi {
    use std::ffi::{CStr, c_char, c_int};
    use std::path::Path;

    /// A path from the C side: on Unix its own bytes, which need not be UTF-8; on Windows
    /// UTF-8, the code page the game's manifest sets.
    pub(super) fn from_c(p: &CStr) -> Option<&Path> {
        #[cfg(unix)]
        let s = Some(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(p.to_bytes()));
        #[cfg(not(unix))]
        let s = p.to_str().ok();
        s.filter(|s| !s.is_empty()).map(Path::new)
    }

    /// [`from_c`] the other way; `None` for a name the C side can't be given.
    pub(super) fn to_c(p: &Path) -> Option<&[u8]> {
        #[cfg(unix)]
        return Some(std::os::unix::ffi::OsStrExt::as_bytes(p.as_os_str()));
        #[cfg(not(unix))]
        p.to_str().map(str::as_bytes)
    }

    /// # Safety
    /// `p` is null or a NUL-terminated string.
    unsafe fn path<'a>(p: *const c_char) -> Option<&'a Path> {
        if p.is_null() {
            return None;
        }
        // SAFETY: the caller's contract.
        from_c(unsafe { CStr::from_ptr(p) })
    }

    /// `void aph_menu_archive_restore_game_data(const char* vfs_root, const char* hdd0,
    /// const char* cache)`: [`super::restore_game_data`]; `cache` may be null or empty.
    ///
    /// # Safety
    /// Each argument is null or a NUL-terminated string.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn aph_menu_archive_restore_game_data(
        vfs_root: *const c_char,
        hdd0: *const c_char,
        cache: *const c_char,
    ) {
        // SAFETY: the caller's contract.
        let (Some(root), Some(hdd0)) = (unsafe { path(vfs_root) }, unsafe { path(hdd0) }) else {
            return;
        };
        // SAFETY: the caller's contract.
        super::restore_game_data(root, hdd0, unsafe { path(cache) });
    }

    /// `int aph_menu_archive_open(const char* path, int read_only)`: [`super::open`]: -1 not
    /// the archive, 0 the install's write open (remembered), 1 a read-only open of it (after
    /// the install-time mend).
    ///
    /// # Safety
    /// `path` is null or a NUL-terminated string.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn aph_menu_archive_open(path: *const c_char, read_only: c_int) -> c_int {
        // SAFETY: the caller's contract.
        let Some(p) = (unsafe { self::path(path) }) else {
            return -1;
        };
        match super::open(p, read_only != 0) {
            super::Open::Other => -1,
            super::Open::Install => 0,
            super::Open::Read => 1,
        }
    }

    /// `void acit_menu_archive_restore_game_data(const char* vfs_root)` (C++ linkage: hence the
    /// Itanium-mangled name, on every target the game builds for, Windows' MinGW ABI included): [`super::restore_game_data`] for `PS3_HDD0_ROOT` and the menu-keycaps folder.
    ///
    /// # Safety
    /// `vfs_root` is null or a NUL-terminated string.
    #[unsafe(export_name = "_Z35acit_menu_archive_restore_game_dataPKc")]
    pub unsafe extern "C" fn acit_menu_archive_restore_game_data(vfs_root: *const c_char) {
        let hdd0 = std::env::var_os("PS3_HDD0_ROOT").filter(|v| !v.is_empty());
        // SAFETY: the caller's contract.
        let (Some(root), Some(hdd0)) = (unsafe { path(vfs_root) }, hdd0) else {
            return;
        };
        let cache = crate::menu_prepare::cache_folder();
        super::restore_game_data(root, Path::new(&hdd0), cache.as_deref());
    }

    /// `int acit_menu_archive_active(void)`: 1 while menus show keyboard keys.
    #[unsafe(no_mangle)]
    pub extern "C" fn acit_menu_archive_active() -> c_int {
        c_int::from(super::ACTIVE.load(std::sync::atomic::Ordering::Acquire))
    }

    /// `void aph_menu_archive_path(char* path, size_t capacity, int read_only)`: a read-only
    /// open of `global_cached.psarc` (after the install-time mend) goes to the menu archive,
    /// written over `path`; the install's write open is remembered. Left as it is otherwise.
    /// A name that doesn't fit empties `path`, so the open fails instead of using a cut name.
    ///
    /// # Safety
    /// `path` is null or a NUL-terminated string in a buffer of `capacity` bytes.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn aph_menu_archive_path(
        path: *mut c_char,
        capacity: usize,
        read_only: c_int,
    ) {
        // SAFETY: the caller's contract.
        let Some(opened) = (unsafe { self::path(path) }) else {
            return;
        };
        let Some(archive) = super::redirect(opened, read_only != 0) else {
            return;
        };
        // SAFETY: `path` holds `capacity` bytes; at most `capacity` are written.
        unsafe {
            let Some(bytes) = to_c(&archive).filter(|b| b.len() < capacity) else {
                if capacity > 0 {
                    *path = 0;
                }
                return;
            };
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), path.cast::<u8>(), bytes.len());
            *path.add(bytes.len()) = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("aph-menu-archive-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_read_only_original_keeps_its_time_on_the_mended_copy() {
        let d = scratch("readonly");
        let (original, copy, prepared) = (d.join("orig"), d.join("copy"), d.join("prep"));
        fs::write(&original, b"disc archive").unwrap();
        fs::write(&prepared, b"disc archive + keyboard menus").unwrap();
        fs::copy(&prepared, &copy).unwrap();
        let when =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
        File::options()
            .write(true)
            .open(&original)
            .unwrap()
            .set_modified(when)
            .unwrap();
        let mut ro = fs::metadata(&original).unwrap().permissions();
        ro.set_readonly(true);
        fs::set_permissions(&original, ro).unwrap();
        assert!(matches!(
            restore_copy(&original, &copy, &[prepared]),
            Restored::Mended(_)
        ));
        assert_eq!(fs::metadata(&copy).unwrap().modified().unwrap(), when);
        for p in [&original, &copy] {
            let mut rw = fs::metadata(p).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false, reason = "test cleanup")]
            rw.set_readonly(false);
            fs::set_permissions(p, rw).unwrap();
        }
        fs::remove_dir_all(d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_name_that_is_not_utf8_survives() {
        let c = c"/games/caf\xe9/packed/game/global_cached.psarc";
        let p = ffi::from_c(c).unwrap();
        assert_eq!(ffi::to_c(p), Some(c.to_bytes()));
        assert_eq!(open(p, true), Open::Read);
        assert!(ffi::from_c(c"").is_none());
    }

    #[test]
    fn matches_the_archive_path() {
        assert!(is_archive(
            "/hdd0/game/BCUS98124/USRDIR/packed/game/global_cached.psarc"
        ));
        assert!(is_archive("C:\\x\\PACKED\\Game\\Global_Cached.PSARC"));
        assert!(!is_archive("/packed/game/global_cached.psarc.tmp"));
        assert!(!is_archive("psarc"));
    }

    #[test]
    fn mends_the_install_copy_at_its_next_read() {
        let d = scratch("install");
        let root = d.join("disc");
        let original = original_in(&root);
        fs::create_dir_all(original.parent().unwrap()).unwrap();
        fs::write(&original, b"disc archive").unwrap();
        let cache = d.join("menu-keycaps");
        fs::create_dir_all(&cache).unwrap();
        let prepared = cache.join("global_cached-12-1.psarc");
        fs::write(&prepared, b"disc archive + keyboard menus").unwrap();
        let hdd0 = d.join("hdd0");
        restore_game_data(&root, &hdd0, Some(&cache));

        let copy = hdd0.join("game/BCUS98124/USRDIR/packed/game/global_cached.psarc");
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        assert_eq!(open(&copy, false), Open::Install);
        fs::copy(&prepared, &copy).unwrap(); // what the install writes
        assert_eq!(open(&copy, true), Open::Read);
        assert_eq!(fs::read(&copy).unwrap(), b"disc archive");
        // Only once, and only that path.
        fs::copy(&prepared, &copy).unwrap();
        assert_eq!(open(&copy, true), Open::Read);
        assert_eq!(fs::read(&copy).unwrap(), b"disc archive + keyboard menus");
        // At the next start it is mended; something that is not a prepared archive is not.
        restore_game_data(&root, &hdd0, Some(&cache));
        assert_eq!(fs::read(&copy).unwrap(), b"disc archive");
        fs::write(&copy, b"an update's archive").unwrap();
        assert_eq!(restore_copy(&original, &copy, &[prepared]), Restored::Other);
        let _ = fs::remove_dir_all(&d);
    }
}
