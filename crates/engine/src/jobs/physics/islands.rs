//! Which bodies are to be worked out together: those that touch or are joined, straight or through
//! others. Each such island goes to the solver, a module of its own, once.

use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::load::{
    BODIES, BODY, FLAGS, Heap, RAGDOLL, RAGDOLLS, bring, byte, get, set_part, share,
};
use super::poses::take_in;
use crate::jobs::fields::LockMfc;

/// How many bodies and joints the run has room for, and how the solver runs, in the state.
const MOST_BODIES: u32 = 0x18BE;
const MOST_JOINTS: u32 = 0x18C0;
const PASSES: u32 = 0x18C3;
const MODE: u32 = 0x18C4;
/// A joint here: how its record in main memory starts, where that is, and the numbers of its two
/// bodies. A contact has those in the same place.
const JOINT: u32 = 48;
const PAIR: u32 = 12;
const NOBODY: u16 = 0xFFFF;
/// What the game fills memory it doesn't use with.
const UNUSED: u32 = 0x6767_6767;

const CONTACT: u32 = 112;
/// A body in its island's list: the next, its address in main memory, its island, whether it's
/// fixed, and its ragdoll.
const NODE: u32 = 32;
const NODE_AT: u32 = 4;
const ISLAND_OF: u32 = 8;
const FIXED: u32 = 12;
const RAGDOLL_OF: u32 = 16;
/// An island: its first and last body, its first and last link, its number, and whether all of it
/// is fixed.
const ISLAND: u32 = 32;
const LAST: u32 = 4;
const LINKS: u32 = 8;
const LAST_LINK: u32 = 12;
const NUMBER: u32 = 16;
const STILL: u32 = 24;
/// A link: the joint or the contact it is, the next, and its island's number.
const LINK: u32 = 16;
const NEXT: u32 = 8;

/// The caller's frame here, and the functions of the job a solver calls, by their place in it.
const FRAME: u32 = 384;
const CALLS: [(u32, [u32; 4]); 6] = [
    (0x20, [0x91A8, 0x8CC8, 0x9888, 0x9838]),
    (0x30, [0x8C48, 0, 0, 0]),
    (0x40, [0xE600, 0xFD08, 0xFFC0, 0x1_02A0]),
    (0x50, [0x1_0388, 0x1_0588, 0x1_0478, 0]),
    (0x60, [0x1_0958, 0, 0x9918, 0xB0B8]),
    (0x70, [0x9A28, 0x9A20, 0x99A8, 0x9930]),
];

/// What works an island out: the module that was brought to `module`.
pub trait Solver {
    fn solve(
        &mut self,
        ls: &mut Ls,
        mfc: &mut dyn LockMfc,
        module: u32,
        args: [u32; 9],
        stack: u32,
    );
}

fn w(ls: &Ls, at: u32, by: u32) -> u32 {
    ls.w(at.wrapping_add(by))
}

fn set(ls: &mut Ls, at: u32, by: u32, to: u32) {
    ls.set_w(at.wrapping_add(by), to);
}

/// The state's ragdolls: each one's number and part of the state, up to the first that isn't there.
fn next(ls: &Ls, state: u32, i: u32) -> Option<u32> {
    let at = state.wrapping_add(RAGDOLL * i);
    let there = i < byte(ls, state.wrapping_add(RAGDOLLS))
        && byte(ls, at.wrapping_add(FLAGS)) & BODIES != 0;
    there.then_some(at)
}

/// Brings the joints to `out` and says how many (0xC6F0). A joint's ends are named by their bones;
/// here they get the numbers their bodies have in the run.
pub fn joints(ls: &mut Ls, mfc: &mut dyn LockMfc, state: u32, heap: Heap, out: u32) -> u32 {
    let start = heap.mark(ls);
    let list = heap.take(ls, 192);
    let names = heap.take(ls, 256);
    share(ls, mfc, state);
    let (mut count, mut i) = (0, 0);
    while let Some(at) = next(ls, state, i) {
        i += 1;
        let many = byte(ls, at.wrapping_add(0xDA));
        if byte(ls, state.wrapping_add(i - 1)) != 0 || many == 0 {
            continue;
        }
        let from = w(ls, at, 0xB4);
        get(ls, mfc, list, from, 192);
        mfc.wait_all(1);
        let mut missing = 0;
        for k in 0..many {
            let from = w(ls, list, 4 * k);
            if from == 0 {
                missing += 1;
                continue;
            }
            let joint = out.wrapping_add(JOINT * count);
            get(ls, mfc, joint, from, 32);
            count += 1;
            mfc.wait_all(1);
            set(ls, joint, 32, from);
            set(ls, joint, PAIR, u32::MAX);
            let bones = joint.wrapping_add(0x16);
            end(ls, mfc, names, at, bones, joint.wrapping_add(PAIR));
            let other = state.wrapping_add(RAGDOLL * u32::from(ls.h(joint.wrapping_add(10))));
            let bones = joint.wrapping_add(0x17);
            end(ls, mfc, names, other, bones, joint.wrapping_add(PAIR + 2));
        }
        set_part(ls, at.wrapping_add(0xDA), 8, many - missing);
    }
    heap.back(ls, start);
    count
}

/// The number of the body that has the bone named at `bone` in the ragdoll at `at`, put at `to`.
fn end(ls: &mut Ls, mfc: &mut dyn LockMfc, names: u32, at: u32, bone: u32, to: u32) {
    let mut bone = byte(ls, bone);
    let from = w(ls, at, 0xD0);
    if from != 0 && from != UNUSED {
        get(ls, mfc, names, from, 256);
        mfc.wait_all(1);
        bone = byte(ls, names.wrapping_add(bone));
    }
    if bone != 0xFF {
        let first = byte(ls, at.wrapping_add(0xDC));
        set_part(ls, to, 16, first + bone);
    }
}

/// Whether the joint or contact at `at` can move anything (0xC648, the other way round).
fn counts(ls: &Ls, at: u32, nodes: u32) -> bool {
    let [a, b] = ends(ls, at);
    let moves = |n: u16| w(ls, nodes, NODE * u32::from(n) + FIXED) == 0;
    a != NOBODY && byte(ls, at.wrapping_add(0x15)) & 1 != 0 && (moves(a) || b != NOBODY && moves(b))
}

fn ends(ls: &Ls, at: u32) -> [u16; 2] {
    [PAIR, PAIR + 2].map(|by| ls.h(at.wrapping_add(by)))
}

/// Puts a link at the end of an island's.
fn link(ls: &mut Ls, island: u32, link: u32) {
    if w(ls, island, LINKS) == 0 {
        set(ls, island, LAST_LINK, link);
        set(ls, island, LINKS, link);
    } else {
        append(ls, island, link);
    }
}

fn append(ls: &mut Ls, island: u32, link: u32) {
    let last = w(ls, island, LAST_LINK);
    set(ls, last, NEXT, link);
    let number = w(ls, island, NUMBER);
    set(ls, link, 12, number);
    set(ls, island, LAST_LINK, link);
}

/// Puts all of island `b` at the end of `a`, which has a link.
fn merge(ls: &mut Ls, a: u32, b: u32) {
    let mut node = w(ls, b, 0);
    if node != 0 {
        while node != 0 {
            if w(ls, node, FIXED) == 0 {
                set(ls, a, STILL, 0);
            }
            let last = w(ls, a, LAST);
            set(ls, last, 0, node);
            let number = w(ls, a, NUMBER);
            set(ls, node, ISLAND_OF, number);
            set(ls, a, LAST, node);
            node = w(ls, node, 0);
        }
    }
    set(ls, b, 0, 0);
    set(ls, b, LAST, 0);
    let mut link = w(ls, b, LINKS);
    while link != 0 {
        append(ls, a, link);
        link = w(ls, link, NEXT);
    }
    set(ls, b, LINKS, 0);
    set(ls, b, LAST_LINK, 0);
}

/// Each body on its own, in an island of its own.
fn alone(ls: &mut Ls, state: u32, nodes: u32, islands: u32) {
    let (mut n, mut i) = (0, 0);
    while let Some(at) = next(ls, state, i) {
        let bodies = w(ls, at, 0xB0);
        for j in 0..byte(ls, at.wrapping_add(0xDB)) {
            let node = nodes.wrapping_add(NODE * n);
            let mask = u64::from(w(ls, at, 0x88)) << 32 | u64::from(w(ls, at, 0x8C));
            let held = (mask >> (j & 63) & 1) as u32;
            let asleep = byte(ls, state.wrapping_add(i));
            let other = byte(ls, state.wrapping_add(0x40 + n / 8)) & 1 << (n % 8);
            let fixed = held | asleep | other;
            set(ls, node, 0, 0);
            set(ls, node, NODE_AT, bodies.wrapping_add(BODY * j));
            set(ls, node, ISLAND_OF, n);
            set(ls, node, FIXED, fixed);
            set(ls, node, RAGDOLL_OF, i);
            let island = islands.wrapping_add(ISLAND * n);
            set(ls, island, 0, node);
            set(ls, island, LAST, node);
            set(ls, island, LINKS, 0);
            set(ls, island, LAST_LINK, 0);
            set(ls, island, NUMBER, n);
            set(ls, island, STILL, fixed);
            n += 1;
        }
        i += 1;
    }
}

/// Finds the run's islands and has each that can move worked out (0xDA10).
#[allow(clippy::too_many_arguments, reason = "the job's own arguments")]
pub fn solve(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    state: u32,
    heap: Heap,
    shared: u32,
    contacts: u32,
    stack: u32,
    solver: &mut dyn Solver,
) {
    let start = heap.mark(ls);
    let bodies = u32::from(ls.h(state.wrapping_add(MOST_BODIES)));
    let most = u32::from(ls.h(state.wrapping_add(MOST_JOINTS)));
    let (mut joined, mut first) = (0, 0);
    if most != 0 {
        first = heap.take(ls, JOINT * most);
        joined = joints(ls, mfc, state, heap, first);
    }
    let touching = w(ls, contacts, 4);
    let nodes = heap.take(ls, NODE * bodies);
    let links = heap.take(ls, (joined + touching) * LINK);
    let islands = heap.take(ls, ISLAND * bodies);
    share(ls, mfc, state);
    alone(ls, state, nodes, islands);

    let link_at = |i: u32| links.wrapping_add(LINK * i);
    for i in 0..joined + touching {
        let (contact, joint) = if i < touching {
            (contacts.wrapping_add(16 + CONTACT * i), 0)
        } else {
            (0, first.wrapping_add(JOINT * (i - touching)))
        };
        for (by, to) in [(0, joint), (4, contact), (NEXT, 0), (12, u32::MAX)] {
            set(ls, link_at(i), by, to);
        }
    }
    for i in 0..joined + touching {
        let [joint, contact] = [0, 4].map(|by| w(ls, link_at(i), by));
        let what = if contact == 0 { joint } else { contact };
        if !counts(ls, what, nodes) {
            continue;
        }
        let [a, b] = ends(ls, what);
        let island = |ls: &Ls, n: u16| w(ls, nodes, NODE * u32::from(n) + ISLAND_OF);
        let own = island(ls, a);
        let to = islands.wrapping_add(ISLAND * own);
        link(ls, to, link_at(i));
        if b != NOBODY {
            let other = island(ls, b);
            if other != own {
                merge(ls, to, islands.wrapping_add(ISLAND * other));
            }
        }
    }

    let frame = stack.wrapping_sub(FRAME);
    for (at, words) in CALLS {
        for (by, to) in (0..).step_by(4).zip(words).filter(|&(_, to)| to != 0) {
            set(ls, frame, at + by, to);
        }
    }
    let passes = byte(ls, state.wrapping_add(PASSES));
    set(ls, frame, 0x8C, passes);
    let mark = heap.mark(ls);
    let mut module = [0x60, 0x64];
    if byte(ls, state.wrapping_add(MODE)) & 3 == 1 {
        take_in(ls, mfc, f, state, heap);
        module = [0x68, 0x6C];
    }
    let [from, size] = module.map(|by| w(ls, shared, by));
    let module = bring(ls, mfc, heap, from, size);
    mfc.wait_all(1);
    for i in 0..bodies {
        let island = islands.wrapping_add(ISLAND * i);
        if w(ls, island, 0) != 0 && w(ls, island, STILL) == 0 {
            let args = [
                island,
                state,
                0x1_BE60,
                0x1_CB00,
                0x1_CB40,
                heap.0,
                frame.wrapping_add(0x60),
                frame.wrapping_add(0x40),
                frame.wrapping_add(0x20),
            ];
            solver.solve(ls, mfc, module, args, frame);
        }
    }
    heap.back(ls, mark);
    heap.back(ls, start);
}
