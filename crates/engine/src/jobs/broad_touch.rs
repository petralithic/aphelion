//! The broad-phase collision job's dynamic queries (job_B9B580, 0x5590, 0x5678 and 0x5760):
//! which moving objects a sphere, or a capsule from one point to another, touches.
//!
//! Every object has a bounding sphere (x, y, z and its radius) in a table, at most 1,024 of them.
//! The SPU tests four at a time and writes a bit for each to a mask, then lists the IDs of those
//! set and takes out the ones the command has met already. Here the mask stays in host registers
//! and one pass writes the list. The float ops are the lifted code's in the same order
//! ([`Lanes`]), so an object on the edge falls on the same side.

use super::lanes::{HALF, Lanes, ONE, SIGN, run};
use super::simd::map;
use super::spu_ops::W;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

/// The most objects the table holds.
pub const MOST: usize = 1024;

/// A bit for each object, from bit 0 of the first word.
type Mask = [u32; MOST / 32];

/// What a query looks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// 0x5760: a sphere, its radius in word 3.
    Sphere(W),
    /// 0x5590, and 0x5678 with no radius: everything within `r` of the way from `a` to `b`.
    Capsule { a: W, b: W, r: u32 },
}

/// The capsule as 0x6E28 prepares it: its middle, direction, length and half length, each in
/// every lane.
struct Way<V> {
    mid: [V; 3],
    dir: [V; 3],
    len: V,
    half: V,
    half2: V,
    r: V,
}

/// `[x; 4]`, `[y; 4]`, `[z; 4]` of a vector.
#[inline(always)]
fn axes<L: Lanes>(q: L::V) -> [L::V; 3] {
    L::w(q)[..3]
        .try_into()
        .map(|a: [u32; 3]| a.map(L::dup))
        .unwrap()
}

#[inline(always)]
fn way<L: Lanes>(o: &mut L, a: W, b: W, r: u32) -> Way<L::V> {
    let (a, b, half) = (L::v(a), L::v(b), L::dup(HALF));
    let m = o.fa(a, b);
    let m = o.fm(m, half);
    let d = o.fs(b, a);
    let d = axes::<L>(d);
    // 1 / length: the estimate and one Newton step.
    let len2 = square(o, d);
    let y = L::rsqrt(len2);
    let s = o.fm(len2, y);
    let hy = o.fm(y, half);
    let e = o.fnms(s, y, L::dup(ONE));
    let inv = o.fma(e, hy, y);
    let dir = [o.fm(d[0], inv), o.fm(d[1], inv), o.fm(d[2], inv)];
    let len = o.fm(len2, inv);
    let half = o.fm(len, half);
    let half2 = o.fm(half, half);
    Way {
        mid: axes::<L>(m),
        dir,
        len,
        half,
        half2,
        r: L::dup(r),
    }
}

/// `z * z + (y * y + x * x)`, each step fused as the SPU's.
#[inline(always)]
fn square<L: Lanes>(o: &mut L, [x, y, z]: [L::V; 3]) -> L::V {
    let s = o.fm(x, x);
    let s = o.fma(y, y, s);
    o.fma(z, z, s)
}

/// The four objects at `at`, as x, y, z and radius.
#[inline(always)]
fn four<L: Lanes>(ls: *mut u8, at: u32) -> [L::V; 4] {
    L::tr(map!([0, 16, 32, 48], |k| L::ld(ls, at.wrapping_add(k))))
}

/// 0x5F28: the lanes whose sphere meets the one at `c` with radius `r`.
#[inline(always)]
fn meets<L: Lanes>(o: &mut L, [x, y, z, w]: [L::V; 4], c: [L::V; 3], neg_r: L::V) -> L::V {
    let d = [o.fs(x, c[0]), o.fs(y, c[1]), o.fs(z, c[2])];
    let r = o.fs(w, neg_r);
    let xx = o.fm(d[0], d[0]);
    let yy = o.fm(d[1], d[1]);
    let xz = o.fma(d[2], d[2], xx);
    // fms, its last word's sign turned.
    let left = o.fma(r, r, L::xor(yy, L::dup(SIGN)));
    L::gt(left, xz)
}

/// 0x6EB8: the lanes whose sphere meets the capsule.
#[inline(always)]
fn near<L: Lanes>(o: &mut L, [x, y, z, w]: [L::V; 4], c: &Way<L::V>) -> L::V {
    let sign = L::dup(SIGN);
    let d = [o.fs(x, c.mid[0]), o.fs(y, c.mid[1]), o.fs(z, c.mid[2])];
    let r = o.fa(w, c.r);
    let t = o.fm(d[0], c.dir[0]);
    let t = o.fma(d[1], c.dir[1], t);
    let t = o.fma(d[2], c.dir[2], t);
    let far = L::sel(sign, L::dup(0), t);
    // How much of the distance to the middle is along the way, squared: past an end, what
    // leaves the distance to that end.
    let past = o.fma(far, c.len, L::xor(c.half2, sign));
    let beside = o.fm(t, t);
    let along = L::sel(L::gt(far, c.half), past, beside);
    let s = o.fma(d[0], d[0], L::xor(along, sign));
    let s = o.fma(d[1], d[1], s);
    let s = o.fma(d[2], d[2], s);
    let rr = o.fm(r, r);
    L::gt(rr, s)
}

#[inline(always)]
fn mask<L: Lanes>(o: &mut L, ls: *mut u8, table: u32, n: u32, shape: Shape) -> Mask {
    let mut out: Mask = [0; MOST / 32];
    let mut put = |k: u32, hit: L::V| {
        let m = L::w(hit);
        let bits = m[0] & 1 | m[1] & 2 | m[2] & 4 | m[3] & 8;
        out[k as usize / 32] |= bits << (k % 32);
    };
    match shape {
        Shape::Sphere(q) => {
            let (c, neg_r) = (axes::<L>(L::v(q)), L::dup(q[3] ^ SIGN));
            for k in (0..n).step_by(4) {
                let s = four::<L>(ls, table.wrapping_add(16 * k));
                put(k, meets(o, s, c, neg_r));
            }
        }
        Shape::Capsule { a, b, r } => {
            let c = way(o, a, b, r);
            for k in (0..n).step_by(4) {
                let s = four::<L>(ls, table.wrapping_add(16 * k));
                put(k, near(o, s, &c));
            }
        }
    }
    out
}

/// Out of line: the exact ops are for a value the host's floats can't hold.
#[cold]
#[inline(never)]
fn mask_exact(mut f: Fpu, ls: *mut u8, table: u32, n: u32, shape: Shape) -> Mask {
    mask(&mut f, ls, table, n, shape)
}

/// Where a query's data is in local store.
#[derive(Clone, Copy, Debug)]
pub struct Objects {
    /// The bounding spheres, 16 bytes each.
    pub spheres: u32,
    /// How many.
    pub n: u32,
    /// Their IDs, a half word each.
    pub ids: u32,
    /// A bit for each ID the command has met already, from bit 0 of the first word, if it kept any.
    pub met: Option<u32>,
}

/// The IDs of the objects `shape` touches that the command hasn't met, in the table's order, to
/// `out`; returns how many.
pub fn touched(ls: &mut Ls, at: Objects, shape: Shape, out: &mut [u16; MOST]) -> usize {
    let n = at.n.min(MOST as u32);
    let p = ls.as_ptr().cast_mut();
    let f = Fpu::current();
    let hits = run!(f, |o| mask(o, p, at.spheres, n, shape), else {
        mask_exact(f, p, at.spheres, n, shape)
    });
    let mut kept = 0;
    for (i, &word) in hits.iter().enumerate() {
        let mut left = word;
        while left != 0 {
            let k = 32 * i as u32 + left.trailing_zeros();
            left &= left - 1;
            // The SPU's tests go by four: the last ones may be past the table's end.
            if k >= n {
                break;
            }
            let id = ls.h(at.ids + 2 * k);
            let is_met = |met: u32| ls.w(met + 4 * u32::from(id >> 5)) >> (id & 31) & 1 != 0;
            if !at.met.is_some_and(is_met) {
                out[kept] = id;
                kept += 1;
            }
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::super::spu_ops::Rng;
    use super::*;
    use crate::replay::zeroed_ls;
    use perihelion_runtime::spu::float;

    const SPHERES: u32 = 0x1000;
    const IDS: u32 = 0x8000;
    const MET: u32 = 0x9000;

    /// The lifted ops for one object, a word at a time.
    fn lifted(f: Fpu, s: W, shape: Shape) -> bool {
        let sq = |v: [u32; 3]| f.fma(v[2], v[2], f.fma(v[1], v[1], f.fm(v[0], v[0])));
        match shape {
            Shape::Sphere(q) => {
                let d: [u32; 3] = std::array::from_fn(|i| f.fs(s[i], q[i]));
                let r = f.fs(s[3], q[3] ^ SIGN);
                let xz = f.fma(d[2], d[2], f.fm(d[0], d[0]));
                float::fcgt(f.fms(r, r, f.fm(d[1], d[1])), xz) != 0
            }
            Shape::Capsule { a, b, r } => {
                let mid: [u32; 3] = std::array::from_fn(|i| f.fm(f.fa(a[i], b[i]), HALF));
                let d: [u32; 3] = std::array::from_fn(|i| f.fs(b[i], a[i]));
                let len2 = sq(d);
                let y = float::fi(len2, float::frsqest(len2));
                let e = f.fnms(f.fm(len2, y), y, ONE);
                let inv = f.fma(e, f.fm(y, HALF), y);
                let (dir, len) = (d.map(|x| f.fm(x, inv)), f.fm(len2, inv));
                let half = f.fm(len, HALF);
                let d: [u32; 3] = std::array::from_fn(|i| f.fs(s[i], mid[i]));
                let t = f.fma(d[2], dir[2], f.fma(d[1], dir[1], f.fm(d[0], dir[0])));
                let far = t & !SIGN;
                let along = if float::fcgt(far, half) != 0 {
                    f.fms(far, len, f.fm(half, half))
                } else {
                    f.fm(t, t)
                };
                let v = f.fms(d[0], d[0], along);
                let v = f.fma(d[2], d[2], f.fma(d[1], d[1], v));
                let r = f.fa(s[3], r);
                float::fcgt(f.fm(r, r), v) != 0
            }
        }
    }

    #[test]
    fn an_object_is_touched_where_the_lifted_code_has_it() {
        let mut g = Rng(0x5EF0);
        let (mut mem, mut out) = (zeroed_ls(), [0; MOST]);
        let mut ls = Ls::new(&mut mem);
        let f = Fpu::current();
        let mut hits = [0usize; 2];
        for round in 0..3000u32 {
            let near = |g: &mut Rng, size: f32| ((g.next() % 2001) as f32 / 1000.0 - 1.0) * size;
            let point = |g: &mut Rng, size| -> W {
                [
                    near(g, size),
                    near(g, size),
                    near(g, size),
                    near(g, 2.0).abs(),
                ]
                .map(f32::to_bits)
            };
            let n = 1 + g.next() % 130;
            for i in 0..n {
                let mut s = point(&mut g, 6.0);
                if round % 8 == 7 && g.next().is_multiple_of(16) {
                    s[g.next() as usize % 4] = g.next();
                }
                for (k, w) in s.into_iter().enumerate() {
                    ls.set_w(SPHERES + 16 * i + 4 * k as u32, w);
                }
            }
            // Past the end, spheres that hold everything: never listed.
            for i in n..n + 4 {
                ls.set_w(SPHERES + 16 * i + 12, 1000f32.to_bits());
            }
            for i in 0..n / 2 + 1 {
                let v = (2 * i) << 16 | (2 * i + 1);
                ls.set_w(IDS + 4 * i, v);
            }
            for i in 0..8 {
                ls.set_w(MET + 4 * i, g.next() & g.next());
            }
            let (a, mut b) = (point(&mut g, 6.0), point(&mut g, 6.0));
            if round.is_multiple_of(5) {
                b = a; // no way to go
            }
            let r = if round.is_multiple_of(3) { 0 } else { a[3] };
            for (k, shape) in [Shape::Sphere(a), Shape::Capsule { a, b, r }]
                .into_iter()
                .enumerate()
            {
                let want: Vec<u16> = (0..n)
                    .filter(|i| lifted(f, ls.q(SPHERES + 16 * i).0, shape))
                    .filter(|i| ls.w(MET + 4 * (i / 32)) >> (i % 32) & 1 == 0)
                    .map(|i| i as u16)
                    .collect();
                let at = Objects {
                    spheres: SPHERES,
                    n,
                    ids: IDS,
                    met: Some(MET),
                };
                let got = touched(&mut ls, at, shape, &mut out);
                assert_eq!(out[..got], want, "round {round} {shape:x?}");
                hits[k] += got;
            }
        }
        assert!(hits[0] > 1000 && hits[1] > 5000, "{hits:?}");
    }

    #[test]
    fn a_capsule_is_round_at_its_ends() {
        let mut mem = zeroed_ls();
        let mut ls = Ls::new(&mut mem);
        // Along x from 0 to 10, radius 1; objects of radius 1.
        let at = [
            [5.0, 1.9, 0.0],
            [5.0, 2.1, 0.0],
            [11.9, 0.0, 0.0],
            [11.5, 1.5, 0.0],
        ];
        for (i, p) in at.into_iter().enumerate() {
            for (k, x) in [p[0], p[1], p[2], 1.0f32].into_iter().enumerate() {
                ls.set_w(SPHERES + 16 * i as u32 + 4 * k as u32, x.to_bits());
            }
        }
        ls.set_w(IDS, 7 << 16 | 8);
        ls.set_w(IDS + 4, 9 << 16 | 10);
        let shape = Shape::Capsule {
            a: [0; 4],
            b: [10f32.to_bits(), 0, 0, 0],
            r: ONE,
        };
        let mut out = [0; MOST];
        let q = Objects {
            spheres: SPHERES,
            n: 4,
            ids: IDS,
            met: Some(MET),
        };
        assert_eq!(touched(&mut ls, q, shape, &mut out), 2);
        assert_eq!(out[..2], [7, 9]);
    }
}
