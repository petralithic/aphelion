# Skip to the next part

The Settings menu has **Gameplay, Skip to the next part**. A second press confirms it, and it happens when the menu closes. It jumps to the level's next checkpoint through the game's own progression, for stretches a player doesn't want to replay, such as the grind rails on Torren IV. Owner request of 2026-12-20; code in `crates/engine/src/acit/skip_part.rs`.

## How the game advances a section

Each level's scripts (`levels/<level>/scripts` in its `level_cached.psarc`) keep a save table (`KRL_SAVE_TABLE` in Krell Canyon) with one entry per checkpoint: its spawn volume, segment, and whether the segment is complete. `SaveGame(n)` records `SAVE.<LEVEL>_SAVE_ID = n` and calls the engine's `checkpoint(hero, segment, spawn volume, completed, loadpoint, silent)`, which is what the game saves and respawns from. The gameplay scripts call `SaveGame(n)` as the player reaches each checkpoint, so `SAVE.<LEVEL>_SAVE_ID` is the current one.

The developers left a debug `go(n)` in the levels. On Krell Canyon and Great Clock B and D it is complete: for checkpoint `n` it adds and completes every mission objective before it (`AddMissionCheck`, `CompleteMissionCheck`), sets every story flag the skipped part would have set (`SAVE.krell_sniper_finished`, the riders and tanks killed, and so on), warps the hero to the spawn volume, calls `SaveGame(n)` and kills the hero so he respawns there. The skip runs `go(current + 1)`, so the save ends up as if the player had played to that checkpoint, minus the bolts and pickups of the skipped part, which stay in the level to collect later.

| Level | Save id | Checkpoints the skip goes to | Left out |
| --- | --- | --- | --- |
| Krell Canyon (Torren IV) | `KRELL_SAVE_ID` | 2 to 13 (13 = level complete) | 14, the E3 demo start |
| Great Clock B | `GCB_SAVE_ID` | 2 to 16 | 17 and 18 (optional Subcon extras), 19 (complete, back at the start) |
| Great Clock C | none | not offered | every jump into the subconscious (4 on) drops Clank past the floor, again and again, with the game saving there (2026-12-22) |
| Great Clock D | `GCD_SAVE_ID` | 2 to 10 | 11 and 13 (no matching `go`) |

Molonoth has its hoverboot part alone, without `go`: from the training (checkpoint 12 on) the skip starts the trial's own scene, and in the trial it calls the level's `EndTrial()` and puts Ratchet where the last cutscene starts, which completes the level. There is also an easier trial (`APH_EASY_BOOTS`, on with touch controls): no time limit, and 10 flares to find instead of 23.

Not covered yet: Zolar Forest, Tombli and Gimlick Valley have a `go(n)` that only saves the checkpoint without the story flags, so skipping there could leave a flag unset. The rest of Molonoth, Axiom City and Nefarious Station have a `go(n)` keyed by named checkpoints that sets few flags. Vorselon's ship has a separate `go` per visit. Space sectors, the arena and the museum have none. Each needs its own check before it goes in the table.

## The path from the menu to the game

The main game thread runs the jump at its next frame wait, on the level's main Lua thread, as the cheat menu's boss jump does. It does nothing in a cutscene, with the hero down, or at the last checkpoint.

## Verified

Molonoth, 2026-12-23 on macOS: training to trial, the trial past its 60 seconds with 13 of 23 flares counted, and trial to the end with the level complete. Torren IV: see PROGRESS.md (2026-12-20). Great Clock B to D are checked against their scripts only.
