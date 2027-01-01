//! A group's state for the physics job: a record for each of its things, with its bodies and joints
//! copied to the frame's memory (0x2DF8), and one for each of the world's own things near it
//! (0x2128). `physics::load` reads them.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::super::effects::ops::length;
use super::super::fields::{HALF, LockMfc, half, set_half};
use super::super::lanes::{Lanes, ONE, SIGN, run};
use super::super::particles::parent::{sum, words};
use super::super::spu_ops::W;
use super::ragdoll::{BONES, FLAGS, ITEM_OF, PART, PART_FLAGS, PART_SIZE, PARTS, ROOT_BONE};
use super::{
    BEFORE, BONE, FIRST, FRAME, Given, HEAP, ITEM, Kind, MODEL, MOST_NEAR, NEAR, NEXT_MOVING, Node,
    RADIUS, RAGDOLL, RAGDOLL_OF, SPHERE, STATE, THING, bring, search, send, take, take_one,
};
use crate::jobs::physics::load::{BODY, byte, set_byte};

/// In the state: a record for each thing, how many bodies and joints there are and how many
/// things, what is asked of the solver, and the last state before it.
const RECORD: u32 = 96;
const RECORDS: u32 = 128;
const BODIES: u32 = 0x18BE;
const JOINTS: u32 = 0x18C0;
const THINGS: u32 = 0x18C2;
const MODE: u32 = 0x18C4;
const STATE_BEFORE: u32 = 0x1900;
const MOST_THINGS: u32 = 64;
/// What the game fills an address it hasn't set with.
const UNSET: u32 = 0xDEAD_DEAD;

/// In the frame's header, the last state; in a thing, that header, its flags, what of it is in
/// play and its joints, whose addresses follow.
const LAST_STATE: u32 = 632;
const HEADER_OF: u32 = 616;
const THING_FLAGS: u32 = 648;
const PLAYS: u32 = 0x260;
const JOINT_COUNT: u32 = 654;
const JOINT_OF: u32 = 0x1C0;
const JOINT: u32 = 208;

/// In a record: which of its things count, a bit each; its bodies, its joints, where which body a
/// part became is, how many of each, and its flags.
const COUNTS: u32 = 0x40;
const BODIES_AT: u32 = 0x30;
const JOINTS_AT: u32 = 0x34;
const PLACES_AT: u32 = 0x50;
const RECORD_JOINTS: u32 = 0x5A;
const RECORD_BODIES: u32 = 0x5B;
const RECORD_FLAGS: u32 = 0x5E;
/// The things' own shapes: 80 bytes each.
const SHAPE: u32 = 80;

fn pair(ls: &Ls, at: u32) -> u64 {
    u64::from(ls.w(at)) << 32 | u64::from(ls.w(at + 4))
}

fn set_pair(ls: &mut Ls, at: u32, to: u64) {
    ls.set_w(at, (to >> 32) as u32);
    ls.set_w(at + 4, to as u32);
}

/// A state with nothing in it.
fn clear(ls: &mut Ls, at: u32, own: u32) {
    ls.set_q(at + 0x40, Q([!0; 4]));
    ls.set_q(at + 0x1880, Q([0; 4]));
    ls.set_w(at + 0x1890, 0);
    for by in [0x189C, 0x18A0, 0x18A4, 0x18A8, 0x18AC, 0x18B4] {
        ls.set_w(at + by, UNSET);
    }
    ls.set_w(at + 0x18B0, own);
    set_half(ls, at + BODIES, 0);
    set_half(ls, at + JOINTS, 0);
    set_byte(ls, at + THINGS, 0);
    set_byte(ls, at + MODE, 0);
    ls.set_w(at + STATE_BEFORE, 0);
}

/// Makes the state of a group's things; where it is in main memory.
pub fn make<'a>(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    given: &Given,
    nodes: impl Iterator<Item = &'a Node>,
) -> u32 {
    let start = HEAP.mark(ls);
    let state = HEAP.take(ls, STATE);
    let own = take_one(ls, mfc, given, 2);
    bring(ls, mfc, state, own, STATE);
    clear(ls, state, own);
    let header = HEAP.take(ls, FRAME);
    let mut header_at = 0;
    for node in nodes {
        let mark = HEAP.mark(ls);
        let thing = HEAP.take(ls, THING);
        bring(ls, mfc, thing, node.item, THING);
        add(ls, mfc, given, own, [state, thing]);
        if header_at == 0 {
            header_at = ls.w(thing + HEADER_OF);
            bring(ls, mfc, header, header_at, FRAME);
        }
        if node.kind == Kind::Woken {
            join_list(ls, mfc, [header, thing, node.item]);
        }
        HEAP.back(ls, mark);
    }
    let last = ls.w(header + LAST_STATE);
    ls.set_w(state + STATE_BEFORE, last);
    ls.set_w(header + LAST_STATE, own);
    send(ls, mfc, header, header_at, FRAME);
    send(ls, mfc, state, own, STATE);
    HEAP.back(ls, start);
    own
}

/// Puts a thing that was still last in the list of those that move.
fn join_list(ls: &mut Ls, mfc: &mut dyn LockMfc, [header, thing, item]: [u32; 3]) {
    let first = ls.w(header + FIRST);
    if first == 0 {
        ls.set_w(header + FIRST, item);
        ls.set_w(thing + NEXT_MOVING, item);
        ls.set_w(thing + BEFORE, item);
        send(ls, mfc, thing, item, THING);
        return;
    }
    let head = HEAP.take(ls, ITEM);
    let tail = HEAP.take(ls, ITEM);
    bring(ls, mfc, head, first, ITEM);
    let last = ls.w(head + BEFORE);
    if last == first {
        ls.set_w(head + NEXT_MOVING, item);
    } else {
        bring(ls, mfc, tail, last, ITEM);
        ls.set_w(tail + NEXT_MOVING, item);
    }
    ls.set_w(thing + NEXT_MOVING, first);
    ls.set_w(thing + BEFORE, last);
    ls.set_w(head + BEFORE, item);
    if last != first {
        send(ls, mfc, tail, last, ITEM);
    }
    send(ls, mfc, head, first, ITEM);
    send(ls, mfc, thing, item, THING);
}

/// Adds a thing to the state.
fn add(ls: &mut Ls, mfc: &mut dyn LockMfc, given: &Given, own: u32, [state, thing]: [u32; 2]) {
    let start = HEAP.mark(ls);
    let ragdoll = HEAP.take(ls, RAGDOLL);
    let model = HEAP.take(ls, 384);
    let shape = HEAP.take(ls, 256);
    let bones = HEAP.take(ls, SPHERE);
    let (ragdoll_at, model_at) = (ls.w(thing + RAGDOLL_OF), ls.w(thing + MODEL));
    bring(ls, mfc, ragdoll, ragdoll_at, RAGDOLL);
    bring(ls, mfc, model, model_at, 384);
    let from = ls.w(model + 84);
    bring(ls, mfc, shape, from, 256);
    let from = ls.w(shape + 40);
    bring(ls, mfc, bones, from, SPHERE);

    let number = byte(ls, state + THINGS);
    set_byte(ls, state + THINGS, number + 1);
    set_byte(ls, ragdoll + 6856, number);
    set_byte(ls, state + number, 0);
    let at = state + RECORDS + RECORD * number;
    let flags = ls.w(thing + THING_FLAGS);
    let item = ls.w(ragdoll + ITEM_OF);
    let w = |ls: &Ls, at: u32| ls.w(at);
    let record = [
        [w(ls, model + 280), w(ls, model + 284), !0, !0],
        [
            model_at,
            w(ls, model + 152),
            w(ls, bones + 12),
            w(ls, model + 132),
        ],
        [ragdoll_at, w(ls, shape + 148), 0, ONE],
        [
            w(ls, at + BODIES_AT),
            w(ls, at + JOINTS_AT),
            w(ls, model + 0xD0),
            w(ls, shape + 100),
        ],
        [0, 0, item.wrapping_add(32), item.wrapping_add(128)],
    ];
    for (i, q) in (0..).zip(record) {
        ls.set_q(at + 16 * i, Q(q));
    }
    ls.set_w(at + PLACES_AT, 0);
    let size = w(ls, model + 0x80);
    ls.set_w(at + 0x54, size);
    let count = half(ls, bones);
    set_half(ls, at + 0x58, count);
    let first = half(ls, state + BODIES);
    set_byte(ls, at + 0x5C, first);
    let names = byte(ls, shape + 0x93);
    set_byte(ls, at + 0x5D, names);
    set_byte(ls, at + RECORD_FLAGS, 0);
    set_byte(ls, at + 0x5F, 0);

    let mark = HEAP.mark(ls);
    if flags & 0x4000 != 0 && (ls.w(thing + PLAYS), ls.w(thing + PLAYS + 4)) != (0, 0) {
        in_play(ls, mfc, at, [model, shape]);
    }
    HEAP.back(ls, mark);
    let more = if flags & 0x400 != 0 { 16 } else { 0 };
    let kept = byte(ls, at + RECORD_FLAGS);
    set_byte(ls, at + RECORD_FLAGS, (kept | 12) & !(2 | 32) | more);

    let parts = byte(ls, thing + PARTS);
    let size = parts * BODY;
    let bodies = HEAP.take(ls, size);
    let bodies_at = take(ls, mfc, given, size);
    set_byte(ls, at + RECORD_BODIES, 0);
    ls.set_w(at + BODIES_AT, bodies_at);
    let mark = HEAP.mark(ls);
    let to = Bodies {
        state,
        thing,
        ragdoll,
        record: at,
        bodies,
        number,
    };
    let made = to.fill(ls, mfc);
    HEAP.back(ls, mark);

    if !made.rooted {
        let flags = byte(ls, at + RECORD_FLAGS);
        set_byte(ls, at + RECORD_FLAGS, flags | 32);
    }
    let flags = byte(ls, ragdoll + FLAGS);
    set_byte(ls, ragdoll + FLAGS, flags | 1);
    let joints = byte(ls, thing + JOINT_COUNT);
    set_byte(ls, at + RECORD_JOINTS, joints);
    ls.set_w(at + JOINTS_AT, item.wrapping_add(PART_SIZE));
    if joints != 0 {
        let all = half(ls, state + JOINTS);
        set_half(ls, state + JOINTS, all + joints);
    }
    if byte(ls, at + RECORD_BODIES) != parts {
        renumber(ls, mfc, given, [at, thing, joints], &made);
    }

    ls.set_w(ragdoll + 0x1AB0, own);
    send(ls, mfc, ragdoll, ragdoll_at, RAGDOLL);
    if size != 0 {
        send(ls, mfc, bodies, bodies_at, size);
    }
    HEAP.back(ls, start);
}

/// Which of the thing's own shapes count: those of a kind that does, and by the bone each is at.
fn in_play(ls: &mut Ls, mfc: &mut dyn LockMfc, at: u32, [model, shape]: [u32; 2]) {
    const NO_BONE: u32 = 0xFF;
    let header = HEAP.take(ls, 128);
    let from = ls.w(model + 128);
    bring(ls, mfc, header, from, 128);
    let (from, size) = (ls.w(header + 32), half(ls, header + 36));
    let shapes = HEAP.take(ls, size);
    bring(ls, mfc, shapes, from, size);
    let size = ls.w(shape + 0x90);
    let mut groups = 0;
    if size != 0 {
        let size = size.wrapping_add(15) & !15;
        groups = HEAP.take(ls, size);
        let from = ls.w(shape + 148);
        bring(ls, mfc, groups, from, size);
    }
    let first = shapes + half(ls, shapes);
    for i in 0..half(ls, shapes + 2).min(64) {
        let shape = first + SHAPE * i;
        let bone = byte(ls, shape + 3);
        let wanted = pair(ls, at);
        let group = match bone {
            0..128 => byte(ls, groups + bone),
            _ => 64,
        };
        let on = if bone == NO_BONE {
            wanted & 1 != 0
        } else {
            group < 64 && wanted >> group & 1 != 0
        };
        if on && byte(ls, shape + 10) & 0x88 == 8 {
            let counts = pair(ls, at + COUNTS) | 1 << i;
            set_pair(ls, at + COUNTS, counts);
        }
    }
}

/// Where a thing's bodies go.
struct Bodies {
    state: u32,
    thing: u32,
    ragdoll: u32,
    record: u32,
    bodies: u32,
    number: u32,
}

/// What became of a thing's parts: the body each is, none (0xFF) for those that have no bone; a
/// flag for the joints at each; and whether the root is among them.
struct Made {
    places: [u8; 256],
    held: [u8; 256],
    rooted: bool,
}

impl Bodies {
    /// Makes a body of every part with a bone.
    fn fill(&self, ls: &mut Ls, mfc: &mut dyn LockMfc) -> Made {
        let &Self {
            state,
            thing,
            ragdoll,
            record,
            bodies,
            number,
        } = self;
        let mut made = Made {
            places: [0xFF; 256],
            held: [0; 256],
            rooted: false,
        };
        let mut done = 0;
        let more = if ls.w(thing + THING_FLAGS) & 4 != 0 {
            2
        } else {
            0
        };
        for i in 0..byte(ls, thing + PARTS) {
            let bone_at = ls.w(ragdoll + BONES + 4 * i);
            if bone_at == 0 {
                continue;
            }
            let part = HEAP.take(ls, PART_SIZE);
            let bone = HEAP.take(ls, BONE);
            let from = ls.w(thing + PART + 4 * i);
            bring(ls, mfc, part, from, PART_SIZE);
            bring(ls, mfc, bone, bone_at, BONE);
            let root = bone_at == ls.w(ragdoll + ROOT_BONE);
            made.rooted |= root;
            let to = bodies + BODY * done;
            body(ls, [part, bone, to], root);

            let all = half(ls, state + BODIES);
            set_byte(ls, to + 0x15F, number);
            set_half(ls, to + 0x14C, all);
            let kind = ls.w(thing + 0x274);
            ls.set_w(to + 0x164, kind);
            set_byte(ls, to + 0x168, 0);
            // Which of the state's bodies the thing's own flag is for.
            let bits = state + 0x40 + (all >> 3);
            let bit = 1 << (all & 7);
            let kept = byte(ls, bits) & !bit;
            let on = byte(ls, ragdoll + FLAGS) & 32 != 0;
            set_byte(ls, bits, kept | if on { bit } else { 0 });
            let flags = half(ls, to + 0x14E) | more;
            set_half(ls, to + 0x14E, flags);
            if flags & 1 != 0 {
                let mode = byte(ls, state + MODE);
                set_byte(ls, state + MODE, mode | 8);
                let moves = pair(ls, record + 8) & !1u64.checked_shl(done).unwrap_or(0);
                set_pair(ls, record + 8, moves);
            }
            set_half(ls, state + BODIES, all + 1);
            made.places[i as usize] = done as u8;
            made.held[i as usize] = (ls.w(part + PART_FLAGS) >> 9 & 1) as u8 * 8;
            done += 1;
            set_byte(ls, record + RECORD_BODIES, done);
        }
        made
    }
}

/// A body of a part and its bone (0x6F8).
fn body(ls: &mut Ls, [part, bone, to]: [u32; 3], root: bool) {
    let copies = [
        (part + 0x30, 0x00),
        (part + 0x40, 0x10),
        (part + 0x50, 0x20),
        (bone + 0x50, 0x30),
        (bone + 0x60, 0x40),
        (bone + 0x30, 0x50),
        (bone + 0x40, 0x60),
        (bone + 0x70, 0x70),
        (bone + 0x80, 0x80),
        (part + 0x110, 0x90),
        (part + 0x100, 0xA0),
        (part + 0x60, 0xB0),
        (part + 0x140, 0xC0),
        (bone + 0xB0, 0xD0),
        (bone + 0xC0, 0xE0),
        (part + 0x130, 0xF0),
        (part + 0x120, 0x100),
    ];
    for (from, by) in copies {
        let q = ls.q(from);
        ls.set_q(to + by, q);
    }
    ls.set_w(to + 0xBC, ONE);
    let words = [
        (bone + 0xD0, 0x110),
        (bone + 0xD4, 0x114),
        (part + 0x154, 0x11C),
        (part + 0x70, 0x120),
        (part + 0x74, 0x124),
        (part + 0x168, 0x128),
        (part + 0x164, 0x12C),
        (part + 0x16C, 0x130),
        (part + 0x170, 0x134),
        (bone + 0xF4, 0x138),
        (part + 0x15C, 0x13C),
        (part + 0x160, 0x140),
        (part + 0x188, 0x144),
        (part + 0x158, 0x148),
        (part + 0x180, 0x150),
        (part + 0x184, 0x154),
        (bone + 0xE4, 0x158),
    ];
    for (from, by) in words {
        let w = ls.w(from);
        ls.set_w(to + by, w);
    }
    ls.set_w(to + 0x118, 0);
    let flags = ls.w(part + PART_FLAGS);
    set_half(ls, to + 0x14E, !flags >> 6 & 1 | flags & 0x800);
    let bytes = [
        u32::from(byte(ls, part + 0x196) != 0),
        byte(ls, part + 0x1B3),
        root.into(),
    ];
    for (by, x) in (0x15C..).zip(bytes) {
        set_byte(ls, to + by, x);
    }
    set_byte(ls, to + 0x16A, 0);
    for (from, by) in [(0x195, 0x16B), (0x197, 0x16C)] {
        let x = byte(ls, part + from);
        set_byte(ls, to + by, x);
    }
}

/// When some parts have no body: which body each part became, and joints of their own, that keep
/// their bodies' flags, for the physics job.
fn renumber(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    given: &Given,
    [at, thing, count]: [u32; 3],
    made: &Made,
) {
    let places = HEAP.take(ls, 256);
    let places_at = take(ls, mfc, given, 256);
    ls.set_w(at + PLACES_AT, places_at);
    set_byte(ls, at + 0x5F, 0xFF);
    // Behind a list of their addresses.
    let list = (4 * count + 127) & !127;
    let size = list + JOINT * count;
    let joints = HEAP.take(ls, size);
    let joints_at = take(ls, mfc, given, size);
    ls.set_w(at + JOINTS_AT, joints_at);
    // The original leaves what its stack held past the thing's parts.
    for (i, four) in (0..).zip(made.places.as_chunks().0) {
        ls.set_w(places + 4 * i, u32::from_be_bytes(*four));
    }
    let joint = HEAP.take(ls, JOINT);
    for i in 0..count {
        let from = ls.w(thing + JOINT_OF + 4 * i);
        bring(ls, mfc, joint, from, JOINT);
        let by = list + JOINT * i;
        for k in (0..JOINT).step_by(16) {
            let q = ls.q(joint + k);
            ls.set_q(joints + by + k, q);
        }
        ls.set_w(joints + 4 * i, joints_at.wrapping_add(by));
        let to = joints + by;
        let part = byte(ls, to + 23);
        if part != 0xFF {
            let flags = byte(ls, to + 21) | u32::from(made.held[part as usize]);
            set_byte(ls, to + 21, flags);
        }
    }
    send(ls, mfc, places, places_at, 256);
    send(ls, mfc, joints, joints_at, size);
}

/// The sphere round both: its middle and its size, or the first when it reaches as far.
#[inline(always)]
fn round_both<L: Lanes>(o: &mut L, first: (W, u32), next: (W, u32)) -> (W, u32) {
    /// About 1e-7.
    const NEAR_NOTHING: u32 = 0x33D6_0000;
    let half = L::dup(HALF);
    let (at, to) = (L::v(first.0), L::v(next.0));
    let way = o.fs(to, at);
    let square = o.fm(way, way);
    let square = sum(o, square);
    let some = L::gt_spu(square, L::dup(NEAR_NOTHING));
    let inverse = L::rsqrt(L::sel(some, square, L::dup(ONE)));
    let y2 = o.fm(inverse, inverse);
    let y = o.fm(inverse, half);
    let rest = o.fnms(L::sel(some, square, L::dup(ONE)), y2, L::dup(ONE));
    let inverse = o.fma(rest, y, inverse);
    let along = o.fm(way, inverse);
    let along = L::sel(some, along, L::v([ONE, 0, 0, 0]));
    let far = o.fma(L::dup(next.1), along, to);
    let near = o.fma(L::dup(first.1 ^ SIGN), along, at);
    let across = o.fs(near, far);
    let middle = o.fa(near, far);
    let middle = o.fm(middle, half);
    let square = o.fm(across, across);
    let square = sum(o, square);
    let size = length(o, square);
    let size = o.fm(size, half);
    let size_is = words::<L>(size)[0];
    if L::w(L::gt_spu(size, L::dup(first.1)))[0] != 0 {
        (words::<L>(middle), size_is)
    } else {
        first
    }
}

/// Adds the world's things that are near the group (0x2128).
pub fn objects(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, given: &Given, own: u32, items: &[u32]) {
    const KINDS: u32 = 0x44_0000;
    let start = HEAP.mark(ls);
    let state = HEAP.take(ls, STATE);
    bring(ls, mfc, state, own, STATE);
    let sphere = HEAP.take(ls, SPHERE);
    let item = HEAP.take(ls, ITEM);
    let object = HEAP.take(ls, 128);
    let world = HEAP.take(ls, 128);
    let to = Object {
        state,
        model: HEAP.take(ls, 384),
        shape: HEAP.take(ls, 256),
        bones: HEAP.take(ls, SPHERE),
        body: HEAP.take(ls, 16),
    };
    let mut round = None;
    for &from in items {
        bring(ls, mfc, item, from, ITEM);
        let from = ls.w(item + RAGDOLL_OF);
        bring(ls, mfc, sphere, from, SPHERE);
        let [x, y, z, _] = ls.q(sphere).0;
        let next = ([x, y, z, 0], ls.w(sphere + RADIUS));
        round = Some(match round {
            None => next,
            Some(first) => run!(f, |o| round_both(o, first, next)),
        });
    }
    let Some(([x, y, z, _], size)) = round else {
        HEAP.back(ls, start);
        return;
    };
    let near = HEAP.take(ls, NEAR);
    let round = [x, y, z, size];
    let count = search::near(ls, mfc, f, given, near, KINDS, round);
    bring(ls, mfc, world, given.world, 128);
    let mut model_at = 0;
    for i in 0..count.min(MOST_NEAR) {
        if byte(ls, state + THINGS) >= MOST_THINGS {
            break;
        }
        let from = ls.w(near + 4 * i);
        bring(ls, mfc, object, from, 128);
        if byte(ls, object + 0x26) != 0x12 {
            continue;
        }
        // Past the last, the original goes on with the one before.
        let number = ls.w(object + 0x28);
        let last = ls.w(world + 24) as i32;
        if i64::from(number & 0xFFFF) <= i64::from(last) {
            model_at = ls.w(world).wrapping_add(384 * (number & 0xFFFF));
            bring(ls, mfc, to.model, model_at, 384);
            if ls.w(to.model + 68) != number {
                continue;
            }
        }
        if to.is_fixed(ls, mfc) {
            to.add(ls, mfc, model_at);
        }
    }
    send(ls, mfc, state, own, STATE);
    HEAP.back(ls, start);
}

/// Where one of the world's things is worked on.
struct Object {
    state: u32,
    model: u32,
    shape: u32,
    bones: u32,
    body: u32,
}

impl Object {
    /// Whether it's not one of those that have a ragdoll or bodies of their own.
    fn is_fixed(&self, ls: &mut Ls, mfc: &mut dyn LockMfc) -> bool {
        let from = ls.w(self.model + 0x130);
        if from == 0 {
            return true;
        }
        let at = self.body;
        bring(ls, mfc, at, from, 16);
        ls.w(at + 4) == 0 && ls.w(at + 8) == 0 && byte(ls, at + 13) != 2
    }

    fn add(&self, ls: &mut Ls, mfc: &mut dyn LockMfc, model_at: u32) {
        let &Self {
            state,
            model,
            shape,
            bones,
            ..
        } = self;
        let from = ls.w(model + 84);
        bring(ls, mfc, shape, from, 256);
        let from = ls.w(shape + 40);
        bring(ls, mfc, bones, from, SPHERE);
        let number = byte(ls, state + THINGS);
        set_byte(ls, state + THINGS, number + 1);
        set_byte(ls, state + number, 0);
        let at = state + RECORDS + RECORD * number;
        let words = [
            (0x00, ls.w(model + 280)),
            (0x04, ls.w(model + 284)),
            (0x10, model_at),
            (0x14, ls.w(model + 152)),
            (0x18, ls.w(bones + 12)),
            (0x1C, ls.w(model + 132)),
            (0x20, 0),
            (0x24, ls.w(shape + 148)),
            (0x28, 0),
            (0x30, 0),
            (0x34, 0),
            (0x38, ls.w(model + 0xD0)),
            (0x3C, 0),
            (0x48, 0),
            (0x54, ls.w(model + 0x80)),
        ];
        for (by, x) in words {
            ls.set_w(at + by, x);
        }
        let count = half(ls, bones);
        set_half(ls, at + 0x58, count);
        let names = byte(ls, shape + 0x93);
        let flags = if ls.w(model + 104) & 0x8000 != 0 {
            2
        } else {
            0
        };
        for (by, x) in [
            (0x5A, 0),
            (0x5B, 0),
            (0x5C, 0),
            (0x5D, names),
            (0x5E, flags),
        ] {
            set_byte(ls, at + by, x);
        }
    }
}
