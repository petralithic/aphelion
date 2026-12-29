//! The artists' brightness and tint of each place in a level, for traced light to follow.
//!
//! One sun and one sky can't match a level that was lit place by place, with lamps that aren't
//! traced: it comes out dim where the artists wanted light. So the old and the new light are
//! averaged over the same few metres and the same way of facing, and the new is brought to the old
//! there. What the averages leave out, the shadows and bounce inside a place, stays as traced.

use crate::luma;
use glam::{IVec3, Vec3};
use std::collections::HashMap;

/// The size of a place, in the game's units (about a metre).
const PLACE: f32 = 8.0;
/// How many samples of the level's own average a place starts with, for one with few of its own.
const START: f32 = 4.0;
/// How much of the way light goes up to the artists', down to it, and to their tint. Mostly up:
/// ground the traced sun finds should stay sunny.
const UP: f32 = 0.9;
const DOWN: f32 = 0.35;
const TINT: f32 = 0.6;

/// A point of a level's surfaces, which way it faces, and its old light and its new.
#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub at: Vec3,
    pub normal: Vec3,
    pub old: Vec3,
    pub new: Vec3,
}

/// The old and the new light of every place, by where it is and which of six ways it faces.
pub struct Guide {
    places: HashMap<(IVec3, usize), (Vec3, Vec3)>,
    level: (Vec3, Vec3),
}

/// The three of six ways a surface faces, and how much it faces each.
fn ways(n: Vec3) -> [(usize, f32); 3] {
    std::array::from_fn(|a| (2 * a + usize::from(n[a] < 0.0), n[a] * n[a]))
}

impl Guide {
    /// From points spread over the level.
    #[must_use]
    pub fn new(points: &[Point]) -> Self {
        let mut places: HashMap<_, (Vec3, Vec3)> = HashMap::new();
        let mut level = (Vec3::ZERO, Vec3::ZERO);
        for &Point {
            at,
            normal,
            old,
            new,
        } in points
        {
            level = (level.0 + old, level.1 + new);
            for (way, k) in ways(normal) {
                let p = places
                    .entry(((at / PLACE).floor().as_ivec3(), way))
                    .or_default();
                *p = (p.0 + old * k, p.1 + new * k);
            }
        }
        let n = points.len().max(1) as f32;
        Self {
            places,
            level: (level.0 / n, level.1 / n),
        }
    }

    /// What to multiply new light by at a point that faces `n`.
    #[must_use]
    pub fn at(&self, at: Vec3, n: Vec3) -> Vec3 {
        // Between the middles of the eight places around it, so no edge shows between places.
        let p = at / PLACE - 0.5;
        let (low, part) = (p.floor(), p - p.floor());
        let (mut old, mut new) = (self.level.0 * START, self.level.1 * START);
        for k in 0..8 {
            let step = IVec3::new(k & 1, k >> 1 & 1, k >> 2 & 1);
            let near = Vec3::select(step.cmpeq(IVec3::ONE), part, 1.0 - part).element_product();
            for (way, share) in ways(n) {
                if let Some(s) = self.places.get(&(low.as_ivec3() + step, way)) {
                    (old, new) = (old + s.0 * near * share, new + s.1 * near * share);
                }
            }
        }
        let ratio = (old + 1e-3) / (new + 1e-3);
        let all = (luma(old) + 1e-3) / (luma(new) + 1e-3);
        let bright = all.powf(if all > 1.0 { UP } else { DOWN });
        ((ratio / all).powf(TINT) * bright).clamp(Vec3::splat(0.4), Vec3::splat(4.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floor(old: f32, new: impl Fn(f32) -> f32) -> Guide {
        let points: Vec<_> = (0..4000)
            .map(|k| {
                let at = Vec3::new((k % 200) as f32 * 0.4, 0.0, (k / 200) as f32 * 0.4);
                Point {
                    at,
                    normal: Vec3::Y,
                    old: Vec3::splat(old),
                    new: Vec3::splat(new(at.x)),
                }
            })
            .collect();
        Guide::new(&points)
    }

    #[test]
    fn a_dim_place_comes_up_to_the_artists_and_a_bright_one_stays_mostly_bright() {
        // Dim on the left half, bright on the right.
        let g = floor(2.0, |x| if x < 40.0 { 1.0 } else { 4.0 });
        let dim = g.at(Vec3::new(12.0, 0.0, 4.0), Vec3::Y).x;
        let bright = 4.0 * g.at(Vec3::new(68.0, 0.0, 4.0), Vec3::Y).x;
        assert!((1.7..2.0).contains(&dim), "{dim}");
        assert!((2.8..3.6).contains(&bright), "{bright}");
    }

    #[test]
    fn a_small_shadow_isnt_filled_in_and_no_step_shows_between_places() {
        // A shadow one unit wide every eight.
        let g = floor(2.0, |x| if x % 8.0 < 1.0 { 0.2 } else { 2.0 });
        let at = |x: f32| g.at(Vec3::new(x, 0.0, 4.0), Vec3::Y).x;
        assert!(0.2 * at(16.5) < 0.3);
        assert!((at(15.99) - at(16.01)).abs() < 0.01);
    }

    #[test]
    fn a_place_nobody_measured_follows_the_level() {
        let g = floor(2.0, |_| 1.0);
        let far = g.at(Vec3::splat(900.0), Vec3::X).x;
        assert!((1.7..2.0).contains(&far), "{far}");
    }
}
