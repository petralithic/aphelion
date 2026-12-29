//! Narrow-phase collision: how near a sphere, resting or on its way along a segment, comes to a
//! shape made of simple parts (the narrow job's overlay modules sub_DB9B00_11280, function
//! 0x112B0, and sub_DBFC80_11580, function 0x115B0, with all they call but the box test, which is
//! [`narrow_obb::capsule_box`]), in Rust.
//!
//! Both keep the nearest part so far by its gap, which is below 0 where the two overlap.

use perihelion_runtime::spu::float::{self, Fpu, fcgt};
use perihelion_runtime::spu::{Q, ls::Ls};

use super::lanes::{HALF, ONE, SIGN, inv_sqrt};
use super::narrow_cmd::Unported;
use super::narrow_obb;
use super::narrow_shape::{
    Query, SHORT, THIN, across, along, dot, keep, over, parts, root, turned, unit, within_axes, xyz,
};
use super::spu_ops::{Regs, W};

/// The resting sphere's function at its own frame, and its points' word 3.
const REST_ENTRY: u32 = 0x1_12B0;
const REST_POINT: u32 = 0x1_1FC0;
/// The moving one's, with the direction for an axis of no length.
const PASS_ENTRY: u32 = 0x1_15B0;
const PASS_POINT: u32 = 0x1_3010;
const PASS_DEFAULT: u32 = 0x1_3020;
/// How much stack 0x115B0 takes.
const FRAME: u32 = 528;
/// Where a result has the gap.
const GAP: u32 = 0x58;
/// The least share of the way between two centres that is the query's (0.0001).
const LEAST: u32 = 0x38D1_B717;

/// Whether `x` is within about 1e-5 of 0.
fn none(x: u32) -> bool {
    fcgt(SHORT, x & !SIGN) != 0
}

fn at_least(least: u32, x: u32) -> u32 {
    if fcgt(least, x) != 0 { least } else { x }
}

fn clamp01(x: u32) -> u32 {
    let x = if fcgt(x, ONE) != 0 { ONE } else { x };
    if fcgt(0, x) != 0 { 0 } else { x }
}

/// What a part is touched with: the gap, the sphere's centre then, the point on the part, and the
/// way from there to the centre.
struct Touch {
    gap: u32,
    at: W,
    point: W,
    normal: W,
}

/// The sphere of `radius` at `at` against the one of radius `r` around `c`, if nearer than
/// `best`: the gap and the point between them.
fn ball(f: Fpu, at: W, c: W, [r, radius, best]: [u32; 3]) -> Option<(u32, W)> {
    let to = f.fs4(c, at);
    let (d2, reach) = (dot(f, to, to), f.fa(radius, r));
    if fcgt(f.fm(reach, reach), d2) == 0 {
        return None;
    }
    let gap = f.fs(f.fs(root(f, d2), r), radius);
    if fcgt(best, gap) == 0 {
        return None;
    }
    let mine = at_least(LEAST, f.fa(radius, gap));
    Some((gap, along(f, to, over(f, mine, f.fa(r, mine)), at)))
}

/// 0x11538: the resting sphere against the box at `part`.
fn rest_box(f: Fpu, ls: &Ls, part: u32, at: W, radius: u32, best: u32) -> Option<(u32, W)> {
    let [x, y, z, center] = [0x10, 0x20, 0x30, 0x40].map(|k| ls.q(part + k).0);
    let p = within_axes(f, [x, y, z], f.fs4(at, center));
    let inside: W = std::array::from_fn(|k| {
        let h = [x[3], y[3], z[3], 0][k];
        let low = f.fs(0, h);
        if fcgt(p[k], h) != 0 {
            h
        } else {
            at_least(low, p[k])
        }
    });
    let out = f.fs4(p, inside);
    let d2 = dot(f, out, out);
    if fcgt(f.fm(radius, radius), d2) == 0 {
        return None;
    }
    let gap = f.fs(root(f, d2), radius);
    if fcgt(best, gap) == 0 {
        return None;
    }
    let mut touched = inside;
    if fcgt(THIN, f.fa(radius, gap)) != 0 {
        // The centre is in the box: the point is a little further in.
        touched = p;
        let l = root(f, dot(f, p, p));
        if fcgt(l, SHORT) != 0 {
            touched = along(f, p, over(f, THIN ^ SIGN, l), p);
        }
    }
    Some((gap, turned(f, [x, y, z], touched, center)))
}

/// 0x11C98: the resting sphere against the cylinder from `a` to `b`.
fn rest_cylinder(f: Fpu, [a, b]: [W; 2], at: W, radius: u32) -> Option<(u32, W)> {
    let r = at_least(THIN, a[3]);
    let middle = f.fm4(f.fa4(a, b), [HALF; 4]);
    let (half, from_middle) = (f.fs4(b, middle), f.fs4(at, middle));
    let half2 = dot(f, half, half);
    let quick = |x: u32| float::fi(x, float::frsqest(x));
    let inverse = |x: u32| float::fi(x, float::frest(x));
    let e = quick(half2);
    let (axis, length) = (f.fm4(half, [e; 4]), inverse(e));
    let up = dot(f, from_middle, axis);
    let side = f.fnms4([up; 4], axis, from_middle);
    let (up2, side2) = (f.fm(up, up), dot(f, side, side));
    let (tall, wide) = (f.fa(length, radius), f.fa(radius, r));
    if fcgt(f.fnms(tall, tall, up2), SHORT) != 0 || fcgt(f.fnms(wide, wide, side2), SHORT) != 0 {
        return None;
    }
    let each = quick(side2);
    let past = f.fs(up & !SIGN, length);
    let in_from_side = f.fs(r, inverse(each));
    let (between, within) = (fcgt(half2, up2) != 0, fcgt(r, inverse(each)) != 0);
    let share = |inside: bool| if inside { 0 } else { ONE };
    let k = f.fm(f.fm(share(within), in_from_side), each);
    let back = if fcgt(up, 0) != 0 {
        f.fs(0, past)
    } else {
        past
    };
    let point = f.fma4(
        [share(between); 4],
        f.fm4(axis, [back; 4]),
        along(f, side, k, at),
    );
    let gap = if between || within {
        let way = f.fs4(point, at);
        inverse(inv_sqrt(f, dot(f, way, way)))
    } else {
        let least = if fcgt(in_from_side, past) != 0 {
            past
        } else {
            in_from_side
        };
        f.fs(0, least)
    };
    Some((f.fs(gap, radius), point))
}

/// 0x112B0: test the parts the query asks for against the sphere at its start, keeping the
/// nearest in its result. `at` is where the overlay has the function.
pub fn rest(ls: &mut Ls, at: u32, q: &Query) {
    let f = Fpu::current();
    let w3 = ls.q(REST_POINT.wrapping_add(at.wrapping_sub(REST_ENTRY))).0;
    for [i, part, kind, group] in parts(ls, q) {
        let best = ls.w(q.result + GAP);
        let [a, b] = [0x10, 0x20].map(|k| ls.q(part + k).0);
        let sizes = [at_least(THIN, a[3]), q.radius, best];
        let found = match kind {
            4 => rest_box(f, ls, part, q.from, q.radius, best),
            5 => ball(f, q.from, a, sizes),
            6 => {
                let axis = f.fs4(b, a);
                let t = over(f, dot(f, f.fs4(q.from, a), axis), dot(f, axis, axis));
                ball(f, q.from, along(f, axis, clamp01(t), a), sizes)
            }
            8 => rest_cylinder(f, [a, b], q.from, q.radius)
                .map(|(gap, point)| (f.fs(gap, q.radius), point))
                .filter(|&(gap, _)| fcgt(best, gap) != 0),
            _ => None,
        };
        let Some((gap, point)) = found else { continue };
        let [centre, normal] = [0, 0x30].map(|k| ls.q(q.result + k).0);
        keep(ls, q, w3, [i, group], [centre, point, normal]);
        ls.set_w(q.result + GAP, gap);
    }
}

/// The nearest points of two segments, and how far apart they are.
struct Nearest {
    on: W,
    other: W,
    gap: u32,
}

/// 0x124F0: the nearest points of the segments `p0` to `p1` and `a` to `b`.
fn nearest(f: Fpu, [p0, p1]: [W; 2], [a, b]: [W; 2]) -> Nearest {
    let gt = |a, b| fcgt(a, b) != 0;
    let (d, e, w) = (f.fs4(p1, p0), f.fs4(b, a), f.fs4(p0, a));
    let (dd, de, ee) = (dot(f, d, d), dot(f, d, e), dot(f, e, e));
    let (ew, dw) = (dot(f, e, w), dot(f, d, w));
    let det = f.fms(dd, ee, f.fm(de, de));
    // Each as a numerator and what it's over: along the first segment, along the second.
    let (mut s, mut t) = ([0, ONE], [ew, ee]);
    if !gt(SHORT, det) {
        let along = f.fms(de, ew, f.fm(ee, dw));
        (s, t) = if gt(0, along) {
            ([0, det], [ew, ee])
        } else if gt(along, det) {
            ([det, det], [f.fa(de, ew), ee])
        } else {
            ([along, det], [f.fms(dd, ew, f.fm(de, dw)), det])
        };
    }
    // Past one of the second's ends: the first's point nearest that end.
    let end = if gt(0, t[0]) {
        t[0] = 0;
        Some((gt(dw, 0), dw ^ SIGN))
    } else if gt(t[0], t[1]) {
        t[0] = t[1];
        let x = f.fs(de, dw);
        Some((gt(0, x), x))
    } else {
        None
    };
    match end {
        Some((true, _)) => s[0] = 0,
        Some((false, x)) => s = if gt(x, dd) { [s[1], s[1]] } else { [x, dd] },
        None => {}
    }
    let share = |[x, whole]: [u32; 2]| if none(x) { 0 } else { over(f, x, whole) };
    let (on, other) = (along(f, d, share(s), p0), along(f, e, share(t), a));
    let apart = f.fs4(other, on);
    Nearest {
        on,
        other,
        gap: root(f, dot(f, apart, apart)),
    }
}

/// The moving sphere: its way as a segment, and its radius.
struct Pass {
    f: Fpu,
    ends: [W; 2],
    way: W,
    length2: u32,
    radius: u32,
    default: W,
}

impl Pass {
    /// 0x11850: the box test at `part`, its results in 0x115B0's frame at `sp`.
    fn on_box(&self, ls: &mut Ls, [part, sp, delta]: [u32; 3]) -> Result<Option<Touch>, Unported> {
        let (segment, out) = (sp + 0x20, sp + 0x70);
        let [[x, y, z, _], to] = self.ends;
        ls.set_q(segment + 0x10, Q([x, y, z, self.radius]));
        ls.set_q(segment + 0x20, Q(to));
        let args = [segment, part, out].map(|x| [x; 4]);
        let mut r: Regs = [[0; 4]; 128];
        r[1] = [sp; 4];
        r[3..6].copy_from_slice(&args);
        if !narrow_obb::capsule_box(ls.as_ptr().cast_mut(), &mut r, delta) {
            return Err(Unported);
        }
        let [at, point, normal] = [0, 0x10, 0x30].map(|k| ls.q(out + k).0);
        Ok((r[3][0] != 0).then(|| Touch {
            gap: ls.w(out + GAP),
            at,
            point,
            normal,
        }))
    }

    /// 0x11920.
    fn on_sphere(&self, c: W, best: u32) -> Option<Touch> {
        let f = self.f;
        let from = self.ends[0];
        let t = over(f, dot(f, f.fs4(c, from), self.way), self.length2);
        let at = along(f, self.way, clamp01(t), from);
        let (gap, point) = ball(f, at, c, [at_least(THIN, c[3]), self.radius, best])?;
        let mut normal = f.fs4(at, point);
        if normal[..3].iter().all(|&x| none(x)) {
            normal = across(f, self.way);
        }
        Some(Touch {
            gap,
            at,
            point,
            normal,
        })
    }

    /// 0x11B20.
    fn on_capsule(&self, ends: [W; 2]) -> Touch {
        let f = self.f;
        let n = nearest(f, self.ends, ends);
        let r = at_least(THIN, ends[0][3]);
        let (normal, out) = if none(n.gap) {
            let normal = unit(f, across(f, self.way), self.default);
            (normal, at_least(r, self.radius))
        } else {
            (f.fs4(n.on, n.other), over(f, ends[0][3], n.gap))
        };
        Touch {
            gap: f.fs(f.fs(n.gap, r), self.radius),
            at: n.on,
            point: along(f, normal, out, n.other),
            normal,
        }
    }

    /// 0x127F8: the cylinder's side and its flat end nearest the path, each as a segment.
    fn on_cylinder(&self, ends: [W; 2]) -> Option<Touch> {
        let f = self.f;
        let n = nearest(f, self.ends, ends);
        let r = ends[0][3];
        let reach = f.fa(self.radius, r);
        if fcgt(n.gap, reach) != 0 {
            return None;
        }
        let if_any = |l2: u32, x: W| if fcgt(l2, SHORT) != 0 { x } else { [0; 4] };
        let whole = f.fs4(ends[1], ends[0]);
        let e = inv_sqrt(f, dot(f, whole, whole));
        let (axis, length) = (f.fm4(whole, [e; 4]), float::fi(e, float::frest(e)));
        let apart = f.fs4(n.on, n.other);
        let up = dot(f, axis, apart);
        let up2 = f.fm(up, up);
        let rise = if_any(up2, f.fm4([up; 4], axis));
        let axis = f.fm4(if_any(up2, [float::fi(up, float::frest(up)); 4]), rise);
        let side = f.fs4(apart, rise);
        let side2 = dot(f, side, side);
        let out = f.fm4(if_any(side2, side), if_any(side2, [inv_sqrt(f, side2); 4]));
        let rim = along(f, out, r, n.other);
        let test = |to: W, default: W| {
            let n = nearest(f, self.ends, [rim, to]);
            let near = fcgt(SHORT, n.gap) != 0;
            Touch {
                gap: n.gap,
                at: n.on,
                point: n.other,
                normal: if near { default } else { f.fs4(n.on, n.other) },
            }
        };
        let flat = test(along(f, out, r ^ SIGN, n.other), axis);
        let wall = test(f.fa4(f.fnms4(axis, [length; 4], [0; 4]), rim), out);
        let nearer = if fcgt(wall.gap, flat.gap) != 0 {
            flat
        } else {
            wall
        };
        (fcgt(self.radius, nearer.gap) != 0).then(|| Touch {
            gap: f.fs(nearer.gap, self.radius),
            ..nearer
        })
    }
}

/// 0x115B0: test the parts the query asks for against the sphere on its way from its start to its
/// end, keeping the nearest in its result. `at` is where the overlay has the function and `r1` the
/// stack.
pub fn pass(ls: &mut Ls, at: u32, r1: u32, q: &Query) -> Result<(), Unported> {
    let f = Fpu::current();
    let (sp, delta) = (r1.wrapping_sub(FRAME), at.wrapping_sub(PASS_ENTRY));
    let [w3, default] = [PASS_POINT, PASS_DEFAULT].map(|k| ls.q(k.wrapping_add(delta)).0);
    let way = f.fs4(q.to, q.from);
    let p = Pass {
        f,
        ends: [q.from, q.to],
        way,
        length2: dot(f, way, way),
        radius: q.radius,
        default,
    };
    for [i, part, kind, group] in parts(ls, q) {
        let best = ls.w(q.result + GAP);
        let ends = [0x10, 0x20].map(|k| ls.q(part + k).0);
        let touch = match kind {
            4 => p.on_box(ls, [part, sp, delta])?,
            5 => p.on_sphere(ends[0], best),
            6 => Some(p.on_capsule(ends)),
            8 => p.on_cylinder(ends),
            _ => None,
        };
        let Some(touch) = touch.filter(|t| fcgt(best, t.gap) != 0) else {
            continue;
        };
        let [at, point, normal] = [touch.at, touch.point, touch.normal].map(xyz);
        keep(ls, q, w3, [i, group], [at, point, normal]);
        ls.set_w(q.result + GAP, touch.gap);
    }
    Ok(())
}
