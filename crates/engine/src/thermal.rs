//! Automatic (cooler): the frame-rate choice that eases off as the device heats up, for fanless
//! Macs and phones, where a long fight throttles the CPU and GPU until frames and audio fall
//! behind.
//!
//! The system's thermal state (macOS `ProcessInfo.thermalState`, Android
//! `PowerManager` thermal status; `APH_THERMAL_FORCE=fair|serious|critical` forces one) picks a
//! [`Step`]:
//!
//! - nominal: 60 fps (the display's rate when that is lower), every effect as set;
//! - fair: 45 fps where the display shows it evenly (variable refresh, or a refresh that is a
//!   multiple of 45), else 60 with the costliest Remastered effect off;
//! - serious: Steady 30 with the costly Remastered effects ([`SHED`]) off;
//! - critical: Steady 30 and the Classic look.
//!
//! The [`Governor`] moves one step at a time, at most once every [`MIN_STEP_S`], and steps back
//! toward cooler settings only once the state has stayed lower for [`COOL_S`], so a state that
//! flickers at a boundary does not make the picture flicker with it. Only Automatic's own
//! choices move: a player who picked a frame rate gets that rate, and an effect switched on or
//! off by hand (`APH_REMASTER_<KEY>`) stays as set.
//!
//! On a phone, No limit and Match the screen ease off too ([`phone_fps`]): frames the screen can't
//! show are only heat, and a phone left at full speed ends up throttled below 60 by Android.
//!
//! Away from play Automatic also holds 30 fps: the game's own menus (title, pause, map), loads
//! and cutscenes, told apart from play by the game's camera standing still for [`AWAY_S`]
//! ([`Away`], from `aphelion_mouse::camera_takes`), and the Settings menu.

/// The system's thermal state, as both platforms grade it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Thermal {
    Nominal,
    Fair,
    Serious,
    Critical,
}

impl Thermal {
    /// `APH_THERMAL_FORCE`'s text (`nominal`, `fair`, `serious`, `critical`; any case).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "nominal" => Some(Self::Nominal),
            "fair" => Some(Self::Fair),
            "serious" => Some(Self::Serious),
            "critical" => Some(Self::Critical),
            _ => None,
        }
    }

    /// macOS `NSProcessInfoThermalState` (0 nominal to 3 critical).
    #[must_use]
    pub const fn from_macos(state: i64) -> Self {
        match state {
            i64::MIN..=0 => Self::Nominal,
            1 => Self::Fair,
            2 => Self::Serious,
            _ => Self::Critical,
        }
    }

    /// Android `PowerManager.THERMAL_STATUS_*` (0 none, 1 light, 2 moderate, 3 severe, 4
    /// critical, 5 emergency, 6 shutdown).
    #[must_use]
    pub const fn from_android(status: i32) -> Self {
        match status {
            i32::MIN..=0 => Self::Nominal,
            1 => Self::Fair,
            2 | 3 => Self::Serious,
            _ => Self::Critical,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Nominal => "nominal",
            Self::Fair => "fair",
            Self::Serious => "serious",
            Self::Critical => "critical",
        }
    }
}

/// How far Automatic has eased off: one step a [`Thermal`] state.
pub type Step = Thermal;

/// The fewest seconds between two steps.
pub const MIN_STEP_S: f64 = 10.0;
/// How long the state must stay below the step before Automatic steps back toward it.
pub const COOL_S: f64 = 30.0;

/// The Remastered effects serious turns off, costliest first; fair turns off the first when
/// it cannot drop to 45. Keys of [`crate::remaster::FEATURES`].
pub const SHED: &[&str] = &[
    "rt_shadows",
    "ssr",
    "fog_scatter",
    "sun_shafts",
    "ambient_occlusion",
    "fur",
    "object_motion_blur",
    "motion_blur",
    "dof",
    "wide_bloom",
];

/// The state machine: feed it the thermal state now and then with the time in seconds.
#[derive(Clone, Debug)]
pub struct Governor {
    step: Step,
    /// When the step last changed (None: never).
    changed_at: Option<f64>,
    /// Since when the state has been below the step (None: it is not).
    cool_since: Option<f64>,
}

impl Default for Governor {
    fn default() -> Self {
        Self::new()
    }
}

impl Governor {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            step: Thermal::Nominal,
            changed_at: None,
            cool_since: None,
        }
    }

    #[must_use]
    pub const fn step(&self) -> Step {
        self.step
    }

    /// The state at time `now` (seconds, any origin, never going back); the new step when it
    /// changed.
    pub fn update(&mut self, now: f64, state: Thermal) -> Option<Step> {
        if state >= self.step {
            self.cool_since = None;
        } else if self.cool_since.is_none() {
            self.cool_since = Some(now);
        }
        let rested = self.changed_at.is_none_or(|t| now - t >= MIN_STEP_S);
        let next = if state > self.step && rested {
            hotter(self.step)
        } else if state < self.step && rested && self.cool_since.is_some_and(|t| now - t >= COOL_S)
        {
            cooler(self.step)
        } else {
            return None;
        };
        self.step = next;
        self.changed_at = Some(now);
        // A further step back waits for its own spell below.
        self.cool_since = (state < next).then_some(now);
        Some(next)
    }
}

const fn hotter(s: Step) -> Step {
    match s {
        Thermal::Nominal => Thermal::Fair,
        Thermal::Fair => Thermal::Serious,
        Thermal::Serious | Thermal::Critical => Thermal::Critical,
    }
}

const fn cooler(s: Step) -> Step {
    match s {
        Thermal::Nominal | Thermal::Fair => Thermal::Nominal,
        Thermal::Serious => Thermal::Fair,
        Thermal::Critical => Thermal::Serious,
    }
}

/// Whether a display shows 45 fps evenly: with variable refresh, or a refresh rate that is a
/// multiple of 45 (90, 180 Hz).
#[must_use]
pub const fn shows_45(display_hz: i32, variable_refresh: bool) -> bool {
    variable_refresh || (display_hz >= 90 && display_hz % 45 == 0)
}

/// The frame rate Automatic paces to at step `s`. `display_hz` 0 is not known yet.
#[must_use]
pub fn fps(s: Step, display_hz: i32, variable_refresh: bool) -> u32 {
    let top = if display_hz >= 10 {
        crate::fps_cap::display_fps(display_hz).clamp(10, 60) as u32
    } else {
        60
    };
    match s {
        Thermal::Nominal => top,
        Thermal::Fair if shows_45(display_hz, variable_refresh) => top.min(45),
        Thermal::Fair => top,
        Thermal::Serious | Thermal::Critical => top.min(30),
    }
}

/// The most frames a second a phone makes at step `s` when the player set no rate of their own: the
/// screen's rate, then 90, then just over 60: No limit is no choice of 60 or less.
#[must_use]
pub const fn phone_fps(s: Step, display_hz: i32) -> u32 {
    let screen = if display_hz > 60 {
        crate::fps_cap::display_fps(display_hz) as u32
    } else {
        61
    };
    let most = match s {
        Thermal::Nominal => screen,
        Thermal::Fair => 90,
        Thermal::Serious | Thermal::Critical => 61,
    };
    if screen < most { screen } else { most }
}

/// The cap `cap` eases off by heat on this device: Automatic everywhere, and a phone's
/// [`phone_fps`] ones.
#[must_use]
pub const fn eases(cap: i32) -> bool {
    cap == crate::fps_cap::AUTO
        || cfg!(target_os = "android")
            && (cap == crate::fps_cap::UNLOCKED || cap == crate::fps_cap::DISPLAY)
}

/// How many [`SHED`] effects step `s` turns off (critical goes to Classic instead).
#[must_use]
pub const fn shed(s: Step, display_hz: i32, variable_refresh: bool) -> usize {
    match s {
        Thermal::Nominal => 0,
        Thermal::Fair if shows_45(display_hz, variable_refresh) => 0,
        Thermal::Fair => 1,
        Thermal::Serious | Thermal::Critical => SHED.len(),
    }
}

/// The one-line note a step change shows, e.g. `Cooling: 45 fps`.
#[must_use]
pub fn note(s: Step, f: u32, shed: usize) -> String {
    match s {
        Thermal::Nominal => format!("Cooled down: {f} fps"),
        Thermal::Critical => format!("Cooling: {f} fps, Classic look"),
        _ if shed > 0 => format!("Cooling: {f} fps, fewer effects"),
        _ => format!("Cooling: {f} fps"),
    }
}

/// How long the game's camera stands still before Automatic counts the game as away from play.
pub const AWAY_S: f64 = 2.0;

/// Play or away, from the game's camera: its count of takes moves every frame of play and
/// stands still in menus, the map, loads and cutscenes. Away after [`AWAY_S`] without a take,
/// back in play at the next one.
#[derive(Clone, Copy, Debug, Default)]
pub struct Away {
    takes: u64,
    since: f64,
    away: bool,
}

impl Away {
    /// The camera's count `takes` at `now` (seconds); returns whether the game is away.
    pub fn update(&mut self, now: f64, takes: u64) -> bool {
        if takes != self.takes {
            self.takes = takes;
            self.since = now;
            self.away = false;
        } else if now - self.since >= AWAY_S {
            self.away = true;
        }
        self.away
    }
}

// ---- The running game -------------------------------------------------------------------

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// The step the game is at (a [`Thermal`] as 0 to 3). Relaxed: a setting read once a frame.
static STEP: AtomicU8 = AtomicU8::new(0);
/// The cap is one that [`eases`] (as the last [`frame_end`] had it).
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The game is away from play ([`Away`]), as the last [`frame_end`] saw it.
static AWAY: AtomicBool = AtomicBool::new(false);

/// Whether Automatic holds the game at 30 now because it is away from play.
#[must_use]
pub fn away_now() -> bool {
    ACTIVE.load(Ordering::Relaxed) && AWAY.load(Ordering::Relaxed)
}

const fn from_u8(v: u8) -> Thermal {
    match v {
        0 => Thermal::Nominal,
        1 => Thermal::Fair,
        2 => Thermal::Serious,
        _ => Thermal::Critical,
    }
}

/// The step now (nominal unless Automatic is the cap).
#[must_use]
pub fn current() -> Step {
    if ACTIVE.load(Ordering::Relaxed) {
        from_u8(STEP.load(Ordering::Relaxed))
    } else {
        Thermal::Nominal
    }
}

/// Whether Automatic has the Classic look on now (critical).
#[must_use]
pub fn classic_now() -> bool {
    current() == Thermal::Critical
}

/// Whether Automatic has effect `key` off now. `display_hz` and `variable_refresh` as for
/// [`shed`].
#[must_use]
pub fn sheds(key: &str, display_hz: i32, variable_refresh: bool) -> bool {
    let n = shed(current(), display_hz, variable_refresh);
    SHED.iter().take(n).any(|k| *k == key)
}

/// The system's state now: `APH_THERMAL_FORCE` when set, else the platform's (low-power mode
/// counts as at least fair on a Mac). Nominal where neither says.
pub fn read_state() -> Thermal {
    static FORCE: std::sync::OnceLock<Option<Thermal>> = std::sync::OnceLock::new();
    if let Some(t) = *FORCE.get_or_init(|| {
        std::env::var("APH_THERMAL_FORCE")
            .ok()
            .and_then(|v| Thermal::parse(&v))
    }) {
        return t;
    }
    platform_state()
}

#[cfg(target_os = "macos")]
fn platform_state() -> Thermal {
    let p = objc2_foundation::NSProcessInfo::processInfo();
    let t = Thermal::from_macos(p.thermalState().0 as i64);
    if p.isLowPowerModeEnabled() {
        t.max(Thermal::Fair)
    } else {
        t
    }
}

#[cfg(target_os = "android")]
fn platform_state() -> Thermal {
    Thermal::from_android(crate::android_restart::thermal_status().unwrap_or(0))
}

#[cfg(not(any(target_os = "macos", target_os = "android")))]
const fn platform_state() -> Thermal {
    Thermal::Nominal
}

unsafe extern "C" {
    fn rsx_host_ui_display_hz() -> i32;
    /// The host menu's one-line notice (Perihelion's rsx_host_ui.c).
    fn rsx_host_ui_note(line: *const std::ffi::c_char);
}

/// The display's rate and whether it varies, as [`frame_end`] last read them (the effect
/// switches read these each frame; only the frame end calls into the host menu).
static DISPLAY_HZ: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static VRR: AtomicBool = AtomicBool::new(false);

fn display() -> (i32, bool) {
    (
        DISPLAY_HZ.load(Ordering::Relaxed),
        VRR.load(Ordering::Relaxed),
    )
}

/// The display's rate and whether it varies, from the host menu and the present mode.
fn read_display() -> (i32, bool) {
    // SAFETY: a plain read of an atomic in the host menu.
    let hz = unsafe { rsx_host_ui_display_hz() };
    let vrr = perihelion_runtime::rsx::present_mode::current_limit()
        == perihelion_runtime::rsx::present_mode::LIMIT_VRR;
    (hz, vrr)
}

/// The pace of a phone without a rate of the player's own now ([`phone_fps`] of the current step).
#[must_use]
pub fn live_phone_fps() -> u32 {
    phone_fps(current(), display().0)
}

/// The pace Automatic gives now ([`fps`] of the current step).
#[must_use]
pub fn live_fps() -> u32 {
    let (hz, vrr) = display();
    fps(current(), hz, vrr)
}

/// Whether Automatic sheds effect `key` now.
#[must_use]
pub fn sheds_now(key: &str) -> bool {
    if !ACTIVE.load(Ordering::Relaxed) || current() == Thermal::Nominal {
        return false;
    }
    let (hz, vrr) = display();
    sheds(key, hz, vrr)
}

/// The main thread at its frame end: with a cap that [`eases`], reads the state once a
/// second and moves the step, logging each move and showing its note.
pub fn frame_end(cap: i32) {
    static G: Mutex<Option<(std::time::Instant, f64, Governor, Away)>> = Mutex::new(None);
    if !eases(cap) {
        // Another rate was picked while the game ran: nothing is eased off any more.
        ACTIVE.store(false, Ordering::Relaxed);
        AWAY.store(false, Ordering::Relaxed);
        return;
    }
    let auto = cap == crate::fps_cap::AUTO;
    ACTIVE.store(true, Ordering::Relaxed);
    let Ok(mut g) = G.lock() else { return };
    let (t0, last, gov, away) = g.get_or_insert_with(|| {
        (
            std::time::Instant::now(),
            -1.0,
            Governor::new(),
            Away::default(),
        )
    });
    let now = t0.elapsed().as_secs_f64();
    let was = AWAY.load(Ordering::Relaxed);
    // Only Automatic slows down away from play.
    let is = auto && away.update(now, aphelion_mouse::camera_takes());
    if is != was {
        AWAY.store(is, Ordering::Relaxed);
        let _ = writeln!(
            std::io::stderr(),
            "[thermal] {} at {now:.0} s",
            if is {
                "away from play: 30 fps"
            } else {
                "back in play"
            }
        );
    }
    if *last >= 0.0 && now - *last < 1.0 {
        return;
    }
    *last = now;
    let (hz, vrr) = read_display();
    DISPLAY_HZ.store(hz, Ordering::Relaxed);
    VRR.store(vrr, Ordering::Relaxed);
    let state = read_state();
    let Some(s) = gov.update(now, state) else {
        return;
    };
    STEP.store(s as u8, Ordering::Relaxed);
    let fps = if auto {
        fps(s, hz, vrr)
    } else {
        phone_fps(s, hz)
    };
    let text = note(s, fps, shed(s, hz, vrr));
    let shed_n = shed(s, hz, vrr);
    let _ = writeln!(
        std::io::stderr(),
        "[thermal] state {}: step {} at {now:.0} s, {} fps{}{}",
        state.name(),
        s.name(),
        fps,
        if shed_n > 0 {
            format!(", off: {}", SHED[..shed_n].join(", "))
        } else {
            String::new()
        },
        if s == Thermal::Critical {
            ", Classic look"
        } else {
            ""
        },
    );
    if let Ok(line) = std::ffi::CString::new(text) {
        // SAFETY: a NUL-terminated string, copied by the host menu.
        unsafe { rsx_host_ui_note(line.as_ptr()) };
    }
}

use std::io::Write as _;

#[cfg(test)]
mod tests {
    use super::*;

    fn run(g: &mut Governor, from: f64, to: f64, state: Thermal) -> Vec<(f64, Step)> {
        let mut out = Vec::new();
        let mut t = from;
        while t <= to {
            if let Some(s) = g.update(t, state) {
                out.push((t, s));
            }
            t += 1.0;
        }
        out
    }

    #[test]
    fn heats_one_step_at_a_time_every_ten_seconds() {
        let mut g = Governor::new();
        let steps = run(&mut g, 0.0, 40.0, Thermal::Critical);
        assert_eq!(
            steps,
            [
                (0.0, Thermal::Fair),
                (10.0, Thermal::Serious),
                (20.0, Thermal::Critical)
            ]
        );
    }

    #[test]
    fn cools_only_after_thirty_seconds_below_each_step() {
        let mut g = Governor::new();
        run(&mut g, 0.0, 20.0, Thermal::Serious);
        assert_eq!(g.step(), Thermal::Serious);
        let steps = run(&mut g, 21.0, 120.0, Thermal::Nominal);
        assert_eq!(steps, [(51.0, Thermal::Fair), (81.0, Thermal::Nominal)]);
    }

    #[test]
    fn a_state_flickering_at_the_boundary_holds_the_step() {
        let mut g = Governor::new();
        g.update(0.0, Thermal::Fair);
        let mut changes = 0;
        for i in 1..200 {
            let s = if i % 20 < 15 {
                Thermal::Nominal
            } else {
                Thermal::Fair
            };
            changes += usize::from(g.update(f64::from(i), s).is_some());
        }
        assert_eq!((g.step(), changes), (Thermal::Fair, 0));
    }

    #[test]
    fn a_hotter_state_waits_out_the_last_step() {
        let mut g = Governor::new();
        assert_eq!(g.update(0.0, Thermal::Fair), Some(Thermal::Fair));
        assert_eq!(g.update(5.0, Thermal::Serious), None);
        assert_eq!(g.update(10.0, Thermal::Serious), Some(Thermal::Serious));
    }

    #[test]
    fn rates_and_effects_by_step() {
        // A 60 Hz laptop panel: fair holds 60 and sheds one effect.
        assert_eq!(
            (
                fps(Thermal::Fair, 60, false),
                shed(Thermal::Fair, 60, false)
            ),
            (60, 1)
        );
        // 120 Hz ProMotion (variable) and a 90 Hz panel show 45 evenly.
        assert_eq!(
            (
                fps(Thermal::Fair, 120, true),
                shed(Thermal::Fair, 120, true)
            ),
            (45, 0)
        );
        assert_eq!(fps(Thermal::Fair, 90, false), 45);
        assert_eq!(fps(Thermal::Nominal, 120, true), 60);
        assert_eq!(fps(Thermal::Nominal, 50, false), 50);
        assert_eq!(fps(Thermal::Serious, 0, false), 30);
        assert_eq!(shed(Thermal::Serious, 60, false), SHED.len());
        let said = |s, hz, vrr| note(s, fps(s, hz, vrr), shed(s, hz, vrr));
        assert_eq!(said(Thermal::Fair, 120, true), "Cooling: 45 fps");
        assert_eq!(
            said(Thermal::Critical, 60, false),
            "Cooling: 30 fps, Classic look"
        );
    }

    #[test]
    fn a_phone_never_outruns_its_screen_nor_drops_to_60() {
        for hz in [0, 59, 60, 90, 119, 120, 144, 165] {
            let mut last = u32::MAX;
            for s in [
                Thermal::Nominal,
                Thermal::Fair,
                Thermal::Serious,
                Thermal::Critical,
            ] {
                let f = phone_fps(s, hz);
                assert!(
                    f > 60 && f <= last && f as i32 <= hz.max(60) + 1,
                    "{hz} {f}"
                );
                last = f;
            }
        }
        assert_eq!(phone_fps(Thermal::Nominal, 165), 165);
        assert_eq!(phone_fps(Thermal::Fair, 165), 90);
        assert_eq!(phone_fps(Thermal::Serious, 165), 61);
    }

    #[test]
    fn a_rate_the_player_picked_stays() {
        assert!(eases(crate::fps_cap::AUTO));
        assert!(!eases(60) && !eases(144));
        // A computer runs as fast as it can.
        assert_eq!(eases(crate::fps_cap::UNLOCKED), cfg!(target_os = "android"));
    }

    #[test]
    fn platform_states_and_the_override_parse() {
        assert_eq!(Thermal::from_macos(2), Thermal::Serious);
        assert_eq!(Thermal::from_android(3), Thermal::Serious);
        assert_eq!(Thermal::from_android(5), Thermal::Critical);
        assert_eq!(Thermal::parse(" Critical "), Some(Thermal::Critical));
        assert_eq!(Thermal::parse("warm"), None);
    }

    #[test]
    fn away_after_two_seconds_without_the_camera_and_back_at_once() {
        let mut a = Away::default();
        assert!(!a.update(0.0, 1));
        assert!(!a.update(1.9, 1));
        assert!(a.update(2.0, 1));
        assert!(a.update(30.0, 1));
        assert!(!a.update(30.1, 2), "a take is play again");
        assert!(!a.update(31.0, 3));
        assert!(!a.update(32.9, 3));
        assert!(a.update(33.0, 3));
    }

    #[cfg(feature = "game-acit")]
    #[test]
    fn shed_keys_are_remaster_features() {
        for k in SHED {
            assert!(
                crate::remaster::FEATURES.iter().any(|f| f.key == *k),
                "{k} is not a remaster feature"
            );
        }
    }
}
