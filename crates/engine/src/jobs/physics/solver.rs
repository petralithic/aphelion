//! Works one island out (the module at 0xB33000): every joint and contact becomes one or more rows,
//! each the part of a push along one line that the bodies' speeds must answer, and the rows are gone
//! through in turn, 20 times, until the pushes agree. Then the bodies move.
//!
//! The rows are too many for local store. They stay in main memory and come in eights.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{Fpu, fcgt};
use perihelion_runtime::spu::ls::Ls;

use super::angles::{HALF, ONE, SIGN, W, dot, matrix, over, over_root, root, sum3, through};
use super::kinds::{self, Link};
use super::load::{BODY, FLAGS, Heap, RAGDOLL, byte, get, get_as, put, set_byte};
use crate::jobs::fields::LockMfc;

const QUARTER: u32 = 0x3E80_0000;

/// The caller's frame here, and what is in it: where the rows go in main memory, the first link of
/// each kind, and an empty row.
pub(super) const FRAME: u32 = 0x3A0;
const PLACES: u32 = 0x20;
const HEADS: u32 = 0x30;
const EMPTY: u32 = 0x70;

const STEP: u32 = 0x1898;
const ROWS_AT: u32 = 0x18B4;
/// The bodies of the run that move, a bit each, in the state.
const MOVING: u32 = 0x40;
/// A ragdoll that is to come to rest gently.
const GENTLE: u32 = 0x20;

/// A body: how it turns (three rows), its speeds, where it is, the pushes on it, its weight, how
/// long until it rests, its number, what it is, and its scale.
const LINEAR: u32 = 0x30;
const ANGULAR: u32 = 0x40;
pub(super) const TURN: u32 = 0x50;
pub(super) const PLACE: u32 = 0x60;
const PUSH: u32 = 0x70;
const TWIST: u32 = 0x80;
const PULL: u32 = 0x90;
const LINEAR_WAS: u32 = 0xD0;
const ANGULAR_WAS: u32 = 0xE0;
const REST: u32 = 0x110;
const WAS_AT: u32 = 0x114;
const MASS: u32 = 0x120;
pub(super) const GIVE: u32 = 0x13C;
pub(super) const REACH: u32 = 0x140;
const ROUNDS: u32 = 0x144;
const NUMBER: u32 = 0x14C;
pub(super) const WHAT: u32 = 0x14E;
const SCALE: u32 = 0x158;
pub(super) const RAGDOLL_OF: u32 = 0x15F;
pub(super) const HERE: u32 = 0x169;
pub(super) const MOVED: u32 = 0x16A;
/// In [`WHAT`]: it moves, it never rests, and it rests now.
pub(super) const MOVES: u32 = 1;
const RESTLESS: u32 = 2;
const RESTS: u32 = 0x400;

/// A joint or a contact: its two bodies and its kind.
const PAIR: u32 = 0x0C;
const KIND: u32 = 0x14;
const JOINT_AT: u32 = 0x20;
const JOINT: u32 = 208;
pub(super) const NOBODY: u32 = 0xFFFF;
/// A link as it's sorted: a joint's address in main memory or a contact's here, the next of its
/// kind, the last (in the first), and a joint's two bodies.
const LINK: u32 = 16;
const KINDS: u32 = 16;

/// A row: the lines for each body's speeds, the push aimed at, its softness, and the least and the
/// most it may be.
pub(super) const ROW: u32 = 96;
pub(super) const AIM: u32 = 0x40;
pub(super) const SOFT: u32 = 0x44;
const LEAST: u32 = 0x4C;
const MOST: u32 = 0x50;
/// How many rows are here at once, and what each does to a body's speeds.
pub(super) const EIGHT: u32 = 8;
pub(super) const ANSWER: u32 = 32;
/// Where the second bodies' answers start in main memory, from the first ones' end.
const SECOND: u32 = 1024;

/// No body goes or turns faster than 60 (this is its square).
const FASTEST: u32 = 0x4561_0000;
const SIXTY: u32 = 0x4270_0000;

/// What the solver gets, in the original's order.
#[derive(Clone, Copy)]
pub struct Island {
    pub island: u32,
    pub state: u32,
    /// How many rows each kind takes, a byte each.
    pub rows: u32,
    /// The kinds' modules and their sizes.
    pub modules: u32,
    pub sizes: u32,
    pub heap: Heap,
    /// The first table of the job's functions, which also says whose turn the rows' room is.
    pub calls: u32,
}

pub(super) fn w(ls: &Ls, at: u32, by: u32) -> u32 {
    ls.w(at.wrapping_add(by))
}

pub(super) fn set(ls: &mut Ls, at: u32, by: u32, to: u32) {
    ls.set_w(at.wrapping_add(by), to);
}

pub(super) fn h(ls: &Ls, at: u32) -> u32 {
    ls.h(at).into()
}

fn set_h(ls: &mut Ls, at: u32, to: u32) {
    let word = ls.w(at & !3);
    let shift = if at & 2 == 0 { 16 } else { 0 };
    ls.set_w(at & !3, word & !(0xFFFF << shift) | (to & 0xFFFF) << shift);
}

pub(super) fn q(ls: &Ls, at: u32, by: u32) -> W {
    ls.q(at.wrapping_add(by)).0
}

pub(super) fn set_q(ls: &mut Ls, at: u32, by: u32, to: W) {
    ls.set_q(at.wrapping_add(by), Q(to));
}

fn turned(x: W, by: usize) -> W {
    std::array::from_fn(|i| x[(i + by) & 3])
}

fn rows3(ls: &Ls, at: u32) -> [W; 3] {
    [0, 16, 32].map(|by| q(ls, at, by))
}

/// The numbers of a chain's bodies, each with its node.
pub(super) fn chain(ls: &Ls, first: u32) -> Vec<u32> {
    let mut all = Vec::new();
    let mut at = first;
    while at != 0 {
        all.push(at);
        at = ls.w(at);
    }
    all
}

/// Says whether the body at `b` moves, in the state's bits.
fn mark(ls: &mut Ls, state: u32, b: u32, moving: bool) {
    let n = h(ls, b.wrapping_add(NUMBER));
    let at = state.wrapping_add(MOVING + (n >> 3));
    let bit = 1 << (n & 7);
    let was = byte(ls, at);
    set_byte(ls, at, if moving { was | bit } else { was & !bit });
}

/// Stops the body at `b`, at rest from here on.
fn rest(ls: &mut Ls, state: u32, b: u32) {
    mark(ls, state, b, true);
    for by in [LINEAR, ANGULAR] {
        set_q(ls, b, by, [0; 4]);
    }
    let what = h(ls, b.wrapping_add(WHAT));
    set_h(ls, b.wrapping_add(WHAT), what | RESTS);
}

/// The rows' addresses in main memory and the room for eight of them here.
#[derive(Clone, Copy)]
pub(super) struct Rows {
    /// The rows themselves, then what they do to the first bodies and the second.
    far: [u32; 3],
    pub(super) here: [u32; 3],
    /// Where each of the eight is.
    each: u32,
    pub(super) count: u32,
    /// The two bodies of each row, by their place in the island.
    pairs: u32,
}

/// The parts of [`Rows`] and how much one row takes of each.
const PARTS: [u32; 3] = [ROW, ANSWER, ANSWER];

impl Rows {
    fn bring(self, ls: &mut Ls, mfc: &mut dyn LockMfc, i: u32) {
        for (part, size) in PARTS.into_iter().enumerate() {
            self.bring_part(ls, mfc, i, part, size);
        }
    }

    pub(super) fn bring_part(
        self,
        ls: &mut Ls,
        mfc: &mut dyn LockMfc,
        i: u32,
        part: usize,
        size: u32,
    ) {
        let from = self.far[part].wrapping_add(size.wrapping_mul(i));
        get_as(ls, mfc, self.here[part], from, EIGHT * size, 0);
    }

    pub(super) fn send(self, ls: &mut Ls, mfc: &mut dyn LockMfc, i: u32) {
        for (part, size) in PARTS.into_iter().enumerate() {
            let to = self.far[part].wrapping_add(size.wrapping_mul(i));
            put(ls, mfc, self.here[part], to, EIGHT * size);
            mfc.wait_all(1);
        }
    }

    pub(super) fn row(self, ls: &Ls, i: u32) -> u32 {
        w(ls, self.each, 4 * (i % EIGHT))
    }

    /// What row `i` does to its first body (1) or its second (2).
    pub(super) fn answer(self, i: u32, part: usize) -> u32 {
        self.here[part].wrapping_add(ANSWER * (i % EIGHT))
    }

    pub(super) fn pair(self, ls: &Ls, i: u32) -> [u32; 2] {
        let at = self.pairs.wrapping_add(4 * i);
        [0, 2].map(|by| h(ls, at.wrapping_add(by)))
    }
}

/// The island's bodies here, and what is worked out for each.
#[derive(Clone, Copy)]
struct Bodies {
    at: u32,
    count: u32,
    /// How hard each is to turn (48 bytes), its pushes and twists (16), and 1 ÷ its weight.
    turning: u32,
    twists: u32,
    pushes: u32,
    lightness: u32,
}

impl Bodies {
    fn body(self, i: u32) -> u32 {
        self.at.wrapping_add(BODY.wrapping_mul(i))
    }
}

/// Brings the bodies in and wakes those that rested.
fn wake(ls: &mut Ls, mfc: &mut dyn LockMfc, state: u32, at: u32, nodes: &[u32]) -> bool {
    let mut gentle = false;
    for (j, &node) in (0..).zip(nodes) {
        let b = at.wrapping_add(BODY * j);
        let from = w(ls, node, 4);
        get(ls, mfc, b, from, BODY);
        mfc.wait_all(1);
        let ragdoll = byte(ls, b.wrapping_add(RAGDOLL_OF));
        let flags = state.wrapping_add(RAGDOLL * ragdoll + FLAGS);
        let [mut give, mut reach] = [0x3A03_126E, 0x3ECC_CCCC];
        if byte(ls, flags) & GENTLE != 0 {
            gentle = true;
            [give, reach] = [0x38D1_B717, 0x3F40_0000];
        }
        set(ls, b, GIVE, give);
        set(ls, b, REACH, reach);
        set_byte(ls, b.wrapping_add(HERE), j);
        let n = h(ls, b.wrapping_add(NUMBER));
        if byte(ls, state.wrapping_add(MOVING + (n >> 3))) & (1 << (n & 7)) != 0 {
            mark(ls, state, b, false);
            for (by, x) in [
                (ANGULAR_WAS, 0x4580_0000),
                (LINEAR_WAS, 0x4580_0000),
                (LINEAR, 0),
                (ANGULAR, 0),
                (PUSH, 0),
                (TWIST, 0),
            ] {
                set_q(ls, b, by, [x; 4]);
            }
            set(ls, b, WAS_AT, 0);
            let what = h(ls, b.wrapping_add(WHAT));
            set_h(ls, b.wrapping_add(WHAT), what & !RESTS);
            set(ls, b, REST, ONE);
        }
        let ragdoll = w(ls, node, 0x10);
        set_byte(ls, b.wrapping_add(RAGDOLL_OF), ragdoll);
        set_byte(ls, b.wrapping_add(MOVED), 0);
    }
    gentle
}

/// The links' joints or contacts, with their bodies named by their place in the island, and how
/// many rows they may take.
fn count(ls: &mut Ls, it: &Island, at: u32, bodies: u32) -> (Vec<[u32; 2]>, u32) {
    let (mut links, mut rows) = (Vec::new(), 0_u32);
    let mut link = w(ls, it.island, 8);
    while link != 0 {
        let [joint, contact] = [0, 4].map(|by| w(ls, link, by));
        let what = if joint == 0 { contact } else { joint };
        let kind = byte(ls, what.wrapping_add(KIND));
        rows = rows.wrapping_add(byte(ls, it.rows.wrapping_add(kind)));
        for (by, may_miss) in [(PAIR, false), (PAIR + 2, true)] {
            let n = h(ls, what.wrapping_add(by));
            if may_miss && n == NOBODY {
                continue;
            }
            let own = |j: &u32| h(ls, at.wrapping_add(BODY * j + NUMBER)) == n;
            if let Some(j) = (0..bodies).find(own) {
                set_h(ls, what.wrapping_add(by), j);
            }
        }
        links.push([joint, contact]);
        link = w(ls, link, 8);
    }
    (links, rows.wrapping_add(7) & !7)
}

/// Sorts the links by kind into the lists at `heads`, each a node at `nodes` on, and says whether
/// one is a contact with something that isn't a body, as the ground is.
fn sort(ls: &mut Ls, links: &[[u32; 2]], nodes: u32, heads: u32) -> bool {
    let mut grounded = false;
    for (i, &[joint, contact]) in (0..).zip(links) {
        let node = nodes.wrapping_add(LINK * i);
        let (what, at, pair) = if joint == 0 {
            let mut sides = [PAIR, PAIR + 2].into_iter();
            grounded |= sides.any(|by| h(ls, contact.wrapping_add(by)) == NOBODY);
            (contact, contact, 0)
        } else {
            (joint, w(ls, joint, JOINT_AT), w(ls, joint, PAIR))
        };
        set(ls, node, 0, at);
        set(ls, node, 12, pair);
        let head = heads.wrapping_add(4 * byte(ls, what.wrapping_add(KIND)));
        let first = ls.w(head);
        if first == 0 {
            ls.set_w(head, node);
            set(ls, node, 8, node);
        } else {
            let last = w(ls, first, 8);
            set(ls, last, 4, node);
            set(ls, first, 8, node);
        }
        set(ls, node, 4, 0);
    }
    grounded
}

/// What the rows are to put right.
#[derive(Clone, Copy)]
pub(super) enum Aim {
    /// The bodies' speeds, over a step of 1 ÷ `per_step`.
    Speeds { per_step: u32 },
    /// Where the bodies are.
    Places,
}

/// How soft the rows for places are.
pub(super) const FIRM: u32 = 0x3727_C5AC;

/// Makes the rows here from the `i`th on [`FIRM`].
fn firm(ls: &mut Ls, rows: &Rows, i: u32) {
    for i in i..EIGHT {
        let row = rows.row(ls, i);
        set(ls, row, SOFT, FIRM);
    }
}

/// Writes every link's rows, a kind at a time. Leaves the first row, the bodies and the number of rows of
/// each link in `out`, and says how many rows there are.
#[allow(
    clippy::too_many_arguments,
    reason = "what the original keeps in registers"
)]
fn write(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    it: &Island,
    f: Fpu,
    rows: &Rows,
    bodies: u32,
    [joint, first, whose, counts]: [u32; 4],
    aim: Aim,
    frame: u32,
) -> u32 {
    let (mut total, mut i) = (0_u32, 0);
    for kind in 0..KINDS {
        let mark = it.heap.mark(ls);
        let mut node = w(ls, frame, HEADS + 4 * kind);
        if node == 0 {
            continue;
        }
        let size = w(ls, it.sizes, 4 * kind);
        let module = it.heap.take(ls, size);
        let from = w(ls, it.modules, 4 * kind);
        get(ls, mfc, module, from, size);
        mfc.wait_all(1);
        while node != 0 {
            let pair = w(ls, node, 12);
            let at = ls.w(node);
            let what = if pair == 0 {
                at
            } else {
                get(ls, mfc, joint, at, JOINT);
                mfc.wait_all(1);
                set(ls, joint, PAIR, pair);
                joint
            };
            set(ls, first, 4 * i, total);
            let far = rows.far[0].wrapping_add(ROW.wrapping_mul(total));
            get(ls, mfc, rows.here[0], far, EIGHT * ROW);
            mfc.wait_all(1);
            let (per_step, share, softness) = match aim {
                Aim::Speeds { per_step } => (
                    per_step,
                    kinds::share(ls, f, bodies, what),
                    kinds::softness(ls, f, bodies, what),
                ),
                Aim::Places => {
                    firm(ls, rows, 0);
                    (ONE, ONE, FIRM)
                }
            };
            let link = Link {
                what,
                state: it.state,
                bodies,
                per_step,
                share,
                softness,
                each: rows.each,
                stack: frame,
            };
            let n = kinds::rows(ls, mfc, f, kind, link);
            set(ls, counts, 4 * i, n);
            let places = matches!(aim, Aim::Places);
            if places {
                firm(ls, rows, n);
            }
            if pair != 0 && !places {
                let at = ls.w(node);
                put(ls, mfc, joint, at, JOINT);
                mfc.wait_all(1);
            }
            let n = w(ls, counts, 4 * i);
            if n != 0 || places {
                let from = w(ls, first, 4 * i);
                let far = rows.far[0].wrapping_add(ROW.wrapping_mul(from));
                put(ls, mfc, rows.here[0], far, ROW * n);
                mfc.wait_all(1);
            }
            total = total.wrapping_add(n);
            let here = |ls: &Ls, n: u32| byte(ls, bodies.wrapping_add(BODY.wrapping_mul(n) + HERE));
            let [a, b] = [PAIR, PAIR + 2].map(|by| h(ls, what.wrapping_add(by)));
            let a = here(ls, a);
            // A body that can't move answers as none does.
            let b = if b == NOBODY {
                b
            } else {
                let what = h(ls, bodies.wrapping_add(BODY.wrapping_mul(b) + WHAT));
                if what & MOVES == 0 {
                    NOBODY
                } else {
                    here(ls, b)
                }
            };
            set(ls, whose, 4 * i, a << 16 | b);
            i += 1;
            node = w(ls, node, 4);
        }
        it.heap.back(ls, mark);
    }
    total
}

/// The bodies' weights, how hard they are to turn as they lie now, and the pushes on them, their
/// speeds among them (`per_step` is 1 ÷ the step).
fn ready(ls: &mut Ls, f: Fpu, it: Bodies, per_step: u32) {
    for j in 0..it.count {
        let b = it.body(j);
        let mass = w(ls, b, MASS);
        let light = over(f, mass);
        set(ls, it.lightness, 4 * j, light);
        let turn = matrix(f, q(ls, b, TURN));
        let across: [W; 3] = std::array::from_fn(|i| [turn[0][i], turn[1][i], turn[2][i], 0]);
        let own = rows3(ls, b).map(|row| through(f, across, row));
        let turning = turn.map(|row| through(f, own, row));
        for (by, row) in [0, 16, 32].into_iter().zip(turning) {
            set_q(ls, it.turning, 48 * j + by, row);
        }
        let speed = f.fm4(q(ls, b, LINEAR), [per_step; 4]);
        let push = f.fma4(q(ls, b, PULL), [mass; 4], q(ls, b, PUSH));
        set_q(ls, b, PUSH, push);
        set_q(ls, it.pushes, 16 * j, f.fma4(push, [light; 4], speed));
        let twist = through(f, turning, q(ls, b, TWIST));
        let twist = f.fma4(q(ls, b, ANGULAR), [per_step; 4], twist);
        set_q(ls, it.twists, 16 * j, twist);
    }
}

/// Turns every row's lines into shares of the push that answers it, and works out what a push does
/// to its bodies. `aims` and `softs` get a word a row.
fn prepare(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    rows: &Rows,
    it: Bodies,
    [aims, softs]: [u32; 2],
    per_step: u32,
) {
    rows.bring_part(ls, mfc, 0, 0, ROW);
    let mut block = 0;
    for i in 0..rows.count {
        let row = rows.row(ls, i);
        let [a, b] = rows.pair(ls, i);
        let mut scale = [ONE; 2];
        if b != NOBODY {
            let own = [a, b].map(|n| w(ls, it.body(n), SCALE));
            if fcgt(own[0], own[1]) | fcgt(own[1], own[0]) != 0 {
                scale = own.map(|x| f.fm(x, f.fm(x, x)));
            }
        }
        let (mut now, mut stiff) = (0, 0);
        for (side, (n, scale)) in [a, b].into_iter().zip(scale).enumerate() {
            if n == NOBODY && side == 1 {
                break;
            }
            let turning = it.turning.wrapping_add(48 * n);
            for by in [0, 16, 32] {
                let to = f.fm4(q(ls, turning, by), [scale; 4]);
                set_q(ls, turning, by, to);
            }
            let light = f.fm(w(ls, it.lightness, 4 * n), scale);
            let [line, arm] = [0, 16].map(|by| q(ls, row, 32 * side as u32 + by));
            let twist = dot(f, arm, q(ls, it.twists, 16 * n));
            let push = dot(f, line, q(ls, it.pushes, 16 * n));
            let answer = rows.answer(i, side + 1);
            let go = f.fm4([light; 4], line);
            set_q(ls, answer, 0, go);
            let turn = through(f, rows3(ls, turning), arm);
            set_q(ls, answer, 16, turn);
            let (moves, turns) = (f.fa(push, twist), f.fa(dot(f, go, line), dot(f, turn, arm)));
            (now, stiff) = if side == 0 {
                (moves, turns)
            } else {
                (f.fa(now, moves), f.fa(stiff, turns))
            };
        }
        let aim = f.fms(per_step, w(ls, row, AIM), now);
        let soft = f.fm(w(ls, row, SOFT), per_step);
        set(ls, row, SOFT, soft);
        let share = over(f, f.fa(stiff, soft));
        for by in [0, 16, 32, 48] {
            let to = f.fm4(q(ls, row, by), [share; 4]);
            set_q(ls, row, by, to);
        }
        set(ls, aims, 4 * i, f.fm(aim, share));
        set(ls, softs, 4 * i, f.fm(share, soft));
        if i % EIGHT == EIGHT - 1 {
            rows.send(ls, mfc, block);
            block = i + 1;
            rows.bring_part(ls, mfc, block, 0, ROW);
        }
    }
    rows.send(ls, mfc, block);
}

/// Goes through all the rows once. `sums` has each row's push so far, and `moves` and `turns` what
/// all of them do to each body.
fn round(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    rows: &Rows,
    [aims, softs, sums]: [u32; 3],
    answers: [u32; 2],
) {
    rows.bring(ls, mfc, 0);
    for i in 0..rows.count {
        let row = rows.row(ls, i);
        let sides = rows.pair(ls, i);
        let was = w(ls, sums, 4 * i);
        let mut push = f.fnms(was, w(ls, softs, 4 * i), w(ls, aims, 4 * i));
        for (side, n) in (0..).zip(sides) {
            if n == NOBODY && side == 1 {
                break;
            }
            let [line, arm] = [0, 16].map(|by| q(ls, row, 32 * side + by));
            let [go, turn] = answers.map(|at| q(ls, at, 16 * n));
            push = f.fs(push, f.fa(dot(f, go, line), dot(f, turn, arm)));
        }
        let mut sum = f.fa(push, was);
        let [least, most] = [LEAST, MOST].map(|by| w(ls, row, by));
        if fcgt(least, sum) != 0 {
            sum = least;
            push = f.fs(least, was);
        } else if fcgt(sum, most) != 0 {
            sum = most;
            push = f.fs(most, was);
        }
        set(ls, sums, 4 * i, sum);
        for (side, n) in sides.into_iter().enumerate() {
            if n == NOBODY && side == 1 {
                break;
            }
            let answer = rows.answer(i, side + 1);
            for (at, by) in answers.into_iter().zip([0, 16]) {
                let to = f.fma4([push; 4], q(ls, answer, by), q(ls, at, 16 * n));
                set_q(ls, at, 16 * n, to);
            }
        }
        if i % EIGHT == EIGHT - 1 {
            rows.bring(ls, mfc, i + 1);
        }
    }
}

/// `v`, or as much of it as makes 60.
fn no_faster(f: Fpu, v: W) -> W {
    let square = dot(f, v, v);
    if fcgt(square, FASTEST) == 0 {
        return v;
    }
    let by = f.fm(over(f, root(f, square)), SIXTY);
    f.fm4(v, [by; 4])
}

/// How the turn `q` changes at the speed `v`.
pub(super) fn spin(f: Fpu, v: W, q: W) -> W {
    let minus = v.map(|x| x ^ SIGN);
    let [y, z] = [1, 2].map(|by| turned(v, by));
    let [q1, q2, q3] = [1, 2, 3].map(|by| turned(q, by));
    let fms = |a: u32, b: u32, c: u32| f.fms(a, b, c);
    [
        f.fnms(z[0], q1[0], f.fma(v[0], q3[0], f.fm(y[0], q2[0]))),
        f.fma(z[0], q[0], f.fma(minus[0], q2[0], f.fm(y[0], q3[0]))),
        f.fma(z[0], q3[0], fms(v[0], q1[0], f.fm(y[0], q[0]))),
        f.fnms(z[0], q2[0], fms(minus[0], q[0], f.fm(y[0], q1[0]))),
    ]
    .map(|x| f.fm(x, HALF))
}

/// How fast the body has been going lately: the mean of its last four speeds, `now` (a square)
/// among them.
fn lately(ls: &mut Ls, f: Fpu, b: u32, by: u32, at: u32, now: u32) -> u32 {
    let mut last = q(ls, b, by);
    last[at as usize & 3] = now;
    set_q(ls, b, by, last);
    let [x, y, z, w] = last.map(|x| root(f, x));
    f.fm(f.fa(f.fa(f.fa(x, y), z), w), QUARTER)
}

/// Moves the bodies a step with what the pushes do to them, and says whether all of them may rest.
fn go(
    ls: &mut Ls,
    f: Fpu,
    state: u32,
    it: Bodies,
    answers: [u32; 2],
    [step, per_step]: [u32; 2],
    gentle: bool,
) -> bool {
    let slowed = (gentle || it.count == 1) && fcgt(0x42F2_0000, per_step) != 0;
    let mut all_rest = true;
    for j in 0..it.count {
        let b = it.body(j);
        let what = h(ls, b.wrapping_add(WHAT));
        if what & MOVES == 0 {
            continue;
        }
        let time = [f.fm(step, w(ls, b, SCALE)); 4];
        let [moves, turns] = answers.map(|at| q(ls, at, 16 * j));
        let linear = f.fma4(moves, time, q(ls, b, LINEAR));
        let angular = f.fma4(turns, time, q(ls, b, ANGULAR));
        let push = f.fm4(q(ls, b, PUSH), [w(ls, it.lightness, 4 * j); 4]);
        let twist = through(
            f,
            rows3(ls, it.turning.wrapping_add(48 * j)),
            q(ls, b, TWIST),
        );
        let mut linear = no_faster(f, f.fa4(linear, f.fm4(push, time)));
        let mut angular = no_faster(f, f.fa4(angular, f.fm4(twist, time)));

        let place = f.fma4(linear, time, q(ls, b, PLACE));
        set_q(ls, b, PLACE, place);
        for by in [PUSH, TWIST] {
            set_q(ls, b, by, [0; 4]);
        }
        let turn = q(ls, b, TURN);
        let turn = f.fma4(spin(f, angular, turn), time, turn);
        let square = f.fm4(turn, turn);
        let long = f.fa(sum3(f, square), square[3]);
        set_q(ls, b, TURN, f.fm4(turn, [over_root(f, long); 4]));
        if slowed {
            let less = |v: W| f.fma4(v, [0xBA83_126E; 4], v);
            (linear, angular) = (less(linear), less(angular));
        }
        set_q(ls, b, LINEAR, linear);
        set_q(ls, b, ANGULAR, angular);

        if !gentle {
            set(ls, b, REST, ONE);
            all_rest = false;
        } else if what & RESTLESS != 0 {
            all_rest = false;
        } else {
            let at = w(ls, b, WAS_AT);
            set(ls, b, WAS_AT, at.wrapping_add(1) & 3);
            let going = lately(ls, f, b, LINEAR_WAS, at, dot(f, linear, linear));
            let turning = lately(ls, f, b, ANGULAR_WAS, at, dot(f, angular, angular));
            let ragdoll = byte(ls, b.wrapping_add(RAGDOLL_OF));
            let flags = byte(ls, state.wrapping_add(RAGDOLL * ragdoll + FLAGS));
            let slow = if flags & GENTLE == 0 {
                ONE
            } else {
                0x3C23_D70A
            };
            let left = if fcgt(going, slow) != 0 && fcgt(turning, slow) != 0 {
                ONE
            } else {
                f.fs(w(ls, b, REST), w(ls, state, STEP))
            };
            set(ls, b, REST, left);
            all_rest &= fcgt(left, 0) == 0;
        }
        set_byte(ls, b.wrapping_add(MOVED), 1);
    }
    all_rest
}

/// Where in main memory the rows go: there are four places, taken in turn.
pub(super) fn room(ls: &mut Ls, mfc: &mut dyn LockMfc, it: &Island, frame: u32) -> u32 {
    let places = w(ls, it.state, ROWS_AT);
    get(ls, mfc, frame.wrapping_add(PLACES), places, 16);
    mfc.wait_all(1);
    let which = w(ls, it.calls, 0x2C);
    w(ls, frame, PLACES + 4 * which)
}

/// Lays the island's rows out from `far` on in main memory, for the bodies at `at` that `nodes` names, and says
/// whether it touches the ground. None if there isn't room for them.
pub(super) fn lay_out(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    it: &Island,
    [at, bodies, frame, far]: [u32; 4],
    aim: Aim,
) -> Option<(Rows, bool)> {
    let Island { state, heap, .. } = *it;
    for kind in 0..KINDS {
        set(ls, frame, HEADS + 4 * kind, 0);
    }
    let (links, most) = count(ls, it, at, bodies);

    let empty = frame.wrapping_add(EMPTY);
    for by in [0, 16, 32, 48] {
        set_q(ls, empty, by, [0; 4]);
    }
    let soft = match aim {
        Aim::Speeds { .. } => 0x3A03_126E,
        Aim::Places => FIRM,
    };
    set_q(ls, empty, AIM, [0, soft, u32::MAX, 0xF149_F2C9]);
    set(ls, empty, MOST, 0x7149_F2C9);
    if !kinds::fits(ls, state, most) {
        return None;
    }
    for i in 0..most {
        put(ls, mfc, empty, far.wrapping_add(ROW * i), ROW);
        mfc.wait_all(1);
    }

    let each = heap.take(ls, 4 * EIGHT);
    let here = heap.take(ls, EIGHT * ROW);
    for i in 0..EIGHT {
        set(ls, each, 4 * i, here.wrapping_add(ROW * i));
    }
    let far1 = far.wrapping_add(ROW * most);
    let mut rows = Rows {
        far: [far, far1, 0],
        here: [here, 0, 0],
        each,
        count: 0,
        pairs: 0,
    };
    let sorting = heap.mark(ls);
    let many = links.len() as u32;
    let sorted = heap.take(ls, LINK * many);
    let grounded = sort(ls, &links, sorted, frame.wrapping_add(HEADS));
    let joint = heap.take(ls, JOINT);
    let [first, counts, whose] = [4 * many; 3].map(|size| heap.take(ls, size));
    let args = [joint, first, whose, counts];
    let total = write(ls, mfc, it, f, &rows, at, args, aim, frame);
    rows.count = total;
    rows.far[2] = far1.wrapping_add(SECOND + ANSWER * total);

    // Each row's bodies, first after the links' lists and then in their place.
    let wide = heap.take(ls, 4 * total);
    let mut to = wide;
    for i in 0..many {
        for _ in 0..w(ls, counts, 4 * i) {
            let two = w(ls, whose, 4 * i);
            ls.set_w(to, two);
            to = to.wrapping_add(4);
        }
    }
    heap.back(ls, sorting);
    rows.pairs = heap.take(ls, 4 * total);
    for i in 0..total {
        let two = w(ls, wide, 4 * i);
        set(ls, rows.pairs, 4 * i, two);
    }
    Some((rows, grounded))
}

/// Puts the island's bodies back.
pub(super) fn put_back(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    at: u32,
    nodes: &[u32],
    rest_in: Option<u32>,
) {
    for (j, &node) in (0..).zip(nodes) {
        let b = at.wrapping_add(BODY * j);
        if let Some(state) = rest_in {
            rest(ls, state, b);
        }
        let to = w(ls, node, 4);
        put(ls, mfc, b, to, BODY);
        mfc.wait_all(1);
    }
}

/// Works the island out and puts its bodies back (0xB33000).
pub fn solve(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, it: Island, stack: u32) {
    let Island { state, heap, .. } = it;
    let start = heap.mark(ls);
    let frame = stack.wrapping_sub(FRAME);
    let step = w(ls, state, STEP);
    let per_step = over(f, step);
    let far = room(ls, mfc, &it, frame);

    let nodes = chain(ls, ls.w(it.island));
    let bodies = nodes.len() as u32;
    let at = heap.take(ls, BODY * bodies);
    let gentle = wake(ls, mfc, state, at, &nodes);
    let aim = Aim::Speeds { per_step };
    let Some((mut rows, grounded)) = lay_out(ls, mfc, f, &it, [at, bodies, frame, far], aim) else {
        put_back(ls, mfc, at, &nodes, Some(state));
        heap.back(ls, start);
        return;
    };
    let total = rows.count;

    let turning = heap.take(ls, 48 * bodies);
    let [twists, pushes] = [16 * bodies; 2].map(|size| heap.take(ls, size));
    let own = Bodies {
        at,
        count: bodies,
        turning,
        twists,
        pushes,
        lightness: heap.take(ls, 4 * bodies),
    };
    ready(ls, f, own, per_step);
    for part in [1, 2] {
        rows.here[part] = heap.take(ls, EIGHT * ANSWER);
    }
    let [aims, softs] = [4 * total; 2].map(|size| heap.take(ls, size));
    prepare(ls, mfc, f, &rows, own, [aims, softs], per_step);

    let rounds = if bodies == 1 {
        let own = w(ls, at, ROUNDS);
        if own >> 31 == 0 { own } else { 8 }
    } else {
        20
    };
    let answers = go_through(ls, mfc, f, &rows, heap, [aims, softs], [bodies, rounds]);

    let gentle = gentle || grounded;
    let resting = go(ls, f, state, own, answers, [step, per_step], gentle);
    if resting {
        for j in 0..bodies {
            rest(ls, state, at.wrapping_add(BODY * j));
        }
    }
    put_back(ls, mfc, at, &nodes, None);
    heap.back(ls, start);
}

/// Goes through the rows `rounds` times. Gives back where what they do to each body is: to where it
/// goes, and to how it turns.
pub(super) fn go_through(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    rows: &Rows,
    heap: Heap,
    [aims, softs]: [u32; 2],
    [bodies, rounds]: [u32; 2],
) -> [u32; 2] {
    let answers = [16 * bodies; 2].map(|size| heap.take(ls, size));
    let sums = heap.take(ls, 4 * rows.count);
    for at in answers {
        for j in 0..bodies {
            set_q(ls, at, 16 * j, [0; 4]);
        }
    }
    for i in 0..rows.count {
        set(ls, sums, 4 * i, 0);
    }
    for _ in 0..rounds {
        round(ls, mfc, f, rows, [aims, softs, sums], answers);
    }
    answers
}
