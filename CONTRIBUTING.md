# Contributing

Pull requests are welcome. Before one can be merged you sign the [Contributor License Agreement](CLA.md) once, by commenting on your pull request with the exact sentence the CLA check asks for. It covers all your later contributions too.

The agreement lets the project change its licence in the future without tracking down every contributor. You keep the copyright in your work.

Never include anything from a game (executables, lifted or decompiled code, PRX modules, archives, audio, video, textures, models or keys). Players build the game on their own machines from their own copy.

## Where things go

[docs/architecture.md](docs/architecture.md) explains the parts. Anything that would help any PlayStation game goes into [Perihelion](https://github.com/petralithic/perihelion). Anything specific to Ratchet & Clank or Insomniac's engine stays here. [games/acit/BUILDING.md](games/acit/BUILDING.md) has the build steps.

## Pull requests

- Turn on the hooks once per clone: `git config core.hooksPath .githooks`. They stop unformatted code and pushes to `main` or over a release tag.
- One concern per pull request, on a branch from current `main`. Look through the open ones first.
- Before you ask for a review, run `cargo fmt`, `cargo clippy` and `cargo test` in the crates you touched. For anything under `games/acit`, also run `check-repo` from its `rust/acit-lift`. Say in the description what you ran and what you saw.
- Game code hooks go into both lifts: the disc's (`patch-lift`) and update 1.20's list (`games/acit/versions/BCUS98124-1.20-hooks.json`).
- A change that adds or renames a setting updates the settings tables in `games/acit/README.md`.
- For a speed change, give numbers from before and after ([docs/replay-benchmarks.md](docs/replay-benchmarks.md) is the quick way).
- Test on copies of saves.

## Code

- New code is Rust, on the latest stable version. Platform code is Kotlin on Android and Swift on Apple platforms.
- A change to a remaining C, C++ or Python file ports that file to Rust, checked against the old behaviour.
- A gain on one platform should reach all of them (macOS, Windows, Linux, Android, iOS). Gate it only when the reason is that platform's own, and say so.
- `unsafe` stays behind small, documented boundaries, panics never cross into C, and state shared between threads uses atomics or locks.
- Mods are Rust built into the game ([MODDING.md](games/acit/docs/MODDING.md)). There are no runtime-loaded libraries.
- Code from GPL-3.0, MIT and Apache-2.0 projects can come in, with its notice kept and an entry in [CREDITS.md](CREDITS.md) in the same commit. Nothing from GPL-2.0-only projects such as RPCS3.
