//! Small vector geometry leaves: a 4x4 matrix product (0062A410) and a bounding sphere
//! against a view's planes (00623E24). Each is its lifted function's instructions in order
//! on NEON registers, leaving every register the lifted code writes as it leaves it.

use super::vmx::V;
use super::{Ctx, Mem};

#[inline(always)]
fn ld<M: Mem>(m: &mut M, ea: u64) -> V {
    V::from_be(m.vld((ea & !0xF) as u32))
}

#[inline(always)]
fn st<M: Mem>(m: &mut M, ea: u64, v: V) {
    m.vst((ea & !0xF) as u32, v.to_be());
}

/// 0062A410: the 4x4 float matrix at r3 = the one at r4 times the one at r5 (rows of four
/// floats; each row of r4 picks rows of r5). Every input is read before the result is
/// stored, so r3 may be r4 or r5.
pub fn mat4_mul<M: Mem>(c: &mut Ctx, m: &mut M) {
    let vscr = c.vscr;
    let (r3, r4) = (c.gpr[3], c.gpr[4]);
    let r8 = r4.wrapping_add(0x30);
    let v11 = ld(m, r4);
    let r7 = r4.wrapping_add(0x10);
    let v1 = ld(m, c.gpr[5]);
    let r6 = r4.wrapping_add(0x20);
    let v9 = v11.splat_w::<0>();
    let v0 = V::splat_i(0);
    let v7 = v11.splat_w::<1>();
    let r5 = c.gpr[5] & 0xFFFF_FFFF;
    let v13 = ld(m, r8);
    let v12 = ld(m, r7);
    let v8 = v1.madd(v0, v9, vscr);
    let v4 = ld(m, r6);
    let v5 = v12.splat_w::<0>();
    let v3 = v4.splat_w::<0>();
    let r9 = r3 & 0xFFFF_FFFF;
    let v6 = v13.splat_w::<0>();
    let v9 = v13.splat_w::<1>();
    let v10 = v1.madd(v0, v6, vscr);
    let v6 = v1.madd(v0, v5, vscr);
    let v5 = v12.splat_w::<1>();
    let v1 = v1.madd(v0, v3, vscr);
    let v3 = v4.splat_w::<1>();
    let v0 = ld(m, r5.wrapping_add(0x10));
    let v7 = v0.madd(v8, v7, vscr);
    let v8 = v11.splat_w::<2>();
    let v11 = v11.splat_w::<3>();
    let v9 = v0.madd(v10, v9, vscr);
    let v10 = v13.splat_w::<2>();
    let v5 = v0.madd(v6, v5, vscr);
    let v6 = v12.splat_w::<2>();
    let v0 = v0.madd(v1, v3, vscr);
    let v3 = v4.splat_w::<2>();
    let v1 = ld(m, r5.wrapping_add(0x20));
    let v4 = v4.splat_w::<3>();
    let v8 = v1.madd(v7, v8, vscr);
    let v7 = v13.splat_w::<3>();
    let v10 = v1.madd(v9, v10, vscr);
    let v6 = v1.madd(v5, v6, vscr);
    let v5 = v12.splat_w::<3>();
    let v1 = v1.madd(v0, v3, vscr);
    let v3 = ld(m, r5.wrapping_add(0x30));
    let v11 = v3.madd(v8, v11, vscr);
    let v13 = v3.madd(v10, v7, vscr);
    let v12 = v3.madd(v6, v5, vscr);
    let v0 = v3.madd(v1, v4, vscr);
    st(m, r3, v11);
    st(m, r9.wrapping_add(0x30), v13);
    st(m, r9.wrapping_add(0x10), v12);
    st(m, r9.wrapping_add(0x20), v0);

    c.gpr[0] = 0x30;
    c.gpr[5] = r5;
    c.gpr[6] = r6;
    c.gpr[7] = r7;
    c.gpr[8] = r8;
    c.gpr[9] = r9;
    c.gpr[10] = 0x10;
    c.gpr[11] = 0x20;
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
    ] {
        c.vr[i] = v.to_be();
    }
}

/// 00623E24: whether the sphere at r4 (center x, y, z, radius) is inside every plane of the
/// view at r3 (its plane vectors at + 0x80 and + 0xC0, four planes each, x, y, z, d rows):
/// r3 = 1 when each plane's distance is at least -radius (CR6 from `vcmpgefp.`).
pub fn sphere_visible<M: Mem>(c: &mut Ctx, m: &mut M) {
    let vscr = c.vscr;
    let r3in = c.gpr[3];
    let r6 = r3in.wrapping_add(0xC0);
    let v7 = ld(m, c.gpr[4]);
    let r3 = r3in.wrapping_add(0x80);
    let r11 = r6 & 0xFFFF_FFFF;
    let v12 = v7.splat_w::<0>();
    let r10 = r3 & 0xFFFF_FFFF;
    let v9 = ld(m, r6);
    let v11 = ld(m, r3);
    let v0 = ld(m, r11.wrapping_add(0x30));
    let v10 = ld(m, r10.wrapping_add(0x30));
    let v8 = v12.madd(v0, v9, vscr);
    let v1 = ld(m, r10.wrapping_add(0x10));
    let v9 = v12.madd(v10, v11, vscr);
    let v11 = v7.splat_w::<1>();
    let v13 = ld(m, r11.wrapping_add(0x10));
    let v0 = v7.splat_w::<2>();
    let v10 = v7.splat_w::<3>();
    let v12 = ld(m, r11.wrapping_add(0x20));
    let v7 = ld(m, r10.wrapping_add(0x20));
    let v13 = v11.madd(v8, v13, vscr);
    let v11 = v11.madd(v9, v1, vscr);
    let v9 = V::splat_i(0);
    let v1 = v9.subfp(v10, vscr);
    let v12 = v0.madd(v13, v12, vscr);
    let v8 = v0.madd(v11, v7, vscr);
    let v0 = v8.minfp(v12, vscr);
    let v0 = v0.cmpge_fp(v1);
    let cr = (c.cr & !0xF0) | (v0.cr6() << 4);

    c.cr = cr;
    c.gpr[0] = 0x10;
    c.gpr[3] = u64::from((cr >> 7) & 1);
    c.gpr[5] = 0x30;
    c.gpr[6] = r6;
    c.gpr[9] = 0x20;
    c.gpr[10] = r10;
    c.gpr[11] = r11;
    for (i, v) in [
        (0, v0),
        (1, v1),
        (7, v7),
        (8, v8),
        (9, v9),
        (10, v10),
        (11, v11),
        (12, v12),
        (13, v13),
    ] {
        c.vr[i] = v.to_be();
    }
}
