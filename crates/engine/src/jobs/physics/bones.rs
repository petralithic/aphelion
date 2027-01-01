//! A ragdoll's bones: a tree of records of 592 bytes, and a matrix for each.
//!
//! Only some bones have a body the physics moves. The others follow the nearest one above them,
//! so what is done to a body's bone is done to all those below it that have none.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{Fpu, fcgt};
use perihelion_runtime::spu::ls::Ls;

use super::shapes::rows;
use crate::jobs::lanes::{HALF, Lanes, ONE, SIGN, run};
use crate::jobs::particles::parent::{from_quaternion, sin_cos, words};
use crate::jobs::particles::whole;
use crate::jobs::simd::map;
use crate::jobs::spu_ops::W;

/// A bone's record: the bones below it, from its start; other matrices that move with it; its
/// matrix; and how many it has of the first two.
const BONE: u32 = 592;
const EXTRAS: u32 = 0x40;
const MATRIX: u32 = 0x244;
const COUNTS: u32 = 0x24C;
const QUARTER: u32 = 0x3E80_0000;

pub fn set_rows(ls: &mut Ls, at: u32, rows: [W; 4]) {
    for (i, r) in (0..).zip(rows) {
        ls.set_q(at.wrapping_add(16 * i), Q(r));
    }
}

/// Calls `each` with the matrix of `bone`, those of its extras, and then the same for every bone
/// below it that has no body in `bodies`.
pub fn walk(ls: &mut Ls, bones: u32, bodies: u32, bone: u32, each: &mut dyn FnMut(&mut Ls, u32)) {
    let at = bones.wrapping_add(bone.wrapping_mul(BONE));
    let matrix = ls.w(at.wrapping_add(MATRIX));
    each(ls, matrix);
    let [children, extras, ..] = ls.w(at.wrapping_add(COUNTS)).to_be_bytes();
    for i in 0..u32::from(extras) {
        let matrix = ls.w(at.wrapping_add(EXTRAS + 4 * i));
        each(ls, matrix);
    }
    for i in 0..u32::from(children) {
        let child = ls.w(at.wrapping_add(4 * i));
        let body = ls.h(bodies.wrapping_add(child.wrapping_mul(2)));
        if body & 0x8000 != 0 {
            walk(ls, bones, bodies, child, each);
        }
    }
}

/// The matrices at `from` undone, at `to`: those of `bone` and what follows it (0x9DE8).
pub fn undo(ls: &mut Ls, bones: u32, to: u32, bodies: u32, from: u32, bone: u32, fpu: Fpu) {
    walk(ls, bones, bodies, bone, &mut |ls, matrix| {
        let m = rows(ls, from.wrapping_add(matrix << 6));
        let m = run!(fpu, |o| whole::undo(o, m));
        set_rows(ls, to.wrapping_add(matrix << 6), m);
    });
}

/// The rows of `a` by those of `b`, a pair of products at a time.
#[inline(always)]
pub fn by<L: Lanes>(o: &mut L, a: [W; 4], b: [W; 4]) -> [W; 4] {
    let b = b.map(L::v);
    map!(a, |[x, y, z, w]| {
        let xz = o.fm(b[0], L::dup(x));
        let xz = o.fma(b[2], L::dup(z), xz);
        let yw = o.fm(b[1], L::dup(y));
        let yw = o.fma(b[3], L::dup(w), yw);
        words::<L>(o.fa(xz, yw))
    })
}

/// `a / b`, with one step of refinement.
#[inline(always)]
fn over<L: Lanes>(o: &mut L, a: L::V, b: L::V) -> L::V {
    let guess = L::recip(b);
    let first = o.fm(a, guess);
    let left = o.fnms(first, b, a);
    o.fma(left, guess, first)
}

/// `1 / sqrt(x)`, with one step of refinement.
#[inline(always)]
pub fn inverse_root<L: Lanes>(o: &mut L, x: L::V) -> L::V {
    let guess = L::rsqrt(x);
    let square = o.fm(guess, guess);
    let half = o.fm(guess, L::dup(HALF));
    let left = o.fnms(x, square, L::dup(ONE));
    o.fma(left, half, guess)
}

/// The quaternion of a turn, found from the largest of its four parts.
#[inline(always)]
pub fn quaternion<L: Lanes>(o: &mut L, [a, b, c]: [W; 3]) -> W {
    let [xx, yy, zz] = [a[0], b[1], c[2]].map(L::dup);
    let one = L::dup(ONE);
    // Each pair of parts across the diagonal.
    let (yz, zy) = (b[2], c[1]);
    let (zx, xz) = (c[0], a[2]);
    let (xy, yx) = (a[1], b[0]);
    let (first, second) = (L::v([yz, zx, xy, 0]), L::v([zy, xz, yx, 0]));
    let more = |a: L::V, b: L::V| L::w(L::gt_spu(a, b))[0] != 0;

    let trace = o.fa(xx, yy);
    let trace = o.fa(zz, trace);
    let (square, largest) = if more(trace, L::dup(0)) {
        (o.fa(trace, one), 3)
    } else {
        let (i, [p, q, r]) = if more(xx, yy) && more(xx, zz) {
            (0, [xx, yy, zz])
        } else if more(yy, zz) {
            (1, [yy, xx, zz])
        } else {
            (2, [zz, xx, yy])
        };
        let p = o.fa(p, one);
        let p = o.fs(p, q);
        (o.fs(p, r), i)
    };
    let root = inverse_root(o, square);
    let scale = o.fm(root, L::dup(HALF));
    let main = over(o, L::dup(QUARTER), scale);
    let (sums, less) = (o.fa(first, second), o.fs(first, second));
    let [sums, less] = map!([sums, less], |v| words::<L>(o.fm(v, scale)));
    let main = words::<L>(main)[0];
    let [yz, zx, xy, _] = sums;
    match largest {
        0 => [main, xy, zx, less[0]],
        1 => [xy, main, yz, less[1]],
        2 => [zx, yz, main, less[2]],
        _ => [less[0], less[1], less[2], main],
    }
}

/// The angle whose cosine is `w`.
#[inline(always)]
fn angle_of<L: Lanes>(o: &mut L, w: u32) -> L::V {
    let size = L::dup(w & !SIGN);
    let rest = o.fs(L::dup(ONE), size);
    let a = o.fma(size, L::dup(0xBAA5_7A2C), L::dup(0x3BDA_90C5));
    let b = o.fma(size, L::dup(0xBD4D_8392), L::dup(0x3DB6_3A9E));
    let a = o.fma(a, size, L::dup(0xBC8B_FC66));
    let b = o.fma(b, size, L::dup(0xBE5B_BFCA));
    let a = o.fma(a, size, L::dup(0x3CFD_10F8));
    let b = o.fma(b, size, L::dup(0x3FC9_0FDA));
    let square = o.fm(size, size);
    let fourth = o.fm(square, square);
    let curve = o.fma(a, fourth, b);

    let guess = L::rsqrt(rest);
    let root = o.fm(guess, rest);
    let left = o.fnms(guess, root, L::dup(ONE + 1));
    let half = o.fm(root, L::dup(HALF));
    let root = o.fma(left, half, root);
    if w & SIGN == 0 {
        o.fm(root, curve)
    } else {
        o.fnms(root, curve, L::dup(0x4049_0FDA))
    }
}

/// The part `amount` of a turn and a move.
#[inline(always)]
fn part_of<L: Lanes>(o: &mut L, [a, b, c, at]: [W; 4], amount: u32) -> [W; 4] {
    let q = quaternion(o, [a, b, c]);
    let angle = angle_of(o, q[3]);
    let twice = o.fa(angle, angle);
    let angle = o.fm(L::dup(amount), twice);
    let half = o.fm(angle, L::dup(HALF));

    let w = L::dup(q[3]);
    let square = o.fnms(w, w, L::dup(ONE));
    let root = inverse_root(o, square);
    let size = o.fm(root, square);
    let size = L::sel(L::gt_spu(square, L::dup(0)), size, L::dup(0));
    let axis = over(o, L::v(q), size);
    let (sine, cosine) = sin_cos(o, half);
    let q = o.fm(axis, sine);
    let q = L::sel(L::v([0, 0, 0, !0]), cosine, L::flush(q));
    let [a, b, c] = from_quaternion(o, q).map(L::w);
    let [x, y, z, _] = words::<L>(o.fm(L::v(at), L::dup(amount)));
    [a, b, c, [x, y, z, ONE]]
}

/// What a body's bone moved by, from where it was to `now`, done to its matrix at `matrices` and
/// to what follows it. The bone's number in `weights`, times `amount`, says how much of it when
/// that's less than all (0xA300).
#[allow(clippy::too_many_arguments, reason = "the job's own arguments")]
pub fn follow(
    ls: &mut Ls,
    bones: u32,
    matrices: u32,
    bodies: u32,
    weights: u32,
    bone: u32,
    now: u32,
    amount: u32,
    fpu: Fpu,
) {
    let at = bones.wrapping_add(bone.wrapping_mul(BONE));
    let matrix = ls.w(at.wrapping_add(MATRIX));
    let was = rows(ls, matrices.wrapping_add(matrix << 6));
    let now = rows(ls, now);
    let weight = ls.w(weights.wrapping_add(4 * bone));
    let moved = run!(fpu, |o| {
        let was = whole::undo(o, was);
        by(o, was, now)
    });
    let amount = fpu.fm(amount, weight);
    let moved = if fcgt(ONE, amount) != 0 {
        run!(fpu, |o| part_of(o, moved, amount))
    } else {
        moved
    };
    walk(ls, bones, bodies, bone, &mut |ls, matrix| {
        let at = matrices.wrapping_add(matrix << 6);
        let m = rows(ls, at);
        let m = run!(fpu, |o| by(o, m, moved));
        set_rows(ls, at, m);
    });
}
