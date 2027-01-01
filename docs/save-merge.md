# Merging A Crack in Time saves field by field

When two devices both played the same slot of A Crack in Time, savesync (docs/save-sync.md) merges the two copies field by field, so progress made on either device survives: the copy played last as the base, the higher bolts, every weapon and skill point either copy has. The layout is in docs/save-format.md; the code is `crates/savesync/src/acit.rs`.

## Which copy wins

1. **Only one side changed since both had the same version: that copy, whole.** Each savedata folder remembers, per store and slot, the version both sides last had (`.savesync.<store>` in the folder). A device that just plays on is never merged with its own older save, bolts spent stay spent, and an older save the player puts back goes to the other devices.
2. **Both changed, or nothing is remembered, and one copy goes on from the other: that copy, whole.** It has every story flag and picked-up object of the other, and at least its minutes in every level, its play time and its experience. These only grow in one playthrough, so a wrong clock doesn't matter here.
3. **Both were played on apart: the one saved last is the base** and the other's gains come in by the rules below. The time is the slot's own write time, which a sync carries along, so both devices compare the same two times. A time before 2020 (a clock never set) counts as unknown. With unknown or equal times the base is the copy that has the other's gains already, then the one with more play time, then the greater hash. A device whose clock is wrong can so make the other copy the base; that one is still a place really played, and the copy that lost is in the backups.
4. **Two playthroughs in one slot** (no level both have been in has the same minutes; a level left before the copies parted would): the one saved last, whole.

Up to 1.0.4 the base was the copy with the higher story tag and rule 1 didn't exist. The tag is no measure of progress: real saves have 1961 to 1965 up to Molonoth, and 0 in most saves from later in the game. So the save a device had last sent from Molonoth won over everything played after it, took its armor and play time, and came back at each Play. A device that still runs such a version keeps sending those: a copy that ours goes on from, with exactly ours' play time, is one, and isn't taken (`acit::put_back`).

## The rules

For rule 3: the highest bolts win, the highest of the other currencies and stats, and the place in the game world of the copy played last.

| Field | Rule | Why |
| --- | --- | --- |
| Base (everything not listed below) | The copy **played last** (above). | Story flags, missions, the checkpoint, the script variables and the unmapped blocks hang together. Taking them all from one copy the game itself wrote keeps them consistent. |
| Bolts | **Max** | Simple, and nothing earned is lost. See "Max or counter deltas". |
| Hero experience, armor | **Max** | Both only grow in play. |
| Play time (both counters) | **Max** | |
| Inventory: owned | **Union** (OR) | A weapon or gadget bought or found on either device stays. |
| Inventory: level, experience | **Max** | Levels and experience only grow. |
| Inventory: ammo | **Max** | The game caps ammo itself; a refill is harmless. |
| Vendor unlocks | **Max** per byte | 0 → 2 only. |
| Skill points | **Union** of bits | Each is earned once. |
| Cheat mark | **Max** | A save the cheat menu touched stays marked, so its rewards stay blocked. |
| Gold bolts, Zoni, holo-plans (per area of each level) | **Max per area**, with the level's object bits **unioned** | See below. |
| Zoni, whole game | **Max** of the two, and at least the sum over the merged levels | Zoni aren't spent: ship upgrades check a count. |
| Story tag and flags, missions, checkpoint, current level, script variables | **Keep the base** | Unioning story state from two different points in the story could leave the world in a state the game never makes. |

**Collectibles and their objects.** Each level record counts what was picked up per area, and separately keeps one bit per object picked up or destroyed, which is what stops a gold bolt from appearing again. A count without its bit lets the item be collected twice; a bit without its count loses it. So a level takes the other copy's objects (the union of the bits) and the higher count per area, but only when the other copy has more gold bolts, Zoni or holo-plans there, or holds collectibles in a level where it picked up objects the base didn't. A level where the other copy gained nothing stays exactly as the base has it, so destroyed crates and the like from a copy that is behind in the story don't leak in.

**Max or counter deltas.** The alternative is per-device deltas: each device adds what it earned and spent since the last sync, so spending on one device and earning on the other both count. Max is used because it needs nothing but the two files (no history of syncs to keep or lose), it is idempotent (merging the result again changes nothing) and order-free, and it never makes bolts out of nothing. Its cost: bolts spent on the device with fewer come back if the other device has more, and earnings on both devices since their last sync aren't added. Deltas would be exact but need a common ancestor of the two copies; only its hash is stored. The same holds for per-area collectible counts: with an ancestor they could be summed exactly; without one, two devices picking up different gold bolts in the same area of the same level get the higher count, and the merge says so ("both copies picked up things the other didn't"). Keeping the last synced `GAME.SAV` per slot as the ancestor is the next step; then counts merge as `ours + theirs − ancestor`, and bolts could follow.

## Edge cases

- **Collected on one device, spent or sold on the other.** Bolts: max, so the larger balance wins (spent bolts may come back, see above). A weapon bought on only one device: owned. Ammo used on one side: the fuller one. Nothing in this game is sold back.
- **Different points in the story.** The base is the copy played last; the other contributes only currencies, stats, weapons, skill points and collectibles. Its story flags, checkpoint and missions are dropped, also when it was further: it is in the backups.
- **The same story point on both:** the one saved last is the base; the other's gains still come in.
- **New game+ (Challenge Mode) or a new game in a used slot.** On one device it is the only copy that changed, so it goes out whole. When another device played the old playthrough on meanwhile, rule 4 keeps them apart when their levels' minutes say so. The Challenge Mode flag hasn't been found in the file yet, so whether a Challenge Mode save keeps those minutes isn't known. The replaced copy is in the backups either way.
- **Cheats.** The cheat mark carries over, so a merge can't wash it out.
- **A layout the module doesn't know** (wrong size, header, or the inventory ids out of order): the slot falls back to the whole-slot rule, newer play time wins.

## Rebuilding and checking a merged slot

1. Both `GAME.SAV` files pass `acit::validate`: size 0x227F0, the header the game checks, the inventory ids in order.
2. The merge starts from a byte copy of the base and changes only the fields above. There is no checksum to recompute; the header is the base's.
3. The merged slot is the base side's `PARAM.SFO`, `ICON0.PNG` and `PARAM.PFD` with the merged `GAME.SAV`. It is written to a hidden `.merged-<slot>` folder beside the slot and renamed into place, as every slot replacement is.
4. The merged file passes `validate` again (checked in debug builds), and the unit tests merge synthetic saves for each rule.
5. In the game, on 1.20: a merged slot with 123,456 bolts loaded with its level, and the level's own script state read back exactly that many.

## Backups and undo

- Every slot a pull replaces, by a merge or not, is moved whole to that run's backups folder (`save-backups/` in the profile for the desktop launcher, `sync-backups/` beside `backups/` for the Android app, `--backups DIR/merge-<time>/replaced` for the `savesync merge` command, which also copies the whole savedata folder to `before/` first). Undo is moving the backup back; in both launchers, Saves, Undo a sync lists them, and the deleted ones, by slot, place, play time and day and puts one back (`host::replaced`, `host::restore`). It then counts as the newest save and goes to the other devices.
- A push that replaces the store's copy moves the old one to the store's `.backups/`.
- The merge notes go to the launcher's output, one line per field changed, so the player can see what came from where.

## Sync during play

**What runs now.** While the game runs, the launcher watches the profile's save folder on a thread of its own. When the game finishes a save (an autosave at a checkpoint, or a manual save), the slot's files stop changing; after 3 quiet seconds the watcher copies the slot to a hidden snapshot folder, checks that the slot didn't change while it was copied and that the snapshot's `GAME.SAV` passes `validate`, and pushes the snapshot (merging with the store's copy when both changed). A slot still being written, or cut short, is skipped and tried again on the next pass. This is `savesync::Watcher`, polled every 2 seconds; the launcher's old push after the game exits stays.

**Why quiet time and not a callback.** The runtime writes a slot's files in place, one after another (`cellSaveData.c`, `fopen(..., "wb")` per file), and has no "save finished" callback. A hook there would be a Perihelion change, a pin bump and two game builds, and a game-side thread could only read the same in-flight counter (`ps3_savedata_busy`) that the quiet check stands in for. The quiet check plus the copy-unchanged check plus the layout check reject a torn copy; a save takes well under a second to write. To do: export a save-completed counter from the runtime (a game-agnostic Perihelion change) and have the watcher wait for it, which removes the 3-second wait.

**Picking up the other device's progress.** The game holds the whole save record in memory and writes all of it at every save, so a slot changed on disk under a running game is overwritten by the next autosave, and the game would never see it. The safe point is before the game reads its saves: the launcher pulls (and merges) before every start, so the next load has the other device's progress. What comes in during play (a device that saves while the game runs, Sync now) is there for the load list, but isn't remembered as had: the game's next save is then merged with it instead of replacing it, with the game's place and the other device's gains. Pulling at a return to the title screen would also be safe but needs the launcher to know the game is there; the runtime doesn't say so today.

**Writing merged values into the running game.** Feasible for a few fields, not done. The cheat menu already runs the game's own script calls on the main thread at its per-frame wait (crates/engine/src/acit): `hero_add_bolts`, the weapon level-up `func_00467C30`, `unlock_weapon`. Bolts, weapon levels and owned weapons could be raised live the same way, through the game's own functions so the HUD and menus follow. Collectibles and story state can't: their objects are already spawned or not in the loaded level, and the scripts hold their own copies. Live application also has to coexist with an autosave racing the change. It isn't implemented: the gain (seeing the other device's bolts without a reload) is small next to the risk, and the next load already brings them.

## Simultaneous play and co-op (research only)

**Two devices in the same save at once.** With the merge as it is, each device keeps playing its own copy and every autosave pushes a merge, so bolts, weapons and skill points flow both ways at each save and load, but each device's world (story, level state) stays its own until the next load. That is the most that works without changing the game.

**What other projects do.**
- bordplate's [rac1-multiplayer](https://github.com/bordplate/rac1-multiplayer) adds online play to the first game's PS3 HD release with a mod running inside the game (on console and in an emulator) and its own server, [Lawrence](https://github.com/bordplate/Lawrence). Only its summary was read here: a game-side mod that relays players through a server, the pattern any co-op mod for these games follows.
- The [UYA Online](https://github.com/RatchetModding/rac-modding-resources) projects brought back Up Your Arsenal's and Deadlocked's original online multiplayer with an open-source Medius server, the protocol those games already spoke. A Crack in Time has no online mode to revive.
- All 4 One is the series' one game with real co-op, built for it from the start.
No recompiled R&C game was found with co-op or networked play.

**What co-op in Aphelion would need.**
- A second player in the level: a second hero or a puppet object driven by the other device, with its position, animation, weapon and health sent every frame (a few hundred bytes at 60 Hz; fine on a LAN or over iroh).
- Shared world events: enemy deaths and damage, objects collected or destroyed (the per-level object bits above), doors and triggers, so both see the same level. Enemies need one owner (the host) to decide what they do.
- Shared or per-player currencies and inventory: the merge rules above would decide what each player keeps afterwards.
- Level changes, cutscenes and story flags kept in step, which in a single-player game means both players move together.
- Lua state: much of the game's logic is in level scripts, which would run on the host only.

**Conclusion.** Live save sync (bolts, weapons, skill points flowing at each autosave) is what this work delivers. Truly simultaneous play in one world is a co-op mod on the scale of rac1-multiplayer: a puppet second player is a realistic first step on top of Aphelion's hooks and the iroh transport the sync already plans, shared enemies and story are the hard part, and none of it can be built by merging saves.
