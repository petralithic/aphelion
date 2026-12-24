//! The transform-constant job (SPU job GUID 43F00602), its main function at local store 0x168.
//!
//! r3 is the address of an array of r4 16-byte descriptors: the record count n, the address
//! of a 16-bit index list, the address of an array of 48-byte records (3x4 matrices) and
//! the output address. For each descriptor the job writes an RSX command block: per record
//! j the method header 0x00341EFC (13 words to SET_TRANSFORM_CONSTANT_LOAD), the constant
//! slot 32 + 3j and the 48 bytes of record idx[j]; then 12 zero bytes. The block goes to the
//! output address rounded up to 16 bytes.
//!
//! Like the SPU code it double-buffers: while it builds descriptor i's block it gets
//! descriptor i + 2's index list (tag 1), gathers descriptor i + 1's records (tag 2) and
//! puts descriptor i - 1's block (tag 3). Same DMA in the same order, same local store
//! writes; the SPU code's inline unaligned 48-byte copy is a plain copy here.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::ls::{LS_SIZE, Ls, Mfc, cmd};

const DESCS: u32 = 0xD80;
const INDEX: u32 = 0x1_8E00;
const LIST_A: u32 = 0x1_9600;
const LIST_B: u32 = 0x1_9E00;
const BUF: [u32; 4] = [0x1_0E00, 0x1_2E00, 0x1_4E00, 0x1_6E00];
const HEADER: u32 = 0x0034_1EFC;
const RECORD: u32 = 48;
const OUT_RECORD: u32 = 56;

fn align16(x: u32) -> u32 {
    x.wrapping_add(15) & !15
}

/// The gather list for one descriptor: (48, base + idx * 48) per index, at `list`.
/// `count` is reread from the descriptor every turn, as the SPU code does.
fn build_list(ls: &mut Ls, desc: u32, list: u32) -> u32 {
    let base = ls.w(desc + 8);
    let mut at = list;
    if ls.w(desc) != 0 {
        let mut k = 0u32;
        loop {
            let idx = ls.h(INDEX.wrapping_add(k.wrapping_mul(2))) as u32;
            ls.set_w(at, RECORD);
            ls.set_w(at.wrapping_add(4), base.wrapping_add(idx * RECORD));
            at = at.wrapping_add(8);
            k = k.wrapping_add(1);
            if ls.w(desc) <= k {
                break;
            }
        }
    }
    at
}

/// Both ends are 4-aligned (sources sit at 0 mod 16, destinations at 8 or 0 mod 16) and
/// the paired byte swaps cancel, so this is a byte copy: one block copy when neither end
/// wraps at the top of the store and the two don't overlap (always, for the job's buffers),
/// else word by word with the SPU's address wrap.
#[inline(always)]
fn copy48(ls: &mut Ls, from: u32, to: u32) {
    const MASK: u32 = LS_SIZE as u32 - 1;
    let (f, t) = (from & MASK & !3, to & MASK & !3);
    let top = (LS_SIZE as u32) - RECORD;
    if f <= top && t <= top && f.abs_diff(t) >= RECORD {
        let p = ls.as_ptr() as *mut u8;
        // SAFETY: both 48-byte ranges are inside the store (checked above) and disjoint, and
        // this thread owns the store for the kernel's run (`ls` is borrowed mutably).
        unsafe {
            core::ptr::copy_nonoverlapping(p.add(f as usize), p.add(t as usize), RECORD as usize)
        };
        return;
    }
    for i in 0..RECORD / 4 {
        let w = ls.w(from.wrapping_add(4 * i));
        ls.set_w(to.wrapping_add(4 * i), w);
    }
}

pub fn run(ls: &mut Ls, gpr: &mut [[u32; 4]; 128], mfc: &mut (impl Mfc + ?Sized)) {
    let _run = crate::frame_trace::lane_run(3);
    let r1 = gpr[1][0];
    for k in 80..=97u32 {
        ls.set_q(r1.wrapping_sub((k - 79) * 16), Q(gpr[k as usize]));
    }
    ls.set_q(r1.wrapping_add(0x10), Q(gpr[0]));
    ls.set_q(r1.wrapping_sub(0x140), Q(gpr[1]));
    let frame = r1.wrapping_sub(0x140);
    let frame_q = Q(gpr[1].map(|w| w.wrapping_sub(0x140)));

    let descs_ea = gpr[3][0];
    let n_desc = gpr[4][0];

    // The descriptors, in 16 KiB pieces (the helper at 0xB10, with its own frame).
    ls.set_q(frame.wrapping_sub(0x10), Q(gpr[80]));
    ls.set_q(frame.wrapping_sub(0x20), Q(gpr[81]));
    ls.set_q(frame.wrapping_sub(0x40), Q::splat(1));
    ls.set_q(frame.wrapping_sub(0x30), Q::splat(2));
    ls.set_q(frame.wrapping_add(0x10), Q([0x218, 0, 0, 0]));
    ls.set_q(frame.wrapping_sub(0x60), frame_q);
    let (mut left, mut lsa, mut ea) = (n_desc.wrapping_shl(4), DESCS, descs_ea);
    while left != 0 {
        let piece = left.min(16384);
        mfc.dma(ls, lsa, ea, piece, 0, cmd::GET);
        left -= piece;
        lsa = lsa.wrapping_add(piece);
        ea = ea.wrapping_add(piece);
    }
    mfc.wait_all(1);
    let end = DESCS.wrapping_add(n_desc.wrapping_shl(4));
    ls.set_q(end.wrapping_add(0x10), Q::ZERO);
    ls.set_q(end.wrapping_add(0x20), Q::ZERO);
    ls.set_q(end, Q::ZERO);

    // Descriptor 0: its index list, its gather list, its records.
    let d0 = ls.q(DESCS);
    mfc.dma(
        ls,
        INDEX,
        d0.0[1],
        align16(d0.0[0].wrapping_mul(2)),
        1,
        cmd::GET,
    );
    mfc.wait_all(2);
    let base0 = ls.w(DESCS + 8);
    let n0 = ls.w(DESCS);
    let mut list0 = LIST_A;
    for j in 0..n0 {
        let idx = ls.h(INDEX.wrapping_add(j.wrapping_mul(2))) as u32;
        ls.set_w(list0, RECORD);
        ls.set_w(list0.wrapping_add(4), base0.wrapping_add(idx * RECORD));
        list0 = list0.wrapping_add(8);
    }
    mfc.dma(ls, BUF[0], LIST_A, list0.wrapping_sub(LIST_A), 2, cmd::GETL);
    mfc.wait_all(4);

    // Descriptor 1: its index list and gather list.
    let d1 = ls.q(DESCS + 16);
    mfc.dma(
        ls,
        INDEX,
        d1.0[1],
        align16(d1.0[0].wrapping_mul(2)),
        1,
        cmd::GET,
    );
    mfc.wait_all(2);
    let mut list_next_end = build_list(ls, DESCS + 16, LIST_B);

    if n_desc != u32::MAX {
        let (mut in_cur, mut in_next, mut out_cur, mut out_prev) = (BUF[0], BUF[1], BUF[2], BUF[3]);
        let (mut list_next, mut list_free) = (LIST_B, LIST_A);
        let (mut put_ea, mut put_size) = (0u32, 0u32);
        let mut desc = DESCS;
        let mut i = 0u32;
        loop {
            let d2 = desc.wrapping_add(32);
            let n2 = ls.w(d2);
            mfc.dma(
                ls,
                INDEX,
                ls.w(d2 + 4),
                align16(n2.wrapping_mul(2)),
                1,
                cmd::GET,
            );
            mfc.dma(
                ls,
                in_next,
                list_next,
                list_next_end.wrapping_sub(list_next),
                2,
                cmd::GETL,
            );
            mfc.dma(ls, out_prev, put_ea, put_size, 3, cmd::PUT);

            // Descriptor i's block.
            let mut rec = out_cur;
            if ls.w(desc) != 0 {
                let (mut from, mut slot, mut j) = (in_cur, 32u32, 0u32);
                loop {
                    ls.set_w(rec, HEADER);
                    ls.set_w(rec.wrapping_add(4), slot);
                    copy48(ls, from, rec.wrapping_add(8));
                    j = j.wrapping_add(1);
                    rec = rec.wrapping_add(OUT_RECORD);
                    if ls.w(desc) <= j {
                        break;
                    }
                    from = from.wrapping_add(RECORD);
                    slot = slot.wrapping_add(3);
                }
            }
            ls.set_w(rec.wrapping_add(8), 0);
            ls.set_w(rec.wrapping_add(4), 0);
            ls.set_w(rec, 0);
            let out_ea = ls.w(desc + 12);
            mfc.wait_all(2);
            let list_free_end = build_list(ls, d2, list_free);
            mfc.wait_all(12);
            if i == n_desc {
                break;
            }
            put_size = align16(rec.wrapping_sub(out_cur));
            put_ea = out_ea;
            (list_free, list_next) = (list_next, list_free);
            (out_cur, out_prev) = (out_prev, out_cur);
            (in_cur, in_next) = (in_next, in_cur);
            list_next_end = list_free_end;
            desc = desc.wrapping_add(16);
            i = i.wrapping_add(1);
        }
    }
    mfc.wait_all(14);
    // The lifted code leaves the last two tag-status reads in r3 and r2 (the
    // masks it waited on, since both waits are "all"), so the caller sees them.
    gpr[3] = [12, 0, 0, 0];
    gpr[2] = [14, 0, 0, 0];
}

#[cfg(test)]
mod tests {
    use super::*;
    use perihelion_runtime::spu::ls::LS_SIZE;

    struct Mem(Vec<u8>);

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
                        copy_in(self, to, ls.w(eal + e + 4), n);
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

    #[test]
    fn blocks_for_three_descriptors() {
        let mut mem = Mem(vec![0; 0x20000]);
        let (descs, idx, recs, out) = (0x1000usize, 0x2000usize, 0x3000usize, 0x8000usize);
        // Ten records; record r is the bytes r*48 .. r*48 + 47 (mod 256).
        for b in 0..480 {
            mem.0[recs + b] = b as u8;
        }
        // Descriptors with 3, 0 and 2 records.
        let lists: [&[u16]; 3] = [&[4, 0, 9], &[], &[7, 7]];
        for (d, l) in lists.iter().enumerate() {
            let il = idx + 0x100 * d;
            for (k, &v) in l.iter().enumerate() {
                mem.0[il + 2 * k..il + 2 * k + 2].copy_from_slice(&v.to_be_bytes());
            }
            let words = [
                l.len() as u32,
                il as u32,
                recs as u32,
                (out + 0x1000 * d) as u32,
            ];
            for (w, v) in words.iter().enumerate() {
                let a = descs + 16 * d + 4 * w;
                mem.0[a..a + 4].copy_from_slice(&v.to_be_bytes());
            }
        }
        let mut store: Box<[u8; LS_SIZE]> =
            vec![0u8; LS_SIZE].into_boxed_slice().try_into().unwrap();
        let mut ls = Ls::new(&mut store);
        let mut gpr = [[0u32; 4]; 128];
        gpr[1] = [0x3_F000; 4];
        gpr[3] = [descs as u32; 4];
        gpr[4] = [3; 4];
        run(&mut ls, &mut gpr, &mut mem);

        let w = |a: usize| u32::from_be_bytes(mem.0[a..a + 4].try_into().unwrap());
        for (d, l) in lists.iter().enumerate() {
            let o = out + 0x1000 * d;
            for (j, &r) in l.iter().enumerate() {
                let b = o + 56 * j;
                assert_eq!(w(b), HEADER, "descriptor {d} record {j}");
                assert_eq!(w(b + 4), 32 + 3 * j as u32);
                let want: Vec<u8> = (0..48).map(|x| (r as usize * 48 + x) as u8).collect();
                assert_eq!(&mem.0[b + 8..b + 56], &want[..]);
            }
            // Rounded up to 16 bytes, so 56n + 8 bytes for odd n: part of the zero tail.
            let put = (56 * l.len()).div_ceil(16) * 16;
            assert!(mem.0[o + 56 * l.len()..o + put].iter().all(|&b| b == 0));
        }
    }
}
