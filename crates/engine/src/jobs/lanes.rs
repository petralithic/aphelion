//! The narrow kernels' float work written once, four lanes at a time (a triangle or a call in
//! each): on a [`Loose`] NEON block where the host allows it, and on [`Fpu`]'s exact ops when
//! it doesn't or a result left the block's range ([`run`]). Both give the SPU's words, so the
//! kernels' code is the same for each.

#[cfg(target_arch = "aarch64")]
use super::spu_ops::{Loose, dup_v, fcgt_ieee, fcgt_v};
use super::spu_ops::{W, zip};
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::{Q, ls::Ls};

pub const ONE: u32 = 0x3F80_0000;
pub const HALF: u32 = 0x3F00_0000;
/// About 1e-5, and its negation.
pub const EPS: u32 = 0x3727_C5AC;
pub const NEG_EPS: u32 = 0xB727_C5AC;
pub const SIGN: u32 = 0x8000_0000;
/// The overlays' YZXX shuffle: words 1, 2, 0, 0.
pub const YZXX: W = [0x0405_0607, 0x0809_0A0B, 0x0001_0203, 0x0001_0203];

#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn ld(ls: *mut u8, a: u32) -> W {
    // SAFETY: the store behind `ls` (the FFI layer's contract); `q` masks the address.
    unsafe { Ls::from_ptr(ls) }.q(a).0
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn st(ls: *mut u8, a: u32, q: W) {
    // SAFETY: as in `ld`.
    unsafe { Ls::from_ptr(ls) }.set_q(a, Q(q));
}

/// The SPU's ops on four lanes. `gt` is fcgt for the block's results and normal constants
/// (on [`Loose`], the host's compare); `gt_spu` is fcgt for any words.
pub trait Lanes {
    type V: Copy;
    fn dup(x: u32) -> Self::V;
    fn v(w: W) -> Self::V;
    fn w(x: Self::V) -> W;
    fn fa(&mut self, a: Self::V, b: Self::V) -> Self::V;
    fn fs(&mut self, a: Self::V, b: Self::V) -> Self::V;
    fn fm(&mut self, a: Self::V, b: Self::V) -> Self::V;
    fn fma(&mut self, a: Self::V, b: Self::V, c: Self::V) -> Self::V;
    fn fnms(&mut self, a: Self::V, b: Self::V, c: Self::V) -> Self::V;
    fn gt(a: Self::V, b: Self::V) -> Self::V;
    fn gt_spu(a: Self::V, b: Self::V) -> Self::V;
    /// Bitwise `m ? yes : no`.
    fn sel(m: Self::V, yes: Self::V, no: Self::V) -> Self::V;
    fn and(a: Self::V, b: Self::V) -> Self::V;
    fn or(a: Self::V, b: Self::V) -> Self::V;
    fn xor(a: Self::V, b: Self::V) -> Self::V;
    /// A zero result as the SPU's +0, for values that are stored or leave the block.
    fn flush(x: Self::V) -> Self::V;
    /// fi(x, frest(x)) and fi(x, frsqest(x)).
    fn recip(x: Self::V) -> Self::V;
    fn rsqrt(x: Self::V) -> Self::V;
    /// The lanes where a block may take 1 for `recip(x)` (x is 0, whose reciprocal the SPU
    /// gives as a float past the host's range), when every value it multiplies is 0 there
    /// too ([`Lanes::need_zero`]). None on the exact ops, which take the SPU's own.
    fn flat(x: Self::V) -> Self::V;
    /// Out of range in the lanes `m` sets where `x` isn't 0.
    fn need_zero(&mut self, m: Self::V, x: Self::V);
    /// The quadword at `a` with its words in the lanes.
    fn ld(ls: *mut u8, a: u32) -> Self::V;
    /// Words 0 to 3 of four quadwords, a quadword's in each lane.
    fn tr(q: [Self::V; 4]) -> [Self::V; 4];
}

/// `f` on a [`Loose`] block, or on `fpu`'s exact ops when the host doesn't truncate or a
/// result left the block's range. With `else`, the exact run is that expression instead: a
/// call to one shared out-of-line function, so a kernel used at several sites keeps one copy
/// of its exact (cold) instance instead of one inlined at each.
macro_rules! run {
    ($fpu:expr, |$o:ident| $body:expr, else $exact:expr) => {{
        #[cfg(target_arch = "aarch64")]
        let fast = perihelion_runtime::spu::float::host_truncates()
            .then(|| {
                let $o = &mut $crate::jobs::spu_ops::Loose::new();
                let r = $body;
                $o.in_range().then_some(r)
            })
            .flatten();
        #[cfg(not(target_arch = "aarch64"))]
        let fast = None;
        fast.unwrap_or_else(|| $exact)
    }};
    ($fpu:expr, |$o:ident| $body:expr) => {
        run!($fpu, |$o| $body, else {
            let $o = &mut { $fpu };
            $body
        })
    };
}
pub(crate) use run;

/// `[f(x), f(y), f(z)]`, written out: `array::map` with a closure that borrows the op
/// block isn't always inlined, and then the block's range mask goes through memory.
#[inline(always)]
pub fn map3<T, U>([x, y, z]: [T; 3], mut f: impl FnMut(T) -> U) -> [U; 3] {
    let x = f(x);
    let y = f(y);
    [x, y, f(z)]
}

/// [`map3`] for four.
#[inline(always)]
pub fn map4<T, U>([x, y, z, w]: [T; 4], mut f: impl FnMut(T) -> U) -> [U; 4] {
    let x = f(x);
    let y = f(y);
    let z = f(z);
    [x, y, z, f(w)]
}

/// `[y, z, x]`: the YZXX shuffle's first three words.
#[inline(always)]
pub fn yzx<T: Copy>([x, y, z]: [T; 3]) -> [T; 3] {
    [y, z, x]
}

/// fa(fa(x, y), z): what the shlqbyi-and-fa pairs leave in the preferred slot.
#[inline(always)]
pub fn sum3<L: Lanes>(o: &mut L, [x, y, z]: [L::V; 3]) -> L::V {
    let s = o.fa(x, y);
    o.fa(s, z)
}

/// `1 / sqrt(x)` as the SPU code refines it: frsqest, fi and one Newton step, each op the
/// SPU's.
#[inline(always)]
pub fn inv_sqrt(f: Fpu, x: u32) -> u32 {
    let y = float::fi(x, float::frsqest(x));
    f.fma(f.fnms(x, f.fm(y, y), ONE), f.fm(y, HALF), y)
}

/// The dot product of two `[x, y, z]`, as the SPU sums it.
#[inline(always)]
pub fn dot<L: Lanes>(o: &mut L, a: [L::V; 3], b: [L::V; 3]) -> L::V {
    let p = map3([0, 1, 2], |i| o.fm(a[i], b[i]));
    sum3(o, p)
}

/// `a x b` as the SPU's shuffles order it: `yzx(b * yzx(a) - yzx(b) * a)`, fm then fnms.
#[inline(always)]
pub fn cross<L: Lanes>(o: &mut L, a: [L::V; 3], b: [L::V; 3]) -> [L::V; 3] {
    let (ya, yb) = (yzx(a), yzx(b));
    yzx(map3([0, 1, 2], |i| {
        let m = o.fm(b[i], ya[i]);
        o.fnms(yb[i], a[i], m)
    }))
}

/// The corners `[v0, v1, v2]` (each `[x, y, z]`) of the triangles of 48 bytes at `at`, `m`
/// of them (1 to 4; the rest repeat the last), a triangle in each lane.
#[inline(always)]
pub fn corners<L: Lanes>(_: &L, ls: *mut u8, at: u32, m: u32) -> [[L::V; 3]; 3] {
    map3([0, 16, 32], |c| {
        let r = |j: u32| L::ld(ls, at.wrapping_add(48 * j.min(m - 1) + c));
        let [x, y, z, _] = L::tr([r(0), r(1), r(2), r(3)]);
        [x, y, z]
    })
}

impl Lanes for Fpu {
    type V = W;
    fn dup(x: u32) -> W {
        [x; 4]
    }
    fn v(w: W) -> W {
        w
    }
    fn w(x: W) -> W {
        x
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
    fn fnms(&mut self, a: W, b: W, c: W) -> W {
        self.fnms4(a, b, c)
    }
    fn gt(a: W, b: W) -> W {
        super::spu_ops::fcgt(a, b)
    }
    fn gt_spu(a: W, b: W) -> W {
        super::spu_ops::fcgt(a, b)
    }
    fn sel(m: W, yes: W, no: W) -> W {
        std::array::from_fn(|i| (yes[i] & m[i]) | (no[i] & !m[i]))
    }
    fn and(a: W, b: W) -> W {
        zip(a, b, |x, y| x & y)
    }
    fn or(a: W, b: W) -> W {
        zip(a, b, |x, y| x | y)
    }
    fn xor(a: W, b: W) -> W {
        zip(a, b, |x, y| x ^ y)
    }
    fn flush(x: W) -> W {
        x
    }
    fn recip(x: W) -> W {
        x.map(|y| float::fi(y, float::frest(y)))
    }
    fn rsqrt(x: W) -> W {
        x.map(|y| float::fi(y, float::frsqest(y)))
    }
    fn flat(_: W) -> W {
        [0; 4]
    }
    fn need_zero(&mut self, _: W, _: W) {}
    fn ld(ls: *mut u8, a: u32) -> W {
        ld(ls, a)
    }
    fn tr(q: [W; 4]) -> [W; 4] {
        std::array::from_fn(|k| q.map(|w| w[k]))
    }
}

#[cfg(target_arch = "aarch64")]
impl Lanes for Loose {
    type V = core::arch::aarch64::uint32x4_t;
    #[inline(always)]
    fn dup(x: u32) -> Self::V {
        dup_v(x)
    }
    #[inline(always)]
    fn v(w: W) -> Self::V {
        float::neon::v(w)
    }
    #[inline(always)]
    fn w(x: Self::V) -> W {
        float::neon::q(x)
    }
    #[inline(always)]
    fn fa(&mut self, a: Self::V, b: Self::V) -> Self::V {
        Loose::fa(self, a, b)
    }
    #[inline(always)]
    fn fs(&mut self, a: Self::V, b: Self::V) -> Self::V {
        Loose::fs(self, a, b)
    }
    #[inline(always)]
    fn fm(&mut self, a: Self::V, b: Self::V) -> Self::V {
        Loose::fm(self, a, b)
    }
    #[inline(always)]
    fn fma(&mut self, a: Self::V, b: Self::V, c: Self::V) -> Self::V {
        Loose::fma(self, a, b, c)
    }
    #[inline(always)]
    fn fnms(&mut self, a: Self::V, b: Self::V, c: Self::V) -> Self::V {
        Loose::fnms(self, a, b, c)
    }
    #[inline(always)]
    fn gt(a: Self::V, b: Self::V) -> Self::V {
        fcgt_ieee(a, b)
    }
    #[inline(always)]
    fn gt_spu(a: Self::V, b: Self::V) -> Self::V {
        fcgt_v(a, b)
    }
    #[inline(always)]
    fn sel(m: Self::V, yes: Self::V, no: Self::V) -> Self::V {
        unsafe { core::arch::aarch64::vbslq_u32(m, yes, no) }
    }
    #[inline(always)]
    fn and(a: Self::V, b: Self::V) -> Self::V {
        unsafe { core::arch::aarch64::vandq_u32(a, b) }
    }
    #[inline(always)]
    fn or(a: Self::V, b: Self::V) -> Self::V {
        unsafe { core::arch::aarch64::vorrq_u32(a, b) }
    }
    #[inline(always)]
    fn xor(a: Self::V, b: Self::V) -> Self::V {
        unsafe { core::arch::aarch64::veorq_u32(a, b) }
    }
    #[inline(always)]
    fn flush(x: Self::V) -> Self::V {
        float::neon::flush(x)
    }
    #[inline(always)]
    fn recip(x: Self::V) -> Self::V {
        neon::frest_fi(float::neon::flush(x))
    }
    #[inline(always)]
    fn rsqrt(x: Self::V) -> Self::V {
        neon::frsqest_fi(float::neon::flush(x))
    }
    #[inline(always)]
    fn flat(x: Self::V) -> Self::V {
        unsafe { core::arch::aarch64::vceqzq_f32(core::arch::aarch64::vreinterpretq_f32_u32(x)) }
    }
    #[inline(always)]
    fn need_zero(&mut self, m: Self::V, x: Self::V) {
        Loose::need_zero(self, m, x);
    }
    #[inline(always)]
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    fn ld(ls: *mut u8, a: u32) -> Self::V {
        use core::arch::aarch64::*;
        use perihelion_runtime::spu::ls::LS_SIZE;
        let a = (a & (LS_SIZE as u32 - 1) & !15) as usize;
        // SAFETY: 16 bytes at a 16-aligned address under LS_SIZE in the store behind `ls`.
        unsafe { vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(ls.add(a)))) }
    }
    #[inline(always)]
    fn tr([a, b, c, d]: [Self::V; 4]) -> [Self::V; 4] {
        use core::arch::aarch64::*;
        unsafe {
            let (t0, t1) = (vtrn1q_u32(a, b), vtrn2q_u32(a, b));
            let (t2, t3) = (vtrn1q_u32(c, d), vtrn2q_u32(c, d));
            let (lo, hi) = (
                |x: Self::V, y: Self::V| {
                    vreinterpretq_u32_u64(vzip1q_u64(
                        vreinterpretq_u64_u32(x),
                        vreinterpretq_u64_u32(y),
                    ))
                },
                |x: Self::V, y: Self::V| {
                    vreinterpretq_u32_u64(vzip2q_u64(
                        vreinterpretq_u64_u32(x),
                        vreinterpretq_u64_u32(y),
                    ))
                },
            );
            [lo(t0, t2), lo(t1, t3), hi(t0, t2), hi(t1, t3)]
        }
    }
}

/// fi(x, frest(x)) in every NEON lane.
#[cfg(target_arch = "aarch64")]
pub mod neon {
    use super::SIGN;
    use crate::jobs::spu_ops::dup_v as dup;
    use core::arch::aarch64::*;
    use perihelion_runtime::spu::float::neon::V;
    /// Byte `s / 8` of each table entry.
    const fn bytes<const N: usize>(lut: &[u32; N], s: u32) -> [u8; N] {
        let mut b = [0u8; N];
        let mut i = 0;
        while i < N {
            b[i] = (lut[i] >> s) as u8;
            i += 1;
        }
        b
    }

    /// The estimate's interpolation from the table's `frac` and `x`'s low 19 bits: the
    /// exponent (`rexp`, less one on a borrow: the 33-bit value fell under 2^32, so it shifts
    /// up) and the fraction bits.
    #[inline(always)]
    fn step(frac: V, x: V, rexp: V) -> (V, V) {
        // SAFETY: NEON is part of the aarch64 baseline, and this touches no memory.
        unsafe {
            let base = vshlq_n_u32::<19>(vandq_u32(vshrq_n_u32::<10>(frac), dup(0x1FFF)));
            let prod = vmulq_u32(vandq_u32(frac, dup(0x3FF)), vandq_u32(x, dup(0x7_FFFF)));
            let d = vsubq_u32(base, prod);
            let low = vcltq_u32(base, prod);
            let m = vbslq_u32(low, vshlq_n_u32::<1>(d), d);
            (
                vaddq_u32(rexp, low),
                vandq_u32(vshrq_n_u32::<9>(m), dup(0x7F_FFFF)),
            )
        }
    }

    /// fi(x, frest(x)) in every lane, as `float::frest` and `float::fi` give it: the
    /// table's three bytes looked up by byte, the interpolation in 32 bits (the step times
    /// 19 bits of `x` stays under 2^29, so the 33-bit difference is its low word and a
    /// borrow).
    #[inline(always)]
    pub fn frest_fi(x: V) -> V {
        const LUT: [u32; 32] = [
            0x7FFBE0, 0x7F87A6, 0x70EF72, 0x708B40, 0x638B12, 0x633AEA, 0x5792C4, 0x574AA0,
            0x4CCA7E, 0x4C9262, 0x430A44, 0x42D62A, 0x3A2E12, 0x39FDFA, 0x3215E4, 0x31F1D2,
            0x2AA9BE, 0x2A85AC, 0x23D59A, 0x23BD8E, 0x1D8576, 0x1D8576, 0x17AD5A, 0x17AD5A,
            0x124543, 0x124543, 0x0D392D, 0x0D392D, 0x08851A, 0x08851A, 0x041D07, 0x041D07,
        ];
        const B: [[u8; 32]; 3] = [bytes(&LUT, 0), bytes(&LUT, 8), bytes(&LUT, 16)];
        unsafe {
            let tbl =
                |b: &[u8; 32], i| vreinterpretq_u32_u8(vqtbl2q_u8(vld1q_u8_x2(b.as_ptr()), i));
            // The index in each word's low byte, 0xFF (a zero lookup) in the others.
            let i = vreinterpretq_u8_u32(vorrq_u32(
                vandq_u32(vshrq_n_u32::<18>(x), dup(0x1F)),
                dup(0xFFFF_FF00),
            ));
            let frac = vorrq_u32(
                vorrq_u32(tbl(&B[0], i), vshlq_n_u32::<8>(tbl(&B[1], i))),
                vshlq_n_u32::<16>(tbl(&B[2], i)),
            );
            let exp = vandq_u32(vshrq_n_u32::<23>(x), dup(0xFF));
            let zero = vceqq_u32(exp, dup(0));
            // frest's exponent: 253 - exp, at least 0; 255 for exponent 0 (never 0 then).
            let rexp = vbslq_u32(zero, dup(0xFF), vqsubq_u32(dup(253), exp));
            let (e, m) = step(frac, x, rexp);
            let out = vorrq_u32(vorrq_u32(vandq_u32(x, dup(SIGN)), vshlq_n_u32::<23>(e)), m);
            // fi gives 0 when the estimate's exponent is 0 or the step takes it there.
            vbicq_u32(
                out,
                vorrq_u32(vceqq_u32(rexp, dup(0)), vceqq_u32(e, dup(0))),
            )
        }
    }
    /// fi(x, frsqest(x)) in every lane, as `float::frsqest` and `float::fi` give it: the
    /// 64-entry table (indexed by the exponent's low bit and five fraction bits) looked up by
    /// byte, the interpolation as in [`frest_fi`]. The estimate's sign is clear and its
    /// exponent at least 62, so fi never gives 0 here.
    #[inline(always)]
    pub fn frsqest_fi(x: V) -> V {
        const LUT: [u32; 64] = [
            0x350160, 0x34E954, 0x2F993D, 0x2F993D, 0x2AA523, 0x2AA523, 0x26190D, 0x26190D,
            0x21E4F9, 0x21E4F9, 0x1E00E9, 0x1E00E9, 0x1A5CD9, 0x1A5CD9, 0x16F8CB, 0x16F8CB,
            0x13CCC0, 0x13CCC0, 0x10CCB3, 0x10CCB3, 0x0E00AA, 0x0E00AA, 0x0B58A1, 0x0B58A1,
            0x08D498, 0x08D498, 0x067491, 0x067491, 0x043089, 0x043089, 0x020C83, 0x020C83,
            0x7FFDF4, 0x7FD1DE, 0x7859C8, 0x783DBA, 0x71559C, 0x71559C, 0x6AE57C, 0x6AE57C,
            0x64F561, 0x64F561, 0x5F7149, 0x5F7149, 0x5A4D33, 0x5A4D33, 0x55811F, 0x55811F,
            0x51050F, 0x51050F, 0x4CC8FE, 0x4CC8FE, 0x48D0F0, 0x48D0F0, 0x4510E4, 0x4510E4,
            0x4180D7, 0x4180D7, 0x3E24CC, 0x3E24CC, 0x3AF4C3, 0x3AF4C3, 0x37E8BA, 0x37E8BA,
        ];
        const B: [[u8; 64]; 3] = [bytes(&LUT, 0), bytes(&LUT, 8), bytes(&LUT, 16)];
        unsafe {
            let tbl =
                |b: &[u8; 64], i| vreinterpretq_u32_u8(vqtbl4q_u8(vld1q_u8_x4(b.as_ptr()), i));
            let i = vreinterpretq_u8_u32(vorrq_u32(
                vandq_u32(vshrq_n_u32::<18>(x), dup(0x3F)),
                dup(0xFFFF_FF00),
            ));
            let frac = vorrq_u32(
                vorrq_u32(tbl(&B[0], i), vshlq_n_u32::<8>(tbl(&B[1], i))),
                vshlq_n_u32::<16>(tbl(&B[2], i)),
            );
            let exp = vandq_u32(vshrq_n_u32::<23>(x), dup(0xFF));
            // frsqest's exponent: 190 - ceil(exp / 2); 255 for exponent 0.
            let half = vshrq_n_u32::<1>(vaddq_u32(exp, dup(1)));
            let rexp = vbslq_u32(vceqq_u32(exp, dup(0)), dup(0xFF), vsubq_u32(dup(190), half));
            let (e, m) = step(frac, x, rexp);
            vorrq_u32(vshlq_n_u32::<23>(e), m)
        }
    }
}

#[cfg(all(test, target_arch = "aarch64"))]
mod tests {
    use super::*;
    use crate::jobs::spu_ops::Rng;

    /// The NEON estimates are frest and frsqest then fi, bit for bit, over every exponent and
    /// table entry and random fractions.
    #[test]
    fn the_vector_estimate_is_the_spus() {
        let mut g = Rng(0xF3E5);
        for k in 0..2_000_000u32 {
            let x = [
                g.next(),
                k.rotate_left(18),
                g.next() & !0x7F80_0000,
                g.next() | 0x7F80_0000,
            ];
            let got = float::neon::q(neon::frest_fi(float::neon::v(x)));
            assert_eq!(got, x.map(|y| float::fi(y, float::frest(y))), "{x:08X?}");
            let got = float::neon::q(neon::frsqest_fi(float::neon::v(x)));
            assert_eq!(got, x.map(|y| float::fi(y, float::frsqest(y))), "{x:08X?}");
        }
    }
}
