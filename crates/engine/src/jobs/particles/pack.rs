//! The packed numbers the particle job's functions read and write: 16-bit floats, bytes, and
//! directions as two angles.

use crate::jobs::simd::map;
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::parent::{sin_cos, words};
use crate::jobs::fields::from_uint;
use crate::jobs::lanes::{HALF, Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::{Regs, W};

const PI: u32 = 0x4049_0FDA;

/// A 16-bit float as a 32-bit one. Only 0 has no exponent bits: smaller numbers aren't handled.
pub const fn from_half(h: u32) -> u32 {
    let bias = if h & 0x7C00 == 0 { 0 } else { 0x3800_0000 };
    (((h << 16).cast_signed() >> 3).cast_unsigned() & 0x8FFF_FFFF).wrapping_add(bias)
}

/// A 32-bit float as a 16-bit one, rounded; what is under the smallest is 0.
pub const fn to_half(x: u32) -> u32 {
    cut_half(x.wrapping_add(0x1000))
}

/// A 32-bit float as a 16-bit one, its last bits cut off.
pub const fn cut_half(x: u32) -> u32 {
    if x >> 16 & 0x7FFF < 0x3800 {
        0
    } else {
        (x >> 13 & 0xFFFF ^ 0x4000) & 0x7FFF | x >> 16 & 0x8000
    }
}

/// Two vectors as eight halves, rounded.
pub fn round_halves(a: W, b: W) -> W {
    let two = |x: u32, y: u32| to_half(x) << 16 | to_half(y);
    [
        two(a[0], a[1]),
        two(a[2], a[3]),
        two(b[0], b[1]),
        two(b[2], b[3]),
    ]
}

/// Two vectors as eight halves, their last bits cut off.
pub fn cut_halves(a: W, b: W) -> W {
    let two = |x: u32, y: u32| cut_half(x) << 16 | cut_half(y);
    [
        two(a[0], a[1]),
        two(a[2], a[3]),
        two(b[0], b[1]),
        two(b[2], b[3]),
    ]
}

/// The eight halves of a quadword, as floats.
pub fn halves(q: W) -> [W; 2] {
    let two = |a: u32, b: u32| [a >> 16, a & 0xFFFF, b >> 16, b & 0xFFFF].map(from_half);
    [two(q[0], q[1]), two(q[2], q[3])]
}

/// Eight vectors of three halves from three quadwords, `w` in the last words.
pub fn vectors(ls: &Ls, at: u32, w: u32) -> [W; 8] {
    let mut f = [0; 24];
    for (f, i) in f.as_chunks_mut::<8>().0.iter_mut().zip(0..) {
        let [a, b] = halves(ls.q(at.wrapping_add(16 * i)).0);
        f[..4].copy_from_slice(&a);
        f[4..].copy_from_slice(&b);
    }
    [0, 1, 2, 3, 4, 5, 6, 7].map(|i| [f[3 * i], f[3 * i + 1], f[3 * i + 2], w])
}

/// At 60: eight vectors as three halves each, in three quadwords.
pub fn pack_vectors(ls: &mut Ls, to: u32, v: &[W; 8]) {
    let mut h = [0; 24];
    for (h, [x, y, z, _]) in h.as_chunks_mut::<3>().0.iter_mut().zip(v) {
        *h = [*x, *y, *z].map(to_half);
    }
    let words = h.as_chunks::<2>().0;
    for (q, i) in words.as_chunks::<4>().0.iter().zip(0..) {
        let q = q.map(|[a, b]| a << 16 | b);
        ls.set_q(to.wrapping_add(16 * i), Q(q));
    }
}

/// The two directions at the angles in `x` and `y`, and in `z` and `w`: the first is the way from
/// the last axis, the second the way round it.
#[inline(always)]
fn directions<L: Lanes>(o: &mut L, angles: L::V) -> [W; 2] {
    let (s, c) = sin_cos(o, angles);
    let (s, c) = (L::w(s), L::w(c));
    map!([0, 2], |i| {
        let v = o.fm(
            L::v([c[i + 1], s[i + 1], c[i], 0]),
            L::v([s[i], s[i], ONE, 0]),
        );
        words::<L>(v)
    })
}

/// The angle of (`x`, `y`) from the x axis.
#[inline(always)]
fn angle<L: Lanes>(o: &mut L, y: L::V, x: L::V) -> L::V {
    let c = L::dup;
    let zero = c(0);
    let (less_y, less_x) = (L::or(y, c(SIGN)), L::or(x, c(SIGN)));
    // 1 for x when y is 0, so that it isn't 0 over 0.
    let x_or_1 = L::sel(L::gt_spu(zero, less_y), x, c(ONE));
    let gap = o.fs(less_y, less_x);
    let steep = L::gt_spu(zero, gap);
    let under = L::sel(steep, y, x_or_1);
    let over = L::sel(steep, x_or_1, y);
    let half_turn = L::sel(L::gt_spu(zero, y), c(PI | SIGN), c(PI));
    let quarter = o.fm(half_turn, c(HALF));
    let behind = L::and(half_turn, L::gt_spu(zero, x));
    let from = L::sel(steep, quarter, behind);
    let way = L::sel(steep, c(ONE | SIGN), c(ONE));
    let near = L::recip(under);
    let q = o.fm(near, over);
    let q2 = o.fm(q, q);
    // Pairs of the series' terms, then pairs of those.
    let mut pair = |odd: u32, even: u32| {
        let (odd, even) = (o.fm(q, c(odd)), o.fm(q, c(even)));
        o.fma(odd, q2, even)
    };
    let a = pair(0xBEAA_A61B, 0x3F7F_FFF4);
    let b = pair(0xBE0E_6C62, 0x3E4C_40A5);
    let d = pair(0xBD65_01C3, 0x3DC5_77DF);
    let e = pair(0xBB84_D7E7, 0x3CB3_1651);
    let q4 = o.fm(q2, q2);
    let q8 = o.fm(q4, q4);
    let low = o.fma(b, q4, a);
    let high = o.fma(e, q4, d);
    let r = o.fma(q8, high, low);
    o.fma(r, way, from)
}

/// The angles of the directions `a` and `b`, as [`directions`] takes them.
#[inline(always)]
fn two_angles<L: Lanes>(o: &mut L, a: L::V, b: L::V) -> W {
    let mut out = |v: L::V| {
        let square = L::w(o.fm(v, v));
        let square = o.fa(L::dup(square[1]), L::dup(square[0]));
        // As the game has it: its length from the unrefined estimates.
        let near = L::rsqrt(square);
        L::w(L::recip(near))[0]
    };
    let (la, lb) = (out(a), out(b));
    let ([ax, ay, az, _], [bx, by, bz, _]) = (L::w(a), L::w(b));
    let r = angle(o, L::v([la, ay, lb, by]), L::v([az, ax, bz, bx]));
    words::<L>(r)
}

/// At 4C: the two directions whose angles are in `angles`.
pub fn two_directions(f: Fpu, angles: W) -> [W; 2] {
    run!(f, |o| directions(o, lane_v(o, angles)))
}

/// At 48: the four directions whose angles are the halves of `q`.
pub fn four_directions(f: Fpu, q: W) -> [W; 4] {
    let [[a, b], [c, d]] = halves(q).map(|a| two_directions(f, a));
    [a, b, c, d]
}

/// The angles of the directions `a` and `b`.
pub fn angles(f: Fpu, a: W, b: W) -> W {
    run!(f, |o| two_angles(o, lane_v(o, a), lane_v(o, b)))
}

/// At 68: four directions as [`four_directions`] takes them.
pub fn pack_directions(f: Fpu, [a, b, c, d]: [W; 4]) -> W {
    round_halves(angles(f, a, b), angles(f, c, d))
}

/// The function at `offset` of the job's table, + 40 to + 68; whether it's one of these.
pub fn call(ls: &mut Ls, r: &mut Regs, f: Fpu, offset: u32) -> bool {
    let (from, to) = (r[3][0], r[4][0]);
    let at = |base: u32, i: u32| base.wrapping_add(16 * i);
    let set = |ls: &mut Ls, base: u32, v: &[W]| {
        for (v, i) in v.iter().zip(0..) {
            ls.set_q(at(base, i), Q(*v));
        }
    };
    // The runs go on while the end is past where they read.
    let runs = |from: u32, quads: u32, step: u32| {
        let end = from.wrapping_add(16 * quads);
        (0..)
            .map(move |i| (i, from.wrapping_add(step * i)))
            .take_while(move |&(_, a)| end > a)
    };
    let (quads, out) = (r[4][0] >> 3, r[5][0]);
    match offset {
        0x40 => {
            let v = vectors(ls, from, 0);
            set(ls, to, &v);
        }
        0x44 => {
            let v = vectors(ls, from, r[5][3]);
            set(ls, to, &v);
        }
        0x48 => {
            for (i, v) in four_directions(f, r[3]).into_iter().enumerate() {
                ls.set_q(r[4 + i][0], Q(v));
            }
        }
        0x4C => {
            let pair = two_directions(f, r[3]);
            ls.set_q(to, Q(pair[0]));
            ls.set_q(out, Q(pair[1]));
        }
        0x50 => {
            for (i, a) in runs(from, quads, 16) {
                for (j, x) in (0..).zip(halves(ls.q(a).0).into_iter().flatten()) {
                    ls.set_q(at(out, 8 * i + j), Q([x; 4]));
                }
            }
        }
        0x54 => {
            for (i, a) in runs(from, quads, 48) {
                let v = vectors(ls, a, 0);
                set(ls, at(out, 8 * i), &v);
            }
        }
        0x58 => {
            for (i, a) in runs(from, quads, 48) {
                let v = halves(ls.q(a).0);
                set(ls, at(out, 2 * i), &v);
            }
        }
        0x5C => {
            for (i, a) in runs(from, r[4][0] >> 2, 32) {
                for j in 0..2 {
                    let v = ls.q(at(a, j)).0.map(|x| {
                        x.to_be_bytes().map(|b| {
                            let x = from_uint(u32::from(b));
                            if x == 0 { 0 } else { x - (8 << 23) }
                        })
                    });
                    set(ls, at(out, 8 * i + 4 * j), &v);
                }
            }
        }
        0x60 => {
            let v = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| ls.q(at(from, i)).0);
            pack_vectors(ls, to, &v);
        }
        0x64 => {
            let v = angles(f, r[3], r[3]);
            r[3] = [v[0], v[1], 0, 0];
        }
        0x68 => {
            r[3] = pack_directions(f, [r[3], r[4], r[5], r[6]]);
        }
        _ => return false,
    }
    true
}

/// `w` in the lanes of `o`'s kind.
#[inline(always)]
fn lane_v<L: Lanes>(_: &L, w: W) -> L::V {
    L::v(w)
}
