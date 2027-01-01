//! The vertex job's loop and triangle cull for x86-64, for A Crack in Time (`jobs::vtx`, 0x120 and
//! 0x3D0) and Into the Nexus (0x120 and 0x3C0): eight vertices or triangles at a time with AVX2 and
//! FMA, picked when it runs. Without them the loop does four with SSE4.1, and the lifted cull runs.
//!
//! The SPU code picks each record apart with a table of shuffles for the records' alignment. All
//! four tables do one thing: a record is four vertices 20 bytes apart, each of them three signed
//! 16-bit numbers. So this reads the vertices where they are and needs no table. The other
//! shuffles make a vertex's output of its clip flags, x, y and w.
//!
//! The numbers are at most 2^15 in size. With a matrix of entries under 2^100 no result can leave
//! the host's range, and under the SPU float mode the host's ops are then the SPU's but for the
//! sign of a zero. Another matrix is left to the lifted function.

use core::arch::x86_64::*;
use perihelion_runtime::spu::float::host_truncates;
use perihelion_runtime::spu::ls::LS_SIZE;

/// Where a game's job has its shuffles, which no output may touch.
pub struct Tables {
    /// Four times six that pick a record apart, 0x80 bytes for each alignment.
    pick: u32,
    /// Two for the clip flags and two for the output.
    flags: u32,
    /// The two that pair x with w.
    pairs: u32,
    /// Two for each mask of eight kept triangles, which close up their indices, and a few after.
    kept: u32,
}

/// job_AFA200.
pub const ACIT: Tables = Tables {
    pick: 0x1A80,
    flags: 0x1C80,
    pairs: 0x3CE0,
    kept: 0x1CC0,
};
/// job_C7CA00.
pub const NEXUS: Tables = Tables {
    pick: 0x1700,
    flags: 0x1900,
    pairs: 0x3960,
    kept: 0x1940,
};

const QUADS: u32 = LS_SIZE as u32 - 16;
/// The 128 registers.
pub type Regs = [[u32; 4]; 128];

const LS_BYTES: u32 = LS_SIZE as u32 - 1;
/// A vertex in a record, and in the output.
const PACKED: usize = 20;
const DONE: usize = 16;

/// Four vertices each.
fn trips(r: &Regs) -> u32 {
    (r[5][0].wrapping_add(3).cast_signed() >> 2).cast_unsigned()
}

/// Whether byte ranges `(start, length)` share nothing (none wraps).
fn apart(a: (u32, u32), b: (u32, u32)) -> bool {
    a.0 + a.1 <= b.0 || b.0 + b.1 <= a.0
}

/// Whether [`transform`] takes a run with these entry registers: a count that isn't absurd, no
/// output over what the SPU loop reads (three records ahead) and a matrix in bounds.
pub fn takes(r: &Regs, t: &Tables) -> bool {
    let n = trips(r);
    if n == 0 || n > 0x1000 {
        return false;
    }
    let (from, to) = (r[3][0], r[4][0]);
    let i = (from & QUADS, 80 * (n + 3) + 16);
    let o = (to & QUADS, 64 * n);
    let tables = [
        (t.pick + ((from & 12) << 5), 0x60),
        (t.flags, 0x40),
        (t.pairs, 0x20),
    ];
    [i, o].iter().all(|&(a, n)| a + n <= LS_SIZE as u32)
        && apart(i, o)
        && tables.iter().all(|&t| apart(o, t))
        && r[6..10].iter().flatten().all(|&m| (m >> 23) & 0xFF < 227)
}

/// The vertex loop whole, from the registers at its entry. False when it isn't taken: no SPU float
/// mode, too old a processor or not [`takes`].
///
/// # Safety
/// `ls` is a whole local store, touched only by this thread during the call.
pub unsafe fn transform(ls: *mut u8, r: &mut Regs, t: &Tables) -> bool {
    let wide = is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma");
    // SAFETY: the caller's contract, and the processor was asked.
    unsafe { transform_as(ls, r, t, wide) }
}

/// [`transform`] with AVX2 and FMA, which the processor must have, or without: the replay
/// compares both.
///
/// # Safety
/// `ls` is a whole local store, touched only by this thread during the call, and
/// the processor has AVX2 and FMA for `wide`.
pub unsafe fn transform_as(ls: *mut u8, r: &mut Regs, t: &Tables, wide: bool) -> bool {
    if !(host_truncates() && takes(r, t) && (wide || is_x86_feature_detected!("sse4.1"))) {
        return false;
    }
    let n = trips(r) as usize;
    let rows: &[[u32; 4]; 4] = r[6..10].first_chunk().unwrap();
    // SAFETY: `takes` checked that both ranges are inside the store, which the caller vouches
    // for as for `wide`, and SSE4.1 was asked for.
    unsafe {
        let from = ls.add((r[3][0] & (LS_SIZE as u32 - 4)) as usize);
        let to = ls.add((r[4][0] & QUADS) as usize);
        if wide {
            eights(from, to, n, rows);
        } else {
            fours(from, to, n, rows);
        }
    }
    r[3] = r[3].map(|x| x.wrapping_add(80 * (n as u32 + 3)));
    true
}

/// `n` records at `from` to `to`.
///
/// # Safety
/// The records and their 64 bytes of output each are valid and apart.
#[target_feature(enable = "avx2,fma")]
unsafe fn eights(from: *const u8, to: *mut u8, n: usize, rows: &[[u32; 4]; 4]) {
    let m = rows.map(|r| r.map(|x| _mm256_set1_ps(f32::from_bits(x))));
    // The big-endian halves of a 32-bit lane swapped to the host's x below y.
    let swap = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14,
    ));
    let words = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12,
    ));
    let zero = _mm256_setzero_ps();
    for i in (0..n).step_by(2) {
        // The last of an odd number is done twice and stored once.
        let both = i + 1 < n;
        // SAFETY: the caller's contract: vertex k's 16 bytes end inside its record.
        let (low, high) = unsafe {
            let low = from.add(80 * i);
            (low, if both { low.add(80) } else { low })
        };
        let pair = |k: usize| unsafe {
            let a = _mm_loadu_si128(low.add(PACKED * k).cast());
            _mm256_inserti128_si256::<1>(
                _mm256_castsi128_si256(a),
                _mm_loadu_si128(high.add(PACKED * k).cast()),
            )
        };
        let (a, b, c, d) = (pair(0), pair(1), pair(2), pair(3));
        let (ab, cd) = (_mm256_unpacklo_epi32(a, b), _mm256_unpacklo_epi32(c, d));
        let xy = _mm256_shuffle_epi8(_mm256_unpacklo_epi64(ab, cd), swap);
        let z = _mm256_shuffle_epi8(_mm256_unpackhi_epi64(ab, cd), swap);
        let wide = |v| _mm256_cvtepi32_ps(_mm256_srai_epi32::<16>(v));
        let (x, y, z) = (
            wide(_mm256_slli_epi32::<16>(xy)),
            wide(xy),
            wide(_mm256_slli_epi32::<16>(z)),
        );
        let row = |[mx, my, mz, m1]: [__m256; 4]| {
            let t = _mm256_fmadd_ps(x, mx, m1);
            let t = _mm256_fmadd_ps(y, my, t);
            // Adding +0 makes a -0 the SPU's +0.
            _mm256_add_ps(_mm256_fmadd_ps(z, mz, t), zero)
        };
        let [cx, cy, cz, cw] = m.map(row);
        // A clip byte: bit 7 from the sign of `s`, the others set where `v` is past w.
        let clip = |v: __m256, s: __m256, at: i32| {
            let past = _mm256_cmp_ps::<_CMP_GT_OQ>(v, cw);
            let sign = _mm256_cmp_ps::<_CMP_LT_OQ>(s, zero);
            let bit = |b: i32| _mm256_castsi256_ps(_mm256_set1_epi32(b << at));
            _mm256_or_ps(
                _mm256_and_ps(past, bit(0x7F)),
                _mm256_and_ps(sign, bit(0x80)),
            )
        };
        let flags = _mm256_or_ps(
            _mm256_or_ps(
                clip(cx, _mm256_add_ps(cx, cw), 24),
                clip(cy, _mm256_add_ps(cy, cw), 16),
            ),
            clip(cz, cz, 8),
        );
        let (fx0, fx1) = (_mm256_unpacklo_ps(flags, cx), _mm256_unpackhi_ps(flags, cx));
        let (yw0, yw1) = (_mm256_unpacklo_ps(cy, cw), _mm256_unpackhi_ps(cy, cw));
        let out = [
            _mm256_shuffle_ps::<0x44>(fx0, yw0),
            _mm256_shuffle_ps::<0xEE>(fx0, yw0),
            _mm256_shuffle_ps::<0x44>(fx1, yw1),
            _mm256_shuffle_ps::<0xEE>(fx1, yw1),
        ];
        for (k, v) in out.into_iter().enumerate() {
            let v = _mm256_shuffle_epi8(_mm256_castps_si256(v), words);
            // SAFETY: the caller's contract.
            unsafe {
                let to = to.add(64 * i + DONE * k);
                _mm_storeu_si128(to.cast(), _mm256_castsi256_si128(v));
                if both {
                    _mm_storeu_si128(to.add(64).cast(), _mm256_extracti128_si256::<1>(v));
                }
            }
        }
    }
}

/// [`eights`] without FMA, a record at a time.
///
/// # Safety
/// As for [`eights`].
#[target_feature(enable = "sse4.1")]
unsafe fn fours(from: *const u8, to: *mut u8, n: usize, rows: &[[u32; 4]; 4]) {
    // `a*b + c` in one truncation: the product is exact in double, and the sum truncated to 53
    // bits and then to 24 is the exact sum truncated.
    let fma = |a: __m128, b: __m128, c: __m128| {
        let half = |a, b, c| {
            let (a, b, c) = (_mm_cvtps_pd(a), _mm_cvtps_pd(b), _mm_cvtps_pd(c));
            _mm_cvtpd_ps(_mm_add_pd(_mm_mul_pd(a, b), c))
        };
        let up = |x| _mm_movehl_ps(x, x);
        _mm_movelh_ps(half(a, b, c), half(up(a), up(b), up(c)))
    };
    let m = rows.map(|r| r.map(|x| _mm_set1_ps(f32::from_bits(x))));
    let swap = _mm_setr_epi8(1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14);
    let words = _mm_setr_epi8(3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12);
    let zero = _mm_setzero_ps();
    for i in 0..n {
        // SAFETY: the caller's contract: vertex k's 16 bytes end inside its record.
        let one = |k: usize| unsafe { _mm_loadu_si128(from.add(80 * i + PACKED * k).cast()) };
        let ab = _mm_unpacklo_epi32(one(0), one(1));
        let cd = _mm_unpacklo_epi32(one(2), one(3));
        let xy = _mm_shuffle_epi8(_mm_unpacklo_epi64(ab, cd), swap);
        let z = _mm_shuffle_epi8(_mm_unpackhi_epi64(ab, cd), swap);
        let wide = |v| _mm_cvtepi32_ps(_mm_srai_epi32::<16>(v));
        let (x, y, z) = (
            wide(_mm_slli_epi32::<16>(xy)),
            wide(xy),
            wide(_mm_slli_epi32::<16>(z)),
        );
        let [cx, cy, cz, cw] =
            m.map(|[mx, my, mz, m1]| _mm_add_ps(fma(z, mz, fma(y, my, fma(x, mx, m1))), zero));
        let clip = |v: __m128, s: __m128, at: i32| {
            let bit = |b: i32| _mm_castsi128_ps(_mm_set1_epi32(b << at));
            _mm_or_ps(
                _mm_and_ps(_mm_cmpgt_ps(v, cw), bit(0x7F)),
                _mm_and_ps(_mm_cmplt_ps(s, zero), bit(0x80)),
            )
        };
        let flags = _mm_or_ps(
            _mm_or_ps(
                clip(cx, _mm_add_ps(cx, cw), 24),
                clip(cy, _mm_add_ps(cy, cw), 16),
            ),
            clip(cz, cz, 8),
        );
        let (fx0, fx1) = (_mm_unpacklo_ps(flags, cx), _mm_unpackhi_ps(flags, cx));
        let (yw0, yw1) = (_mm_unpacklo_ps(cy, cw), _mm_unpackhi_ps(cy, cw));
        let out = [
            _mm_movelh_ps(fx0, yw0),
            _mm_movehl_ps(yw0, fx0),
            _mm_movelh_ps(fx1, yw1),
            _mm_movehl_ps(yw1, fx1),
        ];
        for (k, v) in out.into_iter().enumerate() {
            let v = _mm_shuffle_epi8(_mm_castps_si128(v), words);
            // SAFETY: the caller's contract.
            unsafe { _mm_storeu_si128(to.add(64 * i + DONE * k).cast(), v) };
        }
    }
}

/// Indices in a turn of the cull: eight triangles.
const TURN: u32 = 24;

/// Turns of eight triangles.
fn turns(r: &Regs) -> u32 {
    (r[6][0].wrapping_add(TURN - 1) & 0xFFFF) / TURN
}

/// Whether [`cull`] may take a run with these entry registers: whole addresses, a list that stays
/// in the store, and kept indices that go neither over it nor over the job's shuffles. The corners
/// are only known once the list is read.
pub fn cull_takes(r: &Regs, t: &Tables) -> bool {
    let n = turns(r);
    let (to, from, corners) = (r[3][0], r[4][0], r[5][0]);
    let whole = (to | from) & 1 == 0 && corners & 15 == 0;
    let size = 48 * n + 0x50;
    let (o, i) = ((to & QUADS, size), (from & QUADS, size));
    // The shuffles that close up the kept indices, 32 bytes for each mask, and the ones after.
    let tables = (t.kept, 0x2080);
    let (count, way) = (r[6][0], r[7]);
    whole
        && n > 0
        && count <= TURN * n
        && [o, i].iter().all(|&(a, n)| a + n <= LS_SIZE as u32)
        && apart(o, i)
        && apart(o, tables)
        && apart(i, tables)
        && way.iter().all(|&w| (w ^ way[0]) >> 31 == 0)
}

/// The triangle cull whole, from the registers at its entry: the `r6` indices at r4 of corners at
/// r5 ([`transform`]'s output) go to r3 without the triangles that share a clip flag or go round
/// the other way than r7's sign says. False when it isn't taken, with at most bytes written that
/// the lifted function writes too: not [`cull_takes`], corners it would write over, or one past
/// 2^40, whose determinant might leave the host's range. It needs AVX2 and FMA.
///
/// # Safety
/// `ls` is a whole local store, touched only by this thread during the call.
pub unsafe fn cull(ls: *mut u8, r: &mut Regs, t: &Tables) -> bool {
    let wide = is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma");
    if !(wide && host_truncates() && cull_takes(r, t)) {
        return false;
    }
    let (n, base) = (turns(r), r[5][0]);
    let (to, from) = (r[3][0] & LS_BYTES, r[4][0] & LS_BYTES);
    // SAFETY: `cull_takes` checked that the list and what is kept are inside the store and apart,
    // the check here does the same for the corners, and the processor has AVX2 and FMA.
    let kept = unsafe {
        // The list is filled up with zeros to the end of its last turn.
        let end = from + 2 * r[6][0];
        let filled = (end & !15) + 0x40;
        ls.add(end as usize).write_bytes(0, (filled - end) as usize);
        let most = most(ls.add(from as usize), n);
        let corners = (base & LS_BYTES, 16 * (most + 1));
        let out = (to & !15, 48 * n + 0x50);
        if corners.0 + corners.1 > LS_SIZE as u32 || !apart(out, corners) {
            return false;
        }
        let corners = ls.add(corners.0 as usize);
        let Some(kept) = keep(ls, to, ls.add(from as usize), corners, n, r[7][0]) else {
            return false;
        };
        kept
    };
    // The count is at most what came in; the other lanes go through the same sums.
    r[3] = std::array::from_fn(|k| {
        let start = r[3][k];
        let at = start.wrapping_add(if k == 0 { kept } else { 0 });
        let limit = start.wrapping_add(r[6][k] << 1);
        let at = if at.cast_signed() > limit.cast_signed() {
            limit
        } else {
            at
        };
        (at.wrapping_sub(start).cast_signed() >> 1).cast_unsigned()
    });
    true
}

/// The highest of the indices of `n` turns at `from`.
///
/// # Safety
/// They are valid to read.
#[target_feature(enable = "avx2")]
unsafe fn most(from: *const u8, n: u32) -> u32 {
    let swap = _mm_setr_epi8(1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14);
    let mut most = _mm_setzero_si128();
    for k in 0..3 * n as usize {
        // SAFETY: the caller's contract.
        let q = unsafe { _mm_loadu_si128(from.add(16 * k).cast()) };
        most = _mm_max_epu16(most, _mm_shuffle_epi8(q, swap));
    }
    // The least of what they lack is what the highest lacks.
    let lack = _mm_minpos_epu16(_mm_xor_si128(most, _mm_set1_epi32(!0)));
    0xFFFF - (_mm_cvtsi128_si32(lack).cast_unsigned() & 0xFFFF)
}

/// `n` turns of the cull, the kept indices to `to` in `ls`: their bytes, or None at a corner past
/// 2^40.
///
/// # Safety
/// All of the list at `from`, the corners it names and the output are valid, and the output is apart
/// from the others.
#[target_feature(enable = "avx2,fma")]
unsafe fn keep(
    ls: *mut u8,
    to: u32,
    from: *const u8,
    corners: *const u8,
    n: u32,
    way: u32,
) -> Option<u32> {
    let words = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12,
    ));
    let size = _mm256_set1_epi32(i32::MAX);
    let zero = _mm256_setzero_ps();
    let way = if way >> 31 != 0 { 0xFF } else { 0 };
    let (mut next, mut end) = (to, to);
    for turn in 0..n as usize {
        // SAFETY: the caller's contract.
        let from = unsafe { from.add(48 * turn) };
        let mut largest = _mm256_setzero_si256();
        // Corner `c` of the eight triangles: clip flags (as they lie in the store), x, y and w.
        let mut corner = |c: usize| {
            // SAFETY: the caller's contract.
            let at = |t: usize| unsafe {
                let i = from.add(6 * t + 2 * c).cast::<u16>().read_unaligned();
                corners.add(16 * usize::from(i.swap_bytes())).cast()
            };
            // SAFETY: as above.
            let pair = |t: usize| unsafe {
                let low = _mm256_castsi128_si256(_mm_loadu_si128(at(t)));
                _mm256_inserti128_si256::<1>(low, _mm_loadu_si128(at(t + 4)))
            };
            let (p, q, r, s) = (pair(0), pair(1), pair(2), pair(3));
            let (fx0, yw0) = (_mm256_unpacklo_epi32(p, q), _mm256_unpackhi_epi32(p, q));
            let (fx1, yw1) = (_mm256_unpacklo_epi32(r, s), _mm256_unpackhi_epi32(r, s));
            let mut word = |v| {
                let v = _mm256_shuffle_epi8(v, words);
                largest = _mm256_max_epi32(largest, _mm256_and_si256(v, size));
                _mm256_castsi256_ps(v)
            };
            let x = word(_mm256_unpackhi_epi64(fx0, fx1));
            let y = word(_mm256_unpacklo_epi64(yw0, yw1));
            let w = word(_mm256_unpackhi_epi64(yw0, yw1));
            (_mm256_unpacklo_epi64(fx0, fx1), [x, y, w])
        };
        let ((fa, a), (fb, b), (fc, c)) = (corner(0), corner(1), corner(2));
        // The determinant in the SPU's order. No product of three or sum of six reaches 2^123.
        let minor = |i: usize, j: usize| {
            let t = _mm256_mul_ps(b[j], c[i]);
            _mm256_fmsub_ps(b[i], c[j], t)
        };
        let p = _mm256_mul_ps(minor(1, 2), a[0]);
        let p = _mm256_fmadd_ps(minor(2, 0), a[1], p);
        let p = _mm256_fmadd_ps(minor(0, 1), a[2], p);
        let turned = _mm256_movemask_ps(_mm256_cmp_ps::<_CMP_LT_OQ>(p, zero));
        let over = _mm256_cmpgt_epi32(largest, _mm256_set1_epi32(((127 + 40) << 23) - 1));
        if _mm256_testz_si256(over, over) == 0 {
            return None;
        }
        let out = _mm256_and_si256(_mm256_and_si256(fa, fb), fc);
        let inside = _mm256_cmpeq_epi32(out, _mm256_setzero_si256());
        let stays = _mm256_movemask_ps(_mm256_castsi256_ps(inside)) & !(turned ^ way);
        end = (next & !15) + 0x40;
        for t in 0..8 {
            // SAFETY: the caller's contract. Two bytes too many are read, inside the list's
            // filling, and written, under the turn's `end`: the next triangle or zeros go there.
            unsafe {
                let three = from.add(6 * t).cast::<u64>().read_unaligned();
                ls.add(next as usize).cast::<u64>().write_unaligned(three);
            }
            next += 6 * (stays >> t & 1).cast_unsigned();
        }
    }
    // SAFETY: as above.
    unsafe { ls.add(next as usize).write_bytes(0, (end - next) as usize) };
    Some(next - to)
}
