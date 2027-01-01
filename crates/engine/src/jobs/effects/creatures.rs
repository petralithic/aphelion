//! Swarms of small creatures (the effects job's program BEB600): 128 to a swarm, that flock, keep
//! off what is in their way and stay on the ground.
//!
//! A swarm is 3744 bytes. Lists in local store with it: + 000 and + 0A0 .. (160 each) the edges they
//! turn over, + 280 (96 each) ramps, + 880 (16 each) mounds. By offset from its start: CC0 the box a
//! creature leaves when it is in state 5 (4 rows), D00 whom they look for, D10 whom they keep off,
//! D20 where they start, D30 the sum of their places, D40 a ball round them, D60 the creatures (4
//! addresses of 32), D70 which of them reach the one they look for (a bit each), D90 the time step,
//! D94 to DEC what [`Swarm`] names, DF0 how close D00 came, DF4 the edges' number, DF8 how wide an
//! edge's turn is, DFC its curve, E00 not 0 when the ground is to be fetched, E04 the mounds'
//! number, E08 their size, E0C their height, E10 how many are close to D00, E14 the ramps' number,
//! E18 how close D10 came, E20 the bodies' addresses.
//!
//! A creature is 176 bytes: + 00 its velocity, + 10, 20 and 30 its axes, + 40 its place, + 50 and 60
//! two places it may go to, + 70 how far it is drawn from its place (+ 74 the height), + 80 where it
//! fell from, + 84 a time, + 88 and 8A the ground's kind (h), + 8C 1 on an edge and 2 when it met a
//! body (h), + 8E its state (h), + 90 and 94 its jump's speed and height, + 9C its age, + A0 its top
//! speed, + A4 how fast it turns, + A8 how much it wants to go where it goes.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{Fpu, fcgt, fi, frest};
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::super::fields::{LockMfc, from_int, from_uint, half, to_int, to_uint};
use super::super::lanes::{HALF, Lanes, ONE, SIGN, run};
use super::super::particles::parent::{sin_cos, splat, words};
use super::super::simd::{inlined, map};
use super::super::spu_ops::W;
use super::ops::{ABOVE_ONE, NO_W, Record, UP, dot, fms, gt, length, over, root};
use super::transfer;

const SWARM: u32 = 3744;
const CREATURE: u32 = 176;
const SWARM_CREATURES: u32 = 128;
/// The creatures come and go in this many parts.
const PARTS: u32 = 4;
const PART: u32 = CREATURE * SWARM_CREATURES / PARTS;
const CORNER: u32 = 48;
const FACE: u32 = 32;
const BODY: u32 = 80;

/// The lowest and the highest there is, for a search to start with.
const LOWEST: u32 = 0xC61C_3C00;
const FARTHEST: u32 = 0x461C_3C00;
/// The same for squares.
const FARTHEST_SQUARE: u32 = 0x4974_23F0;
/// Nearer than this, a face was found: a little less than [`FARTHEST`].
const FOUND: u32 = 0x460C_A000;
const TINY: u32 = 0x38D1_B717;
const THOUSANDTH: u32 = 0x3A83_126E;
const FIFTH: u32 = 0x3E4C_CCCC;
const TENTH: u32 = 0x3DCC_CCCC;
const TWO_FIFTHS: u32 = 0x3ECC_CCCC;
const THREE_FIFTHS: u32 = 0x3F19_9999;
const QUARTER: u32 = 0x3E80_0000;
const THREE_HALVES: u32 = 0x3FC0_0000;
const TWO: u32 = 0x4000_0000;
const THREE: u32 = 0x4040_0000;
const FOUR: u32 = 0x4080_0000;
const FIVE: u32 = 0x40A0_0000;
const HUNDRED: u32 = 0x42C8_0000;
const PI: u32 = 0x4049_0FDA;
/// How far over an edge they turn.
const OVER_EDGE: u32 = 0x3FB2_B8C2;
/// Two directions are the same from this cosine on, for the axes and for where to go.
const PARALLEL: u32 = 0x3F7F_BE76;
const AHEAD: u32 = 0x3F7E_B851;
/// What a falling creature keeps of its speed.
const DRAG: u32 = 0x3F7F_7CED;

const NO_Y: W = [!0, 0, !0, !0];

/// What the program is started with.
pub struct Call {
    /// In local store: + 00 what the creatures' speed, turning and will grow to (3), + 0C the age it
    /// starts at, + 10 what it starts from (3), + 1C the age it ends at, + 20 what a new creature has
    /// (3), + 2C up to which age, + 30 how fast each grows and falls, + 48 the growth's curve, + 5C
    /// and 60 how a falling creature falls.
    pub traits: u32,
    /// The swarms in main memory.
    pub swarms: u32,
    pub count: u32,
    /// Local store to work in.
    pub room: u32,
    pub size: u32,
    pub tag: u32,
}

/// What a swarm's creatures share.
struct Swarm {
    at: u32,
    traits: u32,
    creatures: u32,
    /// The ground's corners, its faces and the bodies, with their numbers.
    corners: (u32, u32),
    faces: (u32, u32),
    bodies: (u32, u32),
    /// The time step.
    step: u32,
}

/// The offsets in a swarm of its numbers.
mod is {
    pub const BOX: u32 = 0xCC0;
    pub const SOUGHT: u32 = 0xD00;
    pub const FEARED: u32 = 0xD10;
    pub const START: u32 = 0xD20;
    pub const PLACES: u32 = 0xD30;
    pub const BALL: u32 = 0xD40;
    pub const CREATURES: u32 = 0xD60;
    pub const REACHED: u32 = 0xD70;
    pub const STEP: u32 = 0xD90;
    pub const GROWN: u32 = 0xD94;
    pub const FROM_BORDER: u32 = 0xD98;
    pub const BORDER_SIZE: u32 = 0xD9C;
    /// Squared: how far a creature sees others.
    pub const SEES: u32 = 0xDA0;
    pub const APART: u32 = 0xDA4;
    pub const TOGETHER: u32 = 0xDA8;
    pub const ALIKE: u32 = 0xDAC;
    pub const FACES: u32 = 0xDB0;
    pub const FACES_AT: u32 = 0xDB4;
    pub const CORNERS: u32 = 0xDB8;
    pub const CORNERS_AT: u32 = 0xDBC;
    pub const CLOSE: u32 = 0xDC0;
    pub const CLOSER: u32 = 0xDC4;
    /// 1 when the creatures stop at the one they look for.
    pub const STOPS: u32 = 0xDC8;
    pub const BODIES: u32 = 0xDCC;
    pub const FALLS: u32 = 0xDD0;
    /// Squared: from where to where the one they look for is reached, and how fast.
    pub const REACH_FROM: u32 = 0xDD4;
    pub const REACH_TO: u32 = 0xDD8;
    pub const REACH_SPEED: u32 = 0xDDC;
    pub const REST: u32 = 0xDE0;
    pub const TOP_RESTED: u32 = 0xDE4;
    /// Squared: others nearer than this are followed by so much.
    pub const NEAR: u32 = 0xDE8;
    pub const NEAR_PART: u32 = 0xDEC;
    pub const SOUGHT_CAME: u32 = 0xDF0;
    pub const EDGES: u32 = 0xDF4;
    pub const EDGE_TURN: u32 = 0xDF8;
    pub const EDGE_CURVE: u32 = 0xDFC;
    pub const HAS_GROUND: u32 = 0xE00;
    pub const MOUNDS: u32 = 0xE04;
    pub const MOUNDS_SIZE: u32 = 0xE08;
    pub const MOUNDS_HEIGHT: u32 = 0xE0C;
    pub const CLOSE_ONES: u32 = 0xE10;
    pub const RAMPS: u32 = 0xE14;
    pub const FEARED_CAME: u32 = 0xE18;
    pub const BODIES_AT: u32 = 0xE20;
}

/// The offsets of the lists in a swarm.
const RAMPS: u32 = 0x280;
const MOUNDS: u32 = 0x880;

/// A creature.
type Creature = Record<11>;

/// The offsets in a creature.
mod has {
    pub const VELOCITY: usize = 0;
    pub const ACROSS: usize = 0x10;
    pub const UP: usize = 0x20;
    pub const ALONG: usize = 0x30;
    pub const PLACE: usize = 0x40;
    pub const GOALS: [usize; 2] = [0x50, 0x60];
    pub const DRAWN: usize = 0x70;
    pub const FELL: usize = 0x80;
    pub const TIME: usize = 0x84;
    pub const KIND: [usize; 2] = [0x88, 0x8A];
    pub const MET: usize = 0x8C;
    pub const STATE: usize = 0x8E;
    pub const JUMP: usize = 0x90;
    pub const JUMPED: usize = 0x94;
    pub const AGE: usize = 0x9C;
    pub const TRAITS: usize = 0xA0;
}

/// [`has::MET`]'s bits.
const ON_EDGE: u32 = 1;
const MET_BODY: u32 = 2;

/// `a` over a length of `v`, or 0 without a length.
#[inline(always)]
fn over_length<L: Lanes>(o: &mut L, a: L::V, v: L::V) -> L::V {
    let square = dot(o, v, v);
    let long = length(o, square);
    let some = L::gt_spu(long, L::dup(0));
    let y = over(o, a, L::sel(some, long, L::dup(ONE)));
    L::and(y, some)
}

/// `v` one long, or 0.
#[inline(always)]
fn unit<L: Lanes>(o: &mut L, v: L::V) -> L::V {
    let y = over_length(o, L::dup(ONE), v);
    o.fm(v, y)
}

#[inline(always)]
fn yzx<L: Lanes>(v: L::V) -> L::V {
    let [x, y, z, w] = L::w(v);
    L::v([y, z, x, w])
}

/// `a x b`; its last word means nothing.
#[inline(always)]
fn cross<L: Lanes>(o: &mut L, a: L::V, b: L::V) -> L::V {
    let zxy = |v: L::V| {
        let [x, y, z, _] = L::w(v);
        L::v([z, x, y, 0])
    };
    let less = o.fm(zxy(a), yzx::<L>(b));
    let v = fms(o, yzx::<L>(a), zxy(b), less);
    L::and(v, L::v(NO_W))
}

/// `v` by three rows, in the order the program adds them.
#[inline(always)]
fn turn<L: Lanes>(o: &mut L, v: L::V, m: [L::V; 3]) -> L::V {
    let r = o.fm(m[1], splat::<1, L>(v));
    let r = o.fma(m[0], splat::<0, L>(v), r);
    o.fma(m[2], splat::<2, L>(v), r)
}

/// `p` as a box of four rows has it, and whether that is in it.
#[inline(always)]
fn in_box<L: Lanes>(o: &mut L, ls: &Ls, at: u32, p: L::V) -> bool {
    let row = |i: u32| L::v(ls.q(at + 16 * i).0);
    let away = o.fs(p, row(3));
    let v = turn(o, away, [row(0), row(1), row(2)]);
    let out = L::or(L::gt_spu(v, L::dup(ONE)), L::gt_spu(L::dup(ONE | SIGN), v));
    L::w(out)[..3] == [0; 3]
}

/// The turn by `angle` round `axis`. It has the sine and cosine as they are, so an axis that isn't one
/// long doesn't quite turn.
#[inline(always)]
fn about<L: Lanes>(o: &mut L, axis: L::V, angle: L::V) -> [L::V; 3] {
    let (s, c) = sin_cos(o, angle);
    let (s, c) = (splat::<0, L>(s), splat::<0, L>(c));
    let [x, y, z, _] = L::w(axis);
    let rest = o.fs(L::dup(ONE), c);
    // Squares: x x, y y, z z. Products: x y, y z, x z.
    let squares = o.fm(axis, axis);
    let products = o.fm(L::v([x, y, x, 0]), L::v([y, z, z, 0]));
    let main = o.fnms(squares, c, c);
    let [xx, yy, zz, _] = L::w(o.fa(squares, main));
    let products = o.fm(products, rest);
    // By the axis's z, x and y.
    let sines = o.fm(L::v([z, x, y, 0]), s);
    let more = L::w(o.fa(products, sines));
    let less = L::w(o.fs(products, sines));
    [
        L::v([xx, more[0], less[2], 0]),
        L::v([less[0], yy, more[1], 0]),
        L::v([more[2], less[1], zz, 0]),
    ]
}

/// `x` to the power of `y`, as the program has it. Bit by bit, so on the exact ops alone.
fn power(f: Fpu, x: u32, y: u32) -> u32 {
    const EXPONENT: u32 = 0x7F80_0000;
    let long = x & !SIGN;
    let part = long & !EXPONENT | HALF;
    // From 0.7 to 1.4.
    let small = fcgt(0x3F35_04F3, part) != 0;
    let part = if small { f.fa(part, part) } else { part };
    let whole = (long >> 23).wrapping_sub(if small { 127 } else { 126 });
    let (above, below) = (f.fs(part, ONE), f.fa(part, ONE));
    let guess = fi(below, frest(below));
    let near = f.fm(above, guess);
    let s = f.fma(f.fnms(below, guess, ABOVE_ONE), near, near);
    let s2 = f.fm(s, s);
    let r = f.fma(s2, 0x3E99_0214, 0x3ECC_AE10);
    let r = f.fma(r, s2, 0x3F2A_AABF);
    let r = f.fm(s, f.fms(r, s2, above));
    let most = f.fma(above, 0x3FB8_AA3A, from_int(whole));
    let log = f.fa(most, f.fma(above, 0x32A5_705F, f.fm(r, 0x3FB8_AA3B)));
    let log = if fcgt(long, 0) == 0 { !0 } else { log };

    let power = f.fm(y, log);
    let up = if power >> 31 != 0 { 0 } else { 0x3F7F_FFFF };
    let whole = to_int(f.fa(power, up), 0);
    let part = f.fm(f.fs(from_int(whole), power), 0x3F31_7217);
    let scale = whole.wrapping_add(126).wrapping_shl(23);
    let scale = f.fa(scale, scale);
    let (p2, low) = (f.fm(part, part), f.fma(part, 0xB914_2E40, 0x3AAE_4F6F));
    let high = f.fma(part, 0xBE2A_AA4F, 0x3EFF_FFFD);
    let low = f.fma(part, low, 0xBC08_026D);
    let high = f.fma(part, high, 0xBF80_0000);
    let low = f.fma(part, low, 0x3D2A_A0E5);
    let high = f.fma(part, high, ONE);
    let r = f.fm(f.fma(f.fm(p2, p2), low, high), scale);
    let r = if fcgt(power, 0x4300_FFFF) != 0 {
        0x7FFF_FFFF
    } else {
        r
    };
    let r = if fcgt(0xC2FC_0000, power) != 0 { 0 } else { r };
    let odd = to_uint(y & !SIGN, 0) & 1 != 0;
    if fcgt(x & !SIGN, 0) == 0 {
        0
    } else if odd && fcgt(0, x) != 0 {
        r | SIGN
    } else {
        r
    }
}

/// From 0 to 1, how a creature's traits have grown.
fn growth(f: Fpu, ls: &Ls, traits: u32, age: u32) -> u32 {
    let start = ls.w(traits + 0xC);
    let done = words::<Fpu>(over(
        &mut { f },
        [f.fs(age, start); 4],
        [f.fs(ls.w(traits + 0x1C), start); 4],
    ))[0];
    let done = if fcgt(ONE, done) == 0 {
        ONE
    } else if fcgt(0, done) != 0 {
        0
    } else {
        done
    };
    power(f, done, ls.w(traits + 0x48))
}

/// The creature's top speed, turning and will, a step nearer to what its age has them be.
fn grow_up(f: Fpu, ls: &Ls, swarm: &Swarm, it: &mut Creature) {
    let traits = swarm.traits;
    let age = it.w(has::AGE);
    let new = ls.w(swarm.at + is::GROWN) == 0
        && ls.w(swarm.at + is::STOPS) == 0
        && fcgt(ls.w(traits + 0x2C), age) != 0;
    let goal: [u32; 3] = if new {
        [0, 4, 8].map(|i| ls.w(traits + 0x20 + i))
    } else {
        let part = growth(f, ls, traits, age);
        let less = f.fs(ONE, part);
        [0, 4, 8].map(|i| {
            let from = f.fm(less, ls.w(traits + i));
            f.fma(part, ls.w(traits + 0x10 + i), from)
        })
    };
    for (i, goal) in goal.into_iter().enumerate() {
        let at = has::TRAITS + 4 * i;
        let now = it.w(at);
        let speeds = traits + 0x30 + 8 * i as u32;
        let next = if fcgt(goal, now) != 0 {
            let next = f.fma(swarm.step, ls.w(speeds), now);
            if fcgt(goal, next) != 0 { next } else { goal }
        } else {
            let next = f.fnms(ls.w(speeds + 4), swarm.step, now);
            if fcgt(next, goal) != 0 { next } else { goal }
        };
        it.set_w(at, next);
    }
}

/// How the others the creature sees pull it: apart from them, to their middle and along with them.
#[inline(always)]
fn flock<L: Lanes>(o: &mut L, ls: &Ls, swarm: &Swarm, place: L::V) -> L::V {
    let c = |at: u32| L::dup(ls.w(swarm.at + at));
    let (sees, near, near_part) = (c(is::SEES), c(is::NEAR), c(is::NEAR_PART));
    let zero = L::dup(0);
    let (mut places, mut ways, mut apart, mut n) = (zero, zero, zero, 0);
    for i in 0..SWARM_CREATURES {
        let other = swarm.creatures + CREATURE * i;
        if half(ls, other + has::STATE as u32) != 3 {
            continue;
        }
        let at = L::v(ls.q(other + has::PLACE as u32).0);
        let away = o.fs(at, place);
        let square = dot(o, away, away);
        if !gt::<L>(sees, square) {
            continue;
        }
        let part = L::sel(L::gt_spu(near, square), near_part, L::dup(ONE));
        places = o.fa(places, at);
        ways = o.fa(ways, L::v(ls.q(other).0));
        let least = o.fa(square, L::dup(THOUSANDTH));
        let push = over(o, L::dup(ONE | SIGN), least);
        let push = o.fm(away, push);
        apart = o.fma(push, part, apart);
        n += 1;
    }
    let one = if n == 0 {
        L::dup(ONE)
    } else {
        over(o, L::dup(ONE), L::dup(from_uint(n)))
    };
    let middle = fms(o, places, one, place);
    let alike = o.fm(one, c(is::ALIKE));
    let pull = o.fma(middle, c(is::TOGETHER), zero);
    let pull = o.fma(ways, alike, pull);
    o.fma(apart, c(is::APART), pull)
}

/// To where the creature wants to go: its second goal, or its first when that isn't the same way.
#[inline(always)]
fn to_goal<L: Lanes>(o: &mut L, it: &Creature, place: L::V) -> L::V {
    let [first, second] = map!(has::GOALS, |at| {
        let away = o.fs(L::v(it.q(at)), place);
        unit(o, away)
    });
    let same = dot(o, first, second);
    let way = if gt::<L>(same, L::dup(AHEAD)) {
        second
    } else {
        first
    };
    o.fm(way, L::dup(it.w(has::TRAITS + 8)))
}

/// The place nearest to `p` on the line `long` from `a` the way `way`.
#[inline(always)]
fn nearest<L: Lanes>(o: &mut L, p: L::V, a: L::V, way: L::V, long: L::V) -> L::V {
    let end = o.fma(way, long, a);
    let from = o.fs(p, a);
    let along = dot(o, from, way);
    let past = o.fs(p, end);
    let past = dot(o, past, way);
    if gt::<L>(past, L::dup(0)) {
        end
    } else if gt::<L>(L::dup(0), along) {
        a
    } else {
        o.fma(way, along, a)
    }
}

/// How the ground's border pushes the creature.
#[inline(always)]
fn from_border<L: Lanes>(o: &mut L, ls: &Ls, swarm: &Swarm, p: L::V) -> L::V {
    let size = L::dup(ls.w(swarm.at + is::BORDER_SIZE));
    let much = L::dup(ls.w(swarm.at + is::FROM_BORDER));
    let reach = o.fm(size, size);
    let (mut push, mut n) = (L::dup(0), L::dup(0));
    for i in 0..swarm.corners.1 {
        let corner = swarm.corners.0 + CORNER * i;
        let [a, way, out] = [0, 16, 32].map(|k| ls.q(corner + k).0);
        // Not between two faces.
        if fcgt(out[3], TINY) == 0 {
            continue;
        }
        let (a, long) = (L::v(a), L::dup(way[3]));
        let way = L::v(way);
        let away = o.fs(p, a);
        let square = dot(o, away, away);
        let most = o.fma(long, long, reach);
        if !gt::<L>(most, square) {
            continue;
        }
        n = o.fa(n, L::dup(ONE));
        let at = nearest(o, p, a, way, long);
        let away = o.fs(p, at);
        let square = dot(o, away, away);
        let far = over(o, square, reach);
        let near = if gt::<L>(L::dup(ONE), far) {
            o.fs(L::dup(ONE), far)
        } else {
            L::dup(0)
        };
        let near = o.fm(near, much);
        push = o.fma(L::v(out), near, push);
    }
    if !gt::<L>(n, L::dup(0)) {
        return L::dup(0);
    }
    let one = over(o, L::dup(ONE), n);
    L::and(o.fm(one, push), L::v(NO_W))
}

/// How the bodies the creature is in push it, and whether there are any.
#[inline(always)]
fn from_bodies<L: Lanes>(
    o: &mut L,
    ls: &Ls,
    swarm: &Swarm,
    place: L::V,
    velocity: L::V,
) -> (L::V, bool) {
    let zero = L::dup(0);
    let (mut push, mut met) = (zero, false);
    for i in 0..swarm.bodies.1 {
        let body = swarm.bodies.0 + BODY * i;
        let number = |at: u32| L::dup(ls.w(body + at));
        let (kind, mode) = (half(ls, body + 0x4A), half(ls, body + 0x48));
        let size = number(0x34);
        let reach = o.fm(size, size);
        let from = o.fs(place, L::v(ls.q(body).0));
        let axis = L::v(ls.q(body + 0x20).0);
        // From the ball's middle, the line, or the plane.
        let (away, square) = match kind {
            0 => (from, dot(o, from, from)),
            1 => {
                let along = dot(o, from, axis);
                let at = o.fma(axis, along, L::v(ls.q(body).0));
                let away = o.fs(place, at);
                (away, dot(o, away, away))
            }
            2 => {
                let along = dot(o, from, axis);
                let away = o.fm(axis, along);
                (axis, dot(o, away, away))
            }
            _ => continue,
        };
        if !gt::<L>(reach, square) {
            continue;
        }
        let way = if kind == 2 {
            away
        } else {
            let way = unit(o, away);
            if mode == 1 || (mode == 2 && kind == 1) {
                // Past it, and half out.
                let into = dot(o, velocity, way);
                let past = o.fnms(way, into, velocity);
                let past = o.fma(way, L::dup(HALF), past);
                if mode == 1 {
                    unit(o, past)
                } else {
                    let y = over_length(o, L::dup(ONE), past);
                    let more = fms(o, past, y, way);
                    let part = over(o, square, reach);
                    let part = o.fm(part, L::dup(QUARTER));
                    o.fma(more, part, way)
                }
            } else {
                way
            }
        };
        let way = L::and(way, L::v(NO_W));
        let inner = number(0x30);
        let inner = o.fm(inner, inner);
        let wide = fms(o, size, size, inner);
        let part = o.fs(square, inner);
        let part = over(o, part, wide);
        let part = if gt::<L>(part, L::dup(ONE)) {
            L::dup(ONE)
        } else {
            part
        };
        let part = if gt::<L>(part, zero) { part } else { zero };
        let outer = o.fm(part, number(0x3C));
        let rest = o.fs(L::dup(ONE), part);
        let much = o.fma(rest, number(0x38), outer);
        push = o.fma(way, much, push);
        met = true;
    }
    (push, met)
}

/// The place on the ground under or over the creature.
struct Ground<V> {
    place: V,
    up: W,
    kind: [u32; 2],
}

/// How far along `down` a face's plane is, from `from` on it to `p`.
#[inline(always)]
fn to_face<L: Lanes>(o: &mut L, p: L::V, from: L::V, normal: L::V) -> L::V {
    let down = L::v([0, ONE | SIGN, 0, 0]);
    let slope = dot(o, normal, down);
    let away = o.fs(p, from);
    let far = dot(o, away, normal);
    let far = over(o, far, slope);
    let far = L::xor(L::flush(far), L::dup(SIGN));
    o.fma(far, down, p)
}

/// Whether `at` is in the face of `n` corners at `corners`.
#[inline(always)]
fn in_face<L: Lanes>(o: &mut L, ls: &Ls, corners: u32, n: u32, at: L::V) -> bool {
    for i in 0..n {
        let corner = corners + CORNER * i;
        let away = o.fs(at, L::v(ls.q(corner).0));
        let out = dot(o, away, L::v(ls.q(corner + 32).0));
        if gt::<L>(L::dup(0), out) {
            let square = dot(o, away, away);
            let least = o.fm(square, L::dup(TINY));
            let out = o.fm(out, out);
            if gt::<L>(out, least) {
                return false;
            }
        }
    }
    true
}

/// The ground's nearest face over or under `p`; or the nearest place on a face's side.
#[inline(always)]
fn ground<L: Lanes>(o: &mut L, ls: &Ls, swarm: &Swarm, p: L::V) -> Ground<L::V> {
    let mut best = Ground {
        place: p,
        up: UP,
        kind: [0; 2],
    };
    let (faces, n) = swarm.faces;
    // Each face with its normal and where its corners are.
    let mut corners = swarm.corners.0;
    let each = (0..n).map(move |i| {
        let face = faces + FACE * i;
        let from = corners;
        corners = corners.wrapping_add(CORNER.wrapping_mul(ls.w(face + 16)));
        (face, L::v(ls.q(face).0), from)
    });
    let kind = |face: u32| [half(ls, face + 0x16), half(ls, face + 0x14)];

    let height = splat::<1, L>(p);
    let mut far = L::dup(FARTHEST);
    for (face, normal, from) in each.clone() {
        let at = to_face(o, p, L::v(ls.q(from).0), normal);
        if !in_face(o, ls, from, ls.w(face + 16), at) {
            continue;
        }
        let above = L::flush(o.fs(splat::<1, L>(at), height));
        let long = L::sel(
            L::gt_spu(above, L::dup(0)),
            above,
            L::xor(above, L::dup(SIGN)),
        );
        if !gt::<L>(L::dup(TWO_FIFTHS), above) || !gt::<L>(far, long) {
            continue;
        }
        if gt::<L>(above, L::dup(TWO_FIFTHS | SIGN)) {
            // As it is: once one is found under it, no other is nearer.
            far = above;
            best = Ground {
                place: at,
                up: L::w(normal),
                kind: kind(face),
            };
        }
    }
    if n == 0 || gt::<L>(L::dup(FOUND), far) {
        return best;
    }

    let mut far = L::dup(FARTHEST_SQUARE);
    for (face, normal, from) in each {
        let first = L::v(ls.q(from).0);
        for i in 0..ls.w(face + 16) {
            let corner = from + CORNER * i;
            let way = ls.q(corner + 16).0;
            let at = nearest(o, p, L::v(ls.q(corner).0), L::v(way), L::dup(way[3]));
            let away = o.fs(p, at);
            let square = dot(o, away, away);
            if gt::<L>(far, square) {
                far = square;
                best = Ground {
                    place: to_face(o, at, first, normal),
                    up: L::w(normal),
                    kind: kind(face),
                };
            }
        }
    }
    best
}

/// `to` turned no more than `most` away from `from`.
#[inline(always)]
fn turned<L: Lanes>(o: &mut L, from: L::V, to: L::V, most: L::V) -> L::V {
    let from = unit(o, from);
    let square = dot(o, to, to);
    let long = length(o, square);
    let y = over(o, L::dup(ONE), long);
    let to = o.fm(to, y);
    let cos = L::flush(dot(o, from, to));
    let x = L::and(cos, L::dup(!SIGN));

    let c = L::dup;
    let x2 = o.fm(x, x);
    let a = o.fma(x, c(0xBAA5_7A2C), c(0x3BDA_90C5));
    let b = o.fma(x, c(0xBD4D_8392), c(0x3DB6_3A9E));
    let a = o.fma(a, x, c(0xBC8B_FC66));
    let b = o.fma(b, x, c(0xBE5B_BFCA));
    let x4 = o.fm(x2, x2);
    let a = o.fma(a, x, c(0x3CFD_10F8));
    let b = o.fma(b, x, c(0x3FC9_0FDA));
    let r = o.fma(a, x4, b);
    let rest = o.fs(c(ONE), x);
    let near = root(o, rest);
    let angle = if L::w(cos)[0] >> 31 != 0 {
        o.fnms(near, r, c(PI))
    } else {
        o.fm(near, r)
    };
    let angle = if gt::<L>(angle, most) { most } else { angle };

    let axis = cross(o, from, to);
    let rows = about(o, axis, angle);
    let v = turn(o, from, rows);
    let v = L::sel(L::v(NO_W), v, from);
    o.fm(v, long)
}

/// What an edge does to a creature on it.
struct Edge {
    drawn: W,
    up: W,
}

/// The creature at `p` with this up, if it is on one of the edges.
#[inline(always)]
fn on_edge<L: Lanes>(o: &mut L, f: Fpu, ls: &Ls, swarm: &Swarm, p: L::V, up: L::V) -> Option<Edge> {
    let c = |at: u32| ls.w(swarm.at + at);
    let (mut edge, mut left) = (swarm.at, c(is::EDGES));
    loop {
        left = left.checked_sub(1)?;
        if in_box(o, ls, edge, p) || in_box(o, ls, edge + 0x40, p) {
            break;
        }
        edge += 160;
    }
    let at = edge + 0x80;
    let [x, y, z, long] = ls.q(at).0;
    let axis = L::v(ls.q(at + 16).0);
    let (start, long) = (L::v([x, y, z, ONE]), L::dup(long));
    let away = o.fs(p, start);
    let along = dot(o, away, axis);
    let part = over(o, along, long);
    let middle = o.fma(axis, along, start);
    let away = o.fs(p, middle);

    // From the nearer end.
    let one = L::dup(ONE);
    let part = if !gt::<L>(one, part) || gt::<L>(L::dup(0), part) {
        L::dup(0)
    } else if gt::<L>(part, L::dup(HALF)) {
        o.fs(one, part)
    } else {
        part
    };
    let far = o.fm(part, long);
    let far = over(o, far, L::dup(c(is::EDGE_TURN)));
    let near = if !gt::<L>(one, far) {
        L::dup(0)
    } else if gt::<L>(L::dup(0), far) {
        one
    } else {
        o.fs(one, far)
    };
    let near = power(f, words::<L>(near)[0], c(is::EDGE_CURVE));
    let angle = o.fs(one, L::dup(near));
    let angle = o.fm(angle, L::dup(OVER_EDGE));
    let rows = about(o, axis, angle);
    let mut keep = inlined!(|v| {
        let r = turn(o, v, rows);
        L::sel(L::v(NO_W), r, v)
    });
    let (up, away) = (keep(up), keep(away));
    let to = o.fa(middle, away);
    Some(Edge {
        drawn: words::<L>(o.fs(to, p)),
        up: words::<L>(up),
    })
}

/// How much higher than `p` the highest of the mounds and then of the ramps it is on are.
#[inline(always)]
fn raised<L: Lanes>(o: &mut L, ls: &Ls, swarm: &Swarm, p: L::V, height: L::V) -> L::V {
    let c = |at: u32| ls.w(swarm.at + at);
    let one = L::dup(ONE);
    let here = splat::<1, L>(p);
    let raise = |o: &mut L, top: L::V, height: L::V| {
        let more = if gt::<L>(here, top) {
            L::dup(0)
        } else {
            o.fs(top, here)
        };
        o.fa(more, height)
    };

    let (size, tall) = (L::dup(c(is::MOUNDS_SIZE)), L::dup(c(is::MOUNDS_HEIGHT)));
    let mut top = L::dup(LOWEST);
    for i in 0..c(is::MOUNDS) {
        let mound = L::v(ls.q(swarm.at + MOUNDS + 16 * i).0);
        let wide = splat::<3, L>(mound);
        let away = L::and(o.fs(mound, p), L::v(NO_Y));
        let square = dot(o, away, away);
        let reach = o.fm(wide, size);
        let reach = o.fm(reach, reach);
        if !gt::<L>(reach, square) {
            continue;
        }
        let far = over(o, square, reach);
        let part = if !gt::<L>(one, far) {
            L::dup(0)
        } else if gt::<L>(L::dup(0), far) {
            one
        } else {
            let near = o.fs(one, far);
            let near2 = o.fm(near, near);
            let less = o.fm(near, L::dup(TWO | SIGN));
            let less = o.fm(less, near2);
            o.fma(near2, L::dup(THREE), less)
        };
        let much = o.fm(part, tall);
        let at = o.fma(wide, much, splat::<1, L>(mound));
        top = L::sel(L::gt_spu(at, top), at, top);
    }
    let height = raise(o, top, height);

    let mut top = L::dup(LOWEST);
    for i in 0..c(is::RAMPS) {
        let ramp = swarm.at + RAMPS + 96 * i;
        if !in_box(o, ls, ramp, p) {
            continue;
        }
        let from = L::v(ls.q(ramp + 0x30).0);
        let away = o.fs(p, from);
        let far = L::flush(dot(o, away, L::v(ls.q(ramp + 0x40).0)));
        let far = L::sel(L::gt_spu(far, L::dup(0)), far, L::xor(far, L::dup(SIGN)));
        let far = over(o, far, L::dup(ls.w(ramp + 0x54)));
        let near = o.fs(one, far);
        let at = o.fma(near, L::dup(ls.w(ramp + 0x50)), splat::<1, L>(from));
        top = L::sel(L::gt_spu(at, top), at, top);
    }
    raise(o, top, height)
}

/// What a creature's step changes.
struct Step {
    it: Creature,
    /// In the swarm: [`is::SOUGHT_CAME`] and [`is::FEARED_CAME`].
    came: Option<[u32; 2]>,
    /// It reaches the one they look for.
    reached: bool,
}

/// [`is::SOUGHT_CAME`] and [`is::FEARED_CAME`] with a creature at `place`.
#[inline(always)]
fn came<L: Lanes>(o: &mut L, ls: &Ls, swarm: &Swarm, place: L::V) -> [u32; 2] {
    let c = |at: u32| L::dup(ls.w(swarm.at + at));
    let more = o.fm(c(is::CLOSER), c(is::STEP));
    let both = [(is::SOUGHT, is::SOUGHT_CAME), (is::FEARED, is::FEARED_CAME)];
    map!(both, |(whom, sum)| {
        let away = o.fs(L::v(ls.q(swarm.at + whom).0), place);
        let square = dot(o, away, away);
        let more = L::and(more, L::gt_spu(c(is::CLOSE), square));
        words::<L>(o.fa(more, c(sum)))[0]
    })
}

/// On its way: over the ground, or in the air after a jump.
#[inline(always)]
fn walk<L: Lanes>(o: &mut L, f: Fpu, ls: &Ls, swarm: &Swarm, mut it: Creature) -> Step {
    let c = |at: u32| ls.w(swarm.at + at);
    let state = it.h(has::STATE);
    let flies = state != 3;
    let step = L::dup(swarm.step);
    let (velocity, place) = (L::v(it.q(has::VELOCITY)), L::v(it.q(has::PLACE)));
    let (one, no_y) = (L::dup(ONE), L::v(NO_Y));

    // Where it wants to go, and the bodies in its way.
    let (mut velocity, met) = if flies {
        let (push, met) = from_bodies(o, ls, swarm, place, velocity);
        let before = dot(o, velocity, velocity);
        let long = root(o, before);
        let v = o.fa(velocity, push);
        let border = from_border(o, ls, swarm, place);
        let v = o.fma(border, step, v);
        let v = L::and(v, no_y);
        let same = over_length(o, long, v);
        (o.fm(v, same), met)
    } else {
        count_down(f, swarm.step, &mut it);
        let pull = flock(o, ls, swarm, place);
        let goal = to_goal(o, &it, place);
        let pull = o.fa(pull, goal);
        let border = from_border(o, ls, swarm, place);
        let pull = o.fa(pull, border);
        let v = o.fma(pull, step, velocity);
        let (push, met) = from_bodies(o, ls, swarm, place, v);
        (o.fa(v, L::and(push, no_y)), met)
    };
    if met {
        it.set_h(has::MET, it.h(has::MET) | MET_BODY);
    }
    let quick = if met { FIVE } else { ONE };
    let rate = o.fm(L::dup(quick), L::dup(it.w(has::TRAITS + 4)));
    let rate = o.fm(rate, step);
    velocity = turned(o, L::v(it.q(has::VELOCITY)), velocity, rate);
    if !flies {
        let rested = fcgt(it.w(has::TIME), 0) != 0;
        let most = L::dup(if rested {
            c(is::TOP_RESTED)
        } else {
            it.w(has::TRAITS)
        });
        let square = dot(o, velocity, velocity);
        let long = root(o, square);
        let least = L::sel(L::gt_spu(most, long), long, most);
        let part = over(o, least, long);
        velocity = L::and(o.fm(part, velocity), no_y);
    }
    let next = o.fma(step, velocity, place);
    let under = ground(o, ls, swarm, next);
    for (at, kind) in has::KIND.into_iter().zip(under.kind) {
        it.set_h(at, kind);
    }
    let next = L::sel(L::v(NO_W), under.place, one);
    let mut up = L::v(under.up);
    if let Some(edge) = on_edge(o, f, ls, swarm, next, up) {
        it.set_h(has::MET, it.h(has::MET) | ON_EDGE);
        it.set_q(has::DRAWN, edge.drawn);
        up = L::v(edge.up);
    }
    if flies {
        fall(f, ls, swarm, &mut it);
    }
    let height = raised(o, ls, swarm, next, L::dup(it.w(has::DRAWN + 4)));
    it.set_w(has::DRAWN + 4, words::<L>(height)[0]);

    if flies {
        // Along the way it is drawn to go, but less steep.
        let way = o.fa(next, L::v(it.q(has::DRAWN)));
        let way = o.fs(way, place);
        let steep = o.fs(splat::<1, L>(way), L::dup(FIFTH));
        let steep = if gt::<L>(L::dup(0), steep) {
            L::dup(0)
        } else {
            o.fm(steep, L::dup(THREE_FIFTHS))
        };
        let way = L::sel(L::v([0, !0, 0, 0]), steep, way);
        let along = unit(o, L::and(way, L::v(NO_W)));
        let up = L::v(UP);
        let same = dot(o, up, along);
        let up = L::sel(beyond::<L>(same), yzx::<L>(up), up);
        let across = cross(o, up, along);
        let across = unit(o, across);
        it.set_q(has::ALONG, words::<L>(along));
        it.set_q(has::ACROSS, words::<L>(across));
        it.set_q(has::UP, words::<L>(cross(o, along, across)));
    } else {
        stand(o, &mut it, up, velocity);
    }
    it.set_q(has::VELOCITY, words::<L>(velocity));
    it.set_q(has::PLACE, words::<L>(next));

    let mut reached = false;
    if flies {
        if state == 5 && in_box(o, ls, swarm.at + is::BOX, next) {
            it.set_h(has::STATE, 6);
        }
        if fcgt(it.w(has::JUMPED), 0) == 0 {
            it.set_h(has::STATE, 3);
        }
        it.set_w(has::TIME, c(is::REST));
    } else {
        let away = o.fs(L::v(ls.q(swarm.at + is::SOUGHT).0), next);
        let square = dot(o, away, away);
        if c(is::STOPS) == 1 {
            if gt::<L>(L::dup(FOUR), square) {
                it.set_h(has::STATE, 7);
            }
        } else {
            let speed = dot(o, away, velocity);
            reached = gt::<L>(speed, L::dup(c(is::REACH_SPEED)))
                && gt::<L>(L::dup(c(is::REACH_TO)), square)
                && gt::<L>(square, L::dup(c(is::REACH_FROM)))
                && it.h(has::MET) & ON_EDGE == 0;
        }
    }
    Step {
        came: Some(came(o, ls, swarm, next)),
        it,
        reached,
    }
}

/// Where a cosine says two directions are the same or opposite.
#[inline(always)]
fn beyond<L: Lanes>(cos: L::V) -> L::V {
    L::gt_spu(L::and(cos, L::dup(!SIGN)), L::dup(PARALLEL))
}

/// The creature's axes on the ground, from its up and the way it goes.
#[inline(always)]
fn stand<L: Lanes>(o: &mut L, it: &mut Creature, up: L::V, velocity: L::V) {
    let along = unit(o, velocity);
    let same = dot(o, up, along);
    let along = L::sel(beyond::<L>(same), yzx::<L>(along), along);
    let across = cross(o, up, along);
    let across = unit(o, across);
    it.set_q(has::ACROSS, words::<L>(across));
    it.set_q(has::UP, words::<L>(L::and(up, L::v(NO_W))));
    it.set_q(has::ALONG, words::<L>(cross(o, across, up)));
}

/// The jump's height, until it is over.
fn fall(f: Fpu, ls: &Ls, swarm: &Swarm, it: &mut Creature) {
    let speed = f.fma(ls.w(swarm.at + is::FALLS), swarm.step, it.w(has::JUMP));
    let height = f.fma(speed, swarm.step, it.w(has::JUMPED));
    let over = fcgt(TINY, height) != 0;
    let (speed, height) = if over { (0, 0) } else { (speed, height) };
    it.set_w(has::JUMP, speed);
    it.set_w(has::JUMPED, height);
    it.set_w(has::DRAWN + 4, f.fa(height, it.w(has::DRAWN + 4)));
}

/// The creature's time a step on, no less than 0.
fn count_down(f: Fpu, step: u32, it: &mut Creature) -> u32 {
    let time = f.fs(it.w(has::TIME), step);
    let time = if fcgt(0, time) != 0 { 0 } else { time };
    it.set_w(has::TIME, time);
    time
}

/// Waiting to go: straight on over the ground.
#[inline(always)]
fn wait<L: Lanes>(o: &mut L, f: Fpu, ls: &Ls, swarm: &Swarm, mut it: Creature) -> Step {
    let time = count_down(f, swarm.step, &mut it);
    it.set_h(has::STATE, if fcgt(time, THOUSANDTH) != 0 { 2 } else { 3 });
    let velocity = L::v(it.q(has::VELOCITY));
    let next = o.fma(L::dup(swarm.step), velocity, L::v(it.q(has::PLACE)));
    let under = ground(o, ls, swarm, next);
    for (at, kind) in has::KIND.into_iter().zip(under.kind) {
        it.set_h(at, kind);
    }
    let next = L::sel(L::v(NO_W), under.place, L::dup(ONE));
    let height = raised(o, ls, swarm, next, L::dup(it.w(has::DRAWN + 4)));
    it.set_w(has::DRAWN + 4, words::<L>(height)[0]);
    stand(o, &mut it, L::v(under.up), velocity);
    it.set_q(has::PLACE, words::<L>(next));
    Step {
        it,
        came: None,
        reached: false,
    }
}

/// Falling.
fn drop(f: Fpu, ls: &Ls, swarm: &Swarm, mut it: Creature) -> Step {
    let (step, traits) = (swarm.step, swarm.traits);
    let velocity = it.q(has::VELOCITY);
    let place = f.fma4([step; 4], velocity, it.q(has::PLACE));
    it.set_q(has::PLACE, place);
    let far = f.fma(ls.w(traits + 0x60), HALF | SIGN, it.w(has::FELL));
    let much = f.fma(far, QUARTER, ONE);
    let by = f.fm(step, ls.w(traits + 0x5C));
    let time = count_down(f, step, &mut it);
    it.set_q(
        has::VELOCITY,
        [
            f.fm(velocity[0], DRAG),
            f.fnms(much, by, velocity[1]),
            f.fm(velocity[2], DRAG),
            velocity[3],
        ],
    );
    if fcgt(TINY, time) != 0 {
        it.set_h(has::STATE, 6);
    }
    Step {
        it,
        came: None,
        reached: false,
    }
}

/// A creature's step.
fn creature(ls: &Ls, f: Fpu, swarm: &Swarm, at: u32) -> Step {
    let mut it = Creature::load(ls, at);
    grow_up(f, ls, swarm, &mut it);
    it.set_h(has::MET, 0);
    it.set_q(has::DRAWN, [0; 4]);
    let state = it.h(has::STATE);
    match state {
        2 => return run!(f, |o| wait(o, f, ls, swarm, it), else wait_exact(ls, f, swarm, it)),
        3..=5 => return run!(f, |o| walk(o, f, ls, swarm, it), else walk_exact(ls, f, swarm, it)),
        8 => return drop(f, ls, swarm, it),
        0 => it.set_q(has::PLACE, ls.q(swarm.at + is::START).0),
        1 => it.set_h(has::STATE, 2),
        _ => {}
    }
    Step {
        it,
        came: None,
        reached: false,
    }
}

#[cold]
#[inline(never)]
fn walk_exact(ls: &Ls, f: Fpu, swarm: &Swarm, it: Creature) -> Step {
    walk(&mut { f }, f, ls, swarm, it)
}

#[cold]
#[inline(never)]
fn wait_exact(ls: &Ls, f: Fpu, swarm: &Swarm, it: Creature) -> Step {
    wait(&mut { f }, f, ls, swarm, it)
}

/// The ball with `p` in it as well.
#[inline(always)]
fn wider<L: Lanes>(o: &mut L, ball: L::V, p: L::V) -> L::V {
    let size = splat::<3, L>(ball);
    let away = o.fs(p, ball);
    let square = dot(o, away, away);
    let reach = o.fm(size, size);
    if !gt::<L>(square, reach) {
        return ball;
    }
    let way = over_length(o, L::dup(ONE), away);
    let way = o.fm(away, way);
    let long = root(o, square);
    let wide = o.fa(size, long);
    let wide = o.fa(wide, L::dup(TENTH));
    let wide = o.fm(wide, L::dup(HALF));
    // From its other side to a little past `p`.
    let back = o.fma(way, L::xor(size, L::dup(SIGN)), ball);
    let past = o.fma(way, L::dup(TENTH), p);
    let middle = o.fa(past, back);
    let middle = o.fm(middle, L::dup(HALF));
    L::sel(L::v(NO_W), middle, wide)
}

/// A step of all of a swarm's creatures, which are at `swarm.creatures`.
fn step(ls: &mut Ls, f: Fpu, swarm: &Swarm) {
    let first = ls.q(swarm.creatures + has::PLACE as u32).0;
    let mut ball = [first[0], first[1], first[2], ONE];
    let mut places = [0; 4];
    for i in 0..SWARM_CREATURES {
        let at = swarm.creatures + CREATURE * i;
        let done = creature(ls, f, swarm, at);
        done.it.store(ls, at);
        if let Some([sought, feared]) = done.came {
            ls.set_w(swarm.at + is::SOUGHT_CAME, sought);
            ls.set_w(swarm.at + is::FEARED_CAME, feared);
        }
        if done.reached {
            let word = swarm.at + is::REACHED + 4 * (i / 32);
            ls.set_w(word, ls.w(word) | 1 << (i % 32));
        }
        let place = done.it.q(has::PLACE);
        let sought = ls.q(swarm.at + is::SOUGHT).0;
        let reach = ls.w(swarm.at + is::REACH_TO);
        let (all, close, next) = run!(f, |o| gather(o, [places, place, sought, ball], reach));
        places = all;
        if close {
            let n = swarm.at + is::CLOSE_ONES;
            ls.set_w(n, ls.w(n).wrapping_add(1));
        }
        if fcgt(next[3], HUNDRED) == 0 {
            ball = next;
        }
    }
    ls.set_q(swarm.at + is::BALL, Q(ball));
    ls.set_q(swarm.at + is::PLACES, Q(places));
}

/// The sum of the places with one more, whether that one is close to the sought, and the ball with it.
#[inline(always)]
fn gather<L: Lanes>(o: &mut L, [places, p, sought, ball]: [W; 4], reach: u32) -> (W, bool, W) {
    let p = L::v(p);
    let all = o.fa(L::v(places), p);
    let away = o.fs(p, L::v(sought));
    let square = dot(o, away, away);
    let reach = o.fm(L::dup(reach), L::dup(THREE_HALVES));
    let next = wider(o, L::v(ball), p);
    (words::<L>(all), gt::<L>(reach, square), words::<L>(next))
}

/// The program.
pub fn run(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, call: &Call) {
    let tag = call.tag;
    let move_all = |ls: &Ls, mfc: &mut dyn LockMfc, at: u32, ea: u32, size: u32, c: u32| {
        transfer(ls, mfc, at, ea, size, tag, c);
        mfc.wait_all(1 << tag);
    };
    let most = call.size / SWARM;
    let (mut from, mut left) = (call.swarms, call.count);
    while left != 0 && most != 0 {
        let n = left.min(most);
        let size = n * SWARM;
        let after = call.room + size;
        move_all(ls, mfc, call.room, from, size, cmd::GET);
        // The ground stays for the swarms after that bring none.
        let (mut corners, mut faces, mut bodies) = (0, 0, 0);
        for at in (call.room..after).step_by(SWARM as usize) {
            ls.set_w(at + is::CLOSE_ONES, 0);
            let [corner_count, face_count, body_count] =
                [is::CORNERS, is::FACES, is::BODIES].map(|i| ls.w(at + i));
            if ls.w(at + is::HAS_GROUND) != 0 {
                corners = after;
                faces = corners.wrapping_add(corner_count.wrapping_mul(CORNER));
                bodies = faces.wrapping_add(face_count.wrapping_mul(FACE));
                let ea = [is::CORNERS_AT, is::FACES_AT].map(|i| ls.w(at + i));
                move_all(ls, mfc, corners, ea[0], faces - corners, cmd::GET);
                move_all(ls, mfc, faces, ea[1], bodies - faces, cmd::GET);
                for i in 0..body_count {
                    let ea = ls.w(at + is::BODIES_AT + 4 * i);
                    move_all(ls, mfc, bodies + BODY * i, ea, BODY, cmd::GET);
                }
            }
            let swarm = Swarm {
                at,
                traits: call.traits,
                creatures: bodies.wrapping_add(body_count.wrapping_mul(BODY)),
                corners: (corners, corner_count),
                faces: (faces, face_count),
                bodies: (bodies, body_count),
                step: ls.w(at + is::STEP),
            };
            for (c, then) in [(cmd::GET, true), (cmd::PUT, false)] {
                for i in 0..PARTS {
                    let ea = ls.w(at + is::CREATURES + 4 * i);
                    move_all(ls, mfc, swarm.creatures + PART * i, ea, PART, c);
                }
                if then {
                    step(ls, f, &swarm);
                }
            }
        }
        move_all(ls, mfc, call.room, from, size, cmd::PUT);
        left -= n;
        from = from.wrapping_add(size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_power_is_as_close_as_the_programs() {
        for (x, y) in [(0.25f32, 0.5f32), (0.9, 3.0), (2.0, 1.5), (1.0, 7.0)] {
            let got = f32::from_bits(power(Fpu::current(), x.to_bits(), y.to_bits()));
            assert!((got / x.powf(y) - 1.0).abs() < 1e-5, "{x} {y} {got}");
        }
        assert_eq!(power(Fpu::current(), 0, ONE), 0);
    }

    #[test]
    fn a_turn_stops_at_the_most_it_may() {
        let f = &mut Fpu::current();
        let [x, z] = [[ONE, 0, 0, 0], [0, 0, ONE, 0]];
        let far = turned(f, x, z, [QUARTER; 4]).map(f32::from_bits);
        assert!((far[0] - 0.25f32.cos()).abs() < 1e-3, "{far:?}");
        assert!((far[2] - 0.25f32.sin()).abs() < 1e-3, "{far:?}");
    }
}
