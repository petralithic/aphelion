//! The broad-phase collision job's query preparation (job_B9B580, 0x39D0, 0x3AA8, 0x3B58 and
//! 0x3C60): a command's points turned into what the static and the dynamic queries test with.
//!
//! | Command (at 0xCA00) | Is |
//! | --- | --- |
//! | + 0x30, word 3 | the radius |
//! | + 0x40 | a way's first point, a sphere's middle, or a box's |
//! | + 0x50 | a way's second point |
//! | + 0x60, + 0x70, + 0x80 | a box's three half axes |
//!
//! A command whose points or radius aren't within about 7,000 of the middle of the level has no
//! query: the job answers it with nothing found.

use super::lanes::{HALF, ONE, SIGN};
use super::spu_ops::W;
use perihelion_runtime::spu::float::{Fpu, fcgt, fi, frsqest};
use perihelion_runtime::spu::{Q, ls::Ls};

/// The edge of what the job takes, 0xC160 and 0xC170.
const EDGE: u32 = 0x45DA_C0CC;

fn inside(x: u32) -> bool {
    fcgt(x, EDGE ^ SIGN) != 0 && fcgt(EDGE, x) != 0
}

fn point_inside(p: W) -> bool {
    p[..3].iter().all(|&x| inside(x))
}

/// Each of the first three words of `v` in a quadword of its own, at `at`.
fn spread(ls: &mut Ls, at: u32, v: W) {
    for (k, &x) in (0..).zip(&v[..3]) {
        ls.set_q(at + 16 * k, Q([x; 4]));
    }
}

/// A way's middle and half (with its size, no sign), as the box tests take them.
fn middle(ls: &mut Ls, q: u32, a: W, b: W) {
    let f = Fpu::current();
    let mid: W = std::array::from_fn(|i| f.fm(f.fa(a[i], b[i]), HALF));
    let half: W = std::array::from_fn(|i| f.fs(b[i], mid[i]));
    spread(ls, q + 0x100, mid);
    spread(ls, q + 0x130, half);
    spread(ls, q + 0x160, half.map(|x| x & !SIGN));
}

/// 0x39D0: from a point to another.
pub fn line(ls: &mut Ls, q: u32, cmd: u32) -> bool {
    let [a, b] = [0x40, 0x50].map(|o| ls.q(cmd + o).0);
    if !(point_inside(a) && point_inside(b)) {
        return false;
    }
    ls.set_q(q + 0x90, Q(a));
    ls.set_q(q + 0xA0, Q(b));
    middle(ls, q, a, b);
    true
}

/// 0x3AA8: a sphere.
pub fn sphere(ls: &mut Ls, q: u32, cmd: u32) -> bool {
    let (r, c) = (ls.w(cmd + 0x3C), ls.q(cmd + 0x40).0);
    if !(point_inside(c) && inside(r)) {
        return false;
    }
    ls.set_q(q + 0x190, Q([r; 4]));
    spread(ls, q + 0x100, c);
    ls.set_q(q + 0x80, Q([c[0], c[1], c[2], r]));
    true
}

/// 0x3B58: a sphere on its way from a point to another.
pub fn capsule(ls: &mut Ls, q: u32, cmd: u32) -> bool {
    let r = ls.w(cmd + 0x3C);
    let [a, b] = [0x40, 0x50].map(|o| ls.q(cmd + o).0);
    if !(point_inside(a) && point_inside(b) && inside(r)) {
        return false;
    }
    ls.set_q(q + 0xA0, Q(b));
    ls.set_q(q + 0x190, Q([r; 4]));
    ls.set_q(q + 0x90, Q([a[0], a[1], a[2], r]));
    middle(ls, q, a, b);
    true
}

/// `1 / sqrt(x)`, the estimate and one step.
fn inv_sqrt(f: Fpu, x: u32) -> u32 {
    let y = fi(x, frsqest(x));
    f.fma(f.fnms(x, f.fm(y, y), ONE), f.fm(y, HALF), y)
}

/// 0x3C60: a box turned any way, by the sphere around it for these tests.
pub fn turned_box(ls: &mut Ls, q: u32, cmd: u32) -> bool {
    let c = ls.q(cmd + 0x40).0;
    let axes = [0x60, 0x70, 0x80].map(|o| ls.q(cmd + o).0);
    // All four words of the axes count here, three of the middle.
    if !(point_inside(c) && axes.iter().flatten().all(|&x| inside(x))) {
        return false;
    }
    let f = Fpu::current();
    let len = axes.map(|v| {
        let s = v.map(|x| f.fm(x, x));
        let s = f.fa(f.fa(s[0], s[1]), s[2]);
        if fcgt(s, 0) == 0 {
            0
        } else {
            f.fm(inv_sqrt(f, s), s)
        }
    });
    // The second axis first, as the job adds them.
    let r2 = f.fma(len[2], len[2], f.fma(len[0], len[0], f.fm(len[1], len[1])));
    let r = f.fm(inv_sqrt(f, r2), r2);
    ls.set_q(q + 0xC0, Q(c));
    spread(ls, q + 0x100, c);
    for (k, (v, len)) in (0..).zip(axes.into_iter().zip(len)) {
        ls.set_q(q + 0xD0 + 16 * k, Q([v[0], v[1], v[2], len]));
    }
    ls.set_q(q + 0x80, Q([c[0], c[1], c[2], r]));
    ls.set_q(q + 0x190, Q([r; 4]));
    true
}
