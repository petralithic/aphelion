//! The vertex-transform job's two loops as the whole job ([`super::vtx_job`]) runs them.
//!
//! The leaves in [`super::vtx`] keep the SPU's layout because lifted code may stand between them.
//! In the whole job nothing else reads the transformed vertices, so these keep them in the host's
//! byte order, in the same place, until the job ends ([`settle`]). They need NEON and the SPU's
//! float mode; elsewhere they take nothing.

use perihelion_runtime::spu::ls::{Ls, View};

use super::spu_ops::W;

/// Whether there are loops here that read main memory in place.
pub const IN_PLACE: bool = cfg!(target_arch = "aarch64");

#[cfg(target_arch = "aarch64")]
pub use neon::{cull, settle, transform};

#[cfg(not(target_arch = "aarch64"))]
pub use none::{cull, settle, transform};

#[cfg(not(target_arch = "aarch64"))]
mod none {
    use super::{Ls, View, W};
    pub fn transform(_: &mut Ls, _: View, _: u32, _: u32, _: &[W; 4]) -> Option<u32> {
        None
    }
    pub fn cull(_: &mut Ls, _: View, _: [u32; 2], _: u32, _: u32, _: [bool; 2]) -> Option<u32> {
        None
    }
    pub fn settle(_: &mut Ls, _: u32, _: u32) {}
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use core::arch::aarch64::*;

    use perihelion_runtime::spu::{float::host_truncates, ls::LS_SIZE};

    use super::super::simd::transpose;
    use super::{Ls, View, W};

    const SIZE: u32 = LS_SIZE as u32;
    /// The most vertices the transformed ones' stretch of local store has room for.
    const SLOTS: u32 = 3072;

    /// Where four packed vertices' x, y and z are: first two vertices' from the 32 bytes at the
    /// first one, a halfword each in host order, then one axis of four from two of those, in the
    /// high half of a word each.
    const PAIR: [u8; 16] = [1, 0, 21, 20, 3, 2, 23, 22, 5, 4, 25, 24, O, O, O, O];
    const AXIS: [[u8; 16]; 3] = [
        [O, O, 0, 1, O, O, 2, 3, O, O, 16, 17, O, O, 18, 19],
        [O, O, 4, 5, O, O, 6, 7, O, O, 20, 21, O, O, 22, 23],
        [O, O, 8, 9, O, O, 10, 11, O, O, 24, 25, O, O, 26, 27],
    ];
    /// A lookup's zero.
    const O: u8 = 0xFF;

    #[inline(always)]
    fn fv(x: uint32x4_t) -> float32x4_t {
        // SAFETY: NEON is part of the aarch64 baseline, and this touches no memory.
        unsafe { vreinterpretq_f32_u32(x) }
    }
    /// `x` with the SPU's one zero: adding 0 to a -0 makes it +0.
    #[inline(always)]
    fn flush(x: float32x4_t) -> uint32x4_t {
        // SAFETY: as in [`fv`].
        unsafe { vreinterpretq_u32_f32(vaddq_f32(x, vdupq_n_f32(0.0))) }
    }

    /// `n` packed vertices at the start of `from` through `rows` to `to`, as 0x120 does, but in the
    /// host's byte order, with zeros of either sign and the last flag's byte twice (what [`settle`]
    /// puts right). Returns how many it wrote (`n` made up to a multiple of four), or none when it
    /// doesn't take the run: a matrix so large that a triangle's determinant could leave the
    /// host's range, addresses the SPU would round, or vertices past the view.
    #[inline(always)]
    pub fn transform(ls: &mut Ls, from: View, to: u32, n: u32, rows: &[W; 4]) -> Option<u32> {
        let slots = n.next_multiple_of(4);
        // Every x, y and z is under 2^15, so with entries under 2^23 each result is under 2^40,
        // and no product of three nor sum of six then reaches 2^123.
        let bounded = rows.iter().flatten().all(|&m| (m >> 23) & 0xFF < 127 + 23);
        let round = from.as_ptr().addr() & 3 == 0 && to & 15 == 0;
        let fits = slots <= SLOTS && to + 16 * SLOTS <= SIZE && 20 * n <= from.len();
        if !(bounded && round && fits && host_truncates()) {
            return None;
        }
        // A view of whole lines mostly has the last four's room too: what is there past the last
        // vertex goes where nothing reads, as in local store.
        let whole = if 20 * slots <= from.len() {
            slots
        } else {
            n & !3
        };
        // SAFETY: `fits` keeps the stores inside local store. The whole fours are in the view, and
        // so are the vertices left, which are padded on the stack.
        unsafe {
            let to = ls.as_ptr().cast_mut().add(to as usize);
            vertices(from.as_ptr(), to, whole, rows);
            if whole != slots {
                let mut last = [0u8; 80];
                let left = from.as_ptr().add(20 * whole as usize);
                left.copy_to_nonoverlapping(last.as_mut_ptr(), 20 * (n - whole) as usize);
                vertices(last.as_ptr(), to.add(16 * whole as usize), 4, rows);
            }
        }
        Some(slots)
    }

    /// [`transform`]'s loop.
    ///
    /// # Safety
    /// `slots` is a multiple of four, `p` holds that many packed vertices and `o` has room for as
    /// many transformed ones, apart from them.
    #[inline(always)]
    unsafe fn vertices(mut p: *const u8, mut o: *mut u8, slots: u32, rows: &[W; 4]) {
        // SAFETY: the caller's contract.
        unsafe {
            let pair = vld1q_u8(PAIR.as_ptr());
            let axes = AXIS.map(|a| vld1q_u8(a.as_ptr()));
            let m = rows.map(|r| fv(vld1q_u32(r.as_ptr())));
            for _ in 0..slots / 4 {
                let two =
                    |p: *const u8| vqtbl2q_u8(uint8x16x2_t(vld1q_u8(p), vld1q_u8(p.add(16))), pair);
                let both = uint8x16x2_t(two(p), two(p.add(40)));
                let [x, y, z] =
                    axes.map(|a| vcvtq_n_f32_s32::<16>(vreinterpretq_s32_u8(vqtbl2q_u8(both, a))));
                let [x, y, z, w] = m.map(|m| {
                    let t = vfmaq_laneq_f32::<0>(vdupq_laneq_f32::<3>(m), x, m);
                    vfmaq_laneq_f32::<2>(vfmaq_laneq_f32::<1>(t, y, m), z, m)
                });
                // An axis' flags: the sign of its distance from -w (z's own sign), then whether
                // it is past w.
                let flags = |c, from| vsriq_n_u32::<1>(flush(from), vcgtq_f32(c, w));
                let (fx, fy) = (flags(x, vaddq_f32(x, w)), flags(y, vaddq_f32(y, w)));
                let f = vsriq_n_u32::<16>(vsriq_n_u32::<8>(fx, fy), flags(z, z));
                let [x, y, w] = [x, y, w].map(|c| vreinterpretq_u32_f32(c));
                for (k, q) in transpose([f, x, y, w]).into_iter().enumerate() {
                    vst1q_u32(o.add(16 * k).cast(), q);
                }
                (p, o) = (p.add(80), o.add(64));
            }
        }
    }

    /// Makes the first `n` vertices [`transform`] left at `at` what the SPU leaves there.
    pub fn settle(ls: &mut Ls, at: u32, n: u32) {
        assert!(at + 16 * n <= SIZE);
        for i in 0..n {
            // SAFETY: inside local store, as just checked.
            unsafe {
                let p = ls.as_ptr().cast_mut().add((at + 16 * i) as usize);
                let q = vld1q_u32(p.cast());
                let flags = vandq_u32(q, vdupq_n_u32(!0xFF));
                let q = vcopyq_laneq_u32::<0, 0>(flush(fv(q)), flags);
                vst1q_u8(p, vrev32q_u8(vreinterpretq_u8_u32(q)));
            }
        }
    }

    /// For each choice of four triangles (bit t: triangle t stays), which of their 24 index
    /// bytes come first, and last how many those are.
    static PACK: [[u8; 32]; 16] = {
        let mut t = [[O; 32]; 16];
        let mut i = 0;
        while i < 16 * 24 {
            let (m, from) = (i / 24, i % 24);
            if from == 0 {
                t[m][31] = 0;
            }
            if m >> (from / 6) & 1 != 0 {
                t[m][t[m][31] as usize] = from as u8;
                t[m][31] += 1;
            }
            i += 1;
        }
        t
    };

    /// 0x3D0 for the whole job: the `n` indices at the start of `from` to `to` without the triangles
    /// that go, by the `slots` vertices [`transform`] left at `corners`. When `from` is in local
    /// store (`whole_turns`) the bytes it leaves are the SPU's; when not, zeros follow the kept ones
    /// to the quadword's end only, which goes to main memory with them. None when it doesn't take
    /// the run (indices past the view, one past those vertices, or stretches that meet), with nothing
    /// written that 0x3D0 wouldn't write over.
    #[inline(always)]
    pub fn cull(
        ls: &mut Ls,
        from: View,
        [to, corners]: [u32; 2],
        n: u32,
        slots: u32,
        [mirrored, whole_turns]: [bool; 2],
    ) -> Option<u32> {
        let bytes = 48 * n.div_ceil(24);
        let round = (from.as_ptr().addr() | to as usize) & 1 == 0 && corners & 15 == 0;
        let apart = corners + 16 * SLOTS <= to && to + bytes + 0x40 <= SIZE;
        let fits = slots <= SLOTS && 2 * n <= from.len();
        // Where the indices end in local store: zeros follow, to the next quadword and three more.
        let at = from.as_ptr().addr().wrapping_sub(ls.as_ptr().addr());
        let end = at.wrapping_add(2 * n as usize);
        let clear = !whole_turns || end.saturating_add(0x40) <= to as usize;
        if !(round && apart && fits && clear && host_truncates()) {
            return None;
        }
        let run = if mirrored {
            turns::<true>
        } else {
            turns::<false>
        };
        let (whole, rest) = (48 * (n / 24) as usize, 2 * (n % 24) as usize);
        // SAFETY: as just checked, the whole turns' indices are in the view, and so are the ones
        // left, which zeros follow as they do in local store. The kept ones and the vertices are
        // inside local store and apart.
        unsafe {
            let ls = ls.as_ptr().cast_mut();
            let (v, kept) = (ls.add(corners as usize), ls.add(to as usize));
            let mut last = [vdupq_n_u8(0); 3];
            let left = from.as_ptr().add(whole);
            if whole_turns {
                ls.add(end).write_bytes(0, (end & !15) + 0x40 - end);
            } else if whole + 48 <= from.len() as usize {
                for (k, q) in last.iter_mut().enumerate() {
                    let keep = vld1q_u8(KEEP.as_ptr().add(48 - rest + 16 * k));
                    *q = vandq_u8(vld1q_u8(left.add(16 * k)), keep);
                }
            } else {
                left.copy_to_nonoverlapping(last.as_mut_ptr().cast(), rest);
            }
            let last = if whole_turns {
                (!0, left)
            } else {
                (whole, last.as_ptr().cast())
            };
            let (last, next) = run(from.as_ptr(), v, kept, bytes as usize, slots, last)?;
            let after = kept.add(next as usize);
            if !whole_turns {
                vst1q_u8(after, vdupq_n_u8(0));
            } else if n != 0 {
                // To the end of the last turn's four quadwords.
                after.write_bytes(0, (((to + last) & !15) + 0x40 - (to + next)) as usize);
            }
            Some((next / 2).min(n))
        }
    }

    /// From 48 less n on: ones for the first n bytes of 48, then zeros.
    static KEEP: [u8; 96] = {
        let mut k = [0; 96];
        let mut i = 0;
        while i < 48 {
            k[i] = 0xFF;
            i += 1;
        }
        k
    };

    /// [`cull`]'s turns of eight triangles, 48 of the `bytes` each. Returns how far into `out` the
    /// last one started and where it ended, or none on an index not under `slots`.
    ///
    /// # Safety
    /// `idx` holds `bytes`, but for the turn at `whole`, which `rest` holds; `v` holds `slots`
    /// vertices (at most [`SLOTS`]), and `out` has room for `bytes` and is apart from both.
    unsafe fn turns<const MIRRORED: bool>(
        idx: *const u8,
        v: *const u8,
        out: *mut u8,
        bytes: usize,
        slots: u32,
        (whole, rest): (usize, *const u8),
    ) -> Option<(u32, u32)> {
        let (mut last, mut next) = (0, 0);
        let turn = |t| {
            if t == whole {
                rest
            } else {
                idx.wrapping_add(t)
            }
        };
        // SAFETY: the caller's contract, and every index is under `slots` once that's checked.
        // What is stored past the kept indices is under 48 bytes from where the turn started.
        unsafe {
            let mut most = [vdupq_n_u16(0); 3];
            for t in (0..bytes).step_by(48) {
                let idx = turn(t);
                for (k, m) in most.iter_mut().enumerate() {
                    let i = vrev16q_u8(vld1q_u8(idx.add(16 * k)));
                    *m = vmaxq_u16(*m, vreinterpretq_u16_u8(i));
                }
            }
            let most = vmaxq_u16(most[0], vmaxq_u16(most[1], most[2]));
            if u32::from(vmaxvq_u16(most)) >= slots {
                return None;
            }
            for t in (0..bytes).step_by(48) {
                last = next;
                let idx = turn(t);
                for i in [idx, idx.add(24)] {
                    let pack = PACK.get_unchecked(stay::<MIRRORED>(i, v) as usize).as_ptr();
                    let rest = vreinterpretq_u8_u64(vld1q_dup_u64(i.add(16).cast()));
                    let four = uint8x16x2_t(vld1q_u8(i), rest);
                    let o = out.add(next as usize);
                    vst1q_u8(o, vqtbl2q_u8(four, vld1q_u8(pack)));
                    vst1_u8(o.add(16), vqtbl2_u8(four, vld1_u8(pack.add(16))));
                    next += u32::from(*pack.add(31));
                }
            }
        }
        Some((last, next))
    }

    /// Which of the four triangles whose 12 indices are at `idx` stay, a bit each (0x3D0's tests,
    /// see [`super::super::vtx::cull`]).
    ///
    /// # Safety
    /// As for [`turns`].
    #[inline(always)]
    unsafe fn stay<const MIRRORED: bool>(idx: *const u8, v: *const u8) -> u32 {
        // SAFETY: the caller's contract.
        unsafe {
            let w: [_; 3] = std::array::from_fn(|k| {
                u64::from_be_bytes(idx.add(8 * k).cast::<[u8; 8]>().read())
            });
            // Corner c of the four, a lane each: flags, x, y, w.
            let corner = |c: usize| {
                transpose(std::array::from_fn(|t| {
                    let k = 3 * t + c;
                    let i = w[k / 4] >> (48 - 16 * (k % 4)) & 0xFFFF;
                    vld1q_u32(v.add(16 * i as usize).cast())
                }))
                .map(fv)
            };
            let (a, b, c) = (corner(0), corner(1), corner(2));
            // The determinant, negated: rounding toward zero is the same either way.
            let minor = |i: usize, j: usize| vfmsq_f32(vmulq_f32(b[j], c[i]), b[i], c[j]);
            let (mw, my, mx) = (minor(1, 2), minor(3, 1), minor(2, 3));
            let d = vfmaq_f32(vfmaq_f32(vmulq_f32(mx, a[1]), my, a[2]), mw, a[3]);
            let faces = if MIRRORED {
                vcgtzq_f32(d)
            } else {
                vclezq_f32(d)
            };
            let [fa, fb, fc] = [a[0], b[0], c[0]].map(|f| vreinterpretq_u32_f32(f));
            let stays = vandq_u32(faces, vceqzq_u32(vandq_u32(vandq_u32(fa, fb), fc)));
            vaddvq_u32(vandq_u32(stays, vld1q_u32([1, 2, 4, 8].as_ptr())))
        }
    }
}
