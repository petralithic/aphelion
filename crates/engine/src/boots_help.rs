//! Help on the hoverboots, for thumbs on glass above all: the camera swings round behind Ratchet
//! as he rides ([`follow`]), and the touch stick leans toward a ramp or pad he is already riding
//! at ([`Pad::pull`]). Both work from where he is and how he moves, once a frame.
//!
//! Neither takes over. The camera waits a second after the player last turned it, and leaves him
//! riding at the camera alone, where swinging round would turn his controls about. The pull only
//! reaches pads ahead of him, within [`REACH`] and [`CONE`], and fades to nothing at the edges.

/// Ground units (metres) a second he must move for either: standing still has no direction.
const RIDING: f32 = 4.0;
/// How fast the camera closes on his direction: this share of the angle a second, at most
/// [`TURN`] radians a second.
const CLOSE: f32 = 2.2;
const TURN: f32 = 1.8;
/// Riding more than this far round (radians) toward the camera, it stays put.
const TOWARD: f32 = 2.3;
/// Under this angle the camera is behind him.
const BEHIND: f32 = 0.03;
/// Seconds the camera waits after the player turned it.
pub const LOOK_WAIT: f32 = 1.0;

/// How far ahead a pad pulls, how far above or below him it may be, and how near it lets go:
/// on top of it the bearing swings wildly.
const REACH: f32 = 35.0;
const RISE: f32 = 8.0;
const NEAR: f32 = 1.5;
/// How far off his path a pad may lie, in radians.
const CONE: f32 = 0.45;

pub type V3 = [f32; 3];

/// `a` in -pi..=pi.
fn wrap(a: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    (a + PI).rem_euclid(TAU) - PI
}

/// The angle on the ground from `forward` round to `to`, positive to the right.
pub fn bearing(to: V3, forward: V3, right: V3) -> f32 {
    let on = |axis: V3| to[0].mul_add(axis[0], to[2] * axis[2]);
    on(right).atan2(on(forward))
}

/// His velocity from where he was, smoothed over a few frames. A jump of more than a second's
/// ride (a teleport, a respawn) starts it over.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ride {
    at: Option<V3>,
    pub speed: V3,
}

impl Ride {
    pub fn step(&mut self, pos: V3, dt: f32) {
        let Some(was) = self.at.replace(pos) else {
            return;
        };
        if !(1e-4..0.25).contains(&dt) {
            self.speed = [0.0; 3];
            return;
        }
        let v: V3 = std::array::from_fn(|i| (pos[i] - was[i]) / dt);
        if !v.iter().all(|c| c.abs() < 100.0) {
            self.speed = [0.0; 3];
            return;
        }
        let k = (dt * 12.0).min(1.0);
        for (s, v) in self.speed.iter_mut().zip(v) {
            *s += (v - *s) * k;
        }
    }

    /// Whether he rides, rather than stands or falls straight down.
    pub fn riding(&self) -> bool {
        self.speed[0].hypot(self.speed[2]) >= RIDING
    }
}

/// How far to turn the camera this frame, in radians, positive to the right.
pub fn follow(ride: &Ride, forward: V3, right: V3, dt: f32) -> f32 {
    if !ride.riding() {
        return 0.0;
    }
    let off = bearing(ride.speed, forward, right);
    if !(BEHIND..TOWARD).contains(&off.abs()) {
        return 0.0;
    }
    (off * CLOSE).clamp(-TURN, TURN) * dt
}

/// A ramp or a pad: where it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pad {
    pub pos: V3,
}

/// The pull toward the pad he rides at: which way it lies from the camera, positive to the right,
/// and how strongly it draws, 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pull {
    pub bearing: f32,
    pub strength: f32,
}

/// The pad ahead of him that draws the most, if any does.
pub fn pull(ride: &Ride, me: V3, pads: &[Pad], forward: V3, right: V3) -> Option<Pull> {
    if !ride.riding() {
        return None;
    }
    let path = bearing(ride.speed, forward, right);
    pads.iter()
        .filter_map(|p| {
            let to: V3 = std::array::from_fn(|i| p.pos[i] - me[i]);
            let far = to[0].hypot(to[2]);
            if !(NEAR..REACH).contains(&far) || to[1].abs() > RISE {
                return None;
            }
            let bearing = bearing(to, forward, right);
            let off = wrap(bearing - path).abs() / CONE;
            let strength = (1.0 - off * off).max(0.0) * (1.0 - (far / REACH).powi(4));
            (strength > 0.05).then_some(Pull { bearing, strength })
        })
        .max_by(|a, b| a.strength.total_cmp(&b.strength))
}

#[cfg(test)]
mod tests {
    use super::*;

    const F: V3 = [0.0, 0.0, 1.0];
    const R: V3 = [1.0, 0.0, 0.0];

    fn riding(speed: V3) -> Ride {
        Ride { at: None, speed }
    }

    #[test]
    fn the_camera_swings_behind_him_and_stays() {
        // Riding right: it turns right until it looks along his path, and never past it.
        let ride = riding([10.0, 0.0, 0.0]);
        let mut yaw = 0.0f32;
        for _ in 0..240 {
            let (f, r) = ([yaw.sin(), 0.0, yaw.cos()], [yaw.cos(), 0.0, -yaw.sin()]);
            let turn = follow(&ride, f, r, 1.0 / 60.0);
            assert!((0.0..=TURN / 60.0 + 1e-6).contains(&turn), "{turn}");
            yaw += turn;
        }
        assert!((yaw - std::f32::consts::FRAC_PI_2).abs() < 0.05, "{yaw}");
        assert!(follow(&riding([-10.0, 0.0, 0.0]), F, R, 0.016) < 0.0);
    }

    #[test]
    fn it_leaves_him_standing_or_riding_at_it_alone() {
        assert_eq!(follow(&riding([1.0, 0.0, 0.0]), F, R, 0.016), 0.0);
        assert_eq!(follow(&riding([0.5, 0.0, -10.0]), F, R, 0.016), 0.0);
        assert_eq!(
            follow(&riding([0.0, -30.0, 0.0]), F, R, 0.016),
            0.0,
            "a fall"
        );
    }

    #[test]
    fn a_respawn_is_not_a_ride() {
        let mut r = Ride::default();
        r.step([0.0; 3], 0.016);
        for i in 1..60 {
            r.step([0.0, 0.0, 0.16 * i as f32], 0.016);
        }
        assert!((r.speed[2] - 10.0).abs() < 0.1, "{r:?}");
        r.step([500.0, 0.0, 0.0], 0.016);
        assert!(!r.riding());
    }

    #[test]
    fn only_a_pad_ahead_pulls_and_more_the_straighter_he_rides_at_it() {
        let ride = riding([0.0, 0.0, 12.0]);
        let at = |x: f32, y: f32, z: f32| pull(&ride, [0.0; 3], &[Pad { pos: [x, y, z] }], F, R);
        let near = at(1.0, 0.0, 15.0).expect("ahead");
        let wide = at(5.0, 0.0, 15.0).expect("a little off");
        assert!(near.bearing > 0.0 && wide.bearing > near.bearing);
        assert!(near.strength > wide.strength);
        assert!(at(-1.0, 0.0, 15.0).unwrap().bearing < 0.0, "to the left");
        assert_eq!(at(12.0, 0.0, 12.0), None, "well off his path");
        assert_eq!(at(0.0, 0.0, -10.0), None, "behind");
        assert_eq!(at(0.0, 0.0, 60.0), None, "far");
        assert_eq!(at(0.0, 20.0, 15.0), None, "on another level");
        assert_eq!(at(0.0, 0.0, 0.5), None, "on it");
        assert_eq!(
            pull(
                &riding([0.0; 3]),
                [0.0; 3],
                &[Pad {
                    pos: [0.0, 0.0, 9.0]
                }],
                F,
                R
            ),
            None
        );
    }
}
