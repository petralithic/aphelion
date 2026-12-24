//! An artist's model made ready for a game surface: checked, skinned like the game's mesh where it
//! brings no weights, given the game's tangents, and put in every vertex layout the game draws the
//! surface with, so its depth, shadow and colour passes meet.

use std::collections::{BTreeMap, BTreeSet};

use aphelion_engine::mesh_regs::{Regs, regs};
use perihelion_mesh::Mesh;

use crate::gltf::{Shape, Skin};

type V = [f32; 3];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V, b: V, k: f32) -> V {
    [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k]
}
fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: V) -> V {
    let l = dot(a, a).sqrt();
    if l > 1e-20 {
        a.map(|x| x / l)
    } else {
        [0.0; 3]
    }
}
const fn xyz(p: [f32; 4]) -> V {
    [p[0], p[1], p[2]]
}

/// The game's 16-bit indices reach this many vertices.
pub const MAX_VERTICES: usize = 1 << 16;

/// The game's surface: every dumped layout of it, and the fullest one's registers.
pub struct Surface<'a> {
    layouts: Vec<&'a Mesh>,
    full: &'a Mesh,
    regs: Regs,
}

/// A box's middle and diagonal.
fn bounds(p: impl Iterator<Item = V>) -> (V, f32) {
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in p {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let d = sub(hi, lo);
    (add(lo, d, 0.5), dot(d, d).sqrt())
}

/// The point of triangle `t` nearest `p`, as weights of its corners.
fn nearest(p: V, t: [V; 3]) -> [f32; 3] {
    let (ab, ac, ap) = (sub(t[1], t[0]), sub(t[2], t[0]), sub(p, t[0]));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return [1.0, 0.0, 0.0];
    }
    let bp = sub(p, t[1]);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return [0.0, 1.0, 0.0];
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return [1.0 - v, v, 0.0];
    }
    let cp = sub(p, t[2]);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return [0.0, 0.0, 1.0];
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return [1.0 - w, 0.0, w];
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 >= d3 && d5 >= d6 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return [0.0, 1.0 - w, w];
    }
    let k = 1.0 / (va + vb + vc);
    [1.0 - (vb + vc) * k, vb * k, vc * k]
}

/// How the game's mesh keeps its tangents, learned from the mesh: which way of the texture each
/// tangent register runs, and whether the position's w is the handedness.
struct Tangents {
    /// Register slot, along v rather than u, and its sign.
    along: Vec<(usize, bool, f32)>,
    /// The handedness: its size, and its sign where the texture isn't mirrored.
    hand: Option<f32>,
}

/// Each vertex's texture directions (u, v) on the surface, summed over its triangles.
fn texture_axes(
    n: usize,
    pos: &dyn Fn(usize) -> V,
    uv: &dyn Fn(usize) -> [f32; 2],
    idx: &[u32],
) -> Vec<[V; 2]> {
    let mut o = vec![[[0.0; 3]; 2]; n];
    for t in idx.as_chunks::<3>().0 {
        let v = t.map(|i| i as usize);
        let (p, q) = (v.map(pos), v.map(uv));
        let (e1, e2) = (sub(p[1], p[0]), sub(p[2], p[0]));
        let (a, b) = (q[1][0] - q[0][0], q[1][1] - q[0][1]);
        let (c, d) = (q[2][0] - q[0][0], q[2][1] - q[0][1]);
        let det = a * d - b * c;
        if det.abs() < 1e-12 {
            continue;
        }
        let area = dot(cross(e1, e2), cross(e1, e2)).sqrt();
        let tu = unit(add(e1.map(|x| x * d), e2, -b).map(|x| x / det));
        let tv = unit(add(e2.map(|x| x * a), e1, -c).map(|x| x / det));
        for i in v {
            o[i][0] = add(o[i][0], tu, area);
            o[i][1] = add(o[i][1], tv, area);
        }
    }
    o
}

/// Which way round u, v and the normal go: 1, or -1 where the texture is mirrored.
fn handed(axes: [V; 2], n: V) -> f32 {
    if dot(cross(axes[0], axes[1]), n) < 0.0 {
        -1.0
    } else {
        1.0
    }
}

fn learn(m: &Mesh, r: &Regs) -> Tangents {
    let none = Tangents {
        along: vec![],
        hand: None,
    };
    let (Some(ns), Some(ts)) = (r.normal, r.texcoord) else {
        return none;
    };
    let n = m.vertex_count();
    let axes = texture_axes(
        n,
        &|v| xyz(m.get(v, r.position)),
        &|v| [m.get(v, ts)[0], m.get(v, ts)[1]],
        &m.indices,
    );
    let mean = |f: &dyn Fn(usize) -> f32| (0..n).map(f).sum::<f32>() / n.max(1) as f32;
    let mut along = Vec::new();
    for &s in &r.tangents {
        for v_axis in [false, true] {
            let a = mean(&|v| dot(unit(xyz(m.get(v, s))), unit(axes[v][usize::from(v_axis)])));
            if a.abs() > 0.7 {
                along.push((s, v_axis, a.signum()));
                break;
            }
        }
    }
    // The position's w: one size, two signs that follow the handedness.
    let w = |v: usize| m.get(v, r.position)[3];
    let size = w(0).abs();
    let one_size = size > 0.0 && (0..n).all(|v| (w(v).abs() - size).abs() < size * 1e-3);
    let agree = mean(&|v| w(v).signum() * handed(axes[v], xyz(m.get(v, ns))));
    Tangents {
        along,
        hand: (one_size && agree.abs() > 0.8).then(|| size * agree.signum()),
    }
}

impl<'a> Surface<'a> {
    pub fn new(layouts: Vec<&'a Mesh>) -> Self {
        let full = layouts
            .iter()
            .copied()
            .max_by_key(|m| (regs(m).normal.is_some(), m.attrs.len()))
            .expect("a surface has a layout");
        Self {
            layouts,
            full,
            regs: regs(full),
        }
    }

    fn bones(&self) -> BTreeSet<u16> {
        let (Some(b), Some(w)) = (self.regs.bones, self.regs.weights) else {
            return BTreeSet::new();
        };
        (0..self.full.vertex_count())
            .flat_map(|v| {
                let (b, w) = (self.full.get(v, b), self.full.get(v, w));
                (0..4)
                    .filter(move |&k| w[k] > 0.0)
                    .map(move |k| b[k] as u16)
            })
            .collect()
    }

    /// The most bones one of the game's vertices has: its vertex program may read no more.
    fn most_bones(&self) -> usize {
        self.regs.weights.map_or(0, |w| {
            (0..self.full.vertex_count())
                .map(|v| self.full.get(v, w).iter().filter(|&&x| x > 0.0).count())
                .max()
                .unwrap_or(0)
        })
    }

    /// The game's mesh as an artist's starting point.
    pub fn template(&self) -> Shape {
        let (m, r) = (self.full, &self.regs);
        let all = 0..m.vertex_count();
        Shape {
            positions: all.clone().map(|v| xyz(m.get(v, r.position))).collect(),
            normals: all
                .clone()
                .map(|v| r.normal.map_or([0.0, 1.0, 0.0], |s| unit(xyz(m.get(v, s)))))
                .collect(),
            uvs: r.texcoord.map_or_else(Vec::new, |s| {
                all.clone()
                    .map(|v| [m.get(v, s)[0], m.get(v, s)[1]])
                    .collect()
            }),
            skin: r.bones.zip(r.weights).map(|(b, w)| {
                all.map(|v| (m.get(v, b).map(|x| x as u16), m.get(v, w)))
                    .collect()
            }),
            indices: m.indices.clone(),
        }
    }

    /// The share of the model's points that are the game's own, unmoved.
    pub fn copied(&self, s: &Shape) -> f32 {
        let key = |p: V| p.map(|x| (x * 8.0).round() as i64);
        let own: BTreeSet<_> = (0..self.full.vertex_count())
            .map(|v| key(xyz(self.full.get(v, self.regs.position))))
            .collect();
        s.positions
            .iter()
            .filter(|&&p| own.contains(&key(p)))
            .count() as f32
            / s.positions.len().max(1) as f32
    }

    /// What's wrong with a model for this surface, each with what to do about it.
    pub fn problems(&self, s: &Shape) -> Vec<String> {
        let mut out = Vec::new();
        let n = s.positions.len();
        if n == 0 || s.indices.is_empty() {
            return vec!["no triangles".into()];
        }
        if s.positions
            .iter()
            .chain(&s.normals)
            .flatten()
            .chain(s.uvs.iter().flatten())
            .any(|x| !x.is_finite())
        {
            return vec!["numbers that aren't finite in its positions, normals or UVs".into()];
        }
        if n > MAX_VERTICES {
            out.push(format!("{n} vertices: the game's indices reach {MAX_VERTICES} (UV seams and hard edges count twice)"));
        }
        if self.regs.normal.is_some() && s.normals.len() != n {
            out.push("no normals: export with Normals on".into());
        }
        if self.regs.texcoord.is_some() && s.uvs.len() != n {
            out.push("no UV map, and the game's surface is textured".into());
        }
        let game = bounds(
            (0..self.full.vertex_count()).map(|v| xyz(self.full.get(v, self.regs.position))),
        );
        let own = bounds(s.positions.iter().copied());
        let ratio = own.1 / game.1.max(1e-20);
        if (0.5..=2.0).contains(&ratio) {
            let d = sub(own.0, game.0);
            let off = dot(d, d).sqrt() / game.1;
            if off > 0.5 {
                out.push(format!("place: its middle is {off:.1} times the surface's size away from the game's. Keep the template's origin and apply transforms before exporting"));
            }
        } else {
            out.push(format!(
                "scale: it is {ratio:.3} times the size of the game's surface ({:.1} across, the game's {:.1}). Model over the template at scale 1 and apply transforms before exporting",
                own.1, game.1
            ));
        }
        if let Some(skin) = &s.skin {
            let bones = self.bones();
            let used: BTreeSet<u16> = skin
                .iter()
                .flat_map(|(b, w)| (0..4).filter(|&k| w[k] > 0.0).map(|k| b[k]))
                .collect();
            let list =
                |b: &BTreeSet<u16>| b.iter().map(u16::to_string).collect::<Vec<_>>().join(", ");
            let extra: BTreeSet<u16> = used.difference(&bones).copied().collect();
            if bones.is_empty() {
                out.push("rig: it has bones, and the game moves this surface as one piece. Export it without a skin".into());
            } else if !extra.is_empty() {
                out.push(format!(
                    "rig: bones {} aren't this surface's (it has {}). Use the template's armature",
                    list(&extra),
                    list(&bones)
                ));
            }
            if skin.len() != n {
                out.push("rig: some of it has no weights".into());
            } else if let Some(v) = skin
                .iter()
                .position(|(_, w)| (w.iter().sum::<f32>() - 1.0).abs() > 0.05)
            {
                out.push(format!("rig: vertex {v}'s weights don't add up to one. Normalise all weights before exporting"));
            }
        }
        out
    }

    /// The bones and weights of the nearest places on the game's mesh.
    fn borrow_skin(&self, s: &Shape) -> Option<Vec<Skin>> {
        let (b, w) = (self.regs.bones?, self.regs.weights?);
        let m = self.full;
        let tris: Vec<([usize; 3], [V; 3])> = m
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| t.map(|i| i as usize))
            .map(|t| (t, t.map(|v| xyz(m.get(v, self.regs.position)))))
            .collect();
        let most = self.most_bones();
        Some(
            s.positions
                .iter()
                .map(|&p| {
                    let mut best = (f32::MAX, [0; 3], [1.0, 0.0, 0.0]);
                    for (t, q) in &tris {
                        let k = nearest(p, *q);
                        let at = add(add(q[0].map(|x| x * k[0]), q[1], k[1]), q[2], k[2]);
                        let d = sub(p, at);
                        if dot(d, d) < best.0 {
                            best = (dot(d, d), *t, k);
                        }
                    }
                    let mut sum: BTreeMap<u16, f32> = BTreeMap::new();
                    for (&v, k) in best.1.iter().zip(best.2) {
                        let (b, w) = (m.get(v, b), m.get(v, w));
                        for i in 0..4 {
                            *sum.entry(b[i] as u16).or_default() += w[i] * k;
                        }
                    }
                    heaviest(sum, most)
                })
                .collect(),
        )
    }

    /// `s` in each of the surface's layouts, every one with the same points and triangles.
    pub fn encode(&self, s: &Shape) -> Vec<Mesh> {
        let most = self.most_bones();
        let skin = s.skin.as_ref().map_or_else(
            || self.borrow_skin(s),
            |k| {
                Some(
                    k.iter()
                        .map(|(b, w)| {
                            let mut sum = BTreeMap::new();
                            for i in 0..4 {
                                *sum.entry(b[i]).or_default() += w[i];
                            }
                            heaviest(sum, most)
                        })
                        .collect(),
                )
            },
        );
        let tangents = learn(self.full, &self.regs);
        let n = s.positions.len();
        let axes = if s.uvs.len() == n {
            texture_axes(n, &|v| s.positions[v], &|v| s.uvs[v], &s.indices)
        } else {
            vec![[[0.0; 3]; 2]; n]
        };
        // The game winds its triangles one way against its normals, and the pipeline culls by it.
        let facing = |m: &dyn Fn(usize) -> (V, V), idx: &[u32]| {
            idx.as_chunks::<3>()
                .0
                .iter()
                .map(|t| {
                    let v = t.map(|i| m(i as usize));
                    dot(cross(sub(v[1].0, v[0].0), sub(v[2].0, v[0].0)), v[0].1)
                })
                .sum::<f32>()
        };
        let mut indices = s.indices.clone();
        if let Some(ns) = self.regs.normal {
            let game = facing(
                &|v| {
                    (
                        xyz(self.full.get(v, self.regs.position)),
                        xyz(self.full.get(v, ns)),
                    )
                },
                &self.full.indices,
            );
            let own = facing(&|v| (s.positions[v], s.normals[v]), &s.indices);
            if (game < 0.0) != (own < 0.0) {
                for t in indices.as_chunks_mut::<3>().0 {
                    t.swap(1, 2);
                }
            }
        }
        self.layouts
            .iter()
            .map(|m| {
                let r = regs(m);
                let mut verts = Vec::with_capacity(n * m.attrs.len());
                // Values an artist can't give come from the game's first vertex.
                let like = |s: usize| m.get(0, s);
                let slot = |full: usize| m.slot(self.full.attrs[full]);
                for v in 0..n {
                    let nrm = s.normals.get(v).copied().unwrap_or([0.0, 1.0, 0.0]);
                    for a in 0..m.attrs.len() {
                        let old = like(a);
                        let l = dot(xyz(old), xyz(old)).sqrt();
                        verts.push(if a == r.position {
                            let w = tangents.hand.map_or(old[3], |h| h * handed(axes[v], nrm));
                            let p = s.positions[v];
                            [p[0], p[1], p[2], w]
                        } else if Some(a) == r.normal {
                            let q = nrm.map(|x| x * l);
                            [q[0], q[1], q[2], old[3]]
                        } else if Some(a) == r.texcoord {
                            [s.uvs[v][0], s.uvs[v][1], old[2], old[3]]
                        } else if let (true, Some(k)) = (Some(a) == r.bones, &skin) {
                            k[v].0.map(f32::from)
                        } else if let (true, Some(k)) = (Some(a) == r.weights, &skin) {
                            k[v].1
                        } else if let Some(&(_, along_v, sign)) =
                            tangents.along.iter().find(|t| slot(t.0) == Some(a))
                        {
                            let t = axes[v][usize::from(along_v)].map(|x| x * sign);
                            let t = unit(add(t, nrm, -dot(t, nrm))).map(|x| x * l);
                            [t[0], t[1], t[2], old[3]]
                        } else {
                            old
                        });
                    }
                }
                Mesh {
                    attrs: m.attrs.clone(),
                    verts,
                    indices: indices.clone(),
                }
            })
            .collect()
    }
}

/// The `most` heaviest of a vertex's bones, adding up to one; ties go to the lower number.
fn heaviest(sum: BTreeMap<u16, f32>, most: usize) -> Skin {
    let mut all: Vec<(u16, f32)> = sum.into_iter().filter(|x| x.1 > 0.0).collect();
    all.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    all.truncate(most.clamp(1, 4));
    let total: f32 = all.iter().map(|x| x.1).sum();
    let mut o = ([0; 4], [0.0; 4]);
    for (k, (b, w)) in all.iter().enumerate() {
        o.0[k] = *b;
        o.1[k] = w / total;
    }
    o
}

/// `s` with about `share` of its triangles, keeping its outline, seams and vertices.
pub fn coarser(s: &Shape, share: f32) -> Option<Vec<u32>> {
    let bytes: Vec<u8> = s
        .positions
        .iter()
        .flatten()
        .flat_map(|x| x.to_ne_bytes())
        .collect();
    let v = meshopt::VertexDataAdapter::new(&bytes, 12, 0).ok()?;
    let target = (s.indices.len() as f32 * share) as usize / 3 * 3;
    let out = meshopt::simplify(
        &s.indices,
        &v,
        target,
        0.05,
        meshopt::SimplifyOptions::None,
        None,
    );
    (!out.is_empty() && out.len() < s.indices.len()).then_some(out)
}
