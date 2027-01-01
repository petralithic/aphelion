//! Tools of Destruction's `GAME.SAV` and its test saves (docs/save-format-tod.md).
//!
//! The offsets come from the program of the American disc (BCUS98127), the flags, weapons and
//! starts from the level scripts on it. The game loaded all 28 made saves, made from its
//! own new-game save.

use crate::acit::{f32_at, put_u32, u32_at};
use crate::testsave::{Place, TestSaves};
use std::fmt::Write as _;

/// The file is the game's buffer as it is, with no header (`0x0035E508`, `0x0035E710`).
pub const LEN: usize = 0x9_06F0;

/// Weapon slots, one per weapon id from 0 (`0x00465C98`).
const SLOTS: usize = 32;
const SLOT_STRIDE: usize = 0x14;
const SLOT_XP: usize = 0x4;
const SLOT_AMMO: usize = 0x8;
const SLOT_MODS: usize = 0xC;
const SLOT_OWNED: usize = 0x10;
const SLOT_LEVEL: usize = 0x11;
/// How many weapons have been given (`0x00466B70`).
const WEAPONS_GIVEN: usize = 0x280;
/// Weapon ids, `-1` for empty (`0x00026F10`).
const QUICK_SELECT: usize = 0x284;
const QUICK_SLOTS: usize = 32;
/// The rings on screen hold the first 24, as in Quest for Booty.
const QUICK_SHOWN: usize = 24;
const XP: usize = 0x418;
const BOLTS: usize = 0x41C;
const RARITANIUM: usize = 0x420;
/// Armor owned, one u32 for each number from 0, and the one worn (`0x001E2150`).
const ARMOR_OWNED: usize = 0x444;
const ARMOR: usize = 0x458;

/// One record per level number (`0x002D14A0`, `0x000279F8`, `0x002D1538`).
const LEVEL_RECORDS: usize = 0x488;
const LEVEL_STRIDE: usize = 0x408;
const LEVEL_UNLOCKED: usize = 0x400;
const LEVEL_VISITED: usize = 0x401;
const SEGMENTS: usize = 10;
const SEGMENT_STRIDE: usize = 0x30;
const SEGMENT_DONE: usize = 0x2C;

/// Flags, bit `n & 63` of word `n >> 6` (`0x00024A80`).
const FLAGS: usize = 0x5528;
const FLAG_COUNT: u16 = 292;
/// Set when a second gun is given (`0x00466B70`).
const TWO_GUNS: u16 = 10;

/// Cinematics played, a u32 of bits for each level (`0x0027B550`).
const CINEMATICS: usize = 0x86A4;
/// Open and completed missions: a list of up to 10 for each level, the count last
/// (`0x002D0D60`, `0x002D0DF0`).
const MISSIONS: [usize; 2] = [0x1_0148, 0x1_0AF8];
const MISSION_STRIDE: usize = 0x7C;
const MISSION_COUNT: usize = 0x78;
const MISSIONS_MAX: u32 = 10;

/// The level a loaded save opens (`0x0035E508`).
const SAVE_LEVEL: usize = 0x9_06E8;
/// Finished playthroughs (`0x003CED40`); not 0 is challenge mode (`0x002D1860`).
const PLAYTHROUGHS: usize = 0x9_06EC;

/// A weapon's name in the scripts (`WPN_…`) and its `MaxAmmo` at level 1 in the disc's
/// `data/configs/weapon.csv` (0 where it has none), by id.
const GUNS: [(&str, f32); SLOTS] = [
    ("wrench", 0.0),
    ("combuster", 100.0),
    ("grenade", 8.0),
    ("ravager", 30.0),
    ("tornado", 5.0),
    ("buzz_blades", 200.0),
    ("predator", 25.0),
    ("alpha_nova", 4.0),
    ("flamethrower", 30.0),
    ("goop_mines", 8.0),
    ("reaper", 30.0),
    ("rocket_launcher", 12.0),
    ("robo_hive", 4.0),
    ("mag_net", 12.0),
    ("energy_claws", 30.0),
    ("ryno", 300.0),
    ("zurkon", 4.0),
    ("confusion_gas", 2.0),
    ("slinkonator", 3.0),
    ("groovitron", 3.0),
    ("mini_leech", 2.0),
    ("maxi_leech", 1.0),
    ("morph_bomb", 3.0),
    ("visicopter", 3.0),
    ("inflatopod", 10.0),
    ("swingshot", 0.0),
    ("cutting_laser", 0.0),
    ("gelanator", 1.0),
    ("robowings", 0.0),
    ("magcycle", 0.0),
    ("pirateguise", 0.0),
    ("decryptor", 0.0),
];

const SWINGSHOT: usize = 25;
const CUTTING_LASER: usize = 26;
const GELANATOR: usize = 27;
const ROBOWINGS: usize = 28;
const MAGCYCLE: usize = 29;
const PIRATEGUISE: usize = 30;
const DECRYPTOR: usize = 31;

/// A level: its names, the flags that are its own (first and last), the flags the story has set once it is left,
/// and what the designers' `herosetup.lua` for it gives a player who starts there.
struct Level {
    slug: &'static str,
    name: &'static str,
    flags: &'static [(u16, u16)],
    left: &'static [u16],
    guns: &'static [usize],
    xp: u32,
    armor: u32,
}

impl Level {
    fn own_flags(&self) -> impl Iterator<Item = u16> {
        self.flags.iter().flat_map(|&(first, last)| first..=last)
    }
}

const SPACE: Level = Level {
    slug: "",
    name: "",
    flags: &[],
    left: &[],
    guns: &[],
    xp: 0,
    armor: 0,
};

/// By level number (`0x10062F78` in the program).
const LEVELS: [Level; 19] = [
    Level {
        slug: "metropolis",
        name: "Metropolis",
        flags: &[(38, 38), (183, 185)],
        guns: &[1, 2],
        ..SPACE
    },
    Level {
        slug: "cobalia",
        name: "Cobalia",
        flags: &[(39, 71), (186, 187)],
        left: &[41],
        guns: &[1, 2],
        xp: 2001,
        ..SPACE
    },
    Level {
        slug: "stratus-city",
        name: "Stratus City",
        flags: &[(104, 104), (188, 190), (196, 204)],
        left: &[104],
        guns: &[1, 2, 9, GELANATOR],
        xp: 5001,
        ..SPACE
    },
    Level {
        slug: "fastoon",
        name: "Fastoon",
        flags: &[(105, 112), (221, 226), (291, 291)],
        left: &[106, 107],
        guns: &[1, 2, 9, 3, 6, GELANATOR, ROBOWINGS],
        xp: 8001,
        ..SPACE
    },
    Level {
        slug: "space-combat-1",
        name: "Space combat I",
        flags: &[(266, 266), (269, 269)],
        left: &[266],
        ..SPACE
    },
    Level {
        slug: "imperial-fight-festival",
        name: "Imperial Fight Festival",
        flags: &[(72, 103)],
        guns: &[1, 2, 9, 6, 3, 19, 20, SWINGSHOT, GELANATOR],
        xp: 11_000,
        ..SPACE
    },
    Level {
        slug: "apogee-space-station",
        name: "Apogee Space Station",
        flags: &[(127, 139), (191, 193), (288, 290)],
        guns: &[1, 2, 9, 6, 3, 10, 19, 20, 17, 24, SWINGSHOT, GELANATOR],
        xp: 15_001,
        armor: 1,
        ..SPACE
    },
    Level {
        slug: "pirate-base",
        name: "Pirate base",
        flags: &[(113, 126), (194, 195), (272, 273), (277, 277)],
        guns: &[
            1,
            2,
            9,
            4,
            6,
            3,
            10,
            19,
            20,
            17,
            24,
            SWINGSHOT,
            CUTTING_LASER,
            GELANATOR,
        ],
        xp: 21_001,
        armor: 1,
        ..SPACE
    },
    Level {
        slug: "space-combat-2",
        name: "Space combat II",
        flags: &[(267, 267)],
        left: &[267],
        ..SPACE
    },
    Level {
        slug: "rykan-v",
        name: "Rykan V",
        flags: &[(140, 154), (282, 283)],
        guns: &[
            1,
            2,
            9,
            4,
            6,
            3,
            10,
            5,
            19,
            20,
            17,
            24,
            SWINGSHOT,
            CUTTING_LASER,
            GELANATOR,
            ROBOWINGS,
        ],
        xp: 27_001,
        armor: 1,
        ..SPACE
    },
    Level {
        slug: "sargasso",
        name: "Sargasso",
        flags: &[(155, 155), (244, 250)],
        guns: &[
            1,
            2,
            9,
            4,
            6,
            3,
            10,
            5,
            14,
            19,
            20,
            17,
            16,
            24,
            SWINGSHOT,
            CUTTING_LASER,
            GELANATOR,
            ROBOWINGS,
        ],
        xp: 33_001,
        armor: 1,
        ..SPACE
    },
    Level {
        slug: "iris",
        name: "IRIS",
        flags: &[(227, 243), (279, 281)],
        guns: &[
            1,
            2,
            9,
            4,
            6,
            3,
            10,
            5,
            14,
            7,
            19,
            20,
            17,
            16,
            24,
            SWINGSHOT,
            CUTTING_LASER,
            GELANATOR,
            PIRATEGUISE,
        ],
        xp: 41_001,
        armor: 2,
        ..SPACE
    },
    Level {
        slug: "zordoom-prison",
        name: "Zordoom Prison",
        flags: &[(156, 164)],
        guns: &[
            1,
            2,
            9,
            4,
            6,
            3,
            10,
            5,
            14,
            7,
            12,
            11,
            19,
            20,
            17,
            16,
            21,
            24,
            SWINGSHOT,
            CUTTING_LASER,
            GELANATOR,
            DECRYPTOR,
        ],
        xp: 53_001,
        armor: 2,
        ..SPACE
    },
    Level {
        slug: "space-combat-3",
        name: "Space combat III",
        flags: &[(268, 268)],
        left: &[268],
        ..SPACE
    },
    Level {
        slug: "kerchu-city",
        name: "Kerchu City",
        flags: &[(251, 254)],
        guns: &[
            1,
            2,
            9,
            4,
            6,
            3,
            10,
            5,
            14,
            7,
            12,
            11,
            8,
            19,
            20,
            17,
            16,
            21,
            23,
            22,
            24,
            SWINGSHOT,
            CUTTING_LASER,
            GELANATOR,
        ],
        xp: 65_001,
        armor: 2,
        ..SPACE
    },
    Level {
        slug: "slags-fleet",
        name: "Slag's fleet",
        flags: &[(255, 265)],
        guns: &[
            1,
            2,
            9,
            4,
            6,
            3,
            10,
            5,
            14,
            7,
            12,
            11,
            8,
            13,
            19,
            20,
            17,
            16,
            21,
            23,
            22,
            24,
            SWINGSHOT,
            CUTTING_LASER,
            GELANATOR,
            PIRATEGUISE,
            MAGCYCLE,
        ],
        xp: 79_001,
        armor: 3,
        ..SPACE
    },
    Level {
        slug: "cragmite-ruins",
        name: "Cragmite ruins",
        flags: &[(205, 211)],
        guns: &[
            1,
            2,
            9,
            4,
            6,
            3,
            10,
            5,
            14,
            7,
            12,
            11,
            8,
            13,
            19,
            20,
            17,
            16,
            21,
            23,
            22,
            24,
            SWINGSHOT,
            CUTTING_LASER,
            GELANATOR,
            PIRATEGUISE,
        ],
        xp: 97_001,
        armor: 3,
        ..SPACE
    },
    Level {
        slug: "meridian-city",
        name: "Meridian City",
        flags: &[(212, 220)],
        guns: &[
            1,
            2,
            9,
            4,
            6,
            3,
            10,
            5,
            14,
            7,
            12,
            11,
            8,
            13,
            19,
            20,
            17,
            16,
            21,
            23,
            22,
            18,
            24,
            SWINGSHOT,
            CUTTING_LASER,
            GELANATOR,
            MAGCYCLE,
            ROBOWINGS,
            DECRYPTOR,
        ],
        xp: 118_001,
        armor: 3,
        ..SPACE
    },
    Level {
        slug: "fastoon-return",
        name: "Fastoon, the return",
        flags: &[(165, 182)],
        guns: &[
            1,
            2,
            9,
            4,
            6,
            3,
            10,
            5,
            14,
            7,
            12,
            11,
            8,
            13,
            19,
            20,
            17,
            16,
            21,
            23,
            22,
            18,
            24,
            SWINGSHOT,
            CUTTING_LASER,
            GELANATOR,
            DECRYPTOR,
        ],
        xp: 145_001,
        armor: 3,
        ..SPACE
    },
];

/// A start the level's scripts choose from flags when no checkpoint is in memory, which is so
/// after a load, and a gadget the story gives just before it.
struct Area {
    level: usize,
    name: &'static str,
    flags: &'static [u16],
    gun: Option<usize>,
}

const fn area(level: usize, name: &'static str, flags: &'static [u16]) -> Area {
    Area {
        level,
        name,
        flags,
        gun: None,
    }
}

const AREAS: [Area; 9] = [
    // MOVIE_COBALIA_INTRO, LVL_COBALIA_TRADEPORT_INTRO
    area(1, "tradeport", &[186, 50]),
    // LVL_IFF_HAS_ENTERED_ARENA, LVL_IFF_CHALLENGE_1_DONE, LVL_IFF_CHALLENGE_2_DONE
    Area {
        gun: Some(24),
        ..area(5, "inflatopod-training", &[72, 74, 75])
    },
    // MOVIE_APOGEE_CLANK_UPGRADE
    area(6, "clank-upgraded", &[191]),
    // LVL_RYKANV_STARTED_RYKANV, _SKYDIVE_DONE, _MISSION_1_DONE, _MISSION_2_DONE
    area(9, "base-turrets", &[140, 141, 142, 143]),
    // and _BASE_TURRETS_DEAD, _HAVE_ENTERED_TRADEPORT, _IN_TRADEPORT_SEG
    area(9, "tradeport", &[140, 141, 142, 143, 144, 145, 147]),
    // LVL_ZORDOOM_INTRO, LVL_ZORDOOM_DECRYPTOR_FREE_TAL_DONE, LVL_ZORDOOM_BREAKOUT
    area(12, "breakout", &[156, 163, 157]),
    // LVL_CRAGRUINS_SKYDIVE_DONE, _MISSION_1_DONE, _MISSION_2_DONE
    area(16, "battlefield", &[205, 206, 207]),
    // and _MISSION_3_DONE
    area(16, "clank", &[205, 206, 207, 208]),
    // and _CLANK_DONE
    area(16, "ratchet-alone", &[205, 206, 207, 208, 209]),
];

/// The byte and bit of a flag: the words are 64 bits, big-endian.
const fn flag_at(flag: u16) -> (usize, u8) {
    let n = flag as usize;
    (FLAGS + (n >> 6) * 8 + 7 - (n & 63) / 8, 1 << (n & 7))
}

const fn flag(b: &[u8], flag: u16) -> bool {
    let (at, bit) = flag_at(flag);
    b[at] & bit != 0
}

const fn set_flag(b: &mut [u8], flag: u16, on: bool) {
    let (at, bit) = flag_at(flag);
    if on {
        b[at] |= bit;
    } else {
        b[at] &= !bit;
    }
}

const fn record(level: usize) -> usize {
    LEVEL_RECORDS + level * LEVEL_STRIDE
}

/// Checks everything known to hold in this game's saves; the file has no magic or version.
fn check(b: &[u8]) -> Result<(), String> {
    if b.len() != LEN {
        return Err(format!(
            "{} bytes, not the {LEN} of a Tools of Destruction save",
            b.len()
        ));
    }
    if let Some(i) = (0..SLOTS).find(|&i| u32_at(b, i * SLOT_STRIDE) as usize != i) {
        return Err(format!(
            "weapon slot {i} holds id {}: not a Tools of Destruction save",
            u32_at(b, i * SLOT_STRIDE)
        ));
    }
    let level = u32_at(b, SAVE_LEVEL);
    if level as usize >= LEVELS.len() {
        return Err(format!("level {level}: the last is {}", LEVELS.len() - 1));
    }
    for list in MISSIONS {
        for i in 0..LEVELS.len() {
            let count = u32_at(b, list + i * MISSION_STRIDE + MISSION_COUNT);
            if count > MISSIONS_MAX {
                return Err(format!("{count} missions in level {i}'s list at {list:#x}"));
            }
        }
    }
    Ok(())
}

fn dump(b: &[u8]) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "save level {}\nplaythroughs {}\nbolts {}\nexperience {}\nraritanium {}\narmor {}",
        u32_at(b, SAVE_LEVEL),
        u32_at(b, PLAYTHROUGHS),
        u32_at(b, BOLTS),
        u32_at(b, XP),
        u32_at(b, RARITANIUM),
        u32_at(b, ARMOR),
    );
    for (i, gun) in GUNS.iter().enumerate() {
        let e = i * SLOT_STRIDE;
        if b[e + SLOT_OWNED] != 0 {
            let _ = writeln!(
                s,
                "weapon {i} {}: level {}, experience {}, ammo {}, mods {:#x}",
                gun.0,
                u32::from(b[e + SLOT_LEVEL]) + 1,
                f32_at(b, e + SLOT_XP),
                f32_at(b, e + SLOT_AMMO),
                u32_at(b, e + SLOT_MODS),
            );
        }
    }
    let quick: Vec<_> = (0..QUICK_SLOTS)
        .map(|i| u32_at(b, QUICK_SELECT + i * 4).cast_signed().to_string())
        .collect();
    let _ = writeln!(s, "quick select {}", quick.join(" "));
    for (i, level) in LEVELS.iter().enumerate() {
        let count = |list: usize| u32_at(b, list + i * MISSION_STRIDE + MISSION_COUNT);
        let _ = writeln!(
            s,
            "level {i} {}: unlocked {}, visited {}, missions open {}, completed {}",
            level.name,
            b[record(i) + LEVEL_UNLOCKED],
            b[record(i) + LEVEL_VISITED],
            count(MISSIONS[0]),
            count(MISSIONS[1]),
        );
    }
    let flags: Vec<_> = (0..FLAG_COUNT)
        .filter(|&f| flag(b, f))
        .map(|f| f.to_string())
        .collect();
    let _ = writeln!(s, "flags {}", flags.join(" "));
    s
}

/// Gives a weapon as `0x00466B70` does: owned, counted and in a free quick-select place. A
/// weapon already owned only has its ammo topped up.
fn give(b: &mut [u8], id: usize) {
    let e = id * SLOT_STRIDE;
    if b[e + SLOT_OWNED] == 0 {
        b[e + SLOT_OWNED] = 1;
        let given = u32_at(b, WEAPONS_GIVEN);
        put_u32(b, WEAPONS_GIVEN, given.saturating_add(1));
    }
    if f32_at(b, e + SLOT_AMMO) < GUNS[id].1 {
        put_u32(b, e + SLOT_AMMO, GUNS[id].1.to_bits());
    }
    let place = |i: usize| QUICK_SELECT + i * 4;
    if !(0..QUICK_SLOTS).any(|i| u32_at(b, place(i)) as usize == id)
        && let Some(i) = (0..QUICK_SHOWN).find(|&i| u32_at(b, place(i)) == u32::MAX)
        && let Ok(id) = u32::try_from(id)
    {
        put_u32(b, place(i), id);
    }
}

fn make(b: &mut [u8], place: &Place) -> Result<Vec<String>, String> {
    let to = place.level as usize;
    let unknown = || format!("{}: not a place in Tools of Destruction", place.folder());
    let level = LEVELS.get(to).ok_or_else(unknown)?;
    let start = area(to, "", &[]);
    let here = if place.area.is_empty() {
        &start
    } else {
        AREAS
            .iter()
            .find(|a| a.level == to && a.name == place.area)
            .ok_or_else(unknown)?
    };

    put_u32(b, SAVE_LEVEL, place.level);
    let mut set = vec![format!("save level {to}")];

    // This level and those after it as if never played.
    for (i, level) in LEVELS.iter().enumerate().skip(to) {
        for f in level.own_flags() {
            set_flag(b, f, false);
        }
        for segment in 0..SEGMENTS {
            b[record(i) + segment * SEGMENT_STRIDE + SEGMENT_DONE] = 0;
        }
        for list in MISSIONS {
            let e = list + i * MISSION_STRIDE;
            b[e..e + MISSION_STRIDE].fill(0);
        }
        put_u32(b, CINEMATICS + i * 4, 0);
        b[record(i) + LEVEL_UNLOCKED] = u8::from(i == to);
        b[record(i) + LEVEL_VISITED] = u8::from(i == to && !here.name.is_empty());
    }
    set.push(format!("levels {to} to {} not played", LEVELS.len() - 1));
    for (i, level) in LEVELS.iter().enumerate().take(to) {
        for &f in level.left {
            set_flag(b, f, true);
        }
        b[record(i) + LEVEL_UNLOCKED] = 1;
        b[record(i) + LEVEL_VISITED] = 1;
    }
    set.push(format!("levels 0 to {to} unlocked"));
    for &f in here.flags {
        set_flag(b, f, true);
        set.push(format!("flag {f}"));
    }

    // A space level has no gear of its own: the last one before it that does.
    let gear = LEVELS[..=to]
        .iter()
        .rfind(|l| !l.guns.is_empty())
        .unwrap_or(level);
    if u32_at(b, XP) < gear.xp {
        put_u32(b, XP, gear.xp);
        set.push(format!("experience {}", gear.xp));
    }
    if u32_at(b, ARMOR) < gear.armor {
        put_u32(b, ARMOR, gear.armor);
        put_u32(b, ARMOR_OWNED + gear.armor as usize * 4, 1);
        set.push(format!("armor {}", gear.armor));
    }
    for id in gear.guns.iter().copied().chain(here.gun) {
        give(b, id);
        set.push(format!("{} with {} ammo", GUNS[id].0, GUNS[id].1));
    }
    set_flag(b, TWO_GUNS, true);
    Ok(set)
}

/// Tools of Destruction's test saves.
pub struct Tod;

impl TestSaves for Tod {
    fn name(&self) -> &'static str {
        "tod"
    }

    fn check(&self, save: &[u8]) -> Result<(), String> {
        check(save)
    }

    fn dump(&self, save: &[u8]) -> String {
        dump(save)
    }

    fn places(&self) -> Vec<Place> {
        let mut places = Vec::new();
        for (i, l) in (0u32..).zip(&LEVELS) {
            let areas = AREAS.iter().filter(|a| a.level == i as usize);
            for area in std::iter::once("").chain(areas.map(|a| a.name)) {
                places.push(Place {
                    level: i,
                    level_slug: l.slug,
                    level_name: l.name,
                    area,
                });
            }
        }
        places
    }

    fn make(&self, save: &mut [u8], place: &Place) -> Result<Vec<String>, String> {
        make(save, place)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsave::make_all;

    /// A new game's buffer, as far as it is mapped.
    fn fresh() -> Vec<u8> {
        let mut b = vec![0; LEN];
        for i in 0..SLOTS {
            put_u32(&mut b, i * SLOT_STRIDE, u32::try_from(i).unwrap());
        }
        for i in 0..QUICK_SLOTS {
            put_u32(&mut b, QUICK_SELECT + i * 4, u32::MAX);
        }
        b
    }

    fn made(b: &[u8], folder: &str) -> Vec<u8> {
        make_all(&Tod, b, None)
            .unwrap()
            .into_iter()
            .find(|m| m.place.folder() == folder)
            .unwrap()
            .bytes
    }

    #[test]
    fn flags_are_bits_of_big_endian_words() {
        assert_eq!(flag_at(0), (FLAGS + 7, 1));
        assert_eq!(flag_at(TWO_GUNS), (FLAGS + 6, 4));
        assert_eq!(flag_at(63), (FLAGS, 0x80));
        assert_eq!(flag_at(64), (FLAGS + 15, 1));
    }

    #[test]
    fn no_flag_has_two_levels() {
        let mut all: Vec<u16> = LEVELS.iter().flat_map(Level::own_flags).collect();
        all.sort_unstable();
        assert!(all.windows(2).all(|w| w[0] < w[1]));
        assert!(all.iter().all(|f| *f < FLAG_COUNT));
        for (i, l) in LEVELS.iter().enumerate() {
            let own = |f: &u16| l.own_flags().any(|o| o == *f);
            assert!(l.left.iter().all(own), "{}", l.name);
            assert!(
                AREAS
                    .iter()
                    .filter(|a| a.level == i)
                    .all(|a| a.flags.iter().all(own))
            );
        }
    }

    #[test]
    fn only_this_games_saves_pass() {
        let b = fresh();
        assert_eq!(check(&b), Ok(()));
        assert!(check(&b[1..]).is_err());
        assert!(check(&vec![0; LEN]).unwrap_err().contains("weapon slot 1"));
        for (at, v) in [(SAVE_LEVEL, 19), (MISSIONS[1] + MISSION_COUNT, 11)] {
            let mut bad = b.clone();
            put_u32(&mut bad, at, v);
            assert!(check(&bad).is_err(), "{at:#x}");
        }
    }

    /// Every byte the map doesn't name keeps its value, whatever the base holds there.
    #[test]
    fn every_place_opens_its_level_and_changes_only_mapped_fields() {
        let mut base = vec![0xA5; LEN];
        base[..XP].copy_from_slice(&fresh()[..XP]);
        put_u32(&mut base, SAVE_LEVEL, 18);
        for list in MISSIONS {
            for i in 0..LEVELS.len() {
                put_u32(&mut base, list + i * MISSION_STRIDE + MISSION_COUNT, 1);
            }
        }
        let all = make_all(&Tod, &base, None).unwrap();
        assert_eq!(all.len(), LEVELS.len() + AREAS.len());
        for m in &all {
            assert_eq!(u32_at(&m.bytes, SAVE_LEVEL), m.place.level);
            let within = |at: usize, start: usize, len: usize| (start..start + len).contains(&at);
            for at in (0..LEN).filter(|&i| m.bytes[i] != base[i]) {
                let field = at.wrapping_sub(LEVEL_RECORDS) % LEVEL_STRIDE;
                let known = at < QUICK_SELECT + QUICK_SHOWN * 4
                    || within(at, XP, 4)
                    || within(at, ARMOR_OWNED, ARMOR + 4 - ARMOR_OWNED)
                    || (within(at, LEVEL_RECORDS, LEVELS.len() * LEVEL_STRIDE)
                        && (field == LEVEL_UNLOCKED
                            || field == LEVEL_VISITED
                            || (field < SEGMENTS * SEGMENT_STRIDE
                                && field % SEGMENT_STRIDE == SEGMENT_DONE)))
                    || within(at, FLAGS, 40)
                    || within(at, CINEMATICS, LEVELS.len() * 4)
                    || MISSIONS
                        .iter()
                        .any(|&l| within(at, l, LEVELS.len() * MISSION_STRIDE))
                    || within(at, SAVE_LEVEL, 4);
                assert!(known, "{}: {at:#x}", m.place.folder());
            }
        }
    }

    #[test]
    fn a_place_has_its_own_flags_and_no_later_ones() {
        let mut base = fresh();
        for f in 0..FLAG_COUNT {
            set_flag(&mut base, f, true);
        }
        let on = |b: &[u8], l: usize| -> Vec<u16> {
            let own = LEVELS[l].own_flags();
            own.filter(|&f| flag(b, f)).collect()
        };
        let start = made(&base, "warp-16-cragmite-ruins");
        assert_eq!(on(&start, 16), Vec::<u16>::new());
        assert_eq!(on(&start, 17), Vec::<u16>::new());
        assert_eq!(on(&start, 14), [251, 252, 253, 254], "the base's own past");
        assert_eq!(start[record(16) + LEVEL_VISITED], 0);
        let clank = made(&fresh(), "warp-16-cragmite-ruins-clank");
        assert_eq!(on(&clank, 16), [205, 206, 207, 208]);
        assert_eq!(on(&clank, 2), [104], "the story so far");
        assert_eq!(clank[record(16) + LEVEL_UNLOCKED], 1);
        assert_eq!(clank[record(17) + LEVEL_UNLOCKED], 0);
    }

    #[test]
    fn gear_is_only_added() {
        let mut base = fresh();
        let e = 2 * SLOT_STRIDE;
        base[e + SLOT_OWNED] = 1;
        base[e + SLOT_LEVEL] = 4;
        put_u32(&mut base, e + SLOT_AMMO, 20f32.to_bits());
        put_u32(&mut base, WEAPONS_GIVEN, 1);
        put_u32(&mut base, QUICK_SELECT, 2);
        put_u32(&mut base, XP, 1_000_000);
        let b = made(&base, "warp-01-cobalia");
        assert_eq!(b[e + SLOT_LEVEL], 4);
        assert!((f32_at(&b, e + SLOT_AMMO) - 20.0).abs() < 0.01);
        assert_eq!(u32_at(&b, WEAPONS_GIVEN), 2);
        assert_eq!(u32_at(&b, QUICK_SELECT + 4), 1);
        assert_eq!(u32_at(&b, XP), 1_000_000);
        // Space combat has no set of its own.
        let b = made(&fresh(), "warp-08-space-combat-2");
        assert_eq!(u32_at(&b, XP), 21_001);
        assert_eq!(b[CUTTING_LASER * SLOT_STRIDE + SLOT_OWNED], 1);
        assert_eq!(u32_at(&b, ARMOR), 1);
    }

    #[test]
    fn dump_names_what_was_set() {
        let s = dump(&made(
            &fresh(),
            "warp-05-imperial-fight-festival-inflatopod-training",
        ));
        for want in [
            "save level 5",
            "weapon 24 inflatopod: level 1, experience 0, ammo 10",
            "level 5 Imperial Fight Festival: unlocked 1, visited 1",
            "flags 10 41 72 74 75 104 106 107 266",
        ] {
            assert!(s.contains(want), "{want}\n{s}");
        }
    }
}
