//! Restart Game (`rsx_host_ui_quit_requested() == 2`): once the quit has let saves finish, start
//! the game again with the arguments and environment it began with, so the new game reads
//! settings.txt afresh rather than the values boot put into its own environment. On Android the
//! launcher (the app's main process) starts the game activity again once this process has exited
//! ([`crate::android_restart`]).

#[cfg(all(unix, not(target_os = "android")))]
use super::sys;
use super::sys::elog;
#[cfg(not(target_os = "android"))]
use std::{ffi::OsString, sync::OnceLock};

/// The arguments and environment at start, before boot changes the environment.
#[cfg(not(target_os = "android"))]
struct Start {
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
}

#[cfg(not(target_os = "android"))]
static START: OnceLock<Start> = OnceLock::new();

/// Takes the snapshot; first thing in `main`. Android needs none: the launcher starts the game.
pub fn remember() {
    #[cfg(not(target_os = "android"))]
    START.get_or_init(|| Start {
        args: std::env::args_os().collect(),
        env: std::env::vars_os().collect(),
    });
}

#[cfg(not(target_os = "android"))]
fn command(start: &Start) -> std::io::Result<std::process::Command> {
    let mut c = std::process::Command::new(std::env::current_exe()?);
    c.args(start.args.iter().skip(1))
        .env_clear()
        .envs(start.env.iter().map(|(k, v)| (k, v)));
    Ok(c)
}

/// Starts the new game. Returns when it could not (and on Windows once the new process runs):
/// the caller then quits.
pub fn now() {
    #[cfg(target_os = "android")]
    {
        elog!(
            "{}",
            if crate::android_restart::request() {
                "[quit] restarting: the launcher starts the game again"
            } else {
                "[quit] restart request failed -- quitting instead"
            }
        );
    }
    #[cfg(windows)]
    {
        let started = START
            .get()
            .ok_or_else(|| std::io::Error::other("no start snapshot"))
            .and_then(command)
            .and_then(|mut c| c.spawn());
        match started {
            Ok(child) => elog!("[quit] restarting: new game process {}", child.id()),
            Err(e) => elog!(
                "[quit] restart failed (error {}) -- quitting instead",
                e.raw_os_error().unwrap_or(0)
            ),
        }
    }
    #[cfg(all(unix, not(target_os = "android")))]
    {
        use std::os::unix::process::CommandExt;
        // From `aphelion play`, exit and let the launcher start a fresh game: it reads
        // settings.txt again (an exec here would keep the old environment, so settings marked
        // "after restart" never applied) and the new process starts clean, where an exec
        // inherited this one's signal mask and thread state and could hang at boot.
        if std::env::var_os("APH_RESTART_VIA_LAUNCHER").is_some_and(|v| v == "1") {
            elog!("[quit] restarting: the launcher starts the game again");
            sys::exit_now(75); // crates/launcher/src/session.rs RESTART_CODE
        }
        let why = match START.get().map(command) {
            Some(Ok(mut c)) => {
                elog!(
                    "[quit] restarting: {}",
                    std::env::current_exe().unwrap_or_default().display()
                );
                sys::flush_all();
                if let Some(arg0) = START.get().and_then(|s| s.args.first()) {
                    c.arg0(arg0);
                }
                c.exec().to_string()
            }
            _ => "no executable path".to_string(),
        };
        elog!("[quit] restart failed ({why}) -- quitting instead");
    }
}
