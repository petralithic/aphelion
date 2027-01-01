//! `aphelion`: the player-facing command. `aphelion play` starts A Crack in Time with the
//! player's own profile; `aphelion build` makes the game from the player's own game data;
//! `install-build`, `install-release`, `import-profiles` and `setup`
//! manage the data home (see home.rs: `~/Library/Application Support/Aphelion` on macOS,
//! `%APPDATA%\Aphelion` on Windows, `$XDG_DATA_HOME/aphelion` on Linux).
//!
//! macOS, Linux and Windows; `install-release` (an unpacked Mac release) is macOS only.

mod build;
mod builds;
mod game;
mod home;
mod import;
mod os;
mod play;
mod serve;
mod session;
mod tree;
mod update;
mod versions;

const USAGE: &str = "\
aphelion COMMAND
  play [OPTIONS]                    play A Crack in Time (latest build, sound on);
                                    `aphelion play --help` lists the options
  build [OPTIONS]                   lift and compile the game from your game data and install it
                                    as the latest build; `aphelion build --help` lists the options
  install-build BINARY [--note TEXT]
                                    install a play build as the latest; the one it replaces is
                                    kept as `previous` (play it with --previous)
  install-release DIR               install an unpacked Mac release folder for --release; the
                                    one it replaces is kept
  import-profiles USER-DATA         bring over saves from RACiT (its user-data/racit folder), byte
                                    for byte and only while no game runs; the originals are untouched
  import-game SOURCE [--game-data DIR] [--dkey FILE]
                                    import the disc's game into DIR/game/PS3_GAME from a .zip (the
                                    disc folder or PS3_GAME zipped, any depth) or a .iso (with its
                                    .dkey if encrypted); staged and checked, the old game kept on failure
  update [--get [--from FILE]]      say whether update 1.20 and the PS3 system file are here; --get
                                    gets them (from Sony, and from your disc or FILE)
  pair [TICKET] [--profile NAME]   pair the profile's saves with another device: shows a ticket to
                                    enter there (10 minutes), or uses that device's TICKET; no game needed
  setup --game-data DIR             point Aphelion at the folder holding the game data (a plain
                                    folder with game/PS3_GAME is used where it is, not copied)
Data home: ~/Library/Application Support/Aphelion on macOS, %APPDATA%\\Aphelion on Windows,
$XDG_DATA_HOME/aphelion (~/.local/share/aphelion) on Linux; APHELION_HOME overrides.";

/// `serve`'s usage lines, listed only when the web build isn't hidden.
const SERVE_USAGE: &str = "  serve [--port N]                  serve your web build (`aphelion build --web`) and, read-only,
                                    your game data to a browser on this computer only";

/// What a release that hides the unfinished web build says when asked for it.
pub const WEB_LATER: &str = "the web build isn't available";

/// The usage text: the web build's command only when the release shows it.
fn usage() -> String {
    if aphelion_settings::HIDE_UNFINISHED {
        USAGE.to_owned()
    } else {
        USAGE.replacen(
            "  setup --game-data",
            &format!("{SERVE_USAGE}\n  setup --game-data"),
            1,
        )
    }
}

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let command = args.first().and_then(|a| a.to_str()).unwrap_or("");
    let rest = args.get(1..).unwrap_or(&[]);
    let result = match command {
        "play" => play::main(rest),
        "build" => build::main(rest),
        "install-build" => builds::install_build(rest),
        #[cfg(target_os = "macos")]
        "install-release" => builds::install_release(rest),
        "import-profiles" => import::main(rest),
        "import-game" => game::main(rest),
        "update" => update::main(rest),
        "serve" if aphelion_settings::HIDE_UNFINISHED => Err(std::io::Error::other(WEB_LATER)),
        "serve" => serve::main(rest),
        "setup" => home::setup(rest),
        // `aphelion pair [TICKET] [--profile NAME]`: `play --pair` / `--pair-with`, no game needed.
        "pair" => {
            let mut a: Vec<std::ffi::OsString> = Vec::new();
            match rest
                .first()
                .and_then(|t| t.to_str())
                .filter(|t| !t.starts_with('-'))
            {
                Some(t) => {
                    a.push("--pair-with".into());
                    a.push(t.into());
                    a.extend_from_slice(&rest[1..]);
                }
                None => {
                    a.push("--pair".into());
                    a.extend_from_slice(rest);
                }
            }
            play::main(&a)
        }
        "help" | "--help" | "-h" => {
            println!("{}", usage());
            Ok(())
        }
        _ => {
            eprintln!("{}", usage());
            std::process::exit(2);
        }
    };
    if let Err(e) = result {
        eprintln!("aphelion {command}: {e}");
        std::process::exit(1);
    }
}
