//! Whether the game still runs, for a launcher that closed after starting it: the game holds
//! `data/playing.lock` open until it ends, and one it restarts itself as holds it on.

use std::fs::File;
use std::io;
use std::path::Path;
use std::process::Command;

/// The lock, for `game`, which inherits the open file. Dropped here once it has started. None when
/// a game holds it.
pub fn hold(lock: &Path, game: &mut Command) -> io::Result<Option<File>> {
    // Somebody who only looks has it for a moment.
    let mut held = take(lock)?;
    for _ in 0..5 {
        if held.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        held = take(lock)?;
    }
    let Some(f) = held else {
        return Ok(None);
    };
    inherit(&f, game)?;
    Ok(Some(f))
}

/// A game holds the lock. A file that can't be opened for another reason counts as no game.
pub fn running(lock: &Path) -> bool {
    lock.exists() && matches!(take(lock), Ok(None))
}

#[cfg(unix)]
pub fn take(lock: &Path) -> io::Result<Option<File>> {
    let f = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock)?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

/// Opened so that nobody else can open it: a lock would belong to this process alone.
#[cfg(windows)]
pub fn take(lock: &Path) -> io::Result<Option<File>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    match File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .share_mode(0)
        .open(lock)
    {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed()) => Ok(None),
        Err(e) => Err(e),
    }
}

/// In the game's process only, so nothing else started meanwhile holds the lock too.
#[cfg(unix)]
#[expect(clippy::unnecessary_wraps, reason = "Windows can fail here")]
fn inherit(f: &File, game: &mut Command) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let fd = f.as_raw_fd();
    // SAFETY: between fork and exec this only calls fcntl, which is async-signal-safe. The caller
    // keeps the file open until the game has started; closed sooner, fcntl fails and so does the
    // start.
    unsafe {
        game.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

#[cfg(windows)]
fn inherit(f: &File, _: &mut Command) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    // SAFETY: a live handle this file owns.
    if unsafe {
        SetHandleInformation(
            f.as_raw_handle().cast(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Held by each test that starts a game: a program starting meanwhile keeps a copy of the other
/// test's lock until its own code runs.
#[cfg(test)]
pub static ONE_GAME: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    #[test]
    fn a_started_game_holds_the_lock_until_it_ends() {
        let _one = ONE_GAME.lock();
        let lock = std::env::temp_dir().join(format!("aph-playing-{}", std::process::id()));
        assert!(!running(&lock), "no file yet");
        let mut game = if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("30");
            c
        };
        let held = hold(&lock, &mut game).unwrap().expect("nobody plays");
        let mut game = game.stdout(Stdio::null()).spawn().unwrap();
        // The launcher closes.
        drop(held);
        assert!(running(&lock));
        assert!(
            hold(&lock, &mut Command::new("none")).unwrap().is_none(),
            "not a second game"
        );
        game.kill().unwrap();
        game.wait().unwrap();
        assert!(!running(&lock));
        std::fs::remove_file(&lock).unwrap();
    }
}
