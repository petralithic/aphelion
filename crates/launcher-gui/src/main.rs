//! Aphelion's launcher: the players' window on macOS, Windows and Linux. It sets up each game
//! from the player's own copy, builds it with `aphelion build`,
//! edits settings, key bindings, mods and saves, checks for updates, and starts the game.
//!
//! `aphelion-launcher [--root DIR] [--snapshot DIR] [--headless] [--size WxH]
//! [--hidden-games] [--self-test] [--save-sync] [--play ID]`
//! `--play ID` starts a game (`acit`, `nexus`, ...) as Play does, for a shortcut or Steam: the window
//! shows only when there is something to say (app/direct.rs).
//! `--hidden-games` also lists the games that aren't finished, for tests.
//! `--save-sync` is the save sync helper (helper.rs): no window.
//! `--snapshot DIR` draws every screen to PNGs in DIR with no window. `--headless` runs the
//! whole launcher with no window, driven by `APH_LAUNCHER_SCRIPT` (app/mod.rs), so a test can
//! go through set up, the build and Play without touching anyone's screen. Both draw a window
//! of `--size` pixels, 1280x720 unless given.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod autostart;
mod build_step;
#[cfg(test)]
mod carry_over;
mod get;
mod gfx;
mod helper;
mod keys;
mod local_build;
mod net;
mod playing;
mod profile;
mod save_sync;
mod settings_file;
mod setup;
mod shortcut;
mod store;
mod sys;
mod util;
mod window;
mod zipio;

/// A child process with no console window of its own on Windows.
#[cfg_attr(
    not(windows),
    allow(clippy::missing_const_for_fn, reason = "not const on Windows")
)]
pub fn sys_hidden(c: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = c;
}

use app::App;
use gfx::Gfx;
use std::path::{Path, PathBuf};
use store::Store;

fn snapshot(a: &mut App, dir: &Path, n: &mut u32, name: &str) {
    a.layout();
    a.scroll = a.scroll_to;
    a.settle();
    a.layout();
    a.draw_frame();
    if let Some(png) = a.g.png() {
        let _ = std::fs::write(dir.join(format!("{n:02}-{name}.png")), png);
    }
    *n += 1;
}

/// Every screen and overlay to PNGs, 1280x720 at twice the pixels, with no window.
fn snapshots(a: &mut App, dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let mut n = 1;
    let mut shot = |a: &mut App, name: &str| snapshot(a, dir, &mut n, name);
    if a.games.len() > 1 {
        app::first_screen(a);
        shot(a, "games");
        for g in 1..a.games.len() {
            a.show_game(g);
            let id = a.s().prof.game.id;
            a.go(app::home);
            shot(a, &format!("{id}-home"));
            a.go(app::setup_screen);
            shot(a, &format!("{id}-setup"));
        }
        a.show_game(0);
    }
    a.go(app::home);
    shot(a, "home");
    a.go(app::setup_screen);
    shot(a, "setup");
    a.go(app::settings_screen);
    shot(a, "settings");
    a.key(app::Key::End);
    shot(a, "settings-end");
    for (f, name) in [
        (app::saves_screen as fn(&mut App), "saves"),
        (app::sync_screen, "save-sync"),
        (app::backups_screen, "backups"),
        (app::updates_screen, "updates"),
        (app::mods_screen, "mods"),
        (app::logs_screen, "logs"),
        (app::help_screen, "help"),
    ] {
        a.go(f);
        shot(a, name);
    }
    a.go(app::home);
    a.message("Backed up", "Your saves are in the backups folder.");
    shot(a, "dialog-message");
    a.confirm(
        "Replace the game?",
        "The game is already here. The new one is copied beside it and takes its place once it is whole.",
        "Replace",
        |_| {},
    );
    shot(a, "dialog-confirm");
    a.ov = app::Overlay::default();
    app::show_progress(
        a,
        "Copying the game",
        "PS3_GAME/USRDIR/packed/levels/axiom_city/level_cached.psarc",
        9 << 30,
        25 << 30,
    );
    shot(a, "working");
    a.task = None;
    a.ov = app::Overlay::default();
}

/// The launcher with no window: the script's keys in, `shot` PNGs out, until the script quits.
fn headless(a: &mut App) {
    loop {
        a.tick();
        for r in std::mem::take(&mut a.win) {
            if r == app::WinReq::Quit && a.close_requested() {
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
}

/// The single-instance mutex (a HANDLE as an address; 0: none), closed before a restart so
/// the new launcher can take it. Only the main thread touches it, so Relaxed is enough.
#[cfg(windows)]
static INSTANCE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Windows: one launcher at a time; a second start brings the first one forward.
#[cfg(windows)]
fn single_instance() -> bool {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    if std::env::var_os("APH_LAUNCHER_SCRIPT").is_some() {
        return true;
    }
    let name = sys::win::wide(std::ffi::OsStr::new("Aphelion-Launcher-single"));
    // SAFETY: a named mutex held for the life of the process; the name is NUL-terminated.
    let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    // SAFETY: reads the calling thread's last error.
    let first = !(h.is_null() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS);
    if first {
        INSTANCE.store(h as usize, std::sync::atomic::Ordering::Relaxed);
    } else {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            FindWindowW, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
        };
        // winit's class name: a folder window called Aphelion is not the launcher.
        let class = sys::win::wide(std::ffi::OsStr::new("Window Class"));
        let title = sys::win::wide(std::ffi::OsStr::new("Aphelion"));
        // SAFETY: NUL-terminated names; the calls take any window handle, and null is checked.
        unsafe {
            let w = FindWindowW(class.as_ptr(), title.as_ptr());
            if !w.is_null() {
                // Restoring a maximized window would shrink it.
                if IsIconic(w) != 0 {
                    ShowWindow(w, SW_RESTORE);
                }
                SetForegroundWindow(w);
            }
        }
    }
    first
}

/// Lets go of the single-instance mutex, so a launcher started now isn't turned away.
#[cfg(windows)]
fn release_instance() {
    let h = INSTANCE.swap(0, std::sync::atomic::Ordering::Relaxed);
    if h != 0 {
        // SAFETY: the handle CreateMutexW returned to single_instance, closed once (swapped out).
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(h as windows_sys::Win32::Foundation::HANDLE)
        };
    }
}

/// A new launcher is in place after an update: start it.
fn restart() {
    // Windows: the new launcher would find this one's mutex and quit at once.
    #[cfg(windows)]
    release_instance();
    let app = sys::app_bundle_path();
    if cfg!(target_os = "macos") && app.extension().is_some_and(|e| e == "app") {
        let _ = std::process::Command::new("open")
            .arg("-n")
            .arg(app)
            .spawn();
    } else {
        let _ = std::process::Command::new(sys::exe_path()).spawn();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--self-test") {
        std::process::exit(0);
    }
    let arg = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from)
    };
    let root = arg("--root").unwrap_or_else(sys::launcher_root);
    if args.iter().any(|a| a == "--save-sync") {
        let games: Vec<Store> = profile::offered(false)
            .map(|p| Store::new(root.join(p.folder), p))
            .collect();
        helper::run(&games);
        return;
    }
    let snap = arg("--snapshot");
    let play = arg("--play");
    #[cfg(windows)]
    if snap.is_none() && play.is_none() && !single_instance() {
        return;
    }
    let hidden = args.iter().any(|a| a == "--hidden-games");
    // A Crack in Time is the first, and its folder is the launcher's own.
    let games: Vec<Store> = profile::offered(hidden)
        .map(|p| Store::new(root.join(p.folder), p))
        .collect();
    if play.is_none() {
        games[0].clean_update_leftovers();
        games.iter().for_each(app::clean);
    } else {
        // Another launcher may be open, and those files its download.
        games[0].wait_for_install();
    }
    let cur = 0;
    let headless_run = args.iter().any(|x| x == "--headless");
    let (w, h) = arg("--size")
        .and_then(|s| {
            let s = s.to_string_lossy().into_owned();
            let (w, h) = s.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((1280.0, 720.0));
    if let Some(dir) = snap {
        let mut a = App::new(Gfx::new(w, h, 1.0), games, cur);
        a.fit(w, h);
        a.focused = true;
        snapshots(&mut a, &dir);
        return;
    }
    if games.len() > 1 {
        build_step::ask_kit();
    }
    let mut a = App::new(Gfx::new(w, h, 1.0), games, cur);
    a.fit(w, h);
    if let Some(id) = play {
        if !app::direct::start(&mut a, &id.to_string_lossy()) {
            return;
        }
    } else {
        app::first_screen(&mut a);
        a.quiet_update_check();
    }
    if headless_run {
        sys::set_headless();
        headless(&mut a);
        return;
    }
    match window::run(a) {
        Ok(true) => restart(),
        Ok(false) => {}
        Err(e) => {
            eprintln!("{e}");
            rfd::MessageDialog::new()
                .set_title("Aphelion")
                .set_description(e)
                .show();
            std::process::exit(1);
        }
    }
}
