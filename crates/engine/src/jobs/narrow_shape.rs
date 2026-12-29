//! Narrow-phase collision: a moving sphere or a segment against a shape made of simple parts,
//! boxes, spheres, capsules and cylinders (the narrow job's overlay modules sub_DBBB80_11F00,
//! function 0x11F30, and sub_DBDE80_11080, function 0x110B0, with all they call but the sphere's
//! box test, which is [`narrow_box::capsule_box`]), in Rust.
//!
//! The parts are 80 bytes each: the kind, the group and the flags in the first bytes, what the
//! part is called in the result, then its corners or axes. [`sweep`] and [`segment`] go through
//! those the query asks for. A hit of the sphere's moves its path's end back to it, so each part
//! only has to beat the ones before.

use perihelion_runtime::spu::float::{self, Fpu, fcgt};
use perihelion_runtime::spu::{Q, ls::Ls};

use super::broad_cmd::set_h;
use super::lanes::{HALF, ONE, SIGN, inv_sqrt};
use super::narrow_box;
use super::narrow_cmd::Unported;
use super::spu_ops::{Regs, W, zip};

/// The module's function at its own frame, and what [`sweep`] reads of its constants: word 3 of
/// a point, and the direction for an axis of no length.
const ENTRY: u32 = 0x1_1F30;
const POINT: u32 = 0x1_3CD0;
const DEFAULT: u32 = 0x1_3CE0;
/// How much stack 0x11F30 takes.
const FRAME: u32 = 560;

/// The best time before any hit: just over 1, so that one at the path's end counts.
const WHOLE: u32 = 0x3F80_0053;
/// A squared length below which a path or an axis has none (about 1e-5).
pub(super) const SHORT: u32 = 0x3727_C5AC;
/// The squared length a direction must exceed to be normalized (about 1e-7).
const TINY: u32 = 0x33D6_0000;
/// The path has to go into the surface by this much to touch it (-0.0003).
const INTO: u32 = 0xB99D_4951;
const MINUS_TWO: u32 = 0xC000_0000;
const MINUS_FOUR: u32 = 0xC080_0000;

pub(super) fn dot(f: Fpu, a: W, b: W) -> u32 {
    let p = f.fm4(a, b);
    f.fa(f.fa(p[0], p[1]), p[2])
}

/// `a + d * t`.
pub(super) fn along(f: Fpu, d: W, t: u32, a: W) -> W {
    f.fma4(d, [t; 4], a)
}

const fn yzx([x, y, z, _]: W) -> W {
    [y, z, x, x]
}

fn cross(f: Fpu, a: W, b: W) -> W {
    yzx(f.fnms4(yzx(b), a, f.fm4(b, yzx(a))))
}

/// `a / b` as the SPU code refines it: frest, fi and one step.
pub(super) fn over(f: Fpu, a: u32, b: u32) -> u32 {
    let e = float::fi(b, float::frest(b));
    let x = f.fm(a, e);
    f.fma(f.fnms(x, b, a), e, x)
}

/// The square root of `x`, 0 for one that isn't above it.
pub(super) fn root(f: Fpu, x: u32) -> u32 {
    if fcgt(x, 0) == 0 {
        return 0;
    }
    f.fm(inv_sqrt(f, x), x)
}

/// `x` made a unit, or the module's default when it has no length.
pub(super) fn unit(f: Fpu, x: W, default: W) -> W {
    let l = dot(f, x, x);
    if fcgt(l, TINY) == 0 {
        return default;
    }
    f.fm4(x, [inv_sqrt(f, l); 4])
}

/// A path: its start, its way and that one's squared length.
#[derive(Clone, Copy)]
pub(super) struct Path {
    pub from: W,
    pub way: W,
    pub length2: u32,
}

/// 0x12C70: when the path meets the sphere around `c` with the squared radius `rr`, if before
/// `best`; 0 when it starts inside.
fn sphere(f: Fpu, p: Path, c: W, rr: u32, best: u32) -> Option<u32> {
    if fcgt(SHORT, p.length2) != 0 {
        return None;
    }
    let to = f.fs4(c, p.from);
    let gap = f.fs(dot(f, to, to), rr);
    if fcgt(gap, 0) == 0 {
        return Some(0);
    }
    let b = f.fm(dot(f, p.way, to), MINUS_TWO);
    let disc = f.fma(b, b, f.fm(gap, f.fm(p.length2, MINUS_FOUR)));
    if fcgt(0, disc) != 0 {
        return None;
    }
    let half = f.fm(over(f, ONE, p.length2), HALF);
    let root = root(f, disc);
    let t = f.fm(half, f.fs(b ^ SIGN, root));
    if fcgt(t, f.fm(half, f.fs(root, b))) != 0 {
        super::stop();
    }
    (fcgt(0, t) == 0 && fcgt(best, t) != 0).then_some(t)
}

/// Where a path meets the endless cylinder around a segment ([`side`]).
enum Side {
    /// Between the segment's ends: when, and the nearest point on it.
    Between(u32, W),
    /// Before its start, or past its end.
    Before,
    Past,
}

/// 0x12E40: the path against the cylinder around `a` to `b` with the squared radius `rr`.
fn side(f: Fpu, p: Path, [a, b]: [W; 2], rr: u32, best: u32) -> Option<Side> {
    let axis = f.fs4(b, a);
    let from_a = f.fs4(p.from, a);
    let ll = dot(f, axis, axis);
    if fcgt(SHORT, ll) != 0 {
        return sphere(f, p, a, rr, best).map(|t| Side::Between(t, a));
    }
    let (m, n) = (cross(f, axis, from_a), cross(f, axis, p.way));
    let nn = dot(f, n, n);
    let t = if fcgt(nn, SHORT) == 0 {
        // Along the axis: in the cylinder all the way, or never.
        let foot = along(f, axis, over(f, dot(f, from_a, axis), ll), a);
        let out = f.fs4(foot, p.from);
        if fcgt(rr, dot(f, out, out)) == 0 {
            return None;
        }
        0
    } else {
        let (mn, mm) = (dot(f, m, n), dot(f, m, m));
        let b = f.fa(mn, mn);
        let c = f.fnms(ll, rr, mm);
        let disc = f.fma(b, b, f.fm(c, f.fm(nn, MINUS_FOUR)));
        if fcgt(0, disc) != 0 {
            return None;
        }
        let half = f.fm(over(f, ONE, nn), HALF);
        let root = root(f, disc);
        let t = f.fm(half, f.fs(b ^ SIGN, root));
        if fcgt(t, best) != 0 {
            return None;
        }
        if fcgt(0, t) == 0 {
            t
        } else if fcgt(0, f.fm(half, f.fs(root, b))) != 0 {
            return None;
        } else {
            0
        }
    };
    let s = dot(f, f.fs4(along(f, p.way, t, p.from), a), axis);
    Some(if fcgt(0, s) != 0 {
        Side::Before
    } else if fcgt(s, ll) != 0 {
        Side::Past
    } else {
        Side::Between(t, along(f, axis, over(f, s, ll), a))
    })
}

/// 0x13300: when the path meets the capsule, and the nearest point on its axis then.
fn capsule(f: Fpu, p: Path, ends: [W; 2], radius: u32, best: u32) -> Option<(u32, W)> {
    let rr = f.fm(radius, radius);
    let end = match side(f, p, ends, rr, best)? {
        Side::Between(t, at) => return Some((t, at)),
        Side::Before => ends[0],
        Side::Past => ends[1],
    };
    sphere(f, p, end, rr, best).map(|t| (t, end))
}

/// 0x130E8: when the path meets the cylinder, by its side or through one of its flat ends, and the
/// way out there.
fn cylinder(f: Fpu, p: Path, [a, b]: [W; 2], radius: u32, best: u32) -> Option<(u32, W)> {
    let rr = f.fm(radius, radius);
    let (end, out) = match side(f, p, [a, b], rr, best)? {
        Side::Between(t, near) => {
            return Some((t, f.fs4(along(f, p.way, t, p.from), near)));
        }
        Side::Before => (a, f.fs4(a, b)),
        Side::Past => (b, f.fs4(b, a)),
    };
    let speed = dot(f, out, p.way);
    if fcgt(0, speed) == 0 {
        return None;
    }
    let slow = fcgt(speed & !SIGN, SHORT) == 0;
    let each = if slow {
        speed
    } else {
        let e = float::fi(speed, float::frest(speed));
        f.fma(f.fnms(e, speed, ONE), e, e)
    };
    let t = f.fm(each, f.fs(dot(f, out, end), dot(f, out, p.from)));
    if fcgt(best, t) == 0 {
        return None;
    }
    let off = f.fs4(along(f, p.way, t, p.from), end);
    (fcgt(f.fs(dot(f, off, off), rr), SHORT) == 0).then_some((t, out))
}

/// What a part is hit with: the sphere's centre then, when, the point touched and the way out.
struct Hit {
    t: u32,
    /// The path up to it: its way, its end and its squared length.
    way: W,
    at: W,
    length2: u32,
    point: W,
    normal: W,
}

/// The test's arguments (r3 to r12); r11, the shape's data, starts its list of parts at 0x80.
pub struct Query {
    pub from: W,
    pub to: W,
    pub radius: u32,
    /// The query's flags and groups: the first words of its size and group.
    pub flags: u32,
    pub groups: u32,
    pub mask: u32,
    pub best: u32,
    pub result: u32,
    pub data: u32,
    pub object: u32,
}

/// The parts a query asks for: their numbers, places, kinds and names.
pub(super) fn parts(ls: &Ls, q: &Query) -> Vec<[u32; 4]> {
    let list = q.data + 128;
    let first = list + u32::from(ls.h(list));
    if first == 0 {
        super::stop();
    }
    let head = |i: u32| {
        let part = first + 80 * i;
        let head = ls.w(part);
        let [kind, group, flags] = [24, 16, 8].map(|k| head >> k & 0xFF);
        let own = u32::from(ls.h(part + 10)) >> 8;
        q.wants(group, flags, own).then_some([i, part, kind, group])
    };
    (0..u32::from(ls.h(list + 2))).filter_map(head).collect()
}

impl Query {
    /// Whether the query asks for a part with these bytes.
    const fn wants(&self, group: u32, flags: u32, own: u32) -> bool {
        own & 0x80 == 0
            && own & self.mask & 0xFF != 0
            && flags & self.flags >> 8 == 0
            && group & self.groups >> 24 == self.groups >> 16 & 0xFF
            && flags & self.flags & 0xFF == self.flags & 0xFF
            && group & self.groups >> 8 != self.groups & 0xFF
    }
}

/// The path as the parts so far leave it.
struct Sweep {
    f: Fpu,
    path: Path,
    to: W,
    /// The whole path's way.
    whole: W,
    radius: u32,
    default: W,
}

impl Sweep {
    /// A hit at `t` with its way and end; the point and normal are filled in after.
    fn at(&self, t: u32) -> Hit {
        let f = self.f;
        let way = f.fm4(self.path.way, [t; 4]);
        Hit {
            t,
            way,
            at: f.fa4(way, self.path.from),
            length2: dot(f, way, way),
            point: [0; 4],
            normal: [0; 4],
        }
    }

    /// The path worked out from its ends again, as the axis tests have it: after a hit its way
    /// is off by a rounding.
    fn ends(&self) -> Path {
        let way = self.f.fs4(self.to, self.path.from);
        Path {
            way,
            length2: dot(self.f, way, way),
            ..self.path
        }
    }

    fn faces(&self, hit: Hit) -> Option<Hit> {
        (fcgt(INTO, dot(self.f, self.whole, hit.normal)) != 0).then_some(hit)
    }

    /// The hit at `t` on a ball around `c`.
    fn on_ball(&self, t: u32, c: W, radius: u32) -> Option<Hit> {
        let f = self.f;
        let mut hit = self.at(t);
        hit.normal = f.fs4(hit.at, c);
        let k = f.fm(radius, inv_sqrt(f, dot(f, hit.normal, hit.normal)));
        hit.point = along(f, hit.normal, k, c);
        self.faces(hit)
    }

    fn on_sphere(&self, c: W) -> Option<Hit> {
        let f = self.f;
        let sum = f.fa(self.radius, c[3]);
        let t = sphere(f, self.path, c, f.fm(sum, sum), WHOLE)?;
        self.on_ball(t, c, c[3])
    }

    fn on_capsule(&self, ends: [W; 2]) -> Option<Hit> {
        let sum = self.f.fa(self.radius, ends[0][3]);
        let (t, c) = capsule(self.f, self.ends(), ends, sum, WHOLE)?;
        self.on_ball(t, c, ends[0][3])
    }

    /// 0x124A0: the cylinder grown by the sphere's radius all round, then its rim rounded off.
    fn on_cylinder(&self, [a, b]: [W; 2]) -> Option<Hit> {
        let (f, r) = (self.f, self.radius);
        let axis = unit(f, f.fs4(b, a), self.default);
        let grown = [f.fnms4(axis, [r; 4], a), along(f, axis, r, b)];
        let (t, _) = cylinder(f, self.ends(), grown, f.fa(r, a[3]), WHOLE)?;
        let at = along(f, f.fs4(self.to, self.path.from), t, self.path.from);
        let middle = f.fm4(f.fa4(a, b), [HALF; 4]);
        let from_middle = f.fs4(at, middle);
        let half = f.fs4(b, middle);
        let up = dot(f, from_middle, axis);
        let side = f.fnms4([up; 4], axis, from_middle);
        let (far, upper) = (dot(f, side, side), fcgt(up, 0) != 0);
        let past_end = fcgt(f.fm(up, up), dot(f, half, half)) != 0;
        let outward = f.fm4(side, [inv_sqrt(f, far); 4]);
        if past_end && fcgt(far, f.fm(a[3], a[3])) != 0 {
            let end = if upper { half } else { f.fs4([0; 4], half) };
            let rim = f.fa4(f.fa4(middle, end), f.fm4(outward, [a[3]; 4]));
            let t = sphere(f, self.path, rim, f.fm(r, r), WHOLE)?;
            let mut hit = self.at(t);
            hit.point = rim;
            hit.normal = f.fs4(hit.at, rim);
            return self.faces(hit);
        }
        let point = if past_end {
            let back = if upper { f.fs4([0; 4], axis) } else { axis };
            along(f, back, r, at)
        } else {
            f.fnms4(outward, [r; 4], at)
        };
        let way = f.fs4(at, self.path.from);
        let length2 = dot(f, way, way);
        if fcgt(self.path.length2, length2) == 0 {
            return None;
        }
        self.faces(Hit {
            t,
            way,
            at,
            length2,
            point,
            normal: f.fs4(at, point),
        })
    }

    /// 0x122B0: the box test at `part`, its results in 0x11F30's frame at `sp`.
    fn on_box(&self, ls: &mut Ls, [part, sp, delta]: [u32; 3]) -> Result<Option<Hit>, Unported> {
        let f = self.f;
        let [normal, point, time] = [0x50, 0x60, 0x70].map(|k| sp + k);
        ls.set_w(time, WHOLE);
        let args = [part, time, normal, point].map(|x| [x; 4]);
        let args = [
            self.path.from,
            self.to,
            [self.radius; 4],
            args[0],
            args[1],
            args[2],
            args[3],
        ];
        let mut r: Regs = [[0; 4]; 128];
        r[1] = [sp; 4];
        r[3..10].copy_from_slice(&args);
        if !narrow_box::capsule_box(ls.as_ptr().cast_mut(), &mut r, delta) {
            return Err(Unported);
        }
        if r[3][0] == 0 {
            return Ok(None);
        }
        let [x, y, z, center] = [0x10, 0x20, 0x30, 0x40].map(|k| ls.q(part + k).0);
        let turned = |v: W| {
            let xy = along(f, y, v[1], f.fm4(x, [v[0]; 4]));
            along(f, z, v[2], xy)
        };
        let mut hit = self.at(ls.w(time));
        hit.normal = turned(unit(f, ls.q(normal).0, self.default));
        hit.point = f.fa4(turned(ls.q(point).0), center);
        Ok(self.faces(hit))
    }
}

/// Test the parts the query asks for, keeping the nearest hit in its result. `at` is where the
/// overlay has its 0x11F30 and `r1` the stack.
pub fn sweep(ls: &mut Ls, at: u32, r1: u32, q: &Query) -> Result<(), Unported> {
    let f = Fpu::current();
    let (sp, delta) = (r1.wrapping_sub(FRAME), at.wrapping_sub(ENTRY));
    let point = ls.q(POINT.wrapping_add(delta)).0;
    let whole = f.fs4(q.to, q.from);
    let mut s = Sweep {
        f,
        path: Path {
            from: q.from,
            way: whole,
            length2: 0,
        },
        to: q.to,
        whole,
        radius: q.radius,
        default: ls.q(DEFAULT.wrapping_add(delta)).0,
    };
    let mut best = ONE;
    if fcgt(WHOLE, q.best) != 0 {
        best = q.best;
        s.path.way = f.fm4(whole, [best; 4]);
        s.to = f.fa4(q.from, s.path.way);
    }
    s.path.length2 = dot(f, s.path.way, s.path.way);
    for [i, part, kind, group] in parts(ls, q) {
        let ends = [0x10, 0x20].map(|k| ls.q(part + k).0);
        let hit = match kind {
            4 => s.on_box(ls, [part, sp, delta])?,
            5 => s.on_sphere(ends[0]),
            6 => s.on_capsule(ends),
            8 => s.on_cylinder(ends),
            _ => None,
        };
        let Some(hit) = hit else { continue };
        best = f.fm(best, hit.t);
        s.path.way = hit.way;
        s.path.length2 = hit.length2;
        s.to = hit.at;
        keep(ls, q, point, [i, group], [hit.at, hit.point, hit.normal]);
        ls.set_w(q.result + 0x54, best);
    }
    Ok(())
}

/// Makes the part `i` the query's result: where the query is then, the point touched and the way
/// out, with `w3` a point's word 3.
pub(super) fn keep(
    ls: &mut Ls,
    q: &Query,
    w3: W,
    [i, group]: [u32; 2],
    [at, touched, normal]: [W; 3],
) {
    let on = |x: W| Q(zip(xyz(x), w3, |a, b| a | b));
    ls.set_q(q.result, on(at));
    ls.set_q(q.result + 0x10, on(touched));
    ls.set_q(q.result + 0x30, Q(xyz(normal)));
    for k in [0x2C, 0x4C] {
        ls.set_w(q.result + k, 0);
    }
    ls.set_w(q.result + 0x50, q.object);
    set_h(ls, q.result + 0x5C, i);
    ls.set_w(q.result + 0x60, group);
}

/// `v` along each of a box's axes.
pub(super) fn within_axes(f: Fpu, axes: [W; 3], v: W) -> W {
    let on = |m: W| f.fma(m[2], v[2], f.fma(m[1], v[1], f.fm(m[0], v[0])));
    let [x, y, z] = axes.map(on);
    [x, y, z, 0]
}

/// The place `v` along a box's axes, from its centre.
pub(super) fn turned(f: Fpu, [x, y, z]: [W; 3], v: W, center: W) -> W {
    along(f, z, v[2], along(f, y, v[1], along(f, x, v[0], center)))
}

/// `x` with word 3 cleared.
pub(super) const fn xyz([x, y, z, _]: W) -> W {
    [x, y, z, 0]
}

/// The segment's module: its function at its own frame, its point's word 3, and the normal at a
/// sphere's centre.
const RAY_ENTRY: u32 = 0x1_10B0;
const RAY_POINT: u32 = 0x1_24A0;
const RAY_DEFAULT: u32 = 0x1_24B0;
/// The least radius a part is given (0.001).
pub(super) const THIN: u32 = 0x3A83_126E;

/// 0x11900: a vector across `v`, from the axis it goes along least.
pub(super) fn across(f: Fpu, v: W) -> W {
    let [x, y, z, _] = v.map(|k| k & !SIGN);
    let axis = if fcgt(x, y) != 0 {
        if fcgt(x, z) != 0 { 1 } else { 0 }
    } else if fcgt(y, z) != 0 {
        2
    } else {
        0
    };
    let mut e = [0; 4];
    e[axis] = ONE;
    cross(f, e, v)
}

/// 0x11980: the segment against the box at `part`: when it goes in, and the way out along the
/// box's axes. A start inside counts as 0, with where that is from the centre as the way out.
fn into_box(f: Fpu, ls: &Ls, part: u32, ends: [W; 2], best: u32) -> Option<(u32, W)> {
    let [x, y, z, center] = [0x10, 0x20, 0x30, 0x40].map(|k| ls.q(part + k).0);
    let half = [x[3], y[3], z[3]];
    let [a, b] = ends.map(|end| within_axes(f, [x, y, z], f.fs4(end, center)));
    let gt = |a, b| fcgt(a, b) != 0;
    let within = |k: usize, v: u32| gt(v, half[k] ^ SIGN) && gt(half[k], v);
    if (0..3).all(|k| within(k, a[k])) {
        return Some((0, [a[0], a[1], a[2], 0]));
    }
    let way: [u32; 3] = std::array::from_fn(|k| f.fs(b[k], a[k]));
    for k in 0..3 {
        let (h, low) = (half[k], half[k] ^ SIGN);
        // One it doesn't cross counts as met just past the path's end.
        let t = if gt(a[k], h) && gt(h, b[k]) {
            over(f, f.fs(h, a[k]), way[k])
        } else if gt(b[k], low) && gt(low, a[k]) {
            over(f, f.fs(low, a[k]), way[k])
        } else {
            WHOLE
        };
        if !gt(best, t) {
            continue;
        }
        let at: [u32; 3] = std::array::from_fn(|j| f.fma(way[j], t, a[j]));
        if (0..3).all(|j| j == k || within(j, at[j])) {
            let mut out = [0; 4];
            out[k] = at[k];
            return Some((t, out));
        }
    }
    None
}

/// 0x110B0: test the parts the query asks for against the segment from its start to its end,
/// keeping the nearest hit in its result. `at` is where the overlay has the function.
pub fn segment(ls: &mut Ls, at: u32, q: &Query) {
    let f = Fpu::current();
    let delta = at.wrapping_sub(RAY_ENTRY);
    let [point, default] = [RAY_POINT, RAY_DEFAULT].map(|k| ls.q(k.wrapping_add(delta)).0);
    let way = f.fs4(q.to, q.from);
    let path = Path {
        from: q.from,
        way,
        length2: dot(f, way, way),
    };
    let mut best = q.best;
    for [i, part, kind, group] in parts(ls, q) {
        let ends = [0x10, 0x20].map(|k| ls.q(part + k).0);
        let radius = if fcgt(THIN, ends[0][3]) == 0 {
            ends[0][3]
        } else {
            THIN
        };
        let or = |n: W, other: W| {
            let none = (0..3).all(|k| fcgt(SHORT, n[k] & !SIGN) != 0);
            if none { other } else { n }
        };
        let end = |t: u32| along(f, way, t, q.from);
        let hit = match kind {
            4 => into_box(f, ls, part, [q.from, q.to], best).map(|(t, n)| {
                let z = ls.q(part + 0x30).0;
                let xy = along(f, ends[1], n[1], f.fm4(ends[0], [n[0]; 4]));
                (t, along(f, z, n[2], xy))
            }),
            5 => sphere(f, path, ends[0], f.fm(radius, radius), best)
                .map(|t| (t, or(f.fs4(end(t), ends[0]), default))),
            6 => capsule(f, path, ends, radius, best)
                .map(|(t, c)| (t, or(f.fs4(end(t), c), across(f, f.fs4(ends[1], ends[0]))))),
            8 => cylinder(f, path, ends, radius, best)
                .map(|(t, n)| (t, or(n, across(f, f.fs4(ends[1], ends[0]))))),
            _ => None,
        };
        let Some((t, normal)) = hit else { continue };
        best = t;
        let start = ls.q(q.result).0;
        keep(ls, q, point, [i, group], [start, end(t), normal]);
        ls.set_w(q.result + 0x54, t);
    }
}
