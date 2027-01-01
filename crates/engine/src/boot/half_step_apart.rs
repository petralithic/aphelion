//! `half_step.rs` for Into the Nexus, whose jump keeps its two speeds apart (acit-lift's
//! half_step_apart.rs patches the places that come here). The same switches turn it off.
//!
//! The pull's share is a speed of its own, 0 at the take-off, and the move takes it from before
//! this frame's pull. The jump's own speed is worked out from last frame's movement, and while
//! the button is held it gains more before the move. A console's longer frame carries him
//! further by half of each. The pull's half can go into the share as the move loads it. The
//! gain's can't go into the jump's own speed, since the next frame would start from it and it
//! would add up. So the gain is kept aside, and its half goes into the share too: both move him
//! along the same line, and nothing of the share is fed back.

use super::half_step::{float, on};
use std::sync::{Mutex, PoisonError};

/// Offsets in a movement object.
const PULL: u32 = 0x4D4;
const FASTEST_FALL: u32 = 0x4D8;
/// Below 0 in the air.
const AIR_TIME: u32 = 0x600;
/// A jump state's player, and the player's movement object.
const PLAYER: u32 = 0x18;
const MOVEMENT: u32 = 0x1BD4;
/// Offsets in the game clock: the step the game moves by, the one before slow motion, and the
/// frame counter.
const STEP: u32 = 0xA4;
const REAL_STEP: u32 = 0x44;
const FRAME: u32 = 0xD0;

/// What a move takes into account.
#[derive(Debug, Clone, Copy)]
pub struct Object {
    /// The pull's share of the speed, 0 or below.
    pub share: f32,
    pub pull: f32,
    /// The lowest the share gets.
    pub fastest_fall: f32,
    pub in_air: bool,
    /// What the jump's own speed gained in this frame.
    pub gained: f32,
}

/// The share for this move. The game moves by `step` seconds; the frame took `real` seconds,
/// which is more in slow motion. `hz` is the console's frame rate.
pub fn lifted(o: &Object, step: f32, real: f32, hz: u32) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "30 or 60")]
    let console = 1.0 / hz as f32;
    // Exactly the game's own at the console's rate and below it. A step that isn't a number is
    // neither.
    if !(real > 0.0 && real < console && step > 0.0) {
        return o.share;
    }
    let gained = if o.gained > 0.0 { o.gained } else { 0.0 };
    // Standing and at a ledge's edge the share is 0 and stays the game's; in a jump's first frame
    // it is 0 too, and the pull begins.
    let pulled = if o.in_air && (o.share < 0.0 || gained > 0.0) {
        // The game's own next share, so that nothing is added in the fastest fall.
        let next = (o.share + o.pull * step).max(o.fastest_fall).min(0.0);
        // Where the game sets the share up at once, nothing pulled.
        (o.share - next).max(0.0)
    } else {
        0.0
    };
    let lift = (pulled + gained) * 0.5 * (console / real - 1.0);
    if lift > 0.0 && lift.is_finite() {
        o.share + lift
    } else {
        o.share
    }
}

/// What the jump of one movement object gained, and in which frame.
#[derive(Debug, Clone, Copy)]
struct Gain {
    object: u32,
    frame: u32,
    speed: f32,
}

/// The game has a movement object for each of four players.
#[derive(Debug)]
struct Gains([Gain; 4]);

impl Gains {
    const NEW: Self = Self(
        [Gain {
            object: 0,
            frame: 0,
            speed: 0.0,
        }; 4],
    );

    /// Takes the place of the object's last gain, or else of the oldest.
    fn keep(&mut self, new: Gain) {
        let place = |g: &Gain| match g.object {
            object if object == new.object => 0,
            0 => 1,
            _ => 2 + u64::from(u32::MAX - new.frame.wrapping_sub(g.frame)),
        };
        if let Some(g) = self.0.iter_mut().min_by_key(|g| place(g)) {
            *g = new;
        }
    }

    /// The object's gain in this very frame; one from an earlier frame has had its move.
    fn of(&self, object: u32, frame: u32) -> f32 {
        let its = |g: &&Gain| g.object == object && g.frame == frame;
        self.0.iter().find(its).map_or(0.0, |g| g.speed)
    }
}

static GAINS: Mutex<Gains> = Mutex::new(Gains::NEW);

/// The jump state at `state` is about to add `gained` to the jump's own speed. `clock` is the
/// game clock's address.
///
/// # Safety
/// `state` is one of the guest's jump states, and `clock` its game clock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_half_step_gain(state: u32, gained: f64, clock: u32) {
    if !on() {
        return;
    }
    // SAFETY: the guest's own objects and clock.
    let word = |a: u32, offset: u32| unsafe { float(a.wrapping_add(offset)) }.to_bits();
    #[allow(clippy::cast_possible_truncation, reason = "a product of floats")]
    let gain = Gain {
        object: word(word(state, PLAYER), MOVEMENT),
        frame: word(clock, FRAME),
        speed: gained as f32,
    };
    GAINS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keep(gain);
}

/// The pull's share for the move of the movement object at `object`; the game has just loaded
/// `share` from there. `clock` is the game clock's address. See [`lifted`]. The game loads it
/// again where he slides off something, and gets the same answer.
///
/// # Safety
/// `object` is what the guest moves, and `clock` its game clock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_half_step_apart(object: u32, share: f64, clock: u32, hz: u32) -> f64 {
    if !on() {
        return share;
    }
    // SAFETY: the guest's own object and clock.
    let at = |a: u32, offset: u32| unsafe { float(a.wrapping_add(offset)) };
    let gains = GAINS.lock().unwrap_or_else(PoisonError::into_inner);
    let gained = gains.of(object, at(clock, FRAME).to_bits());
    drop(gains);
    #[allow(clippy::cast_possible_truncation, reason = "loaded from a float")]
    let o = Object {
        share: share as f32,
        pull: at(object, PULL),
        fastest_fall: at(object, FASTEST_FALL),
        in_air: at(object, AIR_TIME) < 0.0,
        gained,
    };
    f64::from(lifted(&o, at(clock, STEP), at(clock, REAL_STEP), hz))
}

#[cfg(test)]
mod tests {
    use super::{Gain, Gains, Object, lifted};

    /// 1/30 s as the game has it.
    const CONSOLE: f32 = f32::from_bits(0x3D08_8889);

    const FALLING: Object = Object {
        share: -3.0,
        pull: -57.0,
        fastest_fall: -171.0,
        in_air: true,
        gained: 0.0,
    };

    /// What a jump did: its height when it stops rising, and the pull's share after each frame.
    struct Jump {
        highest: f32,
        shares: Vec<u32>,
    }

    /// A jump as the game makes it: its own speed starts at 11.2 and gains 39.5 a second for
    /// 0.2 s, worked out anew each frame from the last frame's own movement; the pull starts with
    /// the first move. `slow` is slow motion's factor on the game's step.
    fn jump(real: f32, slow: f32, lift: bool) -> Jump {
        let step = real * slow;
        let (mut own, mut share) = (11.2_f32, 0.0_f32);
        let (mut height, mut highest, mut time) = (0.0_f32, 0.0_f32, 0.0_f32);
        let mut shares = Vec::new();
        while time < 1.0 {
            let gained = 39.5 * (0.2 - time).clamp(0.0, step);
            own += gained;
            let o = Object {
                share,
                gained,
                ..FALLING
            };
            let pulled = if lift {
                lifted(&o, step, real, 30)
            } else {
                share
            };
            let own_way = own * step;
            height += own_way + pulled * step;
            // The next frame starts from the own movement alone.
            own = own_way / step;
            share = (share + o.pull * step).max(o.fastest_fall);
            shares.push(share.to_bits());
            highest = highest.max(height);
            time += step;
        }
        Jump { highest, shares }
    }

    #[test]
    fn jumps_are_as_high_as_on_the_console() {
        let console = jump(CONSOLE, 1.0, false).highest;
        for fps in [45.0, 60.0, 90.0, 120.0, 240.0, 480.0_f32] {
            let own = jump(1.0 / fps, 1.0, false).highest;
            let lifted = jump(1.0 / fps, 1.0, true).highest;
            assert!(
                (lifted - console).abs() < 0.03,
                "{fps}: {lifted}, {console}"
            );
            assert!(console - own > 0.1, "{fps}: {own}, {console}");
        }
    }

    #[test]
    fn the_pulls_share_stays_the_games_own() {
        let (with, without) = (jump(0.007, 1.0, true), jump(0.007, 1.0, false));
        assert!(with.shares == without.shares, "bit for bit");
    }

    #[test]
    fn slow_motion_jumps_as_on_the_console_too() {
        let console = jump(CONSOLE, 0.25, false).highest;
        let at_the_same_rate = jump(CONSOLE, 0.25, true).highest;
        assert_eq!(at_the_same_rate.to_bits(), console.to_bits());
        let lifted = jump(1.0 / 120.0, 0.25, true).highest;
        assert!((lifted - console).abs() < 0.01, "{lifted}, {console}");
    }

    #[test]
    fn nothing_changes_at_the_consoles_rate_or_below() {
        let o = Object {
            gained: 0.6,
            ..FALLING
        };
        for real in [CONSOLE, 1.0 / 20.0, 0.08, 0.0, -1.0, f32::NAN] {
            let share = lifted(&o, real, real, 30);
            assert_eq!(share.to_bits(), o.share.to_bits(), "{real}");
        }
        assert_eq!(1.0 / 30.0_f32, CONSOLE);
    }

    #[test]
    fn only_a_pull_and_a_gain_count() {
        let step = 1.0 / 60.0;
        let own = |o: Object| lifted(&o, step, step, 30).to_bits() == o.share.to_bits();
        let standing = Object {
            share: 0.0,
            in_air: false,
            ..FALLING
        };
        assert!(own(standing));
        // In the air by the game's count, but it holds the share at 0.
        assert!(own(Object {
            in_air: true,
            ..standing
        }));
        assert!(own(Object {
            in_air: false,
            ..FALLING
        }));
        assert!(own(Object {
            share: FALLING.fastest_fall,
            ..FALLING
        }));
        assert!(own(Object {
            pull: 0.0,
            ..FALLING
        }));
        // The share set up at once.
        assert!(own(Object {
            fastest_fall: -1.0,
            ..FALLING
        }));
        for gained in [-1.0, f32::NAN, f32::INFINITY] {
            assert!(own(Object { gained, ..standing }), "{gained}");
        }
        // Half of 57 a second more for each second the console's frame is longer, and half the gain.
        let near =
            |o: Object, lift: f32| (lifted(&o, step, step, 30) - o.share - lift).abs() < 1e-4;
        assert!(near(FALLING, 0.475));
        let gained = 0.6;
        assert!(near(Object { gained, ..FALLING }, 0.775));
        assert!(near(Object { gained, ..standing }, 0.3));
    }

    #[test]
    fn a_gain_is_for_its_object_and_its_frame() {
        let gain = |object, frame, speed| Gain {
            object,
            frame,
            speed,
        };
        let mut gains = Gains::NEW;
        gains.keep(gain(0x100, 7, 0.5));
        assert_eq!(gains.of(0x100, 7), 0.5);
        assert_eq!(gains.of(0x100, 7), 0.5, "the second load");
        assert_eq!(gains.of(0x100, 8), 0.0, "it had its move");
        assert_eq!(gains.of(0x200, 7), 0.0);
        gains.keep(gain(0x100, 8, 0.6));
        assert_eq!(gains.of(0x100, 8), 0.6);
        for player in 2..=4 {
            gains.keep(gain(player * 0x100, 8, 0.25));
        }
        assert_eq!(gains.of(0x100, 8), 0.6, "four have a place each");
        // After a level start other objects take the places of the oldest.
        for object in 1..=4 {
            gains.keep(gain(object, 9, 0.75));
        }
        for object in 1..=4 {
            assert_eq!(gains.of(object, 9), 0.75);
        }
    }
}
