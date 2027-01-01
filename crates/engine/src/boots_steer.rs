//! On the hoverboots, the stick points where he rides from the camera, all the way round.
//!
//! The game turns the stick's angle from the camera into his heading, but not one to one. Cruising,
//! the angle is multiplied by 1.15. Boosting, it is multiplied by 0.85 and then held to a right
//! angle: a boost toward the camera goes off to one side, and with the stick straight back a hair
//! decides which. A pad boosts with its own button, so a player lets go to turn round. The touch
//! stick boosts by being pushed all the way (`aphelion_touch`), so there every push meets that.
//!
//! The function that steers (1.20 `0x0018DDE8`) passes both factors and the limit through here
//! (acit-lift's boots_steer.rs). It still pulls an angle near straight on, right, left or back onto it.

use std::sync::OnceLock;

/// More than any angle: what the game itself uses for the limit of a cruise.
const NO_LIMIT: f32 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Steer {
    /// While the touch stick is held.
    Touch,
    Always,
    Never,
}

/// `APH_BOOTS_STEER`.
fn setting(v: Option<&str>) -> Steer {
    match v {
        Some("1") => Steer::Always,
        Some("0") => Steer::Never,
        Some("touch") => Steer::Touch,
        _ => Steer::Never,
    }
}

fn steers() -> bool {
    static SETTING: OnceLock<Steer> = OnceLock::new();
    match SETTING.get_or_init(|| setting(std::env::var("APH_BOOTS_STEER").ok().as_deref())) {
        Steer::Touch => aphelion_touch::rides(),
        Steer::Always => true,
        Steer::Never => false,
    }
}

const fn turn(steers: bool, game: f32) -> f32 {
    if steers { 1.0 } else { game }
}

const fn limit(steers: bool, game: f32) -> f32 {
    if steers { NO_LIMIT } else { game }
}

/// What the stick's angle is multiplied by, where the game would take `game`.
#[unsafe(no_mangle)]
pub extern "C" fn aph_boots_turn(game: f32) -> f32 {
    turn(steers(), game)
}

/// The most a boost may turn from the camera's way, in radians, where the game would take `game`.
#[unsafe(no_mangle)]
pub extern "C" fn aph_boots_limit(game: f32) -> f32 {
    limit(steers(), game)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;

    /// The game's sum from the stick's angle to his heading, both in degrees from the camera, with
    /// its pull onto the four ways (`0x004F5A70` with 0.3 and 4).
    fn heading(stick: f32, boost: bool, steers: bool) -> f32 {
        let factor = turn(steers, if boost { 0.85 } else { 1.15 });
        let most = if boost {
            limit(steers, FRAC_PI_2)
        } else {
            NO_LIMIT
        };
        let a = (stick.to_radians() * factor)
            .clamp(-most, most)
            .to_degrees();
        let way = (a / 90.0).round() * 90.0;
        let off = (a - way) / 45.0;
        let out = way + off.signum() * ((off.abs() - 0.3).max(0.0) / 0.7) * 45.0;
        (out + 180.0).rem_euclid(360.0) - 180.0
    }

    fn apart(a: f32, b: f32) -> f32 {
        ((a - b + 180.0).rem_euclid(360.0) - 180.0).abs()
    }

    #[test]
    fn he_rides_where_the_stick_points_from_the_camera() {
        for boost in [true, false] {
            for stick in -180..=180 {
                let stick = stick as f32;
                let off = apart(heading(stick, boost, true), stick);
                // The pull onto the four ways is at most this.
                assert!(off <= 13.6, "{stick} {boost}: {off} off");
            }
            for way in [0.0, 90.0, -90.0, 180.0] {
                assert!(apart(heading(way, boost, true), way) < 0.01, "{way}");
            }
        }
    }

    /// The fault: a boost toward the camera went sideways, either way.
    #[test]
    fn the_game_alone_cannot_boost_toward_the_camera() {
        assert!(apart(heading(179.0, true, false), 90.0) < 0.01);
        assert!(apart(heading(-179.0, true, false), -90.0) < 0.01);
        assert!(apart(heading(179.0, true, true), heading(-179.0, true, true)) < 0.01);
    }

    #[test]
    fn it_is_for_the_touch_stick_unless_set() {
        assert_eq!(setting(None), Steer::Never);
        assert_eq!(setting(Some("touch")), Steer::Touch);
        assert_eq!(setting(Some("1")), Steer::Always);
        assert_eq!(setting(Some("0")), Steer::Never);
        assert_eq!((turn(false, 0.85), limit(false, 1.5)), (0.85, 1.5));
    }
}
