//! 0055ABFC (1.00 0055A35C): builds one B9B580 collision command and queues it. From the
//! two points at r5 and r6 it makes the query's start and its direction (scaled to a
//! length cap from the constant pool when longer), takes the next slot of the world's
//! static (r4 = 0) or dynamic ring (a free-slot count at +0x8 or +0xC of the ring state),
//! optionally a result record (the stack word at +0x1FC), packs the command's flags word
//! and hands everything to the record writer 005552C4 ([`super::cmdrec::cmd_record`],
//! called directly). It then advances the ring's head with `lwarx`/`stwcx.` and stores the
//! command's flags word at r3; with no free slot it stores 2 there instead.
//!
//! The lifted function and its small callees (00636C10, which does nothing, the three-float
//! copy 0063FE40, the vector difference 0063868C and sum 0063850C, the squared length
//! 006372E4 and the length clamp 0063D810), instruction by instruction with the registers in
//! arrays: every register ends with the value the lifted code leaves there.

// The transcription keeps the lifted code's register writes, some of which the lifted code
// itself overwrites before reading.
#![allow(unused_assignments)]

use super::cmdrec::cmd_record;
use super::{Ctx, Mem};
use std::sync::atomic::{AtomicU64, Ordering, fence};

/// The context's `lwarx` reservation address as an atomic. `ppu_stwcx32` reads it back through
/// the thread's active context, not through `c`, and other threads' stores break it, so a plain
/// write through `&mut Ctx` (which the compiler may assume nothing else reads) could be dropped
/// as dead before the call and leave `stwcx.` failing for good.
#[inline(always)]
fn reservation(c: &mut Ctx) -> &AtomicU64 {
    // SAFETY: `reserve_addr` is an 8-byte-aligned u64 inside the live context (offset 1208,
    // checked in ppu_native/mod.rs), and the runtime's breakers access it atomically too.
    unsafe { AtomicU64::from_ptr(&raw mut c.reserve_addr) }
}

#[inline(always)]
fn low(x: u64) -> u64 {
    x & 0xFFFF_FFFF
}

/// `rlwinm` in 64-bit mode (the lift's `ppc_rlw64`, no insert).
#[inline(always)]
fn rlw(rs: u64, sh: u32, mb: u32, me: u32) -> u64 {
    let rw = u64::from((rs as u32).rotate_left(sh & 31));
    let r = (rw << 32) | rw;
    let (x, y) = (mb + 32, me + 32);
    let m = if x <= y {
        (!0u64 >> x) & (!0u64 << (63 - y))
    } else {
        (!0u64 >> x) | (!0u64 << (63 - y))
    };
    r & m
}

/// `cmpwi`/`cmpw`'s CR field: LT 8, GT 4, EQ 2, and XER[SO] as bit 0.
#[inline(always)]
fn cmpw(a: u64, b: i64, xer: u32) -> u32 {
    let a = i64::from(a as i32);
    (if a < b {
        8
    } else if a > b {
        4
    } else {
        2
    }) | ((xer >> 31) & 1)
}

/// `fcmpu`'s CR field: unordered 1, LT 8, GT 4, EQ 2.
#[inline(always)]
fn fcmpu(a: f64, b: f64) -> u32 {
    if a.is_nan() || b.is_nan() {
        1
    } else if a < b {
        8
    } else if a > b {
        4
    } else {
        2
    }
}

#[inline(always)]
fn set_field(cr: u32, shift: u32, v: u32) -> u32 {
    (cr & !(0xF << shift)) | (v << shift)
}

#[inline(always)]
fn quiet(x: f64) -> f64 {
    f64::from_bits(x.to_bits() | 0x0008_0000_0000_0000)
}

/// A two-operand FP result with the PPU's NaN rules (`ppu_fp_bin`).
#[inline(always)]
fn fp_bin(a: f64, b: f64, r: f64) -> f64 {
    if !r.is_nan() {
        r
    } else if a.is_nan() {
        quiet(a)
    } else if b.is_nan() {
        quiet(b)
    } else {
        f64::from_bits(0x7FF8_0000_0000_0000)
    }
}

/// `ppu_fmadd_core(a, c, b, 0, 0)`: a * c + b, fused.
#[inline(always)]
fn fmadd(a: f64, c: f64, b: f64) -> f64 {
    let r = a.mul_add(c, b);
    if !r.is_nan() {
        r
    } else if a.is_nan() {
        quiet(a)
    } else if b.is_nan() {
        quiet(b)
    } else if c.is_nan() {
        quiet(c)
    } else {
        f64::from_bits(0x7FF8_0000_0000_0000)
    }
}

#[inline(always)]
fn single(r: f64) -> f64 {
    f64::from(r as f32)
}

#[inline(always)]
fn lfs<M: Mem>(m: &mut M, ea: u64) -> f64 {
    f64::from(f32::from_bits(m.r32(ea as u32)))
}

#[inline(always)]
fn stfs<M: Mem>(m: &mut M, ea: u64, v: f64) {
    m.w32(ea as u32, (v as f32).to_bits());
}

/// `subfc rd, ra, imm`-style borrow: imm - a, CA when no borrow (unsigned).
#[inline(always)]
fn subfc(b: u64, a: u64, xer: &mut u32) -> u64 {
    *xer = (*xer & !(1 << 29)) | (u32::from(b >= a) << 29);
    b.wrapping_sub(a)
}

/// `srawi rd, rs, 31`: the word's sign spread; CA when negative with any bit shifted out.
#[inline(always)]
fn sraw31(rs: u64, xer: &mut u32) -> u64 {
    let w = rs as u32 as i32;
    let ca = w < 0 && (w as u32 & 0x7FFF_FFFF) != 0;
    *xer = (*xer & !(1 << 29)) | (u32::from(ca) << 29);
    i64::from(w >> 31) as u64
}

/// `sradi rd, rs, 63`, with CA as `sraw31`.
#[inline(always)]
fn srad63(rs: u64, xer: &mut u32) -> u64 {
    let ca = (rs as i64) < 0 && (rs & 0x7FFF_FFFF_FFFF_FFFF) != 0;
    *xer = (*xer & !(1 << 29)) | (u32::from(ca) << 29);
    ((rs as i64) >> 63) as u64
}

/// 0063FE40: copies three floats from r4 to r3 (through f0, f13 and f12).
#[inline(always)]
fn copy3<M: Mem>(m: &mut M, r: &[u64; 32], f: &mut [f64; 32]) {
    f[0] = lfs(m, r[4].wrapping_add(8));
    f[13] = lfs(m, r[4]);
    f[12] = lfs(m, r[4].wrapping_add(4));
    stfs(m, r[3].wrapping_add(8), f[0]);
    stfs(m, r[3], f[13]);
    stfs(m, r[3].wrapping_add(4), f[12]);
}

/// 0063868C (`sub`) and 0063850C (`add`): r3 = r4 op r5, three floats.
#[inline(always)]
fn vec_op<M: Mem>(m: &mut M, r: &[u64; 32], f: &mut [f64; 32], add: bool) {
    let op = |a: f64, b: f64| fp_bin(a, b, if add { a + b } else { a - b });
    f[1] = lfs(m, r[4]);
    f[9] = lfs(m, r[5]);
    f[3] = lfs(m, r[4].wrapping_add(4));
    f[11] = single(op(f[1], f[9]));
    f[10] = lfs(m, r[5].wrapping_add(4));
    f[2] = lfs(m, r[4].wrapping_add(8));
    f[13] = single(op(f[3], f[10]));
    f[12] = lfs(m, r[5].wrapping_add(8));
    f[0] = single(op(f[2], f[12]));
    stfs(m, r[3], f[11]);
    stfs(m, r[3].wrapping_add(4), f[13]);
    stfs(m, r[3].wrapping_add(8), f[0]);
}

pub fn build_cmd<M: Mem>(c: &mut Ctx, m: &mut M) {
    let cs = c.gpr;
    let mut r = c.gpr;
    let mut f = c.fpr;
    let mut cr = c.cr;
    let mut xer = c.xer;

    let sp0 = r[1];
    r[1] = sp0.wrapping_sub(0x180);
    m.w64(r[1] as u32, sp0);
    let sp = |r1: u64, off: u64| r1.wrapping_add(off) as u32;
    let r1 = r[1];
    r[11] = c.lr;
    r[7] = r1.wrapping_add(0xE0);
    m.w64(sp(r1, 0x170), f[30].to_bits());
    m.w64(sp(r1, 0x138), r[25]);
    r[25] = low(r[7]);
    m.w64(sp(r1, 0x178), f[31].to_bits());
    m.w64(sp(r1, 0x128), r[23]);
    f[31] = f[1];
    m.w64(sp(r1, 0x160), r[30]);
    r[23] = low(r[3]);
    r[30] = u64::from(m.r32(r[2].wrapping_sub(0x51D4) as u32));
    r[3] = r[25];
    m.w64(sp(r1, 0x190), r[11]);
    m.w64(sp(r1, 0x110), r[20]);
    m.w64(sp(r1, 0x118), r[21]);
    m.w64(sp(r1, 0x120), r[22]);
    r[21] = r[10];
    r[20] = u64::from(m.r32(sp(r1, 0x1F4)));
    r[22] = r[9];
    m.w64(sp(r1, 0x130), r[24]);
    m.w64(sp(r1, 0x140), r[26]);
    m.w64(sp(r1, 0x148), r[27]);
    m.w64(sp(r1, 0x150), r[28]);
    r[27] = r[8];
    r[24] = u64::from(m.r32(sp(r1, 0x1FC)));
    r[28] = r[6];
    m.w64(sp(r1, 0x158), r[29]);
    m.w64(sp(r1, 0x168), r[31]);
    r[29] = r[5];
    r[31] = r[4];
    // 00636C10 (nothing), twice.
    r[3] = r1.wrapping_add(0xF0);
    r[26] = low(r[3]);
    r[3] = r[26];
    r[4] = low(r[29]);
    r[3] = r[25];
    copy3(m, &r, &mut f);
    r[4] = low(r[28]);
    r[3] = r[26];
    copy3(m, &r, &mut f);
    r[0] = r1.wrapping_add(0x100);
    r[29] = low(r[0]);
    r[3] = r[29];
    r[4] = r[26];
    r[5] = r[25];
    vec_op(m, &r, &mut f, false);
    // 006372E4: the squared length of r3's vector.
    r[3] = r[29];
    f[3] = lfs(m, r[3].wrapping_add(4));
    f[0] = single(fp_bin(f[3], f[3], f[3] * f[3]));
    f[2] = lfs(m, r[3]);
    f[13] = lfs(m, r[3].wrapping_add(8));
    f[1] = single(fmadd(f[2], f[2], f[0]));
    f[1] = single(fmadd(f[13], f[13], f[1]));

    f[0] = lfs(m, r[30].wrapping_sub(0x7F88));
    cr = set_field(cr, 0, fcmpu(f[1], f[0]));
    f[30] = f[1];
    if (cr >> 2) & 1 != 0 {
        r[3] = r[29];
        f[1] = lfs(m, r[30].wrapping_sub(0x7F80));
        r[4] = r[29];
        // 0063D810: r3 = r4 scaled to length at most f1.
        f[2] = lfs(m, r[4].wrapping_add(4));
        f[9] = single(fp_bin(f[2], f[2], f[2] * f[2]));
        f[3] = lfs(m, r[4]);
        m.w64(r1.wrapping_sub(0x10) as u32, r[30]);
        let r30 = u64::from(m.r32(r[2].wrapping_sub(0x5058) as u32));
        f[4] = lfs(m, r[4].wrapping_add(8));
        f[11] = lfs(m, r30.wrapping_sub(0x8000));
        f[8] = single(fmadd(f[3], f[3], f[9]));
        f[7] = single(fmadd(f[4], f[4], f[8]));
        f[6] = f[7].sqrt();
        f[1] = single(fp_bin(f[1], f[6], f[1] / f[6]));
        f[5] = fp_bin(f[1], f[11], f[1] - f[11]);
        f[0] = if f[5] >= 0.0 { f[11] } else { f[1] };
        f[13] = single(fp_bin(f[4], f[0], f[4] * f[0]));
        f[12] = single(fp_bin(f[3], f[0], f[3] * f[0]));
        f[10] = single(fp_bin(f[2], f[0], f[2] * f[0]));
        stfs(m, r[3].wrapping_add(8), f[13]);
        stfs(m, r[3], f[12]);
        stfs(m, r[3].wrapping_add(4), f[10]);
        r[3] = r[26];
        r[4] = r[25];
        r[5] = r[29];
        vec_op(m, &r, &mut f, true);
    }
    // loc_0055AD20.
    cr = set_field(cr, 28, cmpw(r[31], 0, xer));
    f[1] = lfs(m, r[30].wrapping_sub(0x7F78));
    r[8] = u64::from(m.r32(r[30].wrapping_sub(0x7FF8) as u32));
    f[13] = fp_bin(f[31], f[1], f[31] - f[1]);
    r[0] = u64::from(m.r32(r[30].wrapping_sub(0x7FFC) as u32));
    f[1] = if f[13] >= 0.0 { f[1] } else { f[31] };
    if (cr >> 29) & 1 != 0 {
        r[5] = u64::from(m.r32(r[8].wrapping_add(4) as u32));
        r[4] = u64::from(m.r32(r[8] as u32));
        r[10] = rlw(r[5], 2, 0, 29);
        r[5] = u64::from(m.r32(r[8].wrapping_add(8) as u32));
        r[11] = i64::from(r[10] as i32) as u64;
        r[7] = r[11].wrapping_add(r[0]);
        r[4] = u64::from(m.r32(r[4].wrapping_add(0x14) as u32));
        r[3] = u64::from(m.r32(r[7].wrapping_add(4) as u32));
        r[29] = r[4].wrapping_sub(r[3]);
        r[28] = rlw(r[29], 0, 21, 31);
        r[0] = subfc(0x800, r[28], &mut xer);
        r[26] = sraw31(r[0], &mut xer);
        r[9] = r[0] & !r[26];
        r[12] = subfc(1, r[9], &mut xer);
        r[25] = sraw31(r[12], &mut xer);
        r[6] = r[12] & r[25];
        r[0] = r[9].wrapping_add(r[6]);
        r[10] = r[5].wrapping_add(r[0]);
        m.w32(r[8].wrapping_add(8) as u32, r[10] as u32);
    } else {
        r[12] = u64::from(m.r32(r[8].wrapping_add(4) as u32));
        r[4] = u64::from(m.r32(r[8] as u32));
        r[6] = rlw(r[12], 2, 0, 29);
        r[12] = u64::from(m.r32(r[8].wrapping_add(0xC) as u32));
        r[5] = i64::from(r[6] as i32) as u64;
        r[10] = r[5].wrapping_add(r[0]);
        r[4] = u64::from(m.r32(r[4].wrapping_add(0x1C) as u32));
        r[11] = u64::from(m.r32(r[10].wrapping_add(0xC) as u32));
        r[7] = r[4].wrapping_sub(r[11]);
        r[3] = rlw(r[7], 0, 22, 31);
        r[29] = subfc(0x400, r[3], &mut xer);
        r[28] = sraw31(r[29], &mut xer);
        r[9] = r[29] & !r[28];
        r[26] = subfc(1, r[9], &mut xer);
        r[0] = sraw31(r[26], &mut xer);
        r[25] = r[26] & r[0];
        r[0] = r[9].wrapping_add(r[25]);
        r[6] = r[12].wrapping_add(r[0]);
        m.w32(r[8].wrapping_add(0xC) as u32, r[6] as u32);
    }
    // loc_0055ADD8.
    r[25] = u64::from(m.r32(r[30].wrapping_sub(0x7FFC) as u32));
    cr = set_field(cr, 24, cmpw(r[0], 0, xer));
    r[8] = u64::from(m.r32(r[30].wrapping_sub(0x7FF8) as u32));
    r[5] = u64::from(m.r32(r[25] as u32));
    r[7] = u64::from(m.r32(r[8].wrapping_add(4) as u32));
    if (cr >> 25) & 1 != 0 {
        // No free slot.
        r[20] = 2;
        m.w32(r[23] as u32, 2);
    } else {
        cr = set_field(cr, 4, cmpw(r[24], 0, xer));
        r[12] = 0;
        r[25] = 0;
        if (cr >> 5) & 1 == 0 {
            r[25] = u64::from(m.r32(r[30].wrapping_sub(0x8000) as u32));
            r[9] = low(r[31]);
            r[10] = rlw(r[4], 4, 0, 27);
            r[26] = 0u64.wrapping_sub(r[9]);
            r[28] = low(r[24]);
            r[8] = r[9] | r[26];
            r[12] = u64::from(m.r32(r[25].wrapping_add(0xC8) as u32));
            r[9] = 0;
            r[11] = u64::from(m.r32(r[25].wrapping_add(0xB8) as u32));
            r[6] = srad63(r[8], &mut xer);
            r[26] = 0x270F;
            r[3] = r[11].wrapping_sub(r[12]);
            r[29] = r[10].wrapping_add(r[11]);
            r[0] = r[3] & r[6];
            r[12] = 3;
            r[25] = r[29].wrapping_sub(r[0]);
            r[24] = low(r[25]);
            m.w32(r[28] as u32, r[25] as u32);
            m.w32(r[24].wrapping_add(4) as u32, r[26] as u32);
            m.w32(r[24].wrapping_add(8) as u32, r[9] as u32);
            m.w32(r[24] as u32, r[9] as u32);
        }
        // loc_0055AE60.
        f[2] = lfs(m, r[30].wrapping_sub(0x7F90));
        r[6] = 1;
        cr = set_field(cr, 0, fcmpu(f[30], f[2]));
        if (cr >> 3) & 1 == 0 {
            r[6] = 0;
        }
        // loc_0055AE74: the flags word and the writer's arguments.
        r[11] = u64::from(m.r32(r[30].wrapping_sub(0x8000) as u32));
        r[3] = low(r[31]);
        r[10] = rlw(r[4], 7, 0, 24);
        r[8] = 0u64.wrapping_sub(r[3]);
        r[24] = rlw(r[27], 0, 8, 8);
        r[29] = r[3] | r[8];
        r[28] = u64::from(m.r32(r[11].wrapping_add(0xBC) as u32));
        r[9] = u64::from(m.r32(r[11].wrapping_add(0xCC) as u32));
        r[0] = srad63(r[29], &mut xer);
        r[11] = low(r[20]);
        r[26] = r[28].wrapping_sub(r[9]);
        r[29] = r[10].wrapping_add(r[28]);
        r[8] = r[26] & r[0];
        r[28] = 0u64.wrapping_sub(r[11]);
        r[8] = r[29].wrapping_sub(r[8]);
        r[10] = low(r[24]);
        r[0] = srad63(r[28], &mut xer);
        r[9] = r[8].wrapping_sub(r[20]);
        r[26] = 0u64.wrapping_sub(r[10]);
        r[20] = r[9] & r[0];
        r[28] = 0u64.wrapping_sub(r[6]);
        r[11] = srad63(r[26], &mut xer);
        r[24] = rlw(r[7], 30, 0, 1);
        r[29] = r[8].wrapping_sub(r[20]);
        r[7] = r[5] | r[24];
        r[10] = rlw(r[11], 0, 9, 9);
        r[5] = !r[28];
        r[9] = rlw(r[31], 31, 0, 0);
        r[26] = 0x40_0000;
        r[29] = low(r[29]);
        r[11] = r[7] | r[9];
        r[8] = rlw(r[5], 0, 30, 31);
        r[9] = r[26].wrapping_sub(r[10]);
        r[26] = u64::from(m.r8(sp(r1, 0x207)));
        r[20] = rlw(r[28], 0, 29, 29);
        r[0] = rlw(r[5], 0, 30, 30);
        r[6] = rlw(r[28], 0, 31, 31);
        r[24] = rlw(r[4], 19, 0, 12);
        r[7] = r[0] | r[6];
        r[10] = r[8] | r[20];
        r[5] = r[27] | r[9];
        r[24] |= r[11];
        r[27] = low(r[22]);
        r[6] = r[12] & 3;
        r[22] = 0;
        r[12] = 0;
        r[28] = u64::MAX;
        m.w32(r[29].wrapping_add(0x50) as u32, 0);
        m.w32(r[29].wrapping_add(0x54) as u32, 0);
        r[8] = r[10] & 7;
        r[20] = low(r[28]);
        r[11] = low(r[25]);
        r[9] = low(r[5]);
        r[10] = low(r[21]);
        m.w64(sp(r1, 0x70), r[27]);
        r[21] = 0;
        r[0] = 0x80;
        r[4] = low(r[4]);
        r[7] &= 3;
        r[5] = r[24];
        r[27] = r1.wrapping_add(0xE0);
        r[22] = r1.wrapping_add(0xF0);
        m.w64(sp(r1, 0x78), r[26]);
        m.w64(sp(r1, 0x80), r[11]);
        m.w64(sp(r1, 0x88), r[29]);
        m.w64(sp(r1, 0x90), r[0]);
        m.w64(sp(r1, 0xA0), r[20]);
        m.w64(sp(r1, 0xA8), r[27]);
        m.w64(sp(r1, 0xB0), r[22]);
        m.w64(sp(r1, 0xD0), r[21]);
        m.w64(sp(r1, 0x98), r[20]);
        m.w64(sp(r1, 0xC0), r[21]);
        m.w64(sp(r1, 0xC8), r[21]);

        // 005552C4 on the same context, as the lifted call makes it.
        c.gpr = r;
        c.fpr = f;
        c.cr = cr;
        c.xer = xer;
        c.lr = 0x0055_AF9C;
        cmd_record(c, m);
        r = c.gpr;
        f = c.fpr;
        cr = c.cr;
        xer = c.xer;

        cr = set_field(cr, 28, cmpw(r[31], 0, xer));
        r[8] = u64::from(m.r32(r[30].wrapping_sub(0x7FF8) as u32));
        if (cr >> 29) & 1 != 0 {
            r[25] = u64::from(m.r32(r[8] as u32));
            r[3] = low(r[25]);
            r[11] = r[25].wrapping_add(0x14);
            r[4] = u64::from(m.r32(r[3].wrapping_add(0x14) as u32));
            r[31] = r[4].wrapping_add(1);
            r[9] = rlw(r[31], 0, 21, 31);
        } else {
            r[22] = u64::from(m.r32(r[8] as u32));
            r[12] = low(r[22]);
            r[11] = r[22].wrapping_add(0x1C);
            r[27] = u64::from(m.r32(r[12].wrapping_add(0x1C) as u32));
            r[21] = r[27].wrapping_add(1);
            r[9] = rlw(r[21], 0, 22, 31);
        }
        // lwsync, then the head's new value with lwarx / stwcx.
        fence(Ordering::AcqRel);
        loop {
            let ea = r[11] as u32;
            m.lwarx_mark(ea);
            reservation(c).store(u64::from(ea), Ordering::Relaxed);
            fence(Ordering::SeqCst);
            r[0] = u64::from(m.r32(ea));
            c.reserve_value = r[0];
            let ok = m.stwcx32(ea, r[0] as u32, r[9] as u32);
            cr = set_field(cr, 28, (if ok { 2 } else { 0 }) | ((xer >> 31) & 1));
            reservation(c).store(0, Ordering::Relaxed);
            if ok {
                break;
            }
        }
        m.w32(r[23] as u32, r[24] as u32);
    }
    // loc_0055AFF0.
    r[3] = r[23];
    c.lr = m.r64(sp(r1, 0x190));
    r[20..32].copy_from_slice(&cs[20..32]);
    f[30] = f64::from_bits(m.r64(sp(r1, 0x170)));
    f[31] = f64::from_bits(m.r64(sp(r1, 0x178)));
    r[1] = r1.wrapping_add(0x180);
    c.gpr = r;
    c.fpr = f;
    c.cr = cr;
    c.xer = xer;
}
