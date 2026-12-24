//! The game's four-wide float math library (its code at 0094A31C and up): natural log, exp
//! and pow on a vector of four floats, returned in v2. Animation and moby update call pow
//! (0094A51C: 006864EC, the moby update loop, among others), which calls log and exp.
//!
//! Each is its lifted function's instructions in order, on NEON registers instead of
//! `ppu_context` (see [`super::vmx`]), and leaves every register the lifted code writes
//! with the value the lifted code leaves there. Each reads its constants through the
//! game's table of pointers (r2 - 0x7110, then r30 - 0x7Fxx), as the lifted code does.

use super::vmx::V;
use super::{Ctx, Mem};

#[inline(always)]
fn vr(c: &Ctx, i: usize) -> V {
    V::from_be(c.vr[i])
}

#[inline(always)]
fn set(c: &mut Ctx, i: usize, v: V) {
    c.vr[i] = v.to_be();
}

/// `lvx` from the address in a 64-bit register.
#[inline(always)]
fn ld<M: Mem>(m: &mut M, ea: u64) -> V {
    V::from_be(m.vld((ea & !0xF) as u32))
}

/// A word of the constant table, zero-extended as `lwz` does.
#[inline(always)]
fn tw<M: Mem>(m: &mut M, r30: u64, off: i64) -> u64 {
    u64::from(m.r32(r30.wrapping_add(off as u64) as u32))
}

/// 0094A31C: v2 = ln(v2), four lanes (and the special cases: 0, negative, inf, NaN).
pub fn log4<M: Mem>(c: &mut Ctx, m: &mut M) {
    let x = vr(c, 2);
    let v = log4_v(c, m, x);
    set(c, 2, v);
}

/// [`log4`] on `x` in place of v2; every other register it writes is written to `c`.
#[inline(always)]
fn log4_v<M: Mem>(c: &mut Ctx, m: &mut M, x: V) -> V {
    let vscr = c.vscr;
    let r1 = c.gpr[1];
    m.w64(r1.wrapping_sub(0x10) as u32, c.gpr[30]);
    let v9 = x;
    let r30 = u64::from(m.r32(c.gpr[2].wrapping_sub(0x7110) as u32));
    let v15 = V::splat_i(-1);
    let v18 = V::splat_i(1);
    let v7 = v15.slw(v15);
    let r9 = tw(m, r30, -0x7FC0);
    let r10 = tw(m, r30, -0x7FB4);
    let r12 = tw(m, r30, -0x7FB0);
    let r7 = tw(m, r30, -0x7FAC);
    let r8 = tw(m, r30, -0x7FBC);
    let v6 = ld(m, r9);
    let v10 = ld(m, r10);
    let v5 = ld(m, r12);
    let v11 = x.sel(v10, v6);
    let v2 = x.and(v6);
    let v4 = ld(m, r7);
    let r3 = tw(m, r30, -0x7FB8);
    let v1 = ld(m, r8);
    let v12 = v11.addfp(v11, vscr);
    let r10 = tw(m, r30, -0x7F9C);
    let v8 = v5.cmpgt_fp(v11);
    let v5 = v5.xor(v5);
    let v17 = v2.srw(v1);
    let r6 = tw(m, r30, -0x7FA8);
    let v19 = ld(m, r3);
    let r5 = tw(m, r30, -0x7FA4);
    let v2 = ld(m, r10);
    let v3 = v17.add_w(v19);
    let r4 = tw(m, r30, -0x7FA0);
    let v10 = ld(m, r6);
    let v17 = v7.or(v6);
    let r11 = tw(m, r30, -0x7F98);
    let v6 = v9.cmpeq_w(v6);
    let v16 = ld(m, r5);
    let v0 = v3.sub_w(v18);
    let r9 = tw(m, r30, -0x7F94);
    let v15 = ld(m, r4);
    let v13 = v11.sel(v12, v8);
    let v19 = ld(m, r11);
    let v12 = v3.sel(v0, v8);
    let v3 = v9.cmpeq_fp(v5);
    let v18 = ld(m, r9);
    let v8 = v9.cmpeq_fp(v9);
    let v11 = v13.addfp(v4, vscr);
    let v13 = v13.subfp(v4, vscr);
    let v12 = v12.cfsx0();
    let v1 = v11.refp(vscr);
    let v0 = v11.nmsub(v4, v1, vscr);
    let v1 = v13.madd(v7, v1, vscr);
    let v4 = v13.madd(v12, v2, vscr);
    let v11 = v0.madd(v1, v1, vscr);
    let v12 = v11.cmpeq_fp(v11);
    let v12 = v1.sel(v11, v12);
    let v0 = v12.madd(v5, v12, vscr);
    let v7 = v0.madd(v16, v10, vscr);
    let v16 = v7.madd(v15, v0, vscr);
    let v10 = v16.madd(v13, v0, vscr);
    let v11 = v12.madd(v5, v10, vscr);
    let v7 = v11.madd(v5, v19, vscr);
    let v13 = v13.madd(v7, v18, vscr);
    let v1 = v4.addfp(v13, vscr);
    let v0 = v1.sel(v17, v3);
    let v2 = v0.sel(v9, v6);
    let v2 = v9.sel(v2, v8);

    c.gpr[3] = r3;
    c.gpr[4] = r4;
    c.gpr[5] = r5;
    c.gpr[6] = r6;
    c.gpr[7] = r7;
    c.gpr[8] = r8;
    c.gpr[9] = r9;
    c.gpr[10] = r10;
    c.gpr[11] = r11;
    c.gpr[12] = r12;
    for (i, v) in [
        (0, v0),
        (1, v1),
        (3, v3),
        (4, v4),
        (5, v5),
        (6, v6),
        (7, v7),
        (8, v8),
        (9, v9),
        (10, v10),
        (11, v11),
        (12, v12),
        (13, v13),
        (15, v15),
        (16, v16),
        (17, v17),
        (18, v18),
        (19, v19),
    ] {
        set(c, i, v);
    }
    v2
}

/// 0094A428: v2 = exp(v2), four lanes, with the overflow and underflow clamps.
pub fn exp4<M: Mem>(c: &mut Ctx, m: &mut M) {
    let x = vr(c, 2);
    let v = exp4_v(c, m, x);
    set(c, 2, v);
}

/// [`exp4`] on `x` in place of v2.
#[inline(always)]
fn exp4_v<M: Mem>(c: &mut Ctx, m: &mut M, x: V) -> V {
    let mut vscr = c.vscr;
    let r1 = c.gpr[1];
    m.w64(r1.wrapping_sub(0x10) as u32, c.gpr[30]);
    let r30 = u64::from(m.r32(c.gpr[2].wrapping_sub(0x7110) as u32));
    let v9 = V::splat_i(0);
    let r9 = tw(m, r30, -0x7F90);
    let r3 = tw(m, r30, -0x7F8C);
    let r7 = tw(m, r30, -0x7F88);
    let r10 = tw(m, r30, -0x7F70);
    let r11 = tw(m, r30, -0x7F64);
    let v10 = ld(m, r9);
    let v5 = ld(m, r3);
    let v6 = x.sraw(v10);
    let v17 = ld(m, r7);
    let r7 = tw(m, r30, -0x7F7C);
    let r9 = tw(m, r30, -0x7F78);
    let r8 = tw(m, r30, -0x7F74);
    let v4 = v5.andc(v6);
    let v18 = ld(m, r10);
    let v10 = ld(m, r11);
    let v13 = ld(m, r7);
    let v7 = ld(m, r9);
    let v3 = x.addfp(v4, vscr);
    let r12 = tw(m, r30, -0x7F60);
    let r11 = tw(m, r30, -0x7F84);
    let r10 = tw(m, r30, -0x7F80);
    let v12 = ld(m, r8);
    let r6 = tw(m, r30, -0x7F6C);
    let v19 = ld(m, r12);
    let v8 = ld(m, r11);
    let r5 = tw(m, r30, -0x7F5C);
    let r4 = tw(m, r30, -0x7F68);
    let v6 = ld(m, r6);
    let r3 = tw(m, r30, -0x7F58);
    let v11 = v3.ctsxs0(&mut vscr);
    let r8 = tw(m, r30, -0x7F54);
    let v5 = ld(m, r5);
    let v4 = ld(m, r4);
    let v3 = ld(m, r3);
    let v0 = v11.cfsx0();
    let v1 = v11.add_w(v13);
    let v13 = ld(m, r10);
    let v11 = x.cmpgt_fp(v8);
    let v8 = ld(m, r8);
    let v13 = v13.cmpgt_fp(x);
    let v1 = v1.slw(v7);
    let v0 = v0.subfp(x, vscr);
    let v7 = v0.madd(v9, v17, vscr);
    let v12 = v7.madd(v18, v12, vscr);
    let v2 = v7.madd(v19, v10, vscr);
    let v18 = v7.madd(v9, v7, vscr);
    let v17 = v7.madd(v6, v12, vscr);
    let v10 = v7.madd(v5, v2, vscr);
    let v5 = v18.madd(v9, v18, vscr);
    let v12 = v7.madd(v4, v17, vscr);
    let v6 = v7.madd(v3, v10, vscr);
    let v4 = v5.madd(v6, v12, vscr);
    let v0 = v4.madd(v9, v1, vscr);
    let v3 = v4.madd(v0, v1, vscr);
    let v2 = v3.sel(v8, v11);
    let v2 = v2.sel(v9, v13);

    c.vscr = vscr;
    c.gpr[3] = r3;
    c.gpr[4] = r4;
    c.gpr[5] = r5;
    c.gpr[6] = r6;
    c.gpr[7] = r7;
    c.gpr[8] = r8;
    c.gpr[9] = r9;
    c.gpr[10] = r10;
    c.gpr[11] = r11;
    c.gpr[12] = r12;
    for (i, v) in [
        (0, v0),
        (1, v1),
        (3, v3),
        (4, v4),
        (5, v5),
        (6, v6),
        (7, v7),
        (8, v8),
        (9, v9),
        (10, v10),
        (11, v11),
        (12, v12),
        (13, v13),
        (17, v17),
        (18, v18),
        (19, v19),
    ] {
        set(c, i, v);
    }
    v2
}

/// 0094A51C: v2 = pow(v2, v3), four lanes: exp(y * ln|x|), negated for a negative x and
/// an odd integer y, 1 for y = 0, with the lifted code's special cases. It saves v26..v31
/// and LR on its own stack frame and calls [`log4`] and [`exp4`] as the lifted code does.
pub fn pow4<M: Mem>(c: &mut Ctx, m: &mut M) {
    let mut vscr = c.vscr;
    let lr = c.lr;
    let r1o = c.gpr[1];
    let r1 = r1o.wrapping_sub(0xF0);
    m.w64(r1 as u32, r1o);
    let sp = |off: u64| (r1.wrapping_add(off) & !0xF) as u32;
    let (v2, v3) = (vr(c, 2), vr(c, 3));
    m.vst(sp(0x70), c.vr[26]);
    let v26 = V::splat_i(-1);
    m.vst(sp(0x80), c.vr[27]);
    m.vst(sp(0x90), c.vr[28]);
    let v1 = V::splat_i(1);
    m.vst(sp(0xA0), c.vr[29]);
    let v29 = v26.slw(v26);
    let v26 = v2;
    let v28 = v3;
    m.vst(sp(0xB0), c.vr[30]);
    let v30 = V::splat_i(0);
    let v0 = v3.andc(v29);
    m.vst(sp(0xC0), c.vr[31]);
    let v31 = v30.cmpeq_fp(v3);
    let v3 = v30.cmpgt_sw(v2);
    m.w64(r1.wrapping_add(0x100) as u32, lr);
    let v27 = v0.ctuxs0(&mut vscr);
    let v2 = v2.andc(v29);
    let v0 = v27.and(v1);
    let v27 = v0.cmpgt_uw(v30);
    let v27 = v3.and(v27);
    c.vscr = vscr;
    c.gpr[1] = r1;
    let v2 = log4_v(c, m, v2);
    let v31 = v2.sel(v28, v31);
    let v0 = v26.cmpgt_sw(v30);
    let v28 = v28.madd(v30, v31, c.vscr);
    let v1 = v31.cmpeq_fp(v30);
    let v30 = v1.and(v0);
    let v2 = v28.sel(v31, v30);
    let v31 = v31.cmpeq_fp(v31);
    let v2 = exp4_v(c, m, v2);
    let v29 = v29.or(v2);
    let r0 = m.r64(r1.wrapping_add(0x100) as u32);
    let v2 = v2.sel(v29, v27);
    let v27 = ld(m, r1.wrapping_add(0x80));
    let v28 = ld(m, r1.wrapping_add(0x90));
    let v2 = v26.sel(v2, v31);
    let v26 = ld(m, r1.wrapping_add(0x70));
    let v29 = ld(m, r1.wrapping_add(0xA0));
    let v30 = ld(m, r1.wrapping_add(0xB0));
    let v31 = ld(m, r1.wrapping_add(0xC0));

    c.gpr[0] = r0;
    c.lr = r0;
    c.gpr[3] = 0xC0;
    c.gpr[4] = 0xB0;
    c.gpr[5] = 0xA0;
    c.gpr[6] = 0x90;
    c.gpr[7] = 0x80;
    c.gpr[8] = 0x70;
    c.gpr[1] = r1.wrapping_add(0xF0);
    for (i, v) in [
        (2, v2),
        (26, v26),
        (27, v27),
        (28, v28),
        (29, v29),
        (30, v30),
        (31, v31),
    ] {
        set(c, i, v);
    }
}
