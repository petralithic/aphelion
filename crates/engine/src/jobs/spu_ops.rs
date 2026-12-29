//! SPU instructions on whole registers (the lifted helpers', spu_helpers.h), for the kernels
//! that replay a lifted loop's last trip instruction by instruction (`tie_loops`, `tie_cull`,
//! `tie_box`).

use super::simd::{self, V};
use perihelion_runtime::spu::float;

pub type Regs = [[u32; 4]; 128];
pub type W = [u32; 4];

/// `[x; 4]` as one register splat. The repeat expression is a loop in LLVM, which its loop
/// idiom pass turns into a `memset_pattern16` library call on Apple targets (a call, a
/// stack temporary and a reload for one 16-byte value).
#[inline(always)]
pub fn fill(x: u32) -> W {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: a uint32x4_t is four words.
    unsafe {
        core::mem::transmute::<core::arch::aarch64::uint32x4_t, W>(
            core::arch::aarch64::vdupq_n_u32(x),
        )
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        [x; 4]
    }
}

#[inline(always)]
pub fn zip(a: W, b: W, f: impl Fn(u32, u32) -> u32) -> W {
    std::array::from_fn(|i| f(a[i], b[i]))
}

#[inline]
fn u128_of(w: W) -> u128 {
    w.iter().fold(0, |x, &w| x << 32 | u128::from(w))
}

#[inline]
fn of_u128(x: u128) -> W {
    std::array::from_fn(|i| (x >> (96 - 32 * i)) as u32)
}

/// shufb: one table lookup ([`shufb_v`]).
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
#[inline]
pub fn shufb(a: W, b: W, c: W) -> W {
    use simd::{v, w};
    simd::wide(|| w(shufb_v(v(a), v(b), v(c))))
}

/// shufb on vector registers ([`simd`]), with no byte reversals ([`simd::plain_index`]).
#[inline(always)]
pub fn shufb_v(a: V, b: V, c: V) -> V {
    let t = simd::lookup(a, b, simd::index(simd::plain_index(c)));
    // 10xxxxxx gives 0x00, 110xxxxx 0xFF and 111xxxxx 0x80.
    let at_least = |x: u32| simd::eq8(simd::max8(c, dup_v(x)), c);
    let ff = simd::andn(at_least(0xC0C0_C0C0), at_least(0xE0E0_E0E0));
    let x80 = simd::and(at_least(0xE0E0_E0E0), dup_v(0x8080_8080));
    simd::or(t, simd::or(ff, x80))
}

/// The SPU's float ops on one block of vector ops, as `float::neon::Block`'s but unflushed: a
/// result's exponent-0 lanes are not made +0. Under the float mode [`simd::truncates`] needs, the
/// host flushes such a result to a zero that may be -0 where the SPU has +0, and these ops treat
/// -0 like +0 except in the sign of a zero result, so the difference never reaches a nonzero
/// lane, and fcgt doesn't see it. Pass values that are stored, or that reach a non-float op
/// (a reciprocal estimate), through [`simd::flush`]. Each op is two instructions shorter
/// on its dependency path than the flushing one.
pub struct Loose {
    ok: simd::Range,
}

impl Default for Loose {
    fn default() -> Self {
        Self::new()
    }
}

impl Loose {
    #[inline(always)]
    pub fn new() -> Self {
        Self {
            ok: simd::Range::new(),
        }
    }

    /// True when every result since [`Loose::new`] is the SPU's, up to a zero's sign.
    #[inline(always)]
    pub fn in_range(&self) -> bool {
        self.ok.holds()
    }

    /// [`Loose::in_range`] in the lanes `skip` doesn't set: for a block whose other
    /// lanes' results don't depend on their ops' values.
    #[inline(always)]
    pub fn in_range_but(&self, skip: V) -> bool {
        self.ok.holds_but(skip)
    }

    /// Out of range in the lanes `m` sets where `x` isn't a zero.
    #[inline(always)]
    pub fn need_zero(&mut self, m: V, x: V) {
        self.ok.fail(simd::andn(m, simd::fzero(x)));
    }

    #[inline(always)]
    fn noted(&mut self, x: V) -> V {
        self.ok.note(x);
        x
    }

    /// fa: `a + b`.
    #[inline(always)]
    pub fn fa(&mut self, a: V, b: V) -> V {
        self.noted(simd::fadd(a, b))
    }

    /// fs: `a - b`.
    #[inline(always)]
    pub fn fs(&mut self, a: V, b: V) -> V {
        self.noted(simd::fsub(a, b))
    }

    /// fm: `a * b`.
    #[inline(always)]
    pub fn fm(&mut self, a: V, b: V) -> V {
        self.noted(simd::fmul(a, b))
    }

    /// fma: `a*b + c`, one rounding.
    #[inline(always)]
    pub fn fma(&mut self, a: V, b: V, c: V) -> V {
        self.noted(simd::fmadd(a, b, c))
    }

    /// fnms: `c - a*b`, one rounding.
    #[inline(always)]
    pub fn fnms(&mut self, a: V, b: V, c: V) -> V {
        self.noted(simd::fnmadd(a, b, c))
    }
}

/// `x` in every word of a vector register.
pub use simd::dup as dup_v;

/// fcgt on vector registers: the SPU's order (`float::key`) as signed words, exponent 0 as 0,
/// otherwise the magnitude with the sign applied.
#[inline(always)]
pub fn fcgt_v(a: V, b: V) -> V {
    let key = |x: V| {
        let neg = simd::sign(x);
        let m = simd::and(x, dup_v(0x7FFF_FFFF));
        simd::flush_by(x, simd::sub(simd::xor(m, neg), neg))
    };
    simd::gt_i(key(a), key(b))
}

/// [`fcgt_v`] for operands that are each a zero (either sign) or normal: one host compare. That
/// holds for a [`Loose`] block's results while it is in range (the host's flush-to-zero
/// makes any smaller result a zero, and a block out of range is thrown away) and for normal
/// constants, but not for words read from memory or registers.
pub use simd::fgt as fcgt_ieee;

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
pub use shufb_bytes as shufb;

/// shufb, byte by byte.
#[cfg(any(test, not(any(target_arch = "aarch64", target_arch = "x86_64"))))]
#[inline]
pub fn shufb_bytes(a: W, b: W, c: W) -> W {
    let (a, b, c) = (bytes(a), bytes(b), bytes(c));
    words(std::array::from_fn(|k| match c[k] {
        x if x & 0xE0 == 0xC0 => 0xFF,
        x if x & 0xE0 == 0xE0 => 0x80,
        x if x & 0x80 != 0 => 0,
        x if x & 0x10 == 0 => a[(x & 15) as usize],
        x => b[(x & 15) as usize],
    }))
}

#[cfg(any(test, not(any(target_arch = "aarch64", target_arch = "x86_64"))))]
#[inline]
pub fn bytes(w: W) -> [u8; 16] {
    u128_of(w).to_be_bytes()
}

#[cfg(any(test, not(any(target_arch = "aarch64", target_arch = "x86_64"))))]
#[inline]
pub fn words(b: [u8; 16]) -> W {
    of_u128(u128::from_be_bytes(b))
}

/// rotqby/rotqbyi: rotate left by `n` mod 16 bytes.
#[inline(always)]
pub fn rotqbyi(a: W, n: u32) -> W {
    of_u128(u128_of(a).rotate_left(8 * (n & 15)))
}

/// shlqbyi: shift left by `n` bytes (16 and more give 0).
#[inline]
pub fn shlqbyi(a: W, n: u32) -> W {
    of_u128(u128_of(a).checked_shl(8 * (n & 31)).unwrap_or(0))
}

/// shlqbybi: shift left by bytes, the count from bits 3 to 7 of `b`'s word 0.
#[inline]
pub fn shlqbybi(a: W, b: W) -> W {
    shlqbyi(a, (b[0] >> 3) & 31)
}

/// shlqbi: shift left by the low three bits of `b`'s word 0.
#[inline]
pub fn shlqbi(a: W, b: W) -> W {
    of_u128(u128_of(a) << (b[0] & 7))
}

const INSERT: W = [0x1011_1213, 0x1415_1617, 0x1819_1A1B, 0x1C1D_1E1F];

/// cwd/cwx: insert word 0 of the first shufb operand at the word `addr` names.
#[inline]
pub fn cwd(addr: u32) -> W {
    let mut w = INSERT;
    w[((addr >> 2) & 3) as usize] = 0x0001_0203;
    w
}

/// cbd/cbx: insert byte 3 of the first shufb operand at the byte `addr` names.
#[inline]
pub fn cbd(addr: u32) -> W {
    let mut b = INSERT.map(u32::to_be_bytes);
    b[((addr >> 2) & 3) as usize][(addr & 3) as usize] = 0x03;
    b.map(u32::from_be_bytes)
}

/// chd/chx: insert halfword 1 of the first shufb operand at the halfword `addr` names.
#[inline]
pub fn chd(addr: u32) -> W {
    let mut b = INSERT.map(u32::to_be_bytes);
    let at = (addr & 2) as usize;
    let word = &mut b[((addr >> 2) & 3) as usize];
    (word[at], word[at + 1]) = (0x02, 0x03);
    b.map(u32::from_be_bytes)
}

/// cdd: insert doubleword 0 of the first shufb operand at the doubleword `addr` names.
#[inline]
pub fn cdd(addr: u32) -> W {
    let mut w = INSERT;
    let d = ((addr >> 3) & 1) as usize * 2;
    (w[d], w[d + 1]) = (0x0001_0203, 0x0405_0607);
    w
}

#[inline]
pub fn selb(a: W, b: W, c: W) -> W {
    std::array::from_fn(|i| (a[i] & !c[i]) | (b[i] & c[i]))
}

/// gb: the low bit of each word, word 0's highest, into word 0.
#[inline]
pub fn gb(a: W) -> W {
    [a.iter().fold(0, |x, w| x << 1 | (w & 1)), 0, 0, 0]
}

#[inline]
const fn mask(b: bool) -> u32 {
    if b { !0 } else { 0 }
}

#[inline]
pub fn ceq(a: W, b: W) -> W {
    zip(a, b, |x, y| mask(x == y))
}

#[inline]
pub fn ceqi(a: W, i: u32) -> W {
    a.map(|x| mask(x == i))
}

#[inline]
pub fn sfi(a: W, i: u32) -> W {
    a.map(|x| i.wrapping_sub(x))
}

#[inline]
pub fn ai(a: W, i: u32) -> W {
    a.map(|x| x.wrapping_add(i))
}

#[inline]
pub fn and(a: W, b: W) -> W {
    zip(a, b, |x, y| x & y)
}

#[inline]
pub fn cg(a: W, b: W) -> W {
    zip(a, b, |x, y| u32::from(x.checked_add(y).is_none()))
}

#[inline]
pub fn addx(a: W, b: W, c: W) -> W {
    std::array::from_fn(|i| a[i].wrapping_add(b[i]).wrapping_add(c[i] & 1))
}

#[inline]
pub fn fcgt(a: W, b: W) -> W {
    zip(a, b, float::fcgt)
}

#[inline]
pub const fn splat(a: W) -> W {
    [a[0]; 4]
}

/// Whether two ranges of quadword numbers share none.
#[inline]
pub const fn apart(x: (u32, u32), y: (u32, u32)) -> bool {
    x.1 <= y.0 || y.1 <= x.0
}

/// A small xorshift generator for the kernels' tests.
#[cfg(test)]
pub struct Rng(pub u64);

#[cfg(test)]
#[allow(clippy::should_implement_trait)]
impl Rng {
    pub fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
    pub fn regs(&mut self) -> Regs {
        std::array::from_fn(|_| std::array::from_fn(|_| self.next()))
    }
    /// A float in [-m, m], now and then a zero, a denormal or an extended-range value.
    pub fn f(&mut self, m: f32) -> u32 {
        match self.next() % 64 {
            0 => 0,
            1 => self.next() & 0x807F_FFFF,
            2 => 0x7F00_0000 | (self.next() & 0x80FF_FFFF),
            _ => ((self.next() as f32 / u32::MAX as f32).mul_add(2.0, -1.0) * m).to_bits(),
        }
    }
    pub fn q(&mut self, m: f32) -> W {
        std::array::from_fn(|_| self.f(m))
    }
}

/// Runs `f` with this test thread's float mode as the SPU threads have it, then restores it.
/// Only on hosts with such a mode.
#[cfg(test)]
pub fn in_spu_float_mode(f: impl FnOnce()) {
    simd::in_spu_mode(|| {
        if simd::truncates() {
            f();
        }
    });
}

#[cfg(test)]
#[test]
fn shufb_is_the_spus() {
    let mut g = Rng(7);
    for _ in 0..10_000 {
        let (a, b, c) = (g.q(1.0), g.q(1.0), g.regs()[0]);
        assert_eq!(shufb(a, b, c), shufb_bytes(a, b, c));
    }
}
