//! The moby bounds job (SPU job GUID 429DE002), batch function at local store 0x168.
//!
//! The PPU hands the job a descriptor of moby groups and two camera quaternions. For each
//! group of mobies the batch function:
//!
//! 1. gets the group's moby index list, local bounding spheres and visibility masks, and
//!    gathers each listed moby's 64-byte matrix with a DMA list;
//! 2. puts every visible moby's local sphere into world space (its matrix times the group's
//!    scaled transform), keeping the largest row length as the radius scale, and grows a box
//!    around them;
//! 3. fits one sphere around the visible spheres (Ritter's method, starting from the box
//!    centre and 0.8 of its largest half extent) and puts it at the group's moby + 0x70 and
//!    at the group's copy of it;
//! 4. rotates the spheres into camera space by one of the two camera matrices and puts the
//!    box around them (moby + 0xA0 and + 0xB0);
//! 5. lists the moby (and how far its sphere moved) when the sphere moved more than 0.05.
//!
//! This is the SPU code op for op: same float ops in the same order (SPU truncating
//! arithmetic through [`Fpu`]), same local store writes (the register saves, the frame
//! temporaries, the DMA list and the in-place sphere compaction), same DMA in the same
//! order. Only the registers the caller relies on are set: r3 (the new end of the moved
//! list) and the callee-saved r80..r127, which keep their values as the SPU's epilogue
//! restores them.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::{Ls, Mfc, cmd};

const ONE: u32 = 0x3F80_0000;
const HALF: u32 = 0x3F00_0000;
const POINT8: u32 = 0x3F4C_CCCC;
const BIG: u32 = 0x4974_23F0; // 999999.0
const NBIG: u32 = 0xC974_23F0; // -999999.0
const TINY: u32 = 0x3586_37BB; // 1e-6: below this squared distance a centre doesn't move
const MOVED: u32 = 0x3D4C_CCCC; // 0.05

/// Local store layout of the job image.
const GROUPS: u32 = 0x5380; // the batch of 96-byte group records
const GROUP_SIZE: u32 = 96;
const INPUT: u32 = 0x8380; // index list, spheres, masks of the group being done
const DMA_LIST: u32 = 0xAC80;
const MATRICES: u32 = 0xB900;
const CAMERA: u32 = 0x1300; // two 3x4 camera matrices, 48 bytes apart

/// 1/sqrt(x) as the SPU code computes it: frsqest, fi and one Newton step.
#[inline(always)]
fn rsqrt(f: Fpu, x: u32) -> u32 {
    let e = float::fi(x, float::frsqest(x));
    let e2 = f.fm(e, e);
    let h = f.fm(e, HALF);
    let t = f.fnms(x, e2, ONE);
    f.fma(t, h, e)
}

/// (x*x + y*y) + z*z of words 0 to 2, the squares as one four-lane op (word 3's square is
/// thrown away).
#[inline(always)]
fn len2(f: Fpu, v: Q) -> u32 {
    let [xx, yy, zz, _] = v.fm(v, f).0;
    f.fa(f.fa(xx, yy), zz)
}

/// One matrix row `r` times the group's scaled transform `t` (rows a, b, c and d).
/// A function rather than a closure so it inlines into the moby loop.
#[inline(always)]
fn row(f: Fpu, t: &[Q; 4], r: Q) -> Q {
    let [a, b, c, d] = *t;
    d.fma(
        r.lane(3),
        c.fma(r.lane(2), b.fma(r.lane(1), a.fm(r.lane(0), f), f), f),
        f,
    )
}

/// [`len2`] of `a`, `b` and `c` in lanes 0 to 2, as one op per step on four lanes
/// instead of three scalar chains (lane 3 is 0 * 0 + ...: 0). Same ops per lane, same bits.
#[inline(always)]
fn len2x3(f: Fpu, a: Q, b: Q, c: Q) -> [u32; 4] {
    let col = |i: usize| Q([a.0[i], b.0[i], c.0[i], 0]);
    let (x, y, z) = (col(0), col(1), col(2));
    x.fm(x, f).fa(y.fm(y, f), f).fa(z.fm(z, f), f).0
}

/// The float work of one moby (its four world rows, the sphere's centre and the squared
/// lengths of rows 0 to 2) through Perihelion's NEON fast path ([`float::neon::Block`]), for
/// a thread whose FPCR truncates and flushes like the SPU ([`float::host_truncates`]): the
/// same ops in the same order as [`row`], the centre's fma chain and [`len2x3`]. The row and
/// centre chains run unflushed and are flushed once at the end, as in `render_mats`. When
/// any lane of any op is outside [`Fpu`]'s fast-path rule it returns `None` and the moby is
/// done exactly; nothing is stored either way, so the result is the SPU's.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn moby_neon(t: &[float::neon::V; 4], m: [Q; 4], s: Q) -> Option<([Q; 3], Q, [u32; 4])> {
    use core::arch::aarch64::*;
    use float::neon::{Block, V, flush, q, v};

    /// Lane `K` of `x` in all four lanes.
    #[inline(always)]
    fn lane<const K: i32>(x: V) -> V {
        // SAFETY: NEON is part of the aarch64 baseline; no memory is touched.
        unsafe { vdupq_laneq_u32::<K>(x) }
    }

    #[inline(always)]
    fn row(k: &mut Block, t: &[V; 4], r: V) -> V {
        let x = k.fm_unflushed(t[0], lane::<0>(r));
        let x = k.fma_unflushed(t[1], lane::<1>(r), x);
        let x = k.fma_unflushed(t[2], lane::<2>(r), x);
        flush(k.fma_unflushed(t[3], lane::<3>(r), x))
    }

    let mut k = Block::new();
    let w0 = row(&mut k, t, v(m[0].0));
    let w1 = row(&mut k, t, v(m[1].0));
    let w2 = row(&mut k, t, v(m[2].0));
    let w3 = row(&mut k, t, v(m[3].0));
    let s = v(s.0);
    let c = k.fma_unflushed(w0, lane::<0>(s), w3);
    let c = k.fma_unflushed(w1, lane::<1>(s), c);
    let centre = flush(k.fma_unflushed(w2, lane::<2>(s), c));
    let (w0, w1, w2) = (q(w0), q(w1), q(w2));
    let col = |i: usize| v([w0[i], w1[i], w2[i], 0]);
    let (x, y, z) = (col(0), col(1), col(2));
    let (xx, yy, zz) = (k.fm(x, x), k.fm(y, y), k.fm(z, z));
    let xy = k.fa(xx, yy);
    let n = k.fa(xy, zz);
    k.in_range()
        .then(|| ([Q(w0), Q(w1), Q(w2)], Q(q(centre)), q(n)))
}

/// Per lane, `a` where a > b, else `b` (fcgt then selb).
#[inline(always)]
fn fmax(a: Q, b: Q) -> Q {
    b.sel(a, a.fcgt(b))
}

/// Per lane, `b` where a > b, else `a`.
#[inline(always)]
fn fmin(a: Q, b: Q) -> Q {
    a.sel(b, a.fcgt(b))
}

/// The batch function: r3 groups at [`GROUPS`], r4 the end of the moved list in local
/// store. Returns with r3 the list's new end, as the SPU code does.
pub fn batch(ls: &mut Ls, gpr: &mut [[u32; 4]; 128], mfc: &mut (impl Mfc + ?Sized), f: Fpu) {
    let r1 = gpr[1][0];
    // The prologue's register saves and back chain.
    for k in 80..=121u32 {
        ls.set_q(r1.wrapping_sub((k - 79) * 16), Q(gpr[k as usize]));
    }
    ls.set_q(r1.wrapping_add(0x10), Q(gpr[0]));
    let frame = r1.wrapping_sub(0x300);
    ls.set_q(frame, Q(gpr[1]));

    let groups = gpr[3][0];
    let mut out = Q(gpr[4]);
    let mut g = GROUPS;
    let fast = float::host_truncates();
    for _ in 0..groups {
        group(ls, mfc, f, fast, g, frame, &mut out);
        g = g.wrapping_add(GROUP_SIZE);
    }
    gpr[3] = out.0;
}

fn group(
    ls: &mut Ls,
    mfc: &mut (impl Mfc + ?Sized),
    f: Fpu,
    fast: bool,
    g: u32,
    frame: u32,
    out: &mut Q,
) {
    // The group record.
    let q10 = ls.q(g + 0x10);
    let flags = q10.0[0];
    let moby = flags & 0x7FFF_FFFE;
    ls.set_q(g + 0x10, Q([moby, q10.0[1], q10.0[2], q10.0[3]]));
    let camera = flags & 1;
    let n = ls.w(g + 0x0C);
    let index_ea = ls.w(g + 0x08);
    let matrix_ea = ls.w(g + 0x14);
    let copy_ea = ls.w(g + 0x18);
    let box_ea = ls.w(g + 0x1C);
    let q50 = ls.q(g + 0x50);
    let scale = q50.lane(3);
    let a = ls.q(g + 0x20).fm(scale, f);
    let b = ls.q(g + 0x30).fm(scale, f);
    let c = ls.q(g + 0x40).fm(scale, f);
    let d = Q([q50.0[0], q50.0[1], q50.0[2], ONE]);

    // Index list, spheres and masks in one GET; the group's previous sphere beside it.
    let index_bytes = n.wrapping_add(n).wrapping_add(15) & !15;
    let mask_at = index_bytes.wrapping_add(n << 4);
    let total = mask_at.wrapping_add(n.wrapping_shl(3).wrapping_add(15) & !15);
    mfc.dma(ls, INPUT, index_ea, total, 0, cmd::GET);
    mfc.dma(ls, frame + 0x20, copy_ea, 16, 0, cmd::GET);
    mfc.wait_all(1);

    // Gather the listed mobies' matrices.
    let mut list = DMA_LIST;
    for i in 0..n {
        let idx = ls.h(INPUT.wrapping_add(i.wrapping_mul(2))) as u32;
        ls.set_w(list, 64);
        ls.set_w(list.wrapping_add(4), matrix_ea.wrapping_add(idx << 6));
        list = list.wrapping_add(8);
    }
    mfc.dma(
        ls,
        MATRICES,
        DMA_LIST,
        list.wrapping_sub(DMA_LIST),
        0,
        cmd::GETL,
    );
    mfc.wait_all(1);

    // World spheres, compacted in place over the local ones, and the box around them.
    let spheres = INPUT.wrapping_add(index_bytes);
    let gmask = ls.q(g);
    let (gm0, gm1) = (gmask.0[0], gmask.0[1]);
    let mut hi = Q::splat(NBIG);
    let mut lo = Q::splat(BIG);
    let mut rd = spheres;
    let mut wr = spheres;
    let mut masks = INPUT.wrapping_add(mask_at);
    let t = [a, b, c, d];
    #[cfg(target_arch = "aarch64")]
    let tv = t.map(|q| float::neon::v(q.0));
    for i in 0..n {
        let m = MATRICES.wrapping_add(i.wrapping_mul(64));
        let rows = [ls.q(m), ls.q(m + 16), ls.q(m + 32), ls.q(m + 48)];
        let s = ls.q(rd);
        #[cfg(target_arch = "aarch64")]
        let quick = if fast { moby_neon(&tv, rows, s) } else { None };
        #[cfg(not(target_arch = "aarch64"))]
        let quick = {
            let _ = fast;
            None
        };
        let ([w0, w1, w2], centre, [n0, n1, n2, _]) = quick.unwrap_or_else(|| {
            let [w0, w1, w2, w3] = rows.map(|r| row(f, &t, r));
            let centre = w2.fma(s.lane(2), w1.fma(s.lane(1), w0.fma(s.lane(0), w3, f), f), f);
            ([w0, w1, w2], centre, len2x3(f, w0, w1, w2))
        });
        rd = rd.wrapping_add(16);
        // The masks start on a quadword and are two words each, so a mask never
        // straddles quadwords: read its two words where they are.
        let (mk0, mk1) = (ls.w(masks), ls.w(masks.wrapping_add(4)));
        masks = masks.wrapping_add(8);

        let m01 = if (n0 as i32) > (n1 as i32) { n0 } else { n1 };
        let longest = if (m01 as i32) > (n2 as i32) { m01 } else { n2 };
        let radius_scale = if float::fcgt(longest, 0) != 0 {
            f.fm(rsqrt(f, longest), longest)
        } else {
            0
        };
        let sphere = Q([
            centre.0[0],
            centre.0[1],
            centre.0[2],
            f.fm(s.0[3], radius_scale),
        ]);
        ls.set_q(wr, sphere);

        let seen = (mk0 & gm0) | (mk1 & gm1) != 0;
        let placed = w0.orx() != 0 && w1.orx() != 0 && w2.orx() != 0;
        if seen && placed {
            wr = wr.wrapping_add(16);
            let r = sphere.lane(3);
            hi = fmax(hi, sphere.fa(r, f));
            lo = fmin(lo, sphere.fs(r, f));
        }
    }
    let count = (wr.wrapping_sub(spheres) as i32 >> 4) as u32;

    // Ritter's sphere around them.
    let mid = lo.fa(hi, f).fm(Q::splat(HALF), f);
    let half = hi.fs(mid, f);
    let [hx, hy, hz, _] = half.0;
    let x_over_y = float::fcgt(hx, hy) != 0;
    let xy = if x_over_y { hx } else { hy };
    let start = if float::fcgt(xy, hz) == 0 {
        hz
    } else if !x_over_y {
        hy
    } else {
        hx
    };
    let mut radius = f.fm(start, POINT8);
    let mut centre = mid;
    let mut p = spheres;
    for _ in 0..count {
        let s = ls.q(p);
        p = p.wrapping_add(16);
        let dv = s.fs(centre, f);
        let sr = s.0[3];
        let d2 = len2(f, dv);
        let close = float::fcgt(TINY, d2) != 0;
        let inv = rsqrt(f, d2);
        let dist = f.fm(d2, inv);
        let reach = f.fa(dist, radius);
        let far = f.fa(dist, sr);
        if float::fcgt(sr, reach) != 0 {
            // This sphere holds the whole bound: it becomes the bound.
            centre = s;
            radius = sr;
            continue;
        }
        if float::fcgt(far, radius) != 0 {
            radius = f.fm(f.fa(radius, far), HALF);
            if !close {
                let k = f.fm(f.fs(far, radius), inv);
                centre = dv.fma(Q::splat(k), centre, f);
            }
        }
    }
    let bound = if count == 0 {
        d
    } else {
        Q([centre.0[0], centre.0[1], centre.0[2], radius])
    };
    ls.set_q(frame + 0x30, bound);
    mfc.dma(ls, frame + 0x30, moby.wrapping_add(112), 16, 0, cmd::PUT);
    mfc.dma(ls, frame + 0x30, copy_ea, 16, 0, cmd::PUT);
    ls.set_q(frame + 0x40, Q::splat(BIG));
    ls.set_q(frame + 0x50, Q::splat(NBIG));

    // The camera-space box.
    let (mut bmin, mut bmax) = (Q::splat(BIG), Q::splat(NBIG));
    if count != 0 {
        let rows = CAMERA + camera * 48;
        let (r0, r1, r2) = (ls.q(rows), ls.q(rows + 16), ls.q(rows + 32));
        let mut p = spheres;
        for _ in 0..count {
            let s = ls.q(p);
            p = p.wrapping_add(16);
            let v = r2.fma(s.lane(2), r1.fma(s.lane(1), r0.fm(s.lane(0), f), f), f);
            let r = s.lane(3);
            bmax = fmax(bmax, v.fa(r, f));
            bmin = fmin(bmin, v.fs(r, f));
        }
    } else {
        bmin = Q::ZERO;
        bmax = Q::ZERO;
    }
    ls.set_q(frame + 0x50, bmax);
    ls.set_q(frame + 0x40, bmin);
    mfc.dma(ls, frame + 0x40, box_ea, 32, 0, cmd::PUT);

    // How far the sphere moved since last time.
    let dv = ls.q(frame + 0x30).fs(ls.q(frame + 0x20), f);
    let d2 = len2(f, dv);
    let moved = if float::fcgt(d2, 0) != 0 {
        f.fm(rsqrt(f, d2), d2)
    } else {
        0
    };
    if float::fcgt(moved, MOVED) != 0 {
        // The water's wakes take every moving sphere (nothing unless they are on).
        crate::water_wakes::note(bound.0, moved);
        let at = out.0[0];
        ls.set_w(at, ls.w(g + 0x10));
        ls.set_w(at.wrapping_add(4), moved);
        for w in &mut out.0 {
            *w = w.wrapping_add(8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perihelion_runtime::spu::ls::LS_SIZE;

    /// Main memory and an MFC that serves GET, GETL and PUT against it.
    struct Mem(Vec<u8>);

    impl Mem {
        fn w(&self, a: u32) -> u32 {
            u32::from_be_bytes(self.0[a as usize..a as usize + 4].try_into().unwrap())
        }
        fn set_f(&mut self, a: u32, v: &[f32]) {
            for (i, x) in v.iter().enumerate() {
                let o = a as usize + 4 * i;
                self.0[o..o + 4].copy_from_slice(&x.to_bits().to_be_bytes());
            }
        }
        fn f(&self, a: u32) -> f32 {
            f32::from_bits(self.w(a))
        }
    }

    impl Mfc for Mem {
        fn dma(&mut self, ls: &Ls, lsa: u32, eal: u32, size: u32, _tag: u32, c: u32) {
            let p = ls.as_ptr() as *mut u8;
            let copy_in = |m: &Mem, lsa: u32, ea: u32, n: u32| {
                for i in 0..n {
                    // SAFETY: inside the test's local store.
                    unsafe {
                        *p.add(((lsa + i) as usize) & (LS_SIZE - 1)) = m.0[(ea + i) as usize]
                    };
                }
            };
            match c {
                cmd::GET => copy_in(self, lsa, eal, size),
                cmd::GETL => {
                    let mut to = lsa;
                    for e in (0..size).step_by(8) {
                        let n = ls.w(eal + e) & 0x7FFF;
                        let ea = ls.w(eal + e + 4);
                        copy_in(self, to, ea, n);
                        to += n;
                    }
                }
                cmd::PUT => {
                    let b = ls.bytes_at(lsa, size as usize);
                    self.0[eal as usize..(eal + size) as usize].copy_from_slice(&b);
                }
                _ => panic!("command {c:X}"),
            }
        }
        fn wait_all(&mut self, _mask: u32) {}
    }

    fn setf(ls: &mut Ls, a: u32, v: [f32; 4]) {
        ls.set_q(a, Q(v.map(f32::to_bits)));
    }

    #[test]
    fn two_mobies() {
        let (moby, mats, copy, boxa, input) =
            (0x1000u32, 0x2000u32, 0x3000u32, 0x3100u32, 0x4000u32);
        let mut mem = Mem(vec![0; 0x10000]);
        // Index list (0, 1), local spheres, masks.
        mem.0[input as usize..input as usize + 4].copy_from_slice(&[0, 0, 0, 1]);
        mem.set_f(input + 16, &[0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0]);
        mem.0[input as usize + 48..input as usize + 64]
            .copy_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        // Two identity matrices.
        for m in 0..2 {
            mem.set_f(
                mats + 64 * m,
                &[
                    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
                ],
            );
        }

        let mut store: Box<[u8; LS_SIZE]> =
            vec![0u8; LS_SIZE].into_boxed_slice().try_into().unwrap();
        let mut ls = Ls::new(&mut store);
        let g = GROUPS;
        ls.set_q(g, Q([1, 0, 0, 2]));
        ls.set_q(g + 0x10, Q([moby, mats, copy, boxa]));
        ls.set_w(g + 0x08, input);
        setf(&mut ls, g + 0x20, [1., 0., 0., 0.]);
        setf(&mut ls, g + 0x30, [0., 1., 0., 0.]);
        setf(&mut ls, g + 0x40, [0., 0., 1., 0.]);
        setf(&mut ls, g + 0x50, [0., 0., 0., 1.]);
        setf(&mut ls, CAMERA, [1., 0., 0., 0.]);
        setf(&mut ls, CAMERA + 16, [0., 1., 0., 0.]);
        setf(&mut ls, CAMERA + 32, [0., 0., 1., 0.]);

        let mut gpr = [[0u32; 4]; 128];
        gpr[1] = [0x3_E000; 4];
        gpr[3] = [1; 4];
        gpr[4] = [0x1380; 4];
        gpr[0] = [0xD70, 0, 0, 0];
        gpr[100] = [0xAAAA; 4];
        batch(&mut ls, &mut gpr, &mut mem, Fpu::exact());

        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        let s: Vec<f32> = (0..4).map(|i| mem.f(moby + 112 + 4 * i)).collect();
        assert!(
            near(s[0], 5.0) && near(s[1], 0.0) && near(s[2], 0.0) && near(s[3], 6.0),
            "{s:?}"
        );
        assert_eq!(
            mem.0[copy as usize..copy as usize + 16],
            mem.0[moby as usize + 112..moby as usize + 128]
        );
        let b: Vec<f32> = (0..8).map(|i| mem.f(boxa + 4 * i)).collect();
        let want = [-1.0, -1.0, -1.0, -1.0, 11.0, 1.0, 1.0, 1.0];
        assert!(b.iter().zip(want).all(|(&x, y)| near(x, y)), "{b:?}");
        // Moved from the zero sphere: listed with the distance.
        assert_eq!(gpr[3], [0x1388; 4]);
        assert_eq!(ls.w(0x1380), moby);
        assert!(near(f32::from_bits(ls.w(0x1384)), 5.0));
        // The register saves the SPU code leaves in its frame.
        assert_eq!(ls.q(0x3_E000 - 21 * 16), Q([0xAAAA; 4]));
        assert_eq!(ls.q(0x3_E000 - 0x300), Q([0x3_E000; 4]));
    }
}
