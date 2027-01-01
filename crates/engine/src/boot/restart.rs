//! Restart Game (`rsx_host_ui_quit_requested() == 2`): once the quit has let saves finish, start
//! the game again with the arguments and environment it began with, so the new game reads
//! settings.txt afresh rather than the values boot put into its own environment. The launcher hands
//! the game settings.txt as environment too, and that wins over the file: what changed there since
//! the start goes into the new game's ([`follow`]). On Android the
//! launcher (the app's main process) starts the game activity again once this process has exited
//! ([`crate::android_restart`]).

#[cfg(all(unix, not(target_os = "android")))]
use super::sys;
use super::sys::elog;
#[cfg(not(target_os = "android"))]
use std::{collections::BTreeMap, ffi::OsString, sync::OnceLock};

/// The arguments and environment at start, before boot changes the environment.
#[cfg(not(target_os = "android"))]
struct Start {
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    settings: BTreeMap<String, String>,
}

#[cfg(not(target_os = "android"))]
static START: OnceLock<Start> = OnceLock::new();

/// Takes the snapshot; first thing in `main`. Android needs none: the launcher starts the game.
pub fn remember() {
    #[cfg(not(target_os = "android"))]
    START.get_or_init(|| Start {
        args: std::env::args_os().collect(),
        env: std::env::vars_os().collect(),
        settings: settings(),
    });
}

#[cfg(not(target_os = "android"))]
fn settings() -> BTreeMap<String, String> {
    std::env::var_os("APH_SETTINGS_FILE")
        .and_then(|path| std::fs::read(path).ok())
        .map(|text| values(&String::from_utf8_lossy(&text)))
        .unwrap_or_default()
}

/// The settings in settings.txt's `text`, read as the launcher does (`settings_file.rs`), old names included.
#[cfg(not(target_os = "android"))]
fn values(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| {
            let (k, v) = (k.trim().to_ascii_uppercase(), v.trim());
            let k = k
                .strip_prefix("RACACIT_")
                .map_or_else(|| k.clone(), |rest| format!("APH_{rest}"));
            let bare = v.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
            (k, bare.unwrap_or(v).to_owned())
        })
        .collect()
}

/// Puts the settings that changed from `was` to `now` into `env`. A value there that isn't the file's old one is
/// the launcher's own or a mod's, and stays.
#[cfg(not(target_os = "android"))]
fn follow(
    env: &mut Vec<(OsString, OsString)>,
    was: &BTreeMap<String, String>,
    now: &BTreeMap<String, String>,
) {
    for (key, value) in now.iter().filter(|(k, v)| was.get(*k) != Some(*v)) {
        let given = env.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key));
        match (given, was.get(key)) {
            (Some((_, given)), Some(old)) if *given == **old => *given = value.into(),
            (None, None) => env.push((key.into(), value.into())),
            _ => {}
        }
    }
}

#[cfg(not(target_os = "android"))]
fn command(start: &Start) -> std::io::Result<std::process::Command> {
    let mut env = start.env.clone();
    follow(&mut env, &start.settings, &settings());
    #[cfg(all(windows, feature = "game-acit"))]
    if let Some(program) = std::env::current_exe()?.parent() {
        crate::upscaler_rows::tell(&mut env, program);
    }
    let mut c = std::process::Command::new(std::env::current_exe()?);
    c.args(start.args.iter().skip(1)).env_clear().envs(env);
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

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    #[test]
    fn a_restart_takes_what_the_menu_changed_and_nothing_else() {
        let was =
            values("# APH_A=9\nAPH_A=1\nAPH_MOD=1\nRACACIT_OLD=\"x y\"\r\nAPH_KEPT=5\nAPH_OWN=1\n");
        assert_eq!(was["APH_OLD"], "x y");
        assert_eq!(was["APH_A"], "1");
        let now = values(
            "APH_A=2\nAPH_MOD=2\nRACACIT_OLD=x y\nAPH_KEPT=5\nAPH_OWN=2\nAPH_OLD=z\nAPH_NEW=3\n",
        );
        let pairs = |p: &[(&str, &str)]| -> Vec<(OsString, OsString)> {
            p.iter().map(|(k, v)| (k.into(), v.into())).collect()
        };
        // The launcher's: the file's values, but a mod's for APH_MOD, and no APH_OWN.
        let mut env = pairs(&[
            ("PATH", "p"),
            ("aph_a", "1"),
            ("APH_MOD", "7"),
            ("APH_OLD", "x y"),
            ("APH_KEPT", "5"),
        ]);
        follow(&mut env, &was, &now);
        let want = pairs(&[
            ("PATH", "p"),
            ("aph_a", "2"),
            ("APH_MOD", "7"),
            ("APH_OLD", "z"),
            ("APH_KEPT", "5"),
            ("APH_NEW", "3"),
        ]);
        assert_eq!(env, want);
    }
}
