//! What the effects' programs share.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::ls::Ls;

use super::super::lanes::{HALF, Lanes, ONE, SIGN};
use super::super::particles::parent::{inverse_length, sum};
use super::super::spu_ops::W;

/// 1 and the next number, which some roots' last step is made with.
pub const ABOVE_ONE: u32 = 0x3F80_0001;
pub const UP: W = [0, ONE, 0, 0];
/// All but the last word.
pub const NO_W: W = [!0, !0, !0, 0];

/// A thing of `N` quadwords, by the offsets of its fields.
#[derive(Clone, Copy)]
pub struct Record<const N: usize>([W; N]);

impl<const N: usize> Record<N> {
    pub fn load(ls: &Ls, at: u32) -> Self {
        Self(std::array::from_fn(|i| ls.q(at + 16 * i as u32).0))
    }
    pub fn store(&self, ls: &mut Ls, at: u32) {
        for (i, &q) in (0..).zip(&self.0) {
            ls.set_q(at + 16 * i, Q(q));
        }
    }
    pub const fn q(&self, at: usize) -> W {
        self.0[at / 16]
    }
    pub const fn set_q(&mut self, at: usize, x: W) {
        self.0[at / 16] = x;
    }
    pub const fn w(&self, at: usize) -> u32 {
        self.0[at / 16][at / 4 % 4]
    }
    pub const fn set_w(&mut self, at: usize, x: u32) {
        self.0[at / 16][at / 4 % 4] = x;
    }
    pub const fn h(&self, at: usize) -> u32 {
        self.w(at) >> (16 - 8 * (at & 2)) & 0xFFFF
    }
    pub const fn set_h(&mut self, at: usize, x: u32) {
        let by = 16 - 8 * (at & 2);
        self.set_w(at, self.w(at) & !(0xFFFF << by) | (x & 0xFFFF) << by);
    }
}

/// `a b - c`.
#[inline(always)]
pub fn fms<L: Lanes>(o: &mut L, a: L::V, b: L::V, c: L::V) -> L::V {
    o.fma(a, b, L::xor(L::flush(c), L::dup(SIGN)))
}

#[inline(always)]
pub fn dot<L: Lanes>(o: &mut L, a: L::V, b: L::V) -> L::V {
    let p = o.fm(a, b);
    sum(o, p)
}

#[inline(always)]
pub fn gt<L: Lanes>(a: L::V, b: L::V) -> bool {
    L::w(L::gt_spu(a, b))[0] != 0
}

/// `a / b`, a step closer than the estimate.
#[inline(always)]
pub fn over<L: Lanes>(o: &mut L, a: L::V, b: L::V) -> L::V {
    let guess = L::recip(b);
    let near = o.fm(a, guess);
    let left = o.fnms(near, b, a);
    o.fma(left, guess, near)
}

/// The length of what `square` is the square of, 0 for 0.
#[inline(always)]
pub fn length<L: Lanes>(o: &mut L, square: L::V) -> L::V {
    let some = L::gt_spu(square, L::dup(0));
    // 1 where it is masked off, to stay in the block's range.
    let y = inverse_length(o, L::sel(some, square, L::dup(ONE)));
    L::and(o.fm(y, square), some)
}

/// The square root the other way the program has it.
#[inline(always)]
pub fn root<L: Lanes>(o: &mut L, x: L::V) -> L::V {
    let y = L::rsqrt(x);
    let near = o.fm(y, x);
    let left = o.fnms(y, near, L::dup(ABOVE_ONE));
    let half = o.fm(near, L::dup(HALF));
    o.fma(left, half, near)
}
