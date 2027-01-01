# Tools of Destruction's GAME.SAV

What is in a save slot's `GAME.SAV`, how the game picks the level and the start in it, and the test saves made from that. The code is `crates/savesync/src/tod.rs`; `savesync test-saves --dump tod GAME.SAV` prints the mapped fields.

**Checked in the game on 2026-12-28** with a new-game save and three saves made from it: see "Checked" at the end. The map itself comes from the program of the American disc (BCUS98127, `EBOOT.ELF` sha256 `0ee9a841…`), read as lifted C++, and from the level scripts on that disc.

## The file

- **What it is.** The game keeps its save record in one buffer at `0x101EFB20`, and `GAME.SAV` is that buffer copied out as it is: 0x906F0 bytes (591,600), big-endian. `0x0035E710` copies it out before a save and `0x0035E508` copies it back after a load. `0x0035E2C8` sets the file's size, name and folder.
- **No header.** No magic, version or checksum was found: after the copy, `0x0035E508` applies the three volumes and opens the level. The tool therefore checks what it can: the exact size, the 32 weapon ids in their slots, the level number and the mission counts.
- **On a console** the file is probably encrypted as a secure file, as Quest for Booty's is (not checked). An edited file is for Aphelion only.
- **The folder** is made from `%s_SAVE_` and the title id the program holds; the disc should use `BCUS98127_SAVE_n`.

## How a load picks the place

1. **Level:** the u32 at `0x906E8`, passed straight to the level change `0x002D16A0`. 0 is Metropolis, a real level.
2. **Checkpoint:** not in the save. `has_valid_checkpoint` (`0x0027B108`) reads a byte at `0x103306FF`, which every level start clears (`0x00489F68`).
3. **Start in the level:** the level's scripts choose it from numbered flags when `has_valid_checkpoint()` is false. There is no `SAVE` table as in Quest for Booty.

The disc has the scripts as Lua source: `PACKED/GAME/GLOBAL_CACHED.PSARC` (zlib), `/levels/LEVEL/scripts/*.lua`, and the balance tables in `/data/configs/*.csv`. The program registers the flags' names and numbers in `0x00028440`.

## Levels and places

| Level | Program's name | Its flags | Areas (`test-saves` names) |
| --- | --- | --- | --- |
| 0 | `metropolis` | 38, 183–185 | |
| 1 | `cobalia` | 39–71, 186–187 | `tradeport` |
| 2 | `stratus city` | 104, 188–190, 196–204 | |
| 3 | `fastoon` | 105–112, 221–226, 291 | |
| 4 | `space combat i` | 266, 269 | |
| 5 | `imperial fight fest` | 72–103 | `inflatopod-training` (after the second challenge) |
| 6 | `apogee space station` | 127–139, 191–193, 288–290 | `clank-upgraded` |
| 7 | `pirate base` | 113–126, 194–195, 272–273, 277 | |
| 8 | `space combat ii` | 267 | |
| 9 | `rykan v` | 140–154, 282–283 | `base-turrets` (third mission), `tradeport` |
| 10 | `sargasso` | 155, 244–250 | |
| 11 | `iris` | 227–243, 279–281 | |
| 12 | `zordoom prison` | 156–164 | `breakout` |
| 13 | `space combat iii` | 268 | |
| 14 | `kerchu city` | 251–254 | |
| 15 | `slags_fleet` | 255–265 | |
| 16 | `cragmite ruins` | 205–211 | `battlefield` (third mission), `clank`, `ratchet-alone` |
| 17 | `meridian city` | 212–220 | |
| 18 | `fastoon_return` | 165–182 | |

Every level also has its own start. The other checkpoints need a position in memory, so they can't be a start after a load. Not made: the return to the Imperial Fight Festival, the later stages of Fastoon's return and Rykan V's second mission.

## Fields

Confidence: **high** = the game's own accessor or its load and save code reads or writes it; **medium** = the offset is from code and the meaning from its neighbours or from Quest for Booty.

| Offset | Size | Field | Evidence | Confidence |
| --- | --- | --- | --- | --- |
| `0x0` | 32 × 0x14 | **Weapon slots**, slot `n` is weapon id `n` | reset `0x00465C98` | high |
| slot `+0x0` | u32 | Weapon id | `0x00465C98` | high |
| slot `+0x4` | f32 | Experience | cleared by `0x00465C98` | medium |
| slot `+0x8` | f32 | **Ammo** | `get_weapon_ammo` `0x000258C0` | high |
| slot `+0xC` | u32 | Modifications, one bit each | `get_weapon_max_ammo` `0x00027760` passes it on | medium |
| slot `+0x10` | u8 | **Owned** | `is_weapon_owned` `0x002D1C10` | high |
| slot `+0x11` | u8 | Level, from 0 | `get_weapon_level` `0x00027608` adds 1 | high |
| `0x280` | u32 | Weapons given so far | `0x00466B70` | high |
| `0x284` | 32 × u32 | Quick select, weapon ids, `-1` empty | `get_qs_weapon_in_slot` `0x00026F10` | high |
| `0x304` | 23 × u32 | Objects held (`OBJ_…`), by number | `hero_has_object` `0x0023D940` | high |
| `0x360`, `0x3BC` | 23 × u32 | The most held at once, and the total given | `hero_add_object` `0x0023D870` | high |
| `0x418` | u32 | **Hero experience** | `hero_set_xp` → `0x0023E090` | high |
| `0x41C` | u32 | **Bolts** | `get_hero_bolts` `0x002D1C00`, `hero_set_bolts` `0x00277350` | high |
| `0x420` | u32 | Raritanium | `hero_set_minerals` `0x0027BF58` | high |
| `0x424` | u32 | Special bolts spent | `get_special_bolts_owned` `0x00025DB8` | high |
| `0x42C`–`0x434` | 3 × u32 | Weapon ids, `-1` for none | `0x003CED40` clears them like quick select | medium |
| `0x43C`, `0x440` | u32 | Pack and boots | `get_pack_type` `0x00026FB0`, `get_boot_type` `0x00026FA0` | high |
| `0x444` | 5 × u32 | Armor owned, by number | `hero_set_armor` → `0x001E2150` | high |
| `0x458` | u32 | Armor worn | `0x001E2150` | high |
| `0x45C` | u32s | Skins owned | `is_skin_available` `0x00024B08` | high |
| `0x488` | 20 × 0x408 | **One record per level number** | | high |
| level `+0x0` | 10 × 0x30 | Segments; `+0x2C` u8 is "complete" | `is_segment_complete` `0x002D1538` | high |
| level `+0x400` | u8 | **Unlocked** | `is_level_unlocked` `0x00024AD0`, `unlock_level` `0x002D14A0` | high |
| level `+0x401` | u8 | **Visited** | `is_level_visited` `0x000279F8`, set at level start `0x00489F68` | high |
| `0x5528` | u64s | **Flags**, bit `n&63` of word `n>>6`, 292 in all | `check_flag` `0x00027948`, `set_flag` `0x00024A80` | high |
| `0x5550` | 0x188 | Dialogue heard, one bit each | `has_dialog_played` `0x000274A0` | high |
| `0x56D8` | u32s | Times each arena challenge was won | `get_times_challenge_completed` `0x000279B8` | high |
| `0x5754` | u8s | Weapon unlocked in the shop | `unlock_weapon` `0x0027A5B8` | high |
| `0x577C`, `0x637C` | 0xC00, u16 | Help records, and their number | `0x001E08A0`, `0x001E0498` | high |
| `0x86A4` | 20 × u32 | Cinematics played, one bit each, by level | `has_cinematic_played` `0x0027B550` | high |
| `0x86F4` | u32 | RYNO plans found, one bit each | `hero_give_blueprint` `0x0027AF90` | high |
| `0x8708` | u32 | Skill points | `get_current_skillpoints` `0x00027358` | high |
| `0x8710` | u64 | Skill points done, one bit each (0 to 59) | `is_skillpoint_done` `0x0027A700` | high |
| `0x8740` | u32 | Next level | `set_next_level` `0x0027A818` | high |
| `0x10148` | 19 × 0x7C | Open missions by level: 10 of 0xC bytes, then the count | `0x002D0D60`, `add_mission` `0x002D1168` | high |
| `0x10AF8` | 19 × 0x7C | Completed missions, the same way | `0x002D0DF0`, `complete_mission` `0x002D0F78` | high |
| `0x114A8` | 0x30 | Options: camera, voice `+0x1C`, sound `+0x20`, music `+0x24`, then one byte each | option accessors at `0x00026Bxx`–`0x00026Fxx` | high |
| `0x114D8` | 22 × 0x60DC | Kept for a new playthrough; likely map exploration | `0x003CED40` | medium |
| `0x906E8` | u32 | **Level to open** | `set_save_level` `0x0027BAD0`, `0x0035E508` | high |
| `0x906EC` | u32 | Finished playthroughs; not 0 is challenge mode | `0x003CED40` counts it, `0x002D1860` | high |

**Not mapped:** `0x428`, `0x438` (set together with the pack), `0x637E`–`0x86A3`, `0x8744`–`0x10147`, the segments' times, current health, the time played and the weapon in hand.

## What a test save sets

- The level, and that level **and every later one as if never played**: flags, segments, missions and cinematics cleared, only this level unlocked. An area then gets the flags its scripts test.
- Earlier levels unlocked and visited, with the flags for having left them.
- The weapons and gadgets, the least experience and the armor of the level's own `herosetup.lua`, the designers' setup for starting there. Ammo is full (`weapon.csv`), weapon levels stay the base's. Nothing is lowered or taken away.

Left alone: bolts, raritanium, objects, pack and boots, dialogue heard, options and the playthrough count. So **use a late base save**: boots and packs a level needs are the base's, and the tool does not add them. An area's missions are cleared as well, so its mission list may be short.

## Checked

In Aphelion, not on a console:

- **A real save.** The game's own new-game save is 591,600 bytes. The weapon ids, empty quick select, starting armor and skin, volumes and "no next level" are where the map has them. Everything else in it is 0, so it proves no more than that.
- **Three made saves**, from that base: `warp-01-cobalia`, `warp-03-fastoon` and `warp-12-zordoom-prison`. The menu's LOAD took each, opened the right level and put Ratchet at its start, in play. The game then autosaved over each, and level, experience, armor, weapons, ammo, quick select and levels visited came back as they were set.
- **The other 25 made saves** (2026-12-28): LOAD took each and opened the level it names, without a crash. Ratchet, Clank or the ship is in play, except in `warp-00-metropolis`, which was seen only in its opening scenes. The area saves start somewhere else than their level's own save: `rykan-v-base-turrets` in front of the base's gate, `rykan-v-tradeport` beside the ship, `zordoom-prison-breakout` in the red tunnel, `cragmite-ruins-clank` as Clank in a cave. The values were not read back after the load for these.
- Cobalia plays its two arrival cinematics first. `warp-03-fastoon` and `warp-12-zordoom-prison` start at once.

## To confirm

1. **Playing on from each place.** Only the start was seen, without input: doors, missions and the next objective are untested, above all in the nine areas, which depend most on flags.
2. **Bolts, raritanium, missions, objects, skill points and weapon experience**: 0 in every save so far. A save from later in the game shows them: compare `savesync test-saves --dump tod FOLDER/GAME.SAV` with the screen.
3. Whether a level can be finished from a new-game base, which has no boots or packs.
4. If a place turns out wrong when played, write it here and correct its flags in `AREAS`.
