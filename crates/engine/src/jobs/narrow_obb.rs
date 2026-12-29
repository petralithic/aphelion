//! Narrow-phase collision: a capsule against a box (the narrow job's overlay module
//! sub_DBFC80_11580, function 0x12B00 with its tails and its call of 0x11E38), in Rust.
//!
//! The capsule's segment goes into the box's own axes, where the box is the ranges -h to h
//! ([`nearest`], 0x11E38). There the squared distance from a point sliding along the segment to
//! the box is a piecewise quadratic, whose slope only grows: each axis adds a term while the
//! point is outside that axis' range. The search walks the crossings of those ranges in order
//! until the slope stops being negative, then takes the zero between the last two crossings (or
//! an end of the segment). [`touch`] (the rest of 0x12B00) compares the distance there with the
//! radius and takes the points and the normal back to the world.
//!
//! The float ops are the lifted code's, on the same words in the same order, one axis per lane
//! ([`Lanes`]), on a host block that reruns on [`Fpu`]'s exact ops when a value leaves the
//! host's range. The module is compiled to the SPU ABI: scratch registers may differ from the
//! lifted code's, while local store, the dead stack below the frame included, is the same.

use super::lanes::{HALF, Lanes, ONE, SIGN, ld, run, st, sum3};
use super::narrow_box::root;
use super::spu_ops::{Regs, W, fill};
use perihelion_runtime::spu::float::{self, Fpu};

const TWO: u32 = 0x4000_0000;
/// Word 3 the module gives its points (0x13010).
const POINT_W: u32 = 0x3F80_3F80;
/// The distance above which the normal is the points' own direction (about 1e-4).
const APART: u32 = 0x38D1_B717;
/// The squared length above which that direction is normalized, else it is x (about 1e-7).
const LONG: u32 = 0x33D6_0000;
/// The constants 0x12B00 reads, by address in the module's own frame.
const CONSTS: [(u32, W); 5] = [
    (0x13010, [0, 0, 0, POINT_W]),
    (0x13020, [ONE, 0, 0, 0]),
    (
        0x13030,
        [0x0001_0203, 0x1011_1213, 0x0405_0607, 0x1415_1617],
    ),
    (
        0x13040,
        [0x0809_0A0B, 0x1819_1A1B, 0x0C0D_0E0F, 0x1C1D_1E1F],
    ),
    (0x130E0, [SIGN, SIGN, SIGN, 0]),
];

fn gt(a: u32, b: u32) -> bool {
    float::fcgt(a, b) != 0
}

/// `w` with another word 3.
const fn with_w([x, y, z, _]: W, w: u32) -> W {
    [x, y, z, w]
}

/// `a / b` as the SPU code refines it: frest, fi and one Newton step.
#[inline(always)]
fn div<L: Lanes>(o: &mut L, a: L::V, b: L::V) -> L::V {
    let est = L::recip(b);
    let y = o.fm(a, est);
    let e = o.fnms(y, b, a);
    o.fma(e, est, y)
}

/// [`div`] where `b` may be 0 along with `a` (a capsule of no length): the estimate, whatever it
/// is, multiplies only zeros there.
#[inline(always)]
fn div_flat<L: Lanes>(o: &mut L, a: L::V, b: L::V) -> L::V {
    let flat = L::flat(b);
    o.need_zero(flat, a);
    let est = L::sel(flat, L::dup(ONE), L::recip(b));
    let y = o.fm(a, est);
    let e = o.fnms(y, b, a);
    o.fma(e, est, y)
}

/// `m`'s first three quadwords scaled by `x`'s words and added up, from `first` when there is
/// one.
#[inline(always)]
fn combine<L: Lanes>(o: &mut L, m: [L::V; 3], x: W, first: Option<L::V>) -> L::V {
    let [a, b, c] = [x[0], x[1], x[2]].map(L::dup);
    let s = match first {
        Some(f) => o.fma(m[0], a, f),
        None => o.fm(m[0], a),
    };
    let s = o.fma(m[1], b, s);
    o.fma(m[2], c, s)
}

/// The slope's terms: `s` plus (or minus) `dd * x` for each axis the point is outside of.
#[inline(always)]
fn slope<L: Lanes>(o: &mut L, region: W, dd: W, x: W, minus: bool) -> u32 {
    let mut s = L::dup(0);
    for k in 0..3 {
        if region[k] != 0 {
            let (a, b) = (L::dup(dd[k]), L::dup(x[k]));
            s = if minus {
                o.fnms(a, b, s)
            } else {
                o.fma(b, a, s)
            };
        }
    }
    L::w(s)[0]
}

/// What 0x11E38 works out: the nearest points (words 0 to 2), the axis the segment's point is
/// deepest along, and the arrays it leaves in its frame.
#[derive(Debug, PartialEq, Eq)]
struct Nearest {
    on_segment: W,
    on_box: W,
    axis: W,
    region: W,
    dd: W,
    clamped: W,
    dir: W,
    p: W,
    d: W,
    t: W,
    side: W,
}

/// 0x11E38 for the segment `p0` to `p1` and the half sizes `h` (word 3 is 1), the points' word 3
/// being 0.
#[inline(always)]
fn nearest<L: Lanes>(o: &mut L, p0: L::V, p1: L::V, h: W) -> Nearest {
    let (zero, one, sign, hv) = (L::dup(0), L::dup(ONE), L::dup(SIGN), L::v(h));
    let neg_h = L::xor(hv, sign);
    let d = o.fs(p1, p0);
    let d = L::flush(d);
    let p = L::flush(p0);
    // Each axis turned so that the segment runs up it.
    let down = L::and(L::gt(zero, d), sign);
    let (dir, org) = (L::xor(d, down), L::xor(p, down));
    let side = L::xor(one, down);
    // Where it is (below the box, in it, above it), and when it next crosses a face.
    let moves = L::gt(dir, zero);
    let by = L::sel(moves, dir, one);
    let below = L::gt(neg_h, org);
    let above = L::gt(org, hv);
    let to_low = o.fs(neg_h, org);
    let to_high = o.fs(hv, org);
    let first = div(o, L::sel(below, to_low, to_high), by);
    let leave = L::w(L::flush(div(o, to_high, by)));
    let mut t = L::w(L::sel(moves, L::flush(first), L::dup(TWO)));
    let (below, above) = (L::w(L::and(below, moves)), L::w(L::and(above, moves)));
    let mut region: W = std::array::from_fn(|k| {
        if below[k] != 0 {
            u32::MAX
        } else {
            u32::from(above[k] != 0)
        }
    });
    let dd = o.fm(dir, dir);
    let dd = L::w(L::flush(dd));

    let mut now = slope(o, region, dd, t, true);
    let mut at = 0;
    if gt(0, now) {
        let mut last = 0;
        at = loop {
            let mut next = ONE;
            for &x in &t[..3] {
                if gt(x, last) && gt(ONE, x) && gt(next, x) {
                    next = x;
                }
            }
            let left = o.fs(L::dup(next), L::v(t));
            let after = slope(o, region, dd, L::w(left), false);
            if !gt(0, after) {
                let width = o.fs(L::dup(next), L::dup(last));
                let rise = o.fs(L::dup(after), L::dup(now));
                let rate = div(o, rise, width);
                let back = div(o, L::dup(now), rate);
                let x = o.fs(L::dup(last), back);
                break L::w(L::flush(x))[0];
            }
            for k in 0..3 {
                if float::key(t[k]) == float::key(next) {
                    region[k] = region[k].wrapping_add(1);
                    t[k] = leave[k];
                }
            }
            (last, now) = (next, after);
            if !gt(ONE, next) {
                break ONE;
            }
        };
    }

    let at = L::dup(at);
    let on_segment = o.fma(at, d, p0);
    let v = o.fma(at, dir, org);
    let v = o.fm(v, side);
    let v = L::flush(v);
    let clamped = L::sel(L::gt(neg_h, v), neg_h, L::sel(L::gt(v, hv), hv, v));
    let on_box = o.fa(clamped, zero);
    let on_box = L::w(L::flush(on_box));
    // The axis on which the point is furthest out for the box's size.
    let deep = div(o, L::v(on_box.map(|x| x & !SIGN)), hv);
    let deep = L::w(L::flush(deep));
    let mut k = 0;
    for j in 1..3 {
        if gt(deep[j], deep[k]) {
            k = j;
        }
    }
    let mut axis = [0; 4];
    axis[k] = ONE | if gt(0, on_box[k]) { SIGN } else { 0 };
    Nearest {
        on_segment: L::w(L::flush(on_segment)),
        on_box,
        axis,
        region,
        dd,
        clamped: L::w(clamped),
        dir: L::w(dir),
        p: L::w(p),
        d: L::w(d),
        t,
        side: L::w(side),
    }
}

/// A capsule that touches: the points and the normal in the world, and how far along the
/// segment it is (0x12D78).
#[derive(Debug, PartialEq, Eq)]
struct Touch {
    on_segment: W,
    on_box: W,
    normal: W,
    along: u32,
}

/// What 0x12B00 works out.
#[derive(Debug, PartialEq, Eq)]
struct Found {
    near: Nearest,
    normal: W,
    gap: u32,
    touch: Option<Touch>,
}

/// 0x12B00 for the segment `a` to `b` with the radius `rad`, and the box's axes and center `m`
/// (word 3 of all of them 0) and half sizes `h`.
#[inline(always)]
fn touch<L: Lanes>(o: &mut L, [a, b]: [W; 2], rad: u32, m: [W; 4], h: W) -> Found {
    let m = m.map(L::v);
    let [x, y, z, _] = L::tr([m[0], m[1], m[2], L::dup(0)]);
    let to_box = |o: &mut L, p: W| {
        let p = o.fs(L::v(p), m[3]);
        combine(o, [x, y, z], L::w(p), None)
    };
    let p0 = to_box(o, a);
    let p1 = to_box(o, b);
    let near = nearest(o, p0, p1, h);

    let (q1, q2) = (L::v(near.on_segment), L::v(near.on_box));
    let length = |o: &mut L, v: L::V| {
        let vv = L::w(o.fm(v, v));
        sum3(o, [vv[0], vv[1], vv[2]].map(L::dup))
    };
    let from_box = o.fs(q1, q2);
    let far2 = length(o, from_box);
    let dist = root(o, far2);
    let gap = o.fs(dist, L::dup(rad));
    let gap = L::w(L::flush(gap))[0];
    let mut normal = near.axis;
    if gt(L::w(dist)[0], APART) {
        normal = if gt(L::w(far2)[0], LONG) {
            let est = L::rsqrt(far2);
            let sq = o.fm(est, est);
            let half = o.fm(est, L::dup(HALF));
            let e = o.fnms(far2, sq, L::dup(ONE));
            let inv = o.fma(e, half, est);
            let n = o.fm(from_box, inv);
            L::w(L::flush(n))
        } else {
            [ONE, 0, 0, 0]
        };
    }
    let touch = (!gt(gap, 0)).then(|| {
        let whole = o.fs(p0, p1);
        let whole = length(o, whole);
        let part = o.fs(p0, q1);
        let part = length(o, part);
        let (whole, part) = (root(o, whole), root(o, part));
        let along = div_flat(o, part, whole);
        let axes = [m[0], m[1], m[2]];
        let on_segment = combine(o, axes, near.on_segment, Some(m[3]));
        let on_box = combine(o, axes, near.on_box, Some(m[3]));
        let n = combine(o, axes, normal, None);
        Touch {
            on_segment: L::w(L::flush(on_segment)),
            on_box: L::w(L::flush(on_box)),
            normal: L::w(L::flush(n)),
            along: L::w(L::flush(along))[0],
        }
    });
    Found {
        near,
        normal,
        gap,
        touch,
    }
}

/// The callee-saved registers 0x12B00 keeps, from r1 - 0x10 down.
const SAVED: [usize; 11] = [80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 126];

/// The lifted function 0x12B00 with its tails and call, whole: the capsule at r3 (its ends at
/// 0x10 and 0x20, the radius in the first one's word 3) against the box at r4 (its x, y and z
/// axes at 0x10, 0x20 and 0x30, the half sizes in their word 3, its center at 0x40). r5's block
/// gets the points on the segment and the box, the normal away from the segment and the one
/// towards it, the gap (word 2 at 0x50) and, when they touch, the fraction along the segment
/// (word 1 at 0x60). r3 returns 1 when they touch.
///
/// It works out everything before it stores anything, so it can decline (false): for pointers
/// off their alignment and constants that are not the module's at the frame `delta`.
pub fn capsule_box(ls: *mut u8, r: &mut Regs, delta: u32) -> bool {
    let (seg, obb, out, sp) = (r[3][0], r[4][0], r[5][0], r[1][0]);
    let own = |&(at, want): &(u32, W)| ld(ls, at.wrapping_add(delta)) == want;
    if sp & 15 != 0 || !CONSTS.iter().all(own) {
        return false;
    }
    let ends = [0x10, 0x20].map(|k| ld(ls, seg.wrapping_add(k)));
    let rad = ends[0][3];
    let m = [0x10, 0x20, 0x30, 0x40].map(|k| ld(ls, obb.wrapping_add(k)));
    let h = [m[0][3], m[1][3], m[2][3], ONE];
    let (ends, m) = (ends.map(|e| with_w(e, 0)), m.map(|q| with_w(q, 0)));
    let f = Fpu::current();
    let found = run!(f, |o| touch(o, ends, rad, m, h));

    for (k, reg) in SAVED.into_iter().enumerate() {
        st(ls, sp.wrapping_sub(0x10 * (k as u32 + 1)), r[reg]);
    }
    st(ls, sp.wrapping_add(0x10), r[0]);
    st(ls, sp.wrapping_sub(0xD0), r[1]);
    let frame = sp.wrapping_sub(0xD0 + 0xA0);
    st(ls, frame, r[1].map(|w| w.wrapping_sub(0xD0)));
    let n = &found.near;
    let arrays = [n.region, n.dd, n.clamped, n.dir, n.p, n.d, n.t, n.side];
    for (k, w) in arrays.into_iter().enumerate() {
        let at = frame.wrapping_add(0x20 + 0x10 * k as u32);
        st(ls, at, with_w(w, ld(ls, at)[3]));
    }

    let at = |k: u32| out.wrapping_add(k);
    let point = |k: u32, p: W| st(ls, at(k), with_w(p, POINT_W));
    st(ls, at(0x40), with_w(ld(ls, at(0x40)), 0));
    let mut kept = ld(ls, at(0x50));
    kept[2] = found.gap;
    st(ls, at(0x50), kept);
    if let Some(t) = &found.touch {
        point(0, t.on_segment);
        point(0x10, t.on_box);
        st(ls, at(0x20), with_w(t.normal.map(|w| w ^ SIGN), 0));
        st(ls, at(0x30), with_w(t.normal, 0));
        let mut kept = ld(ls, at(0x60));
        kept[1] = t.along;
        st(ls, at(0x60), kept);
    } else {
        point(0, n.on_segment);
        point(0x10, n.on_box);
        st(ls, at(0x20), with_w(ld(ls, at(0x20)), 0));
        st(ls, at(0x30), with_w(found.normal, 0));
    }
    r[3] = fill(u32::from(found.touch.is_some()));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::spu_ops::{Loose, Rng, in_spu_float_mode};

    /// The block gives the exact ops' words whenever it stays in range, on segments through,
    /// beside and along boxes, of no length, and still on an axis.
    #[test]
    fn the_block_is_the_exact_ops() {
        in_spu_float_mode(|| {
            let (mut g, f) = (Rng(0x12B00), Fpu::exact());
            let (mut fast, mut hits, n) = (0, 0, 60_000);
            for k in 0..n {
                let s = [0.1, 1.0, 20.0][k % 3];
                let xyz = |w: W| with_w(w, 0);
                let mut m: [W; 4] = std::array::from_fn(|_| xyz(g.q(1.0)));
                m[3] = xyz(g.q(100.0));
                if k % 5 == 0 {
                    m[..3].copy_from_slice(&[[ONE, 0, 0, 0], [0, ONE, 0, 0], [0, 0, ONE, 0]]);
                }
                let h = with_w(g.q(1.0).map(|w| w & !SIGN), ONE);
                let mut ends = [0, 1].map(|_| xyz(f.fa4(m[3], g.q(s))));
                match k % 7 {
                    0 => ends[1] = ends[0],
                    1 => ends[1][1] = ends[0][1],
                    2 => ends[0] = m[3],
                    _ => {}
                }
                let rad = g.f(s) & !SIGN;
                let o = &mut Loose::new();
                let got = touch(o, ends, rad, m, h);
                if o.in_range() {
                    let want = touch(&mut { f }, ends, rad, m, h);
                    assert_eq!(got, want, "{ends:X?} {rad:X} {m:X?} {h:X?}");
                    fast += 1;
                    hits += u32::from(got.touch.is_some());
                }
            }
            // About three in ten draw an extended-range word, which only the exact ops take.
            assert!(fast > n / 2, "the block took {fast} of {n}");
            assert!(hits > 1000, "{hits} touched");
        });
    }
}
