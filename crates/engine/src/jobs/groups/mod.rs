//! Which ragdolls and bodies the physics job works out together (SPU job GUID 43F5DC02,
//! job_B25480), the whole job: its main function at local store 0x5610.
//!
//! The frame's list has every thing with physics. First each thing's sphere follows it
//! ([`follow`]). Then those whose spheres touch, straight or through others, become a group
//! ([`pairs`]), and each group with something moving in it gets a state for the physics job: its
//! ragdolls ([`ragdoll`]), their bodies and joints, and the world's own things near them
//! ([`state`]). Last, each thing is told what of the world is near it ([`near`]).
//!
//! r3 is the query's arguments and r4 its program, r5 the frame's list, r6 the world's things, r7
//! the pools of states, ragdolls and bones and r8 where each starts, r9 a line that counts what is
//! taken of the memory at r10.

mod near;
mod ragdoll;
mod search;
mod state;

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::fields::{HALF, LockMfc, gt, line_get, line_put};
use super::lanes::{Lanes, inv_sqrt, run};
use super::particles::parent::sum;
use super::physics::load::{Heap, byte, get_as, put_as, set_byte};
use super::spu_ops::{Regs, W};

/// The free part of local store, how much of it there is in the image, and what keeps count.
const FREE: u32 = 0x7AC0;
const FREE_SIZE: u32 = 0x50;
const HEAP: Heap = Heap(0x7A90);
/// The line of main memory the job shares with others is worked on here.
const LINE: u32 = 0x7A00;
/// What the job keeps from one part to the next starts here.
const KEPT: u32 = 0x7980;

/// The frame's header, and in it the first thing.
const FRAME: u32 = 640;
const FIRST: u32 = 628;
/// A thing, and how much of it the lists need: the next thing, the next and the one before of those
/// that have a ragdoll, that ragdoll, its root bone's part and its model.
const THING: u32 = 656;
const ITEM: u32 = 32;
const NEXT: u32 = 0;
const NEXT_MOVING: u32 = 8;
const BEFORE: u32 = 12;
const RAGDOLL_OF: u32 = 16;
const ROOT: u32 = 20;
const MODEL: u32 = 24;
/// The sphere a ragdoll starts with: where it was last made, where the thing is now, and its size.
const SPHERE: u32 = 48;
const RADIUS: u32 = 32;

/// A state, a ragdoll and a bone, which the pools hold.
const STATE: u32 = 6528;
const RAGDOLL: u32 = 6864;
const BONE: u32 = 256;

/// The list of what is near can be this long.
const MOST_NEAR: u32 = 1024;
const NEAR: u32 = 4 * MOST_NEAR;

/// The part of local store the job leaves different from the lifted code: what it works in and its
/// stack. Nothing reads it once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    KEPT..r1.wrapping_add(0x20)
}

/// What the job is given.
struct Given {
    query: u32,
    frame: u32,
    world: u32,
    pools: u32,
    starts: u32,
    count: u32,
    memory: u32,
}

fn bring(ls: &mut Ls, mfc: &mut dyn LockMfc, to: u32, from: u32, size: u32) {
    get_as(ls, mfc, to, from, size, 0);
}

fn send(ls: &mut Ls, mfc: &mut dyn LockMfc, from: u32, to: u32, size: u32) {
    put_as(ls, mfc, from, to, size, 0);
}

/// Takes one of the pool's (0 states' size: ragdolls, 1: bones, 2: states), a free bit of its 4,096;
/// 0 when there is none (0xAB0).
fn take_one(ls: &mut Ls, mfc: &mut dyn LockMfc, given: &Given, pool: usize) -> u32 {
    const SIZES: [u32; 3] = [RAGDOLL, BONE, STATE];
    const BITS: u32 = 1024;
    bring(ls, mfc, LINE, given.starts, 16);
    let start = ls.w(LINE + 4 * pool as u32);
    let bits = given.pools.wrapping_add(512 * pool as u32);
    for line in 0..4 {
        let ea = bits.wrapping_add(128 * line);
        loop {
            line_get(ls, mfc, ea, LINE);
            let Some((at, taken)) = (0..32)
                .map(|i| (LINE + 4 * i, ls.w(LINE + 4 * i)))
                .find(|&(_, taken)| taken != !0)
            else {
                break;
            };
            let bit = taken.leading_ones();
            ls.set_w(at, taken | 1 << (31 - bit));
            if line_put(ls, mfc, ea, LINE) {
                let number = BITS * line + 8 * (at - LINE) + bit;
                return start.wrapping_add(number * SIZES[pool]);
            }
        }
    }
    0
}

/// Takes `size` bytes of the frame's memory (0x978).
fn take(ls: &mut Ls, mfc: &mut dyn LockMfc, given: &Given, size: u32) -> u32 {
    loop {
        line_get(ls, mfc, given.count, LINE);
        let taken = ls.w(LINE);
        ls.set_w(LINE, taken.wrapping_add((size + 15) & !15));
        if line_put(ls, mfc, given.count, LINE) {
            return taken.wrapping_add(given.memory);
        }
    }
}

/// How far `a` is from `b`.
fn distance(f: Fpu, a: W, b: W) -> u32 {
    let square = run!(f, |o| square(o, a, b));
    if gt(square, 0) {
        f.fm(inv_sqrt(f, square), square)
    } else {
        0
    }
}

#[inline(always)]
fn square<L: Lanes>(o: &mut L, a: W, b: W) -> u32 {
    let d = o.fs(L::v(a), L::v(b));
    let d = o.fm(d, d);
    L::w(L::flush(sum(o, d)))[0]
}

/// Makes the sphere anew where its thing is, half a unit too large, when the thing has left it
/// (0x5820).
fn follow(ls: &mut Ls, f: Fpu, at: u32) {
    const MADE: u32 = 43;
    const CHANGED: u32 = 45;
    let own = ls.w(at + RADIUS + 4);
    let now = ls.q(at + 16);
    set_byte(ls, at + CHANGED, 0);
    if byte(ls, at + MADE) != 0 {
        let reach = f.fa(distance(f, ls.q(at).0, now.0), own);
        if !gt(reach, ls.w(at + RADIUS)) {
            return;
        }
    }
    ls.set_q(at, now);
    ls.set_w(at + RADIUS, f.fa(own, HALF));
    set_byte(ls, at + 41, 0);
    set_byte(ls, at + 42, 0);
    set_byte(ls, at + MADE, 1);
    set_byte(ls, at + CHANGED, 1);
}

/// Goes through the frame's things from `first` on, by the link at `next`: each comes to `at`, and
/// `each` is told where it is in main memory.
fn items(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    first: u32,
    at: u32,
    next: u32,
    mut each: impl FnMut(&mut Ls, &mut dyn LockMfc, u32),
) {
    let mut item = first;
    if item == 0 {
        return;
    }
    loop {
        bring(ls, mfc, at, item, ITEM);
        each(ls, mfc, item);
        item = ls.w(at + next);
        if item == first {
            return;
        }
    }
}

/// Has every sphere follow its thing (0x6B80).
fn spheres(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, given: &Given) {
    let mark = HEAP.mark(ls);
    let frame = HEAP.take(ls, FRAME);
    bring(ls, mfc, frame, given.frame, FRAME);
    let at = HEAP.take(ls, ITEM);
    let sphere = HEAP.take(ls, SPHERE);
    let first = ls.w(frame + FIRST);
    items(ls, mfc, first, at, NEXT_MOVING, |ls, mfc, _| {
        let ea = ls.w(at + RAGDOLL_OF);
        if ea != 0 {
            bring(ls, mfc, sphere, ea, SPHERE);
            follow(ls, f, sphere);
            if byte(ls, sphere + 45) != 0 {
                send(ls, mfc, sphere, ea, SPHERE);
            }
        }
    });
    HEAP.back(ls, mark);
}

/// What a thing does in its group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// It has no ragdoll, and gets one when something near it moves.
    Still,
    /// It moves by itself.
    Moves,
    /// It was still, and something near it moves.
    Woken,
}

/// A thing in the frame's list: its sphere, its address, what it does and its group.
struct Node {
    sphere: W,
    item: u32,
    kind: Kind,
    group: Option<usize>,
}

/// Things that are worked out together, the last to come first; whether any of them moves; and
/// their state in main memory.
#[derive(Default)]
struct Group {
    nodes: Vec<usize>,
    moves: bool,
    state: u32,
}

/// The things of the frame's list, the last first.
fn nodes(ls: &mut Ls, mfc: &mut dyn LockMfc, frame: u32) -> Vec<Node> {
    let at = HEAP.take(ls, ITEM);
    let body = HEAP.take(ls, SPHERE);
    let first = ls.w(frame + FIRST);
    let mut all = Vec::new();
    items(ls, mfc, first, at, NEXT, |ls, mfc, item| {
        // The things' own room in the original, which stays taken.
        let node = HEAP.take(ls, 32);
        let ea = ls.w(at + RAGDOLL_OF);
        let (sphere, kind) = if ea == 0 {
            let thing = ls.w(at + MODEL);
            bring(ls, mfc, node, thing.wrapping_add(112), 16);
            (ls.q(node).0, Kind::Still)
        } else {
            bring(ls, mfc, body, ea, SPHERE);
            let [x, y, z, _] = ls.q(body).0;
            ([x, y, z, ls.w(body + RADIUS)], Kind::Moves)
        };
        all.push(Node {
            sphere,
            item,
            kind,
            group: None,
        });
    });
    all.reverse();
    all
}

/// Whether two spheres overlap.
#[inline(always)]
fn overlap<L: Lanes>(o: &mut L, a: W, b: W) -> bool {
    let (a, b) = (L::v(a), L::v(b));
    let (apart, sizes) = (o.fs(a, b), o.fa(a, b));
    let (apart, sizes) = (o.fm(apart, apart), o.fm(sizes, sizes));
    let apart = sum(o, apart);
    L::w(L::gt_spu(sizes, apart))[3] != 0
}

/// The groups of the things whose spheres overlap, straight or through others, the last made first
/// (0x45A0). A thing that nothing touches is a group of its own.
fn pairs(ls: &mut Ls, f: Fpu, nodes: &mut [Node]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    // Where the original has a group or a link, there's room for it.
    let link = |ls: &mut Ls, groups: &mut Vec<Group>, nodes: &mut [Node], g: usize, n: usize| {
        HEAP.take(ls, 16);
        groups[g].nodes.insert(0, n);
        nodes[n].group = Some(g);
    };
    let new = |ls: &mut Ls, groups: &mut Vec<Group>| {
        HEAP.take(ls, 16);
        groups.push(Group::default());
        groups.len() - 1
    };
    for a in 0..nodes.len() {
        for b in a + 1..nodes.len() {
            let (one, other) = (nodes[a].sphere, nodes[b].sphere);
            if !run!(f, |o| overlap(o, one, other)) {
                continue;
            }
            let g = match (nodes[a].group, nodes[b].group) {
                (None, None) => {
                    let g = new(ls, &mut groups);
                    link(ls, &mut groups, nodes, g, a);
                    link(ls, &mut groups, nodes, g, b);
                    g
                }
                (Some(g), None) => {
                    link(ls, &mut groups, nodes, g, b);
                    g
                }
                (None, Some(g)) => {
                    link(ls, &mut groups, nodes, g, a);
                    g
                }
                (Some(g), Some(from)) if g != from => {
                    for n in std::mem::take(&mut groups[from].nodes) {
                        groups[g].nodes.insert(0, n);
                        nodes[n].group = Some(g);
                    }
                    g
                }
                // The original then marks the group at address 0.
                (Some(_), Some(_)) => {
                    let moves = [a, b].iter().any(|&n| nodes[n].kind == Kind::Moves);
                    ls.set_w(12, ls.w(12) | u32::from(moves));
                    continue;
                }
            };
            groups[g].moves |= [a, b].iter().any(|&n| nodes[n].kind == Kind::Moves);
        }
    }
    for n in 0..nodes.len() {
        if nodes[n].group.is_none() {
            let g = new(ls, &mut groups);
            link(ls, &mut groups, nodes, g, n);
            groups[g].moves = nodes[n].kind == Kind::Moves;
        }
    }
    groups.reverse();
    groups
}

/// Groups the things and makes a state for each group that moves (0x4378).
fn group(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, given: &Given) {
    let mark = HEAP.mark(ls);
    let frame = HEAP.take(ls, FRAME);
    bring(ls, mfc, frame, given.frame, FRAME);
    let mut nodes = nodes(ls, mfc, frame);
    let mut groups = pairs(ls, f, &mut nodes);
    groups.retain(|g| g.moves && !g.nodes.is_empty());
    for group in &groups {
        for &n in &group.nodes {
            if nodes[n].kind != Kind::Moves {
                nodes[n].kind = Kind::Woken;
                let new = take_one(ls, mfc, given, 0);
                ragdoll::make(ls, mfc, f, given, &nodes[n], new);
            }
        }
    }
    for group in &mut groups {
        group.state = state::make(ls, mfc, given, group.nodes.iter().map(|&n| &nodes[n]));
    }
    for group in &groups {
        let items: Vec<u32> = group.nodes.iter().map(|&n| nodes[n].item).collect();
        state::objects(ls, mfc, f, given, group.state, &items);
    }
    HEAP.back(ls, mark);
}

/// Tells every thing with a sphere what is near it (0x6F38).
fn surroundings(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, given: &Given) {
    let mark = HEAP.mark(ls);
    let frame = HEAP.take(ls, FRAME);
    bring(ls, mfc, frame, given.frame, FRAME);
    let at = HEAP.take(ls, ITEM);
    let first = ls.w(frame + FIRST);
    items(ls, mfc, first, at, NEXT_MOVING, |ls, mfc, _| {
        let ea = ls.w(at + RAGDOLL_OF);
        if ea != 0 {
            near::run(ls, mfc, f, given, ea);
        }
    });
    HEAP.back(ls, mark);
}

/// Whether the kernel takes a call: the stack pointer is where the frames fit, and the program that
/// searches the world is the one there is Rust for. `word` reads main memory.
pub fn supported(r: &Regs, word: impl Fn(u32) -> u32) -> bool {
    let [r1, program] = [1, 4].map(|i: usize| r[i][0]);
    r1 & 15 == 0
        && (0x3_F000..0x3_FFE0).contains(&r1)
        && program & 15 == 0
        && program != 0
        && search::is_known(program, word)
}

/// The job (0x5610).
pub fn run(ls: &mut Ls, r: &Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    let [query, _, frame, world, pools, starts, count, memory] =
        std::array::from_fn(|i| r[3 + i][0]);
    let given = Given {
        query,
        frame,
        world,
        pools,
        starts,
        count,
        memory,
    };
    let size = ls.w(FREE_SIZE);
    let free = if size as i32 > 0 { FREE } else { 0 };
    let last = ls.w(HEAP.0 + 12);
    ls.set_q(HEAP.0, Q([0, size, free, last]));
    spheres(ls, mfc, f, &given);
    group(ls, mfc, f, &given);
    surroundings(ls, mfc, f, &given);
}
