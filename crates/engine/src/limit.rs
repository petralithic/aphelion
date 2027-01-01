//! The frame-rate limit that holds now, why, and its changes while the game runs.
//!
//! The player's choice (`APH_FPS_CAP`, with Battery saver's rule [`aphelion_settings::saver_cap`])
//! is read at the start and again at each frame's end from what the Settings menu changed, so a new
//! rate holds from the next frame. It may cross 60 either way: the game's 60 Hz counter goes on
//! from where it was (`acit::clock::Frame60`).
//!
//! Each change is one `[limit]` line in the log, the first at the start:
//! `[limit] fps=40 cap=40 saver=1 screen_hz=120 at=menu why="picked"`.

use std::io::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use perihelion_runtime::rsx::present_mode;

use crate::fps_cap::{self, AUTO, DISPLAY, UNLOCKED, UNLOCKED_FPS};

unsafe extern "C" {
    fn rsx_host_ui_capturing() -> i32;
    /// The refresh rate of the display the window is on, 0 when not known.
    fn rsx_host_ui_display_hz() -> i32;
}

/// The cap that holds, 0 before the first read. The main thread changes it at a frame's end; the
/// others read one value on its own, so relaxed ordering is enough.
static CAP: AtomicI32 = AtomicI32::new(0);
static SAVER: AtomicBool = AtomicBool::new(false);
/// The refresh rate Android says the screen runs at (0 not asked, or not Android).
static SCREEN_HZ: AtomicI32 = AtomicI32::new(0);

/// Why the limit is what it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The rate the player picked.
    Picked,
    /// No limit was picked.
    NoLimit,
    /// The rate of the screen.
    Screen,
    /// Automatic, or a phone's own limit, at its first step.
    Automatic,
    /// The device is warm.
    Heat,
    /// 40 comes unevenly on this screen.
    Uneven40,
    /// Variable refresh stays under the screen's rate.
    Variable,
    /// Automatic rests in the game's menus, loads and cutscenes.
    Away,
    /// Automatic rests behind the Settings menu.
    Menu,
}

impl Why {
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::Picked => "picked",
            Self::NoLimit => "no limit picked",
            Self::Screen => "the screen's rate",
            Self::Automatic => "automatic",
            Self::Heat => "the device is warm",
            Self::Uneven40 => "40 is uneven on this screen",
            Self::Variable => "variable refresh",
            Self::Away => "away from play",
            Self::Menu => "settings menu open",
        }
    }
}

/// The cap for a setting's text and Battery saver.
#[must_use]
pub fn chosen(text: &str, saver: bool) -> i32 {
    fps_cap::parse(if saver {
        aphelion_settings::saver_cap(text)
    } else {
        text
    })
}

/// 40 where the screen shows it evenly: at a multiple of 40, at a variable rate, or before the
/// rate is known. 30 anywhere else.
#[must_use]
pub const fn even_40(display_hz: i32, variable: bool) -> bool {
    display_hz < 10 || variable || fps_cap::display_fps(display_hz) % 40 == 0
}

fn started() -> i32 {
    let saver =
        aphelion_settings::battery_saver_on(std::env::var("APH_BATTERY_SAVER").ok().as_deref());
    let cap = chosen(&std::env::var("APH_FPS_CAP").unwrap_or_default(), saver);
    // Two threads may both come first: they store the same.
    SAVER.store(saver, Ordering::Relaxed);
    CAP.store(cap, Ordering::Relaxed);
    cap
}

/// The cap that holds now. Unset is no cap.
#[must_use]
pub fn cap() -> i32 {
    match CAP.load(Ordering::Relaxed) {
        0 => started(),
        c => c,
    }
}

/// The rate the screen runs at, 0 when not known.
pub fn screen_hz() -> i32 {
    match SCREEN_HZ.load(Ordering::Relaxed) {
        // SAFETY: a plain read of an atomic in the host menu.
        0 => unsafe { rsx_host_ui_display_hz() },
        hz => hz,
    }
}

/// The frame rate the game paces itself to now, [`UNLOCKED_FPS`] for none, and why.
#[must_use]
pub fn now() -> (u32, Why) {
    static PINNED: AtomicI32 = AtomicI32::new(0);
    let cap = cap();
    if cap == AUTO {
        let fps = crate::thermal::live_fps();
        // SAFETY: a plain read of the host menu's state.
        let menu = unsafe { rsx_host_ui_capturing() } != 0;
        return if fps > 30 && menu {
            (30, Why::Menu)
        } else if fps > 30 && crate::thermal::away_now() {
            (30, Why::Away)
        } else {
            (fps, heat())
        };
    }
    if crate::thermal::eases(cap) {
        // A phone: at most what its screen shows, less as it heats up.
        return (crate::thermal::live_phone_fps(), heat());
    }
    let hz = screen_hz();
    let limit = present_mode::current_limit();
    if cap == 40 && !even_40(hz, limit == present_mode::LIMIT_VRR) {
        return (30, Why::Uneven40);
    }
    let (fps, why) = match cap {
        DISPLAY => (
            fps_cap::game_fps(cap, fps_cap::pinned_display_hz(&PINNED, hz)),
            Why::Screen,
        ),
        UNLOCKED => (UNLOCKED_FPS, Why::NoLimit),
        _ => (fps_cap::game_fps(cap, 0), Why::Picked),
    };
    // Variable refresh follows the display the window is on now.
    let under = fps_cap::with_present_limit(fps, hz, limit);
    (under, if under < fps { Why::Variable } else { why })
}

fn heat() -> Why {
    if crate::thermal::current() == crate::thermal::Thermal::Nominal {
        Why::Automatic
    } else {
        Why::Heat
    }
}

/// `fps` as the log says it.
#[must_use]
pub fn rate(fps: u32) -> String {
    if fps == UNLOCKED_FPS {
        "none".into()
    } else {
        fps.to_string()
    }
}

/// What a `[limit]` line says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Said {
    fps: u32,
    cap: i32,
    saver: bool,
    hz: i32,
    why: Why,
}

impl Said {
    /// The line after `before` (`None` at the start), or `None` when nothing changed.
    fn line(&self, before: Option<&Self>) -> Option<String> {
        let at = match before {
            None => "start",
            Some(b) if b == self => return None,
            Some(b) if (b.cap, b.saver) != (self.cap, self.saver) => "menu",
            Some(b) if (b.fps, b.why) == (self.fps, self.why) => return None,
            Some(b) if self.why == Why::Heat || b.why == Why::Heat => "heat",
            Some(_) => "screen",
        };
        Some(format!(
            "[limit] fps={} cap={} saver={} screen_hz={} at={at} why=\"{}\"",
            rate(self.fps),
            fps_cap::setting(self.cap),
            i32::from(self.saver),
            self.hz,
            self.why.text()
        ))
    }
}

/// The main thread at its frame end: takes what the Settings menu changed, asks an Android screen
/// for a rate that fits, and logs the limit when it changed.
pub fn frame_end() {
    use perihelion_runtime::host_ui::items::picked;
    static LAST: Mutex<Option<Said>> = Mutex::new(None);
    let was = cap();
    let text = tried().or_else(|| picked("APH_FPS_CAP"));
    let saver = picked("APH_BATTERY_SAVER").map_or_else(
        || SAVER.load(Ordering::Relaxed),
        |v| aphelion_settings::battery_saver_on(Some(&v)),
    );
    let new = match text {
        Some(t) => chosen(&t, saver),
        None if saver && was == UNLOCKED => AUTO,
        None => was,
    };
    CAP.store(new, Ordering::Relaxed);
    SAVER.store(saver, Ordering::Relaxed);
    #[cfg(target_os = "android")]
    fit_screen(new);
    let (fps, why) = now();
    // Resting away from play has its own line (`thermal`).
    if matches!(why, Why::Away | Why::Menu) {
        return;
    }
    let said = Said {
        fps,
        cap: new,
        saver,
        hz: screen_hz(),
        why,
    };
    let Ok(mut last) = LAST.lock() else { return };
    if let Some(line) = said.line(last.as_ref()) {
        let _ = writeln!(std::io::stderr(), "{line}");
    }
    *last = Some(said);
}

/// `APH_FPS_CAP_TRY`, for test runs with nobody at the menu: `20:60,40:120` is 60 from 20 s after
/// the first frame and 120 from 40 s. The rate due now.
fn tried() -> Option<String> {
    use std::sync::OnceLock;
    static PLAN: OnceLock<Option<(std::time::Instant, String)>> = OnceLock::new();
    let plan = PLAN.get_or_init(|| {
        let plan = std::env::var("APH_FPS_CAP_TRY").ok()?;
        Some((std::time::Instant::now(), plan))
    });
    let (from, plan) = plan.as_ref()?;
    due(plan, from.elapsed().as_secs_f64()).map(str::to_owned)
}

fn due(plan: &str, now: f64) -> Option<&str> {
    let mut steps = plan.split(',').filter_map(|s| s.split_once(':'));
    steps
        .rfind(|(at, _)| at.trim().parse::<f64>().is_ok_and(|at| at <= now))
        .map(|(_, cap)| cap)
}

/// Asks the screen for a rate `cap` fits (`RecompActivity.fitScreen`) and takes the one it runs at:
/// at each change, and every 2 s, since Android switches in its own time and may refuse.
#[cfg(target_os = "android")]
fn fit_screen(cap: i32) {
    use std::time::{Duration, Instant};
    static ASKED: Mutex<Option<(i32, Instant)>> = Mutex::new(None);
    let Ok(mut asked) = ASKED.lock() else { return };
    if asked.is_some_and(|(c, t)| c == cap && t.elapsed() < Duration::from_secs(2)) {
        return;
    }
    *asked = Some((cap, Instant::now()));
    if let Some(hz) = crate::android_restart::fit_screen(cap) {
        SCREEN_HZ.store(hz, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_saver_takes_the_chosen_rate() {
        assert_eq!(chosen("40", true), 40);
        assert_eq!(chosen("30", true), 30);
        // The preset that knows no rate: Automatic, not No limit.
        assert_eq!(chosen("unlocked", true), AUTO);
        assert_eq!(chosen("", true), AUTO);
        assert_eq!(chosen("unlocked", false), UNLOCKED);
    }

    #[test]
    fn a_test_run_changes_the_rate_on_time() {
        let plan = "20:60,40:unlocked";
        assert_eq!(due(plan, 5.0), None);
        assert_eq!(due(plan, 20.0), Some("60"));
        assert_eq!(due(plan, 99.0), Some("unlocked"));
    }

    #[test]
    fn forty_needs_a_screen_that_shows_it_evenly() {
        for hz in [0, 40, 80, 119, 120, 240] {
            assert!(even_40(hz, false), "{hz}");
        }
        for hz in [60, 90, 144, 165] {
            assert!(!even_40(hz, false), "{hz}");
            assert!(even_40(hz, true), "{hz} variable");
        }
    }

    #[test]
    fn the_log_says_the_limit_at_the_start_and_at_each_change() {
        let full = Said {
            fps: UNLOCKED_FPS,
            cap: UNLOCKED,
            saver: false,
            hz: 165,
            why: Why::NoLimit,
        };
        assert_eq!(
            full.line(None).unwrap(),
            "[limit] fps=none cap=unlocked saver=0 screen_hz=165 at=start why=\"no limit picked\""
        );
        assert_eq!(full.line(Some(&full)), None);
        let uneven = Said {
            fps: 30,
            cap: 40,
            saver: true,
            why: Why::Uneven40,
            ..full
        };
        assert_eq!(
            uneven.line(Some(&full)).unwrap(),
            "[limit] fps=30 cap=40 saver=1 screen_hz=165 at=menu why=\"40 is uneven on this screen\""
        );
        let even = Said {
            fps: 40,
            hz: 120,
            why: Why::Picked,
            ..uneven
        };
        assert!(
            even.line(Some(&uneven))
                .unwrap()
                .contains("at=screen why=\"picked\"")
        );
        // The screen's rate alone, with the same limit, is no news.
        assert_eq!(Said { hz: 60, ..even }.line(Some(&even)), None);
    }
}
