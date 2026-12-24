//! Aim assist for every input (touch, controller and mouse) on desktop and Android.
//!
//! Each weapon has an `AutoAim` float per upgrade level in `data/configs/weapon.csv` (and
//! custom parts can add to it): how hard the game's own lock-on pulls shots onto a target.
//! Most weapons have 1.0 to 1.66, the wrench 2.5. Weapons built for manual aiming have 0:
//! the RYNO, the crossbow, the Gatecrasher, the Electroball, the turret, the custom shotgun
//! and the Subwoofer. With aim assist enabled for the active input, every weapon gets at
//! least [`FLOOR`] and is scaled by the chosen strength.
//!
//! The game's setter for the value (disc 1.00 `func_0008A75C`, update 1.20 `func_0008A7A0`,
//! the `AutoAim` row of the weapon stat table at `weapon + 0x110 + 4 * level + 4`) calls
//! [`aph_aim_autoaim_store`] (rust/acit-lift `patch-lift` #34). Recording each `(guest_ea,
//! original_game_value)` slot lets [`aph_aim_frame`] switch strength live when the player
//! changes input (touch <-> controller <-> mouse) or changes the Aim assist setting in the
//! in-game menu, without needing a restart.
//!
//! Settings:
//! - `APH_AIM_ASSIST` (legacy alias `APH_TOUCH_AIM_ASSIST`): unset/`""`/`auto` uses the
//!   per-input defaults (touch on at [`DEFAULT_PERCENT`]%, controller and mouse off);
//!   `0`/`off` keeps the game's own values on every input; a percent from 100 to 300 applies
//!   that strength to every input (touch, controller and mouse).
//! - Optional per-input overrides: `APH_AIM_ASSIST_TOUCH`, `APH_AIM_ASSIST_CONTROLLER`,
//!   `APH_AIM_ASSIST_MOUSE` (same syntax; override `APH_AIM_ASSIST` for that input alone).

use std::io::Write;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

/// The least auto-aim any weapon gets with the assist on: what a pistol has.
pub const FLOOR: f32 = 1.0;
/// The strength for touch play when unset, in percent of the game's value.
pub const DEFAULT_PERCENT: f32 = 175.0;
/// Sentinel used by the in-game menu and live state for "Auto (per-input defaults)".
pub const AUTO: i32 = -1;
/// In-game menu cycle order (Auto -> Light -> Strong -> Very strong -> Off).
pub const MENU_STEPS: &[i32] = &[AUTO, 125, 175, 250, 0];

const MAX_SLOTS: usize = 1024;
/// Uninitialized sentinel for [`APPLIED_BITS`].
const UNAPPLIED: u32 = u32::MAX;
/// Uninitialized sentinel for [`LIVE_SETTING`].
const UNINIT_SETTING: i32 = i32::MIN;

/// Active player input device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Input {
    Controller = 0,
    Mouse = 1,
    Touch = 2,
}

impl Input {
    fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Mouse,
            2 => Self::Touch,
            _ => Self::Controller,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Controller => "controller",
            Self::Mouse => "mouse",
            Self::Touch => "touch",
        }
    }

    fn override_var(self) -> &'static str {
        match self {
            Self::Controller => "APH_AIM_ASSIST_CONTROLLER",
            Self::Mouse => "APH_AIM_ASSIST_MOUSE",
            Self::Touch => "APH_AIM_ASSIST_TOUCH",
        }
    }
}

/// Parsed policy from a setting string.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Per-input defaults: touch on (175%), controller and mouse off.
    Auto,
    /// Off (the game's own values) for every input.
    Off,
    /// Explicit scale (`1.0..=3.0`, i.e. 100%..=300%) for every input.
    Strength(f32),
}

/// Parses a single setting value. Returns `None` when unset or blank.
pub fn parse_mode(text: Option<&str>) -> Option<Mode> {
    let s = text?.trim();
    if s.is_empty() {
        return None;
    }
    if s.eq_ignore_ascii_case("auto") {
        return Some(Mode::Auto);
    }
    if s.eq_ignore_ascii_case("off") || s.eq_ignore_ascii_case("false") || s.starts_with('0') {
        return Some(Mode::Off);
    }
    match s.parse::<f32>().ok().filter(|p| p.is_finite()) {
        Some(p) => Some(Mode::Strength(p.clamp(100.0, 300.0) / 100.0)),
        None => Some(Mode::Off),
    }
}

fn resolve_mode(mode: Mode, input: Input) -> Option<f32> {
    match mode {
        Mode::Auto => match input {
            Input::Touch => Some(DEFAULT_PERCENT / 100.0),
            Input::Controller | Input::Mouse => None,
        },
        Mode::Off => None,
        Mode::Strength(scale) => Some(scale),
    }
}

/// The scale to apply for `input`, or `None` for the game's own values.
///
/// Precedence: per-input override > `APH_AIM_ASSIST` (`setting`) > legacy
/// `APH_TOUCH_AIM_ASSIST` (`legacy`) > per-input defaults (touch 175%, controller/mouse off).
pub fn strength_for(
    input: Input,
    setting: Option<&str>,
    legacy: Option<&str>,
    input_override: Option<&str>,
) -> Option<f32> {
    let mode = parse_mode(input_override)
        .or_else(|| parse_mode(setting))
        .or_else(|| parse_mode(legacy))
        .unwrap_or(Mode::Auto);
    resolve_mode(mode, input)
}

/// Compatibility helper: resolves the boot-time scale from `setting` and touch availability
/// (touch enabled -> [`Input::Touch`], otherwise [`Input::Controller`]).
pub fn strength(setting: Option<&str>, touch: Option<&str>, touch_by_default: bool) -> Option<f32> {
    let touch_on = touch
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map_or(touch_by_default, |t| !t.starts_with('0'));
    let input = if touch_on {
        Input::Touch
    } else {
        Input::Controller
    };
    strength_for(input, setting, None, None)
}

/// The value stored for a weapon level: `game` raised to [`FLOOR`] and scaled.
pub fn assisted(game: f32, scale: f32) -> f32 {
    if !game.is_finite() {
        return game;
    }
    game.max(FLOOR) * scale
}

/// Parses a `settings.txt` string for the in-game menu: [`AUTO`], `0` (off), or `100..=300`.
pub fn menu_parse(text: &str) -> i32 {
    match parse_mode(Some(text)) {
        None | Some(Mode::Auto) => AUTO,
        Some(Mode::Off) => 0,
        Some(Mode::Strength(s)) => (s * 100.0).round() as i32,
    }
}

/// How `settings.txt` spells a menu value (`""` for Auto, `"0"` for Off, else `"<N>"`).
pub fn menu_setting(val: i32) -> String {
    if val < 0 {
        String::new()
    } else if val == 0 {
        "0".into()
    } else {
        val.clamp(100, 300).to_string()
    }
}

/// Next step in the in-game Settings menu (`dir >= 0` forward, `< 0` backward).
pub fn menu_next(val: i32, dir: i32) -> i32 {
    let norm = if val < 0 {
        AUTO
    } else if val == 0 {
        0
    } else {
        val.clamp(100, 300)
    };
    let idx = MENU_STEPS.iter().position(|&v| v == norm);
    match idx {
        Some(i) => {
            let n = MENU_STEPS.len();
            let next = if dir < 0 {
                (i + n - 1) % n
            } else {
                (i + 1) % n
            };
            MENU_STEPS[next]
        }
        None => {
            if dir < 0 {
                *MENU_STEPS.last().unwrap_or(&0)
            } else {
                MENU_STEPS[0]
            }
        }
    }
}

/// Display label for the in-game Settings menu.
pub fn menu_label(val: i32) -> String {
    match val {
        v if v < 0 => "Auto (touch on)".into(),
        0 => "Off".into(),
        125 => "Light (125%)".into(),
        175 => "Strong (175%)".into(),
        250 => "Very strong (250%)".into(),
        p => format!("{}%", p.clamp(100, 300)),
    }
}

/// One recorded `AutoAim` slot in guest RAM (`weapon + 0x110 + 4 * level + 4`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub ea: u32,
    pub game: f32,
}

static SLOTS: Mutex<Vec<Slot>> = Mutex::new(Vec::new());
static SLOT_GEN: AtomicU32 = AtomicU32::new(0);
static APPLIED_BITS: AtomicU32 = AtomicU32::new(UNAPPLIED);
static APPLIED_GEN: AtomicU32 = AtomicU32::new(0);
static ACTIVE_INPUT: AtomicI32 = AtomicI32::new(-1);
static LIVE_SETTING: AtomicI32 = AtomicI32::new(UNINIT_SETTING);

fn default_boot_input() -> Input {
    let touch = std::env::var("APH_TOUCH").ok();
    let touch_on = touch
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map_or(cfg!(target_os = "android"), |t| !t.starts_with('0'));
    if touch_on {
        Input::Touch
    } else {
        Input::Controller
    }
}

fn current_input() -> Input {
    let v = ACTIVE_INPUT.load(Ordering::Relaxed);
    if v < 0 {
        default_boot_input()
    } else {
        Input::from_i32(v)
    }
}

fn init_live_setting() -> i32 {
    let cur = LIVE_SETTING.load(Ordering::Relaxed);
    if cur != UNINIT_SETTING {
        return cur;
    }
    let primary = std::env::var("APH_AIM_ASSIST").ok();
    let legacy = std::env::var("APH_TOUCH_AIM_ASSIST").ok();
    let parsed = match parse_mode(primary.as_deref()).or_else(|| parse_mode(legacy.as_deref())) {
        None | Some(Mode::Auto) => AUTO,
        Some(Mode::Off) => 0,
        Some(Mode::Strength(s)) => (s * 100.0).round() as i32,
    };
    let _ =
        LIVE_SETTING.compare_exchange(UNINIT_SETTING, parsed, Ordering::Release, Ordering::Relaxed);
    LIVE_SETTING.load(Ordering::Acquire)
}

/// Current live Aim assist setting (`AUTO`, `0`, or `100..=300`).
pub fn live_get() -> i32 {
    init_live_setting()
}

/// Updates the live Aim assist setting (takes effect on the next frame).
pub fn live_set(val: i32) {
    let norm = if val < 0 {
        AUTO
    } else if val == 0 {
        0
    } else {
        val.clamp(100, 300)
    };
    LIVE_SETTING.store(norm, Ordering::Release);
    // Force the next frame pass to re-evaluate and rewrite guest slots.
    APPLIED_BITS.store(UNAPPLIED, Ordering::Relaxed);
}

fn per_input_override(input: Input) -> Option<Mode> {
    static OVERRIDES: OnceLock<[Option<Mode>; 3]> = OnceLock::new();
    let table = OVERRIDES.get_or_init(|| {
        [
            parse_mode(
                std::env::var(Input::Controller.override_var())
                    .ok()
                    .as_deref(),
            ),
            parse_mode(std::env::var(Input::Mouse.override_var()).ok().as_deref()),
            parse_mode(std::env::var(Input::Touch.override_var()).ok().as_deref()),
        ]
    });
    table[input as usize]
}

fn live_scale_for(input: Input) -> Option<f32> {
    if let Some(m) = per_input_override(input) {
        return resolve_mode(m, input);
    }
    let mode = match init_live_setting() {
        v if v < 0 => Mode::Auto,
        0 => Mode::Off,
        p => Mode::Strength(p.clamp(100, 300) as f32 / 100.0),
    };
    resolve_mode(mode, input)
}

fn record_slot(ea: u32, game: f32) {
    if ea < 0x1_0000 || (ea & 3) != 0 {
        return;
    }
    let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = slots.iter_mut().find(|s| s.ea == ea) {
        existing.game = game;
    } else if slots.len() < MAX_SLOTS {
        slots.push(Slot { ea, game });
    }
    SLOT_GEN.fetch_add(1, Ordering::Release);
}

/// Rewrites every recorded `AutoAim` slot in `vm_base[..vm_len]` as big-endian IEEE-754 floats.
///
/// # Safety
/// `vm_base` must point to at least `vm_len` writable bytes of guest RAM.
pub unsafe fn rewrite_slots_in(
    slots: &[Slot],
    vm_base: *mut u8,
    vm_len: usize,
    scale: Option<f32>,
) -> usize {
    if vm_base.is_null() {
        return 0;
    }
    let mut written = 0usize;
    for slot in slots {
        let off = slot.ea as usize;
        if off < 0x1_0000 || (off & 3) != 0 || off.checked_add(4).is_none_or(|end| end > vm_len) {
            continue;
        }
        let val = scale.map_or(slot.game, |s| assisted(slot.game, s));
        let bytes = val.to_bits().to_be_bytes();
        // SAFETY: `off + 4 <= vm_len` and `vm_base` covers `vm_len` writable bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), vm_base.add(off), 4);
        }
        written += 1;
    }
    written
}

fn log_initial_state(input: Input, scale: Option<f32>) {
    static LOGGED: OnceLock<()> = OnceLock::new();
    LOGGED.get_or_init(|| {
        let _ = match scale {
            Some(x) => writeln!(
                std::io::stderr(),
                "[aim] aim assist {:.0}% for {} (every weapon at least {FLOOR})",
                x * 100.0,
                input.name()
            ),
            None => writeln!(
                std::io::stderr(),
                "[aim] aim assist off for {}: the game's values",
                input.name()
            ),
        };
    });
}

/// Called by the game's `AutoAim` setter (`func_0008A7A0` on 1.20, `func_0008A75C` on 1.00)
/// with the destination guest address (`weapon + 0x110 + 4 * level + 4`) and the game's value.
#[unsafe(no_mangle)]
pub extern "C" fn aph_aim_autoaim_store(ea: u32, game: f32) -> f32 {
    static SEEN: AtomicU32 = AtomicU32::new(0);
    record_slot(ea, game);
    let input = current_input();
    let scale = live_scale_for(input);
    log_initial_state(input, scale);
    let Some(scale) = scale else {
        return game;
    };
    let out = assisted(game, scale);
    if SEEN.fetch_add(1, Ordering::Relaxed) < 4 {
        let _ = writeln!(std::io::stderr(), "[aim] AutoAim @{ea:08X} {game} -> {out}");
    }
    out
}

/// Legacy single-argument entry point kept for compatibility with lifts patched before
/// `aph_aim_autoaim_store`.
#[unsafe(no_mangle)]
pub extern "C" fn aph_touch_autoaim(game: f32) -> f32 {
    let input = current_input();
    let scale = live_scale_for(input);
    log_initial_state(input, scale);
    scale.map_or(game, |s| assisted(game, s))
}

/// Per-frame sync called from the host frame clock ([`crate::boot::frame_clock`]): tracks the
/// active input (mouse/keyboard, touch, or controller) and rewrites the recorded weapon
/// `AutoAim` slots in guest RAM whenever the active input or live setting changes.
///
/// # Safety
/// `vm_base` is null or points to the 4 GiB guest RAM arena.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_aim_frame(vm_base: *mut u8, keyboard_active: i32) {
    if vm_base.is_null() {
        return;
    }
    let input = if keyboard_active != 0 {
        Input::Mouse
    } else if aphelion_touch::sdl::visible() {
        Input::Touch
    } else {
        Input::Controller
    };
    ACTIVE_INPUT.store(input as i32, Ordering::Relaxed);

    let slot_gen = SLOT_GEN.load(Ordering::Acquire);
    if slot_gen == 0 {
        return;
    }
    let scale = live_scale_for(input);
    let want_bits = scale.map_or(0, f32::to_bits);
    if APPLIED_BITS.load(Ordering::Relaxed) == want_bits
        && APPLIED_GEN.load(Ordering::Relaxed) == slot_gen
    {
        return;
    }

    let snapshot: Vec<Slot> = {
        let slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
        slots.clone()
    };
    // SAFETY: `vm_base` is the 4 GiB guest arena; `rewrite_slots_in` bounds every offset.
    let n = unsafe { rewrite_slots_in(&snapshot, vm_base, 0xFFFF_0000, scale) };
    APPLIED_BITS.store(want_bits, Ordering::Relaxed);
    APPLIED_GEN.store(slot_gen, Ordering::Relaxed);
    let _ = match scale {
        Some(x) => writeln!(
            std::io::stderr(),
            "[aim] switched to {}: {:.0}% across {n} weapon slot(s)",
            input.name(),
            x * 100.0
        ),
        None => writeln!(
            std::io::stderr(),
            "[aim] switched to {}: game's own values across {n} weapon slot(s)",
            input.name()
        ),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_with_touch_off_without() {
        assert_eq!(
            strength(None, None, true),
            Some(1.75),
            "Android: touch on unless turned off"
        );
        assert_eq!(
            strength(None, None, false),
            None,
            "desktop without touch defaults to the game's values"
        );
        assert_eq!(strength(None, Some("1"), false), Some(1.75));
        assert_eq!(strength(None, Some("2"), false), Some(1.75), "touch always");
        assert_eq!(
            strength(None, Some("0"), true),
            None,
            "touch controls turned off"
        );
    }

    #[test]
    fn per_input_defaults_touch_on_controller_and_mouse_off() {
        assert_eq!(strength_for(Input::Touch, None, None, None), Some(1.75));
        assert_eq!(strength_for(Input::Controller, None, None, None), None);
        assert_eq!(strength_for(Input::Mouse, None, None, None), None);
        assert_eq!(
            strength_for(Input::Touch, Some("auto"), None, None),
            Some(1.75)
        );
        assert_eq!(
            strength_for(Input::Controller, Some("auto"), None, None),
            None
        );
        assert_eq!(strength_for(Input::Mouse, Some("auto"), None, None), None);
    }

    #[test]
    fn explicit_strength_applies_to_all_inputs() {
        for input in [Input::Touch, Input::Controller, Input::Mouse] {
            assert_eq!(
                strength_for(input, Some("125"), None, None),
                Some(1.25),
                "{input:?} takes Light"
            );
            assert_eq!(
                strength_for(input, Some("175"), None, None),
                Some(1.75),
                "{input:?} takes Strong"
            );
            assert_eq!(
                strength_for(input, Some("250"), None, None),
                Some(2.5),
                "{input:?} takes Very strong"
            );
            assert_eq!(
                strength_for(input, Some("0"), None, None),
                None,
                "{input:?} turns off with 0"
            );
            assert_eq!(
                strength_for(input, Some("off"), None, None),
                None,
                "{input:?} turns off with off"
            );
        }
    }

    #[test]
    fn legacy_key_is_alias_and_new_key_wins() {
        assert_eq!(
            strength_for(Input::Controller, None, Some("200"), None),
            Some(2.0),
            "APH_TOUCH_AIM_ASSIST still applies when APH_AIM_ASSIST is unset"
        );
        assert_eq!(
            strength_for(Input::Mouse, None, Some("175"), None),
            Some(1.75)
        );
        assert_eq!(
            strength_for(Input::Touch, None, Some("0"), None),
            None,
            "legacy 0 turns touch off too"
        );
        assert_eq!(
            strength_for(Input::Controller, Some("125"), Some("250"), None),
            Some(1.25),
            "APH_AIM_ASSIST wins over APH_TOUCH_AIM_ASSIST"
        );
        assert_eq!(
            strength_for(Input::Touch, Some("0"), Some("250"), None),
            None
        );
    }

    #[test]
    fn per_input_override_wins_for_that_input() {
        assert_eq!(
            strength_for(Input::Controller, Some("0"), None, Some("150")),
            Some(1.5)
        );
        assert_eq!(
            strength_for(Input::Mouse, Some("250"), None, Some("0")),
            None
        );
        assert_eq!(
            strength_for(Input::Touch, Some("250"), None, Some("auto")),
            Some(1.75)
        );
    }

    #[test]
    fn the_setting_wins() {
        assert_eq!(strength(Some("0"), Some("1"), true), None);
        assert_eq!(
            strength(Some("250"), Some("0"), false),
            Some(2.5),
            "asked for without touch too"
        );
        assert_eq!(
            strength(Some("50"), None, true),
            Some(1.0),
            "never weaker than the game"
        );
        assert_eq!(strength(Some("900"), None, true), Some(3.0));
        assert_eq!(strength(Some("junk"), None, true), None);
        assert_eq!(strength(Some("nan"), None, true), None, "never NaN");
        assert_eq!(strength(Some("inf"), None, true), None);
        assert_eq!(
            strength(None, Some(""), false),
            None,
            "empty touch is unset"
        );
        assert_eq!(strength(None, Some(" "), true), Some(1.75));
        assert_eq!(strength(Some(""), None, true), Some(1.75), "empty is unset");
    }

    #[test]
    fn manual_weapons_get_the_floor() {
        assert_eq!(
            assisted(0.0, 1.75),
            1.75,
            "the RYNO and the crossbow get a pull too"
        );
        assert_eq!(assisted(1.5, 1.75), 2.625);
        assert_eq!(
            assisted(2.5, 1.0),
            2.5,
            "100% keeps the game's values above the floor"
        );
        assert!(assisted(f32::NAN, 1.75).is_nan());
    }

    #[test]
    fn live_slots_rewrite_on_input_and_setting_change() {
        let mut ram = vec![0u8; 0x2_0000];
        let slots = [
            Slot {
                ea: 0x1_0114,
                game: 0.0, // manual weapon (RYNO)
            },
            Slot {
                ea: 0x1_0118,
                game: 1.5, // standard weapon
            },
        ];
        // Assist on (Strong 175%): both slots scaled, manual gets FLOOR * 1.75.
        // SAFETY: `ram` is 0x2_0000 writable bytes and both slots lie inside it.
        let n = unsafe { rewrite_slots_in(&slots, ram.as_mut_ptr(), ram.len(), Some(1.75)) };
        assert_eq!(n, 2);
        let read_be_f32 = |ea: usize, buf: &[u8]| {
            f32::from_bits(u32::from_be_bytes(buf[ea..ea + 4].try_into().unwrap()))
        };
        assert_eq!(read_be_f32(0x1_0114, &ram), 1.75);
        assert_eq!(read_be_f32(0x1_0118, &ram), 2.625);

        // Switching to controller/mouse with Auto (None): originals are restored cleanly.
        // SAFETY: same buffer.
        let n2 = unsafe { rewrite_slots_in(&slots, ram.as_mut_ptr(), ram.len(), None) };
        assert_eq!(n2, 2);
        assert_eq!(read_be_f32(0x1_0114, &ram), 0.0);
        assert_eq!(read_be_f32(0x1_0118, &ram), 1.5);
    }

    #[test]
    fn menu_cycle_parse_and_labels() {
        assert_eq!(menu_parse(""), AUTO);
        assert_eq!(menu_parse("auto"), AUTO);
        assert_eq!(menu_parse("0"), 0);
        assert_eq!(menu_parse("off"), 0);
        assert_eq!(menu_parse("175"), 175);
        assert_eq!(menu_parse("999"), 300);

        assert_eq!(menu_setting(AUTO), "");
        assert_eq!(menu_setting(0), "0");
        assert_eq!(menu_setting(175), "175");

        assert_eq!(menu_next(AUTO, 1), 125);
        assert_eq!(menu_next(125, 1), 175);
        assert_eq!(menu_next(175, 1), 250);
        assert_eq!(menu_next(250, 1), 0);
        assert_eq!(menu_next(0, 1), AUTO);
        assert_eq!(menu_next(AUTO, -1), 0);

        assert_eq!(menu_label(AUTO), "Auto (touch on)");
        assert_eq!(menu_label(175), "Strong (175%)");
        assert_eq!(menu_label(200), "200%");
        assert_eq!(menu_label(0), "Off");
    }
}
