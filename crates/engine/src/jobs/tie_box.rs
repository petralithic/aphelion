//! Tie render (job_B5A280): the box test at 0x270 in Rust.
//!
//! A straddling instance (the cull loop's 0x2288) calls 0x270 with its group's eight planes
//! (r3: two blocks of four, x, y, z and w rows at + 0x00 to + 0x30 and + 0x40 to + 0x70), its
//! matrix (r4: three rows and the translation), an optional whole-instance box (r5: centre,
//! r6: half extents) and its sub-part boxes (r7: 32 bytes each, extents then centre; r8: how
//! many). Each box's eight corners go through the matrix; a box is kept when, for every plane
//! of a block, the corner farthest along it is in front, in both blocks. The result in r3:
//! 0 when the whole box fails; with no sub-parts, word 1 set; otherwise bit 64 + i of the
//! quadword for each sub-part i that passes.
//!
//! The function is a leaf compiled to the SPU ABI: it writes no local store and its caller
//! reads only r3 and the callee-saved registers after it, which it never touches. So the
//! kernel leaves r3 as the lifted function does and the volatile registers as they were (the
//! replay compares r0, r1, r3 and r80 to r127 at the end of every run, with local store and
//! every PUT). The float ops run on one vector block per box under the SPU float mode, again
//! op by op (each exact) when a result leaves the block's range, as the lifted fx blocks do;
//! the statements are the lifted ones in order (only the register file is gone).

#![allow(clippy::many_single_char_names, clippy::similar_names)]

use super::simd;
use super::spu_ops::{Regs, W, fcgt, gb, rotqbyi, selb, splat};
#[cfg(target_arch = "aarch64")]
use perihelion_runtime::spu::float;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

/// A box's ops on four lanes: the float ops, the compares and selects on their results, and
/// the splats and word rotations between them.
trait Ops {
    type T: Copy;
    fn load(&self, w: W) -> Self::T;
    fn store(&self, t: Self::T) -> W;
    fn zero(&self) -> Self::T;
    fn fa(&mut self, a: Self::T, b: Self::T) -> Self::T;
    fn fs(&mut self, a: Self::T, b: Self::T) -> Self::T;
    fn fm(&mut self, a: Self::T, b: Self::T) -> Self::T;
    fn fma(&mut self, a: Self::T, b: Self::T, c: Self::T) -> Self::T;
    fn fcgt(&self, a: Self::T, b: Self::T) -> Self::T;
    fn selb(&self, a: Self::T, b: Self::T, c: Self::T) -> Self::T;
    fn splat(&self, a: Self::T) -> Self::T;
    fn rot4(&self, a: Self::T) -> Self::T;
    fn rot8(&self, a: Self::T) -> Self::T;
}

/// Each op exact (through its own fast path when the host's float mode allows), on SPU words.
impl Ops for Fpu {
    type T = W;
    fn load(&self, w: W) -> W {
        w
    }
    fn store(&self, t: W) -> W {
        t
    }
    fn zero(&self) -> W {
        [0; 4]
    }
    fn fa(&mut self, a: W, b: W) -> W {
        self.fa4(a, b)
    }
    fn fs(&mut self, a: W, b: W) -> W {
        self.fs4(a, b)
    }
    fn fm(&mut self, a: W, b: W) -> W {
        self.fm4(a, b)
    }
    fn fma(&mut self, a: W, b: W, c: W) -> W {
        self.fma4(a, b, c)
    }
    fn fcgt(&self, a: W, b: W) -> W {
        fcgt(a, b)
    }
    fn selb(&self, a: W, b: W, c: W) -> W {
        selb(a, b, c)
    }
    fn splat(&self, a: W) -> W {
        splat(a)
    }
    fn rot4(&self, a: W) -> W {
        rotqbyi(a, 4)
    }
    fn rot8(&self, a: W) -> W {
        rotqbyi(a, 8)
    }
}

/// Host ops on one NEON block: the SPU's results while [`float::neon::Block::in_range`]
/// holds. Its results are finite with exponent-0 lanes +0, so the host's compare orders them
/// as the SPU's fcgt does (every compare in a box is between such results, or with 0).
#[cfg(target_arch = "aarch64")]
struct Neon(float::neon::Block);

#[cfg(target_arch = "aarch64")]
impl Ops for Neon {
    type T = core::arch::aarch64::uint32x4_t;
    #[inline(always)]
    fn load(&self, w: W) -> Self::T {
        float::neon::v(w)
    }
    #[inline(always)]
    fn store(&self, t: Self::T) -> W {
        float::neon::q(t)
    }
    #[inline(always)]
    fn zero(&self) -> Self::T {
        // SAFETY: NEON is part of the aarch64 baseline; no memory is touched.
        unsafe { core::arch::aarch64::vdupq_n_u32(0) }
    }
    #[inline(always)]
    fn fa(&mut self, a: Self::T, b: Self::T) -> Self::T {
        self.0.fa(a, b)
    }
    #[inline(always)]
    fn fs(&mut self, a: Self::T, b: Self::T) -> Self::T {
        self.0.fs(a, b)
    }
    #[inline(always)]
    fn fm(&mut self, a: Self::T, b: Self::T) -> Self::T {
        self.0.fm(a, b)
    }
    #[inline(always)]
    fn fma(&mut self, a: Self::T, b: Self::T, c: Self::T) -> Self::T {
        self.0.fma(a, b, c)
    }
    #[inline(always)]
    fn fcgt(&self, a: Self::T, b: Self::T) -> Self::T {
        use core::arch::aarch64::*;
        // SAFETY: as in `zero`.
        unsafe { vcgtq_f32(vreinterpretq_f32_u32(a), vreinterpretq_f32_u32(b)) }
    }
    #[inline(always)]
    fn selb(&self, a: Self::T, b: Self::T, c: Self::T) -> Self::T {
        // SAFETY: as in `zero`.
        unsafe { core::arch::aarch64::vbslq_u32(c, b, a) }
    }
    #[inline(always)]
    fn splat(&self, a: Self::T) -> Self::T {
        // SAFETY: as in `zero`.
        unsafe { core::arch::aarch64::vdupq_laneq_u32::<0>(a) }
    }
    #[inline(always)]
    fn rot4(&self, a: Self::T) -> Self::T {
        // SAFETY: as in `zero`.
        unsafe { core::arch::aarch64::vextq_u32::<1>(a, a) }
    }
    #[inline(always)]
    fn rot8(&self, a: Self::T) -> Self::T {
        // SAFETY: as in `zero`.
        unsafe { core::arch::aarch64::vextq_u32::<2>(a, a) }
    }
}

/// Host ops on one [`Loose`] block: the SPU's results while it is in range, but for the sign of
/// a zero, which nothing here sees (every compare in a box is between such results, or with 0).
#[cfg(target_arch = "x86_64")]
struct Host(super::spu_ops::Loose);

#[cfg(target_arch = "x86_64")]
impl Ops for Host {
    type T = simd::V;
    #[inline(always)]
    fn load(&self, w: W) -> Self::T {
        simd::v(w)
    }
    #[inline(always)]
    fn store(&self, t: Self::T) -> W {
        simd::w(t)
    }
    #[inline(always)]
    fn zero(&self) -> Self::T {
        simd::dup(0)
    }
    #[inline(always)]
    fn fa(&mut self, a: Self::T, b: Self::T) -> Self::T {
        self.0.fa(a, b)
    }
    #[inline(always)]
    fn fs(&mut self, a: Self::T, b: Self::T) -> Self::T {
        self.0.fs(a, b)
    }
    #[inline(always)]
    fn fm(&mut self, a: Self::T, b: Self::T) -> Self::T {
        self.0.fm(a, b)
    }
    #[inline(always)]
    fn fma(&mut self, a: Self::T, b: Self::T, c: Self::T) -> Self::T {
        self.0.fma(a, b, c)
    }
    #[inline(always)]
    fn fcgt(&self, a: Self::T, b: Self::T) -> Self::T {
        simd::fgt(a, b)
    }
    #[inline(always)]
    fn selb(&self, a: Self::T, b: Self::T, c: Self::T) -> Self::T {
        simd::sel(c, b, a)
    }
    #[inline(always)]
    fn splat(&self, a: Self::T) -> Self::T {
        simd::splat(a)
    }
    #[inline(always)]
    fn rot4(&self, a: Self::T) -> Self::T {
        simd::turn::<1>(a)
    }
    #[inline(always)]
    fn rot8(&self, a: Self::T) -> Self::T {
        simd::turn::<2>(a)
    }
}

/// The group's two blocks of four planes (x, y, z and w rows, at r3 and r3 + 0x40) and the
/// instance's matrix (three rows and the translation, at r4).
struct Frame {
    planes: [[W; 4]; 2],
    m: [W; 4],
}

/// A box from its centre and half extents, the whole instance's (0x270 to 0x530) or a
/// sub-part's (0x564 to 0x7F8; the same code): its eight corners through the matrix, each
/// plane's farthest corner, and fcgt(the nearer of the two blocks', 0), a lane per plane (r6
/// and r66). The ops and their operands are the lifted ones; only their order, which no result
/// depends on, is not.
#[inline(always)]
fn boxed<O: Ops>(o: &mut O, c: &Frame, centre: W, ext: W) -> W {
    let m = load4(o, &c.m);
    let (p, e) = (xyz(o, o.load(centre)), xyz(o, o.load(ext)));
    let mut mid = m[3];
    for k in 0..3 {
        mid = o.fma(m[k], p[k], mid);
    }
    // Corner i adds half extent k when its bit 2 - k is clear and subtracts it when set.
    let mut k = [mid; 8];
    for b in 0..3 {
        let half = o.fm(m[b], e[b]);
        let bit = 4 >> b;
        for i in (0..8).step_by(2 * bit) {
            k[i | bit] = o.fs(k[i], half);
            k[i] = o.fa(k[i], half);
        }
    }
    // Loops, not `map`: its closures don't inline across the whole box.
    let mut kx = [[mid; 3]; 8];
    for i in 0..8 {
        kx[i] = xyz(o, k[i]);
    }
    let k = kx;
    let [b, a] = farthest(o, &k, &c.planes);
    let gt = o.fcgt(b, a);
    let near = o.selb(b, a, gt);
    let zero = o.zero();
    let x = o.fcgt(near, zero);
    o.store(x)
}

#[inline(always)]
fn load4<O: Ops>(o: &O, w: &[W; 4]) -> [O::T; 4] {
    [o.load(w[0]), o.load(w[1]), o.load(w[2]), o.load(w[3])]
}

/// A vector's x, y and z, each splat.
#[inline(always)]
fn xyz<O: Ops>(o: &O, v: O::T) -> [O::T; 3] {
    [o.splat(v), o.splat(o.rot4(v)), o.splat(o.rot8(v))]
}

/// Each plane's largest distance over the corners, both blocks side by side (as the lifted
/// code interleaves them): from the last corner down, the farther of each and the farthest so
/// far.
#[inline(always)]
fn farthest<O: Ops>(o: &mut O, k: &[[O::T; 3]; 8], planes: &[[W; 4]; 2]) -> [O::T; 2] {
    let pl = [load4(o, &planes[0]), load4(o, &planes[1])];
    let dist = |o: &mut O, k: &[O::T; 3], [x, y, z, w]: [O::T; 4]| {
        let d = o.fma(k[0], x, w);
        let d = o.fma(k[1], y, d);
        o.fma(k[2], z, d)
    };
    let mut acc = [dist(o, &k[7], pl[0]), dist(o, &k[7], pl[1])];
    for k in k[..7].iter().rev() {
        for (acc, pl) in acc.iter_mut().zip(pl) {
            let d = dist(o, k, pl);
            let gt = o.fcgt(*acc, d);
            *acc = o.selb(d, *acc, gt);
        }
    }
    acc
}

/// A box on one vector block under the SPU float mode (`fast`), or op by op.
#[inline(always)]
fn exact(f: Fpu, fast: bool, c: &Frame, centre: W, ext: W) -> W {
    #[cfg(target_arch = "aarch64")]
    if fast {
        let mut n = Neon(float::neon::Block::new());
        let x = boxed(&mut n, c, centre, ext);
        if n.0.in_range() {
            return x;
        }
    }
    #[cfg(target_arch = "x86_64")]
    if fast {
        let mut h = Host(super::spu_ops::Loose::new());
        let x = boxed(&mut h, c, centre, ext);
        if h.0.in_range() {
            return x;
        }
    }
    let _ = fast;
    each_op(f, c, centre, ext)
}

/// A box op by op.
#[cold]
#[inline(never)]
fn each_op(f: Fpu, c: &Frame, centre: W, ext: W) -> W {
    boxed(&mut { f }, c, centre, ext)
}

/// Whether a box passes: gb, ceqi 15, sfi 0 give 1 when every lane is in front (0x52C and
/// 0x7FC).
#[inline(always)]
fn pass(f: Fpu, fast: bool, c: &Frame, centre: W, ext: W) -> bool {
    gb(exact(f, fast, c, centre, ext))[0] == 15
}

/// With more sub-parts, which have no bits left, it runs lifted.
pub(super) const MAX_PARTS: u32 = 64;

/// The box test from its entry: r3 as the lifted function returns it, the rest of the
/// registers untouched. False: not taken (too many sub-parts); the lifted function runs.
pub fn test(ls: &Ls, r: &mut Regs, f: Fpu) -> bool {
    if r[8][0] > MAX_PARTS {
        return false;
    }
    let whole = [r[5][0], r[6][0]];
    r[3] = parts(ls, f, r[3][0], r[4][0], whole, r[7][0], r[8][0]);
    true
}

/// The box test: the planes at `p3`, the matrix at `p4`, the whole instance's box (its centre and
/// half extents, or none at 0) and the `n` sub-parts' at `list`. What the function leaves in r3.
pub fn parts(ls: &Ls, f: Fpu, p3: u32, p4: u32, whole: [u32; 2], list: u32, n: u32) -> W {
    simd::wide!(tests(ls, f, p3, p4, whole, list, n))
}

/// [`parts`], for [`simd::wide!`].
#[inline(always)]
fn tests(ls: &Ls, f: Fpu, p3: u32, p4: u32, [p5, p6]: [u32; 2], list: u32, n: u32) -> W {
    let q = |a: u32| ls.q(a).0;
    let rows = |a: u32| std::array::from_fn(|i| q(a.wrapping_add(0x10 * i as u32)));
    let c = Frame {
        planes: [rows(p3), rows(p3.wrapping_add(0x40))],
        m: rows(p4),
    };
    let fast = simd::truncates();
    if p5 != 0 {
        if !pass(f, fast, &c, q(p5), q(p6)) {
            return [0; 4];
        }
        if list == 0 {
            // 0x534: andi 255, rotqmbyi -4.
            return [0, 1, 0, 0];
        }
    }
    // 0x548: the parts, a bit each in the first two words. The SPU code makes the bit from the test
    // with a shuffle of its image's (0x3690).
    let mut shown = 0u64;
    for i in 0..n.min(64) {
        let at = list.wrapping_add(32 * i);
        shown |= u64::from(pass(f, fast, &c, q(at.wrapping_add(0x10)), q(at))) << i;
    }
    [(shown >> 32) as u32, shown as u32, 0, 0]
}

/// [`test`] with the calling thread's float mode, for the FFI layer.
pub fn run(ls: &mut Ls, r: &mut Regs) -> i32 {
    i32::from(test(ls, r, Fpu::current()))
}

#[cfg(all(test, any(target_arch = "aarch64", target_arch = "x86_64")))]
mod tests {
    use super::*;
    use crate::jobs::spu_ops::Rng;

    /// A box on one vector block, whenever the block stays in range, against every op exact.
    #[test]
    fn the_vector_boxes_are_the_exact_ones() {
        simd::in_spu_mode(|| {
            let mut g = Rng(0x2545_F491_4F6C_DD1D);
            let (mut fast, mut pass) = (0, 0);
            for case in 0..40_000 {
                let mut q = |m| g.q(m);
                let c = Frame {
                    planes: [
                        [q(1.0), q(1.0), q(1.0), q(50.0)],
                        [q(1.0), q(1.0), q(1.0), q(50.0)],
                    ],
                    m: [q(1.0), q(1.0), q(1.0), q(30.0)],
                };
                let (a, b) = (g.q(10.0), g.q(5.0));
                let want = boxed(&mut Fpu::exact(), &c, a, b);
                #[cfg(target_arch = "aarch64")]
                let mut n = Neon(float::neon::Block::new());
                #[cfg(target_arch = "x86_64")]
                let mut n = Host(crate::jobs::spu_ops::Loose::new());
                let got = simd::wide!(boxed(&mut n, &c, a, b));
                if n.0.in_range() {
                    fast += 1;
                    pass += usize::from(gb(got)[0] == 15);
                    assert_eq!(got, want, "case {case}");
                }
            }
            assert!(fast > 10_000 && pass > 100, "{fast} {pass}");
        });
    }
}
