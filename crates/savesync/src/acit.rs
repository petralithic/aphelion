//! A Crack in Time's `GAME.SAV`, field by field: the layout (docs/save-format.md) and the merge
//! of two copies of one slot (docs/save-merge.md).
//!
//! `GAME.SAV` is the game's save record copied out of memory as is: 0x227F0 bytes, big-endian,
//! no compression and no checksum. On load the game checks only the 16-byte header (magic
//! `IGSD`, then the format version `0x20090225` twice; 1.00 `0x002E8038`). Every offset here is
//! a file offset. Addresses in comments are functions of the 1.00 executable.
//!
//! A merge starts from the copy with the furthest story progress (the base) and brings the
//! other copy's gains into it: the higher bolts, experience and weapon levels, weapons either
//! copy owns, collectibles either copy picked up, skill points either copy earned. Everything
//! not mapped here (story flags, missions, the current checkpoint, the script variables) stays
//! as the base has it, so the result is always a save the game itself wrote, plus gains.

use std::fmt::Write as _;

/// The size of every `GAME.SAV` the game writes (`0x002E867C` sizes the save buffer).
pub const LEN: usize = 0x227F0;
/// The game's title ids: savedata slots of A Crack in Time start with one of these. The US
/// disc's; other regions are added once a save from one has been checked against this layout.
pub const TITLE_IDS: &[&str] = &["BCUS98124"];
/// `IGSD`, at +0x0.
pub const MAGIC: u32 = 0x4947_5344;
/// The format version, at +0x4 and +0x8 (`0x002E8018` writes the header).
pub const VERSION: u32 = 0x2009_0225;

/// The hero's record. `hero + 0x40 -> + 0x1908` points here (`0x00232D1C`).
const HERO: usize = 0x10;
/// The inventory: 0x17 entries of 0x18 bytes, entry `n` for item id `n` (`0x002336E4`,
/// `hero_has_weapon`, reads hero `+ 0x18 * id + 0x15`).
pub const INVENTORY: usize = HERO;
pub const INVENTORY_ENTRIES: usize = 0x17;
pub const INVENTORY_STRIDE: usize = 0x18;
/// Inside an inventory entry: the id, experience (f32), ammo (f32 in every save seen), owned
/// (u8) and level (u8, from 0).
const INV_ID: usize = 0x0;
const INV_XP: usize = 0x4;
pub(crate) const INV_AMMO: usize = 0x8;
pub(crate) const INV_OWNED: usize = 0x15;
const INV_LEVEL: usize = 0x16;
/// Hero experience (`0x002E7A74` clears hero `+0x574`; it grows with play).
pub const HERO_XP: usize = HERO + 0x574;
/// Bolts (`hero_get_bolts`, `0x00232D1C`: hero `+0x578`).
pub const BOLTS: usize = HERO + 0x578;
/// Armor (`hero_get_armor`, `0x00232B50`: hero `+0x5BC`).
pub const ARMOR: usize = HERO + 0x5BC;
/// The item in hand (u32 item id; the previous one follows it). Swapped between two saves made
/// apart, so of low confidence (docs/save-format.md).
pub const CURRENT_ITEM: usize = HERO + 0x588;
/// One record per level: 23 of 0x6C8 bytes (`0x0021EC08` walks them).
pub const LEVELS: usize = 0x600;
pub const LEVEL_COUNT: usize = 23;
pub const LEVEL_STRIDE: usize = 0x6C8;
/// A level record starts with 12 areas of 0x2C bytes holding the level's collectible counts.
pub const LEVEL_AREAS: usize = 12;
pub const LEVEL_AREA_STRIDE: usize = 0x2C;
/// In an area: gold bolts (`0x002E7C2C`, `num_gold_bolts_collected`), Zoni (`0x002E7CC8`,
/// `level_num_zoni_collected`), a count read by `0x002E7C60`, holo-plans (`0x002E7C94`,
/// `num_collected_ryno`).
pub const AREA_GOLD_BOLTS: usize = 0xC;
pub const AREA_ZONI: usize = 0x10;
pub const AREA_OTHER: usize = 0x14;
pub const AREA_PLANS: usize = 0x18;
/// The level's picked-up/destroyed objects, one bit per object (`0x002E61F8`, `is_collected`:
/// word `index >> 6`, bit `index & 63`, at level `+0x520`), up to the checkpoint at `+0x6A8`.
pub const LEVEL_COLLECTED: usize = 0x520;
pub const LEVEL_COLLECTED_WORDS: usize = (0x6A8 - 0x520) / 8;
/// The level's checkpoint (`0x00221A2C`).
pub const LEVEL_CHECKPOINT: usize = 0x6A8;
/// Minutes spent in the level, f32 (`0x002E7D94` adds to it each update).
pub const LEVEL_MINUTES: usize = 0x6BC;
/// Story flags (`check_hero_flag`, `0x0021AADC`): 64-bit words, bit `n & 63` of word `n >> 6`,
/// up to the vendor table.
pub const HERO_FLAGS: usize = 0xA1F8;
pub const HERO_FLAGS_END: usize = 0xA4F8;
/// Vendor weapon unlocks, one byte per item id (`unlock_weapon`, `0x0021EE6C`: 0 -> 2), then a
/// second byte per id (`0x0021EE40` sets 1).
pub const VENDOR_UNLOCKS: usize = 0xA4F8;
pub const VENDOR_SEEN: usize = 0xA50F;
/// Set when the cheat menu was used in this save (`crates/engine/src/acit`, `kChMark`).
pub const CHEAT_MARK: usize = 0xE0C3;
/// The story tag (`set_story_tag`, `0x0021AAA4`): the game's own progress marker.
pub const STORY_TAG: usize = 0xE0C4;
/// Skill points done (`is_skillpoint_done`, `0x0021EF68`): one 64-bit word of bits.
pub const SKILL_POINTS: usize = 0xE0E0;
/// Zoni collected over the whole game (`global_num_zoni_collected`, `0x0021EE20`).
pub const ZONI_TOTAL: usize = 0x11D24;
/// The level the save was made in (`set_save_level`, `0x0021A9EC`).
pub const SAVE_LEVEL: usize = 0x227D4;
/// Two play-time counters in minutes, f32 (they grow by the minutes played between saves).
pub const PLAY_MINUTES: usize = 0x227D8;
pub const PLAY_MINUTES_2: usize = 0x227DC;

pub(crate) const fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

const fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_be_bytes([
        b[o],
        b[o + 1],
        b[o + 2],
        b[o + 3],
        b[o + 4],
        b[o + 5],
        b[o + 6],
        b[o + 7],
    ])
}

pub(crate) const fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_bits(u32_at(b, o))
}

pub(crate) fn put_u32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_be_bytes());
}

fn put_u64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_be_bytes());
}

/// Why a buffer isn't a `GAME.SAV` this module understands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invalid(pub String);

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Checks that `b` has the layout mapped here: the game's own header check, the size, and the
/// inventory's ids in order (entry `n` holds id `n` in every save the game writes).
///
/// # Errors
/// The first check that fails.
pub fn validate(b: &[u8]) -> Result<(), Invalid> {
    let bad = |m: String| Err(Invalid(m));
    if b.len() != LEN {
        return bad(format!("{} bytes, not {LEN}", b.len()));
    }
    if u32_at(b, 0) != MAGIC || u32_at(b, 4) != VERSION || u32_at(b, 8) != VERSION {
        return bad(format!(
            "header {:08x} {:08x} {:08x}, not IGSD {VERSION:08x}",
            u32_at(b, 0),
            u32_at(b, 4),
            u32_at(b, 8)
        ));
    }
    for i in 0..INVENTORY_ENTRIES {
        let e = INVENTORY + i * INVENTORY_STRIDE;
        if u32_at(b, e + INV_ID) as usize != i {
            return bad(format!("inventory entry {i} holds id {}", u32_at(b, e)));
        }
        if b[e + INV_OWNED] > 1 {
            return bad(format!(
                "inventory entry {i}: owned byte {}",
                b[e + INV_OWNED]
            ));
        }
    }
    Ok(())
}

/// How far a save is, compared in this order: the story tag, the story flags set, the objects
/// picked up, the minutes played.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct Progress {
    pub story_tag: u32,
    pub flags: u32,
    pub collected: u32,
    pub minutes: f32,
}

#[must_use]
pub fn progress(b: &[u8]) -> Progress {
    let flags = (HERO_FLAGS..HERO_FLAGS_END)
        .step_by(8)
        .map(|o| u64_at(b, o).count_ones())
        .sum();
    let collected = (0..LEVEL_COUNT)
        .flat_map(|l| {
            let r = LEVELS + l * LEVEL_STRIDE + LEVEL_COLLECTED;
            (0..LEVEL_COLLECTED_WORDS).map(move |w| r + 8 * w)
        })
        .map(|o| u64_at(b, o).count_ones())
        .sum();
    Progress {
        story_tag: u32_at(b, STORY_TAG),
        flags,
        collected,
        minutes: f32_at(b, PLAY_MINUTES),
    }
}

/// The larger of two counters. Non-negative f32s order the same as their bits, so this serves
/// both integer counts and f32 amounts; a negative or NaN float keeps `base`.
fn max_bits(base: u32, other: u32) -> u32 {
    if base >> 31 == 1 || other >> 31 == 1 || f32::from_bits(other).is_nan() {
        return base;
    }
    base.max(other)
}

/// A merged `GAME.SAV` and what the merge did.
#[derive(Clone, Debug)]
pub struct Merged {
    pub bytes: Vec<u8>,
    /// The base was the other copy (it had more story progress).
    pub base_is_theirs: bool,
    /// One line per field the merge changed from the base, for the log.
    pub notes: Vec<String>,
}

/// Merges two copies of one slot's `GAME.SAV` (docs/save-merge.md). The copy with more
/// [`progress`] is the base; the other one's gains come in field by field.
///
/// # Errors
/// Either copy fails [`validate`]; the caller then falls back to the whole-slot rule.
#[allow(
    clippy::too_many_lines,
    reason = "one rule per field, in the order of docs/save-merge.md"
)]
pub fn merge(ours: &[u8], theirs: &[u8]) -> Result<Merged, Invalid> {
    validate(ours).map_err(|e| Invalid(format!("ours: {e}")))?;
    validate(theirs).map_err(|e| Invalid(format!("theirs: {e}")))?;
    let (po, pt) = (progress(ours), progress(theirs));
    let base_is_theirs = pt > po;
    let (base, other) = if base_is_theirs {
        (theirs, ours)
    } else {
        (ours, theirs)
    };
    let mut out = base.to_vec();
    let mut notes = Vec::new();
    if base_is_theirs {
        notes.push(format!(
            "base: the other copy (story tag {} over {})",
            pt.story_tag, po.story_tag
        ));
    }
    let max_field =
        |out: &mut Vec<u8>, notes: &mut Vec<String>, o: usize, what: &str, float: bool| {
            let (a, b) = (u32_at(out, o), u32_at(other, o));
            let m = max_bits(a, b);
            if m != a {
                put_u32(out, o, m);
                if float {
                    notes.push(format!(
                        "{what}: {:.1} over {:.1}",
                        f32::from_bits(m),
                        f32::from_bits(a)
                    ));
                } else {
                    notes.push(format!("{what}: {m} over {a}"));
                }
            }
        };
    max_field(&mut out, &mut notes, BOLTS, "bolts", false);
    max_field(&mut out, &mut notes, HERO_XP, "hero experience", false);
    max_field(&mut out, &mut notes, ARMOR, "armor", false);
    max_field(&mut out, &mut notes, PLAY_MINUTES, "minutes played", true);
    max_field(
        &mut out,
        &mut notes,
        PLAY_MINUTES_2,
        "minutes played (second counter)",
        true,
    );
    for i in 0..INVENTORY_ENTRIES {
        let e = INVENTORY + i * INVENTORY_STRIDE;
        if other[e + INV_OWNED] > out[e + INV_OWNED] {
            out[e + INV_OWNED] = other[e + INV_OWNED];
            notes.push(format!("item {i}: owned"));
        }
        if other[e + INV_LEVEL] > out[e + INV_LEVEL] {
            notes.push(format!(
                "item {i}: level {} over {}",
                u16::from(other[e + INV_LEVEL]) + 1,
                u16::from(out[e + INV_LEVEL]) + 1
            ));
            out[e + INV_LEVEL] = other[e + INV_LEVEL];
        }
        max_field(
            &mut out,
            &mut notes,
            e + INV_XP,
            &format!("item {i} experience"),
            true,
        );
        max_field(
            &mut out,
            &mut notes,
            e + INV_AMMO,
            &format!("item {i} ammo"),
            true,
        );
    }
    for o in VENDOR_UNLOCKS..VENDOR_SEEN + INVENTORY_ENTRIES {
        out[o] = out[o].max(other[o]);
    }
    out[CHEAT_MARK] = out[CHEAT_MARK].max(other[CHEAT_MARK]);
    let sp = u64_at(&out, SKILL_POINTS) | u64_at(other, SKILL_POINTS);
    if sp != u64_at(&out, SKILL_POINTS) {
        notes.push(format!(
            "skill points: {} over {}",
            sp.count_ones(),
            u64_at(&out, SKILL_POINTS).count_ones()
        ));
        put_u64(&mut out, SKILL_POINTS, sp);
    }
    let mut zoni_sum = 0u32;
    for l in 0..LEVEL_COUNT {
        merge_level(&mut out, other, l, &mut notes);
        let r = LEVELS + l * LEVEL_STRIDE;
        // Saturating: the counts come from the files (a corrupt one must not wrap or panic).
        zoni_sum = (0..LEVEL_AREAS)
            .map(|a| u32_at(&out, r + a * LEVEL_AREA_STRIDE + AREA_ZONI))
            .fold(zoni_sum, u32::saturating_add);
    }
    let zoni = u32_at(&out, ZONI_TOTAL)
        .max(u32_at(other, ZONI_TOTAL))
        .max(zoni_sum);
    if zoni != u32_at(&out, ZONI_TOTAL) {
        notes.push(format!("Zoni: {zoni} over {}", u32_at(&out, ZONI_TOTAL)));
        put_u32(&mut out, ZONI_TOTAL, zoni);
    }
    debug_assert!(validate(&out).is_ok());
    Ok(Merged {
        bytes: out,
        base_is_theirs,
        notes,
    })
}

/// One level: when the other copy has more gold bolts, Zoni or holo-plans in some area, its
/// counts come in (the higher per area) with the objects it picked up (the union of the
/// level's object bits), so a collectible counted is also gone from the level. Otherwise the
/// base's level stays as it is.
#[allow(
    clippy::many_single_char_names,
    reason = "offsets and words, as in the game code"
)]
fn merge_level(out: &mut [u8], other: &[u8], l: usize, notes: &mut Vec<String>) {
    let r = LEVELS + l * LEVEL_STRIDE;
    let counts = [
        (AREA_GOLD_BOLTS, "gold bolts"),
        (AREA_ZONI, "Zoni"),
        (AREA_OTHER, "area count"),
        (AREA_PLANS, "holo-plans"),
    ];
    let count = |b: &[u8], a: usize, f: usize| u32_at(b, r + a * LEVEL_AREA_STRIDE + f);
    let gains = (0..LEVEL_AREAS).any(|a| {
        counts
            .iter()
            .any(|&(f, _)| count(other, a, f) > count(out, a, f))
    });
    // The other copy picked up objects the base still has, in a level where it holds
    // collectibles: equal counts can hide different collectibles.
    let has_collectibles =
        (0..LEVEL_AREAS).any(|a| counts.iter().any(|&(f, _)| count(other, a, f) > 0));
    let new_objects = (0..LEVEL_COLLECTED_WORDS).any(|w| {
        let o = r + LEVEL_COLLECTED + 8 * w;
        u64_at(other, o) & !u64_at(out, o) != 0
    });
    if !(gains || (has_collectibles && new_objects)) {
        return;
    }
    let mut diverged = false;
    for w in 0..LEVEL_COLLECTED_WORDS {
        let o = r + LEVEL_COLLECTED + 8 * w;
        let (a, b) = (u64_at(out, o), u64_at(other, o));
        diverged |= a & !b != 0 && b & !a != 0;
        put_u64(out, o, a | b);
    }
    for (f, what) in counts {
        let (mut before, mut after) = (0, 0);
        for a in 0..LEVEL_AREAS {
            let o = r + a * LEVEL_AREA_STRIDE + f;
            before = u32_at(out, o).saturating_add(before);
            let m = u32_at(out, o).max(u32_at(other, o));
            after = m.saturating_add(after);
            put_u32(out, o, m);
        }
        if after != before {
            notes.push(format!("level {l} {what}: {after} over {before}"));
        }
    }
    if diverged {
        notes.push(format!(
            "level {l}: both copies picked up things the other didn't; counts are the higher per area (a count can be low until the slots share an ancestor, docs/save-merge.md)"
        ));
    }
}

/// A human-readable listing of the mapped fields (`savesync acit-dump`).
#[must_use]
pub fn dump(b: &[u8]) -> String {
    let mut s = String::new();
    if let Err(e) = validate(b) {
        let _ = writeln!(s, "not a mapped GAME.SAV: {e}");
        return s;
    }
    let p = progress(b);
    let _ = writeln!(
        s,
        "story tag {} flags {} objects {} minutes {:.1}/{:.1} save level {} cheats {}",
        p.story_tag,
        p.flags,
        p.collected,
        p.minutes,
        f32_at(b, PLAY_MINUTES_2),
        u32_at(b, SAVE_LEVEL),
        b[CHEAT_MARK]
    );
    let _ = writeln!(
        s,
        "bolts {} hero xp {} armor {} zoni {} skill points {}",
        u32_at(b, BOLTS),
        u32_at(b, HERO_XP),
        u32_at(b, ARMOR),
        u32_at(b, ZONI_TOTAL),
        u64_at(b, SKILL_POINTS).count_ones()
    );
    for i in 0..INVENTORY_ENTRIES {
        let e = INVENTORY + i * INVENTORY_STRIDE;
        if b[e + INV_OWNED] != 0 {
            let _ = writeln!(
                s,
                "item {i:2}: level {} xp {:.1} ammo {:.0} vendor {}",
                u16::from(b[e + INV_LEVEL]) + 1,
                f32_at(b, e + INV_XP),
                f32_at(b, e + INV_AMMO),
                b[VENDOR_UNLOCKS + i]
            );
        }
    }
    for l in 0..LEVEL_COUNT {
        let r = LEVELS + l * LEVEL_STRIDE;
        let sum = |f: usize| -> u32 {
            (0..LEVEL_AREAS)
                .map(|a| u32_at(b, r + a * LEVEL_AREA_STRIDE + f))
                .sum()
        };
        let objects: u32 = (0..LEVEL_COLLECTED_WORDS)
            .map(|w| u64_at(b, r + LEVEL_COLLECTED + 8 * w).count_ones())
            .sum();
        let minutes = f32_at(b, r + LEVEL_MINUTES);
        if objects > 0 || minutes > 0.0 {
            let _ = writeln!(
                s,
                "level {l:2}: gold bolts {} zoni {} plans {} objects {objects} checkpoint {:#x} minutes {minutes:.1}",
                sum(AREA_GOLD_BOLTS),
                sum(AREA_ZONI),
                sum(AREA_PLANS),
                u32_at(b, r + LEVEL_CHECKPOINT)
            );
        }
    }
    s
}

/// A save as the game lays it out, for tests: the header, the inventory ids in order, the rest
/// zero, with `bolts` bolts and story tag `tag`.
#[cfg(test)]
#[allow(clippy::cast_possible_truncation, reason = "23 ids")]
pub(crate) fn test_save(bolts: u32, tag: u32) -> Vec<u8> {
    let mut b = vec![0u8; LEN];
    put_u32(&mut b, 0, MAGIC);
    put_u32(&mut b, 4, VERSION);
    put_u32(&mut b, 8, VERSION);
    for i in 0..INVENTORY_ENTRIES {
        put_u32(&mut b, INVENTORY + i * INVENTORY_STRIDE, i as u32);
    }
    put_u32(&mut b, BOLTS, bolts);
    put_u32(&mut b, STORY_TAG, tag);
    b
}

#[cfg(test)]
mod tests {
    #![allow(clippy::many_single_char_names, reason = "two saves and a merge")]
    use super::*;

    fn blank() -> Vec<u8> {
        test_save(0, 0)
    }

    fn area(l: usize, a: usize, f: usize) -> usize {
        LEVELS + l * LEVEL_STRIDE + a * LEVEL_AREA_STRIDE + f
    }

    #[test]
    fn validation_rejects_other_layouts() {
        assert!(validate(&blank()).is_ok());
        assert!(validate(&blank()[..LEN - 1]).is_err(), "short");
        let mut b = blank();
        b[0] = b'X';
        assert!(validate(&b).is_err(), "magic");
        let mut b = blank();
        put_u32(&mut b, 8, 0x2010_0101);
        assert!(validate(&b).is_err(), "version");
        let mut b = blank();
        put_u32(&mut b, INVENTORY + 3 * INVENTORY_STRIDE, 9);
        assert!(validate(&b).is_err(), "inventory order");
        assert!(merge(&b, &blank()).is_err());
    }

    #[test]
    fn currencies_and_stats_take_the_higher() {
        let (mut a, mut b) = (blank(), blank());
        put_u32(&mut a, BOLTS, 15_399);
        put_u32(&mut b, BOLTS, 99_999);
        put_u32(&mut a, HERO_XP, 5000);
        put_u32(&mut b, HERO_XP, 3292);
        put_u32(&mut a, PLAY_MINUTES, 2064.4f32.to_bits());
        put_u32(&mut b, PLAY_MINUTES, 900.0f32.to_bits());
        let m = merge(&a, &b).unwrap();
        assert_eq!(u32_at(&m.bytes, BOLTS), 99_999);
        assert_eq!(u32_at(&m.bytes, HERO_XP), 5000);
        assert!((f32_at(&m.bytes, PLAY_MINUTES) - 2064.4).abs() < 0.01);
        assert!(!m.base_is_theirs);
        assert!(m.notes.iter().any(|n| n.starts_with("bolts: 99999")));
    }

    #[test]
    fn the_furthest_story_is_the_base() {
        let (mut a, mut b) = (blank(), blank());
        put_u32(&mut a, STORY_TAG, 1962);
        put_u32(&mut b, STORY_TAG, 2400);
        put_u64(&mut b, HERO_FLAGS, 0xFF);
        put_u32(&mut b, area(5, 0, 0x20), 7); // a field the merge doesn't map
        put_u32(&mut a, BOLTS, 50_000);
        let m = merge(&a, &b).unwrap();
        assert!(m.base_is_theirs);
        assert_eq!(u32_at(&m.bytes, STORY_TAG), 2400);
        assert_eq!(
            u64_at(&m.bytes, HERO_FLAGS),
            0xFF,
            "story flags from the base"
        );
        assert_eq!(
            u32_at(&m.bytes, area(5, 0, 0x20)),
            7,
            "unmapped bytes from the base"
        );
        assert_eq!(u32_at(&m.bytes, BOLTS), 50_000, "but the other's bolts");
        // Equal tags: more story flags wins, then objects, then minutes.
        let (mut c, mut d) = (blank(), blank());
        put_u64(&mut d, HERO_FLAGS + 8, 1);
        assert!(merge(&c, &d).unwrap().base_is_theirs);
        put_u64(&mut c, HERO_FLAGS, 3);
        assert!(!merge(&c, &d).unwrap().base_is_theirs);
    }

    #[test]
    fn weapons_union_and_level_up() {
        let (mut a, mut b) = (blank(), blank());
        let e = |i: usize| INVENTORY + i * INVENTORY_STRIDE;
        a[e(16) + INV_OWNED] = 1;
        a[e(16) + INV_LEVEL] = 1;
        put_u32(&mut a, e(16) + INV_XP, 405.5f32.to_bits());
        put_u32(&mut a, e(16) + INV_AMMO, 40.0f32.to_bits());
        b[e(16) + INV_OWNED] = 1;
        b[e(16) + INV_LEVEL] = 3;
        put_u32(&mut b, e(16) + INV_XP, 2000.0f32.to_bits());
        put_u32(&mut b, e(16) + INV_AMMO, 12.0f32.to_bits());
        b[e(9) + INV_OWNED] = 1;
        b[VENDOR_UNLOCKS + 9] = 2;
        let m = merge(&a, &b).unwrap().bytes;
        assert_eq!(m[e(16) + INV_LEVEL], 3);
        assert!((f32_at(&m, e(16) + INV_XP) - 2000.0).abs() < 0.01);
        assert!((f32_at(&m, e(16) + INV_AMMO) - 40.0).abs() < 0.01);
        assert_eq!(m[e(9) + INV_OWNED], 1, "a weapon only the other copy has");
        assert_eq!(m[VENDOR_UNLOCKS + 9], 2);
        assert_eq!(m[e(3) + INV_OWNED], 0);
    }

    #[test]
    fn corrupt_counts_and_levels_neither_wrap_nor_panic() {
        let (mut a, mut b) = (blank(), blank());
        let e = INVENTORY + 5 * INVENTORY_STRIDE;
        a[e + INV_OWNED] = 1;
        b[e + INV_OWNED] = 1;
        b[e + INV_LEVEL] = 255;
        for l in 0..2 {
            put_u32(&mut a, area(l, 0, AREA_ZONI), u32::MAX);
            put_u32(&mut b, area(l, 1, AREA_ZONI), u32::MAX);
        }
        let m = merge(&a, &b).unwrap();
        assert_eq!(u32_at(&m.bytes, ZONI_TOTAL), u32::MAX);
        assert!(m.notes.iter().any(|n| n.contains("level 256 over 1")));
        assert!(dump(&m.bytes).contains("level 256"));
    }

    #[test]
    fn collectibles_come_with_their_objects() {
        let (mut a, mut b) = (blank(), blank());
        let bits = LEVELS + 4 * LEVEL_STRIDE + LEVEL_COLLECTED;
        put_u32(&mut a, area(4, 2, AREA_GOLD_BOLTS), 1);
        put_u64(&mut a, bits, 0b01);
        put_u32(&mut b, area(4, 2, AREA_GOLD_BOLTS), 1);
        put_u32(&mut b, area(4, 3, AREA_ZONI), 2);
        put_u32(&mut b, area(4, 5, AREA_PLANS), 1);
        put_u64(&mut b, bits, 0b11);
        put_u64(&mut b, bits + 8, 1 << 40);
        let m = merge(&a, &b).unwrap();
        let o = &m.bytes;
        assert_eq!(
            u32_at(o, area(4, 2, AREA_GOLD_BOLTS)),
            1,
            "the same gold bolt, once"
        );
        assert_eq!(u32_at(o, area(4, 3, AREA_ZONI)), 2);
        assert_eq!(u32_at(o, area(4, 5, AREA_PLANS)), 1);
        assert_eq!(u64_at(o, bits), 0b11);
        assert_eq!(u64_at(o, bits + 8), 1 << 40);
        assert_eq!(
            u32_at(o, ZONI_TOTAL),
            2,
            "the total covers the levels' Zoni"
        );
        assert!(!m.notes.iter().any(|n| n.contains("both copies")));
        // A level where the other copy gained nothing keeps the base's objects.
        let mut c = blank();
        put_u64(&mut c, bits, 0b100);
        let m = merge(&a, &c).unwrap();
        assert_eq!(u64_at(&m.bytes, bits), 0b01);
    }

    #[test]
    fn diverged_levels_are_reported() {
        let (mut a, mut b) = (blank(), blank());
        let bits = LEVELS + 2 * LEVEL_STRIDE + LEVEL_COLLECTED;
        put_u32(&mut a, area(2, 0, AREA_GOLD_BOLTS), 1);
        put_u64(&mut a, bits, 0b01);
        put_u32(&mut b, area(2, 0, AREA_GOLD_BOLTS), 1);
        put_u32(&mut b, area(2, 1, AREA_GOLD_BOLTS), 1);
        put_u64(&mut b, bits, 0b110);
        let m = merge(&a, &b).unwrap();
        assert_eq!(u64_at(&m.bytes, bits), 0b111);
        assert!(m.notes.iter().any(|n| n.contains("level 2: both copies")));
    }

    #[test]
    fn skill_points_and_the_cheat_mark_union() {
        let (mut a, mut b) = (blank(), blank());
        put_u64(&mut a, SKILL_POINTS, 0b0011);
        put_u64(&mut b, SKILL_POINTS, 0b1100);
        b[CHEAT_MARK] = 1;
        let m = merge(&a, &b).unwrap().bytes;
        assert_eq!(u64_at(&m, SKILL_POINTS), 0b1111);
        assert_eq!(m[CHEAT_MARK], 1, "a save cheats touched stays marked");
    }

    #[test]
    fn merging_is_idempotent_and_order_free() {
        let (mut a, mut b) = (blank(), blank());
        put_u32(&mut a, BOLTS, 10);
        put_u32(&mut b, BOLTS, 20);
        put_u32(&mut b, STORY_TAG, 5);
        put_u64(&mut a, SKILL_POINTS, 1);
        let ab = merge(&a, &b).unwrap().bytes;
        let ba = merge(&b, &a).unwrap().bytes;
        assert_eq!(ab, ba);
        assert_eq!(merge(&ab, &b).unwrap().bytes, ab);
        assert_eq!(merge(&ab, &ab).unwrap().notes.len(), 0);
    }

    #[test]
    fn a_negative_float_is_never_taken() {
        assert_eq!(max_bits(5, 0x8000_0001), 5);
        assert_eq!(max_bits(0x8000_0001, 5), 0x8000_0001);
        assert_eq!(max_bits(5, f32::NAN.to_bits()), 5);
        assert_eq!(
            max_bits(1.0f32.to_bits(), 2.0f32.to_bits()),
            2.0f32.to_bits()
        );
    }
}
