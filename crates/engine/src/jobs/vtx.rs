//! Vertex transform (job_AFA200): its two hot leaves in Rust, 0x120 and 0x3D0.
//!
//! The render build's func_005D15D8 waits on a batch of three of these jobs every frame
//!. Each job walks its objects' meshes in two leaves,
//! about 85% of its time between them:
//!
//! - 0x120, the vertex loop: r3 points at packed vertex records (80 bytes for four vertices,
//!   fixed point with 16 fraction bits, picked out of the record by a shuffle table at 0x1A80
//!   chosen by r3's alignment), r4 at the output (64 bytes for four vertices), r5 is the
//!   vertex count and r6 to r9 the matrix rows. Each vertex goes through the 4x4 matrix
//!   (three fma a row, x then y then z) and gets clip flags against w (x > w, y > w, z > w
//!   and the signs of x + w, y + w and z), and the four results are interleaved into the
//!   output by the shuffles at 0x1C80, 0x1C90, 0x1CA0, 0x1CB0, 0x3CE0 and 0x3CF0. On the SPU
//!   it is a software-pipelined loop; here it is one plain loop over the records, which give
//!   the same stores because a record's output depends on that record alone. It runs only
//!   when its stores can't reach what it reads.
//! - 0x3D0, the triangle cull: r4 points at the 16-bit indices (r6 of them, three a
//!   triangle), r5 at 0x120's output and r3 at where the kept indices go. Eight triangles a
//!   trip: it gathers each corner, tests the triangle's facing (a 2D cross product in
//!   homogeneous coordinates, sign flipped by r7) and its clip flags, and appends the kept
//!   triangles' indices through the compaction shuffles at 0x1CC0. It returns the number of
//!   indices kept in r3. The kernel works a trip from its meaning (four triangles a
//!   register, each corner gathered and transposed by `ld4` lane loads) and keeps the SPU's
//!   order of loads and stores: a trip's indices and gathers are read before the last
//!   trip's stores, as the software-pipelined SPU loop reads them, so it is exact in place
//!   or not.
//!
//! Both are leaves compiled to the SPU ABI: their callers read only r3 after them and the
//! callee-saved registers, which they never touch. The kernels set r3 as the lifted code
//! leaves it and the other volatile registers not at all; the replay compares r0, r1, r3,
//! r80 to r127, local store and every PUT. Their float ops are the host's under the SPU
//! float mode (round toward zero, flush to zero) on a [`Block`], with the exact form for a
//! result out of the host's range: 0x120 redoes such a record exactly before storing it,
//! 0x3D0 redoes the trip's determinants (they only choose what it stores). So the kernels
//! need that mode (they decline without it) and NEON. x86-64 has its own versions in
//! [`crate::vertex_x86`]; other targets run the lifted code.

#[cfg(target_arch = "aarch64")]
pub use neon::{cull, cull_takes, transform, transform_takes};

/// 0x120 whole, eight vertices at a time where the processor can ([`crate::vertex_x86`]).
#[cfg(target_arch = "x86_64")]
#[expect(clippy::not_unsafe_ptr_arg_deref, reason = "the NEON one's signature")]
pub fn transform(ls: *mut u8, gpr: &mut super::spu_ops::Regs) -> bool {
    // SAFETY: the FFI layer's contract: the SPU thread's own local store.
    unsafe { crate::vertex_x86::transform(ls, gpr, &crate::vertex_x86::ACIT) }
}

/// Whether [`transform`] takes a run with these entry registers.
#[cfg(target_arch = "x86_64")]
pub fn transform_takes(gpr: &super::spu_ops::Regs) -> bool {
    crate::vertex_x86::takes(gpr, &crate::vertex_x86::ACIT)
}

/// Elsewhere the lifted function runs.
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
pub fn transform(_ls: *mut u8, _gpr: &mut super::spu_ops::Regs) -> bool {
    false
}

/// Elsewhere the lifted function runs.
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
pub fn transform_takes(_gpr: &super::spu_ops::Regs) -> bool {
    false
}

/// Whether [`cull`] may take a run with these entry registers.
#[cfg(target_arch = "x86_64")]
pub fn cull_takes(gpr: &super::spu_ops::Regs) -> bool {
    crate::vertex_x86::cull_takes(gpr, &crate::vertex_x86::ACIT)
}

/// Elsewhere the lifted function runs.
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
pub fn cull_takes(_gpr: &super::spu_ops::Regs) -> bool {
    false
}

/// 0x3D0 whole, eight triangles at a time where the processor can ([`crate::vertex_x86`]).
#[cfg(target_arch = "x86_64")]
#[expect(clippy::not_unsafe_ptr_arg_deref, reason = "the NEON one's signature")]
pub fn cull(ls: *mut u8, gpr: &mut super::spu_ops::Regs) -> bool {
    // SAFETY: as for [`transform`].
    unsafe { crate::vertex_x86::cull(ls, gpr, &crate::vertex_x86::ACIT) }
}

/// Elsewhere the lifted function runs.
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
pub fn cull(_ls: *mut u8, _gpr: &mut super::spu_ops::Regs) -> bool {
    false
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use super::super::spu_ops::{Regs, shufb_v as shufb};
    use core::arch::aarch64::*;
    use perihelion_runtime::spu::float::{self, Fpu, neon::Block};
    use perihelion_runtime::spu::ls::LS_SIZE;

    // SAFETY (every unsafe block below unless it says otherwise): NEON is part of the
    // aarch64 baseline, and the intrinsics touch no memory.

    type V = uint32x4_t;
    const LS_MASK: u32 = (LS_SIZE as u32 - 1) & !15;
    const SIGN: u32 = 0x8000_0000;

    /// The local store, read and written a quadword at a time as lqd/lqx and stqd do (the
    /// address wraps and its low four bits are ignored), in SPU byte order.
    #[derive(Clone, Copy)]
    struct Ls(*mut u8);

    impl Ls {
        #[inline(always)]
        fn q(self, a: u32) -> V {
            // SAFETY: the masked offset is inside the store (the FFI layer's contract).
            unsafe {
                let p = self.0.add((a & LS_MASK) as usize);
                vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p)))
            }
        }
        #[inline(always)]
        fn st(self, a: u32, v: V) {
            // SAFETY: as in `q`.
            unsafe {
                let p = self.0.add((a & LS_MASK) as usize);
                vst1q_u8(p, vrev32q_u8(vreinterpretq_u8_u32(v)));
            }
        }
    }

    /// A shufb control prepared once for a loop: the table lookup's indices (out of range,
    /// so 0, for the constant bytes) and the constant bytes to or in. Two instructions a use
    /// instead of [`shufb`]'s eight, same bytes.
    #[derive(Clone, Copy)]
    struct Sh {
        idx: uint8x16_t,
        or: uint8x16_t,
    }

    impl Sh {
        #[inline(always)]
        fn new(c: V) -> Self {
            Self::io(c, false, false)
        }
        /// For operands (`raw_in`) or a result (`raw_out`) in local store's own byte order
        /// (host byte k is SPU byte k) rather than as SPU words in host order: the byte
        /// reversal a load or store would need folds into the lookup.
        #[inline(always)]
        fn io(c: V, raw_in: bool, raw_out: bool) -> Self {
            unsafe {
                let c = vreinterpretq_u8_u32(c);
                let c = if raw_out { vrev32q_u8(c) } else { c };
                let hi = vcgeq_u8(c, vdupq_n_u8(0x80));
                let i = veorq_u8(
                    vandq_u8(c, vdupq_n_u8(0x1F)),
                    vdupq_n_u8(if raw_in { 0 } else { 3 }),
                );
                // 10xxxxxx gives 0x00, 110xxxxx 0xFF and 111xxxxx 0x80.
                let ff = vcgeq_u8(c, vdupq_n_u8(0xC0));
                let e0 = vcgeq_u8(c, vdupq_n_u8(0xE0));
                let special = vorrq_u8(vbicq_u8(ff, e0), vandq_u8(e0, vdupq_n_u8(0x80)));
                Self {
                    idx: vorrq_u8(i, hi),
                    or: vandq_u8(special, hi),
                }
            }
        }
        #[inline(always)]
        fn ap(self, a: V, b: V) -> V {
            self.apx::<false>(a, b)
        }
        /// [`Sh::ap`], leaving out the constant bytes when `PLAIN` (for a control with no
        /// 0xC0 to 0xFF selectors: the lookup itself makes 0x80 to 0xBF zero).
        #[inline(always)]
        fn apx<const PLAIN: bool>(self, a: V, b: V) -> V {
            unsafe {
                let t = vqtbl2q_u8(
                    uint8x16x2_t(vreinterpretq_u8_u32(a), vreinterpretq_u8_u32(b)),
                    self.idx,
                );
                vreinterpretq_u32_u8(if PLAIN { t } else { vorrq_u8(t, self.or) })
            }
        }
        /// Whether the control has no constant bytes (see [`Sh::apx`]).
        #[inline(always)]
        fn plain(self) -> bool {
            unsafe { vmaxvq_u8(self.or) == 0 }
        }
    }

    #[inline(always)]
    fn v(w: [u32; 4]) -> V {
        float::neon::v(w)
    }
    #[inline(always)]
    fn w(x: V) -> [u32; 4] {
        float::neon::q(x)
    }
    #[inline(always)]
    fn w0(x: V) -> u32 {
        unsafe { vgetq_lane_u32::<0>(x) }
    }
    #[inline(always)]
    fn dup(x: u32) -> V {
        unsafe { vdupq_n_u32(x) }
    }

    // The SPU instructions 0x3D0 uses, on NEON registers holding SPU words (word 0 in lane
    // 0, each word in host order). Immediates come as the lifted code has them, decoded.
    #[inline(always)]
    fn a(x: V, y: V) -> V {
        unsafe { vaddq_u32(x, y) }
    }
    #[inline(always)]
    fn ai(x: V, i: i32) -> V {
        a(x, dup(i as u32))
    }
    #[inline(always)]
    fn sf(x: V, y: V) -> V {
        unsafe { vsubq_u32(y, x) }
    }
    #[inline(always)]
    fn sfi(x: V, i: i32) -> V {
        sf(x, dup(i as u32))
    }
    #[inline(always)]
    fn and(x: V, y: V) -> V {
        unsafe { vandq_u32(x, y) }
    }
    #[inline(always)]
    fn andi(x: V, i: i32) -> V {
        and(x, dup(i as u32))
    }
    #[inline(always)]
    fn selb(x: V, y: V, c: V) -> V {
        unsafe { vbslq_u32(c, y, x) }
    }
    #[inline(always)]
    fn il(i: i32) -> V {
        dup(i as u32)
    }
    #[inline(always)]
    fn ila(i: u32) -> V {
        dup(i)
    }
    #[inline(always)]
    fn ilh(i: u32) -> V {
        dup((i & 0xFFFF) * 0x1_0001)
    }
    #[inline(always)]
    fn cgt(x: V, y: V) -> V {
        unsafe { vcgtq_s32(vreinterpretq_s32_u32(x), vreinterpretq_s32_u32(y)) }
    }
    #[inline(always)]
    fn cgtb(x: V, y: V) -> V {
        unsafe { vreinterpretq_u32_u8(vcgtq_s8(vreinterpretq_s8_u32(x), vreinterpretq_s8_u32(y))) }
    }
    #[inline(always)]
    fn shli(x: V, n: i32) -> V {
        unsafe { vshlq_u32(x, vdupq_n_s32(n)) }
    }
    /// rotmai: arithmetic shift right by -n (0 to 63, all sign from 32).
    #[inline(always)]
    fn rotmai(x: V, n: i32) -> V {
        let s = (n.wrapping_neg() & 63).min(31);
        unsafe { vreinterpretq_u32_s32(vshlq_s32(vreinterpretq_s32_u32(x), vdupq_n_s32(-s))) }
    }
    /// rothi by 8: each halfword's bytes swapped.
    #[inline(always)]
    fn rothi(x: V, n: i32) -> V {
        debug_assert_eq!(n & 15, 8, "only the cull's rothi 8");
        unsafe { vreinterpretq_u32_u8(vrev16q_u8(vreinterpretq_u8_u32(x))) }
    }
    /// rotqby: the quadword rotated left by word 0 of `y` bytes (mod 16).
    #[inline(always)]
    fn rotqby(x: V, y: V) -> V {
        unsafe {
            let k = spu_bytes();
            let n = vdupq_n_u8((w0(y) & 15) as u8);
            let src = vandq_u8(vaddq_u8(k, n), vdupq_n_u8(15));
            vreinterpretq_u32_u8(vqtbl1q_u8(
                vreinterpretq_u8_u32(x),
                veorq_u8(src, vdupq_n_u8(3)),
            ))
        }
    }
    /// Host byte h's SPU byte number, h ^ 3.
    #[inline(always)]
    fn spu_bytes() -> uint8x16_t {
        const K: [u8; 16] = [3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12];
        unsafe { vld1q_u8(K.as_ptr()) }
    }
    /// rotqmby: the quadword shifted right by -(word 0 of `y`) bytes (mod 32), zeros in.
    #[inline(always)]
    fn rotqmby(x: V, y: V) -> V {
        unsafe {
            let k = spu_bytes();
            let n = vdupq_n_u8((w0(y).wrapping_neg() & 31) as u8);
            // SPU byte k takes byte k - n when k >= n, else 0 (an index past 15).
            let src = veorq_u8(vsubq_u8(k, n), vdupq_n_u8(3));
            let idx = vbslq_u8(vcgeq_u8(k, n), src, vdupq_n_u8(0xFF));
            vreinterpretq_u32_u8(vqtbl1q_u8(vreinterpretq_u8_u32(x), idx))
        }
    }
    /// mpyu: the low halfwords' unsigned product.
    #[inline(always)]
    fn mpyu(x: V, y: V) -> V {
        unsafe { vmulq_u32(vandq_u32(x, dup(0xFFFF)), vandq_u32(y, dup(0xFFFF))) }
    }
    /// mpya: the low halfwords' signed product plus `z`.
    #[inline(always)]
    fn mpya(x: V, y: V, z: V) -> V {
        unsafe {
            let lo = |v: V| vshrq_n_s32::<16>(vshlq_n_s32::<16>(vreinterpretq_s32_u32(v)));
            vreinterpretq_u32_s32(vmlaq_s32(vreinterpretq_s32_u32(z), lo(x), lo(y)))
        }
    }
    /// cntb: each byte's population count.
    #[inline(always)]
    fn cntb(x: V) -> V {
        unsafe { vreinterpretq_u32_u8(vcntq_u8(vreinterpretq_u8_u32(x))) }
    }
    /// The order fcgt compares in (`float::key`): exponent 0 is 0, otherwise the magnitude
    /// with the sign applied, as a signed word.
    #[inline(always)]
    fn key(x: V) -> int32x4_t {
        unsafe {
            let m = vreinterpretq_s32_u32(vandq_u32(x, dup(0x7FFF_FFFF)));
            let neg = vshrq_n_s32::<31>(vreinterpretq_s32_u32(x));
            let k = vsubq_s32(veorq_s32(m, neg), neg);
            vandq_s32(k, vreinterpretq_s32_u32(vtstq_u32(x, dup(0x7F80_0000))))
        }
    }
    #[inline(always)]
    fn fcgt(x: V, y: V) -> V {
        unsafe { vcgtq_s32(key(x), key(y)) }
    }
    /// csflt with scale 139: the signed word over 2^16. Under the SPU float mode the host's
    /// conversion truncates to 24 bits like the SPU, and the scale is exact.
    #[inline(always)]
    fn csflt139(x: V) -> V {
        unsafe { vreinterpretq_u32_f32(vcvtq_n_f32_s32::<16>(vreinterpretq_s32_u32(x))) }
    }

    /// The float ops: on a [`Block`] (range noted), or each op exact.
    trait Fl {
        fn fa(&mut self, a: V, b: V) -> V;
        fn fm(&mut self, a: V, b: V) -> V;
        fn fma(&mut self, a: V, b: V, c: V) -> V;
        /// `a*b - c`.
        fn fms(&mut self, a: V, b: V, c: V) -> V;
        /// fma for a value that only feeds further ops: an exponent-0 result may be left as
        /// the host has it (see [`Block::fma_unflushed`]).
        #[inline(always)]
        fn fma_mid(&mut self, a: V, b: V, c: V) -> V {
            self.fma(a, b, c)
        }
        /// fm for a value that only feeds further ops (as [`Fl::fma_mid`]).
        #[inline(always)]
        fn fm_mid(&mut self, a: V, b: V) -> V {
            self.fm(a, b)
        }
        /// fms for a value that only feeds further ops (as [`Fl::fma_mid`]).
        #[inline(always)]
        fn fms_mid(&mut self, a: V, b: V, c: V) -> V {
            self.fms(a, b, c)
        }
        /// [`Fl::fma_mid`] by lane `L` of `row`.
        #[inline(always)]
        fn fma_mid_by<const L: i32>(&mut self, a: V, row: V, c: V) -> V {
            self.fma_mid(a, unsafe { vdupq_laneq_u32::<L>(row) }, c)
        }
        /// [`Fl::fma`] by lane `L` of `row`.
        #[inline(always)]
        fn fma_by<const L: i32>(&mut self, a: V, row: V, c: V) -> V {
            self.fma(a, unsafe { vdupq_laneq_u32::<L>(row) }, c)
        }
        /// fcgt on this block's results.
        #[inline(always)]
        fn gt(&mut self, a: V, b: V) -> V {
            fcgt(a, b)
        }
    }
    impl Fl for Block {
        /// On a block whose results are all in range (else they are thrown away), every
        /// operand is a finite normal or a +0, which the host compares as the SPU does.
        #[inline(always)]
        fn gt(&mut self, a: V, b: V) -> V {
            unsafe { vcgtq_f32(vreinterpretq_f32_u32(a), vreinterpretq_f32_u32(b)) }
        }
        #[inline(always)]
        fn fma_mid(&mut self, a: V, b: V, c: V) -> V {
            Block::fma_unflushed(self, a, b, c)
        }
        #[inline(always)]
        fn fm_mid(&mut self, a: V, b: V) -> V {
            Block::fm_unflushed(self, a, b)
        }
        #[inline(always)]
        fn fms_mid(&mut self, a: V, b: V, c: V) -> V {
            Block::fma_unflushed(self, a, b, unsafe { veorq_u32(c, dup(SIGN)) })
        }
        #[inline(always)]
        fn fa(&mut self, a: V, b: V) -> V {
            Block::fa(self, a, b)
        }
        #[inline(always)]
        fn fm(&mut self, a: V, b: V) -> V {
            Block::fm(self, a, b)
        }
        #[inline(always)]
        fn fma(&mut self, a: V, b: V, c: V) -> V {
            Block::fma(self, a, b, c)
        }
        #[inline(always)]
        fn fms(&mut self, a: V, b: V, c: V) -> V {
            Block::fma(self, a, b, unsafe { veorq_u32(c, dup(SIGN)) })
        }
    }
    /// The host's ops with the SPU's flush of exponent-0 results but no range tracking: for
    /// operands bounded so that no result can reach the host's range limit.
    struct Bare;
    impl Bare {
        /// The SPU's flush of an exponent-0 result to +0, in one add: under the host's
        /// flush-to-zero mode such a result is already a zero, and adding +0 makes a -0 +0
        /// (round toward zero), while any other value is unchanged.
        #[inline(always)]
        fn flush(x: V) -> V {
            unsafe { vreinterpretq_u32_f32(vaddq_f32(fv(x), vdupq_n_f32(0.0))) }
        }
    }
    impl Fl for Bare {
        #[inline(always)]
        fn fa(&mut self, a: V, b: V) -> V {
            Bare::flush(unsafe { vreinterpretq_u32_f32(vaddq_f32(fv(a), fv(b))) })
        }
        #[inline(always)]
        fn fm(&mut self, a: V, b: V) -> V {
            Bare::flush(self.fm_mid(a, b))
        }
        #[inline(always)]
        fn fma(&mut self, a: V, b: V, c: V) -> V {
            Bare::flush(self.fma_mid(a, b, c))
        }
        #[inline(always)]
        fn fms(&mut self, a: V, b: V, c: V) -> V {
            Bare::flush(self.fms_mid(a, b, c))
        }
        #[inline(always)]
        fn fm_mid(&mut self, a: V, b: V) -> V {
            unsafe { vreinterpretq_u32_f32(vmulq_f32(fv(a), fv(b))) }
        }
        #[inline(always)]
        fn fma_mid(&mut self, a: V, b: V, c: V) -> V {
            unsafe { vreinterpretq_u32_f32(vfmaq_f32(fv(c), fv(a), fv(b))) }
        }
        #[inline(always)]
        fn fms_mid(&mut self, a: V, b: V, c: V) -> V {
            self.fma_mid(a, b, unsafe { veorq_u32(c, dup(SIGN)) })
        }
        #[inline(always)]
        fn fma_mid_by<const L: i32>(&mut self, a: V, row: V, c: V) -> V {
            unsafe { vreinterpretq_u32_f32(vfmaq_laneq_f32::<L>(fv(c), fv(a), fv(row))) }
        }
        #[inline(always)]
        fn fma_by<const L: i32>(&mut self, a: V, row: V, c: V) -> V {
            Bare::flush(self.fma_mid_by::<L>(a, row, c))
        }
        /// As [`Block`]'s: every operand it compares is a flushed in-range result.
        #[inline(always)]
        fn gt(&mut self, a: V, b: V) -> V {
            unsafe { vcgtq_f32(fv(a), fv(b)) }
        }
    }
    #[inline(always)]
    fn fv(x: V) -> float32x4_t {
        unsafe { vreinterpretq_f32_u32(x) }
    }

    impl Fl for Fpu {
        #[inline(always)]
        fn fa(&mut self, a: V, b: V) -> V {
            v(self.fa4(w(a), w(b)))
        }
        #[inline(always)]
        fn fm(&mut self, a: V, b: V) -> V {
            v(self.fm4(w(a), w(b)))
        }
        #[inline(always)]
        fn fma(&mut self, a: V, b: V, c: V) -> V {
            v(self.fma4(w(a), w(b), w(c)))
        }
        #[inline(always)]
        fn fms(&mut self, a: V, b: V, c: V) -> V {
            let (a, b, c) = (w(a), w(b), w(c));
            let e = *self;
            v(std::array::from_fn(|i| Fpu::fms(e, a[i], b[i], c[i])))
        }
    }

    /// Whether byte ranges `(start, length)` of local store share nothing (none wraps).
    fn apart(a: (u32, u32), b: (u32, u32)) -> bool {
        a.0 + a.1 <= b.0 || b.0 + b.1 <= a.0
    }

    /// 0x120's constants: the matrix rows (each multiplied in by lane), and its shuffles.
    struct Xf {
        m: [V; 4],
        pick: [Sh; 6],
        flags: [Sh; 2],
        xw: [Sh; 2],
        out: [Sh; 2],
    }

    /// One record (four vertices) through 0x120: its four output quadwords in address order.
    #[inline(always)]
    fn xf_record<F: Fl, const P: bool>(o: &mut F, k: &Xf, q: [V; 5]) -> [V; 4] {
        let [p29, p28, p27, p26, p25, p24] = k.pick;
        let r69 = p29.apx::<P>(q[0], q[2]);
        let r52 = p27.apx::<P>(r69, q[4]);
        let r53 = p28.apx::<P>(q[1], q[3]);
        let (x, y, z) = (
            csflt139(p26.apx::<P>(r52, r53)),
            csflt139(p25.apx::<P>(r52, r53)),
            csflt139(p24.apx::<P>(r52, r53)),
        );
        let mut row = |m: V| {
            let t = o.fma_mid_by::<0>(x, m, unsafe { vdupq_laneq_u32::<3>(m) });
            let t = o.fma_mid_by::<1>(y, m, t);
            o.fma_by::<2>(z, m, t)
        };
        let (cx, cy, cz, cw) = (row(k.m[0]), row(k.m[1]), row(k.m[2]), row(k.m[3]));
        let sign = dup(SIGN);
        let fx = selb(o.gt(cx, cw), o.fa(cx, cw), sign);
        let fy = selb(o.gt(cy, cw), o.fa(cy, cw), sign);
        let fz = selb(o.gt(cz, cw), cz, sign);
        let fl = k.flags[1].apx::<P>(k.flags[0].apx::<P>(fx, fy), fz);
        let [e36, e35] = k.xw;
        let (r43, r44) = (e36.apx::<P>(cx, cw), e35.apx::<P>(cx, cw));
        let (r63, r70) = (e36.apx::<P>(cy, fl), e35.apx::<P>(cy, fl));
        let [o34, o38] = k.out;
        [
            o34.apx::<P>(r43, r63),
            o38.apx::<P>(r43, r63),
            o34.apx::<P>(r44, r70),
            o38.apx::<P>(r44, r70),
        ]
    }

    /// 0x120's trips: four vertices each.
    fn xf_trips(r: &Regs) -> u32 {
        (r[5][0].wrapping_add(3) as i32 >> 2) as u32
    }

    /// Whether [`transform`] takes a run with these entry registers: not a count the SPU loop
    /// would take as 2^26 or more trips, and no store that could reach what it reads.
    pub fn transform_takes(r: &Regs) -> bool {
        let trips = xf_trips(r);
        if trips == 0 || trips > 0x1000 {
            return false;
        }
        let (inp, out) = (r[3][0], r[4][0]);
        let table = 0x1A80 + ((inp & 12) << 5);
        let q = |a: u32, n: u32| (a & LS_MASK, n);
        let (o, i) = (q(out, 64 * trips), q(inp, 80 * (trips + 3) + 16));
        let consts = [(table, 0x60), (0x1C80, 0x40), (0x3CE0, 0x20)];
        let fits = [o, i].iter().all(|&(a, n)| a + n <= LS_SIZE as u32);
        fits && apart(o, i) && consts.iter().all(|&c| apart(o, c))
    }

    /// 0x120 whole, from the registers at its entry: false when it isn't taken (no SPU float
    /// mode, or not [`transform_takes`]).
    pub fn transform(ls: *mut u8, r: &mut Regs) -> bool {
        if !float::host_truncates() || !transform_takes(r) {
            return false;
        }
        let trips = xf_trips(r);
        let (inp, out) = (r[3][0], r[4][0]);
        let table = 0x1A80 + ((inp & 12) << 5);
        let ls = Ls(ls);
        let sh = |a: u32| Sh::new(ls.q(a));
        let k = Xf {
            m: [v(r[6]), v(r[7]), v(r[8]), v(r[9])],
            // The records stay in local store order up to the three picks that make words.
            pick: std::array::from_fn(|n| Sh::io(ls.q(table + 16 * n as u32), true, n < 3)),
            flags: [sh(0x1C80), sh(0x1C90)],
            xw: [sh(0x3CE0), sh(0x3CF0)],
            out: [0x1CA0, 0x1CB0].map(|a| Sh::io(ls.q(a), false, true)),
        };
        let plain = k
            .pick
            .iter()
            .chain(&k.flags)
            .chain(&k.xw)
            .chain(&k.out)
            .all(|s| s.plain());
        // x, y and z are 32-bit integers over 2^16, so under 2^15 in size: with every matrix
        // entry under 2^100 (exponent field under 227, so no extended-range value either), no
        // product, row or sum reaches 2^120, and no result can leave the host's range.
        let bounded = r[6..10].iter().flatten().all(|&m| (m >> 23) & 0xFF < 227);
        match (plain, bounded) {
            (true, true) => xf_loop::<true, true>(ls, &k, trips, inp, out),
            (true, false) => xf_loop::<true, false>(ls, &k, trips, inp, out),
            (false, true) => xf_loop::<false, true>(ls, &k, trips, inp, out),
            (false, false) => xf_loop::<false, false>(ls, &k, trips, inp, out),
        }
        r[3] = r[3].map(|x| x.wrapping_add(80 * (trips + 3)));
        true
    }

    /// 0x120's records, through shuffles without constant bytes when `P` ([`Sh::apx`]) and
    /// without range tracking when `B` (the operands are bounded).
    #[inline(always)]
    fn xf_loop<const P: bool, const B: bool>(ls: Ls, k: &Xf, trips: u32, inp: u32, out: u32) {
        // SAFETY: [`transform_takes`] checked that the records and the output fit in the
        // store from these offsets on, without wrapping.
        let (mut from, mut to) = unsafe {
            (
                ls.0.add((inp & LS_MASK) as usize),
                ls.0.add((out & LS_MASK) as usize),
            )
        };
        for _ in 0..trips {
            let rec: [V; 5] = std::array::from_fn(|n| unsafe {
                vreinterpretq_u32_u8(vld1q_u8(from.add(16 * n)))
            });
            let st = if B {
                xf_record::<_, P>(&mut Bare, k, rec)
            } else {
                let mut b = Block::new();
                let st = xf_record::<_, P>(&mut b, k, rec);
                if b.in_range() {
                    st
                } else {
                    xf_record::<_, P>(&mut Fpu::exact(), k, rec)
                }
            };
            for (n, x) in st.into_iter().enumerate() {
                unsafe { vst1q_u8(to.add(16 * n), vreinterpretq_u8_u32(x)) };
            }
            unsafe { (from, to) = (from.add(80), to.add(64)) };
        }
    }

    /// Whether [`cull`] takes a run with these entry registers: its loop count (eight
    /// triangles a trip) is not one the SPU would take as 2^32 trips, nor over 2^13.
    pub fn cull_takes(r: &Regs) -> bool {
        let t = (r[6][0].wrapping_add(23) & 0xFFFF).wrapping_mul(0xAAAB) as i32 >> 20;
        t > 0 && t <= 0x2000
    }

    /// 0x3D0 whole, from the registers at its entry: false without the SPU float mode or
    /// when not [`cull_takes`].
    ///
    /// The SPU code runs eight triangles a trip, software-pipelined. This does the same work
    /// from its meaning, in the SPU's order of loads and stores: a trip's indices and vertex
    /// gathers are read before the last trip's stores, as the pipelined loop reads them.
    ///
    /// - A triangle's indices are three 16-bit words of the index stream (r4, `r6` of them),
    ///   and vertex `i` is the quadword at r5 + 16 i (0x120's output: clip flags, then x, y
    ///   and w).
    /// - It is dropped when its three corners share a clip flag, or when the sign of its
    ///   determinant (of the corners' x, y and w, as the SPU orders its products) differs
    ///   from r7's.
    /// - The kept triangles' indices are appended at r3 through the compaction table at
    ///   0x1CC0, which these stores reproduce exactly, and r3 returns how many indices were
    ///   kept (clamped to `r6`).
    pub fn cull(ls: *mut u8, r: &mut Regs) -> bool {
        if !float::host_truncates() || !cull_takes(r) {
            return false;
        }
        let ls = Ls(ls);
        let (r3, r4, r5, r6, r7) = (v(r[3]), v(r[4]), v(r[5]), v(r[6]), v(r[7]));
        let zero = il(0);
        // 0x3D0's prologue: zero the index stream's last quadword past its end, and the three
        // after it.
        let twice = shli(r6, 1);
        let end = a(twice, r4);
        let keep_head = rotqmby(il(-1), sfi(andi(end, 15), 0));
        let last = ls.q(w0(end));
        ls.st(w0(end).wrapping_add(0x10), zero);
        ls.st(w0(end).wrapping_add(0x20), zero);
        ls.st(w0(end).wrapping_add(0x30), zero);
        ls.st(w0(end), selb(last, zero, keep_head));
        let limit = a(twice, r3);
        let trips = w0(rotmai(mpyu(ai(r6, 23), ila(0xAAAB)), -20));
        // The unaligned index window, as the SPU shuffles it.
        let off = andi(r4, 15);
        let win = Sh::new(a(shufb(off, off, ilh(0x303)), ls.q(0x3CC0)));
        let flip = cgt(zero, r7);
        let flip = unsafe { [vzip1q_u32(flip, flip), vzip2q_u32(flip, flip)] };
        let g3 = if bounded(ls, r, trips) {
            cull_trips::<true>(ls, r3, r4, r5, trips, &win, flip)
        } else {
            cull_trips::<false>(ls, r3, r4, r5, trips, &win, flip)
        };
        r[3] = w(rotmai(sf(r3, selb(g3, limit, cgt(g3, limit))), -1));
        true
    }

    /// Whether a call's determinants can't leave the host's range, so its trips can run
    /// without range tracking ([`Bare`]): every x, y and w its indices can pick is under
    /// 2^40 (no product of three nor sum of six then reaches 2^123), and its stores reach
    /// neither those vertices nor the indices, so what was checked is what the trips read.
    /// Each vertex is read by about six triangles, so one pass over the vertices costs far
    /// less than tracking every trip. Called after the prologue's zero padding.
    fn bounded(ls: Ls, r: &Regs, trips: u32) -> bool {
        let n = 48 * trips + 0x50;
        let (out, idx, base) = ((r[3][0] & LS_MASK, n), (r[4][0] & LS_MASK, n), r[5][0]);
        let fits = |(a, n): (u32, u32)| a + n <= LS_SIZE as u32;
        if !(fits(out) && fits(idx) && apart(out, idx)) || base & 15 != 0 || r[4][0] & 1 != 0 {
            return false;
        }
        // SAFETY: each range is inside the store.
        unsafe {
            let mut m = vdupq_n_u16(0);
            for k in (0..idx.1).step_by(16) {
                let q = vrev16q_u8(vld1q_u8(ls.0.add((idx.0 + k) as usize)));
                m = vmaxq_u16(m, vreinterpretq_u16_u8(q));
            }
            let vtx = (base & LS_MASK, 16 * (u32::from(vmaxvq_u16(m)) + 1));
            if !(fits(vtx) && apart(out, vtx)) {
                return false;
            }
            let mut e = vdupq_n_u32(0);
            for k in (0..vtx.1).step_by(16) {
                e = vorrq_u32(e, vld1q_u32(ls.0.add((vtx.0 + k) as usize).cast()));
            }
            // Local store order: the exponent fields of x, y and w (words 1 to 3).
            let e = vandq_u32(
                vreinterpretq_u32_u8(vrev32q_u8(vreinterpretq_u8_u32(e))),
                v([0, 0x7F80_0000, 0x7F80_0000, 0x7F80_0000]),
            );
            vmaxvq_u32(e) < (127 + 40) << 23
        }
    }

    /// 0x3D0's trips from its prologue's state; returns r3 at the end. `B`: no range
    /// tracking ([`bounded`]).
    #[inline(always)]
    fn cull_trips<const B: bool>(
        ls: Ls,
        r3: V,
        r4: V,
        r5: V,
        trips: u32,
        win: &Sh,
        flip: [V; 2],
    ) -> V {
        let zero = il(0);
        let base = w0(r4);
        let at = |k: u32, o: u32| base.wrapping_add(48 * k + o);
        let mut carry = ls.q(at(0, 0));
        let next = |k: u32, carry: &mut V| -> ([V; 3], u32) {
            let (q1, q2, q3) = (ls.q(at(k, 0x10)), ls.q(at(k, 0x20)), ls.q(at(k, 0x30)));
            let q = [win.ap(*carry, q1), win.ap(q1, q2), win.ap(q2, q3)];
            *carry = q3;
            (q, keep_mask::<B>(ls, &q, w0(r5), flip))
        };
        let (mut q, mut m) = next(0, &mut carry);
        let mut g3 = r3;
        let (fe, fe00, six) = (ilh(0xFE), ilh(0xFE00), il(6));
        for k in 0..trips {
            // The next trip's loads come before this trip's stores, as on the SPU.
            let (nq, nm) = if k + 1 < trips {
                next(k + 1, &mut carry)
            } else {
                (q, 0)
            };
            let rot = sfi(andi(g3, 15), 0);
            let head = rotqmby(il(-1), rot);
            let t = m << 5;
            let c1 = rotqby(ls.q(0x1CC0 + t), rot);
            let c2 = rotqby(ls.q(0x1CD0 + t), rot);
            let c1s = rothi(c1, 8);
            let old = ls.q(w0(g3));
            let tail = shufb(q[2], q[2], c2);
            let lo = selb(c1, c1s, fe);
            let hi = selb(c1, c1s, fe00);
            let z = cgtb(zero, lo);
            let p01 = shufb(q[0], q[1], lo);
            let tail0 = selb(tail, zero, z);
            let p12 = shufb(q[1], q[2], hi);
            let mid = selb(p01, tail, z);
            ls.st(w0(g3).wrapping_add(0x30), selb(tail0, zero, head));
            ls.st(w0(g3).wrapping_add(0x20), selb(p12, tail0, head));
            ls.st(w0(g3), selb(old, mid, head));
            ls.st(w0(g3).wrapping_add(0x10), selb(mid, p12, head));
            g3 = mpya(cntb(v([m, 0, 0, 0])), six, g3);
            (q, m) = (nq, nm);
        }
        g3
    }

    /// The facing and clip tests for one trip's eight triangles (`q`: their 24 indices as
    /// the SPU holds them): bit 7 - t is set when triangle t is kept.
    #[inline(always)]
    fn keep_mask<const B: bool>(ls: Ls, q: &[V; 3], base: u32, flip: [V; 2]) -> u32 {
        // Each index's vertex address as the SPU forms it: base + the index word rotated
        // left by 20 (the even index) or 4 (the odd one), the bits above local store
        // dropped.
        let mut at = [0u32; 24];
        unsafe {
            let (b, m) = (vdupq_n_u32(base), vdupq_n_u32(LS_MASK));
            for (j, &x) in q.iter().enumerate() {
                let even = vandq_u32(vaddq_u32(b, vsriq_n_u32::<12>(vshlq_n_u32::<20>(x), x)), m);
                let odd = vandq_u32(vaddq_u32(b, vsriq_n_u32::<28>(vshlq_n_u32::<4>(x), x)), m);
                vst2q_u32(at.as_mut_ptr().add(8 * j), uint32x4x2_t(even, odd));
            }
        }
        // Corner j of triangles 4g to 4g + 3, one triangle a lane: flags, x, y, w.
        let corner = |g: usize, j: usize| -> [V; 4] {
            let p = |l: usize| unsafe { ls.0.add(at[3 * (4 * g + l) + j] as usize).cast::<u32>() };
            unsafe {
                // Lane 0 by a load-and-replicate, so no register needs clearing first.
                let mut c = vld4q_dup_u32(p(0));
                c = vld4q_lane_u32::<1>(p(1), c);
                c = vld4q_lane_u32::<2>(p(2), c);
                c = vld4q_lane_u32::<3>(p(3), c);
                let rv = |x: V| vreinterpretq_u32_u8(vrev32q_u8(vreinterpretq_u8_u32(x)));
                // The flags only meet in an AND tested for zero, so they stay in local
                // store order.
                [c.0, rv(c.1), rv(c.2), rv(c.3)]
            }
        };
        let cs: [[[V; 4]; 3]; 2] = std::array::from_fn(|g| std::array::from_fn(|j| corner(g, j)));
        let d = if B {
            [det(&mut Bare, &cs[0]), det(&mut Bare, &cs[1])]
        } else {
            let mut k = Block::new();
            let d = [det(&mut k, &cs[0]), det(&mut k, &cs[1])];
            if k.in_range() {
                d
            } else {
                let mut e = Fpu::exact();
                [det(&mut e, &cs[0]), det(&mut e, &cs[1])]
            }
        };
        let wt = [v([128, 64, 32, 16]), v([8, 4, 2, 1])];
        unsafe {
            let mut sum = vdupq_n_u32(0);
            for g in 0..2 {
                let [c0, c1, c2] = &cs[g];
                let clip = vtstq_u32(vandq_u32(c0[0], c1[0]), c2[0]);
                let neg = vcltzq_s32(vreinterpretq_s32_u32(d[g]));
                let drop = vorrq_u32(clip, veorq_u32(neg, flip[g]));
                sum = vaddq_u32(sum, vbicq_u32(wt[g], drop));
            }
            vaddvq_u32(sum)
        }
    }

    /// A triangle's determinant of its corners' x, y and w (words 1 to 3), in the SPU's order
    /// of operations, four triangles a register. Only the last op flushes: the sign test
    /// reads only its result.
    #[inline(always)]
    fn det<F: Fl>(f: &mut F, [a, b, c]: &[[V; 4]; 3]) -> V {
        let t = f.fm_mid(b[2], c[1]);
        let m3 = f.fms_mid(b[1], c[2], t);
        let t = f.fm_mid(b[1], c[3]);
        let m2 = f.fms_mid(b[3], c[1], t);
        let t = f.fm_mid(b[3], c[2]);
        let m1 = f.fms_mid(b[2], c[3], t);
        let p = f.fm_mid(m1, a[1]);
        let p = f.fma_mid(m2, a[2], p);
        f.fma(m3, a[3], p)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::jobs::spu_ops::{self, Rng, bytes, words};

        #[test]
        fn the_word_ops_are_the_spus() {
            let mut g = Rng(0x5EED_1234);
            for k in 0..50_000u32 {
                let r = g.regs();
                let (x, y, c) = (r[0], r[1], r[2]);
                let (bx, by) = (bytes(x), bytes(y));
                assert_eq!(w(Sh::new(v(c)).ap(v(x), v(y))), spu_ops::shufb(x, y, c));
                assert_eq!(w(shufb(v(x), v(y), v(c))), spu_ops::shufb(x, y, c));
                let rev =
                    |q: V| unsafe { vreinterpretq_u32_u8(vrev32q_u8(vreinterpretq_u8_u32(q))) };
                for (ri, ro) in [(true, true), (true, false), (false, true)] {
                    let fin = |q: V| if ri { rev(q) } else { q };
                    let got = Sh::io(v(c), ri, ro).ap(fin(v(x)), fin(v(y)));
                    let got = if ro { rev(got) } else { got };
                    assert_eq!(w(got), spu_ops::shufb(x, y, c), "{ri} {ro}");
                }
                let n = (k % 40) as i32;
                let ry = [y[0] & 0x3F, 0, 0, 0];
                let s = (ry[0] & 15) as usize;
                assert_eq!(
                    w(rotqby(v(x), v(ry))),
                    words(std::array::from_fn(|i| bx[(i + s) % 16]))
                );
                let m = (ry[0].wrapping_neg() & 31) as usize;
                assert_eq!(
                    w(rotqmby(v(x), v(ry))),
                    words(std::array::from_fn(|i| if i >= m { bx[i - m] } else { 0 }))
                );
                assert_eq!(w(cntb(v(x))), words(bx.map(|b| b.count_ones() as u8)));
                assert_eq!(
                    w(cgtb(v(x), v(y))),
                    words(std::array::from_fn(|i| if (bx[i] as i8) > (by[i] as i8) {
                        0xFF
                    } else {
                        0
                    }))
                );
                assert_eq!(
                    w(rothi(v(x), 8)),
                    x.map(|a| (a & 0xFF00FF00) >> 8 | (a & 0x00FF00FF) << 8)
                );
                assert_eq!(
                    w(rotmai(v(x), -n)),
                    x.map(|a| ((a as i32) >> n.min(31)) as u32)
                );
                assert_eq!(w(shli(v(x), n & 31)), x.map(|a| a << (n & 31)));
                assert_eq!(
                    w(mpyu(v(x), v(y))),
                    spu_ops::zip(x, y, |a, b| (a & 0xFFFF) * (b & 0xFFFF))
                );
                assert_eq!(
                    w(mpya(v(x), v(y), v(c))),
                    std::array::from_fn(|i| ((x[i] as i16 as i32) * (y[i] as i16 as i32))
                        .wrapping_add(c[i] as i32)
                        as u32)
                );
                assert_eq!(
                    w(cgt(v(x), v(y))),
                    spu_ops::zip(x, y, |a, b| if (a as i32) > (b as i32) { !0 } else { 0 })
                );
                assert_eq!(w(fcgt(v(x), v(y))), spu_ops::fcgt(x, y));
                let fx = g.q(100.0);
                let fy = g.q(100.0);
                assert_eq!(w(fcgt(v(fx), v(fy))), spu_ops::fcgt(fx, fy));
            }
            assert_eq!(w(ilh(0xFE00)), [0xFE00_FE00; 4]);
        }

        #[inline(never)]
        fn conv(x: V) -> V {
            csflt139(x)
        }

        /// csflt by 2^16 under the SPU float mode: the integer truncated toward zero to 24
        /// significant bits, scaled.
        #[test]
        fn the_conversion_is_the_spus() {
            fn want(x: u32) -> u32 {
                let s = x as i32;
                if s == 0 {
                    return 0;
                }
                let m = s.unsigned_abs();
                let top = 31 - m.leading_zeros();
                let f = if top >= 23 {
                    m >> (top - 23)
                } else {
                    m << (23 - top)
                };
                (x & 0x8000_0000) | ((top + 127 - 16) << 23) | (f & 0x7F_FFFF)
            }
            spu_ops::in_spu_float_mode(|| {
                let mut g = Rng(9);
                for k in 0..200_000u32 {
                    let x = [g.next(), g.next() >> (k % 32), k, 0u32.wrapping_sub(k)];
                    let got = std::hint::black_box(conv as fn(V) -> V)(v(std::hint::black_box(x)));
                    assert_eq!(w(got), x.map(want), "{x:08X?}");
                }
            });
        }
    }
}
