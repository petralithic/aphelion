//! A small path tracer: BVH over triangles and hair segments, GGX and two-lobe hair shading.
use glam::{Vec3, vec3};
use std::f32::consts::PI;

#[derive(Clone, Copy)]
pub struct Rng(pub u64);
impl Rng {
    pub fn new(s: u64) -> Self {
        Self(s.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03)
    }
    pub fn f(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn dir(&mut self) -> Vec3 {
        let z = 1.0 - 2.0 * self.f();
        let a = 2.0 * PI * self.f();
        let r = (1.0 - z * z).max(0.0).sqrt();
        vec3(r * a.cos(), r * a.sin(), z)
    }
}

/// A triangle (`hair` = false: a, b, c) or a hair segment (a to b, radius c.x, colour index).
#[derive(Clone, Copy)]
pub struct Prim {
    pub a: Vec3,
    pub b: Vec3,
    pub c: Vec3,
    pub id: u32,
    pub hair: bool,
}
impl Prim {
    fn bounds(&self) -> (Vec3, Vec3) {
        if self.hair {
            (self.a.min(self.b) - self.c.x, self.a.max(self.b) + self.c.x)
        } else {
            (
                self.a.min(self.b).min(self.c),
                self.a.max(self.b).max(self.c),
            )
        }
    }
}
#[derive(Clone, Copy)]
pub struct Node {
    pub lo: Vec3,
    pub hi: Vec3,
    pub first: u32,
    pub count: u32,
}
pub struct Bvh {
    pub nodes: Vec<Node>,
    pub prims: Vec<Prim>,
}
#[derive(Clone, Copy)]
pub struct Hit {
    pub t: f32,
    pub prim: u32,
    pub u: f32,
    pub v: f32,
}

pub fn split(prims: &mut [Prim], base: u32) -> Vec<Node> {
    let (mut lo, mut hi, mut cl, mut ch) = (Vec3::MAX, Vec3::MIN, Vec3::MAX, Vec3::MIN);
    for p in prims.iter() {
        let (a, b) = p.bounds();
        lo = lo.min(a);
        hi = hi.max(b);
        let c = (a + b) * 0.5;
        cl = cl.min(c);
        ch = ch.max(c);
    }
    let leaf = |n: usize| {
        vec![Node {
            lo,
            hi,
            first: base,
            count: n as u32,
        }]
    };
    if prims.len() <= 3 {
        return leaf(prims.len());
    }
    const B: usize = 16;
    let half = |a: Vec3, b: Vec3| {
        let d = (b - a).max(Vec3::ZERO);
        d.x * d.y + d.y * d.z + d.z * d.x
    };
    let mut best = (f32::MAX, 0, 0.0);
    for ax in 0..3 {
        let w = ch[ax] - cl[ax];
        if w < 1e-9 {
            continue;
        }
        let mut bins = [(Vec3::MAX, Vec3::MIN, 0usize); B];
        for p in prims.iter() {
            let (a, b) = p.bounds();
            let i = ((((a[ax] + b[ax]) * 0.5 - cl[ax]) / w * B as f32) as usize).min(B - 1);
            bins[i] = (bins[i].0.min(a), bins[i].1.max(b), bins[i].2 + 1);
        }
        let mut right = [(0.0f32, 0usize); B];
        let mut acc = (Vec3::MAX, Vec3::MIN, 0);
        for i in (1..B).rev() {
            acc = (
                acc.0.min(bins[i].0),
                acc.1.max(bins[i].1),
                acc.2 + bins[i].2,
            );
            right[i] = (half(acc.0, acc.1), acc.2);
        }
        acc = (Vec3::MAX, Vec3::MIN, 0);
        for i in 0..B - 1 {
            acc = (
                acc.0.min(bins[i].0),
                acc.1.max(bins[i].1),
                acc.2 + bins[i].2,
            );
            if acc.2 == 0 || right[i + 1].1 == 0 {
                continue;
            }
            let cost = half(acc.0, acc.1) * acc.2 as f32 + right[i + 1].0 * right[i + 1].1 as f32;
            if cost < best.0 {
                best = (cost, ax, cl[ax] + w * (i + 1) as f32 / B as f32);
            }
        }
    }
    let mut mid = 0;
    if best.0 < f32::MAX {
        for i in 0..prims.len() {
            let (a, b) = prims[i].bounds();
            if (a[best.1] + b[best.1]) * 0.5 < best.2 {
                prims.swap(i, mid);
                mid += 1;
            }
        }
    }
    if mid == 0 || mid == prims.len() {
        mid = prims.len() / 2;
    }
    let big = prims.len() > 4096;
    let (l, r) = prims.split_at_mut(mid);
    let (l, r) = if big {
        rayon::join(|| split(l, base), || split(r, base + mid as u32))
    } else {
        (split(l, base), split(r, base + mid as u32))
    };
    // Children are relative: left at +1, right at +first.
    let mut out = Vec::with_capacity(1 + l.len() + r.len());
    out.push(Node {
        lo,
        hi,
        first: 1 + l.len() as u32,
        count: 0,
    });
    out.extend(l);
    out.extend(r);
    out
}
impl Bvh {
    pub fn new(mut prims: Vec<Prim>) -> Self {
        let nodes = split(&mut prims, 0);
        Self { nodes, prims }
    }
    pub fn hit(&self, o: Vec3, d: Vec3, tmax: f32, any: bool) -> Option<Hit> {
        let inv = d.recip();
        let slab = |n: &Node, t: f32| {
            let (a, b) = ((n.lo - o) * inv, (n.hi - o) * inv);
            let (t0, t1) = (
                a.min(b).max_element().max(0.0),
                a.max(b).min_element().min(t),
            );
            if t0 <= t1 { t0 } else { f32::MAX }
        };
        let mut best = Hit {
            t: tmax,
            prim: u32::MAX,
            u: 0.0,
            v: 0.0,
        };
        let mut stack = [(0u32, 0.0f32); 96];
        let mut sp = 1;
        while sp > 0 {
            sp -= 1;
            let (i, near) = stack[sp];
            if near > best.t {
                continue;
            }
            let n = &self.nodes[i as usize];
            if n.count == 0 {
                let (l, r) = (i + 1, i + n.first);
                let (tl, tr) = (
                    slab(&self.nodes[l as usize], best.t),
                    slab(&self.nodes[r as usize], best.t),
                );
                let (a, b) = if tl < tr {
                    ((r, tr), (l, tl))
                } else {
                    ((l, tl), (r, tr))
                };
                for c in [a, b] {
                    if c.1 < f32::MAX {
                        stack[sp] = c;
                        sp += 1;
                    }
                }
                continue;
            }
            for k in n.first..n.first + n.count {
                let p = &self.prims[k as usize];
                let h = if p.hair { hair(p, o, d) } else { tri(p, o, d) };
                if let Some((t, u, v)) = h
                    && t > 1e-5
                    && t < best.t
                {
                    best = Hit { t, prim: k, u, v };
                    if any {
                        return Some(best);
                    }
                }
            }
        }
        (best.prim != u32::MAX).then_some(best)
    }
}
pub fn tri(p: &Prim, o: Vec3, d: Vec3) -> Option<(f32, f32, f32)> {
    let (e1, e2) = (p.b - p.a, p.c - p.a);
    let h = d.cross(e2);
    let det = e1.dot(h);
    if det.abs() < 1e-14 {
        return None;
    }
    let s = o - p.a;
    let u = s.dot(h) / det;
    let q = s.cross(e1);
    let v = d.dot(q) / det;
    (u >= 0.0 && v >= 0.0 && u + v <= 1.0).then(|| (e2.dot(q) / det, u, v))
}
pub fn hair(p: &Prim, o: Vec3, d: Vec3) -> Option<(f32, f32, f32)> {
    // Solved from beside the strand: from the camera, rounding is larger than the radius squared.
    let shift = ((p.a + p.b) * 0.5 - o).dot(d);
    let (ba, oa) = (p.b - p.a, o + d * shift - p.a);
    let (bb, bd, bo) = (ba.dot(ba), ba.dot(d), ba.dot(oa));
    let a = bb - bd * bd;
    let b = bb * d.dot(oa) - bo * bd;
    let c = bb * oa.dot(oa) - bo * bo - p.c.x * p.c.x * bb;
    let h = b * b - a * c;
    if h < 0.0 || a < 1e-16 {
        return None;
    }
    let t = (-b - h.sqrt()) / a;
    let y = bo + t * bd;
    (y >= 0.0 && y <= bb).then_some((t + shift, y / bb, 0.0))
}

pub struct Light {
    pub c: Vec3,
    pub n: Vec3,
    pub r: f32,
    pub e: Vec3,
}

pub fn noise(p: Vec3) -> f32 {
    let h = |v: Vec3| {
        let s = (v.dot(vec3(127.1, 311.7, 74.7))).sin() * 43758.547;
        s - s.floor()
    };
    let (i, f) = (p.floor(), p - p.floor());
    let f = f * f * (3.0 - 2.0 * f);
    let l = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let g = |y: f32, z: f32| l(h(i + vec3(0.0, y, z)), h(i + vec3(1.0, y, z)), f.x);
    l(
        l(g(0.0, 0.0), g(1.0, 0.0), f.y),
        l(g(0.0, 1.0), g(1.0, 1.0), f.y),
        f.z,
    )
}

pub fn sky(d: Vec3) -> Vec3 {
    let t = ss(-0.3, 0.9, d.y);
    vec3(0.17, 0.15, 0.14).lerp(vec3(0.24, 0.33, 0.44), t)
}
pub fn backdrop(v: f32) -> Vec3 {
    vec3(0.115, 0.15, 0.175).lerp(vec3(0.032, 0.052, 0.075), ss(0.0, 1.0, v))
}
pub fn ggx(n: Vec3, v: Vec3, l: Vec3, rough: f32, f0: Vec3) -> Vec3 {
    let h = (v + l).normalize();
    let a = (rough * rough).max(0.003);
    let (nh, nv, nl, vh) = (
        n.dot(h).max(0.0),
        n.dot(v).max(1e-3),
        n.dot(l).max(0.0),
        v.dot(h).max(0.0),
    );
    let dd = nh * nh * (a * a - 1.0) + 1.0;
    let ndf = a * a / (PI * dd * dd);
    let k = a * 0.5;
    let g = 0.25 / ((nv * (1.0 - k) + k) * (nl * (1.0 - k) + k));
    (f0 + (1.0 - f0) * (1.0 - vh).powi(5)) * ndf * g * nl
}
/// Two hair highlights: a white one off the surface, a tinted one through the strand.
pub fn hair_light(t: Vec3, v: Vec3, l: Vec3, alb: Vec3) -> Vec3 {
    let (tl, tv) = (t.dot(l), t.dot(v));
    let (sl, sv) = (
        (1.0 - tl * tl).max(0.0).sqrt(),
        (1.0 - tv * tv).max(0.0).sqrt(),
    );
    let lobe = |shift: f32, w: f32| {
        let x = (tl + tv - shift) / w;
        (-0.5 * x * x).exp() / w
    };
    alb * sl / (PI * PI) * 1.25
        + (Vec3::splat(0.0075) * lobe(-0.12, 0.14) + alb * 0.022 * lobe(0.1, 0.26))
            * sl
            * sv.max(0.2)
}

pub fn film(c: Vec3) -> [u8; 3] {
    let c = c * 1.05;
    let c = (c * (2.51 * c + 0.03)) / (c * (2.43 * c + 0.59) + 0.14);
    c.clamp(Vec3::ZERO, Vec3::ONE).to_array().map(|x| {
        (if x <= 0.0031308 {
            x * 12.92
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        } * 255.0
            + 0.5) as u8
    })
}

pub fn ss(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
