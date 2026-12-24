//! How the engine shades a placed light (crates/engine/src/shaders.rs `PLACED_HLSL`), done here
//! on the baked samples: each light's baked share is worked out so the samples it reaches keep
//! their average light ([`calibrate`]), and the level's palette is predicted region by region
//! ([`palette`]) before a frame is drawn.
//!
//! A lightmap probe has no normal (it is a tie instance's centre, its surfaces facing every
//! way), so a probe is shaded as the average over [`PROBE_NORMALS`]: more up than down, as a
//! level's surfaces are. A mesh dump vertex is shaded by its own normal.

use crate::{Light, Shape, Vert, lum};

/// Region size (world units, x and z) for the dominant baked colour and the palette.
pub const REGION: f32 = 64.0;

/// The directions a probe's surfaces face, with their weights (sum 1): up, down and the four
/// sideways ones.
pub const PROBE_NORMALS: [([f32; 3], f32); 6] = [
    ([0.0, 1.0, 0.0], 0.3),
    ([0.0, -1.0, 0.0], 0.1),
    ([1.0, 0.0, 0.0], 0.15),
    ([-1.0, 0.0, 0.0], 0.15),
    ([0.0, 0.0, 1.0], 0.15),
    ([0.0, 0.0, -1.0], 0.15),
];

/// A light at a surface at `p` facing `n` (unit): its falloff times its cone (what the shader
/// multiplies by both its light and its take-back), and the facing term.
#[must_use]
pub fn reach(l: &Light, p: [f32; 3], n: [f32; 3]) -> (f32, f32) {
    let d = [0, 1, 2].map(|k| l.pos[k] - p[k]);
    let d2: f32 = d.iter().map(|v| v * v).sum();
    let r2 = l.radius * l.radius;
    let q = (1.0 - d2 / r2).clamp(0.0, 1.0);
    let att = q * q / (1.0 + 4.0 * d2 / r2);
    if att <= 0.0 {
        return (0.0, 0.0);
    }
    let inv = 1.0 / d2.max(1e-8).sqrt();
    let ln = d.map(|v| v * inv);
    let dot = n[0] * ln[0] + n[1] * ln[1] + n[2] * ln[2];
    let (cone, ndl) = match l.shape {
        Shape::Point => (1.0, dot.clamp(0.0, 1.0)),
        Shape::Spot { dir, cos_outer } => {
            let c = -(dir[0] * ln[0] + dir[1] * ln[1] + dir[2] * ln[2]);
            let e1 = 0.35f32.mul_add(1.0 - cos_outer, cos_outer);
            let t = ((c - cos_outer) / (e1 - cos_outer).max(1e-6)).clamp(0.0, 1.0);
            (t * t * 2.0f32.mul_add(-t, 3.0), dot.clamp(0.0, 1.0))
        }
        Shape::Area { size } => {
            let sa = (size * inv).clamp(0.0, 1.0);
            (1.0, ((dot + sa) / (1.0 + sa)).clamp(0.0, 1.0))
        }
    };
    (att * cone, ndl)
}

/// The normals a sample is shaded by, with weights: its own, or [`PROBE_NORMALS`].
fn normals(v: &Vert) -> Vec<([f32; 3], f32)> {
    if v.oriented {
        vec![(v.n, 1.0)]
    } else {
        PROBE_NORMALS.to_vec()
    }
}

/// Each light's baked share: its facing term averaged over the samples it reaches, weighted by
/// how much of it reaches them. With that taken back, the light adds nothing to those samples'
/// average: it only turns their shading. A light the bake never had (baked 0, the game's own)
/// keeps 0; one that reaches no sample keeps 0.5.
pub fn calibrate(lights: &mut [Light], samples: &[Vert]) {
    for l in lights.iter_mut().filter(|l| l.baked > 0.0) {
        let (mut w, mut wn) = (0.0f64, 0.0f64);
        for v in samples {
            for (n, k) in normals(v) {
                let (a, ndl) = reach(l, v.p, n);
                w += f64::from(a * k);
                wn += f64::from(a * k * ndl);
            }
        }
        #[allow(clippy::cast_possible_truncation)] // a share
        if w > 1e-9 {
            l.baked = ((wn / w) as f32).clamp(0.0, 1.0);
        }
    }
}

/// The light a sample gets in Remastered: its bake plus every light's change, floored at 0 as
/// the lit programs floor it, averaged over its normals.
#[must_use]
pub fn shaded(v: &Vert, lights: &[Light]) -> [f32; 3] {
    let mut out = [0.0f32; 3];
    for (n, k) in normals(v) {
        let mut c = v.c;
        for l in lights {
            let (a, ndl) = reach(l, v.p, n);
            if a > 0.0 {
                for i in 0..3 {
                    c[i] += l.colour[i] * a * (ndl - l.baked);
                }
            }
        }
        for i in 0..3 {
            out[i] += c[i].max(0.0) * k;
        }
    }
    out
}

/// A region's key: its square's x and z.
pub type Key = (i64, i64);
/// A region's samples, and their baked and shaded light summed.
type Sums = (usize, [f64; 3], [f64; 3]);

/// The region a position is in.
#[must_use]
pub fn region(p: [f32; 3]) -> (i64, i64) {
    #[allow(clippy::cast_possible_truncation)] // world units over 64
    {
        (
            (p[0] / REGION).floor() as i64,
            (p[2] / REGION).floor() as i64,
        )
    }
}

/// One region's average light, baked (Classic) and with the lights (Remastered).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub key: (i64, i64),
    pub samples: usize,
    pub classic: [f32; 3],
    pub remastered: [f32; 3],
}

impl Area {
    /// How far apart the two are: the largest channel's difference over the classic
    /// brightness (0.05 is 5%).
    #[must_use]
    pub fn shift(&self) -> f32 {
        let d = (0..3)
            .map(|i| (self.remastered[i] - self.classic[i]).abs())
            .fold(0.0f32, f32::max);
        d / lum(self.classic).max(1e-3)
    }
}

/// The level's regions with at least `min` samples, each one's average light without and with
/// the lights, in key order.
#[must_use]
pub fn palette(samples: &[Vert], lights: &[Light], min: usize) -> Vec<Area> {
    let mut by: std::collections::BTreeMap<Key, Sums> = std::collections::BTreeMap::new();
    for v in samples {
        let e = by.entry(region(v.p)).or_insert((0, [0.0; 3], [0.0; 3]));
        let s = shaded(v, lights);
        e.0 += 1;
        for i in 0..3 {
            e.1[i] += f64::from(v.c[i]);
            e.2[i] += f64::from(s[i]);
        }
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)] // averages
    by.into_iter()
        .filter(|(_, (n, _, _))| *n >= min)
        .map(|(key, (n, c, r))| Area {
            key,
            samples: n,
            classic: c.map(|v| (v / n as f64) as f32),
            remastered: r.map(|v| (v / n as f64) as f32),
        })
        .collect()
}

/// Each region's dominant baked colour: the median-brightness sample of its samples (a region
/// with fewer than `min` takes the level's).
#[must_use]
pub fn dominant(
    samples: &[Vert],
    min: usize,
) -> (std::collections::HashMap<Key, [f32; 3]>, [f32; 3]) {
    let median = |mut v: Vec<[f32; 3]>| {
        v.sort_by(|a, b| lum(*a).total_cmp(&lum(*b)));
        v[v.len() / 2]
    };
    let level = if samples.is_empty() {
        [0.0; 3]
    } else {
        median(samples.iter().map(|v| v.c).collect())
    };
    let mut by: std::collections::HashMap<(i64, i64), Vec<[f32; 3]>> =
        std::collections::HashMap::new();
    for v in samples {
        by.entry(region(v.p)).or_default().push(v.c);
    }
    let map = by
        .into_iter()
        .filter(|(_, v)| v.len() >= min)
        .map(|(k, v)| (k, median(v)))
        .collect();
    (map, level)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(shape: Shape) -> Light {
        Light {
            pos: [10.0, 5.0, 10.0],
            radius: 20.0,
            colour: [0.3, 0.24, 0.18],
            weight: 1.0,
            baked: 0.5,
            shape,
        }
    }

    fn floor_and_wall() -> Vec<Vert> {
        let mut v = Vec::new();
        // All in one region (0, 0), round the light at (10, 5, 10).
        for x in 0..=20i8 {
            for z in 0..=20i8 {
                let (x, z) = (f32::from(x), f32::from(z));
                v.push(Vert {
                    p: [x, 0.0, z],
                    n: [0.0, 1.0, 0.0],
                    c: [0.3, 0.3, 0.3],
                    oriented: true,
                });
                v.push(Vert {
                    p: [x, (z - 10.0).abs(), 20.0],
                    n: [0.0, 0.0, -1.0],
                    c: [0.3, 0.3, 0.3],
                    oriented: true,
                });
            }
        }
        v
    }

    /// With the calibrated share taken back, the samples a light reaches keep their average
    /// (only their shading turns): floors facing it brighten, walls side-on to it darken.
    #[test]
    fn a_calibrated_light_keeps_the_average_and_turns_the_shading() {
        let v = floor_and_wall();
        for shape in [
            Shape::Point,
            Shape::Area { size: 6.0 },
            Shape::Spot {
                dir: [0.0, -1.0, 0.0],
                cos_outer: 0.5,
            },
        ] {
            let mut l = [light(shape)];
            calibrate(&mut l, &v);
            assert!(
                l[0].baked > 0.0 && l[0].baked < 1.0,
                "{shape:?}: {}",
                l[0].baked
            );
            let p = palette(&v, &l, 1);
            for a in &p {
                assert!(a.shift() < 0.02, "{shape:?} {a:?}");
            }
            let floor = shaded(&v[2 * (10 * 21 + 10)], &l);
            let wall = shaded(&v[2 * (10 * 21 + 10) + 1], &l);
            assert!(
                floor[0] > 0.3 && wall[0] < floor[0],
                "{shape:?} {floor:?} {wall:?}"
            );
        }
    }

    #[test]
    fn a_light_the_bake_never_had_keeps_no_share() {
        let mut l = [Light {
            baked: 0.0,
            ..light(Shape::Point)
        }];
        calibrate(&mut l, &floor_and_wall());
        assert_eq!(l[0].baked, 0.0);
    }

    #[test]
    fn a_spot_lights_only_inside_its_cone_and_an_area_light_wraps() {
        let spot = light(Shape::Spot {
            dir: [0.0, -1.0, 0.0],
            cos_outer: 0.9,
        });
        let up = [0.0, 1.0, 0.0];
        assert!(reach(&spot, [10.0, 0.0, 10.0], up).0 > 0.0);
        assert_eq!(reach(&spot, [20.0, 0.0, 10.0], up).0, 0.0);
        let pt = light(Shape::Point);
        let area = light(Shape::Area { size: 4.0 });
        // A wall facing away from the light gets nothing from a point and some from an area.
        let away = [0.0, -1.0, 0.0];
        assert_eq!(reach(&pt, [10.0, 0.0, 10.0], away).1, 0.0);
        let side = [1.0, 0.0, 0.0];
        assert!(reach(&area, [10.0, 0.0, 10.0], side).1 > reach(&pt, [10.0, 0.0, 10.0], side).1);
    }

    #[test]
    fn each_region_takes_its_median_colour() {
        let s = |x: f32, c: f32| Vert {
            p: [x, 0.0, 0.0],
            n: [0.0, 1.0, 0.0],
            c: [c, c, c],
            oriented: false,
        };
        let v = vec![s(1.0, 0.1), s(2.0, 0.2), s(3.0, 0.9), s(70.0, 0.5)];
        let (m, level) = dominant(&v, 2);
        assert_eq!(m[&(0, 0)], [0.2; 3]);
        assert!(!m.contains_key(&(1, 0)));
        assert_eq!(level, [0.5; 3]);
    }
}
