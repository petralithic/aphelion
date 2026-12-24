//! Narrow-phase collision (job_B8A980): the per-object callback's mesh path in Rust.
//!
//! The narrow command calls 0x97C0 once per candidate object. For a mesh (object kind 1) it
//! goes to 0x9948, which builds the capsule's frame (0x6EA0), multiplies it into the object's
//! matrix, transforms the mesh's vertices (0xCEC0 and the leaf 0x120), gathers its triangles
//! (0xCCE8 and the leaf 0x380, in chunks that fit the output area) and then calls the
//! overlay's test through r90. [`mesh`] runs all of that up to the overlay call, which stays
//! where it is: the lift enters the kernel at 0x9948 and, when it returns 1, goes on after
//! 0xCCE8 returns (0x9BC0), where it sets the call's arguments.
//!
//! 0xC6E0, the same callback for a moving sphere, has the same path from 0xC888 to 0xCCE8's
//! return at 0xCB10 ([`sweep`]).
//!
//! The kernel does what the lifted span does, in its order: every local store write (the
//! frames, the callee frames' register saves and link words, the vertex and triangle
//! tables), the callee-saved registers the span leaves (r80, r82, r91 to r98), r0, and r3
//! (the triangles 0xCCE8 kept). Like the other narrow kernels it doesn't reproduce
//! scratch registers (r2, r16 to r79), which nothing after it reads. The float ops are the
//! SPU's ([`Fpu`]), on the lanes that reach a store or a kept register; a length the span
//! reads from lane 0 only is worked out on that lane alone, so the lifted code's garbage
//! lanes no longer run its exact fix-ups.
//!
//! It declines (the lifted code runs) without the SPU float mode, when the object's data
//! needs DMA (the 0xCBE0 path, rare), when the stack the span writes could reach what it
//! decides on, or when the transform or gather leaf would leave its call to the lifted code.

// The kernel runs on aarch64 (NEON); elsewhere [`mesh`] declines and the lifted code runs.
#[cfg(target_arch = "aarch64")]
use super::lanes::{inv_sqrt, ld, st};
use super::spu_ops::Regs;
#[cfg(target_arch = "aarch64")]
use super::spu_ops::{W, ai, and, cwd, fill, rotqbyi, selb, shufb, zip};
#[cfg(target_arch = "aarch64")]
use perihelion_runtime::spu::float::{self, Fpu};

/// The vertex table (r91, ilhu 2 and iohl 0x27A0).
#[cfg(target_arch = "aarch64")]
const VERTS: u32 = 0x0002_27A0;
/// The squared length an axis must exceed to be normalized (about 1e-7).
#[cfg(target_arch = "aarch64")]
const TINY: u32 = 0x33D6_0000;
/// Words 0 to 2 (fsmbi 0xFFF0) and word 3 (fsmbi 0x000F).
#[cfg(target_arch = "aarch64")]
const XYZ: W = [!0, !0, !0, 0];
#[cfg(target_arch = "aarch64")]
const W3: W = [0, 0, 0, !0];
#[cfg(target_arch = "aarch64")]
const LO16: W = [0xFFFF; 4];
/// The module's shuffles: 0x10930 (words 1, 2, 0, 0), 0x10810 and 0x10820 (words 0, 1 and
/// 2, 3 of two quadwords, interleaved).
#[cfg(target_arch = "aarch64")]
const YZXX: W = [0x0405_0607, 0x0809_0A0B, 0x0001_0203, 0x0001_0203];
#[cfg(target_arch = "aarch64")]
const ZIP_LO: W = [0x0001_0203, 0x1011_1213, 0x0405_0607, 0x1415_1617];
#[cfg(target_arch = "aarch64")]
const ZIP_HI: W = [0x0809_0A0B, 0x1819_1A1B, 0x0C0D_0E0F, 0x1C1D_1E1F];

#[cfg(target_arch = "aarch64")]
const fn link(a: u32) -> W {
    [a, 0, 0, 0]
}

#[cfg(target_arch = "aarch64")]
fn add(a: W, b: W) -> W {
    zip(a, b, u32::wrapping_add)
}

#[cfg(target_arch = "aarch64")]
fn sub(a: W, b: W) -> W {
    zip(a, b, u32::wrapping_sub)
}

#[cfg(target_arch = "aarch64")]
fn splat(a: W, k: usize) -> W {
    [a[k]; 4]
}

/// Whether the byte ranges `[a, a + n)` and `[b, b + m)` of local store (masked) are apart.
#[cfg(target_arch = "aarch64")]
fn apart(a: u32, n: u32, b: u32, m: u32) -> bool {
    let (a, b) = (a & 0x3_FFF0, b & 0x3_FFF0);
    a + n <= b || b + m <= a
}

/// The four-lane float ops the frame and the matrix product run on: [`Fast`] on one NEON
/// block checked once at the end, or [`Exact`], each op the SPU's (`c - a*b` for fnms).
#[cfg(target_arch = "aarch64")]
macro_rules! ops {
    ($($op:ident $op4:ident ($($x:ident),+);)+) => {
        trait Ops {
            $(fn $op(&mut self, $($x: W),+) -> W;)+
        }
        #[cfg(target_arch = "aarch64")]
        impl Ops for Fast {
            $(#[inline(always)]
            fn $op(&mut self, $($x: W),+) -> W {
                float::neon::q(self.0.$op($(float::neon::v($x)),+))
            })+
        }
        impl Ops for Exact {
            $(fn $op(&mut self, $($x: W),+) -> W {
                self.0.$op4($($x),+)
            })+
        }
    };
}
#[cfg(target_arch = "aarch64")]
ops! { fa fa4(a, b); fs fs4(a, b); fm fm4(a, b); fma fma4(a, b, c); fnms fnms4(a, b, c); }

/// The host's ops under the SPU float mode, with a note of whether every result was one
/// the SPU gives too (no lane past the largest single).
#[cfg(target_arch = "aarch64")]
struct Fast(float::neon::Block);

/// Each op the SPU's ([`Fpu`]'s four-lane forms).
#[cfg(target_arch = "aarch64")]
struct Exact(Fpu);

/// `$e` with `$o` the ops of one [`Fast`] block, or again with [`Exact`] ones (on `$f`) when
/// a result left the range.
#[cfg(target_arch = "aarch64")]
macro_rules! fast_or_exact {
    ($f:expr, |$o:ident| $e:expr) => {{
        let $o = &mut Fast(float::neon::Block::new());
        let x = $e;
        if $o.0.in_range() {
            x
        } else {
            let $o = &mut Exact($f);
            $e
        }
    }};
}

/// Which of the two mesh paths [`object`] runs.
#[cfg(target_arch = "aarch64")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    /// 0x9948 to 0x9BC0: a segment from r85 to r86.
    Segment,
    /// 0xC888 to 0xCB10: a sphere of radius r85 moving from r86 to r87.
    Sphere,
}

/// 0x97C0's mesh path, 0x9948 up to the overlay call at 0x9BC0, from the registers at
/// 0x9948. False when it isn't taken (the lifted code runs from 0x9948).
#[cfg(target_arch = "aarch64")]
pub fn mesh(ls: *mut u8, r: &mut Regs) -> bool {
    object(ls, r, By::Segment)
}

/// 0xC6E0's mesh path, 0xC888 up to the overlay call after 0xCB10, from the registers at
/// 0xC888: [`mesh`] with the sphere's radius in the transform's bounds, its values one or two
/// registers further on. False when it isn't taken (the lifted code runs from 0xC888).
#[cfg(target_arch = "aarch64")]
pub fn sweep(ls: *mut u8, r: &mut Regs) -> bool {
    object(ls, r, By::Sphere)
}

/// [`mesh`] and [`sweep`]; the names are 0x9948's registers.
#[cfg(target_arch = "aarch64")]
fn object(ls: *mut u8, r: &mut Regs, by: By) -> bool {
    use super::narrow_mesh::{gather_takes, transform_takes};
    if !float::host_truncates() {
        return false;
    }
    let sp = r[1];
    let r83 = r[83];
    // 0x9948: the object's mesh header and the capsule's length; no stores.
    let r18 = ld(ls, r83[0].wrapping_add(0x20));
    let r92 = rotqbyi(r18, 12);
    // A mesh in main memory (0xCBE0, 0xCF98, 0xE560: a DMA list and its wait) stays lifted.
    if r92[0] != 0 {
        return false;
    }
    // The span writes the stack from sp - 0x100 to sp + 0xE0; what it decides on before
    // (the object at r83 and the module's constants) must be out of its reach.
    let stack = sp[0].wrapping_sub(0x100) & 0x3_FFF0;
    if stack + 0x1E0 > 0x4_0000
        || !apart(stack, 0x1E0, r83[0], 0xC0)
        || !apart(stack, 0x1E0, 0x10800, 0x400)
    {
        return false;
    }
    let r23 = ld(ls, r83[0].wrapping_add(0x80));
    let r80 = ai(r83, 128);
    let r72 = cwd(sp[0].wrapping_add(8));
    let verts = fill(VERTS);
    let r94 = add(and(rotqbyi(r23, 14), LO16).map(|x| x << 4), verts);
    let r22 = ld(ls, r80[0].wrapping_add(12));
    let r97 = rotqbyi(r18, 4);
    let r13 = ld(ls, r80[0].wrapping_add(8));
    let r96 = rotqbyi(r13, r83[0].wrapping_add(150));
    let r98 = ai(sp, 96);
    let r95 = add(r80, and(rotqbyi(r22, r83[0].wrapping_add(154)), LO16));

    // The transform's and the gathers' calls, from what they are passed: each must be one
    // its kernel takes, as the span can't hand a call back to the lifted code.
    let hdr = r80[0];
    let field = |o: u32, s: u32| rotqbyi(ld(ls, hdr.wrapping_add(o)), hdr.wrapping_add(s));
    let count = field(0, 14)[0] & 0xFFFF;
    let r1c = ai(sp, 0u32.wrapping_sub(96));
    if count != 0 {
        let input = hdr.wrapping_add(field(2, 16)[0] & 0xFFFF).wrapping_add(16);
        // The vertex table must also miss the header 0x9B78 reads after the transform.
        let size = count.wrapping_add(7) / 8 * 128;
        if !transform_takes(ls, VERTS, input, count, r1c[0].wrapping_add(32))
            || !apart(VERTS, size, r83[0], 0xC0)
        {
            return false;
        }
    }
    let r80n = field(6, 20);
    let tris = r80n[0] & 0xFFFF;
    if tris != 0 {
        let used = r94[0].wrapping_sub(VERTS);
        if used > 0xE000 {
            return false;
        }
        let Some((chunk, last)) = chunks(tris, capacity(used)) else {
            return false;
        };
        if !gather_takes(ls, last, VERTS) || (chunk != last && !gather_takes(ls, chunk, VERTS)) {
            return false;
        }
    }

    let f = Fpu::current();
    let ends = match by {
        By::Segment => (r[85], r[86]),
        By::Sphere => (r[86], r[87]),
    };
    let (len, (out1, out2)) = capsule(f, ends.0, ends.1, &consts(ls));
    // The transform's bounds along the frame: 0 to the length, or both ends out by the radius.
    let (near, r93) = match by {
        By::Segment => {
            let r93 = shufb(link(len), [0; 4], r72);
            (r[80], r[82]) = (r80, [0; 4]);
            r[91..=98].copy_from_slice(&[verts, r92, r93, r94, r95, r96, r97, r98]);
            ([0; 4], r93)
        }
        By::Sphere => {
            let radius = splat(r[85], 0);
            let near = radius.map(|x| x ^ 0x8000_0000);
            let r93 = shufb(link(f.fa(radius[0], len)), radius, r72);
            (r[80], r[82]) = ([0x0001_0203; 4], r80);
            r[92..=100].copy_from_slice(&[verts, r93, r92, r94, r95, near, r96, r97, r98]);
            (near, r93)
        }
    };

    // 0x6EA0 with r5 = sp + 32 and r6 = sp + 96, then the frame times the object's matrix.
    let at = |o: u32| sp[0].wrapping_add(o);
    let m = [0x30, 0x40, 0x50, 0x60].map(|o| ld(ls, r83[0].wrapping_add(o)));
    let rows = product_of(f, out2, m);
    for (k, q) in out2.iter().chain(&out1).chain(&rows).enumerate() {
        st(ls, at(0x20 + 16 * k as u32), *q);
    }

    // 0x9C20 (0xCB78): 0xCEC0 (the transform's frame, then 0x120).
    let (from, back) = match by {
        By::Segment => (0x9C38, 0x9BC0),
        By::Sphere => (0xCB90, 0xCB10),
    };
    st(ls, at(0x10), link(from));
    st(ls, sp[0].wrapping_sub(0x60), sp);
    // Reread after the stores above, as the lifted code does.
    let r2 = field(0, 14);
    if r2[0] & 0xFFFF != 0 {
        let [r25, r22, r21, r20] = rows;
        let r29 = and(field(2, 16), LO16);
        let input = add(r80, ai(r29, 16));
        let r28 = ld(ls, r29[0].wrapping_add(hdr));
        let at1 = |o: u32| r1c[0].wrapping_add(o);
        st(ls, at1(0x20), r25);
        st(ls, at1(0x30), r22);
        st(ls, at1(0x40), r21);
        let s = csflt145(r28);
        // The mesh's origin through the matrix, with the matrix's word 3 of row 3.
        let o = fast_or_exact!(f, |o| origin(o, rows, s));
        st(ls, at1(0x50), shufb(rotqbyi(r20, 12), o, cwd(at1(12))));
        r[0] = link(0xCF88);
        r[3..=8].copy_from_slice(&[verts, input, and(r2, LO16), ai(r1c, 32), near, r93]);
        let took = super::narrow_mesh::transform(ls, r);
        debug_assert!(took);
    }

    // 0x9B78 (0xCAC8): 0xCCE8 (the gathers).
    let (a8, a9) = match by {
        By::Segment => {
            r[80] = r80n;
            (r[88], r[87])
        }
        By::Sphere => {
            r[82] = r80n;
            (r[89], r[88])
        }
    };
    let args = [
        r94,
        add(and(r96, LO16), r80),
        and(r80n, LO16),
        verts,
        r95,
        a8,
        a9,
        r97.map(|x| x & 1),
    ];
    let n = gathers(ls, r, back, args);

    // 0xCCE8's return; the lifted code sets the overlay call's arguments.
    r[0] = link(back);
    r[3] = n;
    true
}

/// Without NEON the lifted code runs.
#[cfg(not(target_arch = "aarch64"))]
pub fn mesh(_ls: *mut u8, _r: &mut Regs) -> bool {
    false
}

/// Without NEON the lifted code runs.
#[cfg(not(target_arch = "aarch64"))]
pub fn sweep(_ls: *mut u8, _r: &mut Regs) -> bool {
    false
}

/// csflt with scale 145: the signed word over 2^10. Under the SPU float mode the host's
/// conversion truncates to 24 bits like the SPU, and the scale is exact.
#[cfg(target_arch = "aarch64")]
fn csflt145(x: W) -> W {
    use core::arch::aarch64::{vcvtq_n_f32_s32, vld1q_s32, vreinterpretq_u32_f32, vst1q_u32};
    let mut o = [0u32; 4];
    // SAFETY: NEON is part of the aarch64 baseline; the loads and stores are of local arrays.
    unsafe {
        let v = vcvtq_n_f32_s32::<10>(vld1q_s32(x.as_ptr().cast()));
        vst1q_u32(o.as_mut_ptr(), vreinterpretq_u32_f32(v));
    }
    o
}

/// 0xCCE8's capacity: how many 48-byte triangles fit in the 0xE000 bytes from the vertex
/// table, `used` of them taken (the SPU's multiply by 0xAAAAAAAB, high word, over 32).
#[cfg(any(target_arch = "aarch64", test))]
fn capacity(used: u32) -> u32 {
    let room = 0xE000u32.wrapping_sub(used);
    ((u64::from(room) * 0xAAAA_AAAB) >> 32) as u32 >> 5
}

/// The counts 0xCCE8 passes 0x380 for `n` triangles: the chunk (while more than the capacity
/// is left) and the last call's; None for a chunk the count can't be split into (none, or
/// more than is left), which the SPU code would run past.
#[cfg(any(target_arch = "aarch64", test))]
fn chunks(n: u32, cap: u32) -> Option<(u32, u32)> {
    let chunk = cap.wrapping_add(3) & !3;
    let mut left = n;
    while left > cap {
        if chunk == 0 || chunk > left {
            return None;
        }
        if left == chunk {
            return Some((chunk, chunk));
        }
        left -= chunk;
    }
    Some((chunk, left))
}

/// 0xCCE8 whole (its saves, the chunked 0x380 calls, its return to `back`), with r3 to r10 its
/// arguments: r3 the triangle output, r4 the packed triangles, r5 their count, r6 the vertex
/// table and r7 to r10 passed through. Returns its r3, the triangles kept.
#[cfg(target_arch = "aarch64")]
fn gathers(ls: *mut u8, r: &mut Regs, back: u32, [a3, a4, a5, a6, a7, a8, a9, a10]: [W; 8]) -> W {
    let sp = r[1];
    let at = |o: i32| sp[0].wrapping_add_signed(o);
    // The saves of r80 to r93, each at sp - 0x10 * (its number - 79).
    for (k, q) in r[80..94].iter().enumerate() {
        st(ls, at(-0x10 * (k as i32 + 1)), *q);
    }
    st(ls, at(0x10), link(back));
    st(ls, at(-0x100), sp);
    let cap = sub(a3, a6).map(capacity);
    let mut kept = [0; 4];
    if a5[0] == 0 {
        return kept;
    }
    let chunk = cap.map(|x| x.wrapping_add(3) & !3);
    let neg = chunk.map(u32::wrapping_neg);
    let mut more = add(sub(a5, chunk), neg);
    let step = chunk.map(|x| x << 2);
    let (mut out, mut src, mut left, mut a7) = (a3, a4, a5, a7);
    let call = |r: &mut Regs, out: W, src: W, n: W, a7: W| {
        r[3..=10].copy_from_slice(&[out, src, n, a6, a7, a8, a9, a10]);
        let took = super::narrow_mesh::gather(ls, r);
        debug_assert!(took);
        r[3]
    };
    if left[0] > cap[0] {
        loop {
            let got = call(r, out, src, chunk, a7);
            src = add(src, step);
            let rest = add(chunk, more);
            a7 = add(a7, chunk);
            kept = add(kept, got);
            left = sub(left, chunk);
            if rest[0] == 0 {
                return kept;
            }
            more = add(more, neg);
            out = add(out, got.map(|x| x.wrapping_mul(48)));
            if left[0] <= cap[0] {
                break;
            }
        }
    }
    let got = call(r, out, src, left, a7);
    add(kept, got)
}

/// The module's constants 0x6EA0 reads: the default axis (0x10830), the two other helper
/// axes (0x10870, 0x108A0), the frame's last row (0x10970) and its three shuffles (0x10930,
/// 0x10810, 0x10820).
#[cfg(target_arch = "aarch64")]
type Consts = [W; 7];

#[cfg(target_arch = "aarch64")]
fn consts(ls: *mut u8) -> Consts {
    [
        0x10830, 0x10870, 0x108A0, 0x10970, 0x10930, 0x10810, 0x10820,
    ]
    .map(|a| ld(ls, a))
}

/// `x / |x|` from the squared length's word 0 (x, y, z of `x * x` summed in that order), or
/// `dflt` when that is not above [`TINY`]: frsqest, fi and one Newton step. The length's
/// scalar ops are each the SPU's ([`Fpu`]).
#[inline(always)]
#[cfg(target_arch = "aarch64")]
fn unit(o: &mut impl Ops, f: Fpu, x: W, dflt: W) -> W {
    let s = o.fm(x, x);
    let len = f.fa(f.fa(s[0], s[1]), s[2]);
    if float::fcgt(len, TINY) == 0 {
        return dflt;
    }
    o.fm(x, [inv_sqrt(f, len); 4])
}

/// 0x6EA0's results: the capsule's frame from `a` to `b` (what it leaves at r6, `out1`) and
/// its transpose with the translation that takes `a` to the origin (at r5, `out2`), as the
/// lifted code leaves the two blocks. The blocks are apart from each other and from the
/// constants, so the words it reads back are the ones it stored.
#[inline(always)]
#[cfg(target_arch = "aarch64")]
fn frame(o: &mut impl Ops, f: Fpu, a: W, b: W, k: &Consts) -> ([W; 4], [W; 4]) {
    let [dflt, ax2, ax3, last, yzx, lo, hi] = *k;
    let ab = o.fs(b, a);
    let dir = unit(o, f, ab, dflt);
    let abs = dir.map(|x| x.wrapping_add(x) >> 1);
    let helper = if float::fcgt(abs[1], abs[0]) != 0 {
        dflt
    } else if float::fcgt(abs[2], abs[1]) == 0 {
        ax2
    } else {
        ax3
    };
    // The game's controls (YZXX, and the two halves of a word zip) as lane picks; any other
    // control through shufb.
    let plain = yzx == YZXX && lo == ZIP_LO && hi == ZIP_HI;
    let pick = |a: W, b: W, c: W, p: W| {
        if plain {
            [
                a[p[0] as usize],
                b[p[1] as usize],
                a[p[2] as usize],
                b[p[3] as usize],
            ]
        } else {
            shufb(a, b, c)
        }
    };
    let sp = |x: W| pick(x, x, yzx, [1, 2, 0, 0]);
    let zl = |a: W, b: W| pick(a, b, lo, [0, 0, 1, 1]);
    let zh = |a: W, b: W| pick(a, b, hi, [2, 2, 3, 3]);
    let dir_r = sp(dir);
    let dir0 = selb(dir, [0; 4], W3);
    let r11 = o.fm(dir, sp(helper));
    let side = o.fnms(dir_r, helper, r11);
    let r63 = unit(o, f, sp(side), dflt);
    let r65 = selb(r63, [0; 4], W3);
    let (r53, r50) = (zl(r65, dir0), zh(r65, dir0));
    let r64 = o.fm(dir, sp(r63));
    let r60 = o.fnms(dir_r, r63, r64);
    let r56 = selb(sp(r60), [0; 4], W3);
    let (r54, r51) = (zl(r56, last), zh(r56, last));
    let (r47, r49) = (zl(r53, r54), zh(r50, r51));
    let (r42, r39) = (zh(r53, r54), zl(r50, r51));
    let r43 = o.fm(r47, splat(a, 0));
    let r40 = o.fma(r42, splat(a, 1), r43);
    let r38 = o.fma(r39, splat(a, 2), r40);
    let r36 = o.fa(r38, r49);
    let r35 = o.fs([0; 4], r36);
    (
        [r65, r56, dir0, selb(last, a, XYZ)],
        [r47, r42, r39, selb(r49, r35, XYZ)],
    )
}

/// 0x9A18's matrix product: each of the object's rows `m` (r83 + 0x30 to 0x60) through the
/// frame's transpose `c`, one row a word of `m`.
#[inline(always)]
#[cfg(target_arch = "aarch64")]
fn product(o: &mut impl Ops, c: [W; 4], m: [W; 4]) -> [W; 4] {
    let mut rows = [[0; 4]; 4];
    for (row, m) in rows.iter_mut().zip(m) {
        let x0 = o.fm(c[0], splat(m, 0));
        let lo = o.fma(c[2], splat(m, 2), x0);
        let x1 = o.fm(c[1], splat(m, 1));
        let hi = o.fma(c[3], splat(m, 3), x1);
        *row = o.fa(lo, hi);
    }
    rows
}

/// 0xCEC0's origin: the mesh's offset `s` through the product's rows.
#[inline(always)]
#[cfg(target_arch = "aarch64")]
fn origin(o: &mut impl Ops, [r25, r22, r21, r20]: [W; 4], s: W) -> W {
    let x = o.fm(r25, splat(s, 0));
    let x = o.fma(r22, splat(s, 1), x);
    let x = o.fma(r21, splat(s, 2), x);
    o.fa(r20, x)
}

/// What 0x9948 and 0x6EA0 work out from the capsule `a` to `b` alone: its length (r93's
/// word 2) and the frame's two blocks (`out1`, `out2`).
#[cfg(target_arch = "aarch64")]
type Capsule = (u32, ([W; 4], [W; 4]));

/// [`Capsule`] for `a`, `b` and the constants `k`. The objects of one narrow command share
/// its capsule, so the last one's is kept per thread and reused when all three match; the
/// values are a function of them alone (the float mode is checked before).
#[cfg(target_arch = "aarch64")]
fn capsule(f: Fpu, a: W, b: W, k: &Consts) -> Capsule {
    use std::cell::Cell;
    type Key = (W, W, Consts);
    thread_local! {
        static LAST: Cell<Option<(Key, Capsule)>> = const { Cell::new(None) };
    }
    let key = (a, b, *k);
    if let Some((was, c)) = LAST.get()
        && was == key
    {
        return c;
    }
    // The capsule's length, lane 0 of r76 (x, y and z of (r86 - r85)^2 summed in that
    // order).
    let c = (
        super::narrow_ray::length0(f, a, b),
        fast_or_exact!(f, |o| frame(o, f, a, b, k)),
    );
    LAST.set(Some((key, c)));
    c
}

/// [`product`] on one NEON block, or with each op exact when a result leaves the range.
#[cfg(target_arch = "aarch64")]
fn product_of(f: Fpu, c: [W; 4], m: [W; 4]) -> [W; 4] {
    fast_or_exact!(f, |o| product(o, c, m))
}

#[cfg(test)]
mod tests {
    use super::{capacity, chunks};

    #[test]
    fn the_capacity_is_whole_48_byte_triangles() {
        for used in [0, 0x10, 0x3000, 0xDFF0, 0xE000] {
            assert_eq!(capacity(used), (0xE000 - used) / 48, "{used:X}");
        }
    }

    #[test]
    fn chunks_split_the_count_as_the_spu_loop() {
        assert_eq!(chunks(5, 8), Some((8, 5)));
        assert_eq!(chunks(8, 8), Some((8, 8)));
        assert_eq!(chunks(20, 8), Some((8, 4)));
        assert_eq!(chunks(16, 8), Some((8, 8)));
        // A capacity of 6 rounds the chunk up to 8: 6 left after one chunk from 14.
        assert_eq!(chunks(14, 6), Some((8, 6)));
        // 7 left with a capacity of 6 and a chunk of 8 would run past.
        assert_eq!(chunks(15, 6), None);
        assert_eq!(chunks(7, 6), None);
        assert_eq!(chunks(1, 0), None);
    }
}
