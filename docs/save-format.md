# A Crack in Time's GAME.SAV

What is in a save slot's `GAME.SAV`, field by field, and how each field was found. Mapped 2026-12-06 for the field-level save merge (docs/save-merge.md); the code is `crates/savesync/src/acit.rs`, and `savesync acit-dump GAME.SAV` prints the mapped fields of a save.

## The file

- **What it is.** The game keeps its whole save record in one buffer and `GAME.SAV` is that buffer copied out byte for byte: 0x227F0 bytes (141,296), big-endian like the PS3, no compression, no encryption and no checksum. The save code sets the buffer up at 1.00 `0x002E867C` (the sizes 0x227F0 and 0x1F400 next to the cellSaveData callbacks) and the file is written with one `cellSaveData` file write of that buffer.
- **Header.** `+0x0` magic `IGSD`, `+0x4` and `+0x8` the format version `0x20090225`. The game writes it at 1.00 `0x002E8018` (1.20 `0x002E80A4`) and on load checks exactly these three words and nothing else (1.00 `0x002E8038`, 1.20 `0x002E80C4`). Nothing else in the file is checked, so a rebuilt file needs no checksum: keep the header and the size.
- **Beside it.** `PARAM.SFO` (title, place, `DETAIL` = play time), `ICON0.PNG`, and `PARAM.PFD`. On a real PS3 `PARAM.PFD` holds keyed hashes of `GAME.SAV`, so an edited file needs re-signing before a console accepts it; the Perihelion runtime doesn't check it. Merged saves are for Aphelion only.
- **1.00 and 1.20** use the same format: the same header version, and a slot copied from one to the other is byte-identical. The addresses below are functions in the 1.00 executable (BCUS98124, `profiles.json` sha256 `406bded3…`).
- **Two pointers into it.** Most save code reaches the buffer through one global (`lwz 30,-29440(r2)` then `lwz rX,-32724(r30)`), whose offsets are file offsets. Hero code reaches it through the hero (`hero+0x40` then `+0x1908`), which points at file `+0x10`, so a hero offset is a file offset minus 0x10. Example: `hero_get_bolts` reads hero `+0x578`, which is file `0x588`.

## How fields were found

1. **The game's own accessors.** The Lua bindings (a table of name and function pairs in the executable's data) name the getter and setter of each game value: `hero_get_bolts`, `num_gold_bolts_collected`, `is_skillpoint_done` and about 1,700 more. Each leads to a small accessor whose load or store gives the offset. Disassembled with llvm-objdump 22 from the input executable; the lifted C (`out/BCUS98124-1.20/recomp`) shows the same code for 1.20.
2. **Diffs of real saves** (copies only): two slots saved 70 minutes of play apart in Zolar Forest differ in 290 bytes.
3. **Community notes, read only.** primetime43's Ratchet & Clank Save Editor (MIT) lists A Crack in Time's bolts at `0x588`, which matches. No other public map of this game's save was found. Nothing was copied from any GPL-2.0-only project.

The saves looked at are all from early in the game (Great Clock and Zolar Forest, story tag 1962), so fields that only change later (Zoni, holo-plans, later planets) are mapped from code and not yet seen with values in a real save.

## Fields

Confidence: **high** = an accessor reads or writes it and real saves agree; **medium** = an accessor, no real save shows it changing yet, or the meaning is inferred from its neighbours; **low** = seen only in diffs.

| Offset | Size | Field | Evidence | Confidence |
| --- | --- | --- | --- | --- |
| `0x0` | 16 | Header: `IGSD`, version `0x20090225` twice | write `0x002E8018`, check `0x002E8038` | high |
| `0x10` | 23 × 0x18 | Inventory (weapons and gadgets), entry `n` is item id `n` | `hero_has_weapon` `0x002336E4` reads hero `+0x18*id+0x15`; the cheat menu's item code (crates/engine/src/acit) | high |
| entry `+0x0` | u32 | Item id (always the entry's index) | every save | high |
| entry `+0x4` | f32 | Weapon experience | grew 92.7 → 405.5 for item 16 between slots | high |
| entry `+0x8` | f32 | Ammo (floats such as 8.0, 40.0, 10.0 in every save) | cheat menu notes, values | medium |
| entry `+0x15` | u8 | Owned | `0x002336E4` | high |
| entry `+0x16` | u8 | Level, from 0 | cheat menu (`func_00467C30`, the game's level-up) | high |
| `0x238`–`0x3BF` | | Colour tables and per-set records (armor looks) | values are RGBA floats | low |
| `0x3C0` | 32 × u32 | Quick select, item ids, `-1` empty | hero init `0x002E7A74` sets all `-1`; saves hold 7, 16, 17 | medium |
| `0x440`, `0x4AC`, `0x518` | 3 × 27 × u32 | Per-item flags | hero init clears them | low |
| `0x584` | u32 | Hero experience (health levels) | hero init `+0x574`; 2292 → 3292 with play | medium |
| `0x588` | u32 | **Bolts** | `hero_get_bolts` → `0x00232D1C` reads hero `+0x578`; 14993 → 15399 between slots; primetime43's editor | high |
| `0x598`, `0x59C` | u32 | Current and previous item | swapped between slots 4 and 5 | low |
| `0x5CC` | u32 | **Armor** | `hero_get_armor` → `0x00232B50` reads hero `+0x5BC`; init 1 | high (offset), medium (meaning: armor level) |
| `0x600` | 23 × 0x6C8 | **One record per level** | `0x0021EC08` loops 23 times with stride 1736 | high |
| level `+0x0` | 12 × 0x2C | Areas of the level, each with collectible counts | `0x002E7C2C` and siblings sum 12 entries of 44 bytes | high |
| area `+0x0`, `+0x4` | f32 | Times (best and total in the area, by the values) | values | low |
| area `+0xC` | u32 | **Gold bolts** picked up in the area | `num_gold_bolts_collected` → `0x0021ED20` → `0x002E7C2C`; Zolar Forest shows 1 in the newest save | high |
| area `+0x10` | u32 | **Zoni** | `level_num_zoni_collected` → `0x0021EC80` → `0x002E7CC8` | medium (no Zoni yet in the saves) |
| area `+0x14` | u32 | A count read by `0x002E7C60` | the accessor | low |
| area `+0x18` | u32 | **Holo-plans** (the RYNO plans) | `num_collected_ryno` → `0x0021EC08` → `0x002E7C94` | medium |
| area `+0x20` | u32 | Area visited | 1 in every area entered | low |
| level `+0x520` | 49 × u64 | **Objects picked up or destroyed in the level**, one bit per object | `is_collected` → `0x00228AD4` → `0x002E61F8`: bit `i&63` of word `i>>6` at stride 1736 from `+2848`; slot 5 has 2 bits in Zolar Forest where it has 1 gold bolt | high |
| level `+0x6A8` | u32 | Checkpoint | `0x00221A2C` | medium |
| level `+0x6B4` | u32 | Bitmask counted by `0x002E7BB0` (popcount) | the accessor | low |
| level `+0x6BC` | f32 | **Minutes in the level** | `0x002E7D94` adds elapsed time; +70.0 between slots 4 and 5 | high |
| `0xA1F8` | 0x300 | **Story flags** (`check_hero_flag`, `set_hero_flag`), bit `n&63` of word `n>>6` | `0x0021AADC`; one bit set between slots 4 and 5 | high |
| `0xA4F8` | 23 × u8 | Vendor unlocks per item (0 → 2) | `unlock_weapon` → `0x0021EE6C` | high |
| `0xA50F` | 23 × u8 | A second per-item byte set to 1 | `0x0021EE40` | medium |
| `0xB000`–`0xDB00` | | Dense data, not mapped (likely map exploration) | | — |
| `0xE0C3` | u8 | Cheat mark (Aphelion's own, see crates/engine/src/acit) | ours | high |
| `0xE0C4` | u32 | **Story tag**. Not a measure of progress: 1961 (Great Clock A), 1962 (Zolar Forest), 1963 (levels 3 and 4), 1965 (Molonoth), but 0 in four public playthroughs from later in the game and 1978 in one. Into the Nexus uses the same call for the loading screen's story line | `set_story_tag` → `0x0021AAA4`; values in 113 saves (2026-12-31) | high (offset), high (that it falls) |
| `0xE0C8` | 8 × u8 | Per-slot bytes 1 to 8 | `0x0021EEC0` | low |
| `0xE0D8` | u32 | Set by `0x0021EEAC` | | low |
| `0xE0E0` | u64 | **Skill points done**, one bit each | `is_skillpoint_done` → `0x0021EF68`; 1 → 2 between slots | high |
| `0xE111`– | | **Script variables**: the level scripts' saved key/value pairs (`ZOLAR_SAVE_ID`, `numChildSaved`, `last_level` = `Zolar_Forest` …). Entries are a NUL-terminated name, a type byte and a value (1: one byte, 3: f32, 4: u32 length then text). See "Script variables" below | all six public saves parse to their length exactly (2026-12-23) | high |
| `0x11D14` | u32 | **Script variable table length** in bytes from `0xE111`. The game writes a shorter table over a longer one without clearing the rest, so bytes past it are stale | 0x3E in a new game (3 variables), 0x276D in an 18 h save (465) | high |
| `0x11D18` | u32 | Read by `0x0021EDEC` | | low |
| `0x11D24` | u32 | **Zoni collected, whole game** | `global_num_zoni_collected` → `0x0021EE20`; set by `set_global_zoni_collected` | medium |
| `0x13D3C`–`0x13D78` | | Settings-like words (`0x0021FDCC`…`0x0021FF28`) | accessors | low |
| `0x227D4` | u32 | Level the save was made in | `set_save_level` → `0x0021A9EC`; 2 = Zolar Forest | high |
| `0x227D8`, `0x227DC` | f32 | **Play time** in minutes (two counters) | +70.0 and +70.1 between slots 4 and 5, which `PARAM.SFO` puts 70 minutes apart | high |

## Not found yet

- **Planets visited** and **space**: `space_enable_planet` and `space_set_planet_tag` go through the space system (`0x004F9484`), not this buffer's accessors. Likely in the level records or the script variables; not mapped.
- **Constructo mods** and **gadget upgrades**: no accessor found among the bindings; probably item records beyond the 23-entry inventory or script variables.
- **Missions**: `has_mission` and `did_mission` read a mission table (`0x0029A994`) whose save half isn't located yet. Story flags and the story tag cover progress for the merge.
- **Trophies**: `trophy_status` asks the trophy manager, so trophies aren't in `GAME.SAV`.
- The dense block at `0xB000`–`0xDB00`.

A save made after Zoni, holo-plans and a planet or two would confirm the medium rows and find these. `savesync acit-dump` lists them.

## Levels and warping (2026-12-15)

`+0x227D4` holds the level enum value of the level the save was made in. The values are the executable's `LEVEL_*` name table (1.00 data at `0xA54508`, in order): 1 Great Clock A, 2 Zolar Forest, 3 Space Sector 1, 4 Galacton ship (Vorselon's ship), 5 Great Clock B, 6 Space Sector 2, 7 Molonoth, 8 Axiom City, 9 Great Clock C, 10 Space Sector 3, 11 Krell Canyon, 12 Agorian arena, 13 Tombli, 14 Great Clock D, 15 Space Sector 4, 16 Valkyrie fleet, 17 Nefarious station, 18 Space Sector 5 (Corvus), 19 Gimlick, 20 Great Clock E, 21 Museum (0 is none, 22 the front end). Checked against six public saves whose `PARAM.SFO` names the place: 4 = Vorselon's Ship, 17 = Nefarious Space Station, 18 = Corvus Sector, 21 = Insomniac Museum, 2 = Zolar Forest (the owner's saves). The `last_level` script variable is not the same thing: it names the last planet and is "Nefarious_Station" in a Corvus Sector save.

Every level has its own record with its own checkpoint (`LEVEL_CHECKPOINT`), and a save from late in the game holds one for each of levels 1 to 20; level 21 (the Insomniac Museum) is accepted but has no record in those saves, so a warp there is untested. `savesync acit-warp IN.SAV OUT.SAV LEVEL` copies a save with only `+0x227D4` changed, so one late save makes a test save for each planet or space sector (`acit-warp --list` names them). Whether the game starts the level from that record's checkpoint is checked by loading the warped save, not assumed. Only plaintext saves (header `IGSD`) are accepted.

## Script variables and story-point saves (2026-12-23)

The level scripts keep most of their progress in the named variables at `0xE111` (`moon2e_intro`, `GCB_LEVEL_COMPLETE`, `krell_complete`, `ss2_mission_lost_accepted` …). Most names start with their level's prefix (`GCA_` to `GCE_` for the Great Clock visits, `ss1_` to `ss5_` and `moon1` to `moon5` for the space sectors, `MF_` Molonoth, `AC_` Axiom City, `TO_` Tombli, `NS_` Nefarious station, `GV_` Gimlick), so each can be tied to the level that sets it. A new game holds 3 variables, and an 18-hour save holds 465. `savesync acit-vars GAME.SAV` lists them, each with its level (`-` = shared or unknown).

No public save sits in the middle of the story: every one we have is from after the ending, or just before it. `savesync acit-story IN.SAV OUT.SAV LEVEL` makes a test save from "just before the first visit to LEVEL" out of a late save:

- It keeps the variables of earlier levels and the unmapped ones, and drops those of LEVEL and later.
- It clears the level records of LEVEL and later.
- It sets the save level.

Story flags (`0xA1F8`) aren't tied to levels yet, so they stay as the late save has them, and so do weapons, bolts and gear. A story-point save is therefore an approximation the game never wrote: what it shows is checked by loading it, not assumed.
