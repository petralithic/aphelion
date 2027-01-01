//! The way through a route's edges: the shortest that keeps the walker's radius from their ends
//! (0x7F28).

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::mesh::{EDGE, Mesh, NUMBER, along, spread};
use super::{Room, no_w, walker};
use crate::jobs::effects::ops::{ABOVE_ONE, NO_W, dot, fms, gt, length, over, root};
use crate::jobs::fields::{self, LockMfc, byte, from_uint, half, set_byte, to_uint};
use crate::jobs::lanes::{HALF, Lanes, ONE, SIGN, run};
use crate::jobs::particles::parent::{cross, sin_cos, words};
use crate::jobs::physics::load::get;
use crate::jobs::spu_ops::W;

/// A step of a route: which kind of edge it goes over, how far along it (of 255), the cluster and
/// the triangle beyond, and the edge's number.
pub mod step {
    pub const SIZE: u32 = 8;
    pub const KIND: u32 = 0;
    pub const ALONG: u32 = 1;
    pub const PLACE: u32 = 2;
    pub const EDGE: u32 = 6;
    pub const SHARED: u32 = 1;
    pub const OWN: u32 = 2;
}

/// A route has no more steps than this.
pub const MOST_STEPS: usize = 64;

/// Of the walker's flags: that it doesn't mind small turns, and that it doesn't mind turns at all.
const NOT_SMALL: u32 = 1;
const NOT_SHARP: u32 = 2;

const LEVEL: u32 = 0x3727_C5AC;
const FEW: u32 = 0x437F_0000;
const QUARTER: u32 = 0x3E80_0000;
const MORE: u32 = 0x3FA0_0000;
const MINUS_ONE: u32 = ONE | SIGN;
const HALF_TURN: u32 = 0x4049_0FDA;
const QUARTER_TURN: u32 = 0x3FC9_0FDA;

/// The angle whose sine is `x`.
#[inline(always)]
fn arc_sine<L: Lanes>(o: &mut L, x: L::V) -> L::V {
    let size = L::and(x, L::dup(!SIGN));
    let big = gt::<L>(size, L::dup(HALF));
    let (z, w) = if big {
        let z = o.fma(size, L::dup(HALF | SIGN), L::dup(HALF));
        let w = root(o, z);
        (z, o.fm(w, L::dup(0xC000_0000)))
    } else {
        (o.fm(size, size), size)
    };
    let below = o.fa(z, L::dup(0xC0B1_8D0B));
    let below = o.fma(below, z, L::dup(0x40B3_50B7));
    let above = o.fma(z, L::dup(0xBF01_2065), L::dup(0x3F6F_163F));
    let part = o.fm(w, z);
    let part = o.fm(part, above);
    let guess = L::recip(below);
    let part = o.fm(part, guess);
    let left = o.fnms(below, guess, L::dup(ABOVE_ONE));
    let part = o.fma(left, part, part);
    let angle = o.fa(w, part);
    let angle = if big {
        o.fa(angle, L::dup(QUARTER_TURN))
    } else {
        angle
    };
    if gt::<L>(x, L::dup(0)) {
        angle
    } else {
        L::xor(angle, L::dup(SIGN))
    }
}

/// The angle whose cosine is `x`.
#[inline(always)]
fn arc_cosine<L: Lanes>(o: &mut L, x: L::V) -> L::V {
    let size = L::and(x, L::dup(!SIGN));
    let a = o.fma(size, L::dup(0xBAA5_7A2C), L::dup(0x3BDA_90C5));
    let b = o.fma(size, L::dup(0xBD4D_8392), L::dup(0x3DB6_3A9E));
    let square = o.fm(size, size);
    let a = o.fma(a, size, L::dup(0xBC8B_FC66));
    let b = o.fma(b, size, L::dup(0xBE5B_BFCA));
    let a = o.fma(a, size, L::dup(0x3CFD_10F8));
    let b = o.fma(b, size, L::dup(QUARTER_TURN));
    let fourth = o.fm(square, square);
    let sum = o.fma(a, fourth, b);
    let rest = o.fs(L::dup(ONE), size);
    let root = root(o, rest);
    if L::w(x)[0] >> 31 == 0 {
        o.fm(root, sum)
    } else {
        o.fnms(root, sum, L::dup(HALF_TURN))
    }
}

/// How far along an edge the walker can go over it from `here`, from and to: as near to its ends as
/// its radius lets it, or farther where the way along the edge would come too near (0x7578).
#[inline(always)]
fn room_on<L: Lanes>(o: &mut L, here: W, [start, dir]: [W; 2], radius: L::V) -> [L::V; 2] {
    const LEAST: u32 = 0x3A83_126E;
    let long = L::dup(dir[3]);
    let wide = o.fm(radius, L::dup(MORE));
    let to = o.fs(L::v(here), L::v(no_w(start)));
    let on = dot(o, to, L::v(dir));
    let middle = o.fm(long, L::dup(HALF));
    // From the nearer end.
    let turned = gt::<L>(on, middle);
    let (to, on) = if turned {
        let back = o.fm(L::v(dir), L::v([MINUS_ONE, MINUS_ONE, MINUS_ONE, ONE]));
        let end = along_rounded_from(o, start, dir);
        let to = o.fs(L::v(here), L::v(no_w(end)));
        (to, dot(o, to, back))
    } else {
        (to, on)
    };
    let most = o.fs(long, wide);
    let (mut from, mut upto) = (wide, most);
    if !gt::<L>(on, wide) {
        let away = dot(o, to, to);
        let away = length(o, away);
        let away = if gt::<L>(L::dup(LEAST), away) {
            L::dup(LEAST + 1)
        } else {
            away
        };
        let one = L::dup(ONE);
        let sine = over(o, radius, away);
        let cosine = over(o, on, away);
        let sine = if gt::<L>(sine, one) { one } else { sine };
        let cosine = if gt::<L>(cosine, one) { one } else { cosine };
        let minus = L::dup(MINUS_ONE);
        let cosine = if gt::<L>(minus, cosine) {
            minus
        } else {
            cosine
        };
        if gt::<L>(radius, away) {
            from = most;
        } else {
            let aside = arc_sine(o, sine);
            let at = arc_cosine(o, cosine);
            let rest = o.fs(L::dup(HALF_TURN), at);
            let rest = o.fs(rest, aside);
            if gt::<L>(L::dup(0), rest) {
                from = most;
            } else if !gt::<L>(aside, at) && gt::<L>(rest, L::dup(0)) {
                let (sine, _) = sin_cos(o, rest);
                from = over(o, wide, sine);
                if gt::<L>(from, upto) {
                    from = upto;
                }
            }
        }
    }
    if turned {
        let (a, b) = (o.fs(long, upto), o.fs(long, from));
        (from, upto) = (a, b);
    }
    [from, upto]
}

#[inline(always)]
fn along_rounded_from<L: Lanes>(o: &mut L, start: W, dir: W) -> W {
    // The start's last word doesn't count.
    let way = o.fm(L::v(dir), spread::<L>(L::dup(dir[3])));
    words::<L>(o.fa(L::v(start), L::and(way, L::v(NO_W))))
}

/// How far along the edge the way from `here` to `next` is nearest to it, seen from above.
#[inline(always)]
fn nearest<L: Lanes>(o: &mut L, [here, next]: [W; 2], [start, dir]: [W; 2]) -> L::V {
    let flat = L::v([!0, 0, !0, !0]);
    let zero = L::dup(0);
    let base = L::v(no_w(here));
    let way = o.fs(L::v(next), base);
    let to = o.fs(L::v(start), base);
    let edge = o.fm(L::v(dir), spread::<L>(L::dup(dir[3])));
    let [way, to, edge] = [way, to, edge].map(|v| L::and(v, flat));
    let ww = dot(o, way, way);
    let ew = dot(o, edge, way);
    let ee = dot(o, edge, edge);
    let wt = dot(o, way, to);
    let et = dot(o, edge, to);
    let square = o.fm(ew, ew);
    let whole = fms(o, ee, ww, square);
    let (mut s, mut of, t, t_of);
    if gt::<L>(L::dup(LEVEL), whole) {
        (s, of, t, t_of) = (zero, L::dup(ONE), whole, whole);
    } else {
        let a = o.fm(ww, et);
        let n = fms(o, ew, wt, a);
        of = whole;
        if gt::<L>(zero, n) {
            (s, t, t_of) = (zero, wt, ww);
        } else if gt::<L>(n, whole) {
            (s, t, t_of) = (whole, o.fa(ew, wt), ww);
        } else {
            let b = o.fm(ew, et);
            (s, t, t_of) = (n, fms(o, ee, wt, b), whole);
        }
    }
    // Before the start of the way, or past its end.
    let past = if gt::<L>(zero, t) {
        Some(L::xor(et, L::dup(SIGN)))
    } else if gt::<L>(t, t_of) {
        Some(o.fs(ew, et))
    } else {
        None
    };
    if let Some(n) = past {
        if gt::<L>(zero, n) {
            return zero;
        }
        if gt::<L>(n, ee) {
            s = of;
        } else {
            (s, of) = (n, ee);
        }
    }
    let none = if gt::<L>(zero, s) {
        gt::<L>(s, L::dup(LEVEL | SIGN))
    } else {
        gt::<L>(L::dup(LEVEL), s)
    };
    if none { zero } else { over(o, s, of) }
}

/// How far along the edge to go over it on the way from `here` to `next`, and whether that's a turn
/// that counts there (0x7A68).
#[inline(always)]
fn cross_over<L: Lanes>(
    o: &mut L,
    flags: u32,
    [here, next]: [W; 2],
    [start, dir]: [W; 2],
    radius: u32,
) -> (u32, bool) {
    let long = L::dup(dir[3]);
    let radius = L::dup(radius);
    let wide = o.fm(radius, L::dup(MORE));
    let wide = o.fa(wide, wide);
    let wide = o.fa(wide, L::dup(0x3A83_126E));
    let at = if gt::<L>(wide, long) {
        o.fm(long, L::dup(HALF))
    } else {
        let [from, upto] = room_on(o, here, [start, dir], radius);
        let at = nearest(o, [here, next], [start, dir]);
        let at = o.fm(at, long);
        let at = if gt::<L>(from, at) { from } else { at };
        if gt::<L>(at, upto) { upto } else { at }
    };
    let turns = turns(o, flags, [here, next], [start, dir], at);
    (words::<L>(at)[0], turns)
}

#[inline(always)]
fn turns<L: Lanes>(
    o: &mut L,
    flags: u32,
    [here, next]: [W; 2],
    [start, dir]: [W; 2],
    at: L::V,
) -> bool {
    const NEAR: u32 = 0x33D6_BF94;
    const SMALL: u32 = 0x3BF8_055E;
    let point = along(o, start, L::v(dir), at);
    let to = o.fs(point, L::v(no_w(here)));
    let on = o.fs(L::v(next), L::and(point, L::v(NO_W)));
    let across = cross(o, to, on);
    let to = dot(o, to, to);
    let on = dot(o, on, on);
    let across = dot(o, across, across);
    let near = L::dup(NEAR);
    if gt::<L>(near, to) || gt::<L>(near, on) {
        return false;
    }
    let more = |o: &mut L, part: u32| {
        let part = o.fm(to, L::dup(part));
        let part = o.fm(on, part);
        gt::<L>(across, part)
    };
    (flags & NOT_SMALL == 0 && more(o, SMALL)) || (flags & NOT_SHARP == 0 && more(o, QUARTER))
}

/// The point that far along an edge.
#[inline(always)]
fn point<L: Lanes>(o: &mut L, [start, dir]: [W; 2], at: u32) -> W {
    words::<L>(along(o, start, L::v(dir), L::dup(at)))
}

/// How far apart two points are, squared, and not.
#[inline(always)]
fn apart<L: Lanes>(o: &mut L, a: W, b: W) -> [u32; 2] {
    let v = o.fs(L::v(a), L::v(b));
    let square = dot(o, v, v);
    let long = length(o, square);
    [square, long].map(|x| words::<L>(x)[0])
}

/// How long the way is when there's no route, on the level.
#[inline(always)]
fn straight<L: Lanes>(o: &mut L, [place, goal, up]: [W; 3]) -> u32 {
    let to = o.fs(L::v(goal), L::v(no_w(place)));
    let above = dot(o, to, L::v(up));
    let above = o.fm(L::v(up), spread::<L>(above));
    let to = o.fa(to, L::and(above, L::v(NO_W)));
    let square = dot(o, to, to);
    words::<L>(length(o, square))[0]
}

/// The edges a route goes over, from main memory (0x5D70).
fn edges(ls: &mut Ls, mfc: &mut dyn LockMfc, mesh: Mesh, path: u32, count: u32, to: u32) {
    for i in 0..count {
        let step = path + step::SIZE * i;
        let number = half(ls, step + step::EDGE) & NUMBER;
        let from = if byte(ls, step + step::KIND) == step::SHARED {
            mesh.shared_edge(ls, number)
        } else {
            mesh.own_edge(ls, number)
        };
        get(ls, mfc, to + EDGE * i, from, EDGE);
    }
    mfc.wait_all(1);
}

/// Goes over the route's edges from the walker to its goal, each as near as may be to the straight
/// way to where the last round went over the next (`aims`; the `first` round has none). Leaves the
/// next two turns and how long the way is in the walker, and returns the points where it doesn't
/// turn, up to the first turn.
#[allow(clippy::too_many_arguments)]
pub fn follow(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    mesh: Mesh,
    mut room: Room,
    first: bool,
    walker: u32,
    path: u32,
    aims: &mut [W; MOST_STEPS],
) -> Vec<W> {
    use walker::{AT, GOAL, KEPT, LAST, LONG, MISSED, NEXT, PATH, PLACE, RADIUS, STEPS, TURNS, UP};
    let [place, up, goal] = [PLACE, UP, GOAL].map(|at| ls.q(walker + at).0);
    let mut points = Vec::new();
    set_byte(ls, walker + TURNS, 0);
    ls.set_q(walker + NEXT, Q(goal));
    ls.set_q(walker + NEXT + 16, Q(goal));
    let (at, end) = (byte(ls, walker + AT), byte(ls, walker + STEPS));
    if byte(ls, walker + MISSED) != 0 || at == end {
        let long = run!(f, |o| straight(o, [place, goal, up]));
        ls.set_w(walker + LONG, long);
        return points;
    }
    let count = byte(ls, walker + PATH);
    let edges_at = room.take(EDGE * count);
    edges(ls, mfc, mesh, path, count, edges_at);
    let radius = ls.w(walker + RADIUS);
    let near = f.fm(f.fm(radius, radius), QUARTER);
    let flags = ls.w(walker + KEPT);
    let edge = |ls: &Ls, i: u32| [0, 16].map(|by| ls.q(edges_at + EDGE * i + by).0);
    let along_of = |i: u32| path + step::SIZE * i + step::ALONG;
    // Goes over an edge on the way to `next`: where, whether that turns, and whether it's far
    // enough from the last point to count.
    let go = |ls: &mut Ls, i: u32, here: W, next: W| {
        let edge = edge(ls, i);
        let (at, turns) = run!(f, |o| cross_over(o, flags, [here, next], edge, radius));
        let part = f.fma(run!(f, |o| part(o, at, edge[1][3])), FEW, HALF);
        set_byte(ls, along_of(i), to_uint(part, 0));
        let point = run!(f, |o| point(o, edge, at));
        let [square, long] = run!(f, |o| apart(o, here, point));
        (point, turns, fields::gt(square, near), long)
    };
    let mut here = place;
    let mut long = 0;
    let mut turns = 0;
    let mut aimed = at;
    for i in at..end - 1 {
        let next = if first {
            let edge = edge(ls, i + 1);
            let part_there = from_uint(byte(ls, along_of(i + 1)));
            run!(f, |o| {
                let at = part(o, part_there, FEW);
                point_at_part(o, edge, at)
            })
        } else {
            aims[i as usize]
        };
        let (point, turned, far, way) = go(ls, i, here, next);
        if !far {
            continue;
        }
        if !turned {
            if turns == 0 {
                points.push(point);
            }
            continue;
        }
        aims[aimed as usize..i as usize].fill(point);
        aimed = i;
        if turns == 0 {
            ls.set_q(walker + NEXT, Q(point));
            ls.set_q(walker + NEXT + 16, Q(point));
            turns = 1;
        } else if turns == 1 {
            ls.set_q(walker + NEXT + 16, Q(point));
            turns = 2;
        }
        long = f.fa(long, way);
        here = point;
    }
    let (point, turned, far, way) = go(ls, end - 1, here, goal);
    ls.set_q(walker + LAST, Q(point));
    if turned && far {
        if aimed < end - 1 {
            aims[aimed as usize..end as usize - 1].fill(point);
            aimed = end - 1;
        }
        for i in turns..2 {
            ls.set_q(walker + NEXT + 16 * i, Q(point));
        }
        long = f.fa(long, way);
        here = point;
    }
    if aimed < end {
        aims[aimed as usize..end as usize].fill(goal);
    }
    let [_, rest] = run!(f, |o| apart(o, goal, here));
    ls.set_w(walker + LONG, f.fa(long, rest));
    set_byte(ls, walker + TURNS, turns);
    points
}

#[inline(always)]
fn part<L: Lanes>(o: &mut L, a: u32, b: u32) -> u32 {
    words::<L>(over(o, L::dup(a), L::dup(b)))[0]
}

#[inline(always)]
fn point_at_part<L: Lanes>(o: &mut L, edge: [W; 2], part: u32) -> W {
    let at = o.fm(L::dup(part), L::dup(edge[1][3]));
    let at = words::<L>(at)[0];
    point(o, edge, at)
}
