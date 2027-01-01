//! Quest for Booty's `GAME.SAV` and its test saves (docs/save-format-qfb.md).
//!
//! The offsets come from the program of the European disc (BCES00301), and the story keys from
//! the level scripts on it. All 24 made saves have been loaded in the game.

use crate::acit::{f32_at, put_u32, u32_at};
use crate::testsave::{Place, TestSaves};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The file is the game's buffer as it is, with no header (`0x00254430`, `0x002547D0`).
pub const LEN: usize = 0x3_AB28;

/// Weapon slots, one per weapon id from 0 (`0x0034F250`).
const SLOTS: usize = 15;
const SLOT_STRIDE: usize = 0x14;
const SLOT_XP: usize = 0x4;
const SLOT_AMMO: usize = 0x8;
const SLOT_MODS: usize = 0xC;
const SLOT_OWNED: usize = 0x10;
const SLOT_LEVEL: usize = 0x11;
/// How many weapons have been given (`0x0034F348`).
const WEAPONS_GIVEN: usize = 0x12C;
/// Three rings of eight weapon ids, `-1` for empty (`0x00138BF8`).
const QUICK_SELECT: usize = 0x130;
const QUICK_SLOTS: usize = 24;
const XP: usize = 0x270;
const BOLTS: usize = 0x274;
const RARITANIUM: usize = 0x278;
const ARMOR: usize = 0x2B0;

/// One record per level number; `+0x400` is "unlocked" and `+0x401` "visited" (`0x00202398`,
/// `0x0002CDC0`).
const LEVEL_RECORDS: usize = 0x2E0;
const LEVEL_STRIDE: usize = 0x408;
const LEVEL_UNLOCKED: usize = 0x400;
const LEVEL_VISITED: usize = 0x401;

/// Hero flags, bit `n & 63` of word `n >> 6` (`0x001AC3F0`).
const FLAGS: usize = 0x5380;
/// Set when a second gun is given (`0x0034F348`).
const FLAG_TWO_GUNS: u32 = 1 << 10;

/// The hashes of the scenes played, and their number (`0x00253898`).
const SCENES: usize = 0x8490;
const SCENES_MAX: usize = 128;
const SCENE_COUNT: usize = 0x8690;
const SKILL_POINTS: usize = 0x86F8;

/// The scripts' `SAVE` table (`0x001C93F8`, `0x001C9710`) and the bytes used of it.
const STORY: usize = 0x8708;
const STORY_MAX: usize = 0x2800;
const STORY_LEN: usize = 0xAF08;

/// Open and completed missions: 20 lists of up to 32 entries, the count last (`0x00202068`).
const MISSIONS: [usize; 2] = [0x1_292C, 0x1_477C];
const MISSION_STRIDE: usize = 0x184;
const MISSION_COUNT: usize = 0x180;

const TIME: usize = 0x3_AB18;
/// The level a loaded save opens (`0x002547D0`).
const SAVE_LEVEL: usize = 0x3_AB1C;
/// Finished playthroughs. Anything but 0 makes a loaded save open level 1.
const PLAYTHROUGHS: usize = 0x3_AB20;

/// The highest level number (`0x009328C0`: 0 is "none").
const LAST_LEVEL: u32 = 4;

/// A value of the `SAVE` table.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Value<'a> {
    Bool(bool),
    Number(f32),
    Text(&'a [u8]),
}

impl std::fmt::Display for Value<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bool(b) => write!(f, "{b}"),
            Self::Number(n) => write!(f, "{n}"),
            Self::Text(t) => write!(f, "{:?}", String::from_utf8_lossy(t)),
        }
    }
}

type Story<'a> = BTreeMap<&'a [u8], Value<'a>>;

/// Reads the `SAVE` table: a zero-ended key, a type (Lua's: 1, 3 or 4) and the value.
fn read_story(b: &[u8]) -> Result<Story<'_>, String> {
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
        let key = &rest[..end];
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
                (Value::Text(text), 4 + n)
            }
            k => return Err(format!("story table: type {k} at {at:#x}")),
        };
        rest = &rest[used..];
        story.insert(key, value);
    }
    Ok(story)
}

/// Writes the whole `SAVE` table; the rest of its space is cleared.
fn write_story(b: &mut [u8], story: &Story<'_>) -> Result<(), String> {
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

/// The game's hash of a scene's name (`0x00253490`).
fn scene_hash(name: &str) -> u32 {
    name.bytes().fold(5381, |h: u32, c| {
        h.wrapping_mul(33).wrapping_add(u32::from(c))
    })
}

/// A weapon the test saves give: its id, name, and `MaxAmmo` at level 1 in the disc's
/// `data/configs/weapon.csv`.
struct Gun(usize, &'static str, f32);

/// In the order the story gives them back.
const GUNS: [Gun; 6] = [
    Gun(2, "Combuster", 100.0),
    Gun(3, "Fusion Grenade", 8.0),
    Gun(5, "Tornado Launcher", 5.0),
    Gun(4, "Shard Reaper", 30.0),
    Gun(6, "Predator Launcher", 25.0),
    Gun(9, "Nano-Swarmers", 4.0),
];

/// Story keys a place needs, as the scripts write them.
type Keys = &'static [(&'static str, Value<'static>)];

const ON: Value<'static> = Value::Bool(true);
const OFF: Value<'static> = Value::Bool(false);
const fn n(v: f32) -> Value<'static> {
    Value::Number(v)
}

/// The opening film is seen, so the first battle starts at once.
const OPENED: Keys = &[("first_cinematic_played", ON)];
const TRAINED: Keys = &[("completed_training", ON), ("weapons_acquired", ON)];
const WINDMILLS: Keys = &[
    ("scene_mayor_intro", ON),
    ("windmill1_complete", ON),
    ("windmill2_complete", ON),
    ("windmill3_complete", ON),
    ("windmill4_complete", ON),
    ("windmill5_complete", ON),
    ("windmill_number", n(5.0)),
    ("island_prebattle_mayor_location", n(1.0)),
    ("island_prebattle_tal_location", n(1.0)),
];
const LIGHTHOUSE: Keys = &[
    ("tal_searched_for_bolt", ON),
    ("lighthouse_bottom_bolt_replaced", ON),
    ("lighthouse_btm_bolt", ON),
    ("lighthouse_complete", ON),
    ("scene_lighthouse_state", n(4.0)),
    ("island_prebattle_mayor_location", n(2.0)),
    ("island_prebattle_tal_location", n(2.0)),
];
const EYE: Keys = &[
    ("obsidian_eye_revealed", ON),
    ("island_prebattle_tal_location", n(3.0)),
];
const ESCAPE: Keys = &[
    ("cavein", ON),
    ("talwynfree", ON),
    ("vc_escape_start", ON),
    ("vc_start_on_taxi", OFF),
];
const CAVERNS: Keys = &[("completed_viper_cavern", ON)];
const MAYOR_WARNED: Keys = &[
    ("scene_battle_mayor_intro", ON),
    ("island_battle_mayor_location", n(1.0)),
    ("island_battle_tal_location", n(1.0)),
];
const FIRST_HALF: Keys = &[("battle_begun", ON), ("island_battle1_complete", ON)];
const BATTLE: Keys = &[("completed_island_battle", ON)];
const GUIDE: Keys = &[
    ("scene_postbattle_smuggler_translate", ON),
    ("scene_postbattle_smuggler_decoded", ON),
];
const ASHORE: Keys = &[("arrived_at_treasureisland", ON)];
const PUZZLES: Keys = &[
    ("beach_door_opened", ON),
    ("drink_intro_complete", ON),
    ("completed_drink_puzzle", ON),
    ("organ_intro_complete", ON),
    ("completed_organ_puzzle", ON),
    ("light_intro_complete", ON),
    ("completed_light_puzzle", ON),
    ("puzzle_stage", n(2.0)),
];
const IN_CAVES: Keys = &[
    ("battlefield_finished", ON),
    ("its_a_trap", ON),
    ("treasure_island_hero_location", n(1.0)),
];
const COVE_DONE: Keys = &[
    ("battlefield_finished", ON),
    ("completed_treasure_island", ON),
    ("vc2_scene_exit_trigger", ON),
];

const TO_LIGHTHOUSE: &[Keys] = &[OPENED, TRAINED, WINDMILLS];
const TO_EYE: &[Keys] = &[OPENED, TRAINED, WINDMILLS, LIGHTHOUSE];
const TO_CAVERNS: &[Keys] = &[OPENED, TRAINED, WINDMILLS, LIGHTHOUSE, EYE];
const TO_BATTLE: &[Keys] = &[OPENED, TRAINED, WINDMILLS, LIGHTHOUSE, EYE, ESCAPE, CAVERNS];
const TO_VICTORY: &[Keys] = &[
    OPENED,
    TRAINED,
    WINDMILLS,
    LIGHTHOUSE,
    EYE,
    ESCAPE,
    CAVERNS,
    MAYOR_WARNED,
    FIRST_HALF,
];
const TO_COVE: &[Keys] = &[
    OPENED,
    TRAINED,
    WINDMILLS,
    LIGHTHOUSE,
    EYE,
    ESCAPE,
    CAVERNS,
    MAYOR_WARNED,
    FIRST_HALF,
    BATTLE,
    GUIDE,
];

const TO_BATTLE_SCENES: &[&str] = &["scene_mayor", "scene_taxi_intro"];
const TO_COVE_SCENES: &[&str] = &["scene_mayor", "scene_taxi_intro", "scene_battle_mayor"];
const TO_FINALE_SCENES: &[&str] = &[
    "scene_mayor",
    "scene_taxi_intro",
    "scene_battle_mayor",
    "scene_battlefield_success",
];

/// How far the player has come: the least experience and bolts they get (the designers' running
/// totals in the disc's `data/configs/level.csv`), how many of [`GUNS`], the last level
/// unlocked, and the scenes the scripts ask about.
struct Stage {
    xp: u32,
    bolts: u32,
    guns: usize,
    unlocked: u32,
    scenes: &'static [&'static str],
}

const START: Stage = Stage {
    xp: 0,
    bolts: 0,
    guns: 0,
    unlocked: 1,
    scenes: &[],
};
const ISLAND: Stage = Stage {
    xp: 1200,
    bolts: 5000,
    unlocked: 2,
    ..START
};
/// Past the mayor, with the bolts for the lighthouse's part.
const REPAIRS: Stage = Stage {
    bolts: 35_000,
    scenes: &["scene_mayor"],
    ..ISLAND
};
const CAVES: Stage = Stage {
    xp: 5200,
    unlocked: 3,
    ..REPAIRS
};
const ESCAPING: Stage = Stage {
    guns: 2,
    scenes: TO_BATTLE_SCENES,
    ..CAVES
};
const RETURNED: Stage = Stage {
    xp: 8200,
    bolts: 43_750,
    ..ESCAPING
};
const FIGHTING: Stage = Stage {
    guns: 4,
    scenes: TO_COVE_SCENES,
    ..RETURNED
};
const COVE: Stage = Stage {
    unlocked: 4,
    ..FIGHTING
};
const COVE_ARMED: Stage = Stage { guns: 6, ..COVE };
/// Past the fight for Darkwater's treasure room.
const LYTHOIN: Stage = Stage {
    scenes: TO_FINALE_SCENES,
    ..COVE_ARMED
};
const FINALE: Stage = Stage {
    xp: 14_200,
    bolts: 63_750,
    guns: 6,
    unlocked: 4,
    scenes: TO_FINALE_SCENES,
};

/// A place, what leads up to it, and the keys that put the player there.
struct Spot {
    level: u32,
    area: &'static str,
    stage: &'static Stage,
    before: &'static [Keys],
    here: Keys,
}

const fn spot(
    level: u32,
    area: &'static str,
    stage: &'static Stage,
    before: &'static [Keys],
    here: Keys,
) -> Spot {
    Spot {
        level,
        area,
        stage,
        before,
        here,
    }
}

const TO_BATTLEFIELD: &[Keys] = &[
    OPENED,
    TRAINED,
    WINDMILLS,
    LIGHTHOUSE,
    EYE,
    ESCAPE,
    CAVERNS,
    MAYOR_WARNED,
    FIRST_HALF,
    BATTLE,
    GUIDE,
    ASHORE,
    PUZZLES,
];
const TO_LYTHOIN: &[Keys] = &[
    OPENED,
    TRAINED,
    WINDMILLS,
    LIGHTHOUSE,
    EYE,
    ESCAPE,
    CAVERNS,
    MAYOR_WARNED,
    FIRST_HALF,
    BATTLE,
    GUIDE,
    ASHORE,
    PUZZLES,
    IN_CAVES,
];
const TO_FINALE: &[Keys] = &[
    OPENED,
    TRAINED,
    WINDMILLS,
    LIGHTHOUSE,
    EYE,
    ESCAPE,
    CAVERNS,
    MAYOR_WARNED,
    FIRST_HALF,
    BATTLE,
    GUIDE,
    ASHORE,
    PUZZLES,
    COVE_DONE,
];

/// Every start the level scripts tell apart when there is no checkpoint in memory, which is so
/// after a load.
const SPOTS: [Spot; 24] = [
    spot(1, "", &START, &[OPENED], &[]),
    spot(1, "finale", &FINALE, TO_FINALE, &[]),
    spot(
        1,
        "finale-ships",
        &FINALE,
        TO_FINALE,
        &[("finale_reached_start", ON)],
    ),
    spot(2, "", &ISLAND, &[OPENED], &[("weapons_acquired", ON)]),
    spot(2, "village", &ISLAND, &[OPENED, TRAINED], &[]),
    spot(2, "lighthouse", &REPAIRS, TO_LIGHTHOUSE, &[]),
    spot(
        2,
        "obsidian-eye",
        &REPAIRS,
        TO_EYE,
        &[("island_checkpoints_number", n(7.0))],
    ),
    spot(2, "barge", &REPAIRS, TO_CAVERNS, &[]),
    spot(
        2,
        "battle-arrival",
        &RETURNED,
        TO_BATTLE,
        &[("npc_start_on_taxi", ON)],
    ),
    spot(2, "battle", &FIGHTING, TO_BATTLE, MAYOR_WARNED),
    spot(2, "battle-second-half", &FIGHTING, TO_VICTORY, &[]),
    spot(2, "after-battle", &FIGHTING, TO_VICTORY, BATTLE),
    spot(2, "leaving", &FIGHTING, TO_COVE, &[]),
    spot(3, "", &CAVES, TO_CAVERNS, &[("vc_start_on_taxi", ON)]),
    spot(3, "escape", &ESCAPING, TO_CAVERNS, ESCAPE),
    spot(4, "", &COVE, TO_COVE, &[("ti_start_on_taxi", ON)]),
    spot(4, "dock", &COVE_ARMED, TO_COVE, ASHORE),
    spot(4, "battlefield", &COVE_ARMED, TO_BATTLEFIELD, &[]),
    spot(
        4,
        "caves",
        &LYTHOIN,
        TO_LYTHOIN,
        &[("vc2_checkpoint", n(0.0))],
    ),
    spot(
        4,
        "caves-2",
        &LYTHOIN,
        TO_LYTHOIN,
        &[("vc2_boltcrank1_complete", ON), ("vc2_checkpoint", n(1.0))],
    ),
    spot(
        4,
        "caves-3",
        &LYTHOIN,
        TO_LYTHOIN,
        &[("vc2_boltcrank1_complete", ON), ("vc2_checkpoint", n(2.0))],
    ),
    spot(
        4,
        "caves-4",
        &LYTHOIN,
        TO_LYTHOIN,
        &[("vc2_boltcrank1_complete", ON), ("vc2_checkpoint", n(3.0))],
    ),
    spot(4, "leaving", &FINALE, TO_FINALE, &[]),
    spot(4, "puzzles", &COVE_ARMED, TO_COVE, PUZZLES_OPEN),
];

/// The beach door is open and no puzzle is solved.
const PUZZLES_OPEN: Keys = &[("arrived_at_treasureisland", ON), ("beach_door_opened", ON)];

/// A level's name in files and on screen.
const fn level_name(level: u32) -> (&'static str, &'static str) {
    match level {
        1 => ("azorean-sea", "Azorean Sea (prologue and finale)"),
        2 => ("hoolefar-island", "Hoolefar Island"),
        3 => ("morrow-caverns", "Morrow Caverns"),
        _ => ("darkwater-cove", "Darkwater Cove"),
    }
}

/// Checks everything known to hold in this game's saves; the file has no magic or version.
fn check(b: &[u8]) -> Result<(), String> {
    if b.len() != LEN {
        return Err(format!(
            "{} bytes, not the {LEN} of a Quest for Booty save",
            b.len()
        ));
    }
    if let Some(i) = (0..SLOTS).find(|&i| u32_at(b, i * SLOT_STRIDE) as usize != i) {
        return Err(format!(
            "weapon slot {i} holds id {}: not a Quest for Booty save",
            u32_at(b, i * SLOT_STRIDE)
        ));
    }
    let level = u32_at(b, SAVE_LEVEL);
    if level > LAST_LEVEL {
        return Err(format!("level {level}: there are {LAST_LEVEL}"));
    }
    let scenes = u32_at(b, SCENE_COUNT);
    if scenes as usize > SCENES_MAX {
        return Err(format!("{scenes} scenes played, over {SCENES_MAX}"));
    }
    read_story(b).map(|_| ())
}

fn dump(b: &[u8]) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "save level {}\nplaythroughs {}\ntime {}\nbolts {}\nexperience {}\nraritanium {}\narmor {}",
        u32_at(b, SAVE_LEVEL),
        u32_at(b, PLAYTHROUGHS),
        f32_at(b, TIME),
        u32_at(b, BOLTS),
        u32_at(b, XP),
        u32_at(b, RARITANIUM),
        u32_at(b, ARMOR),
    );
    for i in (0..SLOTS).filter(|i| b[i * SLOT_STRIDE + SLOT_OWNED] != 0) {
        let e = i * SLOT_STRIDE;
        let _ = writeln!(
            s,
            "weapon {i}: level {}, experience {}, ammo {}, mods {:#x}",
            b[e + SLOT_LEVEL] + 1,
            f32_at(b, e + SLOT_XP),
            f32_at(b, e + SLOT_AMMO),
            u32_at(b, e + SLOT_MODS),
        );
    }
    let rings: Vec<_> = (0..QUICK_SLOTS)
        .map(|i| u32_at(b, QUICK_SELECT + i * 4).cast_signed().to_string())
        .collect();
    let _ = writeln!(s, "quick select {}", rings.join(" "));
    for level in 1..=LAST_LEVEL {
        let i = level as usize;
        let e = LEVEL_RECORDS + i * LEVEL_STRIDE;
        let count = |list: usize| u32_at(b, list + i * MISSION_STRIDE + MISSION_COUNT);
        let _ = writeln!(
            s,
            "level {level} {}: unlocked {}, visited {}, missions open {}, completed {}",
            level_name(level).1,
            b[e + LEVEL_UNLOCKED],
            b[e + LEVEL_VISITED],
            count(MISSIONS[0]),
            count(MISSIONS[1]),
        );
    }
    let _ = writeln!(
        s,
        "hero flags {:08x}{:08x}\nskill points {:08x}{:08x}\nscenes played {}",
        u32_at(b, FLAGS),
        u32_at(b, FLAGS + 4),
        u32_at(b, SKILL_POINTS),
        u32_at(b, SKILL_POINTS + 4),
        u32_at(b, SCENE_COUNT),
    );
    match read_story(b) {
        Ok(story) => {
            for (key, value) in story {
                let _ = writeln!(s, "SAVE.{} = {value}", String::from_utf8_lossy(key));
            }
        }
        Err(e) => {
            let _ = writeln!(s, "{e}");
        }
    }
    s
}

/// Gives a weapon as `0x0034F348` and `0x00138BF8` do: owned, counted and in a free quick-select
/// place. A weapon already owned only has its ammo topped up.
fn give(b: &mut [u8], &Gun(id, _, ammo): &Gun) {
    let e = id * SLOT_STRIDE;
    if b[e + SLOT_OWNED] == 0 {
        b[e + SLOT_OWNED] = 1;
        let given = u32_at(b, WEAPONS_GIVEN);
        put_u32(b, WEAPONS_GIVEN, given.saturating_add(1));
    }
    if f32_at(b, e + SLOT_AMMO) < ammo {
        put_u32(b, e + SLOT_AMMO, ammo.to_bits());
    }
    let place = |i: usize| QUICK_SELECT + i * 4;
    if !(0..QUICK_SLOTS).any(|i| u32_at(b, place(i)) as usize == id)
        && let Some(i) = (0..QUICK_SLOTS).find(|&i| u32_at(b, place(i)) == u32::MAX)
        && let Ok(id) = u32::try_from(id)
    {
        put_u32(b, place(i), id);
    }
}

fn make(b: &mut [u8], spot: &Spot) -> Result<Vec<String>, String> {
    let Stage {
        xp,
        bolts,
        guns,
        unlocked,
        scenes,
    } = *spot.stage;
    let mut set = vec![format!("save level {}", spot.level)];
    put_u32(b, SAVE_LEVEL, spot.level);
    let played = u32_at(b, PLAYTHROUGHS);
    if played != 0 {
        put_u32(b, PLAYTHROUGHS, 0);
        set.push(format!("playthroughs {played} to 0"));
    }

    // The scripts' whole story: a key left from the base could contradict the place.
    let mut story = Story::new();
    for (key, value) in spot.before.iter().copied().flatten().chain(spot.here) {
        story.insert(key.as_bytes(), *value);
    }
    write_story(b, &story)?;
    set.push(format!("story table replaced, {} keys", story.len()));
    for (key, value) in spot.here {
        set.push(format!("SAVE.{key}={value}"));
    }

    b[SCENES..SCENES + SCENES_MAX * 4].fill(0);
    for (i, name) in scenes.iter().enumerate() {
        put_u32(b, SCENES + i * 4, scene_hash(name));
    }
    let count = u32::try_from(scenes.len()).map_err(|e| e.to_string())?;
    put_u32(b, SCENE_COUNT, count);
    set.push(format!("scenes played {count}"));

    for level in 1..=unlocked {
        let e = LEVEL_RECORDS + level as usize * LEVEL_STRIDE;
        b[e + LEVEL_UNLOCKED] = 1;
        b[e + LEVEL_VISITED] = 1;
    }
    set.push(format!("levels 1 to {unlocked} unlocked"));

    for (name, at, least) in [("experience", XP, xp), ("bolts", BOLTS, bolts)] {
        if u32_at(b, at) < least {
            put_u32(b, at, least);
            set.push(format!("{name} {least}"));
        }
    }
    for gun in &GUNS[..guns] {
        give(b, gun);
        set.push(format!("{} with {} ammo", gun.1, gun.2));
    }
    if guns > 1 {
        let low = u32_at(b, FLAGS + 4);
        put_u32(b, FLAGS + 4, low | FLAG_TWO_GUNS);
    }
    Ok(set)
}

/// Quest for Booty's test saves.
pub struct Qfb;

impl TestSaves for Qfb {
    fn name(&self) -> &'static str {
        "qfb"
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
            .map(|s| {
                let (level_slug, level_name) = level_name(s.level);
                Place {
                    level: s.level,
                    level_slug,
                    level_name,
                    area: s.area,
                }
            })
            .collect()
    }

    fn make(&self, save: &mut [u8], place: &Place) -> Result<Vec<String>, String> {
        let spot = SPOTS
            .iter()
            .find(|s| s.level == place.level && s.area == place.area)
            .ok_or_else(|| format!("{}: not a place in Quest for Booty", place.folder()))?;
        make(save, spot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsave::make_all;

    /// A new game's buffer as `0x002541F0` sets it up, as far as it is mapped.
    fn fresh() -> Vec<u8> {
        let mut b = vec![0; LEN];
        for i in 0..SLOTS {
            put_u32(&mut b, i * SLOT_STRIDE, u32::try_from(i).unwrap());
        }
        for i in 0..32 {
            put_u32(&mut b, QUICK_SELECT + i * 4, u32::MAX);
        }
        b
    }

    fn made(b: &[u8], folder: &str) -> Vec<u8> {
        make_all(&Qfb, b, None)
            .unwrap()
            .into_iter()
            .find(|m| m.place.folder() == folder)
            .unwrap()
            .bytes
    }

    fn key<'a>(b: &'a [u8], k: &str) -> Option<Value<'a>> {
        read_story(b).unwrap().get(k.as_bytes()).copied()
    }

    #[test]
    fn the_story_table_has_the_games_bytes() {
        let mut b = fresh();
        let story = Story::from([
            (&b"a"[..], Value::Bool(true)),
            (&b"b"[..], Value::Number(5.0)),
            (&b"c"[..], Value::Text(b"xy")),
        ]);
        b[STORY + 100] = 9;
        write_story(&mut b, &story).unwrap();
        let bytes = b"a\0\x01\x01b\0\x03\x40\xA0\0\0c\0\x04\0\0\0\x02xy";
        assert_eq!(&b[STORY..STORY + bytes.len()], bytes);
        assert_eq!(u32_at(&b, STORY_LEN) as usize, bytes.len());
        assert_eq!(b[STORY + 100], 0, "old bytes are cleared");
        assert_eq!(read_story(&b), Ok(story));
        // Cut anywhere but between two entries, it is refused and never read past its end.
        for len in 1..u32::try_from(bytes.len()).unwrap() {
            put_u32(&mut b, STORY_LEN, len);
            assert_eq!(read_story(&b).is_ok(), len == 4 || len == 11, "{len}");
        }
        put_u32(&mut b, STORY_LEN, 0x2801);
        assert!(read_story(&b).is_err());
    }

    #[test]
    fn a_story_that_does_not_fit_is_refused() {
        let text = vec![1; STORY_MAX];
        let story = Story::from([(&b"k"[..], Value::Text(&text))]);
        let mut b = fresh();
        assert!(write_story(&mut b, &story).is_err());
        assert_eq!(b, fresh());
    }

    #[test]
    fn only_this_games_saves_pass() {
        let b = fresh();
        assert_eq!(check(&b), Ok(()));
        assert!(check(&b[1..]).is_err());
        assert!(check(&vec![0; LEN]).unwrap_err().contains("weapon slot 1"));
        for (at, v) in [(SAVE_LEVEL, 5), (SCENE_COUNT, 129), (STORY_LEN, 0x2801)] {
            let mut bad = b.clone();
            put_u32(&mut bad, at, v);
            assert!(check(&bad).is_err(), "{at:#x}");
        }
    }

    #[test]
    fn every_place_opens_its_level_and_changes_only_mapped_fields() {
        let mut base = fresh();
        put_u32(&mut base, PLAYTHROUGHS, 1);
        let all = make_all(&Qfb, &base, None).unwrap();
        assert_eq!(all.len(), SPOTS.len());
        for m in &all {
            assert_eq!(u32_at(&m.bytes, SAVE_LEVEL), m.place.level);
            assert_eq!(
                u32_at(&m.bytes, PLAYTHROUGHS),
                0,
                "or the game opens level 1"
            );
            for (at, _) in (0..LEN).zip(&base).filter(|&(i, v)| m.bytes[i] != *v) {
                let record = at.wrapping_sub(LEVEL_RECORDS);
                let known = at < QUICK_SELECT + QUICK_SLOTS * 4
                    || (XP..RARITANIUM).contains(&at)
                    || (record / LEVEL_STRIDE <= 4
                        && [LEVEL_UNLOCKED, LEVEL_VISITED].contains(&(record % LEVEL_STRIDE)))
                    || (FLAGS..FLAGS + 8).contains(&at)
                    || (SCENES..SCENE_COUNT + 4).contains(&at)
                    || (STORY..STORY_LEN + 4).contains(&at)
                    || (SAVE_LEVEL..PLAYTHROUGHS + 4).contains(&at);
                assert!(known, "{}: {at:#x}", m.place.folder());
            }
        }
        let mut stories: Vec<_> = all
            .iter()
            .map(|m| (m.place.level, format!("{:?}", read_story(&m.bytes))))
            .collect();
        stories.sort();
        stories.dedup();
        assert_eq!(stories.len(), all.len(), "two places would open the same");
    }

    #[test]
    fn the_story_is_the_places_own() {
        let mut base = fresh();
        let old = Story::from([(&b"finale_completed"[..], ON)]);
        write_story(&mut base, &old).unwrap();
        let eye = made(&base, "warp-02-hoolefar-island-obsidian-eye");
        assert_eq!(key(&eye, "finale_completed"), None);
        assert_eq!(key(&eye, "island_checkpoints_number"), Some(n(7.0)));
        assert_eq!(key(&eye, "obsidian_eye_revealed"), None);
        // A later stage's value wins.
        assert_eq!(key(&eye, "island_prebattle_tal_location"), Some(n(2.0)));
        assert_eq!(u32_at(&eye, SCENE_COUNT), 1);
        assert_eq!(u32_at(&eye, SCENES), scene_hash("scene_mayor"));
        let caves = made(&base, "warp-04-darkwater-cove-caves-3");
        assert_eq!(key(&caves, "vc2_checkpoint"), Some(n(2.0)));
        assert_eq!(key(&caves, "completed_treasure_island"), None);
    }

    #[test]
    fn scene_names_hash_as_the_game_does() {
        assert_eq!(scene_hash(""), 5381);
        assert_eq!(scene_hash("a"), 177_670);
    }

    #[test]
    fn weapons_and_bolts_are_only_added() {
        let mut base = fresh();
        base[2 * SLOT_STRIDE + SLOT_OWNED] = 1;
        base[2 * SLOT_STRIDE + SLOT_LEVEL] = 4;
        put_u32(&mut base, 2 * SLOT_STRIDE + SLOT_AMMO, 120f32.to_bits());
        put_u32(&mut base, WEAPONS_GIVEN, 1);
        put_u32(&mut base, QUICK_SELECT, 2);
        put_u32(&mut base, BOLTS, 1_000_000);
        let b = made(&base, "warp-02-hoolefar-island-battle");
        assert_eq!(b[2 * SLOT_STRIDE + SLOT_LEVEL], 4);
        assert!((f32_at(&b, 2 * SLOT_STRIDE + SLOT_AMMO) - 120.0).abs() < 0.01);
        assert_eq!(u32_at(&b, WEAPONS_GIVEN), 4);
        let ring: Vec<_> = (0..5).map(|i| u32_at(&b, QUICK_SELECT + i * 4)).collect();
        assert_eq!(ring, [2, 3, 5, 4, u32::MAX]);
        assert_eq!(u32_at(&b, BOLTS), 1_000_000);
        assert_eq!(u32_at(&b, XP), 8200);
        assert_eq!(u32_at(&b, FLAGS + 4), FLAG_TWO_GUNS);
    }

    #[test]
    fn dump_names_what_was_set() {
        let b = made(&fresh(), "warp-04-darkwater-cove-battlefield");
        let s = dump(&b);
        for want in [
            "save level 4",
            "weapon 9: level 1, experience 0, ammo 4",
            "level 4 Darkwater Cove: unlocked 1",
            "SAVE.puzzle_stage = 2",
            "SAVE.completed_light_puzzle = true",
        ] {
            assert!(s.contains(want), "{want}\n{s}");
        }
    }
}
