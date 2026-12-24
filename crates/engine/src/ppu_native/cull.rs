//! 005E79C4: the culling pass over a list of 32-byte bounding spheres (center x, y, z and
//! radius as words 0 to 3, a 16-bit index at +0x1A and a float at +0x1C). For each it
//! tests the sphere against the view's planes (four-wide, the vectors at r7 + 0x00 to
//! 0x70), its distance from a point (r8) against its radius plus the float at +0x1C, and
//! its index's bit in a bitfield (r6); it appends `sphere address | 1 when partly
//! outside` to the list at r5 for each sphere that passes, and returns how many it
//! appended.
//!
//! The lifted function's instructions in order, with the registers in host registers
//! instead of `ppu_context`: every register the lifted code writes ends with the value it
//! leaves there (the last sphere's, for the ones the loop sets).

use super::vmx::V;
use super::{Ctx, Mem};

/// `rlwinm`'s 64-bit result (the lift's `ppc_rlw64`, without insert).
#[inline(always)]
fn rlw(rs: u64, sh: u32, mb: u32, me: u32) -> u64 {
    let rw = u64::from((rs as u32).rotate_left(sh));
    let r = (rw << 32) | rw;
    let (x, y) = (mb + 32, me + 32);
    let m = if x <= y {
        (!0u64 >> x) & (!0u64 << (63 - y))
    } else {
        (!0u64 >> x) | (!0u64 << (63 - y))
    };
    r & m
}

/// A compare's CR field: LT 8, GT 4, EQ 2, and XER[SO] as bit 0.
#[inline(always)]
fn cmp_field(a: i64, b: i64, xer: u32) -> u32 {
    let c = if a < b {
        8
    } else if a > b {
        4
    } else {
        2
    };
    c | ((xer >> 31) & 1)
}

#[inline(always)]
fn set_field(cr: u32, shift: u32, v: u32) -> u32 {
    (cr & !(0xF << shift)) | (v << shift)
}

/// The quiet form of a double NaN (`ppu_fp_quiet`).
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

/// `fmadds` without negations (`ppu_fmadd_core(a, c, b, 0, 0)`): a * c + b, fused.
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

/// Round to single and back (`ppu_fp_single`).
#[inline(always)]
fn single(r: f64) -> f64 {
    f64::from(r as f32)
}

/// `lfs`.
#[inline(always)]
fn lfs<M: Mem>(m: &mut M, ea: u64) -> f64 {
    f64::from(f32::from_bits(m.r32(ea as u32)))
}

#[inline(always)]
fn ld<M: Mem>(m: &mut M, ea: u64) -> V {
    V::from_be(m.vld((ea & !0xF) as u32))
}

pub fn sphere_cull<M: Mem>(c: &mut Ctx, m: &mut M) {
    let g = c.gpr;
    let vscr = c.vscr;
    let xer = c.xer;
    let mut cr = c.cr;
    let (r1, r2, r5, r8) = (g[1], g[2], g[5], g[8]);
    let r7in = g[7];
    let v10 = ld(m, r7in);
    m.w64(r1.wrapping_sub(0x18) as u32, g[29]);
    m.w64(r1.wrapping_sub(0x10) as u32, g[30]);
    m.w64(r1.wrapping_sub(0x8) as u32, g[31]);
    let r30 = u64::from(m.r32(r2.wrapping_sub(0x50E0) as u32));
    let r31 = g[6];
    let v4 = ld(m, r7in.wrapping_add(0x10));
    let v3 = ld(m, r7in.wrapping_add(0x70));
    let r29 = u64::from(m.r32(r30.wrapping_sub(0x7FD4) as u32));
    cr = set_field(cr, 0, cmp_field(g[4] as i64, 0, xer));
    let v5 = ld(m, r7in.wrapping_add(0x20));
    let v8 = ld(m, r7in.wrapping_add(0x50));
    let v6 = ld(m, r7in.wrapping_add(0x30));
    let v7 = ld(m, r7in.wrapping_add(0x40));
    let v9 = ld(m, r7in.wrapping_add(0x60));
    let v2 = V::splat_i(0);
    let mut r0: u64;
    let mut r3 = g[3];
    let mut r4 = g[4].wrapping_add(1);
    let mut r6: u64 = 0;
    let mut r7 = r3.wrapping_add(0x1A);
    let (mut r9, mut r10, mut r11): (u64, u64, u64) = (0x40, 0x30, 0x20);
    let mut r12 = r5;
    let mut ctr = r4;
    if (cr >> 3) & 1 != 0 {
        r4 = 1;
        ctr = 1;
    }
    // What only the loop writes: kept from the last sphere, written back only if it ran.
    let mut f = c.fpr;
    let (mut v0, mut v1, mut v11, mut v12, mut v13) = (
        V::from_be(c.vr[0]),
        V::from_be(c.vr[1]),
        V::from_be(c.vr[11]),
        V::from_be(c.vr[12]),
        V::from_be(c.vr[13]),
    );
    let mut ran = false;
    loop {
        r0 = r6 & 3;
        ctr = ctr.wrapping_sub(1);
        if ctr == 0 {
            break;
        }
        ran = true;
        cr = set_field(cr, 28, cmp_field(r0 as i64, 0, xer));
        // r0 = r3 + 0x100 for the dcbt, a cache hint: overwritten below on every path.
        let s = ld(m, r3);
        r6 = r6.wrapping_add(1);
        f[13] = lfs(m, r3.wrapping_add(4));
        let w0 = s.splat_w::<0>();
        let idx = u64::from(m.r16(r7 as u32));
        f[12] = lfs(m, r8.wrapping_add(4));
        f[5] = single(fp_bin(f[12], f[13], f[12] - f[13]));
        let w1 = s.splat_w::<1>();
        f[8] = lfs(m, r3);
        r4 = rlw(idx, 29, 3, 31);
        let a1 = w0.madd(v6, v10, vscr);
        f[7] = lfs(m, r8);
        let a11 = w0.madd(v3, v7, vscr);
        f[4] = lfs(m, r7.wrapping_add(2));
        f[3] = single(fp_bin(f[7], f[8], f[7] - f[8]));
        let w2 = s.splat_w::<2>();
        f[9] = lfs(m, r3.wrapping_add(8));
        r10 = r31.wrapping_add(r4);
        f[10] = lfs(m, r3.wrapping_add(0xC));
        r0 = idx & 7;
        f[6] = lfs(m, r8.wrapping_add(8));
        f[2] = single(fp_bin(f[4], f[10], f[4] + f[10]));
        f[1] = single(fp_bin(f[6], f[9], f[6] - f[9]));
        let w3 = s.splat_w::<3>();
        r9 = r10 & 0xFFFF_FFFF;
        f[0] = single(fp_bin(f[5], f[5], f[5] * f[5]));
        r7 = r7.wrapping_add(0x20);
        r11 = u64::from(m.r8(r29.wrapping_add(r0) as u32));
        let b11 = w1.madd(a11, v8, vscr);
        r4 = u64::from(m.r8(r9 as u32));
        let b12 = w1.madd(a1, v4, vscr);
        v1 = v2.subfp(w3, vscr);
        r10 = r4 & r11;
        f[12] = single(fp_bin(f[2], f[2], f[2] * f[2]));
        r0 = 0u64.wrapping_sub(r10);
        r10 = 1;
        f[11] = single(fmadd(f[3], f[3], f[0]));
        r0 = rlw(r0, 1, 31, 31);
        v11 = w2.madd(b11, v9, vscr);
        v0 = w2.madd(b12, v5, vscr);
        f[13] = single(fmadd(f[1], f[1], f[11]));
        v0 = v0.minfp(v11, vscr);
        let fc = if f[13].is_nan() || f[12].is_nan() {
            1
        } else if f[13] < f[12] {
            8
        } else if f[13] > f[12] {
            4
        } else {
            2
        };
        cr = set_field(cr, 24, fc);
        v1 = v0.cmpge_fp(v1);
        cr = set_field(cr, 4, v1.cr6());
        r9 = rlw(u64::from(cr & 0xF0), 25, 31, 31);
        let ge = v0.cmpge_fp(w3);
        v0 = ge;
        cr = set_field(cr, 4, ge.cr6());
        r11 = r9 ^ 1;
        if (cr >> 27) & 1 != 0 {
            r10 = 0;
        }
        r4 = r0 | r10;
        r10 = rlw(u64::from(cr & 0xF0), 25, 31, 31);
        r9 = r10 ^ 1;
        r0 = r4 | r11;
        r9 |= r3;
        cr = set_field(cr, 4, cmp_field(i64::from(r0 as i32), 0, xer));
        r3 = r3.wrapping_add(0x20);
        if (cr >> 5) & 1 != 0 {
            m.w32(r12 as u32, r9 as u32);
            r12 = r12.wrapping_add(4);
        }
        v12 = b12;
        v13 = w3;
    }
    let r7 = r12.wrapping_sub(r5);
    // sraw r3, r7, 2: CA when a negative value loses one bits.
    let w = r7 as u32 as i32;
    let ca = u32::from(w < 0 && (w as u32 & 3) != 0);
    let r3 = i64::from(w >> 2) as u64;

    c.gpr[0] = r0;
    c.gpr[3] = r3;
    c.gpr[4] = r4;
    c.gpr[6] = r6;
    c.gpr[7] = r7;
    c.gpr[9] = r9;
    c.gpr[10] = r10;
    c.gpr[11] = r11;
    c.gpr[12] = r12;
    c.ctr = ctr;
    c.cr = cr;
    c.xer = (xer & !(1 << 29)) | (ca << 29);
    for (i, v) in [
        (2, v2),
        (3, v3),
        (4, v4),
        (5, v5),
        (6, v6),
        (7, v7),
        (8, v8),
        (9, v9),
        (10, v10),
    ] {
        c.vr[i] = v.to_be();
    }
    if ran {
        c.fpr = f;
        for (i, v) in [(0, v0), (1, v1), (11, v11), (12, v12), (13, v13)] {
            c.vr[i] = v.to_be();
        }
    }
}
