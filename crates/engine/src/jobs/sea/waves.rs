//! The waves: each level's spectrum moves on by the time that passed, a Fourier transform makes
//! heights of it, and pairs of levels become the pictures the surface is lit with.

use std::array::from_fn;

use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::Ls;

use super::{DATA, LINE, ROOM, data, room, room_mut, store, words, words_of};
use crate::jobs::effects::ops::fms;
use crate::jobs::fields::{LockMfc, byte, heap_take};
use crate::jobs::lanes::{Cast, HALF, Lanes, ONE, SIGN, largest, run, size, within};
use crate::jobs::physics::load::{get_as, put_as};
use crate::jobs::simd::{inlined, map};
use crate::jobs::spu_ops::{W, zip};

/// A level's heights: a tile of this many a side.
pub const SIDE: usize = 32;
pub const TILE: usize = SIDE * SIDE;
pub const TILE_SIZE: u32 = 4 * TILE as u32;
/// A row of a tile with its first few heights again at its end, so that four from any on are there.
pub const ROW: usize = SIDE + 4;
/// The waves of a level: 17 rows of 8.
pub const WAVES: usize = 136;
/// A picture's side, and its size.
const WIDE: usize = 64;
const PICTURE_SIZE: u32 = 2 * (WIDE * WIDE) as u32;

/// Adding it and taking it off again leaves a whole number.
pub const WHOLE: u32 = 12_582_912.0_f32.to_bits();
pub const FIFTH: u32 = 0.199_999_99_f32.to_bits();

/// The tile the job brought to its room, by [`ROW`]s.
pub fn tile_rows(ls: &Ls, tile: &mut Vec<u32>) {
    tile.resize(SIDE * ROW, 0);
    let from = room(ls).as_chunks().0.as_chunks::<SIDE>().0.iter();
    for (row, from) in tile.as_chunks_mut::<ROW>().0.iter_mut().zip(from) {
        words_of(from, &mut row[..SIDE]);
        row.copy_within(..ROW - SIDE, SIDE);
    }
}

/// 2 to half of `n`, as the program works it out: a power of 2, or one times the root of 2 rounded
/// down.
pub const fn root2(n: i32) -> u32 {
    if n < -251 {
        return 0;
    }
    let root = if n & 1 == 0 { 0 } else { 0x3504F2 };
    ONE.wrapping_add_signed((n >> 1) << 23) + root
}

/// `n / x`, a step closer than the estimate.
pub fn over(f: Fpu, n: u32, x: u32) -> u32 {
    let guess = float::fi(x, float::frest(x));
    let near = f.fm(n, guess);
    f.fma(f.fnms(near, x, n), guess, near)
}

/// How high the waves come: a phase from 0 to 1, less a quarter, as the sine and cosine of a turn.
#[inline(always)]
fn turn<L: Lanes>(o: &mut L, x: L::V) -> L::V {
    const PARTS: [u32; 4] = [
        (-76.574_974_f32).to_bits(),
        81.602_234_f32.to_bits(),
        (-41.341_68_f32).to_bits(),
        6.283_185_5_f32.to_bits(),
    ];
    let square = o.fm(x, x);
    let mut y = L::dup(39.710_67_f32.to_bits());
    for part in PARTS {
        y = o.fma(y, square, L::dup(part));
    }
    o.fm(y, x)
}

/// Two quads' words in turn.
#[inline(always)]
fn in_turn(quads: [W; 2]) -> [u32; 8] {
    from_fn(|i| quads[i % 2][i / 2])
}

/// Moves every level's phases on, and makes its spectrum of them.
pub fn move_on(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu) {
    const SIZE: u32 = 4 * WAVES as u32;
    const QUADS: usize = WAVES / 4;
    let bring = |ls: &mut Ls, mfc: &mut dyn LockMfc, from: u32| -> [W; QUADS] {
        get_as(ls, mfc, ROOM, from, SIZE, 0);
        let mut quads = [[0; 4]; QUADS];
        words(ls, quads.as_flattened_mut());
        quads
    };
    let time = ls.w(DATA + data::CLOCK);
    let [amplitudes, phases, rates, spectra] =
        [data::AMPLITUDES, data::PHASES, data::RATES, data::SPECTRA].map(|at| ls.w(DATA + at));
    let amplitudes = bring(ls, mfc, amplitudes);
    let steady = Steady::new(&amplitudes);
    for level in 0..byte(ls, DATA + data::LEVELS) {
        let at = phases.wrapping_add(level * SIZE);
        let phase = bring(ls, mfc, at);
        let rate = bring(ls, mfc, rates.wrapping_add(level * SIZE));
        let share = f.fm(root2(-(level as i32)), ls.w(DATA + data::CELL));
        let share = f.fm(share, 0x3D80_0000);
        let (phase, waves) = steady.moved(f, &phase, &rate, time, share);
        store(ls, 0, phase.as_flattened());
        put_as(ls, mfc, ROOM, at, SIZE, 0);
        let pairs = waves.map(in_turn);
        store(ls, 0, pairs.as_flattened());
        let to = spectra.wrapping_add(level * 2 * SIZE);
        put_as(ls, mfc, ROOM, to, 2 * SIZE, 0);
    }
}

/// The amplitudes, those out of a host's range (the last wave's, which nothing uses) apart from
/// the others.
struct Steady<const N: usize> {
    /// With 0 for the ones apart.
    tame: [W; N],
    /// The quads with any, by their places, with 0 for the others.
    wild: Vec<(usize, W)>,
    largest: f64,
}

impl<const N: usize> Steady<N> {
    fn new(all: &[W; N]) -> Self {
        let mut tame = *all;
        let mut wild = Vec::new();
        for (at, quad) in tame.iter_mut().enumerate() {
            if largest(quad) == f64::INFINITY {
                let mut apart = [0; 4];
                for (x, apart) in quad.iter_mut().zip(&mut apart) {
                    if size(*x) == f64::INFINITY {
                        std::mem::swap(x, apart);
                    }
                }
                wild.push((at, apart));
            }
        }
        Self {
            largest: largest(tame.as_flattened()),
            tame,
            wild,
        }
    }

    fn moved(&self, mut f: Fpu, phase: &[W; N], rate: &[W; N], time: u32, share: u32) -> Moved<N> {
        let [phases, rates] = [phase, rate].map(|x| largest(x.as_flattened()));
        // The sines are of parts of a turn, and stay under 1000 on the way.
        let on = rates * size(time) + phases;
        let most = on + 1000.0 * (1.0 + self.largest * size(share));
        // One that `WHOLE` doesn't round leaves a part of any size.
        let most = if on < 4e6 { most } else { f64::INFINITY };
        let mut out = within!(f, most, |o| moved(o, phase, rate, &self.tame, time, share));
        // What to take off the exponents of the ones apart to have them in range.
        const LESS: u32 = 64 << 23;
        for &(i, apart) in &self.wild {
            let (phase, rate) = (&[phase[i]], &[rate[i]]);
            let high = apart.map(|x| f.fm(x, share));
            let small = |x: &u32| *x != 0 && x & !SIGN < 2 * LESS;
            if on < 4e6 && !high.iter().any(small) {
                let less = high.map(|x| x.saturating_sub(LESS));
                let most = 1e30;
                let (_, [waves]) = within!(f, most, |o| moved(o, phase, rate, &[less], time, ONE));
                let to = out.1[i].as_flattened_mut().iter_mut();
                for (to, from) in to.zip(waves.as_flattened()) {
                    if *from != 0 {
                        let size = (from & !SIGN) + LESS;
                        *to = from & SIGN | size.min(!SIGN);
                    }
                }
            } else {
                let all = [zip(self.tame[i], apart, |tame, apart| tame | apart)];
                let ([phase], [waves]) = moved(&mut f, phase, rate, &all, time, share);
                (out.0[i], out.1[i]) = (phase, waves);
            }
        }
        out
    }
}

type Moved<const N: usize> = ([W; N], [[W; 2]; N]);

#[inline(always)]
fn moved<L: Lanes, const N: usize>(
    o: &mut L,
    phase: &[W; N],
    rate: &[W; N],
    amplitude: &[W; N],
    time: u32,
    share: u32,
) -> Moved<N> {
    let mut out = ([[0; 4]; N], [[[0; 4]; 2]; N]);
    let (size, quarter) = (L::dup(0x7FFF_FFFF), L::dup(0x3E80_0000));
    for i in 0..N {
        let on = o.fma(L::v(rate[i]), L::dup(time), L::v(phase[i]));
        let whole = o.fa(on, L::dup(WHOLE));
        let whole = o.fs(whole, L::dup(WHOLE));
        let phase = L::flush(o.fs(on, whole));
        out.0[i] = L::w(phase);
        let from_half = L::flush(o.fs(L::dup(HALF), phase));
        let one = L::flush(o.fs(L::and(from_half, size), quarter));
        let other = L::flush(o.fs(L::and(one, size), quarter));
        let other = L::sel(L::dup(SIGN), from_half, other);
        let high = o.fm(L::v(amplitude[i]), L::dup(share));
        out.1[i] = map!([one, other], |x| {
            let y = turn(o, x);
            L::w(L::flush(o.fm(y, high)))
        });
    }
    out
}

/// Two numbers a part: the real one and the other.
type Parts<V> = [V; 2];

/// A tile of complex numbers: the real parts, and the others; and a size none is over.
struct Tile(Parts<[u32; TILE]>, f64);

/// A spectrum as the transform takes it: each point's wave, by the table, times the point's part.
fn spread(
    f: Fpu,
    waves: &[u32],
    (table, used): (&[u8], &[bool; 256]),
    parts: &[u8],
    Tile(to, most): &mut Tile,
) {
    // By the table's bytes.
    let mut by = [[0; 2]; 256];
    for ((by, wave), used) in by.iter_mut().zip(waves.as_chunks::<2>().0).zip(used) {
        if *used {
            *by = *wave;
        }
    }
    // A part is hardly over a half.
    *most = 2.0 * largest(by.as_flattened());
    within!(f, 4.0 * *most, |o| times(o, &by, table, parts, to));
}

#[inline(always)]
fn times<L: Cast>(
    o: &mut L,
    by: &[[u32; 2]; 256],
    table: &[u8],
    parts: &[u8],
    [xs, ys]: &mut Parts<[u32; TILE]>,
) {
    let from = table.as_chunks::<4>().0.iter();
    let from = from.zip(parts.as_chunks::<8>().0);
    let to = xs.as_chunks_mut::<4>().0.iter_mut();
    let to = to.zip(ys.as_chunks_mut::<4>().0);
    for ((to_x, to_y), (at, parts)) in to.zip(from) {
        let [p, q, r, s] = map!(*at, |at| by[usize::from(at)]);
        let [x, y] = L::unzip(
            L::v([p[0], p[1], q[0], q[1]]),
            L::v([r[0], r[1], s[0], s[1]]),
        );
        // A part is a byte and a half, in 128ths.
        let mut shares = [0; 8];
        for (share, part) in shares.iter_mut().zip(parts) {
            *share = (f32::from(2 * i16::from(part.cast_signed()) + 1) / 256.0).to_bits();
        }
        let [a, b] = L::unzip(L::of(&shares, 0), L::of(&shares, 4));
        let ax = o.fm(a, x);
        let ay = o.fm(a, y);
        *to_x = L::w(o.fnms(b, y, ax));
        *to_y = L::w(o.fma(b, x, ay));
    }
}

/// The sixteenths of half a turn, up to a quarter: the cosine and the tangent.
const ANGLES: [[u32; 2]; 8] = [
    [ONE, 0],
    [0x3F7B_14BE, 0x3E4B_AFAF],
    [0x3F6C_835E, 0x3ED4_13CD],
    [0x3F54_DB31, 0x3F2B_0DC1],
    [0x3F35_04F3, ONE],
    [0x3F0E_39DA, 0x3FBF_90C7],
    [0x3EC3_EF15, 0x401A_827A],
    [0x3E47_C5C2, 0x40A0_DFF7],
];

/// How a number is turned before it's added to the one half a step before it, and taken from it.
#[derive(Clone, Copy)]
struct Turn {
    angle: Angle,
    /// And a quarter turn on.
    quarter: bool,
}

/// None, one of [`ANGLES`], or one so far from the other side.
#[derive(Clone, Copy)]
enum Angle {
    None,
    By(usize),
    From(usize),
}

/// The turn of a step's number, by `half` the step and the number's place in it. The program works
/// angles over an eighth of a turn out from the other side in columns, but not in rows, which rounds
/// differently.
const fn turn_at(columns: bool, half: usize, at: usize) -> Turn {
    let sixteenth = 16 / half * (at % half.div_ceil(2));
    Turn {
        angle: match sixteenth {
            0 => Angle::None,
            5.. if columns => Angle::From(8 - sixteenth),
            _ => Angle::By(sixteenth),
        },
        quarter: half > 1 && at >= half / 2,
    }
}

/// `x` and `y`, if there is a cosine times that: their sum, and `x` less it.
#[inline(always)]
fn ends<L: Cast>(o: &mut L, x: L::V, y: L::V, cos: Option<L::V>) -> [L::V; 2] {
    match cos {
        None => [o.fa(x, y), o.fs(x, y)],
        Some(cos) => [o.fma(cos, y, x), o.fnms(cos, y, x)],
    }
}

/// A number and the turned other one: their sum, and the first less it.
#[inline(always)]
fn join<L: Cast>(
    o: &mut L,
    [a, b]: Parts<L::V>,
    [c, d]: Parts<L::V>,
    turn: Turn,
) -> [Parts<L::V>; 2] {
    let ([c, d], cos) = match turn.angle {
        Angle::None => ([c, d], None),
        Angle::By(at) | Angle::From(at) => {
            let [cos, tan] = map!(ANGLES[at], |x| L::dup(x));
            let turned = if matches!(turn.angle, Angle::By(_)) {
                [o.fnms(tan, d, c), o.fma(tan, c, d)]
            } else {
                [fms(o, tan, c, d), o.fma(tan, d, c)]
            };
            (turned, Some(cos))
        }
    };
    if turn.quarter {
        // The other part, taken off, is the real one.
        let ([less, sum], [other, rest]) = (ends(o, a, d, cos), ends(o, b, c, cos));
        [[sum, other], [less, rest]]
    } else {
        let ([sum, less], [other, rest]) = (ends(o, a, c, cos), ends(o, b, d, cos));
        [[sum, other], [less, rest]]
    }
}

/// Two steps of the transform for four numbers, evenly apart: the first step's turn, and the
/// second's for the first and the second of its pairs.
#[inline(always)]
fn two_steps<L: Cast>(
    o: &mut L,
    [a, b, c, d]: [Parts<L::V>; 4],
    [first, second, third]: &[Turn; 3],
) -> [Parts<L::V>; 4] {
    let [a, b] = join(o, a, b, *first);
    let [c, d] = join(o, c, d, *first);
    let [a, c] = join(o, a, c, *second);
    let [b, d] = join(o, b, d, *third);
    [a, b, c, d]
}

/// The transform of 32 numbers in each lane, their order's bits turned round, in columns or in rows,
/// after the first two steps. The last step's go to `out`, with their places, by fours; of rows only
/// the real parts are of use.
#[inline(always)]
fn last_steps<L: Cast, const COLUMNS: bool>(
    o: &mut L,
    x: &mut [Parts<L::V>; SIDE],
    mut out: impl FnMut(usize, [[Parts<L::V>; 2]; 4]),
) {
    // Written out, for turns known when built.
    macro_rules! two {
        ($($at:literal)*) => {$(
            let by = const { &[
                turn_at(COLUMNS, 4, $at),
                turn_at(COLUMNS, 8, $at),
                turn_at(COLUMNS, 8, $at + 4),
            ] };
            for at in [$at, $at + 16] {
                let four = [x[at], x[at + 4], x[at + 8], x[at + 12]];
                [x[at], x[at + 4], x[at + 8], x[at + 12]] = two_steps(o, four, by);
            }
        )*};
    }
    macro_rules! one {
        ($([$first:literal $($at:literal)*])*) => {$(
            out($first, [$(join(o, x[$at], x[$at + 16], const { turn_at(COLUMNS, 16, $at) })),*]);
        )*};
    }
    two!(0 1 2 3);
    one!([0 0 1 2 3] [4 4 5 6 7] [8 8 9 10 11] [12 12 13 14 15]);
}

impl Tile {
    /// The real parts of its transform, columns first.
    fn transform(&mut self, f: Fpu) -> &[u32; TILE] {
        // Five steps each way, that make a number at most three times as large and its parts on the
        // way six times.
        let most = self.1 * 1e6;
        within!(f, most, |o| self.transformed(o));
        &self.0[0]
    }

    #[inline(always)]
    fn transformed<L: Cast>(&mut self, o: &mut L) {
        let [real, other] = &mut self.0;
        let first = const {
            &[
                turn_at(true, 1, 0),
                turn_at(true, 2, 0),
                turn_at(true, 2, 1),
            ]
        };
        let mut x = [[L::dup(0); 2]; SIDE];
        for at in (0..SIDE).step_by(4) {
            for (y, x) in x.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let four = map!([0, 1, 2, 3], |i| {
                    let i = SIDE * (4 * y + i) + at;
                    [L::of(real, i), L::of(other, i)]
                });
                *x = two_steps(o, four, first);
            }
            last_steps::<_, true>(
                o,
                &mut x,
                inlined!(|y, four| {
                    let four: [[Parts<L::V>; 2]; 4] = four;
                    for (y, ends) in (y..).zip(four) {
                        for (y, [a, b]) in [y, y + SIDE / 2].into_iter().zip(ends) {
                            L::to(a, real, SIDE * y + at);
                            L::to(b, other, SIDE * y + at);
                        }
                    }
                }),
            );
        }
        for row in (0..TILE).step_by(4 * SIDE) {
            for (at, x) in x.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let i = row + 4 * at;
                let [a, b] = map!([&*real, &*other], |of| {
                    let of: &[u32; TILE] = of;
                    L::tr([
                        L::of(of, i),
                        L::of(of, i + SIDE),
                        L::of(of, i + 2 * SIDE),
                        L::of(of, i + 3 * SIDE),
                    ])
                });
                let four = [[a[0], b[0]], [a[1], b[1]], [a[2], b[2]], [a[3], b[3]]];
                *x = two_steps(o, four, first);
            }
            last_steps::<_, false>(
                o,
                &mut x,
                inlined!(|at, four| {
                    let [a, b, c, d]: [[Parts<L::V>; 2]; 4] = four;
                    for (half, at) in [at, at + SIDE / 2].into_iter().enumerate() {
                        let four = [a[half][0], b[half][0], c[half][0], d[half][0]];
                        for (y, four) in L::tr(four).into_iter().enumerate() {
                            L::to(L::flush(four), real, row + SIDE * y + at);
                        }
                    }
                }),
            );
        }
    }
}

/// Makes every other level's heights of its spectrum; the levels between have none. One level's
/// slopes are kept apart.
pub fn heights(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu) {
    const SPECTRUM_SIZE: u32 = 8 * WAVES as u32;
    const PARTS_SIZE: u32 = 2 * TILE as u32;
    let [parts, tiles, spectra, table] =
        [data::PARTS, data::TILES, data::SPECTRA, data::TABLE].map(|at| ls.w(DATA + at));
    get_as(ls, mfc, ROOM, table, TILE as u32, 0);
    let table = ls.bytes_at(ROOM, TILE);
    // The waves the table has, but for the sixteens with an odd number, which are none.
    let mut used = [false; 256];
    for at in &table {
        used[usize::from(*at)] = at & 16 == 0;
    }
    let by = (&table[..], &used);
    let alone = byte(ls, DATA + data::ALONE);
    let mut tile = Tile([[0; TILE]; 2], 0.0);
    let (mut wave, mut part) = ([0; 2 * WAVES], Vec::new());
    for level in 0..byte(ls, DATA + data::LEVELS) {
        if level & 1 == 0 || level == alone {
            let from = spectra.wrapping_add(level * SPECTRUM_SIZE);
            get_as(ls, mfc, ROOM, from, SPECTRUM_SIZE, 0);
            words(ls, &mut wave);
            let from = parts.wrapping_add(level * PARTS_SIZE);
            get_as(ls, mfc, ROOM, from, PARTS_SIZE, 0);
            part = ls.bytes_at(ROOM, PARTS_SIZE as usize);
        }
        if level & 1 == 0 {
            spread(f, &wave, by, &part, &mut tile);
            store(ls, 0, tile.transform(f));
        } else {
            store(ls, 0, &[0; TILE]);
        }
        let to = tiles.wrapping_add(level * TILE_SIZE);
        put_as(ls, mfc, ROOM, to, TILE_SIZE, 0);
        if level == alone {
            twist(ls, mfc, f, &mut wave);
            spread(f, &wave, by, &part, &mut tile);
            let heights = tile.transform(f);
            let share = f.fm(root2(level as i32), 0x3C00_0000);
            let slopes = run!(f, |o| slopes(o, heights, share));
            store(ls, 0, &slopes);
            let to = ls.w(DATA + data::SLOPES);
            put_as(ls, mfc, ROOM, to, 2 * TILE_SIZE, 0);
        }
    }
}

/// Turns each row of waves by its own amount.
fn twist(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, waves: &mut [u32]) {
    const TURNS: usize = 16;
    let from = ls.w(DATA + data::TURNS);
    get_as(ls, mfc, ROOM, from, 8 * TURNS as u32, 0);
    for (row, waves) in waves.as_chunks_mut::<16>().0.iter_mut().enumerate() {
        let at = ROOM + 8 * row.min(TURNS - 1) as u32;
        let [c, s] = [ls.w(at), ls.w(at + 4)];
        for wave in waves.as_chunks_mut::<2>().0 {
            let [x, y] = [wave[0], wave[1]];
            wave[0] = f.fms(c, x, f.fm(s, y));
            wave[1] = f.fma(s, x, f.fm(c, y));
        }
    }
}

/// How much higher the next height is, across and along; the tile starts again at its end.
#[inline(always)]
fn slopes<L: Lanes>(o: &mut L, heights: &[u32], share: u32) -> Vec<u32> {
    let mut out = vec![0; 2 * TILE];
    for (i, out) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let (x, y) = (4 * i % SIDE, 4 * i / SIDE);
        let here = around::<L>(heights, x, y);
        let next = map!([(x + 1, y), (x, y + 1)], |(x, y)| around::<L>(
            heights, x, y
        ));
        let [across, along] = map!(next, |next| {
            let up = o.fs(next, here);
            let up = o.fm(up, L::dup(share));
            L::w(L::flush(up))
        });
        *out = in_turn([across, along]);
    }
    out
}

/// Four heights from `x` and `y` on, in a tile that starts again at its end.
#[inline(always)]
fn around<L: Lanes>(heights: &[u32], x: usize, y: usize) -> L::V {
    let row = &heights[y % SIDE * SIDE..][..SIDE];
    let x = x % SIDE;
    L::v(row.get(x..x + 4).map_or_else(
        || from_fn(|i| row[(x + i) % SIDE]),
        |four| four.try_into().unwrap(),
    ))
}

/// A picture's heights, each row with its last one before it and its first few after.
struct Heights([[u32; WIDE + 8]; WIDE]);

/// Where a row of [`Heights`] starts.
const HEIGHT_AT: usize = 4;

/// A picture's heights: a tile twice each way, and the coarser one before it, twice as wide.
#[inline(always)]
fn mixed<L: Cast>(o: &mut L, coarse: &[u32], fine: &[u32], out: &mut Heights) {
    let half = o.fm(L::dup(HALF), L::dup(FIFTH));
    let mut rows = [[0; WIDE]; SIDE];
    for (row, coarse) in rows.iter_mut().zip(coarse.as_chunks::<ROW>().0) {
        for (i, to) in row.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let here = L::of(coarse, 4 * i);
            let [twice, more] = L::zip(here, here);
            let [next, next_more] = L::zip(here, L::of(coarse, 4 * i + 1));
            let sum = o.fa(twice, next);
            L::to(o.fm(half, sum), to, 0);
            let sum = o.fa(more, next_more);
            L::to(o.fm(half, sum), to, 4);
        }
    }
    for (y, out) in out.0.iter_mut().enumerate() {
        let [row, next] = [&rows[y / 2], &rows[(y / 2 + 1) % SIDE]];
        let fine = &fine[y % SIDE * ROW..][..SIDE];
        for x in (0..WIDE).step_by(4) {
            let mut under = L::of(row, x);
            if y & 1 == 1 {
                let sum = o.fa(under, L::of(next, x));
                under = o.fm(L::dup(HALF), sum);
            }
            let high = o.fma(L::dup(FIFTH), L::of(fine, x % SIDE), under);
            L::to(high, out, HEIGHT_AT + x);
        }
        out[HEIGHT_AT - 1] = out[HEIGHT_AT + WIDE - 1];
        out[HEIGHT_AT + WIDE] = out[HEIGHT_AT];
    }
}

/// How a picture's heights lean across and along, a byte each.
#[inline(always)]
fn picture<L: Cast>(o: &mut L, Heights(heights): &Heights, share: u32, out: &mut [u8]) {
    // 256ths, rounded to zero and then down to whole ones.
    let share = L::dup(share);
    for (y, out) in out.as_chunks_mut::<{ 2 * WIDE }>().0.iter_mut().enumerate() {
        let here = &heights[y];
        let [above, below] = [&heights[(y + WIDE - 1) % WIDE], &heights[(y + 1) % WIDE]];
        for (i, out) in out.as_chunks_mut::<16>().0.iter_mut().enumerate() {
            let at = HEIGHT_AT + 8 * (i & 7);
            let [across, along] = map!([(here, 1, here, 1), (below, 0, above, 0)], |way| {
                let (on, more, back, less) = way;
                map!([at, at + 4], |at| {
                    let up = o.fs(L::of(on, at + more), L::of(back, at - less));
                    L::parts(o.fm(up, share))
                })
            });
            *out = L::tops(across, along);
        }
    }
}

/// The pictures of how the surface leans, one for each two levels, and the list of where they went.
pub fn pictures(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu) {
    const PAIRS: std::ops::Range<u32> = 2..20;
    let tiles = ls.w(DATA + data::TILES);
    let cell = ls.w(DATA + data::CELL);
    let mut list = [0; 40];
    let tile = |ls: &mut Ls, mfc: &mut dyn LockMfc, level: u32, to: &mut Vec<u32>| {
        let from = tiles.wrapping_add(level * TILE_SIZE);
        get_as(ls, mfc, ROOM, from, TILE_SIZE, 0);
        tile_rows(ls, to);
        largest(to)
    };
    let (mut coarse, mut fine) = (Vec::new(), Vec::new());
    let mut heights = Heights([[0; WIDE + 8]; WIDE]);
    let mut high = tile(ls, mfc, PAIRS.start, &mut coarse);
    for pair in PAIRS {
        let next = tile(ls, mfc, 2 * pair, &mut fine);
        let most = high + next;
        within!(f, 4.0 * most, |o| mixed(o, &coarse, &fine, &mut heights));
        std::mem::swap(&mut coarse, &mut fine);
        high = next;
        let share = f.fm(root2(2 * pair as i32), 0x3D00_0000);
        let share = f.fm(share, over(f, 16.0_f32.to_bits(), cell));
        let share = f.fm(share, 128.0_f32.to_bits());
        let to = heap_take(ls, mfc, ls.w(DATA + data::MEMORY), PICTURE_SIZE, 128, LINE);
        list[2 * (pair - PAIRS.start) as usize] = to;
        let out = &mut room_mut(ls)[..PICTURE_SIZE as usize];
        // The last pair's finer level is past the levels there are, and any numbers.
        let most = 4.0 * most * (1.0 + size(share));
        within!(f, most, |o| picture(o, &heights, share, out));
        put_as(ls, mfc, ROOM, to, PICTURE_SIZE, 0);
    }
    store(ls, 0, &list);
    let to = ls.w(DATA + data::PICTURES);
    put_as(ls, mfc, ROOM, to, 4 * list.len() as u32, 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::fields::{from_int, from_uint, gt, to_int};

    /// 2 to the `y`, as the program works it out.
    fn exp2(f: Fpu, y: u32) -> u32 {
        const MORE: [u32; 4] = [
            (-0.000_141_316_1_f32).to_bits(),
            0.001_329_882_f32.to_bits(),
            (-0.008_301_36_f32).to_bits(),
            0.041_657_347_f32.to_bits(),
        ];
        const FEW: [u32; 4] = [
            (-0.166_665_3_f32).to_bits(),
            0.499_999_9_f32.to_bits(),
            ONE | SIGN,
            ONE,
        ];
        if gt(y, 128.999_98_f32.to_bits()) {
            return 0x7FFF_FFFF;
        }
        if gt((-126.0_f32).to_bits(), y) {
            return 0;
        }
        let up = if y >> 31 == 0 { 0x3F7F_FFFF } else { 0 };
        let whole = to_int(f.fa(y, up), 0);
        let half = whole.wrapping_add(126) << 23;
        let part = f.fm(f.fs(from_int(whole), y), 0x3F31_7217);
        let sum = |[a, b, c, d]: [u32; 4]| f.fma(part, f.fma(part, f.fma(part, a, b), c), d);
        let square = f.fm(part, part);
        f.fm(
            f.fma(f.fm(square, square), sum(MORE), sum(FEW)),
            f.fa(half, half),
        )
    }

    #[test]
    fn roots_are_as_the_program_has_them() {
        let f = Fpu::current();
        for n in -300_i32..=255 {
            let half = f.fm(from_uint(n.unsigned_abs()), HALF);
            let want = exp2(f, if n < 0 { half | SIGN } else { half });
            assert_eq!(root2(n), want, "{n}");
        }
    }
}
