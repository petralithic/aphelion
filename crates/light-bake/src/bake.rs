//! Fills the level's own lightmaps with traced light.
//!
//! They keep the game's layout: a colour map holding
//! the light over the object's gain, and a map of the direction most of it comes from, which the game
//! weighs its normal maps by.

use crate::{Hit, Random, SUN_WIDTH, World, normal};
use aphelion_scene::scene::{Format, NONE, Surface, Texture};
use glam::{Vec2, Vec3};
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The least a direction leans along the normal: less would need more light than a map can hold.
pub(crate) const LEAN: f32 = 0.7;

/// New lightmaps, by their place in the scene's textures.
pub struct Baked {
    pub maps: Vec<(u32, Texture)>,
    /// Mean light before and after, over the texels in use.
    pub before: Vec3,
    pub after: Vec3,
    pub texels: usize,
}

/// A pair of lightmaps and everything that takes its light from them.
pub struct Job {
    pub colour: u32,
    pub way: u32,
    /// The light a full texel stands for.
    pub gain: f32,
    pub instances: Vec<u32>,
}

/// One texel of a map, to compare: its old light and its new, and what is lit.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub at: Vec3,
    pub normal: Vec3,
    pub old: Vec3,
    pub new: Vec3,
    /// The surface's colour there.
    pub colour: Vec3,
    /// How bright its material is in full light.
    pub pale: f32,
    pub material: u32,
    /// The share of its old light it keeps ([`kept`]).
    pub share: f32,
}

/// A texel of a lightmap in the world: the point, how it moves with a texel each way, and the
/// surface's tangent and bitangent.
#[derive(Clone, Copy)]
struct Spot {
    /// How bright the material is in full light.
    pale: f32,
    material: u32,
    hit: Hit,
    step: [Vec3; 2],
    side: [Vec3; 2],
    /// How far outside its triangle the texel's centre is.
    out: f32,
}

impl World<'_> {
    /// The level's lightmaps, those on the objects nearest to `near` first, and their texels in
    /// all. Objects share maps: a stretch of terrain's pieces have one between them.
    #[must_use]
    pub fn lightmaps(&self, near: Vec3) -> (Vec<Job>, usize) {
        let s = self.scene;
        let mut by_map: BTreeMap<u32, (f32, Job)> = BTreeMap::new();
        for (k, i) in s.instances.iter().enumerate() {
            let [colour, way] = i.lightmaps;
            if colour == NONE || s.textures[colour as usize].format != Format::Bc1 {
                continue;
            }
            let [x, y, z, r] = i.sphere;
            let far = Vec3::new(x, y, z).distance(near) - r;
            let (nearest, job) = by_map.entry(colour).or_insert_with(|| {
                let instances = Vec::new();
                (
                    f32::MAX,
                    Job {
                        colour,
                        way,
                        gain: i.gains[0].max(1e-3),
                        instances,
                    },
                )
            });
            *nearest = nearest.min(far);
            job.instances.push(k as u32);
        }
        let mut all: Vec<_> = by_map.into_values().collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        let all: Vec<Job> = all.into_iter().map(|a| a.1).collect();
        let size = |j: &Job| {
            let t = &s.textures[j.colour as usize];
            (t.width * t.height) as usize
        };
        let texels = all.iter().map(size).sum();
        (all, texels)
    }

    /// The light the game's own maps give a flat surface and what this traces there, at about
    /// `count` texels spread over `jobs`, with the surface's colour; the same texels each time.
    #[must_use]
    pub fn compare(&self, jobs: &[Job], count: usize, samples: u32) -> Vec<Sample> {
        let s = self.scene;
        let each = (count / jobs.len().max(1)).max(1);
        jobs.par_iter()
            .flat_map_iter(|j| {
                let t = &s.textures[j.colour as usize];
                let (w, h) = (t.width as usize, t.height as usize);
                let spots = self.spots(&j.instances, w, h);
                let inside = |s: &Option<Spot>| s.filter(|s| s.out == 0.0);
                let used: Vec<_> = (0..w * h)
                    .filter_map(|k| Some((k, inside(&spots[k])?)))
                    .collect();
                let old = self.old(j);
                let mut r = Random::new(u64::from(j.colour));
                (0..each.min(used.len()))
                    .filter_map(|n| {
                        let (k, spot) = used[(2 * n + 1) * used.len() / (2 * each.min(used.len()))];
                        let (light, _) = self.texel(&spot, samples, 4, &mut r);
                        Some(Sample {
                            at: spot.hit.at,
                            normal: spot.hit.normal,
                            old: *old.get(k)?,
                            new: light[0] + light[1],
                            colour: spot.hit.colour,
                            pale: spot.pale,
                            material: spot.material,
                            share: self.share(&spot, &mut r),
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// What keeps the sun from a material at about `count` texels spread over `jobs`: how many face
    /// away from it, how many have it, and what stands in the way of the rest, most first, with how
    /// far away it is on average.
    #[must_use]
    pub fn in_the_way(
        &self,
        jobs: &[Job],
        count: usize,
        material: u32,
    ) -> (usize, usize, Vec<(u32, usize, f32)>) {
        let s = self.scene;
        let to = Vec3::from(self.light.sun_direction).normalize_or(Vec3::Y);
        let each = (count / jobs.len().max(1)).max(1);
        let met: Vec<Option<Option<(u32, f32)>>> = jobs
            .par_iter()
            .flat_map_iter(|j| {
                let t = &s.textures[j.colour as usize];
                let spots = self.spots(&j.instances, t.width as usize, t.height as usize);
                let used: Vec<_> = spots.iter().flatten().filter(|s| s.out == 0.0).collect();
                let n = each.min(used.len());
                (0..n)
                    .map(|k| used[(2 * k + 1) * used.len() / (2 * n)])
                    .filter(|s| s.material == material)
                    .map(|s| {
                        let h = &s.hit;
                        (h.normal.dot(to) > 0.0 && h.face.dot(to) > 0.0)
                            .then(|| self.first_met(h.at + h.face * 0.01, to))
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let away = met.iter().filter(|m| m.is_none()).count();
        let mut by: HashMap<u32, (usize, f32)> = HashMap::new();
        for (m, far) in met.iter().flatten().flatten() {
            let b = by.entry(*m).or_default();
            *b = (b.0 + 1, b.1 + far);
        }
        let mut by: Vec<_> = by
            .into_iter()
            .map(|(m, (n, far))| (m, n, far / n as f32))
            .collect();
        by.sort_by_key(|b| std::cmp::Reverse(b.1));
        let blocked: usize = by.iter().map(|b| b.1).sum();
        (away, met.len() - away - blocked, by)
    }

    /// Where the sun stood when the game's own maps were made, by which direction's light and
    /// shadow follow their warm patches best, and how well (1 is exactly).
    #[must_use]
    pub fn find_sun(&self, jobs: &[Job], count: usize) -> (Vec3, f32) {
        let s = self.scene;
        let each = (count / jobs.len().max(1)).max(1);
        let spots: Vec<(Hit, f32)> = jobs
            .par_iter()
            .flat_map_iter(|j| {
                let t = &s.textures[j.colour as usize];
                let (w, h) = (t.width as usize, t.height as usize);
                let old = crate::plain(t).unwrap_or_default();
                let used: Vec<_> = self
                    .spots(&j.instances, w, h)
                    .iter()
                    .zip(old)
                    .filter_map(|(s, old)| {
                        let s = s.filter(|s| s.out == 0.0 && !s.hit.leaf)?;
                        // The shade is blue, so this is about 0 there.
                        Some((s.hit, (old.x - old.z * 0.7).max(0.0)))
                    })
                    .collect();
                let n = each.min(used.len());
                (0..n)
                    .map(|k| used[(2 * k + 1) * used.len() / (2 * n)])
                    .collect::<Vec<_>>()
            })
            .collect();
        let score = |way: Vec3| {
            let mut sums = [0.0f64; 5];
            for (h, warm) in &spots {
                let facing = h.normal.dot(way);
                let lit = facing > 0.0
                    && h.face.dot(way) > 0.0
                    && self.trace(h.at + h.face * 0.01, way, 1e5, true).is_none();
                let (a, b) = (f64::from(if lit { facing } else { 0.0 }), f64::from(*warm));
                for (s, x) in sums.iter_mut().zip([a, b, a * a, b * b, a * b]) {
                    *s += x;
                }
            }
            let n = spots.len() as f64;
            let [a, b, aa, bb, ab] = sums.map(|x| x / n);
            ((ab - a * b) / ((aa - a * a) * (bb - b * b)).max(1e-12).sqrt()) as f32
        };
        let best = |ways: Vec<Vec3>| {
            ways.into_par_iter()
                .map(|w| (w, score(w)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap_or((Vec3::Y, 0.0))
        };
        let mut found = best(
            (0..500)
                .map(|k| {
                    // Evenly over the upper half of the sky.
                    let y = (k as f32 + 0.5) / 500.0;
                    let (s, c) = (k as f32 * 2.399_963).sin_cos();
                    let r = (1.0 - y * y).sqrt();
                    Vec3::new(r * c, y, r * s)
                })
                .collect(),
        );
        for width in [0.12, 0.05, 0.02] {
            let mut r = Random::new(7);
            let near = (0..60).map(|_| (found.0 + r.ball() * width).normalize());
            found = best(near.chain([found.0]).collect());
        }
        found
    }

    fn spots(&self, instances: &[u32], w: usize, h: usize) -> Vec<Option<Spot>> {
        let mut spots = vec![None; w * h];
        for &i in instances {
            self.add_spots(i, w, h, &mut spots);
        }
        spots
    }

    fn add_spots(&self, instance: u32, w: usize, h: usize, spots: &mut [Option<Spot>]) {
        let s = self.scene;
        let i = &s.instances[instance as usize];
        let rows = i.transform.map(|r| Vec3::new(r[0], r[1], r[2]));
        let turn = glam::Mat3::from_cols(rows[0], rows[1], rows[2]).transpose();
        let move_by = Vec3::from(i.transform.map(|r| r[3]));
        if turn.determinant().abs() < 1e-12 {
            return;
        }
        let under = turn.inverse().transpose();
        let model = &s.models[i.model as usize];
        let size = Vec2::new(w as f32, h as f32);
        for mesh in &s.meshes[model.first_mesh as usize..][..model.meshes as usize] {
            if !mesh.lightmapped {
                continue;
            }
            let map = self
                .maps
                .get(mesh.material as usize)
                .and_then(Option::as_ref);
            let pale = self.pale.get(mesh.material as usize).map_or(0.5, |p| *p);
            let tint = s
                .materials
                .get(mesh.material as usize)
                .map_or(Vec3::ONE, |m| Vec3::from(m.tint));
            let leaf = mesh.material != NONE
                && s.materials[mesh.material as usize].surface == Surface::Leaf;
            for t in s.indices[mesh.first_index as usize..][..mesh.indices as usize]
                .as_chunks::<3>()
                .0
            {
                let v = t.map(|k| &s.vertices[(k + mesh.first_vertex) as usize]);
                let p = v.map(|v| turn * Vec3::from(v.position) + move_by);
                let q = v.map(|v| Vec2::from(v.uv2) * size);
                let (e, f) = (q[1] - q[0], q[2] - q[0]);
                let area = e.perp_dot(f);
                if area.abs() < 1e-6 {
                    continue;
                }
                let mut face = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
                let normals = v.map(|v| under * normal(v.normal));
                if face.dot(normals[0] + normals[1] + normals[2]) < 0.0 {
                    face = -face;
                }
                let weights = |x: Vec2| {
                    let d = x - q[0];
                    let (a, b) = (d.perp_dot(f) / area, e.perp_dot(d) / area);
                    [1.0 - a - b, a, b]
                };
                let uv = v.map(|v| Vec2::from(v.uv));
                let colour = |w: [f32; 3]| {
                    let uv = uv[0] * w[0] + uv[1] * w[1] + uv[2] * w[2];
                    map.map_or(Vec3::splat(0.5), |m| m.at(uv).0) * tint
                };
                let at = |w: [f32; 3]| p[0] * w[0] + p[1] * w[1] + p[2] * w[2];
                let origin = at(weights(Vec2::ZERO));
                let step = [Vec2::X, Vec2::Y].map(|d| at(weights(d)) - origin);
                let low = (q[0].min(q[1]).min(q[2]) - 1.0).max(Vec2::ZERO);
                let high = (q[0].max(q[1]).max(q[2]) + 1.0).min(size);
                for y in low.y as usize..high.y.max(0.0) as usize {
                    for x in low.x as usize..high.x.max(0.0) as usize {
                        let c = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                        // The nearest point of the triangle, so edge texels stay on the surface.
                        let raw = weights(c);
                        let k = raw.map(|k| k.max(0.0));
                        let k = k.map(|x| x / (k[0] + k[1] + k[2]));
                        let on = q[0] * k[0] + q[1] * k[1] + q[2] * k[2];
                        let inside = raw.iter().all(|&k| k >= 0.0);
                        let out = if inside { 0.0 } else { on.distance(c) };
                        let old = &mut spots[y * w + x];
                        if out > 1.0 || old.is_some_and(|o| o.out <= out) {
                            continue;
                        }
                        let mix = |v: [Vec3; 3]| v[0] * k[0] + v[1] * k[1] + v[2] * k[2];
                        let n = mix(normals).normalize_or(face);
                        let t = mix(v.map(|v| turn * normal(v.tangent)));
                        let t = (t - n * n.dot(t)).normalize_or(n.any_orthonormal_vector());
                        let hand = if v[0].baked >> 31 == 0 { 1.0 } else { -1.0 };
                        *old = Some(Spot {
                            hit: Hit {
                                far: 0.0,
                                at: at(k),
                                face,
                                normal: n,
                                colour: colour(k),
                                glow: Vec3::ZERO,
                                leaf,
                            },
                            step,
                            pale,
                            material: mesh.material,
                            side: [t, n.cross(t) * hand],
                            out,
                        });
                    }
                }
            }
        }
    }

    /// One texel's light, the sun's and the rest, and its direction in the surface's own axes.
    fn texel(&self, s: &Spot, samples: u32, bounces: u32, r: &mut Random) -> ([Vec3; 2], Vec3) {
        if samples == 0 {
            return ([Vec3::X * 4.0, Vec3::ZERO], Vec3::Z);
        }
        let (mut sum, mut lean) = ([Vec3::ZERO; 2], Vec3::ZERO);
        let bright = |c: Vec3| c.dot(Vec3::new(0.2126, 0.7152, 0.0722));
        // Inside the triangle the point moves over the whole texel, for soft edges.
        let spread = if s.out == 0.0 { 1.0 } else { 0.0 };
        for _ in 0..samples {
            let mut h = s.hit;
            h.at += (s.step[0] * (r.unit() - 0.5) + s.step[1] * (r.unit() - 0.5)) * spread;
            for (sum, (light, way)) in sum.iter_mut().zip(self.first(h, bounces, r)) {
                *sum += light;
                lean += way * bright(light);
            }
        }
        let n = s.hit.normal;
        // Halfway to where it comes from: the light is spread, not one lamp.
        let d = (lean.normalize_or(n) + n).normalize_or(n);
        let mut d = Vec3::new(d.dot(s.side[0]), d.dot(s.side[1]), d.dot(n));
        if d.z < LEAN {
            let flat = Vec2::new(d.x, d.y).normalize_or_zero() * (1.0 - LEAN * LEAN).sqrt();
            d = flat.extend(LEAN);
        }
        (sum.map(|s| s / samples as f32), d)
    }

    /// The share of its old light a texel keeps. The artists lit what matters, with lamps this
    /// doesn't trace and sun where a tree would stand in the way. Leaves keep the most, as light goes
    /// through a crown of them in more ways than are traced. Where something close by stands in the
    /// sun, as a plant over the ground at its foot, nothing is kept: their light there is the sun's
    /// too, and would fill the shadow in.
    fn share(&self, s: &Spot, r: &mut Random) -> f32 {
        if s.hit.leaf {
            return 0.9;
        }
        let (h, rays) = (&s.hit, 8);
        let sun = Vec3::from(self.light.sun_direction).normalize_or(Vec3::Y);
        let mut near = 0.0;
        for _ in 0..rays {
            let to = (sun + r.ball() * SUN_WIDTH).normalize();
            if h.normal.dot(to) <= 0.0 || h.face.dot(to) <= 0.0 {
                continue;
            }
            let at = h.at + s.step[0] * (r.unit() - 0.5) + s.step[1] * (r.unit() - 0.5);
            if let Some(m) = self.trace(at + h.face * 0.01, to, NEAR, false) {
                near += 1.0 - (m.far / NEAR).powi(2);
            }
        }
        0.85 * (1.0 - near / rays as f32)
    }

    /// The light the game's own maps give a flat surface at each texel of a job.
    fn old(&self, j: &Job) -> Vec<Vec3> {
        let s = self.scene;
        let t = &s.textures[j.colour as usize];
        let (w, h) = (t.width as usize, t.height as usize);
        let way = s.textures.get(j.way as usize);
        let way = way.and_then(|t| Some((t.width as usize, t.height as usize, crate::plain(t)?)));
        let light = crate::plain(t).unwrap_or_default().into_iter().enumerate();
        light
            .map(|(k, l)| {
                let along = way.as_ref().map_or(1.0, |(ww, wh, d)| {
                    d[k / w * wh / h * ww + k % w * ww / w].y * 2.0 - 1.0
                });
                l * j.gain * along.max(0.0)
            })
            .collect()
    }

    /// Bakes `jobs`; with no samples, flat red.
    #[must_use]
    pub fn bake(&self, jobs: &[Job], samples: u32, bounces: u32) -> Baked {
        let s = self.scene;
        let (past, tenth) = (AtomicUsize::new(0), jobs.len().div_ceil(10).max(1));
        let done: Vec<_> = jobs
            .par_iter()
            .map(|j| {
                let (colour, way) = (j.colour, j.way);
                let t = &s.textures[colour as usize];
                let (w, h) = (t.width as usize, t.height as usize);
                let spots = self.spots(&j.instances, w, h);
                let mut r = Random::new(u64::from(colour) << 20);
                let lit: Vec<_> = spots
                    .iter()
                    .map(|x| x.as_ref().map(|x| self.texel(x, samples, bounces, &mut r)))
                    .collect();
                let mut lit = smooth(&spots, &lit, w, h);
                let old = self.old(j);
                if let Some(shoulder) = self.shoulder {
                    for ((l, s), old) in lit.iter_mut().zip(&spots).zip(&old) {
                        if let (Some((l, _)), Some(s)) = (l, s) {
                            if let Some(g) = &self.guide {
                                *l *= g.at(s.hit.at, s.hit.normal);
                            }
                            *l = settled(*l, *old, self.share(s, &mut r), s.pale, shoulder);
                        }
                    }
                }
                if let Some(usual) = self.usual {
                    // The game turns the light by the old way map again, which stays.
                    let plain = crate::plain(t).unwrap_or_default();
                    for (l, old) in lit.iter_mut().zip(plain) {
                        if let Some((l, _)) = l {
                            *l = old * j.gain * touched(*l, usual);
                        }
                    }
                }
                let (mut before, mut after, mut used) = (Vec3::ZERO, Vec3::ZERO, 0);
                for (k, l) in lit.iter().enumerate() {
                    if let (Some((l, _)), Some(old)) = (l, old.get(k)) {
                        before += *old;
                        after += *l;
                        used += 1;
                    }
                }
                let mut lit = spread(lit, w, h);
                let two = way != NONE
                    && self.usual.is_none()
                    && s.textures[way as usize].format == Format::Bc1;
                let light = lit
                    .iter_mut()
                    .map(|(l, d)| held(*l / j.gain, two.then_some(d)))
                    .collect();
                let mut maps = vec![(colour, encode(light, w, h, t.mips))];
                if two {
                    let t = &s.textures[way as usize];
                    let turned = |d: &Vec3| Vec3::new(d.x, d.z, d.y) * 0.5 + 0.5;
                    let d: Vec<Vec3> = lit.iter().map(|(_, d)| turned(d)).collect();
                    let d = resize(&d, w, h, t.width as usize, t.height as usize);
                    let (w, h) = (t.width as usize, t.height as usize);
                    maps.push((way, encode(d, w, h, t.mips)));
                }
                let n = past.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_multiple_of(tenth) {
                    println!("{n} of {} maps", jobs.len());
                }
                (maps, before, after, used)
            })
            .collect();
        let mut all = Baked {
            maps: Vec::new(),
            before: Vec3::ZERO,
            after: Vec3::ZERO,
            texels: 0,
        };
        for (maps, before, after, used) in done {
            all.maps.extend(maps);
            all.before += before;
            all.after += after;
            all.texels += used;
        }
        all.before /= all.texels.max(1) as f32;
        all.after /= all.texels.max(1) as f32;
        all
    }
}

/// How far off something may stand in the sun and still count as close by ([`World::share`]).
const NEAR: f32 = 8.0;

type Lit = ([Vec3; 2], Vec3);

/// Averages away the grain of the sky and bounce light and of the direction with neighbours on
/// the same surface; the sun's light and its shadows stay as they are.
fn smooth(
    spots: &[Option<Spot>],
    lit: &[Option<Lit>],
    w: usize,
    h: usize,
) -> Vec<Option<(Vec3, Vec3)>> {
    let one = |k: usize| {
        let (me, (light, _)) = (spots[k].as_ref()?, lit[k]?);
        let reach = (me.step[0].length() + me.step[1].length()) * 2.5;
        let (mut rest, mut way, mut n) = (Vec3::ZERO, Vec3::ZERO, 0.0);
        for y in (k / w).saturating_sub(2)..(k / w + 3).min(h) {
            for x in (k % w).saturating_sub(2)..(k % w + 3).min(w) {
                let (Some(s), Some((l, d))) = (&spots[y * w + x], lit[y * w + x]) else {
                    continue;
                };
                let same =
                    s.hit.normal.dot(me.hit.normal) > 0.9 && s.hit.at.distance(me.hit.at) <= reach;
                if same {
                    (rest, way, n) = (rest + l[1], way + d, n + 1.0);
                }
            }
        }
        Some((
            light[0] + rest / f32::max(n, 1.0),
            way.normalize_or(Vec3::Z),
        ))
    };
    (0..lit.len()).map(one).collect()
}

/// Fills texels no triangle covers from their neighbours, so filtering finds no black edge.
fn spread(mut lit: Vec<Option<(Vec3, Vec3)>>, w: usize, h: usize) -> Vec<(Vec3, Vec3)> {
    for _ in 0..w.max(h) {
        if lit.iter().all(Option::is_some) || lit.iter().all(Option::is_none) {
            break;
        }
        let old = lit.clone();
        for (k, x) in lit.iter_mut().enumerate().filter(|(_, x)| x.is_none()) {
            let (cx, cy) = (k % w, k / w);
            let mut sum = (Vec3::ZERO, Vec3::ZERO, 0.0);
            for y in cy.saturating_sub(1)..(cy + 2).min(h) {
                for x in cx.saturating_sub(1)..(cx + 2).min(w) {
                    if let Some((a, b)) = old[y * w + x] {
                        sum = (sum.0 + a, sum.1 + b, sum.2 + 1.0);
                    }
                }
            }
            if sum.2 > 0.0 {
                *x = Some((sum.0 / sum.2, sum.1 / sum.2));
            }
        }
    }
    lit.into_iter()
        .map(|x| x.unwrap_or((Vec3::ZERO, Vec3::Z)))
        .collect()
}

fn resize(d: &[Vec3], w: usize, h: usize, to_w: usize, to_h: usize) -> Vec<Vec3> {
    (0..to_w * to_h)
        .map(|k| d[(k / to_w * h / to_h) * w + k % to_w * w / to_w])
        .collect()
}

/// Light `new` with what it lacks of a `share` of the `old`.
#[must_use]
pub fn kept(new: Vec3, old: Vec3, share: f32) -> Vec3 {
    let share = old * share;
    let least = crate::luma(share);
    new + share * (1.0 - crate::luma(new) / least.max(1e-4)).max(0.0)
}

/// A sky with no less green than lies between its red and its blue: with less, shade turns purple.
#[must_use]
pub fn skylike([r, g, b]: [f32; 3]) -> [f32; 3] {
    [r, g.max((r * b).sqrt()), b]
}

/// Traced light held to the shoulder and then given its share of the old. In this order, as what the
/// artists gave a surface was never too bright for it.
#[must_use]
pub fn settled(new: Vec3, old: Vec3, share: f32, pale: f32, shoulder: (f32, f32)) -> Vec3 {
    kept(new * ease(crate::luma(new) * pale, shoulder), old, share)
}

/// What to multiply the artists' light by where `new` arrives and `usual` does in the open.
///
/// Corners go darker, open places a little brighter, and coloured things tint what is near them.
#[must_use]
pub fn touched(new: Vec3, usual: f32) -> Vec3 {
    (new / usual.max(1e-3))
        .powf(1.4)
        .clamp(Vec3::splat(0.3), Vec3::splat(1.5))
}

/// What to multiply a surface's light by so that it looks no brighter than `most`, and just as it
/// would below `knee`: a pale one in full sun keeps the pattern on it.
#[must_use]
pub fn ease(bright: f32, (knee, most): (f32, f32)) -> f32 {
    let room = most - knee;
    if bright <= knee || room <= 0.0 {
        return 1.0;
    }
    (knee + room * (1.0 - (-(bright - knee) / room).exp())) / bright
}

/// What a colour map holds for light `l`, as a share of the most it can. Light too strong for its
/// direction `d` turns `d` up towards the surface; past that it keeps its hue and loses brightness,
/// as cutting each colour off alone would bleach warm sun to white.
fn held(l: Vec3, d: Option<&mut Vec3>) -> Vec3 {
    let most = l.max_element();
    let up = d.map_or(1.0, |d| {
        if most > d.z {
            let z = most.min(1.0);
            let flat = Vec2::new(d.x, d.y).normalize_or_zero();
            *d = (flat * z.mul_add(-z, 1.0).sqrt()).extend(z);
        }
        d.z
    });
    l / up / (most / up).max(1.0)
}

/// A DXT1 texture with its smaller copies.
fn encode(mut c: Vec<Vec3>, mut w: usize, mut h: usize, mips: u32) -> Texture {
    let (width, height) = (w as u32, h as u32);
    let mut data = Vec::new();
    for _ in 0..mips {
        for by in 0..h.div_ceil(4) {
            for bx in 0..w.div_ceil(4) {
                data.extend(pack(&std::array::from_fn(|k| {
                    c[(by * 4 + k / 4).min(h - 1) * w + (bx * 4 + k % 4).min(w - 1)]
                })));
            }
        }
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        c = (0..nw * nh)
            .map(|k| {
                let (x, y) = (k % nw * 2, k / nw * 2);
                let at = |x: usize, y: usize| c[y.min(h - 1) * w + x.min(w - 1)];
                (at(x, y) + at(x + 1, y) + at(x, y + 1) + at(x + 1, y + 1)) / 4.0
            })
            .collect();
        (w, h) = (nw, nh);
    }
    Texture {
        format: Format::Bc1,
        width,
        height,
        mips,
        data,
    }
}

/// One DXT1 block: its ends are the furthest colours along the line the block's colours follow.
fn pack(c: &[Vec3; 16]) -> [u8; 8] {
    let c = c.map(|c| c.clamp(Vec3::ZERO, Vec3::ONE));
    let mean = c.iter().sum::<Vec3>() / 16.0;
    let mut axis = Vec3::ONE;
    for _ in 0..6 {
        let next: Vec3 = c.iter().map(|c| (*c - mean) * (*c - mean).dot(axis)).sum();
        axis = next.normalize_or(axis);
    }
    let along = c.map(|c| (c - mean).dot(axis));
    let end = |t: f32| {
        let e = (mean + axis * t).clamp(Vec3::ZERO, Vec3::ONE) * Vec3::new(31.0, 63.0, 31.0);
        let e = e.round();
        (e.x as u16) << 11 | (e.y as u16) << 5 | e.z as u16
    };
    let mut ends = [
        end(along.iter().copied().fold(f32::MIN, f32::max)),
        end(along.iter().copied().fold(f32::MAX, f32::min)),
    ];
    if ends[0] < ends[1] {
        ends.swap(0, 1);
    }
    let mut picks = 0u32;
    if ends[0] > ends[1] {
        let e = ends.map(|e| {
            let of = |s: u16, m: u16| f32::from(e >> s & m) / f32::from(m);
            Vec3::new(of(11, 31), of(5, 63), of(0, 31))
        });
        let table = [
            e[0],
            e[1],
            e[0].lerp(e[1], 1.0 / 3.0),
            e[0].lerp(e[1], 2.0 / 3.0),
        ];
        for (k, c) in c.iter().enumerate() {
            let near = |i: &usize| table[*i].distance_squared(*c);
            let best = (0..4).min_by(|a, b| near(a).total_cmp(&near(b)));
            picks |= (best.unwrap_or(0) as u32) << (2 * k);
        }
    }
    let mut out = [0; 8];
    out[..2].copy_from_slice(&ends[0].to_le_bytes());
    out[2..4].copy_from_slice(&ends[1].to_le_bytes());
    out[4..].copy_from_slice(&picks.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_purple_sky_gets_its_green_and_a_blue_one_stays() {
        assert_eq!(skylike([1.0, 0.5, 4.0]), [1.0, 2.0, 4.0]);
        assert_eq!(skylike([2.73, 4.14, 6.14]), [2.73, 4.14, 6.14]);
    }

    #[test]
    fn a_bright_leaf_keeps_its_share_though_it_is_over_the_shoulder() {
        let old = Vec3::splat(4.0);
        let l = settled(Vec3::splat(6.0), old, 0.8, 0.2, (0.1, 0.3));
        assert!((crate::luma(l) - 3.2).abs() < 1e-3, "{l}");
        // Nothing old to keep: only held.
        let l = settled(Vec3::splat(6.0), Vec3::ZERO, 0.6, 0.2, (0.1, 0.3));
        assert!(crate::luma(l) * 0.2 < 0.3, "{l}");
    }

    #[test]
    fn a_pale_surface_is_eased_to_the_most_and_a_dark_one_left_alone() {
        let at = |b: f32| b * ease(b, (0.4, 0.6));
        assert_eq!(at(0.3), 0.3);
        assert!((at(0.45) - 0.44).abs() < 0.01);
        assert!(at(0.8) < at(0.9) && at(5.0) <= 0.6);
    }

    #[test]
    fn a_corner_is_darkened_and_the_usual_light_left_alone() {
        assert!((touched(Vec3::splat(0.8), 0.8) - Vec3::ONE).length() < 1e-5);
        assert_eq!(touched(Vec3::ZERO, 0.8), Vec3::splat(0.3));
        assert_eq!(touched(Vec3::splat(9.0), 0.8), Vec3::splat(1.5));
    }

    #[test]
    fn dark_new_light_is_brought_up_to_a_share_of_the_old_and_bright_left_alone() {
        let old = Vec3::new(4.0, 3.0, 2.0);
        assert_eq!(kept(Vec3::ZERO, old, 0.8), old * 0.8);
        assert_eq!(kept(old, old, 0.6), old);
        let dim = kept(old * 0.2, old, 0.6);
        assert!(crate::luma(dim) >= crate::luma(old) * 0.59);
    }

    #[test]
    fn light_too_strong_for_a_map_keeps_its_hue() {
        let mut d = Vec3::new(0.8, 0.0, 0.6);
        let l = Vec3::new(0.8, 0.6, 0.2);
        let c = held(l, Some(&mut d));
        assert!((c * d.z - l).length() < 1e-5 && (d.length() - 1.0).abs() < 1e-5);
        let c = held(l * 4.0, Some(&mut d));
        assert!((c - l / 0.8).length() < 1e-5);
    }

    #[test]
    fn a_packed_block_keeps_its_colours() {
        let c: [Vec3; 16] = std::array::from_fn(|k| {
            Vec3::new(0.2, 0.4, 0.6).lerp(Vec3::splat(0.8), k as f32 / 15.0)
        });
        let back = crate::block(Format::Bc1, &pack(&c));
        for (a, b) in c.iter().zip(back) {
            let b = Vec3::new(f32::from(b[0]), f32::from(b[1]), f32::from(b[2])) / 255.0;
            assert!(a.distance(b) < 0.12, "{a} came back {b}");
        }
        let flat = crate::block(Format::Bc1, &pack(&[Vec3::splat(0.5); 16]));
        assert!(flat.iter().all(|c| c[0].abs_diff(128) < 8 && c[3] == 255));
    }
}
