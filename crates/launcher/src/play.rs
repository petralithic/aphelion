//! `aphelion play`: A Crack in Time with a persistent, isolated profile. A port of Aphelion's
//! manual player (play-acit and acit-player.rs) with the same checks, game environment and
//! profile layout, reading its builds and profiles from Aphelion's data home (home.rs).

use crate::home::Home;
use crate::session;
use crate::tree::sha256;
use crate::versions;
use aphelion_files::level_check;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const HELP: &str = "\
aphelion play [--profile NAME] [--latest | --previous | --release] [--mute]
              [--trackpad | --raw-mouse] [--background-window] [--frame-intervals PATH] [--check]
              [--sync] [--compile-shaders startup|background]
A Crack in Time, NA BCUS98124 with its 1.20 update (let your PS3 download the update for
your disc and dump it with the disc; see `aphelion setup`).
Builds: --latest (default) is the newest installed play build, with no frame-rate cap unless one is set
in Settings > Game > Frame rate (game speed stays 1x); --previous the build it replaced (aphelion install-build keeps it); --release the
installed Mac release build as shipped (60 FPS cap, its own MoltenVK).
Save sync (docs/save-sync.md): pair the profile with another device once (in the game, F1 >
Saves; or --pair, which shows a ticket to enter there and waits for it; --pair-with TICKET uses
the other device's), or set
APH_SAVESYNC_DIR. The profile's saves are then pulled before the game starts, pushed as the game
saves and after it closes; slots both changed are merged, and replaced copies go to
save-backups/. --sync does just the pull and push and exits.
Sound is on; --mute turns it off (--audio is accepted and changes nothing).
Keys: WASD move; Space confirm/jump; E back; F attack; Q triangle; Esc pause (Start); Tab or M
select; arrows or 1/3/4/2 d-pad; left click fire; right click aim (L2); Ctrl L1; Right Shift R2;
Left Shift (or V) L3/sprint; B R3. Shooter mode uses L1 for alternate jump. Saved custom bindings override these.
Click the window to turn the camera with the mouse (or IJKL); F1 opens settings and frees the
pointer; F3 cycles the FPS counter (off, compact, full); F11 fullscreen. Quit with F1 > Quit
game, or Quit Game in the pause menu.
--trackpad (default) follows macOS pointer acceleration; --raw-mouse turns it off.
--background-window opens the game as an inactive background app.
--frame-intervals PATH records guest presentation intervals through PATH.request.
--compile-shaders startup (the default) builds every shader this profile has used before play,
behind a progress bar while the game waits at its title screen (Esc or Circle skips);
background builds them while playing. Without it, F1 > Graphics > Shaders decides.
--check checks the build, executable, assets and driver and prints the settings without
starting the game or changing the profile.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Build {
    Latest,
    Previous,
    Release,
}

struct Options {
    profile: String,
    build: Build,
    audio: bool,
    trackpad: bool,
    background_window: bool,
    frame_intervals: Option<PathBuf>,
    /// `--compile-shaders`: `APH_COMPILE_SHADERS` for this launch, over the saved setting.
    compile_shaders: Option<&'static str>,
    check: bool,
    /// Save sync only: pull and push this profile's saves, then exit without starting the game.
    sync_only: bool,
    /// `--pair`: `Some(None)` offers a ticket, `Some(Some(t))` uses another device's.
    pair: Option<Option<String>>,
    /// Test runs (aph-route playcheck): no window, muted, pad input from a file only.
    offscreen: bool,
}

fn parse(args: &[OsString]) -> io::Result<Option<Options>> {
    let mut o = Options {
        profile: "default".into(),
        build: Build::Latest,
        audio: true,
        trackpad: true,
        background_window: false,
        frame_intervals: None,
        compile_shaders: None,
        check: false,
        sync_only: false,
        pair: None,
        offscreen: false,
    };
    let mut build: Option<Build> = None;
    let mut set_build = |b: Build| match build {
        Some(old) if old != b => Err(io::Error::other(
            "pick one of --latest, --previous and --release",
        )),
        _ => {
            build = Some(b);
            Ok(())
        }
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let arg = arg.to_str().unwrap_or("");
        match arg {
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(None);
            }
            "--check" => o.check = true,
            "--sync" => o.sync_only = true,
            "--pair" => o.pair = Some(None),
            "--pair-with" => {
                let t = args
                    .next()
                    .and_then(|t| t.to_str())
                    .ok_or_else(|| io::Error::other("--pair-with needs a ticket"))?;
                o.pair = Some(Some(t.to_owned()));
            }
            "--audio" => o.audio = true,
            "--mute" => o.audio = false,
            "--offscreen" => o.offscreen = true,
            "--background-window" => o.background_window = true,
            "--frame-intervals" => {
                let path = PathBuf::from(
                    args.next()
                        .ok_or_else(|| io::Error::other("--frame-intervals needs a path"))?,
                );
                o.frame_intervals = Some(if path.is_absolute() {
                    path
                } else {
                    env::current_dir()?.join(path)
                });
            }
            "--compile-shaders" => {
                o.compile_shaders = Some(match args.next().and_then(|v| v.to_str()) {
                    Some("startup") => "startup",
                    Some("background") => "background",
                    _ => {
                        return Err(io::Error::other(
                            "--compile-shaders needs startup or background",
                        ));
                    }
                });
            }
            "--latest" => set_build(Build::Latest)?,
            "--previous" => set_build(Build::Previous)?,
            "--release" => set_build(Build::Release)?,
            "--trackpad" => o.trackpad = true,
            "--raw-mouse" => o.trackpad = false,
            "--classic-camera" => {
                return Err(io::Error::other(
                    "the classic-camera player is gone; every build uses the direct camera",
                ));
            }
            // Old commands named the version; 1.20 is the only one now.
            "1.20" | "u120" => {}
            "1.00" => {
                return Err(io::Error::other(
                    "Aphelion plays update 1.20 only; let your PS3 download the update for your disc and dump it with the disc",
                ));
            }
            "--profile" => {
                o.profile = args
                    .next()
                    .and_then(|v| v.to_str())
                    .ok_or_else(|| io::Error::other("--profile needs a name"))?
                    .into()
            }
            _ => {
                return Err(io::Error::other(format!(
                    "unknown option {arg:?}; see aphelion play --help"
                )));
            }
        }
    }
    o.build = build.unwrap_or(Build::Latest);
    if o.profile.is_empty()
        || !o
            .profile
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(io::Error::other(
            "profile names use letters, numbers, - or _",
        ));
    }
    if o.offscreen {
        o.audio = false;
    }
    Ok(Some(o))
}

/// `APH_*` options saved in a profile's settings.txt, in order, minus the ones the
/// launcher owns.
/// The frame-rate cap the launcher sets when settings.txt has none: play builds run unlocked,
/// as fast as frames are ready (game time still follows the wall clock; the vblank rate
/// follows the cap). A cap the
/// player picked in Settings > Game > Frame rate is in `options` and wins; the release keeps
/// the game's own 60.
/// When shaders compile: `--compile-shaders`, else the saved `APH_COMPILE_SHADERS`, else
/// before play (Perihelion's `prewarm::Setting`: only `background`, `off` and `0` mean while
/// playing).
fn compile_shaders(flag: Option<&'static str>, options: &[(&str, &str)]) -> &'static str {
    flag.unwrap_or_else(|| {
        let saved = options
            .iter()
            .rev()
            .find(|(k, _)| *k == "APH_COMPILE_SHADERS")
            .map(|(_, v)| v.trim().to_ascii_lowercase());
        match saved.as_deref() {
            Some("background" | "off" | "0") => "background",
            _ => "startup",
        }
    })
}

fn default_fps_cap(build: Build, options: &[(&str, &str)]) -> Option<&'static str> {
    (build != Build::Release && !options.iter().any(|(k, _)| *k == "APH_FPS_CAP"))
        .then_some("unlocked")
}

fn saved_options(text: &str) -> Vec<(&str, &str)> {
    text.lines()
        .filter_map(|line| {
            let line = line.split('#').next().unwrap().trim();
            let (key, value) = line.split_once('=')?;
            let key = key.trim();
            let value = value.trim();
            (key.starts_with("APH_")
                && !matches!(
                    key,
                    "APH_SETTINGS_FILE" | "APH_HLE_SPURS" | "APH_START_LEVEL"
                )
                && !value.is_empty())
            .then_some((key, value))
        })
        .collect()
}

/// A profile's settings.txt, with keys saved under the old `RACACIT_` prefix read as `APH_`
/// (profiles from before the rename, #280). Reading never rewrites the file; a launch does,
/// through [`migrate_settings`].
fn read_settings(path: &Path) -> io::Result<String> {
    Ok(legacy_keys_as_aph(&fs::read_to_string(path)?))
}

/// Renames a profile's old `RACACIT_` keys to `APH_` in settings.txt itself, once, before a
/// launch (written to a temporary file and renamed over it), moves the Mac's old Presentation
/// default ([`present_mode_as_new_default`]), and returns the new text.
fn migrate_settings(path: &Path) -> io::Result<String> {
    let old = fs::read_to_string(path)?;
    let new = present_mode_as_new_default(&legacy_keys_as_aph(&old), cfg!(target_vendor = "apple"));
    if new != old {
        let tmp = path.with_extension("txt.migrating");
        // A profile that can't be rewritten still launches, read through the old names.
        if let Err(e) = fs::write(&tmp, &new).and_then(|()| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(&tmp);
            eprintln!(
                "Settings: couldn't update {} ({e}); this launch reads it as updated.",
                path.display()
            );
            return Ok(new);
        }
        println!(
            "Settings: updated {} (old key names or defaults).",
            path.display()
        );
    }
    Ok(new)
}

/// The line [`present_mode_as_new_default`] adds once it has run, so a player who picks Newest
/// frame again keeps it.
const PRESENT_MODE_MOVED: &str = "# Presentation: the old default (mailbox) moved to Low latency (immediate) on the Mac, 2026-12";

/// On a Mac (`apple`), a settings.txt with `APH_PRESENT_MODE=mailbox` gets Low latency
/// (`immediate`) instead, once: every launch and the in-game menu wrote the old default out, so
/// an existing profile would otherwise never get the new one (Low latency showed frames 8 ms
/// sooner at the same frame rate). The marker line keeps a
/// later choice of Newest frame. Elsewhere `mailbox` stays the default and nothing changes.
fn present_mode_as_new_default(text: &str, apple: bool) -> String {
    if !apple || text.lines().any(|l| l.trim() == PRESENT_MODE_MOVED) {
        return text.to_owned();
    }
    let mut moved = false;
    let mut out: Vec<String> = text
        .lines()
        .map(|line| match line.split_once('=') {
            Some((k, v))
                if k.trim() == "APH_PRESENT_MODE" && v.trim().eq_ignore_ascii_case("mailbox") =>
            {
                moved = true;
                "APH_PRESENT_MODE=immediate".to_owned()
            }
            _ => line.to_owned(),
        })
        .collect();
    if !moved {
        return text.to_owned();
    }
    out.push(PRESENT_MODE_MOVED.to_owned());
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut joined = out.join(nl);
    joined.push_str(nl);
    joined
}

fn legacy_keys_as_aph(text: &str) -> String {
    let has_new_aim = text.lines().any(|line| {
        let trimmed = line.trim_start();
        // Normalize RACACIT_ like the rename below, so a pre-rename new key counts.
        let key = trimmed
            .strip_prefix("RACACIT_")
            .or_else(|| trimmed.strip_prefix("APH_"))
            .unwrap_or("");
        key.starts_with("AIM_ASSIST=") || key.starts_with("AIM_ASSIST ")
    });
    let mut out: String = text
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            let indent = &line[..line.len() - trimmed.len()];
            let normalized = trimmed
                .strip_prefix("RACACIT_")
                .map_or_else(|| trimmed.to_owned(), |rest| format!("APH_{rest}"));
            let mapped = if !has_new_aim {
                match normalized
                    .strip_prefix("APH_TOUCH_AIM_ASSIST")
                    .filter(|rest| {
                        rest.starts_with('=') || rest.starts_with(' ') || rest.starts_with('\t')
                    }) {
                    Some(rest) => format!("APH_AIM_ASSIST{rest}"),
                    None => normalized,
                }
            } else {
                normalized
            };
            format!("{indent}{mapped}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// The installed release's game: builds/release holds an unpacked Aphelion-*-macos folder,
/// whose builds/vNNN-u120 is the update 1.20 game.
fn release_binary(release: &Path) -> io::Result<PathBuf> {
    let builds = release.join("builds");
    let mut found = Vec::new();
    for entry in fs::read_dir(&builds).map_err(|e| {
        io::Error::other(format!(
            "no release installed at {} ({e}); see aphelion install-release",
            builds.display()
        ))
    })? {
        let dir = entry?.path();
        let name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_owned();
        if name.starts_with('v') && name.ends_with("-u120") && dir.join("ACIT").is_file() {
            found.push(dir.join("ACIT"));
        }
    }
    found.sort();
    found.pop().ok_or_else(|| {
        io::Error::other(format!(
            "the release at {} has no update 1.20 build",
            builds.display()
        ))
    })
}

/// What the build's build.txt says it is (`note`, else the first 12 hex of its SHA-256), or
/// the release folder's version.
/// The pack folder `name` for a profile: the profile's own when it holds a pack (`pack.txt`),
/// else the data home's shared `packs/<name>` when that does, else the profile's (absent: the
/// game then runs without a pack).
fn pack_dir(profile: &Path, home: &Path, name: &str) -> PathBuf {
    let own = profile.join(name);
    let shared = home.join("packs").join(name);
    if !own.join("pack.txt").exists() && shared.join("pack.txt").exists() {
        shared
    } else {
        own
    }
}

/// The light pack: the profile's `light-pack` folder when it has one, else the data home's
/// `packs/light-pack`.
fn light_pack(profile: &Path, home: &Path) -> PathBuf {
    let own = profile.join("light-pack");
    if own.is_dir() {
        own
    } else {
        home.join("packs").join("light-pack")
    }
}

fn describe(home: &Home, o: &Options, binary: &Path) -> String {
    match o.build {
        Build::Release => {
            let v = fs::read_to_string(binary.parent().unwrap().join("version.txt"))
                .unwrap_or_default();
            format!("release build v{}", v.trim())
        }
        Build::Latest | Build::Previous => {
            let slot = if o.build == Build::Latest {
                "latest"
            } else {
                "previous"
            };
            let record =
                fs::read_to_string(home.builds().join(slot).join("build.txt")).unwrap_or_default();
            let field = |k: &str| crate::home::value(&record, k).filter(|v| !v.is_empty());
            match field("note").or_else(|| field("sha256").map(|h| h[..12].to_owned())) {
                Some(what) => format!("{slot} build ({what})"),
                None => format!("{slot} build"),
            }
        }
    }
}

pub fn main(args: &[OsString]) -> io::Result<()> {
    let Some(o) = parse(args)? else {
        return Ok(());
    };
    let home = Home::load()?;
    let g = &home.game_data;
    let binary = match o.build {
        Build::Release if !cfg!(target_os = "macos") => {
            return Err(io::Error::other(
                "--release plays an installed Mac release; it is macOS only",
            ));
        }
        Build::Release => release_binary(&home.release())?,
        Build::Latest => home.build("latest"),
        Build::Previous => home.build("previous"),
    };
    let elf = versions::elf(g);
    // macOS: the release, and a build from `aphelion build`, carry their own MoltenVK and
    // Vulkan loader beside the game. Linux and Windows use the system's Vulkan driver.
    let driver = cfg!(target_os = "macos").then(|| {
        let bundled = binary.parent().unwrap().join("lib/MoltenVK_icd.json");
        if o.build == Build::Release || bundled.is_file() {
            bundled
        } else {
            g.join("acit1832/MoltenVK_icd.json")
        }
    });
    let sfo = g.join("game/PS3_GAME/PARAM.SFO");
    for path in [Some(&binary), Some(&elf), driver.as_ref(), Some(&sfo)]
        .into_iter()
        .flatten()
    {
        if !path.is_file() {
            return Err(io::Error::other(format!(
                "required file missing: {}",
                path.display()
            )));
        }
    }
    check_disc_levels(g)?;
    if !versions::is_update_120(g)? {
        return Err(io::Error::other(
            "the game data needs the BCUS98124 update 1.20 (update/PARAM.SFO and USRDIR); dump it from your console",
        ));
    }
    if sha256(&elf)? != versions::ELF_SHA256 {
        return Err(io::Error::other(
            "update/EBOOT.ELF isn't the update 1.20 executable",
        ));
    }
    let root = home.profile(&o.profile);
    let savedata = root.join("hdd0/home/00000001/savedata");
    if let Some(ticket) = &o.pair {
        return pair(&root, ticket.as_deref());
    }
    let build_name = describe(&home, &o, &binary);
    println!(
        "Aphelion: A Crack in Time, profile {}, {build_name}",
        o.profile
    );
    println!("Saves: {}", savedata.display());
    if !o.trackpad {
        println!("Pointer: raw mouse, no macOS acceleration");
    }
    if o.check {
        println!("Build: {}", binary.display());
        if let Some(path) = &o.frame_intervals {
            println!("Guest-presentation intervals: {}", path.display());
        }
        println!("Metal shader math: safe (MoltenVK fast math disabled).");
        let saved = read_settings(&root.join("settings.txt")).unwrap_or_default();
        let options = saved_options(&saved);
        match options
            .iter()
            .find(|(k, _)| *k == "APH_ASYNC_PIPELINES")
            .map(|(_, v)| *v)
        {
            None | Some("wait") => println!(
                "Shader compilation: background threads, draws wait (no skipped passes); known pipelines pre-built at start."
            ),
            Some("0") => println!(
                "Shader compilation: synchronous on the render thread (APH_ASYNC_PIPELINES=0)."
            ),
            Some(v) => {
                println!("Shader compilation: APH_ASYNC_PIPELINES={v} from settings.txt.")
            }
        }
        println!(
            "{}",
            if compile_shaders(o.compile_shaders, &options) == "background" {
                "Shaders: compiled while playing (APH_COMPILE_SHADERS=background)."
            } else {
                "Shaders: every known shader compiled before play, behind a progress bar (APH_COMPILE_SHADERS=startup)."
            }
        );
        for (key, fallback) in [("APH_BIND_L1", "Left Ctrl"), ("APH_BIND_L2", "Mouse3")] {
            let value = options
                .iter()
                .rev()
                .find(|(k, _)| *k == key)
                .map_or(fallback, |(_, v)| *v);
            println!("{key}={value} (saved custom binding or launcher default)");
        }
        println!(
            "Build, executable, assets and Vulkan driver exist. {} saved options reload on launch. No game launched or profile changed.",
            options.len()
        );
        for (key, value) in &options {
            if matches!(
                *key,
                "APH_SKIP_CLANK"
                    | "APH_RES_SCALE"
                    | "APH_DISPLAY_MODE"
                    | "APH_WINDOW_SIZE"
                    | "APH_MONITOR"
                    | "APH_BEST_MODE"
                    | "APH_ASPECT"
            ) {
                println!("{key}={value}");
            }
        }
        return Ok(());
    }
    fs::create_dir_all(&root)?;
    crate::os::set_mode(&root, 0o700)?;
    // The OS releases the advisory lock, also after a crash. Saves are never deleted.
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("session.lock"))?;
    if !session::try_lock(&lock) {
        return Err(io::Error::other("this profile is already running"));
    }
    let save = savedata.join("BCUS98124_SAVE_1");
    if !savedata.is_dir() {
        // A developer's game data may carry a seed save (the Clank scene); a player's has
        // none, and the profile starts with no saves (New Game, or import saves).
        let seed = g.join("saved-scene-worker1829/final-savedata");
        let seeded = seed.is_dir();
        publish_initial_saves(&root, &savedata, |stage| {
            if seeded {
                copy_save(&seed, &stage.join("BCUS98124_SAVE_1"))
            } else {
                Ok(())
            }
        })?;
        if seeded {
            println!("Initialized a separate copy of the Clank save; select Load Game.");
        }
    }
    fs::create_dir_all(root.join("hdd0/game"))?;
    let vfs = versions::update_vfs(g, &root)?;
    // Save sync: pull before the game reads its saves. A failed sync never stops play.
    let store = sync_store(&root, &o);
    if let Some(t) = &store {
        report_sync(
            "pull",
            aphelion_savesync::pull(&savedata, &root.join("save-backups"), t.as_ref()),
        );
        if o.sync_only {
            report_sync("push", aphelion_savesync::push(&savedata, t.as_ref()));
            return Ok(());
        }
    } else if o.sync_only {
        return Err(io::Error::other(
            "save sync is off: pair this profile with --pair, or set APH_SAVESYNC_DIR",
        ));
    }
    // Closed while the game runs: the game process owns sync then (its watcher pushes each save
    // the game finishes, and the menu's Saves page syncs and pairs; crates/engine
    // savesync_menu.rs), and two open on one sync home (two nodes with one key, each saving its
    // own copy of the store) would undo each other's writes. The push after play opens it again.
    drop(store);
    let settings = root.join("settings.txt");
    if !settings.exists() {
        fs::write(&settings, "APH_KBM=1\nAPH_FPS=1\n")?;
    }
    let log_path = root.join("game.log");
    if log_path.exists() {
        fs::rename(&log_path, root.join("previous-game.log"))?;
    }
    let mut log = fs::File::create(&log_path)?;
    let mut cmd = Command::new(&binary);
    cmd.arg(&elf).current_dir(&root).stdin(Stdio::null());
    for (key, _) in env::vars_os() {
        if key.to_str().is_some_and(|k| {
            [
                "APH_", "APH_", "PS3", "PAD_", "RSX_", "SPU_", "PPU_", "GCM_", "SDL_", "APH_",
            ]
            .iter()
            .any(|prefix| k.starts_with(prefix))
        }) {
            cmd.env_remove(key);
        }
    }
    // Manual play is not an agent session, whatever shell it starts from. The native debug
    // taps can truncate an inherited path and grow all session.
    cmd.env_remove("RCCIT_AGENT_SESSION")
        .env_remove("AUDIO_WAV")
        .env_remove("AUDIO_WAV8");
    if let Some(path) = &o.frame_intervals {
        cmd.env("APH_FRAME_INTERVALS", path);
    }
    if o.background_window {
        cmd.env("SDL_MAC_BACKGROUND_APP", "1")
            .env("SDL_WINDOW_ACTIVATE_WHEN_SHOWN", "0")
            .env("SDL_WINDOW_NO_ACTIVATION_WHEN_SHOWN", "1")
            .env("SDL_WINDOW_ACTIVATE_WHEN_RAISED", "0");
    }
    cmd.env("PS3_VFS_ROOT", vfs)
        .env("PS3_HDD0_ROOT", root.join("hdd0"))
        .env("APH_SETTINGS_FILE", &settings)
        .env("APH_HLE_SPURS", "1")
        // Restart Game exits with RESTART_CODE and this launcher plays again, settings and all.
        .env("APH_RESTART_VIA_LAUNCHER", "1")
        .env("APH_KBM", "1")
        .env("APH_FPS", "1")
        // Shooter makes L1 an alternate jump. Use L2 for right-click aim/strafe; Left Shift is
        // L3/sprint and R2 moves to Right Shift. Saved options below still win for custom keys.
        .env("APH_BIND_L1", "Left Ctrl")
        .env("APH_BIND_L2", "Mouse3")
        .env("APH_BIND_R2", "Right Shift")
        .env("APH_BIND_L3", "Left Shift,V")
        .env("APH_AUTOSKIP_MOVIES", "1")
        .env("APH_SKIP_INTRO", "1")
        .env("APH_SKIP_PRESS_START", "1")
        .env("APH_STALL_PROBE", "0")
        .env("PS3RECOMP_VK_WINDOW", "1")
        .env("PS3RECOMP_VK_GUEST_PROGRAMS", "1")
        // The profile's texture pack (crates/engine texpack.rs), used in the Remastered look,
        // else the data home's shared one (`packs/texture-pack`).
        .env(
            "APH_TEXTURE_PACK",
            pack_dir(&root, &home.root, "texture-pack"),
        )
        // The level light files for Placed lights (crates/engine placed_lights.rs): the
        // profile's `light-pack`, else the data home's shared one; the texture pack's `lights`
        // folder after either.
        .env("APH_LIGHT_PACK", light_pack(&root, &home.root))
        .env("RSX_SHADER_CACHE", root.join("shaders.bin"))
        .env("RSX_PIPELINE_CACHE", root.join("pipelines.bin"))
        .env("RSX_PIPELINE_LIST", root.join("pipeline-list.bin"))
        .env("MVK_CONFIG_LOG_LEVEL", "1")
        // Generated NaN/alpha guards need IEEE comparisons; MoltenVK's fast math can drop them.
        .env("MVK_CONFIG_FAST_MATH_ENABLED", "0");
    if let Some(driver) = &driver {
        cmd.env("VK_DRIVER_FILES", driver);
    }
    // The profile's mesh pack (crates/engine meshpack.rs), used in the Remastered look, unless
    // APH_MESH_PACK already names one (a pack being tried).
    if std::env::var_os("APH_MESH_PACK").is_none_or(|p| p.is_empty()) {
        cmd.env("APH_MESH_PACK", pack_dir(&root, &home.root, "mesh-pack"));
    }
    let saved = migrate_settings(&settings)?;
    let options = saved_options(&saved);
    if !o.offscreen {
        // The game process syncs while it runs (crates/engine savesync_menu.rs): even unpaired,
        // so the Saves page in its menu can pair this profile.
        cmd.env("APH_SAVESYNC_SAVEDATA", &savedata)
            .env("APH_SAVESYNC_BACKUPS", root.join("save-backups"));
        for key in [
            "APH_SAVESYNC_HOME",
            "APH_SAVESYNC_DEVICE",
            "APH_SAVESYNC_RELAYS",
            "APH_SAVESYNC_DIR",
        ] {
            if let Some(value) = sync_setting(&root, &saved, key) {
                cmd.env(key, value);
            }
        }
    }
    // Aphelion's builds prepare the keyboard menu archive themselves (games/acit/game/
    // The engine's menu_prepare.rs: keycaps, and Quit Game and Restart Game rows in the pause and main
    // menus) and keep it beside the profile; a fixed prepared archive would lack those rows.
    for (key, value) in &options {
        cmd.env(key, value);
    }
    // New pipelines compile on background threads and the draw that needs one waits for it:
    // no draw is skipped, and the window keeps answering. APH_ASYNC_PIPELINES=0 in
    // settings.txt compiles on the render thread instead.
    if !options.iter().any(|(k, _)| *k == "APH_ASYNC_PIPELINES") {
        cmd.env("APH_ASYNC_PIPELINES", "wait");
    }
    if let Some(mode) = o.compile_shaders {
        cmd.env("APH_COMPILE_SHADERS", mode);
    }
    if let Some(cap) = default_fps_cap(o.build, &options) {
        cmd.env("APH_FPS_CAP", cap);
    }
    // Battery saver's power preset over the player's own values (crates/settings).
    if aphelion_settings::battery_saver_on(setting(&saved, "APH_BATTERY_SAVER").as_deref()) {
        cmd.envs(aphelion_settings::BATTERY_SAVER.iter().copied());
    }
    // Desktop pointer response for a trackpad; --raw-mouse for unaccelerated mouse input.
    cmd.env(
        "SDL_MOUSE_RELATIVE_SYSTEM_SCALE",
        if o.trackpad { "1" } else { "0" },
    )
    .env("SDL_MOUSE_RELATIVE_MODE_WARP", "0");
    if !o.audio {
        cmd.env("SDL_AUDIODRIVER", "dummy");
    }
    if o.offscreen {
        // A test run (aph-route playcheck): no window, no real pad or keyboard, muted.
        let pad = root.join("offscreen-pad.txt");
        fs::write(&pad, "")?;
        cmd.env("PS3RECOMP_VK_WINDOW", "0")
            .env("PS3RECOMP_VK_FULLSCREEN", "0")
            .env("SDL_VIDEODRIVER", "dummy")
            .env("SDL_MAC_BACKGROUND_APP", "1")
            .env("APH_KBM", "0")
            .env("PAD_IGNORE_REAL", "1")
            .env("PAD_SCRIPT_ONLY", "1")
            .env("PAD_FILE", pad);
    }
    let aim = if options
        .iter()
        .rev()
        .find(|(k, _)| *k == "APH_AIM_MODE")
        .is_some_and(|(_, v)| *v == "toggle")
    {
        "right click toggles aim"
    } else {
        "right click aims"
    };
    println!("Log: {}", log_path.display());
    println!(
        "WASD move, Space jump, F attack, E back, Esc pause; left click fires, {aim}. Click the window to turn the camera with the mouse; F1 settings; F3 FPS counter."
    );
    println!(
        "Quit with F1 > Quit game{}. {}",
        // The release predates the pause menu's Quit Game.
        if o.build == Build::Release {
            ""
        } else {
            ", or Quit Game in the pause menu"
        },
        if o.audio { "Audio on." } else { "Muted." }
    );
    if cfg!(windows) {
        // ACIT.exe is a GUI program that reopens its output on APH_LOG_FILE ("w": from the
        // start), else on log.txt beside itself (in builds/latest). So it writes game.log
        // itself, and the settings it starts with go beside it.
        cmd.env("APH_LOG_FILE", &log_path)
            // Else the exe keeps its program list beside itself, in builds/latest, where
            // install-build's slot check later refuses a file it didn't put there.
            .env("RSX_PROGRAM_LIST", root.join("programlist.bin"));
        drop(log);
        let mut head = fs::File::create(root.join("game-settings.txt"))?;
        write_settings_header(&mut head, &cmd)?;
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
    } else {
        // The settings this run starts with head the log, so a report from play shows them.
        write_settings_header(&mut log, &cmd)?;
        // For the menu's Save the log.
        cmd.env("APH_LOG_FILE", &log_path);
        cmd.stdout(log.try_clone()?).stderr(log);
    }
    let status = session::run(&mut cmd)?;
    // Push only after a clean exit or a restart: a crash or a stop can leave a slot half
    // written, and that copy must not reach the other devices.
    // A device paired from the game's menu counts: the store is looked up again.
    if (status.success() || session::should_restart(&status))
        && !session::cancelled()
        && let Some(t) = sync_store(&root, &o)
    {
        report_sync("push", aphelion_savesync::push(&savedata, t.as_ref()));
    }
    drop(lock);
    if session::should_restart(&status) {
        println!(
            "Restarting A Crack in Time with profile {} and saved settings.",
            o.profile
        );
        // Re-enter after the old game has exited and released the profile lock. This also
        // picks up a newly installed build.
        let error =
            crate::os::exec_replace(Command::new(env::current_exe()?).arg("play").args(args));
        return Err(io::Error::other(format!(
            "could not restart the launcher: {error}"
        )));
    }
    if session::cancelled() {
        println!(
            "Stopped; the game is closed. Saves kept in {}",
            save.display()
        );
        std::process::exit(130);
    }
    if !status.success() {
        return Err(io::Error::other(format!(
            "game exited {status}; see {}",
            log_path.display()
        )));
    }
    println!("Game closed. Saves kept in {}", save.display());
    Ok(())
}

/// The save-sync store this profile is set up with (settings.txt, then the environment), or
/// `None`. Test runs never sync.
fn sync_store(root: &Path, o: &Options) -> Option<Box<dyn aphelion_savesync::Transport>> {
    if o.offscreen {
        return None;
    }
    let saved = read_settings(&root.join("settings.txt")).unwrap_or_default();
    aphelion_savesync::configured(&|key| sync_setting(root, &saved, key))
}

/// A setting for save sync: settings.txt, then the environment, and the profile's `sync/`
/// folder as the sync home.
fn sync_setting(root: &Path, saved: &str, key: &str) -> Option<String> {
    setting(saved, key)
        .or_else(|| env::var(key).ok())
        .or_else(|| (key == "APH_SAVESYNC_HOME").then(|| root.join("sync").display().to_string()))
}

/// `--pair`: offers this profile's ticket and waits for the other device, or (with a ticket)
/// pairs with the device that showed it.
fn pair(root: &Path, ticket: Option<&str>) -> io::Result<()> {
    let saved = read_settings(&root.join("settings.txt")).unwrap_or_default();
    let settings: String = [
        "APH_SAVESYNC_HOME",
        "APH_SAVESYNC_DEVICE",
        "APH_SAVESYNC_RELAYS",
    ]
    .iter()
    .filter_map(|k| sync_setting(root, &saved, k).map(|v| format!("{k}={v}\n")))
    .collect();
    let result = if let Some(t) = ticket {
        aphelion_savesync::host::pair_with(&settings, t)
    } else {
        let t = aphelion_savesync::host::pair_start(&settings);
        if t.starts_with("error") {
            return Err(io::Error::other(t));
        }
        println!(
            "Enter this ticket on the other device (Saves > Pair a device), within 10 minutes:\n\n{t}\n"
        );
        aphelion_savesync::host::pair_wait(600)
    };
    if result == "paired" {
        println!("Paired. Saves sync with that device from now on.");
        Ok(())
    } else {
        Err(io::Error::other(result))
    }
}

/// The last `KEY=value` line for `key` in a settings.txt, read as [`saved_options`] reads
/// them: spaces around `=` allowed, a `#` comment cut off.
fn setting(text: &str, key: &str) -> Option<String> {
    text.lines().rev().find_map(|line| {
        let (k, v) = line.split('#').next()?.split_once('=')?;
        (k.trim() == key).then(|| v.trim().to_owned())
    })
}

/// Prints what a sync changed (slots already the same stay quiet); a failure is a warning.
fn report_sync(what: &str, steps: io::Result<Vec<aphelion_savesync::Step>>) {
    match steps {
        Ok(steps) => {
            for step in &steps {
                if !matches!(step, aphelion_savesync::Step::Same(_)) {
                    println!("Save sync {what}: {}", aphelion_savesync::describe(step));
                }
            }
        }
        Err(e) => eprintln!("Save sync {what} failed; saves left as they are: {e}"),
    }
}

/// Fills a private staging folder and renames it into place, so a half-copied save folder is
/// never published.
fn publish_initial_saves(
    root: &Path,
    destination: &Path,
    fill: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let stage = (0_u64..)
        .find_map(|sequence| {
            let path = root.join(format!(
                ".aphelion-save-import-{}-{sequence}",
                std::process::id()
            ));
            match crate::os::create_private_dir(&path) {
                Ok(()) => Some(Ok(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => None,
                Err(error) => Some(Err(error)),
            }
        })
        .unwrap()?;
    let published = fill(&stage).and_then(|()| {
        fs::create_dir_all(destination.parent().unwrap())?;
        fs::rename(&stage, destination)
    });
    if published.is_err() {
        fs::remove_dir_all(&stage)?;
    }
    published
}

/// Copies a save folder, keeping modification times.
fn copy_save(source: &Path, destination: &Path) -> io::Result<()> {
    fs::create_dir(destination)?;
    let copied = (|| -> io::Result<()> {
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let target = destination.join(entry.file_name());
            if kind.is_dir() {
                copy_save(&entry.path(), &target)?;
            } else if kind.is_file() {
                fs::copy(entry.path(), &target)?;
                crate::os::set_modified(&target, entry.metadata()?.modified()?)?;
            } else {
                return Err(io::Error::other(
                    "save import expects ordinary files and directories",
                ));
            }
        }
        // Creating children changes the destination folder's modification time.
        crate::os::set_modified(destination, fs::metadata(source)?.modified()?)
    })();
    if copied.is_err() {
        fs::remove_dir_all(destination)?;
    }
    copied
}

/// Writes the settings the game starts with (the launcher's defaults with `settings.txt`
/// over them) as `[launcher] KEY=VALUE` lines, sorted, at the top of `game.log`.
fn write_settings_header(log: &mut fs::File, cmd: &Command) -> io::Result<()> {
    use std::io::Write;
    const SHOWN: [&str; 9] = [
        "APH_",
        "NEXUS_",
        "RSX_",
        "PS3RECOMP_",
        "PAD_",
        "SPU_",
        "PPU_",
        "GCM_",
        "MVK_",
    ];
    let mut lines: Vec<String> = cmd
        .get_envs()
        .filter_map(|(k, v)| {
            let k = k.to_str()?;
            let v = v?.to_string_lossy();
            SHOWN
                .iter()
                .any(|p| k.starts_with(p))
                .then(|| format!("[launcher] {k}={v}"))
        })
        .collect();
    lines.sort();
    lines.dedup();
    writeln!(
        log,
        "[launcher] settings for this run ({} values):",
        lines.len()
    )?;
    for line in &lines {
        writeln!(log, "{line}")?;
    }
    log.flush()
}

/// Every level's `level_cached.psarc`: header and index checked each start, hashed against the
/// disc's copy when its size or time changed, and rebuilt from the recorded game image when
/// missing or damaged (`aphelion_files::level_check`). A partial extraction or a damaged
/// archive boots and plays until that level's load, then hangs on a black screen (seen on
/// space_sector_1, 2026-12-09; a RACiT player's Vela Sector, 2026-12-19); this stops or
/// mends it at launch instead.
fn check_disc_levels(g: &Path) -> io::Result<()> {
    let root = g.join("game");
    let mut source = level_check::recorded(&root);
    let started = std::time::Instant::now();
    let report = level_check::check_levels(
        &root,
        &level_check::DISC_LEVELS,
        source
            .as_mut()
            .map(|s| s as &mut dyn level_check::RepairSource),
        &mut |line| eprintln!("{line}"),
    )
    .map_err(|e| io::Error::other(e.to_string()))?;
    for w in &report.warnings {
        eprintln!(
            "[levels] {w}: not the disc's copy; if this level misbehaves, import your disc image again"
        );
    }
    if report.hashed > 0 {
        eprintln!(
            "[levels] verified {} level archives against the disc's ({:.1} s)",
            report.hashed,
            started.elapsed().as_secs_f64()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_moves_the_old_presentation_default_once() {
        let old = "APH_FPS_CAP=120\nAPH_PRESENT_MODE=mailbox\n";
        let new = present_mode_as_new_default(old, true);
        assert!(new.contains("APH_PRESENT_MODE=immediate\n"));
        assert!(new.contains("APH_FPS_CAP=120\n"));
        assert!(new.ends_with(&format!("{PRESENT_MODE_MOVED}\n")));
        // Picking Newest frame again after the move sticks.
        let picked = new.replace("APH_PRESENT_MODE=immediate", "APH_PRESENT_MODE=mailbox");
        assert_eq!(present_mode_as_new_default(&picked, true), picked);
        // Other choices, other platforms and Windows line ends.
        let fifo = "APH_PRESENT_MODE=fifo\n";
        assert_eq!(present_mode_as_new_default(fifo, true), fifo);
        assert_eq!(present_mode_as_new_default(old, false), old);
        let crlf = present_mode_as_new_default("APH_PRESENT_MODE=mailbox\r\n", true);
        assert!(crlf.starts_with("APH_PRESENT_MODE=immediate\r\n") && crlf.ends_with("\r\n"));
    }

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn shaders_compile_before_play_unless_asked_otherwise() {
        assert_eq!(compile_shaders(None, &[]), "startup");
        assert_eq!(
            compile_shaders(None, &[("APH_COMPILE_SHADERS", "Background")]),
            "background"
        );
        assert_eq!(
            compile_shaders(Some("startup"), &[("APH_COMPILE_SHADERS", "off")]),
            "startup"
        );
        let o = parse(&os(&["--compile-shaders", "background"]))
            .unwrap()
            .unwrap();
        assert_eq!(o.compile_shaders, Some("background"));
        assert!(parse(&os(&["--compile-shaders", "never"])).is_err());
    }

    #[test]
    fn defaults_are_latest_with_sound_on() {
        let o = parse(&[]).unwrap().unwrap();
        assert!(o.build == Build::Latest && o.audio);
        assert_eq!(o.profile, "default");
    }

    #[test]
    fn acit_style_arguments() {
        let o = parse(&os(&["1.20", "--release", "--profile", "test-1"]))
            .unwrap()
            .unwrap();
        assert!(o.build == Build::Release);
        assert_eq!(o.profile, "test-1");
        assert!(parse(&os(&["--latest", "--audio"])).unwrap().unwrap().audio);
        assert!(!parse(&os(&["--mute"])).unwrap().unwrap().audio);
        assert!(!parse(&os(&["--offscreen"])).unwrap().unwrap().audio);
    }

    #[test]
    fn rejects_bad_combinations() {
        assert!(parse(&os(&["--latest", "--release"])).is_err());
        assert!(parse(&os(&["--previous", "--release"])).is_err());
        assert!(parse(&os(&["--classic-camera"])).is_err());
        assert!(parse(&os(&["--profile", "../x"])).is_err());
        assert!(parse(&os(&["--profile", ""])).is_err());
        assert!(parse(&os(&["1.00"])).is_err());
        assert!(parse(&os(&["--version", "1.20"])).is_err());
    }

    #[test]
    fn menu_frame_rate_cap_wins_over_the_play_default() {
        let picked = saved_options("APH_FPS_CAP=display\n");
        assert_eq!(default_fps_cap(Build::Latest, &picked), None);
        assert_eq!(default_fps_cap(Build::Previous, &[]), Some("unlocked"));
        assert_eq!(default_fps_cap(Build::Release, &[]), None);
    }

    #[test]
    fn setting_takes_the_last_line_for_the_key() {
        let text = "APH_SAVESYNC_DIR=/a\nAPH_SAVESYNC_DIRX=/b\n APH_SAVESYNC_DIR = /c\n";
        assert_eq!(setting(text, "APH_SAVESYNC_DIR").as_deref(), Some("/c"));
        assert_eq!(
            setting("APH_SAVESYNC_DIR=/Volumes/x # nas\n", "APH_SAVESYNC_DIR").as_deref(),
            Some("/Volumes/x")
        );
        assert_eq!(
            setting("# APH_SAVESYNC_DIR=/old\n", "APH_SAVESYNC_DIR"),
            None
        );
        assert_eq!(
            setting(
                "APH_SAVESYNC_DIR=/a\nAPH_SAVESYNC_DIR=/d\n",
                "APH_SAVESYNC_DIR"
            )
            .as_deref(),
            Some("/d")
        );
        assert_eq!(setting("", "APH_SAVESYNC_DIR"), None);
    }

    #[test]
    fn sync_flag_parses() {
        let o = parse(&os(&["1.20", "--sync"])).unwrap().unwrap();
        assert!(o.sync_only);
    }

    #[test]
    fn legacy_racacit_keys_read_as_aph() {
        let text = legacy_keys_as_aph(
            "RACACIT_RES_SCALE=1.5\n  RACACIT_UPSCALE=sharp\nAPH_TOUCH_AIM_ASSIST=250\n# RACACIT_X=1\nOTHER_RACACIT_Y=2",
        );
        assert_eq!(
            saved_options(&text),
            vec![
                ("APH_RES_SCALE", "1.5"),
                ("APH_UPSCALE", "sharp"),
                ("APH_AIM_ASSIST", "250"),
            ]
        );
        assert!(text.contains("OTHER_RACACIT_Y=2"));
        // When APH_AIM_ASSIST is already present, the legacy line does not overwrite it.
        let both = legacy_keys_as_aph("APH_TOUCH_AIM_ASSIST=250\nAPH_AIM_ASSIST=125\n");
        assert!(both.contains("APH_AIM_ASSIST=125"));
        assert!(both.contains("APH_TOUCH_AIM_ASSIST=250"));
        // A pre-rename RACACIT_AIM_ASSIST line counts as the new key too.
        let old = legacy_keys_as_aph("RACACIT_AIM_ASSIST=125\nRACACIT_TOUCH_AIM_ASSIST=250\n");
        assert_eq!(
            saved_options(&old),
            vec![("APH_AIM_ASSIST", "125"), ("APH_TOUCH_AIM_ASSIST", "250")]
        );
    }

    #[test]
    fn saved_options_skip_launcher_keys() {
        let text = "APH_KBM=1 # c\nAPH_SETTINGS_FILE=x\nAPH_START_LEVEL=3\nOTHER=1\nAPH_EMPTY=\n APH_RES_SCALE = 2 \n";
        assert_eq!(
            saved_options(text),
            vec![("APH_KBM", "1"), ("APH_RES_SCALE", "2")]
        );
    }

    #[test]
    fn saved_options_preserve_monitor_and_best_mode() {
        let text = "APH_DISPLAY_MODE=borderless\nAPH_MONITOR=DELL U2723QE [2]\nAPH_BEST_MODE=1\n";
        assert_eq!(
            saved_options(text),
            vec![
                ("APH_DISPLAY_MODE", "borderless"),
                ("APH_MONITOR", "DELL U2723QE [2]"),
                ("APH_BEST_MODE", "1"),
            ]
        );
    }
}
