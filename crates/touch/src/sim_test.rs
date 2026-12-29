//! Touches for checks in the iPhone and iPad Simulator, which has no command to tap.
//!
//! With `APH_TOUCH_TEST=FILE` in the app's environment, each line `X0 Y0 X1 Y1 MS` written to
//! FILE is one finger, in fractions of the screen: down at the first point, over to the second
//! within 0.2 s, up after MS milliseconds in all. The file is emptied when its lines are taken.
//! The touches are SDL's finger events, so they take the controls' whole path but for UIKit.
//! Simulator builds only.

use crate::sdl::event::{FINGERDOWN, FINGERMOTION, FINGERUP, Raw, SIZE};

/// One finger's way.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Swipe {
    from: [f32; 2],
    to: [f32; 2],
    ms: u64,
}

impl Swipe {
    /// A line of the file; None when it isn't five numbers.
    fn parse(line: &str) -> Option<Self> {
        let v = line
            .split_whitespace()
            .map(|w| w.parse().ok())
            .collect::<Option<Vec<f32>>>()?;
        let [x0, y0, x1, y1, ms] = v[..] else {
            return None;
        };
        Some(Self {
            from: [x0, y0],
            to: [x1, y1],
            ms: ms as u64,
        })
    }

    /// Where the finger is `t` milliseconds after it lands.
    fn at(&self, t: u64) -> [f32; 2] {
        let k = (t as f32 / 200.0).min(1.0);
        [0, 1].map(|i| k.mul_add(self.to[i] - self.from[i], self.from[i]))
    }
}

/// `SDL_TouchFingerEvent` of finger 1 on touch device 1.
fn event(kind: u32, [x, y]: [f32; 2]) -> Raw {
    let mut b = [0; SIZE];
    b[0..4].copy_from_slice(&kind.to_ne_bytes());
    b[8..16].copy_from_slice(&1_i64.to_ne_bytes());
    b[16..24].copy_from_slice(&1_i64.to_ne_bytes());
    b[24..28].copy_from_slice(&x.to_ne_bytes());
    b[28..32].copy_from_slice(&y.to_ne_bytes());
    Raw(b)
}

/// Plays one finger through `push`, waiting with `sleep` (milliseconds).
fn play(s: &Swipe, mut push: impl FnMut(Raw), mut sleep: impl FnMut(u64)) {
    const STEP: u64 = 16;
    push(event(FINGERDOWN, s.from));
    let mut t = 0;
    while t < s.ms {
        sleep(STEP);
        t += STEP;
        push(event(FINGERMOTION, s.at(t)));
    }
    push(event(FINGERUP, s.at(t)));
}

/// Starts following the file, when there is one.
#[cfg(all(feature = "sdl", target_os = "ios"))]
pub fn start() {
    use std::time::Duration;

    unsafe extern "C" {
        fn SDL_PushEvent(event: *mut Raw) -> std::ffi::c_int;
    }
    let Some(file) = std::env::var_os("APH_TOUCH_TEST") else {
        return;
    };
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let lines = std::fs::read_to_string(&file).unwrap_or_default();
            if lines.is_empty() || std::fs::write(&file, "").is_err() {
                continue;
            }
            for swipe in lines.lines().filter_map(Swipe::parse) {
                eprintln!("[ios] touch test: {swipe:?}");
                play(
                    &swipe,
                    |mut e| {
                        // SAFETY: a whole SDL_Event, which SDL copies; any thread may push.
                        unsafe { SDL_PushEvent(&raw mut e) };
                    },
                    |ms| std::thread::sleep(Duration::from_millis(ms)),
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::Kind;
    use crate::sdl::event::finger;

    #[test]
    fn a_line_is_one_finger_down_across_and_up() {
        let s = Swipe::parse("0.1 0.5 0.3 0.5 480").unwrap();
        let mut events = Vec::new();
        let mut slept = 0;
        play(&s, |e| events.push(finger(&e).unwrap()), |ms| slept += ms);
        assert_eq!(slept, 480);
        assert_eq!(events[0], (Kind::Down, 1, 1, 0.1, 0.5));
        let last = events.len() - 1;
        assert!(events[1..last].iter().all(|e| e.0 == Kind::Move));
        assert_eq!(events[last].0, Kind::Up);
        // There by 0.2 s, and held.
        for e in &events[13..] {
            assert!((e.3 - 0.3).abs() < 1e-6, "{e:?}");
        }
    }

    #[test]
    fn other_lines_are_skipped() {
        for line in ["", "tap", "0.1 0.2 0.3 0.4", "0.1 0.2 0.3 0.4 50 6"] {
            assert_eq!(Swipe::parse(line), None);
        }
    }
}
