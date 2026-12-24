//! Long-range bullet weapons setting (`APH_LONG_RANGE_SHOTS`, default on).
//!
//! Raises bullet weapon range / projectile lifetime and auto-target search distance to a
//! large value for bullet weapons without modifying damage.
//!
//! # Verified addresses and offsets in A Crack in Time
//!
//! Confirmed from `crates/engine/src/acit`, `crates/engine/src/ds_weapons.rs` and
//! `games/acit/rust/acit-lift/src/bin/patch-lift.rs`:
//! - Weapon ID table (`WPN_*`, 0..=22): Constructo Pistol is ID `16` (A Crack in Time's
//!   pistol, equivalent to Tools of Destruction's Combustor); see [`is_bullet_weapon`] for
//!   every bullet weapon ID.
//! - Update 1.20 equipped weapon ID in guest RAM: `0x00E24E78` (`ds_weapons.rs`).
//! - Disc 1.00 weapon config lookup: `func_004672EC(weapon_id)` returns the weapon's
//!   config struct `cfg` (`acit/cheat_menu.rs`), with:
//!   - `cfg + 0x110 + 4 * level + 4`: `AutoAim` float, populated from
//!     `data/configs/weapon.csv` by `func_0008A75C` (disc 1.00) / `func_0008A7A0` (update
//!     1.20; `patch-lift` #34).
//!   - `cfg + 0x140 + 4 * level`: XP threshold to leave `level` (`acit/cheat_menu.rs`).
//!
//! # Unverified candidates (require local lifted C++ / `weapon.csv` / memory diff)
//!
//! Because lifted PPU sources (`games/acit/game/src/recomp/ppu_recomp_*.cpp`) and game
//! assets (`data/configs/weapon.csv`, `EBOOT.ELF`) are not committed to this repository,
//! the exact guest addresses for bullet range, projectile TTL and the auto-target query
//! could not be verified from source alone and are intentionally NOT hooked yet:
//!
//! 1. **Sibling `weapon.csv` stat-table setters around `func_0008A7A0` (1.20) / `func_0008A75C` (1.00):**
//!    - Search the local lift around `0x0008A000..0x0008B500` (and callers of the table
//!      that references `func_0008A7A0`) for the sibling float setters loading `Range`,
//!      `MaxRange`, `AutoTargetDist`, `ShotLife`, `Speed` / `TTL` columns from
//!      `data/configs/weapon.csv` into `cfg + 0x00..0x110` or `cfg + 0x168..`.
//!    - Confirm in a memory diff (`APH_RAMDUMP` + `ramdiff`) by inspecting the Constructo
//!      Pistol (`id = 16`) and Plasma Striker (`id = 8`) `cfg` structs around the `AutoAim`
//!      slot recorded by `[aim] AutoAim @<ea>`: the Plasma Striker's range/target distance
//!      float will be much larger than the Constructo Pistol's at the same struct offset,
//!      while damage floats sit in their own per-level array (distinct from range).
//! 2. **Projectile lifetime / max travel distance update:**
//!    - Take two `APH_RAMDUMP` snapshots while a Constructo Pistol shot is mid-flight
//!      (e.g. 5 frames apart) and diff with `ramdiff` for a live float decreasing linearly
//!      toward `0.0` (TTL) or increasing toward the pistol's max range, then trace its
//!      writer in the local lift (`ppu_recomp_*.cpp`).
//! 3. **Auto-target search radius query:**
//!    - Search callers/readers of `cfg + 0x110` (the `AutoAim` array) in the local lift
//!      (`rg "0x110\b"` near `0x0008A7A0` readers): the target acquisition function reads
//!      both `AutoAim` and the weapon's max target distance (or a shared fallback constant
//!      for non-sniper weapons) before filtering enemy mobys by squared distance.
//!
//! Once those addresses are confirmed against the local 1.20 lift, hook them in
//! `patch-lift.rs` through [`aph_long_range_scale_range`], [`aph_long_range_scale_lifetime`]
//! and [`aph_long_range_scale_target_dist`] below so bullet weapons get extended range and
//! auto-target distance while damage stays unchanged.

use std::sync::atomic::{AtomicI32, Ordering};

/// Range multiplier when Long-range shots is on.
pub const RANGE_MULTIPLIER: f32 = 4.0;
/// Floor for extended bullet range / max travel distance (world units / metres).
pub const MIN_BULLET_RANGE: f32 = 250.0;
/// Floor for extended auto-target search distance for bullet weapons (world units / metres).
pub const MIN_TARGET_DIST: f32 = 250.0;
/// Floor for extended projectile lifetime / TTL (seconds) when scaled.
pub const MIN_PROJECTILE_TTL: f32 = 4.0;

const UNINIT: i32 = -1;
static ENABLED: AtomicI32 = AtomicI32::new(UNINIT);

/// Parses `APH_LONG_RANGE_SHOTS`: default on (`true`); `"0"`, `"off"` or `"false"` is off.
pub fn enabled_from(setting: Option<&str>) -> bool {
    let Some(s) = setting.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    !(s == "0" || s.eq_ignore_ascii_case("off") || s.eq_ignore_ascii_case("false"))
}

/// Whether `weapon_id` (the game's `WPN_*` index, see `ds_weapons.rs`) is a bullet /
/// direct-fire projectile weapon affected by Long-range shots.
///
/// Excludes melee (Omniwrench), gadgets (Swingshot, Hoverboots, Omnisoaker, Time Bomb),
/// thrown/placed explosives and deployables (Mr. Zurkon, Groovitron, Chimp-o-Matic,
/// Cryomine, Tesla Spikes, Constructo Bomb, Dynamo of Doom, Rift Inducer), and short-range
/// wave/beam weapons (Sonic Eruptor, Spiral of Death).
pub const fn is_bullet_weapon(weapon_id: u32) -> bool {
    matches!(
        weapon_id,
        3   // Buzz Blades
        | 4 // Negotiator (direct projectile)
        | 8 // Plasma Striker
        | 14 // RYNO V
        | 16 // Constructo Pistol (ACiT's pistol)
        | 18 // Constructo Shotgun
    )
}

/// Raises a bullet weapon's max range without touching damage or invalid/non-positive values.
pub fn extended_range(game_range: f32, weapon_id: u32, enabled: bool) -> f32 {
    if !enabled || !is_bullet_weapon(weapon_id) || !game_range.is_finite() || game_range <= 0.0 {
        return game_range;
    }
    (game_range * RANGE_MULTIPLIER).max(MIN_BULLET_RANGE)
}

/// Raises a bullet projectile's lifetime / TTL so shots do not expire mid-air at long range.
pub fn extended_lifetime(game_ttl: f32, weapon_id: u32, enabled: bool) -> f32 {
    if !enabled || !is_bullet_weapon(weapon_id) || !game_ttl.is_finite() || game_ttl <= 0.0 {
        return game_ttl;
    }
    (game_ttl * RANGE_MULTIPLIER).max(MIN_PROJECTILE_TTL)
}

/// Raises the auto-target search distance for bullet weapons so lock-on finds far enemies.
pub fn extended_target_dist(game_dist: f32, weapon_id: u32, enabled: bool) -> f32 {
    if !enabled || !is_bullet_weapon(weapon_id) || !game_dist.is_finite() || game_dist <= 0.0 {
        return game_dist;
    }
    (game_dist * RANGE_MULTIPLIER).max(MIN_TARGET_DIST)
}

fn init_enabled() -> bool {
    let cur = ENABLED.load(Ordering::Acquire);
    if cur != UNINIT {
        return cur != 0;
    }
    let val = i32::from(enabled_from(
        std::env::var("APH_LONG_RANGE_SHOTS").ok().as_deref(),
    ));
    let _ = ENABLED.compare_exchange(UNINIT, val, Ordering::Release, Ordering::Relaxed);
    ENABLED.load(Ordering::Acquire) != 0
}

/// Current live Long-range shots state (`true` = On by default).
pub fn is_enabled() -> bool {
    init_enabled()
}

/// Updates the live Long-range shots state (e.g. from the in-game Settings menu).
pub fn set_enabled(on: bool) {
    ENABLED.store(i32::from(on), Ordering::Release);
}

/// C ABI: returns 1 when Long-range shots is on, 0 when off.
#[unsafe(no_mangle)]
pub extern "C" fn aph_long_range_shots_enabled() -> i32 {
    i32::from(is_enabled())
}

/// C ABI: sets Long-range shots on (non-zero) or off (0).
#[unsafe(no_mangle)]
pub extern "C" fn aph_long_range_shots_set(on: i32) {
    set_enabled(on != 0);
}

/// C ABI hook ready for the confirmed bullet range setter/reader.
#[unsafe(no_mangle)]
pub extern "C" fn aph_long_range_scale_range(game_range: f32, weapon_id: u32) -> f32 {
    extended_range(game_range, weapon_id, is_enabled())
}

/// C ABI hook ready for the confirmed projectile lifetime / TTL setter/reader.
#[unsafe(no_mangle)]
pub extern "C" fn aph_long_range_scale_lifetime(game_ttl: f32, weapon_id: u32) -> f32 {
    extended_lifetime(game_ttl, weapon_id, is_enabled())
}

/// C ABI hook ready for the confirmed auto-target max search distance query.
#[unsafe(no_mangle)]
pub extern "C" fn aph_long_range_scale_target_dist(game_dist: f32, weapon_id: u32) -> f32 {
    extended_target_dist(game_dist, weapon_id, is_enabled())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_on_and_zero_turns_it_off() {
        assert!(enabled_from(None));
        assert!(enabled_from(Some("")));
        assert!(enabled_from(Some("1")));
        assert!(enabled_from(Some("on")));
        assert!(!enabled_from(Some("0")));
        assert!(!enabled_from(Some("off")));
        assert!(!enabled_from(Some("FALSE")));
    }

    #[test]
    fn bullet_weapons_are_classified_without_melee_or_gadgets() {
        assert!(is_bullet_weapon(16), "Constructo Pistol");
        assert!(is_bullet_weapon(3), "Buzz Blades");
        assert!(is_bullet_weapon(8), "Plasma Striker");
        assert!(is_bullet_weapon(14), "RYNO V");
        assert!(is_bullet_weapon(18), "Constructo Shotgun");
        assert!(!is_bullet_weapon(0), "Omniwrench");
        assert!(!is_bullet_weapon(2), "Mr. Zurkon");
        assert!(!is_bullet_weapon(12), "Groovitron");
        assert!(!is_bullet_weapon(19), "Swingshot");
        assert!(!is_bullet_weapon(21), "Hoverboots");
    }

    #[test]
    fn scaling_raises_bullet_range_and_leaves_off_or_non_bullets_alone() {
        // Constructo Pistol (id 16): 40 m range -> 250 m floor; 100 m -> 400 m.
        assert_eq!(extended_range(40.0, 16, true), MIN_BULLET_RANGE);
        assert_eq!(extended_range(100.0, 16, true), 400.0);
        assert_eq!(extended_range(40.0, 16, false), 40.0);
        // Non-bullet weapon (Omniwrench) stays untouched.
        assert_eq!(extended_range(10.0, 0, true), 10.0);
        // Lifetime and auto-target search distance.
        assert_eq!(extended_lifetime(0.8, 16, true), MIN_PROJECTILE_TTL);
        assert_eq!(extended_lifetime(1.5, 16, true), 6.0);
        assert_eq!(extended_target_dist(35.0, 16, true), MIN_TARGET_DIST);
        // Non-finite or non-positive values are never corrupted.
        assert_eq!(extended_range(0.0, 16, true), 0.0);
        assert_eq!(extended_range(-5.0, 16, true), -5.0);
        assert!(extended_range(f32::NAN, 16, true).is_nan());
    }
}
