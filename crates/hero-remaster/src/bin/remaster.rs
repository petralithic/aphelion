//! remaster MESH_DIR TEX.cfg OUT.png [--w N --h N --spp N --yaw DEG --face --strands N --levels N --orig --gap UNITS]
//!
//! TEX.cfg has a line per part, `KEY TEXTURE MASK|- fur|cloth ROUGH`. The first line must be the
//! head and the second the ears; the masks of those two are not read. `--gap` is the widest gap
//! welded shut, in scene units.
//!
//! Repairs a dumped character in place: welds its shells into one surface, closes the small gaps
//! between open edges, refines across the old seams with the volume kept, then grows fur whose
//! colour comes from the character's own texture. Reads the player's dump; writes pictures only.
use glam::{Vec2, Vec3, vec3};
use hero_remaster::{Tex, load_glb, load_tex, rt::*};
use rayon::prelude::*;
use std::collections::HashMap;
use std::f32::consts::PI;

/// Game units to scene units (he stands about 1.5 tall).
const S: f32 = 1e-4;

struct Skin {
    tex: Tex,
    mask: Option<Tex>,
    fur: bool,
    rough: f32,
}
#[derive(Clone, Copy)]
struct Face {
    v: [u32; 3],
    uv: [Vec2; 3],
    n: [Vec3; 3],
    skin: u16,
}
struct Body {
    pos: Vec<Vec3>,
    face: Vec<Face>,
}

fn key(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}
fn normal(p: &[Vec3], v: [u32; 3]) -> Vec3 {
    let [a, b, c] = v.map(|i| p[i as usize]);
    (b - a).cross(c - a)
}

/// Welds equal positions across every part, then pulls open edges of different parts together
/// where they face each other over less than `gap`.
fn weld(parts: &[(hero_remaster::Mesh, u16)], gap: f32) -> Body {
    let mut id: HashMap<[i32; 3], u32> = HashMap::new();
    let (mut pos, mut owner) = (Vec::<Vec3>::new(), Vec::<usize>::new());
    let mut face = vec![];
    for (pi, (m, skin)) in parts.iter().enumerate() {
        let map: Vec<u32> = m
            .pos
            .iter()
            .map(|v| {
                *id.entry(v.round().as_ivec3().to_array())
                    .or_insert_with(|| {
                        pos.push(*v * S);
                        owner.push(pi);
                        pos.len() as u32 - 1
                    })
            })
            .collect();
        for t in &m.tri {
            let v = t.map(|i| map[i as usize]);
            if v[0] == v[1] || v[1] == v[2] || v[0] == v[2] {
                continue;
            }
            face.push(Face {
                v,
                uv: t.map(|i| m.uv[i as usize]),
                n: t.map(|i| m.nor[i as usize].normalize_or(Vec3::Y)),
                skin: *skin,
            });
        }
    }
    let shells = pos.len();
    let mut count: HashMap<(u32, u32), u32> = HashMap::new();
    for f in &face {
        for k in 0..3 {
            *count.entry(key(f.v[k], f.v[(k + 1) % 3])).or_default() += 1;
        }
    }
    let mut open: Vec<u32> = count
        .iter()
        .filter(|e| *e.1 == 1)
        .flat_map(|e| [e.0.0, e.0.1])
        .collect();
    open.sort_unstable();
    open.dedup();
    let near = |i: u32| {
        open.iter()
            .filter(|j| owner[**j as usize] != owner[i as usize])
            .map(|j| (pos[*j as usize].distance(pos[i as usize]), *j))
            .min_by(|a, b| a.0.total_cmp(&b.0))
    };
    let mut to: Vec<u32> = (0..pos.len() as u32).collect();
    let mut pulled = vec![];
    for &i in &open {
        if let Some((d, j)) = near(i)
            && d < gap
            && near(j).is_some_and(|b| b.1 == i)
            && i < j
        {
            pulled.push((i, j));
        }
    }
    for (i, j) in &pulled {
        let mid = (pos[*i as usize] + pos[*j as usize]) * 0.5;
        pos[*i as usize] = mid;
        pos[*j as usize] = mid;
        to[*j as usize] = *i;
    }
    for f in &mut face {
        f.v = f.v.map(|i| to[i as usize]);
    }
    face.retain(|f| f.v[0] != f.v[1] && f.v[1] != f.v[2] && f.v[0] != f.v[2]);
    println!(
        "welded into {shells} points; {} gap points closed; {} edge points still open",
        pulled.len(),
        open.len() - 2 * pulled.len()
    );
    Body { pos, face }
}

/// Closes the skull: the head's largest open loop (brow to nape) is carried over the back of the
/// head on a dome whose radius runs from the rim's own to their mean, so it continues the curve.
fn fill_skull(b: &mut Body, head: u16) {
    let mut open: HashMap<(u32, u32), (u32, usize, usize)> = HashMap::new();
    for (fi, f) in b.face.iter().enumerate().filter(|(_, f)| f.skin == head) {
        for k in 0..3 {
            open.entry(key(f.v[k], f.v[(k + 1) % 3]))
                .or_insert((0, fi, k))
                .0 += 1;
        }
    }
    let next: HashMap<u32, (u32, [Vec2; 2])> = open
        .values()
        .filter(|e| e.0 == 1)
        .map(|e| {
            let f = &b.face[e.1];
            (
                f.v[e.2],
                (f.v[(e.2 + 1) % 3], [f.uv[e.2], f.uv[(e.2 + 1) % 3]]),
            )
        })
        .collect();
    let mut start: Vec<u32> = next.keys().copied().collect();
    start.sort_unstable();
    let mut best: Vec<(u32, [Vec2; 2])> = vec![];
    for s in start {
        let (mut l, mut c) = (vec![], s);
        while let Some((n, uv)) = next.get(&c)
            && l.len() < 400
        {
            l.push((c, *uv));
            c = *n;
            if c == s {
                break;
            }
        }
        if c == s && l.len() > best.len() {
            best = l;
        }
    }
    let n = best.len();
    let core = vec3(0.0, 1.36, 0.0);
    let rim: Vec<Vec3> = best.iter().map(|v| b.pos[v.0 as usize] - core).collect();
    // The loop's own axis, pointing away from the face.
    let mut pole = (0..n)
        .map(|i| rim[i].cross(rim[(i + 1) % n]))
        .sum::<Vec3>()
        .normalize();
    if pole.z > 0.0 {
        pole = -pole;
    }
    let mean = rim.iter().map(|r| r.length()).sum::<f32>() / n as f32 * 0.95;
    const RINGS: usize = 9;
    let mut prev: Vec<u32> = best.iter().map(|v| v.0).collect();
    for k in 1..RINGS {
        let t = k as f32 / RINGS as f32;
        let ring: Vec<u32> = rim
            .iter()
            .map(|r| {
                let dir = r.normalize();
                let ang = dir.dot(pole).clamp(-1.0, 1.0).acos();
                let d = (dir * ((1.0 - t) * ang).sin() + pole * (t * ang).sin()) / ang.sin();
                b.pos.push(
                    core + d.normalize() * (r.length() + (mean - r.length()) * ss(0.0, 0.8, t)),
                );
                b.pos.len() as u32 - 1
            })
            .collect();
        for i in 0..n {
            let j = (i + 1) % n;
            // Both ends from the same rim edge, so colour never blends across a texture seam.
            let [ui, uj] = best[i].1;
            b.face.push(Face {
                v: [prev[j], prev[i], ring[i]],
                uv: [uj, ui, ui],
                n: [Vec3::Y; 3],
                skin: head,
            });
            b.face.push(Face {
                v: [prev[j], ring[i], ring[j]],
                uv: [uj, ui, uj],
                n: [Vec3::Y; 3],
                skin: head,
            });
        }
        prev = ring;
    }
    b.pos.push(core + pole * mean);
    let tip = b.pos.len() as u32 - 1;
    for i in 0..n {
        let j = (i + 1) % n;
        b.face.push(Face {
            v: [prev[j], prev[i], tip],
            uv: [best[i].1[1], best[i].1[0], best[i].1[0]],
            n: [Vec3::Y; 3],
            skin: head,
        });
    }
    println!("skull closed over a {n}-edge opening");
}

/// Roots each ear: its open base ring is carried down into the head through two flared rings.
fn root_ears(b: &mut Body, ears: u16) {
    let mut open: HashMap<(u32, u32), (u32, usize, usize)> = HashMap::new();
    for (fi, f) in b.face.iter().enumerate() {
        for k in 0..3 {
            open.entry(key(f.v[k], f.v[(k + 1) % 3]))
                .or_insert((0, fi, k))
                .0 += 1;
        }
    }
    let mut rim: Vec<(usize, usize)> = open
        .values()
        .filter(|e| e.0 == 1)
        .map(|e| (e.1, e.2))
        .filter(|(f, k)| b.face[*f].skin == ears && b.pos[b.face[*f].v[*k] as usize].y > 1.0)
        .collect();
    rim.sort_unstable();
    let core = vec3(0.0, 1.33, 0.02);
    for side in [-1.0f32, 1.0] {
        let es: Vec<_> = rim
            .iter()
            .copied()
            .filter(|(f, k)| b.pos[b.face[*f].v[*k] as usize].x * side > 0.0)
            .collect();
        if es.is_empty() {
            continue;
        }
        let c = es
            .iter()
            .map(|(f, k)| b.pos[b.face[*f].v[*k] as usize])
            .sum::<Vec3>()
            / es.len() as f32;
        let down = (core - c).normalize();
        let mut made: HashMap<u32, [u32; 2]> = HashMap::new();
        for (f, k) in &es {
            let f = b.face[*f];
            let (i, j) = (*k, (*k + 1) % 3);
            for v in [f.v[i], f.v[j]] {
                if let std::collections::hash_map::Entry::Vacant(e) = made.entry(v) {
                    let p = b.pos[v as usize];
                    let n = b.pos.len() as u32;
                    b.pos.push(p + down * 0.028 + (p - c) * 0.06);
                    b.pos.push(p + down * 0.075 + (p - c) * 0.22);
                    e.insert([n, n + 1]);
                }
            }
            let (p, q) = (made[&f.v[i]], made[&f.v[j]]);
            let mut add = |v: [u32; 3], uv: [Vec2; 3]| {
                b.face.push(Face {
                    v,
                    uv,
                    n: [Vec3::Y; 3],
                    skin: f.skin,
                })
            };
            let (ui, uj) = (f.uv[i], f.uv[j]);
            add([f.v[j], f.v[i], p[0]], [uj, ui, ui]);
            add([f.v[j], p[0], q[0]], [uj, ui, uj]);
            add([q[0], p[0], p[1]], [uj, ui, ui]);
            add([q[0], p[1], q[1]], [uj, ui, uj]);
        }
        println!(
            "ear on side {side}: {} rim edges rooted in the head",
            es.len()
        );
    }
}

/// One level of Loop subdivision that hands back the volume plain Loop would shave off.
fn refine(b: &Body, skins: &[Skin], hard: f32) -> Body {
    let mut edge: HashMap<(u32, u32), Vec<(u32, u32)>> = HashMap::new();
    for (fi, f) in b.face.iter().enumerate() {
        for k in 0..3 {
            edge.entry(key(f.v[k], f.v[(k + 1) % 3]))
                .or_default()
                .push((fi as u32, f.v[(k + 2) % 3]));
        }
    }
    let crease = |fs: &Vec<(u32, u32)>| {
        if fs.len() != 2 {
            return true;
        }
        let (a, c) = (&b.face[fs[0].0 as usize], &b.face[fs[1].0 as usize]);
        if skins[a.skin as usize].fur && skins[c.skin as usize].fur {
            return false;
        }
        normal(&b.pos, a.v)
            .normalize_or_zero()
            .dot(normal(&b.pos, c.v).normalize_or_zero())
            < hard.to_radians().cos()
    };
    let n = b.pos.len();
    let (mut sum, mut deg, mut csum, mut cdeg) = (
        vec![Vec3::ZERO; n],
        vec![0u32; n],
        vec![Vec3::ZERO; n],
        vec![0u32; n],
    );
    let mut keys: Vec<(u32, u32)> = edge.keys().copied().collect();
    keys.sort_unstable();
    let mut mid = HashMap::with_capacity(keys.len());
    let mut pos = b.pos.clone();
    let mut ends = vec![];
    for e in keys {
        let fs = &edge[&e];
        let (p, q) = (b.pos[e.0 as usize], b.pos[e.1 as usize]);
        let c = crease(fs);
        for (x, y) in [(e.0 as usize, q), (e.1 as usize, p)] {
            sum[x] += y;
            deg[x] += 1;
            if c {
                csum[x] += y;
                cdeg[x] += 1;
            }
        }
        mid.insert(e, pos.len() as u32);
        ends.push(e);
        pos.push(if c {
            (p + q) * 0.5
        } else {
            (p + q) * 0.375 + (b.pos[fs[0].1 as usize] + b.pos[fs[1].1 as usize]) * 0.125
        });
    }
    let mut lost = vec![Vec3::ZERO; n];
    for i in 0..n {
        let p = b.pos[i];
        let s = match cdeg[i] {
            0 if deg[i] > 2 => {
                let k = deg[i] as f32;
                let w = 0.375 + 0.25 * (2.0 * PI / k).cos();
                let beta = 0.625 - w * w;
                p * (1.0 - beta) + sum[i] / k * beta
            }
            2 => p * 0.75 + csum[i] * 0.125,
            _ => p,
        };
        pos[i] = s;
        lost[i] = p - s;
    }
    // Every point gets back what the originals around it lost, so the outline stays on-model.
    for i in 0..n {
        pos[i] += lost[i] * 0.9;
    }
    for (k, e) in ends.iter().enumerate() {
        pos[n + k] += (lost[e.0 as usize] + lost[e.1 as usize]) * 0.45;
    }
    let face = b
        .face
        .iter()
        .flat_map(|f| {
            let m: [u32; 3] = std::array::from_fn(|k| mid[&key(f.v[k], f.v[(k + 1) % 3])]);
            let h: [Vec2; 3] = std::array::from_fn(|k| (f.uv[k] + f.uv[(k + 1) % 3]) * 0.5);
            let t = |v, uv| Face {
                v,
                uv,
                n: [Vec3::Y; 3],
                skin: f.skin,
            };
            [
                t([f.v[0], m[0], m[2]], [f.uv[0], h[0], h[2]]),
                t([f.v[1], m[1], m[0]], [f.uv[1], h[1], h[0]]),
                t([f.v[2], m[2], m[1]], [f.uv[2], h[2], h[1]]),
                t(m, h),
            ]
        })
        .collect();
    Body { pos, face }
}

/// Normals from the finished surface; on hard parts only faces within `hard` degrees share one.
fn shade(b: &mut Body, skins: &[Skin], hard: f32) {
    let fnr: Vec<Vec3> = b.face.iter().map(|f| normal(&b.pos, f.v)).collect();
    let mut around: Vec<Vec<u32>> = vec![vec![]; b.pos.len()];
    for (i, f) in b.face.iter().enumerate() {
        for v in f.v {
            around[v as usize].push(i as u32);
        }
    }
    let c = hard.to_radians().cos();
    let fur: Vec<bool> = b.face.iter().map(|f| skins[f.skin as usize].fur).collect();
    b.face.par_iter_mut().enumerate().for_each(|(i, f)| {
        let me = fnr[i].normalize_or(Vec3::Y);
        for k in 0..3 {
            f.n[k] = around[f.v[k] as usize]
                .iter()
                .filter(|j| {
                    (fur[i] && fur[**j as usize])
                        || fnr[**j as usize].normalize_or_zero().dot(me) > c
                })
                .map(|j| fnr[*j as usize])
                .sum::<Vec3>()
                .normalize_or(me);
        }
    });
}

fn rgb3(c: [f32; 4]) -> Vec3 {
    vec3(c[0], c[1], c[2])
}

/// How long the coat is and which way it lies.
fn lie(p: Vec3, n: Vec3, nose: Vec3, chin: f32, ear: bool) -> (f32, Vec3) {
    let flat = |d: Vec3| (d - n * d.dot(n)).normalize_or(Vec3::NEG_Y);
    if p.z < -0.14 && p.y < 0.98 {
        let t = ss(-0.16, -0.7, p.z);
        return (0.024 + 0.034 * t, flat(vec3(0.0, 0.05, -1.0)));
    }
    if ear {
        return (0.016, flat(vec3(p.x, 0.5 * (p.y - 1.2), -0.12)));
    }
    let d = p.distance(nose);
    let eye = (vec3(p.x.abs(), p.y, p.z) - vec3(0.094, 1.353, 0.126)) * vec3(0.9, 1.0, 0.8);
    let len = (0.004 + 0.015 * ss(0.05, 0.24, d)) * (0.18 + 0.82 * ss(0.05, 0.11, eye.length()));
    let cheek = ss(0.10, 0.19, p.x.abs()) * ss(chin + 0.2, chin + 0.08, p.y);
    (
        len + 0.013 * cheek,
        flat((p - nose) + vec3(0.0, -0.03, -0.05)),
    )
}

fn grow(b: &Body, skins: &[Skin], count: usize) -> (Vec<Prim>, Vec<Vec3>) {
    let furry: Vec<&Face> = b
        .face
        .iter()
        .filter(|f| skins[f.skin as usize].fur)
        .collect();
    let mut cdf = vec![];
    let mut sum = 0.0f64;
    for f in &furry {
        sum += f64::from(normal(&b.pos, f.v).length());
        cdf.push(sum);
    }
    if furry.is_empty() || count == 0 {
        return (vec![], vec![]);
    }
    let pts = || furry.iter().flat_map(|f| f.v).map(|i| b.pos[i as usize]);
    let nose = pts().max_by(|a, b| a.z.total_cmp(&b.z)).unwrap();
    let chin = pts().filter(|p| p.z > 0.1).map(|p| p.y).fold(9.0, f32::min);
    let strands: Vec<(Vec<Vec3>, Vec3, f32)> = (0..count)
        .into_par_iter()
        .filter_map(|i| {
            let mut r = Rng::new(i as u64 + 1);
            let k = cdf
                .partition_point(|c| *c < (i as f64 + f64::from(r.f())) / count as f64 * sum)
                .min(furry.len() - 1);
            let f = furry[k];
            let (mut u, mut v) = (r.f(), r.f());
            if u + v > 1.0 {
                (u, v) = (1.0 - u, 1.0 - v);
            }
            let w = 1.0 - u - v;
            let uv = f.uv[0] * w + f.uv[1] * u + f.uv[2] * v;
            let s = &skins[f.skin as usize];
            if s.mask.as_ref().is_some_and(|m| m.sample(uv)[0] > 0.02) && s.fur && f.skin > 1 {
                return None;
            }
            let n = (f.n[0] * w + f.n[1] * u + f.n[2] * v).normalize_or(Vec3::Y);
            let [a, c, d] = f.v.map(|i| b.pos[i as usize]);
            let root = a * w + c * u + d * v;
            let (len, flow) = lie(root, n, nose, chin, f.skin == 1);
            // Three layers: a dense short undercoat, the coat itself and sparse long guard hairs.
            let layer = r.f();
            if root.y < 1.235 && root.y > 1.0 && root.z < 0.02 {
                return None; // under the collar
            }
            let (grow, width) = if layer < 0.55 {
                (0.3 + 0.2 * r.f(), 0.8)
            } else if layer < 0.94 {
                (0.7 + 0.35 * r.f(), 1.0)
            } else {
                (1.2 + 0.4 * r.f(), 0.85)
            };
            let len = len * grow;
            let q = root * 75.0;
            let clump = vec3(noise(q), noise(q + 19.0), noise(q + 47.0)) - 0.5;
            let q = root * 15.0;
            let wave = vec3(noise(q), noise(q + 9.0), noise(q + 31.0)) - 0.5;
            let lay = (flow + clump * 0.5 + wave * 0.45 + r.dir() * 0.12).normalize();
            let segs = if len > 0.018 { 5 } else { 3 };
            let mut p = root - n * 0.0006;
            let mut line = vec![p];
            for j in 0..segs {
                let t = (j as f32 + 0.5) / segs as f32;
                p += (n * (0.8 - 0.7 * t) + lay * (0.45 + 0.9 * t) + Vec3::NEG_Y * 0.12 * t)
                    .normalize()
                    * len
                    / segs as f32;
                line.push(p);
            }
            let tint = 1.08
                + 0.3 * r.f()
                + 0.22 * (noise(root * 28.0) - 0.5)
                + if layer < 0.55 { 0.1 } else { 0.0 };
            Some((
                line,
                (rgb3(s.tex.sample(uv)) * tint).min(Vec3::splat(0.93)),
                width,
            ))
        })
        .collect();
    let (mut prims, mut cols) = (vec![], vec![]);
    for (l, c, width) in strands {
        let n = l.len() - 1;
        for j in 0..n {
            let f = (j as f32 + 0.5) / n as f32;
            prims.push(Prim {
                a: l[j],
                b: l[j + 1],
                c: vec3(0.00042 * width * (1.0 - f * f * 0.85), f, 0.0),
                id: cols.len() as u32,
                hair: true,
            });
        }
        cols.push(c);
    }
    (prims, cols)
}

struct Scene<'a> {
    bvh: Bvh,
    face: &'a [Face],
    skins: &'a [Skin],
    hair: Vec<Vec3>,
    floor: f32,
    /// Each eyeball's centre, the one at negative x first.
    eyes: [Vec3; 2],
}
struct Surf {
    p: Vec3,
    n: Vec3,
    alb: Vec3,
    rough: f32,
    f0: f32,
    tan: Option<Vec3>,
}
impl Scene<'_> {
    fn surf(&self, h: &Hit, o: Vec3, d: Vec3) -> Surf {
        let p = &self.bvh.prims[h.prim as usize];
        let at = o + d * h.t;
        if p.hair {
            let ax = p.b - p.a;
            return Surf {
                p: at,
                n: (at - p.a - ax * h.u).normalize_or(-d),
                alb: self.hair[p.id as usize] * (0.75 + 0.4 * p.c.y),
                rough: 0.35,
                f0: 0.04,
                tan: Some(ax.normalize()),
            };
        }
        let f = &self.face[p.id as usize];
        let w = 1.0 - h.u - h.v;
        let mut n = (f.n[0] * w + f.n[1] * h.u + f.n[2] * h.v).normalize_or(-d);
        let s = &self.skins[f.skin as usize];
        if s.rough < 0.2 && n.dot(d) > 0.0 {
            n = -n; // the eyeballs are wound inside out
        }
        if n.dot(d) > 0.0 {
            n = (n - d * n.dot(d) * 1.01).normalize_or(-d);
        }
        let alb = rgb3(s.tex.sample(f.uv[0] * w + f.uv[1] * h.u + f.uv[2] * h.v));
        Surf {
            p: at,
            n,
            alb: if s.fur && !self.hair.is_empty() {
                alb * 0.7
            } else {
                alb
            },
            rough: s.rough,
            f0: 0.04,
            tan: None,
        }
    }
}

fn trace(sc: &Scene, lights: &[Light], mut o: Vec3, mut d: Vec3, r: &mut Rng, bg: Vec3) -> Vec3 {
    let (mut sum, mut thr) = (Vec3::ZERO, Vec3::ONE);
    for depth in 0..5 {
        let h = sc.bvh.hit(o, d, 1e9, false);
        let tf = if d.y < -1e-5 {
            (sc.floor - o.y) / d.y
        } else {
            1e9
        };
        let s = match h {
            Some(h) if h.t < tf => sc.surf(&h, o, d),
            _ if tf > 0.0 && tf < 30.0 => {
                let p = o + d * tf;
                if depth == 0 && r.f() < ss(0.9, 3.5, vec3(p.x, 0.0, p.z).length()) {
                    return bg;
                }
                Surf {
                    p,
                    n: Vec3::Y,
                    alb: vec3(0.1, 0.125, 0.145),
                    rough: 0.55,
                    f0: 0.035,
                    tan: None,
                }
            }
            _ => return sum + thr * if depth == 0 { bg } else { sky(d) },
        };
        let v = -d;
        if s.tan.is_none() && s.rough < 0.2 {
            // The game's irises are flat discs. A clear cornea, domed a little more than the ball,
            // mirrors the lamps and the sky over them.
            let c = sc.eyes[usize::from(s.p.x > 0.0)] + vec3(0.0, 0.0, 0.02);
            let cn = (s.p - c).normalize_or(s.n);
            let m = d - cn * 2.0 * d.dot(cn);
            let fr = 0.04 + 0.96 * (1.0 - cn.dot(v).max(0.0)).powi(5);
            if sc.bvh.hit(s.p + s.n * 0.0004, m, 1e9, true).is_none() {
                sum += thr * sky(m) * fr;
            }
            // The dim fill is only there to lift shadows: it leaves no disc in the eye.
            for l in lights.iter().filter(|l| l.e.max_element() > 5.0) {
                let dn = m.dot(l.n);
                let t = (l.c - s.p).dot(l.n) / dn;
                if dn < 0.0
                    && t > 0.0
                    && (s.p + m * t - l.c).length() < l.r
                    && sc.bvh.hit(s.p + s.n * 0.0004, m, t, true).is_none()
                {
                    sum += thr * l.e * fr;
                }
            }
        }
        let start = s.p + s.n * 0.0004;
        for l in lights {
            let (a, q) = (2.0 * PI * r.f(), l.r * r.f().sqrt());
            let u = l.n.any_orthonormal_vector();
            let to = l.c + (u * a.cos() + l.n.cross(u) * a.sin()) * q - s.p;
            let dist = to.length();
            let ld = to / dist;
            let geo = (-ld.dot(l.n)).max(0.0) * PI * l.r * l.r / (dist * dist);
            let f = s.tan.map_or_else(
                || s.alb * s.n.dot(ld).max(0.0) / PI + ggx(s.n, v, ld, s.rough, Vec3::splat(s.f0)),
                |t| hair_light(t, v, ld, s.alb),
            );
            if geo > 0.0
                && f.max_element() > 1e-5
                && sc.bvh.hit(start + ld * 0.0004, ld, dist, true).is_none()
            {
                sum += thr * f * geo * l.e;
            }
        }
        if let Some(t) = s.tan {
            d = r.dir();
            thr *= s.alb * (1.0 - t.dot(d).powi(2)).max(0.0).sqrt() * 4.0 / PI;
        } else {
            d = (s.n + r.dir()).normalize_or(s.n);
            thr *= s.alb;
        }
        o = start + d * 0.0004;
        if depth > 1 {
            let q = thr.max_element().min(0.95);
            if r.f() > q {
                return sum;
            }
            thr /= q;
        }
    }
    sum
}

fn main() {
    let av: Vec<String> = std::env::args().skip(1).collect();
    let num = |k: &str, d: f32| {
        av.iter()
            .position(|a| a == k)
            .and_then(|i| av.get(i + 1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(d)
    };
    let flag = |k: &str| av.iter().any(|a| a == k);
    let orig = flag("--orig");
    // cfg lines: KEY TEXTURE MASK|- fur|cloth ROUGH
    let (mut parts, mut skins) = (vec![], vec![]);
    for l in std::fs::read_to_string(&av[1])
        .expect("cfg")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let w: Vec<&str> = l.split_whitespace().collect();
        parts.push((
            load_glb(&format!("{}/{}.glb", av[0], w[0])),
            skins.len() as u16,
        ));
        skins.push(Skin {
            tex: load_tex(w[1]),
            mask: (w[2] != "-").then(|| load_tex(w[2])),
            fur: w[3] == "fur",
            rough: w[4].parse().expect("rough"),
        });
    }
    let mut body = weld(&parts, if orig { 0.0 } else { num("--gap", 0.011) });
    if !orig {
        fill_skull(&mut body, 0);
        root_ears(&mut body, 1);
        for _ in 0..num("--levels", 2.0) as usize {
            body = refine(&body, &skins, 52.0);
        }
        shade(&mut body, &skins, 50.0);
    }
    let mut prims: Vec<Prim> = body
        .face
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let [a, b, c] = f.v.map(|i| body.pos[i as usize]);
            Prim {
                a,
                b,
                c,
                id: i as u32,
                hair: false,
            }
        })
        .collect();
    let (hp, hair) = grow(
        &body,
        &skins,
        if orig {
            0
        } else {
            num("--strands", 2_800_000.0) as usize
        },
    );
    println!("{} triangles, {} strands", prims.len(), hair.len());
    prims.extend(hp);
    let floor = body.pos.iter().map(|p| p.y).fold(9.0, f32::min);
    // Centres from the bounds of the one glossy part, a mirrored pair of balls.
    let mut eyes = [Vec3::ZERO; 2];
    for (k, eye) in eyes.iter_mut().enumerate() {
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for f in body
            .face
            .iter()
            .filter(|f| skins[f.skin as usize].rough < 0.2)
        {
            for v in f.v.map(|v| body.pos[v as usize]) {
                if (v.x > 0.0) == (k == 1) {
                    (lo, hi) = (lo.min(v), hi.max(v));
                }
            }
        }
        *eye = (lo + hi) * 0.5;
    }
    println!("eyes at {:.4} {:.4}", eyes[0], eyes[1]);
    let sc = Scene {
        eyes,
        bvh: Bvh::new(prims),
        face: &body.face,
        skins: &skins,
        hair,
        floor,
    };
    let (w, h, spp) = (
        num("--w", 700.0) as usize,
        num("--h", 640.0) as usize,
        num("--spp", 16.0) as usize,
    );
    let turn = |v: Vec3| glam::Quat::from_rotation_y(num("--yaw", -28.0).to_radians()) * v;
    let (target, dist, fov) = if flag("--face") {
        (vec3(0.0, 1.31, 0.02), 2.4, 17.0f32)
    } else {
        (vec3(0.0, 0.76, -0.08), 4.6, 23.0)
    };
    let eye = target + turn(vec3(0.0, 0.1, 1.0).normalize()) * dist;
    let fwd = (target - eye).normalize();
    let right = fwd.cross(Vec3::Y).normalize();
    let up = right.cross(fwd);
    let k = (fov.to_radians() * 0.5).tan();
    let lamp = |c: Vec3, r: f32, e: Vec3| {
        let c = turn(c) + vec3(0.0, 0.8, 0.0);
        Light {
            c,
            n: (vec3(0.0, 0.95, 0.0) - c).normalize(),
            r,
            e,
        }
    };
    let lights = [
        lamp(vec3(-1.9, 1.7, 2.3), 0.62, vec3(1.0, 0.93, 0.82) * 23.0),
        // High and in front, where the eyes mirror it on the upper pupil.
        lamp(vec3(0.5, 1.95, 2.9), 0.4, vec3(1.0, 0.97, 0.92) * 13.0),
        lamp(vec3(2.5, 0.6, 1.6), 0.9, vec3(0.55, 0.75, 1.0) * 3.4),
        lamp(vec3(1.5, 1.7, -2.3), 0.6, vec3(0.8, 0.92, 1.0) * 24.0),
        lamp(vec3(-2.2, 0.9, -1.6), 0.5, vec3(1.0, 0.8, 0.62) * 12.0),
    ];
    let mut img = image::RgbImage::new(w as u32, h as u32);
    img.as_flat_samples_mut()
        .samples
        .par_chunks_mut(w * 3)
        .enumerate()
        .for_each(|(y, row)| {
            for x in 0..w {
                let mut c = Vec3::ZERO;
                let mut r = Rng::new((y * w + x) as u64 + 77_777);
                for _ in 0..spp {
                    let (sx, sy) = (
                        (x as f32 + r.f()) / h as f32 - 0.5 * w as f32 / h as f32,
                        0.5 - (y as f32 + r.f()) / h as f32,
                    );
                    c += trace(
                        &sc,
                        &lights,
                        eye,
                        (fwd + right * sx * 2.0 * k + up * sy * 2.0 * k).normalize(),
                        &mut r,
                        backdrop(0.5 + sy),
                    )
                    .min(Vec3::splat(8.0));
                }
                row[x * 3..x * 3 + 3].copy_from_slice(&film(c / spp as f32));
            }
        });
    img.save(&av[2]).expect("png");
}
