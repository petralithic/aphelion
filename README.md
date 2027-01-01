<h1><img src="games/acit/assets/readme/wordmark.svg" alt="Aphelion" width="420"></h1>

A Rust engine and launcher for the Ratchet & Clank games, built on static recompilation with [Perihelion](https://github.com/petralithic/perihelion), our Rust PlayStation recompiler. The plan is one launcher for the whole series and one Rust runtime that the games share, so a fix or a speedup lands in every game at once.

Aphelion is Ratchet's ship in the Future games, and the farthest point of an orbit.

## What's in here

| Crate | What it is |
| --- | --- |
| `crates/engine` | The shared Insomniac engine layer the recompiled games run on: native jobs, timing, collision, and a native renderer replacing the console's GPU command stream. |
| `crates/launcher` | The `aphelion` command: imports your own game files, builds the game from them and plays it. |
| `crates/launcher-gui` | The launcher app, which does the same with buttons, plus settings, saves and logs. |
| `crates/touch` | On-screen touch controls for phones without a controller: the layout, which finger holds which part, the stick feel, both camera modes, button pictures and the press buzz. No window system, so it tests on any machine. |

## How to play

A Crack in Time plays on macOS, Windows, Linux and Android, from your own copy of the game with its 1.20 update. Tools of Destruction, Quest for Booty and Into the Nexus are in the launcher on computers as early versions, each built from your own disc. There's an iPhone and iPad build too, but it hasn't run on a real device yet. [docs/INSTALL.md](docs/INSTALL.md) has what you need and every step, and the [release notes](docs/RELEASE-NOTES-1.0.md) say what has been tested where.

Most people want the launcher app. The `aphelion` command does the same from a terminal (`acit` is a short alias for it):

```sh
aphelion play            # latest build, sound on
aphelion play --previous # the build the latest replaced
aphelion play --help     # profiles, mute, mouse, keys and the rest
```

F3 cycles the FPS counter: off, compact (one corner line: FPS and frame time), full (the lows and graphs). Quit with F1 > Quit game, or Quit Game in the pause menu. On a Mac, the command keeps everything in `~/Library/Application Support/Aphelion`:

- `aphelion.toml` points at your game data (`aphelion setup --game-data DIR`, DIR holding `game/PS3_GAME`). Large game data stays where it is. `aphelion import-game SOURCE` imports the disc's game into it from a `.zip` (the disc folder or `PS3_GAME` zipped, at any depth; stored or deflate, Zip64 for the full game) or a `.iso` (`--dkey FILE` when encrypted). The import is staged and checked, and the game already there stays if it fails or is cancelled.
- `profiles/NAME` holds saves, settings, shader caches and the game log. `aphelion import-profiles DIR` copies profiles from an old RACiT `user-data/racit` folder, byte for byte, leaving the originals alone.
- `builds` holds `latest` and `previous`. `aphelion install-build BINARY [--note TEXT]` installs a new build and keeps the one it replaces.

## Games

The PS3 Future games share one engine generation, so they're the first target and share the most code:

- A Crack in Time (NA with update 1.20; EU later)
- Tools of Destruction
- Quest for Booty
- Into the Nexus

The PS2 games (Ratchet & Clank 1 to 3, Deadlocked) come next through a PS2 backend, building on the existing Rust PS2 work listed in [CREDITS.md](CREDITS.md).

## Rules that never change

- No game files in this repo, its issues or its releases: no executables, PRX modules, keys, disc images, packages, audio or video. Players bring their own copy.
- New code is Rust. This repository is, apart from Kotlin on Android, Swift on iPhone, shaders, build scripts and three small patches to C libraries. Perihelion isn't there yet: parts of its graphics, sound, SPU and system-call code are still C and C++ from [ps3recomp](https://github.com/sp00nznet/ps3recomp), being ported piece by piece.
- The game's own code is neither in here nor rewritten by hand. It is translated on the player's machine, from their own files, into C++ that is compiled there, or comes already compiled in the Android app; Aphelion replaces parts of it with Rust as it goes.
- Code taken from other projects keeps its notice and is listed in [CREDITS.md](CREDITS.md). Contributors sign the [Contributor License Agreement](CLA.md) once; see [CONTRIBUTING.md](CONTRIBUTING.md).

## License

GNU GPL, version 3 or later, with a permission to combine it with the graphics makers' upscaling libraries. See [LICENSE](LICENSE) and [LICENSE-EXCEPTION.md](LICENSE-EXCEPTION.md). Code from other projects keeps its own notice and is listed in [CREDITS.md](CREDITS.md). Contributors sign the [Contributor License Agreement](CLA.md) once; see [CONTRIBUTING.md](CONTRIBUTING.md).
