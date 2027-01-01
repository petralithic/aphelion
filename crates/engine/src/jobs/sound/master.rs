//! The output's last step: its channels filtered, measured and laid out side by side.

use super::super::fields::{LockMfc, from_uint};
use super::super::lanes::{HALF, Lanes, ONE, run};
use super::super::physics::load::put_as;
use super::super::spu_ops::W;
use super::filter::{self, Stage, recip, step};
use super::free::{Block, Cut, Quad, across, keep, load, watched};
use super::gain::{Part, sum};
use super::manager::{self, Kind};
use super::{FRAMES, PLANE, Plane, QUADS, Raw, SILENT, put_back, quads, set_quads, view, view_mut};
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

/// The step's settings: four filters for every channel but the low one, which has one of its
/// own for all four.
const FLAGS: u32 = 0x08;
const FILTERS: u32 = 0x10;
const LOW_FILTER: u32 = 0x50;
/// The low channel is made from the others, on top of what it holds.
const MAKES_LOW: u32 = 1;
const KEEPS_LOW: u32 = 2;

/// Its state, after the settings.
const STATE: u32 = 0x80;
const STATE_SIZE: u32 = 0x700;
const LEVELS: u32 = 0x30;
const HISTORY: u32 = 0xB0;
const HISTORY_EACH: u32 = 0x180;

/// The channels in the order they are written: front left, front right, centre, low, then the
/// sides and backs.
const ORDER: [usize; 8] = [1, 6, 0, 7, 2, 5, 3, 4];

const SAMPLES: usize = 2 * FRAMES;

/// Whether [`run`] knows what the step's settings ask for.
pub fn supported(ls: &Ls) -> bool {
    let at = manager::buffer(ls, Kind::Voices).at;
    filter::known(ls, at + FILTERS, 5)
}

/// The step (0x8960), its samples written to main memory at `to`.
pub fn run(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, to: u32) {
    let output = manager::buffer(ls, Kind::Output).at + 0x10;
    let settings = manager::buffer(ls, Kind::Voices).at;
    let state = settings + STATE;
    let bus = manager::buffer(ls, Kind::Bus);
    let out = manager::buffer(ls, Kind::Scratch).at;
    let mask = ls.w(output + 0x10);
    let mut at = bus.at & !15;
    let channels = std::array::from_fn(|k| {
        (mask >> k & 1 != 0).then(|| {
            at += PLANE;
            at - PLANE
        })
    });
    make_low(ls, f, settings, output, &channels);

    let stages = stages(ls, f, settings, state);
    // How many of `ORDER` are heard, and with four the sides instead of the centre and the low one.
    let count = mask.count_ones();
    let used = |n: usize| match count {
        4 => n < 6 && n & 2 == 0,
        2 | 6 | 8 => n < count as usize,
        _ => false,
    };
    let mut rooms = [SILENT; 8];
    let mut n = 0;
    let x = rooms.each_mut().map(|room| {
        n += 1;
        let at = channels[ORDER[n - 1]].filter(|_| used(n - 1));
        at.map_or(&SILENT, |at| view(ls, at, room))
    });
    let x = x.as_chunks::<4>().0;
    let mut side = [[[0; 16]; 2]; FRAMES];
    let made = watched!(f, |o| [
        filter(o, &stages[0], x[0], 0, &mut side),
        filter(o, &stages[1], x[1], 1, &mut side),
    ]);
    for (g, made) in made.iter().enumerate() {
        for k in (0..4).filter(|k| stages[g][*k].is_some()) {
            for (i, p) in (5..).zip(&made.past[k]) {
                set_quads(ls, word(state, k, g, i), &[*p]);
            }
        }
    }
    set_quads(ls, state + LEVELS, &levels(f, &made));
    let side = side.as_flattened().as_chunks::<QUADS>().0;
    for (to, part) in (out & !15..).step_by(PLANE as usize).zip(side) {
        let mut room = SILENT;
        view_mut(ls, to, &mut room).clone_from(part);
        put_back(ls, to, &room);
    }
    put_as(ls, mfc, state, ls.w(state), STATE_SIZE, 0);
    put_as(ls, mfc, out, to, 16 * SAMPLES as u32, 0);
}

/// Makes the low channel from the others if the settings say so.
fn make_low(ls: &mut Ls, f: Fpu, settings: u32, output: u32, channels: &[Option<u32>; 8]) {
    let flags = ls.w(settings + FLAGS);
    let [others @ .., Some(low)] = channels else {
        return;
    };
    if flags & MAKES_LOW == 0 {
        return;
    }
    let each = recip(f, from_uint(ls.w(output + 8)));
    let planes: [Plane; 7] =
        std::array::from_fn(|k| others[k].map_or([[0; 4]; QUADS], |at| quads(ls, at)));
    let mut parts = [Part {
        x: &planes[0],
        gain: each,
        slope: 0,
    }; 7];
    let mut n = 0;
    for (x, _) in planes.iter().zip(others).filter(|(_, at)| at.is_some()) {
        parts[n].x = x;
        n += 1;
    }
    let (mut from, mut room) = (SILENT, SILENT);
    if flags & KEEPS_LOW != 0 {
        from = *view(ls, *low, &mut room);
    }
    let to = view_mut(ls, *low, &mut room);
    if n == 0 {
        *to = from;
    } else {
        watched!(f, |o| sum(o, &parts[..n], &from, to));
    }
    put_back(ls, *low, &room);
}

/// Where word group `i` of filter `k` of a group of channels is.
const fn word(state: u32, k: usize, g: usize, i: u32) -> u32 {
    state + HISTORY + HISTORY_EACH * k as u32 + 32 * i + 16 * g as u32
}

/// The filters of both groups of channels, those that are on.
fn stages(ls: &mut Ls, f: Fpu, settings: u32, state: u32) -> [[Option<Stage>; 4]; 2] {
    let low: [W; 1] = quads(ls, settings + LOW_FILTER);
    let all: [W; 4] = quads(ls, settings + FILTERS);
    let low_coefs = filter::designs_of(f, [low[0]; 4]);
    let coefs = filter::designs_of(f, all);
    std::array::from_fn(|g| {
        std::array::from_fn(|k| {
            let mut stage = Stage {
                coefs: coefs.map(|c| [c[k]; 4]),
                past: [[0; 4]; 4],
            };
            // The low channel is the first group's last.
            if g == 0 {
                for (c, low) in stage.coefs.iter_mut().zip(low_coefs) {
                    c[3] = low[0];
                }
            }
            for (i, c) in (0..).zip(&stage.coefs) {
                set_quads(ls, word(state, k, g, i), &[*c]);
            }
            (all[k][0] != filter::OFF || (g == 0 && low[0][0] != filter::OFF)).then(|| {
                stage.past = [5, 6, 7, 8].map(|i| ls.q(word(state, k, g, i)).0);
                stage
            })
        })
    })
}

/// What filtering a group leaves: its filters' last samples, and each channel's highest sample
/// and sum of squares.
struct Made {
    past: [[W; 4]; 4],
    peak: W,
    square: W,
}

/// Runs a group's filters, measures it and lays it out in its half of each sample's eight
/// channels.
#[inline(always)]
fn filter<L: Block>(
    o: &mut L,
    stages: &[Option<Stage>; 4],
    x: [&Raw; 4],
    g: usize,
    to: &mut [[Quad; 2]; FRAMES],
) -> Made {
    if stages.iter().all(Option::is_some) {
        pass::<_, 4>(o, stages, x, g, to)
    } else if stages.iter().all(Option::is_none) {
        pass::<_, 0>(o, stages, x, g, to)
    } else {
        pass::<_, 5>(o, stages, x, g, to)
    }
}

/// [`filter`] with all `ON` filters on, or some of them.
#[inline(always)]
fn pass<L: Block, const ON: usize>(
    o: &mut L,
    stages: &[Option<Stage>; 4],
    x: [&Raw; 4],
    g: usize,
    to: &mut [[Quad; 2]; FRAMES],
) -> Made {
    let zero = L::dup(0);
    let mut c = [[zero; 5]; 4];
    let mut p = [[zero; 4]; 4];
    let mut on = [false; 4];
    for k in 0..4 {
        if let Some(s) = &stages[k] {
            on[k] = true;
            c[k] = load::<L, 5>(&s.coefs);
            p[k] = load::<L, 4>(&s.past);
        }
    }
    let size = L::dup(0x7FFF_FFFF);
    // The even and odd samples are measured apart.
    let (mut peak, mut sum) = ([zero; 2], [zero; 2]);
    let (steps, _) = to.as_chunks_mut::<4>();
    for (q, to) in steps.iter_mut().enumerate() {
        let four = across::<L, Raw>(x, q);
        for t in 0..4 {
            let mut s = four[t];
            if ON != 0 {
                for k in 0..4 {
                    if ON == 4 || on[k] {
                        s = step(o, &c[k], &mut p[k], s);
                    }
                }
                s = L::settle(s);
            }
            L::put(&mut to[t][g], s);
            let v = L::and(s, size);
            sum[t % 2] = o.fma(v, v, sum[t % 2]);
            let high = peak[t % 2];
            peak[t % 2] = L::sel(L::gt_spu(high, v), high, v);
        }
    }
    let square = o.fa(sum[0], sum[1]);
    let mut past = [[[0; 4]; 4]; 4];
    if ON != 0 {
        for k in 0..4 {
            past[k] = keep(o, p[k]);
        }
    }
    Made {
        past,
        peak: L::w(L::sel(L::gt_spu(peak[0], peak[1]), peak[0], peak[1])),
        square: keep(o, [square])[0],
    }
}

/// How loud each channel was: for both groups its peak, then the peak in decibels, the root mean
/// square, and the mean square in decibels.
fn levels(f: Fpu, made: &[Made; 2]) -> [W; 8] {
    let each = [recip(f, from_uint(FRAMES as u32)); 4];
    let [(p, m), (q, n)] = made.each_ref().map(|m| (m.peak, f.fm4(m.square, each)));
    let db = |x: W| run!(f, |o| decibels(o, x));
    let root = |x: W| run!(f, |o| roots(o, x));
    [p, q, db(p), db(q), root(m), root(n), db(m), db(n)]
}

/// The square roots; of 0 it is 0.
#[inline(always)]
fn roots<L: Lanes>(o: &mut L, x: W) -> W {
    let (x, one) = (L::v(x), L::dup(ONE));
    let loud = L::gt_spu(x, L::dup(0));
    let x = L::sel(loud, x, one);
    let y = L::rsqrt(x);
    let y2 = o.fm(y, y);
    let rest = o.fnms(x, y2, one);
    let half = o.fm(y, L::dup(HALF));
    let y = o.fma(rest, half, y);
    let y = o.fm(y, x);
    L::w(L::and(L::flush(y), loud))
}

/// Ten times the base-10 logarithms, from the exponent and a polynomial for the rest. No `x` is
/// negative.
#[inline(always)]
fn decibels<L: Cut>(o: &mut L, x: W) -> W {
    let (x, one) = (L::v(x), L::dup(ONE));
    let e = L::count(L::shr::<23>(x));
    let e = o.fs(e, L::dup(127f32.to_bits()));
    let t = L::or(L::and(x, L::dup(0x007F_FFFF)), one);
    let t = o.fs(t, one);
    let t2 = o.fm(t, t);
    let t4 = o.fm(t2, t2);
    let mut high = L::dup(0xBC18_8B0D);
    for c in [0x3D55_41C9, 0xBE0C_D4FD, 0x3E77_ADBD, 0xBEB1_D206] {
        high = o.fma(t, high, L::dup(c));
    }
    let low = o.fma(t, L::dup(0x3EF5_162D), L::dup(0xBF38_9E54));
    let low = o.fma(t, low, L::dup(0x3FB8_AA10));
    let low = o.fm(t, low);
    let log = o.fma(t4, high, low);
    let log = o.fa(log, e);
    let log = o.fm(log, L::dup(0x3E9A_209A));
    L::w(L::flush(o.fm(log, L::dup(0x4120_0000))))
}
