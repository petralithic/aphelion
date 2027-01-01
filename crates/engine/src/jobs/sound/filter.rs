//! Second-order filters: how a setting becomes coefficients, and running four of them at once.

use super::super::lanes::{HALF, Lanes, ONE, SIGN, run};
use super::super::spu_ops::W;
use super::free::{Block, Cut, across, keep, load};
use super::{Four, QUADS, Samples};
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::Ls;

/// How far a frequency of 1 Hz goes round in a sample: a turn over [`super::RATE`], as the SPU
/// rounds it (the compiler would round the product of the two to the nearest).
const ANGLE: u32 = 0x3909_421D;

/// The kinds of filter.
pub const OFF: u32 = 0;
pub const LOW_PASS: u32 = 1;
pub const HIGH_PASS: u32 = 2;

/// Whether [`designs`] knows the kinds of `n` settings from `at` on.
pub fn known(ls: &Ls, at: u32, n: u32) -> bool {
    (0..n).all(|k| ls.w(at + 16 * k) <= HIGH_PASS)
}

/// `x` from `low` to `high`.
#[inline(always)]
pub fn clamp<L: Lanes>(x: L::V, low: u32, high: u32) -> L::V {
    let (low, high) = (L::dup(low), L::dup(high));
    let x = L::sel(L::gt_spu(x, high), high, x);
    L::sel(L::gt_spu(low, x), low, x)
}

/// `1 / x` and `a / x`, the estimate refined once.
pub fn recip(f: Fpu, x: u32) -> u32 {
    div(f, ONE, x)
}

pub fn div(f: Fpu, a: u32, x: u32) -> u32 {
    let r = float::fi(x, float::frest(x));
    let y = f.fm(a, r);
    f.fma(f.fnms(y, x, a), r, y)
}

/// [`div`] in each lane.
#[inline(always)]
pub fn over<L: Lanes>(o: &mut L, a: L::V, x: L::V) -> L::V {
    let r = L::recip(x);
    let y = o.fm(a, r);
    let rest = o.fnms(y, x, a);
    o.fma(rest, r, y)
}

/// The sine and cosine of an angle.
#[inline(always)]
pub fn sin_cos<L: Cut>(o: &mut L, x: L::V) -> [L::V; 2] {
    let (one, half, sign) = (L::dup(ONE), L::dup(HALF), L::dup(SIGN));
    let turns = o.fm(x, L::dup(0x3F22_F983));
    let near = o.fa(turns, L::or(half, L::and(turns, sign)));
    let n = L::whole(near);
    let k = L::count(n);
    let r = o.fnms(k, L::dup(0x3FC9_0FD9), x);
    let r = o.fnms(k, L::dup(0x33A2_2168), r);
    let r2 = o.fm(r, r);
    let cos = o.fma(r2, L::dup(0xBAB2_4992), L::dup(0x3D2A_A035));
    let cos = o.fma(cos, r2, L::dup(0xBEFF_FFDF));
    let cos = o.fma(cos, r2, one);
    let sin = o.fma(r2, L::dup(0xB94C_8C6D), L::dup(0x3C08_8342));
    let sin = o.fma(sin, r2, L::dup(0xBE2A_AAA1));
    let r3 = o.fm(r2, r);
    let sin = o.fma(sin, r3, r);
    // A quarter turn swaps them, and each half turns their signs.
    let bit = |b: u32| L::eq(L::and(n, L::dup(b)), L::dup(b));
    let (odd, back) = (bit(1), L::and(bit(2), sign));
    [
        L::xor(L::sel(odd, cos, sin), back),
        L::xor(L::sel(odd, sin, cos), L::xor(back, L::and(odd, sign))),
    ]
}

/// A filter in each lane: the coefficients `a1`, `a2`, `b0`, `b1`, `b2` of
/// `y = b0 x + b1 x1 + b2 x2 - a2 y2 - a1 y1`, then the last two
/// samples in and out, older first.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stage {
    pub coefs: [W; 5],
    pub past: [W; 4],
}

/// A step in time of one filter: its coefficients, its past and the sample.
#[inline(always)]
pub fn step<L: Lanes>(o: &mut L, c: &[L::V; 5], p: &mut [L::V; 4], s: L::V) -> L::V {
    let [a1, a2, b0, b1, b2] = *c;
    let [x2, x1, y2, y1] = *p;
    let y = o.fm(s, b0);
    let y = o.fma(x1, b1, y);
    let y = o.fma(x2, b2, y);
    let y = o.fnms(y2, a2, y);
    let y = o.fnms(y1, a1, y);
    *p = [x1, s, y1, y];
    y
}

/// Runs four channels through a filter in place; its last samples.
#[inline(always)]
pub fn pass_over<L: Block>(o: &mut L, stage: &Stage, x: &mut Four) -> [W; 4] {
    let (c, mut p) = (load::<L, 5>(&stage.coefs), load::<L, 4>(&stage.past));
    for q in 0..QUADS {
        let mut s = across::<L, _>([&x[0], &x[1], &x[2], &x[3]], q);
        for s in &mut s {
            *s = step(o, &c, &mut p, *s);
        }
        let s = L::tr(s);
        for k in 0..4 {
            x[k][q] = L::w(L::settle(s[k]));
        }
    }
    keep(o, p)
}

/// Runs `G` groups of four channels from `x` to `out`, each through a filter of its own; the
/// filters' last samples.
#[inline(always)]
pub fn pass<L: Block, S: Samples, const G: usize>(
    o: &mut L,
    stages: [&Stage; G],
    x: [[&S; 4]; G],
    out: &mut [Four; G],
) -> [[W; 4]; G] {
    let mut c = [[L::dup(0); 5]; G];
    let mut p = [[L::dup(0); 4]; G];
    for g in 0..G {
        (c[g], p[g]) = (
            load::<L, 5>(&stages[g].coefs),
            load::<L, 4>(&stages[g].past),
        );
    }
    #[allow(clippy::needless_range_loop)] // one step of many planes
    for q in 0..QUADS {
        for g in 0..G {
            let mut s = across::<L, S>(x[g], q);
            for s in &mut s {
                *s = step(o, &c[g], &mut p[g], *s);
            }
            let s = L::tr(s);
            for k in 0..4 {
                out[g][k][q] = L::w(L::settle(s[k]));
            }
        }
    }
    let mut past = [[[0; 4]; 4]; G];
    for g in 0..G {
        past[g] = keep(o, p[g]);
    }
    past
}

/// The coefficients of four filters as the game sets them: each its kind, a word that nothing
/// reads, its frequency and q.
pub fn designs_of(f: Fpu, settings: [W; 4]) -> [W; 5] {
    designs(f, [0, 2, 3].map(|i| settings.map(|s| s[i])))
}

/// The coefficients of four filters, in [`Stage`]'s order.
pub fn designs(f: Fpu, settings: [W; 3]) -> [W; 5] {
    if settings[0] == [OFF; 4] {
        return [[0; 4], [0; 4], [ONE; 4], [0; 4], [0; 4]];
    }
    run!(f, |o| design(o, settings))
}

#[inline(always)]
fn design<L: Cut>(o: &mut L, [kind, freq, q]: [W; 3]) -> [W; 5] {
    let (one, half, sign) = (L::dup(ONE), L::dup(HALF), L::dup(SIGN));
    let kind = L::v(kind);
    let off = L::eq(kind, L::dup(OFF));
    let low = L::eq(kind, L::dup(LOW_PASS));
    // A filter that is off gets numbers that stay in range.
    let freq = L::sel(off, L::dup(1000f32.to_bits()), L::v(freq));
    let q = L::sel(off, one, L::v(q));

    let x = o.fm(freq, L::dup(ANGLE));
    let [sin, cos] = sin_cos(o, clamp::<L>(x, 0x32A5_01AC, 0x4049_0FB0));
    let twice = o.fa(q, q);
    let alpha = over(o, sin, twice);
    let b1 = o.fs(L::sel(low, one, L::or(one, sign)), cos);
    let b0 = o.fm(b1, L::sel(low, half, L::or(half, sign)));
    let whole = o.fa(alpha, one);
    let norm = over(o, one, whole);
    let a1 = o.fm(cos, L::dup(0xC000_0000));
    let a2 = o.fs(one, alpha);
    let (mut to, zero) = ([[0; 4]; 5], L::dup(0));
    for (i, (x, flat)) in [(a1, zero), (a2, zero), (b0, one), (b1, zero), (b0, zero)]
        .into_iter()
        .enumerate()
    {
        let x = o.fm(x, norm);
        to[i] = L::w(L::sel(off, flat, L::flush(x)));
    }
    to
}

#[cfg(test)]
mod tests {
    use super::super::Plane;
    use super::super::free::watched;
    use super::*;
    use crate::jobs::simd;

    /// The next of a fixed run of numbers from 0 to 1.
    fn next(x: &mut u32) -> f32 {
        *x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*x >> 8) as f32 / (1 << 24) as f32
    }

    #[test]
    fn four_designs_are_each_ones_own() {
        let (mut x, f) = (1, Fpu::current());
        for _ in 0..2000 {
            let s: [W; 4] = std::array::from_fn(|_| {
                let kind = (next(&mut x) * 3.0) as u32;
                let freq = (next(&mut x) * 24_000.0).to_bits();
                [kind, 0, freq, (next(&mut x) * 4.0 + 0.1).to_bits()]
            });
            let four = simd::in_spu_mode(|| designs_of(f, s));
            for (i, s) in s.into_iter().enumerate() {
                // On the exact ops, alone.
                let one = design(&mut { f }, [[s[0]; 4], [s[2]; 4], [s[3]; 4]]);
                assert_eq!(four.map(|c| c[i]), one.map(|c| c[0]), "{s:X?}");
            }
        }
    }

    #[test]
    fn channels_filter_as_on_the_exact_ops() {
        let (mut x, f) = (2, Fpu::current());
        for k in 0..64 {
            // Now and then a sample that is past the host's range.
            let odd = if k % 8 == 0 { 0x7FC0_0000 } else { 0 };
            let mut from: Four = std::array::from_fn(|_| -> Plane {
                std::array::from_fn(|_| [0; 4].map(|_: u32| (next(&mut x) - 0.5).to_bits()))
            });
            from[1][9][2] |= odd;
            let coefs = [1.2f32, -0.5, 0.1, 0.2, 0.1].map(|c| [(c * next(&mut x)).to_bits(); 4]);
            let stage = Stage {
                coefs,
                past: [[0x3E00_0000; 4]; 4],
            };
            let run = || {
                let mut out = [[[[0; 4]; QUADS]; 4]; 2];
                let past = watched!(f, |o| {
                    let first = pass(
                        o,
                        [&stage],
                        [from.each_ref()],
                        out[..1].as_mut_array().expect("one"),
                    );
                    out[1] = out[0];
                    (first, pass_over(o, &stage, &mut out[1]))
                });
                (past, out)
            };
            // Out of the SPU's rounding every block runs on the exact ops.
            assert!(simd::in_spu_mode(run) == run(), "run {k}");
        }
    }
}
