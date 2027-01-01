//! "Save the log" in the Settings menu: a copy of this run's log where the player finds it, in
//! the device's Downloads, with the two runs before it: after a hang or a crash the player starts
//! the game again to save it. The launchers offer it too, for a game that doesn't start.

use std::ffi::{c_int, c_void};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// This run's log so far.
fn source() -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    return crate::boot::android::log::run_log();
    #[cfg(not(target_os = "android"))]
    std::env::var_os("APH_LOG_FILE").map(PathBuf::from)
}

/// How many earlier runs go along, and the newest bytes of each.
const EARLIER: usize = 2;
const EARLIER_BYTES: u64 = 4 << 20;

/// The runs before `log`, newest first: beside it on a phone, in `logs` beside it elsewhere. Their
/// names have the time in them, so they sort by it.
fn earlier(log: &Path) -> Vec<PathBuf> {
    let Some(dir) = log.parent() else {
        return Vec::new();
    };
    let named = |dir: &Path, start: &str| -> Vec<PathBuf> {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                name.starts_with(start) && name.ends_with(".txt") && p != log
            })
            .collect()
    };
    let mut all = named(dir, "run-");
    if all.is_empty() {
        all = named(&dir.join("logs"), "log-");
    }
    all.sort_by(|a, b| b.cmp(a));
    all.truncate(EARLIER);
    all
}

/// Writes `log` and the runs before it. One of those that can't be read is left out.
fn write_all(log: &mut File, before: &[PathBuf], to: &mut File) -> io::Result<()> {
    io::copy(log, to)?;
    for p in before {
        let Ok(mut f) = File::open(p) else { continue };
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        writeln!(to, "\n---- an earlier run: {name} ----")?;
        let len = f.metadata()?.len();
        if len > EARLIER_BYTES {
            writeln!(to, "[log] its newest {} MB", EARLIER_BYTES >> 20)?;
            f.seek(SeekFrom::Start(len - EARLIER_BYTES))?;
        }
        io::copy(&mut f.take(EARLIER_BYTES), to)?;
    }
    Ok(())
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

/// Copies `log` and the runs before it into `dir` as aphelion-log-`when`.txt, or -2 and so on when there is one.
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
    if let Err(e) = write_all(&mut from, &earlier(log), &mut file) {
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

    #[test]
    fn the_two_runs_before_go_along() {
        let t = std::env::temp_dir().join(format!("aph-save-log-runs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let (phone, computer, to) = (t.join("runs"), t.join("data"), t.join("to"));
        for d in [&phone, &computer.join("logs"), &to] {
            fs::create_dir_all(d).unwrap();
        }
        for n in 1..=4 {
            fs::write(
                phone.join(format!("run-2027010{n}-000000.txt")),
                format!("p{n}"),
            )
            .unwrap();
            fs::write(
                computer.join(format!("logs/log-2027010{n}.txt")),
                format!("c{n}"),
            )
            .unwrap();
        }
        fs::write(computer.join("log.txt"), "now").unwrap();
        let saved = |log: &Path| fs::read_to_string(copy(log, &to, "x").unwrap()).unwrap();
        assert_eq!(
            saved(&phone.join("run-20270104-000000.txt")),
            "p4\n---- an earlier run: run-20270103-000000.txt ----\np3\
             \n---- an earlier run: run-20270102-000000.txt ----\np2"
        );
        let c = saved(&computer.join("log.txt"));
        assert!(c.starts_with("now\n") && c.contains("c4") && c.contains("c3"));
        assert!(!c.contains("c2"));
        fs::remove_dir_all(&t).unwrap();
    }
}
