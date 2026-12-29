//! The narrow kernels' float work written once, four lanes at a time (a triangle or a call in
//! each): on a [`Loose`] vector block where the host allows it, and on [`Fpu`]'s exact ops when
//! it doesn't or a result left the block's range ([`run`]). Both give the SPU's words, so the
//! kernels' code is the same for each.

use super::simd::{self, V};
use super::spu_ops::{Loose, W, fcgt_ieee, fcgt_v, zip};
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::{
    Q,
    ls::{LS_SIZE, Ls},
};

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
    /// Each word moved `N` bits to the right.
    fn shr<const N: i32>(a: Self::V) -> Self::V;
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
        let fast = $crate::jobs::simd::truncates()
            .then(|| {
                $crate::jobs::simd::wide(|| {
                    let $o = &mut $crate::jobs::spu_ops::Loose::new();
                    let r = $body;
                    $o.in_range().then_some(r)
                })
            })
            .flatten();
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
    fn shr<const N: i32>(a: W) -> W {
        a.map(|x| x >> N)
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

impl Lanes for Loose {
    type V = V;
    #[inline(always)]
    fn dup(x: u32) -> V {
        simd::dup(x)
    }
    #[inline(always)]
    fn v(w: W) -> V {
        simd::v(w)
    }
    #[inline(always)]
    fn w(x: V) -> W {
        simd::w(x)
    }
    #[inline(always)]
    fn fa(&mut self, a: V, b: V) -> V {
        Self::fa(self, a, b)
    }
    #[inline(always)]
    fn fs(&mut self, a: V, b: V) -> V {
        Self::fs(self, a, b)
    }
    #[inline(always)]
    fn fm(&mut self, a: V, b: V) -> V {
        Self::fm(self, a, b)
    }
    #[inline(always)]
    fn fma(&mut self, a: V, b: V, c: V) -> V {
        Self::fma(self, a, b, c)
    }
    #[inline(always)]
    fn fnms(&mut self, a: V, b: V, c: V) -> V {
        Self::fnms(self, a, b, c)
    }
    #[inline(always)]
    fn gt(a: V, b: V) -> V {
        fcgt_ieee(a, b)
    }
    #[inline(always)]
    fn gt_spu(a: V, b: V) -> V {
        fcgt_v(a, b)
    }
    #[inline(always)]
    fn sel(m: V, yes: V, no: V) -> V {
        simd::sel(m, yes, no)
    }
    #[inline(always)]
    fn and(a: V, b: V) -> V {
        simd::and(a, b)
    }
    #[inline(always)]
    fn or(a: V, b: V) -> V {
        simd::or(a, b)
    }
    #[inline(always)]
    fn xor(a: V, b: V) -> V {
        simd::xor(a, b)
    }
    #[inline(always)]
    fn shr<const N: i32>(a: V) -> V {
        simd::shr::<N>(a)
    }
    #[inline(always)]
    fn flush(x: V) -> V {
        simd::flush(x)
    }
    #[inline(always)]
    fn recip(x: V) -> V {
        frest_fi(simd::flush(x))
    }
    #[inline(always)]
    fn rsqrt(x: V) -> V {
        frsqest_fi(simd::flush(x))
    }
    #[inline(always)]
    fn flat(x: V) -> V {
        simd::fzero(x)
    }
    #[inline(always)]
    fn need_zero(&mut self, m: V, x: V) {
        Self::need_zero(self, m, x);
    }
    #[inline(always)]
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    fn ld(ls: *mut u8, a: u32) -> V {
        let a = (a & (LS_SIZE as u32 - 1) & !15) as usize;
        // SAFETY: 16 bytes at a 16-aligned address under LS_SIZE in the store behind `ls`.
        simd::rev(unsafe { simd::load(ls.add(a)) })
    }
    #[inline(always)]
    fn tr(q: [V; 4]) -> [V; 4] {
        simd::transpose(q)
    }
}

/// The estimate's interpolation from the table's `frac` and `x`'s low 19 bits: the exponent
/// (`rexp`, less one on a borrow: the 33-bit value fell under 2^32, so it shifts up) and the
/// fraction bits.
#[inline(always)]
fn step(frac: V, x: V, rexp: V) -> (V, V) {
    use simd::{add, and, dup, gt_u, mul, sel, shl, shr, sub};
    let base = shl::<19>(and(shr::<10>(frac), dup(0x1FFF)));
    let prod = mul(and(frac, dup(0x3FF)), and(x, dup(0x7_FFFF)));
    let d = sub(base, prod);
    let low = gt_u(prod, base);
    let m = sel(low, shl::<1>(d), d);
    (add(rexp, low), and(shr::<9>(m), dup(0x7F_FFFF)))
}

/// `x`'s exponents.
#[inline(always)]
fn exponent(x: V) -> V {
    simd::and(simd::shr::<23>(x), simd::dup(0xFF))
}

/// fi(x, frest(x)) in every lane, as `float::frest` and `float::fi` give it: the table looked up
/// ([`simd::Table`]), the interpolation in 32 bits (the step times 19 bits of `x` stays under
/// 2^29, so the 33-bit difference is its low word and a borrow).
#[inline(always)]
pub fn frest_fi(x: V) -> V {
    use simd::{and, andn, dup, eq, or, sel, shl, shr, sub_sat};
    static LUT: simd::Table<32> = simd::Table::new([
        0x7FFBE0, 0x7F87A6, 0x70EF72, 0x708B40, 0x638B12, 0x633AEA, 0x5792C4, 0x574AA0, 0x4CCA7E,
        0x4C9262, 0x430A44, 0x42D62A, 0x3A2E12, 0x39FDFA, 0x3215E4, 0x31F1D2, 0x2AA9BE, 0x2A85AC,
        0x23D59A, 0x23BD8E, 0x1D8576, 0x1D8576, 0x17AD5A, 0x17AD5A, 0x124543, 0x124543, 0x0D392D,
        0x0D392D, 0x08851A, 0x08851A, 0x041D07, 0x041D07,
    ]);
    let frac = LUT.at(and(shr::<18>(x), dup(0x1F)));
    let exp = exponent(x);
    // frest's exponent: 253 - exp, at least 0; 255 for exponent 0 (never 0 then).
    let rexp = sel(eq(exp, dup(0)), dup(0xFF), sub_sat(dup(253), exp));
    let (e, m) = step(frac, x, rexp);
    let out = or(or(and(x, dup(SIGN)), shl::<23>(e)), m);
    // fi gives 0 when the estimate's exponent is 0 or the step takes it there.
    andn(out, or(eq(rexp, dup(0)), eq(e, dup(0))))
}

/// fi(x, frsqest(x)) in every lane, as `float::frsqest` and `float::fi` give it: the 64-entry
/// table (indexed by the exponent's low bit and five fraction bits) and the interpolation as in
/// [`frest_fi`]. The estimate's sign is clear and its exponent at least 62, so fi never gives 0
/// here.
#[inline(always)]
pub fn frsqest_fi(x: V) -> V {
    use simd::{add, and, dup, eq, or, sel, shl, shr, sub};
    static LUT: simd::Table<64> = simd::Table::new([
        0x350160, 0x34E954, 0x2F993D, 0x2F993D, 0x2AA523, 0x2AA523, 0x26190D, 0x26190D, 0x21E4F9,
        0x21E4F9, 0x1E00E9, 0x1E00E9, 0x1A5CD9, 0x1A5CD9, 0x16F8CB, 0x16F8CB, 0x13CCC0, 0x13CCC0,
        0x10CCB3, 0x10CCB3, 0x0E00AA, 0x0E00AA, 0x0B58A1, 0x0B58A1, 0x08D498, 0x08D498, 0x067491,
        0x067491, 0x043089, 0x043089, 0x020C83, 0x020C83, 0x7FFDF4, 0x7FD1DE, 0x7859C8, 0x783DBA,
        0x71559C, 0x71559C, 0x6AE57C, 0x6AE57C, 0x64F561, 0x64F561, 0x5F7149, 0x5F7149, 0x5A4D33,
        0x5A4D33, 0x55811F, 0x55811F, 0x51050F, 0x51050F, 0x4CC8FE, 0x4CC8FE, 0x48D0F0, 0x48D0F0,
        0x4510E4, 0x4510E4, 0x4180D7, 0x4180D7, 0x3E24CC, 0x3E24CC, 0x3AF4C3, 0x3AF4C3, 0x37E8BA,
        0x37E8BA,
    ]);
    let frac = LUT.at(and(shr::<18>(x), dup(0x3F)));
    let exp = exponent(x);
    // frsqest's exponent: 190 - ceil(exp / 2); 255 for exponent 0.
    let half = shr::<1>(add(exp, dup(1)));
    let rexp = sel(eq(exp, dup(0)), dup(0xFF), sub(dup(190), half));
    let (e, m) = step(frac, x, rexp);
    or(shl::<23>(e), m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::spu_ops::Rng;

    /// The vector estimates are frest and frsqest then fi, bit for bit, over every exponent and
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
            let got = simd::wide(|| simd::w(frest_fi(simd::v(x))));
            assert_eq!(got, x.map(|y| float::fi(y, float::frest(y))), "{x:08X?}");
            let got = simd::wide(|| simd::w(frsqest_fi(simd::v(x))));
            assert_eq!(got, x.map(|y| float::fi(y, float::frsqest(y))), "{x:08X?}");
        }
    }
}
