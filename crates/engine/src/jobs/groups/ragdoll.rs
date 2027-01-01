//! A still thing that something moving is near gets a ragdoll: its bones, each with where it is now
//! (0xD28).

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::Ls;

use super::super::fields::{HALF, LockMfc, gt};
use super::super::lanes::{Lanes, ONE, inv_sqrt, run};
use super::super::particles::parent::words;
use super::super::simd::map;
use super::super::spu_ops::W;
use super::{
    BONE, Given, HEAP, MODEL, Node, RAGDOLL, RAGDOLL_OF, ROOT, THING, bring, follow, send, take_one,
};
use crate::jobs::physics::load::{byte, set_byte};

/// In a thing: how many parts it has, and their addresses.
pub const PARTS: u32 = 653;
pub const PART: u32 = 0x140;
/// A part of a thing, and in it which bone it's at, how it moves and whose it is.
pub const PART_SIZE: u32 = 448;
pub const PART_FLAGS: u32 = 428;
const PART_BONE: u32 = 436;
const PART_NAME: u32 = 440;
/// In a ragdoll: its bones, its root bone, and the thing it's for.
pub const BONES: u32 = 6704;
pub const ROOT_BONE: u32 = 6840;
pub const ITEM_OF: u32 = 6836;
pub const FLAGS: u32 = 6857;

const QUARTER: u32 = 0x3E80_0000;

type Rows = [W; 4];

fn rows(ls: &Ls, at: u32) -> Rows {
    [0, 16, 32, 48].map(|by| ls.q(at + by).0)
}

/// `row` by the matrix.
#[inline(always)]
fn by_rows<L: Lanes>(o: &mut L, row: W, m: Rows) -> W {
    let [x, y, z, w] = row.map(L::dup);
    let m = m.map(L::v);
    let a = o.fm(m[0], x);
    let a = o.fma(m[2], z, a);
    let b = o.fm(m[1], y);
    let b = o.fma(m[3], w, b);
    words::<L>(o.fa(a, b))
}

/// The point `p` moved by the matrix, whose sides are `size` times as long.
#[inline(always)]
fn moved<L: Lanes>(o: &mut L, p: W, m: Rows, size: Option<u32>) -> W {
    let [x, y, z, _] = p.map(L::dup);
    let [a, b, c, at] = m;
    let mut sides = [a, b, c].map(L::v);
    if let Some(size) = size {
        sides = map!(sides, |s| o.fm(s, L::dup(size)));
    }
    let s = o.fm(sides[0], x);
    let s = o.fma(sides[1], y, s);
    let s = o.fma(sides[2], z, s);
    words::<L>(o.fa(s, L::v(at)))
}

/// The turn the rows make, as a quaternion.
fn turn(f: Fpu, [x, y, z]: [W; 3]) -> W {
    // Half a root, and a quarter over it.
    let half = |s: u32| {
        let half = f.fm(inv_sqrt(f, s), HALF);
        let guess = float::fi(half, float::frest(half));
        let near = f.fm(QUARTER, guess);
        (half, f.fma(f.fnms(near, half, QUARTER), guess, near))
    };
    let all = f.fa(z[2], f.fa(x[0], y[1]));
    let (yz, zx, xy) = (
        [f.fa(y[2], z[1]), f.fs(y[2], z[1])],
        [f.fa(z[0], x[2]), f.fs(z[0], x[2])],
        [f.fa(x[1], y[0]), f.fs(x[1], y[0])],
    );
    let along = |a: u32, b: u32, c: u32| half(f.fs(f.fs(f.fa(a, ONE), b), c));
    let by = |h: u32, x: u32| f.fm(h, x);
    if gt(all, 0) {
        let (h, w) = half(f.fa(all, ONE));
        [by(h, yz[1]), by(h, zx[1]), by(h, xy[1]), w]
    } else if gt(x[0], y[1]) && gt(x[0], z[2]) {
        let (h, own) = along(x[0], y[1], z[2]);
        [own, by(h, xy[0]), by(h, zx[0]), by(h, yz[1])]
    } else if gt(y[1], z[2]) {
        let (h, own) = along(y[1], x[0], z[2]);
        [by(h, xy[0]), own, by(h, yz[0]), by(h, zx[1])]
    } else {
        let (h, own) = along(z[2], x[0], y[1]);
        [by(h, zx[0]), by(h, yz[0]), own, by(h, xy[1])]
    }
}

/// Where a part is: its bone's matrix in its model, by the model's place, the bone's joint and all.
fn place(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, [thing, part, address]: [u32; 3]) -> [W; 4] {
    let mark = HEAP.mark(ls);
    let model = HEAP.take(ls, 384);
    let from = ls.w(thing + MODEL);
    bring(ls, mfc, model, from, 384);
    let mut to = rows(ls, model);
    to[3][3] = ONE;
    let size = Some(ls.w(model + 0xD0));
    let placed = if ls.w(thing + ROOT) == address {
        let at = ls.q(part + 0x100).0;
        let at = run!(f, |o| moved(o, at, to, size));
        [to[0], to[1], to[2], at]
    } else {
        let shape = HEAP.take(ls, 256);
        let from = ls.w(model + 84);
        bring(ls, mfc, shape, from, 256);
        let bones = HEAP.take(ls, 48);
        let from = ls.w(shape + 40);
        bring(ls, mfc, bones, from, 48);
        let bone = ls.w(part + PART_BONE) << 6;
        let own = HEAP.take(ls, 64);
        let rest = HEAP.take(ls, 64);
        for (to, from) in [(own, bones + 12), (rest, model + 152)] {
            let from = ls.w(from).wrapping_add(bone);
            bring(ls, mfc, to, from, 64);
        }
        let (own, rest) = (rows(ls, own), rows(ls, rest));
        let (at, plain) = (ls.q(part + 0x60).0, rows(ls, model));
        run!(f, |o| {
            let at = moved(o, at, rest, None);
            let at = moved(o, at, to, size);
            [
                both(o, own[0], rest, plain),
                both(o, own[1], rest, plain),
                both(o, own[2], rest, plain),
                at,
            ]
        })
    };
    HEAP.back(ls, mark);
    placed
}

#[inline(always)]
fn both<L: Lanes>(o: &mut L, row: W, first: Rows, then: Rows) -> W {
    let row = by_rows(o, row, first);
    by_rows(o, row, then)
}

/// A new bone, its address and its part's.
fn blank(ls: &mut Ls, at: u32, [ragdoll, part, bone]: [u32; 3]) {
    const FAR: u32 = 0x4580_0000;
    let identity: [W; 5] = [
        [ONE, 0, 0, 0],
        [0, ONE, 0, 0],
        [0, 0, ONE, 0],
        [0, 0, 0, ONE],
        [0, 0, 0, ONE],
    ];
    let rest = [[0; 4]; 6].into_iter().chain([[FAR; 4]; 2]);
    for (i, q) in (0..).zip(identity.into_iter().chain(rest)) {
        ls.set_q(at + 16 * i, Q(q));
    }
    ls.set_q(at + 0xD0, Q([ONE, 0, bone, part]));
    ls.set_w(at + 0xE0, 0);
    ls.set_w(at + 0xE4, ONE);
    ls.set_q(at + 0xF0, Q([part, ragdoll, 0, 0]));
}

/// Makes the ragdoll at `new` in main memory for the thing.
pub fn make(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, given: &Given, node: &Node, new: u32) {
    let mark = HEAP.mark(ls);
    let thing = HEAP.take(ls, THING);
    let ragdoll = HEAP.take(ls, RAGDOLL);
    bring(ls, mfc, thing, node.item, THING);
    bring(ls, mfc, ragdoll, new, RAGDOLL);
    ls.set_w(thing + RAGDOLL_OF, new);
    set_byte(ls, ragdoll + 43, 0);
    ls.set_q(ragdoll + 16, Q(node.sphere));
    ls.set_w(ragdoll + 36, node.sphere[3]);
    follow(ls, f, ragdoll);
    for i in 0..32 {
        ls.set_w(ragdoll + BONES + 4 * i, 0);
    }
    let last = ls.w(thing + 28);
    ls.set_q(ragdoll + 0x1AB0, Q([0, node.item, 0, last]));
    ls.set_w(ragdoll + 0x1AC0, ONE);
    ls.set_w(ragdoll + 0x1AC4, 0);
    set_byte(ls, ragdoll + 6856, 0xFF);
    set_byte(ls, ragdoll + FLAGS, 48);

    let part = HEAP.take(ls, PART_SIZE);
    let bone = HEAP.take(ls, BONE);
    let root = ls.w(thing + ROOT);
    let mut name = !0;
    if root != 0 {
        bring(ls, mfc, part, root, PART_SIZE);
        name = ls.w(part + PART_NAME);
    }
    for i in 0..byte(ls, thing + PARTS) {
        let from = ls.w(thing + PART + 4 * i);
        bring(ls, mfc, part, from, PART_SIZE);
        let flags = ls.w(part + PART_FLAGS);
        let moves = flags >> 9 & 1 != 0 || flags >> 6 & 1 == 0;
        if !moves && ls.w(part + PART_NAME) != name {
            continue;
        }
        let to = take_one(ls, mfc, given, 1);
        ls.set_w(ragdoll + BONES + 4 * i, to);
        bring(ls, mfc, bone, to, BONE);
        blank(ls, bone, [new, from, to]);
        let [x, y, z, at] = place(ls, mfc, f, [thing, part, from]);
        let now = [x, y, z, turn(f, [x, y, z]), at];
        for (k, &q) in (0..).zip(&now) {
            ls.set_q(bone + 16 * k, Q(q));
        }
        for (k, q) in [x, y, z, at].into_iter().enumerate() {
            ls.set_q(part + 0xC0 + 16 * k as u32, Q(q));
        }
        send(ls, mfc, part, from, PART_SIZE);
        send(ls, mfc, bone, to, BONE);
    }
    if root != 0 {
        let bone = ls.w((ragdoll + BONES).wrapping_add(name << 2));
        ls.set_w(ragdoll + ROOT_BONE, bone);
    }
    send(ls, mfc, ragdoll, new, RAGDOLL);
    send(ls, mfc, thing, node.item, THING);
    HEAP.back(ls, mark);
}
