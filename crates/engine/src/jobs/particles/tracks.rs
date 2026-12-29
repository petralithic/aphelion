//! How a particle changes with its age: tracks of keys, each a range to pick a value in, and the
//! other small functions of the parent's second table (0x1E2B0), which the updating and spawning
//! modules are handed.
//!
//! These work on eight particles at a time, a halfword each. Ages and shares run from 0 to
//! 0xFFFF.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::bounds::{cover, cover_lines, grow};
use super::commands::{QUEUE_LINE, QUEUE_TAG, QUEUE_TAG_MASK, SHARED};
use super::flight::fly;
use super::frame::frame;
use super::pack::halves;
use super::parent::{lower, next_bits, next_signed, splat, step, turn, vary, words};
use super::spawn::{places, spawn};
use crate::jobs::fields::{LockMfc, from_int, from_uint, line_get, line_put, to_int, to_uint};
use crate::jobs::lanes::{Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::{Regs, W};

/// The table of these functions in the job's local store.
pub const TABLE: u32 = 0x1_E2B0;
/// The job's frame and, in the second word, its counters.
pub const FRAME: u32 = 0x2_1630;
/// Where each key's colours are in their tables, eight halfwords a key.
pub const PLACES: u32 = 0x1_F790;
const PI: u32 = 0x4049_0FDA;

/// `f` of each pair of halfwords.
pub fn pairs(a: W, b: W, f: impl Fn(u32, u32) -> u32) -> W {
    [0, 1, 2, 3].map(|i| {
        let high = f(a[i] >> 16, b[i] >> 16);
        high << 16 | f(a[i] & 0xFFFF, b[i] & 0xFFFF) & 0xFFFF
    })
}

/// `f` of each halfword.
pub fn each(a: W, f: impl Fn(u32) -> u32) -> W {
    pairs(a, a, |x, _| f(x))
}

fn add(a: W, b: W) -> W {
    pairs(a, b, u32::wrapping_add)
}

const fn all(yes: bool) -> u32 {
    if yes { 0xFFFF } else { 0 }
}

/// `yes` where `mask` has bits, else `no`.
pub fn sel(mask: W, yes: W, no: W) -> W {
    [0, 1, 2, 3].map(|i| yes[i] & mask[i] | no[i] & !mask[i])
}

/// The high half of the product of two halfwords, the first one more than given.
const fn share(range: u32, part: u32) -> u32 {
    ((range.wrapping_add(1) & 0xFFFF) * part) >> 16
}

/// The four halfwords at `half` of `x` as numbers from 0 to 1.
fn parts(x: W, half: usize) -> W {
    let [a, b] = [x[half], x[half + 1]];
    [a >> 16, a & 0xFFFF, b >> 16, b & 0xFFFF].map(|x| lower(from_uint(x), 16))
}

/// `part` of `whole`, as a share.
fn ratio(f: Fpu, part: W, whole: W) -> W {
    let some = |shift: u32| {
        let [part, whole] = [part, whole].map(|x| x.map(|x| x >> shift & 0xFFFF));
        let (part, whole) = (part.map(|x| from_uint(x * 0xFFFF)), whole.map(from_uint));
        run!(f, |o| divided(o, part, whole)).map(|x| to_uint(x, 16) >> 16)
    };
    let (high, low) = (some(16), some(0));
    [0, 1, 2, 3].map(|i| high[i] << 16 | low[i])
}

#[inline(always)]
fn divided<L: Lanes>(o: &mut L, part: W, whole: W) -> W {
    words::<L>(o.fm(L::recip(L::v(whole)), L::v(part)))
}

/// A track: the function that finds the keys at an age, how many there are, and where their
/// times, kinds, low and high values are (or, for one key, some of those themselves).
pub struct Track {
    pub sampler: u32,
    pub count: W,
    pub keys: u32,
    pub values: [W; 3],
}

/// The keys before or after an age: their time, how to pick a value, and between what.
#[derive(Clone, Copy)]
struct Key {
    time: W,
    kind: W,
    low: W,
    high: W,
}

/// The halfword that counts where a track is the emitter's and not a particle's.
pub const ONE_FOR_ALL: u32 = 1;

/// The functions that find keys.
pub const SAMPLERS: [u32; 3] = [0xBFF0, 0xC028, 0xC068];

impl Track {
    /// The last key at or before `age` and the first after it. Before the first key there is
    /// none, or where `round` is set the last one, for a track that starts over.
    fn at(&self, ls: &Ls, age: W, round: W) -> [Key; 2] {
        let [kind, low, high] = self.values;
        let time = round.map(|x| x.wrapping_sub(1));
        let key = |time, [kind, low, high]: [W; 3]| Key {
            time,
            kind,
            low,
            high,
        };
        let there = |at: W| ls.q(at[0]).0;
        let only = match self.sampler {
            0xBFF0 => [kind, low, high],
            0xC028 => [kind, there(low), there(high)],
            _ => return self.search(ls, age, round, time),
        };
        [key(time, only), key([!0; 4], only)]
    }

    fn search(&self, ls: &Ls, age: W, round: W, time: W) -> [Key; 2] {
        let last = i32::from(self.count[0].wrapping_sub(1) as i16).cast_unsigned() << 4;
        let q = |i: usize, by: u32| ls.q(self.values[i][0].wrapping_add(by)).0;
        let ends = [0, 1, 2].map(|i| (q(i, 0), q(i, last)));
        let [kind, low, high] = ends.map(|(a, b)| sel(round, b, a));
        let mut before = Key {
            time,
            kind,
            low,
            high,
        };
        let mut after = Key {
            time: [!0; 4],
            kind: ends[0].1,
            low: ends[1].1,
            high: ends[2].1,
        };
        let mut wanted = [!0; 4];
        let mut by = 16;
        while self.keys.wrapping_add(by) <= self.keys.wrapping_add(last) {
            let time = ls.q(self.keys.wrapping_add(by)).0;
            let here = Key {
                time,
                kind: q(0, by),
                low: q(1, by),
                high: q(2, by),
            };
            let later = pairs(time, age, |k, a| all(k > a));
            let first = pairs(later, wanted, |a, b| a & b);
            wanted = pairs(wanted, first, |a, b| a & !b);
            before = before.or(here, later.map(|x| !x));
            after = after.or(here, first);
            by += 16;
        }
        [before, after]
    }
}

impl Key {
    /// `other` where `mask` has bits.
    fn or(self, other: Self, mask: W) -> Self {
        Self {
            time: sel(mask, other.time, self.time),
            kind: sel(mask, other.kind, self.kind),
            low: sel(mask, other.low, self.low),
            high: sel(mask, other.high, self.high),
        }
    }
}

/// What a particle's track gives: the keys round its age, how far it is from one to the other,
/// and where in each key's range its own value is.
pub struct Sample {
    keys: [Key; 2],
    between: W,
    picks: [W; 2],
}

/// Samples `track` for particles with `left` of their `life`. `seed` tells the tracks of a
/// particle apart.
pub fn sample(ls: &mut Ls, f: Fpu, track: &Track, left: W, life: W, seed: W, round: W) -> Sample {
    let gone = pairs(life, left, u32::wrapping_sub);
    let age = ratio(f, gone, life);
    let keys = track.at(ls, age, each(round, |x| all(x != 0)));
    let [before, after] = keys;
    let start = each(before.time, |t| if t == 0xFFFF { 0 } else { t });
    let between = ratio(
        f,
        pairs(age, start, u32::wrapping_sub),
        pairs(after.time, start, u32::wrapping_sub),
    );

    // A value is the particle's own, the same each time, or a new one every time.
    let counter = ls.w(ls.w(FRAME + 4).wrapping_add(0x280));
    let own = track.count[0].wrapping_add(counter) & 0xFFFF;
    let own = add(add([own << 16 | own; 4], life), seed);
    let new = [next_bits(ls), next_bits(ls)];
    let pick = |key: Key, new: W| {
        let own = step(add(key.time, own));
        let pick = sel(each(key.kind, |k| all(k & 0x80 != 0)), new, own);
        pairs(key.kind, pick, |kind, x| match kind & 0x7F {
            0 => 0,
            1 => all(x & 4 != 0),
            _ => x,
        })
    };
    Sample {
        keys,
        between,
        picks: [pick(before, new[0]), pick(after, new[1])],
    }
}

/// At 14: whole numbers, signed where `signed` is set.
pub fn whole(s: &Sample, signed: W) -> W {
    let value = |i: usize| {
        let Key { low, high, .. } = s.keys[i];
        let range = pairs(high, low, u32::wrapping_sub);
        add(pairs(range, s.picks[i], share), low)
    };
    let (a, b) = (value(0), value(1));
    let down = sel(
        signed,
        pairs(a, b, |a, b| all(a as i16 > b as i16)),
        pairs(a, b, |a, b| all(a > b)),
    );
    let (least, most) = (sel(down, b, a), sel(down, a, b));
    let part = sel(down, s.between.map(|x| !x), s.between);
    let range = pairs(most, least, u32::wrapping_sub);
    add(pairs(range, part, share), least)
}

/// From `from[0]` to `from[1]` by `part`.
#[inline(always)]
fn mix<L: Lanes>(o: &mut L, [a, b]: [L::V; 2], part: L::V) -> L::V {
    let range = o.fs(b, a);
    o.fma(part, range, a)
}

/// Each key's value by its pick, and between those.
#[inline(always)]
fn blend<L: Lanes>(o: &mut L, ranges: [[W; 2]; 2], picks: [W; 2], between: W) -> W {
    let a = mix(o, ranges[0].map(L::v), L::v(picks[0]));
    let b = mix(o, ranges[1].map(L::v), L::v(picks[1]));
    words::<L>(mix(o, [a, b], L::v(between)))
}

/// At 18: numbers, from 16-bit floats.
pub fn numbers(s: &Sample, f: Fpu) -> [W; 2] {
    let ranges = s.keys.map(|k| [halves(k.low), halves(k.high)]);
    [0, 1].map(|half| {
        let ranges = ranges.map(|r| r.map(|r| r[half]));
        let [a, b, t] = [s.picks[0], s.picks[1], s.between].map(|x| parts(x, 2 * half));
        run!(f, |o| blend(o, ranges, [a, b], t))
    })
}

const fn halfword(x: W, i: u32) -> u32 {
    x[(i >> 1 & 3) as usize] >> (16 * (!i & 1)) & 0xFFFF
}

/// A particle's colour, from the tables of low and high ones at `tables`. Kind 4 picks each of
/// red, green and blue on its own.
pub fn colour(ls: &Ls, f: Fpu, s: &Sample, tables: [u32; 2], lane: u32) -> W {
    let range = |i: usize| {
        let places = [s.keys[i].low, s.keys[i].high];
        [0, 1].map(|j| {
            let place = halfword(places[j], lane);
            ls.q(tables[j].wrapping_add(place)).0
        })
    };
    let picks = [0, 1].map(|i| {
        let x = halfword(s.picks[i], lane);
        let picks = if halfword(s.keys[i].kind, lane) & 0x7F == 4 {
            let y = (x + 1).wrapping_mul(0xB97D) & 0xFFFF;
            [x, y, (y + 1).wrapping_mul(0xB97D) & 0xFFFF, 0]
        } else {
            [x; 4]
        };
        picks.map(|x| lower(from_uint(x), 16))
    });
    let ranges = [range(0), range(1)];
    let between = [lower(from_uint(halfword(s.between, lane)), 16); 4];
    run!(f, |o| blend(o, ranges, picks, between))
}

/// At 1C: the colours of `n` particles, or for none one that belongs to them all.
fn colours(ls: &mut Ls, f: Fpu, s: &Sample, tables: [u32; 2], n: u32, to: u32) {
    if n == 0 {
        let q = colour(ls, f, s, tables, ONE_FOR_ALL);
        ls.set_q(to, Q(q));
    }
    for i in 0..n {
        let q = colour(ls, f, s, tables, i);
        ls.set_q(to.wrapping_add(16 * i), Q(q));
    }
}

/// An angle brought to within half a turn.
#[inline(always)]
fn wrapped<L: Lanes>(o: &mut L, x: L::V) -> W {
    let x = L::w(x);
    let size = L::v(x.map(|x| x & !SIGN));
    let halves = L::w(o.fm(size, L::dup(0x3EA2_F983)));
    let turns = halves.map(|h| from_int(to_int(h, 0).wrapping_add(1) & !1));
    let left = words::<L>(o.fnms(L::v(turns), L::dup(PI), size));
    [0, 1, 2, 3].map(|i| left[i] ^ x[i] & SIGN)
}

/// Speeds of turning, 128 to one, the other way where `back` has the sign's bit.
pub fn turning(speed: W, back: W) -> W {
    [0, 1, 2, 3].map(|i| lower(from_int(speed[i] as i16 as u32), 7) ^ back[i])
}

/// `angle` after turning by `speed` for `time`, or where `set` just `speed`.
#[inline(always)]
pub fn turned<L: Lanes>(o: &mut L, angle: W, speed: W, time: W, set: W) -> W {
    let moved = L::w(o.fma(L::v(time), L::v(speed), L::v(angle)));
    wrapped(o, L::v(sel(set, speed, moved)))
}

/// At 24: up to four colours as bytes, and what to multiply them by: the most any of them has of
/// red, green or blue, 1 to 4.
pub fn bright(f: Fpu, colours: &[W]) -> (u32, W) {
    #[inline(always)]
    fn more<L: Lanes>(_: &mut L, most: W, x: W) -> W {
        let max = |a: L::V, b: L::V| L::sel(L::gt_spu(a, b), a, b);
        let x = L::v(x);
        let x3 = max(max(splat::<0, L>(x), splat::<1, L>(x)), splat::<2, L>(x));
        let x3 = max(L::dup(ONE), x3);
        let four = L::dup(4f32.to_bits());
        let x3 = L::sel(L::gt_spu(x3, four), four, x3);
        L::w(max(x3, L::v(most)))
    }
    #[inline(always)]
    fn scale<L: Lanes>(o: &mut L, most: W) -> [W; 2] {
        let most = L::v(most);
        let by = o.fma(most, L::dup(63.75f32.to_bits()), L::dup(0.5f32.to_bits()));
        [L::w(by), L::w(L::recip(most))]
    }
    #[inline(always)]
    fn bytes<L: Lanes>(o: &mut L, x: W, by: W) -> W {
        let x = o.fm(L::v(x), L::v(by));
        L::w(o.fma(x, L::dup(255.5f32.to_bits()), L::dup(0.5f32.to_bits())))
    }
    let mut most = [0; 4];
    for &x in colours {
        most = run!(f, |o| more(o, most, x));
    }
    let [by, small] = run!(f, |o| scale(o, most));
    let mut out = [0; 4];
    for &x in colours.iter().rev() {
        let x = run!(f, |o| bytes(o, x, [small[0], small[0], small[0], ONE]));
        let word = u32::from_be_bytes(x.map(|x| (to_uint(x, 24) >> 24) as u8));
        out = [word, out[0], out[1], out[2]];
    }
    (to_uint(by[0], 0), out)
}

/// At 4C: a particle's colour `x` multiplied by `by`, a byte each, its red, green and blue by its
/// strength.
pub fn tinted(f: Fpu, x: W, by: u32) -> W {
    #[inline(always)]
    fn by_one<L: Lanes>(o: &mut L, x: W, by: W) -> W {
        let by = L::w(o.fm(
            L::v(by),
            L::v([0x3B80_8080, 0x3B80_8080, 0x3B80_8080, 0x3C80_8080]),
        ));
        let by = o.fm(L::v(by), L::v([by[3], by[3], by[3], ONE]));
        words::<L>(o.fm(L::v(x), by))
    }
    let by = by.to_be_bytes().map(|b| from_uint(u32::from(b)));
    run!(f, |o| by_one(o, x, by))
}

/// At 48: eight particles' angles after turning for `time`, or where `set` just their speeds;
/// `flags` have which way each one turns.
pub fn turned_all(f: Fpu, angles: [W; 2], speeds: W, flags: W, set: W, time: W) -> [W; 2] {
    [0, 1].map(|i| {
        let back = parts16(flags, 2 * i).map(|x| (x & 0x200) << 22);
        let (angle, speed) = (angles[i], turning(parts16(speeds, 2 * i), back));
        let x = run!(f, |o| turned(o, angle, speed, time, set));
        x.map(|x| if x & !SIGN > LEAST { x } else { LEAST })
    })
}

/// The emitter being updated, of those at `MATRICES`, 64 bytes each, and `SCALES`.
pub const EMITTER_AT: u32 = 0x2_0120;
pub const MATRICES: u32 = 0x1_FBD0;
pub const SCALES: u32 = 0x1_FD10;
/// Where its new particles start, how that's found, and a place set for it.
const PLACE: u32 = 0x2_0C90;
const PLACE_FLAGS: u32 = 0x2_0E40;
const SET_PLACE: u32 = 0x2_1360;

/// `v` by the matrix `m`, and 1.
#[inline(always)]
fn moved<L: Lanes>(o: &mut L, v: L::V, [x, y, z, at]: [W; 4]) -> L::V {
    let v = turn(o, v, [L::v(x), L::v(y), L::v(z)]);
    o.fa(v, L::v(at))
}

pub fn matrix(ls: &Ls, at: u32) -> [W; 4] {
    [0, 16, 32, 48].map(|i| ls.q(at.wrapping_add(i)).0)
}

/// At 04: `v` of the emitter's own size and turn, in the world; from the start of its new
/// particles if `there`.
pub fn start(ls: &Ls, f: Fpu, v: W, there: bool) -> W {
    #[inline(always)]
    fn go<L: Lanes>(o: &mut L, v: W, scale: W, m: [W; 4], place: W, there: bool) -> W {
        let v = o.fm(L::v(v), L::v(scale));
        let p = moved(o, v, m);
        let more = o.fs(L::v(place), L::v(m[3]));
        let more = o.fa(p, more);
        words::<L>(if there { more } else { p })
    }
    let which = ls.w(EMITTER_AT);
    let scale = ls.q(SCALES.wrapping_add(which << 4)).0;
    let m = matrix(ls, MATRICES.wrapping_add(which << 6));
    let place = ls.q(PLACE).0;
    let [x, y, z, _] = run!(f, |o| go(o, v, scale, m, place, there));
    [x, y, z, ONE]
}

/// At 50: finds where the emitter's new particles start: at a random place in the box at `at`,
/// moved as the emitter is, or by the matrix `m` and `scale`.
pub fn place(ls: &mut Ls, f: Fpu, at: u32, m: [W; 4], scale: W) {
    #[inline(always)]
    fn go<L: Lanes>(o: &mut L, [x, part, random]: [W; 3], scale: W, m: Result<[W; 4], W>) -> W {
        let v = vary(o, L::v(part), L::v(x), L::v(random));
        let p = match m {
            Ok(m) => {
                let v = o.fm(v, L::v(scale));
                moved(o, v, m)
            }
            Err(at) => o.fma(v, L::v(scale), L::v(at)),
        };
        words::<L>(p)
    }
    let flags = ls.w(PLACE_FLAGS);
    if flags & 512 != 0 {
        ls.set_q(PLACE, ls.q(SET_PLACE));
        return;
    }
    let random = next_signed(ls);
    let v = [ls.q(at).0, ls.q(at.wrapping_add(16)).0, random];
    let which = ls.w(EMITTER_AT);
    let (scale, m) = if flags & 1024 == 0 {
        let at = ls.q(MATRICES.wrapping_add(48).wrapping_add(which << 6)).0;
        (ls.q(SCALES.wrapping_add(which << 4)).0, Err(at))
    } else {
        (scale, Ok(m))
    };
    let p = run!(f, |o| go(o, v, scale, m));
    ls.set_q(PLACE, Q(p));
}

/// At 00: what is left after `time` of what fades at `rate`: e to the minus their product.
#[inline(always)]
pub fn faded<L: Lanes>(o: &mut L, rate: W, time: W) -> u32 {
    let x = L::w(o.fm(L::v([rate[0]; 4]), L::v([time[0]; 4])))[0] ^ SIGN;
    // Compared as the SPU does, whose largest numbers aren't an ordinary float's.
    if x.cast_signed() > 0x42B0_0F33 {
        return 0x7EFF_FFFF;
    }
    if x > 0xC2CE_8ECF {
        return 0;
    }
    // e^x is 2^n e^r, r up to half of ln 2 either way.
    let x = L::dup(x);
    let half = L::dup(0.5f32.to_bits());
    let n = o.fma(x, L::dup(0x3FB8_AA3B), half);
    let n = L::w(o.fa(n, L::dup(0x4B40_0000)))[0].wrapping_sub(0x4B40_0000);
    let whole = L::dup(from_int(n));
    let r = o.fma(whole, L::dup(0xBF31_8000), x);
    let r = o.fma(whole, L::dup(0x395E_8083), r);
    let mut p = L::dup(0x3950_6967);
    for term in [0x3AB7_43CE, 0x3C08_8907, 0x3D2A_A9C0, 0x3E2A_AAA9] {
        p = o.fma(r, p, L::dup(term));
    }
    let p = o.fma(r, p, half);
    let r2 = o.fm(r, r);
    let p = o.fma(r2, p, r);
    let p = L::w(o.fa(p, L::dup(ONE)))[0];
    let e = (p >> 23).wrapping_add(n).cast_signed();
    if e > 0 {
        p & 0x7F_FFFF | e.cast_unsigned() << 23
    } else {
        0
    }
}

/// A record of a light, 128 bytes, and what goes in it.
const LIGHT: u32 = 0x2_0700;
const LIGHT_KINDS: u32 = 0x2_11F0;
/// The most lights in a frame.
const LIGHTS: u32 = 16;

/// `at` as far from the eye as the view being drawn has it, when views differ (0xCE98).
fn seen(ls: &Ls, f: Fpu, at: W) -> W {
    #[inline(always)]
    fn go<L: Lanes>(o: &mut L, at: W, eye: W, by: u32) -> W {
        let far = o.fs(L::v(at), L::v(eye));
        words::<L>(o.fma(far, L::dup(by), L::v(eye)))
    }
    let views = ls.w(0x2_12B0);
    let view = 31u32.wrapping_sub((!views & 15).leading_zeros());
    if views & 0x1_0000 == 0 || ls.w(0x2_0CA0) <= view {
        return at;
    }
    let shared = ls.w(SHARED);
    let eye = ls.q(shared.wrapping_add(view << 8).wrapping_add(0x140)).0;
    let by = shared.wrapping_add(view.wrapping_mul(176));
    let by = ls.w(by.wrapping_add(1320));
    run!(f, |o| go(o, at, eye, by))
}

/// Whether `a` is more than `b`, as the SPU compares.
#[inline(always)]
fn above<L: Lanes>(_: &mut L, a: u32, b: u32) -> bool {
    L::w(L::gt_spu(L::dup(a), L::dup(b)))[0] != 0
}

/// The kind of a light that shines one way (at 2C).
pub fn cone_kind(ls: &Ls) -> u32 {
    let kind = ls.w(ls.w(FRAME).wrapping_add(0x1A0)) & ls.w(LIGHT_KINDS);
    kind & 0xFFFF_0000 | 0xFF00
}

/// At 28 and 2C: adds a light at `at` to the frame's, if there's room.
pub fn light(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, at: W, more: [W; 3], id: u32, kind: u32) {
    let shared = ls.w(SHARED);
    let slot = loop {
        let line = ls.w(shared.wrapping_add(3960));
        line_get(ls, mfc, line, QUEUE_LINE);
        let slot = ls.w(QUEUE_LINE);
        if slot >= LIGHTS {
            return;
        }
        ls.set_w(QUEUE_LINE, slot + 1);
        if line_put(ls, mfc, line, QUEUE_LINE) {
            break slot;
        }
    };
    let at = seen(ls, f, at);
    mfc.wait_all(ls.w(QUEUE_TAG_MASK));
    let [a, b, c] = more;
    for (i, q) in (1..).zip([at, a, b, c]) {
        ls.set_q(LIGHT + 16 * i, Q(q));
    }
    let settings = ls.w(FRAME);
    let look = ls.w(ls.w(settings.wrapping_add(0x60)).wrapping_add(0x50));
    let most = ls.w(0x2_0ED0);
    let less = run!(f, |o| above(o, most, look));
    let since = ls.w(ls.w(FRAME + 4).wrapping_add(0x100));
    let block = since.wrapping_sub(ls.w(0x1_F580)) >> 4;
    let header = [
        if less { look } else { most },
        ls.w(0x2_12C0),
        block << 16 | id & 0xFFFF,
        !ls.w(0x2_0BB0) & 0xFF | kind,
    ];
    ls.set_q(LIGHT, Q(header));
    let to = ls.w(shared.wrapping_add(3964)).wrapping_add(slot << 7);
    mfc.dma(ls, LIGHT, to, 128, ls.w(QUEUE_TAG), cmd::PUT);
}

/// At 34: an emitter's own tracks at its age: how many particles, how
/// fast and how spread out they start (each with how much that varies), the box they start in,
/// and its colour's strength.
pub fn emit(ls: &mut Ls, f: Fpu, flags: W) -> [W; 8] {
    #[inline(always)]
    fn times<L: Lanes>(o: &mut L, x: W, y: W) -> W {
        L::w(o.fm(L::v(x), L::v(y)))
    }
    let settings = ls.w(ls.w(FRAME).wrapping_add(0x150));
    let state = ls.w(ls.w(FRAME + 4).wrapping_add(0x120));
    // Where a track has its sampler, times, low and high values differs. Its age and its random
    // numbers are the `i`th of the state's.
    let q = |ls: &Ls, by: u32| ls.q(settings.wrapping_add(by)).0;
    let one = |ls: &mut Ls, at: u32, [sampler, keys, low, high]: [u32; 4], i: u32, flag: u32| {
        let q = |by: u32| q(ls, at + by);
        let [low, high] = if at == 0x600 {
            [[PLACES; 4]; 2]
        } else {
            [q(low), q(high)]
        };
        let track = Track {
            sampler: q(sampler)[0],
            count: q(0x20),
            keys: q(keys)[0],
            values: [q(keys - 0x10), low, high],
        };
        let life = q(0);
        let own = |by: u32| ls.q(state.wrapping_add(by + 16 * i)).0;
        let (left, seed) = (own(0x60), own(0xE0));
        let round = flags.map(|x| x & (flag << 16 | flag));
        sample(ls, f, &track, left, life, seed, round)
    };
    let number = |s: &Sample| from_uint(whole(s, [0; 4])[0] & 0xFFFF);
    let short = [0x70, 0x60, 0x30, 0x40];
    let pair = [0x90, 0x60, 0x30, 0x40];
    let vary = [0x90, 0x60, 0x70, 0x70];
    let first = [
        (0x3C0, short, 2, 0x200, 8),
        (0x290, pair, 0, 0x80, 6),
        (0x290, vary, 0, 0x80, 14),
        (0x330, [0x80, 0x60, 0x30, 0x40], 1, 0x100, 7),
        (0x330, [0x80, 0x60, 0x70, 0x70], 1, 0x100, 14),
    ];
    let [many, fast, faster, wide, wider] = first.map(|(at, places, i, flag, by)| {
        let s = one(ls, at, places, i, flag);
        [lower(number(&s), by); 4]
    });
    let s = one(ls, 0x580, short, 5, 0x1000);
    let [size, _] = numbers(&s, f);
    let tables = [0x630, 0x640].map(|by| q(ls, by)[0]);
    let s = one(ls, 0x600, short, 6, 0x2000);
    let more = colour(ls, f, &s, tables, ONE_FOR_ALL);
    let s = one(ls, 0x440, short, 3, 0x400);
    let strength = [number(&s); 4];
    let [.., w] = run!(f, |o| times(o, [0x3B80_8080; 4], strength));
    let colour = [more[0], more[1], more[2], w];
    let s = one(ls, 0x4C0, [0xB0, 0x60, 0x30, 0x40], 4, 0x800);
    let strength = [number(&s); 4];
    let last = run!(f, |o| times(o, [0x3B80_8080; 4], strength));
    [many, fast, faster, wide, wider, [size[1]; 4], colour, last]
}

/// At 10: takes apart the emitter's `which`th block of four turns and four numbers.
pub fn unpack(ls: &mut Ls, emitter: u32, which: u32) {
    let from = i32::from(which as i16).cast_unsigned() << 4;
    let q = ls.q(ls.w(emitter.wrapping_add(0x190)).wrapping_add(from)).0;
    let turns = [q[0] >> 16, q[0], q[1] >> 16, q[3]].map(|x| x as i16 as u32);
    let mut set = |at: u32, x: W| ls.set_q(emitter.wrapping_add(at), Q(x));
    let [_, b, c, d] = turns;
    set(0x1A0, turns);
    set(0x1B0, [b, c, d, 0]);
    set(0x1C0, [c, d, 0, 0]);
    set(0x1D0, [d, 0, 0, 0]);
    set(0x1E0, [lower(from_uint(q[1] & 0xFFFF), 16), 0, 0, 0]);
    set(0x1F0, [q[2], q[3], 0, 0]);
    set(0x200, [q[3] >> 24, 0, 0, 0]);
    set(0x210, [q[3] >> 16 & 0xFF, 0, 0, 0]);
}

/// The function at `offset` of the table, called as the SPU code would; false, with nothing
/// changed, if it isn't one of these.
pub fn call(ls: &mut Ls, mfc: &mut dyn LockMfc, r: &mut Regs, f: Fpu, offset: u32) -> bool {
    // A track's arguments start at `i`, its values the three after its keys.
    let track = |r: &Regs, i: usize| Track {
        sampler: r[i][0],
        count: r[i + 1],
        keys: r[i + 2][0],
        values: [r[i + 3], r[i + 4], r[i + 5]],
    };
    let both = |a: W, b: W| [0, 1, 2, 3].map(|i| a[i] & b[i]);
    let known = |x: u32| SAMPLERS.contains(&(x & 0x3_FFFC));
    match offset {
        0x00 => {
            let (rate, time) = (r[3], r[4]);
            r[3] = [run!(f, |o| faded(o, rate, time)); 4];
        }
        0x04 => r[3] = start(ls, f, r[3], r[4][0] != 0),
        0x08 => {
            let back = r[3].map(|x| (x & 0x10_0000) << 11);
            let speed = turning([r[4][0]; 4], back);
            let set = r[5].map(|x| if x & 4 == 0 { 0 } else { !0 });
            let (angle, time) = (r[6], r[7]);
            r[3] = run!(f, |o| turned(o, angle, speed, time, set));
        }
        0x0C => fly(ls, f, [3, 4, 5, 6, 7].map(|i| r[i][0]), r[8]),
        0x10 => unpack(ls, r[3][0], r[4][0]),
        0x14 if known(r[6][0]) => {
            let s = sample(ls, f, &track(r, 6), r[4], r[5], r[12], both(r[13], r[14]));
            ls.set_q(r[15][0], Q(whole(&s, r[3])));
        }
        0x18 if known(r[5][0]) => {
            let s = sample(ls, f, &track(r, 5), r[3], r[4], r[11], both(r[12], r[13]));
            let [a, b] = numbers(&s, f);
            ls.set_q(r[14][0], Q(a));
            ls.set_q(r[15][0], Q(b));
        }
        0x1C if known(r[5][0]) => {
            let track = Track {
                sampler: r[5][0],
                count: r[6],
                keys: r[7][0],
                values: [r[8], [PLACES; 4], [PLACES; 4]],
            };
            let s = sample(ls, f, &track, r[3], r[4], r[11], both(r[12], r[13]));
            colours(ls, f, &s, [r[9][0], r[10][0]], r[14][0], r[15][0]);
        }
        0x20 => grow(ls, f, r[3], r[4]),
        0x24 => {
            let at = |i: u32| ls.q(r[5][0].wrapping_add(16 * i)).0;
            let n = r[6][0].cast_signed().max(0).cast_unsigned();
            let (most, out) = bright(f, &(0..n).map(at).collect::<Vec<_>>());
            ls.set_q(r[3][0], Q([most, 0, 0, 0]));
            ls.set_q(r[4][0], Q(out));
        }
        0x28 => {
            let more = [[0; 4], r[4], [r[5][0], r[6][0], 0, 0]];
            light(ls, mfc, f, r[3], more, r[7][0], 0);
        }
        0x2C => {
            let more = [r[4], r[5], [r[6][0], r[7][0], r[8][0], r[9][0]]];
            let kind = cone_kind(ls);
            light(ls, mfc, f, r[3], more, r[10][0], kind);
        }
        0x30 => r[3] = [frame(ls, f); 4],
        0x34 => {
            let out = emit(ls, f, r[3]);
            for (x, to) in out.into_iter().zip(&r[4..12]) {
                ls.set_q(to[0], Q(x));
            }
        }
        0x38 => return spawn(ls, f),
        0x3C => places(ls, f, [r[3], r[4]], [r[5][0], r[6][0]]),
        0x40 => cover(ls, f, r[3], [4, 5, 6].map(|i| r[i][0])),
        0x44 => cover_lines(ls, f, r[3], [4, 5, 6, 7].map(|i| r[i][0])),
        0x48 => {
            let both = turned_all(f, [r[5], r[6]], r[7], r[8], r[9], r[10]);
            ls.set_q(r[3][0], Q(both[0]));
            ls.set_q(r[4][0], Q(both[1]));
        }
        0x4C => {
            for (i, by) in (0..).zip([r[4], r[5]].into_iter().flatten()) {
                let at = r[3][0].wrapping_add(16 * i);
                let x = tinted(f, ls.q(at).0, by);
                ls.set_q(at, Q(x));
            }
        }
        0x50 => {
            let m = matrix(ls, r[5][0]);
            place(ls, f, r[4][0], m, r[6]);
        }
        _ => return false,
    }
    true
}

/// The least turn: no angle is 0.
pub const LEAST: u32 = 0x3801_0000;

/// The four halfwords at `half` of `x`.
const fn parts16(x: W, half: usize) -> W {
    let [a, b] = [x[half], x[half + 1]];
    [a >> 16, a & 0xFFFF, b >> 16, b & 0xFFFF]
}
