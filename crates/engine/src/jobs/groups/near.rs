//! What of the world a ragdoll can touch: the triangles near its sphere and the rigid objects round
//! it, which go in its own block (0x6288).

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::super::effects::ops::dot;
use super::super::fields::{LockMfc, from_int, from_uint, half};
use super::super::lanes::{Lanes, ONE, run};
use super::super::particles::parent::{cross, inverse_length, sum, words};
use super::super::simd::{inlined, map};
use super::super::spu_ops::W;
use super::{Given, HEAP, NEAR, RADIUS, bring, search, send};
use crate::jobs::physics::load::{PLANES_SIZE, byte, set_byte};

/// In the block: its flags, how many triangles and objects it has, whether it's to be made anew,
/// and where the objects' addresses and the triangles are.
const FLAGS: u32 = 0x28;
const TRIANGLES: u32 = 0x29;
const OBJECTS: u32 = 0x2A;
const STALE: u32 = 0x2D;
const OBJECT: u32 = 0x30;
const TRIANGLE: u32 = 0x230;

/// One of the world's things, a sphere first: its mesh's address and size, what it is, where it is and whose.
const THING: u32 = 128;
const MESH: u32 = 0x20;
const MESH_SIZE: u32 = 0x24;
const KIND: u32 = 0x26;
const MIRRORED: u32 = 0x27;
const OWNER: u32 = 0x2C;
const PLACE: u32 = 0x30;
/// A mesh's points come eight at a time, each block all x, then all y, then all z, in this order.
const POINT_BLOCK: u32 = 48;
const ORDER: [u32; 8] = [0, 4, 8, 12, 2, 6, 10, 14];
/// 2^-10, a mesh's unit.
const UNIT: u32 = 0x3A80_0000;

/// A triangle: its points' numbers and what it's made of.
struct Triangle {
    points: [usize; 3],
    kind: u32,
}

/// The mesh's points where the thing is (0x5928).
fn points(ls: &Ls, f: Fpu, mesh: u32, place: u32) -> Vec<W> {
    let count = half(ls, mesh);
    let from = mesh + half(ls, mesh + 2);
    let middle = ls.q(from).0;
    let m = [0, 16, 32, 48].map(|by| ls.q(place + by).0);
    (0..count.next_multiple_of(8))
        .map(|i| {
            let at = from + 16 + POINT_BLOCK * (i / 8) + ORDER[i as usize % 8];
            let [x, y, z] = [0, 1, 2].map(|k| {
                let x = half(ls, at + 16 * k).wrapping_add(middle[k as usize]);
                f.fm(from_int(x), UNIT)
            });
            run!(f, |o| placed(o, [x, y, z], m))
        })
        .collect()
}

#[inline(always)]
fn placed<L: Lanes>(o: &mut L, [x, y, z]: [u32; 3], m: [W; 4]) -> W {
    let at = o.fm(L::v(m[0]), L::dup(x));
    let at = o.fma(L::v(m[1]), L::dup(y), at);
    let at = o.fma(L::v(m[2]), L::dup(z), at);
    words::<L>(o.fa(at, L::v(m[3])))
}

/// The mesh's triangles (0x5730).
fn triangles(ls: &Ls, mesh: u32, size: u32) -> Vec<Triangle> {
    let kinds = mesh + size + 4;
    let which = mesh + half(ls, mesh + 12);
    let packed = mesh + half(ls, mesh + 8);
    (0..half(ls, mesh + 6))
        .map(|i| {
            let p = ls.w(packed + 4 * i);
            Triangle {
                points: [0, 9, 18].map(|by| (p >> by & 511) as usize),
                kind: ls.w(kinds + 4 * byte(ls, which + i)) & 0xFF,
            }
        })
        .collect()
}

/// Whether the ball at `ball` of this size touches the triangle, by the lines that could keep them
/// apart (0x5DE0). `none` is the nearest corner when all are too far to tell.
#[inline(always)]
fn touches<L: Lanes>(o: &mut L, ball: W, size: u32, corners: [W; 3], none: W) -> bool {
    /// About 1e-7, and 1e38.
    const NEAR_NOTHING: u32 = 0x33D6_BF94;
    const FAR: u32 = 0x7E96_7699;
    let c = L::v(ball);
    let p = corners.map(L::v);
    let [a, b, d] = p;
    let to = map!(p, |p| o.fs(c, p));
    let sides = [o.fs(b, a), o.fs(d, b), o.fs(a, d)];
    // The nearest corner.
    let (mut nearest, mut least) = (L::v(none), L::dup(FAR));
    for (&p, &to) in p.iter().zip(&to) {
        let far = dot(o, to, to);
        let nearer = L::gt_spu(least, far);
        nearest = L::sel(nearer, p, nearest);
        least = L::sel(nearer, far, least);
    }
    let lines = [
        cross(o, sides[0], sides[1]),
        o.fs(nearest, c),
        across(o, sides[0], to[0]),
        across(o, sides[1], to[1]),
        across(o, sides[2], to[2]),
    ];
    let size = L::dup(size);
    for line in lines {
        let square = dot(o, line, line);
        let some = L::gt_spu(square, L::dup(NEAR_NOTHING));
        let inverse = inverse_length(o, L::sel(some, square, L::dup(ONE)));
        let line = o.fm(line, inverse);
        let line = L::sel(some, line, L::v([ONE, 0, 0, 0]));
        let mut along = inlined!(|x| {
            let x = o.fm(x, line);
            sum(o, x)
        });
        let [a, b, c, d] = [along(a), along(b), along(c), along(d)];
        let pick = inlined!(|over, a, b| {
            let m = L::gt_spu(a, b);
            if over {
                L::sel(m, a, b)
            } else {
                L::sel(m, b, a)
            }
        });
        let most = pick(true, d, pick(true, b, a));
        let least = pick(false, d, pick(false, a, b));
        let (low, high) = (o.fs(c, size), o.fa(c, size));
        let apart = L::or(L::gt_spu(low, most), L::gt_spu(least, high));
        if L::w(apart)[0] != 0 {
            return false;
        }
    }
    true
}

/// From the line along `side` to the point `to` is from, square to the line.
#[inline(always)]
fn across<L: Lanes>(o: &mut L, side: L::V, to: L::V) -> L::V {
    let out = cross(o, side, to);
    cross(o, side, out)
}

/// Adds the thing's triangles that touch the block's sphere.
fn add_triangles(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, block: u32, thing: u32) {
    let mark = HEAP.mark(ls);
    let size = half(ls, thing + MESH_SIZE);
    let whole = size + 1028;
    let mesh = HEAP.take(ls, whole);
    let from = ls.w(thing + MESH);
    bring(ls, mfc, mesh, from, whole.next_multiple_of(16));
    let points = points(ls, f, mesh, thing + PLACE);
    let ball = ls.q(block).0;
    let radius = ls.w(block + RADIUS);
    let none = ls.q(0).0;
    let mirrored = byte(ls, thing + MIRRORED) & 1 != 0;
    for t in triangles(ls, mesh, size) {
        let [a, b, c] = t.points;
        let order = if mirrored { [a, c, b] } else { [a, b, c] };
        let corners = order.map(|i| points.get(i).copied().unwrap_or_default());
        if !run!(f, |o| touches(o, ball, radius, corners, none)) {
            continue;
        }
        let n = byte(ls, block + TRIANGLES);
        if n >= 128 {
            break;
        }
        set_byte(ls, block + TRIANGLES, n + 1);
        let at = block + TRIANGLE + 48 * n;
        let [a, b, [x, y, z, _]] = corners;
        for (k, q) in (0..).zip([a, b, [x, y, z, from_uint(t.kind)]]) {
            ls.set_q(at + 16 * k, Q(q));
        }
    }
    HEAP.back(ls, mark);
}

/// Makes the block at `at` in main memory anew, if it's to be.
pub fn run(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, given: &Given, at: u32) {
    const KINDS: u32 = 0x40_0000;
    let mark = HEAP.mark(ls);
    let block = HEAP.take(ls, PLANES_SIZE);
    bring(ls, mfc, block, at, PLANES_SIZE);
    if byte(ls, block + STALE) != 0 {
        let near = HEAP.take(ls, NEAR);
        let [x, y, z, _] = ls.q(block).0;
        let sphere = [x, y, z, ls.w(block + RADIUS)];
        let count = search::near(ls, mfc, f, given, near, KINDS, sphere);
        let thing = HEAP.take(ls, THING);
        for i in 0..count {
            let from = ls.w(near + 4 * i);
            bring(ls, mfc, thing, from, THING);
            let kind = byte(ls, thing + KIND) & 15;
            let own = byte(ls, block + FLAGS) & 2 != 0 || ls.w(thing + OWNER) != 0;
            if kind == 1 && !own {
                add_triangles(ls, mfc, f, block, thing);
            } else if kind == 4 {
                let n = byte(ls, block + OBJECTS);
                ls.set_w(block + OBJECT + 4 * n, from);
                set_byte(ls, block + OBJECTS, n + 1);
            }
        }
        set_byte(ls, block + STALE, 0);
        send(ls, mfc, block, at, PLANES_SIZE);
    }
    HEAP.back(ls, mark);
}
