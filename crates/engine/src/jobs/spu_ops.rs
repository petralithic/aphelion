//! SPU instructions on whole registers (the lifted helpers', spu_helpers.h), for the kernels
//! that replay a lifted loop's last trip instruction by instruction (`tie_loops`, `tie_cull`,
//! `tie_box`).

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

/// shufb: one table lookup on NEON ([`shufb_v`]).
#[cfg(target_arch = "aarch64")]
#[inline]
pub fn shufb(a: W, b: W, c: W) -> W {
    use float::neon::{q, v};
    q(shufb_v(v(a), v(b), v(c)))
}

/// shufb on NEON registers holding SPU words (word 0 in lane 0, each word in host order).
/// Host byte `i` of the result is SPU byte `i ^ 3` of its word, and so is control byte `i`:
/// it selects SPU byte `k` of `a:b`, host byte `k ^ 3`. So the lookup takes the control's
/// bytes as they are, each index's low two bits flipped, with no byte reversals.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn shufb_v(
    a: core::arch::aarch64::uint32x4_t,
    b: core::arch::aarch64::uint32x4_t,
    c: core::arch::aarch64::uint32x4_t,
) -> core::arch::aarch64::uint32x4_t {
    use core::arch::aarch64::*;
    // SAFETY: NEON is part of the aarch64 baseline, and none of these touch memory.
    unsafe {
        let c = vreinterpretq_u8_u32(c);
        let i = veorq_u8(vandq_u8(c, vdupq_n_u8(0x1F)), vdupq_n_u8(3));
        let t = vqtbl2q_u8(
            uint8x16x2_t(vreinterpretq_u8_u32(a), vreinterpretq_u8_u32(b)),
            i,
        );
        // 10xxxxxx gives 0x00, 110xxxxx 0xFF and 111xxxxx 0x80.
        let ff = vcgeq_u8(c, vdupq_n_u8(0xC0));
        let e0 = vcgeq_u8(c, vdupq_n_u8(0xE0));
        let special = vorrq_u8(vbicq_u8(ff, e0), vandq_u8(e0, vdupq_n_u8(0x80)));
        vreinterpretq_u32_u8(vbslq_u8(vcgeq_u8(c, vdupq_n_u8(0x80)), special, t))
    }
}

/// The SPU's float ops on one NEON block, as `float::neon::Block`'s but unflushed: a result's
/// exponent-0 lanes are not made +0. Under the FPCR `float::host_truncates` needs, the host
/// flushes such a result to a zero that may be -0 where the SPU has +0, and these ops treat -0
/// like +0 except in the sign of a zero result, so the difference never reaches a nonzero
/// lane, and fcgt doesn't see it. Pass values that are stored, or that reach a non-float op
/// (a reciprocal estimate), through `float::neon::flush`. Each op is two instructions shorter
/// on its dependency path than the flushing one.
#[cfg(target_arch = "aarch64")]
pub struct Loose {
    ok: core::arch::aarch64::uint32x4_t,
}

#[cfg(target_arch = "aarch64")]
mod loose {
    use super::Loose;
    use core::arch::aarch64::*;

    // SAFETY (every unsafe block here): NEON is part of the aarch64 baseline, and these
    // intrinsics touch no memory.

    type V = uint32x4_t;

    #[inline(always)]
    fn f(x: V) -> float32x4_t {
        unsafe { vreinterpretq_f32_u32(x) }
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
                ok: super::dup_v(!0),
            }
        }

        /// True when every result since [`Loose::new`] is the SPU's, up to a zero's sign.
        #[inline(always)]
        pub fn in_range(&self) -> bool {
            unsafe { vminvq_u32(self.ok) == !0 }
        }

        /// [`Loose::in_range`] in the lanes `skip` doesn't set: for a block whose other
        /// lanes' results don't depend on their ops' values.
        #[inline(always)]
        pub fn in_range_but(&self, skip: V) -> bool {
            unsafe { vminvq_u32(vorrq_u32(self.ok, skip)) == !0 }
        }

        /// Out of range in the lanes `m` sets where `x` isn't a zero.
        #[inline(always)]
        pub fn need_zero(&mut self, m: V, x: V) {
            unsafe {
                let nz = vmvnq_u32(vceqzq_f32(f(x)));
                self.ok = vbicq_u32(self.ok, vandq_u32(m, nz));
            }
        }

        #[inline(always)]
        fn noted(&mut self, s: float32x4_t) -> V {
            unsafe {
                let m = vcaltq_f32(s, vdupq_n_f32(f32::MAX));
                // The and is opaque so it stays where the result is made: a plain one LLVM
                // reassociates into one tree at the end, every mask kept until then, which in
                // the narrow job's 87-op block spilled them all to the stack.
                core::arch::asm!(
                    "and {ok:v}.16b, {ok:v}.16b, {m:v}.16b",
                    ok = inout(vreg) self.ok,
                    m = in(vreg) m,
                    options(pure, nomem, nostack, preserves_flags),
                );
                vreinterpretq_u32_f32(s)
            }
        }

        /// fa: `a + b`.
        #[inline(always)]
        pub fn fa(&mut self, a: V, b: V) -> V {
            self.noted(unsafe { vaddq_f32(f(a), f(b)) })
        }

        /// fs: `a - b`.
        #[inline(always)]
        pub fn fs(&mut self, a: V, b: V) -> V {
            self.noted(unsafe { vsubq_f32(f(a), f(b)) })
        }

        /// fm: `a * b`.
        #[inline(always)]
        pub fn fm(&mut self, a: V, b: V) -> V {
            self.noted(unsafe { vmulq_f32(f(a), f(b)) })
        }

        /// fma: `a*b + c`, one rounding.
        #[inline(always)]
        pub fn fma(&mut self, a: V, b: V, c: V) -> V {
            self.noted(unsafe { vfmaq_f32(f(c), f(a), f(b)) })
        }

        /// fnms: `c - a*b`, one rounding.
        #[inline(always)]
        pub fn fnms(&mut self, a: V, b: V, c: V) -> V {
            self.noted(unsafe { vfmsq_f32(f(c), f(a), f(b)) })
        }
    }
}

/// `x` in every word of a NEON register.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn dup_v(x: u32) -> core::arch::aarch64::uint32x4_t {
    // SAFETY: NEON is part of the aarch64 baseline.
    unsafe { core::arch::aarch64::vdupq_n_u32(x) }
}

/// fcgt on NEON registers holding SPU words: the SPU's order (`float::key`) as signed words,
/// exponent 0 as 0, otherwise the magnitude with the sign applied.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn fcgt_v(
    a: core::arch::aarch64::uint32x4_t,
    b: core::arch::aarch64::uint32x4_t,
) -> core::arch::aarch64::uint32x4_t {
    use core::arch::aarch64::*;
    // SAFETY: NEON is part of the aarch64 baseline, and none of these touch memory.
    let key = |x: uint32x4_t| unsafe {
        let m = vreinterpretq_s32_u32(vandq_u32(x, vdupq_n_u32(0x7FFF_FFFF)));
        let neg = vshrq_n_s32::<31>(vreinterpretq_s32_u32(x));
        let k = vsubq_s32(veorq_s32(m, neg), neg);
        vandq_s32(
            k,
            vreinterpretq_s32_u32(vtstq_u32(x, vdupq_n_u32(0x7F80_0000))),
        )
    };
    // SAFETY: as above.
    unsafe { vcgtq_s32(key(a), key(b)) }
}

/// [`fcgt_v`] for operands that are each a zero (either sign) or normal: one `fcmgt`. That
/// holds for a [`Loose`] block's results while it is in range (the host's flush-to-zero
/// makes any smaller result a zero, and a block out of range is thrown away) and for normal
/// constants, but not for words read from memory or registers.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn fcgt_ieee(
    a: core::arch::aarch64::uint32x4_t,
    b: core::arch::aarch64::uint32x4_t,
) -> core::arch::aarch64::uint32x4_t {
    use core::arch::aarch64::*;
    // SAFETY: NEON is part of the aarch64 baseline, and this touches no memory.
    unsafe { vcgtq_f32(vreinterpretq_f32_u32(a), vreinterpretq_f32_u32(b)) }
}

#[cfg(not(target_arch = "aarch64"))]
pub use shufb_bytes as shufb;

/// shufb, byte by byte.
#[cfg(any(test, not(target_arch = "aarch64")))]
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

#[cfg(any(test, not(target_arch = "aarch64")))]
#[inline]
pub fn bytes(w: W) -> [u8; 16] {
    u128_of(w).to_be_bytes()
}

#[cfg(any(test, not(target_arch = "aarch64")))]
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

/// Runs `f` with this test thread's FPCR in the SPU threads' float mode, then restores it.
#[cfg(all(test, target_arch = "aarch64"))]
pub fn in_spu_float_mode(f: impl FnOnce()) {
    let fpcr: u64;
    // SAFETY: reads, then sets and restores, this test thread's FPCR only.
    unsafe {
        core::arch::asm!("mrs {}, fpcr", out(reg) fpcr);
        core::arch::asm!("msr fpcr, {}", in(reg) float::FPCR_RZ_FZ);
    }
    assert!(float::host_truncates());
    f();
    // SAFETY: as above.
    unsafe { core::arch::asm!("msr fpcr, {}", in(reg) fpcr) };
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
