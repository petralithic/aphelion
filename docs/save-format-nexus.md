# Into the Nexus's GAME.SAV

What is in a save slot's `GAME.SAV`, how the main menu's Continue picks the level and the checkpoint in it, and the test saves made from that. The code is `crates/savesync/src/nexus.rs`; `savesync test-saves --dump nexus GAME.SAV` prints the mapped fields.

**All 23 made saves open the right level in Aphelion** (2026-12-28; not tried on a console). See "Checked" at the end. The map comes from the program of the American disc (BCUS99245), read as lifted C++, from the level scripts on that disc, and from one real save (NPUA80908) with no progress in it. That save confirms the layout of an empty save and none of the values. See "To confirm" at the end.

## The file

- **What it is.** One buffer copied out as it is: 0x3F3B0 bytes (258,992), big-endian (`0x00321618`). No compression and no encryption of the game's own.
- **Header.** `IGSD`, then the version `0x20090225` twice.
- **No checksum.** The writer sets the header and copies the buffer; the check after a load (`0x003212FC`) compares those three words and nothing else. The library's own callbacks were not read, but the real save has no unexplained word that could be a checksum.
- **On a console** the save library protects the file itself, so an edited file is for Aphelion only.
- **The folder** is `NPUA80908_SAVE_` and a number, also for the disc: `0x002C2280` and `0x0032E618` give the American disc (BCUS99245) the download version's id.
- Hero offsets in the program are file offsets less 0x10. The program's "story block" starts at 0x37540 (`0x0031DE44`).

## How Continue picks the place

1. **Level:** Continue is offered only if the hash at `0x37A88` is that of a level in `/packed/game/game.toc` (`0x00531424`, `0x005214C0`). A new save has 0 there, so it has no Continue.
2. **Checkpoint:** `0x0052FAA4` starts that level at the checkpoint whose hash is at `0x37A8C`, looked up in the same file (`0x00521580`). An unknown hash gives `cp_default`.
3. **Meridian City:** if `0x37A90` isn't 0, it replaces `0x37A8C`.
4. **Scene:** the scripts register a "fixup" per checkpoint that sets up the scene. What they can't know from the checkpoint they read from the `SAVE` table.

The hash (`0x0069C3D8`) starts at 0x1505 and for each character is `hash * 33 ^ character`, in 32 bits. Checkpoint names are first put in lower case (`0x0069C29C`).

The level number at `0x16B8` is not used for this.

**A normal load gives no equipment.** `herosetup.lua`, which holds the designers' loadout for each checkpoint, runs only with the `-herosetup` command line option (`0x00572180`). A made save must carry its own weapons.

## Levels and places

| Level | Program's name | Place | Checkpoints (`test-saves` areas) |
| --- | --- | --- | --- |
| 1 | `prison_transport` | Prison ship | `cp_default`; `01_04` (`generator-room`), `02_02` (`airlock`), `03_01` (`hull`) |
| 2 | `vendra_homeworld` | Yerek | `cp_default`; `cp_2_1` (`crossroads`), `cp_3_1` (`village`), `cp_4_2` (`orphanage`), `cp_5_1` (`caves`), `cp_6_1` (`last-part`) |
| 3 | `battle_arena` | Kragg | `cp_default` |
| 4 | `haunted_city` | Silox | `cp_default`; `cp_01_04` (`waterway`), `cp_02_01` (`jetpack`), `cp_03_01` (`sky-train`), `cp_04_01` (`neftin`), `cp_05_01` (`escape`) |
| 5 | `swamp_wasteland` | Thram | `cp_default` |
| 6 | `meridian_city` | Meridian City | `cp_default`; `cp_1_4` (`galactorum`), `cp_2_1` (`city`), `cp_3_1` (`winged-demons`), `cp_5_0` (`mr-eye`) |
| 7 | `lobby` | Multiplayer | none |

`game.toc` also lists `clank_puzzles`, which has only `cp_default` and no level number.

## Fields

Confidence: **high** = the game's own accessor or its load and save code reads or writes it; **medium** = the offset is from code and the meaning from its neighbours; **low** = only seen being set at the start.

| Offset | Size | Field | Evidence | Confidence |
| --- | --- | --- | --- | --- |
| `0x0` | 3 × u32 | Header | `0x003212FC`; real save | high |
| `0x10` | 40 × 0x68 | **Items**, entry `n` is item id `n` | `hero_set_weapon_xp` → `0x0020D0D0`; real save | high |
| item `+0x4` | f32 | Ammo when it was given | `0x004A14B0` | high |
| item `+0x8` | u32 | Item id | `0x00495EE8`; real save | high |
| item `+0xC` | f32 | Experience | `0x00495EE8` raises the level by it | high |
| item `+0x10` | f32 | **Ammo** | `0x00495C08` | high |
| item `+0x61` | u8 | Bit 0 **owned**, bit 1 set with it, bit 2 opens levels 4 to 6 | `0x00495890`, `0x004958B8`, `0x00495EE8`; `hero_has_weapon` → `0x0020D2F8` | high |
| item `+0x62` | u8 | Level, from 0 | `0x00495EE8` | high |
| `0x1050` | u32 | Guns given so far | `0x004A14B0` | high |
| `0x1058` | f32 | **Hero experience** (health follows from it) | `hero_set_xp` → `0x001D99A0` | high |
| `0x105C` | u32 | **Bolts** | `0x001E46F0` | high |
| `0x1060` | u32 | Raritanium; `0x1068` collected in all | `hero_add_raritanium` | high |
| `0x1064` | u32 | Bolts collected in all | `0x001E46F0` checks it for 1,000,000 | high |
| `0x1084` | 16 × u32 | Quick select, item ids, `-1` empty; the game never fills places 9, 11, 13 and 15 | `0x0031F988` | high |
| `0x16B8` | u32 | Level of the last partial save | `0x00321618`, `set_save_level` | high |
| `0x16BC` | 0x40 | Text, `cp_default` in a new save | `0x0031FB74`; real save | low |
| `0x16FC` | 12 × u32 | **Objects held**, by object id | `hero_add_object` → `0x001D9B80`; the new-save code clears 12 | high |
| `0x17F0` | 6 × u8 | Level completed (bit 0), from level 1 | `set_level_complete` → `0x003206DC` | high |
| `0x1800` | u32 | Four bits per level from 1: bit 0 completed, bit 1 completed quickly | `0x003206DC`, `0x003206B0` | high; "quickly" medium |
| `0x1821` | u8 | 100 in a new save | `0x0031FB74`; real save | low |
| `0x1822` | u8 | **Armor worn**, 0 to 4 | `hero_set_armor` → `0x0013B54C` | high |
| `0x1823` | u8 | Armor owned, one bit each | `0x0031FB74` | medium |
| `0x1840` | 8 × 0x6BA0 | Level records; `+0x67F0` not 0 is "has a checkpoint" | `0x001F3100` | medium |
| `0x375F0` | u8 each | Vendor stock by item id, 2 = unlocked | `unlock_weapon` → `0x0020C550` | high |
| `0x37A3C` | u32 | Story line for the loading screen | `set_story_tag` | medium |
| `0x37A86` | u8 | Level number | `0x001F2EE4` | high |
| `0x37A87` | u8 | Level played before it | `0x001F2EE4` | medium |
| `0x37A88` | 3 × u32 | **Where Continue goes**, see above | `0x0052FAA4` | high |
| `0x37A94` | ≤ 0x3C00 | The scripts' `SAVE` table; its length at `0x3B694` | `save_lua_table` | high |
| `0x3B698` | u32 | Bit `n` is level `n` completed | `0x0031F740` | high |
| `0x3B6A0` | | Challenge mode | `new_game_plus` | medium |
| `0x3B6AC` on | | Settings | `0x00321618` saves them alone | medium |

**Item ids** (`0x00044FBC` registers the names with their values): 0 wrench, 1 Clank's melee, 2 swingshot, 3 Combuster, 4 rocket launcher, 5 decoy, 6 Zurkon, 7 gravity bomb, 8 ice thrower, 9 Nether Blades, 10 Plasma Striker, 11 Repulsor, 12 shadow hammer, 13 Fusion Grenade, 14 RYNO, 15 gravity tether; 25 to 39 are enemies' and traps.

**Object ids** (registered the same way): 0 gold bolt, 1 to 6 RYNO parts, 7 hoverboots, 8 generator parts, 9 jetpack, 10 riftcracker, 11 mapper.

**The `SAVE` table** is entries of a zero-ended key, a type byte (1 boolean, 3 number, 4 text) and the value. Each level keeps its flags in one text, `leveldata_…`, as `name,value,type` repeated (`global_savedata.lua` on the disc).

## What a made save sets

The level and checkpoint, the level's flags up to there (the rest of the `SAVE` table is cleared), the levels completed before it, and the experience, bolts, weapons and gadgets of the designers' own loadout for that checkpoint. Nothing the base save has is lowered. Three differences from those loadouts:

- **Yerek** from `crossroads` on has the gravity tether: the training before it teaches it, but the loadout doesn't list it.
- **Silox** has no jetpack before `jetpack`, because the scripts then send the player to the arena for it.
- **Bolts** are 0 before Silox; the disc gives a figure (126,000) only there.

## Checked

- Continue opened each of the 23 made saves at the level it names, and each ran to the end of a short test without a crash.
- `warp-01-prison-transport-hull` starts in the space section outside the hull, and the game then writes a save of its own: the checkpoint and the header are right.
- `warp-01-prison-transport` starts with the level's opening scenes, as New Game does, so it can't tell the two apart.
- The values were not read back from the game's own save, and no level was finished from a made save.

## To confirm

1. That a level with no video or trigger before the checkpoint has all it needs. The flags are from reading the scripts and may lack one.
2. The vendor's stock, the armor bits and the loading-screen line are left as the base has them.
