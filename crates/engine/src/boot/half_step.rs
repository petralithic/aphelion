//! Jumps as high as at the console's frame rate, for the games whose game.toml has `[half_step]`
//! (acit-lift's half_step.rs patches the load that goes through here).
//! `APH_GAME_PATCHES=0` or, for this alone, `APH_HALF_STEP=0` leaves the game's own speed.
//!
//! The game moves an object with gravity's share of its speed from before this frame's pull, and
//! with the push of a jump from after this frame's growth. Both carry it too far by half a
//! frame's change, so the longer the frame, the higher the jump: at 90 frames a second Ratchet
//! jumped 4% lower than at a console's 60. Here the speed of the move gets the half frame that
//! the console's longer frame would have added. The share and the push themselves stay the game's
//! own. After the move the game measures the speed and puts what is more than the push into
//! gravity's part, so the push doesn't grow from it.

use std::sync::OnceLock;

/// Offsets in an object's movement data.
const PUSH: u32 = 0x24;
const GRAVITY: u32 = 0x4C;
const FASTEST_FALL: u32 = 0x50;
const MEASURED_PUSH: u32 = 0x120;
/// Offsets in the game clock: the step the game moves by, and the one before slow motion.
const STEP: u32 = 0xA4;
const REAL_STEP: u32 = 0x44;

/// What a move takes into account.
#[derive(Debug, Clone, Copy)]
pub struct Object {
    /// Gravity's share of the speed, 0 or below.
    pub share: f32,
    pub gravity: f32,
    /// The lowest the share gets.
    pub fastest_fall: f32,
    /// The push up for this move, and what the last move had of it.
    pub push: f32,
    pub measured_push: f32,
}

/// The share for this move. The game moves by `step` seconds; the frame took `real` seconds,
/// which is more in slow motion. `hz` is the console's frame rate, and a push that grows by more
/// than `steepest` a second was set, not grown.
pub fn lifted(o: &Object, step: f32, real: f32, hz: u32, steepest: f32) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "30 or 60")]
    let console = 1.0 / hz as f32;
    // Exactly the game's own at the console's rate and below it, and on the ground, where the
    // share is 0. A step that isn't a number is none of these.
    if !(o.share < 0.0 && real > 0.0 && real < console && step > 0.0) {
        return o.share;
    }
    let longer = console / real - 1.0;
    // The game's own next share, so that nothing is added in the fastest fall.
    let next = (o.share + o.gravity * step).max(o.fastest_fall).min(0.0);
    // Where the game sets the share up at once (a glide's slower fall, no gravity), nothing pulled.
    let pulled = (o.share - next).max(0.0);
    let grown = o.push - o.measured_push;
    let grown = if o.measured_push > 0.0 && grown > 0.0 && grown <= steepest * step {
        grown
    } else {
        0.0
    };
    let lift = (pulled + grown) * 0.5 * longer;
    if lift.is_finite() {
        o.share + lift
    } else {
        o.share
    }
}

/// The big-endian float at `address`.
///
/// # Safety
/// `address` is in the guest space.
pub(super) unsafe fn float(address: u32) -> f32 {
    // SAFETY: the caller's contract.
    let bytes = unsafe {
        (super::guest_vm::base().add(address as usize))
            .cast::<[u8; 4]>()
            .read()
    };
    f32::from_be_bytes(bytes)
}

/// Whether the switches leave this on.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        ["APH_GAME_PATCHES", "APH_HALF_STEP"]
            .iter()
            .all(|name| !std::env::var(name).is_ok_and(|v| v == "0"))
    })
}

/// Gravity's share for the move of the object whose movement data is at `object`; the game has
/// just loaded `share` from there. `clock` is the game clock's address. See [`lifted`].
///
/// # Safety
/// `object` is what the guest moves, and `clock` its game clock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_half_step(
    object: u32,
    share: f64,
    clock: u32,
    hz: u32,
    steepest: f32,
) -> f64 {
    if !on() {
        return share;
    }
    // SAFETY: the guest's own object and clock.
    let at = |a: u32, offset: u32| unsafe { float(a.wrapping_add(offset)) };
    #[allow(clippy::cast_possible_truncation, reason = "loaded from a float")]
    let o = Object {
        share: share as f32,
        gravity: at(object, GRAVITY),
        fastest_fall: at(object, FASTEST_FALL),
        push: at(object, PUSH),
        measured_push: at(object, MEASURED_PUSH),
    };
    f64::from(lifted(
        &o,
        at(clock, STEP),
        at(clock, REAL_STEP),
        hz,
        steepest,
    ))
}

#[cfg(test)]
mod tests {
    use super::{Object, lifted};

    const STEEPEST: f32 = 40.0;
    /// 1/60 s as the games have it.
    const CONSOLE: f32 = f32::from_bits(0x3C88_8889);

    const FALLING: Object = Object {
        share: -3.0,
        gravity: -32.0,
        fastest_fall: -25.0,
        push: 0.0,
        measured_push: 0.0,
    };

    /// A jump as the game makes it: the push starts at 7.155, grows by 26.75 a second for 0.13 s
    /// and stays; gravity pulls from the first frame on. The height when it stops rising. `slow`
    /// is slow motion's factor on the game's step.
    fn jump(real: f32, slow: f32, lift: bool) -> f32 {
        let step = real * slow;
        let mut o = Object {
            share: 0.0,
            push: 7.155,
            ..FALLING
        };
        let (mut height, mut highest, mut time) = (0.0_f32, 0.0_f32, 0.0_f32);
        while time < 1.0 {
            let grows = (0.13 - time).clamp(0.0, step);
            o.push += 26.75 * grows;
            let share = if lift {
                lifted(&o, step, real, 60, STEEPEST)
            } else {
                o.share
            };
            let speed = o.push + share;
            height += speed * step;
            // As the game measures: more than the push goes into gravity's part.
            o.measured_push = speed - (speed - o.push).max(o.share);
            o.push = o.measured_push;
            o.share = (o.share + o.gravity * step).max(o.fastest_fall).min(0.0);
            highest = highest.max(height);
            time += step;
        }
        highest
    }

    #[test]
    fn jumps_are_as_high_as_on_the_console() {
        let console = jump(CONSOLE, 1.0, false);
        for fps in [75.0, 90.0, 120.0, 144.0, 240.0, 480.0_f32] {
            let (own, lifted) = (jump(1.0 / fps, 1.0, false), jump(1.0 / fps, 1.0, true));
            assert!(
                (lifted - console).abs() < 0.02,
                "{fps}: {lifted}, {console}"
            );
            assert!(console - own > 0.02, "{fps}: {own}, {console}");
        }
    }

    /// Ten minutes of jumps in uneven frames, with the height kept and the speed measured from
    /// it in single precision, as the game does: the share after each frame, and the most the
    /// push for the move was ever off from the push the game measured after it.
    fn long_play(lift: bool) -> (Vec<u32>, f32) {
        let mut o = Object {
            share: 0.0,
            ..FALLING
        };
        let (mut shares, mut off) = (Vec::new(), 0.0_f32);
        let (mut height, mut air) = (40.0_f32, 0.0_f32);
        for frame in 0..90_000_u32 {
            // 85 to 250 frames a second.
            #[allow(clippy::cast_precision_loss, reason = "small numbers")]
            let step = 0.004 + (frame * 7919 % 1000) as f32 * 7.8e-6;
            // A new jump every 0.7 s.
            if air > 0.7 {
                (air, height, o.share, o.push, o.measured_push) = (0.0, 40.0, 0.0, 7.155, 0.0);
            }
            if air < 0.13 {
                o.push += 26.75 * step;
            }
            let share = if lift {
                lifted(&o, step, step, 60, STEEPEST)
            } else {
                o.share
            };
            let before = height;
            height += (o.push + share) * step;
            let speed = (height - before) / step;
            o.measured_push = speed - (speed - o.push).max(o.share);
            off = off.max((o.measured_push - o.push).abs());
            o.push = o.measured_push;
            o.share = (o.share + o.gravity * step).max(o.fastest_fall).min(0.0);
            shares.push(o.share.to_bits());
            air += step;
        }
        (shares, off)
    }

    #[test]
    fn a_long_play_does_not_drift() {
        let ((with, off_with), (without, off_without)) = (long_play(true), long_play(false));
        assert!(
            with == without,
            "gravity's share is the game's own, bit for bit"
        );
        // The push is measured from heights in single precision, so it is never exact.
        assert!(
            off_with < 0.01,
            "{off_with}, without the lift {off_without}"
        );
    }

    #[test]
    fn slow_motion_jumps_as_on_the_console_too() {
        let console = jump(CONSOLE, 0.25, false);
        assert_eq!(jump(CONSOLE, 0.25, true).to_bits(), console.to_bits());
        let lifted = jump(1.0 / 120.0, 0.25, true);
        assert!((lifted - console).abs() < 0.01, "{lifted}, {console}");
    }

    #[test]
    fn nothing_changes_at_the_consoles_rate_or_below() {
        for real in [CONSOLE, 1.0 / 50.0, 1.0 / 30.0, 0.08, 0.0, -1.0, f32::NAN] {
            let share = lifted(&FALLING, real, real, 60, STEEPEST);
            assert_eq!(share.to_bits(), FALLING.share.to_bits(), "{real}");
        }
        assert_eq!(1.0 / 60.0_f32, CONSOLE);
        // At a game of 30 the same step is a short one.
        assert!(lifted(&FALLING, CONSOLE, CONSOLE, 30, STEEPEST) > FALLING.share);
    }

    #[test]
    fn standing_and_the_fastest_fall_stay_as_they_are() {
        let step = 1.0 / 120.0;
        for share in [0.0, FALLING.fastest_fall] {
            let o = Object { share, ..FALLING };
            assert_eq!(
                lifted(&o, step, step, 60, STEEPEST).to_bits(),
                share.to_bits()
            );
        }
    }

    #[test]
    fn a_share_the_game_sets_up_at_once_is_no_pull() {
        let step = 1.0 / 120.0;
        for (gravity, fastest_fall) in [(0.0, 0.0), (-32.0, -1.0), (0.0, -25.0)] {
            let o = Object {
                gravity,
                fastest_fall,
                ..FALLING
            };
            let share = lifted(&o, step, step, 60, STEEPEST);
            assert_eq!(
                share.to_bits(),
                o.share.to_bits(),
                "{gravity}, {fastest_fall}"
            );
        }
    }

    #[test]
    fn only_a_push_that_grows_counts() {
        let step = 1.0 / 120.0;
        let with = |push: f32, measured_push: f32| {
            let o = Object {
                push,
                measured_push,
                ..FALLING
            };
            lifted(&o, step, step, 60, STEEPEST)
        };
        let gravity = with(0.0, 0.0);
        assert!(with(8.2, 8.0) > gravity, "it grows");
        for (push, before) in [(7.0, 0.0), (12.0, 5.0), (5.0, 8.0), (8.0, 8.0)] {
            assert_eq!(with(push, before).to_bits(), gravity.to_bits(), "{push}");
        }
    }
}
