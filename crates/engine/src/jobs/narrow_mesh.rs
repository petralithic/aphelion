//! Narrow-phase collision (job_B8A980): its two mesh leaves in Rust, 0x120 and 0x380.
//!
//! A narrow callback tests a query against a mesh in two steps. 0x120 turns the mesh's
//! packed vertices (r4: three quadwords per eight vertices, unsigned integers) into floats
//! through a matrix (r6: four rows) and gives each vertex its outcodes against a box (r7,
//! r8), 16 bytes a vertex at r3 (r5 vertices). 0x380 walks the triangles (r4: their packed
//! index words, r5 of them), gathers each corner's vertex from that table (r6), rejects a
//! triangle when all three corners are outside one face of the box, and writes the others'
//! corners and flags to r3 (three quadwords each), returning how many in r3. Both are
//! software-pipelined SPU leaves; between them they are about a quarter of a narrow command
//! (the np-cmd replay).
//!
//! The kernels are the lifted statements in order with the register file in NEON registers,
//! and local store gets the same stores in the same order. Both are leaves compiled to the SPU
//! ABI, so their callers read only r3 after them and the callee-saved registers, which they
//! never touch: the kernels set r3 as the lifted code leaves it and the volatile registers not
//! at all (as `tie_box` does; the replay compares r0, r1, r3, r80 to r127, local store and
//! every PUT at the end of each narrow command). The only float ops are 0x120's fma, on
//! one unflushed block (`spu_ops::Loose`; the fmas that are compared or stored are flushed)
//! for the whole function, which runs again with every op exact when a result left the
//! block's range. Its cuflt (by 2^26) is the host's
//! conversion under the SPU float mode (round toward zero), which is exact, and fcgt compares
//! the SPU's sign-magnitude order in integers. So the kernels need that mode (they decline
//! without it) and NEON (other targets run the lifted code).

#[cfg(target_arch = "aarch64")]
pub use neon::{gather, gather_takes, transform, transform_takes};

/// Without NEON the lifted functions run.
#[cfg(not(target_arch = "aarch64"))]
pub fn transform(_ls: *mut u8, _gpr: &mut super::spu_ops::Regs) -> bool {
    false
}
#[cfg(not(target_arch = "aarch64"))]
pub use transform as gather;

#[cfg(target_arch = "aarch64")]
mod neon {
    use super::super::spu_ops::{Loose, Regs, apart, dup_v as dup};
    use core::arch::aarch64::*;
    use perihelion_runtime::spu::float::{
        self, Fpu,
        neon::{flush, q as w, v},
    };
    use perihelion_runtime::spu::ls::LS_SIZE;

    // SAFETY (every unsafe block below unless it says otherwise): NEON is part of the
    // aarch64 baseline, and the intrinsics touch no memory.

    type V = uint32x4_t;
    const LS_MASK: u32 = (LS_SIZE as u32 - 1) & !15;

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
        /// `q`'s quadword as it is in the store: each word's bytes in SPU order.
        #[inline(always)]
        fn qr(self, a: u32) -> V {
            // SAFETY: as in `q`.
            unsafe { vld1q_u32(self.0.add((a & LS_MASK) as usize).cast()) }
        }
        /// `qr` at `base + x`, `base` from [`Ls::base`] and `x` at most 0x1FF0 and a multiple
        /// of 16: the same quadword, with no wrap to work out.
        #[inline(always)]
        fn qr_near(self, base: *const u8, x: u32) -> V {
            debug_assert!(x <= 0x1FF0 && x.is_multiple_of(16));
            // SAFETY: `base` leaves 0x2000 bytes of the store after it.
            unsafe { vld1q_u32(base.add(x as usize).cast()) }
        }
        /// The address `a` masks to, when the 0x2000 bytes from there are inside the store.
        #[inline(always)]
        fn base(self, a: u32) -> Option<*const u8> {
            let a = a & LS_MASK;
            // SAFETY: the masked offset is inside the store.
            (a as usize + 0x2000 <= LS_SIZE).then(|| unsafe { self.0.add(a as usize).cast_const() })
        }
        /// The five quadwords from `a` (a leaf's shuffle constants).
        fn five(self, a: u32) -> [V; 5] {
            [0, 16, 32, 48, 64].map(|o| self.q(a + o))
        }
        /// [`Ls::str`] at `a + off` (`off` under 0x80), when the caller knows `a + off`
        /// doesn't wrap past the end of the store: one mask for a base and its offsets.
        #[inline(always)]
        fn str_off(self, a: u32, off: usize, v: V) {
            debug_assert!(off < 0x80 && (a & LS_MASK) as usize + off + 16 <= LS_SIZE);
            // SAFETY: as in `q`, with the caller's no-wrap guarantee.
            unsafe { vst1q_u32(self.0.add((a & LS_MASK) as usize + off).cast(), v) }
        }
        /// Stores a quadword in [`Ls::qr`]'s order (stqd of its flip).
        #[inline(always)]
        fn str(self, a: u32, v: V) {
            // SAFETY: as in `q`.
            unsafe { vst1q_u32(self.0.add((a & LS_MASK) as usize).cast(), v) }
        }
    }

    #[inline(always)]
    fn w0(x: V) -> u32 {
        unsafe { vgetq_lane_u32::<0>(x) }
    }
    #[inline(always)]
    fn ai(a: V, i: u32) -> V {
        unsafe { vaddq_u32(a, dup(i)) }
    }
    #[inline(always)]
    fn add(a: V, b: V) -> V {
        unsafe { vaddq_u32(a, b) }
    }
    #[inline(always)]
    fn and(a: V, b: V) -> V {
        unsafe { vandq_u32(a, b) }
    }
    #[inline(always)]
    fn selb(a: V, b: V, c: V) -> V {
        unsafe { vbslq_u32(c, b, a) }
    }
    /// roti by -14: each word left by 18.
    #[inline(always)]
    fn roti_m14(a: V) -> V {
        unsafe { vsriq_n_u32::<14>(vshlq_n_u32::<18>(a), a) }
    }
    /// rotqbyi by 4, 8 or 12 bytes: word i becomes word i + n / 4.
    #[inline(always)]
    fn rotqbyi<const N: i32>(a: V) -> V {
        unsafe { vextq_u32::<N>(a, a) }
    }
    use super::super::spu_ops::fcgt_v as fcgt;
    use super::super::spu_ops::shufb_v as shufb;
    /// cuflt with scale 129: the unsigned word over 2^26, truncated. Under the SPU float mode
    /// the host's conversion truncates to 24 bits like the SPU, and the scale is exact.
    #[inline(always)]
    fn cuflt129(a: V) -> V {
        unsafe {
            vreinterpretq_u32_f32(vmulq_f32(
                vcvtq_f32_u32(a),
                vdupq_n_f32(1.0 / (1u32 << 26) as f32),
            ))
        }
    }

    /// The trip's shuffle controls as table indices (r12, r11, r10, r2, r13), then r2 and r13
    /// again for the lookups whose result is only stored: those give it in SPU byte order
    /// ([`out_index`]), so the store needs no flip.
    type Ix = [uint8x16_t; 7];

    /// 0x120's prologue (0x120 to 0x234): the matrix and box splats, the first trip's loads,
    /// conversions and products.
    #[inline(always)]
    fn xf_head(o: &mut impl FnMut(V, V, V, bool) -> V, g: &mut [V; 80], ls: Ls) {
        g[63] = ai(g[5], 7);
        g[12] = ls.q(0x10B00);
        g[62] = dup(0x10203);
        g[78] = ls.q(w0(g[4]));
        g[50] = and(g[63], dup(0xFFFF_FFF8));
        g[67] = ls.q(w0(g[6]));
        g[61] = dup(0x0405_0607);
        g[66] = ls.q(w0(g[6]).wrapping_add(0x10));
        g[60] = dup(0x0809_0A0B);
        g[65] = ls.q(w0(g[6]).wrapping_add(0x20));
        g[9] = dup(0x0F0F_0F0F);
        g[64] = ls.q(w0(g[6]).wrapping_add(0x30));
        g[72] = ls.q(w0(g[4]).wrapping_add(0x10));
        g[63] = cuflt129(g[78]);
        g[71] = shufb(g[78], g[78], g[12]);
        g[26] = shufb(g[67], g[67], g[62]);
        g[25] = shufb(g[67], g[67], g[61]);
        g[22] = shufb(g[66], g[66], g[61]);
        g[46] = cuflt129(g[71]);
        g[19] = shufb(g[65], g[65], g[61]);
        g[47] = cuflt129(g[72]);
        g[17] = shufb(g[64], g[64], g[62]);
        g[16] = shufb(g[64], g[64], g[61]);
        g[27] = shufb(g[7], g[7], g[61]);
        g[30] = shufb(g[8], g[8], g[61]);
        g[43] = o(g[63], g[26], g[17], true);
        g[61] = shufb(g[72], g[72], g[12]);
        g[44] = o(g[63], g[25], g[16], true);
        g[24] = shufb(g[67], g[67], g[60]);
        g[41] = o(g[46], g[26], g[17], true);
        g[15] = shufb(g[64], g[64], g[60]);
        g[40] = o(g[46], g[25], g[16], true);
        g[77] = ls.q(w0(g[4]).wrapping_add(0x20));
        g[42] = cuflt129(g[61]);
        g[23] = shufb(g[66], g[66], g[62]);
        g[4] = ai(g[4], 48);
        g[21] = shufb(g[66], g[66], g[60]);
        g[45] = o(g[63], g[24], g[15], true);
        g[20] = shufb(g[65], g[65], g[62]);
        g[55] = o(g[47], g[22], g[44], true);
        g[18] = shufb(g[65], g[65], g[60]);
        g[57] = o(g[47], g[23], g[43], true);
        g[14] = shufb(g[7], g[7], g[62]);
        g[48] = cuflt129(g[77]);
        g[79] = shufb(g[77], g[77], g[12]);
        g[28] = shufb(g[8], g[8], g[62]);
        g[44] = o(g[42], g[23], g[41], true);
        g[29] = shufb(g[7], g[7], g[60]);
        g[43] = o(g[47], g[21], g[45], true);
        g[31] = shufb(g[8], g[8], g[60]);
        g[49] = cuflt129(g[79]);
        g[11] = ls.q(0x10B10);
        g[10] = ls.q(0x10B20);
        g[45] = o(g[42], g[22], g[40], true);
        g[2] = ls.q(0x10B30);
        g[35] = o(g[46], g[24], g[15], true);
        g[13] = ls.q(0x10B40);
        g[62] = o(g[48], g[19], g[55], true);
        g[70] = o(g[48], g[18], g[43], true);
        g[66] = o(g[48], g[20], g[57], true);
        g[64] = o(g[49], g[20], g[44], true);
        g[39] = o(g[49], g[19], g[45], true);
        g[52] = o(g[42], g[21], g[35], true);
    }

    /// One trip of 0x120's loop (0x238 to 0x374): eight vertices' outcodes and positions
    /// out (their stores returned in order, at r3 + offset), the next eight in.
    #[inline(always)]
    fn xf_trip(
        o: &mut impl FnMut(V, V, V, bool) -> V,
        g: &mut [V; 80],
        ls: Ls,
        ix: &Ix,
        fcgt: impl Fn(V, V) -> V,
    ) -> [(u32, V); 8] {
        g[53] = fcgt(g[27], g[62]);
        g[72] = ls.q(w0(g[4]).wrapping_add(0x10));
        g[58] = fcgt(g[62], g[30]);
        g[77] = ls.q(w0(g[4]).wrapping_add(0x20));
        g[59] = fcgt(g[66], g[28]);
        g[78] = ls.q(w0(g[4]));
        g[48] = fcgt(g[70], g[31]);
        g[46] = fcgt(g[64], g[28]);
        g[65] = o(g[49], g[18], g[52], true);
        g[54] = tbl2(g[59], g[58], ix[1]);
        g[57] = fcgt(g[14], g[66]);
        g[59] = tbl2(g[66], g[70], ix[4]);
        g[47] = fcgt(g[39], g[30]);
        g[79] = tbl2(g[77], g[77], ix[0]);
        g[37] = fcgt(g[14], g[64]);
        g[7] = tbl2(g[57], g[53], ix[1]);
        g[40] = fcgt(g[27], g[39]);
        g[73] = tbl2(g[54], g[48], ix[2]);
        g[8] = fcgt(g[29], g[70]);
        g[5] = tbl2(g[46], g[47], ix[1]);
        g[6] = fcgt(g[65], g[31]);
        g[38] = tbl2(g[64], g[65], ix[4]);
        g[63] = cuflt129(g[78]);
        g[75] = tbl2(g[37], g[40], ix[1]);
        g[76] = fcgt(g[29], g[65]);
        g[74] = tbl2(g[7], g[8], ix[2]);
        g[50] = ai(g[50], 0xFFFF_FFF8);
        g[69] = tbl2(g[5], g[6], ix[2]);
        g[49] = cuflt129(g[79]);
        g[71] = tbl2(g[78], g[78], ix[0]);
        g[48] = cuflt129(g[77]);
        g[68] = tbl2(g[75], g[76], ix[2]);
        g[67] = selb(g[74], g[73], g[9]);
        g[61] = tbl2(g[72], g[72], ix[0]);
        g[47] = cuflt129(g[72]);
        g[52] = tbl2(g[66], g[70], ix[3]);
        g[46] = cuflt129(g[71]);
        g[60] = tbl2(g[62], g[67], ix[4]);
        g[37] = selb(g[68], g[69], g[9]);
        g[53] = tbl2(g[62], g[67], ix[3]);
        g[45] = o(g[63], g[24], g[15], false);
        g[36] = tbl2(g[64], g[65], ix[3]);
        g[44] = o(g[63], g[25], g[16], false);
        g[35] = tbl2(g[39], g[37], ix[3]);
        g[43] = o(g[63], g[26], g[17], false);
        g[34] = tbl2(g[59], g[60], ix[6]);
        g[42] = cuflt129(g[61]);
        g[33] = tbl2(g[59], g[60], ix[5]);
        g[4] = ai(g[4], 48);
        g[32] = tbl2(g[52], g[53], ix[5]);
        g[41] = o(g[46], g[26], g[17], false);
        g[51] = tbl2(g[52], g[53], ix[6]);
        g[40] = o(g[46], g[25], g[16], false);
        g[54] = tbl2(g[39], g[37], ix[4]);
        g[55] = o(g[47], g[22], g[44], false);
        g[56] = tbl2(g[36], g[35], ix[5]);
        g[57] = o(g[47], g[23], g[43], false);
        g[58] = tbl2(g[36], g[35], ix[6]);
        g[35] = o(g[46], g[24], g[15], false);
        let s0 = (0x00, g[32]);
        g[43] = o(g[47], g[21], g[45], false);
        g[36] = tbl2(g[38], g[54], ix[6]);
        g[44] = o(g[42], g[23], g[41], false);
        let s1 = (0x40, g[56]);
        g[45] = o(g[42], g[22], g[40], false);
        g[56] = tbl2(g[38], g[54], ix[5]);
        g[62] = o(g[48], g[19], g[55], true);
        let s2 = (0x30, g[34]);
        g[66] = o(g[48], g[20], g[57], true);
        let s3 = (0x20, g[33]);
        g[52] = o(g[42], g[21], g[35], false);
        let s4 = (0x10, g[51]);
        g[70] = o(g[48], g[18], g[43], true);
        let s5 = (0x60, g[56]);
        g[64] = o(g[49], g[20], g[44], true);
        let s6 = (0x70, g[36]);
        g[39] = o(g[49], g[19], g[45], true);
        let s7 = (0x50, g[58]);
        [s0, s1, s2, s3, s4, s5, s6, s7]
    }

    /// 0x120's prologue and loop, its stores straight to local store.
    #[inline(always)]
    fn xf_run(
        o: &mut impl FnMut(V, V, V, bool) -> V,
        g: &mut [V; 80],
        ls: Ls,
        ix: &Ix,
        fcgt: impl Fn(V, V) -> V + Copy,
    ) {
        xf_head(o, g, ls);
        loop {
            let stores = xf_trip(o, g, ls, ix, fcgt);
            let out = w0(g[3]);
            // `transform_fits`: the trips' stores all fit after r3, so none wraps.
            for (off, x) in stores {
                ls.str_off(out, off as usize, x);
            }
            g[3] = ai(g[3], 128);
            if w0(g[50]) == 0 {
                break;
            }
        }
    }

    /// Whether [`transform`] takes a call whose r3 to r6 have these words 0 (output, input,
    /// count, matrix), with the store's constants as they are now.
    pub fn transform_takes(ls: *mut u8, r3: u32, r4: u32, r5: u32, r6: u32) -> bool {
        let ls = Ls(ls);
        transform_fits(r3, r4, r5, r6) && lookups(ls.five(0x10B00))
    }

    /// [`transform`]'s checks on its registers: the SPU float mode, a count of 1 to 0x4000
    /// vertices, and its ranges inside the store with the output clear of what it reads.
    fn transform_fits(r3: u32, r4: u32, r5: u32, r6: u32) -> bool {
        let trips = r5.wrapping_add(7) / 8;
        if !float::host_truncates() || trips == 0 || trips > 0x800 {
            return false;
        }
        let lim = LS_SIZE as u32;
        // Byte ranges (start, end) of local store.
        let q = |a: u32, n: u32| (a & LS_MASK, (a & LS_MASK) + n);
        let (out, inp, m) = (q(r3, 128 * trips), q(r4, 48 * trips + 48), q(r6, 64));
        let fits = [out, inp, m].iter().all(|&(_, e)| e <= lim);
        fits && [inp, m, (0x10B00, 0x10B50)].iter().all(|&x| apart(out, x))
    }

    fn xf_consts(ls: Ls) -> Option<[uint8x16_t; 5]> {
        plain_index(ls.five(0x10B00))
    }

    /// 0x120 whole, from the registers at its entry: false when it isn't taken (no SPU float
    /// mode; a count of 0, which the SPU loop takes as 2^32 vertices; or stores that could
    /// reach what it reads). It runs on one [`Loose`] block, and again with every op exact when a
    /// result left the block's range; the second run rewrites every store, and reads only
    /// what the first left alone.
    pub fn transform(ls: *mut u8, r: &mut Regs) -> bool {
        if !transform_fits(r[3][0], r[4][0], r[5][0], r[6][0]) {
            return false;
        }
        let ls = Ls(ls);
        // The trip's shuffle controls are the module's constants at 0x10B00..0x10B40 (the
        // head loads them into r12, r11, r10, r2 and r13): one table lookup each, the index
        // worked out once; a control a lookup can't give leaves the call to the lifted code.
        let Some([i12, i11, i10, i2, i13]) = xf_consts(ls) else {
            return false;
        };
        let ix = [i12, i11, i10, i2, i13, out_index(i2), out_index(i13)];
        let mut g = [dup(0); 80];
        (3..=8).for_each(|k| g[k] = v(r[k]));
        let entry = g;
        // The fma on one block, or each op exact when a result left its range.
        // An fma whose result only feeds further fmas skips the flush (`Loose`); the ones that
        // are compared or stored are flushed.
        // Every fcgt compares such a flushed fma result with a box word from r7 or r8. When
        // those words are zeros or normal (exponent 1 to 254), both sides are IEEE zeros or
        // normals in the block's range, where the host's fcmgt orders as the SPU's does: one
        // instruction for the five of `fcgt_v`. A run with any other result is redone exact.
        let ieee = [g[7], g[8]].iter().all(|&x| {
            let e = w(x).map(|u| (u >> 23) & 0xFF);
            let z = w(x).map(|u| u & 0x7FFF_FFFF == 0);
            (0..3).all(|k| z[k] || (1..=254).contains(&e[k]))
        });
        // Every fma is x * m + c: x a cuflt (under 64), m a word 0 to 2 of the matrix at r6, and
        // c a matrix word or an earlier fma of the same kind, three deep. With those nine
        // words under 2^120 (exponent 246 or less) no result reaches 193 * 2^120 < f32::MAX,
        // so the block can't leave its range and needs no check.
        let tame = (0..4).all(|i| {
            let m = w(ls.q(r[6][0].wrapping_add(16 * i)));
            (0..3).all(|k| (m[k] >> 23) & 0xFF <= 246)
        });
        let mut b = Loose::new();
        if ieee && tame {
            xf_run(
                &mut |x, y, z, stored| {
                    let r = unsafe {
                        vreinterpretq_u32_f32(vfmaq_f32(
                            vreinterpretq_f32_u32(z),
                            vreinterpretq_f32_u32(x),
                            vreinterpretq_f32_u32(y),
                        ))
                    };
                    if stored { flush(r) } else { r }
                },
                &mut g,
                ls,
                &ix,
                super::super::spu_ops::fcgt_ieee,
            );
        } else if ieee {
            xf_run(
                &mut |x, y, z, stored| {
                    let r = b.fma(x, y, z);
                    if stored { flush(r) } else { r }
                },
                &mut g,
                ls,
                &ix,
                super::super::spu_ops::fcgt_ieee,
            );
        }
        if !ieee || !b.in_range() {
            let f = Fpu::current();
            g = entry;
            xf_run(
                &mut |x, y, z, _| v(f.fma4(w(x), w(y), w(z))),
                &mut g,
                ls,
                &ix,
                fcgt,
            );
        }
        r[3] = w(g[3]);
        true
    }

    /// Whether [`plain_index`] (and so [`raw_index`]) gives these controls' indices.
    fn lookups<const N: usize>(c: [V; N]) -> bool {
        // SAFETY: as above.
        unsafe {
            let top = c
                .iter()
                .fold(vdupq_n_u8(0), |m, &x| vmaxq_u8(m, vreinterpretq_u8_u32(x)));
            vmaxvq_u8(top) < 0xC0
        }
    }

    /// shufb controls as table indices (`shufb_v`'s, worked out once), or None if any byte
    /// is 0xC0 or more (a constant 0xFF or 0x80 byte), which a lookup can't give. A byte from
    /// 0x80 to 0xBF gives 0x00, as an index past the table does.
    fn plain_index<const N: usize>(c: [V; N]) -> Option<[uint8x16_t; N]> {
        if !lookups(c) {
            return None;
        }
        // SAFETY: as above.
        unsafe {
            Some(c.map(|x| {
                let x = vreinterpretq_u8_u32(x);
                let i = veorq_u8(vandq_u8(x, vdupq_n_u8(0x1F)), vdupq_n_u8(3));
                vorrq_u8(i, vcgeq_u8(x, vdupq_n_u8(0x80)))
            }))
        }
    }
    /// [`plain_index`] for data in SPU byte order ([`Ls::qr`]'s): the control's bytes in SPU
    /// order index the table as they are.
    #[inline(always)]
    fn raw_index<const N: usize>(c: [V; N]) -> Option<[uint8x16_t; N]> {
        plain_index(c).map(|i| i.map(|i| unsafe { vrev32q_u8(veorq_u8(i, vdupq_n_u8(3))) }))
    }
    /// A [`plain_index`] index whose lookup gives its result in SPU byte order: the shuffle
    /// with each word's bytes flipped after.
    #[inline(always)]
    fn out_index(i: uint8x16_t) -> uint8x16_t {
        unsafe { vrev32q_u8(i) }
    }
    /// Each word's bytes reversed: host order to SPU order and back.
    #[inline(always)]
    fn rev(a: V) -> V {
        unsafe { vreinterpretq_u32_u8(vrev32q_u8(vreinterpretq_u8_u32(a))) }
    }
    /// shufb of `a:b` by a control from [`plain_index`].
    #[inline(always)]
    fn tbl2(a: V, b: V, i: uint8x16_t) -> V {
        // SAFETY: as above.
        unsafe {
            vreinterpretq_u32_u8(vqtbl2q_u8(
                uint8x16x2_t(vreinterpretq_u8_u32(a), vreinterpretq_u8_u32(b)),
                i,
            ))
        }
    }

    /// rot by r24 or r23 in [`gather`]: both are splats, of 18 and 9 when r10's word 0 is
    /// nonzero (`BIG`) and of 9 and 18 when it is 0, so each becomes a shift and an insert.
    #[inline(always)]
    fn r24<const BIG: bool>(a: V) -> V {
        unsafe {
            if BIG {
                vsriq_n_u32::<14>(vshlq_n_u32::<18>(a), a)
            } else {
                vsriq_n_u32::<23>(vshlq_n_u32::<9>(a), a)
            }
        }
    }
    #[inline(always)]
    fn r23<const BIG: bool>(a: V) -> V {
        unsafe {
            if BIG {
                vsriq_n_u32::<23>(vshlq_n_u32::<9>(a), a)
            } else {
                vsriq_n_u32::<14>(vshlq_n_u32::<18>(a), a)
            }
        }
    }

    /// Whether [`gather`] takes a call whose r5 and r6 have these words 0 (the count and the
    /// vertex table), with the store's constants as they are now.
    pub fn gather_takes(ls: *mut u8, r5: u32, r6: u32) -> bool {
        let ls = Ls(ls);
        (r5.wrapping_mul(4).wrapping_add(15) & !15) != 0
            && ls.base(r6).is_some()
            && lookups(ls.five(0x10B40))
    }

    /// 0x380 whole, from the registers at its entry. Integer ops only, so always taken
    /// (where NEON is).
    pub fn gather(ls: *mut u8, r: &mut Regs) -> bool {
        // The loop stores each triangle's three quadwords at its output address (r3, plus
        // 0x30 a kept triangle) and the next two quadwords: when none of them can wrap past
        // the end of the store, a base is masked once for its three stores. Four triangles a
        // trip, (r5 * 4 rounded up to 16) / 16 trips.
        let trips = u64::from(r[5][0].wrapping_mul(4).wrapping_add(15) & !15) / 16;
        let near = u64::from(r[3][0] & 0x3_FFFF) + 0x30 * (4 * trips + 1) <= LS_SIZE as u64;
        match (r[10][0] != 0, near) {
            (true, true) => gather_with::<true, true>(ls, r),
            (true, false) => gather_with::<true, false>(ls, r),
            (false, true) => gather_with::<false, true>(ls, r),
            (false, false) => gather_with::<false, false>(ls, r),
        }
    }

    #[inline(always)]
    fn gather_with<const BIG: bool, const NEAR: bool>(ls: *mut u8, r: &mut Regs) -> bool {
        // The loop counts r5 * 4 bytes, rounded up to a quadword, down to 0: with none, the
        // SPU code runs about 2^28 trips over the whole store. Leave that to the lifted code.
        if (r[5][0].wrapping_mul(4).wrapping_add(15) & !15) == 0 {
            return false;
        }
        let ls = Ls(ls);
        let mut g = [dup(0); 80];
        (3..=10).for_each(|k| g[k] = v(r[k]));
        // The data the loop moves stays in SPU byte order (`Ls::qr`, `Ls::str`): it only meets
        // byte ops (and, shuffles, byte compares) and word selects, so only the address words
        // (r8's loads, r15) are flipped to host order, not every load and store.
        let lx = |a: V, b: V| ls.qr(w0(a).wrapping_add(w0(b)));
        // r6 stays put and most loads add an offset masked to 0x1FF0 to it: from one base
        // pointer, when the store has room after it (else the lifted code runs).
        let Some(b6) = ls.base(w0(g[6])) else {
            return false;
        };
        let l6 = |x: V| ls.qr_near(b6, w0(x));
        // 0x380 to 0x48C.
        g[50] = unsafe { vshlq_n_u32::<2>(g[5]) };
        g[45] = ls.q(0x10B90);
        g[47] = unsafe { vshlq_n_u32::<3>(g[8]) };
        g[46] = ls.q(0x10BA0);
        g[44] = dup(0x10203);
        g[19] = ls.q(0x10B50);
        g[52] = unsafe { vcgtq_u32(g[10], dup(0)) };
        g[15] = ls.q(0x10BB0);
        g[53] = ai(g[50], 15);
        g[18] = ls.q(0x10B60);
        g[11] = dup(0xFFFC_0000);
        g[55] = shufb(g[52], g[52], g[44]);
        g[49] = and(g[53], dup(0xFFFF_FFF0));
        g[22] = rev(shufb(g[47], g[9], g[45]));
        g[11] = unsafe { vorrq_u32(g[11], dup(0x1FFF)) };
        g[21] = rev(shufb(g[47], g[9], g[46]));
        g[48] = add(g[4], g[49]);
        g[17] = ls.q(0x10B70);
        g[9] = unsafe { vsubq_u32(dup(0), g[49]) };
        g[44] = lx(g[7], g[15]);
        g[51] = and(g[55], dup(0xFFFF_FFF7));
        g[16] = ls.q(0x10B40);
        g[13] = dup(8176);
        g[8] = lx(g[48], g[9]);
        g[24] = unsafe { vsubq_u32(dup(9), g[51]) };
        g[54] = ls.q(0x10B80);
        // The four shuffle controls the loop holds (0x10B40..0x10B70) are module constants
        // with plain byte indices: their shufbs become one table lookup each, the index
        // worked out once. So is r54's first value (0x10B80); every later one is masked to
        // 0x1F1F1F1F, so its index is just the byte flip. A control with a special byte
        // (0xC0 and up) leaves the whole call to the lifted code.
        let Some([i16, i17, i18, i19, mut i54]) = raw_index([g[16], g[17], g[18], g[19], g[54]])
        else {
            return false;
        };
        g[23] = ai(g[51], 18);
        debug_assert_eq!(w(g[24]), [if BIG { 18 } else { 9 }; 4]);
        debug_assert_eq!(w(g[23]), [if BIG { 9 } else { 18 }; 4]);
        g[20] = v([0, 0, 0, !0]);
        g[9] = ai(g[9], 16);
        g[14] = dup(0x0010_0000);
        g[12] = dup(1028);
        g[61] = roti_m14(rev(g[8]));
        g[5] = g[8];
        g[14] = unsafe { vorrq_u32(g[14], dup(0x30)) };
        g[8] = lx(g[48], g[9]);
        g[60] = and(g[61], g[11]);
        g[76] = r24::<BIG>(g[60]);
        g[47] = rotqbyi::<2>(g[60]);
        g[73] = r23::<BIG>(g[60]);
        g[45] = rotqbyi::<1>(g[60]);
        g[61] = roti_m14(rev(g[8]));
        g[41] = lx(g[6], g[60]);
        g[46] = rotqbyi::<3>(g[60]);
        g[74] = and(g[76], g[13]);
        g[34] = lx(g[6], g[47]);
        g[69] = and(g[73], g[13]);
        g[33] = lx(g[6], g[45]);
        g[53] = r23::<BIG>(g[45]);
        g[42] = l6(g[74]);
        g[39] = r24::<BIG>(g[47]);
        g[40] = l6(g[69]);
        g[56] = r24::<BIG>(g[45]);
        g[60] = and(g[61], g[11]);
        g[36] = and(g[53], g[13]);
        g[65] = and(g[39], g[13]);
        g[64] = and(g[56], g[13]);
        g[37] = tbl2(g[42], g[5], i19);
        g[67] = and(g[40], g[42]);
        g[43] = r23::<BIG>(g[47]);
        g[63] = and(g[67], g[41]);
        g[38] = r23::<BIG>(g[46]);
        g[35] = r24::<BIG>(g[46]);
        let sto = |a: u32, off: usize, v: V| {
            if NEAR {
                ls.str_off(a, off, v);
            } else {
                ls.str(a.wrapping_add(off as u32), v);
            }
        };
        // The loop, 0x490 to 0x5F4.
        loop {
            g[39] = and(g[35], g[13]);
            g[59] = l6(g[64]);
            g[42] = and(g[38], g[13]);
            g[70] = l6(g[36]);
            g[32] = l6(g[39]);
            g[43] = and(g[43], g[13]);
            g[78] = l6(g[42]);
            g[66] = l6(g[65]);
            g[4] = g[9];
            g[79] = l6(g[43]);
            g[31] = add(g[54], g[12]);
            g[30] = lx(g[6], g[46]);
            g[29] = and(g[70], g[59]);
            sto(w0(g[3]), 0x10, g[37]);
            g[9] = ai(g[9], 16);
            sto(w0(g[3]), 0x20, g[41]);
            g[35] = and(g[78], g[32]);
            g[2] = g[5];
            g[26] = and(g[29], g[33]);
            g[36] = tbl2(g[5], g[44], i54);
            g[38] = and(g[79], g[66]);
            g[5] = g[8];
            g[37] = and(g[35], g[30]);
            g[47] = rotqbyi::<2>(g[60]);
            g[28] = and(g[38], g[34]);
            g[46] = rotqbyi::<3>(g[60]);
            g[27] = and(g[36], g[22]);
            g[8] = tbl2(g[26], g[37], i16);
            g[76] = r24::<BIG>(g[60]);
            g[10] = tbl2(g[63], g[28], i16);
            g[25] = unsafe {
                vreinterpretq_u32_u8(vceqq_u8(
                    vreinterpretq_u8_u32(g[27]),
                    vreinterpretq_u8_u32(g[21]),
                ))
            };
            let g15 = rev(g[15]);
            g[29] = tbl2(g[79], g15, i17);
            g[28] = selb(g[78], g15, g[20]);
            g[72] = tbl2(g[40], g15, i19);
            g[75] = unsafe { veorq_u32(g[25], dup(0xFF00_0000)) };
            g[27] = tbl2(g[70], g15, i18);
            g[15] = ai(g[15], 4);
            g[77] = tbl2(g[10], g[8], i16);
            g[73] = r23::<BIG>(g[60]);
            g[45] = rotqbyi::<1>(g[60]);
            g[74] = and(g[76], g[13]);
            g[44] = lx(g[7], g[15]);
            g[43] = r23::<BIG>(g[47]);
            g[8] = lx(g[48], g[9]);
            g[71] = unsafe { vornq_u32(g[77], g[75]) };
            g[42] = l6(g[74]);
            g[69] = and(g[73], g[13]);
            sto(w0(g[3]), 0, g[72]);
            g[53] = r23::<BIG>(g[45]);
            g[41] = lx(g[6], g[60]);
            g[68] = unsafe { vceqq_u32(g[71], dup(0)) };
            g[40] = l6(g[69]);
            g[39] = r24::<BIG>(g[47]);
            g[26] = tbl2(g[66], g[2], i17);
            g[25] = and(g[68], g[14]);
            g[49] = tbl2(g[59], g[2], i18);
            g[38] = r23::<BIG>(g[46]);
            g[37] = tbl2(g[42], g[5], i19);
            g[51] = add(g[3], g[25]);
            g[50] = rotqbyi::<1>(g[25]);
            g[36] = and(g[53], g[13]);
            g[52] = rotqbyi::<2>(g[25]);
            g[35] = r24::<BIG>(g[46]);
            sto(w0(g[51]), 0x10, g[49]);
            g[55] = selb(g[32], g[2], g[20]);
            g[57] = rotqbyi::<3>(g[25]);
            g[58] = add(g[51], g[50]);
            sto(w0(g[51]), 0x20, g[33]);
            g[56] = r24::<BIG>(g[45]);
            sto(w0(g[51]), 0, g[27]);
            g[62] = add(g[58], g[52]);
            sto(w0(g[58]), 0x20, g[34]);
            g[61] = roti_m14(rev(g[8]));
            sto(w0(g[58]), 0x10, g[26]);
            g[67] = and(g[40], g[42]);
            sto(w0(g[58]), 0, g[29]);
            g[64] = and(g[56], g[13]);
            sto(w0(g[62]), 0x10, g[55]);
            g[63] = and(g[67], g[41]);
            g[34] = lx(g[6], g[47]);
            g[65] = and(g[39], g[13]);
            sto(w0(g[62]), 0, g[28]);
            g[60] = and(g[61], g[11]);
            sto(w0(g[62]), 0x20, g[30]);
            g[3] = add(g[62], g[57]);
            g[33] = lx(g[6], g[45]);
            g[54] = unsafe { vandq_u32(g[31], dup(0x1F1F_1F1F)) };
            i54 = unsafe { vreinterpretq_u8_u32(rev(g[54])) };
            if w0(g[4]) == 0 {
                break;
            }
        }
        r[3] = w(unsafe { vshrq_n_u32::<20>(g[3]) });
        true
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::jobs::spu_ops::{self, Rng, W};

        #[test]
        fn a_plain_control_looks_up_as_shufb_does() {
            let mut g = Rng(0x2545_F491);
            for _ in 0..50_000 {
                let r = g.regs();
                let (a, b) = (r[0], r[1]);
                // Every byte below 0xC0 (0x80 to 0xBF give zero), the rest random.
                let c = r[2].map(|x| {
                    let b = x
                        .to_le_bytes()
                        .map(|b| if b >= 0xC0 { b & 0xBF } else { b });
                    u32::from_le_bytes(b)
                });
                let [i] = plain_index([v(c)]).expect("no special byte");
                assert_eq!(w(tbl2(v(a), v(b), i)), spu_ops::shufb(a, b, c));
                let [j] = raw_index([v(c)]).expect("no special byte");
                assert_eq!(
                    w(rev(tbl2(v(a), v(b), out_index(i)))),
                    spu_ops::shufb(a, b, c)
                );
                assert_eq!(
                    w(rev(tbl2(rev(v(a)), rev(v(b)), j))),
                    spu_ops::shufb(a, b, c)
                );
                let mut s = c;
                s[(r[3][0] % 4) as usize] |= 0xC0 << (8 * (r[3][1] % 4));
                assert!(plain_index([v(c), v(s)]).is_none());
            }
        }

        #[test]
        fn the_word_ops_are_the_spus() {
            let mut g = Rng(0x9E37_79B9);
            for _ in 0..50_000 {
                let r = g.regs();
                let (a, b) = (r[0], r[1]);
                assert_eq!(w(fcgt(v(a), v(b))), spu_ops::fcgt(a, b));
                let (fa, fb) = (g.q(100.0), g.q(100.0));
                assert_eq!(w(fcgt(v(fa), v(fb))), spu_ops::fcgt(fa, fb));
                // transform's fast run: zeros (either sign) and normals order the same.
                let tame = |x: W| {
                    x.map(|u| match (u >> 23) & 0xFF {
                        0 => u & 0x8000_0000,
                        0xFF => u & !0x0080_0000,
                        _ => u,
                    })
                };
                let (ta, tb) = (tame(a), tame(b));
                let host = unsafe {
                    vcgtq_f32(vreinterpretq_f32_u32(v(ta)), vreinterpretq_f32_u32(v(tb)))
                };
                assert_eq!(w(host), spu_ops::fcgt(ta, tb), "{ta:08X?} {tb:08X?}");
                assert_eq!(w(r24::<true>(v(a))), a.map(|x| x.rotate_left(18)));
                assert_eq!(w(r24::<false>(v(a))), a.map(|x| x.rotate_left(9)));
                assert_eq!(w(r23::<true>(v(a))), a.map(|x| x.rotate_left(9)));
                assert_eq!(w(r23::<false>(v(a))), a.map(|x| x.rotate_left(18)));
                assert_eq!(w(roti_m14(v(a))), a.map(|x| x.rotate_left(18)));
                assert_eq!(w(rotqbyi::<1>(v(a))), spu_ops::rotqbyi(a, 4));
                assert_eq!(w(rotqbyi::<3>(v(a))), spu_ops::rotqbyi(a, 12));
            }
        }

        /// The loop with its stores' bases masked once (output that can't wrap) leaves the
        /// store and r3 as the one masking every store does: random stores, shuffle controls
        /// and meshes, the output up to the end of the store.
        #[test]
        fn near_stores_are_the_wrapping_ones() {
            let mut g = Rng(0x6A7E_11E5);
            let mut ran = 0;
            for case in 0..3000u32 {
                let mut store = vec![0u8; LS_SIZE];
                for b in &mut store[..] {
                    *b = g.next() as u8;
                }
                for b in &mut store[0x10B40..0x10B90] {
                    *b &= 0x1F;
                }
                let mut r: Regs = [[0; 4]; 128];
                for q in &mut r[3..=10] {
                    *q = [g.next(); 4];
                }
                let n = 1 + g.next() % 64;
                r[5] = [n; 4];
                r[6] = [g.next() % (LS_SIZE as u32 - 0x2000); 4];
                r[10] = [g.next() % 2; 4];
                let trips = (n * 4).div_ceil(16);
                let room = LS_SIZE as u32 - 0x30 * (4 * trips + 1);
                r[3] = [match case % 3 {
                    0 => room,
                    1 => g.next() % (room + 1),
                    _ => (g.next() & !0x3_FFFF) | (room - (g.next() % 64)),
                }; 4];
                let (mut a, mut b) = (store.clone(), store);
                let (mut ra, mut rb) = (r, r);
                let [near, far] = if r[10][0] != 0 {
                    [gather_with::<true, true>, gather_with::<true, false>]
                } else {
                    [gather_with::<false, true>, gather_with::<false, false>]
                };
                let (ta, tb) = (near(a.as_mut_ptr(), &mut ra), far(b.as_mut_ptr(), &mut rb));
                assert_eq!(ta, tb, "case {case}");
                ran += usize::from(ta);
                assert_eq!(ra[3], rb[3], "case {case}");
                assert!(a == b, "case {case}: the stores differ");
            }
            assert!(ran > 2000, "{ran} cases ran");
        }

        /// No triangles (or a count that wraps to none) is declined before the loop, which
        /// would otherwise run about 2^28 trips.
        #[test]
        fn gather_declines_an_empty_mesh() {
            let mut store = vec![0u8; LS_SIZE];
            for n in [0, 0x4000_0000, 0xC000_0000] {
                let mut r: Regs = [[0; 4]; 128];
                r[5] = [n; 4];
                assert!(!gather(store.as_mut_ptr(), &mut r), "r5 = {n:#X}");
            }
        }

        /// cuflt by 2^26 under the SPU float mode: the integer truncated to 24 significant
        /// bits, scaled.
        #[test]
        fn the_conversion_is_the_spus() {
            fn want(x: u32) -> u32 {
                if x == 0 {
                    return 0;
                }
                let top = 31 - x.leading_zeros();
                let m = if top >= 23 {
                    x >> (top - 23)
                } else {
                    x << (23 - top)
                };
                ((top + 127 - 26) << 23) | (m & 0x7F_FFFF)
            }
            spu_ops::in_spu_float_mode(|| {
                let mut g = Rng(5);
                for k in 0..200_000u32 {
                    let x = [g.next(), g.next() >> (k % 32), k, u32::MAX - k];
                    let got =
                        std::hint::black_box(cuflt129 as fn(V) -> V)(v(std::hint::black_box(x)));
                    assert_eq!(w(got), x.map(want), "{x:08X?}");
                }
            });
        }
    }
}
