//! One game session: the game runs in its own process group, the profile stays locked until it
//! exits, and Ctrl-C or SIGTERM stops the whole group: SIGTERM, which the game answers as it does
//! Quit Game, letting a save in progress finish, then SIGKILL once it has had its time.
//! Windows has no process groups to signal, and the game, a windowed program, isn't on the
//! launcher's console to get the Ctrl-C: the launcher closes the game's window instead, and ends
//! the game after the same time.

use std::io;
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Set by the signal handler; read by the wait loop. SeqCst: the handler and the loop share
/// nothing else.
static STOP: AtomicBool = AtomicBool::new(false);
/// The game gives a save in progress 10 s to finish (crates/engine frame_clock.rs, `SAVE_WAIT_US`);
/// this is that and a little more.
const SAVE_GRACE: Duration = Duration::from_secs(12);
/// For the killed processes to be gone.
#[cfg(unix)]
const REAP_GRACE: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// The game exits with this code to ask for a restart with the same options (settings that
/// need one).
pub const RESTART_CODE: i32 = 75;

#[cfg(unix)]
extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// True if the session was cancelled (Ctrl-C or SIGTERM).
pub fn cancelled() -> bool {
    STOP.load(Ordering::SeqCst)
}

/// A cancelled session stays closed even if the game exits with its restart code.
pub fn should_restart(status: &ExitStatus) -> bool {
    status.code() == Some(RESTART_CODE) && !cancelled()
}

#[cfg(unix)]
fn signal_group(group: i32, signal: i32) -> io::Result<bool> {
    // SAFETY: kill(2) with a negative pid signals that process group; no memory is shared.
    if unsafe { libc::kill(-group, signal) } == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    // macOS answers EPERM, not ESRCH, for a group whose members have all exited but are
    // not reaped yet: the game is gone either way (Ctrl-C right as it quit,
    // 2026-12-09, `aphelion play` then exited 1 instead of 130). The group is our own child's.
    if matches!(error.raw_os_error(), Some(libc::ESRCH | libc::EPERM)) {
        Ok(false)
    } else {
        Err(error)
    }
}

pub fn run(command: &mut Command) -> io::Result<ExitStatus> {
    STOP.store(false, Ordering::SeqCst);
    #[cfg(windows)]
    return run_windows(command);
    #[cfg(unix)]
    run_unix(command, SAVE_GRACE)
}

#[cfg(unix)]
fn run_unix(command: &mut Command, grace: Duration) -> io::Result<ExitStatus> {
    use std::os::unix::process::CommandExt;
    let handler = stop as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    let old_int = unsafe { libc::signal(libc::SIGINT, handler) };
    let old_term = unsafe { libc::signal(libc::SIGTERM, handler) };
    let result = (|| {
        // Keep cancellation scoped to this launch, including the game's own children.
        let mut child = command.process_group(0).spawn()?;
        let group = child.id() as i32;
        let mut stopping = None;
        loop {
            let exited = child.try_wait()?;
            if cancelled() {
                let start = match stopping {
                    Some(start) => start,
                    None => {
                        signal_group(group, libc::SIGTERM)?;
                        *stopping.insert(Instant::now())
                    }
                };
                if !signal_group(group, 0)? {
                    return child.wait();
                }
                if start.elapsed() >= grace {
                    signal_group(group, libc::SIGKILL)?;
                    let status = child.wait()?;
                    let reaping = Instant::now();
                    while signal_group(group, 0)? {
                        if reaping.elapsed() >= REAP_GRACE {
                            return Err(io::Error::other(
                                "cancelled game process group still present",
                            ));
                        }
                        thread::sleep(POLL_INTERVAL);
                    }
                    return Ok(status);
                }
            } else if let Some(status) = exited {
                return Ok(status);
            }
            thread::sleep(POLL_INTERVAL);
        }
    })();
    // SAFETY: restores the dispositions saved above.
    unsafe {
        libc::signal(libc::SIGINT, old_int);
        libc::signal(libc::SIGTERM, old_term);
    }
    result
}

#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler},
    UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE},
};

/// The console's Ctrl-C, Ctrl-Break and close button, on a thread of its own, every time. (The C
/// runtime's `signal` takes one and then lets the next end the launcher, with the game still
/// running and the profile free for a second one.)
#[cfg(windows)]
unsafe extern "system" fn console_stop(event: u32) -> i32 {
    STOP.store(true, Ordering::SeqCst);
    if event != CTRL_C_EVENT && event != CTRL_BREAK_EVENT {
        // The console closes: Windows ends the launcher when this returns, or after some 5 s.
        // Until then the profile stays locked and the game is being closed.
        thread::sleep(SAVE_GRACE);
    }
    1
}

/// Asks the windows of process `pid` to close, as their close button does.
#[cfg(windows)]
fn close_windows(pid: u32) {
    unsafe extern "system" fn each(window: HWND, pid: LPARAM) -> i32 {
        let mut owner = 0u32;
        // SAFETY: a window handle from EnumWindows and a place for its process id; a message
        // without pointers.
        unsafe {
            GetWindowThreadProcessId(window, &raw mut owner);
            if owner as LPARAM == pid {
                PostMessageW(window, WM_CLOSE, 0, 0);
            }
        }
        1
    }
    // SAFETY: a callback with the signature EnumWindows wants, called before this returns.
    unsafe { EnumWindows(Some(each), pid as LPARAM) };
}

/// The Windows wait: closes the game's window when the session is stopped, and ends the game if
/// that hasn't in [`SAVE_GRACE`].
#[cfg(windows)]
fn run_windows(command: &mut Command) -> io::Result<ExitStatus> {
    // SAFETY: a handler with the signature the console wants, taken off again below.
    unsafe { SetConsoleCtrlHandler(Some(console_stop), 1) };
    let result = (|| {
        let mut child = command.spawn()?;
        let mut stopping: Option<Instant> = None;
        let mut asked: Option<Instant> = None;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            if cancelled() {
                let start = *stopping.get_or_insert_with(Instant::now);
                if start.elapsed() >= SAVE_GRACE {
                    let _ = child.kill();
                    return child.wait();
                }
                // Again each second: a game still starting has no window to ask yet.
                if asked.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                    asked = Some(Instant::now());
                    close_windows(child.id());
                }
            }
            thread::sleep(POLL_INTERVAL);
        }
    })();
    // SAFETY: as above.
    unsafe { SetConsoleCtrlHandler(Some(console_stop), 0) };
    result
}

/// Takes an exclusive, non-blocking lock on `file`; false if someone else holds it. The OS
/// releases it when the file closes, including after a crash.
pub fn try_lock(file: &std::fs::File) -> bool {
    file.try_lock().is_ok()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Runs a shell script as the game, stopped after half a second.
    fn stopped(script: &str, grace: Duration) -> ExitStatus {
        let stop = thread::spawn(|| {
            thread::sleep(Duration::from_millis(500));
            STOP.store(true, Ordering::SeqCst);
        });
        let status = run_unix(Command::new("sh").arg("-c").arg(script), grace).unwrap();
        stop.join().unwrap();
        STOP.store(false, Ordering::SeqCst);
        status
    }

    /// The launcher ended the game after 2 s, and the game itself gives a save 10.
    #[test]
    fn a_stopped_game_finishes_its_save() {
        let wait = "while :; do sleep 0.05; done";
        let s = stopped(
            &format!("trap 'sleep 2.5; exit 7' TERM; {wait}"),
            SAVE_GRACE,
        );
        assert_eq!(s.code(), Some(7));
        // One that never answers is ended.
        let s = stopped(&format!("trap '' TERM; {wait}"), Duration::from_millis(200));
        assert_eq!(s.code(), None);
    }
}
