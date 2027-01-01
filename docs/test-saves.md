# Test saves

`savesync test-saves GAME BASE OUT_DIR [LEVEL]` makes one save for every level and area of a game from one real save, so a test can open any place directly. The shared part is `crates/savesync/src/testsave.rs`; each game adds its own map of the save.

- `BASE` is a slot folder (its `PARAM.SFO` and icon are copied beside each save) or the save file alone. It is only read.
- `OUT_DIR` must be new or empty. It gets `warp-NN-level[-area]/seed/` for each place, the layout `aph-route tour` reads, and `manifest.tsv` (file, game, level, level name, area, what was set). The manifest is written last: a set without one is unfinished.
- `LEVEL` is a level's number or name, and makes only that level's saves.
- `test-saves --list GAME` names the places. `test-saves --dump GAME SAVE` prints the mapped fields.

## What it refuses

- A base save whose size or version isn't the one mapped, and an edit that leaves a save the same check refuses. Every save is made in memory first, so a refusal writes nothing.
- An output folder that already holds something, or any path through a `savedata` folder, where real saves live.

Never commit a save or a made set.

## Adding a game

1. Write `crates/savesync/src/GAME.rs` with the offsets, each with the function that proves it, and `docs/save-format-GAME.md` with the evidence and confidence columns of [save-format.md](save-format.md).
2. Implement `testsave::TestSaves`: `name`, `check` (exact size and version), `dump`, `places` and `make`. Override `file` if the save isn't called `GAME.SAV`. `make` sets the level, the spawn point, and the progress and equipment they need, and returns one line per field set. If a field isn't mapped, say so in the format document and leave it alone.
3. Add the module to `lib.rs` and one line to `testsave::games`.
4. Test `make` on a made-up buffer with the mapped layout: the right bytes change and nothing else does. The shared tests already check folder names and that an empty file is refused.

A Crack in Time (`warp::Acit`) is the smallest example: `make` changes one field, because a late save already has a checkpoint in every level.

Quest for Booty (`qfb::Qfb`, [save-format-qfb.md](save-format-qfb.md)) is the full one: its scripts choose the start from story keys in the save, so `make` writes the story each place needs.

Tools of Destruction (`tod::Tod`, [save-format-tod.md](save-format-tod.md)) chooses the start from numbered flags instead.

Into the Nexus (`nexus::Nexus`, [save-format-nexus.md](save-format-nexus.md)) keeps the level and the checkpoint in the save. Its normal load gives no equipment, so `make` writes the designers' loadout too.

A made save is not proven until the game has loaded it. Record in the game's format document which places were loaded, and in which version.
