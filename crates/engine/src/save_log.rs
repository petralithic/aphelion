//! "Save the log" in the Settings menu: a copy of this run's log where the player finds it, in
//! the device's Downloads. The launchers offer it too, for a game that doesn't start.

use std::ffi::{c_int, c_void};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// This run's log so far.
fn source() -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    return crate::boot::android::log::run_log();
    #[cfg(not(target_os = "android"))]
    std::env::var_os("APH_LOG_FILE").map(PathBuf::from)
}

/// The first of the player's folders that is there: Downloads, or a phone's Documents.
fn folder(home: &Path) -> PathBuf {
    ["Download", "Downloads", "Documents"]
        .iter()
        .map(|d| home.join(d))
        .find(|d| d.is_dir())
        .unwrap_or_else(|| home.to_path_buf())
}

fn home() -> Option<PathBuf> {
    if cfg!(target_os = "android") {
        return Some("/storage/emulated/0".into());
    }
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name).map(PathBuf::from)
}

/// Copies `log` into `dir` as aphelion-log-`when`.txt, or -2 and so on when there is one.
fn copy(log: &Path, dir: &Path, when: &str) -> io::Result<PathBuf> {
    let mut from = File::open(log)?;
    let mut n = 1;
    let (to, mut file) = loop {
        let name = match n {
            1 => format!("aphelion-log-{when}.txt"),
            n => format!("aphelion-log-{when}-{n}.txt"),
        };
        let to = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&to) {
            Ok(f) => break (to, f),
            // Android says either for a file another install left there.
            Err(e)
                if n < 100
                    && matches!(
                        e.kind(),
                        io::ErrorKind::AlreadyExists | io::ErrorKind::PermissionDenied
                    ) =>
            {
                n += 1;
            }
            Err(e) => return Err(e),
        }
    };
    if let Err(e) = io::copy(&mut from, &mut file) {
        drop(file);
        let _ = fs::remove_file(&to);
        return Err(e);
    }
    Ok(to)
}

/// Saves it, and what the row says then.
pub fn save() -> &'static str {
    unsafe extern "C" {
        fn fflush(stream: *mut c_void) -> c_int;
    }
    // SAFETY: null flushes every C stream: the log has what was printed until now.
    unsafe { fflush(std::ptr::null_mut()) };
    let (Some(log), Some(home)) = (source(), home()) else {
        return "No log";
    };
    let when = perihelion_runtime::local_time::stamp();
    match copy(&log, &folder(&home), &when) {
        Ok(to) => {
            eprintln!("[log] saved as {}", to.display());
            "Saved to Downloads"
        }
        Err(e) => {
            eprintln!("[log] not saved: {e}");
            "Couldn't save"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_is_copied_to_downloads_and_never_over_another() {
        let t = std::env::temp_dir().join(format!("aph-save-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        fs::create_dir_all(&t).unwrap();
        assert_eq!(folder(&t), t);
        fs::create_dir(t.join("Documents")).unwrap();
        fs::create_dir(t.join("Downloads")).unwrap();
        let to = folder(&t);
        assert_eq!(to, t.join("Downloads"));
        let log = t.join("log.txt");
        fs::write(&log, "one").unwrap();
        assert_eq!(
            copy(&log, &to, "now").unwrap(),
            to.join("aphelion-log-now.txt")
        );
        fs::write(&log, "two").unwrap();
        assert_eq!(
            copy(&log, &to, "now").unwrap(),
            to.join("aphelion-log-now-2.txt")
        );
        assert_eq!(fs::read(to.join("aphelion-log-now.txt")).unwrap(), b"one");
        assert!(copy(&t.join("none"), &to, "now").is_err());
        assert_eq!(fs::read_dir(&to).unwrap().count(), 2);
        fs::remove_dir_all(&t).unwrap();
    }
}
