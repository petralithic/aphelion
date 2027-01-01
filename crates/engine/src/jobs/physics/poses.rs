//! What a run ends with: each ragdoll's matrices made from where its bodies are, and put back.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::bones::{by, follow, inverse_root, quaternion, set_rows, undo};
use super::load::{BODIES, BODY, FLAGS, Heap, RAGDOLL, RAGDOLLS, bring, byte, get, put, share};
use super::shapes::rows;
use crate::jobs::fields::LockMfc;
use crate::jobs::lanes::{Lanes, ONE, SIGN, run};
use crate::jobs::particles::parent::{from_quaternion, sum, words};
use crate::jobs::particles::whole;
use crate::jobs::simd::map;
use crate::jobs::spu_ops::W;

/// Three rows a body brings instead of its own.
const ROWS: u32 = 0x1_CA90;
const BONE: u32 = 592;
/// The caller's frame here, and where in it a bone's new matrix is.
const FRAME: u32 = 1040;
const NOW: u32 = 160;

/// A ragdoll's bones as they come from main memory.
struct Bones {
    bones: u32,
    /// Which bones have a body, a halfword each, and how much each follows its own.
    bodies: u32,
    weights: u32,
}

/// `[x, y, z, w]` by the first three of `rows`, and by the last if there is one: `x` first.
#[inline(always)]
fn turned<L: Lanes>(o: &mut L, [x, y, z, _]: W, [a, b, c]: [W; 3]) -> L::V {
    let r = o.fm(L::v(a), L::dup(x));
    let r = o.fma(L::v(b), L::dup(y), r);
    o.fma(L::v(c), L::dup(z), r)
}

/// The rows of a body's own turn.
#[inline(always)]
fn turn_of<L: Lanes>(o: &mut L, q: W) -> [W; 3] {
    let q = L::v(q);
    let square = o.fm(q, q);
    let square = sum4(o, square);
    let root = inverse_root(o, square);
    let q = o.fm(q, root);
    from_quaternion(o, q).map(L::w)
}

/// All four lanes added up, in each lane.
#[inline(always)]
fn sum4<L: Lanes>(o: &mut L, x: L::V) -> L::V {
    let [_, _, _, w] = L::w(x);
    let three = sum(o, x);
    let all = o.fa(three, L::dup(w));
    L::dup(L::w(all)[0])
}

/// A ragdoll's matrix with its origin at `middle` in the body that is at `at`.
#[inline(always)]
fn whole_of<L: Lanes>(o: &mut L, turn: [W; 3], at: W, middle: W, scale: u32) -> [W; 4] {
    let away = o.fm(L::v(middle), L::dup(scale ^ SIGN));
    let away = words::<L>(away);
    let place = turned(o, away, turn);
    let place = o.fa(place, L::v(at));
    let [x, y, z, _] = words::<L>(place);
    [turn[0], turn[1], turn[2], [x, y, z, ONE]]
}

/// Where a body is, `middle` its middle when that's not where it turns round, in the ragdoll whose
/// matrix is at `from`.
#[inline(always)]
fn place_of<L: Lanes>(o: &mut L, turn: [W; 3], at: W, middle: W, from: W, over: u32) -> W {
    let away = o.fs(L::v(at), L::v(from));
    let place = o.fma(L::dup(over), away, L::v(from));
    if L::w(L::gt_spu(L::v(middle), L::dup(0)))[3] == 0 {
        let [x, y, z, _] = middle;
        return [x, y, z, ONE];
    }
    let [x, y, z, _] = words::<L>(place);
    let place = L::v([x, y, z, ONE]);
    let middle = o.fm(L::dup(over), L::v(middle));
    let middle = words::<L>(middle);
    let turned = turned(o, middle, turn);
    let [x, y, z, _] = words::<L>(o.fa(turned, place));
    [x, y, z, ONE]
}

/// The turn of `first` undone, and then `m`.
#[inline(always)]
fn after<L: Lanes>(o: &mut L, first: [W; 4], [a, b, c, at]: [W; 4]) -> [W; 4] {
    let [x, y, z, _] = whole::undo(o, first);
    let [x, y, z] = map!([x, y, z], |r| {
        let r = turned(o, r, [a, b, c]);
        words::<L>(r)
    });
    [x, y, z, at]
}

/// `1 / x`, with one step of refinement.
#[inline(always)]
fn inverse<L: Lanes>(o: &mut L, x: u32) -> u32 {
    let x = L::dup(x);
    let guess = L::recip(x);
    let first = o.fm(L::dup(ONE), guess);
    let left = o.fnms(first, x, L::dup(ONE));
    let r = o.fma(left, guess, first);
    words::<L>(r)[0]
}

/// Brings the bones of the ragdoll at `at`, if it has any.
fn bones_of(ls: &mut Ls, mfc: &mut dyn LockMfc, heap: Heap, at: u32, record: u32) -> Option<Bones> {
    let header = ls.w(at.wrapping_add(0xBC));
    if header == 0 {
        return None;
    }
    let bodies = heap.take(ls, 96);
    let weights = heap.take(ls, 192);
    for (to, by, size) in [(bodies, 0xC8, 96), (weights, 0xCC, 192)] {
        let from = ls.w(at.wrapping_add(by));
        get(ls, mfc, to, from, size);
        mfc.wait_all(1);
    }
    let header = bring(ls, mfc, heap, header, 16);
    mfc.wait_all(1);
    let size = byte(ls, header.wrapping_add(12)) * BONE;
    let from = ls.w(header);
    let bones = bring(ls, mfc, heap, from, size);
    mfc.wait_all(1);
    // A body that is there but isn't moved leaves its bone to follow the one above.
    for i in 0..byte(ls, at.wrapping_add(0xDB)) {
        body(ls, mfc, at, record, i);
        let flags = ls.w(record.wrapping_add(0x14C));
        if flags & 1 == 0 && flags & 0x800 != 0 {
            let bone = bone_of(ls, record);
            let to = bodies.wrapping_add_signed(2 * bone) & !1;
            let at = to & !3;
            let half = 0xFFFF_u32 << (16 - 8 * (to & 2));
            ls.set_w(at, ls.w(at) | half);
        }
    }
    Some(Bones {
        bones,
        bodies,
        weights,
    })
}

/// Brings the ragdoll's body `i` to `record`.
fn body(ls: &mut Ls, mfc: &mut dyn LockMfc, at: u32, record: u32, i: u32) {
    let from = ls.w(at.wrapping_add(0xB0)).wrapping_add(BODY * i);
    get(ls, mfc, record, from, BODY);
    mfc.wait_all(1);
}

/// The bone a body moves, less than 0 for none.
fn bone_of(ls: &Ls, record: u32) -> i32 {
    i32::from(byte(ls, record.wrapping_add(0x15D)) as i8)
}

/// Where a body that is moved by hand is: its place and its turn, by its ragdoll's matrix, or by its
/// bone's if it has one.
#[inline(always)]
fn taken<L: Lanes>(
    o: &mut L,
    middle: W,
    world: [W; 4],
    bone: Option<([W; 4], [W; 4], u32)>,
) -> [W; 2] {
    let Some((rest, matrix, scale)) = bone else {
        let place = turned(o, middle, [world[0], world[1], world[2]]);
        let place = words::<L>(place);
        let place = words::<L>(o.fa(L::v(place), L::v(world[3])));
        return [place, quaternion(o, [world[0], world[1], world[2]])];
    };
    let [x, y, z, _] = middle;
    let m = by(o, [rest[0], rest[1], rest[2], [x, y, z, ONE]], matrix);
    let [a, b, c, place] = by(o, m, world);
    let away = o.fs(L::v(place), L::v(world[3]));
    let place = o.fma(away, L::dup(scale), L::v(world[3]));
    [words::<L>(place), quaternion(o, [a, b, c])]
}

/// Moves the bodies nothing else moves to where their bones are, and puts them back (0xCC88).
pub fn take_in(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, state: u32, heap: Heap) {
    let start = heap.mark(ls);
    share(ls, mfc, state);
    for i in 0..byte(ls, state.wrapping_add(RAGDOLLS)) {
        if byte(ls, state.wrapping_add(i)) != 0 {
            continue;
        }
        let at = state.wrapping_add(RAGDOLL * i);
        let w = |ls: &Ls, by: u32| ls.w(at.wrapping_add(by));
        let mark = heap.mark(ls);
        let size = u32::from(ls.h(at.wrapping_add(0xD8))) << 6;
        let [world, matrices, rest] = [(0x90, 64), (0x94, size), (0x98, size)].map(|(by, size)| {
            let from = w(ls, by);
            let to = bring(ls, mfc, heap, from, size);
            mfc.wait_all(1);
            to
        });
        let from = w(ls, 0xBC);
        let header = bring(ls, mfc, heap, from, 16);
        mfc.wait_all(1);
        let size = byte(ls, header.wrapping_add(12)) * BONE;
        let from = ls.w(header);
        let bones = bring(ls, mfc, heap, from, size);
        mfc.wait_all(1);
        let record = heap.take(ls, BODY);
        for j in 0..byte(ls, at.wrapping_add(0xDB)) {
            body(ls, mfc, at, record, j);
            if ls.w(record.wrapping_add(0x14C)) & 1 == 0 {
                let bone = bone_of(ls, record);
                let own = bone >= 0 && byte(ls, record.wrapping_add(0x15E)) != 0;
                let middle = ls.q(record.wrapping_add(if own { 0xC0 } else { 0xA0 })).0;
                let bone = own.then(|| {
                    let matrix = bones.wrapping_add(bone as u32 * BONE + 580);
                    let by = ls.w(matrix) << 6;
                    let [a, b] = [rest, matrices].map(|m| rows(ls, m.wrapping_add(by)));
                    (a, b, w(ls, 0xB8))
                });
                let m = rows(ls, world);
                let [place, turn] = run!(f, |o| taken(o, middle, m, bone));
                ls.set_q(record.wrapping_add(0x60), Q(place));
                ls.set_q(record.wrapping_add(0x50), Q(turn));
            }
            let to = w(ls, 0xB0).wrapping_add(BODY * j);
            put(ls, mfc, record, to, BODY);
            mfc.wait_all(1);
        }
        heap.back(ls, mark);
    }
    heap.back(ls, start);
}

/// Makes every ragdoll's matrices from its bodies and puts them back (0xB528).
pub fn put_back(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, state: u32, heap: Heap, stack: u32) {
    let start = heap.mark(ls);
    share(ls, mfc, state);
    for i in 0..byte(ls, state.wrapping_add(RAGDOLLS)) {
        // One that is asleep.
        if byte(ls, state.wrapping_add(i)) != 0 {
            continue;
        }
        let at = state.wrapping_add(RAGDOLL * i);
        if byte(ls, at.wrapping_add(FLAGS)) & BODIES == 0 {
            break;
        }
        let mark = heap.mark(ls);
        ragdoll(ls, mfc, f, at, heap, stack.wrapping_sub(FRAME));
        heap.back(ls, mark);
    }
    heap.back(ls, start);
}

fn ragdoll(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, at: u32, heap: Heap, frame: u32) {
    let w = |ls: &Ls, by: u32| ls.w(at.wrapping_add(by));
    let size = u32::from(ls.h(at.wrapping_add(0xD8))) << 6;
    let from = w(ls, 0x90);
    let world = bring(ls, mfc, heap, from, 64);
    mfc.wait_all(1);
    let from = w(ls, 0x94);
    let matrices = bring(ls, mfc, heap, from, size);
    mfc.wait_all(1);
    let from = w(ls, 0x98);
    let rest = bring(ls, mfc, heap, from, size);
    mfc.wait_all(1);
    let record = heap.take(ls, BODY);
    // Without bones the original goes on with addresses that mean nothing.
    let bones = bones_of(ls, mfc, heap, at, record).unwrap_or(Bones {
        bones: 0xE7E5_E3E1,
        bodies: 0xDEAD,
        weights: 0xBEEF,
    });

    let origin = ls.q(world.wrapping_add(48)).0;
    let scale = w(ls, 0xB8);
    let over = run!(f, |o| inverse(o, scale));
    for i in 0..byte(ls, at.wrapping_add(0xDB)) {
        body(ls, mfc, at, record, i);
        if ls.w(record.wrapping_add(0x14C)) & 1 == 0 {
            continue;
        }
        let q = |ls: &Ls, by: u32| ls.q(record.wrapping_add(by)).0;
        let (place, spin) = (q(ls, 0x60), q(ls, 0x50));
        let bone = bone_of(ls, record);
        let turn = run!(f, |o| turn_of(o, spin));
        if bone < 0 || byte(ls, record.wrapping_add(0x15E)) == 0 {
            // The body the whole ragdoll goes by.
            let middle = q(ls, 0xA0);
            let m = run!(f, |o| whole_of(o, turn, place, middle, scale));
            set_rows(ls, world, m);
            if bone >= 0 {
                let bone = bone as u32;
                undo(ls, bones.bones, matrices, bones.bodies, rest, bone, f);
            }
            continue;
        }
        let bone = bone as u32;
        let middle = q(ls, 0xC0);
        let place = run!(f, |o| place_of(o, turn, place, middle, origin, over));
        let from = rows(ls, world);
        let from = run!(f, |o| whole::undo(o, from));
        let own = ls.w(record.wrapping_add(0x118));
        let now = if own == 0 {
            let [a, b, c] = turn;
            let m = run!(f, |o| by(o, [a, b, c, place], from));
            let matrix = bones.bones.wrapping_add(bone * BONE + 580);
            let first = rows(ls, rest.wrapping_add(ls.w(matrix) << 6));
            run!(f, |o| after(o, first, m))
        } else {
            get(ls, mfc, ROWS, own, 48);
            mfc.wait_all(1);
            let [a, b, c] = [0, 16, 32].map(|by| ls.q(ROWS + by).0);
            run!(f, |o| by(o, [a, b, c, place], from))
        };
        let new = frame.wrapping_add(NOW);
        set_rows(ls, new, now);
        let amount = w(ls, 0xAC);
        let Bones {
            bones,
            bodies,
            weights,
        } = bones;
        follow(ls, bones, matrices, bodies, weights, bone, new, amount, f);
    }

    let to = w(ls, 0x94);
    put(ls, mfc, matrices, to, size);
    mfc.wait_all(1);
    let to = w(ls, 0x90);
    put(ls, mfc, world, to, 64);
    mfc.wait_all(1);
}
