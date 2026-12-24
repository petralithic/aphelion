//! `aph-route playcheck`: checks `aphelion play` the way the owner starts it, without touching
//! the owner's profile. It copies `profiles/default` (under its lock, APFS clones) to a
//! throwaway `aph-playcheck` profile, runs `aphelion play --profile aph-playcheck --offscreen` (no window, muted, no real input), waits for the main menu in the
//! game log, then stops it with SIGINT as Ctrl-C would and expects a clean exit (130, the game
//! gone). The owner's save files must hash the same afterwards; the throwaway profile is removed.
//! The copy runs the Remastered look (ray-traced lighting where the GPU traces in hardware), so
//! the check covers the heavier start; its report quotes the log's look and tracing lines.

use crate::sys::{self, CANCEL};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

const PROFILE: &str = "aph-playcheck";
/// Marks a throwaway profile this check made, so only those are ever removed.
const MARKER: &str = "aph-playcheck.txt";
const MENU_TIMEOUT: Duration = Duration::from_secs(300);
const EXIT_TIMEOUT: Duration = Duration::from_secs(20);

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            files_under(&e.path(), out);
        } else if kind.is_file() {
            out.push(e.path());
        }
    }
}

fn remove_throwaway(test: &Path) -> bool {
    if !test.exists() {
        return true;
    }
    if test.is_symlink() || !test.join(MARKER).is_file() {
        println!(
            "playcheck: {} exists and isn't a playcheck copy; left alone",
            test.display()
        );
        return false;
    }
    sys::remove_quietly(test);
    !test.exists()
}

fn tail(path: &Path, lines: usize) -> String {
    let text = fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// The folder holding the owner's profiles: `profiles`, or `profiles/1.20` before the launcher
/// moved them there (as the launcher's `Home::profile`: only when the moved default is absent).
pub fn profiles(home: &Path) -> PathBuf {
    let flat = home.join("profiles");
    let old = home.join("profiles/1.20");
    if !flat.join("default").exists() && old.join("default").exists() {
        old
    } else {
        flat
    }
}

/// Appends `APH_LOOK=remastered` to a throwaway copy's settings.txt (made if missing).
fn remastered(settings: &Path) -> bool {
    use std::io::Write as _;
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(settings)
        .and_then(|mut f| f.write_all(b"\nAPH_LOOK=remastered\n"))
        .is_ok()
}

/// The game log's look and ray-tracing lines: what the Remastered start ran with.
fn look_lines(log: &str) -> String {
    log.lines()
        .filter(|l| l.contains("[remaster] look") || l.contains("ray-traced shadows:"))
        .take(4)
        .collect::<Vec<_>>()
        .join("\n")
}

/// True if it reached the menu and exited cleanly with the owner's saves unchanged.
pub fn run(aphelion: &Path, home: &Path) -> bool {
    let profiles = profiles(home);
    let owner = profiles.join("default");
    let test = profiles.join(PROFILE);
    if !remove_throwaway(&test) {
        return false;
    }
    let Ok(lock) = fs::File::open(owner.join("session.lock")) else {
        println!("playcheck: no owner profile at {}", owner.display());
        return false;
    };
    if !sys::try_lock_exclusive(&lock) {
        println!("playcheck: the owner profile is running; not competing");
        return false;
    }
    let mut saves = Vec::new();
    files_under(&owner.join("hdd0/home/00000001/savedata"), &mut saves);
    saves.sort();
    let before = sys::hashes(&saves);
    let copied = Command::new("/bin/cp")
        .args(["-c", "-R", "-p"])
        .arg(&owner)
        .arg(&test)
        .status()
        .is_ok_and(|s| s.success());
    drop(lock);
    if !copied || fs::write(test.join(MARKER), "aph-route playcheck throwaway copy\n").is_err() {
        println!("playcheck: couldn't copy the owner profile");
        let _ = fs::write(test.join(MARKER), "");
        remove_throwaway(&test);
        return false;
    }
    // The copy carries the owner's last game.log, whose main-menu line would end the wait
    // before this launch has started (and SIGINT the launcher before its handler is in).
    for old in ["game.log", "previous-game.log"] {
        let _ = fs::remove_file(test.join(old));
    }
    // The copy starts in Remastered with its defaults (ray-traced lighting where the GPU traces
    // in hardware), whatever look the owner last played: a later line in settings.txt wins.
    if !remastered(&test.join("settings.txt")) {
        println!("playcheck: couldn't set the copy's look to Remastered");
        remove_throwaway(&test);
        return false;
    }
    let out_path = test.join("playcheck-launcher.txt");
    let (Ok(out), Ok(err)) = (
        fs::File::create(&out_path),
        fs::File::create(test.join("playcheck-launcher-err.txt")),
    ) else {
        remove_throwaway(&test);
        return false;
    };
    let start = Instant::now();
    let mut child = match Command::new(aphelion)
        .args(["play", "--profile", PROFILE, "--offscreen"])
        .env("APHELION_HOME", home)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            println!("playcheck: couldn't start {}: {e}", aphelion.display());
            remove_throwaway(&test);
            return false;
        }
    };
    let log = test.join("game.log");
    let mut menu = None;
    let mut problem = None;
    while start.elapsed() < MENU_TIMEOUT && !CANCEL.load(Ordering::SeqCst) {
        if let Ok(Some(status)) = child.try_wait() {
            problem = Some(format!("aphelion exited before the menu: {status}"));
            break;
        }
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.contains("main menu opens") || text.contains("PRESS START skipped") {
            menu = Some(start.elapsed());
            break;
        }
        thread::sleep(Duration::from_secs(1));
    }
    if menu.is_none() && problem.is_none() {
        problem = Some(format!("no main menu within {} s", MENU_TIMEOUT.as_secs()));
    }
    // Stop it as Ctrl-C does: aphelion stops the game's process group and exits 130.
    let mut status = None;
    if child.try_wait().ok().flatten().is_none() {
        // SAFETY: kill(2) on our own child's pid.
        unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
        let stopping = Instant::now();
        while stopping.elapsed() < EXIT_TIMEOUT {
            if let Ok(Some(s)) = child.try_wait() {
                status = Some(s);
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if status.is_none() {
            let _ = child.kill();
            let _ = child.wait();
            problem.get_or_insert_with(|| {
                format!(
                    "aphelion didn't exit {} s after SIGINT",
                    EXIT_TIMEOUT.as_secs()
                )
            });
        } else if status.and_then(|s| s.code()) != Some(130) {
            problem.get_or_insert_with(|| {
                format!("aphelion exited {} after SIGINT, not 130", status.unwrap())
            });
        }
    }
    // The idle gate saw no game before this check, so a game now is this check's.
    let gone = (0..50).any(|_| {
        let running = sys::pgrep_exact("acit");
        if running {
            thread::sleep(Duration::from_millis(100));
        }
        !running
    });
    if !gone {
        problem.get_or_insert_with(|| "a game process is still running after the exit".into());
    }
    if sys::hashes(&saves) != before {
        problem.get_or_insert_with(|| "the owner's save files changed".into());
    }
    let ok = problem.is_none();
    match &problem {
        None => println!(
            "playcheck: main menu after {:.1} s; clean exit (130, game gone); owner saves unchanged\n{}",
            menu.unwrap().as_secs_f64(),
            look_lines(&fs::read_to_string(&log).unwrap_or_default())
        ),
        Some(p) => println!(
            "playcheck: FAILED: {p}\n--- launcher\n{}\n--- game.log (tail)\n{}",
            tail(&out_path, 20),
            tail(&log, 30)
        ),
    }
    remove_throwaway(&test);
    ok
}

#[cfg(test)]
mod tests {
    use super::{look_lines, remastered};

    #[test]
    fn the_copy_starts_remastered_and_reports_its_tracing() {
        let dir = std::env::temp_dir().join(format!("aph-playcheck-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = dir.join("settings.txt");
        std::fs::write(&s, "APH_LOOK=classic").unwrap();
        assert!(remastered(&s));
        let text = std::fs::read_to_string(&s).unwrap();
        // The last APH_LOOK wins in `aphelion play`.
        assert_eq!(
            text.lines().rev().find(|l| l.starts_with("APH_LOOK=")),
            Some("APH_LOOK=remastered")
        );
        std::fs::remove_dir_all(&dir).unwrap();
        let log = "boot\n[vk] ray-traced shadows: available (Metal)\nx\n[remaster] look remastered (APH_LOOK): rt_shadows, taa\n";
        assert_eq!(
            look_lines(log),
            "[vk] ray-traced shadows: available (Metal)\n[remaster] look remastered (APH_LOOK): rt_shadows, taa"
        );
    }
}
