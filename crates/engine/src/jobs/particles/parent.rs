//! The functions the particle job (job_B68E80) gives its modules, by their offset in its table at
//! local store 0x1E200.

use crate::jobs::simd::map;
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::pack;
use crate::jobs::fields::{from_int, from_uint, to_int};
use crate::jobs::lanes::{HALF, Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::{Regs, W};

/// Where the particles' shared data is, its random numbers 1856 bytes in.
const SHARED: u32 = 0x2_1C40;
const RANDOMS: u32 = 1856;
/// Which of the 128 random quadwords was taken last.
const RANDOM_AT: u32 = 0x2_2040;
/// The generator's eight halfwords.
const RANDOM: u32 = 0x2_2050;
/// The camera's field of view, in degrees.
const VIEW: u32 = 0x2_0E00;

const FOUR_FIFTHS: u32 = 0x3F4C_CCCC;
const FIFTH: u32 = 0x3E4C_CCCC;
const SOME: u32 = 0x3E19_9999;
/// Squared lengths up to this count as none.
const TINY: u32 = 0x33D6_0000;
pub const X_AXIS: W = [ONE, 0, 0, 0];

pub type M3<L> = [<L as Lanes>::V; 3];

/// The words of `x`, zeros as the SPU's.
#[inline(always)]
pub fn words<L: Lanes>(x: L::V) -> W {
    L::w(L::flush(x))
}

/// Word `I` of `x` in every lane.
#[inline(always)]
pub fn splat<const I: usize, L: Lanes>(x: L::V) -> L::V {
    L::dup(L::w(x)[I])
}

/// x + y + z in every lane.
#[inline(always)]
pub fn sum<L: Lanes>(o: &mut L, x: L::V) -> L::V {
    let [x, y, z, _] = L::w(x);
    let s = o.fa(L::dup(x), L::dup(y));
    o.fa(s, L::dup(z))
}

/// At 34: the next of the 128 random quadwords, each word from -1 to 1.
pub fn next_random(ls: &mut Ls) -> W {
    let at = ls.q(RANDOM_AT).0.map(|x| x.wrapping_add(1) & 127);
    ls.set_q(RANDOM_AT, Q(at));
    let from = ls.w(SHARED).wrapping_add(RANDOMS + 16 * at[0]);
    ls.q(from).0
}

/// The generator's halfwords after `x`.
pub fn step(x: W) -> W {
    let step = |x: u32| (x & 0xFFFF).wrapping_mul(0xB97D).wrapping_add(1) & 0xFFFF;
    x.map(|x| step(x >> 16) << 16 | step(x))
}

/// At 28: the generator's next words, two halfwords each.
pub fn next_bits(ls: &mut Ls) -> W {
    let next = step(ls.q(RANDOM).0);
    ls.set_q(RANDOM, Q(next));
    next
}

/// `x`'s exponent `by` lower, for conversions that divide by a power of two. Not for 0.
pub const fn lower(x: u32, by: u32) -> u32 {
    if x == 0 { 0 } else { x - (by << 23) }
}

/// At 2C: four random numbers from 0 to 1.
pub fn next_unit(ls: &mut Ls) -> W {
    next_bits(ls).map(|x| lower(from_uint(x), 32))
}

/// At 30: four from -1 to 1.
pub fn next_signed(ls: &mut Ls) -> W {
    next_bits(ls).map(|x| lower(from_int(x), 31))
}

/// At 38 and 3C: `x` with up to `part` of itself added or taken away, by a random number.
#[inline(always)]
pub fn vary<L: Lanes>(o: &mut L, part: L::V, x: L::V, random: L::V) -> L::V {
    let most = o.fm(x, part);
    o.fma(most, random, x)
}

/// The sine and cosine of each lane.
#[inline(always)]
pub fn sin_cos<L: Lanes>(o: &mut L, x: L::V) -> (L::V, L::V) {
    let turns = o.fm(x, L::dup(0x3F22_F983));
    let half = L::sel(L::dup(SIGN), turns, L::dup(HALF));
    let quarter = L::w(o.fa(turns, half)).map(|q| to_int(q, 0));
    let whole = L::v(quarter.map(from_int));
    let r = o.fnms(whole, L::dup(0x3FC9_0FD9), x);
    let r = o.fnms(whole, L::dup(0x33A2_2168), r);
    let r2 = o.fm(r, r);
    let c = o.fma(r2, L::dup(0xBAB2_4992), L::dup(0x3D2A_A035));
    let s = o.fma(r2, L::dup(0xB94C_8C6D), L::dup(0x3C08_8342));
    let r3 = o.fm(r2, r);
    let c = o.fma(c, r2, L::dup(0xBEFF_FFDF));
    let s = o.fma(s, r2, L::dup(0xBE2A_AAA1));
    let c = L::flush(o.fma(c, r2, L::dup(ONE)));
    let s = L::flush(o.fma(s, r3, r));
    let turn = |q: W| {
        let odd = L::v(q.map(|q| (q & 1).wrapping_neg()));
        let sign = L::v(q.map(|q| (q & 2) << 30));
        L::xor(L::sel(odd, c, s), sign)
    };
    (turn(quarter), turn(quarter.map(|q| q.wrapping_add(1))))
}

/// At 00: `a x b`, its x again in the last word.
#[inline(always)]
pub fn cross<L: Lanes>(o: &mut L, a: L::V, b: L::V) -> L::V {
    let turn = |v: L::V| {
        let [x, y, z, _] = L::w(v);
        L::v([y, z, x, x])
    };
    let m = o.fm(a, turn(b));
    let v = o.fnms(turn(a), b, m);
    turn(v)
}

/// `v`'s first three words by the rows of `m`.
#[inline(always)]
pub fn turn<L: Lanes>(o: &mut L, v: L::V, m: M3<L>) -> L::V {
    let [x, y, z, _] = L::w(v);
    let r = o.fm(m[0], L::dup(x));
    let r = o.fma(m[1], L::dup(y), r);
    o.fma(m[2], L::dup(z), r)
}

/// At 08: the rows of `a` by those of `b`.
#[inline(always)]
pub fn mul3<L: Lanes>(o: &mut L, a: M3<L>, b: M3<L>) -> M3<L> {
    map!(a, |v| turn(o, v, b))
}

/// At 04: [`mul3`] of four rows and columns.
#[inline(always)]
pub fn mul4<L: Lanes>(o: &mut L, a: [L::V; 4], b: [L::V; 4]) -> [L::V; 4] {
    map!(a, |v| {
        let r = turn(o, v, [b[0], b[1], b[2]]);
        o.fma(b[3], splat::<3, L>(v), r)
    })
}

/// At 0C: a turn and a place the other way round.
#[inline(always)]
pub fn inverse<L: Lanes>(o: &mut L, m: [L::V; 4]) -> [L::V; 4] {
    let [a, b, c, at] = m;
    let at = L::xor(at, L::v([SIGN, SIGN, SIGN, 0]));
    let [x, y, z, _] = L::tr([a, b, c, L::dup(0)]);
    let to = turn(o, at, [x, y, z]);
    [x, y, z, L::sel(L::v([0, 0, 0, !0]), at, L::flush(to))]
}

/// The matrix of a quaternion (0x1CD20).
#[inline(always)]
pub fn from_quaternion<L: Lanes>(o: &mut L, q: L::V) -> M3<L> {
    let two = o.fa(q, q);
    let yzx = |v: L::V| {
        let [x, y, z, _] = L::w(v);
        L::v([y, z, x, x])
    };
    let zxy = |v: L::V| {
        let [x, y, z, _] = L::w(v);
        L::v([z, x, y, x])
    };
    let w = splat::<3, L>(two);
    let (q1, q2) = (yzx(q), zxy(q));
    let sides = o.fm(q1, two);
    let main = o.fnms(q1, yzx(two), L::dup(ONE));
    let by_w = o.fm(q1, w);
    let less = o.fnms(q2, w, sides);
    let main = o.fnms(q2, zxy(two), main);
    let more = o.fma(q2, two, by_w);
    let (less, main, more) = (words::<L>(less), words::<L>(main), words::<L>(more));
    [
        L::v([main[0], more[1], less[2], 0]),
        L::v([less[0], main[1], more[2], 0]),
        L::v([more[0], less[1], main[2], 0]),
    ]
}

/// At 10: the turn by `angle` (in every lane) round `axis`.
#[inline(always)]
pub fn about<L: Lanes>(o: &mut L, axis: L::V, angle: L::V) -> M3<L> {
    let half = o.fm(angle, L::dup(HALF));
    let (s, c) = sin_cos(o, splat::<0, L>(half));
    let v = o.fm(axis, s);
    let q = L::sel(L::v([0, 0, 0, !0]), c, v);
    from_quaternion(o, q)
}

/// At 14: the turn by three angles.
#[inline(always)]
pub fn by_angles<L: Lanes>(o: &mut L, angles: L::V) -> M3<L> {
    let (s, c) = sin_cos(o, L::and(angles, L::v([!0, !0, !0, 0])));
    let ([sx, sy, sz, _], [cx, cy, cz, _]) = (L::w(s), L::w(c));
    // Four products at a time: what z turns, by the cosine and sine of x.
    let part = o.fm(L::v([sz, sz, sy, sy]), L::v([cx, sx, cx, sx]));
    let [zc, zs, yc, ys] = L::w(part);
    let straight = o.fm(L::v([cy, cz, cz, cy]), L::v([cz, sx ^ SIGN, cx, cx]));
    let [xx, zy, yy, cycx] = words::<L>(straight);
    let more = o.fm(L::v([sy ^ SIGN, cy, 0, 0]), L::v([cz, sx, 0, 0]));
    let [xz, cysx, ..] = words::<L>(more);
    let yx = o.fnms(L::dup(cy), L::dup(zc), L::dup(ys));
    let rest = o.fma(
        L::v([cy, sy ^ SIGN, sy, 0]),
        L::v([zs, zs, zc, 0]),
        L::v([yc, cycx, cysx, 0]),
    );
    let (yx, [zx, zz, yz, _]) = (words::<L>(yx)[0], words::<L>(rest));
    [
        L::v([xx, sz, xz, 0]),
        L::v([yx, yy, yz, 0]),
        L::v([zx, zy, zz, 0]),
    ]
}

/// The rows of the face `face`'s turn, at 24. Faces above 5 take `b`'s rows.
#[inline(always)]
pub fn face_rows(face: u32, a: [W; 3], b: [W; 3]) -> [W; 3] {
    let face = face & 0xFF;
    let [r0, r1, r2] = if face > 5 { b } else { a };
    let n = face & 7;
    let sign = |on: bool, r: W| if on { r.map(|x| x ^ SIGN) } else { r };
    let (two, four) = (n & 2 != 0, n & 4 != 0);
    [
        sign(n == 1 || n == 5, if four { r2 } else { r0 }),
        sign(n == 2, if two { r2 } else { r1 }),
        sign(
            matches!(n, 1 | 3 | 4),
            if four {
                r0
            } else if two {
                r1
            } else {
                r2
            },
        ),
    ]
}

/// At 20: the face's way out. Faces above 5 take `a`'s rows.
#[inline(always)]
pub fn face_out(face: u32, a: [W; 3], b: [W; 3]) -> W {
    let face = face & 0xFF;
    let [r0, r1, r2] = if face > 5 { a } else { b };
    let r = match (face & 4 != 0, face & 2 != 0) {
        (true, _) => r0,
        (_, true) => r1,
        _ => r2,
    };
    r.map(|x| x ^ (face & 1) << 31)
}

/// The length's inverse from its square, every lane its own.
#[inline(always)]
pub fn inverse_length<L: Lanes>(o: &mut L, square: L::V) -> L::V {
    let y = L::rsqrt(square);
    let y2 = o.fm(y, y);
    let half = o.fm(y, L::dup(HALF));
    let rest = o.fnms(square, y2, L::dup(ONE));
    o.fma(rest, half, y)
}

/// No more than `most`, then no less than `least`.
#[inline(always)]
pub fn clamp<L: Lanes>(x: L::V, least: L::V, most: L::V) -> L::V {
    let x = L::sel(L::gt_spu(x, most), most, x);
    L::sel(L::gt_spu(x, least), x, least)
}

/// At 1C: how many pieces to draw the curve of `p` in, 3 to 40: more the more it bends, the wider
/// it is and the narrower the view.
#[inline(always)]
pub fn pieces<L: Lanes>(o: &mut L, ls: &Ls, p: [L::V; 4], width: L::V) -> L::V {
    let c = L::dup;
    let one = c(ONE);
    let mut way = |a: L::V, b: L::V| {
        let d = o.fs(b, a);
        let square = o.fm(d, d);
        let square = sum(o, square);
        let near = inverse_length(o, square);
        let d = o.fm(d, near);
        L::sel(L::gt_spu(square, c(TINY)), d, L::v(X_AXIS))
    };
    let (a, b, d) = (way(p[0], p[1]), way(p[1], p[2]), way(p[2], p[3]));
    let view = o.fs(c(ls.w(VIEW)), c(0x40A0_0000));
    let view = o.fm(view, c(0x3B13_459B));
    let view = clamp::<L>(view, c(0), one);
    let far = o.fs(one, view);
    let far = o.fm(far, far);
    let far = o.fma(far, far, far);
    let far = o.fnms(far, c(HALF), one);
    let far = o.fma(far, c(0xBF73_3331), c(0x3F8C_CCCC));
    let width = o.fs(splat::<0, L>(width), c(0x3C23_D70A));
    let width = o.fm(width, c(0x3DCC_CCCE));
    let width = clamp::<L>(width, c(0x3E80_0000), one);
    let first = o.fm(a, b);
    let first = sum(o, first);
    let second = o.fm(b, d);
    let second = sum(o, second);
    let bend = o.fs(c(0x4000_0000), first);
    let bend = o.fs(bend, second);
    let n = o.fma(bend, c(FIFTH), c(SOME));
    let n = o.fm(n, width);
    let n = o.fm(n, far);
    let n = o.fma(n, c(0x4214_0000), c(0x4040_0000));
    let n = clamp::<L>(n, c(0x4040_0000), c(0x4220_0000));
    L::dup(from_int(to_int(L::w(n)[0], 0)))
}

/// At 18: the curve from `a` going `da` to `b` going `db`, as four points, and how long it is
/// straight across.
#[inline(always)]
pub fn curve<L: Lanes>(o: &mut L, [a, da, b, db]: [L::V; 4]) -> ([L::V; 4], L::V) {
    let c = L::dup;
    let across = o.fs(b, a);
    let square = o.fm(across, across);
    let square = sum(o, square);
    let along = o.fm(da, db);
    let along = sum(o, along);
    let near = inverse_length(o, square);
    let long = o.fm(near, square);
    let long = L::sel(L::gt_spu(square, c(0)), long, c(0));
    let turn = o.fs(c(ONE), along);
    let turn = o.fa(turn, c(SOME));
    let turn = o.fm(turn, c(FOUR_FIFTHS));
    let out = o.fm(long, c(FIFTH));
    let out = o.fma(out, turn, out);
    let first = o.fma(da, out, a);
    let second = o.fnms(db, out, b);
    ([a, L::flush(first), L::flush(second), b], long)
}

/// Three rows from the store.
#[inline(always)]
pub fn rows(ls: &Ls, at: u32) -> [W; 3] {
    [0, 16, 32].map(|i| ls.q(at.wrapping_add(i)).0)
}

pub fn set_rows(ls: &mut Ls, at: u32, rows: &[W]) {
    for (i, r) in (0..).zip(rows) {
        ls.set_q(at.wrapping_add(16 * i), Q(*r));
    }
}

/// The function at `offset` of the table, called as the SPU code would; whether it's one of
/// these. For comparing them with the parent's own.
pub fn call(ls: &mut Ls, r: &mut Regs, f: Fpu, offset: u32) -> bool {
    let four = |ls: &Ls, at: u32| [0, 16, 32, 48].map(|i| ls.q(at.wrapping_add(i)).0);
    #[inline(always)]
    fn v3<L: Lanes>(_: &L, m: [W; 3]) -> M3<L> {
        m.map(L::v)
    }
    #[inline(always)]
    fn v4<L: Lanes>(_: &L, m: [W; 4]) -> [L::V; 4] {
        m.map(L::v)
    }
    #[inline(always)]
    fn w3<L: Lanes>(_: &L, m: M3<L>) -> [W; 3] {
        m.map(words::<L>)
    }
    #[inline(always)]
    fn w4<L: Lanes>(_: &L, m: [L::V; 4]) -> [W; 4] {
        m.map(words::<L>)
    }
    // For what has numbers only copied, which keep any that are too small to count.
    #[inline(always)]
    fn as_is<L: Lanes>(_: &L, m: [L::V; 4]) -> [W; 4] {
        m.map(L::w)
    }
    #[inline(always)]
    fn w1<L: Lanes>(_: &L, v: L::V) -> W {
        words::<L>(v)
    }
    #[inline(always)]
    fn v1<L: Lanes>(_: &L, v: W) -> L::V {
        L::v(v)
    }
    let out = r[3][0];
    let (a, b) = (r[4][0], r[5][0]);
    match offset {
        0x00 => {
            r[3] = run!(f, |o| {
                let (a, b) = (v1(o, r[3]), v1(o, r[4]));
                let v = cross(o, a, b);
                w1(o, v)
            });
        }
        0x04 => {
            let (a, b) = (four(ls, a), four(ls, b));
            let m = run!(f, |o| {
                let (a, b) = (v4(o, a), v4(o, b));
                let m = mul4(o, a, b);
                w4(o, m)
            });
            set_rows(ls, out, &m);
        }
        0x08 => {
            let (a, b) = (rows(ls, a), rows(ls, b));
            let m = run!(f, |o| {
                let (a, b) = (v3(o, a), v3(o, b));
                let m = mul3(o, a, b);
                w3(o, m)
            });
            set_rows(ls, out, &m);
        }
        0x0C => {
            let a = four(ls, a);
            let m = run!(f, |o| {
                let a = v4(o, a);
                let m = inverse(o, a);
                as_is(o, m)
            });
            set_rows(ls, out, &m);
        }
        0x10 => {
            let m = run!(f, |o| {
                let (axis, angle) = (v1(o, r[4]), v1(o, r[5]));
                let m = about(o, axis, angle);
                w3(o, m)
            });
            set_rows(ls, out, &m);
        }
        0x14 => {
            let m = run!(f, |o| {
                let angles = v1(o, r[4]);
                let m = by_angles(o, angles);
                w3(o, m)
            });
            set_rows(ls, out, &m);
        }
        0x18 => {
            let (p, n) = run!(f, |o| {
                let ends = v4(o, [r[3], r[4], r[5], r[6]]);
                let (p, long) = curve(o, ends);
                let n = pieces(o, ls, p, long);
                (as_is(o, p), w1(o, n))
            });
            set_rows(ls, r[7][0], &p);
            r[3] = n;
        }
        0x1C => {
            r[3] = run!(f, |o| {
                let width = v1(o, r[7]);
                let p = v4(o, [r[3], r[4], r[5], r[6]]);
                let n = pieces(o, ls, p, width);
                w1(o, n)
            });
        }
        0x20 => r[3] = face_out(r[3][0], rows(ls, a), rows(ls, b)),
        0x24 => {
            let m = face_rows(a, rows(ls, b), rows(ls, r[6][0]));
            set_rows(ls, out, &m);
        }
        0x28 => r[3] = next_bits(ls),
        0x2C => r[3] = next_unit(ls),
        0x30 => r[3] = next_signed(ls),
        0x34 => r[3] = next_random(ls),
        0x38 | 0x3C => {
            let random = if offset == 0x38 {
                next_signed(ls)
            } else {
                [next_random(ls)[0]; 4]
            };
            r[3] = run!(f, |o| {
                let (part, x, random) = (v1(o, r[3]), v1(o, r[4]), v1(o, random));
                let v = vary(o, part, x, random);
                w1(o, v)
            });
        }
        _ => return pack::call(ls, r, f, offset),
    }
    true
}
