//! The sound's float blocks: [`Lanes`] whose ops check nothing, for loops long enough that a check
//! on each op is most of the work.
//!
//! `Loose` looks at every result, since one past the largest single is where the host and the SPU
//! part. The host notes the same thing itself, for nothing: an op whose result is too large sets
//! the overflow bit of its float status, which stays set. So [`watched!`] clears that bit, runs the
//! whole loop, and looks at it once. Words read from memory are the only other way out of the range
//! (the SPU has numbers where the host has infinities and NaNs, and those overflow nothing), and
//! [`Block::take`] looks at those. A filter's loop need only take what it ends with: each sample
//! follows from the last one, so one that isn't finite leaves none after it that is.

use super::super::fields::{from_int, to_int};
use super::super::lanes::Lanes;
use super::super::simd::{self, V};
use super::super::spu_ops::{Loose, W};
use super::Samples;
use perihelion_runtime::spu::float::Fpu;

/// Sixteen bytes of samples as the SPU stores them.
pub type Quad = [u8; 16];

/// What the sound's loops need beyond [`Lanes`].
pub trait Block: Lanes {
    /// Words from memory, noted as such.
    fn take(&mut self, x: Self::V) -> Self::V;
    /// A result to be stored: a zero as the SPU's.
    fn settle(x: Self::V) -> Self::V;
    fn get(from: &Quad) -> Self::V;
    fn put(to: &mut Quad, x: Self::V);
    /// `a` times lane `K` of `by`.
    fn fm_by<const K: i32>(&mut self, a: Self::V, by: Self::V) -> Self::V;
    /// For each of the four, `(x1 + x3) + (x2 + x0)`.
    #[inline(always)]
    fn sums(&mut self, x: [Self::V; 4]) -> Self::V {
        let [a, b, c, d] = Self::tr(x);
        let (bd, ca) = (self.fa(b, d), self.fa(c, a));
        self.fa(bd, ca)
    }
    /// cfltu with 12 bits after the point, for floats from 0 to 2^19.
    fn fixed(x: Self::V) -> W;
    /// A block of a stream's 28 steps, in order: each a float from its four bits at the top of a
    /// 16-bit word, shifted down.
    fn steps(block: &Quad) -> [Self::V; 7];
}

impl Block for Fpu {
    fn take(&mut self, x: W) -> W {
        x
    }
    fn settle(x: W) -> W {
        x
    }
    fn get(from: &Quad) -> W {
        let (words, _) = from.as_chunks::<4>();
        std::array::from_fn(|i| u32::from_be_bytes(words[i]))
    }
    fn put(to: &mut Quad, x: W) {
        *to.as_chunks_mut().0.as_mut_array().expect("four words") = x.map(u32::to_be_bytes);
    }
    fn fm_by<const K: i32>(&mut self, a: W, by: W) -> W {
        self.fm4(a, [by[K as usize]; 4])
    }
    fn fixed(x: W) -> W {
        x.map(|x| super::super::fields::to_uint(x, 12))
    }
    fn steps(block: &Quad) -> [W; 7] {
        let step = |i: usize| {
            let bits = u32::from(block[2 + i / 2]) >> (4 * (i % 2)) & 15;
            let x = i32::from((bits << 12) as u16 as i16) >> (block[0] & 15);
            (x as f32 * (1.0 / 32768.0)).to_bits()
        };
        std::array::from_fn(|q| [0, 1, 2, 3].map(|i| step(4 * q + i)))
    }
}

/// Whole numbers in the lanes, for the sound's scalar work done four at a time.
pub trait Cut: Lanes {
    /// cflts and csflt, for floats under 2^23.
    fn whole(x: Self::V) -> Self::V;
    fn count(x: Self::V) -> Self::V;
    fn eq(a: Self::V, b: Self::V) -> Self::V;
    /// Two to the `x`, for whole numbers from -126 to 127.
    fn two_to(x: Self::V) -> Self::V;
}

impl Cut for Fpu {
    fn whole(x: W) -> W {
        x.map(|x| to_int(x, 0))
    }
    fn count(x: W) -> W {
        x.map(from_int)
    }
    fn eq(a: W, b: W) -> W {
        std::array::from_fn(|i| u32::from(a[i] == b[i]).wrapping_neg())
    }
    fn two_to(x: W) -> W {
        x.map(|x| x.wrapping_add(127) << 23)
    }
}

/// A block's ops that are another function each.
macro_rules! ops {
    ($($name:ident($($x:ident: $t:ty),*) -> $r:ty = $by:path;)*) => {
        $(#[inline(always)]
        fn $name($($x: $t),*) -> $r {
            $by($($x),*)
        })*
    };
    (self: $($name:ident($($x:ident: $t:ty),*) = $by:path;)*) => {
        $(#[inline(always)]
        fn $name(&mut self, $($x: $t),*) -> V {
            $by($($x),*)
        })*
    };
}

impl Cut for Loose {
    ops! {
        whole(x: V) -> V = simd::to_i32;
        count(x: V) -> V = simd::from_i32;
        eq(a: V, b: V) -> V = simd::eq;
    }
    #[inline(always)]
    fn two_to(x: V) -> V {
        simd::shl::<23>(simd::add(x, simd::dup(127)))
    }
}

/// The block without checks. It holds zeros while every word taken was a finite float.
pub struct Free(V);

impl Free {
    #[allow(clippy::new_without_default)]
    #[inline(always)]
    pub fn new() -> Self {
        Self(simd::dup(0))
    }

    /// Whether all it took was finite.
    #[inline(always)]
    pub fn tame(&self) -> bool {
        simd::w(simd::fzero(self.0)) == [!0; 4]
    }
}

impl Lanes for Free {
    type V = V;
    ops! {
        dup(x: u32) -> V = Loose::dup;
        v(w: W) -> V = Loose::v;
        w(x: V) -> W = Loose::w;
        gt(a: V, b: V) -> V = Loose::gt;
        gt_spu(a: V, b: V) -> V = Loose::gt_spu;
        sel(m: V, yes: V, no: V) -> V = Loose::sel;
        and(a: V, b: V) -> V = Loose::and;
        or(a: V, b: V) -> V = Loose::or;
        xor(a: V, b: V) -> V = Loose::xor;
        flush(x: V) -> V = Loose::flush;
        recip(x: V) -> V = Loose::recip;
        rsqrt(x: V) -> V = Loose::rsqrt;
        flat(x: V) -> V = Loose::flat;
        ld(ls: *mut u8, a: u32) -> V = Loose::ld;
        tr(q: [V; 4]) -> [V; 4] = Loose::tr;
    }
    ops! { self:
        fa(a: V, b: V) = simd::fadd;
        fs(a: V, b: V) = simd::fsub;
        fm(a: V, b: V) = simd::fmul;
        fma(a: V, b: V, c: V) = simd::fmadd;
        fnms(a: V, b: V, c: V) = simd::fnmadd;
    }
    #[inline(always)]
    fn shr<const N: i32>(a: V) -> V {
        simd::shr::<N>(a)
    }
    /// Its words are taken as wild ones.
    #[inline(always)]
    fn need_zero(&mut self, m: V, x: V) {
        self.take(simd::andn(m, simd::fzero(x)));
    }
}

impl Block for Free {
    ops! {
        settle(x: V) -> V = host::settle;
        fixed(x: V) -> W = host::fixed;
        steps(block: &Quad) -> [V; 7] = host::steps;
    }
    #[cfg(target_arch = "aarch64")]
    ops! { self: sums(x: [V; 4]) = host::sums; }
    #[inline(always)]
    fn take(&mut self, x: V) -> V {
        // 0 times a float that isn't finite is a NaN, and so is any sum with one.
        self.0 = simd::fmadd(x, simd::dup(0), self.0);
        x
    }
    #[inline(always)]
    fn get(from: &Quad) -> V {
        // SAFETY: 16 bytes.
        simd::rev(unsafe { simd::load(from.as_ptr()) })
    }
    #[inline(always)]
    fn put(to: &mut Quad, x: V) {
        // SAFETY: 16 bytes.
        unsafe { simd::store(to.as_mut_ptr(), simd::rev(x)) };
    }
    #[inline(always)]
    fn fm_by<const K: i32>(&mut self, a: V, by: V) -> V {
        host::fm_by::<K>(a, by)
    }
}

#[cfg(target_arch = "aarch64")]
mod host {
    use super::{Quad, V, W, simd};
    use core::arch::aarch64::*;

    /// FPSR's cumulative overflow bit.
    pub const OVERFLOW: u64 = 1 << 2;

    // SAFETY (every unsafe block here that doesn't say otherwise): NEON is part of the aarch64
    // baseline, and the intrinsics touch no memory.

    /// The float status once `made` is written, which its address is here to say.
    #[inline(always)]
    pub fn status<T>(made: &T) -> u64 {
        let x: u64;
        // SAFETY: only reads this thread's float status. The compiler moves no memory access
        // across this, nor a call that has one.
        unsafe {
            core::arch::asm!(
                "/* {} */", "mrs {}, fpsr",
                in(reg) core::ptr::from_ref(made).cast::<u8>(), out(reg) x,
                options(nostack),
            );
        }
        x
    }

    #[inline(always)]
    pub fn set_status(x: u64) {
        // SAFETY: only this thread's float status, whose bits nothing else reads.
        unsafe { core::arch::asm!("msr fpsr, {}", in(reg) x, options(nostack)) };
    }

    /// The host's truncating sum of -0 and +0 is +0. In assembly, as the compiler takes sums to
    /// round to nearest without flushing, and drops this one where such a sum can't be -0.
    #[inline(always)]
    pub fn settle(x: V) -> V {
        let y;
        // SAFETY: arithmetic on registers.
        unsafe {
            core::arch::asm!(
                "fadd {y:v}.4s, {x:v}.4s, {zero:v}.4s",
                y = lateout(vreg) y,
                x = in(vreg) x,
                zero = in(vreg) simd::dup(0),
                options(pure, nomem, nostack, preserves_flags),
            );
        }
        y
    }

    #[inline(always)]
    fn f(x: V) -> float32x4_t {
        unsafe { vreinterpretq_f32_u32(x) }
    }

    #[inline(always)]
    pub fn fm_by<const K: i32>(a: V, by: V) -> V {
        unsafe { vreinterpretq_u32_f32(vmulq_laneq_f32::<K>(f(a), f(by))) }
    }

    #[inline(always)]
    pub fn sums([a, b, c, d]: [V; 4]) -> V {
        unsafe {
            let two = |a: V, b: V| {
                let (a, b) = (vreinterpretq_f64_u32(a), vreinterpretq_f64_u32(b));
                let low = vreinterpretq_f32_f64(vzip1q_f64(a, b));
                vaddq_f32(low, vreinterpretq_f32_f64(vzip2q_f64(a, b)))
            };
            vreinterpretq_u32_f32(vpaddq_f32(two(a, b), two(c, d)))
        }
    }

    #[inline(always)]
    pub fn fixed(x: V) -> W {
        simd::w(unsafe { vcvtq_n_u32_f32::<12>(f(x)) })
    }

    #[inline(always)]
    pub fn steps(block: &Quad) -> [V; 7] {
        // SAFETY: 16 bytes at `block`.
        unsafe {
            let x = vld1q_u8(block.as_ptr());
            let down = vdupq_n_s16(-i16::from(block[0] & 15));
            let x = vextq_u8::<2>(x, x);
            let (low, high) = (vshlq_n_u8::<4>(x), vandq_u8(x, vdupq_n_u8(0xF0)));
            let (a, b, zero) = (vzip1q_u8(low, high), vzip2q_u8(low, high), vdupq_n_u8(0));
            let shift = |x| vshlq_s16(vreinterpretq_s16_u8(x), down);
            let float = |x| vreinterpretq_u32_f32(vcvtq_n_f32_s32::<15>(x));
            let low = |x| float(vmovl_s16(vget_low_s16(x)));
            let high = |x| float(vmovl_high_s16(x));
            let (p, q) = (shift(vzip1q_u8(zero, a)), shift(vzip2q_u8(zero, a)));
            let (r, s) = (shift(vzip1q_u8(zero, b)), shift(vzip2q_u8(zero, b)));
            [low(p), high(p), low(q), high(q), low(r), high(r), low(s)]
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod host {
    use super::{Quad, V, W, simd};
    use core::arch::x86_64::*;
    pub use simd::set_mode as set_status;

    /// MXCSR's overflow bit.
    pub const OVERFLOW: u32 = 1 << 3;

    /// The float status once `made` is written, which its address is here to say.
    #[inline(always)]
    pub fn status<T>(made: &T) -> u32 {
        // SAFETY: nothing.
        unsafe {
            core::arch::asm!("/* {} */", in(reg) core::ptr::from_ref(made).cast::<u8>(), options(nostack, preserves_flags));
        }
        simd::mode()
    }

    #[inline(always)]
    pub fn settle(x: V) -> V {
        simd::andn(x, simd::fzero(x))
    }

    #[inline(always)]
    pub fn fm_by<const K: i32>(a: V, by: V) -> V {
        // SAFETY: arithmetic on registers, SSE2.
        let by = unsafe {
            match K {
                0 => _mm_shuffle_epi32::<0x00>(by),
                1 => _mm_shuffle_epi32::<0x55>(by),
                2 => _mm_shuffle_epi32::<0xAA>(by),
                _ => _mm_shuffle_epi32::<0xFF>(by),
            }
        };
        simd::fmul(a, by)
    }

    #[inline(always)]
    pub fn fixed(x: V) -> W {
        simd::w(simd::to_i32(simd::fmul(x, simd::dup(4096f32.to_bits()))))
    }

    #[inline(always)]
    pub fn steps(block: &Quad) -> [V; 7] {
        // SAFETY: SSE2 on registers but for the load, 16 bytes at `block`.
        unsafe {
            let x = _mm_srli_si128::<2>(_mm_loadu_si128(block.as_ptr().cast()));
            let down = _mm_cvtsi32_si128(i32::from(block[0] & 15));
            let (top, zero) = (_mm_set1_epi8(0xF0u8 as i8), _mm_setzero_si128());
            let (low, high) = (
                _mm_and_si128(_mm_slli_epi16::<4>(x), top),
                _mm_and_si128(x, top),
            );
            let (a, b) = (_mm_unpacklo_epi8(low, high), _mm_unpackhi_epi8(low, high));
            let a = [_mm_unpacklo_epi8(zero, a), _mm_unpackhi_epi8(zero, a)];
            let b = [_mm_unpacklo_epi8(zero, b), _mm_unpackhi_epi8(zero, b)];
            let mut out = [zero; 7];
            for q in 0..7 {
                let x = if q < 4 { a[q / 2] } else { b[q / 2 - 2] };
                let x = _mm_sra_epi16(x, down);
                let x = if q % 2 == 0 {
                    _mm_unpacklo_epi16(x, x)
                } else {
                    _mm_unpackhi_epi16(x, x)
                };
                let x = simd::from_i32(_mm_srai_epi32::<16>(x));
                out[q] = simd::fmul(x, simd::dup((1.0f32 / 32768.0).to_bits()));
            }
            out
        }
    }
}

/// Never run: [`simd::truncates`] says no here.
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
mod host {
    use super::{Block, Fpu, Quad, V, W};

    pub const OVERFLOW: u32 = 1;
    pub fn status<T>(_: &T) -> u32 {
        OVERFLOW
    }
    pub fn set_status(_: u32) {}
    pub fn settle(x: V) -> V {
        x
    }
    pub fn fm_by<const K: i32>(a: V, by: V) -> V {
        Fpu::exact().fm_by::<K>(a, by)
    }
    pub fn fixed(x: V) -> W {
        Fpu::fixed(x)
    }
    pub fn steps(block: &Quad) -> [V; 7] {
        Fpu::steps(block)
    }
}

/// Words as the block has them.
#[inline(always)]
pub fn load<L: Lanes, const N: usize>(x: &[W; N]) -> [L::V; N] {
    let mut v = [L::dup(0); N];
    for i in 0..N {
        v[i] = L::v(x[i]);
    }
    v
}

/// What a loop ends with, taken and settled.
#[inline(always)]
pub fn keep<L: Block, const N: usize>(o: &mut L, x: [L::V; N]) -> [W; N] {
    let mut w = [[0; 4]; N];
    for i in 0..N {
        w[i] = L::w(L::settle(o.take(x[i])));
    }
    w
}

/// Step `q` of four channels, a sample of each in every vector.
#[inline(always)]
pub fn across<L: Block, S: Samples>(x: [&S; 4], q: usize) -> [L::V; 4] {
    L::tr([
        x[0].four::<L>(q),
        x[1].four::<L>(q),
        x[2].four::<L>(q),
        x[3].four::<L>(q),
    ])
}

/// `f`'s value if no float op in it overflowed. It is a call of its own, so that its ops stay
/// between the two looks at the status.
#[inline(always)]
pub fn watch<T>(f: impl FnOnce() -> Option<T>) -> Option<T> {
    #[inline(never)]
    fn call<T>(f: impl FnOnce() -> T) -> T {
        f()
    }
    let was = host::status(&());
    if was & host::OVERFLOW != 0 {
        host::set_status(was & !host::OVERFLOW);
    }
    let made = call(f);
    if host::status(&made) & host::OVERFLOW == 0 {
        made
    } else {
        None
    }
}

/// `$body` on a [`Free`] block, or on `$fpu`'s exact ops when the host doesn't truncate or something
/// was out of its range. `$body` may run twice: what it writes, it writes whole, and it reads none of
/// it.
macro_rules! watched {
    ($fpu:expr, |$o:ident| $body:expr) => {{
        let fast = if $crate::jobs::simd::truncates() {
            $crate::jobs::sound::free::watch(|| {
                $crate::jobs::simd::wide!({
                    let $o = &mut $crate::jobs::sound::free::Free::new();
                    let r = $body;
                    $o.tame().then_some(r)
                })
            })
        } else {
            None
        };
        match fast {
            Some(r) => r,
            None => {
                let $o = &mut { $fpu };
                $body
            }
        }
    }};
}
pub(crate) use watched;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::spu_ops::Rng;
    use std::hint::black_box;

    #[test]
    fn a_blocks_steps_are_the_ones_worked_out_one_by_one() {
        let mut g = Rng(0x57E9);
        for _ in 0..20_000 {
            let b: Quad = std::array::from_fn(|_| g.next() as u8);
            let got = simd::in_spu_mode(|| simd::wide!(Free::steps(&b)).map(simd::w));
            assert_eq!(got, Fpu::steps(&b), "{b:02X?}");
        }
    }

    /// Each way out of the host's range is seen, and a zero comes out as the SPU's.
    #[test]
    fn a_block_out_of_range_runs_on_the_exact_ops() {
        const BIG: u32 = 0x7F00_0000;
        let add = |a: u32, b: u32| {
            let (a, b) = (black_box([a; 4]), black_box([b; 4]));
            simd::in_spu_mode(|| {
                let f = Fpu::current();
                let run = |o: &mut Free| -> W {
                    let (a, b) = (o.take(simd::v(a)), o.take(simd::v(b)));
                    let x = o.fa(a, b);
                    simd::w(Free::settle(x))
                };
                let free = watch(|| {
                    let mut o = Free::new();
                    let r = run(&mut o);
                    o.tame().then_some(r)
                });
                (free, f.fa4(a, b))
            })
        };
        for (a, b) in [
            (BIG, BIG),
            (0x7F80_0000, 0),
            (0xFFC0_0001, 1),
            (0x7FFF_FFFF, 0xFFFF_FFFF),
        ] {
            assert_eq!(add(a, b).0, None, "{a:08X} {b:08X}");
        }
        for (a, b) in [
            (0x8000_0000, 0x8000_0000),
            (0x8000_0001, 0x8000_0000),
            (0x8080_0001, 0x0080_0000),
            (0x3F80_0000, 0xBF80_0000),
            (0x7F00_0000, 0x7E00_0000),
            (0x3F80_0000, 0x3300_0001),
        ] {
            let (free, exact) = add(a, b);
            assert_eq!(free, Some(exact), "{a:08X} {b:08X}");
        }
    }
}
