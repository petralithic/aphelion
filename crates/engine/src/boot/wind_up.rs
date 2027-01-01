//! Jumps that push as long as on the console, for the games whose game.toml has `[half_step]`
//! with a `push` (acit-lift's wind_up.rs patches the load that goes through here).
//! `APH_GAME_PATCHES=0` or `APH_HALF_STEP=0` leaves the game's own time.
//!
//! A jump first plays a wind-up. In the first frame that finds it over, the push starts, and it
//! grows until the jump's own time reaches a limit. That time runs from the press, so the part of
//! a frame by which the push starts late is lost at the end. A console's frames end with the
//! wind-up, 4 frames of 1/60 s, and lose nothing; at 90 frames a second a jump lost up to 11 ms
//! of 133 and was up to 4% lower, each time another height. Here the limit is later by what the
//! start was. The jump's own time and limit stay the game's.

use super::half_step::{float, on};
use std::sync::{Mutex, PoisonError};

/// Offsets in a jump's state: its time, when its phase began, the limit of the push's growth, and
/// where the wind-up's animation begins and is over.
const TIME: u32 = 0xC;
const SINCE: u32 = 0x18;
const BEGIN: u32 = 0x44;
const OVER: u32 = 0x48;
/// Offsets in the game clock: its time, the step the game moves by, and the one before slow motion.
const NOW: u32 = 0xB4;
const STEP: u32 = 0xA4;
const REAL_STEP: u32 = 0x44;
/// An animation's frames in a second.
const ANIMATION: f32 = 30.0;

/// How much longer the push grows when it starts at the jump's `time`, after a wind-up from
/// `begin` to `over`. The game moves by `step` seconds; the frame took `real` seconds, which is
/// more in slow motion. `hz` is the console's frame rate.
pub fn longer(begin: f32, over: f32, time: f32, step: f32, real: f32, hz: u32) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "30 or 60")]
    let console = 1.0 / hz as f32;
    // The game's own for a jump without a wind-up.
    if !(real > 0.0 && step > 0.0 && begin < over) {
        return 0.0;
    }
    let took = (over - begin) / ANIMATION;
    let frame = console * step / real;
    let late = time - took;
    // More than a frame isn't a late start: the game does something else.
    if !(-1e-4..=frame.max(step)).contains(&late) {
        return 0.0;
    }
    // A wind-up that ends within a console's frame starts the push late there too.
    let consoles = ((took / frame - 1e-2).ceil() * frame - took).max(0.0);
    let longer = late.max(0.0) - consoles;
    // At the console's rate only rounding is left: the game's own, to the bit.
    if longer.abs() < 1e-4 { 0.0 } else { longer }
}

/// By how much one jump's limit is later.
#[derive(Debug, Clone, Copy)]
struct Start {
    state: u32,
    /// When its push began, as the state has it.
    since: u32,
    longer: f32,
}

/// The game has jump states for each of four players.
#[derive(Debug)]
struct Starts {
    last: [Start; 4],
    next: usize,
}

impl Starts {
    const NEW: Self = Self {
        last: [Start {
            state: 0,
            since: 0,
            longer: 0.0,
        }; 4],
        next: 0,
    };

    /// Takes the place of the state's last start, or else of the oldest new one.
    fn keep(&mut self, new: Start) {
        if let Some(s) = self.last.iter_mut().find(|s| s.state == new.state) {
            *s = new;
        } else {
            self.last[self.next] = new;
            self.next = (self.next + 1) % self.last.len();
        }
    }

    fn of(&self, state: u32, since: u32) -> f32 {
        let its = |s: &&Start| s.state == state && s.since == since;
        self.last.iter().find(its).map_or(0.0, |s| s.longer)
    }
}

static STARTS: Mutex<Starts> = Mutex::new(Starts::NEW);

/// The limit of the push's growth for the jump state at `state`; the game has just loaded `limit`
/// from there. `clock` is the game clock's address. See [`longer`].
///
/// # Safety
/// `state` is one of the guest's jump states, and `clock` its game clock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_push_limit(state: u32, limit: f64, clock: u32, hz: u32) -> f64 {
    if !on() {
        return limit;
    }
    // SAFETY: the guest's own state and clock.
    let at = |a: u32, offset: u32| unsafe { float(a.wrapping_add(offset)) };
    let since = at(state, SINCE).to_bits();
    let mut starts = STARTS.lock().unwrap_or_else(PoisonError::into_inner);
    // The frame in which the push starts: the state's time hasn't had this frame's step yet.
    if since == at(clock, NOW).to_bits() {
        let longer = longer(
            at(state, BEGIN),
            at(state, OVER),
            at(state, TIME),
            at(clock, STEP),
            at(clock, REAL_STEP),
            hz,
        );
        starts.keep(Start {
            state,
            since,
            longer,
        });
    }
    let longer = starts.of(state, since);
    if limit > 0.0 && longer != 0.0 {
        limit + f64::from(longer)
    } else {
        limit
    }
}

#[cfg(test)]
mod tests {
    use super::{Start, Starts, longer};

    /// 1/60 s as the games have it.
    const CONSOLE: f32 = f32::from_bits(0x3C88_8889);
    /// Both games' jump: two animation frames of wind-up, growth until 0.2 s after the press.
    const OVER: f32 = 2.0;
    const LIMIT: f32 = 0.2;

    /// For how long a jump's push grows, frame by frame as the game does it.
    fn grows(step: impl Fn(u32) -> f32, slow: f32, over: f32, hz: u32, lift: bool) -> f32 {
        let (mut time, mut limit, mut grown, mut pushes) = (0.0_f32, LIMIT, 0.0_f32, false);
        for frame in 0..2000 {
            let real = step(frame);
            let step = real * slow;
            if !pushes && time * 30.0 >= over - 1e-3 {
                pushes = true;
                if lift {
                    limit += longer(0.0, over, time, step, real, hz);
                }
            }
            if pushes && time < limit {
                grown += step.min(limit - time);
            }
            time += step;
        }
        grown
    }

    #[test]
    fn a_push_grows_as_long_as_on_the_console() {
        let console = grows(|_| CONSOLE, 1.0, OVER, 60, false);
        assert!((console - 0.1333).abs() < 1e-3, "{console}");
        let mut worst = 0.0_f32;
        for fps in 61..500_u16 {
            // Uneven frames, all shorter than the console's.
            #[allow(clippy::cast_precision_loss, reason = "small numbers")]
            let step = |frame: u32| (1.0 - (frame * 7919 % 100) as f32 * 1e-3) / f32::from(fps);
            let own = grows(step, 1.0, OVER, 60, false);
            let lifted = grows(step, 1.0, OVER, 60, true);
            assert!(
                (lifted - console).abs() < 2e-4,
                "{fps}: {lifted}, {console}"
            );
            worst = worst.max(console - own);
        }
        assert!(worst > 0.01, "{worst}");
    }

    #[test]
    fn a_slow_frame_does_not_cost_height() {
        // As recorded without a frame limit: one frame of 17 or 20 ms as the push starts. And
        // frames that are all longer than the console's.
        let console = grows(|_| CONSOLE, 1.0, OVER, 60, false);
        for slow in [0.0172, 0.0199, 0.025_f32] {
            let one = |frame: u32| if frame == 5 { slow } else { 0.0141 };
            for lifted in [
                grows(one, 1.0, OVER, 60, true),
                grows(|_| slow, 1.0, OVER, 60, true),
            ] {
                assert!(
                    (lifted - console).abs() < 2e-4,
                    "{slow}: {lifted}, {console}"
                );
            }
        }
    }

    #[test]
    fn slow_motion_grows_as_on_the_console_too() {
        let console = grows(|_| CONSOLE, 0.25, OVER, 60, false);
        let lifted = grows(|_| 1.0 / 144.0, 0.25, OVER, 60, true);
        assert!((lifted - console).abs() < 2e-4, "{lifted}, {console}");
    }

    #[test]
    fn a_console_that_starts_late_itself_is_followed() {
        // 2.3 animation frames are 4.6 of the console's.
        let console = grows(|_| CONSOLE, 1.0, 2.3, 60, false);
        for fps in [75.0, 90.0, 144.0, 240.0_f32] {
            let lifted = grows(|_| 1.0 / fps, 1.0, 2.3, 60, true);
            assert!(
                (lifted - console).abs() < 3e-4,
                "{fps}: {lifted}, {console}"
            );
        }
    }

    #[test]
    fn the_games_own_where_nothing_starts_late() {
        let step = 1.0 / 90.0;
        assert!(longer(0.0, OVER, 0.07, step, step, 60) > 0.003);
        for real in [0.0, -1.0, f32::NAN] {
            assert_eq!(longer(0.0, OVER, 0.07, real, real, 60), 0.0, "{real}");
        }
        // The console's own frames, and ones twice as long, end with the wind-up.
        for (real, frames) in [(CONSOLE, 4), (CONSOLE * 2.0, 2)] {
            let time = (0..frames).fold(0.0, |t, _| t + real);
            assert_eq!(longer(0.0, OVER, time, real, real, 60), 0.0, "{real}");
        }
        // No wind-up, one the jump didn't wait for, one that took another time.
        for (begin, over, time) in [
            (2.0, 2.0, 0.0),
            (3.0, 2.0, 0.07),
            (0.0, 2.0, 0.0),
            (0.0, 2.0, 0.09),
            (0.0, 2.0, f32::NAN),
            (f32::NAN, 2.0, 0.07),
        ] {
            assert_eq!(longer(begin, over, time, step, step, 60), 0.0);
        }
    }

    #[test]
    fn a_start_is_for_its_state_and_its_jump() {
        let start = |state, since, longer| Start {
            state,
            since,
            longer,
        };
        let mut starts = Starts::NEW;
        starts.keep(start(0x100, 7, 0.005));
        assert_eq!(starts.of(0x100, 7), 0.005);
        assert_eq!(starts.of(0x100, 8), 0.0, "another jump");
        assert_eq!(starts.of(0x200, 7), 0.0);
        for player in 2..=4 {
            starts.keep(start(player * 0x100, 7, 0.001));
        }
        starts.keep(start(0x100, 9, 0.002));
        assert_eq!((starts.of(0x100, 7), starts.of(0x100, 9)), (0.0, 0.002));
        assert_eq!(starts.of(0x400, 7), 0.001, "four have a place each");
        starts.keep(start(0x500, 9, 0.003));
        assert_eq!(starts.of(0x500, 9), 0.003);
        assert_eq!(starts.of(0x100, 9), 0.0, "the oldest place");
    }
}
