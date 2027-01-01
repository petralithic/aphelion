//! 0x120's loop on x86-64, a trip's eight vertices at a time: what the SPU's statements work out,
//! written for this processor's registers.
//!
//! The SPU code has 32 live registers in its loop and turns them about with two-register
//! shuffles, which cost three instructions and two loads each here. What they do is simple:
//!
//! - A quadword of the mesh is four words. The first four vertices take the words as they are
//!   and the next four their low halves moved up, both over 2^26: one axis of eight vertices.
//! - A place is the matrix's rows by the three axes and its last row, each step truncated.
//! - A vertex's code has the bits of [`MIN`] of the axes that are under the box and those of
//!   [`MAX`] of the ones over it.
//!
//! That is what the shuffles do only with the controls in [`CONTROLS`], and the host's floats are
//! the SPU's only for the matrices and boxes [`Case::new`] takes. All others go to the parent's code.

use super::{LS_MASK, Ls, SHUFFLES};
use crate::jobs::spu_ops::Regs;
use core::arch::x86_64::*;

/// The job's five shuffle controls.
const CONTROLS: [[u32; 4]; 5] = [
    [0x0203_8080, 0x0607_8080, 0x0A0B_8080, 0x0E0F_8080],
    [0x0011_0213, 0x0415_0617, 0x0819_0A1B, 0x0C1D_0E1F],
    [0x0001_1213, 0x0405_1617, 0x0809_1A1B, 0x0C0D_1E1F],
    [0x0001_0203, 0x1011_1213, 0x0405_0607, 0x1415_1617],
    [0x0809_0A0B, 0x1819_1A1B, 0x0C0D_0E0F, 0x1C1D_1E1F],
];

/// The bits of a vertex's code for an axis under the box's least place.
const MIN: [u32; 3] = [0xF000_0000, 0x00F0_0000, 0x0000_F0F0];
/// And over its greatest.
const MAX: [u32; 3] = [0x0F00_0000, 0x000F_0000, 0x0000_0F0F];

/// The matrix words' exponents this code takes besides zeros. With all under 2^120 no step
/// reaches the largest single. Without AVX2 a step stays in double and isn't flushed: with none
/// under 2^-77 a step's bits are all worth 2^-126 or more, so it is never too small for a single.
const EXPONENTS: (i32, i32) = if cfg!(feature = "avx2") {
    (0, 247)
} else {
    (50, 247)
};

/// What a call's trips have in common.
pub(super) struct Case {
    /// The matrix's rows, three axes each.
    rows: [[f32; 3]; 4],
    /// The box's least and greatest places.
    least: [f32; 3],
    most: [f32; 3],
}

impl Case {
    /// The call in `r`, if its shuffles, matrix and box are ones this code gives the SPU's
    /// results for.
    #[cfg_attr(feature = "avx2", target_feature(enable = "avx2,fma"))]
    #[cfg_attr(not(feature = "avx2"), target_feature(enable = "sse4.2"))]
    #[inline]
    pub(super) fn new(ls: Ls, r: &Regs) -> Option<Self> {
        let mut other = _mm_setzero_si128();
        for (have, want) in ls.five(SHUFFLES).into_iter().zip(CONTROLS) {
            other = _mm_or_si128(other, _mm_xor_si128(have, super::v(want)));
        }
        // The words 0 to 2 that are neither a zero nor of an exponent from `least` to under `end`.
        let axes = _mm_setr_epi32(!0, !0, !0, 0);
        let odd = |x: __m128i, (least, end): (i32, i32)| {
            let m = _mm_and_si128(_mm_and_si128(x, axes), _mm_set1_epi32(0x7FFF_FFFF));
            let under = _mm_cmpgt_epi32(_mm_set1_epi32(least << 23), m);
            let over = _mm_cmpgt_epi32(m, _mm_set1_epi32((end << 23) - 1));
            let zero = _mm_cmpeq_epi32(m, _mm_setzero_si128());
            _mm_andnot_si128(zero, _mm_or_si128(under, over))
        };
        let rows: [__m128i; 4] = std::array::from_fn(|i| ls.q(r[6][0].wrapping_add(16 * i as u32)));
        for x in rows {
            other = _mm_or_si128(other, odd(x, EXPONENTS));
        }
        for x in [r[7], r[8]] {
            other = _mm_or_si128(other, odd(super::v(x), (1, 255)));
        }
        let axes = |x: [u32; 4]| [x[0], x[1], x[2]].map(f32::from_bits);
        (_mm_testz_si128(other, other) != 0).then(|| Self {
            rows: rows.map(|x| axes(super::w(x))),
            least: axes(r[7]),
            most: axes(r[8]),
        })
    }
}

/// Halfwords `at` and `at` + 4, + 8, + 12 (SPU bytes) as words, or zeros.
const fn halves(at: Option<i8>) -> [i8; 16] {
    let mut x = [-1; 16];
    if let Some(at) = at {
        let mut i = 0;
        while i < 4 {
            x[4 * i] = 4 * i as i8 + at + 1;
            x[4 * i + 1] = 4 * i as i8 + at;
            i += 1;
        }
    }
    x
}

const REV: [i8; 16] = [3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12];
/// 2^-10 and 2^-26: the scales of a word's halves.
const HIGH: f32 = 1.0 / 1024.0;
const LOW: f32 = 1.0 / 67_108_864.0;

/// `trips` trips, from the mesh at r4 to the table at r3.
///
/// # Safety
/// The thread has the SPU's float mode, `transform_fits` holds for the call, and `c` is its case.
#[cfg(feature = "avx2")]
#[target_feature(enable = "avx2,fma")]
pub(super) unsafe fn run(ls: Ls, c: &Case, r: &Regs, trips: usize) {
    let two = |a: [i8; 16], b: [i8; 16]| {
        // SAFETY: 16 bytes each.
        unsafe { _mm256_loadu2_m128i(b.as_ptr().cast(), a.as_ptr().cast()) }
    };
    let all = |x: f32| _mm256_set1_ps(x);
    let bits = |x: u32| _mm256_castsi256_ps(_mm256_set1_epi32(x as i32));
    // The first four vertices' high halves and the others' (low) ones, then the first's low.
    let (first, second) = (
        two(halves(Some(0)), halves(Some(2))),
        two(halves(Some(2)), halves(None)),
    );
    let rev = two(REV, REV);
    let rows = c.rows.map(|x| x.map(all));
    let (least, most) = (c.least.map(all), c.most.map(all));
    let (min, max) = (MIN.map(bits), MAX.map(bits));
    let (high, low, zero) = (all(HIGH), all(LOW), _mm256_setzero_ps());
    // SAFETY: `transform_fits`: the trips' loads and stores are all inside the store.
    unsafe {
        let mut from = ls.0.add((r[4][0] & LS_MASK) as usize).cast_const();
        let mut to = ls.0.add((r[3][0] & LS_MASK) as usize);
        for _ in 0..trips {
            let axis = |k: usize| {
                let q = _mm256_broadcastsi128_si256(_mm_loadu_si128(from.add(16 * k).cast()));
                let h = _mm256_cvtepi32_ps(_mm256_shuffle_epi8(q, first));
                let l = _mm256_cvtepi32_ps(_mm256_shuffle_epi8(q, second));
                // Truncated once, as the SPU's conversion.
                _mm256_fmadd_ps(h, high, _mm256_mul_ps(l, low))
            };
            let (x, y, z) = (axis(0), axis(1), axis(2));
            let place = |k: usize| {
                let p = _mm256_fmadd_ps(x, rows[0][k], rows[3][k]);
                let p = _mm256_fmadd_ps(y, rows[1][k], p);
                // A zero is +0.
                _mm256_add_ps(_mm256_fmadd_ps(z, rows[2][k], p), zero)
            };
            let p = [place(0), place(1), place(2)];
            let out = |k: usize| {
                let under = _mm256_cmp_ps::<_CMP_GT_OQ>(least[k], p[k]);
                let over = _mm256_cmp_ps::<_CMP_GT_OQ>(p[k], most[k]);
                _mm256_or_ps(_mm256_and_ps(under, min[k]), _mm256_and_ps(over, max[k]))
            };
            let code = _mm256_or_ps(_mm256_or_ps(out(0), out(1)), out(2));
            let i = |x: __m256| _mm256_castps_si256(x);
            let (a, b) = (
                _mm256_unpacklo_ps(p[0], p[2]),
                _mm256_unpackhi_ps(p[0], p[2]),
            );
            let (d, e) = (
                _mm256_unpacklo_ps(p[1], code),
                _mm256_unpackhi_ps(p[1], code),
            );
            let vertices = [
                _mm256_unpacklo_ps(a, d),
                _mm256_unpackhi_ps(a, d),
                _mm256_unpacklo_ps(b, e),
                _mm256_unpackhi_ps(b, e),
            ];
            for (k, x) in vertices.into_iter().enumerate() {
                let x = _mm256_shuffle_epi8(i(x), rev);
                _mm_storeu_si128(to.add(16 * k).cast(), _mm256_castsi256_si128(x));
                _mm_storeu_si128(to.add(64 + 16 * k).cast(), _mm256_extracti128_si256::<1>(x));
            }
            from = from.wrapping_add(48);
            to = to.wrapping_add(128);
        }
    }
}

/// `trips` trips, from the mesh at r4 to the table at r3. A step is two vertices in double, where
/// the product is exact and clearing 29 bits truncates the sum to a single's.
///
/// # Safety
/// The thread has the SPU's float mode, `transform_fits` holds for the call, and `c` is its case.
#[cfg(not(feature = "avx2"))]
#[target_feature(enable = "sse4.2")]
pub(super) unsafe fn run(ls: Ls, c: &Case, r: &Regs, trips: usize) {
    // SAFETY: 16 bytes.
    let bytes = |a: [i8; 16]| unsafe { _mm_loadu_si128(a.as_ptr().cast()) };
    let bits = |x: u32| _mm_castsi128_ps(_mm_set1_epi32(x as i32));
    let (upper, lower) = (bytes(halves(Some(0))), bytes(halves(Some(2))));
    let rev = bytes(REV);
    let rows = c.rows.map(|x| x.map(|x| _mm_set1_pd(f64::from(x))));
    let (least, most) = (
        c.least.map(|x| _mm_set1_ps(x)),
        c.most.map(|x| _mm_set1_ps(x)),
    );
    let (min, max) = (MIN.map(bits), MAX.map(bits));
    let (high, low, zero) = (_mm_set1_ps(HIGH), _mm_set1_ps(LOW), _mm_setzero_ps());
    let single = _mm_castsi128_pd(_mm_set1_epi64x(!0x1FFF_FFFF));
    // SAFETY: `transform_fits`: the trips' loads and stores are all inside the store.
    unsafe {
        let mut from = ls.0.add((r[4][0] & LS_MASK) as usize).cast_const();
        let mut to = ls.0.add((r[3][0] & LS_MASK) as usize);
        for _ in 0..trips {
            let axis = |k: usize| {
                let q = _mm_loadu_si128(from.add(16 * k).cast());
                let h = _mm_cvtepi32_ps(_mm_shuffle_epi8(q, upper));
                let l = _mm_cvtepi32_ps(_mm_shuffle_epi8(q, lower));
                // Truncated once, as the SPU's conversion.
                let a = _mm_add_ps(_mm_mul_ps(h, high), _mm_mul_ps(l, low));
                let b = _mm_mul_ps(l, high);
                [a, b].map(|x| [_mm_cvtps_pd(x), _mm_cvtps_pd(_mm_movehl_ps(x, x))])
            };
            let axes = [axis(0), axis(1), axis(2)];
            for (half, to) in [to, to.wrapping_add(64)].into_iter().enumerate() {
                let place = |k: usize| {
                    let two = |i: usize| {
                        let at = |axis: usize| _mm_mul_pd(axes[axis][half][i], rows[axis][k]);
                        let p = _mm_and_pd(_mm_add_pd(at(0), rows[3][k]), single);
                        let p = _mm_and_pd(_mm_add_pd(at(1), p), single);
                        _mm_cvtpd_ps(_mm_add_pd(at(2), p))
                    };
                    // A zero is +0.
                    _mm_add_ps(_mm_movelh_ps(two(0), two(1)), zero)
                };
                let p = [place(0), place(1), place(2)];
                let out = |k: usize| {
                    let under = _mm_cmplt_ps(p[k], least[k]);
                    let over = _mm_cmplt_ps(most[k], p[k]);
                    _mm_or_ps(_mm_and_ps(under, min[k]), _mm_and_ps(over, max[k]))
                };
                let code = _mm_or_ps(_mm_or_ps(out(0), out(1)), out(2));
                let (a, b) = (_mm_unpacklo_ps(p[0], p[2]), _mm_unpackhi_ps(p[0], p[2]));
                let (d, e) = (_mm_unpacklo_ps(p[1], code), _mm_unpackhi_ps(p[1], code));
                let vertices = [
                    _mm_unpacklo_ps(a, d),
                    _mm_unpackhi_ps(a, d),
                    _mm_unpacklo_ps(b, e),
                    _mm_unpackhi_ps(b, e),
                ];
                for (k, x) in vertices.into_iter().enumerate() {
                    let x = _mm_shuffle_epi8(_mm_castps_si128(x), rev);
                    _mm_storeu_si128(to.add(16 * k).cast(), x);
                }
            }
            from = from.wrapping_add(48);
            to = to.wrapping_add(128);
        }
    }
}
