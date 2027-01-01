//! Things that go along a path (the effects job's programs BE3880 and BE7280): one from its first
//! point to its last, and one whose last point leads back to its first.
//!
//! A path is 16 bytes, by offset: 04 how many points it has (h), 08 its length. A point is its place, and how far along the path it is in the last word. Where a thing is on the
//! path is a number of points, 1.5 being the middle between the second and the third.
//!
//! A thing is 144 bytes, by offset: 04 the path, 08 its points, 0C flags, 10 how much it stays
//! upright, 14 how far it bobs, 18 how long it takes to, 1C how fast time goes for it, 20 how far
//! round it the path is smoothed, 24 its acceleration (0 for at once), 28 how hard it brakes (0 for
//! not at all), 2C its speed, 30, 40 and 50 its axes, 60 its place, 70 how long it has bobbed, 74 how
//! fast it is now, 78 where it is on the path, 7C where it stops (less than 0 for nowhere), 80 how far
//! it leans into a turn and 84 how fast that changes.

use perihelion_runtime::spu::float::{Fpu, fcgt};
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::super::fields::{LockMfc, from_int, from_uint, half, to_int, to_uint};
use super::super::lanes::{HALF, Lanes, ONE, SIGN, run};
use super::super::particles::parent::{clamp, cross, inverse_length, sin_cos, splat, sum, words};
use super::super::simd::{inlined, map};
use super::super::spu_ops::W;
use super::ops::{ABOVE_ONE, NO_W, Record, UP, dot, fms, gt, length, over, root};
use super::transfer;

const THING: u32 = 144;
/// What of a thing is written back: from its axes on.
const WRITTEN: u32 = 48;

/// Farther than any path is long.
const FAR: u32 = 0x4974_2400;
const TINY: u32 = 0x33D6_0000;
const TENTH: u32 = 0x3DCC_CCCC;
const THREE_HALVES: u32 = 0x3FC0_0000;
const ROOT_TWO: u32 = 0x3FB5_04F3;
const PI: u32 = 0x4049_0FDA;
const HALF_PI: u32 = 0x3FC9_0FDA;
const TURN: u32 = 0x40C9_0FDA;
const PER_TURN: u32 = 0x3E22_F983;
/// The time step of a thing that doesn't go by the game's.
const OWN_STEP: u32 = 0x3D07_2B02;
const X_AXIS: W = [ONE, 0, 0, 0];

/// How many points shorter than 1 a thing goes past in a step before it stops at the next.
const MOST_SHORT: u32 = 100;
/// The most points a thing goes past in a step. The original goes on for ever on a path without a
/// length.
const MOST_POINTS: u32 = 0x1_0000;

/// The offsets in a thing.
mod has {
    pub const PATH: usize = 4;
    pub const POINTS: usize = 8;
    pub const FLAGS: usize = 0xC;
    pub const UPRIGHT: usize = 0x10;
    pub const BOBS: usize = 0x14;
    pub const BOB_TIME: usize = 0x18;
    pub const TIME: usize = 0x1C;
    pub const SMOOTH: usize = 0x20;
    pub const SPEEDS_UP: usize = 0x24;
    pub const BRAKES: usize = 0x28;
    pub const SPEED: usize = 0x2C;
    pub const ACROSS: usize = 0x30;
    pub const UP: usize = 0x40;
    pub const ALONG: usize = 0x50;
    pub const PLACE: usize = 0x60;
    pub const BOBBED: usize = 0x70;
    pub const NOW: usize = 0x74;
    pub const AT: usize = 0x78;
    pub const STOP: usize = 0x7C;
    pub const LEAN: usize = 0x80;
    pub const LEANS: usize = 0x84;
}

/// A thing's flags: it has a path, goes backwards, is only moved and not turned, is on a smoothed
/// path, and goes by [`OWN_STEP`].
const ON_PATH: u32 = 2;
const BACK: u32 = 8;
const ONLY_MOVED: u32 = 0x20;
const SMOOTHED: u32 = 0x40;
const OWN_TIME: u32 = 0x80;

type Thing = Record<9>;

/// What the programs are started with.
pub struct Call {
    /// The path's last point leads to its first.
    pub closed: bool,
    /// Its stack's lowest address, where a thing and a path are kept.
    pub frame: u32,
    /// In local store: + 00 the time step, + 04 the least speed, + 08 the most lean, + 0C and 10 how
    /// fast it changes, at most, and how fast that does.
    pub traits: u32,
    /// In local store: the things' addresses, and which of them there are to do (halves).
    pub things: u32,
    pub which: u32,
    pub count: u32,
    /// How far from its address a thing is.
    pub past: u32,
    /// Local store for a path's points.
    pub room: u32,
    /// For the things coming in, the paths and the things going out.
    pub tags: [u32; 3],
}

/// The bytes a call's [`Call::frame`] has.
pub const STACK: u32 = 1376;

/// What the traits say.
struct Traits {
    step: u32,
    least: u32,
    lean: u32,
    lean_speed: u32,
    lean_push: u32,
}

/// The path in local store.
struct Path {
    closed: bool,
    /// Its address in main memory.
    from: u32,
    points: u32,
    count: u32,
    length: u32,
    /// From the last point to the first.
    gap: u32,
}

impl Path {
    /// Point `i`, or the last.
    const fn at_most(&self, i: u32) -> u32 {
        let last = self.count.wrapping_sub(1);
        let over = last.wrapping_sub(i).cast_signed();
        i.wrapping_add(if over < 0 { over.cast_unsigned() } else { 0 })
    }

    /// Point `i` of a closed path, from one time round before to one after.
    const fn round(&self, i: u32) -> u32 {
        let n = self.count;
        let i = if i >= n.wrapping_neg() {
            i.wrapping_add(n)
        } else {
            i
        };
        if i >= n { i.wrapping_sub(n) } else { i }
    }

    const fn after(&self, i: u32) -> u32 {
        if self.closed {
            self.round(i.wrapping_add(1))
        } else {
            self.at_most(i.wrapping_add(1))
        }
    }

    fn point(&self, ls: &Ls, i: u32) -> W {
        ls.q(self.points.wrapping_add(i << 4)).0
    }

    /// From point `i` to the next.
    #[inline(always)]
    fn piece<L: Lanes>(&self, o: &mut L, ls: &Ls, i: u32) -> L::V {
        let i = self.at_most(i);
        let next = self.after(i);
        if self.closed && next == 0 {
            return L::dup(self.gap);
        }
        let [from, to] = [i, next].map(|i| L::dup(self.point(ls, i)[3]));
        o.fs(to, from)
    }

    /// How far along the path `at` is.
    #[inline(always)]
    fn way<L: Lanes>(&self, o: &mut L, ls: &Ls, at: L::V) -> L::V {
        let (i, part) = split(o, at);
        let piece = self.piece(o, ls, i);
        let from = L::dup(self.point(ls, self.at_most(i))[3]);
        o.fma(part, piece, from)
    }

    /// The path at `at`, and which way it goes there.
    #[inline(always)]
    fn place<L: Lanes>(&self, o: &mut L, ls: &Ls, at: L::V) -> (L::V, L::V) {
        let (i, part) = split(o, at);
        let from = L::v(self.point(ls, i));
        let to = L::v(self.point(ls, self.after(i)));
        let way = o.fs(to, from);
        (o.fma(way, part, from), way)
    }

    /// `far` without the times round, or no more than the path's length.
    #[inline(always)]
    fn within<L: Lanes>(&self, o: &mut L, far: L::V) -> L::V {
        let long = L::dup(self.length);
        if self.closed {
            let times = over(o, far, long);
            let times = floor::<L>(times);
            o.fnms(long, times, far)
        } else {
            clamp::<L>(far, L::dup(0), long)
        }
    }

    /// `far` on from `at`, no farther than an open path's end.
    #[inline(always)]
    fn on<L: Lanes>(&self, o: &mut L, ls: &Ls, at: L::V, far: L::V) -> L::V {
        let zero = L::dup(0);
        let mut far = self.within(o, far);
        let (mut i, mut part) = split(o, at);
        let mut piece = self.piece(o, ls, i);
        let rest = o.fs(L::dup(ONE), part);
        // What is still to be taken off `far`.
        let mut gone = o.fm(piece, rest);
        if !gt::<L>(gone, far) {
            part = zero;
            i = self.after(i);
            let mut short = 0u32;
            for _ in 0..MOST_POINTS {
                if self.closed {
                    let next = self.piece(o, ls, i);
                    short += u32::from(to_int(words::<L>(next)[0], 0).cast_signed() <= 0);
                    let many = short > MOST_SHORT;
                    far = if many { zero } else { o.fs(far, gone) };
                    piece = if many { L::dup(TENTH) } else { next };
                    if gt::<L>(next, far) {
                        i = self.round(i.wrapping_add(u32::from(many)));
                        break;
                    }
                    gone = next;
                } else {
                    far = o.fs(far, gone);
                    if i == self.count.wrapping_sub(1) {
                        far = zero;
                        break;
                    }
                    piece = self.piece(o, ls, i);
                    if gt::<L>(piece, far) {
                        break;
                    }
                    gone = piece;
                }
                i = self.after(i);
            }
        }
        let more = part_of(o, far, piece);
        let part = o.fa(part, more);
        self.point_and(o, i, part)
    }

    /// `far` back from `at`, no farther than an open path's start.
    #[inline(always)]
    fn back<L: Lanes>(&self, o: &mut L, ls: &Ls, at: L::V, far: L::V) -> L::V {
        let zero = L::dup(0);
        let mut far = self.within(o, far);
        let (mut i, mut part) = split(o, at);
        let mut piece = self.piece(o, ls, i);
        let mut gone = o.fm(piece, part);
        if !gt::<L>(gone, far) {
            part = zero;
            for _ in 0..MOST_POINTS {
                far = o.fs(far, gone);
                if !self.closed && i == 0 {
                    far = zero;
                    break;
                }
                i = i.wrapping_sub(1);
                if self.closed {
                    i = self.round(i);
                }
                piece = self.piece(o, ls, i);
                if gt::<L>(piece, far) {
                    part = L::dup(ONE);
                    break;
                }
                gone = piece;
            }
        }
        let less = part_of(o, far, piece);
        let part = o.fs(part, less);
        self.point_and(o, i, part)
    }

    /// `part` past point `i`, a time round less at the end.
    #[inline(always)]
    fn point_and<L: Lanes>(&self, o: &mut L, i: u32, part: L::V) -> L::V {
        let at = o.fa(part, L::dup(from_uint(i)));
        let count = L::dup(from_uint(self.count));
        if gt::<L>(count, at) {
            at
        } else {
            o.fs(at, count)
        }
    }

    /// Brings the path at `from` to the frame and its points to the room.
    fn load(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, call: &Call, points: u32) {
        let (header, tag) = (call.frame + THING, call.tags[1]);
        transfer(ls, mfc, header, self.from, 16, tag, cmd::GET);
        mfc.wait_all(1 << tag);
        self.count = half(ls, header + 4);
        transfer(ls, mfc, self.points, points, self.count * 16, tag, cmd::GET);
        mfc.wait_all(1 << tag);
        if self.count <= 1 {
            self.length = 0;
            return;
        }
        let o = &mut { f };
        self.length = ls.w(header + 8);
        if self.closed {
            // As in the original, with the gap of the path before.
            self.length = f.fa(self.gap, self.length);
        }
        let way = o.fs4(self.point(ls, self.count - 1), self.point(ls, 0));
        let square = dot(o, way, way);
        self.gap = words::<Fpu>(length(o, square))[0];
    }
}

/// `x` rounded down.
#[inline(always)]
fn floor<L: Lanes>(x: L::V) -> L::V {
    /// From here on there are only whole numbers.
    const WHOLE: u32 = 0x4B00_0000;
    let x = L::w(x)[0];
    if x & !SIGN >= WHOLE {
        return L::dup(x);
    }
    let whole = to_int(x, 0);
    let less = fcgt(from_int(whole), x) != 0;
    L::dup(from_int(whole.wrapping_sub(u32::from(less))))
}

/// The point before `at`, and what is left.
#[inline(always)]
fn split<L: Lanes>(o: &mut L, at: L::V) -> (u32, L::V) {
    (to_uint(L::w(at)[0], 0), o.fs(at, floor::<L>(at)))
}

#[inline(always)]
fn none<L: Lanes>(x: L::V) -> bool {
    L::w(L::flush(x))[0] & !SIGN == 0
}

/// `far / piece`, or 0 on a piece without a length.
#[inline(always)]
fn part_of<L: Lanes>(o: &mut L, far: L::V, piece: L::V) -> L::V {
    if none::<L>(piece) {
        L::dup(0)
    } else {
        over(o, far, piece)
    }
}

#[inline(always)]
fn minus<L: Lanes>(x: L::V) -> L::V {
    L::xor(L::flush(x), L::dup(SIGN))
}

#[inline(always)]
fn size<L: Lanes>(x: L::V) -> L::V {
    L::and(x, L::dup(!SIGN))
}

/// `y / x`'s angle, all the way round.
#[inline(always)]
fn angle<L: Lanes>(o: &mut L, y: L::V, x: L::V) -> L::V {
    let c = L::dup;
    let guess = L::recip(x);
    let near = o.fm(y, guess);
    let left = o.fnms(x, guess, c(ABOVE_ONE));
    let slope = L::flush(o.fma(left, near, near));
    let steep = L::gt_spu(size::<L>(slope), c(ONE));
    // Of a steep one, a quarter less the inverse's.
    let safe = L::sel(steep, slope, c(ONE));
    let guess = L::recip(safe);
    let left = o.fnms(safe, guess, c(ABOVE_ONE));
    let inverse = o.fma(left, guess, guess);
    let quarter = L::or(L::and(slope, c(SIGN)), c(HALF_PI));
    let z = L::sel(steep, minus::<L>(inverse), slope);
    let base = o.fa(z, L::and(quarter, steep));

    let z2 = o.fm(z, z);
    let a = o.fma(z2, c(0x3B3B_D74A), c(0xBC84_6E02));
    let b = o.fma(z2, c(0xBE11_7FC7), c(0x3E4C_BBE5));
    let (z3, z4) = (o.fm(z2, z), o.fm(z2, z2));
    let a = o.fma(a, z2, c(0x3D2F_C1FE));
    let b = o.fma(b, z2, c(0xBEAA_AA6C));
    let z8 = o.fm(z4, z4);
    let a = o.fma(a, z2, c(0xBD9A_3174));
    let b = o.fma(b, z3, base);
    let z9 = o.fm(z8, z);
    let a = o.fma(a, z2, c(0x3DDA_3D83));
    let r = o.fma(a, z9, b);
    if gt::<L>(c(0), x) {
        let half = if gt::<L>(c(0), y) { PI | SIGN } else { PI };
        o.fa(c(half), r)
    } else {
        r
    }
}

/// An angle from half a turn back to half a turn on.
#[inline(always)]
fn half_round<L: Lanes>(o: &mut L, x: L::V) -> L::V {
    let turns = o.fma(x, L::dup(PER_TURN), L::dup(HALF));
    let whole = floor::<L>(turns);
    if none::<L>(whole) {
        return x;
    }
    let part = o.fs(turns, whole);
    fms(o, part, L::dup(TURN), L::dup(PI))
}

/// How something gets nearer to where it should be: how fast it may go, and get faster.
struct Reach<V> {
    step: V,
    most: V,
    push: V,
}

impl<V: Copy> Reach<V> {
    /// How far of `far` it goes in the step from the speed `now`, and its speed after.
    #[inline(always)]
    fn go<L: Lanes<V = V>>(&self, o: &mut L, far: V, now: V) -> (V, V) {
        let c = L::dup;
        let zero = c(0);
        let sign = |yes: bool| c(if yes { ONE } else { ONE | SIGN });
        let Self { most, push, .. } = *self;
        let (mut step, mut now) = (self.step, now);
        // The middle of two speeds, for as long as `time`, and what was gone before.
        let gone = |o: &mut L, a: V, b: V, time: V, before: V| {
            let both = o.fa(a, b);
            let middle = o.fm(both, c(HALF));
            o.fma(time, middle, before)
        };

        let ahead = gt::<L>(now, zero);
        let mut way = sign(ahead);
        let mut fast = o.fm(way, now);
        let to = if none::<L>(far) {
            sign(!ahead)
        } else {
            sign(gt::<L>(far, zero))
        };
        let (mut done, mut left) = (zero, far);
        let same = o.fm(way, to);
        if gt::<L>(zero, same) {
            // The wrong way: it stops first.
            let time = over(o, fast, push);
            if !gt::<L>(step, time) {
                let less = o.fm(step, push);
                let next = o.fnms(way, less, now);
                return (gone(o, now, next, step, zero), next);
            }
            step = o.fs(step, time);
            done = gone(o, now, zero, time, zero);
            left = o.fs(far, done);
            (way, fast, now) = (to, zero, zero);
        }
        if gt::<L>(fast, most) {
            // Too fast: it slows down first.
            let more = o.fs(fast, most);
            let time = over(o, more, push);
            if gt::<L>(time, step) {
                let less = o.fm(step, push);
                let next = o.fnms(way, less, now);
                return (gone(o, now, next, step, done), next);
            }
            let next = o.fm(way, most);
            step = o.fs(step, time);
            done = gone(o, now, next, time, done);
            left = o.fs(far, done);
            (fast, now) = (most, next);
        }

        let left = size::<L>(left);
        let more = o.fm(step, push);
        let next = o.fma(way, more, now);
        let next = clamp::<L>(next, minus::<L>(most), most);
        let both = o.fa(now, next);
        let middle = o.fm(both, c(HALF));
        let go = o.fm(step, middle);
        let go = o.fm(to, go);
        let go = L::sel(L::gt_spu(left, go), go, left);
        let go = o.fma(go, to, done);
        // Whether it can still stop in time from there.
        let brake = over(o, size::<L>(next), push);
        let half = o.fm(next, c(HALF));
        let brake = size::<L>(o.fm(brake, half));
        let rest = size::<L>(o.fs(far, go));
        if !gt::<L>(brake, rest) {
            return (go, next);
        }

        // It gets faster up to where it has to brake, and brakes.
        let twice = o.fa(push, push);
        let square = o.fm(now, now);
        let square = o.fma(left, twice, square);
        let square = o.fm(push, square);
        let square = over(o, square, twice);
        let top = root(o, size::<L>(square));
        let top = L::sel(L::gt_spu(top, fast), top, fast);
        let more = o.fs(top, fast);
        let time = over(o, more, push);
        let top = o.fm(way, top);
        let rest = o.fs(step, time);
        let less = o.fm(push, rest);
        let next = o.fnms(way, less, top);
        let still = o.fm(way, next);
        if gt::<L>(zero, still) {
            return (far, zero);
        }
        let done = gone(o, now, top, time, done);
        (gone(o, top, next, rest, done), next)
    }
}

/// How fast the thing goes now, and where it stops.
#[inline(always)]
fn speed<L: Lanes>(
    o: &mut L,
    ls: &Ls,
    traits: &Traits,
    path: &Path,
    it: &mut Thing,
    step: L::V,
) -> (L::V, u32) {
    let c = L::dup;
    let zero = c(0);
    let back = it.w(has::FLAGS) & BACK != 0;
    let toward = |x: L::V| if back { minus::<L>(x) } else { x };
    let [most, brakes, speeds_up] = [has::SPEED, has::BRAKES, has::SPEEDS_UP].map(|at| c(it.w(at)));
    let (at, mut stop) = (c(it.w(has::AT)), it.w(has::STOP));
    let now = c(it.w(has::NOW));

    // What it needs to stop, and how far that is.
    let need = if gt::<L>(brakes, zero) {
        let time = over(o, most, brakes);
        let half = o.fm(most, c(HALF));
        o.fm(half, time)
    } else {
        zero
    };
    let mut left = c(FAR);
    if fcgt(0, stop) == 0 {
        let here = path.way(o, ls, at);
        let there = path.way(o, ls, c(stop));
        let mut far = o.fs(there, here);
        if path.closed && gt::<L>(zero, far) {
            far = o.fa(far, c(path.length));
        }
        far = toward(far);
        if path.closed && gt::<L>(zero, far) {
            far = o.fa(far, c(path.length));
        }
        if !gt::<L>(zero, far) {
            left = far;
        }
    }
    if !path.closed {
        let here = path.way(o, ls, at);
        let (far, end) = if back {
            (here, zero)
        } else {
            let end = o.fs(c(from_uint(path.count)), c(ONE));
            let there = path.way(o, ls, end);
            (o.fs(there, here), end)
        };
        if !gt::<L>(far, left) {
            left = far;
            stop = words::<L>(end)[0];
        }
    }

    let (kept, speed) = if gt::<L>(need, left) {
        // As fast as it may still go there. It never gets faster here, and not too slow.
        let part = over(o, left, need);
        let v = o.fm(part, most);
        let v = o.fm(toward(c(ONE)), v);
        let least = c(traits.least);
        if back {
            let v = L::sel(L::gt_spu(v, zero), zero, v);
            let v = L::sel(L::gt_spu(v, now), v, now);
            let least = minus::<L>(least);
            let s = L::sel(L::gt_spu(v, least), least, v);
            let most = minus::<L>(most);
            (v, L::sel(L::gt_spu(s, most), s, most))
        } else {
            let v = clamp::<L>(v, zero, now);
            (v, clamp::<L>(v, least, most))
        }
    } else if gt::<L>(speeds_up, zero) {
        let far = o.fs(toward(most), now);
        let way = c(if gt::<L>(far, zero) { ONE } else { ONE | SIGN });
        let far = o.fm(way, far);
        let more = o.fm(step, speeds_up);
        let more = L::sel(L::gt_spu(more, far), far, more);
        let v = o.fma(way, more, now);
        (v, v)
    } else {
        // Without an acceleration, ahead even if it goes back.
        (most, most)
    };
    it.set_w(has::NOW, words::<L>(kept)[0]);
    (speed, stop)
}

/// The path round `at`, smoothed over `far` to both sides, and which way it goes.
#[inline(always)]
fn smooth<L: Lanes>(o: &mut L, ls: &Ls, path: &Path, at: L::V, far: L::V) -> (L::V, L::V) {
    let c = L::dup;
    let wide = o.fm(far, c(THREE_HALVES));
    let near = o.fm(far, c(HALF));
    let all = [
        path.back(o, ls, at, wide),
        path.back(o, ls, at, near),
        path.on(o, ls, at, near),
        path.on(o, ls, at, wide),
    ];
    let [p, q, r, s] = map!(all, |at| path.place(o, ls, at).0);
    let mut middle = inlined!(|a, b| {
        let both = o.fa(a, b);
        let v = o.fm(both, c(HALF));
        L::sel(L::v(NO_W), v, a)
    });
    let (p, q, r) = (middle(p, q), middle(q, r), middle(r, s));
    let (p, q) = (middle(p, q), middle(q, r));
    let place = middle(p, q);
    let way = L::and(o.fs(q, p), L::v(NO_W));
    (place, way)
}

/// A thing's step.
#[inline(always)]
fn thing<L: Lanes>(o: &mut L, ls: &Ls, traits: &Traits, path: &Path, mut it: Thing) -> Thing {
    let c = L::dup;
    let zero = c(0);
    let flags = it.w(has::FLAGS);
    let step = if flags & OWN_TIME != 0 {
        OWN_STEP
    } else {
        traits.step
    };
    let step = o.fm(c(step), c(it.w(has::TIME)));
    let (speed, stop) = speed(o, ls, traits, path, &mut it, step);
    let old = c(it.w(has::AT));
    let at = if gt::<L>(speed, zero) {
        let far = o.fm(speed, step);
        path.on(o, ls, old, far)
    } else if gt::<L>(zero, speed) {
        let far = o.fm(step, minus::<L>(speed));
        path.back(o, ls, old, far)
    } else {
        old
    };
    it.set_w(has::AT, words::<L>(at)[0]);
    if fcgt(0, stop) == 0 && reached::<L>(flags & BACK != 0, old, at, c(stop)) {
        it.set_w(has::AT, stop);
        it.set_w(has::NOW, 0);
    }

    // It is smoothed and bobs by how fast it goes.
    let part = part_of(o, c(it.w(has::NOW)), c(it.w(has::SPEED)));
    let at = c(it.w(has::AT));
    let mut way = L::v(it.q(has::ALONG));
    let place = if flags & SMOOTHED == 0 {
        path.place(o, ls, at).0
    } else {
        let far = c(it.w(has::SMOOTH));
        let much = o.fm(part, far);
        let far = clamp::<L>(much, c(ONE), far);
        let (place, to) = smooth(o, ls, path, at, far);
        if flags & ONLY_MOVED == 0 {
            let square = dot(o, to, to);
            let one = inverse_length(o, square);
            way = o.fm(to, one);
        }
        place
    };
    it.set_q(has::PLACE, words::<L>(place));
    if flags & ONLY_MOVED != 0 {
        return it;
    }
    let bobs = c(it.w(has::BOBS));
    if gt::<L>(bobs, zero) {
        let time = o.fa(c(it.w(has::BOBBED)), step);
        it.set_w(has::BOBBED, words::<L>(time)[0]);
        let turn = o.fm(time, c(TURN));
        let turn = over(o, turn, c(it.w(has::BOB_TIME)));
        let (up, _) = sin_cos(o, turn);
        let rest = o.fs(c(ONE), part);
        let much = o.fm(rest, bobs);
        let y = o.fma(up, much, splat::<1, L>(place));
        it.set_w(has::PLACE + 4, words::<L>(y)[0]);
    }
    lean(o, traits, &mut it, way, step);
    it
}

/// Whether it came past `stop`, from `old` to `at`.
#[inline(always)]
fn reached<L: Lanes>(back: bool, old: L::V, at: L::V, stop: L::V) -> bool {
    let past = |a: L::V, b: L::V| if back { gt::<L>(b, a) } else { gt::<L>(a, b) };
    // It also came past the path's end when it is before where it was.
    let round = past(old, at);
    if past(stop, at) {
        round && !past(old, stop)
    } else {
        round || !past(old, stop)
    }
}

/// The thing's axes, the way it goes and leaning into its turn.
#[inline(always)]
fn lean<L: Lanes>(o: &mut L, traits: &Traits, it: &mut Thing, way: L::V, step: L::V) {
    let c = L::dup;
    let zero = c(0);
    let mut heading = inlined!(|v| angle(o, splat::<0, L>(v), splat::<2, L>(v)));
    let (old, new) = (heading(L::v(it.q(has::ALONG))), heading(way));
    let turn = o.fs(old, new);
    let turn = half_round(o, turn);
    let turn = over(o, turn, step);
    let most = c(traits.lean);
    let to = clamp::<L>(turn, minus::<L>(most), most);
    let now = c(it.w(has::LEAN));
    let sign = c(if it.w(has::FLAGS) & BACK != 0 {
        ONE | SIGN
    } else {
        ONE
    });
    let far = fms(o, sign, to, now);
    let far = half_round(o, far);
    let reach = Reach {
        step,
        most: c(traits.lean_speed),
        push: c(traits.lean_push),
    };
    let speed = c(it.w(has::LEANS));
    let can = !none::<L>(reach.push) && !none::<L>(reach.most) && gt::<L>(step, zero);
    let (far, speed) = if can && !(none::<L>(far) && none::<L>(speed)) {
        reach.go(o, far, speed)
    } else {
        (zero, zero)
    };
    it.set_w(has::LEANS, words::<L>(speed)[0]);
    let lean = o.fa(far, now);
    let lean = half_round(o, lean);
    it.set_w(has::LEAN, words::<L>(lean)[0]);

    // Up, turned round the way by the lean.
    let up = L::v(UP);
    let across = cross(o, up, way);
    let straight = cross(o, way, across);
    let half = o.fm(lean, c(HALF));
    let (s, co) = sin_cos(o, half);
    let v = o.fm(way, splat::<0, L>(s));
    let turn = L::sel(L::v(NO_W), v, splat::<0, L>(co));
    let turn = o.fm(turn, c(ROOT_TWO));
    let r = cross(o, turn, straight);
    let r = o.fma(straight, splat::<3, L>(turn), r);
    let r = cross(o, turn, r);
    let leant = o.fa(straight, r);
    let more = o.fs(up, leant);
    let leant = o.fma(more, c(it.w(has::UPRIGHT)), leant);
    let up = L::sel(L::v(NO_W), leant, c(ONE));

    let across = cross(o, up, way);
    let along = cross(o, across, up);
    let across = cross(o, up, along);
    let up = cross(o, along, across);
    for (at, v) in [(has::ACROSS, across), (has::UP, up), (has::ALONG, along)] {
        let square = o.fm(v, v);
        let square = sum(o, square);
        let long = L::gt_spu(square, c(TINY));
        let one = inverse_length(o, L::sel(long, square, c(ONE)));
        let v = o.fm(v, one);
        it.set_q(at, words::<L>(L::sel(long, v, L::v(X_AXIS))));
    }
}

#[cold]
#[inline(never)]
fn thing_exact(ls: &Ls, f: Fpu, traits: &Traits, path: &Path, it: Thing) -> Thing {
    thing(&mut { f }, ls, traits, path, it)
}

/// The programs.
pub fn run(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, call: &Call) {
    let mut path = Path {
        closed: call.closed,
        from: 0,
        points: call.room,
        count: 0,
        length: 0,
        gap: 0,
    };
    let at = call.frame;
    let [tag, _, out] = call.tags;
    for i in 0..call.count {
        let which = half(ls, call.which + 2 * i);
        let ea = ls.w(call.things + 4 * which).wrapping_add(call.past);
        transfer(ls, mfc, at, ea, THING, tag, cmd::GET);
        mfc.wait_all(1 << tag);
        let it = Thing::load(ls, at);
        let from = it.w(has::PATH);
        if it.w(has::FLAGS) & ON_PATH == 0 || from == 0 {
            continue;
        }
        let step = ls.w(call.traits);
        if from != path.from {
            path.from = from;
            path.load(ls, mfc, f, call, it.w(has::POINTS));
        }
        // A path's points may have come in over them.
        let [least, lean, lean_speed, lean_push] = [4, 8, 12, 16].map(|i| ls.w(call.traits + i));
        let traits = Traits {
            step,
            least,
            lean,
            lean_speed,
            lean_push,
        };
        let it = run!(f, |o| thing(o, ls, &traits, &path, it), else thing_exact(ls, f, &traits, &path, it));
        it.store(ls, at);
        let size = THING - WRITTEN - call.past;
        transfer(ls, mfc, at + WRITTEN, ea + WRITTEN, size, out, cmd::PUT);
        mfc.wait_all(1 << out);
    }
}
