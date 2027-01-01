//! The frame-rate cap (`APH_FPS_CAP`, Settings > Game > Frame rate): its choices, how
//! settings.txt spells them, what the menu shows, and the rates the game paces itself to.
//!
//! A cap is an `i32`, as the host menu's options keep it: a positive number of frames a second,
//! [`DISPLAY`] for the display's current refresh rate, [`UNLOCKED`] for no cap (what an unset one
//! is, on every device), or [`AUTO`] (Automatic, cooler: [`crate::thermal`]). Game time follows the wall clock at every cap (games/acit/game/
//! acit/clock.rs, `acit_clock_tick`); the cap only sets how often frames are made.

use std::sync::atomic::{AtomicI32, Ordering};

use perihelion_runtime::rsx::present_mode;

/// Match the display's current refresh rate (ProMotion and other variable rates included: the
/// rate the system reports for the display the window is on).
pub const DISPLAY: i32 = -1;
/// No cap: frames as fast as the game makes them.
pub const UNLOCKED: i32 = -2;
/// Automatic (cooler): 60 fps, easing off to 45 and Steady 30 as the device heats up
/// ([`crate::thermal`]).
pub const AUTO: i32 = -3;

/// The menu's choices, in the order it cycles them.
pub const CHOICES: [i32; 13] = [
    AUTO, 30, 40, 60, 90, 120, 144, 165, 240, 360, 480, DISPLAY, UNLOCKED,
];

/// The pacing rate [`game_fps`] gives for [`UNLOCKED`]: a frame period of 10 us, so the game's
/// frame limiter never waits.
pub const UNLOCKED_FPS: u32 = 100_000;

/// The highest rate the console's vblank beat runs at ([`crate::boot::frame_clock`]).
pub const MAX_VBLANK_HZ: u32 = 1000;

/// A cap from its settings.txt text: a number of frames a second, `display`, `unlocked` (`off`
/// too) or `auto`. Anything else, empty and `0` included, is [`UNLOCKED`].
pub fn parse(text: &str) -> i32 {
    let t = text.trim();
    if t.eq_ignore_ascii_case("display") || t.eq_ignore_ascii_case("refresh") {
        return DISPLAY;
    }
    if t.eq_ignore_ascii_case("unlocked") || t.eq_ignore_ascii_case("off") {
        return UNLOCKED;
    }
    if t.eq_ignore_ascii_case("auto") || t.eq_ignore_ascii_case("automatic") {
        return AUTO;
    }
    t.parse::<i32>().ok().filter(|&n| n > 0).unwrap_or(UNLOCKED)
}

/// How settings.txt spells a cap ([`parse`] reads it back).
pub fn setting(cap: i32) -> String {
    match cap {
        DISPLAY => "display".into(),
        UNLOCKED => "unlocked".into(),
        AUTO => "auto".into(),
        n if n > 0 => n.to_string(),
        _ => String::new(),
    }
}

/// Where a cap sorts among the choices: [`AUTO`], numbers by value, then [`DISPLAY`], then
/// [`UNLOCKED`].
fn order(cap: i32) -> i64 {
    match cap {
        AUTO => i64::MIN,
        DISPLAY => i64::MAX - 1,
        UNLOCKED => i64::MAX,
        n => i64::from(n),
    }
}

/// The cap one step from `cap` in `dir` (-1 or +1), wrapping round. `kept` is the cap
/// settings.txt had at start: a value that isn't one of the [`CHOICES`] stays in the cycle at
/// its place, so it can be picked again.
pub fn next(cap: i32, dir: i32, kept: i32) -> i32 {
    let mut all: Vec<i32> = CHOICES.to_vec();
    for extra in [cap, kept] {
        if extra != 0 && !all.iter().any(|&c| order(c) == order(extra)) {
            all.push(extra);
        }
    }
    all.sort_by_key(|&c| order(c));
    let at = all
        .iter()
        .position(|&c| order(c) == order(cap))
        .unwrap_or(0);
    let n = all.len() as i32;
    all[((at as i32 + dir.signum()).rem_euclid(n)) as usize]
}

/// The frame rate a cap paces the game to, given the display's refresh rate (0 when not known
/// yet, as before the first frame or with no window): [`UNLOCKED_FPS`] for no cap, and 60 for
/// [`DISPLAY`] until the rate is known. [`AUTO`] gives its cool rate here; the game's live pace
/// is [`crate::thermal::fps`] of the step it is at.
pub fn game_fps(cap: i32, display_hz: i32) -> u32 {
    match cap {
        DISPLAY if display_hz >= 10 => display_fps(display_hz) as u32,
        UNLOCKED => UNLOCKED_FPS,
        AUTO => crate::thermal::fps(crate::thermal::Thermal::Nominal, display_hz, false),
        n if n > 0 => n as u32,
        // Display refresh, its rate not known yet.
        _ => 60,
    }
}

/// The refresh rates displays come in whose 1000/1001 variant (59.94 Hz and the like) SDL
/// reports rounded down, one under.
const FRACTIONAL_BASES: [i32; 12] = [24, 30, 48, 60, 72, 90, 120, 144, 165, 180, 240, 360];

/// The frame rate for a display's reported refresh rate: a 59.94 Hz mode comes as 59 (119.88
/// as 119, 143.86 as 143), and pacing at 59 shows about one frame a second twice on it, so
/// those pace at the rate they round to.
pub const fn display_fps(hz: i32) -> i32 {
    let mut i = 0;
    while i < FRACTIONAL_BASES.len() {
        if FRACTIONAL_BASES[i] == hz + 1 {
            return hz + 1;
        }
        i += 1;
    }
    hz
}

/// The display rate [`DISPLAY`] paces to for the whole run: the first known one (10 Hz or
/// more), kept in `slot`, then that one even when the window moves to another display. One
/// value, read and set on its own: relaxed ordering is enough.
pub fn pinned_display_hz(slot: &AtomicI32, live: i32) -> i32 {
    match slot.load(Ordering::Relaxed) {
        0 if live >= 10 => {
            match slot.compare_exchange(0, live, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => live,
                Err(first) => first,
            }
        }
        0 => live,
        first => first,
    }
}

/// The console vblank rate for a pacing rate: the game shows a frame only on a vblank, so above
/// 60 the beat runs at the cap (at most [`MAX_VBLANK_HZ`]); under 60 at the lowest multiple of
/// the cap from 60 up, so frames land evenly (40 fps: 80 Hz, a frame every second beat).
pub fn vblank_hz(fps: u32) -> u32 {
    if fps > 60 {
        fps.min(MAX_VBLANK_HZ)
    } else if fps == 0 || 60 % fps == 0 {
        60
    } else {
        fps * 60_u32.div_ceil(fps)
    }
}

/// The pacing rate and the vblank rate of a game that runs at `max` frames a second at most and
/// waits `vblanks` of them for each frame ([`crate::boot::game`]).
pub fn paced(fps: u32, max: Option<u32>, vblanks: u32) -> (u32, u32) {
    let fps = max.map_or(fps, |max| fps.min(max));
    let least = fps.saturating_mul(vblanks).min(MAX_VBLANK_HZ);
    (fps, vblank_hz(fps).max(least))
}

/// The menu's text for a cap. `display_hz` is the display's refresh rate (0 unknown);
/// `present_limit` is how the renderer's presents limit the frame rate (Perihelion's
/// `present_mode::LIMIT_*`, as `g_rsx_present_vsync` carries it): when presents wait for the
/// refresh (VSync, and every mode in a macOS window) the display's rate is the most it can
/// show; with Variable refresh, the cap a few frames under it ([`present_mode::vrr_cap`]). A cap
/// faster than that says what holds it. With no limit (Low latency where the driver shows frames
/// at once) nothing does.
pub fn label(cap: i32, display_hz: i32, present_limit: i32) -> String {
    let mut s = match cap {
        DISPLAY if display_hz > 0 => format!("Display refresh ({} Hz)", display_fps(display_hz)),
        DISPLAY => "Display refresh".into(),
        UNLOCKED => "Unlocked".into(),
        AUTO => "Automatic (cooler)".into(),
        30 => "30 fps (steady, for slower PCs)".into(),
        60 => "60 fps (as the game)".into(),
        n if CHOICES.contains(&n) => format!("{n} fps"),
        n => format!("{n} fps (from settings.txt)"),
    };
    let fps = game_fps(cap, display_hz);
    let held = match present_limit {
        present_mode::LIMIT_REFRESH if display_hz > 0 => {
            Some(("the display", display_fps(display_hz)))
        }
        present_mode::LIMIT_VRR => Some(("variable refresh", present_mode::vrr_cap(display_hz))),
        _ => None,
    };
    if let Some((what, to)) = held
        && to > 0
        && fps > to as u32
    {
        s.push_str(&format!("  - {what} holds it to {to}"));
    }
    s
}

/// The rate the game paces to under the present mode's own limit: Variable refresh keeps it
/// a few frames under the display's refresh ([`present_mode::vrr_cap`]); every other mode
/// leaves `fps` as it is. `present_limit` is the renderer's ([`present_mode::current_limit`]).
pub fn with_present_limit(fps: u32, display_hz: i32, present_limit: i32) -> u32 {
    match present_limit {
        present_mode::LIMIT_VRR => match present_mode::vrr_cap(display_hz) {
            0 => fps,
            cap => fps.min(cap as u32),
        },
        _ => fps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_writes_back() {
        for (text, cap) in [
            ("", UNLOCKED),
            ("0", UNLOCKED),
            ("120", 120),
            (" 75 ", 75),
            ("Display", DISPLAY),
            ("unlocked", UNLOCKED),
            ("off", UNLOCKED),
            ("Auto", AUTO),
            ("-5", UNLOCKED),
            ("fast", UNLOCKED),
        ] {
            assert_eq!(parse(text), cap, "{text:?}");
        }
        for cap in [30, 60, 75, 120, DISPLAY, UNLOCKED, AUTO] {
            assert_eq!(parse(&setting(cap)), cap);
        }
    }

    #[test]
    fn cycles_every_choice_both_ways() {
        let mut cap = 60;
        let mut seen = vec![];
        for _ in 0..CHOICES.len() {
            cap = next(cap, 1, 0);
            seen.push(cap);
        }
        assert_eq!(
            seen,
            [
                90, 120, 144, 165, 240, 360, 480, DISPLAY, UNLOCKED, AUTO, 30, 40, 60
            ]
        );
        assert_eq!(next(30, -1, 0), AUTO);
        assert_eq!(next(AUTO, -1, 0), UNLOCKED);
    }

    #[test]
    fn keeps_a_hand_set_cap_in_the_cycle() {
        assert_eq!(next(75, 1, 75), 90);
        assert_eq!(next(75, -1, 75), 60);
        assert_eq!(next(60, 1, 75), 75);
        assert_eq!(next(90, -1, 75), 75);
        // Not kept once settings.txt had something else: it is left for the next choice.
        assert_eq!(next(60, 1, 0), 90);
    }

    #[test]
    fn pacing_and_vblank() {
        assert_eq!(
            game_fps(parse(""), 60),
            UNLOCKED_FPS,
            "no cap unless picked"
        );
        assert_eq!(game_fps(60, 120), 60);
        assert_eq!(game_fps(40, 120), 40);
        assert_eq!(game_fps(DISPLAY, 0), 60);
        assert_eq!(game_fps(DISPLAY, 120), 120);
        assert_eq!(game_fps(UNLOCKED, 60), UNLOCKED_FPS);
        assert_eq!(game_fps(AUTO, 120), 60);
        assert_eq!(game_fps(AUTO, 50), 50);
        // 59.94, 119.88 and 143.86 Hz modes, as SDL reports them.
        assert_eq!(game_fps(DISPLAY, 59), 60);
        assert_eq!(game_fps(DISPLAY, 119), 120);
        assert_eq!(game_fps(DISPLAY, 143), 144);
        assert_eq!(game_fps(DISPLAY, 75), 75);
        assert_eq!(game_fps(DISPLAY, 100), 100);
        assert_eq!(label(DISPLAY, 59, 0), "Display refresh (60 Hz)");
        assert_eq!(vblank_hz(60), 60);
        assert_eq!(vblank_hz(30), 60);
        assert_eq!(vblank_hz(40), 80);
        assert_eq!(vblank_hz(45), 90);
        assert_eq!(vblank_hz(144), 144);
        assert_eq!(vblank_hz(UNLOCKED_FPS), MAX_VBLANK_HZ);
    }

    #[test]
    fn a_games_own_limit_holds_and_its_vblanks_keep_up() {
        // A game with neither is paced as it was.
        for fps in [30, 40, 45, 60, 90, 144, 1200, UNLOCKED_FPS] {
            assert_eq!(paced(fps, None, 1), (fps, vblank_hz(fps)));
        }
        // Two vblanks a frame, 60 frames a second at most.
        assert_eq!(paced(UNLOCKED_FPS, Some(60), 2), (60, 120));
        assert_eq!(paced(144, Some(60), 2), (60, 120));
        assert_eq!(paced(60, Some(60), 2), (60, 120));
        assert_eq!(paced(45, Some(60), 2), (45, 90));
        assert_eq!(paced(30, Some(60), 2), (30, 60));
        assert_eq!(paced(UNLOCKED_FPS, None, 2), (UNLOCKED_FPS, MAX_VBLANK_HZ));
    }

    #[test]
    fn display_rate_is_pinned_at_the_first_known_one() {
        let slot = AtomicI32::new(0);
        assert_eq!(pinned_display_hz(&slot, 0), 0, "not known yet");
        assert_eq!(pinned_display_hz(&slot, 120), 120);
        // The window moves to a 60 Hz display: the run keeps pacing at 120.
        assert_eq!(pinned_display_hz(&slot, 60), 120);
        assert_eq!(pinned_display_hz(&slot, 0), 120);
    }

    #[test]
    fn variable_refresh_caps_pacing() {
        use present_mode::{LIMIT_NONE, LIMIT_REFRESH, LIMIT_VRR};
        assert_eq!(with_present_limit(UNLOCKED_FPS, 120, LIMIT_VRR), 116);
        assert_eq!(with_present_limit(UNLOCKED_FPS, 144, LIMIT_VRR), 139);
        assert_eq!(with_present_limit(90, 120, LIMIT_VRR), 90);
        assert_eq!(
            with_present_limit(240, 60, LIMIT_VRR),
            240,
            "no cap at 60 Hz"
        );
        assert_eq!(
            with_present_limit(60, 62, LIMIT_VRR),
            60,
            "no cap at or under 60"
        );
        assert_eq!(
            with_present_limit(240, 0, LIMIT_VRR),
            240,
            "refresh not known yet"
        );
        assert_eq!(
            with_present_limit(UNLOCKED_FPS, 120, LIMIT_NONE),
            UNLOCKED_FPS
        );
        assert_eq!(
            with_present_limit(UNLOCKED_FPS, 120, LIMIT_REFRESH),
            UNLOCKED_FPS
        );
        assert_eq!(
            with_present_limit(UNLOCKED_FPS, 120, -1),
            UNLOCKED_FPS,
            "no mode yet"
        );
    }

    #[test]
    fn labels() {
        assert_eq!(label(60, 0, 0), "60 fps (as the game)");
        assert_eq!(label(AUTO, 60, 0), "Automatic (cooler)");
        use present_mode::{LIMIT_NONE, LIMIT_REFRESH, LIMIT_VRR};
        assert_eq!(label(120, 120, LIMIT_REFRESH), "120 fps");
        assert_eq!(
            label(240, 120, LIMIT_REFRESH),
            "240 fps  - the display holds it to 120"
        );
        assert_eq!(label(240, 120, LIMIT_NONE), "240 fps");
        assert_eq!(label(240, 120, -1), "240 fps", "not known yet");
        assert_eq!(label(75, 0, 0), "75 fps (from settings.txt)");
        assert_eq!(
            label(DISPLAY, 120, LIMIT_REFRESH),
            "Display refresh (120 Hz)"
        );
        assert_eq!(
            label(UNLOCKED, 60, LIMIT_REFRESH),
            "Unlocked  - the display holds it to 60"
        );
        assert_eq!(
            label(UNLOCKED, 120, LIMIT_VRR),
            "Unlocked  - variable refresh holds it to 116"
        );
        assert_eq!(
            label(DISPLAY, 144, LIMIT_VRR),
            "Display refresh (144 Hz)  - variable refresh holds it to 139"
        );
        assert_eq!(label(90, 120, LIMIT_VRR), "90 fps");
        // A 60 Hz display gets no variable-refresh cap: the game makes 60 anyway.
        assert_eq!(label(UNLOCKED, 60, LIMIT_VRR), "Unlocked");
    }
}
