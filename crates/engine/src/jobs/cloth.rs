//! Cloth, hair and other loose parts of characters (SPU job GUID 437E5002, job_B55980), the whole
//! job: its main function at local store 0x3778.
//!
//! A loose part is a row of points, each with a place and a turn, tied one to another by links of a
//! set length. A step moves each point on by its speed and the forces on it, then holds the links to
//! their lengths, keeps the points out of the character's balls and capsules, and turns each point
//! along its link. What the links and the character's own animation pull back is the force for the
//! next step. The points' matrices go back for the character to be drawn with.
//!
//! r3 is the job's 48 bytes: the parts at 0C, which of them there are at 20 (1024 bits), and how long
//! the step is at 28. A part is 48 bytes: the character's matrices at 00, how it's built at 04 (its
//! size at 0C), how many points only follow the character at 0E and how many points there are at 0F,
//! the character's place at 10, its size at 14, the points at 18, how much the animation pulls at 1C,
//! and at 20 gravity, with how much speed is lost in its last word.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::fields::{LockMfc, byte, half};
use super::joints::transfer;
use super::lanes::{EPS, HALF, Lanes, ONE, SIGN, run};
use super::particles::parent::{
    X_AXIS, cross, from_quaternion, inverse, inverse_length, mul4, sin_cos, splat, sum, turn, words,
};
use super::skeleton::Heap;
use super::spu_ops::{Regs, W};

const JOB: u32 = 0x4A00;
const JOB_SIZE: u32 = 48;
/// What part of the work the job is on, for its timing: none once it has returned.
const DOING: u32 = 0x3_3200;
const PARTS: u32 = 0x3_3220;
const PUTL: u32 = 0x24;

const PART: u32 = 48;
/// A point: its place, turn, last place, speed, spin, and the forces on both.
const POINT: u32 = 112;
const TURN: u32 = 16;
const LAST: u32 = 32;
const SPEED: u32 = 48;
const SPIN: u32 = 64;
const FORCE: u32 = 80;
const TWIST: u32 = 96;
/// A point while the step is worked out: its place, its turn, and the ones the animation has.
const WORK: u32 = 128;
const SHOWN: u32 = 96;
const SHOWN_TURN: u32 = 112;
const LINK: u32 = 96;

/// Squares of lengths up to these count as none: of an arrow and of a turn.
const SHORT: u32 = 0x33D6_0000;
const NO_TURN: u32 = 0x33D6_BF94;
const ROOT_TWO: u32 = 0x3FB5_04F3;
const QUARTER: u32 = 0x3E80_0000;
const PI: u32 = 0x4049_0FDA;
const TWO: u32 = 0x4000_0000;
/// The most speed a point loses in a step.
const MOST_LOST: u32 = 0x3F66_6666;
/// A link freer than this pulls its first point as well.
const FREE: u32 = 0x3E85_1EB8;
/// The cosine from which two ways are the same.
const SAME: u32 = 0x3F7F_FF58;
const STRAIGHT: W = [0, 0, 0, ONE];

/// The part of local store the job leaves different from the lifted code: what it works in and its
/// stack. Nothing reads them once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    JOB..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is above what the job works in.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= 0x3_4000 && r1 < 0x3_FFE0
}

fn q(ls: &Ls, at: u32) -> W {
    ls.q(at).0
}

fn store(ls: &mut Ls, at: u32, x: W) {
    ls.set_q(at, Q(x));
}

fn four(ls: &Ls, at: u32) -> [W; 4] {
    [0, 16, 32, 48].map(|k| q(ls, at + k))
}

const fn arrow([x, y, z, _]: W) -> W {
    [x, y, z, 0]
}

/// `x` for the first three words and 1 for the last.
#[inline(always)]
fn three<L: Lanes>(x: L::V) -> L::V {
    let x = L::w(x)[0];
    L::v([x, x, x, ONE])
}

#[inline(always)]
fn no_last<L: Lanes>(x: L::V) -> L::V {
    L::and(x, L::v([!0, !0, !0, 0]))
}

/// The first word of a comparison.
#[inline(always)]
fn yes<L: Lanes>(m: L::V) -> bool {
    L::w(m)[0] != 0
}

/// x + y + z of the squares, in every lane.
#[inline(always)]
fn square<L: Lanes>(o: &mut L, v: L::V) -> L::V {
    let s = o.fm(v, v);
    sum(o, s)
}

/// 1 / x, a step closer than the estimate.
#[inline(always)]
fn over<L: Lanes>(o: &mut L, x: L::V) -> L::V {
    let guess = L::recip(x);
    let near = o.fm(L::dup(ONE), guess);
    let left = o.fnms(near, x, L::dup(ONE));
    o.fma(left, guess, near)
}

/// The length of what `square` is the square of.
#[inline(always)]
fn length<L: Lanes>(o: &mut L, square: L::V) -> L::V {
    let over = inverse_length(o, square);
    let long = o.fm(over, square);
    L::and(long, L::gt(square, L::dup(0)))
}

/// `v` one long, or x when it has no length.
#[inline(always)]
fn way<L: Lanes>(o: &mut L, v: L::V) -> L::V {
    let s = square(o, v);
    let over = inverse_length(o, s);
    let v = o.fm(v, over);
    L::sel(L::gt(s, L::dup(SHORT)), v, L::v(X_AXIS))
}

#[inline(always)]
fn sum4<L: Lanes>(o: &mut L, v: L::V) -> L::V {
    let s = sum(o, v);
    o.fa(s, splat::<3, L>(v))
}

/// The turn `v` one long.
#[inline(always)]
fn whole<L: Lanes>(o: &mut L, v: L::V) -> L::V {
    let s = o.fm(v, v);
    let s = sum4(o, s);
    let over = inverse_length(o, s);
    let v = o.fm(v, over);
    L::sel(L::gt(s, L::dup(NO_TURN)), v, L::v(STRAIGHT))
}

/// `p`, then `q`, as one turn.
#[inline(always)]
fn then<L: Lanes>(o: &mut L, p: L::V, q: L::V) -> L::V {
    let next = |v: L::V| {
        let [x, y, z, _] = L::w(v);
        L::v([y, z, x, x])
    };
    let last = |v: L::V| {
        let [x, y, z, _] = L::w(v);
        L::v([z, x, y, x])
    };
    let s = o.fm(splat::<3, L>(p), q);
    let s = o.fma(splat::<3, L>(q), p, s);
    let s = o.fma(next(p), last(q), s);
    let xyz = o.fnms(last(p), next(q), s);
    let d = o.fm(p, q);
    let w = o.fs(d, splat::<0, L>(d));
    let w = o.fs(w, splat::<1, L>(d));
    let w = o.fs(w, splat::<2, L>(d));
    L::sel(L::v([0, 0, 0, !0]), w, xyz)
}

/// Where the turn `q` puts `v`.
#[inline(always)]
fn turned<L: Lanes>(o: &mut L, q: L::V, v: L::V) -> L::V {
    let q = o.fm(q, L::dup(ROOT_TWO));
    let side = cross(o, q, v);
    let side = o.fma(v, splat::<3, L>(q), side);
    let more = cross(o, q, side);
    o.fa(v, more)
}

/// The angle whose cosine is the first word of `c`.
#[inline(always)]
fn angle_of<L: Lanes>(o: &mut L, c: L::V) -> L::V {
    let k = L::dup;
    let c = L::w(c)[0];
    let x = k(c & !SIGN);
    let rest = o.fs(k(ONE), x);
    let a = o.fma(x, k(0xBAA5_7A2B), k(0x3BDA_90C5));
    let b = o.fma(x, k(0xBD4D_8392), k(0x3DB6_3A9D));
    let a = o.fma(a, x, k(0xBC8B_FC65));
    let b = o.fma(b, x, k(0xBE5B_BFC9));
    let a = o.fma(a, x, k(0x3CFD_10F8));
    let b = o.fma(b, x, k(0x3FC9_0FDA));
    let x2 = o.fm(x, x);
    let x4 = o.fm(x2, x2);
    let p = o.fma(a, x4, b);
    let root = o.fm(rest, L::rsqrt(rest));
    if c & SIGN == 0 {
        o.fm(root, p)
    } else {
        o.fnms(root, p, k(PI))
    }
}

/// The turn by twice `half` (every lane) from `from` toward `to`.
#[inline(always)]
fn toward<L: Lanes>(o: &mut L, from: L::V, to: L::V, half: L::V) -> L::V {
    let axis = cross(o, from, to);
    let (s, c) = sin_cos(o, half);
    let axis = way(o, axis);
    let axis = o.fm(axis, s);
    L::sel(L::v([0, 0, 0, !0]), c, axis)
}

/// The turn a matrix has, from the largest of its parts (0x3ED0).
#[inline(always)]
fn turn_of<L: Lanes>(o: &mut L, [a, b, c]: [W; 3]) -> W {
    let k = L::dup;
    let [xx, yy, zz] = [a[0], b[1], c[2]].map(k);
    let trace = o.fa(xx, yy);
    let trace = o.fa(zz, trace);
    let largest = if yes::<L>(L::gt(trace, k(0))) {
        3
    } else if yes::<L>(L::gt(xx, yy)) && yes::<L>(L::gt(xx, zz)) {
        0
    } else if yes::<L>(L::gt(yy, zz)) {
        1
    } else {
        2
    };
    let square = match largest {
        3 => o.fa(trace, k(ONE)),
        i => {
            let parts = [xx, yy, zz];
            let s = o.fa(parts[i], k(ONE));
            let (j, l) = [(1, 2), (0, 2), (0, 1)][i];
            let s = o.fs(s, parts[j]);
            o.fs(s, parts[l])
        }
    };
    let scale = inverse_length(o, square);
    let scale = o.fm(scale, k(HALF));
    let (i, j) = (L::v([b[2], c[0], a[1], 0]), L::v([c[1], a[2], b[0], 0]));
    let (sums, lefts) = (o.fa(i, j), o.fs(i, j));
    let (sums, lefts) = (o.fm(sums, scale), o.fm(lefts, scale));
    let ([yz, zx, xy, _], [x, y, z, _]) = (words::<L>(sums), words::<L>(lefts));

    let guess = L::recip(scale);
    let near = o.fm(k(QUARTER), guess);
    let left = o.fnms(near, scale, k(QUARTER));
    let main = words::<L>(o.fma(left, guess, near))[0];
    match largest {
        0 => [main, xy, zx, x],
        1 => [xy, main, yz, y],
        2 => [zx, yz, main, z],
        _ => [x, y, z, main],
    }
}

/// How much of the way between its points a link is off its length by, and how long it is. One of
/// the two passes rounds once less.
#[inline(always)]
fn off<const FIRST: bool, L: Lanes>(o: &mut L, v: L::V, half: u32, size: u32) -> (u32, bool) {
    let s = square(o, v);
    let long = length(o, s);
    let twice = o.fa(L::dup(half), L::dup(half));
    let over = o.fa(long, L::dup(EPS));
    let (left, short) = if FIRST {
        let rest = o.fm(twice, L::dup(size));
        let most = o.fa(rest, rest);
        (o.fs(long, rest), yes::<L>(L::gt(most, long)))
    } else {
        (o.fnms(twice, L::dup(size), long), false)
    };
    let guess = L::recip(over);
    let near = o.fm(left, guess);
    let more = o.fnms(near, over, left);
    (words::<L>(o.fma(more, guess, near))[0], short)
}

/// `place`, out of the ball at `centre` when it's in it.
#[inline(always)]
fn out_of<L: Lanes>(o: &mut L, place: L::V, centre: L::V, size: u32) -> Option<L::V> {
    let v = o.fs(place, no_last::<L>(centre));
    let s = square(o, v);
    let size = L::dup(size);
    let most = o.fm(size, size);
    if !yes::<L>(L::gt(most, s)) {
        return None;
    }
    let v = way(o, v);
    let v = o.fm(v, three::<L>(size));
    Some(o.fa(centre, no_last::<L>(v)))
}

/// What of a link stays the same.
#[derive(Clone, Copy)]
struct Link {
    /// Where its points are: the first can be one that only follows the character.
    from: u32,
    to: u32,
    second: u32,
    /// Bit 0: its second point keeps its own turn; bit 1: only the second point moves.
    flags: u32,
    /// How far it swings, and how hard it is to bend.
    swing: u32,
    hard: u32,
    /// Its way in the first point's turn, half its length in the last word.
    axis: W,
    /// The second point's turn from the first's.
    turn: W,
}

/// One loose part in local store.
struct Part {
    f: Fpu,
    at: u32,
    /// How it's built.
    form: u32,
    points: u32,
    work: u32,
    links: u32,
    groups: u32,
    balls: u32,
    capsules: u32,
    /// Four bytes a point: how many balls and capsules it's kept out of, and from where in `near`.
    counts: u32,
    near: u32,
    /// How many points move by themselves.
    moving: u32,
    size: u32,
}

impl Part {
    fn link(&self, ls: &Ls, i: u32) -> Link {
        let at = self.links.wrapping_add(LINK * i);
        let [head, swing, hard, _] = q(ls, at);
        let (a, b) = (head >> 24, head >> 16 & 0xFF);
        Link {
            from: if a < self.moving {
                self.work + WORK * a
            } else {
                self.points + POINT * a
            },
            to: self.work + WORK * b,
            second: b,
            flags: head & 3,
            swing,
            hard,
            axis: q(ls, at + 16),
            turn: q(ls, at + 48),
        }
    }

    /// Holds a link to its length.
    fn hold<const FIRST: bool>(&self, ls: &mut Ls, link: &Link, first: u32) {
        let (from, to) = (q(ls, link.from), q(ls, link.to));
        let both = q(ls, first);
        let (first_to, to) = run!(self.f, |o| held::<FIRST, _>(
            o,
            link,
            self.size,
            [from, to, both]
        ));
        if let Some(x) = first_to {
            store(ls, first, x);
        }
        store(ls, link.to, to);
    }

    /// Keeps a link's second point out of the character.
    fn keep_out(&self, ls: &mut Ls, link: &Link) {
        let counts = self.counts + 4 * link.second;
        let mut near = self.near.wrapping_add(half(ls, self.counts));
        let mut next = |ls: &Ls| {
            let i = half(ls, near);
            near = near.wrapping_add(2);
            i
        };
        for _ in 0..byte(ls, counts + 2) {
            let ball = q(ls, self.balls.wrapping_add(16 * next(ls)));
            let place = q(ls, link.to);
            let out = run!(self.f, |o| out_of_ball(o, place, ball));
            if let Some(x) = out {
                store(ls, link.to, x);
            }
        }
        for _ in 0..byte(ls, counts + 3) {
            let at = self.capsules.wrapping_add(32 * next(ls));
            let (end, along) = (q(ls, at), q(ls, at + 16));
            let place = q(ls, link.to);
            let out = run!(self.f, |o| out_of_capsule(o, place, end, along));
            if let Some(x) = out {
                store(ls, link.to, x);
            }
        }
    }

    /// Turns a link's second point as its first is turned, and along the link.
    fn align(&self, ls: &mut Ls, link: &Link) {
        let (from, turn, to) = (q(ls, link.from), q(ls, link.from + TURN), q(ls, link.to));
        let turn = run!(self.f, |o| aligned(o, link, [from, turn, to]));
        store(ls, link.to + TURN, turn);
    }

    /// Lets a link swing only so far from its way.
    fn limit(&self, ls: &mut Ls, link: &Link) {
        let (from, turn, to) = (q(ls, link.from), q(ls, link.from + TURN), q(ls, link.to));
        let own = q(ls, link.to + TURN);
        let (place, turn) = run!(self.f, |o| limited(o, link, [from, turn, to, own]));
        if let Some(turn) = turn {
            store(ls, link.to + TURN, turn);
        }
        store(ls, link.to, place);
    }

    /// Every link of the groups from `first` on, a group's up to four times over (0x10D8 and
    /// 0x5F0).
    fn settle<const FIRST: bool>(&self, ls: &mut Ls, first: u32, count: u32) {
        for g in first..first + count {
            let group = self.groups.wrapping_add(4 * g);
            let (from, links) = (half(ls, group), half(ls, group + 2));
            for _ in 0..links.min(4) {
                for i in from..from + links {
                    let link = self.link(ls, i);
                    let a = byte(ls, self.links.wrapping_add(LINK * i));
                    self.hold::<FIRST>(ls, &link, self.work + WORK * a);
                    self.keep_out(ls, &link);
                    if link.flags & 1 == 0 {
                        self.align(ls, &link);
                    }
                    if FIRST {
                        self.limit(ls, &link);
                    }
                }
            }
        }
    }

    /// What a link's bend does to its second point next step.
    fn pull(&self, ls: &mut Ls, i: u32) {
        let link = self.link(ls, i);
        let (from, turn, to) = (q(ls, link.from), q(ls, link.from + TURN), q(ls, link.to));
        let at = self.points + POINT * link.second + FORCE;
        let force = q(ls, at);
        let force = run!(self.f, |o| pulled(o, &link, [from, turn, to, force]));
        store(ls, at, force);
    }

    /// The step's end: a point part of the way to where the animation has it, and its matrix.
    fn finish(&self, ls: &mut Ls, i: u32, back: &[W; 4], matrix: u32) {
        let (work, point) = (self.work + WORK * i, self.points + POINT * i);
        let part = ls.w(self.at + 28);
        let [place, turn] = [0, TURN].map(|k| q(ls, work + k));
        let [shown, shown_turn] = [SHOWN, SHOWN_TURN].map(|k| q(ls, work + k));
        let (place, turn, m) = run!(self.f, |o| finished(
            o,
            part,
            self.size,
            back,
            [place, turn, shown, shown_turn]
        ));
        store(ls, work + TURN, turn);
        store(ls, work, place);
        for (k, row) in (0..).zip(m) {
            store(ls, matrix + 16 * k, row);
        }
        let was = q(ls, point);
        store(ls, point + LAST, was);
        store(ls, point, place);
        store(ls, point + TURN, turn);
    }

    /// A matrix of the character's in the world, and its turn.
    fn shown(&self, bone: [W; 4], root: &[W; 4]) -> ([W; 4], W) {
        run!(self.f, |o| shown(o, self.size, bone, root))
    }

    /// Puts the character's balls and capsules in the world.
    fn place_shapes(&self, ls: &mut Ls, bones: u32) {
        let f = self.f;
        let [balls, capsules] = [25, 26].map(|k| byte(ls, self.form + k));
        let mut from = self.form.wrapping_add(ls.w(self.form + 36));
        let mut bone = |ls: &Ls| {
            let i = byte(ls, from);
            from = from.wrapping_add(1);
            four(ls, bones + 64 * i)
        };
        for i in 0..balls {
            let at = self.balls.wrapping_add(16 * i);
            let (m, ball) = (bone(ls), q(ls, at));
            let ball = run!(f, |o| placed(o, ball, m));
            store(ls, at, ball);
        }
        for i in 0..capsules {
            let at = self.capsules.wrapping_add(32 * i);
            let m = [bone(ls), bone(ls)];
            let ends = [0, 16].map(|k| q(ls, at + k));
            let (end, along) = run!(f, |o| capsule(o, ends, m));
            store(ls, at, end);
            store(ls, at + 16, along);
        }
    }

    /// Gravity on a point, and what its speed and spin lose.
    fn weigh(&self, ls: &mut Ls, point: u32) {
        let gravity = q(ls, self.at + 32);
        let [speed, spin, force] = [SPEED, SPIN, FORCE].map(|k| q(ls, point + k));
        let (force, twist) = run!(self.f, |o| weighed(o, gravity, [speed, spin, force]));
        store(ls, point + FORCE, force);
        store(ls, point + TWIST, twist);
    }

    /// Where a point's speed and the forces on it take it.
    fn go_on(&self, ls: &mut Ls, i: u32, step: u32) {
        let point = self.points + POINT * i;
        let lost = ls.w(self.links.wrapping_add(LINK * i + 12));
        let most = ls.w(self.at + 44);
        let [place, last, force] = [0, LAST, FORCE].map(|k| q(ls, point + k));
        let place = run!(self.f, |o| gone_on(
            o,
            [lost, most, step],
            [place, last, force]
        ));
        store(ls, self.work + WORK * i, place);
    }
}

/// `x` in the world by its bone, its last word as it was.
#[inline(always)]
fn in_world<L: Lanes>(o: &mut L, x: W, m: [W; 4]) -> L::V {
    let [a, b, c, at] = m.map(L::v);
    let v = turn(o, L::v(x), [a, b, c]);
    let v = o.fa(at, v);
    L::sel(L::v([0, 0, 0, !0]), L::v(x), v)
}

#[inline(always)]
fn held<const FIRST: bool, L: Lanes>(
    o: &mut L,
    link: &Link,
    size: u32,
    [from, to, both]: [W; 3],
) -> (Option<W>, W) {
    let v = o.fs(L::v(to), L::v(arrow(from)));
    let (by, short) = off::<FIRST, _>(o, v, link.axis[3], size);
    let shared = if FIRST {
        short && link.flags & 2 == 0 && yes::<L>(L::gt(L::dup(link.swing), L::dup(FREE)))
    } else {
        link.flags & 2 == 0
    };
    let by = L::dup(by);
    let by = if shared { o.fm(by, L::dup(HALF)) } else { by };
    let v = o.fm(v, three::<L>(by));
    let v = no_last::<L>(v);
    let first = shared.then(|| words::<L>(o.fa(L::v(both), v)));
    (first, words::<L>(o.fs(L::v(to), v)))
}

#[inline(always)]
fn out_of_capsule<L: Lanes>(o: &mut L, place: W, end: W, along: W) -> Option<W> {
    let from = L::v(arrow(end));
    let v = o.fs(L::v(place), from);
    let far = o.fm(v, L::v(along));
    let far = sum(o, far);
    let far = L::sel(L::gt(L::dup(0), far), L::dup(0), far);
    let far = L::sel(L::gt(far, L::dup(along[3])), L::dup(along[3]), far);
    let centre = o.fma(L::v(along), three::<L>(far), from);
    out_of(o, L::v(place), centre, end[3]).map(|x| words::<L>(x))
}

#[inline(always)]
fn aligned<L: Lanes>(o: &mut L, link: &Link, [from, turn, to]: [W; 3]) -> W {
    let turn = L::v(turn);
    let v = o.fs(L::v(to), L::v(arrow(from)));
    let to = way(o, v);
    let v = turned(o, turn, L::v(link.axis));
    let from = way(o, v);
    let near = o.fm(from, to);
    let near = sum(o, near);
    let all = then(o, turn, L::v(link.turn));
    let all = whole(o, all);
    words::<L>(if yes::<L>(L::gt(near, L::dup(SAME))) {
        all
    } else {
        let angle = angle_of(o, near);
        let half = o.fm(angle, L::dup(HALF));
        let more = toward(o, from, to, half);
        let all = then(o, more, all);
        whole(o, all)
    })
}

#[inline(always)]
fn limited<L: Lanes>(o: &mut L, link: &Link, [from, turn, to, own]: [W; 4]) -> (W, Option<W>) {
    let v = o.fs(L::v(to), L::v(arrow(from)));
    let s = square(o, v);
    let long = length(o, s);
    let to = way(o, v);
    let v = turned(o, L::v(turn), L::v(link.axis));
    let way_from = way(o, v);
    let near = o.fm(way_from, to);
    let near = sum(o, near);
    let angle = angle_of(o, near);
    let most = L::dup(link.swing);
    let back = if yes::<L>(L::gt(angle, most)) {
        let less = o.fs(most, angle);
        let half = o.fm(less, L::dup(HALF));
        let back = toward(o, way_from, to, splat::<0, L>(half));
        let back = then(o, back, L::v(STRAIGHT));
        whole(o, back)
    } else {
        L::v(STRAIGHT)
    };
    let v = turned(o, back, to);
    let v = way(o, v);
    let v = o.fm(v, three::<L>(long));
    let place = words::<L>(o.fa(L::v(from), no_last::<L>(v)));
    let turn = (link.flags & 1 == 0).then(|| {
        let turn = then(o, back, L::v(own));
        words::<L>(whole(o, turn))
    });
    (place, turn)
}

#[inline(always)]
fn pulled<L: Lanes>(o: &mut L, link: &Link, [from, turn, to, force]: [W; 4]) -> W {
    let v = o.fs(L::v(to), L::v(arrow(from)));
    let to = way(o, v);
    let v = turned(o, L::v(turn), L::v(link.axis));
    let from = way(o, v);
    let near = o.fm(from, to);
    let near = sum(o, near);
    let v = o.fs(to, no_last::<L>(from));
    let s = square(o, v);
    let angle = angle_of(o, near);
    let long = length(o, s);
    let hard = o.fm(angle, L::dup(link.axis[3]));
    let hard = o.fm(angle, hard);
    let hard = o.fm(hard, L::dup(link.hard));
    let long = o.fa(long, L::dup(EPS));
    let over = over(o, long);
    let v = o.fm(v, three::<L>(over));
    let v = o.fm(v, three::<L>(hard));
    words::<L>(o.fs(L::v(force), no_last::<L>(v)))
}

#[inline(always)]
fn finished<L: Lanes>(
    o: &mut L,
    part: u32,
    size: u32,
    back: &[W; 4],
    [place, turn, shown, shown_turn]: [W; 4],
) -> (W, W, [W; 4]) {
    let part = L::dup(part);
    let (a, b) = (L::v(turn), L::v(shown_turn));
    let near = o.fm(a, b);
    let near = sum4(o, near);
    let b = L::sel(L::gt(L::dup(0), near), L::xor(b, L::dup(SIGN)), b);
    let v = o.fs(b, a);
    let v = o.fma(v, part, a);
    let s = o.fm(v, v);
    let s = sum4(o, s);
    let over_long = inverse_length(o, s);
    let v = o.fm(v, over_long);
    let turn = whole(o, v);
    let from = L::v(place);
    let v = o.fs(L::v(shown), from);
    let place = o.fma(v, part, from);
    let [a, b, c] = from_quaternion(o, turn);
    let at = L::sel(L::v([0, 0, 0, !0]), L::dup(ONE), place);
    let [a, b, c, at] = mul4(o, [a, b, c, at], back.map(L::v));
    let less = over(o, L::dup(size));
    let at = o.fm(L::flush(at), three::<L>(less));
    let m = [words::<L>(a), words::<L>(b), words::<L>(c), words::<L>(at)];
    (words::<L>(place), words::<L>(turn), m)
}

#[inline(always)]
fn shown<L: Lanes>(o: &mut L, size: u32, bone: [W; 4], root: &[W; 4]) -> ([W; 4], W) {
    let [a, b, c, at] = bone.map(L::v);
    let at = o.fm(at, three::<L>(L::dup(size)));
    let [a, b, c, at] = mul4(o, [a, b, c, at], root.map(L::v));
    let m = [words::<L>(a), words::<L>(b), words::<L>(c), words::<L>(at)];
    (m, turn_of(o, [m[0], m[1], m[2]]))
}

#[inline(always)]
fn capsule<L: Lanes>(o: &mut L, ends: [W; 2], m: [[W; 4]; 2]) -> (W, W) {
    let from = L::flush(in_world(o, ends[0], m[0]));
    let to = in_world(o, ends[1], m[1]);
    let v = o.fs(to, no_last::<L>(from));
    let s = square(o, v);
    let long = length(o, s);
    let near = o.fa(long, L::dup(EPS));
    let over = over(o, near);
    let v = o.fm(v, three::<L>(over));
    let v = L::sel(L::v([0, 0, 0, !0]), splat::<0, L>(long), v);
    (words::<L>(from), words::<L>(v))
}

#[inline(always)]
fn weighed<L: Lanes>(o: &mut L, gravity: W, [speed, spin, force]: [W; 3]) -> (W, W) {
    let force = o.fa(L::v(force), L::v(arrow(gravity)));
    let less = o.fm(L::dup(gravity[3]), L::dup(ONE | SIGN));
    let less = three::<L>(less);
    let v = o.fm(L::v(speed), less);
    let force = o.fa(L::flush(force), no_last::<L>(v));
    let v = o.fm(L::v(spin), less);
    let twist = o.fa(no_last::<L>(v), L::dup(0));
    (words::<L>(force), words::<L>(twist))
}

#[inline(always)]
fn gone_on<L: Lanes>(o: &mut L, [lost, most, step]: [u32; 3], [place, last, force]: [W; 3]) -> W {
    let lost = o.fa(L::dup(lost), L::dup(most));
    let lost = L::sel(L::gt(lost, L::dup(MOST_LOST)), L::dup(MOST_LOST), lost);
    let step = o.fm(L::dup(step), L::dup(step));
    let (was, now) = (o.fs(L::dup(ONE), lost), o.fs(L::dup(TWO), lost));
    let more = o.fm(L::v(force), three::<L>(step));
    let was = o.fm(L::v(last), three::<L>(was));
    let now = o.fma(
        L::v(place),
        three::<L>(now),
        L::xor(no_last::<L>(was), L::dup(SIGN)),
    );
    words::<L>(o.fa(now, no_last::<L>(more)))
}

#[inline(always)]
fn undo<L: Lanes>(o: &mut L, root: [W; 4]) -> [W; 4] {
    let [a, b, c, at] = inverse(o, root.map(L::v));
    [L::w(a), L::w(b), L::w(c), L::w(at)]
}

#[inline(always)]
fn turn_in_world<L: Lanes>(o: &mut L, bone: [W; 4], root: [W; 4]) -> W {
    let [a, b, c, _] = mul4(o, bone.map(L::v), root.map(L::v));
    turn_of(o, [words::<L>(a), words::<L>(b), words::<L>(c)])
}

#[inline(always)]
fn out_of_ball<L: Lanes>(o: &mut L, place: W, ball: W) -> Option<W> {
    out_of(o, L::v(place), L::v(ball), ball[3]).map(words::<L>)
}

#[inline(always)]
fn placed<L: Lanes>(o: &mut L, x: W, m: [W; 4]) -> W {
    let x = in_world(o, x, m);
    words::<L>(x)
}

/// One loose part (0x2148).
fn part(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, i: u32, mut heap: Heap) {
    let at = heap.take(PART);
    let ea = ls.w(JOB + 12).wrapping_add(PART * i);
    mfc.dma(ls, at, ea, PART, 0, cmd::GET);
    mfc.wait_all(1);
    let size = half(ls, at + 12);
    let form = heap.take(size);
    transfer(ls, mfc, form, ls.w(at + 4), size, 0, cmd::GET);
    let [following, count] = [14, 15].map(|k| byte(ls, at + k));
    let points = heap.take(POINT * count);
    let points_ea = ls.w(at + 24);
    transfer(ls, mfc, points, points_ea, POINT * count, 1, cmd::GET);
    mfc.wait_all(1);

    // The character's place, then the matrices the points go by.
    let bones = byte(ls, form + 24);
    let root_at = heap.take(64 * bones + 64);
    let list = heap.take(8 * bones + 8);
    let within = |ls: &Ls, k: u32| form.wrapping_add(ls.w(form + k));
    let which = within(ls, 8);
    for i in 0..bones {
        let bone = half(ls, which.wrapping_add(2 * i));
        ls.set_w(list + 8 + 8 * i, 64);
        ls.set_w(list + 12 + 8 * i, ls.w(at).wrapping_add(bone << 6));
    }
    ls.set_w(list, 64);
    ls.set_w(list + 4, ls.w(at + 16));
    mfc.dma(ls, root_at, list, 8 * bones + 8, 0, cmd::GETL);
    mfc.wait_all(1);
    mfc.wait_all(1 << 1);

    let bones_at = root_at + 64;
    let balls = within(ls, 32);
    let part = Part {
        f,
        at,
        form,
        points,
        work: heap.take(WORK * count),
        links: within(ls, 4),
        groups: within(ls, 0),
        balls,
        capsules: balls.wrapping_add(16 * byte(ls, form + 25)),
        counts: within(ls, 44),
        near: within(ls, 40),
        moving: byte(ls, form + 23),
        size: ls.w(at + 20),
    };
    ls.set_w(root_at + 60, ONE);
    let root = four(ls, root_at);
    let back = run!(f, |o| undo(o, root));

    // The points that only follow the character.
    for i in following..count {
        let (m, turn) = part.shown(four(ls, bones_at + 64 * i), &root);
        store(ls, points + POINT * i, m[3]);
        store(ls, points + POINT * i + TURN, turn);
        for (k, row) in (0..).zip(m) {
            store(ls, bones_at + 64 * i + 16 * k, row);
        }
    }
    part.place_shapes(ls, bones_at);
    for i in 0..following {
        let (m, turn) = part.shown(four(ls, bones_at + 64 * i), &root);
        store(ls, part.work + WORK * i + SHOWN, m[3]);
        store(ls, part.work + WORK * i + SHOWN_TURN, turn);
    }
    for i in 0..following {
        part.weigh(ls, points + POINT * i);
    }
    let step = ls.w(JOB + 40);
    for i in 0..part.moving {
        part.go_on(ls, i, step);
        let point = points + POINT * i;
        if ls.w(part.links.wrapping_add(LINK * i)) & 1 != 0 {
            let bone = four(ls, bones_at + 64 * i);
            let turn = run!(f, |o| turn_in_world(o, bone, root));
            store(ls, point + TURN, turn);
            store(ls, part.work + WORK * i + TURN, turn);
        }
        store(ls, point + FORCE, [0; 4]);
    }

    let [first, second] = [20, 21].map(|k| byte(ls, form + k));
    part.settle::<true>(ls, 0, first);
    part.settle::<false>(ls, first, second);
    for i in 0..half(ls, form + 28) {
        part.pull(ls, i);
    }
    for i in 0..part.moving {
        part.finish(ls, i, &back, bones_at + 64 * i);
    }

    transfer(ls, mfc, points, points_ea, POINT * count, 0, cmd::PUT);
    mfc.dma(ls, bones_at, list + 8, 8 * part.moving, 0, PUTL);
    mfc.wait_all(1);
}

pub fn run(ls: &mut Ls, gpr: &mut Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    work(ls, mfc, f, gpr[3][0]);
    gpr[3] = [7, 0, 0, 0];
}

/// The job whose record is at `ea`. It needs nothing in local store.
pub fn work(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, ea: u32) {
    ls.set_w(DOING, 0);
    mfc.dma(ls, JOB, ea, JOB_SIZE, 0, cmd::GET);
    mfc.wait_all(1);
    ls.set_w(JOB + 16, 2);
    mfc.dma(ls, JOB, ea, JOB_SIZE, 0, cmd::PUT);
    mfc.wait_all(1);
    let mut heap = Heap(JOB + JOB_SIZE);
    let there = heap.take(128);
    mfc.dma(ls, there, ls.w(JOB + 32), 128, 0, cmd::GET);
    mfc.wait_all(1);
    // The original's lists of the bits set.
    heap.take(2048);
    let list = heap.take(2048);
    let mut count = 0;
    for i in 0..1024 {
        if ls.w(there + 4 * (i / 32)) << (i % 32) >> 31 != 0 {
            // In each 64 bits, the lowest is the first.
            super::fields::set_half(ls, list + 2 * count, i ^ 63);
            count += 1;
        }
    }
    ls.set_w(PARTS, count);
    for i in 0..count {
        part(ls, mfc, f, half(ls, list + 2 * i), Heap(heap.0));
    }
    ls.set_w(JOB + 16, 4);
    mfc.dma(ls, JOB, ea, JOB_SIZE, 0, cmd::PUT);
    mfc.wait_all(1);
    mfc.wait_all(7);
}
