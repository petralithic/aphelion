# Quest for Booty's GAME.SAV

What is in a save slot's `GAME.SAV`, how the game picks the level and the start in it, and the test saves made from that. The code is `crates/savesync/src/qfb.rs`; `savesync test-saves --dump qfb GAME.SAV` prints the mapped fields.

**Checked in the game on 2026-12-28**, in Aphelion and not on a console: the game wrote a save of its own, all 24 made saves load, and the game wrote one of them back with what had happened on screen. See "Checked" at the end. The map itself comes from the program of the European disc (BCES00301, `EBOOT.ELF` sha256 `4d35a01d…`), read as lifted C++, and from the level scripts on that disc. The confidence column says what the code shows; "Checked" says what the game has shown.

## The file

- **What it is.** The game keeps its save record in one buffer at `0x009CE870`, and `GAME.SAV` is that buffer copied out as it is: 0x3AB28 bytes (240,424), big-endian. `0x00254430` copies it out before a save and `0x002547D0` copies it back after a load. Neither changes a byte on the way, so there is no compression and no encryption of the game's own.
- **No header.** There is no magic, version or checksum. After the copy, `0x002547D0` applies the options, reads the story table and opens the level, without checking anything. The tool therefore checks what it can: the exact size, the 15 weapon ids in their slots, the level number, and that the story table reads to its end.
- **On a console** the file is written as a secure file with the 16-byte key set at `0x002544B0`, so a console's copy is encrypted and its `PARAM.PFD` holds hashes. An edited file is for Aphelion only.
- **The folder** is `TITLE_SAVE_` and a number (`%s_SAVE_`, `%s%d`). The program holds `NPUA80145`, and at start `0x0036E748` writes the running game's own id over it, so the disc should use `BCES00301_SAVE_n`.

## How a load picks the place

1. **Level:** the u32 at `0x3AB1C`. It is set to 1 first if it is 0 or if the playthrough count at `0x3AB20` isn't 0 (`0x002547D0`, then `0x002025B8`).
2. **Checkpoint:** not in the save. It is a position in memory at `0x00A63BD0`, and every level start clears its "valid" byte (`0x0036EFF8`, called by `0x00289E60`).
3. **Start in the level:** the level's scripts choose it when `has_valid_checkpoint()` is false, from the `SAVE` table. So an area of a level is a set of `SAVE` keys.

The disc has the scripts as Lua source: `PACKED/GAME/GLOBAL_CACHED.PSARC` (zlib), `/levels/LEVEL/scripts/*.lua`, and the balance tables in `/data/configs/*.csv`.

## Levels and places

The level table is at `0x009328C0`; `LEVEL_TRANSITIONS` on the disc is a loading scene and has no number.

| Level | Program's name | Name in the game | Areas (`test-saves` names) |
| --- | --- | --- | --- |
| 1 | `prologue` | Azorean Sea | start; `finale` (the ride in), `finale-ships` (the first ship) |
| 2 | `npc_island` | Hoolefar Island | start (training); `village`, `lighthouse` (five windmills repaired), `obsidian-eye`, `barge` (ready for Morrow Caverns), `battle-arrival`, `battle`, `battle-second-half`, `after-battle`, `leaving` |
| 3 | `viper_caverns` | Morrow Caverns | start; `escape` |
| 4 | `treasure_island` | Darkwater Cove | start; `dock`, `puzzles` (beach door open), `battlefield`, `caves` to `caves-4` (the four starts in Lythoin Caves), `leaving` |

The scripts give several places on Hoolefar Island one start and differ only in the state around it: `village`, `lighthouse` and `barge` all start on the beach, and `dock` and `puzzles` both start on Darkwater Cove's dock. Other checkpoints, such as each windmill's, can't be a start after a load. The ending is left out: `SAVE.finale_completed` plays the credits and counts a playthrough.

## Fields

Confidence: **high** = the game's own accessor or its load and save code reads or writes it; **medium** = the offset is from code and the meaning from its neighbours or from Tools of Destruction; **low** = only seen being cleared.

| Offset | Size | Field | Evidence | Confidence |
| --- | --- | --- | --- | --- |
| `0x0` | 15 × 0x14 | **Weapon slots**, slot `n` is weapon id `n` | init `0x0034F250` | high |
| slot `+0x0` | u32 | Weapon id | `0x0034E4A0` | high |
| slot `+0x4` | f32 | Experience | `0x0034E8B8` raises the level by it | high |
| slot `+0x8` | f32 | **Ammo** | `get_weapon_ammo` `0x0002AE28`; `0x0034E618` | high |
| slot `+0xC` | u32 | Modifications, one bit each | RACiT's map of Tools of Destruction | medium |
| slot `+0x10` | u8 | **Owned** | `is_weapon_owned` `0x00202B18` | high |
| slot `+0x11` | u8 | Level, from 0 | `get_weapon_level` `0x0002CA78` adds 1 | high |
| `0x12C` | u32 | Weapons given so far | `0x0034F348` | high |
| `0x130` | 32 × u32 | Quick select, weapon ids, `-1` empty; the first 24 are used | `0x00138BF8` | high |
| `0x1B0` | 16 × u32 | Objects held (`OBJ_…` in the program) | `hero_has_object` `0x0017E6F0` | high |
| `0x1F0`, `0x230` | 2 × 16 × u32 | Per-object values | init `0x00253E58` | low |
| `0x270` | u32 | **Hero experience** (health follows from it) | `hero_set_xp` → `0x00180CB8` | high |
| `0x274` | u32 | **Bolts** | `get_hero_bolts` `0x00202B08`, `hero_set_bolts` `0x001A8118` | high |
| `0x278` | u32 | Raritanium | `hero_get_minerals` `0x001C7778` | high |
| `0x27C` | u32 | Special bolts spent | `0x0002B338`, `0x0002C368` | high |
| `0x284`–`0x28C` | 3 × u32 | Weapon ids, `-1` for none | `0x002A5448` clears them like quick select | medium |
| `0x294`, `0x298` | u32 | Pack and boots | `get_pack_type` `0x0002C308`, `set_boot_type` `0x0002CE68` | high |
| `0x29C` | 5 × u32 | Armor owned, by number | `0x00203348` | high |
| `0x2B0` | u32 | Armor worn | `hero_get_armor` `0x001C74F8` | high |
| `0x2B4` | 9 × u32 | Skins owned; `0x2D8` the one worn | `0x0002C368` | medium |
| `0x2E0` | 20 × 0x408 | **One record per level number** | init `0x00254048` | high |
| level `+0x0` | 10 × 0x30 | Segments; `+0x2C` u8 is "complete", the rest are times and totals | `0x002023E0`, `0x00202438`, `0x001FF710` | high (`+0x2C`), medium |
| level `+0x3EC` | u32 | Special bolts found, one bit each | `0x00253FB8` counts the bits | high |
| level `+0x400` | u8 | **Unlocked** | `is_level_unlocked` `0x0002A150`, `unlock_level` `0x00202398` | high |
| level `+0x401` | u8 | **Visited** | `is_level_visited` `0x0002CDC0`, set at level start `0x0036EFF8` | high |
| `0x5380` | u64s | Hero flags, bit `n&63` of word `n>>6` | `set_flag` `0x001AC3F0` | high |
| `0x5388` | 0x180 | Dialogue heard, one bit each; it starts at hero flag 64 | `has_dialog_played` `0x001AB770` | high |
| `0x5574` | 15 × u8 | Weapon unlocked in the shop | `unlock_weapon` `0x001AB5A8` | high |
| `0x840C`, `0x848C` | 32 × u32, u32 | Hashes of the movies played, and their number | `0x00253668` | high |
| `0x8490`, `0x8690` | 128 × u32, u32 | Hashes of the scenes played, and their number | `has_scene_played` `0x00253898` | high |
| `0x8694` | 20 × u32 | Cinematics played, one bit each, by level | `has_cinematic_played` `0x001AB9C0` | high |
| `0x86F8` | u64 | Skill points, one bit each (0 to 2) | `is_skillpoint_done` `0x001AB698` | high |
| `0x8708` | 0x2800 | **The scripts' `SAVE` table** | write `0x001C93F8`, read `0x001C9710` | high |
| `0xAF08` | u32 | Bytes used of it | `0x00254430`, `0x002547D0` | high |
| `0xAF0C` | u32 | Deaths since the level started | `0x00138480`, `0x0036EFF8`; checked in the game | high |
| `0xAF10`, `0xAF14` | 2 × u32 | Counters cleared at level start | `0x0036EFF8` | medium |
| `0xAF24` | u32 | Next level | `set_next_level` `0x001A80D0` | high |
| `0x1292C` | 20 × 0x184 | Open missions by level: 32 of (name, description, flags), then the count | `add_mission` `0x00202068` | high |
| `0x1477C` | 20 × 0x184 | Completed missions, the same way | `complete_mission` `0x00201E80` | high |
| `0x165CC` | 0x34 | Options (camera, volumes, subtitles) | kept by `0x002A5448`; option accessors at `0x0028C3xx`–`0x0028C6xx` | high |
| `0x16600` | u32 | Difficulty | `set_difficulty` `0x0028C310` | high |
| `0x16608` | 6 × 0x60D8 | Run-length coded pictures of up to 0x40000 bytes, likely map exploration | `0x00252678`, `0x00252520` | medium |
| `0x3AB18` | f32 | Time played; each frame's time is added | `0x003736A8` | high |
| `0x3AB1C` | u32 | **Level to open** | `set_save_level` `0x001AC3B0`, `0x002547D0` | high |
| `0x3AB20` | u32 | Finished playthroughs | `complete_game` `0x001AC350` | high |

The hash of a scene or movie name `0x00253490` is `h = h * 33 + c` from 5381, in 32 bits.

**Not mapped:** `0x280` (set to a constant), `0x5588`–`0x8409` (help and message records), `0x86E5`–`0x86F4`, `0xAF28`–`0x12928`, `0x165C8`, `0x3AB24`. Current health and the weapon in hand were not found; health is a full bar worked out at start as far as the code shows.

### The `SAVE` table

Entries follow each other with no padding, in no fixed order: the key and a zero byte, a type byte, then the value. The types are Lua's.

| Type | Value |
| --- | --- |
| 1 | one byte, 0 or 1 |
| 3 | f32 |
| 4 | u32 length, then that many bytes |

## What a test save sets

`make` sets the save level, clears the playthrough count, unlocks the levels up to that point, and **replaces the whole `SAVE` table and the scenes played** with those of the place, because a key left from the base could contradict it. Experience and bolts are raised to the designers' running totals (`level.csv`), and the weapons the story has given by then get full ammo (`weapon.csv`); neither is ever lowered or taken away. Everything else stays the base's: options, missions, cinematics, map, skill points.

- The base can be any save, but a new game's first save is best: missions and cinematics of a later one stay marked.
- Where the level gives weapons itself (the prologue, the training, the arrival at Darkwater Cove), the save leaves that to it.
- The story values are the ones the scripts write or test. Some that only choose a line of dialogue are left out, so a character may repeat a line.

## Checked

- **A save of the game's own**, made at the start of a new game: `BCES00301_SAVE_1/GAME.SAV`, 240,424 bytes, not encrypted in Aphelion. Level, weapons, ammo, quick select, time and `SAVE.first_cinematic_played = true` are where the map has them. Bolts and experience are 0 in it.
- **All 24 made saves**, from that base. The menu's LOAD took each, opened the right level, and the game ran on there with a picture. Each was watched for under a minute, so finishing a level from one is not checked.
- **What the game wrote back.** `escape` was loaded, played for about 40 seconds and saved by the game itself. Against the made save:

| Field | Made save | The game's save | On screen |
| --- | --- | --- | --- |
| Bolts `0x274` | 35,000 | 35,950 | 35,950 |
| Weapon 2's ammo `0x30` | 100 | 99 | 99/100, in another start of the same save |
| Deaths `0xAF0C` | 0 | 2 | Ratchet died and the area started again |
| Time `0x3AB18` | 1 s | 44 s | |
| Hero experience `0x270` | 5,200 | 5,200 | 15 health |
| Open missions, level 3 | none | 1 | |
| Completed missions, levels 2 and 3 | none | 1 each | |
| Map exploration, third of the six | 0 | written | |

  The scripts' own keys changed as their names say: `missions_finddarkwater` is now true, `missions_morrow` and `missions_rescuetal` false. The game also wrote 2, the weapon in use, to `0x284` and `0x28C`.
- **Experience works on load:** from saves that raise it, the game says "Your Nanotech level has increased".

## To confirm

1. Raritanium, weapon experience and modifications, skins, armor, special bolts and skill points: 0 or unchanged in every save so far. A save from later in the game shows them: compare `savesync test-saves --dump qfb GAME.SAV` with the screen.
2. Whether each place can be finished from its made save.
3. A save from a console: whether it is encrypted, as the code suggests.

## Sources

The program and scripts of BCES00301. The weapon slot's modification field and the first idea of the slot layout are from [RACiT](https://github.com/HighDrexler/RACiT) (MIT; its notes on Tools of Destruction); the other slot fields were then found in Quest for Booty's own code.
