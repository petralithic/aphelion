//! Tie render (SPU job GUID 42F58202, `TieRender`, job_B5A280): its two hottest loops in Rust.
//!
//! The job is still lifted as a whole; these two loops are about 40% of its SPU instructions
//! (block counts on the 2026-12-04 recording: 0xEE0, 0xFC8 and 0x1000 run about 8,900 times a
//! run, once per tie instance of every group batch). The lift calls each kernel where the
//! loop's preheader falls into it; the kernel runs the whole loop and the lifted code goes on
//! after it, or it declines (returns false) and the lifted loop runs.
//!
//! - [`list`] (0xEE0): builds the batch's GETL list at 0x3780 (128 bytes from each instance
//!   pointer at 0xF000 on) and the array of the records' local store addresses (0x11000 on,
//!   128 apart) at the frame's + 48.
//! - [`filter`] (0xFC8 and 0x1000): after the GETL, compacts that array in place to the
//!   records to keep: a record is dropped when its instance's bit in the bit table (r117, the
//!   instance's index the halfword at + 0x7C) is set, when its byte + 0x5E has bit 1 set, or
//!   when the group's flag (r11) is set.
//!
//! Both leave local store and every register exactly as the lifted loop would. All iterations
//! but the last run as plain word loads and stores (valid under the preconditions each kernel
//! checks first: word-aligned pointers, list ranges that don't share quadwords); the last runs
//! as the SPU instructions themselves ([`Sim`]), so the registers it leaves (temporaries
//! included) are the lifted loop's. Iterating with [`Sim`] alone is the reference the tests
//! compare the fast path with.

pub use super::spu_ops::Regs;
use super::spu_ops::{W, apart, ceq, cwd, rotqbyi, zip};
use perihelion_runtime::spu::ls::{LS_SIZE, Ls};

const MASK: u32 = LS_SIZE as u32 - 1;
/// The most iterations a kernel takes: a batch is at most 32 instances in the recordings;
/// anything past this is left to the lifted code.
const MAX_TRIPS: u32 = 4096;

/// shufb(a, b, cwd(addr)): `b` with word 0 of `a` in the word `addr` names.
#[inline(always)]
fn put(a: W, mut b: W, addr: u32) -> W {
    b[((addr >> 2) & 3) as usize] = a[0];
    b
}

/// rotmi by -n: logical right shift, 32 and more give 0.
fn rotmi(a: W, n: u32) -> W {
    a.map(|x| x.checked_shr(n).unwrap_or(0))
}

/// shl: per word by the low six bits of `b`, 32 and more give 0.
fn shl(a: W, b: W) -> W {
    zip(a, b, |x, s| x.checked_shl(s & 63).unwrap_or(0))
}

/// A view of the SPU for one lifted instruction at a time: the registers and local store.
struct Sim<'a, 'b> {
    ls: &'a mut Ls<'b>,
    r: &'a mut Regs,
}

impl Sim<'_, '_> {
    fn lq(&self, a: u32) -> W {
        self.ls.q(a).0
    }
    fn stq(&mut self, a: u32, v: W) {
        self.ls.set_q(a, perihelion_runtime::spu::Q(v));
    }

    /// One trip of the list loop, 0xEE0 to 0xF44, as the lifted instructions.
    fn list_trip(&mut self) -> bool {
        let r = &mut *self.r;
        r[29] = [0x3780; 4];
        r[26] = self.ls.q(r[11][0]).0;
        r[10] = [4; 4];
        r[28] = cwd(r[11][0]);
        r[20] = zip(r[16], r[29], u32::wrapping_add);
        r[25] = self.ls.q(r[12][0]).0;
        r[14] = r[14].map(|x| x.wrapping_add(1));
        r[6] = zip(r[20], r[13], u32::wrapping_add);
        r[22] = self.ls.q(r[13][0].wrapping_add(r[20][0])).0;
        r[82] = ceq(r[103], r[14]);
        r[23] = cwd(r[13][0].wrapping_add(r[20][0]));
        r[16] = r[16].map(|x| x.wrapping_add(8));
        r[24] = put(r[15], r[26], r[11][0]);
        r[15] = r[15].map(|x| x.wrapping_add(128));
        r[19] = cwd(r[6][0].wrapping_add(4));
        r[18] = rotqbyi(r[25], r[12][0]);
        r[12] = r[12].map(|x| x.wrapping_add(4));
        r[21] = put(r[17], r[22], r[13][0].wrapping_add(r[20][0]));
        let (a11, v24) = (r[11][0], r[24]);
        r[11] = r[11].map(|x| x.wrapping_add(4));
        let (a21, v21) = (r[13][0].wrapping_add(r[20][0]), r[21]);
        let a80 = r[6][0].wrapping_add(r[10][0]);
        let (v18, a19) = (r[18], r[6][0].wrapping_add(4));
        self.stq(a11, v24);
        self.stq(a21, v21);
        let v80 = self.lq(a80);
        let r = &mut *self.r;
        r[80] = v80;
        r[81] = put(v18, v80, a19);
        // spu_ls_write128_shufb: the quadword there now, with the shuffle applied.
        let now = self.lq(a80);
        self.stq(a80, put(v18, now, a19));
        self.r[82][0] != 0
    }

    /// One trip of the filter loop, 0xFC8 to 0x104C, as the lifted instructions.
    fn filter_trip(&mut self) -> bool {
        let r = &mut *self.r;
        r[10] = r[10].map(|x| x.wrapping_add(1));
        r[61] = self.ls.q(r[9][0]).0;
        r[58] = self.ls.q(r[8][0]).0;
        r[35] = ceq(r[103], r[10]);
        r[60] = cwd(r[8][0]);
        r[59] = rotqbyi(r[61], r[9][0]);
        r[9] = r[9].map(|x| x.wrapping_add(4));
        r[56] = self.ls.q(r[59][0].wrapping_add(0x70)).0;
        r[57] = put(r[59], r[58], r[8][0]);
        r[55] = self.ls.q(r[59][0].wrapping_add(0x50)).0;
        let (a8, v59) = (r[8][0], r[59]);
        let now = self.lq(a8);
        self.stq(a8, put(v59, now, a8));
        let r = &mut *self.r;
        r[54] = rotqbyi(r[56], 10);
        r[51] = rotqbyi(r[55], 11);
        // 0x1000
        r[53] = zip(r[12], r[54], |x, y| x & y);
        r[52] = r[54].map(|x| x & 7);
        r[50] = rotmi(r[53], 3);
        r[44] = shl(r[13], r[52]);
        r[49] = r[51].map(|x| x & 2);
        r[48] = zip(r[50], r[117], u32::wrapping_add);
        r[46] = self.ls.q(r[50][0].wrapping_add(r[117][0])).0;
        r[42] = zip(r[11], r[49], |x, y| x | y);
        r[47] = r[48].map(|x| x.wrapping_add(13));
        r[45] = rotqbyi(r[46], r[47][0]);
        r[43] = r[45].map(|x| x & 255);
        r[41] = zip(r[43], r[44], |x, y| x & y);
        r[40] = zip(r[41], r[42], |x, y| x | y);
        r[39] = r[40].map(|x| 0u32.wrapping_sub(x));
        r[38] = rotmi(r[39], 31);
        r[37] = r[38].map(|x| x ^ 1);
        r[36] = r[37].map(|x| x << 2);
        r[8] = zip(r[8], r[36], u32::wrapping_add);
        r[35][0] != 0
    }
}

/// The quadwords [a, a + n) touches, as a range of quadword numbers, when it doesn't wrap the
/// store.
fn quads(a: u32, n: u32) -> Option<(u32, u32)> {
    let a = a & MASK;
    let end = a.checked_add(n)?;
    (end <= LS_SIZE as u32).then(|| (a >> 4, (end + 15) >> 4))
}

/// The list loop at 0xEE0, from its preheader (0xE88's end). False: preconditions not met,
/// nothing done; the lifted loop runs.
pub fn list(ls: &mut Ls, r: &mut Regs) -> bool {
    let trips = r[103][0].wrapping_sub(r[14][0]);
    if trips == 0 || trips > MAX_TRIPS {
        return false;
    }
    // Every trip's addresses move by the same amount in all four words; the fast path uses
    // word 0 and needs the constants the preheader sets.
    let (a11, a12, a16, v15, c13, c17) =
        (r[11][0], r[12][0], r[16][0], r[15][0], r[13][0], r[17][0]);
    let at = a16.wrapping_add(0x3780).wrapping_add(c13);
    if a12 & 3 != 0 {
        return false;
    }
    // The address array and the list don't share a quadword (the lifted trip reads the list's
    // quadword before it stores the array's).
    let (Some(qa), Some(ql)) = (quads(a11, 4 * trips), quads(at, 8 * trips)) else {
        return false;
    };
    if !apart(qa, ql) {
        return false;
    }
    let fast = trips - 1;
    for i in 0..fast {
        let e = ls.w(a12.wrapping_add(4 * i));
        ls.set_w(a11.wrapping_add(4 * i), v15.wrapping_add(128 * i));
        let el = at.wrapping_add(8 * i);
        ls.set_w(el, c17);
        ls.set_w(el.wrapping_add(4), e);
    }
    for (reg, step) in [(11, 4), (12, 4), (15, 128), (16, 8), (14, 1)] {
        r[reg] = r[reg].map(|x| x.wrapping_add(step * fast));
    }
    let mut sim = Sim { ls, r };
    let done = sim.list_trip();
    debug_assert!(done);
    true
}

/// Byte `k` (0 to 15, big-endian) of a quadword.
#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
fn qbyte(q: W, k: u32) -> u32 {
    (q[(k as usize >> 2) & 3] >> (24 - 8 * (k & 3))) & 0xFF
}

/// The filter loop's plain trips on NEON: the bytes the scalar form picks with `qbyte` come
/// straight from the big-endian quadwords by table lookups, one per word lane.
#[cfg(target_arch = "aarch64")]
#[allow(clippy::too_many_arguments)]
#[target_feature(enable = "neon")]
fn filter_neon(
    ls: &mut Ls,
    mut a9: u32,
    trips: u32,
    r8: W,
    c12: u32,
    c13: W,
    c11: W,
    c117: u32,
) -> W {
    use std::arch::aarch64::{
        uint32x4_t, vaddq_u32, vandq_u32, vdupq_n_u32, veorq_u32, vgetq_lane_u32, vld1q_u8,
        vld1q_u32, vorrq_u32, vqtbl1q_u8, vreinterpretq_s32_u32, vreinterpretq_u8_u32,
        vreinterpretq_u32_u8, vshlq_n_u32, vshlq_u32, vshrq_n_u32, vst1q_u32, vsubq_u32,
    };
    const M: u32 = LS_SIZE as u32 - 1;
    let p = ls.as_ptr();
    // SAFETY (all blocks below): addresses are masked into the store; the vectors are locals.
    let q = |a: u32| unsafe { vld1q_u8(p.add((a & M & !15) as usize)) };
    let v = |w: [u32; 4]| -> uint32x4_t { unsafe { vld1q_u32(w.as_ptr()) } };
    // Table indices: byte k of a quadword lands in the low byte of each word lane; the other
    // bytes index past the table and read as zero.
    let hi = v([0xFFFF_FF00; 4]);
    let i70 = vreinterpretq_u8_u32(vorrq_u32(v([13, 1, 5, 9]), hi));
    let i50 = vreinterpretq_u8_u32(vorrq_u32(v([14, 2, 6, 10]), hi));
    let offs = v([0, 4, 8, 12]);
    let (c13, c11) = (v(c13), v(c11));
    let (seven, two, one, fifteen) = (
        vdupq_n_u32(7),
        vdupq_n_u32(2),
        vdupq_n_u32(1),
        vdupq_n_u32(15),
    );
    let zero = vdupq_n_u32(0);
    let mut acc = v(r8);
    for _ in 0..trips {
        let rec = ls.w(a9);
        a9 = a9.wrapping_add(4);
        let a70 = rec.wrapping_add(0x70) & M & !15;
        let q70 = q(a70);
        let q50 = q(rec.wrapping_add(0x50));
        // Word 0 of rotqbyi(q70, 10): bytes 10 to 13, read before the store as the trip does.
        let w54 = ls.w(a70 + 8) << 16 | ls.w(a70 + 12) >> 16;
        ls.set_w(vgetq_lane_u32::<0>(acc), rec);
        let at = ((c12 & w54) >> 3).wrapping_add(c117);
        let qb = q(at);
        let sh = vandq_u32(vreinterpretq_u32_u8(vqtbl1q_u8(q70, i70)), seven);
        let bit = vshlq_u32(c13, vreinterpretq_s32_u32(sh));
        let flag = vandq_u32(vreinterpretq_u32_u8(vqtbl1q_u8(q50, i50)), two);
        let ib = vorrq_u32(vandq_u32(vaddq_u32(vdupq_n_u32(at), offs), fifteen), hi);
        let b = vreinterpretq_u32_u8(vqtbl1q_u8(qb, vreinterpretq_u8_u32(ib)));
        let x = vorrq_u32(vandq_u32(b, bit), vorrq_u32(c11, flag));
        let step = vshlq_n_u32::<2>(veorq_u32(vshrq_n_u32::<31>(vsubq_u32(zero, x)), one));
        acc = vaddq_u32(acc, step);
    }
    let mut w = [0u32; 4];
    // SAFETY: four words.
    unsafe { vst1q_u32(w.as_mut_ptr(), acc) };
    w
}

/// The filter loop at 0xFC8, from its preheader (0xF58's end). False: preconditions not met,
/// nothing done; the lifted loop runs.
pub fn filter(ls: &mut Ls, r: &mut Regs) -> bool {
    let trips = r[103][0].wrapping_sub(r[10][0]);
    if trips == 0 || trips > MAX_TRIPS {
        return false;
    }
    let mut a9 = r[9][0];
    if a9 & 3 != 0 {
        return false;
    }
    let (c12, c13, c11, c117) = (r[12][0], r[13], r[11], r[117][0]);
    // r8 is the output pointer in word 0; its other words move too (by what the same steps
    // give from the other bytes of the quadwords read), and come out as the lifted loop's.
    let mut r8 = r[8];
    let fast = trips - 1;
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: every address is masked to a quadword inside the store.
        r8 = unsafe { filter_neon(ls, a9, fast, r8, c12, c13, c11, c117) };
        a9 = a9.wrapping_add(4 * fast);
    }
    #[cfg(not(target_arch = "aarch64"))]
    for _ in 0..fast {
        let rec = ls.w(a9);
        a9 = a9.wrapping_add(4);
        let q70 = ls.q(rec.wrapping_add(0x70)).0;
        let q50 = ls.q(rec.wrapping_add(0x50)).0;
        ls.set_w(r8[0], rec);
        // Word 0 of rotqbyi(q70, 10): bytes 10 to 13 (the instance index in 12 and 13).
        let w54 =
            qbyte(q70, 10) << 24 | qbyte(q70, 11) << 16 | qbyte(q70, 12) << 8 | qbyte(q70, 13);
        let at = ((c12 & w54) >> 3).wrapping_add(c117);
        let qb = ls.q(at).0;
        for w in 0..4u32 {
            let i = w as usize;
            let bit = c13[i]
                .checked_shl(qbyte(q70, (13 + 4 * w) & 15) & 7)
                .unwrap_or(0);
            let flag = qbyte(q50, (14 + 4 * w) & 15) & 2;
            let x = (qbyte(qb, at.wrapping_add(4 * w) & 15) & bit) | (c11[i] | flag);
            r8[i] = r8[i].wrapping_add(((0u32.wrapping_sub(x) >> 31) ^ 1) << 2);
        }
    }
    let _ = a9;
    r[10] = r[10].map(|x| x.wrapping_add(fast));
    r[9] = r[9].map(|x| x.wrapping_add(4 * fast));
    r[8] = r8;
    let mut sim = Sim { ls, r };
    sim.filter_trip();
    true
}

/// The references: the loops trip by trip as the lifted instructions.
pub fn list_reference(ls: &mut Ls, r: &mut Regs) {
    while !(Sim {
        ls: &mut *ls,
        r: &mut *r,
    })
    .list_trip()
    {}
}

pub fn filter_reference(ls: &mut Ls, r: &mut Regs) {
    while !(Sim {
        ls: &mut *ls,
        r: &mut *r,
    })
    .filter_trip()
    {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::spu_ops::{Rng, bytes, shufb_bytes as shufb, words};

    fn store(rng: &mut Rng) -> Box<[u8; LS_SIZE]> {
        let mut b = crate::replay::zeroed_ls();
        for x in b.as_chunks_mut::<4>().0 {
            *x = rng.next().to_le_bytes();
        }
        b
    }

    #[test]
    fn the_shortcuts_are_the_spu_ops() {
        let mut rng = Rng(77);
        for _ in 0..2000 {
            let (a, b, n) = (rng.regs()[0], rng.regs()[1], rng.next());
            assert_eq!(put(a, b, n), shufb(a, b, cwd(n)));
            let by = bytes(a);
            assert_eq!(
                rotqbyi(a, n),
                words(std::array::from_fn(|k| by[(k + n as usize) & 15]))
            );
        }
    }

    /// 200 rounds of `fast` and `reference` from the same state (even rounds set up as the job
    /// does, odd ones random, the trip counter in `counter`); both must leave the same store and
    /// registers. Returns how many rounds the kernel took.
    fn same(
        seed: u64,
        counter: usize,
        setup: impl Fn(&mut Rng, &mut Regs, bool),
        fast: fn(&mut Ls, &mut Regs) -> bool,
        reference: fn(&mut Ls, &mut Regs),
    ) -> u32 {
        let mut rng = Rng(seed);
        let mut ran = 0;
        for round in 0..200 {
            let real = round % 2 == 0;
            let mut a = store(&mut rng);
            let mut b = a.clone();
            let mut ra = rng.regs();
            let n = 1 + rng.next() % 40;
            ra[counter] = if real { [0; 4] } else { rng.regs()[0] };
            ra[103] = ra[counter].map(|x| x.wrapping_add(n));
            setup(&mut rng, &mut ra, real);
            let mut rb = ra;
            if !fast(&mut Ls::new(&mut a), &mut ra) {
                continue;
            }
            reference(&mut Ls::new(&mut b), &mut rb);
            assert!(a == b, "local store differs");
            for i in 0..128 {
                assert_eq!(ra[i], rb[i], "r{i} differs");
            }
            ran += 1;
        }
        ran
    }

    #[test]
    fn the_list_loop_matches_the_spu_code() {
        let setup = |rng: &mut Rng, r: &mut Regs, real| {
            if real {
                r[11] = [0x3_F000 + 48; 4];
                r[12] = [0xF000 + 4 * (rng.next() % 64); 4];
                r[13] = [0u32.wrapping_sub(0x3780); 4];
                r[15] = [0x1_1000; 4];
                r[16] = [0x3780; 4];
                r[17] = [128; 4];
            } else {
                r[12][0] &= !3;
            }
        };
        let ran = same(0x1234_5678_9ABC, 14, setup, list, list_reference);
        assert!(ran > 100, "the kernel declined too often: {ran}");
    }

    #[test]
    fn the_filter_loop_matches_the_spu_code() {
        let setup = |rng: &mut Rng, r: &mut Regs, real| {
            if real {
                let base = 0x3_F000 + 48;
                r[8] = [base; 4];
                r[9] = [base; 4];
                r[12] = [0xFFFF; 4];
                r[13] = [1; 4];
                r[11] = std::array::from_fn(|_| rng.next() & 1);
                r[117] = [0x3A80; 4];
            } else {
                r[9][0] &= !3;
            }
        };
        assert_eq!(
            same(0xFEED_F00D_1234, 10, setup, filter, filter_reference),
            200
        );
    }
}
