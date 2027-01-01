# One launcher, four games: design

Written 2026-12-29 against `integration/round6` at b879850f. Line numbers are from that commit.
`gui/` is `crates/launcher-gui/src/`, `cli/` is `crates/launcher/src/`.

## Decisions

1. **One app with a game list, on every platform.** A Crack in Time (ACIT) keeps its app id, folders,
   settings, saves and pairing.
2. **One description per game: a new crate, `crates/games`.** It holds data only and depends on nothing.
   Desktop and `aphelion` read it directly. Kotlin and Swift get generated tables from it, as
   `SettingsTable.kt` is made today, with a test that fails when they are out of date.
   Why not `game.toml`: that file belongs to the translator, refuses unknown keys, and isn't merged.
   Once it is, a test compares title id, version and program hash in both.
3. **Checks stay in Rust and take a game id.** The shells never check a hash or a disc number themselves.
4. **ACIT lives in the launcher folder itself; the others in `nexus/`, `tod/`, `qfb/` inside it**, each
   with the same layout. The desktop launcher's `GameProfile.folder` already works this way.
5. **Only ACIT has an update step and a PS3 system file step.** The other three need the disc and nothing
   else: their program is opened from the disc's own `EBOOT.BIN`, and they run without `libsre.prx`.
6. **An unfinished game is hidden.** One word per game in the table switches it on.
7. **Pair once for all games**, using ACIT's pairing where it is. Slots are told apart by save folder name.
8. **On a computer, players build each game from their own copy.** The kit holds no game's translated program.

## The games

| id | Title | Disc | Plays | Save folders |
|---|---|---|---|---|
| `acit` | Ratchet & Clank Future: A Crack in Time | BCUS98124, USA | update 1.20 | `BCUS98124_SAVE_n` |
| `nexus` | Ratchet & Clank: Into the Nexus | BCUS99245, USA | disc 1.00 | `NPUA80908_SAVE_n` |
| `tod` | Ratchet & Clank Future: Tools of Destruction | BCUS98127, USA | disc 1.00 | `BCUS98127_SAVE_n` |
| `qfb` | Ratchet & Clank: Quest for Booty | BCES00301, Europe | disc 1.00 | `BCES00301_SAVE_n` |

Sony's update list, checked 2026-12-29: ToD and Quest for Booty (QfB) have none. **Nexus has one, 1.01**
(18,103,568 bytes for BCUS99245). It isn't needed, because our Nexus builds are made from the disc's 1.00.
Set up must not take it for ACIT's update, and must say it isn't needed.

## What the description holds

`aphelion_games::GAMES`, `by_id`, `by_title_id`. The row marked *later* comes with
the PR that first uses it.

| Field | Used for |
|---|---|
| `id` | `acit`, `nexus`, `tod`, `qfb`. Never changes: folders, `--game`, generated tables |
| `name`, `full_name` | screens |
| `discs` | title id, region, SHA-256 of the disc's opened program |
| `update` | the update's title id, version, install folder and package size, or none: it plays the disc's 1.00 |
| `program_sha256` | the program the build is made from |
| `levels` | each `level_cached.psarc`: name, size, SHA-256. Compared without case: ToD and QfB discs use capitals |
| `system_library` | needs `libsre.prx` (ACIT only) |
| `folder` | `""` for ACIT, else the id |
| `save_ids` | save folder names |
| `exe` | program name without ending: `ACIT`, `NEXUS`, `TOD`, `QFB`, as CMake names them |
| `disc_bytes` | space needed before copying: 25 GB, 8.9 GB, 23 GB, 4.9 GB |
| `settings` | `All` for ACIT, `Shared` for the rest (below) |
| `touch` (later) | touch layout name; all four start on today's |
| `readiness` | `Hidden`, `Early` or `Ready` |

The download address and package hashes stay in `game-prep`, next to the code that uses them.
**Art:** the list shows the player's own `PS3_GAME/ICON0.PNG`, read from their copy. Before that, the name
on the launcher's own background. We ship no game art.

**Can this build play it?** Three answers, worked out in one place:
not offered (`Hidden`), can be built (desktop: the build kit has `games/<id>`), or can be played (desktop:
a build exists; phones: the program is inside the app).

## What assumes one game today

| Subject | Where | Becomes |
|---|---|---|
| Disc number | `game-files/src/game_import.rs:396-399`, `gui/setup.rs:11,117,137-141`, `gui/store/imp/launch.rs:116`, `savesync/src/acit.rs:21` | the game's `discs`; the wrong disc of a game we know names that game |
| Update 1.20 | `game-files/src/update.rs:14,136,149-157`, `game-prep/src/{download.rs:31,expected.rs,words.rs:13-32}`, `get-update/src/place.rs:19-25`, `get-update/src/ios_api.rs:24`, `cli/versions.rs:76-79,145-174`, `cli/update.rs:19-99`, `gui/store/imp.rs:719-958`, `gui/store/imp/launch.rs:121,180-198` | `update: Some(..)`. With none, there is no step, no separate disk folder and no replaced `PARAM.SFO` |
| Package size | `game-files/src/pick.rs:88` | from the game's update |
| Program hash | `game-files/src/eboot.rs:16`, `cli/versions.rs:16`, `gui/profile.rs:63,83` | `program_sha256`. The copies in `games/acit/versions/*.json` and `acit-lift` stay with the translator, held equal by a test |
| Files on the disc | `game-files/src/game_import.rs:383-430` | same checks, with the game passed in |
| Level check | `game-files/src/level_check.rs:58`, `jni_api.rs:404,427`, `cli/game.rs:177`, `cli/play.rs:994`, `gui/setup.rs:124-131`, `gui/store/imp/launch.rs:397` | the game's `levels` |
| Program name | `gui/profile.rs:10,21`, `gui/store/imp.rs:1337-1347`, `gui/store/imp/release.rs:314,644-655,815-829`, `cli/os.rs:12`, `cli/build/compile.rs:376-381,400`, `cli/builds.rs:87-101`, `cli/import.rs:17` | from `exe`. `RaCNexus.exe` (1.0.1's name) becomes `NEXUS.exe`; its old builds are ignored |
| Build | `gui/build_step.rs:171,298,429`, `cli/build/mod.rs:220-250,327`, `cli/build/lift.rs:184`, `cli/build/kit.rs:27-190` | `--game ID`; work folder `<title id>-<version>`; `lift.rs` gets a second way in, through `pipeline --game` |
| Install size | `gui/setup.rs` (6 GB for a build) and the import's space check | `disc_bytes`, plus the build |
| Folders | `gui/main.rs:214-217`, `cli/home.rs`, `cli/play.rs:438-471` | one store per offered game; `aphelion --game nexus` uses `<home>/nexus/` |
| Settings | `gui/store/imp.rs:43`, `gui/app/settings_ui.rs`, `cli/play.rs:784`, `settings/src/table.rs` | rows by game; no ACIT lines written into another game's file |
| Saves | `cli/play.rs:549-557`, `gui/store/imp/mods.rs:306,327`, `gui/app/screens.rs:371` | `save_ids`; the ACIT save checks run for ACIT only |
| Save sync | `savesync/src/games.rs`, `gui/save_sync.rs`, `gui/store/imp/launch.rs` (`sync_folders`) | below |
| Mods | `gui/store/imp.rs:283`, `gui/app/screens.rs:181` | DualSense Plus is put in for ACIT only; the Mods screen is hidden for the others |
| Old names | `gui/store/imp.rs:966-1080`, `gui/app/screens.rs:463-499` | ACIT only. `NEXUS_BUILD` and `nexus_behind` go |
| Words | `gui/app/setup_ui.rs:38,102,146-261,482-560,710-714`, `gui/app/get_ui.rs:61-283`, `gui/app/mod.rs:912`, `gui/profile.rs:145` | game name and disc from the description; update text only with an update |
| Icons | `launcher-gui/build.rs:35`, `gui/window.rs:102`, `gui/bin/bundle-launcher.rs:91` | unchanged: it is Aphelion's own emblem |

`crates/aph-route` is an ACIT test tool and stays as it is.

## The player's path (desktop)

1. **Your games** is the first screen once two games are offered: one row per game, with its name and one line:
   "Not added", "Ready to build", "Ready to play", "Playing". Unfinished games carry "Early version". A row opens
   that game's own Home, as today's. With ACIT the only game offered there is no list, and nothing looks different.
   The pictures come later. `--hidden-games` lists the hidden ones too, for tests.
2. **Add files** takes any of the four. The disc number decides which game it goes to, so there is no
   wrong place to drop it. A game we don't know is refused by name.
3. **Set up** shows only that game's steps: five for ACIT, three for the others (the game, its program, the build).
4. **Build** runs `aphelion build --game ID` (PR 8). Until then the launcher says it can't build that game yet.
   One build or copy at a time, as today.
5. **Play**, with that game's own settings, saves, backups, cache and log. One game runs at a time.
6. Launcher updates, help and pairing are the launcher's own and appear once.

## Existing ACIT players

Nothing is moved, renamed or rewritten, because ACIT's folder stays `""`: `game/`, `builds/`, `data/`
(settings, saves, sync, backups, update), `mods/`, `backups/`, `launcher.ini`. A game folder appears only
when that game is added.

The test (PR 2) makes a 1.0.4 launcher folder with a made-up game, 1.20 build, settings, two saves, backups,
mod and pairing. It opens the new launcher on it with all four games on, visits every screen, and checks:
- every file is there with the same bytes, and no file or folder is new except those 1.0.4 writes itself
- Play gives the same program, arguments and environment as before
- `aphelion` finds the same profile, build and program in an old home folder

## Settings

ACIT keeps every row. The others show **shared** settings only, read by the runtime or the shared engine:
display mode, window, monitor, presentation, refresh, FPS counter and limit, resolution, upscaling, sharpness,
texture quality, filtering, shadow resolution and budget, frame pacing, CPU use, memory limits, keyboard, mouse,
touch, button swaps, hold or toggle, rumble.

**Hidden for the others**, because only the engine's ACIT part reads them: cutscene edge light, smooth edges,
Look and every remaster switch, collision thread, battery saver, button prompts, aim assist, field of view, camera
distance, long-range shots, sprint, helmet, every Zurkon row, ToD discount, power pack, cheats, photo mode, all
start and cutscene skips, easier boots, skip Clank, free landing, continue at start, language, Discord, companion.
Two rows, `NEXUS_FPS` and `NEXUS_SAVE_SLOT`, are read by nothing in the engine or the runtime and stay hidden.

**Hidden until seen working in another game:** aspect ratio, bloom, save list screen, mouse click actions,
and the DualSense extras. The runtime reads them, but part of what they do is ACIT's.

The other games have no Aphelion page in their own menu, so the desktop launcher must show their shared
settings as rows. "Everything else is in the game" (`settings_ui.rs`) is true for ACIT only.
A new setting is ACIT-only until its table row says otherwise, so forgetting it hides a row, never shows a dead one.

## Save sync

Plan for PR 7. ACIT keeps its field-by-field merge; the other games sync whole slots. One pairing serves all games.

**What is wrong today**

- **Nothing filters by game.** Pull adds every slot in the store to the save folder it is given, so ACIT's folder
  would get the other games' saves, and theirs ACIT's.
- **More play time can't decide for the new games.** It is read from `DETAIL` in `PARAM.SFO` ("H:MM Time Played").
  In the one Nexus and the one Tools of Destruction save we have, that line is empty; Quest for Booty's wasn't
  checked. With no time, a changed slot is a conflict: this device keeps its own and doesn't send it. The slot
  would sync once and never again. Two versions written at the same time are settled by their hash, so by chance.
- **The desktop launcher doesn't sync.** It only passes the folders to the game, and the in-game sync is ACIT's.

Changes 1 to 4 have fixed these on the desktop. The shells (change 5) still sync ACIT only.

**Changes**

1. **Filter.** Pull, fetch, apply, push and the watcher take the game's `save_ids` and leave other slots alone. The
   store and its mirror keep every game's. ACIT's ids there are BCUS98124 and BCES00511; `savesync/src/acit.rs`
   merges only the first by field, and that stays. Slots of other games that an older app or store already holds stay
   out of ACIT's folder too.
2. **Which copy is newer.** For games without a merge, each device remembers the hash of each slot as last synced.
   Only the store's copy changed: take it. Only ours changed: send it. Both changed: keep ours, put the other in the
   game's save backups and tell the player. A slot on both sides with different contents and no remembered hash (the
   first sync) counts as both changed, never as "take theirs". No save format has to be known. Quest for Booty's save does hold its
   time played (`0x3AB18`), which could settle that last case later; the other two have none mapped.
   After a double change, our copy isn't sent until the game saves to that slot again. Otherwise a new device with a
   short save could replace a long one elsewhere just by syncing. The message says so: both saves are kept, where the
   other one is, and that playing on and saving makes this one the current one. The store keeps versions that devices
   saved apart until then; an older app on a paired device still picks one by hash, and then ours is in the backups.
3. **The launcher syncs** games without in-game sync: pull before Play, push after the game quits. If the launcher
   was closed meanwhile, it pushes at its next start, before any pull. Play never waits long for an absent device.
   `save_sync.rs` does it. `data/save-sync.due` in the game's folder says a push is left. The push after a game runs
   beside the window, and any other job, Play included, first waits for it to let go. Before Play the wait for other
   devices ends after 4 s or with Skip, and a failed sync never stops the game.
4. **One home, one user.** All games use ACIT's `data/sync`, so nobody pairs again. Two programs with that home open
   undo each other's writes, so the launcher closes it before a game starts, and doesn't open it while a game or
   pairing runs. Saves and save backups stay in each game's own folder.
   The other games no longer get `APH_SAVESYNC_*`: a Saves page of theirs would have paired a home nobody uses.
5. **Shells.** `savesync_jni.rs` and the iOS entry points take the game id; the shells pass the id of the game shown.

**Tests:** two games in one store, each way, with no slot in the wrong folder; a store an older app filled with every game's slots; the cases of
change 2, the first sync included; a push left
over from a closed launcher; two devices that change one slot apart; ACIT's existing sync tests and carry-over test
unchanged. By hand, before a game is switched on: an older ACIT-only app paired with a new one. It copies the new
games' slots into its save folder. ACIT looks only for its own names, so that should do no harm, but it is untested.

In-game sync for the other games is an engine change for later.

## What the launcher needs from `aphelion build --game`

The command and the kit do all of this. On a computer, the launcher asks the kit what it makes
(`build_step::ask_kit`), passes `--game` and `--program`, builds every game in the one `data/aphelion-build`, and installs
the result as `<game>/builds/vN`.

**Still to do**

- The desktop launcher opens the disc's `EBOOT.BIN` in Set up (`get::disc_program`). The Android
  app doesn't yet. What it opens stays in its own `data/`: a folder the player added is only read, by the check of the
  levels, the build and the game too.
- The room and time told before a build are ACIT's.
- A drive that fills up inside CMake or the linker ends as `failed`, as before: only the build's own files, downloads
  and lift steps give `disk-full`.

**From the command**

| Need | Why |
|---|---|
| `--game nexus`, `tod` or `qfb`; without it, ACIT as today | the launcher passes `Game.id` |
| `aphelion build --list-games --json`: the games this kit can build | `makes` asks instead of keeping a second list. A game whose engine for this computer's processor isn't in the kit is left out |
| `code` in `error` events (`build::Code`), beside the text | the launcher tells the player in its own words, whatever the text says |
| Input is the disc folder and the opened program, checked against `Game.program_sha256` | the launcher opens `EBOOT.BIN` in Set up, or the player adds `EBOOT.elf` |
| No update and no `--libsre` | these games play the disc's 1.00 and use the runtime's own SPURS |
| The same `--progress-json` events, `--no-install`, stop and resume; `done` names the program | the progress page stays as it is |
| Work folder `work/<title id>-<version>`, as `game.toml` names the profile | `part_built` finds an unfinished build |
| Program `NEXUS`, `TOD` or `QFB` (`Game.exe`), and `_compat` where ACIT has one | `install` copies it by name |
| The start check runs with no window, as for ACIT | a broken build is caught before it is installed |
| One tools folder for all games | otherwise each game downloads the compiler again |

**From the build kit**

- `games/<id>/game.toml` and the lists it uses. These are descriptions; the kit never holds a game's translated program.
- The lift steps of `pipeline --game` as kit tools or inside `aphelion`: the linker stubs, `lift-spu-jobs --game`, the
  game's constants, the boot file. No Cargo and no Git.
- **One engine library for every game but ACIT.** The pipeline compiles each game's title and memory layout into the
  engine (`APH_GAME_BOOT`), and players have no Rust. Instead, a library built without `game-acit` takes those values
  from a small C file that the build generates and links. The kit already compiles C, and it then holds two engine
  libraries per target, however many games there are.

## iOS

`aphelion build --ios` with several games has two limits:
- **One game per start.** An iOS app has one process and can't restart itself. After a game has run, the list stays, and
  the other games say "Close and reopen the app to play another".
- **Linking.** The game is linked into the app's executable today, and four programs can't be: their names clash. The
  plan is a framework for each game, loaded when chosen. Whether that works is checked on the simulator after PR 1,
  before anything is built on it.

## What the phone shells need (Kotlin and Swift)

Nothing here before PR 1; items 3 to 6 need PR 3 and PR 4.
1. Read `GamesTable.kt` / `GamesTable.swift` (generated). Show only games that aren't `Hidden`.
2. `Store`: root folder for ACIT, `<files>/<id>/` for the others, same layout inside. Keep package and app id.
3. Pass the game id to the native calls: import, disc and level checks, program staging, update.
4. `GamesTable` has no hashes or levels: those checks are Rust's. Drop the shells' own copies: the hash in `EbootFile.kt:11`, and BCUS98124 in `Store.kt` and the importers.
5. Set up steps from the description: no update step without `update`, the program is the disc's own.
6. Settings: a game without `allSettings` shows only `SettingsTable.SHARED`.
7. A game list as the first screen once two games are offered; with one, today's Home.
8. `RecompActivity`: load the chosen game's library, pass its folder, and end the `:game` process before another
   game starts. Two of these programs must never share a process. On iOS: remember that a
   game has run, and turn the other games' Play into the message above.
9. Files naming the game: Bundled, EbootFile, FolderScan, GameCheck, GameFiles, GameProgram, GetUpdate, HelpScreen,
   HomeScreen, Importer, ImportScreen, LauncherMigration, MoveScreen, SetupScreen, Store; iOS `main.swift`, `Setup.swift`,
   `SetupScreen.swift`.
10. Companion screen and DualSense Plus: ACIT only.
11. A carry-over test like PR 2's, on an existing install's folder.

## Order of the PRs

| # | PR | Needs |
|---|---|---|
| 1 | `crates/games`: the description, ACIT's constants moved into it. Nothing changes for the player | none |
| 2 | Carry-over test for ACIT folders (desktop and `aphelion`) | 1 |
| 3 | Import, disc check, program and level check take a game. All callers still pass ACIT | 1 |
| 4 | Settings by game | 1 (#820, which edits the same table, is merged) |
| 5 | Desktop: game list, Set up per game, adding files finds the game. Others `Hidden` | 2, 3, 4 |
| 6 | Generated Kotlin and Swift tables (small; early, as the shells wait for it) | 1, 4 |
| 7 | Save sync by game, one pairing | 3 |
| 8 | `aphelion build` and `play --game`, build kit with the other games | 3, and the game branches |
| 9 | `--ios` with several games | 8, and an ARM64 build of a second game |
| 10+ | Each game to `Early`, then `Ready`: one line each | its checks |

**Branches that must merge before PR 8:** `more-games-with-tod` (it has `feat/more-games`), `feat/tod-qfb-profiles`, then
`feat/qfb-play`. They bring `game.toml`, `pipeline --game` and the CMake game choice. None touches the launcher
crates. `feat/qfb-play` does edit `savesync`, so PR 7 comes after it.

**Releases.** The updater still accepts a game build inside a release (`gui/store/imp/release.rs`), for old installs. No new
game gets that, by decision 8.

**Before a game is switched on.** `Early`: builds from a player's own copy with the launcher alone, starts, saves and
loads, and quits cleanly, on that platform. `Ready`: played to its end. Today all three are `Hidden`; none has been
built by `aphelion build`, and none has an ARM64 build.

## Open

- **Quest for Booty** is planned for the European disc only. In the USA it was a download, NPUA80145, which would need
  its own copy and its own translation. Whether to support that is undecided.
- **All three new games stay `Hidden`** until the project's owner decides which may be switched on, and when.
