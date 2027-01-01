//! A body's collision shapes, moved from where they were made to where the body is now.
//!
//! A shape is a record of 80 bytes: its header (kind, what it's made of, and the bones its points
//! hang on at +4 and +6), then up to four rows. A box has its three sides, each with half its
//! length in w, and its centre; a ball its centre and radius; a capsule its two ends, the first
//! with the radius.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use crate::jobs::lanes::{HALF, Lanes, ONE, map3, run};
use crate::jobs::particles::parent::words;
use crate::jobs::simd::{inlined, map};
use crate::jobs::spu_ops::W;

/// A shape's record.
const RECORD: u32 = 80;
/// Where the shapes start, after the list's header.
const FIRST: u32 = 16;

pub fn rows(ls: &Ls, at: u32) -> [W; 4] {
    [0, 16, 32, 48].map(|i| ls.q(at.wrapping_add(i)).0)
}

/// `v` turned by the rows `m`.
#[inline(always)]
fn turned<L: Lanes>(o: &mut L, m: &[W; 4], v: L::V) -> L::V {
    let [x, y, z, _] = L::w(v).map(L::dup);
    let r = o.fm(L::v(m[0]), x);
    let r = o.fma(L::v(m[1]), y, r);
    o.fma(L::v(m[2]), z, r)
}

/// `v` turned and moved by `m`.
#[inline(always)]
fn moved<L: Lanes>(o: &mut L, m: &[W; 4], v: L::V) -> L::V {
    let r = turned(o, m, v);
    o.fa(r, L::v(m[3]))
}

/// Four points or directions at once: `at` holds their x, y and z, a row of each.
#[inline(always)]
fn four<L: Lanes>(o: &mut L, ls: &Ls, m: &[W; 4], at: u32, moved: bool) -> [L::V; 3] {
    let v = map!([0, 16, 32], |i| L::v(ls.q(at.wrapping_add(i)).0));
    map3([0, 1, 2], |i| {
        let r = if moved {
            o.fma(L::dup(m[0][i]), v[0], L::dup(m[3][i]))
        } else {
            o.fm(L::dup(m[0][i]), v[0])
        };
        let r = o.fma(L::dup(m[1][i]), v[1], r);
        o.fma(L::dup(m[2][i]), v[2], r)
    })
}

/// Four directions made a length of 1.
#[inline(always)]
fn units<L: Lanes>(o: &mut L, v: [L::V; 3]) -> [L::V; 3] {
    let square = o.fm(v[0], v[0]);
    let square = o.fma(v[1], v[1], square);
    let square = o.fma(v[2], v[2], square);
    let y = L::rsqrt(square);
    let (yy, half) = (o.fm(y, y), o.fm(y, L::dup(HALF)));
    let left = o.fnms(yy, square, L::dup(ONE));
    let y = o.fma(left, half, y);
    map3(v, |v| o.fm(v, y))
}

/// Four rows from their x, y, z and w.
#[inline(always)]
fn each<L: Lanes>([x, y, z]: [L::V; 3], w: L::V) -> [W; 4] {
    L::tr([x, y, z, w]).map(words::<L>)
}

/// The packed shapes of a rigid object (the list `body` + 0x20 points to: boxes, balls and
/// capsules of two kinds, four together) as records in the list `out` + 0x20 points to, moved by
/// the matrix at `body` + 0x30, whose last word is the scale (0x238).
pub fn unpack(ls: &mut Ls, out: u32, body: u32, fpu: Fpu) {
    let from = ls.w(body.wrapping_add(0x20));
    let list = ls.w(out.wrapping_add(0x20));
    let m = rows(ls, body.wrapping_add(0x30));
    let scale = m[3][3];
    let mut head = ls.q(from).0;
    // The list's size, in the halfword after its address.
    let size = (head[0] & 0xFFFF).wrapping_mul(RECORD).wrapping_add(FIRST);
    let mut to = ls.q(out.wrapping_add(0x20)).0;
    to[1] = size << 16 | to[1] & 0xFFFF;
    ls.set_q(out.wrapping_add(0x20), Q(to));
    head[0] = 0x0010_0000 | head[0] & 0xFFFF;
    ls.set_q(list, Q(head));

    let mut at = from.wrapping_add(0x20);
    let mut to = list.wrapping_add(FIRST);
    for kind in 0..4 {
        // The boxes may have been written over it.
        let count = u32::from(ls.q(from.wrapping_add(0x10)).0[0].to_be_bytes()[kind]);
        for _ in 0..count.div_ceil(4) {
            for i in 0..4 {
                let header = ls.q(at.wrapping_add(16 * i));
                ls.set_q(to.wrapping_add(RECORD * i), header);
            }
            let data = at.wrapping_add(0x40);
            let (rows, size) = match kind {
                0 => (boxes(ls, &m, scale, data, fpu), 0x130),
                1 => (balls(ls, &m, scale, data, fpu), 0x80),
                _ => (capsules(ls, &m, scale, data, fpu), 0xB0),
            };
            for (r, row) in (1..).zip(rows.into_iter().flatten()) {
                for (i, q) in (0..).zip(row) {
                    ls.set_q(to.wrapping_add(RECORD * i + 16 * r), Q(q));
                }
            }
            at = at.wrapping_add(size);
            to = to.wrapping_add(4 * RECORD);
        }
        // The next kind goes over the ones that only filled up the four.
        let extra = count.wrapping_neg() & 3;
        to = to.wrapping_sub(RECORD * extra);
    }
}

fn boxes(ls: &Ls, m: &[W; 4], scale: u32, at: u32, fpu: Fpu) -> [Option<[W; 4]>; 4] {
    run!(fpu, |o| {
        let centre = four(o, ls, m, at, true);
        let each = inlined!(|i| {
            let i: u32 = i;
            let v = four(o, ls, m, at.wrapping_add(0x30 + 0x30 * i), false);
            let half = row(o, ls, at.wrapping_add(0xC0 + 16 * i));
            let half = o.fm(half, dup(o, scale));
            let v = units(o, v);
            each_of(o, v, half)
        });
        let sides = map3([0, 1, 2], each);
        let centre = each_of(o, centre, dup(o, 0));
        [Some(sides[0]), Some(sides[1]), Some(sides[2]), Some(centre)]
    })
}

fn balls(ls: &Ls, m: &[W; 4], scale: u32, at: u32, fpu: Fpu) -> [Option<[W; 4]>; 4] {
    run!(fpu, |o| {
        let centre = four(o, ls, m, at, true);
        let radius = row(o, ls, at.wrapping_add(0x30));
        let radius = o.fm(radius, dup(o, scale));
        [Some(each_of(o, centre, radius)), None, None, None]
    })
}

fn capsules(ls: &Ls, m: &[W; 4], scale: u32, at: u32, fpu: Fpu) -> [Option<[W; 4]>; 4] {
    run!(fpu, |o| {
        let (a, b) = (
            four(o, ls, m, at, true),
            four(o, ls, m, at.wrapping_add(0x30), true),
        );
        let radius = row(o, ls, at.wrapping_add(0x60));
        let radius = o.fm(radius, dup(o, scale));
        let (a, b) = (each_of(o, a, radius), each_of(o, b, dup(o, 0)));
        [Some(a), Some(b), None, None]
    })
}

/// The matrix of bone `bone`.
fn bone(ls: &Ls, bones: u32, bone: u32) -> [W; 4] {
    let bone = i32::from(bone as u16 as i16);
    rows(ls, bones.wrapping_add_signed(bone << 6))
}

/// A record copied to `to`, and the bones its points hang on.
fn copied(ls: &mut Ls, to: u32, from: u32) -> [u32; 2] {
    for i in 0..5 {
        let q = ls.q(from.wrapping_add(16 * i));
        ls.set_q(to.wrapping_add(16 * i), q);
    }
    let bones = ls.w(from.wrapping_add(4));
    [bones >> 16, bones & 0xFFFF]
}

/// `row` with `size` for its last word.
fn with_size([x, y, z, _]: W, size: u32) -> W {
    [x, y, z, size]
}

/// A capsule: each end moved by its own bone, then by `world` (0x818).
pub fn capsule(ls: &mut Ls, to: u32, from: u32, world: u32, bones: u32, scale: u32, fpu: Fpu) {
    let [first, second] = copied(ls, to, from);
    let (a, b) = (ls.q(from.wrapping_add(16)).0, ls.q(from.wrapping_add(32)).0);
    let first = bone(ls, bones, first);
    // The second end hangs on the first one's bone if it has none.
    let second = if second & 0x8000 == 0 {
        bone(ls, bones, second)
    } else {
        first
    };
    let world = rows(ls, world);
    let (a, b, radius) = run!(fpu, |o| {
        let p = moved(o, &first, v(o, a));
        let p = moved(o, &world, p);
        let q = moved(o, &second, v(o, b));
        let q = moved(o, &world, q);
        let r = o.fm(dup(o, a[3]), dup(o, scale));
        (word(o, p), word(o, q), word(o, r)[0])
    });
    ls.set_q(to.wrapping_add(16), Q(with_size(a, radius)));
    ls.set_q(to.wrapping_add(32), Q(b));
}

/// A box: its centre moved by its bone and `world`, its sides turned by the bone and `turn`
/// (0x9E8).
#[allow(clippy::too_many_arguments)]
pub fn block(
    ls: &mut Ls,
    to: u32,
    from: u32,
    world: u32,
    turn: u32,
    bones: u32,
    scale: u32,
    fpu: Fpu,
) {
    let [first, _] = copied(ls, to, from);
    let from = [16, 32, 48, 64].map(|i| ls.q(from.wrapping_add(i)).0);
    let first = bone(ls, bones, first);
    let (world, turn) = (rows(ls, world), rows(ls, turn));
    let (centre, sides) = run!(fpu, |o| {
        let c = moved(o, &first, v(o, from[3]));
        let c = moved(o, &world, c);
        let side = inlined!(|i| {
            let i: usize = i;
            let s = turned(o, &first, v(o, from[i]));
            let s = turned(o, &turn, s);
            let half = o.fm(dup(o, from[i][3]), dup(o, scale));
            with_size(word(o, s), word(o, half)[0])
        });
        let sides = map3([0, 1, 2], side);
        (word(o, c), sides)
    });
    for (i, s) in (1..).zip(sides) {
        ls.set_q(to.wrapping_add(16 * i), Q(s));
    }
    ls.set_q(to.wrapping_add(64), Q(centre));
}

/// A ball: its centre moved by its bone, then by `world` (0xC18).
pub fn ball(ls: &mut Ls, to: u32, from: u32, world: u32, bones: u32, scale: u32, fpu: Fpu) {
    let [first, _] = copied(ls, to, from);
    let c = ls.q(from.wrapping_add(16)).0;
    let (first, world) = (bone(ls, bones, first), rows(ls, world));
    let c = run!(fpu, |o| {
        let p = moved(o, &first, v(o, c));
        let p = moved(o, &world, p);
        let r = o.fm(dup(o, c[3]), dup(o, scale));
        with_size(word(o, p), word(o, r)[0])
    });
    ls.set_q(to.wrapping_add(16), Q(c));
}

// `run!`'s blocks can't name their ops' type, so these take it from `o`.

#[inline(always)]
fn v<L: Lanes>(_: &L, w: W) -> L::V {
    L::v(w)
}

#[inline(always)]
fn dup<L: Lanes>(_: &L, x: u32) -> L::V {
    L::dup(x)
}

#[inline(always)]
fn word<L: Lanes>(_: &L, x: L::V) -> W {
    words::<L>(x)
}

#[inline(always)]
fn row<L: Lanes>(_: &L, ls: &Ls, at: u32) -> L::V {
    L::v(ls.q(at).0)
}

#[inline(always)]
fn each_of<L: Lanes>(_: &L, v: [L::V; 3], w: L::V) -> [W; 4] {
    each::<L>(v, w)
}
