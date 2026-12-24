//! 005552C4 (1.00 00554A24): writes one 160-byte B9B580 collision command into its ring
//! slot (index r4, stride 0xA0 from the world's command pool at +0xB0), with its exclusion
//! bitmap (128 bytes, the slot's own at +0xB4) built first: unless the selector in r7 is
//! 0xFFFF, the pending bitmap (r2 table -0x7FB0) ORed with the always-excluded one (-0x7FAC)
//! goes into the slot and the pending one is cleared, then the per-type bitmap (-0x7FA4,
//! 128 bytes per type byte at -0x7FA8) is ORed in. The command's fields come from the
//! registers and the caller's stack arguments; its geometry vectors are copied by the
//! three-float helper 0063FE40, inlined here.
//!
//! The lifted function's instructions in order with the registers in host registers: every
//! register it writes ends with the value it leaves there. The one difference is where the
//! command's bytes go: the lifted code makes about 40 scalar stores into the slot, and the
//! slot's lines are usually ones an SPU lane holds a reservation on, so each store takes
//! the runtime's lock-line lock and notifies the lanes. Here the command is built in host
//! memory and written in a few blocks ([`Mem::wblock`]: the +0x10 quad on its own, the rest
//! a block per 128-byte line): the same bytes end up in guest memory, with a handful of
//! notices instead of one per store. Nothing reads the slot
//! while it's being written: the command is published to the job only after this returns.

// The transcription keeps the lifted code's register writes, some of which the lifted code
// itself overwrites before reading.
#![allow(unused_assignments)]

use super::{Ctx, Mem};

#[inline(always)]
fn cmpw(a: u64, b: i64, so: u32) -> u32 {
    let a = i64::from(a as i32);
    (if a < b {
        8
    } else if a > b {
        4
    } else {
        2
    }) | so
}

#[inline(always)]
fn set_field(cr: u32, shift: u32, v: u32) -> u32 {
    (cr & !(0xF << shift)) | (v << shift)
}

/// `rlwinm` in 64-bit mode (ppu_lifter.py `ppc_rlw64`, no insert).
#[inline(always)]
fn rlw64(rs: u64, sh: u32, mb: u32, me: u32) -> u64 {
    let w = rs as u32;
    let rw = w.rotate_left(sh & 31);
    let r = (u64::from(rw) << 32) | u64::from(rw);
    let (x, y) = (mb + 32, me + 32);
    let m = if x <= y {
        (!0u64 >> x) & (!0u64 << (63 - y))
    } else {
        (!0u64 >> x) | (!0u64 << (63 - y))
    };
    r & m
}

/// `rldicl` (ppu_lifter.py `ppc_rldicl`).
#[inline(always)]
fn rldicl(rs: u64, sh: u32, mb: u32) -> u64 {
    rs.rotate_left(sh) & (!0u64 >> mb)
}

/// A guest word read as a single and widened, as `lfs` does.
#[inline(always)]
fn lfs<M: Mem>(m: &mut M, ea: u64) -> f64 {
    f64::from(f32::from_bits(m.r32(ea as u32)))
}

/// A double rounded to single and its bits, as `stfs` does.
#[inline(always)]
fn stfs(v: f64) -> u32 {
    (v as f32).to_bits()
}

/// The PPU's two-operand NaN rules (ppu_lifter.py `ppu_fp_bin`).
#[inline(always)]
fn fp_bin(a: f64, b: f64, r: f64) -> f64 {
    const QUIET: u64 = 1 << 51;
    if !r.is_nan() {
        r
    } else if a.is_nan() {
        f64::from_bits(a.to_bits() | QUIET)
    } else if b.is_nan() {
        f64::from_bits(b.to_bits() | QUIET)
    } else {
        f64::from_bits(0x7FF8_0000_0000_0000)
    }
}

#[inline(always)]
fn or16(a: [u8; 16], b: [u8; 16]) -> [u8; 16] {
    std::array::from_fn(|i| a[i] | b[i])
}

/// The command being built: its bytes, by offset in the slot.
struct Rec([u8; 0xA0]);

impl Rec {
    fn b(&mut self, off: usize, v: u64) {
        self.0[off] = v as u8;
    }
    fn h(&mut self, off: usize, v: u64) {
        self.0[off..off + 2].copy_from_slice(&(v as u16).to_be_bytes());
    }
    fn w(&mut self, off: usize, v: u64) {
        self.0[off..off + 4].copy_from_slice(&(v as u32).to_be_bytes());
    }
}

pub fn cmd_record<M: Mem>(c: &mut Ctx, m: &mut M) {
    let so = (c.xer >> 31) & 1;
    let g = c.gpr;
    let (cs24, cs25, cs26, cs27, cs28, cs29, cs30, cs31) =
        (g[24], g[25], g[26], g[27], g[28], g[29], g[30], g[31]);
    let (mut r1, r2, mut r3, mut r4, mut r5, mut r6) = (g[1], g[2], g[3], g[4], g[5], g[6]);
    let (mut r7, mut r8, mut r9, mut r10) = (g[7], g[8], g[9], g[10]);
    let (mut r0, mut r11, mut r12);
    let (mut r24, mut r25, mut r26, mut r27, mut r28, mut r29, mut r30, mut r31) =
        (g[24], g[25], g[26], g[27], g[28], g[29], g[30], g[31]);
    let mut cr = c.cr;
    let mut ctr = c.ctr;
    let (mut v0, mut v1, mut v13) = (c.vr[0], c.vr[1], c.vr[13]);

    m.w64(r1.wrapping_sub(0xB0) as u32, r1);
    r1 = r1.wrapping_sub(0xB0);
    let sp = |off: u64| r1.wrapping_add(off) as u32;
    r0 = c.lr;
    r12 = 0u64.wrapping_sub(r3);
    m.w64(sp(0xA0), r30);
    r30 = u64::from(m.r32(r2.wrapping_sub(0x51D4) as u32));
    m.w64(sp(0xC0), r0);
    r0 = r12 | r3;
    m.w64(sp(0x98), r29);
    // srad r29, r0, 63: CA when negative with any one bits below the sign.
    let ca = u32::from((r0 as i64) < 0 && (r0 & 0x7FFF_FFFF_FFFF_FFFF) != 0);
    r29 = ((r0 as i64) >> 63) as u64;
    m.w64(sp(0x70), r24);
    r24 = u64::from(m.r32(r30.wrapping_sub(0x8000) as u32));
    r12 = r7;
    m.w64(sp(0x78), r25);
    r25 = 0;
    m.w64(sp(0x88), r27);
    m.w64(sp(0x90), r28);
    r27 = u64::from(m.r32(r24.wrapping_add(0xB0) as u32));
    r28 = r25 | 0xFFFF;
    r3 = u64::from(m.r32(r24.wrapping_add(0xB4) as u32));
    r7 = u64::from(m.r32(r24.wrapping_add(0xC4) as u32));
    cr = set_field(cr, 0, cmpw(r12, i64::from(r28 as i32), so));
    r11 = u64::from(m.r32(r24.wrapping_add(0xC0) as u32));
    r24 = rlw64(r4, 7, 0, 24);
    m.w64(sp(0x80), r26);
    m.w64(sp(0xA8), r31);
    r26 = r27.wrapping_sub(r11);
    r31 = r3.wrapping_sub(r7);
    r25 = r24.wrapping_add(r3);
    r3 = u64::from(m.r32(sp(0x134)));
    r11 = r26 & r29;
    r7 = r31 & r29;
    r24 = r5;
    r29 = r25.wrapping_sub(r7);
    r25 = u64::from(m.r32(sp(0x174)));
    r5 = r8;
    r31 = r9;
    r26 = r10;
    r0 = r4.wrapping_mul(0xA0);
    r4 = r0.wrapping_add(r27);
    r27 = r4.wrapping_sub(r11);
    if (cr >> 1) & 1 == 0 {
        // The slot's bitmap: pending | always-excluded, the pending one cleared...
        r11 = u64::from(m.r32(r30.wrapping_sub(0x7FA8) as u32));
        r8 = u64::from(m.r32(r30.wrapping_sub(0x7FA4) as u32));
        r7 = u64::from(m.r8(r11 as u32));
        r28 = rlw64(r7, 7, 0, 24);
        r8 = r28.wrapping_add(r8);
        r4 = u64::from(m.r32(r30.wrapping_sub(0x7FB0) as u32));
        r7 = 0;
        r0 = u64::from(m.r32(r30.wrapping_sub(0x7FAC) as u32));
        v13 = [0; 16];
        for _ in 0..8 {
            r28 = r7.wrapping_add(r0);
            r10 = rldicl(r4, 0, 32);
            r9 = rldicl(r28, 0, 32);
            r11 = r7.wrapping_add(r29);
            r4 = r4.wrapping_add(0x10);
            r28 = rldicl(r11, 0, 32);
            v0 = m.vld(r10 as u32 & !0xF);
            r7 = r7.wrapping_add(0x10);
            v1 = m.vld(r9 as u32 & !0xF);
            v0 = or16(v0, v1);
            m.vst(r28 as u32 & !0xF, v0);
            m.vst(r10 as u32 & !0xF, v13);
        }
        // ...then the command type's bitmap ORed in.
        r10 = r29;
        for _ in 0..8 {
            r4 = rldicl(r10, 0, 32);
            r7 = rldicl(r8, 0, 32);
            r10 = r10.wrapping_add(0x10);
            r8 = r8.wrapping_add(0x10);
            v0 = m.vld(r4 as u32 & !0xF);
            v1 = m.vld(r7 as u32 & !0xF);
            v13 = or16(v0, v1);
            m.vst(r4 as u32 & !0xF, v13);
        }
        ctr = 0;
    }
    // loc_0055540C: the reuse reference (+0x00) and the prior candidate list (+0x04).
    r8 = rlw64(r3, 0, 13, 31);
    cr = set_field(cr, 28, cmpw(r8, 1, so));
    if (cr >> 29) & 1 == 0 {
        cr = set_field(cr, 24, cmpw(r3, 0, so));
        r0 = 0;
        r7 = 0;
        if (cr >> 25) & 1 == 0 {
            r10 = rldicl(r3, 0, 32);
            r0 = r3;
            r7 = u64::from(m.r32(r10 as u32));
        }
    } else {
        r8 = rldicl(r3, 45, 53);
        r10 = u64::from(m.r32(r30.wrapping_sub(0x8000) as u32));
        r7 = rlw64(r3, 1, 31, 31);
        r6 |= 4;
        r9 = rldicl(r7, 0, 32);
        r7 = 0;
        r3 = u64::from(m.r32(r10.wrapping_add(0xC0) as u32));
        r4 = 0u64.wrapping_sub(r9);
        r28 = u64::from(m.r32(r10.wrapping_add(0xB0) as u32));
        r11 = r8.wrapping_mul(0xA0);
        r0 = r28.wrapping_sub(r3);
        r9 = r11.wrapping_add(r28);
        r3 = r0 & r4;
        r0 = r9.wrapping_sub(r3);
    }
    // loc_00555470: the fields.
    let mut rec = Rec([0; 0xA0]);
    r28 = rldicl(r27, 0, 32);
    r3 = u64::from(m.r32(r30.wrapping_sub(0x7FF8) as u32));
    r8 = u64::from(m.r32(sp(0x144)));
    r4 = r27.wrapping_add(0x40);
    r10 = u64::from(m.r8(sp(0x12F)));
    r9 = rlw64(r8, 31, 1, 31);
    let mut f0 = lfs(m, r30.wrapping_sub(0x7FA0));
    let f1 = c.fpr[1];
    let f2 = fp_bin(f0, f1, f0 - f1);
    rec.b(0x20, r6);
    r8 = u64::from(m.r32(r3.wrapping_add(4) as u32));
    rec.w(0x00, r0);
    r0 = u64::from(m.r32(sp(0x124)));
    r6 = 0;
    rec.w(0x14, r10);
    rec.w(0x10, r0);
    r11 = u64::from(m.r32(sp(0x13C)));
    r4 = u64::from(m.r32(sp(0x15C)));
    rec.w(0x24, r29);
    rec.b(0x21, r8);
    rec.h(0x0C, r12);
    r12 = u64::from(m.r32(sp(0x14C)));
    rec.w(0x04, r7);
    rec.w(0x28, r12);
    r29 = u64::from(m.r32(sp(0x154)));
    r7 = !0;
    let mut f13 = if f2 >= 0.0 { f0 } else { f1 };
    rec.h(0x08, r7);
    rec.h(0x18, r5);
    rec.h(0x1A, r9);
    rec.w(0x1C, r11);
    rec.h(0x22, r6);
    rec.w(0x34, r26);
    rec.h(0x0A, r6);
    rec.h(0x0E, r6);
    rec.w(0x3C, u64::from(stfs(f13)));
    r26 = 0x3F80_0000;
    rec.w(0x2C, r29);
    rec.w(0x30, r31);
    rec.w(0x38, r24);
    // 0063FE40: three floats from r4 to r3 (here always this command at +0x40 to +0x80),
    // through single precision as lfs and stfs move them.
    let mut f12 = c.fpr[12];
    let mut vec3 = |m: &mut M, rec: &mut Rec, off: usize, src: u64| {
        f0 = lfs(m, src.wrapping_add(8));
        f13 = lfs(m, src);
        f12 = lfs(m, src.wrapping_add(4));
        rec.w(off + 8, u64::from(stfs(f0)));
        rec.w(off, u64::from(stfs(f13)));
        rec.w(off + 4, u64::from(stfs(f12)));
    };
    vec3(m, &mut rec, 0x40, r4);
    r5 = r27.wrapping_add(0x50);
    r4 = u64::from(m.r32(sp(0x164)));
    r3 = rldicl(r5, 0, 32);
    rec.w(0x4C, r26);
    vec3(m, &mut rec, 0x50, r4);
    cr = set_field(cr, 4, cmpw(r25, 0, so));
    rec.w(0x5C, r26);
    let basis = (cr >> 5) & 1 == 0;
    if basis {
        r26 = r27.wrapping_add(0x60);
        r4 = rldicl(r25, 0, 32);
        r24 = r27.wrapping_add(0x70);
        r31 = 0;
        vec3(m, &mut rec, 0x60, r4);
        r4 = u64::from(m.r32(sp(0x17C)));
        r25 = r27.wrapping_add(0x80);
        rec.w(0x6C, r31);
        vec3(m, &mut rec, 0x70, r4);
        r4 = u64::from(m.r32(sp(0x184)));
        r3 = rldicl(r25, 0, 32);
        rec.w(0x7C, r31);
        vec3(m, &mut rec, 0x80, r4);
        rec.w(0x8C, r31);
    }
    // loc_00555588.
    r29 = u64::from(m.r32(r30.wrapping_sub(0x7F98) as u32));
    r6 = 0;
    r27 = m.r64(sp(0xC0));
    rec.w(0x98, r6);
    rec.w(0x90, r6);
    rec.w(0x94, r6);
    r5 = u64::from(m.r32(r29.wrapping_add(0x6C) as u32));
    rec.w(0x9C, r5);
    // The command, once: 0x00 to 0x5F and 0x90 to 0x9F always, 0x60 to 0x8F with a basis.
    // The +0x10 quad goes on its own: the runtime names a record by the address of a
    // store into that quad (games/acit/game/stubs.cpp, `acit_collrec_write`), so a
    // block store starting below it would not tell the record it changed.
    let at = r28 as u32;
    m.wblock(at, &rec.0[..0x10]);
    m.wblock(at.wrapping_add(0x10), &rec.0[0x10..0x20]);
    if basis {
        m.wblock(at.wrapping_add(0x20), &rec.0[0x20..]);
    } else {
        m.wblock(at.wrapping_add(0x20), &rec.0[0x20..0x60]);
        m.wblock(at.wrapping_add(0x90), &rec.0[0x90..]);
    }

    c.lr = r27;
    c.gpr[0] = r0;
    c.gpr[1] = r1.wrapping_add(0xB0);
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
    let _ = (r24, r25, r26, r28, r29, r30, r31);
    c.gpr[24] = cs24;
    c.gpr[25] = cs25;
    c.gpr[26] = cs26;
    c.gpr[27] = cs27;
    c.gpr[28] = cs28;
    c.gpr[29] = cs29;
    c.gpr[30] = cs30;
    c.gpr[31] = cs31;
    c.fpr[0] = f0;
    c.fpr[2] = f2;
    c.fpr[12] = f12;
    c.fpr[13] = f13;
    c.vr[0] = v0;
    c.vr[1] = v1;
    c.vr[13] = v13;
    c.cr = cr;
    c.ctr = ctr;
    c.xer = (c.xer & !(1 << 29)) | (ca << 29);
}
