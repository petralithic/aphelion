//! Narrow-phase collision: a moving sphere's path against a list of triangles (the narrow job's
//! overlay module sub_DBA980_10D00, its loop 0x10D30 and all it calls), in Rust.
//!
//! The overlay walks `r15` triangles of 48 bytes from `r13`, in the path's own frame: the sphere
//! (radius `r5`) starts at the origin and moves along z by the length of `r3` to `r4`. A triangle
//! that faces away is passed over (when bit 20 of `r7` is clear). For the others it looks for the
//! time, a fraction of the path, the sphere touches it, when that is before the best time so far
//! (word 0 of `r9` at the start):
//!
//! - 0x11868: the times the sphere's surface meets the plane, then 0x113B0, whether it meets it
//!   inside the triangle. Outside, or on a path along the plane, the corners as spheres (0x111E0)
//!   and the edges as cylinders (0x115C0) are tried, each taking a better time.
//! - 0x11CC8: at a time of (almost) 0 the sphere touches the triangle already, so such hits are
//!   told apart by the distance of the closest point instead (kept in the result block).
//! - 0x10FE0: a hit whose world normal doesn't face the path is dropped, else 0x110C8 writes the
//!   result block at `r10`.
//!
//! The plane tests don't depend on the best time, so they run four triangles a block, one per
//! lane, and the corners and edges of a triangle that needs them run together, one per lane
//! ([`Lanes`]; a block that leaves the host's range reruns on [`Fpu`]'s exact ops). The path lies
//! along z from the origin, so the products with its zeros are left out: the SPU's are +0. The
//! results are taken in the lifted code's order. Everything is worked out before the first store,
//! the dead stack below the frame included, so the kernel can decline at any point.

use super::lanes::{
    EPS, HALF, Lanes, NEG_EPS, ONE, SIGN, YZXX, corners, cross, dot, inv_sqrt, ld, map3, run, st,
};
use super::narrow_box::{Spheres, bits, inverse, put, root, save};
use super::narrow_ray::length0;
use super::spu_ops::{Regs, W, fill, rotqbyi};
use perihelion_runtime::spu::float::{self, Fpu};

/// The module's constants, in its own frame: the result rows' word 3, the normal of a triangle
/// (or a path) of no size, and the shuffle its cross products use, twice.
const W3_AT: u32 = 0x11E50;
const UNIT_AT: u32 = 0x11E60;
const YZXX_AT: [u32; 2] = [0x11E70, 0x11EF0];
const W3: W = [0, 0, 0, 0x3F80_3F80];
const UNIT: W = [ONE, 0, 0, 0];

/// A squared length is taken as 0 up to this.
const TINY: u32 = 0x33D6_0000;
/// The path's cosine with the world normal has to be under this.
const FACING: u32 = 0xB99D_4951;
const MINUS_ONE: u32 = 0xBF80_0000;
const MINUS_TWO: u32 = 0xC000_0000;
const MINUS_FOUR: u32 = 0xC080_0000;

/// The frame's size, and the plane test's below it.
const FRAME: u32 = 480;
const INNER: u32 = 320;
/// The lowest byte written, from r1 down (0x111E0's frame).
const DEPTH: u32 = FRAME + INNER + 0x60;

/// The path in its own frame, `[0, 0, len]` from the origin, and the sphere.
#[derive(Clone, Copy)]
struct Path {
    len: u32,
    rad: u32,
    /// The squared radius and length.
    rr: u32,
    dd: u32,
    /// Half of `1 / dd`, and `-4 dd`, for the corners (when `dd` isn't under [`EPS`]).
    half: u32,
    dd4: u32,
}

impl Path {
    fn new(f: Fpu, len: u32, rad: u32, rr: u32) -> Self {
        let dd = f.fm(len, len);
        let long = float::fcgt(EPS, dd) == 0;
        let half = || f.fm(inverse(&mut { f }, fill(dd))[0], HALF);
        Self {
            len,
            rad,
            rr,
            dd,
            half: if long { half() } else { 0 },
            dd4: f.fm(dd, MINUS_FOUR),
        }
    }
}

/// Four triangles' plane tests; the masks are lanes (bits).
struct Planes {
    /// Passed over, as they face away.
    away: u32,
    /// The path runs along the plane, and those near enough to go on to the edges.
    along: u32,
    near: u32,
    /// The sphere doesn't meet the plane on the path.
    miss: u32,
    /// It meets it inside the triangle.
    inside: u32,
    /// The time, and the point of the plane it meets.
    t: W,
    at: [W; 4],
    /// The normal (word 3 too), and before it was made a unit, with its squared length.
    n: [W; 4],
    raw: [W; 3],
    nn: W,
}

/// 0x10E80 and 0x11868 for the `m` triangles at `at` (1 to 4; the rest repeat the last).
#[inline(always)]
fn planes<L: Lanes>(o: &mut L, ls: *mut u8, at: u32, m: u32, path: Path, both: bool) -> Planes {
    let [v0, v1, v2] = corners(o, ls, at, m);
    let (zero, one) = (L::dup(0), L::dup(ONE));
    let (len, rad, back) = (L::dup(path.len), L::dup(path.rad), L::dup(path.rad ^ SIGN));
    let e1 = map3([0, 1, 2], |i| o.fs(v1[i], v0[i]));
    let e2 = map3([0, 1, 2], |i| o.fs(v2[i], v0[i]));
    let raw = cross(o, e1, e2);
    let away = if both { zero } else { L::gt(raw[2], zero) };
    let nn = dot(o, raw, raw);
    let solid = L::gt(nn, L::dup(TINY));
    let x = L::sel(solid, nn, one);
    let y = L::rsqrt(x);
    let y2 = o.fm(y, y);
    let h = o.fm(y, L::dup(HALF));
    let e = o.fnms(x, y2, one);
    let y = o.fma(e, h, y);
    let unit = map3([0, 1, 2], |i| o.fm(raw[i], y));
    let n = map3([0, 1, 2], |i| L::sel(solid, unit[i], L::dup(UNIT[i])));
    // 0x11868: the origin's distance to the plane, and how much of it the path covers.
    let dist = L::xor(dot(o, n, v0), L::dup(SIGN));
    let nd = o.fm(n[2], len);
    let along = L::and(L::gt(nd, L::dup(NEG_EPS)), L::gt(L::dup(EPS), nd));
    let near = L::gt(rad, L::and(dist, L::dup(!SIGN)));
    // 0x119E8: the times both sides of the sphere meet the plane.
    let (nd, minus) = (L::sel(along, one, nd), L::dup(MINUS_ONE));
    let est = L::recip(nd);
    let k = o.fm(minus, est);
    let e = o.fnms(k, nd, minus);
    let inv = o.fma(e, est, k);
    let (a, b) = (o.fa(rad, dist), o.fs(dist, rad));
    let (a, b) = (o.fm(inv, a), o.fm(inv, b));
    let order = L::gt(b, a);
    let (first, last) = (L::sel(order, a, b), L::sel(order, b, a));
    let miss = L::or(L::gt(first, one), L::gt(zero, last));
    let t = L::sel(L::gt(zero, first), zero, first);
    let mut out = Planes {
        away: bits(L::w(away)),
        along: bits(L::w(along)),
        near: bits(L::w(near)),
        miss: bits(L::w(miss)),
        inside: 0,
        t: L::w(L::flush(t)),
        at: [[0; 4]; 4],
        n: L::tr([n[0], n[1], n[2], L::and(unit[2], solid)].map(L::flush)).map(L::w),
        raw: raw.map(|x| L::w(L::flush(x))),
        nn: L::w(nn),
    };
    if (out.away | out.along | out.miss) & 15 == 15 {
        return out;
    }
    let s = map3([0, 1, 2], |i| o.fm(n[i], back));
    let w = o.fm(dist, back);
    let p = [s[0], s[1], o.fma(len, t, s[2])];
    // 0x113B0: its weights on the corners, negated (the SPU code tests the signs, and a zero of
    // its is +0).
    let ap = map3([0, 1, 2], |i| o.fs(p[i], v0[i]));
    let (bb, bc, cc) = (dot(o, e1, e1), dot(o, e1, e2), dot(o, e2, e2));
    let (pb, pc) = (dot(o, ap, e1), dot(o, ap, e2));
    let (k, kb, kc) = (o.fm(bc, bc), o.fm(bc, pc), o.fm(bc, pb));
    let u = o.fnms(cc, pb, kb);
    let v = o.fnms(bb, pc, kc);
    let k = o.fnms(bb, cc, k);
    let sum = o.fa(u, v);
    let past = o.fs(k, sum);
    let outside = L::or(L::gt(u, zero), L::gt(v, zero));
    out.inside = bits(L::w(L::gt(zero, past))) & !bits(L::w(outside));
    out.at = L::tr([p[0], p[1], p[2], w].map(L::flush)).map(L::w);
    out
}

/// A triangle's edges as cylinders, one per lane (the fourth repeats the third).
struct Edges {
    /// The lanes the path meets, and the ones whose time before it was made 0 (`gate`) has to be
    /// no later than the best one.
    hit: u32,
    timed: u32,
    gate: W,
    t: W,
    /// z of the path's point.
    qz: W,
    /// Where the segment's point lies along it, and the point (but its word 3).
    u: W,
    near: [W; 4],
    /// The lanes whose point falls before the segment's start, and past its end.
    before: u32,
    past: u32,
    /// The lanes whose segment has no length (they run 0x111E0 instead).
    point: u32,
}

/// 0x111E0 for the corners `a`, as `narrow_box::spheres` with the path along z.
#[inline(always)]
fn spheres<L: Lanes>(o: &mut L, path: Path, a: [L::V; 3]) -> Spheres {
    let zero = L::dup(0);
    let mm = dot(o, a, a);
    let over = o.fs(mm, L::dup(path.rr));
    let outside = L::gt(over, zero);
    let md = o.fm(L::dup(path.len), a[2]);
    let b = o.fm(md, L::dup(MINUS_TWO));
    let k = o.fm(over, L::dup(path.dd4));
    let disc = o.fma(b, b, k);
    let missed = L::gt(zero, disc);
    let inside = !bits(L::w(outside)) & 15;
    let real = !inside & !bits(L::w(missed)) & 15;
    let mut out = Spheres {
        inside,
        ahead: 0,
        t: [0; 4],
        bad: 0,
    };
    if real == 0 {
        return out;
    }
    let s = root(o, disc);
    let half = L::dup(path.half);
    let far = o.fs(s, b);
    let near = o.fs(L::xor(b, L::dup(SIGN)), s);
    let far = o.fm(half, far);
    let near = o.fm(half, near);
    out.ahead = real & !bits(L::w(L::gt(zero, near)));
    out.t = L::w(L::flush(near));
    out.bad = real & bits(L::w(L::gt(near, far)));
    out
}

/// 0x115C0 for the segments `a` to `b`, as `narrow_box::edges` with the path along z.
#[inline(always)]
fn edges<L: Lanes>(o: &mut L, path: Path, a: [L::V; 3], b: [L::V; 3]) -> Edges {
    let (zero, one, eps, sign) = (L::dup(0), L::dup(ONE), L::dup(EPS), L::dup(SIGN));
    let (rr, len) = (L::dup(path.rr), L::dup(path.len));
    let e = map3([0, 1, 2], |i| o.fs(b[i], a[i]));
    let m = map3([0, 1, 2], |i| L::xor(a[i], sign));
    let ee = dot(o, e, e);
    let short = L::gt(eps, ee);
    let point = bits(L::w(short));
    let me = cross(o, e, m);
    // The segment across the path: [-len e.y, len e.x, 0].
    let nx = L::xor(o.fm(len, e[1]), sign);
    let ny = o.fm(len, e[0]);
    let (xx, yy) = (o.fm(nx, nx), o.fm(ny, ny));
    let nn = o.fa(xx, yy);
    let (xx, yy) = (o.fm(me[0], nx), o.fm(me[1], ny));
    let mn = o.fa(xx, yy);
    let mm = dot(o, me, me);
    let slanted = L::gt(nn, eps);
    let c = o.fnms(ee, rr, mm);
    let k = o.fm(nn, L::dup(MINUS_FOUR));
    let b2 = o.fa(mn, mn);
    let k = o.fm(c, k);
    let disc = o.fma(b2, b2, k);
    let slant = bits(L::w(slanted));
    let real = slant & !bits(L::w(L::gt(zero, disc)));
    let flat = 15 & !slant;
    let mut out = Edges {
        hit: 0,
        timed: slant,
        gate: [0; 4],
        t: [0; 4],
        qz: [0; 4],
        u: [0; 4],
        near: [[0; 4]; 4],
        before: 0,
        past: 0,
        point,
    };
    if (real | flat) & !point == 0 {
        return out;
    }
    let s = root(o, disc);
    let inv = inverse(o, L::sel(slanted, nn, one));
    let half = o.fm(inv, L::dup(HALF));
    let t0 = o.fs(L::xor(b2, sign), s);
    let t0 = o.fm(half, t0);
    let behind = L::gt(zero, t0);
    // 0x11798: from inside the cylinder the time is 0, unless the path has left it already.
    let t1 = o.fs(s, b2);
    let t1 = o.fm(half, t1);
    let left = L::and(behind, L::gt(zero, t1));
    let mut hit = real & !bits(L::w(left));
    let est = L::recip(L::sel(short, one, ee));
    let mut t = L::sel(behind, zero, t0);
    if flat & !point != 0 {
        // 0x117B8: a path along the segment counts when it starts within the radius.
        let r28 = dot(o, m, e);
        let u = o.fm(r28, est);
        let r2 = o.fnms(u, ee, r28);
        let u = o.fma(r2, est, u);
        let v = map3([0, 1, 2], |i| o.fma(e[i], u, a[i]));
        let away = dot(o, v, v);
        hit |= flat & bits(L::w(L::gt_spu(rr, away)));
        t = L::and(t, slanted);
    }
    hit &= !point;
    if hit == 0 {
        return out;
    }
    // 0x11738: the point on the path and where it falls along the segment.
    let qz = o.fm(len, t);
    let v = [m[0], m[1], o.fs(qz, a[2])];
    let along = dot(o, v, e);
    let (before, past) = (L::gt(zero, along), L::gt(along, ee));
    // 0x11828
    let u = o.fm(along, est);
    let r39 = o.fnms(u, ee, along);
    let u = o.fma(r39, est, u);
    let near = map3([0, 1, 2], |i| o.fma(e[i], u, a[i]));
    out.hit = hit;
    out.gate = L::w(L::flush(t0));
    out.t = L::w(L::flush(t));
    out.qz = L::w(L::flush(qz));
    out.u = L::w(L::flush(u));
    out.near = L::tr([near[0], near[1], near[2], zero].map(L::flush)).map(L::w);
    out.before = bits(L::w(before));
    out.past = bits(L::w(past));
    out
}

/// [`spheres`] and [`edges`] for the triangle `v`: each corner, and the edge that starts at it.
#[inline(always)]
fn around<L: Lanes>(o: &mut L, path: Path, v: &[W; 3]) -> (Option<Spheres>, Edges) {
    let q = [L::v(v[0]), L::v(v[1]), L::v(v[2])];
    let [ax, ay, az, _] = L::tr([q[0], q[1], q[2], q[2]]);
    let [bx, by, bz, _] = L::tr([q[1], q[2], q[0], q[0]]);
    let s = (float::fcgt(EPS, path.dd) == 0).then(|| spheres(o, path, [ax, ay, az]));
    (s, edges(o, path, [ax, ay, az], [bx, by, bz]))
}

/// The writes of the plane test's frame that outlive it: the time (word 0 of its quadword), the
/// edges' points, and the link of its last call of 0x111E0.
#[derive(Default)]
struct Inner {
    time: Option<u32>,
    near: Option<W>,
    q: Option<W>,
    link: Option<u32>,
}

/// 0x11B28: the corners, then the edges, each taking a time before the best one so far (`best`):
/// the time it leaves, and the point of the last to take it. None where the lifted code would
/// stop at its assertion.
fn corners_edges(
    f: Fpu,
    path: Path,
    v: &[W; 3],
    mut best: u32,
    inner: &mut Inner,
) -> Option<(u32, Option<W>)> {
    let (s, e) = run!(f, |o| around(o, path, v));
    let mut found = None;
    inner.link = Some(0x11BD8);
    if let Some(s) = &s {
        if s.bad & 7 != 0 {
            return None;
        }
        if (s.inside | s.ahead) & 7 != 0 {
            for (k, &v) in v.iter().enumerate() {
                if let Some(t) = s.time(k, best) {
                    (best, found) = (t, Some(v));
                }
            }
        }
    }
    if (e.hit | e.point) & 7 != 0 {
        for k in 0..3 {
            let on = |m: u32| m >> k & 1 != 0;
            let (a, b) = (v[k], v[(k + 1) % 3]);
            if on(e.point) {
                inner.near = Some(a);
                inner.link = Some([0x11C20, 0x11C68, 0x11CB0][k]);
                if let Some(t) = s.as_ref().and_then(|s| s.time(k, best)) {
                    (best, found) = (t, Some(a));
                }
                continue;
            }
            if !on(e.hit) || on(e.timed) && float::fcgt(e.gate[k], best) != 0 {
                continue;
            }
            inner.q = Some([0, 0, e.qz[k], 0]);
            let near = if on(e.before) {
                a
            } else if on(e.past) {
                b
            } else {
                let [x, y, z, _] = e.near[k];
                let p = [x, y, z, f.fma(f.fs(b[3], a[3]), e.u[k], a[3])];
                (best, found) = (e.t[k], Some(p));
                p
            };
            inner.near = Some(near);
        }
    }
    Some((best, found))
}

/// Words 0 to 2 of `a . b`.
fn sum(f: Fpu, a: W, b: W) -> u32 {
    let p = [0, 1, 2].map(|k| f.fm(a[k], b[k]));
    f.fa(f.fa(p[0], p[1]), p[2])
}

/// `a / b` as the SPU code refines it: frest, fi and one Newton step.
fn quotient(f: Fpu, a: u32, b: u32) -> u32 {
    let est = float::fi(b, float::frest(b));
    let q = f.fm(a, est);
    f.fma(f.fnms(q, b, a), est, q)
}

/// `a x b` (words 0 to 2 are read).
fn cross4(f: Fpu, a: W, b: W) -> W {
    let yzxx = |[x, y, z, _]: W| [y, z, x, x];
    yzxx(f.fnms4(yzxx(b), a, f.fm4(b, yzxx(a))))
}

/// 0x11CC8 and 0x11470: the triangle's closest point to the origin, from its first corner, and
/// its squared distance. `raw` is the triangle's normal and `nn` its squared length.
fn closest(f: Fpu, v: &[W; 3], raw: W, nn: u32) -> (W, u32) {
    let (b, c) = (f.fs4(v[1], v[0]), f.fs4(v[2], v[0]));
    let p = f.fs4([0; 4], v[0]);
    let back = quotient(f, sum(f, p, raw), nn) ^ SIGN;
    let mut q = f.fma4(raw, fill(back), p);
    let behind = |x: W| float::fcgt(0, sum(f, x, raw)) != 0;
    let side = if behind(cross4(f, b, q)) {
        Some(([0; 4], b))
    } else if behind(cross4(f, q, c)) {
        Some((c, [0; 4]))
    } else if behind(cross4(f, f.fs4(c, b), f.fs4(q, b))) {
        Some((b, c))
    } else {
        None
    };
    if let Some((from, to)) = side {
        let e = f.fs4(to, from);
        let mut u = quotient(f, sum(f, f.fs4(q, from), e), sum(f, e, e));
        if float::fcgt(u, ONE) != 0 {
            u = ONE;
        }
        if float::fcgt(0, u) != 0 {
            u = 0;
        }
        q = f.fma4(e, fill(u), from);
    }
    let d = f.fs4(q, p);
    (q, sum(f, d, d))
}

/// The world side of a hit: the matrix rows and the path's direction.
struct World {
    m: [W; 4],
    dir: W,
}

impl World {
    /// 0x10FE0: the normal in the world, unless it doesn't face the path.
    fn facing(&self, f: Fpu, n: W) -> Option<W> {
        let x = f.fm4(self.m[0], fill(n[0]));
        let x = f.fma4(self.m[1], fill(n[1]), x);
        let n = unit(f, f.fma4(self.m[2], fill(n[2]), x));
        (float::fcgt(FACING, sum(f, self.dir, n)) != 0).then_some([n[0], n[1], n[2], 0])
    }

    /// The point `p` in the world, as the result block keeps it.
    fn point(&self, f: Fpu, p: W) -> W {
        let x = f.fma4(self.m[0], fill(p[0]), self.m[3]);
        let x = f.fma4(self.m[1], fill(p[1]), x);
        let x = f.fma4(self.m[2], fill(p[2]), x);
        [x[0], x[1], x[2], W3[3]]
    }
}

/// Words 0 to 2 of `x` made a unit, or [`UNIT`] when it has no length.
fn unit(f: Fpu, x: W) -> W {
    let xx = sum(f, x, x);
    if float::fcgt(xx, TINY) == 0 {
        return UNIT;
    }
    f.fm4(x, fill(inv_sqrt(f, xx)))
}

/// The last triangle the plane test ran for: what it saves of its caller's registers.
struct Called {
    index: u32,
    n: W,
    /// r91: the best time's quadword as the loop has it.
    kept: W,
}

/// The last hit the loop kept.
struct Hit {
    index: u32,
    at: W,
    normal: W,
}

/// The lifted function 0x10D30 whole, its calls included. Everything is worked out before the
/// first store, so it can decline (false): when the module's constants are not the game's at the
/// frame `delta`, for a pointer off its alignment, when the result block or the stack could
/// overlap what is read, and where the lifted code would stop at its assertion.
pub fn path(ls: *mut u8, r: &mut Regs, delta: u32) -> bool {
    use perihelion_runtime::spu::ls::LS_SIZE;
    let module = |a: u32| ld(ls, a.wrapping_add(delta));
    if module(W3_AT) != W3 || module(UNIT_AT) != UNIT || YZXX_AT.map(module) != [YZXX; 2] {
        return false;
    }
    let (sp, count) = (r[1][0], r[15][0]);
    let (out, matrix, list, table) = (r[10][0], r[6][0], r[13][0], r[14][0]);
    let span = |a: u32, len: u64| {
        let a = u64::from(a & 0x3_FFF0);
        (a, a + len)
    };
    let stack = span(sp.wrapping_sub(DEPTH), u64::from(DEPTH) + 0x20);
    let (block, rows) = (span(out, 0x70), span(matrix, 0x40));
    let tris = span(list, 48 * u64::from(count));
    let apart = |a: (u64, u64), b: (u64, u64)| a.1 <= b.0 || b.1 <= a.0;
    let clear = |s: (u64, u64)| apart(s, stack) && apart(s, block);
    if (sp | out | list) & 15 != 0
        || [stack, block, rows, tris]
            .iter()
            .any(|s| s.1 > LS_SIZE as u64)
        || !(apart(stack, block) && clear(rows) && clear(tris))
    {
        return false;
    }
    let f = Fpu::current();
    let len = length0(f, r[3], r[4]);
    let rr = f.fm4(r[5], r[5]);
    let path = Path::new(f, len, r[5][0], rr[0]);
    let dd = path.dd;
    let both = r[7][0] & 0x10_0000 != 0;
    let frame = sp.wrapping_sub(FRAME);
    let old = ld(ls, frame.wrapping_add(0x30));
    let time = |t: u32| [t, old[1], old[2], old[3]];
    let mut best = r[9][0];
    let mut kept = if count == 0 { time(best) } else { r[9] };
    let mut dist = ld(ls, out.wrapping_add(0x50))[2];
    let (mut called, mut hit, mut at) = (None, None, None);
    let mut inner = Inner::default();
    let mut world = None;
    let tri = |i: u32| -> [W; 3] { [0, 16, 32].map(|c| ld(ls, list.wrapping_add(48 * i + c))) };
    let mut i = 0;
    while i < count {
        let (m, from) = ((count - i).min(4), list.wrapping_add(48 * i));
        let p = run!(f, |o| planes(o, ls, from, m, path, both));
        for k in 0..m as usize {
            let on = |m: u32| m >> k & 1 != 0;
            if on(p.away) {
                continue;
            }
            let (index, n) = (i + k as u32, p.n[k]);
            called = Some(Called { index, n, kept });
            // 0x11868, up to its return: the time and the point of a hit.
            let (mut t, mut point) = (best, None);
            if on(p.along) && on(p.near) || !on(p.along) && !on(p.miss) {
                if !on(p.along) && on(p.inside) {
                    (t, point) = (p.t[k], Some(p.at[k]));
                } else {
                    let Some(found) = corners_edges(f, path, &tri(index), best, &mut inner) else {
                        return false;
                    };
                    (t, point) = found;
                }
                inner.time = Some(t);
            }
            if float::fcgt(t, best) != 0 {
                point = None;
            }
            if point.is_some() && float::fcgt(t, EPS) == 0 {
                let v = tri(index);
                let raw = [p.raw[0][k], p.raw[1][k], p.raw[2][k], p.raw[2][k]];
                let (q, d) = closest(f, &v, raw, p.nn[k]);
                inner.q = Some(q);
                point = None;
                if float::fcgt(dist, d) != 0 {
                    dist = d;
                    point = Some(f.fa4(q, v[0]));
                }
            }
            let Some(point) = point else {
                kept = time(best);
                continue;
            };
            at = Some(point);
            let world = world.get_or_insert_with(|| World {
                m: [0, 16, 32, 48].map(|k| ld(ls, matrix.wrapping_add(k))),
                dir: unit(f, f.fs4(r[4], r[3])),
            });
            if let Some(normal) = world.facing(f, n) {
                best = t;
                kept = time(best);
                hit = Some(Hit {
                    index,
                    at: point,
                    normal,
                });
            }
        }
        i += m;
    }
    // 0x110C8's block, from the last hit it keeps.
    let mut rows = None;
    if let (Some(h), Some(world)) = (&hit, &world) {
        let v = tri(h.index);
        let (id, kind) = (v[0][3], v[1][3] >> 27);
        let byte_at = table.wrapping_add(id);
        if !clear(span(byte_at, 16)) {
            return false;
        }
        let byte = ld(ls, byte_at)[(byte_at >> 2 & 3) as usize] >> (24 - 8 * (byte_at & 3)) & 0xFF;
        let q = |k: u32| ld(ls, out.wrapping_add(k));
        let xyz = |q: W| [q[0], q[1], q[2], 0];
        let more = q(0x60);
        rows = Some([
            world.point(f, [0, 0, f.fm(len, best), 0]),
            world.point(f, h.at),
            xyz(q(0x20)),
            h.normal,
            xyz(q(0x40)),
            [
                r[12][0],
                best,
                dist,
                id << 16 | kind << 8 | q(0x50)[3] & 0xFF,
            ],
            [byte, more[1], more[2], more[3]],
        ]);
    }
    // The stores: the frame's saves, the plane test's below it, 0x111E0's below that.
    for (k, reg) in (80..=104).chain([126]).enumerate() {
        st(ls, sp.wrapping_sub(16 * (k as u32 + 1)), r[reg]);
    }
    st(ls, sp.wrapping_add(0x10), r[0]);
    st(ls, frame, r[1]);
    st(ls, frame.wrapping_add(0x30), time(best));
    if let Some(at) = at {
        st(ls, frame.wrapping_add(0x20), at);
    }
    if let Some(c) = called {
        let v = tri(c.index);
        let saved = [
            c.n,
            r[13].map(|w| w.wrapping_add(48 * (c.index + 1))),
            r[10],
            fill(0x0001_0203),
            fill(TINY),
            rotqbyi(v[0], 12),
            fill(HALF),
            fill(c.index),
            fill(ONE),
            UNIT,
            YZXX,
            c.kept,
            r[6],
            rotqbyi(v[1], 12),
            r[126],
        ];
        for (k, q) in saved.into_iter().enumerate() {
            st(ls, frame.wrapping_sub(16 * (k as u32 + 1)), q);
        }
        let link = |a: u32| [a.wrapping_add(delta) & 0x3_FFFF, 0, 0, 0];
        st(ls, frame.wrapping_add(0x10), link(0x10F48));
        let low = frame.wrapping_sub(INNER);
        st(ls, low, r[1].map(|w| w.wrapping_sub(FRAME)));
        if let Some(from) = inner.link {
            let r1 = r[1].map(|w| w.wrapping_sub(FRAME + INNER));
            let r82 = r1.map(|w| w.wrapping_add(0x30));
            save(ls, r1, [link(from), [dd, dd, dd, 0], rr, r82, r[126]]);
        }
        if let Some(t) = inner.time {
            put(ls, low.wrapping_add(0x20), t);
        }
        for (off, q) in [(0x30, inner.near), (0x40, inner.q)] {
            if let Some(q) = q {
                st(ls, low.wrapping_add(off), q);
            }
        }
    }
    if let Some(rows) = rows {
        for (k, q) in rows.into_iter().enumerate() {
            st(ls, out.wrapping_add(16 * k as u32), q);
        }
    } else {
        put(ls, out.wrapping_add(0x58), dist);
    }
    r[3] = kept;
    true
}

#[cfg(all(test, target_arch = "aarch64"))]
mod tests {
    use super::*;
    use crate::jobs::spu_ops::{Loose, Rng, in_spu_float_mode};

    type Masks = [u32; 5];
    type Times = [[Option<u32>; 2]; 3];

    /// What the loop reads of the corners' tests (at the best times 0 and 1) and the edges'.
    fn read((s, e): &(Option<Spheres>, Edges)) -> (Option<Times>, Masks, [W; 8]) {
        let s = s.as_ref();
        let near = e.near;
        (
            s.map(|s| [0, 1, 2].map(|k| [0, ONE].map(|t| s.time(k, t)))),
            [e.hit, e.timed, e.before, e.past, e.point],
            [e.gate, e.t, e.qz, e.u, near[0], near[1], near[2], near[3]],
        )
    }

    /// The tests on one block give the exact ops' words whenever the block stays in range, on
    /// triangles of every scale, some of them flat or along the path.
    #[test]
    fn the_blocks_are_the_exact_ops() {
        in_spu_float_mode(|| {
            let (mut g, f) = (Rng(0xD8A9), Fpu::exact());
            let (mut fast, n) = ([0; 2], 50_000);
            let mut ls = vec![0u8; 0x100];
            for k in 0..n {
                let m = [0.01, 1.0, 30.0, 1000.0][k % 4];
                for t in 0..4 {
                    let mut v: [W; 3] = std::array::from_fn(|_| g.q(m));
                    match (k + t) % 9 {
                        0 => (v[1][2], v[2][2]) = (v[0][2], v[0][2]),
                        1 => (v[1][0], v[2][0]) = (v[0][0], v[0][0]),
                        2 => v[1] = v[0],
                        3 => (v[1][0], v[1][1]) = (v[0][0], v[0][1]),
                        _ => {}
                    }
                    for (c, q) in v.into_iter().enumerate() {
                        st(ls.as_mut_ptr(), (48 * t + 16 * c) as u32, q);
                    }
                }
                let (len, rad) = (g.f(m) & !SIGN, g.f(m) & !SIGN);
                let path = Path::new(f, len, rad, f.fm(rad, rad));
                let (o, at, both) = (&mut Loose::new(), ls.as_mut_ptr(), k % 2 == 0);
                let got = planes(o, at, 0, 4, path, both);
                if o.in_range() {
                    let want = planes(&mut { f }, at, 0, 4, path, both);
                    let all = |p: &Planes| {
                        let masks = [p.away, p.along, p.near, p.miss, p.inside];
                        (masks, p.t, p.at, p.n, p.raw, p.nn)
                    };
                    assert_eq!(all(&got), all(&want), "{k}");
                    fast[0] += 1;
                }
                let v = [0, 16, 32].map(|c| ld(at, c));
                let o = &mut Loose::new();
                let got = around(o, path, &v);
                if o.in_range() {
                    assert_eq!(read(&got), read(&around(&mut { f }, path, &v)), "{k}");
                    fast[1] += 1;
                }
            }
            assert!(fast.iter().all(|&x| x > n / 3), "{fast:?} of {n}");
        });
    }
}
