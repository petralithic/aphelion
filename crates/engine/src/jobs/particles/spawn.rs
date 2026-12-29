//! At + 38 of the parent's second table: writes an emitter's new particles, eight a record. At
//! + 3C: only their places.
//!
//! What a particle starts with goes evenly from the first of a batch to the last, as if they had
//! started one after another through the frame.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::pack::{cut_halves, pack_vectors};
use super::parent::{next_bits, next_signed, next_unit, set_rows, splat, vary, words};
use super::place;
use super::tracks::{FRAME, sel};
use crate::jobs::fields::to_uint;
use crate::jobs::lanes::{HALF, Lanes, ONE, run};
use crate::jobs::spu_ops::W;

/// How many to write, and where: records of 288 bytes and places of 64.
const BATCH: u32 = 0x2_1A50;
const RECORD: u32 = 288;
const PLACES: u32 = 64;
/// The emitter and its frame, as the placement modules take them.
const EMITTER: u32 = 0x2_0B00;
const ROOM: u32 = 0x2_17D0;
/// The view's middle, which places are kept from.
const MIDDLE: u32 = 0x2_1850;
/// The last factor of the speed they all start with.
const PACE: u32 = 0x2_0B90;

/// What the first particle starts with, and [`STEP`] further on how much more the next one does.
/// Only the colour, the place and the size change by the particle: the others are four at a time.
const AGE: u32 = 0x2_1AE0;
const DRIFT: u32 = 0x2_1AF0;
const SIZE: u32 = 0x2_1B10;
const LIFE: u32 = 0x2_1B20;
const LIFE_VARIES: u32 = 0x2_1B30;
const SPEED: u32 = 0x2_1B40;
const SPEED_VARIES: u32 = 0x2_1B50;
const WEIGHT: u32 = 0x2_1B60;
const COLOUR: u32 = 0x2_1B70;
const LIGHT: u32 = 0x2_1B80;
const STEP: u32 = 0xB0;

const FULL: u32 = 0x437F_0000;
/// A colour brighter than 1 is kept as a part of its brightest, and that in 255ths of 4.
const BRIGHT: W = [FULL, FULL, FULL, 0x427F_0000];
pub const FOUR: u32 = 0x4080_0000;
const TURN: u32 = 0x40C9_0FDA;
/// The least angle: 0 would read as none.
const LEAST: u32 = 0x3801_0000;

/// A number that goes up by the same amount each time.
struct Rising {
    now: W,
    step: W,
}

impl Rising {
    fn new(ls: &Ls, at: u32) -> Self {
        Self {
            now: ls.q(at).0,
            step: ls.q(at + STEP).0,
        }
    }

    fn next(&mut self, f: Fpu) -> W {
        #[inline(always)]
        fn go<L: Lanes>(o: &mut L, a: W, b: W) -> W {
            words::<L>(o.fa(L::v(a), L::v(b)))
        }
        let now = self.now;
        self.now = run!(f, |o| go(o, now, self.step));
        now
    }

    /// The next two, for the first four particles of a record and the last.
    fn two(&mut self, f: Fpu) -> [W; 2] {
        [(); 2].map(|()| self.next(f))
    }
}

/// The low halves of `a` and `b`.
fn lows([a, b]: [W; 2]) -> W {
    let two = |x: u32, y: u32| x << 16 | y & 0xFFFF;
    [
        two(a[0], a[1]),
        two(a[2], a[3]),
        two(b[0], b[1]),
        two(b[2], b[3]),
    ]
}

/// `f` of eight particles, a halfword each.
fn eight(f: impl Fn(u32) -> u32) -> W {
    [0, 2, 4, 6].map(|i| f(i) << 16 | f(i + 1))
}

/// Halfword `i` of eight.
const fn nth(x: W, i: u32) -> u32 {
    x[i as usize / 2] >> (16 * (1 - i % 2)) & 0xFFFF
}

/// `x` in 255ths, the whole part in the top byte.
#[inline(always)]
fn bytes<L: Lanes>(o: &mut L, x: L::V, by: W) -> W {
    let x = o.fma(x, L::v(by), L::dup(HALF));
    L::w(x).map(|x| to_uint(x, 24))
}

/// A colour's four bytes with how bright it is in the last, and its own last byte.
#[inline(always)]
pub fn colour<L: Lanes>(o: &mut L, c: W) -> (u32, u32) {
    let v = L::v(c);
    let strength = bytes(o, v, [FULL; 4])[3] >> 24;
    let more = |a: L::V, b: L::V| L::sel(L::gt_spu(a, b), a, b);
    let most = more(splat::<0, L>(v), splat::<1, L>(v));
    let most = more(most, splat::<2, L>(v));
    let most = more(L::dup(ONE), most);
    let most = L::sel(L::gt_spu(most, L::dup(FOUR)), L::dup(FOUR), most);
    let part = L::w(o.fm(v, L::recip(most)));
    let part = L::v([part[0], part[1], part[2], L::w(most)[0]]);
    let b = bytes(o, part, BRIGHT).map(|x| x >> 24);
    (b[0] << 24 | b[1] << 16 | b[2] << 8 | b[3], strength)
}

/// `v` by `by`, and `add`.
#[inline(always)]
fn along<L: Lanes>(o: &mut L, v: W, by: u32, add: W) -> W {
    words::<L>(o.fma(L::v(v), L::dup(by), L::v(add)))
}

#[inline(always)]
fn from_middle<L: Lanes>(o: &mut L, at: W, drift: W, middle: W) -> W {
    let at = o.fa(L::v(at), L::v(drift));
    words::<L>(o.fs(at, L::v(middle)))
}

#[inline(always)]
fn varied<L: Lanes>(o: &mut L, part: W, x: W, random: W) -> W {
    words::<L>(vary(o, L::v(part), L::v(x), L::v(random)))
}

#[inline(always)]
fn product<L: Lanes>(o: &mut L, [a, b, c]: [W; 3]) -> W {
    let ab = o.fm(L::v(a), L::v(b));
    words::<L>(o.fm(ab, L::v(c)))
}

#[inline(always)]
fn light_bytes<L: Lanes>(o: &mut L, x: W) -> W {
    bytes(o, L::v(x), [FULL; 4])
}

/// Four angles, up to a whole turn.
#[inline(always)]
fn angle<L: Lanes>(o: &mut L, part: W) -> W {
    let x = words::<L>(o.fm(L::v(part), L::dup(TURN)));
    x.map(|x| if x > LEAST { x } else { LEAST })
}

/// The module that places the emitter's particles, if it's the one that is loaded.
fn placing(ls: &Ls) -> Option<u32> {
    let settings = ls.w(FRAME);
    let more = ls.w(settings.wrapping_add(0x150));
    let which = ls.w(place::LOADED);
    let wanted = ls.w(more.wrapping_add(0x60));
    (which == wanted).then(|| place::NUMBERED.get(which as usize).copied())?
}

/// At 3C: eight places and ways to face for particles of `sizes`, to the two addresses `to`. The
/// job's own does nothing either when the module isn't the loaded one.
pub fn places(ls: &mut Ls, f: Fpu, sizes: [W; 2], to: [u32; 2]) {
    let placed = placing(ls).and_then(|m| place::eight_at(ls, f, m, [EMITTER, ROOM], sizes));
    if let Some((at, way)) = placed {
        set_rows(ls, to[0], &at);
        set_rows(ls, to[1], &way);
    }
}

/// Writes the batch's new particles; false, with nothing changed, if the module that places them
/// isn't one of [`place::NUMBERED`] or isn't loaded.
pub fn spawn(ls: &mut Ls, f: Fpu) -> bool {
    let Some(module) = placing(ls) else {
        return false;
    };
    let settings = ls.w(FRAME);
    let more = ls.w(settings.wrapping_add(0x150));
    let q = |ls: &Ls, by: u32| ls.q(settings.wrapping_add(by)).0;
    let state = ls.w(FRAME + 4);
    let pace = [
        ls.q(state.wrapping_add(0xD0)).0,
        ls.q(more.wrapping_add(0xA0)).0,
        ls.q(PACE).0,
    ];
    let pace = run!(f, |o| product(o, pace));
    let turns = q(ls, 0x4D0);
    let kind = ls.w(settings.wrapping_add(0x200)) & 0xFFFF;
    // What starts at one of two numbers by the life's bits: both, and the bits.
    let either = [0x220, 0x2A0, 0x320, 0x3E0, 0x460].map(|by| [q(ls, by), q(ls, by + 0x10)]);
    let batch = ls.w(BATCH);
    let mut left = ls.w(batch);
    let mut to = ls.w(batch.wrapping_add(0x30));
    let mut places = ls.w(batch.wrapping_add(0x40));
    let middle = ls.q(MIDDLE).0;
    let mut rising = [
        AGE,
        DRIFT,
        SIZE,
        LIFE,
        LIFE_VARIES,
        SPEED,
        SPEED_VARIES,
        WEIGHT,
        COLOUR,
        LIGHT,
    ]
    .map(|at| Rising::new(ls, at));
    let [
        age,
        drift,
        size,
        life,
        life_varies,
        speed,
        speed_varies,
        weight,
        tint,
        light,
    ] = &mut rising;
    while left != 0 {
        let n = left.min(8);
        left -= n;
        let set = |ls: &mut Ls, by: u32, x: W| ls.set_q(to.wrapping_add(by), Q(x));

        let (first, second) = (next_bits(ls), next_bits(ls));
        let flags = eight(|i| {
            let (a, b) = (nth(first, i), nth(second, i));
            let turn = nth(turns, i);
            let up = kind & 1 | (kind & a & 2) >> 1;
            let across = kind & 16 | (kind & a & 32) >> 1;
            let round = turn & 1 | (turn & b & 2) >> 1;
            u32::from(i < n) << 6 | up << 7 | across << 4 | round << 9
        });
        set(ls, 0, flags);

        let halves = weight.two(f).map(|x| x.map(|x| x.wrapping_add(0x1000)));
        set(ls, 0x30, cut_halves(halves[0], halves[1]));
        let ages = lows(age.two(f).map(|x| x.map(|x| to_uint(x, 8))));
        let (lives, vary_by) = (life.two(f), life_varies.two(f));
        let lives = [0, 1].map(|i| {
            let random = next_signed(ls);
            run!(f, |o| varied(o, vary_by[i], lives[i], random)).map(|x| to_uint(x, 8))
        });
        let lives = lows(lives);
        set(ls, 0x10, lives);
        let still = eight(|i| nth(lives, i).saturating_sub(nth(ages, i)));
        set(ls, 0x20, still);
        let angles = [(); 2].map(|()| {
            let part = next_unit(ls);
            run!(f, |o| angle(o, part))
        });

        let mut colours = [[0; 4]; 2];
        let mut strengths = [0; 8];
        for (i, strength) in strengths.iter_mut().enumerate() {
            let c = tint.next(f);
            (colours[i / 4][i % 4], *strength) = run!(f, |o| colour(o, c));
        }
        set(ls, 0x50, colours[0]);
        set(ls, 0x60, colours[1]);
        let lights = light.two(f).map(|x| run!(f, |o| light_bytes(o, x)));
        let look = eight(|i| {
            let i = i as usize;
            strengths[i] << 8 | lights[i / 4][i % 4] >> 24
        });
        set(ls, 0x40, look);
        for (i, [a, b]) in (0..).zip(either) {
            set(ls, 0x70 + 16 * i, sel(b, a, lives));
        }
        for i in 0..3 {
            let random = next_bits(ls);
            set(ls, 0xC0 + 16 * i, random);
        }
        let (speeds, vary_by) = (speed.two(f), speed_varies.two(f));
        let speeds = [0, 1].map(|i| {
            let random = next_signed(ls);
            run!(f, |o| varied(o, vary_by[i], speeds[i], random))
        });

        let sizes = size.two(f);
        let Some((mut at, mut way)) = place::eight_at(ls, f, module, [EMITTER, ROOM], sizes) else {
            return false;
        };
        for i in 0..8 {
            let (four, one) = (i / 4, i % 4);
            let drift = drift.next(f);
            at[i] = run!(f, |o| from_middle(o, at[i], drift, middle));
            at[i][3] = angles[four][one];
            way[i] = run!(f, |o| along(o, way[i], speeds[four][one], pace));
        }
        let round = |x: W| x.map(|x| x.wrapping_add(0x1000));
        for (i, two) in (0..).zip(at.as_chunks::<2>().0) {
            let q = cut_halves(round(two[0]), round(two[1]));
            ls.set_q(places.wrapping_add(16 * i), Q(q));
        }
        pack_vectors(ls, to.wrapping_add(0xF0), &way);
        to = to.wrapping_add(RECORD);
        places = places.wrapping_add(PLACES);
    }
    true
}
