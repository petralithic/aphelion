//! The reverb's slow parts: its first-order filters' coefficients, the sway of the lines' lengths
//! and how much each line loses.

use super::super::super::fields::{from_uint, to_uint};
use super::super::super::lanes::{HALF, Lanes, ONE, SIGN, run};
use super::super::super::spu_ops::W;
use super::super::filter::{clamp, div, over, sin_cos};
use super::super::free::Cut;
use super::super::{RATE, quads, set_quads};
use super::{LENGTHS, PER_RATE, PER_RUN, SWAY};
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::Ls;
use std::hint::black_box;

const TWO: u32 = 0x4000_0000;
const MINUS_ONE: u32 = ONE | SIGN;

/// How much is left of each line's sound after one pass, for it to have lost 60 dB (a thousandth
/// left) after `time` seconds.
pub fn decays(f: Fpu, time: u32, lengths: W) -> W {
    const LONG: u32 = 0x4120_0000;
    /// The base-2 logarithm of ten, as the program works it out.
    const LOG: u32 = 0x4054_9A77;
    if float::fcgt(LONG, time) == 0 {
        return [0x3F7F_FFFF; 4];
    }
    let each = [div(f, PER_RATE, time); 4];
    let x = f.fm4(f.fm4(each, f.fm4(lengths, [0xC040_0000; 4])), [LOG; 4]);
    run!(f, |o| powers(o, x))
}

/// Two to the `x` in each lane, for `x` up to 0.
#[inline(always)]
fn powers<L: Cut>(o: &mut L, x: W) -> W {
    let x = L::v(x);
    // Adding what 0 has to be rounded up by leaves it under 1, which is 0 again.
    let n = L::whole(x);
    let t = o.fs(L::count(n), x);
    let t = o.fm(t, L::dup(0x3F31_7217));
    let high = o.fma(t, L::dup(0xB914_2E40), L::dup(0x3AAE_4F6F));
    let high = o.fma(t, high, L::dup(0xBC08_026D));
    let high = o.fma(t, high, L::dup(0x3D2A_A0E5));
    let low = o.fma(t, L::dup(0xBE2A_AA4F), L::dup(0x3EFF_FFFD));
    let low = o.fma(t, low, L::dup(MINUS_ONE));
    let low = o.fma(t, low, L::dup(ONE));
    let t2 = o.fm(t, t);
    let t4 = o.fm(t2, t2);
    let y = o.fma(t4, high, low);
    let y = o.fm(y, L::two_to(n));
    // -126 and under come to nothing.
    L::w(L::and(L::flush(y), L::gt_spu(x, L::dup(0xC2FC_0000))))
}

/// First-order filters, four at once, whose coefficients move to their new values over a run:
/// `y = b0 x + b1 x1 - a y1`.
pub mod pole {
    use super::*;

    /// A filter's words: `a`, `b0`, `b1`, what each gains in a sample, the last samples in and out.
    pub type Words = [W; 8];

    /// The coefficients that take a constant away and keep the rest, from the pole at 0.9999.
    pub fn block(f: Fpu) -> [W; 3] {
        const AT: u32 = 0x3F7F_F972;
        let by = f.fm(f.fa(AT, ONE), HALF);
        [[AT | SIGN; 4], [by; 4], [by | SIGN; 4]]
    }

    /// The coefficients of a delay of a part of a sample, `(1 - part) / (part + 1)`.
    pub fn between(f: Fpu, part: W) -> [W; 3] {
        let part = clamp::<Fpu>(part, 0, ONE);
        #[inline(always)]
        fn share<L: Lanes>(o: &mut L, x: W) -> W {
            let (x, one) = (L::v(x), L::dup(ONE));
            let (a, b) = (o.fs(one, x), o.fa(x, one));
            L::w(L::flush(over(o, a, b)))
        }
        let a = run!(f, |o| share(o, part));
        [a, a, [ONE; 4]]
    }

    /// Aims the coefficients of the filter at `at`.
    pub fn aim(ls: &mut Ls, f: Fpu, at: u32, to: [W; 3]) {
        let now: [W; 3] = quads(ls, at);
        let slopes = [0, 1, 2].map(|i| f.fm4([PER_RUN; 4], f.fs4(to[i], now[i])));
        set_quads(ls, at + 0x30, &slopes);
    }

    /// Keeps the coefficients and the last samples: the slopes stay.
    pub fn write(ls: &mut Ls, at: u32, s: &Words) {
        set_quads(ls, at, &s[..3]);
        set_quads(ls, at + 0x60, &s[6..]);
    }

    /// Whether coefficient `i` is too large for what it gains to change it.
    pub fn stays(f: Fpu, s: &Words, i: usize) -> bool {
        f.fa4(s[i], s[i + 3]) == s[i]
    }

    /// The first two coefficients are one, which moves, and the last stays: a [`between`].
    pub fn even(f: Fpu, s: &Words) -> bool {
        s[0] == s[1] && s[3] == s[4] && stays(f, s, 2)
    }
}

/// A slow sine for each line of a group, which its length follows. Its words: how far it goes, its
/// middle, twice the cosine of a step, and the last two values, the newer first.
pub mod sway {
    use super::*;

    pub fn start(ls: &mut Ls, f: Fpu, at: u32, g: u32) {
        /// How far a sway of one turn a second goes in a run. A product, but the compiler would
        /// round it otherwise.
        const TURN: u32 = 0x3D09_421D;
        const PHASES: W = [0, 0x3D80_0000, 0x3E00_0000, 0x3E40_0000];
        const MORE: W = [0, 0x3DCC_CCCC, 0x3E4C_CCCC, 0x3E99_9999];
        // Each group sways 0.4 times a second faster than the one before it.
        // The compiler rounds sums of constants otherwise, too.
        let base = (0..g).fold(black_box(ONE), |s, _| f.fa(s, 0x3ECC_CCCC));
        let runs = to_uint(f.fm(from_uint(RATE), PER_RUN), 0);
        let most = f.fm(from_uint(runs), HALF);
        let quarter = f.fm(from_uint(g), 0x3E80_0000);
        let speed = clamp::<Fpu>(f.fa4([base; 4], MORE), 0x32A5_01AC, most);
        let step = f.fm4([TURN; 4], speed);
        let degrees = f.fm4(f.fa4([quarter; 4], PHASES), [0x43B4_0000; 4]);
        let phase = f.fm4(degrees, [0x3C8E_FA34; 4]);
        let [[_, cos], [now, _], [last, _]] =
            [step, phase, f.fs4(phase, step)].map(|x| sin_cos(&mut { f }, x));
        let step = f.fm4(cos, [TWO; 4]);
        set_quads(ls, at, &[[SWAY; 4], LENGTHS[g as usize], step, now, last]);
    }

    /// The lines' lengths in this run.
    pub fn next(ls: &mut Ls, f: Fpu, at: u32) -> W {
        let [far, middle, step, now, last] = quads(ls, at);
        let next = std::array::from_fn(|i| f.fms(step[i], now[i], last[i]));
        let next = clamp::<Fpu>(next, MINUS_ONE, ONE);
        set_quads(ls, at + 0x30, &[next, now]);
        f.fma4(far, next, middle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::simd;

    #[test]
    fn four_powers_are_each_ones_own() {
        let f = Fpu::current();
        for i in 0..5000 {
            let x = [0.0, 0.003, 0.5, 0.993].map(|a| (-(i as f32 * 0.0271 + a)).to_bits());
            let four = simd::in_spu_mode(|| run!(f, |o| powers(o, x)));
            // On the exact ops, alone.
            let each = x.map(|x| powers(&mut { f }, [x; 4])[0]);
            assert_eq!(four, each, "{x:X?}");
            // The program's own make no more of it than the last digits.
            for (x, y) in x.into_iter().zip(four).filter(|(_, y)| *y != 0) {
                let right = f32::from_bits(x).exp2();
                assert!((f32::from_bits(y) / right - 1.0).abs() < 1e-5, "{x:X}");
            }
        }
    }
}
