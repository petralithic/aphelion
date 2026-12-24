//! Cheats backend for A Crack in Time (`APH_CHEATS=1`, Settings > Cheats).
//!
//! Operates on the live player record (`GAME.SAV` in memory: `0x00E248E0` on disc 1.00,
//! `0x00E24A60` on update 1.20) using only offsets verified in `docs/save-format.md`,
//! `crates/savesync/src/acit.rs` and `crates/engine/src/acit`:
//!
//! - `+0x10`: 23 inventory entries of `0x18` bytes (`+0x0` id, `+0x4` f32 XP, `+0x8` f32 ammo,
//!   `+0x15` u8 owned, `+0x16` u8 level from 0).
//! - `+0x5D0 + 4 * skin` (`skin` in `0..8`): skin unlock words (`1` for skins 0..6, `2` for
//!   skin 7 Captain Ratchet; `acit/bonuses.rs`).
//! - `+0x600`: 23 level records × `0x6C8` bytes, each starting with 12 areas × `0x2C` bytes:
//!   `+0xC` gold bolts (`num_gold_bolts_collected`), `+0x10` Zoni (`level_num_zoni_collected`),
//!   `+0x18` RYNO holo-plans (`num_collected_ryno`).
//! - `+0xA4F8`: 23 × u8 vendor weapon unlocks (`unlock_weapon`: `2` unlocked).
//! - `+0xA50F`: 23 × u8 vendor seen bytes (`1`).
//! - `+0xE0E0`: u64 skill points bitmask (`is_skillpoint_done`; 60 skill points in ACiT).
//! - `+0x11D24`: u32 global Zoni counter (`global_num_zoni_collected` / `set_global_zoni_collected`).
//!
//! ## Unconfirmed offsets (left untouched until confirmed in lifted code / `ramdiff`)
//!
//! - **Extras > Cheats unlock/toggle flags** (and Extras > Art / Challenge Mode unlock flags):
//!   not mapped in `docs/save-format.md`; confirm by opening Extras > Cheats and running
//!   `APH_RAMDUMP` + `ramdiff` before/after unlocking or toggling an in-game cheat, and by
//!   inspecting the Extras menu builder next to `func_004A4E3C` (`Skins` list) in
//!   `out/BCUS98124-1.20/recomp`.
//! - **Constructo mod & colour unlock bitmasks**: `docs/save-format.md` notes no Lua accessor was
//!   found yet (`0x238..0x3BF` RGBA tables and `0x440`/`0x4AC`/`0x518` `3 × 27 × u32` item flags
//!   are candidates); confirm with `APH_RAMDUMP` + `ramdiff` while collecting a Constructo mod
//!   and changing Constructo colours.

/// Player record buffer length (`GAME.SAV` size, `docs/save-format.md`).
pub const PLAYER_RECORD_LEN: usize = 0x227F0;

pub const OFF_INVENTORY: usize = 0x10;
pub const INVENTORY_ENTRIES: usize = 0x17;
pub const INVENTORY_STRIDE: usize = 0x18;
pub const INV_ID: usize = 0x0;
pub const INV_AMMO: usize = 0x8;
pub const INV_OWNED: usize = 0x15;

pub const OFF_SKINS: usize = 0x5D0;
pub const SKIN_COUNT: usize = 8;

pub const OFF_LEVELS: usize = 0x600;
pub const LEVEL_COUNT: usize = 23;
pub const LEVEL_STRIDE: usize = 0x6C8;
pub const AREA_COUNT: usize = 12;
pub const AREA_STRIDE: usize = 0x2C;
pub const AREA_GOLD_BOLTS: usize = 0xC;
pub const AREA_ZONI: usize = 0x10;
pub const AREA_HOLO_PLANS: usize = 0x18;

pub const OFF_VENDOR_UNLOCKS: usize = 0xA4F8;
pub const OFF_VENDOR_SEEN: usize = 0xA50F;
pub const OFF_SKILL_POINTS: usize = 0xE0E0;
pub const OFF_ZONI_TOTAL: usize = 0x11D24;

/// Maximum collectibles in A Crack in Time.
pub const MAX_GOLD_BOLTS: u32 = 40;
pub const MAX_ZONI: u32 = 40;
pub const MAX_HOLO_PLANS: u32 = 10;
pub const MAX_SKILL_POINTS: u32 = 60;

/// Weapon id for the RYNO V (`crates/engine/src/ds_weapons.rs`).
pub const WEAPON_RYNO: u32 = 14;
/// Constructo weapon ids (Pistol, Bomb, Shotgun).
pub const CONSTRUCTO_WEAPONS: [u32; 3] = [16, 17, 18];

/// Every combat weapon id in `ds_weapons.rs::BY_ID` (excludes Omniwrench `0`, Clank's Time Bomb
/// `1`, gadgets `19..=21` and Booper `22`), including the RYNO V (`14`) and all three Constructo
/// weapons (`16, 17, 18`).
pub const COMBAT_WEAPONS: [u32; 17] = [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18];

/// Extended cheat command ids shared with `crates/engine/src/acit` and Perihelion's
/// `rsx_host_ui.h` (chosen above the existing `RSX_CHEAT_*` range 0..=5).
pub mod cmd {
    pub const UNLOCK_EXTRAS: i32 = 100;
    pub const ALL_WEAPONS: i32 = 101;
    pub const SET_ZONI: i32 = 102;
    pub const SET_GOLD_BOLTS: i32 = 103;
    pub const SET_HOLO_PLANS: i32 = 104;
    pub const SET_SKILL_POINTS: i32 = 105;
    pub const COLLECT_ALL: i32 = 106;
}

fn read_be32(buf: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn write_be32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_be_bytes());
}

fn write_be64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_be_bytes());
}

fn read_be64(buf: &[u8], off: usize) -> u64 {
    u64::from_be_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

/// Unlocks all 8 skins in the player record (`+0x5D0 + 4 * skin`).
///
/// Skins `0..=6` take unlock value `1`; skin `7` (Captain Ratchet) takes `2` (`acit/bonuses.rs`).
/// Existing non-zero unlock values are preserved so unlock notifications aren't re-triggered.
/// Returns how many skin slots changed.
pub fn unlock_all_skins(player: &mut [u8]) -> u32 {
    if player.len() < OFF_SKINS + SKIN_COUNT * 4 {
        return 0;
    }
    let mut changed = 0;
    for skin in 0..SKIN_COUNT {
        let off = OFF_SKINS + skin * 4;
        if read_be32(player, off) == 0 {
            let val = if skin == 7 { 2 } else { 1 };
            write_be32(player, off, val);
            changed += 1;
        }
    }
    changed
}

/// Marks every combat weapon (including RYNO V and Constructo Pistol/Bomb/Shotgun) as unlocked and
/// seen in the vendor table (`+0xA4F8` = `2`, `+0xA50F` = `1`).
pub fn unlock_vendor_weapons(player: &mut [u8]) -> u32 {
    if player.len() < OFF_VENDOR_SEEN + INVENTORY_ENTRIES {
        return 0;
    }
    let mut changed = 0;
    for id in COMBAT_WEAPONS {
        let i = id as usize;
        if player[OFF_VENDOR_UNLOCKS + i] < 2 {
            player[OFF_VENDOR_UNLOCKS + i] = 2;
            changed += 1;
        }
        if player[OFF_VENDOR_SEEN + i] == 0 {
            player[OFF_VENDOR_SEEN + i] = 1;
        }
    }
    changed
}

/// Marks a weapon slot as owned in the player inventory (`+0x10 + id * 0x18`), preserving its
/// existing XP/level/ammo if already owned.
pub fn ensure_weapon_owned(player: &mut [u8], weapon_id: u32) -> bool {
    let id = weapon_id as usize;
    let base = OFF_INVENTORY + id * INVENTORY_STRIDE;
    if id >= INVENTORY_ENTRIES || player.len() < base + INVENTORY_STRIDE {
        return false;
    }
    write_be32(player, base + INV_ID, weapon_id);
    if player[base + INV_OWNED] == 0 {
        player[base + INV_OWNED] = 1;
        return true;
    }
    false
}

/// Sets the skill-points bitmask (`+0xE0E0`) so at least `count` skill points (clamped to
/// `0..=60`) are marked complete. Setting `count == 0` clears no bits if `exact == false`; when
/// `exact == true`, sets the exact low `count` bits.
pub fn set_skill_points(player: &mut [u8], count: u32, exact: bool) -> u32 {
    if player.len() < OFF_SKILL_POINTS + 8 {
        return 0;
    }
    let want = count.min(MAX_SKILL_POINTS);
    let mask = if want == 0 {
        0u64
    } else if want >= 64 {
        u64::MAX
    } else {
        (1u64 << want) - 1
    };
    let next = if exact {
        mask
    } else {
        let cur = read_be64(player, OFF_SKILL_POINTS);
        let mut combined = cur;
        let mut have = combined.count_ones();
        let mut bit = 0u32;
        while have < want && bit < MAX_SKILL_POINTS {
            if combined & (1u64 << bit) == 0 {
                combined |= 1u64 << bit;
                have += 1;
            }
            bit += 1;
        }
        combined
    };
    write_be64(player, OFF_SKILL_POINTS, next);
    next.count_ones()
}

/// Sums an area collectible field (`AREA_GOLD_BOLTS`, `AREA_ZONI`, or `AREA_HOLO_PLANS`) across
/// all 23 levels × 12 areas, matching `num_gold_bolts_collected` / `num_collected_ryno`.
#[must_use]
pub fn sum_area_collectible(player: &[u8], area_field_off: usize) -> u32 {
    let end = OFF_LEVELS + LEVEL_COUNT * LEVEL_STRIDE;
    if player.len() < end || area_field_off + 4 > AREA_STRIDE {
        return 0;
    }
    let mut total = 0u32;
    for level in 0..LEVEL_COUNT {
        let lb = OFF_LEVELS + level * LEVEL_STRIDE;
        for area in 0..AREA_COUNT {
            total =
                total.saturating_add(read_be32(player, lb + area * AREA_STRIDE + area_field_off));
        }
    }
    total
}

/// Adjusts an area collectible counter so the game-wide sum equals `target` (never lowering any
/// already-collected area unless `target` is below the current sum).
///
/// The delta is placed in `anchor_level` area 0 (`level 2` = Zolar Forest, the first Ratchet
/// planet) so `num_gold_bolts_collected` / `num_collected_ryno` read the exact requested total.
pub fn set_area_collectible_total(
    player: &mut [u8],
    area_field_off: usize,
    target: u32,
    anchor_level: usize,
) -> u32 {
    let end = OFF_LEVELS + LEVEL_COUNT * LEVEL_STRIDE;
    if player.len() < end || area_field_off + 4 > AREA_STRIDE || anchor_level >= LEVEL_COUNT {
        return 0;
    }
    let cur = sum_area_collectible(player, area_field_off);
    if target >= cur {
        let add = target - cur;
        let off = OFF_LEVELS + anchor_level * LEVEL_STRIDE + area_field_off;
        write_be32(player, off, read_be32(player, off).saturating_add(add));
        return target;
    }
    // Lowering below current sum: trim from levels starting at the anchor, then other levels.
    let mut rem = cur - target;
    for level in
        std::iter::once(anchor_level).chain((0..LEVEL_COUNT).filter(|&l| l != anchor_level))
    {
        if rem == 0 {
            break;
        }
        let lb = OFF_LEVELS + level * LEVEL_STRIDE;
        for area in 0..AREA_COUNT {
            if rem == 0 {
                break;
            }
            let off = lb + area * AREA_STRIDE + area_field_off;
            let v = read_be32(player, off);
            let take = v.min(rem);
            if take > 0 {
                write_be32(player, off, v - take);
                rem -= take;
            }
        }
    }
    sum_area_collectible(player, area_field_off)
}

/// Sets the global Zoni counter (`+0x11D24`, clamped to `0..=40`).
/// Callers on the main thread should also invoke Lua `set_global_zoni_collected(n)` when a Lua
/// state is active so any cached script/HUD counter updates immediately.
pub fn set_zoni_total(player: &mut [u8], count: u32) -> u32 {
    if player.len() < OFF_ZONI_TOTAL + 4 {
        return 0;
    }
    let clamped = count.min(MAX_ZONI);
    write_be32(player, OFF_ZONI_TOTAL, clamped);
    clamped
}

/// Sets Gold Bolts total (clamped to `0..=40`), updating the level-area table summed by
/// `num_gold_bolts_collected`.
pub fn set_gold_bolts_total(player: &mut [u8], count: u32) -> u32 {
    set_area_collectible_total(player, AREA_GOLD_BOLTS, count.min(MAX_GOLD_BOLTS), 2)
}

/// Sets RYNO V Holo-Plans total (clamped to `0..=10`), updating the level-area table summed by
/// `num_collected_ryno`.
pub fn set_holo_plans_total(player: &mut [u8], count: u32) -> u32 {
    set_area_collectible_total(player, AREA_HOLO_PLANS, count.min(MAX_HOLO_PLANS), 2)
}

/// Summary of collectibles currently in the player record.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AphCollectibles {
    pub zoni: u32,
    pub gold_bolts: u32,
    pub holo_plans: u32,
    pub skill_points: u32,
}

/// Reads the current collectible totals from the player record.
#[must_use]
pub fn read_collectibles(player: &[u8]) -> AphCollectibles {
    if player.len() < PLAYER_RECORD_LEN {
        return AphCollectibles::default();
    }
    AphCollectibles {
        zoni: read_be32(player, OFF_ZONI_TOTAL),
        gold_bolts: sum_area_collectible(player, AREA_GOLD_BOLTS),
        holo_plans: sum_area_collectible(player, AREA_HOLO_PLANS),
        skill_points: read_be64(player, OFF_SKILL_POINTS).count_ones(),
    }
}

/// # Safety
/// `player_ptr` must be null or point to at least [`PLAYER_RECORD_LEN`] writable bytes in guest
/// memory, called on the main PPU thread.
unsafe fn player_slice_mut<'a>(player_ptr: *mut u8) -> Option<&'a mut [u8]> {
    if player_ptr.is_null() {
        return None;
    }
    // SAFETY: caller's contract.
    Some(unsafe { std::slice::from_raw_parts_mut(player_ptr, PLAYER_RECORD_LEN) })
}

/// Unlocks all confirmed Extras entries (all 8 skins, all 60 skill points, 40 gold bolts,
/// 40 Zoni, 10 holo-plans, and all vendor weapons).
///
/// # Safety
/// `player_ptr` must point to the writable live player record on the main PPU thread.
pub unsafe fn aph_cheats_unlock_extras(player_ptr: *mut u8) -> u32 {
    // SAFETY: caller's contract.
    let Some(p) = (unsafe { player_slice_mut(player_ptr) }) else {
        return 0;
    };
    let skins = unlock_all_skins(p);
    let _ = unlock_vendor_weapons(p);
    let _ = set_gold_bolts_total(p, MAX_GOLD_BOLTS);
    let _ = set_zoni_total(p, MAX_ZONI);
    let _ = set_holo_plans_total(p, MAX_HOLO_PLANS);
    let _ = set_skill_points(p, MAX_SKILL_POINTS, false);
    skins
}

/// Marks every combat weapon (including RYNO V and Constructo weapons) unlocked in the vendor
/// table and ensures all 10 RYNO holo-plans are collected.
///
/// # Safety
/// `player_ptr` must point to the writable live player record on the main PPU thread.
pub unsafe fn aph_cheats_prepare_all_weapons(player_ptr: *mut u8) -> u32 {
    // SAFETY: caller's contract.
    let Some(p) = (unsafe { player_slice_mut(player_ptr) }) else {
        return 0;
    };
    let _ = set_holo_plans_total(p, MAX_HOLO_PLANS);
    let unlocked = unlock_vendor_weapons(p);
    for id in COMBAT_WEAPONS {
        ensure_weapon_owned(p, id);
    }
    unlocked
}

/// Sets global Zoni count (`0..=40`) in the player record.
///
/// # Safety
/// `player_ptr` must point to the writable live player record on the main PPU thread.
pub unsafe fn aph_cheats_set_zoni(player_ptr: *mut u8, count: u32) -> u32 {
    // SAFETY: caller's contract.
    let Some(p) = (unsafe { player_slice_mut(player_ptr) }) else {
        return 0;
    };
    set_zoni_total(p, count)
}

/// Sets Gold Bolts total (`0..=40`) in the player record.
///
/// # Safety
/// `player_ptr` must point to the writable live player record on the main PPU thread.
pub unsafe fn aph_cheats_set_gold_bolts(player_ptr: *mut u8, count: u32) -> u32 {
    // SAFETY: caller's contract.
    let Some(p) = (unsafe { player_slice_mut(player_ptr) }) else {
        return 0;
    };
    set_gold_bolts_total(p, count)
}

/// Sets RYNO V Holo-Plans total (`0..=10`) in the player record.
///
/// # Safety
/// `player_ptr` must point to the writable live player record on the main PPU thread.
pub unsafe fn aph_cheats_set_holo_plans(player_ptr: *mut u8, count: u32) -> u32 {
    // SAFETY: caller's contract.
    let Some(p) = (unsafe { player_slice_mut(player_ptr) }) else {
        return 0;
    };
    set_holo_plans_total(p, count)
}

/// Sets Skill Points completed count (`0..=60`) in the player record.
///
/// # Safety
/// `player_ptr` must point to the writable live player record on the main PPU thread.
pub unsafe fn aph_cheats_set_skill_points(player_ptr: *mut u8, count: u32) -> u32 {
    // SAFETY: caller's contract.
    let Some(p) = (unsafe { player_slice_mut(player_ptr) }) else {
        return 0;
    };
    set_skill_points(p, count, false)
}

/// Reads current collectible totals from the player record into `*out`.
///
/// # Safety
/// `player_ptr` must be null or point to [`PLAYER_RECORD_LEN`] readable bytes; `out` must be null
/// or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_cheats_collectibles(player_ptr: *const u8, out: *mut AphCollectibles) {
    if player_ptr.is_null() || out.is_null() {
        return;
    }
    // SAFETY: caller's contract.
    let slice = unsafe { std::slice::from_raw_parts(player_ptr, PLAYER_RECORD_LEN) };
    // SAFETY: caller's contract.
    unsafe { out.write(read_collectibles(slice)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlocks_all_skins_with_captain_ratchet_value_2() {
        let mut p = vec![0u8; PLAYER_RECORD_LEN];
        write_be32(&mut p, OFF_SKINS, 1); // None already unlocked
        assert_eq!(unlock_all_skins(&mut p), 7);
        for skin in 0..7 {
            assert_eq!(read_be32(&p, OFF_SKINS + skin * 4), 1);
        }
        assert_eq!(read_be32(&p, OFF_SKINS + 7 * 4), 2);
        assert_eq!(unlock_all_skins(&mut p), 0, "idempotent on second call");
    }

    #[test]
    fn unlocks_vendor_and_combat_weapons_including_constructo_and_ryno() {
        let mut p = vec![0u8; PLAYER_RECORD_LEN];
        assert_eq!(unlock_vendor_weapons(&mut p), COMBAT_WEAPONS.len() as u32);
        for id in CONSTRUCTO_WEAPONS {
            assert_eq!(p[OFF_VENDOR_UNLOCKS + id as usize], 2);
            assert_eq!(p[OFF_VENDOR_SEEN + id as usize], 1);
            assert!(ensure_weapon_owned(&mut p, id));
            assert_eq!(
                p[OFF_INVENTORY + id as usize * INVENTORY_STRIDE + INV_OWNED],
                1
            );
        }
        assert!(ensure_weapon_owned(&mut p, WEAPON_RYNO));
        assert!(!ensure_weapon_owned(&mut p, WEAPON_RYNO));
    }

    #[test]
    fn collectibles_and_skill_points_round_trip() {
        let mut p = vec![0u8; PLAYER_RECORD_LEN];
        // Pre-populate 3 gold bolts on level 7 area 1.
        write_be32(
            &mut p,
            OFF_LEVELS + 7 * LEVEL_STRIDE + AREA_STRIDE + AREA_GOLD_BOLTS,
            3,
        );
        assert_eq!(set_gold_bolts_total(&mut p, 15), 15);
        assert_eq!(sum_area_collectible(&p, AREA_GOLD_BOLTS), 15);
        assert_eq!(set_gold_bolts_total(&mut p, 99), MAX_GOLD_BOLTS);
        assert_eq!(sum_area_collectible(&p, AREA_GOLD_BOLTS), MAX_GOLD_BOLTS);
        assert_eq!(set_gold_bolts_total(&mut p, 2), 2);
        assert_eq!(sum_area_collectible(&p, AREA_GOLD_BOLTS), 2);

        assert_eq!(set_zoni_total(&mut p, 40), 40);
        assert_eq!(set_holo_plans_total(&mut p, 10), 10);
        assert_eq!(set_skill_points(&mut p, 60, false), 60);

        let c = read_collectibles(&p);
        assert_eq!(
            c,
            AphCollectibles {
                zoni: 40,
                gold_bolts: 2,
                holo_plans: 10,
                skill_points: 60,
            }
        );
    }
}
