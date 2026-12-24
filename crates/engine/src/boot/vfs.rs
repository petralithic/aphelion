//! Where the PS3's mount points live on the host (was main.cpp's `derive_vfs_root` and
//! `map_cellfs_devices`).

use std::ffi::{CStr, CString, c_char};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

unsafe extern "C" {
    /// perihelion-runtime: the host folder the PS3 mount points map into.
    static mut ppu_vfs_root: *const c_char;
    /// cellFs's own entry points (Rename, Mkdir, Unlink...) translate through a table of their
    /// own, which defaults to `./gamedata/<device>/`.
    fn cellfs_add_path_mapping(ps3_prefix: *const c_char, host_path: *const c_char);
}

/// The folder holding PS3_GAME, from `<root>/PS3_GAME/USRDIR/EBOOT.elf`: separators made `/`,
/// the last three components stripped (each only where there is a `/` left), `.` when nothing
/// remains.
pub fn root_of(eboot: &str) -> String {
    let mut s = eboot.replace('\\', "/");
    for _ in 0..3 {
        if let Some(i) = s.rfind('/') {
            s.truncate(i);
        }
    }
    if s.is_empty() { ".".into() } else { s }
}

/// Sets the root: `PS3_VFS_ROOT`, else from the program's path. The raw sys_fs layer (Bink's IO
/// thread opens movies through it) reads the root from the environment, so it goes there too.
fn set_root(eboot: &str) -> &'static CStr {
    static ROOT: OnceLock<CString> = OnceLock::new();
    let root = ROOT.get_or_init(|| {
        let r = std::env::var("PS3_VFS_ROOT")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                let r = root_of(eboot);
                super::sys::put_env("PS3_VFS_ROOT", &r);
                r
            });
        CString::new(r).unwrap_or_else(|_| c".".into())
    });
    // SAFETY: written before any guest thread; the string lives for the process.
    unsafe { ppu_vfs_root = root.as_ptr() };
    root
}

/// An absolute folder with a trailing `/`, as cellFs's table wants it: `_fullpath` on Windows
/// (the folder need not exist), `realpath` elsewhere (it must).
fn host_dir(p: &str) -> Option<CString> {
    #[cfg(windows)]
    let abs: PathBuf = std::path::absolute(p).ok()?;
    #[cfg(not(windows))]
    let abs: PathBuf = std::fs::canonicalize(p).ok()?;
    CString::new(format!("{}/", abs.display())).ok()
}

fn map(prefix: &CStr, dir: &str) {
    if let Some(h) = host_dir(dir) {
        // SAFETY: NUL-terminated prefix and path; cellFs copies them.
        unsafe { cellfs_add_path_mapping(prefix.as_ptr(), h.as_ptr()) };
    }
}

/// Points cellFs's table at the directories every open uses: the install step's renames on
/// /dev_hdd0 missed that tree before.
fn map_devices(root: &str) {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    map(c"/dev_bdvd/", root);
    map(c"/dev_hdd1/", root);
    if cfg!(windows)
        && let Some(h1) = env("PS3_HDD1_ROOT")
    {
        map(c"/dev_hdd1/", &h1);
    }
    if let Some(h0) = env("PS3_HDD0_ROOT") {
        map(c"/dev_hdd0/", &h0);
    }
}

/// A cache of another menu archive's pieces is removed ([`crate::menu_cache`]).
fn check_menu_cache(root: &Path) {
    use crate::menu_archive::{original_in, redirect};
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    };
    // As `map_devices` places /dev_hdd1.
    let hdd1 = if cfg!(windows) {
        env("PS3_HDD1_ROOT")
    } else {
        None
    };
    let hdd1 = hdd1.unwrap_or_else(|| root.to_path_buf());
    let hdd0 = env("PS3_HDD0_ROOT");
    crate::menu_cache::check_all(&hdd1, hdd0.as_deref(), || {
        let original = original_in(root);
        redirect(&original, true).unwrap_or(original)
    });
}

/// The root from the program's path, the menu archive's game data restored (before the game
/// checks its data: GitHub #169), and cellFs's devices mapped. Returns the root.
pub fn setup(eboot: &Path) -> &'static CStr {
    let root = set_root(&eboot.to_string_lossy());
    let r = root.to_string_lossy();
    super::sys::elog!("[boot] VFS root: {r}");
    // SAFETY: a NUL-terminated root.
    unsafe { crate::menu_archive::ffi::acit_menu_archive_restore_game_data(root.as_ptr()) };
    check_menu_cache(Path::new(&*r));
    map_devices(&r);
    root
}

#[cfg(test)]
mod tests {
    use super::root_of;

    #[test]
    fn roots_as_before() {
        assert_eq!(root_of("/g/RC/PS3_GAME/USRDIR/EBOOT.elf"), "/g/RC");
        assert_eq!(
            root_of("C:\\Games\\RC\\PS3_GAME\\USRDIR\\EBOOT.elf"),
            "C:/Games/RC"
        );
        assert_eq!(root_of("PS3_GAME/USRDIR/EBOOT.elf"), "PS3_GAME"); // as strrchr left it
        assert_eq!(root_of("EBOOT.elf"), "EBOOT.elf");
        assert_eq!(root_of("/PS3_GAME/USRDIR/EBOOT.elf"), ".");
    }
}
