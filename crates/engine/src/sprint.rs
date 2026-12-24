//! Sprint: holding L3 (Left Shift on keyboard, or double-tap-and-hold on the left touch stick)
//! scales Ratchet's on-foot ground movement speed while held.
//!
//! Setting: `APH_SPRINT` (default `"1.5"`, choices `"0"` Off, `"1.25"`, `"1.5"`, `"1.75"`, `"2"`).
//! Never applies in vehicles, the Aphelion ship (space sectors 3, 6, 10, 15, 18), cutscenes or
//! menus.
//!
//! Wiring into lifted code:
//! - The pad poll / main loop publishes live button & state flags via [`aph_sprint_set_input`].
//! - Once Ratchet's ground-speed left-stick read is hooked in `BCUS98124-1.20-hooks.json`, the
//!   lifted hook calls [`aph_sprint_scale`] (or reads [`aph_sprint_multiplier`]) directly on the
//!   computed ground movement speed before velocity integration.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Default sprint multiplier when `APH_SPRINT` is unset or enabled without an explicit speed.
pub const DEFAULT_MULTIPLIER: f32 = 1.5;
/// Lowest active sprint multiplier (1.0x = no speedup).
pub const MIN_MULTIPLIER: f32 = 1.0;
/// Highest allowed sprint multiplier.
pub const MAX_MULTIPLIER: f32 = 3.0;

/// Level ids where Ratchet flies the Aphelion (from `discord.rs LEVELS` and
/// `acit::disc_fixes::acit_u120_level_budget`).
pub const SPACE_LEVELS: [u32; 5] = [3, 6, 10, 15, 18];
/// Front-end / title menu level id.
pub const FRONT_END_LEVEL: u32 = 22;

/// Parses `APH_SPRINT` into an active speed multiplier, or `None` when disabled.
///
/// Unset or empty defaults to [`DEFAULT_MULTIPLIER`] (`1.5x`). `"0"`, `"off"`, `"false"` and
/// `"no"` disable sprint. `"1"`, `"on"`, `"true"` and `"yes"` enable it at [`DEFAULT_MULTIPLIER`].
/// Any other finite positive number is clamped to `1.0..=3.0`.
#[must_use]
pub fn parse_speed(setting: Option<&str>) -> Option<f32> {
    let Some(raw) = setting.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some(DEFAULT_MULTIPLIER);
    };
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "0" | "off" | "false" | "no" => None,
        "1" | "on" | "true" | "yes" => Some(DEFAULT_MULTIPLIER),
        _ => raw
            .trim_end_matches(['x', 'X'])
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v.clamp(MIN_MULTIPLIER, MAX_MULTIPLIER)),
    }
}

/// Returns true for level ids where on-foot sprinting must never run (loading, space sectors,
/// main menu).
#[must_use]
pub const fn is_non_foot_level(level_id: u32) -> bool {
    matches!(level_id, 0 | 3 | 6 | 10 | 15 | 18 | FRONT_END_LEVEL)
}

/// Per-frame state deciding whether sprint may boost Ratchet's ground speed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SprintContext {
    pub l3_held: bool,
    pub level_id: u32,
    pub in_vehicle: bool,
    pub in_cutscene: bool,
    pub in_menu: bool,
}

impl SprintContext {
    /// Whether sprinting is allowed in the current gameplay state.
    #[must_use]
    pub const fn can_sprint(self) -> bool {
        self.l3_held
            && !self.in_vehicle
            && !self.in_cutscene
            && !self.in_menu
            && !is_non_foot_level(self.level_id)
    }
}

/// Active movement-speed multiplier for the given config and context (`1.0` when not sprinting).
#[must_use]
pub fn multiplier_for(config: Option<f32>, ctx: SprintContext) -> f32 {
    match config {
        Some(mult) if ctx.can_sprint() => mult,
        _ => 1.0,
    }
}

/// Scales Ratchet's ground speed (or stick-derived speed magnitude) when sprinting is active.
#[must_use]
pub fn scale_ground_speed(speed: f32, config: Option<f32>, ctx: SprintContext) -> f32 {
    if !speed.is_finite() {
        return speed;
    }
    speed * multiplier_for(config, ctx)
}

/// Bit-encoded active speed: `0` = not yet initialized, `u32::MAX` = disabled, otherwise
/// `f32::to_bits(mult)` for `mult in 1.0..=3.0`.
static SPEED_BITS: AtomicU32 = AtomicU32::new(0);
static L3_HELD: AtomicBool = AtomicBool::new(false);
static LEVEL_ID: AtomicU32 = AtomicU32::new(0);
static IN_VEHICLE: AtomicBool = AtomicBool::new(false);
static IN_CUTSCENE: AtomicBool = AtomicBool::new(false);
static IN_MENU: AtomicBool = AtomicBool::new(false);

const DISABLED_BITS: u32 = u32::MAX;

/// `APH_SPRINT_MODE`: 0 unread, 1 hold L3, 2 toggle L3. One pad-poll thread
/// writes the L3 state below, so Relaxed ordering is enough throughout.
static MODE: AtomicU32 = AtomicU32::new(0);
static L3_PREV: AtomicBool = AtomicBool::new(false);
static L3_LATCH: AtomicBool = AtomicBool::new(false);

/// Parses `APH_SPRINT_MODE` (`"toggle"` or `"1"` toggles; anything else holds).
fn parse_toggle(v: Option<&str>) -> bool {
    matches!(v.map(str::trim), Some("toggle" | "1"))
}

fn toggle_mode() -> bool {
    let m = MODE.load(Ordering::Relaxed);
    if m != 0 {
        return m == 2;
    }
    let t = parse_toggle(std::env::var("APH_SPRINT_MODE").ok().as_deref());
    MODE.store(if t { 2 } else { 1 }, Ordering::Relaxed);
    t
}

/// Sets hold (`0`) or toggle (non-zero) sprint from the in-game Settings menu.
#[unsafe(no_mangle)]
pub extern "C" fn aph_sprint_set_toggle(toggle: i32) {
    MODE.store(if toggle != 0 { 2 } else { 1 }, Ordering::Relaxed);
    L3_LATCH.store(false, Ordering::Relaxed);
}

fn encode_config(cfg: Option<f32>) -> u32 {
    match cfg {
        Some(v) => v.clamp(MIN_MULTIPLIER, MAX_MULTIPLIER).to_bits(),
        None => DISABLED_BITS,
    }
}

fn decode_config(bits: u32) -> Option<f32> {
    if bits == DISABLED_BITS {
        None
    } else {
        Some(f32::from_bits(bits))
    }
}

/// Reads the live sprint config, lazily initialized from `APH_SPRINT` on first access.
#[must_use]
pub fn current_config() -> Option<f32> {
    let bits = SPEED_BITS.load(Ordering::Relaxed);
    if bits != 0 {
        return decode_config(bits);
    }
    let parsed = parse_speed(std::env::var("APH_SPRINT").ok().as_deref());
    let encoded = encode_config(parsed);
    let _ = SPEED_BITS.compare_exchange(0, encoded, Ordering::Relaxed, Ordering::Relaxed);
    decode_config(SPEED_BITS.load(Ordering::Relaxed))
}

/// Updates the sprint multiplier at runtime (`<= 0.0` or non-finite disables sprint).
pub fn set_speed(multiplier: f32) {
    let cfg = (multiplier.is_finite() && multiplier > 0.0)
        .then(|| multiplier.clamp(MIN_MULTIPLIER, MAX_MULTIPLIER));
    SPEED_BITS.store(encode_config(cfg), Ordering::Relaxed);
}

fn current_context() -> SprintContext {
    SprintContext {
        l3_held: L3_HELD.load(Ordering::Relaxed),
        level_id: LEVEL_ID.load(Ordering::Relaxed),
        in_vehicle: IN_VEHICLE.load(Ordering::Relaxed),
        in_cutscene: IN_CUTSCENE.load(Ordering::Relaxed),
        in_menu: IN_MENU.load(Ordering::Relaxed),
    }
}

/// Updates live sprint inputs from the game/pad loop.
#[unsafe(no_mangle)]
pub extern "C" fn aph_sprint_set_input(
    l3_held: i32,
    level_id: u32,
    in_vehicle: i32,
    in_cutscene: i32,
    in_menu: i32,
) {
    let pressed = l3_held != 0;
    let was = L3_PREV.swap(pressed, Ordering::Relaxed);
    let held = if toggle_mode() {
        // Toggle: each press flips sprint; vehicles, cutscenes and menus end it.
        if in_vehicle != 0 || in_cutscene != 0 || in_menu != 0 {
            L3_LATCH.store(false, Ordering::Relaxed);
        } else if pressed && !was {
            L3_LATCH.fetch_xor(true, Ordering::Relaxed);
        }
        L3_LATCH.load(Ordering::Relaxed)
    } else {
        pressed
    };
    L3_HELD.store(held, Ordering::Relaxed);
    LEVEL_ID.store(level_id, Ordering::Relaxed);
    IN_VEHICLE.store(in_vehicle != 0, Ordering::Relaxed);
    IN_CUTSCENE.store(in_cutscene != 0, Ordering::Relaxed);
    IN_MENU.store(in_menu != 0, Ordering::Relaxed);
}

/// Updates the sprint multiplier from the in-game Settings menu (`<= 0` disables sprint).
#[unsafe(no_mangle)]
pub extern "C" fn aph_sprint_set_speed(multiplier: f32) {
    set_speed(multiplier);
}

/// Returns the active ground-speed multiplier (`1.0` when not sprinting).
#[unsafe(no_mangle)]
pub extern "C" fn aph_sprint_multiplier() -> f32 {
    multiplier_for(current_config(), current_context())
}

/// Scales a ground movement speed by the active sprint multiplier.
#[unsafe(no_mangle)]
pub extern "C" fn aph_sprint_scale(speed: f32) -> f32 {
    scale_ground_speed(speed, current_config(), current_context())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_mode_latches_on_press() {
        assert!(parse_toggle(Some("toggle")) && parse_toggle(Some("1")));
        assert!(!parse_toggle(None) && !parse_toggle(Some("hold")) && !parse_toggle(Some("0")));
        aph_sprint_set_toggle(1);
        aph_sprint_set_input(1, 0, 0, 0, 0);
        aph_sprint_set_input(0, 0, 0, 0, 0);
        assert!(L3_HELD.load(Ordering::Relaxed), "latched after release");
        aph_sprint_set_input(1, 0, 0, 0, 0);
        assert!(!L3_HELD.load(Ordering::Relaxed), "second press ends it");
        aph_sprint_set_input(0, 0, 0, 0, 0);
        aph_sprint_set_input(1, 0, 1, 0, 0);
        assert!(!L3_HELD.load(Ordering::Relaxed), "vehicle ends it");
        aph_sprint_set_toggle(0);
        aph_sprint_set_input(1, 0, 0, 0, 0);
        assert!(L3_HELD.load(Ordering::Relaxed));
        aph_sprint_set_input(0, 0, 0, 0, 0);
        assert!(!L3_HELD.load(Ordering::Relaxed), "hold releases");
    }

    #[test]
    fn parses_setting_values() {
        assert_eq!(parse_speed(None), Some(1.5));
        assert_eq!(parse_speed(Some("")), Some(1.5));
        assert_eq!(parse_speed(Some("0")), None);
        assert_eq!(parse_speed(Some("off")), None);
        assert_eq!(parse_speed(Some("1")), Some(1.5));
        assert_eq!(parse_speed(Some("1.25")), Some(1.25));
        assert_eq!(parse_speed(Some("1.5x")), Some(1.5));
        assert_eq!(parse_speed(Some("2")), Some(2.0));
        assert_eq!(parse_speed(Some("0.5")), Some(1.0));
        assert_eq!(parse_speed(Some("9.0")), Some(3.0));
        assert_eq!(parse_speed(Some("nan")), None);
        assert_eq!(parse_speed(Some("bad")), None);
    }

    #[test]
    fn gates_out_vehicles_ship_cutscenes_and_menus() {
        let on_foot = SprintContext {
            l3_held: true,
            level_id: 2, // Zolar Forest
            in_vehicle: false,
            in_cutscene: false,
            in_menu: false,
        };
        assert_eq!(multiplier_for(Some(1.5), on_foot), 1.5);
        assert_eq!(scale_ground_speed(10.0, Some(1.5), on_foot), 15.0);
        assert_eq!(multiplier_for(None, on_foot), 1.0);
        assert_eq!(
            multiplier_for(
                Some(1.5),
                SprintContext {
                    l3_held: false,
                    ..on_foot
                }
            ),
            1.0
        );
        assert_eq!(
            multiplier_for(
                Some(1.5),
                SprintContext {
                    in_vehicle: true,
                    ..on_foot
                }
            ),
            1.0
        );
        assert_eq!(
            multiplier_for(
                Some(1.5),
                SprintContext {
                    in_cutscene: true,
                    ..on_foot
                }
            ),
            1.0
        );
        assert_eq!(
            multiplier_for(
                Some(1.5),
                SprintContext {
                    in_menu: true,
                    ..on_foot
                }
            ),
            1.0
        );
        for level in SPACE_LEVELS {
            assert_eq!(
                multiplier_for(
                    Some(1.5),
                    SprintContext {
                        level_id: level,
                        ..on_foot
                    }
                ),
                1.0,
                "space level {level} must not sprint"
            );
        }
        assert_eq!(
            multiplier_for(
                Some(1.5),
                SprintContext {
                    level_id: FRONT_END_LEVEL,
                    ..on_foot
                }
            ),
            1.0
        );
        assert!(scale_ground_speed(f32::NAN, Some(1.5), on_foot).is_nan());
    }
}
