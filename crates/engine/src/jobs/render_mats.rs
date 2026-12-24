//! The render-matrix job (SPU job GUID 4244AA02, `RenderMats`), its main function at local
//! store 0x168.
//!
//! r3 is the address of an array of r4 32-byte descriptors: the output address, the address
//! of a 3x4 matrix M (three rows), the addresses of two arrays B and A of n 4x4 matrices
//! (64 bytes each), a float scale s and n. For each j < n the job computes C = A[j] x B[j]
//! (row i of C is the rows of B weighted by row i of A), then D_i = C_i.x sM_0 plus
//! C_i.y sM_1 plus C_i.z sM_2 for each of C's four rows, and stores D transposed as three rows of four
//! (48 bytes, a vertex constant's 3x4 layout). The n x 48 bytes go to the output address.
//!
//! Like the SPU code it double-buffers: the loop runs N + 1 times, and turn i gathers
//! descriptor i (M, then A and B in up to two 16 KiB pieces each, one 5-element GETLB into
//! input buffer i mod 2 on tag i mod 2) before it computes descriptor i - 1 and puts its
//! matrices with a PUTLB of up to four 16 KiB elements from output buffer (i - 1) mod 2 on
//! tag 2 + (i - 1) mod 2. Same DMA in the same order, same local store writes (the register
//! saves, the descriptor helper's frame, the tag table, both DMA lists), the same float ops
//! in the same order through [`Fpu`] (28 fm and fma a matrix, four lanes at a time), and the
//! registers the caller sees: r3 as the list-size helper leaves it, r2 the last tag status,
//! r80..r100 restored from the saves.

use perihelion_runtime::spu::Q;
#[cfg(target_arch = "aarch64")]
use perihelion_runtime::spu::float;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, Mfc, cmd};

use super::{GUARD, stop, window_clear};

/// Local store layout of the job image.
const DESCS: u32 = 0xC00;
const IN_BUF: u32 = 0x8C00; // and 0x16D00
const IN_SIZE: u32 = 0xE100;
const OUT_BUF: u32 = 0x2_4E00; // and 0x29900
const OUT_SIZE: u32 = 0x4B00;
/// The main function's frame (`ai $sp, $sp, -688`).
const FRAME: u32 = 688;
const PIECE: u32 = 16384;
const GETLB: u32 = 0x45;
const PUTLB: u32 = 0x25;

/// The kernel covers the calls whose stack pointer is 16-aligned (all of them in practice):
/// the frame addressing (cwd masks, tag table rotations) assumes it.
pub fn supported(r1: u32) -> bool {
    r1 & 15 == 0
}

/// `shl` by a word: counts of 32 to 63 give 0 (the count is the low six bits).
fn bit(tag: u32) -> u32 {
    1u32.checked_shl(tag & 63).unwrap_or(0)
}

fn splat(x: u32) -> [u32; 4] {
    [x; 4]
}

/// One gathered descriptor, waiting for its compute in the next turn.
struct Gathered {
    /// The descriptor in local store.
    desc: u32,
    /// Its words 5, 6, 7 and 4 (n first): the quadword the SPU code keeps n in.
    n: [u32; 4],
    buf: u32,
    a: u32,
    b: u32,
    tag: u32,
}

/// Descriptor `desc`'s gather list at `list` and its GETLB into input buffer `sel`
/// (0x264 to 0x43C).
fn gather(
    ls: &mut Ls,
    mfc: &mut (impl Mfc + ?Sized),
    desc: u32,
    lists: u32,
    fp: u32,
    sel: u32,
) -> Gathered {
    let buf = IN_BUF.wrapping_add(sel.wrapping_mul(IN_SIZE));
    let list = lists.wrapping_add(sel.wrapping_mul(48));
    let m_ea = ls.w(desc.wrapping_add(4));
    let b_ea = ls.w(desc.wrapping_add(8));
    let a_ea = ls.w(desc.wrapping_add(12));
    let [w4, w5, w6, w7] = ls.q(desc.wrapping_add(16)).0;
    let n = [w5, w6, w7, w4];
    let bytes = n[0] << 6;
    let first = bytes.min(PIECE);
    let rest = bytes - first;
    for (k, (size, ea)) in [
        (48, m_ea),
        (first, a_ea),
        (rest, a_ea.wrapping_add(first)),
        (first, b_ea),
        (rest, b_ea.wrapping_add(first)),
    ]
    .into_iter()
    .enumerate()
    {
        let at = list.wrapping_add(8 * k as u32);
        ls.set_w(at, size);
        ls.set_w(at.wrapping_add(4), ea);
    }
    let a = buf.wrapping_add(48);
    let b = a.wrapping_add(bytes);
    // The gather must fit the buffer, or the SPU stops (stop 0x3FFF at 0x3F4).
    if b.wrapping_add(bytes) > buf.wrapping_add(IN_SIZE) {
        stop();
    }
    let tag = ls.w(fp.wrapping_add(0x100).wrapping_add(4 * sel));
    mfc.dma(ls, buf, list, 40, tag, GETLB);
    Gathered {
        desc,
        n,
        buf,
        a,
        b,
        tag,
    }
}

/// Row i of A times B: the rows of B weighted by A_i's lanes, in the SPU code's order.
#[inline(always)]
fn times(f: Fpu, x: [u32; 4], y: &[[u32; 4]; 4]) -> [u32; 4] {
    let c = f.fm4(y[0], splat(x[0]));
    let c = f.fma4(y[1], splat(x[1]), c);
    let c = f.fma4(y[2], splat(x[2]), c);
    f.fma4(y[3], splat(x[3]), c)
}

/// One matrix through [`Fpu`], op by op: D's three stored rows at `o`.
fn matrix_exact(ls: &mut Ls, f: Fpu, m: &[[u32; 4]; 3], a: u32, b: u32, o: u32) {
    let x = [0, 16, 32, 48].map(|k| ls.q(a.wrapping_add(k)).0);
    let y = [0, 16, 32, 48].map(|k| ls.q(b.wrapping_add(k)).0);
    let d = x.map(|xi| {
        let c = times(f, xi, &y);
        let d = f.fm4(m[0], splat(c[0]));
        let d = f.fma4(m[1], splat(c[1]), d);
        f.fma4(m[2], splat(c[2]), d)
    });
    for r in 0..3 {
        ls.set_q(
            o.wrapping_add(16 * r as u32),
            Q([d[0][r], d[1][r], d[2][r], d[3][r]]),
        );
    }
}

/// One matrix through Perihelion's NEON fast path ([`float::neon::Block`]), for a thread whose
/// FPCR truncates and flushes like the SPU ([`float::host_truncates`]): the same 28 multiplies
/// and fused multiply-adds in the same order, each against a lane splat as the SPU code's
/// shuffle and fma are (the compiler folds a splat into the lane form, `fmla v, v, v.s[k]`).
///
/// The block checks every op's lanes against [`Fpu`]'s fast-path rule (finite and below the
/// largest single). The rows run as unflushed chains ([`float::neon::Block::fm_unflushed`]):
/// under the SPU FPCR an exponent-0 result is a zero that may be -0, which changes only the sign
/// of later zero results, so each row is flushed once, making its zeros +0 as the SPU's are. A matrix with
/// any lane outside the rule is left for [`matrix_exact`] (returns false, nothing stored). A
/// zero times an extended-range SPU value (a host infinity or NaN) gives a NaN, which fails
/// the check.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn matrix_neon(ls: &mut Ls, m: &[[u32; 4]; 3], a: u32, b: u32, o: u32) -> bool {
    use core::arch::aarch64::*;
    use float::neon::{Block, V, flush, v};
    const MASK: u32 = (perihelion_runtime::spu::ls::LS_SIZE as u32 - 1) & !15;

    /// Lane `K` of `x` in all four lanes.
    #[inline(always)]
    fn lane<const K: i32>(x: V) -> V {
        // SAFETY: NEON is part of the aarch64 baseline; no memory is touched.
        unsafe { vdupq_laneq_u32::<K>(x) }
    }

    /// Row i of D: C_i = A_i x B, then D_i = C_i.x sM_0 + C_i.y sM_1 + C_i.z sM_2, flushed
    /// once at the end (the unflushed chain only differs in the sign of a zero).
    #[inline(always)]
    fn row(k: &mut Block, xi: V, y: &[V; 4], sm: &[V; 3]) -> V {
        let c = k.fm_unflushed(y[0], lane::<0>(xi));
        let c = k.fma_unflushed(y[1], lane::<1>(xi), c);
        let c = k.fma_unflushed(y[2], lane::<2>(xi), c);
        let c = k.fma_unflushed(y[3], lane::<3>(xi), c);
        let d = k.fm_unflushed(sm[0], lane::<0>(c));
        let d = k.fma_unflushed(sm[1], lane::<1>(c), d);
        flush(k.fma_unflushed(sm[2], lane::<2>(c), d))
    }

    let p = ls.as_ptr() as *mut u8;
    // SAFETY: NEON is part of the aarch64 baseline; every access is one quadword inside the
    // local store (the address masked as the SPU masks it), which this thread owns for the
    // kernel's run (`ls` is borrowed mutably).
    unsafe {
        let load =
            |at: u32| vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p.add((at & MASK) as usize))));
        let store = |at: u32, v: V| {
            vst1q_u8(
                p.add((at & MASK) as usize),
                vrev32q_u8(vreinterpretq_u8_u32(v)),
            )
        };
        let y = [
            load(b),
            load(b.wrapping_add(16)),
            load(b.wrapping_add(32)),
            load(b.wrapping_add(48)),
        ];
        let sm = m.map(v);
        let mut k = Block::new();
        let d0 = row(&mut k, load(a), &y, &sm);
        let d1 = row(&mut k, load(a.wrapping_add(16)), &y, &sm);
        let d2 = row(&mut k, load(a.wrapping_add(32)), &y, &sm);
        let d3 = row(&mut k, load(a.wrapping_add(48)), &y, &sm);
        if !k.in_range() {
            return false;
        }
        // Transposed: row r is lane r of D_0..D_3.
        let (t0, t1) = (vtrn1q_u32(d0, d1), vtrn2q_u32(d0, d1));
        let (t2, t3) = (
            vreinterpretq_u64_u32(vtrn1q_u32(d2, d3)),
            vreinterpretq_u64_u32(vtrn2q_u32(d2, d3)),
        );
        let (t0, t1) = (vreinterpretq_u64_u32(t0), vreinterpretq_u64_u32(t1));
        store(o, vreinterpretq_u32_u64(vtrn1q_u64(t0, t2)));
        store(
            o.wrapping_add(16),
            vreinterpretq_u32_u64(vtrn1q_u64(t1, t3)),
        );
        store(
            o.wrapping_add(32),
            vreinterpretq_u32_u64(vtrn2q_u64(t0, t2)),
        );
        true
    }
}

/// The matrices of one gathered descriptor into output buffer `sel` (0x4D0 to 0x7AC), then
/// their PUTLB (0x7B0 and the list helper 0x9B8). Returns what the helper leaves in r3.
fn compute(
    ls: &mut Ls,
    mfc: &mut (impl Mfc + ?Sized),
    f: Fpu,
    g: &Gathered,
    fp: u32,
    sel: u32,
) -> [u32; 4] {
    let out_tag = ls.w(fp.wrapping_add(0x110).wrapping_add(4 * sel));
    mfc.wait_all(bit(g.tag) | bit(out_tag));
    let out = OUT_BUF.wrapping_add(sel.wrapping_mul(OUT_SIZE));
    let s = splat(ls.w(g.desc.wrapping_add(16)));
    let m = [0, 16, 32].map(|o| f.fm4(ls.q(g.buf.wrapping_add(o)).0, s));
    let (mut a, mut b, mut o) = (g.a, g.b, out);
    #[cfg(target_arch = "aarch64")]
    let fast = float::host_truncates();
    for _ in 0..g.n[0] {
        #[cfg(target_arch = "aarch64")]
        let done = fast && matrix_neon(ls, &m, a, b, o);
        #[cfg(not(target_arch = "aarch64"))]
        let done = false;
        if !done {
            matrix_exact(ls, f, &m, a, b, o);
        }
        a = a.wrapping_add(64);
        b = b.wrapping_add(64);
        o = o.wrapping_add(48);
    }

    // The PUT list: n x 48 bytes from the output address in 16 KiB elements, four of them
    // whatever the size (empty ones past the end), and its size in bytes.
    let ea = ls.w(g.desc);
    let size = g.n[0].wrapping_mul(3) << 4;
    let el = [0u32, 0x4000, 0x8000, 0xC000].map(|off| {
        let left = size.wrapping_sub(off) as i32;
        (left.clamp(0, PIECE as i32) as u32, ea.wrapping_add(off))
    });
    let list = fp.wrapping_add(288).wrapping_add(32 * sel);
    ls.set_q(list, Q([el[0].0, el[0].1, el[1].0, el[1].1]));
    ls.set_q(
        list.wrapping_add(16),
        Q([el[2].0, el[2].1, el[3].0, el[3].1]),
    );
    let r3 =
        g.n.map(|w| ((w.wrapping_mul(3) << 4).wrapping_add(16383) >> 11) & 0x1F_FFF8);
    mfc.dma(ls, out, list, r3[0], out_tag, PUTLB);
    r3
}

pub fn run(ls: &mut Ls, gpr: &mut [[u32; 4]; 128], mfc: &mut (impl Mfc + ?Sized), f: Fpu) {
    let _run = crate::frame_trace::lane_run(2);
    let sp = gpr[1][0];
    for k in 80..=100u32 {
        ls.set_q(sp.wrapping_sub((k - 79) * 16), Q(gpr[k as usize]));
    }
    ls.set_q(sp.wrapping_add(0x10), Q(gpr[0]));
    ls.set_q(sp.wrapping_sub(FRAME), Q(gpr[1]));
    let r1 = gpr[1].map(|w| w.wrapping_sub(FRAME));
    let fp = r1[0];
    // Both gather lists, in a 128-aligned spot of the frame.
    let lists = fp.wrapping_add(159) & !127;
    let descs_ea = gpr[3][0];
    let n_desc = gpr[4][0];

    // The descriptors (the helper at 0xA58, with its own frame), rounded up to 128 bytes,
    // in 16 KiB pieces after one guard check over the whole transfer (0xA28).
    let size = (n_desc << 5).wrapping_add(127) & !127;
    ls.set_q(fp.wrapping_sub(0x10), Q(gpr[80]));
    ls.set_q(fp.wrapping_sub(0x20), Q::ZERO);
    ls.set_q(fp.wrapping_sub(0x40), Q(gpr[83]));
    ls.set_q(fp.wrapping_sub(0x30), Q::splat(DESCS));
    ls.set_q(fp.wrapping_add(0x10), Q([0x218, 0, 0, 0]));
    ls.set_q(fp.wrapping_sub(0x60), Q(r1));
    if !window_clear(ls, GUARD, descs_ea, size) {
        stop();
    }
    let (mut left, mut lsa, mut ea) = (size, DESCS, descs_ea);
    while left != 0 {
        let piece = left.min(PIECE);
        mfc.dma(ls, lsa, ea, piece, 0, cmd::GET);
        left -= piece;
        lsa = lsa.wrapping_add(piece);
        ea = ea.wrapping_add(piece);
    }
    // The tag table: input buffers on tags 0 and 1, output buffers on 2 and 3.
    let t = ls.q(fp.wrapping_add(0x100)).0;
    ls.set_q(fp.wrapping_add(0x100), Q([0, 1, t[2], t[3]]));
    let t = ls.q(fp.wrapping_add(0x110)).0;
    ls.set_q(fp.wrapping_add(0x110), Q([2, 3, t[2], t[3]]));
    mfc.wait_all(1);
    let mut r3 = [1, 0, 0, 0];

    let (mut in_sel, mut out_sel) = (0u32, 0u32);
    let mut pending: Option<Gathered> = None;
    let mut i = 0u32;
    loop {
        let next = (i < n_desc).then(|| {
            let desc = DESCS.wrapping_add(i.wrapping_mul(32));
            let g = gather(ls, mfc, desc, lists, fp, in_sel);
            in_sel ^= 1;
            g
        });
        if let Some(g) = pending.take() {
            r3 = compute(ls, mfc, f, &g, fp, out_sel);
            out_sel ^= 1;
        }
        pending = next;
        i = i.wrapping_add(1);
        if i > n_desc {
            break;
        }
    }
    mfc.wait_all(15);

    gpr[0] = ls.q(fp.wrapping_add(0x2C0)).0;
    gpr[1] = r1.map(|w| w.wrapping_add(FRAME));
    for k in 80..=100u32 {
        gpr[k as usize] = ls.q(sp.wrapping_sub((k - 79) * 16)).0;
    }
    // The last tag-status read (the mask it waited on, since the wait is "all").
    gpr[2] = [15, 0, 0, 0];
    gpr[3] = r3;
}

#[cfg(test)]
mod tests {
    use super::*;
    use perihelion_runtime::spu::ls::LS_SIZE;

    /// Main memory, with the runtime's list rule (each element on a new quadword).
    struct Mem(Vec<u8>);

    impl Mfc for Mem {
        fn dma(&mut self, ls: &Ls, lsa: u32, eal: u32, size: u32, _tag: u32, c: u32) {
            let p = ls.as_ptr() as *mut u8;
            let xfer = |m: &mut Mem, lsa: u32, ea: u32, n: u32, put: bool| {
                for i in 0..n {
                    let at = ((lsa + i) as usize) & (LS_SIZE - 1);
                    // SAFETY: inside the test's local store.
                    unsafe {
                        if put {
                            m.0[(ea + i) as usize] = *p.add(at);
                        } else {
                            *p.add(at) = m.0[(ea + i) as usize];
                        }
                    }
                }
            };
            let put = c & 0x40 == 0;
            if c & 4 == 0 {
                xfer(self, lsa, eal, size, put);
                return;
            }
            let mut to = lsa;
            for e in (0..size).step_by(8) {
                let n = ls.w(eal + e) & 0x7FFF;
                let ea = ls.w(eal + e + 4);
                if n != 0 {
                    xfer(self, (to & !15) | (ea & 15), ea, n, put);
                    to = (to & !15) + ((n + 15) & !15);
                }
            }
        }
        fn wait_all(&mut self, _mask: u32) {}
    }

    fn put_w(m: &mut [u8], a: usize, v: u32) {
        m[a..a + 4].copy_from_slice(&v.to_be_bytes());
    }

    fn get_f(m: &[u8], a: usize) -> f32 {
        f32::from_be_bytes(m[a..a + 4].try_into().unwrap())
    }

    /// Small integers, so every product and sum is exact and plain f32 is the reference.
    fn val(k: usize) -> f32 {
        ((k * 7 + 3) % 11) as f32 - 5.0
    }

    #[test]
    fn matrices_for_three_descriptors() {
        let mut mem = Mem(vec![0; 0x8_0000]);
        let descs = 0x1000usize;
        // n = 2, 0 and 300 (300 x 64 bytes of A and of B: two pieces each).
        let ns = [2usize, 0, 300];
        let mut at = 0x2000usize;
        let mut alloc = |bytes: usize| {
            let a = at;
            at += bytes.div_ceil(128) * 128;
            a
        };
        let mut plan = Vec::new();
        for (d, &n) in ns.iter().enumerate() {
            let (m, a, b, out) = (alloc(48), alloc(64 * n), alloc(64 * n), alloc(48 * n + 16));
            for k in 0..12 {
                mem.0[m + 4 * k..m + 4 * k + 4].copy_from_slice(&val(k + d).to_be_bytes());
            }
            for k in 0..16 * n {
                mem.0[a + 4 * k..a + 4 * k + 4].copy_from_slice(&val(k + 1).to_be_bytes());
                mem.0[b + 4 * k..b + 4 * k + 4].copy_from_slice(&val(k + 5).to_be_bytes());
            }
            let s = 2.0f32;
            let words = [
                out as u32,
                m as u32,
                b as u32,
                a as u32,
                s.to_bits(),
                n as u32,
                0,
                0,
            ];
            for (w, v) in words.iter().enumerate() {
                put_w(&mut mem.0, descs + 32 * d + 4 * w, *v);
            }
            plan.push((m, a, b, out, n, s));
        }
        let mut store: Box<[u8; LS_SIZE]> =
            vec![0u8; LS_SIZE].into_boxed_slice().try_into().unwrap();
        let mut ls = Ls::new(&mut store);
        let mut gpr = [[0u32; 4]; 128];
        gpr[1] = [0x3_F000; 4];
        gpr[3] = [descs as u32; 4];
        gpr[4] = [3; 4];
        for (k, r) in gpr.iter_mut().enumerate().skip(80) {
            *r = [k as u32; 4];
        }
        let before = gpr;
        run(&mut ls, &mut gpr, &mut mem, Fpu::exact());

        for &(m, a, b, out, n, s) in &plan {
            let f = |base: usize, k: usize| get_f(&mem.0, base + 4 * k);
            for j in 0..n {
                let (a, b) = (a + 64 * j, b + 64 * j);
                for i in 0..4 {
                    let c: Vec<f32> = (0..4)
                        .map(|col| (0..4).map(|k| f(a, 4 * i + k) * f(b, 4 * k + col)).sum())
                        .collect();
                    for r in 0..3 {
                        let want: f32 = (0..3).map(|k| c[k] * s * f(m, 4 * k + r)).sum();
                        let got = get_f(&mem.0, out + 48 * j + 16 * r + 4 * i);
                        assert_eq!(got, want, "matrix {j} row {r} lane {i}");
                    }
                }
            }
        }
        assert_eq!(gpr[1], before[1]);
        assert_eq!(gpr[80..], before[80..]);
        // The last descriptor's PUT list: 300 x 48 = 14,400 bytes, one element.
        assert_eq!(gpr[3][0], 8);
        assert_eq!(gpr[2], [15, 0, 0, 0]);
    }

    #[test]
    fn an_oversized_gather_stops_the_spu() {
        let mut mem = Mem(vec![0; 0x1_0000]);
        put_w(&mut mem.0, 0x1000 + 20, 450); // n = 450: 48 + 2 x 28,800 bytes > 0xE100
        let mut store: Box<[u8; LS_SIZE]> =
            vec![0u8; LS_SIZE].into_boxed_slice().try_into().unwrap();
        let mut ls = Ls::new(&mut store);
        let mut gpr = [[0u32; 4]; 128];
        gpr[1] = [0x3_F000; 4];
        gpr[3] = [0x1000; 4];
        gpr[4] = [1; 4];
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run(&mut ls, &mut gpr, &mut mem, Fpu::exact())
        }));
        assert!(r.is_err_and(|p| p.is::<crate::jobs::Stop>()));
    }

    /// The NEON matrix against the exact one on random words: ordinary values mixed with
    /// zeros, denormals, -0, values near the largest single and extended-range ones.
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn the_neon_matrix_matches_the_exact_one() {
        let fpcr: u64;
        // SAFETY: reads, then sets and restores, this test thread's FPCR only.
        unsafe {
            core::arch::asm!("mrs {}, fpcr", out(reg) fpcr);
            core::arch::asm!("msr fpcr, {}", in(reg) perihelion_runtime::spu::float::FPCR_RZ_FZ);
        }
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut word = |rare: bool| -> u32 {
            let r = next();
            let sign = (r as u32) & 0x8000_0000;
            let frac = (r >> 8) as u32 & 0x7F_FFFF;
            let exp = match (r >> 40) % if rare { 16 } else { 400 } {
                0 => 0,                           // zero or denormal
                1 => 255,                         // extended range
                2 => 250 + (r >> 50) as u32 % 5,  // near the largest single
                3 => 1 + (r >> 50) as u32 % 4,    // near the smallest normal
                _ => 110 + (r >> 50) as u32 % 36, // ordinary
            };
            sign | (exp << 23) | if (r >> 60) == 0 { 0 } else { frac }
        };
        let mut store: Box<[u8; LS_SIZE]> =
            vec![0u8; LS_SIZE].into_boxed_slice().try_into().unwrap();
        let mut ls = Ls::new(&mut store);
        let (mut fast, mut total) = (0, 0);
        for round in 0..20_000 {
            let rare = round % 4 == 0;
            for k in 0..32 {
                ls.set_w(0x1000 + 4 * k, word(rare));
            }
            let m = [0, 1, 2].map(|r| [0, 1, 2, 3].map(|_| word(rare && r == 0)));
            total += 1;
            if !matrix_neon(&mut ls, &m, 0x1000, 0x1040, 0x2000) {
                continue;
            }
            fast += 1;
            matrix_exact(&mut ls, Fpu::exact(), &m, 0x1000, 0x1040, 0x3000);
            for k in 0..12 {
                assert_eq!(
                    ls.w(0x2000 + 4 * k),
                    ls.w(0x3000 + 4 * k),
                    "round {round} word {k}"
                );
            }
        }
        // SAFETY: as above.
        unsafe { core::arch::asm!("msr fpcr, {}", in(reg) fpcr) };
        assert!(fast > total / 2, "{fast} of {total} took the NEON path");
    }

    /// No DMA at all: the local store already holds the gathered inputs.
    struct NoDma;

    impl Mfc for NoDma {
        fn dma(&mut self, _: &Ls, _: u32, _: u32, _: u32, _: u32, _: u32) {}
        fn wait_all(&mut self, _: u32) {}
    }

    /// Timing only (`cargo test --release -- --ignored --nocapture timing`): eight descriptors
    /// of 200 matrices each, with the thread's FPCR at the SPU threads' setting.
    #[test]
    #[ignore]
    fn timing() {
        #[cfg(target_arch = "aarch64")]
        // SAFETY: sets this test thread's rounding and flush mode only.
        unsafe {
            core::arch::asm!("msr fpcr, {}", in(reg) perihelion_runtime::spu::float::FPCR_RZ_FZ)
        };
        let mut store: Box<[u8; LS_SIZE]> =
            vec![0u8; LS_SIZE].into_boxed_slice().try_into().unwrap();
        let mut ls = Ls::new(&mut store);
        for k in 0..(0xE100 / 4) {
            let v = (val(k as usize) * 0.37 + 0.01).to_bits();
            ls.set_w(IN_BUF + 4 * k, v);
            ls.set_w(IN_BUF + IN_SIZE + 4 * k, v);
        }
        for d in 0..8u32 {
            let at = DESCS + 32 * d;
            ls.set_w(at + 16, 1.5f32.to_bits());
            ls.set_w(at + 20, 200);
        }
        let f = Fpu::current();
        let mut gpr = [[0u32; 4]; 128];
        let iters = 2000;
        let t0 = std::time::Instant::now();
        for _ in 0..iters {
            gpr[1] = [0x3_F000; 4];
            gpr[3] = [0x1000; 4];
            gpr[4] = [0; 4];
            run(&mut ls, &mut gpr, &mut NoDma, f);
            for d in 0..8u32 {
                let g = Gathered {
                    desc: DESCS + 32 * d,
                    n: [200, 0, 0, 0],
                    buf: IN_BUF + (d & 1) * IN_SIZE,
                    a: IN_BUF + (d & 1) * IN_SIZE + 48,
                    b: IN_BUF + (d & 1) * IN_SIZE + 48 + 200 * 64,
                    tag: d & 1,
                };
                std::hint::black_box(compute(&mut ls, &mut NoDma, f, &g, 0x3_ED50, d & 1));
            }
        }
        let ns = t0.elapsed().as_nanos() as f64 / (iters * 8 * 200) as f64;
        println!("{f:?}: {ns:.2} ns a matrix");
        let m = [0u32, 16, 32].map(|o| ls.q(IN_BUF + o).0);
        let t1 = std::time::Instant::now();
        // The NEON path exists only on aarch64; elsewhere nothing is timed here.
        #[cfg(target_arch = "aarch64")]
        let fast_ok: u32 = (0..1_000_000u32)
            .map(|k| {
                let j = k % 200;
                matrix_neon(
                    &mut ls,
                    &m,
                    IN_BUF + 48 + 64 * j,
                    IN_BUF + 48 + 12800 + 64 * j,
                    OUT_BUF + 48 * j,
                ) as u32
            })
            .sum();
        #[cfg(not(target_arch = "aarch64"))]
        let fast_ok = 0u32;
        println!(
            "neon alone: {:.2} ns, {fast_ok} fast",
            t1.elapsed().as_nanos() as f64 / 1e6
        );
        let t2 = std::time::Instant::now();
        for k in 0..1_000_000u32 {
            let j = k % 200;
            matrix_exact(
                &mut ls,
                f,
                &m,
                IN_BUF + 48 + 64 * j,
                IN_BUF + 48 + 12800 + 64 * j,
                OUT_BUF + 48 * j,
            );
        }
        println!(
            "fpu ops alone: {:.2} ns",
            t2.elapsed().as_nanos() as f64 / 1e6
        );
    }
}
