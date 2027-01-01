//! A "warp": the same plaintext `GAME.SAV`, made to say it was saved in another level, so one
//! late-game save gives a test save for every planet and space sector.
//!
//! The save stores the level it was made in as the game's level enum value at `SAVE_LEVEL`
//! (`set_save_level`, 1.00 `0x0021A9EC`; docs/save-format.md). The enum is the executable's
//! `LEVEL_*` name table (1.00 data at `0xA54508`, in this order). Every level has its own
//! record with its own checkpoint (`LEVEL_CHECKPOINT`), which a save from late in the game
//! holds for every level, so nothing else has to change. The file has no checksum, so the edit
//! is the whole job. `PARAM.SFO`'s text (title, place) is only what the PS3 menu shows.

use crate::acit::{
    CURRENT_ITEM, INV_AMMO, INV_OWNED, INVENTORY, INVENTORY_STRIDE, SAVE_LEVEL, f32_at, put_u32,
    u32_at, validate,
};
use crate::testsave::{Place, TestSaves};

/// The playable levels, by enum value (`LEVEL_NONE` is 0, `LEVEL_FRONTEND` 22).
pub const LEVELS: [(&str, &str); 21] = [
    ("great-clock-a", "Great Clock A"),
    ("zolar-forest", "Zolar Forest"),
    ("space-sector-1", "Space Sector 1"),
    ("galacton-ship", "Vorselon's ship"),
    ("great-clock-b", "Great Clock B"),
    ("space-sector-2", "Space Sector 2"),
    ("molonoth", "Molonoth"),
    ("axiom-city", "Axiom City"),
    ("great-clock-c", "Great Clock C"),
    ("space-sector-3", "Space Sector 3"),
    ("krell-canyon", "Krell Canyon"),
    ("agorian-arena", "Agorian arena"),
    ("tombli", "Tombli"),
    ("great-clock-d", "Great Clock D"),
    ("space-sector-4", "Space Sector 4"),
    ("valkyrie-fleet", "Valkyrie fleet"),
    ("nefarious-station", "Nefarious space station"),
    ("space-sector-5", "Space Sector 5 (Corvus)"),
    ("gimlick", "Gimlick"),
    ("great-clock-e", "Great Clock E"),
    ("museum", "Insomniac Museum"),
];

/// Level enum value from a number (1 to 21) or a slug from `LEVELS`.
#[must_use]
pub fn level_index(arg: &str) -> Option<u32> {
    if let Ok(n) = arg.parse::<u32>() {
        return (1..=21).contains(&n).then_some(n);
    }
    LEVELS
        .iter()
        .position(|(slug, _)| *slug == arg)
        .and_then(|i| u32::try_from(i + 1).ok())
}

/// The level the save says it was made in.
#[must_use]
pub const fn save_level(b: &[u8]) -> u32 {
    u32_at(b, SAVE_LEVEL)
}

/// Makes `b` say it was made in `level` (1 to 21).
///
/// # Errors
/// Not a mapped save, or a level that isn't playable.
pub fn warp(b: &mut [u8], level: u32) -> Result<(), String> {
    validate(b).map_err(|e| e.to_string())?;
    if !(1..=21).contains(&level) {
        return Err(format!("level {level} is not a playable level (1 to 21)"));
    }
    put_u32(b, SAVE_LEVEL, level);
    Ok(())
}

/// A Crack in Time's test saves ([`crate::testsave`]): one per level, each at the checkpoint the
/// base save has there. The base must be a late one, because only the level is changed.
pub struct Acit;

impl TestSaves for Acit {
    fn name(&self) -> &'static str {
        "acit"
    }

    fn check(&self, save: &[u8]) -> Result<(), String> {
        validate(save).map_err(|e| e.to_string())
    }

    fn dump(&self, save: &[u8]) -> String {
        crate::acit::dump(save)
    }

    fn places(&self) -> Vec<Place> {
        (1..)
            .zip(LEVELS)
            .map(|(level, (level_slug, level_name))| Place {
                level,
                level_slug,
                level_name,
                area: "",
            })
            .collect()
    }

    fn make(&self, save: &mut [u8], place: &Place) -> Result<Vec<String>, String> {
        warp(save, place.level)?;
        Ok(vec![format!("save level {}", place.level)])
    }
}

/// The weapons, by item id: 1 (Clank's time bomb) to 18 (Constructo Shotgun); 0 is the wrench
/// and 19 up are gadgets (`ds_weapons.rs` names them).
const WEAPONS: std::ops::RangeInclusive<usize> = 1..=18;

/// Arms a test save, for capturing weapon fire from the mostly empty warp saves.
///
/// Every owned weapon gets at least `ammo` (the inventory entry's `+0x8`, the float the game
/// reads and spends; the game caps it at the weapon's capacity as it fires), and with `hold`
/// that item is the one in hand when the save loads.
///
/// # Errors
/// Not a mapped save, or `hold` is not an owned weapon.
pub fn arm(b: &mut [u8], ammo: f32, hold: Option<u32>) -> Result<(), String> {
    validate(b).map_err(|e| e.to_string())?;
    if !ammo.is_finite() || ammo < 0.0 {
        return Err(format!("{ammo}: ammo must be a finite number, 0 or more"));
    }
    // Checked before any change, so an error leaves the save as it was.
    if let Some(id) = hold {
        let i = usize::try_from(id).map_err(|e| e.to_string())?;
        if !WEAPONS.contains(&i) || b[INVENTORY + i * INVENTORY_STRIDE + INV_OWNED] == 0 {
            return Err(format!("item {id} is not an owned weapon"));
        }
    }
    for id in WEAPONS {
        let e = INVENTORY + id * INVENTORY_STRIDE;
        if b[e + INV_OWNED] != 0 && f32_at(b, e + INV_AMMO) < ammo {
            b[e + INV_AMMO..e + INV_AMMO + 4].copy_from_slice(&ammo.to_be_bytes());
        }
    }
    if let Some(id) = hold {
        // Already in hand: the previous item stays as it was.
        let now = u32_at(b, CURRENT_ITEM);
        if now != id {
            put_u32(b, CURRENT_ITEM + 4, now);
            put_u32(b, CURRENT_ITEM, id);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acit::{LEN, test_save};

    #[test]
    fn arm_refuses_bad_ammo_and_keeps_the_previous_item_when_already_held() {
        let mut b = test_save(100, 1962);
        let e = |id: usize| INVENTORY + id * INVENTORY_STRIDE;
        b[e(4) + INV_OWNED] = 1;
        put_u32(&mut b, CURRENT_ITEM, 4);
        put_u32(&mut b, CURRENT_ITEM + 4, 7);
        for bad in [f32::NAN, f32::INFINITY, -1.0] {
            let before = b.clone();
            assert!(arm(&mut b, bad, None).is_err());
            assert_eq!(b, before, "an error changes nothing");
        }
        let before = b.clone();
        assert!(arm(&mut b, 150.0, Some(5)).is_err(), "not owned");
        assert_eq!(b, before, "an error changes nothing");
        arm(&mut b, 150.0, Some(4)).unwrap();
        assert_eq!(u32_at(&b, CURRENT_ITEM), 4);
        assert_eq!(u32_at(&b, CURRENT_ITEM + 4), 7, "previous item kept");
    }

    #[test]
    fn arm_fills_owned_weapons_and_puts_one_in_hand() {
        let mut b = test_save(100, 1962);
        let e = |id: usize| INVENTORY + id * INVENTORY_STRIDE;
        b[e(4) + INV_OWNED] = 1;
        b[e(6) + INV_OWNED] = 1;
        b[e(6) + INV_AMMO..e(6) + INV_AMMO + 4].copy_from_slice(&500f32.to_be_bytes());
        put_u32(&mut b, CURRENT_ITEM, 3);
        arm(&mut b, 150.0, Some(4)).unwrap();
        assert!((f32_at(&b, e(4) + INV_AMMO) - 150.0).abs() < f32::EPSILON);
        assert!(
            (f32_at(&b, e(6) + INV_AMMO) - 500.0).abs() < f32::EPSILON,
            "more is kept"
        );
        assert!(
            f32_at(&b, e(5) + INV_AMMO).abs() < f32::EPSILON,
            "not owned: untouched"
        );
        assert_eq!(u32_at(&b, CURRENT_ITEM), 4);
        assert_eq!(u32_at(&b, CURRENT_ITEM + 4), 3);
        assert!(arm(&mut b, 1.0, Some(5)).is_err());
        assert!(arm(&mut b, 1.0, Some(19)).is_err());
        assert_eq!(b.len(), LEN);
    }

    #[test]
    fn slugs_and_numbers_name_the_same_levels() {
        assert_eq!(level_index("zolar-forest"), Some(2));
        assert_eq!(level_index("galacton-ship"), Some(4));
        assert_eq!(level_index("nefarious-station"), Some(17));
        assert_eq!(level_index("space-sector-5"), Some(18));
        assert_eq!(level_index("museum"), Some(21));
        assert_eq!(level_index("17"), Some(17));
        assert_eq!(level_index("0"), None);
        assert_eq!(level_index("22"), None);
        assert_eq!(level_index("mars"), None);
    }

    #[test]
    fn warp_changes_only_the_level() {
        let mut b = test_save(1234, 1962);
        put_u32(&mut b, SAVE_LEVEL, 2);
        let before = b.clone();
        warp(&mut b, 17).unwrap();
        assert_eq!(save_level(&b), 17);
        assert_eq!(b.len(), LEN);
        let diff: Vec<_> = (0..LEN).filter(|&i| b[i] != before[i]).collect();
        assert_eq!(diff, vec![SAVE_LEVEL + 3], "one byte, 2 to 17");
    }

    #[test]
    fn a_test_save_set_is_what_acit_warp_makes() {
        let base = test_save(1234, 1962);
        let made = crate::testsave::make_all(&Acit, &base, None).unwrap();
        assert_eq!(made.len(), LEVELS.len());
        assert_eq!(made[16].place.folder(), "warp-17-nefarious-station");
        for (n, m) in (1..).zip(&made) {
            let mut b = base.clone();
            warp(&mut b, n).unwrap();
            assert_eq!(m.bytes, b);
        }
    }

    #[test]
    fn warp_refuses_what_is_not_a_save_or_a_level() {
        let mut b = test_save(0, 0);
        assert!(warp(&mut b, 0).is_err());
        assert!(warp(&mut b, 22).is_err());
        let mut enc = vec![0x5Au8; LEN];
        assert!(
            warp(&mut enc, 5).is_err(),
            "encrypted save has no IGSD header"
        );
        let mut short = test_save(0, 0);
        short.pop();
        assert!(warp(&mut short, 5).is_err());
    }
}
