//! New light for what has no lightmap: props and pieces of buildings carry a packed word of light
//! a vertex, small plants a byte of brightness ([`Scene::colours`]).

use crate::bake::LEAN;
use crate::{Hit, Random, World, normal};
use aphelion_scene::scene::{Kind, NONE, Surface};
use glam::{Mat3, Vec2, Vec3};
use rayon::prelude::*;

const LUMINANCE: Vec3 = Vec3::new(0.2126, 0.7152, 0.0722);

/// An instance's light as the level has it and as it is traced, as the game stores it.
pub struct Corners {
    pub plant: bool,
    pub old: Vec<u8>,
    pub new: Vec<u8>,
    /// Mean brightness of both.
    pub before: f32,
    pub after: f32,
    /// The light traced on each vertex and the way it comes from, where a triangle uses it.
    lit: Vec<Option<(Vec3, Vec3)>>,
    /// The brightness a full word or byte stands for.
    full: f32,
}

impl Corners {
    /// Stores the traced light, `more` times as bright.
    fn store(&mut self, more: f32) {
        let size = if self.plant { 1 } else { 4 };
        self.after = 0.0;
        for ((lit, old), new) in self
            .lit
            .iter()
            .zip(self.old.chunks_exact(size))
            .zip(self.new.chunks_exact_mut(size))
        {
            match (lit, self.plant) {
                (None, _) => new.copy_from_slice(old),
                (Some((l, _)), true) => {
                    let share = l.dot(LUMINANCE) * more / self.full;
                    new[0] = (share * 255.0).round().min(255.0) as u8;
                }
                (Some((l, d)), false) => {
                    new.copy_from_slice(&word(*l * more, *d, self.full).to_be_bytes());
                }
            }
            self.after += brightness(new, self.full);
        }
        self.after /= self.lit.len().max(1) as f32;
    }
}

/// The brightness of a plant's byte or a prop's word.
fn brightness(stored: &[u8], full: f32) -> f32 {
    full * match stored {
        [byte] => f32::from(*byte) / 255.0,
        word => f32::from(word[1] & 63) / 64.0,
    }
}

/// Puts the middle prop and the middle plant at the brightness the level had them.
///
/// The lightmaps' shade is put there too: the artists kept both darker than the ground they stand
/// on. Returns how much each was changed.
pub fn settle(all: &mut [Corners]) -> [f32; 2] {
    [false, true].map(|plant| {
        let mut less: Vec<f32> = all
            .iter()
            .filter(|c| c.plant == plant && c.after > 1e-3)
            .map(|c| c.before / c.after)
            .collect();
        less.sort_by(f32::total_cmp);
        let less = less.get(less.len() / 2).copied().unwrap_or(1.0);
        all.iter_mut()
            .filter(|c| c.plant == plant)
            .for_each(|c| c.store(less));
        less
    })
}

/// The game's word for light `l` on a vertex, mostly from `d` over the surface, where a full
/// one stands for `gain`.
fn word(l: Vec3, d: Vec3, gain: f32) -> u32 {
    let bright = l.dot(LUMINANCE).max(1e-6);
    let five = |x: f32| x.mul_add(16.0, 16.0).round().clamp(0.0, 31.0) as u32;
    let share = |x: f32| ((x / bright).clamp(0.0, 1.0).sqrt() * 255.0).round() as u32;
    let much = (bright / gain * 64.0).round().min(63.0) as u32;
    let (r, g) = (share(l.x * LUMINANCE.x), share(l.y * LUMINANCE.y));
    five(d.x) << 27 | five(d.y) << 22 | much << 16 | r << 8 | g
}

impl World<'_> {
    /// Traces the light of every instance that has it by the vertex.
    #[must_use]
    pub fn corners(&self, samples: u32, bounces: u32) -> Vec<Corners> {
        let all = 0..self.scene.instances.len();
        all.into_par_iter()
            .filter_map(|k| self.corners_of(k, samples, bounces))
            .collect()
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one pass over a mesh, then its packing"
    )]
    fn corners_of(&self, k: usize, samples: u32, bounces: u32) -> Option<Corners> {
        let s = self.scene;
        let i = &s.instances[k];
        let model = &s.models[i.model as usize];
        let plant = model.kind == Kind::Shrub;
        if i.colours == NONE || !(plant || model.kind == Kind::Tie) {
            return None;
        }
        let rows = i.transform.map(|r| Vec3::new(r[0], r[1], r[2]));
        let turn = Mat3::from_cols(rows[0], rows[1], rows[2]).transpose();
        if turn.determinant().abs() < 1e-12 {
            return None;
        }
        let under = turn.inverse().transpose();
        let move_by = Vec3::from(i.transform.map(|r| r[3]));
        let mut r = Random::new((k as u64) << 24);
        // Light and where it comes from, over the surface, and how many paths they are of.
        let mut lit: Vec<(Vec3, Vec3, u32)> = Vec::new();
        for mesh in &s.meshes[model.first_mesh as usize..][..model.meshes as usize] {
            if mesh.lightmapped && i.lightmaps[0] != NONE {
                continue;
            }
            let leaf = mesh.material != NONE
                && s.materials[mesh.material as usize].surface == Surface::Leaf;
            for t in s.indices[mesh.first_index as usize..][..mesh.indices as usize]
                .as_chunks::<3>()
                .0
            {
                let v = t.map(|k| &s.vertices[(k + mesh.first_vertex) as usize]);
                let p = v.map(|v| turn * Vec3::from(v.position) + move_by);
                let normals = v.map(|v| (under * normal(v.normal)).normalize_or(Vec3::Y));
                let mut face = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or(normals[0]);
                if face.dot(normals[0] + normals[1] + normals[2]) < 0.0 {
                    face = -face;
                }
                let middle = (p[0] + p[1] + p[2]) / 3.0;
                for c in 0..3 {
                    // A little into the triangle: corners often lie inside the next thing along.
                    let mut hit = Hit {
                        far: 0.0,
                        at: p[c].lerp(middle, 0.15),
                        face,
                        normal: normals[c],
                        colour: Vec3::ONE,
                        glow: Vec3::ZERO,
                        leaf,
                    };
                    if plant {
                        // Blades are lit as the ground they stand on, from just over it.
                        (hit.face, hit.normal, hit.leaf) = (Vec3::Y, Vec3::Y, false);
                        hit.at.y += 0.15;
                    }
                    let n = hit.normal;
                    let tangent = turn * normal(v[c].tangent);
                    let tangent =
                        (tangent - n * n.dot(tangent)).normalize_or(n.any_orthonormal_vector());
                    let hand = if v[c].baked >> 31 == 0 { 1.0 } else { -1.0 };
                    let side = n.cross(tangent) * hand;
                    let at = (v[c].baked & 0x00FF_FFFF) as usize;
                    if at >= lit.len() {
                        lit.resize(at + 1, (Vec3::ZERO, Vec3::ZERO, 0));
                    }
                    // Vertices are shared, so each triangle adds a few paths.
                    for _ in 0..samples {
                        for (light, way) in self.first(hit, bounces, &mut r) {
                            lit[at].0 += light;
                            let way = way * light.dot(LUMINANCE);
                            lit[at].1 += Vec3::new(way.dot(tangent), way.dot(side), way.dot(n));
                        }
                        lit[at].2 += 1;
                    }
                }
            }
        }
        let had = s
            .colours
            .get(i.colours as usize..i.colours as usize + lit.len())?;
        let full = if plant {
            Vec3::from(i.light).dot(LUMINANCE)
        } else {
            i.gains[1]
        }
        .max(1e-3);
        let old: Vec<u8> = if plant {
            had.iter().map(|&w| w as u8).collect()
        } else {
            had.iter().flat_map(|w| w.to_be_bytes()).collect()
        };
        let size = if plant { 1 } else { 4 };
        let sum: f32 = old.chunks_exact(size).map(|o| brightness(o, full)).sum();
        let lit = lit
            .into_iter()
            .map(|(light, way, n)| {
                // Halfway to where it comes from: the light is spread, not one lamp.
                let mut d = (way.normalize_or(Vec3::Z) + Vec3::Z).normalize_or(Vec3::Z);
                if d.z < LEAN {
                    let flat = Vec2::new(d.x, d.y).normalize_or_zero();
                    d = (flat * LEAN.mul_add(-LEAN, 1.0).sqrt()).extend(LEAN);
                }
                (n > 0).then(|| (light / n as f32, d))
            })
            .collect();
        let mut out = Corners {
            plant,
            new: old.clone(),
            before: sum / had.len().max(1) as f32,
            old,
            after: 0.0,
            lit,
            full,
        };
        out.store(1.0);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_keeps_its_light() {
        let l = Vec3::new(3.0, 2.0, 1.0);
        let w = word(l, Vec3::Z, 8.0);
        assert_eq!((w >> 27, w >> 22 & 31), (16, 16));
        let root = |s: u32| ((w >> s & 255) as f32 / 255.0).powi(2);
        let (r, g) = (root(8), root(0));
        let bright = (w >> 16 & 63) as f32 / 64.0 * 8.0;
        let back = Vec3::new(r, g, 1.0 - r - g) / LUMINANCE * bright;
        assert!(back.distance(l) < 0.2, "{back}");
    }

    #[test]
    fn the_middle_prop_goes_back_to_its_old_brightness() {
        let prop = |light: f32| {
            let mut c = Corners {
                plant: false,
                old: word(Vec3::splat(1.0), Vec3::Z, 4.0).to_be_bytes().to_vec(),
                new: vec![0; 4],
                before: 1.0,
                after: 0.0,
                lit: vec![Some((Vec3::splat(light), Vec3::Z))],
                full: 4.0,
            };
            c.store(1.0);
            c
        };
        let mut all = [prop(1.0), prop(2.0), prop(3.0)];
        assert!((settle(&mut all)[0] - 0.5).abs() < 0.02);
        assert_eq!(all[1].new, all[1].old);
        assert!(all[0].after < 0.6 && all[2].after > 1.4);
    }
}
