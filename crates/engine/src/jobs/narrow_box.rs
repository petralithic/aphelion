//! Narrow-phase collision: a moving sphere's path against a box, a sphere and a segment (the
//! narrow job's overlay module sub_DBBB80_11F00), in Rust.
//!
//! The path has a start `p`, a direction `d` and a radius, and each test looks for the time (a
//! fraction of `d`) it comes within the radius of its target, when that is before the best time
//! so far:
//!
//! - 0x12C70, a sphere ([`sphere`]): 0 when the path starts inside, else the smaller root of the
//!   quadratic.
//! - 0x12E40, a segment ([`edges`]): the path against the infinite cylinder around it, then where
//!   the point falls along it (kinds 1 to 3: on it, before its start, past its end).
//! - 0x13410, a box ([`capsule_box`]): a start inside or touching it, then the faces the path
//!   crosses, then its 8 corners as spheres and its 12 edges as segments.
//!
//! The kernels do the SPU's float ops on the same words in the same order, one corner or edge per
//! lane ([`Lanes`]), on a NEON block that reruns on [`Fpu`]'s exact ops when a value leaves the
//! host's range; the results are then taken in the lifted code's order. A lane past one of the
//! lifted code's early returns keeps computing on harmless inputs (1 in place of a divisor it
//! never divides by), so that it can't send the block to its rerun. The module is compiled to the
//! SPU ABI: scratch registers may differ from the lifted code's, while local store, the dead stack
//! below the frame included, is the same.

use super::lanes::{EPS, HALF, Lanes, ONE, SIGN, YZXX, cross, dot, ld, map3, map4, run, st, sum3};
use super::spu_ops::{Regs, W, fill};
use perihelion_runtime::spu::float::{self, Fpu};

/// Where 0x12E40 reads its shuffle, in the module's own frame.
const YZXX_AT: u32 = 0x13DE0;
const MINUS_TWO: u32 = 0xC000_0000;
const MINUS_FOUR: u32 = 0xC080_0000;

/// `1 / x` as the SPU code refines it: frest, fi and one Newton step.
#[inline(always)]
pub(super) fn inverse<L: Lanes>(o: &mut L, x: L::V) -> L::V {
    let (one, est) = (L::dup(ONE), L::recip(x));
    let y = o.fm(one, est);
    let e = o.fnms(y, x, one);
    o.fma(e, est, y)
}

/// `sqrt(x)` as the SPU code refines it: x times frsqest, fi and one Newton step, 0 where x is
/// not above 0.
#[inline(always)]
pub(super) fn root<L: Lanes>(o: &mut L, x: L::V) -> L::V {
    let (one, pos) = (L::dup(ONE), L::gt(x, L::dup(0)));
    let y = L::sel(pos, L::rsqrt(x), one);
    let y2 = o.fm(y, y);
    let half = o.fm(y, L::dup(HALF));
    let e = o.fnms(x, y2, one);
    let y = o.fma(e, half, y);
    L::and(o.fm(y, x), pos)
}

/// The lanes (bits) whose words `m` sets.
pub(super) fn bits(m: W) -> u32 {
    (0..4).fold(0, |b, k| b | (m[k] & 1) << k)
}

/// The path: `p`, `d`, and `d . d`.
#[derive(Clone, Copy, Debug)]
struct Path {
    p: W,
    d: W,
    dd: u32,
}

/// Four spheres' tests: the lanes the path starts inside, the ones it enters ahead (when that is
/// before the best time), the time, and the lanes 0x12CE0's assertion stops (the roots out of
/// order, which the arithmetic rules out).
pub(super) struct Spheres {
    pub(super) inside: u32,
    pub(super) ahead: u32,
    pub(super) t: W,
    pub(super) bad: u32,
}

/// 0x12CE0 for the spheres of squared radius `rr` around `c`, one per lane.
#[inline(always)]
fn spheres<L: Lanes>(o: &mut L, path: Path, rr: u32, c: [L::V; 4]) -> Spheres {
    let [cx, cy, cz, _] = L::tr(c);
    let (p, d) = (path.p.map(L::dup), path.d.map(L::dup));
    let zero = L::dup(0);
    let m = [o.fs(cx, p[0]), o.fs(cy, p[1]), o.fs(cz, p[2])];
    let mm = dot(o, m, m);
    let md = dot(o, [d[0], d[1], d[2]], m);
    let over = o.fs(mm, L::dup(rr));
    let outside = L::gt(over, zero);
    let dd = L::dup(path.dd);
    let k = o.fm(dd, L::dup(MINUS_FOUR));
    let b = o.fm(md, L::dup(MINUS_TWO));
    let k = o.fm(over, k);
    let disc = o.fma(b, b, k);
    let missed = L::gt(zero, disc);
    let inv = inverse(o, dd);
    let s = root(o, disc);
    let half = o.fm(inv, L::dup(HALF));
    let far = o.fs(s, b);
    let near = o.fs(L::xor(b, L::dup(SIGN)), s);
    let far = o.fm(half, far);
    let near = o.fm(half, near);
    let real = bits(L::w(outside)) & !bits(L::w(missed));
    Spheres {
        inside: !bits(L::w(outside)) & 15,
        ahead: real & !bits(L::w(L::gt(zero, near))),
        t: L::w(L::flush(near)),
        bad: real & bits(L::w(L::gt(near, far))),
    }
}

/// [`spheres`] past 0x12C80's test of the path's length, or None when it is too short to hit.
fn spheres_from(f: Fpu, path: Path, rr: u32, c: &[W; 4]) -> Option<Spheres> {
    if float::fcgt(EPS, path.dd) != 0 {
        return None;
    }
    Some(run!(f, |o| spheres(o, path, rr, lanes(o, c))))
}

#[inline(always)]
fn lanes<L: Lanes>(_: &L, c: &[W; 4]) -> [L::V; 4] {
    map4([0, 1, 2, 3], |k| L::v(c[k]))
}

impl Spheres {
    /// The time lane `k` takes when the best so far is `best`.
    pub(super) fn time(&self, k: usize, best: u32) -> Option<u32> {
        if self.inside >> k & 1 != 0 {
            return Some(0);
        }
        (self.ahead >> k & 1 != 0 && float::fcgt(best, self.t[k]) != 0).then_some(self.t[k])
    }
}

/// Four segments' tests. In the lanes of `hit` the path meets the cylinder at `t`, unless the
/// lane is in `timed` and `gate` (the root before it is made 0) is past the best time; then `q` is
/// the path's point, and `near` the segment's, for `kind` 1.
struct Edges {
    hit: u32,
    timed: u32,
    gate: W,
    t: W,
    q: [W; 4],
    near: [W; 4],
    /// The lanes whose point falls before the segment's start, and past its end.
    before: u32,
    past: u32,
    /// The lanes whose segment has no length (they run 0x12C70 instead).
    point: u32,
}

/// 0x12E40 for the segments `a` to `b`, one per lane, and the squared radius `rr`.
#[inline(always)]
fn edges<L: Lanes>(o: &mut L, path: Path, rr: u32, a: [L::V; 4], b: [L::V; 4]) -> Edges {
    let (a, b) = (L::tr(a), L::tr(b));
    let (p, d) = (path.p.map(L::dup), path.d.map(L::dup));
    let (zero, one, eps, rr) = (L::dup(0), L::dup(ONE), L::dup(EPS), L::dup(rr));
    let e4 = map4([0, 1, 2, 3], |i| o.fs(b[i], a[i]));
    let e = [e4[0], e4[1], e4[2]];
    let m = map3([0, 1, 2], |i| o.fs(p[i], a[i]));
    let d3 = [d[0], d[1], d[2]];
    let ee = dot(o, e, e);
    let point = L::gt(eps, ee);
    let n = cross(o, e, d3);
    let me = cross(o, e, m);
    // 0x12EC8: the quadratic for the cylinder.
    let (nn, mn, mm) = (dot(o, n, n), dot(o, me, n), dot(o, me, me));
    let slanted = L::gt(nn, eps);
    let c = o.fnms(ee, rr, mm);
    let k = o.fm(nn, L::dup(MINUS_FOUR));
    let b2 = o.fa(mn, mn);
    let k = o.fm(c, k);
    let disc = o.fma(b2, b2, k);
    let (points, slant) = (bits(L::w(point)), bits(L::w(slanted)));
    let real = slant & !bits(L::w(L::gt(zero, disc)));
    let flat = 15 & !slant;
    let mut out = Edges {
        hit: 0,
        timed: slant,
        gate: [0; 4],
        t: [0; 4],
        q: [[0; 4]; 4],
        near: [[0; 4]; 4],
        before: 0,
        past: 0,
        point: points,
    };
    if (real | flat) & !points == 0 {
        return out;
    }
    let s = root(o, disc);
    let inv = inverse(o, L::sel(slanted, nn, one));
    let half = o.fm(inv, L::dup(HALF));
    let t0 = o.fs(L::xor(b2, L::dup(SIGN)), s);
    let t0 = o.fm(half, t0);
    let behind = L::gt(zero, t0);
    // 0x13018: from inside the cylinder the time is 0, unless the path has left it already.
    let t1 = o.fs(s, b2);
    let t1 = o.fm(half, t1);
    let left = L::and(behind, L::gt(zero, t1));
    let mut hit = real & !bits(L::w(left));
    // 0x13038 and 0x130A8 divide by the segment's squared length with this estimate.
    let est = L::recip(L::sel(point, one, ee));
    let mut t = L::sel(behind, zero, t0);
    if flat & !points != 0 {
        // 0x13038: a path along the segment counts when it starts within the radius.
        let r28 = dot(o, m, e);
        let u = o.fm(r28, est);
        let r2 = o.fnms(u, ee, r28);
        let u = o.fma(r2, est, u);
        let v = map3([0, 1, 2], |i| {
            let c = o.fma(e[i], u, a[i]);
            o.fs(c, p[i])
        });
        let away = dot(o, v, v);
        hit |= flat & bits(L::w(L::gt_spu(rr, away)));
        t = L::and(t, slanted);
    }
    hit &= !points;
    if hit == 0 {
        return out;
    }
    // 0x12FB8: the point on the path and where it falls along the segment.
    let q = map4([0, 1, 2, 3], |i| o.fma(d[i], t, p[i]));
    let v = map3([0, 1, 2], |i| o.fs(q[i], a[i]));
    let along = dot(o, v, e);
    let (before, past) = (L::gt(zero, along), L::gt(along, ee));
    // 0x130A8
    let u = o.fm(along, est);
    let r39 = o.fnms(u, ee, along);
    let u = o.fma(r39, est, u);
    let near = map4([0, 1, 2, 3], |i| o.fma(e4[i], u, a[i]));
    out.hit = hit;
    out.gate = L::w(L::flush(t0));
    out.t = L::w(L::flush(t));
    out.q = L::tr(q.map(L::flush)).map(L::w);
    out.near = L::tr(near.map(L::flush)).map(L::w);
    out.before = bits(L::w(before));
    out.past = bits(L::w(past));
    out
}

/// What 0x12E40 does with one segment.
#[derive(Debug)]
enum Edge {
    Miss,
    /// 0x12C70 against its start runs instead.
    Point,
    /// Its kind (r3), the path's point, the segment's, and the time (kept for kind 1).
    Hit(u32, W, W, u32),
}

impl Edges {
    /// Lane `k`, a segment from `a` to `b`, when the best time so far is `best`.
    fn lane(&self, k: usize, a: W, b: W, best: u32) -> Edge {
        let on = |m: u32| m >> k & 1 != 0;
        if on(self.point) {
            return Edge::Point;
        }
        if !on(self.hit) || on(self.timed) && float::fcgt(self.gate[k], best) != 0 {
            return Edge::Miss;
        }
        let (kind, near) = if on(self.before) {
            (2, a)
        } else if on(self.past) {
            (3, b)
        } else {
            (1, self.near[k])
        };
        Edge::Hit(kind, self.q[k], near, self.t[k])
    }
}

/// The word of its quadword `at` names.
const fn word(at: u32) -> usize {
    ((at >> 2) & 3) as usize
}

pub(super) fn put(ls: *mut u8, at: u32, x: u32) {
    let mut q = ld(ls, at);
    q[word(at)] = x;
    st(ls, at, q);
}

/// 0x12C70's saves: the registers it keeps, r0 and the caller's r1.
pub(super) fn save(ls: *mut u8, r1: W, [r0, r80, r81, r82, r126]: [W; 5]) {
    for (off, q) in [
        (-0x40, r126),
        (-0x20, r81),
        (0x10, r0),
        (-0x30, r82),
        (-0x10, r80),
        (-0x60, r1),
    ] {
        st(ls, r1[0].wrapping_add_signed(off), q);
    }
}

/// The lifted function 0x12C70 with its tails, against the sphere around r6 of squared radius
/// r7, the best time at r8. Declines (false) for a time that isn't at a word, and where the
/// lifted code would stop at its assertion.
pub fn sphere(ls: *mut u8, r: &mut Regs) -> bool {
    let (c, rr, at) = (r[6], r[7][0], r[8][0]);
    if at & 3 != 0 {
        return false;
    }
    let path = Path {
        p: r[3],
        d: r[4],
        dd: r[5][0],
    };
    let s = spheres_from(Fpu::current(), path, rr, &[c; 4]);
    if s.as_ref().is_some_and(|s| s.bad != 0) {
        return false;
    }
    save(ls, r[1], [r[0], r[80], r[81], r[82], r[126]]);
    let t = s.and_then(|s| s.time(0, ld(ls, at)[word(at)]));
    if let Some(t) = t {
        put(ls, at, t);
    }
    r[3] = fill(u32::from(t.is_some()));
    true
}

/// The shuffles 0x13410 reads at 0x13D30 to 0x13D7F, and its box's edges at 0x13DF0: pairs of
/// corners, whose bits 0, 1 and 2 are the sides on x, y and z (1 the negative one).
const BOX_AT: u32 = 0x13D30;
const BOX: [W; 5] = [
    [0x0001_0203, 0x1011_1213, 0x0405_0607, 0x1415_1617],
    [0x0809_0A0B, 0x1819_1A1B, 0x0C0D_0E0F, 0x1C1D_1E1F],
    [0x0405_0607, 0x0809_0A0B, 0x0001_0203, 0x0C0D_0E0F],
    [0x1011_1213, 0x0809_0A0B, 0x0405_0607, 0x0001_0203],
    [0x0405_0607, 0x0001_0203, 0x0C0D_0E0F, 0x0809_0A0B],
];
const PAIRS_AT: u32 = 0x13DF0;
const PAIRS: [W; 2] = [
    [0x0001_0105, 0x0504_0400, 0x0002_0406, 0x0507_0103],
    [0x0206_0607, 0x0703_0302, 0, 0],
];
const EDGES: [[(usize, usize); 4]; 3] = [
    [(0, 1), (1, 5), (5, 4), (4, 0)],
    [(0, 2), (4, 6), (5, 7), (1, 3)],
    [(2, 6), (6, 7), (7, 3), (3, 2)],
];

/// What the box test works out before its first branch: the path in the box's frame, the lanes
/// (axes) on which it starts inside, the ones where it comes in through the grown box's far and
/// near faces, and the times it does.
struct Slabs {
    p: W,
    d: W,
    inside: u32,
    /// 0x13618: no part of the start's offset past the box is as long as the radius.
    touching: bool,
    top: u32,
    bottom: u32,
    t_top: W,
    t_bottom: W,
    dd: u32,
}

/// 0x13410 to 0x136EC for the path from `ends[0]` to `ends[1]`, the box's rows `m` (its axes and
/// its center) and half sizes `h` (word 3 is 0), and the radius `rad`.
#[inline(always)]
fn slabs<L: Lanes>(o: &mut L, ends: [W; 2], m: [W; 4], h: W, rad: u32) -> Slabs {
    let c = L::v(m[3]);
    let [mx, my, mz, _] = L::tr(m.map(L::v));
    let into = |o: &mut L, p: W| {
        let r = L::w(o.fs(L::v(p), c));
        let x = o.fm(mx, L::dup(r[0]));
        let x = o.fma(my, L::dup(r[1]), x);
        o.fma(mz, L::dup(r[2]), x)
    };
    let p = into(o, ends[0]);
    let p1 = into(o, ends[1]);
    let d = o.fs(p1, p);
    let (zero, hv, radv) = (L::dup(0), L::v(h), L::dup(rad));
    let minus = o.fs(zero, p);
    let abs = L::sel(L::gt(p, minus), p, minus);
    let inside = bits(L::w(L::gt_spu(hv, abs))) & 7;
    let past = o.fs(abs, hv);
    let past = L::and(past, L::gt(past, zero));
    let sq = L::w(o.fm(past, past));
    let sum = sum3(o, [L::dup(sq[0]), L::dup(sq[1]), L::dup(sq[2])]);
    let r2 = o.fm(radv, radv);
    let near = L::and(L::gt(r2, past), L::gt(r2, sum));
    // The box grown by the radius: its far faces at `e`, its near ones at `-e`.
    let e = o.fa(radv, hv);
    let ne = o.fs(zero, e);
    let top = L::and(L::gt(p, e), L::gt(e, p1));
    let bottom = L::and(L::gt(ne, p), L::gt(p1, ne));
    let (tb, bb) = (bits(L::w(top)) & 7, bits(L::w(bottom)) & 7);
    // Only a crossed axis's time is read, and its direction isn't 0.
    let one = L::dup(ONE);
    let (mut t_top, mut t_bottom) = ([0; 4], [0; 4]);
    if tb | bb != 0 {
        let by = L::sel(L::or(top, bottom), d, one);
        let est = L::recip(by);
        let r30 = o.fnms(est, by, one);
        let inv = o.fma(r30, est, est);
        let a = o.fs(e, p);
        t_top = L::w(L::flush(o.fm(a, inv)));
        let a = o.fs(ne, p);
        t_bottom = L::w(L::flush(o.fm(a, inv)));
    }
    let sq = L::w(o.fm(d, d));
    let dd = sum3(o, [L::dup(sq[0]), L::dup(sq[1]), L::dup(sq[2])]);
    Slabs {
        p: L::w(L::flush(p)),
        d: L::w(L::flush(d)),
        inside,
        touching: bits(L::w(near)) & 7 == 7,
        top: tb,
        bottom: bb,
        t_top,
        t_bottom,
        dd: L::w(L::flush(dd))[0],
    }
}

/// What the box test leaves: whether it took a time, the best time, and the vector and the point it
/// stores at r8 and r9 (a face it tried and missed leaves its point).
struct Found {
    hit: bool,
    t: u32,
    normal: Option<W>,
    point: Option<W>,
}

impl Found {
    fn take(&mut self, t: u32, normal: W, point: W) {
        *self = Self {
            hit: true,
            t,
            normal: Some(normal),
            point: Some(point),
        };
    }
}

/// The path's point at `t`.
fn at_time(f: Fpu, s: &Slabs, t: u32) -> W {
    f.fma4(s.d, [t; 4], s.p)
}

/// 0x135xx: a start inside the box is pushed out through its nearest face.
fn push_out(f: Fpu, p: W, h: W) -> (W, W) {
    let mag = |x: u32| if float::is_zero(x) { 0 } else { x & !SIGN };
    let (a, b) = (f.fs4(p, h), f.fs4(p, f.fs4([0; 4], h)));
    let v: W = std::array::from_fn(|i| if mag(a[i]) > mag(b[i]) { b[i] } else { a[i] });
    let (v1, v2) = ([v[1], v[2], v[0], v[3]], [v[2], v[0], v[1], v[3]]);
    let least = |i: usize| mag(v1[i]) > mag(v[i]) && mag(v2[i]) > mag(v[i]);
    let v: W = std::array::from_fn(|i| if least(i) { v[i] } else { 0 });
    (f.fs4([0; 4], v), f.fs4(p, v))
}

/// 0x138E8: the box's point nearest a start within the radius, and its words that lie on a face.
fn clamp(f: Fpu, p: W, h: W) -> (W, W) {
    let n = f.fs4([0; 4], h);
    let gt = |a: u32, b: u32| float::fcgt(a, b) != 0;
    let c: W = std::array::from_fn(|i| {
        let x = if gt(p[i], n[i]) { p[i] } else { n[i] };
        if gt(p[i], h[i]) { h[i] } else { x }
    });
    let same = |a: u32, b: u32| float::key(a) == float::key(b);
    let on = std::array::from_fn(|i| {
        if same(c[i], n[i]) || same(c[i], h[i]) {
            c[i]
        } else {
            0
        }
    });
    (on, c)
}

/// 0x13988 to 0x13BC8: the faces the path crosses, x then y then z. True for a hit.
fn faces(f: Fpu, s: &Slabs, h: W, rad: u32, found: &mut Found) -> bool {
    let gt = |a: u32, b: u32| float::fcgt(a, b) != 0;
    for k in 0..3 {
        let (t, side) = if s.top >> k & 1 != 0 {
            (s.t_top[k], rad)
        } else if s.bottom >> k & 1 != 0 {
            (s.t_bottom[k], rad ^ SIGN)
        } else {
            continue;
        };
        if !gt(found.t, t) {
            continue;
        }
        let q = at_time(f, s, t);
        found.point = Some(q);
        let within = |i: usize| gt(h[i], q[i]) && gt(q[i], h[i] ^ SIGN);
        if within((k + 1) % 3) && within((k + 2) % 3) {
            let (mut normal, mut by) = ([0; 4], [0; 4]);
            normal[k] = q[k];
            by[k] = side;
            found.take(t, normal, f.fs4(q, by));
            return true;
        }
    }
    false
}

/// The box test's writes below its frame once it has gone past the faces: the corners, the two
/// points 0x12E40 leaves, and the frame of its last call of 0x12C70.
struct Below {
    corners: [W; 8],
    q: W,
    near: W,
    r0: W,
    r80: W,
    r82: W,
}

/// 0x13720 on: the corners as spheres, then the edges as cylinders. None where the lifted code
/// would stop at its assertion.
fn corners_edges(
    f: Fpu,
    s: &Slabs,
    h: W,
    rr: u32,
    old: [W; 2],
    link: impl Fn(u32) -> u32,
    found: &mut Found,
) -> Option<Below> {
    let corners: [W; 8] = std::array::from_fn(|c| {
        let side = |i: usize| h[i] ^ ((c as u32) >> i & 1) << 31;
        [side(0), side(1), side(2), 0]
    });
    let mut below = Below {
        corners,
        q: old[0],
        near: old[1],
        r0: [link(0x1384C), 0, 0, 0],
        r80: corners[7],
        r82: fill(128),
    };
    let path = Path {
        p: s.p,
        d: s.d,
        dd: s.dd,
    };
    let mut best = found.t;
    let mut last = None;
    for half in [0, 4] {
        let c = std::array::from_fn(|k| corners[half + k]);
        if let Some(sp) = spheres_from(f, path, rr, &c) {
            if sp.bad != 0 {
                return None;
            }
            for (k, &c) in c.iter().enumerate() {
                if let Some(t) = sp.time(k, best) {
                    best = t;
                    last = Some((t, c));
                }
            }
        }
    }
    if let Some((t, c)) = last {
        found.take(t, f.fs4(at_time(f, s, t), c), c);
        below.q = c;
    }
    for (i, four) in EDGES.iter().enumerate() {
        let (a, b) = (four.map(|e| corners[e.0]), four.map(|e| corners[e.1]));
        let e = run!(f, |o| edges(o, path, rr, lanes(o, &a), lanes(o, &b)));
        if e.hit | e.point == 0 {
            continue;
        }
        for k in 0..4 {
            let t = match e.lane(k, a[k], b[k], best) {
                Edge::Miss => continue,
                Edge::Hit(kind, q, near, t) => {
                    (below.q, below.near) = (q, near);
                    if kind != 1 {
                        continue;
                    }
                    t
                }
                Edge::Point => {
                    // 0x12C70 from 0x12E40, on the link of 0x138D4 and with the edges' pointer
                    // in r80 (past this pair) and their end in r82.
                    below.near = a[k];
                    below.r0 = [link(0x138D4), 0, 0, 0];
                    let table = [link(0x13458), 0, 0, 0].map(|w| w.wrapping_add(0x1ED0 - 0x1538));
                    below.r80 = table.map(|w| w.wrapping_add(2 * (4 * i + k + 1) as u32));
                    below.r82 = table.map(|w| w.wrapping_add(24));
                    let sp = spheres_from(f, path, rr, &[a[k]; 4]);
                    if sp.as_ref().is_some_and(|sp| sp.bad != 0) {
                        return None;
                    }
                    let Some(t) = sp.and_then(|sp| sp.time(0, best)) else {
                        continue;
                    };
                    t
                }
            };
            best = t;
            found.take(t, f.fs4(below.q, below.near), below.near);
        }
    }
    Some(below)
}

/// The lifted function 0x13410 with its tails and calls, whole: the path from r3 to r4 with the
/// radius r5 against the box at r6 (its x, y and z axes at 0x10, 0x20 and 0x30, the half sizes in
/// their word 3, its center at 0x40), the best time at r7, the vector and the box's point stored
/// at r8 and r9. r3 returns 1 when it took the time.
///
/// It works out everything before it stores anything, so it can decline (false): for a stack
/// pointer or a time off their alignment, constants that are not the module's at the frame
/// `delta`, and where the lifted code would stop at its assertion.
pub fn capsule_box(ls: *mut u8, r: &mut Regs, delta: u32) -> bool {
    let (rad, obb, at) = (r[5][0], r[6][0], r[7][0]);
    let (normal_at, point_at, sp) = (r[8][0], r[9][0], r[1][0]);
    let same = |from: u32, want: &[W]| {
        let at = |k: usize| from.wrapping_add(delta).wrapping_add(16 * k as u32);
        want.iter().enumerate().all(|(k, w)| ld(ls, at(k)) == *w)
    };
    if at & 3 != 0 || sp & 15 != 0 || !same(BOX_AT, &BOX) || !same(PAIRS_AT, &PAIRS[..1]) {
        return false;
    }
    let tail = ld(ls, PAIRS_AT.wrapping_add(delta).wrapping_add(16));
    if tail[..2] != PAIRS[1][..2] || ld(ls, YZXX_AT.wrapping_add(delta)) != YZXX {
        return false;
    }
    let m: [W; 4] = std::array::from_fn(|k| ld(ls, obb.wrapping_add(16 * (k as u32 + 1))));
    let h = [m[0][3], m[1][3], m[2][3], 0];
    let f = Fpu::current();
    let ends = [r[3], r[4]];
    let s = run!(f, |o| slabs(o, ends, m, h, rad));
    let frame = sp.wrapping_sub(400);
    let mut found = Found {
        hit: false,
        t: ld(ls, at)[word(at)],
        normal: None,
        point: None,
    };
    let link = |a: u32| a.wrapping_add(delta) & 0x3_FFFF;
    let mut below = None;
    if s.inside == 7 {
        let (n, p) = push_out(f, s.p, h);
        found.take(0, n, p);
    } else if s.touching {
        let (n, p) = clamp(f, s.p, h);
        found.take(0, n, p);
    } else if !faces(f, &s, h, rad, &mut found) {
        let old = [0x20, 0x30].map(|k| ld(ls, frame.wrapping_add(k)));
        let rr = f.fm(rad, rad);
        below = corners_edges(f, &s, h, rr, old, link, &mut found);
        if below.is_none() {
            return false;
        }
    }
    let at_sp = |off: i32| sp.wrapping_add_signed(off);
    for (k, reg) in SAVED.into_iter().enumerate() {
        st(ls, at_sp(-0x10 * (k as i32 + 1)), r[reg]);
    }
    st(ls, at_sp(0x10), r[0]);
    st(ls, at_sp(-400), r[1]);
    if let Some(b) = below {
        for (k, c) in b.corners.into_iter().enumerate() {
            st(ls, frame.wrapping_add(0x40 + 16 * k as u32), c);
        }
        let r1 = r[1].map(|w| w.wrapping_sub(400));
        let r126 = [link(0x13458), 0, 0, 0].map(|w: u32| w.wrapping_sub(0x1538));
        save(ls, r1, [b.r0, b.r80, s.p, b.r82, r126]);
        st(ls, frame.wrapping_add(0x20), b.q);
        st(ls, frame.wrapping_add(0x30), b.near);
    }
    if found.hit {
        put(ls, at, found.t);
    }
    if let Some(n) = found.normal {
        st(ls, normal_at, n);
    }
    if let Some(p) = found.point {
        st(ls, point_at, p);
    }
    r[3] = fill(u32::from(found.hit));
    true
}

/// The callee-saved registers 0x13410 keeps, from r1 - 0x10 down.
const SAVED: [usize; 13] = [80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 126];

#[cfg(all(test, target_arch = "aarch64"))]
mod tests {
    use super::*;
    use crate::jobs::spu_ops::{Rng, in_spu_float_mode};

    /// The tests on one block give the exact ops' words whenever the block stays in range, on
    /// paths and targets of every scale and degenerate ones (a path along the segment, a
    /// segment of no length, a path of no length).
    #[test]
    fn the_block_is_the_exact_ops() {
        in_spu_float_mode(|| {
            let (mut g, f) = (Rng(0xB0C5), Fpu::exact());
            let (mut fast, n) = (0, 100_000);
            for k in 0..n {
                let m = [0.01, 1.0, 30.0, 1000.0][k % 4];
                let (p, mut d) = (g.q(m), g.q(m));
                let a: [W; 4] = std::array::from_fn(|_| g.q(m));
                let mut b: [W; 4] = std::array::from_fn(|_| g.q(m));
                match k % 7 {
                    0 => b[2] = a[2],
                    1 => b[1] = f.fa4(a[1], d),
                    2 => (d[0], d[1]) = (0, 0),
                    3 => (b[3][0], b[3][1]) = (a[3][0], a[3][1]),
                    _ => {}
                }
                let dd = sum(f, f.fm4(d, d));
                let (path, rr) = (Path { p, d, dd }, g.f(m * m) & !SIGN);
                let o = &mut super::super::spu_ops::Loose::new();
                let (va, vb) = (lanes(o, &a), lanes(o, &b));
                let got = (spheres(o, path, rr, va), edges(o, path, rr, va, vb));
                if o.in_range() {
                    let e = &mut { f };
                    let want = (spheres(e, path, rr, a), edges(e, path, rr, a, b));
                    for t in [0, 0x3E00_0000, ONE] {
                        for l in 0..4 {
                            assert_eq!(got.0.time(l, t), want.0.time(l, t));
                            let edge = |x: &Edges| format!("{:X?}", x.lane(l, a[l], b[l], t));
                            assert_eq!(edge(&got.1), edge(&want.1), "{path:X?} {a:X?} {b:X?}");
                        }
                    }
                    fast += 1;
                }
            }
            assert!(fast > n / 3, "the block took {fast} of {n}");
        });
    }

    fn sum(f: Fpu, w: W) -> u32 {
        f.fa(f.fa(w[0], w[1]), w[2])
    }
}
