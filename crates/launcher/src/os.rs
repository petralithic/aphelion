//! The few system calls that differ between macOS, Linux and Windows: permission bits, links,
//! free space, the local time, what counts as this system's executable, and replacing the
//! running launcher.

use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

/// The game's file name in a build folder: `acit`, or `acit.exe` on Windows.
pub fn game_exe() -> String {
    format!("acit{}", std::env::consts::EXE_SUFFIX)
}

/// `path` made absolute with links resolved. On Windows without the `\\?\` prefix that
/// `canonicalize` adds when a plain path works: CMake, compilers and messages don't take it.
pub fn canonical(path: &Path) -> io::Result<std::path::PathBuf> {
    let p = path.canonicalize()?;
    #[cfg(windows)]
    {
        let s = p.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return Ok(std::path::PathBuf::from(format!(r"\\{rest}")));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\")
            && rest.as_bytes().get(1) == Some(&b':')
            && rest.len() < 260
        {
            return Ok(std::path::PathBuf::from(rest));
        }
    }
    Ok(p)
}

/// The Unix permission bits; on Windows a stand-in from the read-only flag, so copies compare.
pub fn mode(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode()
    }
    #[cfg(windows)]
    {
        if meta.is_dir() {
            0o755
        } else if meta.permissions().readonly() {
            0o444
        } else {
            0o644
        }
    }
}

/// Sets the Unix permission bits; Windows keeps its own access rules (nothing to do).
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(windows)]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// Sets the modification time of a file or folder. Windows needs write-attributes access to
/// set it (a read-only open is refused) and backup semantics to open a folder at all.
pub fn set_modified(path: &Path, time: std::time::SystemTime) -> io::Result<()> {
    let times = fs::FileTimes::new().set_modified(time);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
        };
        fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?
            .set_times(times)
    }
    #[cfg(not(windows))]
    {
        fs::File::open(path)?.set_times(times)
    }
}

/// Creates one folder only its owner can read (Unix `0700`; on Windows the user's own folders
/// are private already).
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(windows)]
    {
        fs::create_dir(path)
    }
}

/// A symbolic link at `link` to `target`. Windows allows those only with Developer Mode or
/// administrator rights, so there a folder falls back to a junction and a file to a copy
/// (never a hard link: a write through it would change the player's original). A relative
/// `target` is relative to the link's folder: a real symlink keeps it relative, and the
/// fallbacks resolve it there.
pub fn symlink(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let resolved = if target.is_relative() {
            link.parent().unwrap_or_else(|| Path::new(".")).join(target)
        } else {
            target.to_path_buf()
        };
        let dir = fs::metadata(&resolved).is_ok_and(|m| m.is_dir());
        let linked = if dir {
            symlink_dir(target, link)
        } else {
            symlink_file(target, link)
        };
        if linked.is_ok() {
            return Ok(());
        }
        if !dir {
            return fs::copy(&resolved, link).map(drop);
        }
        // A junction needs an absolute target; made through the reparse-point API, not
        // `cmd /C mklink /J`, whose parsing breaks on paths holding & ^ % or ).
        junction::create(canonical(&resolved)?, link).map_err(|e| {
            io::Error::other(format!(
                "couldn't link {} to {}: {e}",
                link.display(),
                resolved.display()
            ))
        })
    }
}

/// Bytes free to this user on the volume holding `dir`.
pub fn free_bytes(dir: &Path) -> io::Result<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).map_err(io::Error::other)?;
        // SAFETY: statvfs reads the NUL-terminated path and writes only into `stats`.
        let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(path.as_ptr(), &raw mut stats) } != 0 {
            return Err(io::Error::last_os_error());
        }
        #[allow(
            clippy::useless_conversion,
            reason = "the field widths differ between systems"
        )]
        Ok(u64::from(stats.f_bavail) * u64::from(stats.f_frsize))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut free = 0u64;
        // SAFETY: a NUL-terminated wide path; the call writes only the one u64 asked for.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &raw mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(free)
        }
    }
}

/// The local date and time, `YYYY-MM-DD HH:MM:SS +HHMM`.
pub fn local_time() -> String {
    #[cfg(unix)]
    let (y, mo, d, h, mi, s, off_min) = {
        // SAFETY: time(2) and localtime_r(3) write only into the locals passed to them.
        unsafe {
            let now = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            libc::localtime_r(&raw const now, &raw mut tm);
            (
                i64::from(tm.tm_year) + 1900,
                tm.tm_mon + 1,
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min,
                tm.tm_sec,
                tm.tm_gmtoff / 60,
            )
        }
    };
    #[cfg(windows)]
    let (y, mo, d, h, mi, s, off_min) = {
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
        // SAFETY: both calls write only into the structs passed to them.
        unsafe {
            let mut t = std::mem::zeroed();
            GetLocalTime(&raw mut t);
            let mut tz: TIME_ZONE_INFORMATION = std::mem::zeroed();
            let id = GetTimeZoneInformation(&raw mut tz);
            // TIME_ZONE_ID_STANDARD (1) and _DAYLIGHT (2) add their bias; _UNKNOWN (0, no
            // daylight saving) means Bias alone.
            let bias = tz.Bias
                + match id {
                    1 => tz.StandardBias,
                    2 => tz.DaylightBias,
                    _ => 0,
                };
            (
                i64::from(t.wYear),
                i32::from(t.wMonth),
                i32::from(t.wDay),
                i32::from(t.wHour),
                i32::from(t.wMinute),
                i32::from(t.wSecond),
                i64::from(-bias),
            )
        }
    };
    format!(
        "{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} {}{:02}{:02}",
        if off_min < 0 { '-' } else { '+' },
        off_min.abs() / 60,
        off_min.abs() % 60
    )
}

/// What `is_native_executable` accepts, for messages.
pub const EXECUTABLE_KIND: &str = if cfg!(target_os = "macos") {
    "Mac"
} else if cfg!(windows) {
    "Windows"
} else {
    "Linux"
};

/// A program this system runs: a 64-bit Mach-O or universal binary on macOS, an ELF on Linux
/// (both with an execute bit), a PE (`MZ`) on Windows.
pub fn is_native_executable(path: &Path) -> io::Result<bool> {
    use std::io::Read;
    let meta = fs::metadata(path)?;
    if !meta.is_file() || (cfg!(unix) && mode(&meta) & 0o111 == 0) {
        return Ok(false);
    }
    let mut magic = [0u8; 4];
    fs::File::open(path)?.read_exact(&mut magic)?;
    Ok(if cfg!(target_os = "macos") {
        matches!(magic, [0xcf, 0xfa, 0xed, 0xfe] | [0xca, 0xfe, 0xba, 0xbe])
    } else if cfg!(windows) {
        magic[..2] == *b"MZ"
    } else {
        magic == *b"\x7fELF"
    })
}

/// Runs `command` in place of this process. Unix replaces it (exec); Windows has no exec, so
/// the launcher waits for the new one and leaves with its exit code, so the caller drops its
/// profile lock (and any other handle on the profile) first. Returns only on failure.
pub fn exec_replace(command: &mut Command) -> io::Error {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.exec()
    }
    #[cfg(windows)]
    {
        match command.status() {
            Ok(status) => std::process::exit(status.code().unwrap_or(1)),
            Err(e) => e,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_time_has_the_documented_shape() {
        let t = local_time();
        let b = t.as_bytes();
        assert_eq!(t.len(), 25, "{t}");
        assert_eq!(
            (b[4], b[7], b[10], b[13], b[16], b[19]),
            (b'-', b'-', b' ', b':', b':', b' ')
        );
        assert!(matches!(b[20], b'+' | b'-'), "{t}");
    }

    #[test]
    fn this_test_binary_is_a_native_executable() {
        let me = std::env::current_exe().unwrap();
        assert!(is_native_executable(&me).unwrap());
        assert!(!is_native_executable(Path::new(file!())).unwrap_or(false));
    }

    #[test]
    fn free_space_of_the_temp_folder_is_known() {
        assert!(free_bytes(&std::env::temp_dir()).unwrap() > 0);
    }
}
