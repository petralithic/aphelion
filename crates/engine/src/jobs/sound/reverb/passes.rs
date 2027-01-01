//! The reverb's loops over a run's samples, on a float block each.

use super::super::super::lanes::Lanes;
use super::super::super::spu_ops::W;
use super::super::filter::{self, Stage};
use super::super::free::{Block, across, keep, load};
use super::super::{Four, Plane, QUADS, Raw, Samples};
use super::poles::pole;
use perihelion_runtime::spu::float::Fpu;

/// What a group of lines goes through before it is spread: the part of a sample its lengths have,
/// the filter that keeps constants out, and its tone.
#[derive(Clone, Copy)]
pub struct Group {
    pub between: pole::Words,
    pub block: pole::Words,
    pub tone: Stage,
}

impl Group {
    /// As ever but in the first runs, what [`Group::pass`] can leave out.
    pub fn settled(&self, f: Fpu) -> bool {
        pole::even(f, &self.between) && (0..3).all(|i| pole::stays(f, &self.block, i))
    }

    /// From `x` to `out`; the filters after it.
    /// With `SETTLED`, `between` is [`pole::even`] and `block`'s coefficients stay.
    #[inline(always)]
    pub fn pass<L: Block, const SETTLED: bool>(
        &self,
        o: &mut L,
        x: [&Raw; 4],
        out: &mut Four,
        tone: bool,
    ) -> Self {
        let mut a = load::<L, 8>(&self.between);
        let mut b = load::<L, 8>(&self.block);
        let c = load::<L, 5>(&self.tone.coefs);
        let mut p = load::<L, 4>(&self.tone.past);
        #[allow(clippy::needless_range_loop)] // one step of four planes
        for q in 0..QUADS {
            let mut v = across::<L, Raw>(x, q);
            for v in &mut v {
                let y = o.fm(a[2], a[6]);
                let y = o.fma(if SETTLED { a[0] } else { a[1] }, *v, y);
                let y = o.fnms(a[0], a[7], y);
                (a[6], a[7]) = (*v, y);
                a[0] = o.fa(a[0], a[3]);
                let z = o.fm(b[2], b[6]);
                let z = o.fma(b[1], y, z);
                let z = o.fnms(b[0], b[7], z);
                (b[6], b[7]) = (y, z);
                if !SETTLED {
                    a[1] = o.fa(a[1], a[4]);
                    a[2] = o.fa(a[2], a[5]);
                    for i in 0..3 {
                        b[i] = o.fa(b[i], b[i + 3]);
                    }
                }
                *v = if SETTLED || tone {
                    filter::step(o, &c, &mut p, z)
                } else {
                    z
                };
            }
            let v = L::tr(v);
            for k in 0..4 {
                // A zero may have either sign: these are only added up from here.
                out[k][q] = L::w(v[k]);
            }
        }
        if SETTLED {
            a[1] = a[0];
        }
        Self {
            between: keep(o, a),
            block: keep(o, b),
            tone: Stage {
                coefs: self.tone.coefs,
                past: keep(o, p),
            },
        }
    }
}

/// `to` at `x`, each channel at its own gain.
#[inline(always)]
pub fn louder<L: Block>(o: &mut L, x: &Four, gain: W, to: &mut Four) {
    for k in 0..4 {
        let gain = L::dup(gain[k]);
        for q in 0..QUADS {
            let y = o.fm(gain, L::v(x[k][q]));
            [to[k][q]] = keep(o, [y]);
        }
    }
}

/// `((a + b) + (c + d), (a - b) + (c - d), (a + b) - (c + d), (a - b) - (c - d))`
#[inline(always)]
fn cross<L: Lanes>(o: &mut L, [a, b, c, d]: [L::V; 4]) -> [L::V; 4] {
    let (ab, a_b) = (o.fa(a, b), o.fs(a, b));
    let (cd, c_d) = (o.fa(c, d), o.fs(c, d));
    [o.fa(ab, cd), o.fa(a_b, c_d), o.fs(ab, cd), o.fs(a_b, c_d)]
}

/// Step `q` of four channels, each times its own lane of `gains`.
#[inline(always)]
fn at_gains<L: Block>(o: &mut L, x: [&Plane; 4], q: usize, gains: L::V) -> [L::V; 4] {
    [
        o.fm_by::<0>(L::v(x[0][q]), gains),
        o.fm_by::<1>(L::v(x[1][q]), gains),
        o.fm_by::<2>(L::v(x[2][q]), gains),
        o.fm_by::<3>(L::v(x[3][q]), gains),
    ]
}

/// The lines' sound, less what each lost, spread over all of them: a 16 by 16 Hadamard matrix
/// over four, in the order the program's shuffles leave. The third group's part of it goes to
/// `out` at the last gain, on top of `fresh` at the gains with it; the first group takes `fresh`
/// too, and the second its negation. Each line's new samples go `to` its plane.
///
/// # Safety
/// The pointers of `to` are to planes that nothing else uses meanwhile.
#[inline(always)]
pub unsafe fn scatter<L: Block>(
    o: &mut L,
    decays: &[W; 4],
    x: &[Four; 4],
    (fresh, heard, gain): ([&Plane; 4], W, u32),
    out: &mut Four,
    to: &[*mut Raw; 16],
) {
    let quarter = L::dup(0x3E80_0000);
    let (heard, gain) = (L::v(heard), L::dup(gain));
    let left = load::<L, 4>(decays);
    for q in 0..QUADS {
        let mut v = [[quarter; 4]; 4];
        for g in 0..4 {
            let [a, b, c, d] = &x[g];
            let x = at_gains(o, [a, b, c, d], q, left[g]);
            v[g] = cross(o, x);
        }
        let e = at_gains(o, fresh, q, heard);
        for k in 0..4 {
            let mut y = cross(o, [v[0][k], v[1][k], v[2][k], v[3][k]]);
            for y in &mut y {
                *y = o.fm(quarter, *y);
            }
            // Every sample read is in one of these.
            let sound = o.fma(gain, y[2], e[k]);
            [out[k][q]] = keep(o, [sound]);
            let new = L::v(fresh[k][q]);
            (y[0], y[1]) = (o.fa(y[0], new), o.fs(y[1], new));
            for g in 0..4 {
                // SAFETY: the caller's contract, and `q` is in the plane.
                L::put(unsafe { &mut (*to[4 * g + k])[q] }, L::settle(y[g]));
            }
        }
    }
}

/// The sum of `parts` with `from`, at `gain` for the first four samples and `slope` more for
/// each one after; the gain after the last.
#[inline(always)]
pub fn add<L: Block, S: Samples, const N: usize>(
    o: &mut L,
    parts: [&Plane; N],
    from: &S,
    to: &mut Raw,
    gain: W,
    slope: u32,
) -> u32 {
    let mut gain = L::v(gain);
    let by = o.fm(L::dup(slope), L::dup(0x4080_0000));
    let next = o.fa(gain, by);
    let stays = L::w(next) == L::w(gain);
    for q in 0..QUADS {
        let mut sum = o.fm(gain, L::v(parts[0][q]));
        for x in &parts[1..] {
            let x = o.fm(gain, L::v(x[q]));
            sum = o.fa(sum, x);
        }
        let y = o.fa(from.four::<L>(q), sum);
        L::put(&mut to[q], L::settle(o.take(y)));
        if !stays {
            gain = o.fa(gain, by);
        }
    }
    keep(o, [gain])[0][0]
}
