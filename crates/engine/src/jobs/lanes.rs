//! The narrow kernels' float work written once, four lanes at a time (a triangle or a call in
//! each): on a [`Loose`] vector block where the host allows it, and on [`Fpu`]'s exact ops when
//! it doesn't or a result left the block's range ([`run`]). Both give the SPU's words, so the
//! kernels' code is the same for each.

use std::array::from_fn;

use super::fields::{from_uint, to_int, to_uint};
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

/// The quadword at `a`, for code inside [`simd::wide!`].
#[inline(always)]
pub fn load(ls: *mut u8, a: u32) -> V {
    Loose::ld(ls, a)
}

/// `x` as the quadword at `a`, for code inside [`simd::wide!`].
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[inline(always)]
pub fn put(ls: *mut u8, a: u32, x: V) {
    let a = (a & (LS_SIZE as u32 - 1) & !15) as usize;
    // SAFETY: 16 bytes at a 16-aligned address under LS_SIZE in the store behind `ls`.
    unsafe { simd::store(ls.add(a), simd::rev(x)) };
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
                $crate::jobs::simd::wide!({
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
        from_fn(|i| (yes[i] & m[i]) | (no[i] & !m[i]))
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
        from_fn(|k| q.map(|w| w[k]))
    }
}

/// Functions of an expression each, inlined wherever they are called.
macro_rules! ops {
    ($($(#[$at:meta])* $vis:vis fn $name:ident $(<const $n:ident: i32>)?($($arg:tt)*)
        $(-> $to:ty)? = $body:expr;)*) => {$(
        $(#[$at])*
        #[inline(always)]
        $vis fn $name $(<const $n: i32>)?($($arg)*) $(-> $to)? {
            $body
        }
    )*};
}

/// [`Lanes`] on the host's vectors, for a type with the float ops.
macro_rules! host_lanes {
    ($block:ty) => {
        impl Lanes for $block {
            type V = V;
            ops! {
                fn dup(x: u32) -> V = simd::dup(x);
                fn v(w: W) -> V = simd::v(w);
                fn w(x: V) -> W = simd::w(x);
                fn fa(&mut self, a: V, b: V) -> V = Self::fa(self, a, b);
                fn fs(&mut self, a: V, b: V) -> V = Self::fs(self, a, b);
                fn fm(&mut self, a: V, b: V) -> V = Self::fm(self, a, b);
                fn fma(&mut self, a: V, b: V, c: V) -> V = Self::fma(self, a, b, c);
                fn fnms(&mut self, a: V, b: V, c: V) -> V = Self::fnms(self, a, b, c);
                fn gt(a: V, b: V) -> V = fcgt_ieee(a, b);
                fn gt_spu(a: V, b: V) -> V = fcgt_v(a, b);
                fn sel(m: V, yes: V, no: V) -> V = simd::sel(m, yes, no);
                fn and(a: V, b: V) -> V = simd::and(a, b);
                fn or(a: V, b: V) -> V = simd::or(a, b);
                fn xor(a: V, b: V) -> V = simd::xor(a, b);
                fn shr<const N: i32>(a: V) -> V = simd::shr::<N>(a);
                fn flush(x: V) -> V = simd::flush(x);
                fn recip(x: V) -> V = frest_fi(simd::flush(x));
                fn rsqrt(x: V) -> V = frsqest_fi(simd::flush(x));
                fn flat(x: V) -> V = simd::fzero(x);
                fn need_zero(&mut self, m: V, x: V) = Self::need_zero(self, m, x);
                fn tr(q: [V; 4]) -> [V; 4] = simd::transpose(q);
            }
            #[inline(always)]
            #[allow(clippy::not_unsafe_ptr_arg_deref)]
            fn ld(ls: *mut u8, a: u32) -> V {
                let a = (a & (LS_SIZE as u32 - 1) & !15) as usize;
                // SAFETY: 16 bytes at a 16-aligned address under LS_SIZE in the store behind `ls`.
                simd::rev(unsafe { simd::load(ls.add(a)) })
            }
        }
    };
}
host_lanes!(Loose);
host_lanes!(Bare);

/// [`Loose`] without its check, for work whose inputs show beforehand that nothing leaves the range
/// ([`within!`]).
pub struct Bare;

impl Bare {
    ops! {
        fn fa(&mut self, a: V, b: V) -> V = simd::fadd(a, b);
        fn fs(&mut self, a: V, b: V) -> V = simd::fsub(a, b);
        fn fm(&mut self, a: V, b: V) -> V = simd::fmul(a, b);
        fn fma(&mut self, a: V, b: V, c: V) -> V = simd::fmadd(a, b, c);
        fn fnms(&mut self, a: V, b: V, c: V) -> V = simd::fnmadd(a, b, c);
        /// It has no range to be out of: for reciprocals of numbers that may be 0, use [`Loose`].
        fn need_zero(&mut self, _: V, _: V) = unreachable!("a block without a check");
    }
}

/// The size of the SPU float `x`, more than any limit for those past the host's range.
pub fn size(x: u32) -> f64 {
    let x = x & !SIGN;
    if x >= f32::MAX.to_bits() {
        f64::INFINITY
    } else {
        f64::from(f32::from_bits(x))
    }
}

/// The largest size of `all`.
pub fn largest(all: &[u32]) -> f64 {
    size(all.iter().fold(0, |most, x| most.max(x & !SIGN)))
}

/// Under the largest float by more than the roundings of a sum of bounds.
pub const LIMIT: f64 = 1e38;

/// `body` on a [`Bare`] block when `most`, a bound of every float op's result in it, is under
/// [`LIMIT`] and the host truncates, or else on `fpu`'s exact ops.
macro_rules! within {
    ($fpu:expr, $most:expr, |$o:ident| $body:expr) => {{
        if $crate::jobs::simd::truncates() && $most < $crate::jobs::lanes::LIMIT {
            $crate::jobs::simd::wide!({
                let $o = &mut $crate::jobs::lanes::Bare;
                $body
            })
        } else {
            let $o = &mut { $fpu };
            $body
        }
    }};
}
pub(crate) use within;

/// [`Cast::picked`]'s bytes for each `which`.
static PICKED: [[[u8; 4]; 4]; 16] = {
    let mut all = [[[0, 1, 2, 3]; 4]; 16];
    let mut which = 0;
    while which < 16 {
        let (mut lane, mut n) = (0, 0);
        while lane < 4 {
            if which >> lane & 1 == 1 {
                let at = 4 * lane as u8;
                all[which][n] = [at, at + 1, at + 2, at + 3];
                n += 1;
            }
            lane += 1;
        }
        which += 1;
    }
    all
};

/// Floats made whole numbers and bytes.
pub trait Cast: Lanes {
    /// Four words of `from`, from `i` on.
    #[inline(always)]
    fn of(from: &[u32], i: usize) -> Self::V {
        Self::v(from[i..i + 4].try_into().unwrap())
    }
    /// Puts `x` in `to`, from `i` on.
    #[inline(always)]
    fn to(x: Self::V, to: &mut [u32], i: usize) {
        to[i..i + 4].copy_from_slice(&Self::w(x));
    }
    /// The four from `N` on of `a` and then `b`.
    #[inline(always)]
    fn after<const N: i32>(a: Self::V, b: Self::V) -> Self::V {
        let all = [Self::w(a), Self::w(b)];
        Self::v(from_fn(|i| all.as_flattened()[i + N as usize]))
    }
    /// Each word moved `N` bits to the left.
    #[inline(always)]
    fn shl<const N: i32>(a: Self::V) -> Self::V {
        Self::v(Self::w(a).map(|x| x << N))
    }
    /// cflts by 0: cut to a signed word, the nearest when it doesn't fit.
    fn whole(x: Self::V) -> Self::V;
    /// cflts by 24, right in the highest byte.
    fn parts(x: Self::V) -> Self::V;
    /// cfltu by 31, and of that the highest byte.
    fn high_byte(x: Self::V) -> Self::V;
    /// cfltu by 32 and cuflt by 32: from 0 to just under 1, a multiple of 2^-32.
    fn share(x: Self::V) -> Self::V;
    /// `x`'s signs, and after each `with`'s bits a place down.
    #[inline(always)]
    fn signs(x: Self::V, with: Self::V) -> Self::V {
        Self::or(Self::and(x, Self::dup(SIGN)), Self::shr::<1>(with))
    }
    /// The highest bytes of `a`'s words and then of `b`'s, the first in the lowest.
    #[inline(always)]
    fn high_bytes(a: Self::V, b: Self::V) -> u64 {
        let all = [Self::w(a), Self::w(b)];
        u64::from_le_bytes(from_fn(|i| (all.as_flattened()[i] >> 24) as u8))
    }
    /// The highest bytes of `a`'s words and of `b`'s, in turn.
    #[inline(always)]
    fn tops(a: [Self::V; 2], b: [Self::V; 2]) -> [u8; 16] {
        let all = [a, b].map(|x| x.map(Self::w));
        from_fn(|i| (all[i % 2].as_flattened()[i / 2] >> 24) as u8)
    }
    /// The lanes whose bits are set in `which`, the first in the lowest, and then any.
    #[inline(always)]
    fn picked(x: Self::V, which: usize) -> Self::V {
        let x = Self::w(x);
        Self::v(PICKED[which & 15].map(|at| x[usize::from(at[0] / 4)]))
    }
    /// `a`'s and `b`'s words in turn: the first two of each, and the last two.
    #[inline(always)]
    fn zip(a: Self::V, b: Self::V) -> [Self::V; 2] {
        let (a, b) = (Self::w(a), Self::w(b));
        [[a[0], b[0], a[1], b[1]], [a[2], b[2], a[3], b[3]]].map(Self::v)
    }
    /// The first and third words of `a` and then of `b`, and the others.
    #[inline(always)]
    fn unzip(a: Self::V, b: Self::V) -> [Self::V; 2] {
        let (a, b) = (Self::w(a), Self::w(b));
        [[a[0], a[2], b[0], b[2]], [a[1], a[3], b[1], b[3]]].map(Self::v)
    }
}

impl Cast for Fpu {
    fn whole(x: W) -> W {
        x.map(|x| to_int(x, 0))
    }
    fn parts(x: W) -> W {
        x.map(|x| to_int(x, 24))
    }
    fn high_byte(x: W) -> W {
        x.map(|x| to_uint(x, 31) >> 24)
    }
    fn share(x: W) -> W {
        // A 32-bit fraction, of which a float keeps the first 24 bits.
        x.map(|x| (f32::from_bits(from_uint(to_uint(x, 32))) / 4_294_967_296.0).to_bits())
    }
}

/// [`Cast`] for [`Bare`], whose results are never past the host's range, and may be -0.
#[cfg(target_arch = "aarch64")]
mod casts {
    use super::{Bare, Cast, PICKED, V, simd};
    use core::arch::aarch64::*;

    // SAFETY (every unsafe block here): NEON is part of the aarch64 baseline, and the intrinsics
    // touch no memory but an entry of `PICKED`, which is 16 bytes.

    ops! {
        fn f(x: V) -> float32x4_t = unsafe { vreinterpretq_f32_u32(x) };
        /// The higher halves of `a`'s words and then of `b`'s.
        fn halves(a: V, b: V) -> uint16x8_t =
            unsafe { vuzp2q_u16(vreinterpretq_u16_u32(a), vreinterpretq_u16_u32(b)) };
    }

    impl Cast for Bare {
        ops! {
            fn after<const N: i32>(a: V, b: V) -> V = unsafe { vextq_u32::<N>(a, b) };
            fn shl<const N: i32>(a: V) -> V = simd::shl::<N>(a);
            fn whole(x: V) -> V = simd::to_i32(x);
            fn parts(x: V) -> V = unsafe { vreinterpretq_u32_s32(vcvtq_n_s32_f32::<24>(f(x))) };
            fn high_byte(x: V) -> V = simd::shr::<24>(unsafe { vcvtq_n_u32_f32::<31>(f(x)) });
            fn share(x: V) -> V = unsafe {
                vreinterpretq_u32_f32(vcvtq_n_f32_u32::<32>(vcvtq_n_u32_f32::<32>(f(x))))
            };
            fn signs(x: V, with: V) -> V = unsafe { vsriq_n_u32::<1>(x, with) };
            fn high_bytes(a: V, b: V) -> u64 = unsafe {
                vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<8>(halves(a, b))))
            };
            fn tops([a, b]: [V; 2], [c, d]: [V; 2]) -> [u8; 16] = unsafe {
                core::mem::transmute(vsriq_n_u16::<8>(halves(c, d), halves(a, b)))
            };
            fn picked(x: V, which: usize) -> V = unsafe {
                let at = vld1q_u8(PICKED[which & 15].as_ptr().cast());
                vreinterpretq_u32_u8(vqtbl1q_u8(vreinterpretq_u8_u32(x), at))
            };
            fn zip(a: V, b: V) -> [V; 2] = unsafe { [vzip1q_u32(a, b), vzip2q_u32(a, b)] };
            fn unzip(a: V, b: V) -> [V; 2] = unsafe { [vuzp1q_u32(a, b), vuzp2q_u32(a, b)] };
        }
    }
}

/// [`Cast`] for [`Bare`], as above.
#[cfg(not(target_arch = "aarch64"))]
mod casts {
    #[cfg(target_arch = "x86_64")]
    use super::PICKED;
    use super::{Bare, Cast, SIGN, V, simd};
    #[cfg(target_arch = "x86_64")]
    use core::arch::x86_64::*;

    /// `x` cut to 0 and `top`: a float's words are in its order from 0 up.
    #[inline(always)]
    fn clamp(x: V, top: u32) -> V {
        let x = simd::and(x, simd::gt_i(x, simd::dup(0)));
        simd::sel(simd::gt_i(x, simd::dup(top)), simd::dup(top), x)
    }

    #[cfg(target_arch = "x86_64")]
    ops! {
        /// The higher halves of `a`'s words and then of `b`'s.
        fn halves(a: V, b: V) -> V =
            // SAFETY: as below.
            unsafe { _mm_packs_epi32(_mm_srai_epi32::<16>(a), _mm_srai_epi32::<16>(b)) };
    }

    /// `x` times `by`, cut to signed words.
    #[inline(always)]
    fn times(x: V, by: f32) -> V {
        simd::to_i32(simd::fmul(x, simd::dup(by.to_bits())))
    }

    impl Cast for Bare {
        ops! {
            fn shl<const N: i32>(a: V) -> V = simd::shl::<N>(a);
            // The host gives the lowest word for all that don't fit.
            fn whole(x: V) -> V =
                simd::xor(simd::to_i32(x), simd::gt_i(x, simd::dup(2_147_483_520.0_f32.to_bits())));
            fn high_byte(x: V) -> V = times(clamp(x, 0x3FFF_FFFF), 128.0);
        }
        #[inline(always)]
        fn parts(x: V) -> V {
            // The nearest to 128 and -128 that fit.
            let sign = simd::and(x, simd::dup(SIGN));
            let size = clamp(simd::xor(x, sign), 0x42FF_FFFF);
            times(simd::or(size, sign), 16_777_216.0)
        }
        #[inline(always)]
        fn share(x: V) -> V {
            // From 2^-9 up all of a float's bits are multiples of 2^-32. Under it, adding 2^-9 cuts
            // off those that aren't.
            let least = simd::dup(0x3B00_0000);
            let x = clamp(x, 0x3F7F_FFFF);
            let cut = simd::fsub(simd::fadd(x, least), least);
            simd::sel(simd::gt_i(least, x), cut, x)
        }

        // SAFETY (every unsafe block here): the start-up check asks for SSSE3 (`simd::wide!`), and
        // the intrinsics touch no memory but an entry of `PICKED`, which is 16 bytes.
        #[cfg(target_arch = "x86_64")]
        ops! {
            fn after<const N: i32>(a: V, b: V) -> V = match N {
                1 => unsafe { _mm_alignr_epi8::<4>(b, a) },
                2 => unsafe { _mm_alignr_epi8::<8>(b, a) },
                _ => unsafe { _mm_alignr_epi8::<12>(b, a) },
            };
            fn high_bytes(a: V, b: V) -> u64 = unsafe {
                let high = _mm_packs_epi32(_mm_srai_epi32::<24>(a), _mm_srai_epi32::<24>(b));
                _mm_cvtsi128_si64(_mm_packs_epi16(high, high)).cast_unsigned()
            };
            fn tops([a, b]: [V; 2], [c, d]: [V; 2]) -> [u8; 16] = unsafe {
                let high = _mm_set1_epi16(0xFF00_u16.cast_signed());
                let others = _mm_and_si128(halves(c, d), high);
                core::mem::transmute(_mm_or_si128(_mm_srli_epi16::<8>(halves(a, b)), others))
            };
            fn picked(x: V, which: usize) -> V = unsafe {
                _mm_shuffle_epi8(x, _mm_loadu_si128(PICKED[which & 15].as_ptr().cast()))
            };
            fn zip(a: V, b: V) -> [V; 2] =
                unsafe { [_mm_unpacklo_epi32(a, b), _mm_unpackhi_epi32(a, b)] };
            fn unzip(a: V, b: V) -> [V; 2] = unsafe {
                let (a, b) = (_mm_castsi128_ps(a), _mm_castsi128_ps(b));
                let [odd, even] = [_mm_shuffle_ps::<0x88>(a, b), _mm_shuffle_ps::<0xDD>(a, b)];
                [_mm_castps_si128(odd), _mm_castps_si128(even)]
            };
        }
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
            let got = simd::wide!(simd::w(frest_fi(simd::v(x))));
            assert_eq!(got, x.map(|y| float::fi(y, float::frest(y))), "{x:08X?}");
            let got = simd::wide!(simd::w(frsqest_fi(simd::v(x))));
            assert_eq!(got, x.map(|y| float::fi(y, float::frsqest(y))), "{x:08X?}");
        }
    }
}
