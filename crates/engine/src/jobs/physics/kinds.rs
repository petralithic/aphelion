//! What each kind of joint, and a contact, asks of the two bodies it holds: the rows the solver goes
//! through. The original has a module for each kind, brought in when an island has one (0xB2C880 to
//! 0xB32480).
//!
//! A row is a line for each body's speeds (4 quads), the push it aims at, how soft it is, and the
//! least and the most it may push. The second body's lines matter only if there is one that moves.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{Fpu, fcgt};
use perihelion_runtime::spu::ls::Ls;

use super::angles::{
    AXES, HALF, ONE, SIGN, W, about, arccos, back, beside, both, cross, dot, matrix, over,
    quaternion, root, scaled, sum3, through, unit,
};
use super::load::{BODY, RAGDOLL, byte, get_as};
use crate::jobs::fields::LockMfc;

/// A row's parts after its four lines, which start with the first body's.
const ROW: u32 = 96;
const TWIST: u32 = 0x10;
const LINE_B: u32 = 0x20;
const TWIST_B: u32 = 0x30;
const AIM: u32 = 0x40;
const SOFT: u32 = 0x44;
const LEAST: u32 = 0x4C;
const MOST: u32 = 0x50;

/// As far as a push may go either way.
const MUCH: u32 = 0x7149_F2C9;
const MUCH_BACK: u32 = MUCH | SIGN;

/// A body, as in the solver.
const LINEAR: u32 = 0x30;
const ANGULAR: u32 = 0x40;
const TURN: u32 = 0x50;
const PLACE: u32 = 0x60;
const FRICTION: u32 = 0x12C;
const SLIP: u32 = 0x130;
const BOUNCE: u32 = 0x134;
const GIVE: u32 = 0x13C;
const REACH: u32 = 0x140;
const MOVES: u32 = 0x14C;
const RAGDOLL_OF: u32 = 0x15F;

/// A joint: its two bodies, its flags, where it is on each, and the lines it turns about.
const FIRST: u32 = 0x0C;
const SECOND: u32 = 0x0E;
const FLAGS: u32 = 0x15;
const AT: u32 = 0x20;
const AT_B: u32 = 0x30;
const AXIS: u32 = 0x40;
const AXIS_B: u32 = 0x50;
const NOBODY: u32 = 0xFFFF;
/// In [`FLAGS`]: what it's held to is the world, it stops hard, and it gives back a set share.
const WORLD: u32 = 8;
const HARD: u32 = 0x40;
const SET_SHARE: u32 = 0x40;
/// A ragdoll's address of its place in the world, in the state.
const WORLD_AT: u32 = 0x90;

/// One joint or contact to write the rows of.
#[derive(Clone, Copy)]
pub struct Link {
    pub what: u32,
    pub state: u32,
    pub bodies: u32,
    /// 1 ÷ how long a step takes.
    pub per_step: u32,
    /// How much of what's wrong a step puts right, and how soft the rows are.
    pub share: u32,
    pub softness: u32,
    /// Where each row's address is.
    pub each: u32,
    /// The caller's stack. Some kinds bring a ragdoll's place in under it.
    pub stack: u32,
}

fn w(ls: &Ls, at: u32, by: u32) -> u32 {
    ls.w(at.wrapping_add(by))
}

fn set(ls: &mut Ls, at: u32, by: u32, to: u32) {
    ls.set_w(at.wrapping_add(by), to);
}

fn q(ls: &Ls, at: u32, by: u32) -> W {
    ls.q(at.wrapping_add(by)).0
}

fn set_q(ls: &mut Ls, at: u32, by: u32, to: W) {
    ls.set_q(at.wrapping_add(by), Q(to));
}

const fn minus(x: u32) -> u32 {
    x ^ SIGN
}

/// The two bodies of the link at `what`: the first, and the second if it has one.
fn pair(ls: &Ls, bodies: u32, what: u32) -> (u32, Option<u32>) {
    let n = |by| u32::from(ls.h(what.wrapping_add(by)));
    let body = |i: u32| bodies.wrapping_add(BODY.wrapping_mul(i));
    let second = Some(n(SECOND)).filter(|&i| i != NOBODY).map(body);
    (body(n(FIRST)), second)
}

/// Half of the two bodies' `by` together. A body alone counts twice.
fn between(ls: &Ls, f: Fpu, (a, b): (u32, Option<u32>), by: u32) -> u32 {
    f.fm(f.fa(w(ls, a, by), w(ls, b.unwrap_or(a), by)), HALF)
}

/// How much of what is wrong the link at `what` puts right in a step (0x9888).
pub fn share(ls: &Ls, f: Fpu, bodies: u32, what: u32) -> u32 {
    if byte(ls, what.wrapping_add(FLAGS)) & SET_SHARE != 0 {
        0x3EB3_3333
    } else {
        between(ls, f, pair(ls, bodies, what), REACH)
    }
}

/// How soft the link at `what` is (0x9838).
pub fn softness(ls: &Ls, f: Fpu, bodies: u32, what: u32) -> u32 {
    between(ls, f, pair(ls, bodies, what), GIVE)
}

/// Whether the run has room for `rows` more (0x8C48).
pub fn fits(ls: &mut Ls, state: u32, rows: u32) -> bool {
    let need = rows * ROW + 2048 + rows * 64;
    let have = u32::from(ls.h(state.wrapping_add(0x18BC))) << 10;
    if need > have {
        let at = state.wrapping_add(0x18B8);
        ls.set_w(at, ls.w(at) | 3);
    }
    need <= have
}

/// The second body, or what stands in for it.
#[derive(Clone, Copy)]
struct Other {
    body: Option<u32>,
    moves: bool,
    /// Without a second body: whether the joint is held to the world itself.
    world: bool,
    /// The rows of its turn, and where it is.
    turn: [W; 3],
    place: W,
}

impl Other {
    /// `v`, fixed to it, as it is turned.
    fn line(self, f: Fpu, v: W) -> W {
        if self.world {
            v
        } else {
            through(f, self.turn, v)
        }
    }

    /// Where the point `v`, fixed to it, is.
    fn point(self, f: Fpu, v: W) -> W {
        if self.world {
            v
        } else {
            f.fa4(through(f, self.turn, v), self.place)
        }
    }

    /// Its turn as a quaternion.
    fn turned(self, ls: &Ls, f: Fpu) -> Option<W> {
        match self.body {
            Some(b) => Some(q(ls, b, TURN)),
            None if self.world => None,
            None => Some(quaternion(f, self.turn)),
        }
    }
}

/// A joint's bodies as the kinds see them.
#[derive(Clone, Copy)]
struct Held {
    link: Link,
    a: u32,
    turn: [W; 3],
    place: W,
    other: Other,
    /// What an error is multiplied by for the push to aim at.
    pull: u32,
    share: u32,
}

impl Held {
    fn row(&self, ls: &Ls, i: u32) -> u32 {
        w(ls, self.link.each, 4 * i)
    }

    fn at(&self, ls: &Ls, by: u32) -> W {
        q(ls, self.link.what, by)
    }

    fn flags(&self, ls: &Ls) -> u32 {
        byte(ls, self.link.what.wrapping_add(FLAGS))
    }

    /// Has row `i` turn the two bodies about `line`, and aim at putting `error` right.
    fn twist(&self, ls: &mut Ls, f: Fpu, i: u32, line: W, error: u32) {
        let row = self.row(ls, i);
        set_q(ls, row, TWIST, line);
        if self.other.moves {
            set_q(ls, row, TWIST_B, back(line));
        }
        set(ls, row, AIM, f.fm(self.pull, minus(error)));
    }

    /// Rows `from` to `from` + 2 push along each axis, to put `error` right.
    fn push(&self, ls: &mut Ls, f: Fpu, from: u32, error: W) {
        for (i, axis) in (from..).zip(AXES) {
            let row = self.row(ls, i);
            set_q(ls, row, 0, axis);
            if self.other.moves {
                set_q(ls, row, LINE_B, back_only(axis));
            }
            let error = error[(i - from) as usize];
            set(ls, row, AIM, f.fm(self.pull, minus(error)));
        }
    }

    /// The first three rows: the joint's point on each body stays together. Says how far apart they
    /// are.
    fn ball(&self, ls: &mut Ls, f: Fpu) -> W {
        let arm = through(f, self.turn, self.at(ls, AT));
        let on_b = self.at(ls, AT_B);
        let error = f.fs4(f.fa4(arm, self.place), self.other.point(f, on_b));
        self.push(ls, f, 0, error);
        arms(ls, self.link.each, TWIST, arm);
        if self.other.moves {
            let arm = self.other.line(f, on_b);
            arms(ls, self.link.each, TWIST_B, arm.map(minus));
        }
        error
    }
}

/// `axis` the other way, its zeros still zeros.
fn back_only(axis: W) -> W {
    axis.map(|x| if x == 0 { 0 } else { x ^ SIGN })
}

/// Writes how a push along each axis at the end of `arm` turns a body, at `by` in the first three
/// rows.
fn arms(ls: &mut Ls, each: u32, by: u32, [x, y, z, _]: W) {
    let lines = [
        [0, z, minus(y), 0],
        [minus(z), 0, x, 0],
        [y, minus(x), 0, 0],
    ];
    for (i, line) in (0..).zip(lines) {
        let row = w(ls, each, 4 * i);
        set_q(ls, row, by, line);
    }
}

/// How each kind starts: how many rows get the joint's softness, and where the original's stack has
/// the ragdoll's place, for those that bring it in.
const fn start(kind: u32) -> (u32, Option<u32>) {
    match kind {
        1 | 15 => (3, None),
        2 => (3, Some(448 - 0x20)),
        4 => (5, Some(528 - 0x20)),
        5 => (6, Some(672 - 0x80)),
        6 => (4, Some(512 - 0x20)),
        7 => (4, Some(656 - 0x80)),
        9 => (6, Some(432 - 0x20)),
        10 => (5, Some(368 - 0x20)),
        12 => (1, None),
        _ => (0, None),
    }
}

/// Writes the rows of `link`, which is of `kind`, and says how many. None if its body doesn't move.
pub fn rows(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, kind: u32, link: Link) -> u32 {
    let Link { what, bodies, .. } = link;
    let (a, b) = pair(ls, bodies, what);
    let (soft, room) = start(kind);
    let Link {
        share, softness, ..
    } = link;
    for i in 0..soft {
        let row = w(ls, link.each, 4 * i);
        set(ls, row, SOFT, softness);
    }
    let moves = |b: u32| w(ls, b, MOVES) & 1 != 0;
    if !moves(a) {
        return 0;
    }
    if kind == 1 {
        return contact(ls, f, link, a, b);
    }
    let mut other = Other {
        body: b,
        moves: b.is_some_and(moves),
        world: b.is_none() && byte(ls, what.wrapping_add(FLAGS)) & WORLD != 0,
        turn: [[0; 4]; 3],
        place: [0; 4],
    };
    let (turn, place) = (matrix(f, q(ls, a, TURN)), q(ls, a, PLACE));
    let mut world = [[0; 4]; 4];
    if let Some(room) = room {
        let at = link.stack.wrapping_sub(room);
        let ragdoll = RAGDOLL * byte(ls, a.wrapping_add(RAGDOLL_OF));
        let from = w(ls, link.state, ragdoll + WORLD_AT);
        get_as(ls, mfc, at, from, 64, 0);
        mfc.wait_all(1);
        world = [0, 16, 32, 48].map(|by| q(ls, at, by));
    }
    if let Some(b) = b {
        other.turn = matrix(f, q(ls, b, TURN));
        other.place = q(ls, b, PLACE);
    } else if kind == 15 {
        // A spring's other point is on the first body too.
        (other.turn, other.place) = (turn, place);
    } else {
        other.turn = [world[0], world[1], world[2]];
        other.place = world[3];
    }
    let held = Held {
        link,
        a,
        turn,
        place,
        other,
        pull: f.fm(link.per_step, share),
        share,
    };
    match kind {
        2 => {
            held.ball(ls, f);
            3
        }
        4 => {
            hinge(ls, f, &held);
            5
        }
        5 => {
            hinge(ls, f, &held);
            5 + limit(ls, f, &held, 5, &HINGE)
        }
        6 => {
            universal(ls, f, &held, false);
            4
        }
        7 => {
            universal(ls, f, &held, true);
            let first = limit(ls, f, &held, 4, &UNIVERSAL[0]);
            4 + first + limit(ls, f, &held, 4 + first, &UNIVERSAL[1])
        }
        9 => fixed(ls, f, &held),
        10 => slider(ls, f, &held),
        12 => cone(ls, f, &held),
        15 => spring(ls, f, &held),
        _ => 0,
    }
}

/// Kind 1: two bodies touch. One row keeps them from going through each other, and two more hold
/// them by friction.
fn contact(ls: &mut Ls, f: Fpu, link: Link, a: u32, b: Option<u32>) -> u32 {
    const FRICTION_AT: u32 = 0x44;
    const BOUNCE_AT: u32 = 0x48;
    const SLOW_AT: u32 = 0x4C;
    const SLIP_AT: u32 = 0x58;
    /// How deep two bodies may be in each other, and how much of the rest goes in a step.
    const LET: u32 = 0x3A03_126E;
    const OUT: u32 = 0x3F19_9999;
    let what = link.what;
    let [friction, slip, bounce] = [FRICTION, SLIP, BOUNCE].map(|by| {
        if b.is_some() {
            between(ls, f, (a, b), by)
        } else {
            w(ls, a, by)
        }
    });
    let holds = fcgt(friction, 0) != 0;
    let friction = if fcgt(0, friction) != 0 { 0 } else { friction };
    set(ls, what, FRICTION_AT, friction);
    set(ls, what, SLIP_AT, slip);
    set(ls, what, BOUNCE_AT, bounce);
    set(ls, what, SLOW_AT, 0x3E4C_CCCC);

    let normal = q(ls, what, 0x30);
    let at = q(ls, what, 0x20);
    let arm = f.fs4(at, q(ls, a, PLACE));
    let arm_b = b.map(|b| f.fs4(at, q(ls, b, PLACE)));
    let lines = |ls: &mut Ls, row: u32, along: W| {
        let twist = cross(f, arm, along);
        set_q(ls, row, 0, along);
        set_q(ls, row, TWIST, twist);
        let second = arm_b.map(|arm| [back(along), back(cross(f, arm, along))]);
        if let Some([line, twist]) = second {
            set_q(ls, row, LINE_B, line);
            set_q(ls, row, TWIST_B, twist);
        }
        ([along, twist], second)
    };
    let row = w(ls, link.each, 0);
    let (first, second) = lines(ls, row, normal);
    let deep = f.fs(w(ls, what, 0x40), LET);
    let deep = if fcgt(0, deep) != 0 { 0 } else { deep };
    set(ls, what, 0x40, deep);
    let mut aim = f.fm(f.fm(deep, OUT), link.per_step);

    // How fast they part, and the bounce that makes.
    let speed = |b: u32, [line, twist]: [W; 2]| {
        let along = dot(f, line, q(ls, b, LINEAR));
        f.fa(along, dot(f, twist, q(ls, b, ANGULAR)))
    };
    let mut parts = speed(a, first);
    if let Some((b, second)) = b.zip(second) {
        parts = f.fa(parts, speed(b, second));
    }
    if fcgt(0x3E4C_CCCC, minus(parts)) == 0 {
        let up = f.fm(parts, minus(bounce));
        if fcgt(up, aim) != 0 {
            aim = up;
        }
    }
    for (by, to) in [(LEAST, 0), (MOST, MUCH), (AIM, aim), (SOFT, LET)] {
        set(ls, row, by, to);
    }
    if !holds {
        return 1;
    }
    for (i, along) in (1..).zip(beside(f, normal)) {
        let row = w(ls, link.each, 4 * i);
        lines(ls, row, along);
        for (by, to) in [(SOFT, slip), (MOST, friction), (LEAST, minus(friction))] {
            set(ls, row, by, to);
        }
    }
    3
}

/// Kind 4: a ball joint that also turns about one line only.
fn hinge(ls: &mut Ls, f: Fpu, held: &Held) {
    held.ball(ls, f);
    let a = through(f, held.turn, held.at(ls, AXIS));
    let b = held.other.line(f, held.at(ls, AXIS_B));
    let off = cross(f, b, a);
    for (i, line) in (3..).zip(beside(f, a)) {
        held.twist(ls, f, i, line, dot(f, off, line));
    }
}

/// Kind 6: a ball joint whose two lines stay square to each other.
fn universal(ls: &mut Ls, f: Fpu, held: &Held, limited: bool) {
    held.ball(ls, f);
    let a = through(f, held.turn, held.at(ls, AXIS));
    let b = held.other.line(f, held.at(ls, AXIS_B));
    let line = cross(f, a, b);
    let line = if limited {
        unit(f, line)
    } else {
        scaled(f, line, over(f, root(f, dot(f, line, line))))
    };
    held.twist(ls, f, 3, line, dot(f, a, b));
}

/// Where a joint has what it needs for one limit: the line it turns about, which body that line is
/// fixed to (0 the other, 1 this one, or neither), the angle at rest, and the stops.
struct Limit {
    line: u32,
    whose: u32,
    rest: u32,
    stops: u32,
}

const HINGE: Limit = Limit {
    line: 0x80,
    whose: 0x94,
    rest: 0x90,
    stops: 0x60,
};

const UNIVERSAL: [Limit; 2] = [
    Limit {
        line: 0xA0,
        whose: 0xC8,
        rest: 0xC0,
        stops: 0x60,
    },
    Limit {
        line: 0xB0,
        whose: 0xC9,
        rest: 0xC4,
        stops: 0x80,
    },
];

/// Holds a joint's angle about a line within its stops, by row `i`. Says how many rows that takes.
fn limit(ls: &mut Ls, f: Fpu, held: &Held, i: u32, at: &Limit) -> u32 {
    let v = held.at(ls, at.line);
    let whose = byte(ls, held.link.what.wrapping_add(at.whose));
    let line = match whose {
        0 if held.other.world => through(f, AXES, v),
        0 => through(f, held.other.turn, v),
        1 => through(f, held.turn, v),
        _ => v,
    };
    let line = unit(f, line);
    let marks = marks(ls, f, held, v, line, whose);
    let angle = angle_about(f, line, marks);
    let angle = f.fs(angle, w(ls, held.link.what, at.rest));
    // Back to within half a turn.
    let angle = if fcgt(angle, 0x4049_0FDA) != 0 {
        f.fs(angle, 0x40C9_0FDA)
    } else if fcgt(0xC049_0FDA, angle) != 0 {
        f.fa(angle, 0x40C9_0FDA)
    } else {
        angle
    };
    let row = held.row(ls, i);
    let hard = held.flags(ls) & HARD != 0;
    if !stop(
        ls,
        f,
        held,
        row,
        held.link.what.wrapping_add(at.stops),
        angle,
        hard,
    ) {
        return 0;
    }
    set_q(ls, row, TWIST, line);
    if held.other.body.is_some() {
        set_q(ls, row, TWIST_B, back(line));
    }
    1
}

/// Two lines square to `line`, one fixed to each body, that point the same way when the joint is
/// where it was made (0x91A8). `v` is what `line` is on the body `whose`.
fn marks(ls: &Ls, f: Fpu, held: &Held, v: W, line: W, whose: u32) -> [W; 2] {
    let other = if held.other.world {
        AXES
    } else {
        held.other.turn
    };
    let mut frames = [held.turn, other];
    let whose = (whose & 1) as usize;
    let own = unit(f, through(f, frames[whose], v));
    let along = dot(f, own, line);
    let mut marks = [AXES[1]; 2];
    // Unless the two are the same line, turn the body so that they are.
    let same = if fcgt(0, along) == 0 {
        fcgt(0x3F7F_F972, along) == 0
    } else {
        fcgt(along, 0xBF7F_F972) == 0
    };
    if !same {
        let angle = arccos(f, clamped(along));
        let by = about(f, unit(f, cross(f, own, line)), angle);
        let turn = match (whose, held.other.body) {
            (0, _) => q(ls, held.a, TURN),
            (_, Some(b)) => q(ls, b, TURN),
            _ => [0, 0, 0, ONE],
        };
        frames[whose] = matrix(f, turn).map(|row| through(f, by, row));
    }
    // The first of the bodies' axes that is well off the line on both, and points one way.
    let off = |axis: W| {
        let x = dot(f, axis, line);
        if fcgt(0, x) == 0 {
            fcgt(x, 0x3F13_CD3A) == 0
        } else {
            fcgt(0xBF13_CD3A, x) == 0
        }
    };
    for (a, b) in frames[0].into_iter().zip(frames[1]) {
        if off(a) && off(b) {
            marks = [a, b];
            if fcgt(dot(f, b, a), 0) != 0 {
                break;
            }
        }
    }
    marks.map(|mark| unit(f, f.fnms4(line, [dot(f, mark, line); 4], mark)))
}

/// `x`, from -1 to 1.
fn clamped(x: u32) -> u32 {
    let x = if fcgt(0xBF80_0000, x) != 0 {
        0xBF80_0000
    } else {
        x
    };
    if fcgt(x, ONE) != 0 { ONE } else { x }
}

/// The angle from one mark to the other about `line`.
fn angle_about(f: Fpu, line: W, [a, b]: [W; 2]) -> u32 {
    let angle = arccos(f, clamped(dot(f, a, b)));
    if fcgt(0, dot(f, cross(f, b, a), line)) != 0 {
        minus(angle)
    } else {
        angle
    }
}

/// Sets what `row` aims at if `angle` is past one of the stops at `stops` (0x8CC8).
fn stop(ls: &mut Ls, f: Fpu, held: &Held, row: u32, stops: u32, angle: u32, hard: bool) -> bool {
    let [low, high, lowest, highest] = q(ls, stops, 0);
    let per_step = held.link.per_step;
    let past = |stop| fcgt(stop, angle) != 0;
    let beyond = |stop| fcgt(angle, stop) != 0;
    let near = if past(low) {
        Some(low)
    } else {
        Some(high).filter(|&x| beyond(x))
    };
    // A spring of this strength, damped by this much.
    let spring = |ls: &mut Ls, stop: u32, strong: u32, damped: u32| {
        let soft = over(f, f.fa(damped, strong));
        let pull = f.fm(per_step, f.fm(strong, soft));
        set(ls, row, SOFT, soft);
        set(ls, row, AIM, f.fm(pull, f.fs(stop, angle)));
    };
    let step = over(f, per_step);
    if hard {
        if let Some(stop) = near {
            spring(ls, stop, f.fm(step, ONE), 0x3D4C_CCCC);
        }
        return near.is_some();
    }
    let Some(near) = near else { return false };
    let was = w(ls, row, SOFT);
    let [strong, damped, ..] = q(ls, stops, 0x10);
    let damped = f.fm(damped, 0x3E00_0000);
    let sprung = fcgt(strong, 0) != 0 || fcgt(damped, 0) != 0;
    if sprung {
        spring(ls, near, f.fm(strong, step), damped);
    }
    let low = past(low);
    let (last, reached) = if low {
        (lowest, past(lowest))
    } else {
        (highest, beyond(highest))
    };
    if reached {
        let pull = f.fm(per_step, held.share);
        let (least, most) = if low { (0, MUCH) } else { (MUCH_BACK, 0) };
        for (by, to) in [
            (SOFT, was),
            (AIM, f.fm(pull, f.fs(last, angle))),
            (LEAST, least),
            (MOST, most),
        ] {
            set(ls, row, by, to);
        }
    }
    sprung || reached
}

/// The first three rows of a joint that doesn't turn: how far the first body has turned from how it
/// was made to be to the second.
fn no_turn(ls: &mut Ls, f: Fpu, held: &Held, line: impl Fn(W) -> W) {
    let own = q(ls, held.a, TURN);
    let turn = held
        .other
        .turned(ls, f)
        .map_or(own, |b| both(f, back(b), own));
    let off = both(f, turn, back(held.at(ls, AXIS)));
    // The original takes the first word for the cosine, not the last.
    let [cosine, x, y, z] = if fcgt(0, off[0]) != 0 { back(off) } else { off };
    let _ = cosine;
    let error = scaled(f, line([x, y, z, 0]), 0xC000_0000);
    for (i, axis) in (0..).zip(AXES) {
        let row = held.row(ls, i);
        set_q(ls, row, TWIST, back_only(axis));
        if held.other.moves {
            set_q(ls, row, TWIST_B, axis);
        }
        let error = error[i as usize];
        set(ls, row, AIM, f.fm(held.pull, minus(error)));
    }
}

/// Kind 9: the two bodies keep still to each other.
fn fixed(ls: &mut Ls, f: Fpu, held: &Held) -> u32 {
    no_turn(ls, f, held, |v| held.other.line(f, v));
    let at = through(f, held.turn, held.at(ls, AT));
    let on_b = held.other.point(f, held.at(ls, AT_B));
    held.push(ls, f, 3, f.fs4(f.fa4(at, held.place), on_b));
    6
}

/// Kind 10: one body slides along a line of the other.
fn slider(ls: &mut Ls, f: Fpu, held: &Held) -> u32 {
    let other = held.other;
    // By a ragdoll's place, the original adds the parts up in another order.
    let line = |v: W| {
        if other.body.is_some() || other.world {
            return other.line(f, v);
        }
        let [x, y, z, w] = v;
        let some = f.fma4(other.turn[2], [z; 4], f.fm4(other.turn[0], [x; 4]));
        let more = f.fma4(other.place, [w; 4], f.fm4(other.turn[1], [y; 4]));
        f.fa4(some, more)
    };
    no_turn(ls, f, held, line);
    let along = other.line(f, held.at(ls, AT));
    let apart = if other.world {
        held.place
    } else {
        f.fs4(held.place, other.place)
    };
    let error = back(f.fa4(line(held.at(ls, AT_B)), apart));
    for (i, side) in (3..).zip(beside(f, along)) {
        let row = held.row(ls, i);
        let twist = scaled(f, cross(f, apart, side), HALF);
        set_q(ls, row, 0, back(side));
        set_q(ls, row, TWIST, twist);
        if other.moves {
            set_q(ls, row, LINE_B, side);
            set_q(ls, row, TWIST_B, twist);
        }
        set(ls, row, AIM, f.fm(held.pull, minus(dot(f, error, side))));
    }
    5
}

/// Kind 12: keeps a body near a line in the world, and its own lines near others.
fn cone(ls: &mut Ls, f: Fpu, held: &Held) -> u32 {
    const REACH_AT: u32 = 0x70;
    const WHICH: u32 = 0x84;
    let [reach, strong, twist, tilt] = held.at(ls, REACH_AT);
    let per_step = held.link.per_step;
    let first = held.row(ls, 0);
    let mut count = 0;
    let mut next = || {
        count += 1;
        first.wrapping_add(ROW * (count - 1))
    };
    let at = f.fa4(through(f, held.turn, held.at(ls, AT)), held.place);
    let off = f.fs4(at, held.at(ls, AT_B));
    for side in beside(f, held.at(ls, AXIS)) {
        let side = side.map(|x| x & !SIGN);
        let far = sum3(f, f.fm4(off, side));
        let (far, way) = if fcgt(far, 0) != 0 {
            (far, ONE)
        } else {
            (if fcgt(0, far) != 0 { minus(far) } else { far }, minus(ONE))
        };
        if fcgt(far, reach) != 0 {
            let row = next();
            set_q(ls, row, 0, side);
            let aim = f.fm(per_step, f.fm(way, f.fs(reach, far)));
            set(ls, row, AIM, f.fm(aim, strong));
        }
    }
    let which = w(ls, held.link.what, WHICH);
    if which & 1 != 0 {
        let own = held.at(ls, 0x60);
        let now = through(f, held.turn, own);
        let error = cross(f, own, now);
        for side in beside(f, now) {
            let row = next();
            set_q(ls, row, TWIST, scaled(f, side, tilt));
            let aim = f.fm(per_step, minus(dot(f, error, side)));
            set(ls, row, AIM, f.fm(aim, tilt));
        }
    }
    if which & 2 != 0 {
        let [side, up] = beside(f, held.at(ls, AXIS_B));
        let now = through(f, held.turn, side);
        let row = next();
        set_q(ls, row, TWIST, scaled(f, unit(f, cross(f, now, up)), twist));
        let error = f.fs(w(ls, held.link.what, 0x80), dot(f, now, up));
        set(ls, row, AIM, f.fm(f.fm(error, per_step), twist));
    }
    count
}

/// Kind 15: a spring between two points.
fn spring(ls: &mut Ls, f: Fpu, held: &Held) -> u32 {
    let error = held.ball(ls, f);
    let per_step = held.link.per_step;
    let [strong, damped, ..] = held.at(ls, AXIS);
    let strong = f.fm(over(f, per_step), strong);
    let soft = over(f, f.fa(strong, damped));
    let pull = f.fm(per_step, f.fm(strong, soft));
    for i in 0..3 {
        let row = held.row(ls, i);
        for (by, to) in [
            (SOFT, soft),
            (AIM, f.fm(pull, minus(error[i as usize]))),
            (LEAST, MUCH_BACK),
            (MOST, MUCH),
        ] {
            set(ls, row, by, to);
        }
    }
    3
}
