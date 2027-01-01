//! Into the Nexus's `GAME.SAV` and its test saves (docs/save-format-nexus.md).
//!
//! The offsets come from the program of the American disc (BCUS99245) and one real save with no
//! progress in it; the checkpoints, loadouts and story keys from the files on that disc. Continue
//! opened each of the 23 made saves at the level it names.

use crate::acit::{f32_at, put_u32, u32_at};
use crate::testsave::{Place, TestSaves};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The file is the game's buffer as it is (`0x00321618`).
pub const LEN: usize = 0x3_F3B0;
/// `IGSD`, then the version twice. A load checks these and nothing else (`0x003212FC`).
const MAGIC: u32 = 0x4947_5344;
const VERSION: u32 = 0x2009_0225;

/// Items by id: weapons, gadgets and enemies' weapons (`0x0020D0D0`).
const ITEMS: usize = 0x10;
const ITEM_COUNT: usize = 40;
const ITEM_STRIDE: usize = 0x68;
/// The ammo when the item was given (`0x004A14B0`).
const ITEM_FIRST_AMMO: usize = 0x4;
const ITEM_ID: usize = 0x8;
/// `0x00495EE8`
const ITEM_XP: usize = 0xC;
/// `0x00495C08`
const ITEM_AMMO: usize = 0x10;
/// Bit 0 owned, bit 1 set with it (`0x00495890`, `0x004958B8`).
const ITEM_FLAGS: usize = 0x61;
const OWNED: u8 = 1;
const GIVEN: u8 = 2;
/// From 0 (`0x00495EE8`).
const ITEM_LEVEL: usize = 0x62;
/// How many guns have been given (`0x004A14B0`).
const GUNS_GIVEN: usize = 0x1050;

const XP: usize = 0x1058;
const BOLTS: usize = 0x105C;
const RARITANIUM: usize = 0x1060;
/// Bolts collected in all (`0x001E46F0`).
const BOLTS_EVER: usize = 0x1064;
/// Sixteen item ids, `-1` for empty; the game fills only these places (`0x0031F988`).
const QUICK_SELECT: usize = 0x1084;
const QUICK_PLACES: [usize; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 14];
/// Read and written only by the save code.
const SAVE_LEVEL: usize = 0x16B8;
/// Counts by object id (`0x001D9B80`).
const OBJECTS: usize = 0x16FC;
const OBJECT_COUNT: usize = 12;
/// One byte per level from 1; bit 0 is "completed" (`0x003206DC`).
const COMPLETED: usize = 0x17F0;
/// Four bits per level from 1; the lowest is "completed" (`0x003206DC`).
const COMPLETED_MASK: usize = 0x1800;
const ARMOR: usize = 0x1822;

const LEVEL: usize = 0x3_7A86;
const LAST_LEVEL_PLAYED: usize = 0x3_7A87;
/// The hashes of the level and checkpoint that Continue opens (`0x00531424`, `0x0052FAA4`).
const RESUME_LEVEL: usize = 0x3_7A88;
const RESUME_CHECKPOINT: usize = 0x3_7A8C;
/// In Meridian City this one wins unless it is 0 (`0x00224648`).
const RESUME_MERIDIAN: usize = 0x3_7A90;

/// The scripts' `SAVE` table and the bytes used of it.
const STORY: usize = 0x3_7A94;
const STORY_MAX: usize = 0x3C00;
const STORY_LEN: usize = 0x3_B694;
/// Bit `n` is set when level `n` is completed (`0x0031F740`).
const STORY_COMPLETED: usize = 0x3_B698;

/// Prison ship to Meridian City are 1 to 6; 7 is the multiplayer lobby.
const LAST_LEVEL: u8 = 7;

/// A value of the `SAVE` table.
#[derive(Clone, Debug, PartialEq)]
enum Value {
    Bool(bool),
    Number(f32),
    Text(Vec<u8>),
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bool(b) => write!(f, "{b}"),
            Self::Number(n) => write!(f, "{n}"),
            Self::Text(t) => write!(f, "{:?}", String::from_utf8_lossy(t)),
        }
    }
}

type Story = BTreeMap<Vec<u8>, Value>;

/// Reads the `SAVE` table: a zero-ended key, a type (Lua's: 1, 3 or 4) and the value.
fn read_story(b: &[u8]) -> Result<Story, String> {
    let len = u32_at(b, STORY_LEN) as usize;
    if len > STORY_MAX {
        return Err(format!(
            "story table of {len:#x} bytes, over {STORY_MAX:#x}"
        ));
    }
    let mut rest = &b[STORY..STORY + len];
    let mut story = Story::new();
    while !rest.is_empty() {
        let at = len - rest.len();
        let cut = || format!("story table cut short at {at:#x}");
        let end = rest.iter().position(|&c| c == 0).ok_or_else(cut)?;
        let key = rest[..end].to_vec();
        let kind = *rest.get(end + 1).ok_or_else(cut)?;
        rest = &rest[end + 2..];
        let word = |r: &[u8]| {
            r.first_chunk::<4>()
                .map(|w| u32::from_be_bytes(*w))
                .ok_or_else(cut)
        };
        let (value, used) = match kind {
            1 => (Value::Bool(*rest.first().ok_or_else(cut)? == 1), 1),
            3 => (Value::Number(f32::from_bits(word(rest)?)), 4),
            4 => {
                let n = word(rest)? as usize;
                let text = rest[4..].get(..n).ok_or_else(cut)?;
                (Value::Text(text.to_vec()), 4 + n)
            }
            k => return Err(format!("story table: type {k} at {at:#x}")),
        };
        rest = &rest[used..];
        story.insert(key, value);
    }
    Ok(story)
}

/// Writes the whole `SAVE` table; the rest of its space is cleared.
fn write_story(b: &mut [u8], story: &Story) -> Result<(), String> {
    let mut out = Vec::new();
    for (key, value) in story {
        out.extend_from_slice(key);
        out.push(0);
        match value {
            Value::Bool(v) => out.extend_from_slice(&[1, u8::from(*v)]),
            Value::Number(v) => {
                out.push(3);
                out.extend_from_slice(&v.to_be_bytes());
            }
            Value::Text(v) => {
                out.push(4);
                let n = u32::try_from(v.len()).map_err(|e| e.to_string())?;
                out.extend_from_slice(&n.to_be_bytes());
                out.extend_from_slice(v);
            }
        }
    }
    if out.len() > STORY_MAX {
        return Err("the story table is full".to_owned());
    }
    let used = u32::try_from(out.len()).map_err(|e| e.to_string())?;
    out.resize(STORY_MAX, 0);
    b[STORY..STORY + STORY_MAX].copy_from_slice(&out);
    put_u32(b, STORY_LEN, used);
    Ok(())
}

/// The game's hash of a level's or checkpoint's name (`0x0069C3D8`). Checkpoint names are put in
/// lower case first (`0x0069C29C`); every name here already is.
fn name_hash(name: &str) -> u32 {
    name.bytes()
        .fold(0x1505, |h: u32, c| h.wrapping_mul(33) ^ u32::from(c))
}

/// A level: its name in the program, its slug and name for people, and the `SAVE` key that holds
/// its scripts' flags.
struct Level {
    file: &'static str,
    slug: &'static str,
    name: &'static str,
    flags: &'static str,
}

/// Levels from 1.
const LEVELS: [Level; 6] = [
    Level {
        file: "prison_transport",
        slug: "prison-transport",
        name: "Nebulox prison ship",
        flags: "leveldata_prisontrans",
    },
    Level {
        file: "vendra_homeworld",
        slug: "vendra-homeworld",
        name: "Yerek, Vendra's homeworld",
        flags: "leveldata_vendrahome",
    },
    Level {
        file: "battle_arena",
        slug: "battle-arena",
        name: "Kragg, the arena",
        flags: "leveldata_battlearena",
    },
    Level {
        file: "haunted_city",
        slug: "haunted-city",
        name: "Silox, the haunted city",
        flags: "leveldata_hauntedcity",
    },
    Level {
        file: "swamp_wasteland",
        slug: "swamp-wasteland",
        name: "Thram, the swamp",
        flags: "leveldata_swampwaste",
    },
    Level {
        file: "meridian_city",
        slug: "meridian-city",
        name: "Meridian City",
        flags: "leveldata_mercity",
    },
];

/// A gun: its item id, name, and from the disc's `data/configs/weapon.csv` its `MaxAmmo` and
/// the experience of levels 1 to 3.
struct Gun {
    id: usize,
    name: &'static str,
    ammo: f32,
    xp: [f32; 3],
}

const fn gun(id: usize, name: &'static str, ammo: f32, second: f32, third: f32) -> Gun {
    Gun {
        id,
        name,
        ammo,
        xp: [0.0, second, third],
    }
}

const COMBUSTER: Gun = gun(3, "Combuster", 40.0, 40.0, 100.0);
const ROCKETS: Gun = gun(4, "rocket launcher", 8.0, 175.0, 350.0);
const DECOY: Gun = gun(5, "decoy", 4.0, 90.0, 180.0);
const ZURKON: Gun = gun(6, "Zurkon", 2.0, 90.0, 180.0);
const GRAV_BOMB: Gun = gun(7, "gravity bomb", 4.0, 120.0, 240.0);
const ICE: Gun = gun(8, "ice thrower", 25.0, 120.0, 240.0);
const BLADES: Gun = gun(9, "Nether Blades", 35.0, 150.0, 300.0);
const STRIKER: Gun = gun(10, "Plasma Striker", 6.0, 120.0, 240.0);
const REPULSOR: Gun = gun(11, "Repulsor", 12.0, 90.0, 180.0);
const HAMMER: Gun = gun(12, "shadow hammer", 24.0, 200.0, 400.0);
const FUSION: Gun = gun(13, "Fusion Grenade", 6.0, 70.0, 150.0);

/// Item ids of the gadgets. Only the tether has ammo (`MaxAmmo` in `weapon.csv`).
const SWINGSHOT: usize = 2;
const TETHER: usize = 15;
const TETHER_AMMO: f32 = 6.0;
/// Object ids.
const HOVERBOOTS: usize = 7;
const JETPACK: usize = 9;
const RIFTCRACKER: usize = 10;

/// What the player has by then: the designers' own loadout for that checkpoint in the level's
/// `herosetup.lua`. Gun levels count from 0.
struct Stage {
    xp: f32,
    bolts: u32,
    guns: &'static [(&'static Gun, u8)],
    gadgets: &'static [usize],
    objects: &'static [usize],
    /// Levels completed.
    done: &'static [u8],
}

const START: Stage = Stage {
    xp: 0.0,
    bolts: 0,
    guns: &[(&COMBUSTER, 0)],
    gadgets: &[],
    objects: &[],
    done: &[],
};
const ESCAPE: Stage = Stage {
    guns: &[(&COMBUSTER, 0), (&FUSION, 0)],
    ..START
};
const HULL: Stage = Stage {
    xp: 90.0,
    guns: &[(&COMBUSTER, 1), (&FUSION, 0)],
    ..START
};
const YEREK: Stage = Stage {
    gadgets: &[SWINGSHOT],
    done: &[1],
    ..HULL
};
/// Past the training, which hands over the gravity tether.
const YEREK_TRAINED: Stage = Stage {
    guns: &[(&COMBUSTER, 1), (&FUSION, 0), (&REPULSOR, 0)],
    gadgets: &[SWINGSHOT, TETHER],
    ..YEREK
};
const YEREK_LATE: Stage = Stage {
    xp: 220.0,
    guns: &[(&COMBUSTER, 1), (&FUSION, 1), (&REPULSOR, 0), (&DECOY, 0)],
    ..YEREK_TRAINED
};
const ARENA: Stage = Stage {
    xp: 360.0,
    guns: &[
        (&COMBUSTER, 2),
        (&FUSION, 2),
        (&REPULSOR, 1),
        (&DECOY, 0),
        (&BLADES, 0),
        (&ICE, 0),
    ],
    done: &[1, 2],
    ..YEREK_LATE
};
/// The jetpack is left out: the scripts send a player without one to the arena for it.
const SILOX: Stage = Stage {
    bolts: 126_000,
    guns: &[
        (&COMBUSTER, 2),
        (&FUSION, 1),
        (&REPULSOR, 1),
        (&DECOY, 1),
        (&BLADES, 0),
        (&ICE, 0),
    ],
    objects: &[RIFTCRACKER],
    ..ARENA
};
const SILOX_FLYING: Stage = Stage {
    xp: 610.0,
    guns: &[
        (&COMBUSTER, 2),
        (&FUSION, 1),
        (&REPULSOR, 1),
        (&DECOY, 0),
        (&BLADES, 0),
        (&ICE, 0),
        (&ROCKETS, 0),
    ],
    objects: &[JETPACK, RIFTCRACKER],
    done: &[1, 2, 3],
    ..SILOX
};
const SILOX_LATE: Stage = Stage {
    xp: 1110.0,
    guns: &[
        (&COMBUSTER, 2),
        (&FUSION, 1),
        (&REPULSOR, 1),
        (&DECOY, 0),
        (&BLADES, 1),
        (&ICE, 0),
        (&ROCKETS, 0),
        (&ZURKON, 0),
        (&HAMMER, 0),
    ],
    ..SILOX_FLYING
};
const THRAM: Stage = Stage {
    xp: 1500.0,
    guns: &[
        (&COMBUSTER, 2),
        (&FUSION, 1),
        (&REPULSOR, 2),
        (&DECOY, 0),
        (&BLADES, 1),
        (&ICE, 0),
        (&ROCKETS, 1),
        (&ZURKON, 0),
        (&HAMMER, 1),
    ],
    done: &[1, 2, 3, 4],
    ..SILOX_LATE
};
const MERIDIAN: Stage = Stage {
    xp: 1710.0,
    guns: &[
        (&COMBUSTER, 2),
        (&FUSION, 2),
        (&REPULSOR, 2),
        (&DECOY, 1),
        (&BLADES, 2),
        (&ICE, 1),
        (&ROCKETS, 1),
        (&ZURKON, 1),
        (&HAMMER, 0),
        (&GRAV_BOMB, 1),
        (&STRIKER, 1),
    ],
    objects: &[HOVERBOOTS, JETPACK, RIFTCRACKER],
    done: &[1, 2, 3, 4, 5],
    ..THRAM
};

/// Flags the scripts of a level set to true, in the order they do.
const YEREK_1: &[&str] = &[
    "raritanium_trained",
    "tether_slow_trained",
    "s1_trainingAreaComplete",
    "finished_seg_1",
    "explore_outpost_objective_given",
];
const YEREK_2: &[&str] = &[
    "block_seg2_cave",
    "trained_multiple_tethers",
    "puzComplete_vh1",
    "puzComplete_vh2",
    "s2_first_swingshot_activated",
    "s4_swingshots_raised",
    "finished_seg_2",
];
const YEREK_3: &[&str] = &["trained_grav_slow", "finished_seg_3"];
const YEREK_4: &[&str] = &[
    "voltanoid_intro_played",
    "voltanoid_defeated",
    "Vendra_Diary_1",
];
const YEREK_5: &[&str] = &["puzComplete_vh3"];
const SILOX_0: &[&str] = &["visited_haunted_city"];
const SILOX_1: &[&str] = &["seg_1_complete", "trainedJetpack", "has_jetpack"];
const SILOX_2: &[&str] = &["first_sewer_pump_activated", "seg_2_complete"];
const SILOX_3: &[&str] = &["boss_segment_unlocked"];
const SILOX_4: &[&str] = &["boss_beaten", "movie_played_hau_train"];
const MUSEUM: &[&str] = &["museum_complete_flag"];
const GENERALS: &[&str] = &[
    "general_intro_flag",
    "nether_general_1_dead",
    "nether_general_2_dead",
    "nether_general_3_dead",
    "nether_general_4_dead",
    "city_phase_mr_eye",
    "cp_3_1_flag",
];
const MR_EYE: &[&str] = &["cp_5_0_flag"];

/// A place: a checkpoint of a level, what the player has there, and the level's flags by then.
struct Spot {
    level: u8,
    area: &'static str,
    checkpoint: &'static str,
    stage: &'static Stage,
    flags: &'static [&'static [&'static str]],
}

const fn spot(
    level: u8,
    area: &'static str,
    checkpoint: &'static str,
    stage: &'static Stage,
    flags: &'static [&'static [&'static str]],
) -> Spot {
    Spot {
        level,
        area,
        checkpoint,
        stage,
        flags,
    }
}

/// Every checkpoint is in the table of levels and checkpoints that Continue looks in
/// (`/packed/game/game.toc`).
const SPOTS: [Spot; 23] = [
    spot(1, "", "cp_default", &START, &[]),
    spot(1, "generator-room", "01_04", &START, &[]),
    spot(1, "airlock", "02_02", &ESCAPE, &[]),
    spot(1, "hull", "03_01", &HULL, &[]),
    spot(2, "", "cp_default", &YEREK, &[]),
    spot(2, "crossroads", "cp_2_1", &YEREK_TRAINED, &[YEREK_1]),
    spot(2, "village", "cp_3_1", &YEREK_TRAINED, &[YEREK_1, YEREK_2]),
    spot(
        2,
        "orphanage",
        "cp_4_2",
        &YEREK_TRAINED,
        &[YEREK_1, YEREK_2, YEREK_3],
    ),
    spot(
        2,
        "caves",
        "cp_5_1",
        &YEREK_LATE,
        &[YEREK_1, YEREK_2, YEREK_3, YEREK_4],
    ),
    spot(
        2,
        "last-part",
        "cp_6_1",
        &YEREK_LATE,
        &[YEREK_1, YEREK_2, YEREK_3, YEREK_4, YEREK_5],
    ),
    spot(3, "", "cp_default", &ARENA, &[]),
    spot(4, "", "cp_default", &SILOX, &[]),
    spot(4, "waterway", "cp_01_04", &SILOX, &[SILOX_0]),
    spot(4, "jetpack", "cp_02_01", &SILOX_FLYING, &[SILOX_0, SILOX_1]),
    spot(
        4,
        "sky-train",
        "cp_03_01",
        &SILOX_FLYING,
        &[SILOX_0, SILOX_1, SILOX_2],
    ),
    spot(
        4,
        "neftin",
        "cp_04_01",
        &SILOX_FLYING,
        &[SILOX_0, SILOX_1, SILOX_2, SILOX_3],
    ),
    spot(
        4,
        "escape",
        "cp_05_01",
        &SILOX_LATE,
        &[SILOX_0, SILOX_1, SILOX_2, SILOX_3, SILOX_4],
    ),
    spot(5, "", "cp_default", &THRAM, &[]),
    spot(6, "", "cp_default", &MERIDIAN, &[]),
    spot(6, "galactorum", "cp_1_4", &MERIDIAN, &[]),
    spot(6, "city", "cp_2_1", &MERIDIAN, &[MUSEUM]),
    spot(6, "winged-demons", "cp_3_1", &MERIDIAN, &[MUSEUM, GENERALS]),
    spot(
        6,
        "mr-eye",
        "cp_5_0",
        &MERIDIAN,
        &[MUSEUM, GENERALS, MR_EYE],
    ),
];

/// The level numbered `level`, from 1.
fn level_of(level: u8) -> &'static Level {
    &LEVELS[usize::from(level) - 1]
}

const fn item(id: usize) -> usize {
    ITEMS + id * ITEM_STRIDE
}

fn check(b: &[u8]) -> Result<(), String> {
    if b.len() != LEN {
        return Err(format!(
            "{} bytes, not the {LEN} of an Into the Nexus save",
            b.len()
        ));
    }
    let head = [u32_at(b, 0), u32_at(b, 4), u32_at(b, 8)];
    if head != [MAGIC, VERSION, VERSION] {
        return Err(format!("header {head:08x?}: not an Into the Nexus save"));
    }
    if let Some(i) = (0..ITEM_COUNT).find(|&i| u32_at(b, item(i) + ITEM_ID) as usize != i) {
        return Err(format!(
            "item {i} holds id {}",
            u32_at(b, item(i) + ITEM_ID)
        ));
    }
    if b[LEVEL] > LAST_LEVEL {
        return Err(format!("level {}: there are {LAST_LEVEL}", b[LEVEL]));
    }
    read_story(b).map(|_| ())
}

fn dump(b: &[u8]) -> String {
    let mut s = String::new();
    let hash = u32_at(b, RESUME_LEVEL);
    let level = LEVELS.iter().find(|l| name_hash(l.file) == hash);
    let point = |at: usize| {
        let hash = u32_at(b, at);
        SPOTS
            .iter()
            .find(|s| name_hash(s.checkpoint) == hash)
            .map_or_else(|| format!("{hash:08x}"), |s| s.checkpoint.to_owned())
    };
    let _ = writeln!(
        s,
        "continue in {} at {}, or in Meridian City at {}",
        level.map_or_else(|| format!("{hash:08x}"), |l| l.file.to_owned()),
        point(RESUME_CHECKPOINT),
        point(RESUME_MERIDIAN),
    );
    let _ = writeln!(
        s,
        "level {} after {}, save level {}\nbolts {} of {} ever\nexperience {}\nraritanium {}\narmor {}",
        b[LEVEL],
        b[LAST_LEVEL_PLAYED],
        u32_at(b, SAVE_LEVEL),
        u32_at(b, BOLTS),
        u32_at(b, BOLTS_EVER),
        f32_at(b, XP),
        u32_at(b, RARITANIUM),
        b[ARMOR],
    );
    for i in (0..ITEM_COUNT).filter(|&i| b[item(i) + ITEM_FLAGS] & OWNED != 0) {
        let _ = writeln!(
            s,
            "item {i}: level {}, experience {}, ammo {}",
            b[item(i) + ITEM_LEVEL] + 1,
            f32_at(b, item(i) + ITEM_XP),
            f32_at(b, item(i) + ITEM_AMMO),
        );
    }
    let quick: Vec<_> = (0..16)
        .map(|i| u32_at(b, QUICK_SELECT + i * 4).cast_signed().to_string())
        .collect();
    let _ = writeln!(s, "quick select {}", quick.join(" "));
    for i in 0..OBJECT_COUNT {
        let n = u32_at(b, OBJECTS + i * 4);
        if n != 0 {
            let _ = writeln!(s, "object {i}: {n}");
        }
    }
    for (i, level) in LEVELS.iter().enumerate() {
        if b[COMPLETED + i] & 1 != 0 {
            let _ = writeln!(s, "completed {}", level.file);
        }
    }
    match read_story(b) {
        Ok(story) => {
            for (key, value) in story {
                let _ = writeln!(s, "SAVE.{} = {value}", String::from_utf8_lossy(&key));
            }
        }
        Err(e) => {
            let _ = writeln!(s, "{e}");
        }
    }
    s
}

/// Raises the float at `at` to at least `least`.
fn raise(b: &mut [u8], at: usize, least: f32) {
    if f32_at(b, at) < least {
        put_u32(b, at, least.to_bits());
    }
}

/// Gives a gun as `0x0020CD2C` does: owned, counted, loaded and in a free quick-select place. A
/// gun that is there already is only raised.
fn give(b: &mut [u8], gun: &Gun, level: u8) {
    let e = item(gun.id);
    if b[e + ITEM_FLAGS] & OWNED == 0 {
        b[e + ITEM_FLAGS] |= OWNED | GIVEN;
        put_u32(b, e + ITEM_FIRST_AMMO, gun.ammo.to_bits());
        let given = u32_at(b, GUNS_GIVEN);
        put_u32(b, GUNS_GIVEN, given.saturating_add(1));
    }
    b[e + ITEM_LEVEL] = b[e + ITEM_LEVEL].max(level);
    raise(b, e + ITEM_XP, gun.xp[usize::from(level)]);
    raise(b, e + ITEM_AMMO, gun.ammo);
    let place = |i: usize| QUICK_SELECT + i * 4;
    if !(0..16).any(|i| u32_at(b, place(i)) as usize == gun.id)
        && let Some(i) = QUICK_PLACES
            .into_iter()
            .find(|&i| u32_at(b, place(i)) == u32::MAX)
        && let Ok(id) = u32::try_from(gun.id)
    {
        put_u32(b, place(i), id);
    }
}

fn make(b: &mut [u8], spot: &Spot) -> Result<Vec<String>, String> {
    let level = level_of(spot.level);
    let mut set = vec![format!("continue in {} at {}", level.file, spot.checkpoint)];
    put_u32(b, RESUME_LEVEL, name_hash(level.file));
    put_u32(b, RESUME_CHECKPOINT, name_hash(spot.checkpoint));
    put_u32(b, RESUME_MERIDIAN, 0);
    b[LEVEL] = spot.level;
    b[LAST_LEVEL_PLAYED] = spot.level;
    put_u32(b, SAVE_LEVEL, u32::from(spot.level));

    // The scripts' whole story: a key left from the base could contradict the place. The game
    // keeps a level's flags as one text of name, value and type (`global_savedata.lua`).
    let flags: Vec<_> = spot.flags.iter().copied().flatten().collect();
    let mut story = Story::new();
    if !flags.is_empty() {
        let text: Vec<_> = flags.iter().map(|f| format!("{f},true,boolean")).collect();
        let text = Value::Text(text.join(",").into_bytes());
        story.insert(level.flags.as_bytes().to_vec(), text);
    }
    write_story(b, &story)?;
    set.push(format!("story table replaced, {} flags", flags.len()));

    let stage = spot.stage;
    for &done in stage.done {
        let i = usize::from(done) - 1;
        b[COMPLETED + i] |= 1;
        let mask = u32_at(b, COMPLETED_MASK) | 1 << (i * 4);
        put_u32(b, COMPLETED_MASK, mask);
        let mask = u32_at(b, STORY_COMPLETED) | 1 << done;
        put_u32(b, STORY_COMPLETED, mask);
        set.push(format!("completed {}", level_of(done).file));
    }
    raise(b, XP, stage.xp);
    set.push(format!("experience {}", f32_at(b, XP)));
    for at in [BOLTS, BOLTS_EVER] {
        let bolts = u32_at(b, at).max(stage.bolts);
        put_u32(b, at, bolts);
    }
    set.push(format!("bolts {}", u32_at(b, BOLTS)));
    for &(gun, level) in stage.guns {
        give(b, gun, level);
        set.push(format!("{} level {}", gun.name, level + 1));
    }
    for &id in stage.gadgets {
        let e = item(id);
        b[e + ITEM_FLAGS] |= OWNED | GIVEN;
        if id == TETHER {
            raise(b, e + ITEM_FIRST_AMMO, TETHER_AMMO);
            raise(b, e + ITEM_AMMO, TETHER_AMMO);
        }
        set.push(format!("gadget {id}"));
    }
    for &id in stage.objects {
        let at = OBJECTS + id * 4;
        let count = u32_at(b, at).max(1);
        put_u32(b, at, count);
        set.push(format!("object {id}"));
    }
    Ok(set)
}

/// Into the Nexus's test saves.
pub struct Nexus;

impl TestSaves for Nexus {
    fn name(&self) -> &'static str {
        "nexus"
    }

    fn check(&self, save: &[u8]) -> Result<(), String> {
        check(save)
    }

    fn dump(&self, save: &[u8]) -> String {
        dump(save)
    }

    fn places(&self) -> Vec<Place> {
        SPOTS
            .iter()
            .map(|s| Place {
                level: u32::from(s.level),
                level_slug: level_of(s.level).slug,
                level_name: level_of(s.level).name,
                area: s.area,
            })
            .collect()
    }

    fn make(&self, save: &mut [u8], place: &Place) -> Result<Vec<String>, String> {
        let spot = SPOTS
            .iter()
            .find(|s| u32::from(s.level) == place.level && s.area == place.area)
            .ok_or_else(|| format!("{}: not a place in Into the Nexus", place.folder()))?;
        make(save, spot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsave::make_all;

    /// A new game's buffer as `0x0031FB74` sets it up, as far as it is mapped.
    fn fresh() -> Vec<u8> {
        let mut b = vec![0; LEN];
        for (at, v) in [(0, MAGIC), (4, VERSION), (8, VERSION)] {
            put_u32(&mut b, at, v);
        }
        for i in 0..ITEM_COUNT {
            put_u32(&mut b, item(i) + ITEM_ID, u32::try_from(i).unwrap());
        }
        for i in 0..16 {
            put_u32(&mut b, QUICK_SELECT + i * 4, u32::MAX);
        }
        b
    }

    fn made(b: &[u8], folder: &str) -> Vec<u8> {
        make_all(&Nexus, b, None)
            .unwrap()
            .into_iter()
            .find(|m| m.place.folder() == folder)
            .unwrap()
            .bytes
    }

    #[test]
    fn the_story_table_has_the_games_bytes() {
        let mut b = fresh();
        let story = Story::from([
            (b"a".to_vec(), Value::Bool(true)),
            (b"b".to_vec(), Value::Number(5.0)),
            (b"c".to_vec(), Value::Text(b"xy".to_vec())),
        ]);
        b[STORY + 100] = 9;
        write_story(&mut b, &story).unwrap();
        let bytes = b"a\0\x01\x01b\0\x03\x40\xA0\0\0c\0\x04\0\0\0\x02xy";
        assert_eq!(&b[STORY..STORY + bytes.len()], bytes);
        assert_eq!(b[STORY + 100], 0, "old bytes are cleared");
        assert_eq!(read_story(&b), Ok(story));
        // Cut anywhere but between two entries, it is refused and never read past its end.
        for len in 1..u32::try_from(bytes.len()).unwrap() {
            put_u32(&mut b, STORY_LEN, len);
            assert_eq!(read_story(&b).is_ok(), len == 4 || len == 11, "{len}");
        }
        let full = Story::from([(b"k".to_vec(), Value::Text(vec![1; STORY_MAX]))]);
        assert!(write_story(&mut b, &full).is_err());
    }

    #[test]
    fn only_this_games_saves_pass() {
        let b = fresh();
        assert_eq!(check(&b), Ok(()));
        assert!(check(&b[1..]).is_err());
        for at in [0, 4, 8, item(39) + ITEM_ID, STORY_LEN] {
            let mut bad = b.clone();
            put_u32(&mut bad, at, 0x3C01);
            assert!(check(&bad).is_err(), "{at:#x}");
        }
        let mut bad = b;
        bad[LEVEL] = 8;
        assert!(check(&bad).is_err());
    }

    #[test]
    fn names_hash_as_the_game_does() {
        assert_eq!(name_hash(""), 0x1505);
        assert_eq!(name_hash("a"), (0x1505 * 33) ^ 0x61);
        assert!(
            SPOTS
                .iter()
                .all(|s| s.checkpoint == s.checkpoint.to_lowercase())
        );
    }

    #[test]
    fn every_place_continues_there_and_changes_only_mapped_fields() {
        let mut base = fresh();
        put_u32(&mut base, RESUME_MERIDIAN, 7);
        let all = make_all(&Nexus, &base, None).unwrap();
        assert_eq!(all.len(), SPOTS.len());
        for (m, spot) in all.iter().zip(&SPOTS) {
            let b = &m.bytes;
            assert_eq!(
                u32_at(b, RESUME_LEVEL),
                name_hash(level_of(spot.level).file)
            );
            assert_eq!(u32_at(b, RESUME_CHECKPOINT), name_hash(spot.checkpoint));
            assert_eq!(u32_at(b, RESUME_MERIDIAN), 0, "or it would win");
            for (at, _) in base.iter().enumerate().filter(|&(i, v)| b[i] != *v) {
                let in_item = at.wrapping_sub(ITEMS) % ITEM_STRIDE;
                let known = (at < item(ITEM_COUNT)
                    && ((ITEM_FIRST_AMMO..ITEM_ID).contains(&in_item)
                        || (ITEM_XP..ITEM_AMMO + 4).contains(&in_item)
                        || [ITEM_FLAGS, ITEM_LEVEL].contains(&in_item)))
                    || (GUNS_GIVEN..GUNS_GIVEN + 4).contains(&at)
                    || (XP..RARITANIUM).contains(&at)
                    || (BOLTS_EVER..BOLTS_EVER + 4).contains(&at)
                    || (QUICK_SELECT..QUICK_SELECT + 64).contains(&at)
                    || (SAVE_LEVEL..SAVE_LEVEL + 4).contains(&at)
                    || (OBJECTS..OBJECTS + OBJECT_COUNT * 4).contains(&at)
                    || (COMPLETED..COMPLETED + LEVELS.len()).contains(&at)
                    || (COMPLETED_MASK..COMPLETED_MASK + 4).contains(&at)
                    || (LEVEL..STORY_COMPLETED + 4).contains(&at);
                assert!(known, "{}: {at:#x}", m.place.folder());
            }
        }
    }

    #[test]
    fn a_later_place_has_its_flags_guns_and_levels() {
        let mut base = fresh();
        let old = Story::from([(b"leveldata_mercity".to_vec(), Value::Bool(true))]);
        write_story(&mut base, &old).unwrap();
        let b = made(&base, "warp-04-haunted-city-jetpack");
        let text = b"visited_haunted_city,true,boolean,seg_1_complete,true,boolean,\
                     trainedJetpack,true,boolean,has_jetpack,true,boolean";
        let want = Story::from([(
            b"leveldata_hauntedcity".to_vec(),
            Value::Text(text.to_vec()),
        )]);
        assert_eq!(read_story(&b), Ok(want));
        assert_eq!(b[COMPLETED..COMPLETED + 6], [1, 1, 1, 0, 0, 0]);
        assert_eq!(u32_at(&b, COMPLETED_MASK), 0x111);
        assert_eq!(u32_at(&b, STORY_COMPLETED), 0b1110);
        assert_eq!(u32_at(&b, OBJECTS + JETPACK * 4), 1);
        assert_eq!(u32_at(&b, OBJECTS + HOVERBOOTS * 4), 0);
        assert_eq!(b[item(TETHER) + ITEM_FLAGS], OWNED | GIVEN);
        assert_eq!(u32_at(&b, item(TETHER) + ITEM_AMMO), TETHER_AMMO.to_bits());
        assert_eq!(u32_at(&b, GUNS_GIVEN), 7);
        assert_eq!(u32_at(&b, BOLTS), 126_000);
    }

    #[test]
    fn guns_fill_the_places_the_game_fills_and_are_only_raised() {
        let mut base = fresh();
        let e = item(COMBUSTER.id);
        base[e + ITEM_FLAGS] = OWNED;
        base[e + ITEM_LEVEL] = 4;
        put_u32(&mut base, e + ITEM_AMMO, 60f32.to_bits());
        put_u32(&mut base, GUNS_GIVEN, 1);
        let b = made(&base, "warp-06-meridian-city");
        assert_eq!(b[e + ITEM_LEVEL], 4);
        assert_eq!(u32_at(&b, e + ITEM_AMMO), 60f32.to_bits());
        assert_eq!(u32_at(&b, e + ITEM_XP), 100f32.to_bits());
        assert_eq!(u32_at(&b, GUNS_GIVEN), 11);
        let quick: Vec<_> = (0..16).map(|i| u32_at(&b, QUICK_SELECT + i * 4)).collect();
        let no = u32::MAX;
        assert_eq!(
            quick,
            [3, 13, 11, 5, 9, 8, 4, 6, 12, no, 7, no, 10, no, no, no]
        );
    }

    #[test]
    fn dump_names_what_was_set() {
        let s = dump(&made(&fresh(), "warp-01-prison-transport-hull"));
        for want in [
            "continue in prison_transport at 03_01",
            "level 1 after 1",
            "item 3: level 2, experience 40, ammo 40",
            "experience 90",
        ] {
            assert!(s.contains(want), "{want}\n{s}");
        }
    }
}
