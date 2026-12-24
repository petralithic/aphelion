//! The broad-phase collision job (SPU job GUID 4248D602, job_B9B580): its update handler, the
//! function at local store 0x1D08, which 0x3460 calls once per update ring slot when the job
//! starts (docs/spu-jobs.md, the contract).
//!
//! r3 is the slot's EA. The handler GETs the 128-byte record (R) and acts on its flag byte at
//! R + 0x15:
//!
//! - bit 0 set: a metadata update. For each of the IDs at R + 0x1C and + 0x1E that isn't
//!   0xFFFF it writes one 16-byte row of the metadata table (context + 0x40 word 3): for the
//!   first, R's word 0, the u16 at + 0x16 and the bytes at + 0x20 and + 0x21 (sign-extended);
//!   for the second, R's word 2, the u16 at + 0x18 and the bytes at + 0x22 and + 0x23. A row is
//!   where an object's geometry is (EA) and its size.
//! - bit 0 clear and bit 2: remove both IDs from the object table (0x5398).
//! - bit 0 clear and bit 3: nothing.
//! - bit 0 clear otherwise: update. R + 0x0C is the EA of the object's 64-byte joint matrices,
//!   R + 0x24 a uniform scale and R + 0x40 to + 0x7F its transform. For the first ID it GETs
//!   the geometry twice (the metadata row's EA, then R + 0x04, both with the row's size): a
//!   table of 80-byte parts, each a shape (type 4 to 8, byte 0) on one or two joints (at
//!   offsets 4 and 6). It gathers the joints the parts and the second ID's joint list name (one GETL),
//!   puts each joint matrix into world space (times the scaled transform), transforms every
//!   part (types 4: a capsule-like frame, 5: a sphere, 6 and 8: two spheres; 7 and others
//!   nothing), puts the results back with a PUTL, and fits a bounding box and a sphere around
//!   them (Ritter's method from the first sphere, or the box's sphere when that is smaller).
//!   For the second ID it does the same over its own joint list and spheres (R + 0x10), or,
//!   with no joints, transforms the box and sphere at R + 0x30. Each ID's box and sphere are
//!   PUT to the EA at R + 0x28 or + 0x2C, and its sphere goes into the object table (0x52D8).
//!
//! This is the SPU code op for op: the same float ops in the same order (through [`Fpu`]),
//! the same local store writes (register saves, the frame, every scratch buffer it takes from
//! the context's allocator at + 0x70 and gives back), the same DMA in the same order on the
//! same tag, and the same guard checks.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::{Ls, Mfc, cmd};

use crate::jobs::{GUARD, stop, window_clear};

const CTX_ALLOC: u32 = 0xC870;
const CTX_META: u32 = 0xC840;
const MATS: u32 = 0x7740;
const T_COPY: u32 = 0x7700;
const PAT_76A0: u32 = 0x76A0;
const PAT_76B0: u32 = 0x76B0;
const PAT_SPHERE: u32 = 0x76C0;
const PAT_ROW3: u32 = 0x76D0;
const PAT_ONE_W: u32 = 0x76E0;
const PAT_C130: u32 = 0xC130;
const PAT_C140: u32 = 0xC140;
const PAT_C150: u32 = 0xC150;
const TABLE: u32 = 0x2D400;
const COUNT: u32 = 0x2D390;
const FWD: u32 = 0x31400;
const REV: u32 = 0x31C00;
const PUTL: u32 = 0x24;
const TAG: u32 = 3;

const ONE: u32 = 0x3F80_0000;
const HALF: u32 = 0x3F00_0000;
const BIG: u32 = 0x4974_23F0; // 1.0e6
const NBIG: u32 = 0xC974_23F0;
const EPS_DIST: u32 = 0x3A83_126E; // 0.001
const EPS_LEN: u32 = 0x38D1_B717; // 0.0001
const SPLAT0: Q = Q([0x0001_0203; 4]);

// ---- SPU quadword ops ----

fn bytes(q: Q) -> [u8; 16] {
    let mut b = [0u8; 16];
    for i in 0..4 {
        b[4 * i..4 * i + 4].copy_from_slice(&q.0[i].to_be_bytes());
    }
    b
}

fn from_bytes(b: [u8; 16]) -> Q {
    Q(std::array::from_fn(|i| {
        u32::from_be_bytes(b[4 * i..4 * i + 4].try_into().unwrap())
    }))
}

fn shufb(a: Q, b: Q, c: Q) -> Q {
    let (a, b, c) = (bytes(a), bytes(b), bytes(c));
    from_bytes(std::array::from_fn(|i| {
        let x = c[i];
        if x & 0xC0 == 0x80 {
            0
        } else if x & 0xE0 == 0xC0 {
            0xFF
        } else if x & 0xE0 == 0xE0 {
            0x80
        } else if x & 0x10 == 0 {
            a[(x & 15) as usize]
        } else {
            b[(x & 15) as usize]
        }
    }))
}

fn rotqby(q: Q, n: u32) -> Q {
    let b = bytes(q);
    from_bytes(std::array::from_fn(|i| b[(i + n as usize) & 15]))
}

fn shlqby(q: Q, n: u32) -> Q {
    let b = bytes(q);
    from_bytes(std::array::from_fn(|i| {
        let j = i + n as usize;
        if j < 16 { b[j] } else { 0 }
    }))
}

/// cwd: the shuffle that puts a word into the slot of `addr`.
fn cwd(addr: u32) -> Q {
    let mut b: [u8; 16] = std::array::from_fn(|i| 0x10 + i as u8);
    let s = (addr & 0xC) as usize;
    b[s..s + 4].copy_from_slice(&[0, 1, 2, 3]);
    from_bytes(b)
}

fn map(q: Q, f: impl Fn(u32) -> u32) -> Q {
    Q(q.0.map(f))
}

fn zip(a: Q, b: Q, f: impl Fn(u32, u32) -> u32) -> Q {
    Q(std::array::from_fn(|i| f(a.0[i], b.0[i])))
}

fn xshw(q: Q) -> Q {
    map(q, |w| w as u16 as i16 as i32 as u32)
}

fn add(a: Q, b: Q) -> Q {
    zip(a, b, u32::wrapping_add)
}

fn splat0(q: Q) -> Q {
    Q::splat(q.0[0])
}

fn frsqest(q: Q) -> Q {
    map(q, float::frsqest)
}

fn frest(q: Q) -> Q {
    map(q, float::frest)
}

fn fi(x: Q, est: Q) -> Q {
    zip(x, est, float::fi)
}

/// 0x7508 and 0x7428: the GET and PUT guards. Outside the window the SPU stops.
fn guard(ls: &Ls, put: bool, ea: u32, size: u32) {
    if !window_clear(ls, GUARD + if put { 8 } else { 0 }, ea, size) {
        stop();
    }
}

fn get(ls: &mut Ls, mfc: &mut (impl Mfc + ?Sized), lsa: u32, ea: u32, size: u32) {
    guard(ls, false, ea, size);
    mfc.dma(ls, lsa, ea, size, TAG, cmd::GET);
}

fn put(ls: &mut Ls, mfc: &mut (impl Mfc + ?Sized), lsa: u32, ea: u32, size: u32) {
    guard(ls, true, ea, size);
    mfc.dma(ls, lsa, ea, size, TAG, cmd::PUT);
}

/// 0x52D8: add or update object `id`'s sphere in the table.
fn table_set(ls: &mut Ls, id: u32, sphere: Q) {
    let id = id & 0xFFFF;
    if id == 0xFFFF {
        return;
    }
    let slot = ls.h(FWD + 2 * id) as u32;
    if slot != 0xFFFF {
        ls.set_q(TABLE + 16 * slot, sphere);
        return;
    }
    let count = ls.q(COUNT);
    let n = count.0[0];
    if n == 1024 {
        return;
    }
    set_h(ls, FWD + 2 * id, n as u16);
    set_h(ls, REV + 2 * (n & 0xFFFF), id as u16);
    ls.set_q(COUNT, map(count, |w| w.wrapping_add(1)));
    ls.set_q(TABLE + 16 * (n & 0xFFFF), sphere);
}

/// 0x5398: remove object `id`, moving the last entry into its slot.
fn table_remove(ls: &mut Ls, id: u32) {
    let id = id & 0xFFFF;
    if id == 0xFFFF {
        return;
    }
    let slot = ls.h(FWD + 2 * id) as u32;
    if slot == 0xFFFF {
        return;
    }
    set_h(ls, FWD + 2 * id, 0xFFFF);
    let count = map(ls.q(COUNT), |w| w.wrapping_sub(1));
    ls.set_q(COUNT, count);
    let last = count.0[0];
    if slot == last {
        return;
    }
    let last16 = last.wrapping_shl(4);
    ls.set_q(TABLE + 16 * slot, ls.q(TABLE.wrapping_add(last16)));
    let moved = ls.h(REV.wrapping_add(last.wrapping_add(last))) as u32;
    set_h(ls, REV + 2 * slot, moved as u16);
    set_h(ls, FWD + 2 * moved, slot as u16);
}

fn set_h(ls: &mut Ls, a: u32, v: u16) {
    let w = ls.w(a);
    let w = if a & 2 == 0 {
        (w & 0xFFFF) | (v as u32) << 16
    } else {
        (w & 0xFFFF_0000) | v as u32
    };
    ls.set_w(a, w);
}

fn byte(ls: &Ls, a: u32) -> u32 {
    ls.w(a) >> (24 - 8 * (a & 3)) & 0xFF
}

/// 0x75E8: the box (`lo`, `hi`) through the 4-row matrix at `m`, Arvo's way; the new box goes
/// to `out_lo` and `out_hi`.
fn box_through(ls: &mut Ls, out_lo: u32, out_hi: u32, m: u32, lo: Q, hi: Q, f: Fpu) {
    let p1 = Q::splat(0x0405_0607);
    let p2 = Q::splat(0x0809_0A0B);
    let r33 = ls.q(m);
    let r29 = ls.q(m + 0x10);
    let r16 = ls.q(m + 0x20);
    let r23 = ls.q(m + 0x30);
    let r26 = r33.fm(shufb(hi, hi, SPLAT0), f);
    let r28 = r33.fm(shufb(lo, lo, SPLAT0), f);
    let r20 = r29.fm(shufb(hi, hi, p1), f);
    let r11 = r29.fm(shufb(lo, lo, p1), f);
    let r27 = r28.fcgt(r26);
    let r12 = r16.fm(shufb(hi, hi, p2), f);
    let r25 = r28.sel(r26, r27);
    let r24 = r26.sel(r28, r27);
    let r18 = r23.fa(r25, f);
    let r15 = r23.fa(r24, f);
    let r13 = r16.fm(shufb(lo, lo, p2), f);
    let r21 = r11.fcgt(r20);
    let r19 = r11.sel(r20, r21);
    let r9 = r20.sel(r11, r21);
    let r10 = r18.fa(r19, f);
    let r6 = r15.fa(r9, f);
    let r2 = r13.fcgt(r12);
    let r5 = r13.sel(r12, r2);
    let r7 = r12.sel(r13, r2);
    ls.set_q(out_lo, r10.fa(r5, f));
    ls.set_q(out_hi, r6.fa(r7, f));
}

/// 1/sqrt(x) times x, as the job takes a length: frsqest, fi, one Newton step.
fn sqrt_of(x: Q, f: Fpu) -> Q {
    let e = fi(x, frsqest(x));
    let e2 = e.fm(e, f);
    let h = e.fm(Q::splat(HALF), f);
    let r = x.fnms(e2, Q::splat(ONE), f);
    r.fma(h, e, f).fm(x, f)
}

/// The sphere fit both IDs use (0x2910 and 0x2C00): from the first sphere at `pts`, grow it
/// over the other `n - 1` (Ritter's step, with frest for the move), then take the box's sphere
/// when the grown one is bigger. Returns the centre and the radius (in its first word).
fn fit(ls: &Ls, pts: u32, n: u32, lo: Q, hi: Q, f: Fpu) -> (Q, Q) {
    let half = Q::splat(HALF);
    let mid2 = hi.fa(lo, f);
    let ext = mid2.fnms(half, hi, f);
    let e2 = ext.fm(ext, f);
    let len2 = e2.fa(shlqby(e2, 4), f).fa(shlqby(e2, 8), f);
    let mut c = ls.q(pts);
    let mut r = rotqby(c, 12);
    if n > 1 {
        let zero = Q::ZERO;
        let one = Q::splat(ONE);
        let eps = Q::splat(EPS_DIST);
        for i in 1..n {
            let p = ls.q(pts.wrapping_add(16 * i));
            let d = p.fs(c, f);
            let pr = rotqby(p, 12);
            let d2 = d.fm(d, f);
            let dd = d2.fa(shlqby(d2, 4), f).fa(shlqby(d2, 8), f);
            let pos = dd.fcgt(zero);
            let e = fi(dd, frsqest(dd));
            let e2 = e.fm(e, f);
            let h = e.fm(half, f);
            let nr = dd.fnms(e2, one, f);
            let dist = zero.sel(nr.fma(h, e, f).fm(dd, f), pos);
            let reach = dist.fa(pr, f);
            if reach.fcgt(r).0[0] == 0 {
                continue;
            }
            if dist.fcgt(eps).0[0] != 0 {
                let grow = reach.fs(r, f);
                let inv = fi(dist, frest(dist));
                let g = grow.fm(half, f);
                let q = g.fm(inv, f);
                let k = q.fnms(dist, g, f).fma(inv, q, f);
                c = d.fma(splat0(k), c, f);
            }
            r = r.fa(reach, f).fm(half, f);
        }
    }
    if r.fm(r, f).fcgt(len2).0[0] != 0 {
        (mid2.fm(half, f), sqrt_of(len2, f))
    } else {
        (c, r)
    }
}

/// What the part shapes keep across parts: the box, the count of valid spheres and where
/// the next transformed part goes.
struct Acc {
    hi: Q,
    lo: Q,
    n: u32,
    out: u32,
}

struct Bufs {
    remap: u32,
    masks: u32,
    pts: u32,
    r1: u32,
}

fn joint(ls: &Ls, b: &Bufs, j: u32) -> (u32, Q) {
    let k = ls.q(b.remap.wrapping_add(j.wrapping_shl(4))).0[0];
    (
        MATS.wrapping_add(k.wrapping_shl(6)),
        ls.q(b.masks.wrapping_add(k.wrapping_shl(4))),
    )
}

/// Shape 5 (0x31A0): one sphere on one joint. Returns the bytes it wrote at `out`.
fn shape5(ls: &mut Ls, b: &Bufs, a: &mut Acc, part: u32, f: Fpu) -> u32 {
    let r35 = ls.q(PAT_ONE_W);
    let p = ls.q(part + 0x10);
    let r47 = shufb(Q::splat(ONE), p, r35);
    let r85 = shufb(p, p, ls.q(PAT_C150));
    let r52 = shufb(p, p, ls.q(PAT_C140));
    let r6 = shufb(p, p, ls.q(PAT_C130));
    let j = xshw(rotqby(ls.q(part), 2)).0[0];
    let (m, mask) = joint(ls, b, j);
    let s = ls.q(m).fm(r85, f);
    let s = ls.q(m + 0x10).fma(r52, s, f);
    let s = ls.q(m + 0x20).fma(r6, s, f);
    let s = ls.q(m + 0x30).fma(r47, s, f);
    let slot = a.n.wrapping_shl(4);
    a.n = a.n.wrapping_add(mask.0[0] & 1);
    ls.set_q(b.pts.wrapping_add(slot), s);
    ls.set_q(a.out, s);
    let rad = splat0(rotqby(s, 12));
    let hi = s.fa(rad, f);
    let lo = s.fs(rad, f);
    let mx = hi.sel(a.hi, a.hi.fcgt(hi));
    let mn = a.lo.sel(lo, a.lo.fcgt(lo));
    a.hi = a.hi.sel(mx, mask);
    a.lo = a.lo.sel(mn, mask);
    16
}

/// Shapes 6 and 8 (0x3258): two spheres on two joints, both with the first one's radius.
fn shape6(ls: &mut Ls, b: &Bufs, a: &mut Acc, part: u32, f: Fpu) -> u32 {
    let r35 = ls.q(PAT_ONE_W);
    let h = ls.q(part);
    let p0 = ls.q(part + 0x10);
    let p1 = ls.q(part + 0x20);
    let (c150, c140, c130) = (ls.q(PAT_C150), ls.q(PAT_C140), ls.q(PAT_C130));
    let slot = a.n.wrapping_shl(4);
    let j = xshw(rotqby(h, 2)).0[0];
    let k = xshw(rotqby(h, 4)).0[0];
    let (mj, mask_j) = joint(ls, b, j);
    let (mk, mask_k) = joint(ls, b, k);
    let s0 = ls.q(mj).fm(shufb(p0, p0, c150), f);
    let s1 = ls.q(mk).fm(shufb(p1, p1, c150), f);
    let s0 = ls.q(mj + 0x10).fma(shufb(p0, p0, c140), s0, f);
    let s1 = ls.q(mk + 0x10).fma(shufb(p1, p1, c140), s1, f);
    let mask = mask_j.and(mask_k);
    a.n = a.n.wrapping_add(mask.0[0] & 2);
    let s0 = ls.q(mj + 0x20).fma(shufb(p0, p0, c130), s0, f);
    let s1 = ls.q(mk + 0x20).fma(shufb(p1, p1, c130), s1, f);
    let s0 = ls.q(mj + 0x30).fma(shufb(Q::splat(ONE), p0, r35), s0, f);
    let s1 = ls.q(mk + 0x30).fma(shufb(Q::splat(ONE), p1, r35), s1, f);
    let r98 = rotqby(s0, 12);
    ls.set_q(b.pts.wrapping_add(slot), s0);
    let rad = splat0(r98);
    let second = shufb(r98, s1, cwd(b.r1.wrapping_add(12)));
    ls.set_q(b.pts.wrapping_add(slot).wrapping_add(16), second);
    ls.set_q(a.out, s0);
    ls.set_q(a.out + 0x10, s1);
    let lo0 = s0.fs(rad, f);
    let hi0 = s0.fa(rad, f);
    let hi1 = s1.fa(rad, f);
    let lo1 = s1.fs(rad, f);
    let mn = a.lo.sel(lo0, a.lo.fcgt(lo0));
    let mx = hi0.sel(a.hi, a.hi.fcgt(hi0));
    let mn = mn.sel(lo1, mn.fcgt(lo1));
    let mx = hi1.sel(mx, mx.fcgt(hi1));
    a.lo = a.lo.sel(mn, mask);
    a.hi = a.hi.sel(mx, mask);
    32
}

/// Shape 4 (0x2F18): a frame on one joint (axis, two side vectors, centre), op for op.
fn shape4(ls: &mut Ls, b: &Bufs, a: &mut Acc, part: u32, f: Fpu) -> u32 {
    let p95 = SPLAT0;
    let r25 = ls.q(part);
    let r79 = Q::ZERO;
    let r98 = ls.q(part + 0x10);
    let r62 = Q::splat(ONE);
    let r100 = ls.q(part + 0x30);
    let r16 = Q::splat(EPS_LEN);
    let r13 = ls.q(part + 0x20);
    let r53 = ls.q(PAT_76A0);
    let r85 = ls.q(PAT_76B0);
    let r111 = shufb(r98, r98, p95);
    let r99 = shufb(r100, r100, p95);
    let r9 = shufb(r13, r13, p95);
    let j = xshw(rotqby(r25, 2)).0[0];
    let r67 = Q::splat(HALF);
    let r7 = shufb(rotqby(r98, 4), rotqby(r98, 4), p95);
    let r91 = shufb(rotqby(r100, 4), rotqby(r100, 4), p95);
    let (m, r48) = joint(ls, b, j);
    let r78 = shufb(rotqby(r13, 4), rotqby(r13, 4), p95);
    let r70 = shufb(rotqby(r98, 8), rotqby(r98, 8), p95);
    let r12 = rotqby(r98, 12);
    let r24 = shufb(rotqby(r100, 8), rotqby(r100, 8), p95);
    let r66 = shufb(rotqby(r13, 8), rotqby(r13, 8), p95);
    let r84 = a.n.wrapping_shl(4);
    let r76 = ls.q(part + 0x40);
    let r8 = rotqby(r100, 12);
    let r74 = ls.q(m);
    let r28 = rotqby(r13, 12);
    let r63 = ls.q(m + 0x10);
    let r59 = ls.q(m + 0x20);
    let r75 = shufb(r76, r76, p95);
    let r3 = r74.fm(r99, f);
    let r72 = rotqby(r76, 4);
    let r11 = r74.fm(r111, f);
    let r69 = rotqby(r76, 8);
    let r97 = r74.fm(r9, f);
    let r32 = cwd(b.r1.wrapping_add(12));
    let r64 = r74.fm(r75, f);
    let r31 = ls.q(m + 0x30);
    let r65 = shufb(r72, r72, p95);
    let r61 = shufb(r69, r69, p95);
    let r73 = r63.fma(r91, r3, f);
    let r71 = r63.fma(r7, r11, f);
    let r68 = r63.fma(r78, r97, f);
    a.n = a.n.wrapping_add(r48.0[0] & 1);
    let r60 = r63.fma(r65, r64, f);
    let r91 = r59.fma(r24, r73, f);
    let r21 = r59.fma(r70, r71, f);
    let r111 = r59.fma(r66, r68, f);
    let r18 = r59.fma(r61, r60, f);
    let r58 = r91.fm(r91, f);
    let r57 = r21.fm(r21, f);
    let r56 = r111.fm(r111, f);
    let r18 = r31.fa(r18, f);
    let r52 = shufb(r57, r58, r53);
    let r80 = shufb(r57, r58, r85);
    let r54 = shufb(r56, r79, r53);
    let r55 = shufb(r56, r79, r85);
    let r82 = shufb(r52, r54, r85);
    let r51 = shufb(r80, r55, r53);
    let r49 = shufb(r52, r54, r53);
    let r50 = r82.fa(r51, f);
    let r19 = r49.fa(r50, f);
    let r10 = r19.fcgt(r79);
    let r6 = fi(r19, frsqest(r19));
    let r46 = r6.fm(r6, f);
    let r30 = r6.fm(r67, f);
    let r93 = r19.fnms(r46, r62, f);
    let r17 = r93.fma(r30, r6, f);
    let r27 = r17.fm(r19, f);
    let r15 = r17.fcgt(r16);
    let r26 = r16.sel(r17, r15);
    let r23 = shufb(r26, r26, p95);
    let r102 = r79.sel(r27, r10);
    let r22 = rotqby(r26, 4);
    let r29 = rotqby(r26, 8);
    let r100 = r12.fm(r102, f);
    let r103 = rotqby(r102, 4);
    let r98 = r21.fm(r23, f);
    let r4 = rotqby(r102, 8);
    let r99 = shufb(r22, r22, p95);
    let r20 = shufb(r29, r29, p95);
    let r5 = r28.fm(r103, f);
    let r76 = r8.fm(r4, f);
    let r9 = r111.fm(r99, f);
    let r2 = r91.fm(r20, f);
    let r93 = shufb(r100, r98, r32);
    let r7 = r5.fm(r5, f);
    let r3 = rotqby(r93, 12);
    let r19 = shufb(r5, r9, r32);
    let r17 = shufb(r76, r2, r32);
    let r11 = shufb(r3, r3, p95);
    let r77 = r100.fma(r100, r7, f);
    let r97 = rotqby(r19, 12);
    let r78 = rotqby(r17, 12);
    let r74 = r93.fm(r11, f);
    let r75 = shufb(r97, r97, p95);
    let r73 = shufb(r78, r78, p95);
    let r85 = r76.fma(r76, r77, f);
    let r70 = r19.fm(r75, f);
    let r71 = add(r74, r74);
    let r63 = r17.fm(r73, f);
    let r69 = map(r71, |w| w >> 1);
    let r46 = r85.fcgt(r79);
    let r72 = frsqest(r85);
    let r68 = add(r70, r70);
    let r66 = r18.fa(r69, f);
    let r55 = fi(r85, r72);
    let r65 = map(r68, |w| w >> 1);
    let r64 = r18.fs(r69, f);
    let r60 = add(r63, r63);
    let r59 = r65.fa(r66, f);
    let r58 = map(r60, |w| w >> 1);
    let r61 = r55.fm(r55, f);
    let r56 = r55.fm(r67, f);
    let r57 = r64.fs(r65, f);
    let r82 = r58.fa(r59, f);
    let r80 = r85.fnms(r61, r62, f);
    let r52 = r57.fs(r58, f);
    let r51 = a.hi.fcgt(r82);
    let r53 = r80.fma(r56, r55, f);
    let r49 = r82.sel(a.hi, r51);
    let r54 = a.lo.fcgt(r52);
    a.hi = a.hi.sel(r49, r48);
    let r50 = a.lo.sel(r52, r54);
    let r47 = r53.fm(r85, f);
    a.lo = a.lo.sel(r50, r48);
    let r30 = r79.sel(r47, r46);
    let r6 = shufb(r30, r18, r32);
    ls.set_q(b.pts.wrapping_add(r84), r6);
    ls.set_q(a.out, r93);
    ls.set_q(a.out + 0x10, r19);
    ls.set_q(a.out + 0x20, r17);
    ls.set_q(a.out + 0x30, r18);
    64
}

/// The handler. `gpr[3]` is the slot's EA; the callee-saved registers are left as they came.
pub fn ring(ls: &mut Ls, gpr: &mut [[u32; 4]; 128], mfc: &mut (impl Mfc + ?Sized), f: Fpu) {
    let slot_ea = gpr[3][0];
    let r1_in = gpr[1][0];
    for k in 80..=111u32 {
        ls.set_q(r1_in.wrapping_sub((k - 79) * 16), Q(gpr[k as usize]));
    }
    ls.set_q(r1_in.wrapping_add(0x10), Q(gpr[0]));
    let r1 = r1_in.wrapping_sub(0xA40);
    ls.set_q(r1, Q(gpr[1]));

    // Scratch from the context's allocator (+ 0x70 word 2), given back at the end.
    let alloc = ls.q(CTX_ALLOC);
    let cur = alloc.0[2];
    let base = alloc.0[0];
    let a_off = cur.wrapping_add(127) & !127;
    let b_off = a_off.wrapping_add(8191) & !127;
    let c_off = b_off.wrapping_add(8191) & !127;
    let d_off = c_off.wrapping_add(1152);
    let e_off = d_off.wrapping_add(6400);
    let f_off = e_off.wrapping_add(6528);
    let g_off = f_off.wrapping_add(4223) & !127;
    let end = g_off.wrapping_add(4096);
    ls.set_q(CTX_ALLOC, Q([alloc.0[0], alloc.0[1], end, alloc.0[3]]));
    let meta = ls.q(CTX_META).0[3];

    let rec = r1.wrapping_add(159) & !127;
    let frame = r1.wrapping_add(32);
    let p_r105 = r1.wrapping_add(415) & !127;
    let p_r106 = frame.wrapping_add(639) & !127;
    let p_r107 = frame.wrapping_add(799) & !127;
    let p_r108 = frame.wrapping_add(943) & !127;
    let p_r109 = frame.wrapping_add(1103) & !127;

    get(ls, mfc, rec, slot_ea, 128);
    let e = e_off.wrapping_add(base);
    ls.set_q(e, Q::ZERO);
    let remap = e.wrapping_add(16);
    let mut a = remap;
    while a != e.wrapping_add(6416) {
        ls.set_q(a, Q::splat(!0));
        a = a.wrapping_add(16);
    }
    mfc.wait_all(8);

    let flags = byte(ls, rec + 0x15);
    let id0 = ls.h(rec + 0x1C) as u32;
    let id1 = ls.h(rec + 0x1E) as u32;
    if flags & 1 != 0 {
        if id0 != 0xFFFF {
            let row = Q([
                ls.w(rec),
                ls.h(rec + 0x16) as u32,
                byte(ls, rec + 0x20),
                byte(ls, rec + 0x21) as u8 as i8 as i32 as u32,
            ]);
            ls.set_q(meta.wrapping_add(id0 << 4), row);
        }
        if id1 != 0xFFFF {
            let row = Q([
                ls.w(rec + 8),
                ls.h(rec + 0x18) as u32,
                byte(ls, rec + 0x22),
                byte(ls, rec + 0x23) as u8 as i8 as i32 as u32,
            ]);
            ls.set_q(meta.wrapping_add(id1 << 4), row);
        }
    } else if flags & 4 != 0 {
        table_remove(ls, id0);
        table_remove(ls, id1);
    } else if flags & 8 == 0 {
        update(
            ls,
            mfc,
            f,
            Ctx {
                rec,
                r1,
                frame,
                meta,
                id0,
                id1,
                bufs: [
                    a_off.wrapping_add(base),
                    b_off.wrapping_add(base),
                    c_off.wrapping_add(base),
                    d_off.wrapping_add(base),
                    e,
                    f_off.wrapping_add(base),
                    g_off.wrapping_add(base),
                ],
                outs: [p_r105, p_r106, p_r107, p_r108, p_r109],
            },
        );
    }
    let now = ls.q(CTX_ALLOC);
    ls.set_q(CTX_ALLOC, Q([now.0[0], now.0[1], cur, now.0[3]]));
}

struct Ctx {
    rec: u32,
    r1: u32,
    frame: u32,
    meta: u32,
    id0: u32,
    id1: u32,
    /// A to G: geometry, geometry again, joint list, transformed parts, remap, spheres, masks.
    bufs: [u32; 7],
    /// The frame buffers: R + 0x30's box and sphere, ID 0's box and sphere, ID 1's box and
    /// transform.
    outs: [u32; 5],
}

fn update(ls: &mut Ls, mfc: &mut (impl Mfc + ?Sized), f: Fpu, c: Ctx) {
    let [ba, bb, bc, bd, be, bf, bg] = c.bufs;
    let [o105, o106, o107, o108, o109] = c.outs;
    let rec = c.rec;
    let remap = be.wrapping_add(16);
    let v0 = c.id0 != 0xFFFF;
    let v1 = c.id1 != 0xFFFF;
    let n1 = if v1 { ls.h(rec + 0x1A) as u32 } else { 0 };
    let n_raw = ls.h(rec + 0x1A) as u32;
    let list16 = n_raw.wrapping_add(n_raw).wrapping_add(15) & !15;
    let pts1_off = if v1 { list16 } else { 0 };
    let c_size = if v1 {
        list16.wrapping_add(n_raw << 4)
    } else {
        0
    };
    let row = if v0 {
        ls.q(c.meta.wrapping_add(c.id0 << 4))
    } else {
        Q::ZERO
    };
    let (geo_ea, geo_size) = (row.0[0], if v0 { row.0[1] } else { 0 });
    // B's second halfword is cleared before B's GET lands.
    let bq = ls.q(bb);
    ls.set_q(bb, Q([bq.0[0] & 0xFFFF_0000, bq.0[1], bq.0[2], bq.0[3]]));
    let mats_ea = ls.w(rec + 0x0C);
    // |R + 0x24| and the words after it: what row 3 of each joint takes its w from.
    let r86 = map(rotqby(ls.q(rec + 0x20), 4), |w| w & 0x7FFF_FFFF);
    let d_ea = ls.w(rec + 0x30);
    let d_size = if d_ea != 0 { 128 } else { 0 };
    get(ls, mfc, ba, geo_ea, geo_size);
    get(ls, mfc, bb, ls.w(rec + 4), geo_size);
    get(ls, mfc, bc, ls.w(rec + 0x10), c_size);
    get(ls, mfc, o105, d_ea, d_size);
    let scale = Q::splat(ls.w(rec + 0x24));
    let frame = c.frame;
    ls.set_q(frame + 0x510, ls.q(rec + 0x70));
    ls.set_q(frame + 0x4E0, ls.q(rec + 0x40).fm(scale, f));
    ls.set_q(frame + 0x500, ls.q(rec + 0x60).fm(scale, f));
    ls.set_q(frame + 0x4F0, ls.q(rec + 0x50).fm(scale, f));
    mfc.wait_all(8);

    let parts_b = bb.wrapping_add(ls.h(bb) as u32);
    let parts_a = ls.h(ba) as u32;
    let parts_a = ba.wrapping_add(parts_a);
    let m = ls.h(parts_b.wrapping_add(2)) as u32;

    // Number the joints the parts and ID 1's joint list use, in first-use order, and list them.
    let list0 = frame.wrapping_add(1280);
    let mut list = list0;
    let mut count = 0u32;
    let mut want = |ls: &mut Ls, j: u32, list: &mut u32| {
        let at = remap.wrapping_add(j.wrapping_shl(4));
        if ls.w(at) == u32::MAX {
            ls.set_q(at, Q::splat(count));
            count = count.wrapping_add(1);
            ls.set_w(*list, 64);
            ls.set_w(
                list.wrapping_add(4),
                mats_ea.wrapping_add(j.wrapping_shl(6)),
            );
            *list = list.wrapping_add(8);
        }
    };
    for i in 0..m {
        let (pa, pb) = (parts_a.wrapping_add(80 * i), parts_b.wrapping_add(80 * i));
        if byte(ls, pa.wrapping_add(10)) & 0x40 != 0 {
            continue;
        }
        let h = ls.q(pb);
        let j = xshw(rotqby(h, 2)).0[0];
        want(ls, j, &mut list);
        let kind = h.0[0] >> 24;
        if kind == 6 || kind == 8 {
            let k = xshw(rotqby(h, 4)).0[0];
            want(ls, k, &mut list);
        }
    }
    for i in 0..n1 {
        let j = ls.h(bc.wrapping_add(2 * i)) as u32;
        want(ls, j, &mut list);
    }
    let lbytes = list.wrapping_sub(list0);
    mfc.dma(ls, MATS, list0, lbytes, TAG, cmd::GETL);
    let t = [
        ls.q(frame + 0x4E0),
        ls.q(frame + 0x4F0),
        ls.q(frame + 0x500),
        ls.q(frame + 0x510),
    ];
    for (i, q) in t.iter().enumerate() {
        ls.set_q(T_COPY + 16 * i as u32, *q);
    }
    ls.set_q(be, Q::splat(!0));
    mfc.wait_all(8);

    // Each joint into world space: row i = sum_k M[i][k] * T[k], row 3's w the |scale|.
    let pat_row3 = ls.q(PAT_ROW3);
    let mut any = Q::ZERO;
    for i in 0..lbytes >> 3 {
        let at = MATS + 64 * i;
        let mr = [ls.q(at), ls.q(at + 16), ls.q(at + 32), ls.q(at + 48)];
        let row = |r: Q, ls: &Ls| {
            let _ = ls;
            let s = t[0].fm(splat0(r), f);
            let s = t[1].fma(splat0(rotqby(r, 4)), s, f);
            let s = t[2].fma(splat0(rotqby(r, 8)), s, f);
            t[3].fma(splat0(rotqby(r, 12)), s, f)
        };
        let rows = [
            row(mr[0], ls),
            row(mr[1], ls),
            row(mr[2], ls),
            row(mr[3], ls),
        ];
        ls.set_q(at, rows[0]);
        ls.set_q(at + 16, rows[1]);
        ls.set_q(at + 32, rows[2]);
        ls.set_q(at + 48, shufb(rows[3], r86, pat_row3));
        let z = |q: Q| q.0.iter().fold(0, |a, &w| a | w) == 0;
        let ok = !(z(rows[0]) || z(rows[1]) || z(rows[2]));
        let mask = Q::splat(if ok { !0 } else { 0 });
        ls.set_q(bg.wrapping_add(16 * i), mask);
        any = any.or(mask);
    }

    let b = Bufs {
        remap,
        masks: bg,
        pts: bf,
        r1: c.r1,
    };
    if any.0[0] != 0 && v0 {
        let mut acc = Acc {
            hi: Q::splat(NBIG),
            lo: Q::splat(BIG),
            n: 0,
            out: bd,
        };
        let mut pl = list0;
        let mut ea = geo_ea.wrapping_add(ls.h(ba) as u32).wrapping_add(16);
        for i in 0..m {
            let (pa, pb) = (parts_a.wrapping_add(80 * i), parts_b.wrapping_add(80 * i));
            if byte(ls, pa.wrapping_add(10)) & 0x40 == 0 {
                let size = match byte(ls, pb).wrapping_sub(4) {
                    0 => shape4(ls, &b, &mut acc, pb, f),
                    1 => shape5(ls, &b, &mut acc, pb, f),
                    2 | 4 => shape6(ls, &b, &mut acc, pb, f),
                    _ => 0,
                };
                ls.set_w(pl, size);
                ls.set_w(pl.wrapping_add(4), ea);
                pl = pl.wrapping_add(8);
                acc.out = acc.out.wrapping_add(size);
            }
            ea = ea.wrapping_add(80);
        }
        mfc.dma(ls, bd, list0, pl.wrapping_sub(list0), TAG, PUTL);
        if acc.n != 0 {
            let (centre, r) = fit(ls, bf, acc.n, acc.lo, acc.hi, f);
            ls.set_q(o106, acc.lo);
            ls.set_q(o106 + 16, acc.hi);
            let sphere = shufb(centre, r, ls.q(PAT_SPHERE));
            ls.set_q(o107, sphere);
            let out = ls.w(rec + 0x28);
            put(ls, mfc, o106, out, 32);
            put(ls, mfc, o107, ls.w(rec + 0x28).wrapping_add(112), 16);
            table_set(ls, c.id0, sphere);
        }
    }

    let frame_lo = frame + 0x4C0;
    let frame_hi = frame + 0x4D0;
    ls.set_q(frame_lo, Q::splat(BIG));
    ls.set_q(frame_hi, Q::splat(NBIG));
    if v1 {
        let sphere = if n1 != 0 {
            let pat = ls.q(PAT_ONE_W);
            let mut n = 0u32;
            for i in 0..n1 {
                let j = ls.h(bc.wrapping_add(2 * i)) as u32;
                let p = ls.q(bc.wrapping_add(pts1_off).wrapping_add(16 * i));
                let slot = n.wrapping_shl(4);
                let w = shufb(Q::splat(ONE), p, pat);
                let x150 = shufb(p, p, ls.q(PAT_C150));
                let x140 = shufb(p, p, ls.q(PAT_C140));
                let x130 = shufb(p, p, ls.q(PAT_C130));
                let lo = ls.q(frame_lo);
                let hi = ls.q(frame_hi);
                let (mj, mask) = joint(ls, &b, j);
                let s = ls.q(mj).fm(x150, f);
                n = n.wrapping_add(mask.0[0] & 1);
                let s = ls.q(mj + 0x10).fma(x140, s, f);
                let s = ls.q(mj + 0x20).fma(x130, s, f);
                let s = ls.q(mj + 0x30).fma(w, s, f);
                let rad = splat0(rotqby(s, 12));
                let shi = s.fa(rad, f);
                let slo = s.fs(rad, f);
                let mx = shi.sel(hi, hi.fcgt(shi));
                let mn = lo.sel(slo, lo.fcgt(slo));
                ls.set_q(frame_hi, hi.sel(mx, mask));
                ls.set_q(frame_lo, lo.sel(mn, mask));
                ls.set_q(bf.wrapping_add(slot), s);
            }
            let (lo, hi) = (ls.q(frame_lo), ls.q(frame_hi));
            let (centre, r) = fit(ls, bf, n, lo, hi, f);
            shufb(centre, r, ls.q(PAT_SPHERE))
        } else {
            // No joints: R + 0x30's box through the transform, its sphere into world space.
            let s = ls.q(o105 + 0x70);
            let t = [
                ls.q(frame + 0x4E0),
                ls.q(frame + 0x4F0),
                ls.q(frame + 0x500),
                ls.q(frame + 0x510),
            ];
            let x = t[0].fm(shufb(s, s, ls.q(PAT_C150)), f);
            let x = t[1].fma(shufb(s, s, ls.q(PAT_C140)), x, f);
            let row3 = shufb(t[3], r86, ls.q(PAT_ROW3));
            let w = shufb(Q::splat(ONE), s, ls.q(PAT_ONE_W));
            let (lo, hi) = (ls.q(o105), ls.q(o105 + 0x10));
            box_through(ls, frame_lo, frame_hi, frame + 0x4E0, lo, hi, f);
            let x = t[2].fma(shufb(s, s, ls.q(PAT_C130)), x, f);
            row3.fma(w, x, f)
        };
        ls.set_q(o108, ls.q(frame_lo));
        ls.set_q(o108 + 16, ls.q(frame_hi));
        for i in 0..4u32 {
            ls.set_q(o109 + 16 * i, ls.q(frame + 0x4E0 + 16 * i));
        }
        ls.set_q(o109 + 0x40, sphere);
        let out = ls.w(rec + 0x2C);
        put(ls, mfc, o108, out, 32);
        put(ls, mfc, o109, ls.w(rec + 0x2C).wrapping_add(48), 80);
        table_set(ls, c.id1, sphere);
    }
    mfc.wait_all(8);
}

/// Whether the kernel takes a run with these registers: a 16-aligned stack, as the frame
/// arithmetic assumes.
pub fn supported(r1: u32) -> bool {
    r1 & 15 == 0
}
