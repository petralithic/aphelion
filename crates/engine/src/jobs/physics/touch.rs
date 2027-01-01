//! Whether two shapes touch, and where: the tests the original brings in as modules, one for each
//! pair of shapes and one for each shape and a triangle of the ground.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{Fpu, fcgt, fi, frest};
use perihelion_runtime::spu::ls::Ls;

use super::angles::{
    AXES, HALF, ONE, SIGN, W, back, cross, div, dot, over, over_root, root, scaled, sum3, through,
};

/// Closer than this, two points are the same.
const SAME: u32 = 0x3727_C5AC;
/// Shorter than this (squared), a line has no direction here.
const SHORT: u32 = 0x33D6_0000;
/// How much of the ground's list a found point takes.
const POINT: u32 = 112;

/// Whether `a` is more than `b`.
fn more(a: u32, b: u32) -> bool {
    fcgt(a, b) != 0
}

fn less(f: Fpu, a: W, b: W) -> W {
    f.fs4(a, b)
}

/// `v` made 1 long, or the first axis if it's next to nothing.
fn unit(f: Fpu, v: W) -> W {
    let long = dot(f, v, v);
    if more(long, SHORT) {
        scaled(f, v, over_root(f, long))
    } else {
        AXES[0]
    }
}

/// How big `x` is, whichever its sign.
fn size(x: u32) -> u32 {
    if more(0, x) { x ^ SIGN } else { x }
}

/// `at`, with `w` for its size.
const fn sized([x, y, z, _]: W, w: u32) -> W {
    [x, y, z, w]
}

/// Where the points found go, and how many more are wanted.
struct Found<'a, 'l> {
    ls: &'a mut Ls<'l>,
    at: u32,
    room: u32,
}

impl Found<'_, '_> {
    /// Leaves a point both shapes have, the line that parts them and how deep they are in each
    /// other along it.
    fn leave(&mut self, f: Fpu, at: W, line: W, deep: u32) {
        let to = |by: u32| self.at.wrapping_add(by);
        let [first, .., last] = self.ls.q(to(0x50)).0;
        for (by, v) in (0..).step_by(16).zip([
            at,
            at,
            back(line),
            line,
            scaled(f, line, deep),
            [first, 0, deep ^ SIGN, last],
        ]) {
            self.ls.set_q(self.at.wrapping_add(by), Q(v));
        }
    }

    /// Two balls, their sizes in their last words: whether they touch.
    fn balls(&mut self, f: Fpu, a: W, b: W) -> bool {
        if self.room == 0 {
            return false;
        }
        let (apart, reach) = (less(f, b, a), f.fa(a[3], b[3]));
        let square = dot(f, apart, apart);
        if more(square, f.fm(reach, reach)) {
            return false;
        }
        let far = root(f, square);
        if more(far, SAME) {
            let line = scaled(f, less(f, a, b), over(f, far));
            let by = f.fm(f.fs(f.fs(b[3], a[3]), far), HALF);
            self.leave(f, f.fma4(line, [by; 4], a), line, f.fs(reach, far));
        } else {
            self.leave(f, a, AXES[1], reach);
        }
        true
    }

    /// The next point goes after this one.
    fn next(&mut self) {
        self.at = self.at.wrapping_add(POINT);
        self.room = self.room.wrapping_sub(1);
    }
}

/// The nearest to `at` on the line from `p` to `q`.
fn nearest(f: Fpu, p: W, q: W, at: W) -> W {
    let line = less(f, q, p);
    let long = root(f, dot(f, line, line));
    let way = scaled(f, line, over(f, long));
    let along = dot(f, way, less(f, at, p));
    if more(0, along) {
        p
    } else if more(along, long) {
        q
    } else {
        f.fma4(way, [along; 4], p)
    }
}

/// Two balls (0x29040 of DCD180): how many points they have in common.
pub fn ball_ball(ls: &mut Ls, a: u32, b: u32, found: u32, f: Fpu) -> u32 {
    let (a, b) = (ls.q(a.wrapping_add(16)).0, ls.q(b.wrapping_add(16)).0);
    u32::from(
        Found {
            ls,
            at: found,
            room: 1,
        }
        .balls(f, a, b),
    )
}

/// A ball and a capsule (0x291D0 of DCCA00).
pub fn ball_capsule(ls: &mut Ls, a: u32, b: u32, found: u32, f: Fpu) -> u32 {
    let ball = ls.q(a.wrapping_add(16)).0;
    let [p, q] = [16, 32].map(|by| ls.q(b.wrapping_add(by)).0);
    let line = less(f, p, q);
    let near = if more(root(f, dot(f, line, line)), SAME) {
        sized(nearest(f, p, q, ball), p[3])
    } else {
        p
    };
    u32::from(
        Found {
            ls,
            at: found,
            room: 1,
        }
        .balls(f, ball, near),
    )
}

/// A box: the way of each side with half its length for its last word, and its middle.
struct Block {
    sides: [W; 3],
    half: [u32; 3],
    middle: W,
}

impl Block {
    fn read(ls: &Ls, at: u32) -> Self {
        let q = |by: u32| ls.q(at.wrapping_add(by)).0;
        let sides = [q(16), q(32), q(48)];
        Self {
            half: sides.map(|s| s[3]),
            sides: sides.map(|s| sized(s, 0)),
            middle: q(64),
        }
    }

    /// `v` along each of its sides.
    fn along(&self, f: Fpu, v: W) -> W {
        let [a, b, c] = self.sides;
        let turned = std::array::from_fn(|i| [a[i], b[i], c[i], 0]);
        through(f, turned, v)
    }
}

/// A ball and a box (0x294C0 of DCAE00).
pub fn ball_box(ls: &mut Ls, a: u32, b: u32, found: u32, f: Fpu) -> u32 {
    let ball = ls.q(a.wrapping_add(16)).0;
    let block = Block::read(ls, b);
    let away = less(f, ball, block.middle);
    let own = block.along(f, away);
    let mut held = own;
    let mut out = false;
    for (v, h) in held.iter_mut().zip(block.half) {
        if more(h ^ SIGN, *v) {
            (*v, out) = (h ^ SIGN, true);
        } else if more(*v, h) {
            (*v, out) = (h, true);
        }
    }
    let mut to = Found {
        ls,
        at: found,
        room: 1,
    };
    if out {
        let near = through(f, block.sides, held);
        let line = less(f, away, near);
        let far = root(f, dot(f, line, line));
        let deep = f.fs(ball[3], far);
        if more(0, deep) {
            return 0;
        }
        let line = scaled(f, line, over(f, far));
        to.leave(f, f.fa4(near, block.middle), line, deep);
        return 1;
    }
    // Its middle is inside: out by the nearest side.
    let [x, y, z]: [u32; 3] = std::array::from_fn(|i| f.fs(block.half[i], size(own[i])));
    let (side, least) = if more(x, y) { (1, y) } else { (0, x) };
    let (side, least) = if more(least, z) {
        (2, z)
    } else {
        (side, least)
    };
    let mut way = [0; 4];
    way[side] = if more(own[side], 0) { ONE } else { ONE | SIGN };
    let line = through(f, block.sides, way);
    to.leave(f, ball, line, f.fa(least, ball[3]));
    1
}

/// Where a line comes nearest a box, by how far along it that is, from 0 to 1. The line starts at
/// `from` and goes by `by`, in the box's own ways and all of them forward (0x2A730 of DC5700).
fn nearest_box(f: Fpu, half: [u32; 3], from: W, by: W) -> u32 {
    // Along each way, whether it's short of the box, beside it or past it, and where it next
    // crosses from one to another.
    let mut place = [0_i32; 3];
    let mut cross = [0x4000_0000; 3];
    let leaves = |i: usize| div(f, f.fs(half[i], from[i]), by[i]);
    for i in 0..3 {
        if !more(by[i], 0) {
            continue;
        }
        let start = half[i] ^ SIGN;
        if more(start, from[i]) {
            place[i] = -1;
            cross[i] = div(f, f.fs(start, from[i]), by[i]);
        } else {
            place[i] = i32::from(more(from[i], half[i]));
            cross[i] = leaves(i);
        }
    }
    // How fast the distance (squared, halved) grows.
    let square = f.fm4(by, by);
    let mut slope = (0..3)
        .filter(|&i| place[i] != 0)
        .fold(0, |sum, i| f.fnms(square[i], cross[i], sum));
    let mut at = 0;
    if !more(0, slope) {
        return at;
    }
    loop {
        let next = cross.iter().fold(ONE, |next, &x| {
            if more(x, at) && more(ONE, x) && more(next, x) {
                x
            } else {
                next
            }
        });
        let then = (0..3)
            .filter(|&i| place[i] != 0)
            .fold(0, |sum, i| f.fma(square[i], f.fs(next, cross[i]), sum));
        if !more(0, then) {
            let grows = div(f, f.fs(then, slope), f.fs(next, at));
            return f.fs(at, div(f, slope, grows));
        }
        for i in 0..3 {
            if cross[i] == next {
                cross[i] = leaves(i);
                place[i] += 1;
            }
        }
        if !more(ONE, next) {
            return ONE;
        }
        (at, slope) = (next, then);
    }
}

/// A capsule and a box (0x2A5D0 of DC5700).
pub fn capsule_box(ls: &mut Ls, a: u32, b: u32, found: u32, f: Fpu) -> u32 {
    let [p, q] = [16, 32].map(|by| ls.q(a.wrapping_add(by)).0);
    let block = Block::read(ls, b);
    let line = less(f, p, q);
    let mut by = block.along(f, line);
    let mut from = block.along(f, less(f, q, block.middle));
    let mut signs = [ONE; 3];
    for i in 0..3 {
        if more(0, by[i]) {
            by[i] ^= SIGN;
            from[i] ^= SIGN;
            signs[i] |= SIGN;
        }
    }
    let t = nearest_box(f, block.half, from, by);
    let near = f.fma4(line, [t; 4], q);
    let mut held = [0; 4];
    for i in 0..3 {
        let v = f.fm(signs[i], f.fma(t, by[i], from[i]));
        let (low, high) = (block.half[i] ^ SIGN, block.half[i]);
        held[i] = if more(low, v) {
            low
        } else if more(v, high) {
            high
        } else {
            v
        };
    }
    let on = f.fa4(through(f, block.sides, held), block.middle);
    let gap = less(f, near, on);
    let mut to = Found {
        ls,
        at: found,
        room: 1,
    };
    if more(dot(f, gap, gap), SAME) {
        return u32::from(to.balls(f, sized(near, p[3]), sized(on, 0)));
    }
    // Its line goes through the box: out by the side it's furthest along. The original compares
    // each one's size with the last one's own sign on.
    let away = less(f, near, block.middle);
    let mut most = 0;
    let mut way = [0; 4];
    for (side, half) in block.sides.into_iter().zip(block.half) {
        let v = dot(f, side, away);
        if more(size(v), most) {
            most = v;
            let side = sized(side, half);
            way = if more(v, 0) {
                side
            } else {
                scaled(f, side, ONE | SIGN)
            };
        }
    }
    to.leave(f, near, way, p[3]);
    1
}

/// The nearest points of the lines from `a0` to `a1` and from `b0` to `b1` (0x29D58 of DCB600).
fn between(f: Fpu, [a0, a1]: [W; 2], [b0, b1]: [W; 2]) -> [W; 2] {
    let (u, v) = (less(f, a1, a0), less(f, b1, b0));
    // How far the ends of each are along the other, from each of its own.
    let from = |a: W, b: W| {
        let w = less(f, b, a);
        (w, dot(f, u, w), dot(f, v, w))
    };
    let (w00, u00, v00) = from(a0, b0);
    if !more(u00, 0) && !more(0, v00) {
        return [a0, b0];
    }
    let (w01, u01, v01) = from(a0, b1);
    if !more(v01, 0) && !more(u01, 0) {
        return [a0, b1];
    }
    let (w10, u10, v10) = from(a1, b0);
    if !more(0, u10) && !more(0, v10) {
        return [a1, b0];
    }
    let (_, u11, v11) = from(a1, b1);
    if !more(0, u11) && !more(v11, 0) {
        return [a1, b1];
    }
    // An end of one and a point along the other.
    let (uu, vv) = (dot(f, u, u), dot(f, v, v));
    if !more(0, u00) && !more(u10, 0) {
        let by = scaled(f, u, div(f, u00, uu));
        if !more(0, dot(f, v, less(f, w00, by))) {
            return [f.fa4(a0, by), b0];
        }
    }
    if !more(0, u01) && !more(u11, 0) {
        let by = scaled(f, u, div(f, u01, uu));
        if !more(dot(f, v, less(f, w01, by)), 0) {
            return [f.fa4(a0, by), b1];
        }
    }
    if !more(v00, 0) && !more(0, v01) {
        let by = scaled(f, v, div(f, v00 ^ SIGN, vv));
        if !more(0, dot(f, u, less(f, back(w00), by))) {
            return [a0, f.fa4(b0, by)];
        }
    }
    if !more(v10, 0) && !more(0, v11) {
        let by = scaled(f, v, div(f, v10 ^ SIGN, vv));
        if !more(dot(f, u, less(f, back(w10), by)), 0) {
            return [a1, f.fa4(b0, by)];
        }
    }
    // A point along each.
    let uv = dot(f, u, v);
    let all = f.fms(uu, vv, f.fm(uv, uv));
    if !more(all, 0) {
        return [a0, b0];
    }
    let share = over(f, all);
    let s = f.fm(share, f.fms(u00, vv, f.fm(v00, uv)));
    let t = f.fm(share, f.fms(u00, uv, f.fm(v00, uu)));
    [f.fma4(u, [s; 4], a0), f.fma4(v, [t; 4], b0)]
}

/// Two capsules (0x29B60 of DCB600): side by side they have two points or three, and else the
/// one where they are nearest.
pub fn capsule_capsule(ls: &mut Ls, a: u32, b: u32, found: u32, most: u32, f: Fpu) -> u32 {
    let [a, b] = [a, b].map(|at| [16, 32].map(|by| ls.q(at.wrapping_add(by)).0));
    let mut to = Found {
        ls,
        at: found,
        room: most,
    };
    let mut n = 0;
    // Each one's middle, its way and half its length.
    let [(ma, da, la), (mb, db, lb)] = [a, b].map(|[p, q]| {
        let middle = scaled(f, f.fa4(p, q), HALF);
        let half = less(f, q, middle);
        let long = root(f, dot(f, half, half));
        (middle, scaled(f, half, over(f, long)), long)
    });
    let same = dot(f, da, db);
    if more(SAME, f.fnms(same, same, ONE)) {
        let db = if more(0, same) { back(db) } else { db };
        let on = dot(f, da, less(f, ma, mb));
        let (start, end) = (f.fs(lb ^ SIGN, on), f.fs(lb, on));
        let low = if more(start, la ^ SIGN) {
            start
        } else {
            la ^ SIGN
        };
        let high = if more(la, end) { end } else { la };
        if !more(low, high) {
            let pair = |of_a: u32, of_b: u32| {
                [
                    sized(f.fma4(da, [of_a; 4], ma), a[0][3]),
                    sized(f.fma4(db, [of_b; 4], mb), b[0][3]),
                ]
            };
            let mut both = true;
            for by in [low, high] {
                let [p, q] = pair(by, f.fa(by, on));
                both = to.balls(f, p, q);
                if !both {
                    break;
                }
                to.next();
                n += 1;
            }
            if both {
                return n;
            }
            let by = f.fm(f.fa(high, low), HALF);
            let [p, q] = pair(by, f.fa(on, by));
            if to.balls(f, p, q) {
                return n + 1;
            }
        }
    }
    let [p, q] = between(f, a, b);
    n + u32::from(to.balls(f, sized(p, a[0][3]), sized(q, b[0][3])))
}

/// A triangle of the ground, and the plane it's in.
struct Triangle {
    corners: [W; 3],
    /// The way it faces, and how far it is from the middle of everything.
    plane: W,
}

impl Triangle {
    fn read(ls: &Ls, at: u32, f: Fpu) -> Self {
        let corners @ [a, b, c] = [16, 32, 48].map(|by| ls.q(at.wrapping_add(by)).0);
        let line = cross(f, less(f, c, a), less(f, b, a));
        let faces = unit(f, line);
        Self {
            corners,
            plane: sized(faces, dot(f, faces, a)),
        }
    }

    /// Whether `at`, a point of its plane, is inside it (0x2A770 of DCD580).
    fn holds(&self, f: Fpu, at: W) -> bool {
        let [a, b, c] = self.corners;
        let (u, v, w) = (less(f, b, a), less(f, c, a), less(f, at, a));
        let (uu, uv, vv) = (dot(f, u, u), dot(f, u, v), dot(f, v, v));
        let (wu, wv) = (dot(f, w, u), dot(f, w, v));
        let s = f.fms(uu, wv, f.fm(uv, wu));
        let t = f.fms(vv, wu, f.fm(uv, wv));
        let over = f.fs(f.fa(t, s), f.fms(uu, vv, f.fm(uv, uv)));
        (!(s | t) & over) >> 31 != 0
    }
}

/// A ball and a triangle (0x2A828 of DCD580).
pub fn ball_triangle(ls: &mut Ls, ball: u32, triangle: u32, found: u32, f: Fpu) -> u32 {
    let ball = ls.q(ball.wrapping_add(16)).0;
    let triangle = Triangle::read(ls, triangle, f);
    let plane = triangle.plane;
    let above = f.fs(sum3(f, f.fm4(plane, ball)), plane[3]);
    if more(0, above) {
        return 0;
    }
    let deep = f.fs(ball[3], above);
    let under = f.fnms4(plane, [above; 4], ball);
    let mut to = Found {
        ls,
        at: found,
        room: 1,
    };
    if triangle.holds(f, under) {
        if more(0, deep) {
            return 0;
        }
        to.leave(f, under, plane, deep);
        return 1;
    }
    // The edge it's deepest in.
    let [a, b, c] = triangle.corners;
    let mut best = None;
    let mut most = 0xC61C_3C00;
    for (p, q) in [(a, b), (b, c), (c, a)] {
        let near = nearest(f, p, q, ball);
        let line = less(f, ball, near);
        let far = dot(f, line, line);
        let own = f.fs(ball[3], root(f, far));
        if more(own, most) {
            most = own;
            best = Some((near, unit(f, line)));
        }
    }
    let Some((near, way)) = best.filter(|_| !more(0, most)) else {
        return 0;
    };
    // How deep it is under the plane, not in the edge.
    to.leave(f, near, plane, f.fm(deep, dot(f, plane, way)));
    1
}

/// The way two shapes are least deep in each other, of those tried: from the first to the
/// triangle, unless it's the way the triangle faces.
struct Least {
    way: W,
    /// How far apart they are that way, which is less than nothing.
    apart: u32,
    /// The middle of the triangle from the first shape's, and half its length.
    middle: u32,
    half: u32,
}

impl Least {
    /// Before any is tried: `way` stays if all are deeper than a level is wide.
    const fn new(way: W) -> Self {
        Self {
            way,
            apart: 0xC974_23F0,
            middle: 0,
            half: 0,
        }
    }

    /// Tries `way`, along which the first shape reaches `reach`: whether they are in each other.
    /// `corners` are the triangle's from the first shape's middle.
    fn tried(&mut self, f: Fpu, corners: &[W; 3], way: W, faces: bool, reach: u32) -> bool {
        let (mut low, mut high) = (0x4974_23F0, 0xC974_23F0);
        for c in corners {
            let v = dot(f, *c, way);
            low = if more(low, v) { v } else { low };
            high = if more(v, high) { v } else { high };
        }
        let half = f.fm(f.fs(high, low), HALF);
        let middle = f.fm(f.fa(high, low), HALF);
        let reach = f.fa(reach, half);
        if more(size(middle), reach) {
            return false;
        }
        let apart = f.fs(size(middle), reach);
        if more(apart, self.apart) {
            let turn = !faces && more(0, middle);
            *self = Self {
                way: if turn { back(way) } else { way },
                apart,
                middle: if turn { middle ^ SIGN } else { middle },
                half,
            };
        }
        true
    }
}

/// Cuts the line from `a` to `b` where it goes behind `plane`: whether any is left (0x2B070 of
/// DCE580).
fn cut(f: Fpu, a: &mut W, b: &mut W, plane: W) -> bool {
    let [da, db] = [*a, *b].map(|v| f.fa(dot(f, plane, v), plane[3]));
    if more(0, da) && more(0, db) {
        return false;
    }
    let (out, back) = (more(da, 0) && more(0, db), more(0, da) && more(db, 0));
    if out || back {
        let whole = f.fs(da, db);
        let e = fi(whole, frest(whole));
        let share = f.fma(f.fnms(e, whole, ONE), e, e);
        let by = scaled(f, less(f, *a, *b), da);
        let at = f.fnms4(by, [share; 4], *a);
        *(if back { a } else { b }) = at;
    }
    true
}

/// A capsule and a triangle (0x2B3E8 of DCE580).
pub fn capsule_triangle(ls: &mut Ls, a: u32, triangle: u32, found: u32, f: Fpu) -> u32 {
    let ends @ [p, q] = [16, 32].map(|by| ls.q(a.wrapping_add(by)).0);
    let corners @ [a, b, c] = [16, 32, 48].map(|by| ls.q(triangle.wrapping_add(by)).0);
    let edges = [less(f, b, a), less(f, c, b), less(f, a, c)];
    let middle = scaled(f, f.fa4(p, q), HALF);
    let faces = unit(f, cross(f, edges[1], edges[0]));
    if more(0, f.fa(dot(f, middle, faces), dot(f, a, faces) ^ SIGN)) {
        return 0;
    }
    let round = p[3];
    let line = sized(less(f, p, q), 0);
    let long = f.fa(root(f, dot(f, line, line)), f.fa(round, round));
    let along = unit(f, line);
    let from = corners.map(|c| less(f, c, middle));
    let straight = f.fms(long, HALF, round);

    let mut least = Least::new(faces);
    let mut tried = |way: W, faces: bool| {
        let way = unit(f, way);
        let reach = f.fma(size(dot(f, along, way)), straight, round);
        least.tried(f, &from, way, faces, reach)
    };
    // The way the triangle faces is first.
    if !tried(back(faces), true) {
        return 0;
    }
    let mut parted = |way: W| more(dot(f, way, way), SAME) && !tried(way, false);
    let square = |v: W, to: W| cross(f, cross(f, v, to), to);
    if edges.iter().any(|&e| parted(cross(f, along, e)))
        || ends.iter().any(|&end| {
            corners
                .iter()
                .zip(edges)
                .any(|(&c, e)| parted(square(less(f, end, c), e)))
        })
        || corners
            .iter()
            .any(|&c| parted(square(less(f, c, p), along)))
        || ends
            .iter()
            .any(|&end| corners.iter().any(|&c| parted(less(f, c, end))))
    {
        return 0;
    }
    // The side of the capsule nearest the triangle, cut to what is over it.
    let out = scaled(f, least.way, round);
    let [mut p, mut q] = ends.map(|end| less(f, f.fa4(end, out), a));
    let sides = edges.map(|e| cross(f, e, faces));
    let far = f.fs(dot(f, edges[0], sides[1]), SAME) ^ SIGN;
    for plane in [
        sized(back(faces), 0),
        sized(sides[0], SAME),
        sized(sides[1], far),
        sized(sides[2], SAME),
    ] {
        if !cut(f, &mut p, &mut q, plane) {
            return 0;
        }
    }
    // The deeper end of it.
    let start = f.fs(least.middle, least.half);
    let [(p, by_p), (q, by_q)] = [p, q].map(|v| {
        let v = f.fa4(v, a);
        let deep = f.fs(dot(f, less(f, v, middle), least.way), start);
        (v, if more(0, deep) { 0 } else { deep })
    });
    let (at, deep) = if more(by_p, by_q) {
        (p, by_p)
    } else {
        (q, by_q)
    };
    Found {
        ls,
        at: found,
        room: 1,
    }
    .leave(f, at, back(least.way), deep);
    1
}

/// The corners of a flat shape.
struct Outline {
    corners: [W; 16],
    many: usize,
}

impl Outline {
    fn new(from: &[W]) -> Self {
        let mut corners = [[0; 4]; 16];
        corners[..from.len()].copy_from_slice(from);
        Self {
            corners,
            many: from.len(),
        }
    }

    fn corners(&self) -> &[W] {
        &self.corners[..self.many]
    }

    fn push(&mut self, corner: W) {
        if let Some(to) = self.corners.get_mut(self.many) {
            *to = corner;
            self.many += 1;
        }
    }

    /// What of it is in front of `plane` (0x2BE70 of DCFF80).
    fn cut(&self, f: Fpu, plane: W) -> Self {
        let mut left = Self::new(&[]);
        let height = |v: W| f.fa(dot(f, plane, v), plane[3]);
        let Some(&(mut last)) = self.corners().last() else {
            return left;
        };
        let mut from = height(last);
        for &corner in self.corners() {
            let to = height(corner);
            if !more(0, from) {
                left.push(last);
            }
            if more(0, to) && more(from, 0) || more(0, from) && more(to, 0) {
                let share = div(f, from, f.fs(from, to));
                left.push(f.fnms4(less(f, last, corner), [share; 4], last));
            }
            (last, from) = (corner, to);
        }
        left
    }
}

/// The box's two ways other than `k`.
const fn others(k: usize) -> [usize; 2] {
    [[1, 2], [0, 2], [0, 1]][k]
}

impl Block {
    /// The least and the most of it along `way` (0x2C030 of DCFF80).
    fn along_way(&self, f: Fpu, way: W) -> [u32; 2] {
        let [a, b, c] = self.sides.map(|s| size(dot(f, s, way)));
        let [ha, hb, hc] = self.half;
        let reach = f.fma(c, hc, f.fma(a, ha, f.fm(b, hb)));
        let middle = dot(f, self.middle, way);
        [f.fs(middle, reach), f.fa(middle, reach)]
    }
}

impl Triangle {
    fn along_way(&self, f: Fpu, way: W) -> [u32; 2] {
        let [a, b, c] = self.corners.map(|v| dot(f, v, way));
        let low = if more(a, b) { b } else { a };
        let high = if more(b, a) { b } else { a };
        [
            if more(c, low) { low } else { c },
            if more(c, high) { c } else { high },
        ]
    }
}

/// Which of `ways` the two are least deep in each other along, and how deep, or nothing if one
/// parts them. A way is turned if it's less deep from the other end (0x2C120 of DCFF80).
fn least(
    f: Fpu,
    ways: &mut [W],
    first: impl Fn(W) -> [u32; 2],
    second: impl Fn(W) -> [u32; 2],
) -> Option<(usize, u32)> {
    let mut best = None;
    let mut deep = 0x7149_F2C9;
    for (i, way) in ways.iter_mut().enumerate() {
        let along = unit(f, *way);
        let ([low, high], [start, end]) = (first(along), second(along));
        if more(start, high) || more(low, end) {
            return None;
        }
        if more(SAME, dot(f, *way, *way)) {
            continue;
        }
        let depth = |a: u32, b: u32| {
            let d = f.fs(a, b);
            if more(0, d) { f.fs(a ^ SIGN, b) } else { d }
        };
        let (one, other) = (depth(high, start), depth(end, low));
        let own = if more(other, one) {
            one
        } else {
            *way = back(*way);
            other
        };
        // An edge's way that's the best so far is easier to beat.
        let worth = if best > Some(3) { 0x3FC0_0000 } else { ONE };
        if more(deep, f.fm(own, worth)) {
            deep = own;
            best = Some(i);
        }
    }
    best.map(|i| (i, deep))
}

impl Found<'_, '_> {
    /// [`Self::leave`], with which way it was found by.
    fn leave_by(&mut self, f: Fpu, at: W, line: W, deep: u32, way: usize) {
        self.leave(f, at, line, deep);
        self.ls.set_w(self.at.wrapping_add(0x64), way as u32);
    }
}

/// A box and a triangle (0x2C400 of DCFF80).
pub fn box_triangle(ls: &mut Ls, a: u32, triangle: u32, found: u32, most: u32, f: Fpu) -> u32 {
    let block = Block::read(ls, a);
    // The sides as they are, with their halves on.
    let whole: [W; 3] = std::array::from_fn(|i| sized(block.sides[i], block.half[i]));
    let triangle = Triangle::read(ls, triangle, f);
    let [a, b, c] = triangle.corners;
    let edges = [less(f, b, a), less(f, c, b), less(f, a, c)];
    let faces = cross(f, edges[0], edges[1]);
    let mut ways = [[0; 4]; 13];
    ways[0] = faces;
    ways[1..4].copy_from_slice(&whole);
    for (i, side) in whole.into_iter().enumerate() {
        for (j, edge) in edges.into_iter().enumerate() {
            ways[4 + 3 * i + j] = cross(f, side, edge);
        }
    }
    let Some((by, deep)) = least(
        f,
        &mut ways,
        |way| triangle.along_way(f, way),
        |way| block.along_way(f, way),
    ) else {
        return 0;
    };
    let way = unit(f, ways[by]);
    // Away from the triangle's front.
    let turned = || {
        if more(dot(f, unit(f, faces), way), 0x3F73_3333) {
            back(way)
        } else {
            way
        }
    };
    let mut to = Found {
        ls,
        at: found,
        room: most,
    };
    let mut n = 0;
    match by {
        0 => {
            let line = sized(turned(), ONE);
            // The box's side that faces the triangle, cut to it.
            let own = block.along(f, line);
            let k = longest(own);
            let [u, v] = others(k);
            let out = [block.half[k]; 4];
            let near = if more(0, own[k]) {
                f.fnms4(whole[k], out, a)
            } else {
                f.fma4(whole[k], out, a)
            };
            let c0 = less(f, block.middle, near);
            let (hu, hv) = ([block.half[u]; 4], [block.half[v]; 4]);
            let (su, sv) = (whole[u], whole[v]);
            let (more_u, less_u) = (f.fma4(su, hu, c0), f.fnms4(su, hu, c0));
            let side = [
                f.fnms4(sv, hv, more_u),
                f.fnms4(sv, hv, less_u),
                f.fma4(sv, hv, less_u),
                f.fma4(sv, hv, more_u),
            ]
            .map(|v| sized(v, 0));
            let up = cross(f, edges[0], less(f, c, a));
            let [e0, e1, e2] = edges.map(|e| unit(f, cross(f, up, e)));
            let outline = Outline::new(&side)
                .cut(f, sized(unit(f, up), 0))
                .cut(f, sized(e0, 0))
                .cut(f, sized(e1, dot(f, e1, edges[2])))
                .cut(f, sized(e2, 0));
            for &v in outline.corners() {
                let d = dot(f, line, v);
                let deep = if more(d, 0) { 0 } else { d } ^ SIGN;
                if to.room != 0 {
                    let at = f.fma4(line, [deep; 4], f.fa4(a, v));
                    to.leave_by(f, at, line, deep, by);
                    to.next();
                    n += 1;
                }
            }
        }
        1..=3 => {
            // The triangle, cut to the box.
            let [u, v] = others(by - 1);
            let mut outline = Outline::new(&triangle.corners.map(|c| less(f, c, block.middle)))
                .cut(f, sized(way, block.half[by - 1]));
            for side in [whole[u], whole[v]] {
                outline = outline.cut(f, side).cut(f, sized(back(side), side[3]));
            }
            for &v in outline.corners() {
                let d = f.fs(dot(f, back(way), v), block.half[by - 1]);
                let deep = if more(d, 0) { 0 } else { d ^ SIGN };
                if to.room != 0 {
                    to.leave_by(f, f.fa4(block.middle, v), way, deep, by);
                    to.next();
                    n += 1;
                }
            }
        }
        _ => {
            // An edge of each: where the triangle's comes nearest the box's.
            let (i, j) = ((by - 4) / 3, (by - 4) % 3);
            let corner = |k: usize| {
                let sign = if more(dot(f, way, whole[k]), 0) {
                    SIGN
                } else {
                    0
                };
                [f.fm(ONE | sign, block.half[k]); 4]
            };
            let on = (0..3).fold(block.middle, |at, k| f.fma4(whole[k], corner(k), at));
            let start = triangle.corners[j];
            let edge = unit(f, edges[j]);
            let apart = less(f, start, on);
            let same = dot(f, whole[i], edge);
            let rest = f.fnms(same, same, ONE);
            let t = if more(rest, 0) {
                let along = f.fms(same, dot(f, whole[i], apart), dot(f, edge, apart));
                f.fm(over(f, rest), along)
            } else {
                0
            };
            to.leave_by(f, f.fma4(edge, [t; 4], start), turned(), deep, by);
            n = 1;
        }
    }
    n
}

/// Which of its three ways is the longest.
fn longest([x, y, z, _]: W) -> usize {
    let [x, y, z] = [x, y, z].map(|x| x & !SIGN);
    match more(y, x) {
        true if more(y, z) => 1,
        false if more(x, z) => 0,
        _ => 2,
    }
}

/// [`dot`], with the original's other order of adding.
fn along(f: Fpu, a: W, b: W) -> u32 {
    f.fma(a[2], b[2], f.fma(a[0], b[0], f.fm(a[1], b[1])))
}

/// The way two boxes are least deep in each other.
struct Parting {
    /// The first's sides, the second's, then each of the first's by each of the second's.
    code: usize,
    /// From the first box to the second.
    way: W,
    deep: u32,
}

/// The boxes `a` and `b`, `apart` from middle to middle, if nothing parts them (0x2C3C0 of
/// DC6A00).
fn parting(f: Fpu, a: &Block, b: &Block, apart: W) -> Option<Parting> {
    // Each side of the first along each of the second.
    let by: [W; 3] = std::array::from_fn(|i| b.along(f, a.sides[i]));
    let sizes = by.map(|r| r.map(|x| x & !SIGN));
    let own = a.along(f, apart);
    let (ha, hb) = (a.half, b.half);
    let mut best = 0xF149_F2C9;
    let mut found = None;
    let mut long = ONE;
    for i in 0..3 {
        let reach = (0..3).fold(ha[i], |sum, j| f.fma(hb[j], sizes[i][j], sum));
        let gap = f.fs(size(own[i]), reach);
        if more(gap, 0) {
            return None;
        }
        if more(gap, best) {
            best = gap;
            found = Some((i, more(0, own[i])));
        }
    }
    for j in 0..3 {
        let reach = f.fma(ha[0], sizes[0][j], f.fm(ha[1], sizes[1][j]));
        let reach = f.fa(f.fma(ha[2], sizes[2][j], reach), hb[j]);
        let on = along(f, b.sides[j], apart);
        let gap = f.fs(size(on), reach);
        if more(gap, 0) {
            return None;
        }
        if more(gap, best) {
            best = gap;
            found = Some((3 + j, more(0, on)));
        }
    }
    for i in 0..3 {
        let [m, n] = others(i);
        let (p, q) = ((i + 1) % 3, (i + 2) % 3);
        for j in 0..3 {
            let [u, v] = others(j);
            let on = f.fms(own[q], by[p][j], f.fm(own[p], by[q][j]));
            let reach = f.fma(ha[m], sizes[n][j], f.fm(ha[n], sizes[m][j]));
            let reach = f.fma(hb[u], sizes[i][v], reach);
            let reach = f.fma(hb[v], sizes[i][u], reach);
            let gap = f.fs(size(on), reach);
            if more(gap, 0) {
                return None;
            }
            let (x, y) = (by[n][j], by[m][j]);
            let line = root(f, f.fa(f.fm(x, x), f.fm(y, y)));
            if !more(line, 0) {
                continue;
            }
            // A side is better than an edge that's only a little better.
            let gap = div(f, gap, line);
            if more(f.fm(gap, 0x3F86_6666), best) {
                (best, long) = (gap, line);
                found = Some((6 + 3 * i + j, more(0, on)));
            }
        }
    }
    let (code, turned) = found?;
    let way = match code {
        0..=2 => a.sides[code],
        3..=5 => b.sides[code - 3],
        _ => {
            let (i, j) = ((code - 6) / 3, (code - 6) % 3);
            let (p, q) = ((i + 1) % 3, (i + 2) % 3);
            let mut way = [0; 4];
            way[p] = div(f, by[q][j] ^ SIGN, long);
            way[q] = div(f, by[p][j], long);
            through(f, a.sides, way)
        }
    };
    Some(Parting {
        code,
        way: if turned { back(way) } else { way },
        deep: best ^ SIGN,
    })
}

type Flat = [u32; 2];

/// The corners of a four-sided shape cut to the rectangle that reaches `half` from the middle: at
/// most 8 (0x2AEC0 of DC6A00).
fn cut_to(f: Fpu, half: Flat, shape: [Flat; 4]) -> ([Flat; 8], usize) {
    let mut from = [[0; 2]; 8];
    from[..4].copy_from_slice(&shape);
    let mut many = 4;
    for dir in 0..2 {
        for sign in [ONE | SIGN, ONE] {
            let (mut to, mut n) = ([[0; 2]; 8], 0);
            let inside = |p: Flat| more(half[dir], f.fm(sign, p[dir]));
            for i in 0..many {
                let (p, next) = (from[i], from[if i + 1 < many { i + 1 } else { 0 }]);
                if inside(p) {
                    to[n] = p;
                    n += 1;
                    if n == 8 {
                        return (to, n);
                    }
                }
                if inside(p) != inside(next) {
                    let slope = div(f, f.fs(next[1 - dir], p[1 - dir]), f.fs(next[dir], p[dir]));
                    to[n][1 - dir] = f.fma(slope, f.fms(sign, half[dir], p[dir]), p[1 - dir]);
                    to[n][dir] = f.fm(sign, half[dir]);
                    n += 1;
                    if n == 8 {
                        return (to, n);
                    }
                }
            }
            (from, many) = (to, n);
        }
    }
    (from, many)
}

/// The angle of `x`, `y`, quickly.
fn angle(f: Fpu, [x, y]: Flat) -> u32 {
    const PI: u32 = 0x4049_0FDA;
    const TERMS: [u32; 8] = [
        0x3F7F_FFF4,
        0xBEAA_A61B,
        0x3E4C_40A5,
        0xBE0E_6C62,
        0x3DC5_77DF,
        0xBD65_01C3,
        0x3CB3_1651,
        0xBB84_D7E7,
    ];
    let half = if more(0, y) { PI | SIGN } else { PI };
    let x_or_one = if more(0, y | SIGN) { x } else { ONE };
    let steep = more(0, f.fs(y | SIGN, x | SIGN));
    let (over, under, sign, start) = if steep {
        (x_or_one, y, ONE | SIGN, f.fm(half, HALF))
    } else {
        (y, x_or_one, ONE, if more(0, x) { half } else { 0 })
    };
    let t = f.fm(fi(under, frest(under)), over);
    let t2 = f.fm(t, t);
    let t4 = f.fm(t2, t2);
    let terms = TERMS.map(|c| f.fm(t, c));
    let pair = |i: usize| f.fma(terms[i + 1], t2, terms[i]);
    let low = f.fma(pair(2), t4, pair(0));
    let high = f.fma(pair(6), t4, pair(4));
    f.fma(f.fma(f.fm(t4, t4), high, low), sign, start)
}

/// `most` of the points, spread round their middle from the one numbered `first`: their numbers
/// (0x2B1D8 of DC6A00).
fn spread(f: Fpu, points: &[Flat], most: usize, first: usize) -> [usize; 8] {
    const PI: u32 = 0x4049_0FDA;
    const TURN: u32 = 0x40C9_0FDA;
    let count = |n: usize| (n as f32).to_bits();
    let middle = match *points {
        [p] => p,
        [p, q] => [0, 1].map(|i| f.fm(f.fa(p[i], q[i]), HALF)),
        _ => {
            let (mut area, mut sum) = (0, [0; 2]);
            for i in 0..points.len() {
                let (p, q) = (points[i], points[(i + 1) % points.len()]);
                let part = f.fms(p[0], q[1], f.fm(q[0], p[1]));
                area = f.fa(area, part);
                sum = [0, 1].map(|i| f.fma(part, f.fa(p[i], q[i]), sum[i]));
            }
            let share = over(f, f.fm(area, 0x4040_0000));
            sum.map(|x| f.fm(share, x))
        }
    };
    let mut angles = [0; 8];
    for (to, p) in angles.iter_mut().zip(points) {
        *to = angle(f, [0, 1].map(|i| f.fs(p[i], middle[i])));
    }
    let mut left = [true; 8];
    let mut picked = [first; 8];
    left[first] = false;
    let step = div(f, TURN, count(most));
    for j in 1..most {
        let mut want = f.fma(count(j), step, angles[first]);
        if more(want, PI) {
            want = f.fs(want, TURN);
        }
        let mut best = 0x4E6E_6B28;
        for i in 0..points.len() {
            if !left[i] {
                continue;
            }
            // The original's size of a difference is a macro that turns only its first part.
            let mut off = f.fs(angles[i], want);
            if more(0, off) {
                off = f.fs(angles[i] ^ SIGN, want);
            }
            if more(off, PI) {
                off = f.fs(TURN, off);
            }
            if more(best, off) {
                (best, picked[j]) = (off, i);
            }
        }
        left[picked[j]] = false;
    }
    picked
}

/// Where an edge of each box comes nearest the other (0x2BD20 of DC6A00).
fn edges_meet(f: Fpu, a: &Block, b: &Block, way: W, code: usize) -> W {
    let corner = |of: &Block, out: u32| {
        (0..3).fold(of.middle, |at, k| {
            let side = of.sides[k];
            let sign = if more(along(f, way, side), 0) {
                out
            } else {
                out ^ SIGN
            };
            f.fa4(at, scaled(f, scaled(f, side, sign), of.half[k]))
        })
    };
    let (pa, pb) = (corner(a, ONE), corner(b, ONE | SIGN));
    // The original takes these across the sides, not along them.
    let across = |of: &Block, i: usize| {
        let [x, y, z] = of.sides.map(|s| s[i]);
        [x, y, z, 0]
    };
    let (ua, ub) = (across(a, code / 3), across(b, code % 3));
    let (same, gap) = (dot(f, ua, ub), less(f, pb, pa));
    let (on_a, on_b) = (dot(f, ua, gap), dot(f, ub, gap) ^ SIGN);
    let rest = f.fnms(same, same, ONE);
    let (s, t) = if more(rest, 0) {
        let share = over(f, rest);
        (
            f.fm(share, f.fma(same, on_b, on_a)),
            f.fm(share, f.fma(same, on_a, on_b)),
        )
    } else {
        (0, 0)
    };
    let (p, q) = (f.fma4(ua, [s; 4], pa), f.fma4(ub, [t; 4], pb));
    scaled(f, f.fa4(p, q), HALF)
}

/// The points of the second box in side `k` of the first, whose way is `out`: from the first's
/// middle, and how deep (0x2B848 of DC6A00).
struct Side {
    points: [(W, u32); 8],
    flat: [Flat; 8],
    many: usize,
}

impl Side {
    fn new(f: Fpu, a: &Block, b: &Block, k: usize, out: W) -> Self {
        let mut found = Self {
            points: [([0; 4], 0); 8],
            flat: [[0; 2]; 8],
            many: 0,
        };
        // The second's side that faces it.
        let own = b.along(f, out);
        let near = longest(own);
        let apart = less(f, b.middle, a.middle);
        let half = [b.half[near]; 4];
        let side = if more(0, own[near]) {
            f.fma4(b.sides[near], half, apart)
        } else {
            f.fnms4(b.sides[near], half, apart)
        };
        let middle = sized(side, 0);
        let ([c1, c2], [a1, a2]) = (others(k), others(near));
        let on = [c1, c2].map(|c| along(f, a.sides[c], middle));
        let [[m11, m12], [m21, m22]] =
            [c1, c2].map(|c| [a1, a2].map(|s| along(f, a.sides[c], b.sides[s])));
        // Its corners, in the first's side.
        let [k1, k2] = [m11, m21].map(|m| f.fm(m, b.half[a1]));
        let [k3, k4] = [m12, m22].map(|m| f.fm(m, b.half[a2]));
        let (less_u, more_u) = (
            [f.fs(on[0], k1), f.fs(on[1], k2)],
            [f.fa(on[0], k1), f.fa(on[1], k2)],
        );
        let less_v = |[x, y]: Flat| [f.fs(x, k3), f.fs(y, k4)];
        let more_v = |[x, y]: Flat| [f.fa(x, k3), f.fa(y, k4)];
        let shape = [
            less_v(less_u),
            more_v(less_u),
            more_v(more_u),
            less_v(more_u),
        ];
        let (flat, many) = cut_to(f, [a.half[c1], a.half[c2]], shape);
        let area = f.fms(m11, m22, f.fm(m12, m21));
        if f32::from_bits(area).abs() < f32::MIN_POSITIVE {
            return found;
        }
        let share = over(f, area);
        let [m11, m12, m21, m22] = [m11, m12, m21, m22].map(|m| f.fm(m, share));
        for &[x, y] in &flat[..many] {
            let (u, v) = (f.fs(x, on[0]), f.fs(y, on[1]));
            let s = f.fms(m22, u, f.fm(m12, v));
            let t = f.fma(u, m21 ^ SIGN, f.fm(m11, v));
            let at = f.fma4(b.sides[a1], [s; 4], middle);
            let at = sized(f.fma4(b.sides[a2], [t; 4], at), 0);
            let deep = f.fs(a.half[k], dot(f, out, at));
            if !more(0, deep) {
                found.points[found.many] = (at, deep);
                found.flat[found.many] = [x, y];
                found.many += 1;
            }
        }
        found
    }
}

/// Two boxes (0x2CC38 of DC6A00).
pub fn box_box(ls: &mut Ls, a: u32, b: u32, found: u32, most: u32, f: Fpu) -> u32 {
    let (a, b) = (Block::read(ls, a), Block::read(ls, b));
    let Some(Parting { code, way, deep }) = parting(f, &a, &b, less(f, b.middle, a.middle)) else {
        return 0;
    };
    let line = back(way);
    let mut to = Found {
        ls,
        at: found,
        room: most,
    };
    let (first, side) = match code {
        0..=2 => (&a, Side::new(f, &a, &b, code, way)),
        3..=5 => (&b, Side::new(f, &b, &a, code - 3, line)),
        _ => {
            to.leave(f, edges_meet(f, &a, &b, way, code - 6), line, deep);
            return 1;
        }
    };
    let room = most as usize;
    let mut picked = std::array::from_fn(|i| i);
    let many = side.many.min(room);
    if many != 0 && side.many > room {
        // The deepest, and those furthest round from it.
        let deepest = (1..side.many).fold(0, |best, i| {
            if more(side.points[i].1, side.points[best].1) {
                i
            } else {
                best
            }
        });
        picked = spread(f, &side.flat[..side.many], room, deepest);
    }
    for &i in &picked[..many] {
        let (at, deep) = side.points[i];
        // Unlike the others, this leaves a word as it was.
        let own = to.at.wrapping_add(0x54);
        let was = to.ls.w(own);
        to.leave(f, f.fa4(at, first.middle), line, deep);
        to.ls.set_w(own, was);
        to.next();
    }
    many as u32
}
