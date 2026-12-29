//! Light for a level, traced offline: the sun and the sky, and what bounces between the level's
//! own surfaces. The scale is the game's: a surface facing the sun gets `Environment::sun`, one
//! open to the sky gets the ambient colours, both times its colour.

pub mod bake;
pub mod bvh;
pub mod corners;
pub mod guide;
pub mod pack;

use aphelion_scene::scene::{
    Blend, Environment, Format, Kind, Material, NONE, Scene, Surface, Texture,
};
use bvh::{Bounds, Bvh};
use glam::{Mat3, Vec2, Vec3};
use rayon::prelude::*;

/// A colour map, four bytes a texel, at most `SIDE` a side.
struct Map {
    w: usize,
    h: usize,
    texels: Vec<[u8; 4]>,
}

const SIDE: u32 = 512;

/// How bright a colour looks.
#[must_use]
pub fn luma(c: Vec3) -> f32 {
    c.dot(Vec3::new(0.3, 0.6, 0.1))
}

impl Map {
    fn new(t: &Texture) -> Option<Self> {
        Self::up_to(t, SIDE)
    }

    /// The first level no larger than `side`.
    fn up_to(t: &Texture, side: u32) -> Option<Self> {
        let (mut w, mut h, mut at) = (t.width, t.height, 0);
        for _ in 1..t.mips {
            if w.max(h) <= side {
                break;
            }
            at += t.format.level_bytes(w, h);
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        let data = t.data.get(at..at + t.format.level_bytes(w, h))?;
        let (w, h) = (w as usize, h as usize);
        let mut texels = vec![[255; 4]; w * h];
        if t.format == Format::Rgba8 {
            texels.copy_from_slice(data.as_chunks().0);
            return Some(Self { w, h, texels });
        }
        let bytes = if t.format == Format::Bc1 { 8 } else { 16 };
        for (n, b) in data.chunks_exact(bytes).enumerate() {
            let (bx, by) = (n % w.div_ceil(4) * 4, n / w.div_ceil(4) * 4);
            for (k, c) in block(t.format, b).into_iter().enumerate() {
                let (x, y) = (bx + k % 4, by + k / 4);
                if x < w && y < h {
                    texels[y * w + x] = c;
                }
            }
        }
        Some(Self { w, h, texels })
    }

    /// How bright the brighter half of what isn't cut out is, in full light of `tint`.
    fn pale(&self, tint: Vec3) -> f32 {
        let mut all = Vec::new();
        for y in 0..32 {
            for x in 0..32 {
                let (c, a) = self.at(Vec2::new(x as f32 + 0.5, y as f32 + 0.5) / 32.0);
                if a >= 0.4 {
                    all.push(luma(c * tint));
                }
            }
        }
        all.sort_by(f32::total_cmp);
        let top = &all[all.len() / 2..];
        top.iter().sum::<f32>() / top.len().max(1) as f32
    }

    /// The colour (linear) and alpha at a coordinate, repeating.
    fn at(&self, uv: Vec2) -> (Vec3, f32) {
        let of = |x: f32, n: usize| ((x.rem_euclid(1.0) * n as f32) as usize).min(n - 1);
        let [r, g, b, a] = self.texels[of(uv.y, self.h) * self.w + of(uv.x, self.w)];
        let c = Vec3::new(f32::from(r), f32::from(g), f32::from(b)) / 255.0;
        (c.powf(2.2), f32::from(a) / 255.0)
    }
}

/// A texture's first level, its colours as stored.
#[must_use]
pub fn plain(t: &Texture) -> Option<Vec<Vec3>> {
    let of = |c: &[u8; 4]| Vec3::new(f32::from(c[0]), f32::from(c[1]), f32::from(c[2])) / 255.0;
    Map::up_to(t, u32::MAX).map(|m| m.texels.iter().map(of).collect())
}

/// The 16 texels of one DXT block.
fn block(f: Format, b: &[u8]) -> [[u8; 4]; 16] {
    let c = &b[b.len() - 8..];
    let ends = [0, 2].map(|k| u16::from_le_bytes([c[k], c[k + 1]]));
    let rgb = ends.map(|e| {
        let of = |shift: u16, bits: u16| {
            let m = (1u32 << bits) - 1;
            (u32::from(e >> shift) & m) * 255 / m
        };
        [of(11, 5), of(5, 6), of(0, 5)]
    });
    let mix = |a: u32, b: u32| -> [u8; 3] {
        std::array::from_fn(|k| ((rgb[0][k] * a + rgb[1][k] * b) / (a + b)) as u8)
    };
    let three = f == Format::Bc1 && ends[0] <= ends[1];
    let colours = if three {
        [mix(1, 0), mix(0, 1), mix(1, 1), [0; 3]]
    } else {
        [mix(1, 0), mix(0, 1), mix(2, 1), mix(1, 2)]
    };
    let picks = u32::from_le_bytes([c[4], c[5], c[6], c[7]]);
    let alphas = u64::from_le_bytes(std::array::from_fn(|k| b[k]));
    let (a0, a1) = ((alphas & 255) as u32, (alphas >> 8 & 255) as u32);
    std::array::from_fn(|k| {
        let p = (picks >> (2 * k) & 3) as usize;
        let a = match f {
            Format::Bc1 => u32::from(!(three && p == 3)) * 255,
            Format::Bc2 => (alphas >> (4 * k) & 15) as u32 * 17,
            _ => match (alphas >> (16 + 3 * k) & 7) as u32 {
                0 => a0,
                1 => a1,
                i if a0 > a1 => ((8 - i) * a0 + (i - 1) * a1) / 7,
                i if i < 6 => ((6 - i) * a0 + (i - 1) * a1) / 5,
                i => (i - 6) * 255,
            },
        };
        let [r, g, b] = colours[p];
        [r, g, b, a as u8]
    })
}

struct Triangle {
    at: Vec3,
    edges: [Vec3; 2],
    vertices: [u32; 3],
    material: u32,
}

struct Placed {
    model: u32,
    /// Object to world and back.
    turn: Mat3,
    back: Mat3,
    at: Vec3,
}

/// What stands in a level's light: the scenery and the terrain. Not grass: a lightmap's texels are
/// bigger than its shadows, so thousands of tufts only leave dark blotches on open ground.
pub const SCENERY: [Kind; 2] = [Kind::Tie, Kind::Terrain];

/// A level ready to trace.
pub struct World<'a> {
    scene: &'a Scene,
    models: Vec<(Bvh, Vec<Triangle>)>,
    placed: Vec<Placed>,
    top: Bvh,
    maps: Vec<Option<Map>>,
    /// How bright each material is in full light, by the brighter half of its colours.
    pale: Vec<f32>,
    /// Where each material that glows does, in blue.
    glows: Vec<Option<Map>>,
    pub light: Environment,
    /// Light the misty air itself gives, once a ray has gone a good way through it.
    pub air: Vec3,
    /// The light a white surface at full glow gives, for each colour.
    pub glow: f32,
    /// How strongly coloured light is after it bounces: 1 as the surface's colour has it.
    pub bounce: f32,
    /// How bright a surface may look before its light is held back, and the most it comes to.
    /// With it, every surface keeps a share of its old light too ([`bake::kept`])
    pub shoulder: Option<(f32, f32)>,
    /// The artists' brightness of each place, for the new light to follow.
    pub guide: Option<guide::Guide>,
    /// How far a ray looks for what stands in the sky's way. A level lit by lamps, or a room, is
    /// all in the way of the sky: there only what is near should count.
    pub reach: f32,
    /// Instead of light of its own, [`World::bake`] gives the game's maps times what is traced over
    /// this, the level's usual ([`bake::touched`]).
    pub usual: Option<f32>,
}

/// What a ray met.
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub far: f32,
    pub at: Vec3,
    /// The surface's own side, and the shaded one, both towards where the ray came from.
    pub face: Vec3,
    pub normal: Vec3,
    pub colour: Vec3,
    /// Light it gives itself.
    pub glow: Vec3,
    /// Thin enough for light to come through.
    pub leaf: bool,
}

/// How bright each material is in full light, by the brighter half of its colours.
fn pale(scene: &Scene, maps: &[Option<Map>]) -> Vec<f32> {
    let one = |(m, map): (&Material, &Option<Map>)| {
        let tint = Vec3::from(m.tint);
        map.as_ref()
            .map_or_else(|| luma(tint) * 0.5, |map| map.pale(tint))
    };
    scene.materials.par_iter().zip(maps).map(one).collect()
}

/// Fraction of the sun's width: its edge blurs a shadow by about this much a unit of distance.
const SUN_WIDTH: f32 = 0.012;

/// How far a ray goes before the air has given it most of its light.
const MIST: f32 = 12.0;
/// Share of the air's light even the tightest nook gets: the artists' darkest shade has it too.
const NOOK: f32 = 0.1;

/// How much of a leaf's light comes through it from behind.
const LEAF_THROUGH: f32 = 0.45;
/// How much of the sun reaches a leaf past each other leaf in its way, and past how many.
const LEAF_SHADE: f32 = 0.6;
const LEAVES: u32 = 3;

impl<'a> World<'a> {
    /// `kinds`: which kinds of object stand in the light.
    #[must_use]
    pub fn new(scene: &'a Scene, kinds: &[Kind]) -> Self {
        let solid = |m: u32| {
            m == NONE
                || matches!(
                    scene.materials[m as usize].blend,
                    Blend::Opaque | Blend::Cutout
                )
        };
        let models: Vec<_> = scene
            .models
            .par_iter()
            .map(|m| {
                let mut t = Vec::new();
                if !kinds.contains(&m.kind) {
                    return (Bvh::default(), t);
                }
                for mesh in &scene.meshes[m.first_mesh as usize..][..m.meshes as usize] {
                    if !solid(mesh.material) {
                        continue;
                    }
                    for i in scene.indices[mesh.first_index as usize..][..mesh.indices as usize]
                        .as_chunks::<3>()
                        .0
                    {
                        let vertices = i.map(|i| i + mesh.first_vertex);
                        let [a, b, c] =
                            vertices.map(|v| Vec3::from(scene.vertices[v as usize].position));
                        t.push(Triangle {
                            at: a,
                            edges: [b - a, c - a],
                            vertices,
                            material: mesh.material,
                        });
                    }
                }
                let boxes: Vec<_> = t
                    .iter()
                    .map(|t| {
                        let b = Bounds::NONE.with(t.at);
                        b.with(t.at + t.edges[0]).with(t.at + t.edges[1])
                    })
                    .collect();
                (Bvh::new(&boxes), t)
            })
            .collect();
        let placed: Vec<_> = scene
            .instances
            .iter()
            .filter(|i| !models[i.model as usize].1.is_empty())
            .filter_map(|i| {
                let r = i.transform.map(|r| Vec3::new(r[0], r[1], r[2]));
                let turn = Mat3::from_cols(r[0], r[1], r[2]).transpose();
                (turn.determinant().abs() > 1e-12).then(|| Placed {
                    model: i.model,
                    turn,
                    back: turn.inverse(),
                    at: Vec3::from(i.transform.map(|r| r[3])),
                })
            })
            .collect();
        let boxes: Vec<_> = placed
            .iter()
            .map(|p| {
                let b = models[p.model as usize].0.bounds();
                (0..8).fold(Bounds::NONE, |o, k| {
                    let c = Vec3::from_array(std::array::from_fn(|a| {
                        if k >> a & 1 == 0 { b.low[a] } else { b.high[a] }
                    }));
                    o.with(p.turn * c + p.at)
                })
            })
            .collect();
        let maps: Vec<_> = scene
            .materials
            .par_iter()
            .map(|m| scene.textures.get(m.maps[0] as usize).and_then(Map::new))
            .collect();
        let pale = pale(scene, &maps);
        let glows = scene
            .materials
            .par_iter()
            .map(|m| {
                let map = scene.textures.get(m.maps[2] as usize).filter(|_| m.glows)?;
                // Most have none anywhere.
                Map::new(map).filter(|m| m.texels.iter().any(|t| t[2] > 24))
            })
            .collect();
        Self {
            scene,
            models,
            placed,
            top: Bvh::new(&boxes),
            maps,
            pale,
            glows,
            light: scene.daylight(),
            air: Vec3::ZERO,
            glow: 0.0,
            bounce: 1.0,
            shoulder: None,
            guide: None,
            reach: 1e5,
            usual: None,
        }
    }

    /// The artists' path for a material.
    #[must_use]
    pub fn name(&self, material: u32) -> &str {
        let m = self.scene.materials.get(material as usize);
        m.map_or("none", |m| &m.name)
    }

    /// How many materials glow somewhere.
    #[must_use]
    pub fn glowing(&self) -> usize {
        self.glows.iter().flatten().count()
    }

    #[must_use]
    pub fn triangles(&self) -> usize {
        self.placed
            .iter()
            .map(|p| self.models[p.model as usize].1.len())
            .sum()
    }

    fn uv(&self, t: &Triangle, u: f32, v: f32) -> Vec2 {
        let [a, b, c] = t
            .vertices
            .map(|v| Vec2::from(self.scene.vertices[v as usize].uv));
        a * (1.0 - u - v) + b * u + c * v
    }

    /// The material of the first thing a ray meets, and how far off it is.
    fn first_met(&self, from: Vec3, way: Vec3) -> Option<(u32, f32)> {
        let (n, k, _, _, far) = self.meet(from, way, 1e5, false)?;
        let t = &self.models[self.placed[n as usize].model as usize].1[k as usize];
        Some((t.material, far))
    }

    /// The object, the triangle in it, where on that and how far.
    fn meet(
        &self,
        from: Vec3,
        way: Vec3,
        far: f32,
        any: bool,
    ) -> Option<(u32, u32, f32, f32, f32)> {
        let mut best: Option<(u32, u32, f32, f32, f32)> = None;
        self.top.walk(from, way, far, |n, far| {
            let p = &self.placed[n as usize];
            let (model, triangles) = &self.models[p.model as usize];
            let (o, d) = (p.back * (from - p.at), p.back * way);
            let mut reach = far;
            model.walk(o, d, far, |k, far| {
                let t = &triangles[k as usize];
                let h = d.cross(t.edges[1]);
                let det = t.edges[0].dot(h);
                if det.abs() < 1e-14 {
                    return far;
                }
                let s = (o - t.at) / det;
                let u = s.dot(h);
                let q = s.cross(t.edges[0]);
                let (v, z) = (d.dot(q), t.edges[1].dot(q));
                if u < 0.0 || v < 0.0 || u + v > 1.0 || z <= 0.0 || z >= far {
                    return far;
                }
                let cut = t.material != NONE
                    && self.scene.materials[t.material as usize].blend == Blend::Cutout;
                if cut
                    && let Some(m) = &self.maps[t.material as usize]
                    && m.at(self.uv(t, u, v)).1 < 0.4
                {
                    return far;
                }
                best = Some((n, k, u, v, z));
                reach = if any { -1.0 } else { z };
                reach
            });
            reach
        });
        best
    }

    /// The first thing a ray meets; with `any`, whether it meets something.
    #[must_use]
    pub fn trace(&self, from: Vec3, way: Vec3, far: f32, any: bool) -> Option<Hit> {
        let (n, k, u, v, far) = self.meet(from, way, far, any)?;
        let p = &self.placed[n as usize];
        let t = &self.models[p.model as usize].1[k as usize];
        let under = p.back.transpose();
        let mut face = (under * t.edges[0].cross(t.edges[1])).normalize_or(Vec3::Y);
        if face.dot(way) > 0.0 {
            face = -face;
        }
        let [a, b, c] = t
            .vertices
            .map(|v| normal(self.scene.vertices[v as usize].normal));
        let mut n = (under * (a * (1.0 - u - v) + b * u + c * v)).normalize_or(face);
        if n.dot(face) < 0.0 {
            n = -n;
        }
        let mut colour = Vec3::splat(0.5);
        let (mut leaf, mut glow) = (false, 0.0);
        if t.material != NONE {
            let m = &self.scene.materials[t.material as usize];
            leaf = m.surface == Surface::Leaf;
            colour = self.maps[t.material as usize]
                .as_ref()
                .map_or(colour, |x| x.at(self.uv(t, u, v)).0)
                * Vec3::from(m.tint);
            if self.glow > 0.0
                && let Some(map) = &self.glows[t.material as usize]
            {
                // The colour's curve isn't this map's: its numbers are taken as they are.
                glow = map.at(self.uv(t, u, v)).0.z.powf(1.0 / 2.2) * self.glow;
            }
        }
        let grey = Vec3::splat(colour.element_sum() / 3.0);
        colour = grey + (colour - grey) * self.bounce;
        Some(Hit {
            far,
            at: from + way * far,
            face,
            normal: n,
            colour: colour.clamp(Vec3::ZERO, Vec3::splat(0.9)),
            glow: colour.max(Vec3::ZERO) * glow,
            leaf,
        })
    }

    /// How much of the sky counts as seen past something `far` away: all of it at the ray's reach.
    fn past(&self, far: f32) -> f32 {
        (far / self.reach).powi(2).min(1.0)
    }

    fn sunny(&self) -> bool {
        self.light.sun.iter().any(|&x| x > 0.0)
    }

    fn mist(&self, far: f32) -> Vec3 {
        self.air * (1.0 - (1.0 - NOOK) * (-far / MIST).exp())
    }

    fn sky(&self, way: Vec3) -> Vec3 {
        let e = &self.light;
        Vec3::from(e.ambient_ground).lerp(Vec3::from(e.ambient_sky), way.y * 0.5 + 0.5) + self.air
    }

    /// Share of the sun, which is towards `to`, a surface gets. A leaf has all of it on the side that
    /// faces the sun and some from behind, and other leaves only dim it: nothing else lets it by.
    fn sunlit(&self, h: &Hit, to: Vec3) -> f32 {
        let facing = h.normal.dot(to);
        let front = facing > 0.0 && h.face.dot(to) > 0.0;
        if !self.sunny() || !(front || h.leaf) {
            return 0.0;
        }
        let mut from = h.at + h.face * 0.01_f32.copysign(h.face.dot(to));
        if !h.leaf {
            return if self.trace(from, to, 1e5, true).is_none() {
                facing
            } else {
                0.0
            };
        }
        let mut share = facing.abs() * if front { 1.0 } else { LEAF_THROUGH };
        for _ in 0..=LEAVES {
            let Some(next) = self.trace(from, to, 1e5, false) else {
                return share;
            };
            if !next.leaf {
                break;
            }
            share *= LEAF_SHADE;
            from = next.at + to * 0.01;
        }
        0.0
    }

    /// The light a matt surface gathers where a ray met it, by one path of up to `bounces` more
    /// surfaces.
    #[must_use]
    pub fn gather(&self, mut h: Hit, bounces: u32, r: &mut Random) -> Vec3 {
        let (mut sum, mut share) = (Vec3::ZERO, Vec3::ONE);
        let sun = Vec3::from(self.light.sun_direction).normalize_or(Vec3::Y);
        for bounce in 0..=bounces {
            let to = (sun + r.ball() * SUN_WIDTH).normalize();
            sum += share * Vec3::from(self.light.sun) * self.sunlit(&h, to);
            // A leaf takes the sky's light from either side.
            if h.leaf && r.unit() < LEAF_THROUGH {
                (h.face, h.normal) = (-h.face, -h.normal);
            }
            let Hit {
                at, face, normal, ..
            } = h;
            let from = at + face * 0.01;
            let way = (normal + r.sphere()).normalize_or(normal);
            if face.dot(way) <= 0.0 {
                break;
            }
            let Some(next) = self.trace(from, way, self.reach, false) else {
                sum += share * self.sky(way);
                break;
            };
            let past = self.past(next.far);
            sum += share * (self.mist(next.far) + next.glow).lerp(self.sky(way), past);
            if bounce == bounces {
                break;
            }
            share *= next.colour * (1.0 - past);
            h = next;
        }
        sum
    }

    /// The light at a point by the way it comes: the sun's, and one path's of the rest.
    fn first(&self, mut h: Hit, bounces: u32, r: &mut Random) -> [(Vec3, Vec3); 2] {
        let sun = Vec3::from(self.light.sun_direction).normalize_or(Vec3::Y);
        let to = (sun + r.ball() * SUN_WIDTH).normalize();
        let lit = Vec3::from(self.light.sun) * self.sunlit(&h, to);
        if h.leaf && r.unit() < LEAF_THROUGH {
            (h.face, h.normal) = (-h.face, -h.normal);
        }
        let from = h.at + h.face * 0.01;
        let mut both = [(lit, sun), (Vec3::ZERO, h.normal)];
        let way = (h.normal + r.sphere()).normalize_or(h.normal);
        if h.face.dot(way) > 0.0 {
            let light = self.trace(from, way, self.reach, false).map_or_else(
                || self.sky(way),
                |x| {
                    let near = self.mist(x.far) + x.glow + x.colour * self.gather(x, bounces, r);
                    near.lerp(self.sky(way), self.past(x.far))
                },
            );
            both[1] = (light, way);
        }
        both
    }

    /// The colour seen along a ray, over `samples` paths.
    pub fn look(&self, from: Vec3, way: Vec3, samples: u32, bounces: u32, r: &mut Random) -> Vec3 {
        let Some(h) = self.trace(from, way, 1e5, false) else {
            return self.sky(way);
        };
        let mut sum = Vec3::ZERO;
        for _ in 0..samples {
            sum += self.gather(h, bounces, r);
        }
        h.glow + h.colour * sum / samples as f32
    }
}

fn normal(o: [i16; 2]) -> Vec3 {
    let p = o.map(|x| f32::from(x) / 32767.0);
    let mut n = Vec3::new(p[0], p[1], 1.0 - p[0].abs() - p[1].abs());
    let t = (-n.z).max(0.0);
    n.x -= t.copysign(n.x);
    n.y -= t.copysign(n.y);
    n.normalize_or(Vec3::Y)
}

/// A small random sequence (xorshift), one a pixel.
pub struct Random(u64);

impl Random {
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// From 0 up to 1.
    pub fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 / (1u64 << 24) as f32
    }

    /// On the unit sphere, evenly.
    pub fn sphere(&mut self) -> Vec3 {
        let y = self.unit() * 2.0 - 1.0;
        let (s, c) = (self.unit() * std::f32::consts::TAU).sin_cos();
        let r = (1.0 - y * y).max(0.0).sqrt();
        Vec3::new(r * c, y, r * s)
    }

    /// In the unit ball.
    pub fn ball(&mut self) -> Vec3 {
        self.sphere() * self.unit().cbrt()
    }
}
