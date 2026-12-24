//! VMX (AltiVec) instructions on NEON registers, with the lifted code's exact semantics
//! (the runtime's runtime/ppu/ppu_vmx.h, which follows PowerISA 2.02 as RPCS3's interpreter
//! does with its accuracy options on): VSCR[NJ] flushes denormal float inputs and results to
//! zero, a NaN operand propagates (A, then B, then C) with its quiet bit set, a NaN made from
//! numbers is 0x7FC00000, and the saturating conversions set VSCR[SAT].
//!
//! A [`V`] holds a vector register's four words as host integers, word 0 (the leftmost, at
//! the lowest address) in lane 0: [`V::from_be`] and [`V::to_be`] convert from and to the
//! big-endian bytes `ppu_context` and guest memory hold. Bitwise operations don't care about
//! the order, so a function converts once on the way in and once on the way out instead of
//! around every instruction as the lifted code's helpers do.
//!
//! Every lane computation here is the one ppu_vmx.h's NEON or scalar code does on the same
//! host (round to nearest, no flush to zero: the PPU threads' default FPCR).

use core::arch::aarch64::*;

use super::{VSCR_NJ, VSCR_SAT};

/// One vector register, word 0 in lane 0 (see the module docs).
#[derive(Clone, Copy)]
pub struct V(pub uint32x4_t);

const QNAN: u32 = 0x7FC0_0000;

impl V {
    #[inline(always)]
    pub fn from_be(b: [u8; 16]) -> V {
        // SAFETY: NEON is part of the aarch64 base ISA; a 16-byte load from a local.
        V(unsafe { vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(b.as_ptr()))) })
    }

    #[inline(always)]
    pub fn to_be(self) -> [u8; 16] {
        let mut b = [0u8; 16];
        // SAFETY: as above, a 16-byte store to a local.
        unsafe { vst1q_u8(b.as_mut_ptr(), vrev32q_u8(vreinterpretq_u8_u32(self.0))) };
        b
    }

    /// `vspltisw`: every word the sign-extended immediate.
    #[inline(always)]
    pub fn splat_i(i: i32) -> V {
        // SAFETY: see from_be.
        V(unsafe { vdupq_n_u32(i as u32) })
    }

    /// `vspltw`: every word word `i`.
    #[inline(always)]
    pub fn splat_w<const I: i32>(self) -> V {
        // SAFETY: see from_be.
        V(unsafe { vdupq_laneq_u32::<I>(self.0) })
    }

    #[inline(always)]
    pub fn lane(self, i: usize) -> u32 {
        // SAFETY: see from_be; a plain reinterpretation as an array.
        let w: [u32; 4] = unsafe { core::mem::transmute(self.0) };
        w[i]
    }
}

macro_rules! neon {
    ($e:expr) => {
        // SAFETY: NEON is part of the aarch64 base ISA.
        unsafe { $e }
    };
}

#[inline(always)]
fn f(v: uint32x4_t) -> float32x4_t {
    neon!(vreinterpretq_f32_u32(v))
}

#[inline(always)]
fn u(v: float32x4_t) -> uint32x4_t {
    neon!(vreinterpretq_u32_f32(v))
}

#[inline(always)]
fn dup(x: u32) -> uint32x4_t {
    neon!(vdupq_n_u32(x))
}

/// All ones when VSCR[NJ] is set.
#[inline(always)]
pub fn nj(vscr: u32) -> uint32x4_t {
    dup(if vscr & VSCR_NJ != 0 { !0 } else { 0 })
}

/// A denormal lane made a zero of its sign, when `nj` says so (`vmx_flush`).
#[inline(always)]
fn flush(x: uint32x4_t, nj: uint32x4_t) -> uint32x4_t {
    let den = neon!(vandq_u32(vceqzq_u32(vandq_u32(x, dup(0x7F80_0000))), nj));
    neon!(vbslq_u32(den, vandq_u32(x, dup(0x8000_0000)), x))
}

#[inline(always)]
fn isnan(x: uint32x4_t) -> uint32x4_t {
    neon!(vcgtq_u32(vandq_u32(x, dup(0x7FFF_FFFF)), dup(0x7F80_0000)))
}

/// A NaN result made the default NaN (`vmx_fix`).
#[inline(always)]
fn fix(r: uint32x4_t) -> uint32x4_t {
    neon!(vbslq_u32(isnan(r), dup(QNAN), r))
}

/// A NaN in `a`, else in `b`, quieted; else the result fixed (`vmx_vnan2`).
#[inline(always)]
fn nan2(r: uint32x4_t, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
    let o = neon!(vbslq_u32(isnan(b), vorrq_u32(b, dup(QNAN)), fix(r)));
    neon!(vbslq_u32(isnan(a), vorrq_u32(a, dup(QNAN)), o))
}

/// A NaN in `b` quieted, else the result fixed (`vmx_vnan1`).
#[inline(always)]
fn nan1(r: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
    neon!(vbslq_u32(isnan(b), vorrq_u32(b, dup(QNAN)), fix(r)))
}

impl V {
    #[inline(always)]
    pub fn and(self, b: V) -> V {
        V(neon!(vandq_u32(self.0, b.0)))
    }
    /// `vandc`: a & !b.
    #[inline(always)]
    pub fn andc(self, b: V) -> V {
        V(neon!(vbicq_u32(self.0, b.0)))
    }
    #[inline(always)]
    pub fn or(self, b: V) -> V {
        V(neon!(vorrq_u32(self.0, b.0)))
    }
    #[inline(always)]
    pub fn xor(self, b: V) -> V {
        V(neon!(veorq_u32(self.0, b.0)))
    }
    /// `vsel d, a, b, c` (`self` is a): where `c` has a 1 bit, `b`'s bit, else `a`'s.
    #[inline(always)]
    pub fn sel(self, b: V, c: V) -> V {
        V(neon!(vbslq_u32(c.0, b.0, self.0)))
    }
    /// `vadduwm`.
    #[inline(always)]
    pub fn add_w(self, b: V) -> V {
        V(neon!(vaddq_u32(self.0, b.0)))
    }
    /// `vsubuwm`.
    #[inline(always)]
    pub fn sub_w(self, b: V) -> V {
        V(neon!(vsubq_u32(self.0, b.0)))
    }
    /// `vslw`: each word shifted left by the low 5 bits of `b`'s.
    #[inline(always)]
    pub fn slw(self, b: V) -> V {
        let n = neon!(vreinterpretq_s32_u32(vandq_u32(b.0, dup(31))));
        V(neon!(vshlq_u32(self.0, n)))
    }
    /// `vsrw`: logical right shift.
    #[inline(always)]
    pub fn srw(self, b: V) -> V {
        let n = neon!(vnegq_s32(vreinterpretq_s32_u32(vandq_u32(b.0, dup(31)))));
        V(neon!(vshlq_u32(self.0, n)))
    }
    /// `vsraw`: arithmetic right shift.
    #[inline(always)]
    pub fn sraw(self, b: V) -> V {
        let n = neon!(vnegq_s32(vreinterpretq_s32_u32(vandq_u32(b.0, dup(31)))));
        V(neon!(vreinterpretq_u32_s32(vshlq_s32(
            vreinterpretq_s32_u32(self.0),
            n
        ))))
    }
    /// `vcmpequw`.
    #[inline(always)]
    pub fn cmpeq_w(self, b: V) -> V {
        V(neon!(vceqq_u32(self.0, b.0)))
    }
    /// `vcmpgtsw`.
    #[inline(always)]
    pub fn cmpgt_sw(self, b: V) -> V {
        V(neon!(vcgtq_s32(
            vreinterpretq_s32_u32(self.0),
            vreinterpretq_s32_u32(b.0)
        )))
    }
    /// `vcmpgtuw`.
    #[inline(always)]
    pub fn cmpgt_uw(self, b: V) -> V {
        V(neon!(vcgtq_u32(self.0, b.0)))
    }
    /// `vcmpeqfp`.
    #[inline(always)]
    pub fn cmpeq_fp(self, b: V) -> V {
        V(neon!(vceqq_f32(f(self.0), f(b.0))))
    }
    /// `vcmpgtfp`.
    #[inline(always)]
    pub fn cmpgt_fp(self, b: V) -> V {
        V(neon!(vcgtq_f32(f(self.0), f(b.0))))
    }
    /// `vcmpgefp`.
    #[inline(always)]
    pub fn cmpge_fp(self, b: V) -> V {
        V(neon!(vcgeq_f32(f(self.0), f(b.0))))
    }
    /// The CR6 field a record-form compare (`vcmp*.`) sets from its result: 8 when every
    /// lane is true, 2 when none is.
    #[inline(always)]
    pub fn cr6(self) -> u32 {
        let all = neon!(vminvq_u32(self.0)) != 0;
        let none = neon!(vmaxvq_u32(self.0)) == 0;
        (u32::from(all) << 3) | (u32::from(none) << 1)
    }
    /// `vaddfp`.
    #[inline(always)]
    pub fn addfp(self, b: V, vscr: u32) -> V {
        let n = nj(vscr);
        let (x, y) = (flush(self.0, n), flush(b.0, n));
        V(flush(nan2(u(neon!(vaddq_f32(f(x), f(y)))), x, y), n))
    }
    /// `vsubfp`.
    #[inline(always)]
    pub fn subfp(self, b: V, vscr: u32) -> V {
        let n = nj(vscr);
        let (x, y) = (flush(self.0, n), flush(b.0, n));
        V(flush(nan2(u(neon!(vsubq_f32(f(x), f(y)))), x, y), n))
    }
    /// `vmx_vmaddfp(d, a, b, c)`: a * c + b, fused (`self` is a; the arguments in the
    /// helper's order, which is how the lift writes them). NaN operands are left to the fused
    /// result made the default NaN, as the helper does.
    #[inline(always)]
    pub fn madd(self, b: V, c: V, vscr: u32) -> V {
        let n = nj(vscr);
        let (x, y, z) = (flush(self.0, n), flush(b.0, n), flush(c.0, n));
        V(flush(fix(u(neon!(vfmaq_f32(f(y), f(x), f(z))))), n))
    }
    /// `vmx_vnmsubfp(d, a, b, c)`: -(a * c - b), fused.
    #[inline(always)]
    pub fn nmsub(self, b: V, c: V, vscr: u32) -> V {
        let n = nj(vscr);
        let (x, y, z) = (flush(self.0, n), flush(b.0, n), flush(c.0, n));
        let r = neon!(vnegq_f32(vfmaq_f32(vnegq_f32(f(y)), f(x), f(z))));
        V(flush(fix(u(r)), n))
    }
    /// `vminfp`: inputs not flushed, result flushed.
    #[inline(always)]
    pub fn minfp(self, b: V, vscr: u32) -> V {
        let n = nj(vscr);
        let r = u(neon!(vminq_f32(f(self.0), f(b.0))));
        V(flush(nan2(r, self.0, b.0), n))
    }
    /// `vrefp`: 1 / x, exactly (the lifted helper divides).
    #[inline(always)]
    pub fn refp(self, vscr: u32) -> V {
        let n = nj(vscr);
        let y = flush(self.0, n);
        let r = u(neon!(vdivq_f32(vdupq_n_f32(1.0), f(y))));
        V(flush(nan1(r, y), n))
    }
    /// `vcfsx d, b, 0`.
    #[inline(always)]
    pub fn cfsx0(self) -> V {
        V(u(neon!(vcvtq_f32_s32(vreinterpretq_s32_u32(self.0)))))
    }
    /// `vctsxs d, b, 0`: truncation, NaN to 0, out of range saturated with VSCR[SAT] set.
    #[inline(always)]
    pub fn ctsxs0(self, vscr: &mut u32) -> V {
        let x = f(self.0);
        let lo = neon!(vcltq_f32(x, vdupq_n_f32(-2147483648.0)));
        let hi = neon!(vcgeq_f32(x, vdupq_n_f32(2147483648.0)));
        if neon!(vmaxvq_u32(vorrq_u32(lo, hi))) != 0 {
            *vscr |= VSCR_SAT;
        }
        V(neon!(vreinterpretq_u32_s32(vcvtq_s32_f32(x))))
    }
    /// `vctuxs d, b, 0`.
    #[inline(always)]
    pub fn ctuxs0(self, vscr: &mut u32) -> V {
        let x = f(self.0);
        let lo = neon!(vcltq_f32(x, vdupq_n_f32(0.0)));
        let hi = neon!(vcgeq_f32(x, vdupq_n_f32(4294967296.0)));
        if neon!(vmaxvq_u32(vorrq_u32(lo, hi))) != 0 {
            *vscr |= VSCR_SAT;
        }
        V(neon!(vcvtq_u32_f32(x)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(w: [u32; 4]) -> V {
        let mut b = [0u8; 16];
        for (i, x) in w.iter().enumerate() {
            b[4 * i..4 * i + 4].copy_from_slice(&x.to_be_bytes());
        }
        V::from_be(b)
    }

    fn w(x: V) -> [u32; 4] {
        let b = x.to_be();
        std::array::from_fn(|i| u32::from_be_bytes(b[4 * i..4 * i + 4].try_into().unwrap()))
    }

    fn fl(x: u32, nj: bool) -> u32 {
        if nj && x & 0x7F80_0000 == 0 {
            x & 0x8000_0000
        } else {
            x
        }
    }

    fn nan(x: u32) -> bool {
        x & 0x7FFF_FFFF > 0x7F80_0000
    }

    // The scalar references, line for line from ppu_vmx.h.
    fn add_ref(a: u32, b: u32, nj: bool) -> u32 {
        let (x, y) = (fl(a, nj), fl(b, nj));
        let z = (f32::from_bits(x) + f32::from_bits(y)).to_bits();
        let r = if nan(x) {
            x | QNAN
        } else if nan(y) {
            y | QNAN
        } else if nan(z) {
            QNAN
        } else {
            z
        };
        fl(r, nj)
    }

    fn madd_ref(a: u32, c: u32, b: u32, nj: bool) -> u32 {
        let (x, y, z) = (
            f32::from_bits(fl(a, nj)),
            f32::from_bits(fl(b, nj)),
            f32::from_bits(fl(c, nj)),
        );
        let r = x.mul_add(z, y).to_bits();
        fl(if nan(r) { QNAN } else { r }, nj)
    }

    const SPECIAL: [u32; 12] = [
        0,
        0x8000_0000,
        0x0000_0001,
        0x8040_0000,
        0x3F80_0000,
        0xBF80_0000,
        0x7F80_0000,
        0xFF80_0000,
        0x7FC0_0001,
        0xFF80_0001,
        0x7F7F_FFFF,
        0x0080_0000,
    ];

    #[test]
    fn byte_order_round_trips() {
        let x = v([1, 2, 0x8000_0000, 0xDEAD_BEEF]);
        assert_eq!(w(x), [1, 2, 0x8000_0000, 0xDEAD_BEEF]);
        assert_eq!(x.lane(3), 0xDEAD_BEEF);
        assert_eq!(w(x.splat_w::<2>()), [0x8000_0000; 4]);
    }

    #[test]
    fn float_ops_match_the_references() {
        for nj in [false, true] {
            let vscr = if nj { VSCR_NJ } else { 0 };
            for &a in &SPECIAL {
                for &b in &SPECIAL {
                    for &c in &SPECIAL[..6] {
                        let r = w(v([a; 4]).addfp(v([b; 4]), vscr))[0];
                        assert_eq!(r, add_ref(a, b, nj), "add {a:08X} {b:08X} nj {nj}");
                        let r = w(v([a; 4]).madd(v([b; 4]), v([c; 4]), vscr))[0];
                        assert_eq!(r, madd_ref(a, c, b, nj), "madd {a:08X} {c:08X} {b:08X}");
                    }
                }
            }
        }
    }

    #[test]
    fn conversions_saturate() {
        let mut vscr = 0;
        let r = w(v([0x4F00_0000, 0xCF00_0001, 0x7FC0_0000, 0x3FC0_0000]).ctsxs0(&mut vscr));
        assert_eq!(r, [0x7FFF_FFFF, 0x8000_0000, 0, 1]);
        assert_eq!(vscr, VSCR_SAT);
        let mut vscr = 0;
        let r = w(v([0xBF00_0000, 0x4F80_0000, 0x3FC0_0000, 0x8000_0000]).ctuxs0(&mut vscr));
        assert_eq!(r, [0, 0xFFFF_FFFF, 1, 0]);
        assert_eq!(vscr, VSCR_SAT);
        let mut vscr = 0;
        let _ = v([0x8000_0000; 4]).ctuxs0(&mut vscr);
        assert_eq!(vscr, 0, "-0 is not below 0");
    }

    #[test]
    fn shifts_use_the_low_five_bits() {
        let x = v([0x8000_0001; 4]);
        let n = v([1, 33, 31, 0]);
        assert_eq!(w(x.slw(n)), [2, 2, 0x8000_0000, 0x8000_0001]);
        assert_eq!(w(x.srw(n)), [0x4000_0000, 0x4000_0000, 1, 0x8000_0001]);
        assert_eq!(
            w(x.sraw(n)),
            [0xC000_0000, 0xC000_0000, 0xFFFF_FFFF, 0x8000_0001]
        );
    }
}
