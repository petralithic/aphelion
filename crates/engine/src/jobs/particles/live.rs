//! The modules that move an emitter's particles on by a frame, at 0x26C00 (and one at 0x29C00),
//! eight at a time: where
//! they are, how large, how far turned, which picture they show and what colour each view sees.
//!
//! A particle's own numbers are in records of 288 bytes for eight; what is drawn goes to lists of
//! the batch, as 16-bit floats and bytes. The six kinds differ in what a particle is besides a
//! place: nothing, the end of a line, a way along a ribbon, the far side of a beam, or a trail.

use crate::jobs::simd::map;
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::bounds::{cover, cover_lines};
use super::pack::{
    angles, four_directions, halves, pack_directions, pack_vectors, round_halves, to_half,
    two_directions, vectors,
};
use super::parent::{
    about, clamp, face_rows, inverse_length, lower, next_bits, next_random, rows, set_rows, splat,
    sum, turn, vary, words,
};
use super::spawn::{places, spawn};
use super::tracks::{
    PLACES, SAMPLERS, Sample, Track, bright, colour, each, faded, numbers, pairs, sample, sel,
    tinted, turned_all, whole,
};
use super::update::{
    AHEAD, HARDLY, TAG, TAG_MASK, TO_ONE, TRACKS, WHOLE, has, less, middle, most, plus,
};
use crate::jobs::fields::{LockMfc, from_int, from_uint};
use crate::jobs::lanes::{Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::{Regs, W};

/// What a particle is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Live {
    /// A sprite.
    Sprite,
    /// A sprite that stays where it is.
    Resting,
    /// A line that drags behind the particle.
    Streak,
    /// A place on a ribbon from each particle to the next, the last one to the emitter.
    Ribbon,
    /// A sprite with the places it has been at as a trail.
    Trail,
    /// A place on a beam, with one on its other side.
    Beam,
    /// A line between two places that move alike.
    Line,
}

pub const MODULES: [(u32, Live); 7] = [
    (0xBB_C980, Live::Sprite),
    (0xBB_DA80, Live::Streak),
    (0xBB_EC80, Live::Trail),
    (0xBC_0180, Live::Ribbon),
    (0xBC_1700, Live::Beam),
    (0xBC_3100, Live::Line),
    (0xBC_4580, Live::Resting),
];

/// In the job's data: the addresses of the settings and the state, the frame in ticks and in
/// seconds, and how many views there are.
const OWN: u32 = 0xB30;
const TICKS: u32 = 0x70;
const TIME: u32 = 0x80;
const VIEWS: u32 = 0x1A0;
/// Which of the game's objects the emitter is on.
const OBJECT: u32 = 0x8D0;
/// How many objects there are, less one, and where their records are, this large each.
const OBJECTS: [u32; 2] = [0x1_F650, 0x1_F660];
const OBJECT_SIZE: u32 = 384;

/// In the batch: where the emitter is now and what the places are kept relative to, before and
/// after the frame.
const HERE: u32 = 0x200;
const FROM: u32 = 0x80;
const TO: u32 = 0x90;
/// Each view's eye, and its plane and how far off that is, 16 bytes apart.
const EYES: u32 = 0xA0;
const PLANES: u32 = 0xE0;
const DEPTHS: u32 = 0x120;
/// How the velocities change: what is added to all, then to their size, and what that is
/// multiplied by. How far a velocity goes in the frame, and what all move besides.
const PUSH: u32 = 0x160;
const FASTER: u32 = 0x170;
const DRAG: u32 = 0x180;
const STEP: u32 = 0x190;
const DRIFT: u32 = 0x1A0;
const SCALE: u32 = 0x210;
const TINT: u32 = 0x220;
const LISTS: u32 = 0x280;
/// Whether the lists go on in another batch.
const MORE_COME: u32 = 0x290;
const NEW: u32 = 0x300;

/// Eight particles' record, and in it the flags, the life, how long until they show, the size and
/// strength they were born with, two colours, what is left of each track, their rounds, and the
/// velocities.
const RECORD: u32 = 288;
const LIFE: u32 = 0x10;
const DELAY: u32 = 0x20;
const SIZE: u32 = 0x30;
const STRONG: u32 = 0x40;
const COLOURS: u32 = 0x50;
const LEFT: [u32; 6] = [0x70, 0x80, 0x90, 0xA0, 0xB0, 0x70];
const ROUNDS: u32 = 0xC0;
const VELOCITIES: u32 = 0xF0;

/// A particle's flags: that it waits, that it's mirrored, the turn's sign, and that a ribbon or a
/// beam starts at it.
const WAITS: u32 = 0x40;
const MIRRORED: u32 = 0x80;
const OTHER_WAY: u32 = 0x100;
const FIRST: u32 = 0x4000;

const WHOLE_TURN: u32 = 0x40C9_0FDA;
const PI: u32 = 0x4049_0FDA;
const OVER_PI: u32 = 0x3EA2_F983;

/// Two lots of what eight particles have a word each of.
type Pair = [W; 2];

/// The batch's lists, and how far they've been gone through: how many particles are left, their
/// records, places, shapes and colours, and what their kind has besides.
struct Lists {
    at: u32,
    left: u32,
    record: u32,
    places: u32,
    shapes: u32,
    colours: u32,
    more: u32,
}

/// Eight particles being moved: the first `n` are there.
struct Eight {
    at: u32,
    n: u32,
    flags: W,
    life: W,
    rounds: [W; 3],
}

/// What a module was given.
struct Mover {
    job: u32,
    batch: u32,
    settings: u32,
    more: u32,
    state: u32,
    /// Room below the stack for what the bounds are grown by.
    room: u32,
    ticks: W,
    time: W,
    f: Fpu,
}

/// A ribbon's or a beam's particles, one after the other.
struct Chain {
    record: u32,
    /// Where in it is which of the eight particles before had begun, and which had waited.
    begun_at: u32,
    begun: W,
    waited: W,
    /// How much of a way's bend goes in the frame.
    part: W,
    /// 9 less how many particles the first eight may show, so that one alone isn't.
    most: u32,
}

/// Word `i` of what eight particles have.
const fn word(x: Pair, i: usize) -> u32 {
    x[i / 4 % 2][i % 4]
}

/// Halfword `i` of eight.
const fn half(x: W, i: usize) -> u32 {
    x[i / 2] >> (16 - 16 * (i % 2)) & 0xFFFF
}

/// Eight halfwords by which one it is.
fn eight(f: impl Fn(usize) -> u32) -> W {
    [0, 1, 2, 3].map(|i| f(2 * i) << 16 | f(2 * i + 1) & 0xFFFF)
}

const fn all(yes: bool) -> u32 {
    if yes { 0xFFFF } else { 0 }
}

/// `x`'s first three words, and 1.
const fn point([x, y, z, _]: W) -> W {
    [x, y, z, ONE]
}

/// The bytes at `lot` of a quadword as halfwords, and back in that place.
fn bytes(x: W, lot: usize) -> W {
    let b = |i: usize| x[2 * lot + i / 4] >> (24 - 8 * (i % 4)) & 0xFF;
    eight(b)
}

fn set_bytes(x: &mut W, lot: usize, to: W) {
    for i in 0..2 {
        x[2 * lot + i] = (0..4).fold(0, |w, j| w << 8 | half(to, 4 * i + j) & 0xFF);
    }
}

/// The way `v` goes, or `none` if it hardly does, and how long it is.
#[inline(always)]
fn measured<L: Lanes>(o: &mut L, v: L::V, none: L::V) -> [L::V; 2] {
    let square = o.fm(v, v);
    let square = sum(o, square);
    let inverse = inverse_length(o, square);
    let long = o.fm(inverse, square);
    let zero = L::dup(0);
    let long = L::sel(L::gt_spu(square, zero), long, zero);
    let way = o.fm(v, inverse);
    let way = L::sel(L::gt_spu(square, L::dup(HARDLY)), way, none);
    [way, long]
}

#[inline(always)]
fn way<L: Lanes>(o: &mut L, v: L::V, none: L::V) -> L::V {
    measured(o, v, none)[0]
}

/// The way and length of `v` pushed by `push`.
#[inline(always)]
fn pushed<L: Lanes>(o: &mut L, v: W, push: W) -> [W; 2] {
    let v = o.fa(L::v(v), L::v(push));
    measured(o, v, L::v(AHEAD)).map(L::w)
}

/// Four lengths, `faster` more and by `drag`, no less than `least` and no more than `most`.
#[inline(always)]
fn sped<L: Lanes>(o: &mut L, long: W, [faster, drag, least, most]: [W; 4]) -> W {
    let x = o.fa(L::v(long), L::v(faster));
    let x = o.fm(x, L::v(drag));
    L::w(clamp::<L>(x, L::v(least), L::v(most)))
}

/// `speed` in the way `v`, off it by `random` as much as it `strays`.
#[inline(always)]
fn strayed<L: Lanes>(o: &mut L, v: W, [random, strays]: [W; 2], speed: u32) -> W {
    let v = o.fma(L::v(random), L::v(strays), L::v(v));
    let v = way(o, v, L::v(AHEAD));
    words::<L>(o.fm(v, L::dup(speed)))
}

/// `a` times `b`, and `c`.
#[inline(always)]
fn times_plus<L: Lanes>(o: &mut L, a: W, b: W, c: W) -> W {
    words::<L>(o.fma(L::v(a), L::v(b), L::v(c)))
}

#[inline(always)]
fn times<L: Lanes>(o: &mut L, a: W, b: W) -> W {
    words::<L>(o.fm(L::v(a), L::v(b)))
}

/// An angle that is more than 0.
#[inline(always)]
fn ahead_of_0<L: Lanes>(o: &mut L, x: W) -> W {
    let x = L::v(x);
    let more = o.fa(x, L::dup(WHOLE_TURN));
    L::w(L::sel(L::gt_spu(x, L::dup(0)), x, more))
}

/// `x` and `by`, less the nearest whole number.
#[inline(always)]
fn rounded_off<L: Lanes>(o: &mut L, x: W, by: W) -> W {
    let x = o.fa(L::v(x), L::v(by));
    let near = L::w(o.fa(x, L::dup(WHOLE))).map(|n| from_int(n.wrapping_sub(WHOLE)));
    words::<L>(o.fs(x, L::v(near)))
}

/// A line's angle from 0 to 2, 1 of them half a turn, as one from minus half a turn, and back.
#[inline(always)]
fn from_line<L: Lanes>(o: &mut L, x: W) -> W {
    let x = o.fs(L::v(x), L::dup(ONE));
    words::<L>(o.fm(x, L::dup(PI)))
}

#[inline(always)]
fn to_line<L: Lanes>(o: &mut L, x: W) -> W {
    words::<L>(o.fma(L::v(x), L::dup(OVER_PI), L::dup(ONE)))
}

/// How much of 20ths of a second `time` is, up to 1.
#[inline(always)]
fn twentieths<L: Lanes>(o: &mut L, time: W) -> W {
    let x = o.fm(L::dup(20f32.to_bits()), L::v(time));
    L::w(clamp::<L>(x, L::dup(0), L::dup(ONE)))
}

/// `fade` of a colour's strength by how far `at` is in front of a view's plane.
#[inline(always)]
fn by_plane<L: Lanes>(o: &mut L, at: W, [plane, depth, fade]: [W; 3]) -> W {
    let x = o.fm(L::v(at), L::v(plane));
    let x = sum(o, x);
    let x = o.fs(x, L::v(depth));
    let x = o.fm(x, L::v(fade));
    L::w(clamp::<L>(x, L::dup(0), L::dup(ONE)))
}

/// The same by how far an eye is from the line from `at` that goes `along`.
#[inline(always)]
fn by_line<L: Lanes>(o: &mut L, at: W, along: W, [eye, near, fade]: [W; 3]) -> W {
    let (zero, one) = (L::dup(0), L::dup(ONE));
    let along = L::v(along);
    let square = o.fm(along, along);
    let off = o.fs(L::v(eye), L::v(at));
    let part = o.fm(off, along);
    let square = sum(o, square);
    let part = sum(o, part);
    let part = o.fm(part, L::recip(square));
    let part = splat::<0, L>(clamp::<L>(part, zero, one));
    let off = o.fnms(part, along, off);
    let [_, long] = measured(o, off, zero);
    let x = o.fs(long, L::v(near));
    let x = o.fm(x, L::v(fade));
    L::w(splat::<0, L>(clamp::<L>(x, zero, one)))
}

/// `colour` as a view sees it, `strong` of `seen` in its last word.
#[inline(always)]
fn seen_as<L: Lanes>(o: &mut L, colour: W, seen: W, strong: u32, tint: W) -> W {
    let [.., w] = L::w(o.fm(L::v(seen), L::dup(strong)));
    let [x, y, z, _] = colour;
    words::<L>(o.fm(L::v(tint), L::v([x, y, z, w])))
}

/// The streak's far end drawn after the particle from `from` to `to`: as long as it was, but
/// `most` at most and `least` at least.
#[inline(always)]
fn dragged<L: Lanes>(o: &mut L, from: W, to: W, [most, least]: [W; 2]) -> W {
    let v = o.fs(L::v(from), L::v(to));
    let [way, long] = measured(o, v, L::v(AHEAD));
    words::<L>(o.fm(way, clamp::<L>(long, L::v(least), L::v(most))))
}

/// The way `was` at a place, brought `part` of the way to how it goes from the place before to
/// the one after.
#[inline(always)]
fn smoothed<L: Lanes>(o: &mut L, [before, here, after]: [W; 3], was: W, part: W) -> W {
    let (here, was, zero) = (L::v(here), L::v(was), L::dup(0));
    let into = o.fs(here, L::v(before));
    let on = o.fs(L::v(after), here);
    let (into, on) = (way(o, into, zero), way(o, on, zero));
    let both = o.fa(into, on);
    let new = way(o, both, was);
    let bend = o.fs(new, was);
    let v = o.fma(bend, L::v(part), was);
    words::<L>(way(o, v, was))
}

/// The two sides of a beam turned by `spin` round `axis`, about the place `part` of the way from
/// one to the other.
#[inline(always)]
fn spun<L: Lanes>(o: &mut L, [a, b]: [W; 2], part: W, axis: W, spin: u32) -> [W; 2] {
    let (a, b) = (L::v(a), L::v(b));
    let across = o.fs(b, a);
    let middle = o.fma(across, L::v(part), a);
    let m = about(o, L::v(axis), L::dup(spin)).map(|r| L::v(words::<L>(r)));
    map!([a, b], |x| {
        let x = o.fs(x, middle);
        let x = turn(o, x, m);
        words::<L>(o.fa(x, middle))
    })
}

/// Whether a trail gets another place: when the particle at `now` has gone further than `least`
/// from the last one, `last`, when it leaves the line from the one `before` by more than `aside`,
/// or when it turns more than `bend`.
#[inline(always)]
fn trails<L: Lanes>(
    o: &mut L,
    [now, last, before]: [W; 3],
    [least, aside, bend]: [u32; 3],
) -> bool {
    let zero = L::dup(0);
    let gone = o.fs(L::v(now), L::v(last));
    let went = o.fs(L::v(last), L::v(before));
    let [gone_way, long] = measured(o, gone, zero);
    let [went_way, _] = measured(o, went, zero);
    let goes = |o: &mut L, v: L::V| {
        let square = o.fm(v, v);
        let square = sum(o, square);
        L::w(L::gt_spu(square, L::dup(HARDLY)))[0] != 0
    };
    let both = goes(o, gone) && goes(o, went);
    let along = o.fm(gone, went_way);
    let along = sum(o, along);
    let straight = o.fm(went_way, gone_way);
    let straight = sum(o, straight);
    let off = o.fnms(along, went_way, gone);
    let [_, off] = measured(o, off, zero);
    let more = |a: L::V, b: u32| L::w(L::gt_spu(a, L::dup(b)))[0] != 0;
    let turns = both && L::w(L::gt_spu(L::dup(bend), straight))[0] != 0;
    let size = |x: u32| x & !SIGN;
    turns || more(long, least) || size(L::w(off)[0]) > size(aside)
}

/// How long the trail is from `from` to `to` after `so_far`, and that place moved back along it
/// to where it is as long as it may be.
#[inline(always)]
fn trailed<L: Lanes>(o: &mut L, from: W, to: W, so_far: u32, longest: u32) -> (u32, W) {
    let v = o.fs(L::v(from), L::v(to));
    let square = o.fm(v, v);
    let square = sum(o, square);
    let inverse = inverse_length(o, square);
    let long = o.fm(inverse, square);
    let long = L::sel(L::gt_spu(square, L::dup(0)), long, L::dup(0));
    let way = o.fm(v, inverse);
    let far = o.fa(L::dup(so_far), long);
    let over = o.fs(far, L::dup(longest));
    (words::<L>(far)[0], words::<L>(o.fma(over, way, L::v(to))))
}

#[inline(always)]
fn more<L: Lanes>(_: &mut L, a: u32, b: u32) -> bool {
    L::w(L::gt_spu(L::dup(a), L::dup(b)))[0] != 0
}

/// `part` of `x` and as much more or less as `random` says.
#[inline(always)]
fn varied<L: Lanes>(o: &mut L, part: W, x: W, random: W) -> W {
    words::<L>(vary(o, L::v(part), L::v(x), L::v(random)))
}

impl Eight {
    const fn has(&self, i: usize, bit: u32) -> bool {
        half(self.flags, i) & bit != 0
    }
}

impl Chain {
    /// The chain whose record is at `record`, its marks at `begun_at` in it.
    fn new(ls: &Ls, m: &Mover, record: u32, begun_at: u32, lists: &Lists) -> Self {
        let marks = [0, 16].map(|by| ls.q(record.wrapping_add(begun_at + by)).0);
        let whole = ls.w(m.record(ls).wrapping_add(0x30)) != 0;
        let time = m.job(ls, TIME);
        Self {
            record,
            begun_at,
            begun: marks[0],
            waited: marks[1],
            part: run!(m.f, |o| twentieths(o, time)),
            most: if ls.w(lists.at) == 1 && !whole { 8 } else { 9 },
        }
    }

    fn q(&self, ls: &Ls, by: u32) -> W {
        ls.q(self.record.wrapping_add(by)).0
    }

    fn set(&self, ls: &mut Ls, by: u32, x: W) {
        ls.set_q(self.record.wrapping_add(by), Q(x));
    }

    /// Takes the frame off how long the particles wait. One shows once the one after it has
    /// stopped waiting too, and the chain starts no later than there. Returns which wait.
    fn wait(&self, ls: &mut Ls, m: &Mover, g: &mut Eight) -> W {
        let delay = ls.q(g.at.wrapping_add(DELAY)).0;
        let ticks = m.job(ls, TICKS);
        let waits = pairs(delay, ticks, |a, b| all(a > b));
        let left = pairs(delay, ticks, u32::wrapping_sub);
        ls.set_q(
            g.at.wrapping_add(DELAY),
            Q([0, 1, 2, 3].map(|i| waits[i] & left[i])),
        );
        let before = |i: usize| {
            if i == 0 {
                half(self.waited, 0)
            } else {
                half(waits, i - 1)
            }
        };
        let flags = eight(|i| half(g.flags, i) & !(FIRST & !(half(waits, i) | before(i))));
        let on = |i: usize| i < 8 && half(flags, i) & FIRST == 0;
        // Of nine less one place the low bits are those that don't count.
        let counts = |i: usize| i < 8 && 7 - i >= (self.most - g.n) as usize;
        g.flags = eight(|i| {
            let shows = on(i) && on(i + 1) && counts(i) && half(waits, i) == 0;
            half(flags, i) & if shows { !WAITS } else { !0 }
        });
        waits
    }

    /// How many of the particles have one after them in these lists.
    fn joined(ls: &Ls, m: &Mover, g: &Eight, left: u32) -> u32 {
        let more = ls.w(m.batch.wrapping_add(MORE_COME));
        g.n - u32::from(left + g.n > 7 && more & 1 == 0)
    }

    /// Keeps the marks for the particles after these.
    fn mark(&mut self, g: &Eight, waits: Option<W>) {
        self.begun = [0; 4];
        let last = waits.map_or(0xFFFF, |w| half(w, g.n as usize - 1));
        self.waited = [last << 16, 0, 0, 0];
        if waits.is_none() {
            // As the game shifts its all ones.
            let ones = eight(|i| all(i < 9 - g.n as usize));
            self.waited = ones;
        } else if let Some(w) = waits {
            let by = g.n as usize - 1;
            self.waited = eight(|i| if i + by < 8 { half(w, i + by) } else { 0 });
        }
    }
}

impl Mover {
    fn job(&self, ls: &Ls, by: u32) -> W {
        ls.q(self.job.wrapping_add(by)).0
    }

    fn batch(&self, ls: &Ls, by: u32) -> W {
        ls.q(self.batch.wrapping_add(by)).0
    }

    fn setting(&self, ls: &Ls, by: u32) -> W {
        ls.q(self.settings.wrapping_add(by)).0
    }

    fn more(&self, ls: &Ls, by: u32) -> W {
        ls.q(self.more.wrapping_add(by)).0
    }

    /// The settings of a line, a ribbon or a trail.
    fn own(&self, ls: &Ls) -> u32 {
        self.more(ls, 0x680)[0]
    }

    /// The emitter's record.
    fn record(&self, ls: &Ls) -> u32 {
        ls.w(self.state.wrapping_add(0x120))
    }

    fn moves(&self) -> bool {
        self.ticks[0] & 0xFFFF != 0
    }

    /// Whether the picture's turn is a track of its own that the settings have.
    fn third(&self, ls: &Ls) -> u32 {
        self.setting(ls, 0x170)[0]
    }

    fn lists(&self, ls: &Ls) -> Lists {
        let at = ls.w(self.batch.wrapping_add(LISTS));
        let list = |i: u32| ls.w(at.wrapping_add(0x30 + 16 * i));
        Lists {
            at,
            left: ls.w(at),
            record: list(0),
            places: list(1),
            shapes: list(2),
            colours: list(3),
            more: list(4),
        }
    }

    /// The next eight particles.
    fn next(ls: &Ls, l: &mut Lists) -> Option<Eight> {
        if l.left == 0 {
            return None;
        }
        let (n, at) = (l.left.min(8), l.record);
        l.left -= n;
        l.record = at.wrapping_add(RECORD);
        let q = |by: u32| ls.q(at.wrapping_add(by)).0;
        Some(Eight {
            at,
            n,
            flags: q(0),
            life: q(LIFE),
            rounds: [0, 16, 32].map(|by| q(ROUNDS + by)),
        })
    }

    /// Eight places and what is beside each.
    fn placed(&self, ls: &Ls, at: u32) -> ([W; 8], Pair) {
        let from = self.batch(ls, FROM);
        let mut places = [[0; 4]; 8];
        let mut beside = [[0; 4]; 2];
        for i in 0..8 {
            let q = halves(ls.q(at.wrapping_add(16 * (i as u32 / 2))).0)[i % 2];
            places[i] = point(run!(self.f, |o| plus(o, q, from)));
            beside[i / 4][i % 4] = q[3];
        }
        (places, beside)
    }

    /// Moves the `i`th track on, over which its life is the settings' length where that says so
    /// and else the particle's own, and samples it.
    fn sampled(&self, ls: &mut Ls, g: &mut Eight, i: usize) -> Sample {
        let (at, sampler) = if i == 5 {
            (self.third(ls).wrapping_add(0x20), 0x70)
        } else {
            let (at, sampler) = TRACKS[i];
            (self.settings.wrapping_add(at), sampler)
        };
        let q = |ls: &Ls, by: u32| ls.q(at.wrapping_add(by)).0;
        let again = q(ls, 0x10);
        let life = sel(again, q(ls, 0), g.life);
        let left_at = g.at.wrapping_add(LEFT[i]);
        let left = ls.q(left_at).0;
        let rest = pairs(left, self.ticks, u32::wrapping_sub);
        let more = pairs(left, self.ticks, |a, b| all(a > b));
        let runs = each(life, |x| all(x > 0));
        let anew = pairs(life, rest, u32::wrapping_add);
        let anew = pairs(anew, again, |a, b| a & b);
        let left = pairs(sel(more, rest, anew), runs, |a, b| a & b);
        ls.set_q(left_at, Q(left));
        let over = [0, 1, 2, 3].map(|i| runs[i] & !more[i] & again[i]);
        let bit = 1 << i;
        g.flags = pairs(g.flags, over, |x, over| x | bit & over);
        let round = bytes(g.rounds[i / 2], i % 2);
        let round = sel(over, each(round, |x| (x + 1) & 0xFF), round);
        set_bytes(&mut g.rounds[i / 2], i % 2, round);
        let range = if i == 0 {
            [[PLACES; 4]; 2]
        } else {
            [q(ls, 0x30), q(ls, 0x40)]
        };
        let track = Track {
            sampler: q(ls, sampler)[0],
            count: q(ls, 0x20),
            keys: q(ls, 0x60)[0],
            values: [q(ls, 0x50), range[0], range[1]],
        };
        let started = g.flags.map(|x| x & (bit << 16 | bit));
        sample(ls, self.f, &track, left, life, round, started)
    }

    /// How large each one is, `twice` for a beam's whole width.
    fn sizes(&self, ls: &mut Ls, g: &mut Eight, twice: bool) -> Pair {
        let s = self.sampled(ls, g, 3);
        let by = numbers(&s, self.f);
        let own = halves(ls.q(g.at.wrapping_add(SIZE)).0);
        let scale = self.batch(ls, SCALE);
        let scale = if twice {
            run!(self.f, |o| times(o, scale, [2f32.to_bits(); 4]))
        } else {
            scale
        };
        [0, 1].map(|i| {
            let x = run!(self.f, |o| times(o, by[i], own[i]));
            run!(self.f, |o| times(o, x, scale))
        })
    }

    /// Takes the frame off how long the particles wait before they show.
    fn wait(&self, ls: &mut Ls, g: &mut Eight) {
        let delay = ls.q(g.at.wrapping_add(DELAY)).0;
        let ticks = self.job(ls, TICKS);
        let waits = pairs(delay, ticks, |a, b| all(a > b));
        let left = pairs(delay, ticks, u32::wrapping_sub);
        ls.set_q(
            g.at.wrapping_add(DELAY),
            Q([0, 1, 2, 3].map(|i| waits[i] & left[i])),
        );
        g.flags = pairs(g.flags, waits, |x, w| if w == 0 { x & !WAITS } else { x });
    }

    /// The velocities of the first `n` after the frame.
    fn flown(&self, ls: &mut Ls, g: &Eight, n: u32) -> [W; 8] {
        let f = self.f;
        let at = g.at.wrapping_add(VELOCITIES);
        let mut v = vectors(ls, at, 0);
        let push = self.batch(ls, PUSH);
        let mut speeds = [[0; 4]; 2];
        for i in 0..n as usize {
            let [way, long] = run!(f, |o| pushed(o, v[i], push));
            v[i] = way;
            speeds[i / 4][i % 4] = long[0];
        }
        let by = [
            self.batch(ls, FASTER),
            self.batch(ls, DRAG),
            self.more(ls, 0xF0),
            self.more(ls, 0x100),
        ];
        let speeds = speeds.map(|x| run!(f, |o| sped(o, x, by)));
        let strays = self.more(ls, 0x120);
        for (i, v) in v.iter_mut().enumerate().take(n as usize) {
            let random = next_random(ls);
            let was = *v;
            *v = run!(f, |o| strayed(o, was, [random, strays], word(speeds, i)));
        }
        pack_vectors(ls, at, &v);
        v
    }

    /// How far each one goes in the frame at `v`, and `drift` as all do.
    fn steps(&self, ls: &Ls, v: &[W; 8], drift: W) -> [W; 8] {
        let step = self.batch(ls, STEP);
        v.map(|v| run!(self.f, |o| times_plus(o, v, step, drift)))
    }

    /// Puts `lots` in the room, one after the other, for the bounds to read; where each one is.
    fn shown<const N: usize>(&self, ls: &mut Ls, lots: [&[W]; N]) -> [u32; N] {
        let mut at = self.room;
        lots.map(|lot| {
            let here = at;
            set_rows(ls, here, lot);
            at = at.wrapping_add(16 * lot.len() as u32);
            here
        })
    }

    fn cover(&self, ls: &mut Ls, g: &Eight, places: &[W; 8], sizes: Pair) {
        let [at, size] = self.shown(ls, [places, &sizes]);
        cover(ls, self.f, g.flags, [at, size, g.n]);
    }

    fn cover_lines(&self, ls: &mut Ls, g: &Eight, ends: [&[W; 8]; 2], sizes: Pair) {
        let [a, b, size] = self.shown(ls, [ends[0], ends[1], &sizes]);
        cover_lines(ls, self.f, g.flags, [a, b, size, g.n]);
    }

    /// The angles after the frame, by the turn's track.
    fn turned(&self, ls: &mut Ls, g: &mut Eight, angles: Pair) -> Pair {
        let s = self.sampled(ls, g, 4);
        let speeds = whole(&s, [!0; 4]);
        let set = has(self.setting(ls, 0x4D0), 4);
        turned_all(self.f, angles, speeds, g.flags, set, self.time)
    }

    /// Which picture each one shows, how strong each one is, and their colours, all ones where
    /// `plain`.
    fn looks(&self, ls: &mut Ls, g: &mut Eight, plain: bool) -> (W, Pair, [W; 8]) {
        let f = self.f;
        let s = self.sampled(ls, g, 2);
        let picture = whole(&s, [0; 4]);
        let s = self.sampled(ls, g, 1);
        let strong = whole(&s, [0; 4]);
        let own = ls.q(g.at.wrapping_add(STRONG)).0;
        let mut out = [[0; 4]; 2];
        for i in 0..8 {
            let by = (half(own, i) >> 8) + 1;
            out[i / 4][i % 4] = lower(from_uint(by * half(strong, i)), 8);
        }
        let out = out.map(|x| run!(f, |o| times(o, x, [TO_ONE; 4])));
        let mut colours = [[ONE; 4]; 8];
        if !plain {
            let tables = [0x250, 0x260].map(|by| self.setting(ls, by)[0]);
            let s = self.sampled(ls, g, 0);
            let by = [0, 16].map(|by| ls.q(g.at.wrapping_add(COLOURS + by)).0);
            for i in 0..g.n {
                let x = colour(ls, f, &s, tables, i);
                colours[i as usize] = tinted(f, x, word(by, i as usize));
            }
        }
        (picture, out, colours)
    }

    /// Writes each one's colour as every view sees it at `to`, and returns what each one's are
    /// to be multiplied by. `fades` is how much of a particle's strength a view sees.
    fn seen(
        &self,
        ls: &mut Ls,
        g: &Eight,
        to: u32,
        (strong, colours): (Pair, &[W; 8]),
        fades: impl Fn(&Ls, usize, u32) -> W,
    ) -> W {
        let views = self.job(ls, VIEWS)[0].cast_signed().max(0).cast_unsigned();
        let tint = self.batch(ls, TINT);
        let mut by = [0; 8];
        for i in (0..g.n as usize).rev() {
            let one = |v: u32| {
                let seen = fades(ls, i, v);
                run!(self.f, |o| seen_as(
                    o,
                    colours[i],
                    seen,
                    word(strong, i),
                    tint
                ))
            };
            let (most, out) = bright(self.f, &(0..views).map(one).collect::<Vec<_>>());
            by[i] = most << 8 & 0xFF00;
            let to = to.wrapping_add(4 * views * i as u32);
            for (v, x) in (0..views).zip(out.into_iter().chain([0; 4])) {
                ls.set_w(to.wrapping_add(4 * v), x);
            }
        }
        eight(|i| by[i])
    }

    /// How much of a particle's strength view `v` sees by how far it is in front of that.
    fn by_plane(&self, ls: &Ls, at: W, v: u32) -> W {
        let fade = ls.q(self.setting(ls, 0x60)[0].wrapping_add(0x70)).0;
        let [plane, depth] = [PLANES, DEPTHS].map(|by| self.batch(ls, by + 16 * v));
        run!(self.f, |o| by_plane(o, at, [plane, depth, fade]))
    }

    fn by_line(&self, ls: &Ls, at: W, along: W, v: u32) -> W {
        let fade = self.setting(ls, 0x60)[0];
        let [near, fade] = [0x60, 0x70].map(|by| ls.q(fade.wrapping_add(by)).0);
        let eye = self.batch(ls, EYES + 16 * v);
        run!(self.f, |o| by_line(o, at, along, [eye, near, fade]))
    }

    /// Writes the places, with `beside` in each one's last half, or that as the place has it.
    fn set_places(&self, ls: &mut Ls, to: u32, places: &[W; 8], beside: Option<Pair>) {
        let from = self.batch(ls, TO);
        let one = |i: usize| {
            let [x, y, z, w] = run!(self.f, |o| less(o, places[i], from));
            [x, y, z, beside.map_or(w, |b| word(b, i))]
        };
        for i in 0..4 {
            let q = round_halves(one(2 * i), one(2 * i + 1));
            ls.set_q(to.wrapping_add(16 * i as u32), Q(q));
        }
    }

    /// The angles with the sign the flags give each one.
    fn signed(g: &Eight, angles: Pair) -> Pair {
        let mut out = angles;
        for i in 0..8 {
            let sign = if g.has(i, OTHER_WAY) { SIGN } else { 0 };
            out[i / 4][i % 4] = out[i / 4][i % 4] & !SIGN | sign;
        }
        out
    }

    /// Writes each one's shape: its size, mirrored or not, its picture and what its colour is
    /// multiplied by, and a third number.
    fn set_shapes(ls: &mut Ls, g: &Eight, to: u32, sizes: Pair, pictures: W, third: Option<Pair>) {
        let part = |k: usize| {
            let i = k / 3;
            match k % 3 {
                0 => {
                    let mirrored = if g.has(i, MIRRORED) { 0x8000 } else { 0 };
                    to_half(word(sizes, i)) | mirrored
                }
                1 => half(pictures, i),
                _ => third.map_or(0, |t| to_half(word(t, i))),
            }
        };
        for q in 0..3 {
            let x = eight(|i| part(8 * q + i));
            ls.set_q(to.wrapping_add(16 * q as u32), Q(x));
        }
    }

    /// Writes what the record keeps, and moves the lists on.
    fn keep(&self, ls: &mut Ls, g: &Eight, l: &mut Lists) {
        for (by, x) in [0, 16, 32].into_iter().zip(g.rounds) {
            ls.set_q(g.at.wrapping_add(ROUNDS + by), Q(x));
        }
        ls.set_q(g.at, Q(g.flags));
        l.places = l.places.wrapping_add(64);
        l.shapes = l.shapes.wrapping_add(48);
        let views = self.job(ls, VIEWS)[0];
        l.colours = l.colours.wrapping_add(32 * views);
    }

    /// Whether the settings' tracks a module needs have samplers this knows.
    fn known(&self, ls: &Ls, which: Live) -> bool {
        let third = if matches!(which, Live::Sprite | Live::Resting) {
            self.third(ls)
        } else {
            0
        };
        let own = [0, 1, 2, 3, 4]
            .into_iter()
            .filter(|&i| !(i == 0 && third != 0 || i == 4 && which == Live::Trail))
            .map(|i| self.settings.wrapping_add(TRACKS[i].0 + TRACKS[i].1));
        own.chain((third != 0).then(|| third.wrapping_add(0x90)))
            .all(|at| SAMPLERS.contains(&ls.w(at)))
    }
}

/// The module at `module` of the executable, called as the parent job does; whether it's one of
/// these, with tracks this knows and new particles it can place. When not, nothing has been
/// changed.
pub fn call(ls: &mut Ls, mfc: &mut dyn LockMfc, r: &Regs, f: Fpu, module: u32) -> bool {
    let Some(&(_, which)) = MODULES.iter().find(|m| m.0 == module) else {
        return false;
    };
    let (job, batch) = (r[5][0], r[6][0]);
    let [settings, state, ..] = ls.q(job.wrapping_add(OWN)).0;
    let mut m = Mover {
        job,
        batch,
        settings,
        more: ls.w(settings.wrapping_add(0x150)),
        state,
        room: r[1][0].wrapping_sub(0x400),
        ticks: ls.q(job.wrapping_add(TICKS)).0,
        time: ls.q(job.wrapping_add(TIME)).0,
        f,
    };
    if !m.known(ls, which) {
        return false;
    }
    let starts = ls.w(batch.wrapping_add(NEW)) != 0;
    if starts {
        if !spawn(ls, f) {
            return false;
        }
        (m.ticks, m.time) = ([0; 4], [0; 4]);
    }
    match which {
        Live::Sprite => sprites(ls, &m, true),
        Live::Resting => {
            bring_object(ls, mfc, &m);
            sprites(ls, &m, false);
        }
        Live::Streak => streaks(ls, &m, starts),
        Live::Ribbon => ribbon(ls, &m, starts),
        Live::Trail => trail(ls, &m, starts),
        Live::Beam => beam(ls, &m, starts),
        Live::Line => lines(ls, &m, starts),
    }
    true
}

fn or(a: W, b: W) -> W {
    pairs(a, b, |a, b| a | b)
}

fn without_signs(x: Pair) -> Pair {
    x.map(|x| x.map(|x| x & !SIGN))
}

/// Brings the record of the object the emitter is on to the job's room. Nothing here reads it.
fn bring_object(ls: &mut Ls, mfc: &mut dyn LockMfc, m: &Mover) {
    let which = m.job(ls, OBJECT)[0] & 0xFFF;
    let [last, records] = OBJECTS.map(|at| ls.w(at));
    let record = records.wrapping_add(which * OBJECT_SIZE);
    if which <= last && record != 0 {
        let to = m.job(ls, 0x20)[0];
        mfc.dma(ls, to, record, OBJECT_SIZE, ls.w(TAG), cmd::GET);
        mfc.wait_all(ls.w(TAG_MASK));
    }
}

fn sprites(ls: &mut Ls, m: &Mover, flies: bool) {
    let f = m.f;
    let mut l = m.lists(ls);
    while let Some(mut g) = Mover::next(ls, &mut l) {
        let (mut places, angles) = m.placed(ls, l.places);
        let sizes = m.sizes(ls, &mut g, false);
        if m.moves() {
            m.wait(ls, &mut g);
        }
        if m.moves() && flies {
            let v = m.flown(ls, &g, 8);
            let steps = m.steps(ls, &v, m.batch(ls, DRIFT));
            for (at, step) in places.iter_mut().zip(steps) {
                *at = run!(f, |o| plus(o, *at, step));
            }
        }
        m.cover(ls, &g, &places, sizes);
        let angles = m.turned(ls, &mut g, without_signs(angles));
        let angles = angles.map(|x| run!(f, |o| ahead_of_0(o, x)));
        let third = m.third(ls);
        let (picture, strong, colours) = m.looks(ls, &mut g, third != 0);
        let fades = |ls: &Ls, i: usize, v: u32| m.by_plane(ls, places[i], v);
        let by = m.seen(ls, &g, l.colours, (strong, &colours), fades);
        m.set_places(ls, l.places, &places, Some(Mover::signed(&g, angles)));
        let third = (third != 0).then(|| {
            let s = m.sampled(ls, &mut g, 5);
            let scale = ls.q(third.wrapping_add(0x10)).0;
            numbers(&s, f).map(|x| run!(f, |o| times(o, x, scale)))
        });
        Mover::set_shapes(ls, &g, l.shapes, sizes, or(by, picture), third);
        m.keep(ls, &g, &mut l);
    }
}

fn streaks(ls: &mut Ls, m: &Mover, starts: bool) {
    let f = m.f;
    let mut l = m.lists(ls);
    if starts {
        for i in 0..l.left.div_ceil(8) {
            pack_vectors(ls, l.more.wrapping_add(48 * i), &[[0; 4]; 8]);
        }
    }
    let own = m.own(ls);
    let q = |ls: &Ls, by: u32| ls.q(own.wrapping_add(by)).0;
    let (rate, time) = (q(ls, 0x20), m.job(ls, TIME));
    let left = [run!(f, |o| faded(o, rate, time)); 4];
    while let Some(mut g) = Mover::next(ls, &mut l) {
        let mut tails = vectors(ls, l.more, 0);
        let (mut places, angles) = m.placed(ls, l.places);
        let end = |at: W, tail: W| point(run!(f, |o| plus(o, at, tail)));
        let mut ends = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| end(places[i], tails[i]));
        let sizes = m.sizes(ls, &mut g, false);
        if m.moves() {
            m.wait(ls, &mut g);
            let v = m.flown(ls, &g, 8);
            let steps = m.steps(ls, &v, m.batch(ls, DRIFT));
            let range = [q(ls, 0), q(ls, 0x10)];
            for i in 0..8 {
                let from = run!(f, |o| times_plus(o, tails[i], left, places[i]));
                places[i] = run!(f, |o| plus(o, places[i], steps[i]));
                tails[i] = run!(f, |o| dragged(o, from, places[i], range));
                ends[i] = end(places[i], tails[i]);
            }
            pack_vectors(ls, l.more, &tails);
        }
        m.cover_lines(ls, &g, [&places, &ends], sizes);
        let angles = m.turned(ls, &mut g, without_signs(angles));
        let angles = angles.map(|x| run!(f, |o| ahead_of_0(o, x)));
        let (picture, strong, colours) = m.looks(ls, &mut g, false);
        let fades = |ls: &Ls, i: usize, v: u32| m.by_line(ls, places[i], tails[i], v);
        let by = m.seen(ls, &g, l.colours, (strong, &colours), fades);
        m.set_places(ls, l.places, &places, Some(Mover::signed(&g, angles)));
        Mover::set_shapes(ls, &g, l.shapes, sizes, or(by, picture), None);
        m.keep(ls, &g, &mut l);
        l.more = l.more.wrapping_add(48);
    }
}

/// Eight places and the one after them, which for the last one is the emitter's.
fn and_next(places: [W; 8], next: W, n: u32) -> [W; 9] {
    let mut out = [[0; 4]; 9];
    out[..8].copy_from_slice(&places);
    out[n as usize] = next;
    out
}

/// Marks every particle as one a chain starts at.
fn all_first(ls: &mut Ls, l: &Lists) {
    for i in 0..l.left.div_ceil(8) {
        let at = l.record.wrapping_add(RECORD * i);
        let flags = ls.q(at).0;
        ls.set_q(at, Q(flags.map(|x| x | FIRST << 16 | FIRST)));
    }
}

/// The flags of a chain's particles, not the first any more where `begun` says.
fn begin(g: &mut Eight, begun: W) {
    g.flags = pairs(g.flags, begun, |x, b| x & !(FIRST & b));
}

fn ribbon(ls: &mut Ls, m: &Mover, starts: bool) {
    let f = m.f;
    let mut l = m.lists(ls);
    let record = ls.w(m.record(ls).wrapping_add(0x40));
    if starts {
        let way = ls.q(record).0;
        let [a, b, ..] = angles(f, way, way);
        let two = to_half(a) << 16 | to_half(b);
        all_first(ls, &l);
        for i in 0..2 * l.left.div_ceil(8) {
            ls.set_q(l.more.wrapping_add(16 * i), Q([two; 4]));
        }
    }
    let end = [m.batch.wrapping_add(HERE), record.wrapping_add(0x40), 1];
    cover(ls, f, [WAITS << 16 | WAITS; 4], end);
    let mut c = Chain::new(ls, m, record, 0xC0, &l);
    let emitter = ls.q(m.state.wrapping_add(0xB0)).0;
    while let Some(mut g) = Mover::next(ls, &mut l) {
        let (places, turns) = m.placed(ls, l.places);
        let next = if l.left == 0 {
            emitter
        } else {
            m.placed(ls, l.places.wrapping_add(64)).0[0]
        };
        let mut places = and_next(places, next, g.n);
        let sizes = m.sizes(ls, &mut g, false);
        begin(&mut g, c.begun);
        let mut waits = None;
        if m.moves() {
            let waiting = c.wait(ls, m, &mut g);
            waits = Some(waiting);
            let v = m.flown(ls, &g, 8);
            let steps = m.steps(ls, &v, m.batch(ls, DRIFT));
            for (at, step) in places.iter_mut().zip(steps) {
                *at = run!(f, |o| plus(o, *at, step));
            }
            let more = l.more.wrapping_add(16);
            let [a, b] = [l.more, more].map(|at| four_directions(f, ls.q(at).0));
            let mut ways = [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3]];
            for i in 0..Chain::joined(ls, m, &g, l.left) as usize {
                if half(waiting, i) != 0 && g.has(i, FIRST) {
                    let near = [c.q(ls, 0xE0), places[i], places[i + 1]];
                    ways[i] = run!(f, |o| smoothed(o, near, ways[i], c.part));
                }
                c.set(ls, 0xE0, places[i]);
            }
            let [a, b] = [0, 4].map(|i| [ways[i], ways[i + 1], ways[i + 2], ways[i + 3]]);
            ls.set_q(l.more, Q(pack_directions(f, a)));
            ls.set_q(more, Q(pack_directions(f, b)));
        }
        let mut shown = [[0; 4]; 8];
        shown.copy_from_slice(&places[..8]);
        m.cover(ls, &g, &shown, sizes);
        let turns = m.turned(ls, &mut g, without_signs(turns));
        let turns = turns.map(|x| run!(f, |o| ahead_of_0(o, x)));
        let (picture, strong, colours) = m.looks(ls, &mut g, false);
        let fades = |ls: &Ls, i: usize, v: u32| m.by_plane(ls, shown[i], v);
        let by = m.seen(ls, &g, l.colours, (strong, &colours), fades);
        m.set_places(ls, l.places, &shown, Some(Mover::signed(&g, turns)));
        Mover::set_shapes(ls, &g, l.shapes, sizes, or(by, picture), None);
        c.mark(&g, waits);
        m.keep(ls, &g, &mut l);
        l.more = l.more.wrapping_add(32);
    }
    c.set(ls, c.begun_at, c.begun);
    c.set(ls, c.begun_at + 16, c.waited);
}

fn beam(ls: &mut Ls, m: &Mover, starts: bool) {
    let f = m.f;
    let mut l = m.lists(ls);
    let record = ls.w(m.record(ls).wrapping_add(0x40));
    if starts {
        let [a, b] = [0, 16].map(|by| ls.q(record.wrapping_add(by)).0);
        let [a, b] = [a, b].map(|way| angles(f, way, way));
        let ways = [a[0], a[1], b[0], b[1]];
        let (mut at, step) = (m.batch(ls, 0x330), m.batch(ls, 0x3E0));
        let from = m.batch(ls, TO);
        all_first(ls, &l);
        for i in 0..l.left {
            let x = run!(f, |o| less(o, at, from));
            at = run!(f, |o| plus(o, at, step));
            ls.set_q(l.more.wrapping_add(16 * i), Q(round_halves(x, ways)));
        }
    }
    let (here, there) = (m.batch(ls, HERE), m.batch(ls, 0x70));
    let both = run!(f, |o| middle(o, there, here));
    let [at, size] = m.shown(ls, [&both[..1], &both[1..]]);
    cover(ls, f, [WAITS << 16 | WAITS; 4], [at, size, 1]);
    let along = has([ls.w(m.settings); 4], 0x20_0000);
    let mut c = Chain::new(ls, m, record, 0x120, &l);
    let part = ls.q(m.own(ls).wrapping_add(0x20)).0;
    // The other sides: their places and both sides' ways.
    let others = |ls: &Ls, at: u32| {
        let from = m.batch(ls, FROM);
        [0, 1, 2, 3, 4, 5, 6, 7].map(|i| {
            let [place, ways] = halves(ls.q(at.wrapping_add(16 * i)).0);
            (point(run!(f, |o| plus(o, place, from))), ways)
        })
    };
    while let Some(mut g) = Mover::next(ls, &mut l) {
        let emitter = ls.q(m.state.wrapping_add(0xB0)).0;
        let near = m.placed(ls, l.places).0;
        let far = others(ls, l.more);
        let (next, next_far) = if l.left == 0 {
            (emitter, c.q(ls, 0x40))
        } else {
            let far = others(ls, l.more.wrapping_add(128))[0].0;
            (m.placed(ls, l.places.wrapping_add(64)).0[0], far)
        };
        let mut near = and_next(near, next, g.n);
        let mut far_side = and_next(far.map(|x| x.0), next_far, g.n);
        let sizes = m.sizes(ls, &mut g, true);
        let spins = m.turned(ls, &mut g, [[0; 4]; 2]);
        begin(&mut g, c.begun);
        let mut waits = None;
        if m.moves() {
            let waiting = c.wait(ls, m, &mut g);
            waits = Some(waiting);
            let v = m.flown(ls, &g, 8);
            let steps = m.steps(ls, &v, m.batch(ls, DRIFT));
            for (at, step) in near.iter_mut().zip(steps) {
                *at = run!(f, |o| plus(o, *at, step));
            }
            let joined = Chain::joined(ls, m, &g, l.left) as usize;
            for i in 0..g.n as usize {
                let mut ways = two_directions(f, far[i].1);
                let mut packed = far[i].1;
                let step = [0, 1, 2, 3].map(|j| steps[i][j] & along[j]);
                let mut sides = [near[i], run!(f, |o| plus(o, far_side[i], step))];
                let spin = word(spins, i);
                if spin & 0x7F80_0000 != 0 {
                    sides = run!(f, |o| spun(o, sides, part, ways[0], spin));
                    near[i] = sides[0];
                }
                if i < joined && half(waiting, i) != 0 && g.has(i, FIRST) {
                    for (j, next) in [near[i + 1], far_side[i + 1]].into_iter().enumerate() {
                        let near = [c.q(ls, 0x140 + 16 * j as u32), sides[j], next];
                        ways[j] = run!(f, |o| smoothed(o, near, ways[j], c.part));
                    }
                    let [a, b] = ways.map(|way| angles(f, way, way));
                    packed = [a[0], a[1], b[0], b[1]];
                }
                far_side[i] = sides[1];
                c.set(ls, 0x140, sides[0]);
                c.set(ls, 0x150, sides[1]);
                let from = m.batch(ls, TO);
                let x = run!(f, |o| less(o, sides[1], from));
                let to = l.more.wrapping_add(16 * i as u32);
                ls.set_q(to, Q(round_halves(x, packed)));
            }
        }
        let mut between = [[0; 4]; 8];
        let mut wide = [[0; 4]; 2];
        for i in 0..g.n as usize {
            let [at, size] = run!(f, |o| middle(o, far_side[i], near[i]));
            between[i] = at;
            wide[i / 4][i % 4] = size[0];
        }
        m.cover(ls, &g, &between, wide);
        let (picture, strong, colours) = m.looks(ls, &mut g, false);
        let fades = |ls: &Ls, i: usize, v: u32| m.by_plane(ls, near[i], v);
        let by = m.seen(ls, &g, l.colours, (strong, &colours), fades);
        let mut shown = [[0; 4]; 8];
        shown.copy_from_slice(&near[..8]);
        m.set_places(ls, l.places, &shown, None);
        Mover::set_shapes(ls, &g, l.shapes, sizes, or(by, picture), None);
        c.mark(&g, waits);
        m.keep(ls, &g, &mut l);
        l.more = l.more.wrapping_add(128);
    }
    c.set(ls, c.begun_at, c.begun);
    c.set(ls, c.begun_at + 16, c.waited);
}

/// A trail's settings: how long it may be, how far the particle goes and how much it bends before
/// another place is kept, how fast its picture turns and how many places there may be.
struct Trails {
    longest: u32,
    least: u32,
    aside: u32,
    bend: u32,
    most: u32,
    /// How many bytes a particle's places take.
    row: u32,
    /// The room its places are unpacked to, one quadword in.
    room: u32,
}

impl Trails {
    fn new(ls: &Ls, m: &Mover) -> Self {
        let own = m.own(ls);
        let at = |by: u32| ls.w(own.wrapping_add(by));
        Self {
            longest: at(0),
            least: at(0x10),
            aside: at(0x20),
            bend: at(0x30),
            most: at(0x60),
            row: m.more(ls, 0x690)[0],
            room: m.job(ls, 0x20)[0].wrapping_add(16),
        }
    }

    /// Moves the trail of the particle that went from `was` to `now` on, its `n` places packed at
    /// `row`. Returns how many it then has, and those in its middle and at its end.
    fn moved(&self, ls: &mut Ls, m: &Mover, row: u32, n: u32, ends: [W; 2]) -> (u32, W, W) {
        let f = m.f;
        let lots = |at: u32, end: u32| {
            (0..)
                .map(move |i| (at.wrapping_add(128 * i), 48 * i))
                .take_while(move |x| end > x.0)
        };
        for (at, by) in lots(self.room, self.room.wrapping_add(16 * n)) {
            let from = m.batch(ls, FROM);
            let v = vectors(ls, row.wrapping_add(by), 0);
            set_rows(ls, at, &v.map(|v| run!(f, |o| plus(o, v, from))));
        }
        let (mut at, mut n) = (self.room, n);
        if m.moves() {
            (at, n) = self.gone(ls, m, n, ends);
        }
        let q = |ls: &Ls, i: u32| ls.q(at.wrapping_add(i << 4)).0;
        let middle = q(
            ls,
            n.wrapping_add(1)
                .cast_signed()
                .wrapping_shr(1)
                .cast_unsigned(),
        );
        let end = q(ls, n.wrapping_sub(1));
        for (at, by) in lots(at, at.wrapping_add(16 * n)) {
            let to = m.batch(ls, TO);
            let v = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| ls.q(at.wrapping_add(16 * i)).0);
            let v = v.map(|v| run!(f, |o| less(o, v, to)));
            set_rows(ls, at, &v);
            pack_vectors(ls, row.wrapping_add(by), &v);
        }
        (n, middle, end)
    }

    /// The trail after the frame: where it starts and how many places it has.
    fn gone(&self, ls: &mut Ls, m: &Mover, n: u32, [was, now]: [W; 2]) -> (u32, u32) {
        let f = m.f;
        let (mut at, mut n) = (self.room, n);
        let q = |ls: &Ls, at: u32, i: u32| ls.q(at.wrapping_add(16 * i)).0;
        let near = [now, q(ls, at, 0), q(ls, at, u32::from(n > 1))];
        // With a single place almost any move gets another.
        let least = if n == 1 { 0x38D1_0000 } else { self.least };
        if run!(f, |o| trails(o, near, [least, self.aside, self.bend])) {
            at = at.wrapping_sub(16);
            ls.set_q(at, Q(was));
            n = (n + 1).min(self.most);
        }
        if run!(f, |o| more(o, m.more(ls, 0x110)[0], 0)) {
            let drift = m.batch(ls, DRIFT);
            for i in 0..n {
                let x = q(ls, at, i);
                let x = run!(f, |o| plus(o, x, drift));
                ls.set_q(at.wrapping_add(16 * i), Q(x));
            }
        }
        if run!(f, |o| more(o, self.longest, 0)) {
            let (mut from, mut far) = (now, 0);
            for i in 0..n {
                let to = q(ls, at, i);
                let (sum, cut) = run!(f, |o| trailed(o, from, to, far, self.longest));
                (from, far) = (to, sum);
                if run!(f, |o| more(o, far, self.longest)) {
                    ls.set_q(at.wrapping_add(16 * i), Q(cut));
                    n = i + 1;
                    break;
                }
            }
        }
        (at, n)
    }
}

fn trail(ls: &mut Ls, m: &Mover, starts: bool) {
    let f = m.f;
    let mut l = m.lists(ls);
    let t = Trails::new(ls, m);
    let speed = ls.q(m.own(ls).wrapping_add(0x40)).0;
    if starts {
        // Each one's trail is just where it is; its turn starts at nothing if it turns.
        let turns = speed.map(|x| if x & 0x7F80_0000 == 0 { 0 } else { 0xFF });
        for i in 0..l.left.div_ceil(8) {
            let round = l.record.wrapping_add(RECORD * i + ROUNDS + 32);
            let [a, b, ..] = ls.q(round).0;
            ls.set_q(round, Q([a, b, 0x0101_0101, 0x0101_0101]));
        }
        for i in 0..l.left.div_ceil(8) * 4 {
            if 2 * i >= l.left {
                break;
            }
            let at = l.places.wrapping_add(16 * i);
            let x = ls.q(at).0;
            ls.set_q(at, Q([x[0], x[1] & !turns[1], x[2], x[3] & !turns[3]]));
            let row = l.more.wrapping_add(2 * i * t.row);
            ls.set_q(row, Q(x));
            ls.set_q(row.wrapping_add(t.row), Q([x[2], x[3], 0, 0]));
        }
    }
    let step = run!(f, |o| times(o, m.time, speed));
    let drift = if ls.w(m.settings) & 0x80_0000 == 0 {
        m.batch(ls, DRIFT)
    } else {
        ls.q(m.state.wrapping_add(0xD0)).0
    };
    while let Some(mut g) = Mover::next(ls, &mut l) {
        let (mut places, angles) = m.placed(ls, l.places);
        let was = places;
        let angles = angles.map(|x| run!(f, |o| rounded_off(o, x, step)));
        let sizes = m.sizes(ls, &mut g, false);
        if m.moves() {
            m.wait(ls, &mut g);
            let v = m.flown(ls, &g, g.n);
            let steps = m.steps(ls, &v, drift);
            for i in 0..g.n as usize {
                places[i] = run!(f, |o| plus(o, places[i], steps[i]));
            }
        }
        let mut counts = bytes(g.rounds[2], 1);
        let (mut middles, mut ends) = ([[0; 4]; 8], [[0; 4]; 8]);
        for i in 0..g.n as usize {
            let n = half(counts, i);
            let (n, middle, end) = t.moved(ls, m, l.more, n, [was[i], places[i]]);
            counts = eight(|j| if i == j { n & 0xFF } else { half(counts, j) });
            (middles[i], ends[i]) = (middle, end);
            l.more = l.more.wrapping_add(t.row);
        }
        set_bytes(&mut g.rounds[2], 1, counts);
        m.cover_lines(ls, &g, [&places, &middles], sizes);
        m.cover_lines(ls, &g, [&middles, &ends], sizes);
        let (picture, strong, colours) = m.looks(ls, &mut g, false);
        let fades = |ls: &Ls, i: usize, v: u32| m.by_plane(ls, places[i], v);
        let by = m.seen(ls, &g, l.colours, (strong, &colours), fades);
        m.set_places(ls, l.places, &places, Some(angles));
        Mover::set_shapes(ls, &g, l.shapes, sizes, or(by, picture), None);
        m.keep(ls, &g, &mut l);
    }
}

/// Places a line's other end for each new particle, by the settings' own shape, size and turn.
fn other_ends(ls: &mut Ls, m: &Mover, own: u32, l: &Lists) {
    let f = m.f;
    let q = |ls: &Ls, by: u32| ls.q(own.wrapping_add(by)).0;
    let face = q(ls, 0x110)[0];
    let (mut size, grows) = (m.batch(ls, 0x340), m.batch(ls, 0x3F0));
    let frame = m.batch.wrapping_add(0x1D0);
    let shape = m.more.wrapping_add(0x70);
    let kept = [0, 1, 2, 3].map(|i| ls.q(frame.wrapping_add(16 * i)).0);
    let kept_shape = rows(ls, shape);
    let turned = face_rows(face, rows(ls, frame), rows(ls, m.job.wrapping_add(0x120)));
    set_rows(ls, frame, &turned);
    let there = m.batch(ls, 0x70);
    ls.set_q(m.batch.wrapping_add(HERE), Q(there));
    set_rows(ls, shape, &[0xE0, 0xF0, 0x100].map(|by| q(ls, by)));
    for i in 0..l.left.div_ceil(8) {
        let n = (l.left - 8 * i).min(8) as usize;
        let (part, varies) = (q(ls, 0xC0), q(ls, 0xD0));
        let two = [size, run!(f, |o| plus(o, size, grows))];
        size = run!(f, |o| plus(o, two[1], grows));
        let two = two.map(|size| {
            let x = run!(f, |o| times(o, size, part));
            let random = super::parent::next_signed(ls);
            run!(f, |o| varied(o, varies, x, random))
        });
        let to = [m.room, m.room.wrapping_add(128)];
        places(ls, f, two, to);
        let from = m.batch(ls, FROM);
        let mut at = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| ls.q(to[0].wrapping_add(16 * i)).0);
        for at in &mut at[..n] {
            let x = run!(f, |o| less(o, *at, from));
            *at = run!(f, |o| plus(o, x, there));
        }
        pack_vectors(ls, l.more.wrapping_add(48 * i), &at);
    }
    set_rows(ls, frame, &kept);
    set_rows(ls, shape, &kept_shape);
}

/// The most of the four words of `x` and of `so_far`, in each.
#[inline(always)]
fn greatest<L: Lanes>(o: &mut L, [a, b]: Pair, so_far: W) -> W {
    let x = most(o, a, b);
    let x = most(o, x, [x[2], x[3], x[0], x[1]]);
    let x = most(o, x, [x[1], x[2], x[3], x[0]]);
    most(o, x, so_far)
}

fn lines(ls: &mut Ls, m: &Mover, starts: bool) {
    let f = m.f;
    let mut l = m.lists(ls);
    let own = m.own(ls);
    let record = ls.w(m.record(ls).wrapping_add(0x40));
    if starts {
        other_ends(ls, m, own, &l);
    }
    let is = |ls: &Ls, bit: u32| ls.w(m.settings) & bit != 0;
    if m.moves() && is(ls, 0x10_0000) {
        // The emitter's own picture is another one every frame.
        let picks = m.setting(ls, 0x180)[0] & 0xFFFF;
        let pick = ((next_bits(ls)[0] & 0xFFFF) * picks) >> 16;
        let at = m.job(ls, 0x10)[0].wrapping_add(0x30);
        let mut x = ls.q(at).0;
        x[2] = x[2] & !0xFF00 | (pick & 0xFF) << 8;
        ls.set_q(at, Q(x));
    }
    let back = if is(ls, 0x80_0000) { SIGN } else { 0 };
    let redrawn = [(0x8_0000, MIRRORED), (0x4_0000, OTHER_WAY)]
        .into_iter()
        .filter(|x| is(ls, x.0))
        .fold(0, |bits, x| bits | x.1);
    let mut widest = [0; 4];
    while let Some(mut g) = Mover::next(ls, &mut l) {
        let mut tails = vectors(ls, l.more, 0);
        let (mut places, angles) = m.placed(ls, l.places);
        let (from, come) = (m.batch(ls, FROM), ls.q(record.wrapping_add(0x10)).0);
        let mut ends = tails.map(|x| {
            let x = run!(f, |o| plus(o, x, from));
            point(run!(f, |o| plus(o, x, come)))
        });
        let sizes = m.sizes(ls, &mut g, false);
        widest = run!(f, |o| greatest(o, sizes, widest));
        if m.moves() {
            m.wait(ls, &mut g);
            let v = m.flown(ls, &g, g.n);
            let (step, drift) = (m.batch(ls, STEP), m.batch(ls, DRIFT));
            let to = m.batch(ls, TO);
            for i in 0..g.n as usize {
                let there = v[i].map(|x| x ^ back);
                let [a, b] = [v[i], there].map(|v| run!(f, |o| times_plus(o, v, step, drift)));
                places[i] = run!(f, |o| plus(o, places[i], a));
                let end = run!(f, |o| plus(o, ends[i], b));
                tails[i] = run!(f, |o| less(o, end, to));
                ends[i] = point(end);
            }
            pack_vectors(ls, l.more, &tails);
            let random = next_bits(ls);
            g.flags = pairs(g.flags, random, |x, r| x & !redrawn | r & redrawn);
        }
        m.cover_lines(ls, &g, [&places, &ends], sizes);
        let angles = without_signs(angles).map(|x| run!(f, |o| from_line(o, x)));
        let angles = m.turned(ls, &mut g, angles);
        let angles = angles.map(|x| run!(f, |o| to_line(o, x)));
        let (picture, strong, colours) = m.looks(ls, &mut g, false);
        let fades = |ls: &Ls, i: usize, v: u32| m.by_line(ls, places[i], tails[i], v);
        let by = m.seen(ls, &g, l.colours, (strong, &colours), fades);
        m.set_places(ls, l.places, &places, Some(Mover::signed(&g, angles)));
        Mover::set_shapes(ls, &g, l.shapes, sizes, or(by, picture), None);
        m.keep(ls, &g, &mut l);
        l.more = l.more.wrapping_add(48);
    }
    if ls.w(l.at) != 0 || ls.w(m.batch.wrapping_add(NEW)) != 0 {
        let ends = [m.batch(ls, HERE), m.batch(ls, 0x70)];
        let [a, b, size] = m.shown(ls, [&ends[..1], &ends[1..], &[widest, [0; 4]]]);
        cover_lines(ls, f, [WAITS << 16 | WAITS; 4], [a, b, size, 1]);
    }
}
