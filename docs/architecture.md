# How Aphelion is put together

Aphelion plays the PS3 Ratchet & Clank games as native programs. Nothing is emulated at play time: the game's own code is translated once, on the player's computer, and compiled for it.

## From disc to a running game

1. **Import.** `crates/game-files` reads the player's own disc image and update: archives, the executable, the button icons and the level maps.
2. **Lift.** [Perihelion](https://github.com/petralithic/perihelion), the recompiler, turns the main processor's (PPU) and the co-processors' (SPU) machine code into source code. The tools in `games/acit/rust/acit-lift` run it and add the hooks the engine needs. The list for update 1.20 is `games/acit/versions/BCUS98124-1.20-hooks.json`.
3. **Build.** The lifted code, Perihelion's runtime and `crates/engine` are compiled into one program. `aphelion build` does steps 1 to 3 for players. [BUILDING.md](../games/acit/BUILDING.md) has the steps for developers.
4. **Play.** `crates/launcher` (the `aphelion` command) and `crates/launcher-gui` (the app) keep profiles, settings and saves, and start the game.

No game file or lifted code is ever in this repository.

## Which project a change belongs in

| Where | What goes there |
| --- | --- |
| Perihelion | Anything that would help any PlayStation game: the lifters, threads, system calls, sound, input, the graphics back end. |
| `crates/engine` | Insomniac's engine: SPU jobs, collision, timing, menus, the camera and mouse, texture, material and mesh packs, the Remastered effects. |
| `games/acit` | A Crack in Time only: hooks and function maps per game version, shaders, platform shells, packaging. |

`games/acit/perihelion.rev` pins the Perihelion commit. The crates that use its runtime name the same commit in their `Cargo.toml`, and the pre-push hook checks that they agree.

## Replacing the game's code in Rust

Parts of the original program move into `crates/engine` one at a time, and the game keeps playing after each one.

- The Rust version sits behind the same interface as the code it replaces, with a switch to run the original.
- It is checked against the original on the same inputs: in the game's check mode, or on recorded runs ([replay-benchmarks.md](replay-benchmarks.md)).
- Once it matches, it becomes the default. Code behind it that nothing calls any more is deleted.
- An intended difference, such as a better algorithm, is stated in the pull request with how far results may differ.

[spu-jobs.md](spu-jobs.md) describes the jobs that have been mapped, what each reads and writes, and what has been ported.

## A frame

The game's main thread runs its own update loop (lifted code with hooks). It starts SPU jobs for collision, animation and culling, some of them native Rust now, and writes GPU commands in the console's format. Perihelion's walker reads those commands on another thread and draws them with Vulkan (through MoltenVK on Apple systems). The engine's effects hook into that at fixed points: `crates/engine/src/remaster.rs` lists them, each with a switch, and the classic look is the game's own.

## Saves

Saves stay in the console's format ([save-format.md](save-format.md)). `crates/savesync` keeps slots in step between paired devices ([save-sync.md](save-sync.md)) and merges two copies of one slot field by field ([save-merge.md](save-merge.md)).

## Ground rules in the code

- Rust everywhere. Platform shells are Kotlin on Android and Swift on Apple systems.
- `unsafe` stays behind small, documented boundaries, and panics never cross into C.
- State that threads share goes through atomics or locks with the ordering written down.
- A gain on one platform goes to all of them, unless it depends on something only that platform has.
