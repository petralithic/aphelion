//! The particle job's groups: what plays in a group this frame, and starting the emitters in it.

use crate::jobs::simd::map;
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::blocks::{HIGH, Parent, all};
use super::commands::{QUEUE_LINE, QUEUE_TAG, QUEUE_TAG_MASK, SHARED};
use super::flight::fly;
use super::frame::frame;
use super::parent::{
    by_angles, clamp, face_out, face_rows, from_quaternion, inverse_length, mul3, mul4, next_bits,
    next_random, next_signed, next_unit, rows, set_rows, sum, turn, vary, words,
};
use super::states::{first, quad, room, set, word};
use super::tracks::{
    self, EMITTER_AT, MATRICES, ONE_FOR_ALL, PLACES, SCALES, Track, colour, numbers, pairs, sample,
    whole,
};
use crate::jobs::fields::{from_int, from_uint, gt, line_get, line_put, set_half, to_int, to_uint};
use crate::jobs::lanes::{HALF, Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::W;

/// The group in use: its flags, the time since the last frame in 256ths and as a number.
const FLAGS: u32 = 0x2_12B0;
pub(super) const STEP: u32 = 0x2_0B70;
pub(super) const TIME: u32 = 0x2_0B80;
/// How long the group plays, and how much of that is left.
const LENGTH: u32 = 0x2_0E80;
const LEFT: u32 = 0x2_1500;
/// Its rows and place as they are kept.
const GROUP: u32 = 0x2_1320;
/// Whether it has ended, and which tracks have started over this frame.
const ENDED: u32 = 0x2_0040;
const ROUND: u32 = 0x2_1510;
/// The next free of the kept blocks of 16 bytes, and of what emitters of particles keep.
const NEXT_KEPT: u32 = 0x2_14A0;
const NEXT_PARTICLES: u32 = 0x2_14D0;
/// Where the kept blocks begin.
const KEPT: u32 = 0x1_F580;
/// How far the group is from the nearest view.
const FAR: u32 = 0x2_0E00;
/// The state of the generator that seeds the others, and how many of its words are used.
pub(super) const TWISTER: u32 = 0x1_E580;
pub(super) const TWISTED: u32 = 0x1_EF40;
/// How many emitters of each level of groups have started.
pub(super) const LIVE: u32 = 0x2_00D0;
/// What an emitter's module works on: by how much its times pass, its matrix, size and colour.
const PASSED: [u32; 2] = [0x2_0BD0, 0x2_0BE0];
const MATRIX: u32 = 0x2_0C20;
const SIZE: u32 = 0x2_0C60;
const COLOUR: u32 = 0x2_0C70;

const TINY: u32 = 0x33D6_0000;
const NOT_W: W = [!0, !0, !0, 0];
const W_ONLY: W = [0, 0, 0, !0];
const IDENTITY: [W; 3] = [[ONE, 0, 0, 0], [0, ONE, 0, 0], [0, 0, ONE, 0]];

/// An emitter's flags: it was kept from the last frame, or has been started; its kind keeps
/// blocks; what it draws in is ready.
pub(super) const STARTED: u32 = 0x0100_0000;
pub(super) const HAS_BLOCKS: u32 = 0x0080_0000;

fn q3(ls: &Ls, at: u32) -> [W; 3] {
    rows(ls, at)
}
fn matrix_at(ls: &Ls, at: u32) -> [W; 4] {
    tracks::matrix(ls, at)
}
/// The next generator word's halfword `i`, a byte of it.
const fn byte_of(x: W, i: usize) -> u32 {
    x[i / 2] >> (16 * (1 - i % 2)) & 0xFF
}

/// The next word of the generator that seeds the others, a Mersenne Twister (0x1A518).
pub(super) fn twist(ls: &mut Ls) -> u32 {
    const N: u32 = 624;
    let state = |i: u32| TWISTER + 4 * (i % N);
    let mut at = ls.w(TWISTED);
    if at.cast_signed() > 623 {
        if at == N + 1 {
            seed(ls, 5489);
        }
        for i in 0..N {
            let y = ls.w(state(i)) & SIGN | ls.w(state(i + 1)) & !SIGN;
            let odd = (y & 1).wrapping_neg() & 0x9908_B0DF;
            let x = ls.w(state(i + 397)) ^ y >> 1 ^ odd;
            ls.set_w(state(i), x);
        }
        at = 0;
    }
    let y = ls.w(TWISTER.wrapping_add(at << 2));
    ls.set_w(TWISTED, at + 1);
    let y = y ^ y >> 11;
    let y = y ^ y << 7 & 0x9D2C_5680;
    let y = y ^ y << 15 & 0xEFC6_0000;
    y ^ y >> 18
}

pub(super) fn seed(ls: &mut Ls, seed: u32) {
    ls.set_w(TWISTER, seed);
    let mut x = seed;
    for i in 1..624 {
        x = (x ^ x >> 30).wrapping_mul(0x6C07_8965).wrapping_add(i);
        ls.set_w(TWISTER + 4 * i, x);
    }
    ls.set_w(TWISTED, 624);
}

/// Starts the generators from `with` (0x1AA48).
pub fn start_random(ls: &mut Ls, with: u32) {
    seed(ls, with);
    let x = [(); 4].map(|()| twist(ls));
    ls.set_q(0x2_2050, Q(x));
}

/// The rows of `m` turned some way within two ranges of angles, in degrees (0x1AC48).
fn spread(ls: &mut Ls, f: Fpu, m: [W; 3], tilt: [u32; 2], round: [u32; 2]) -> [W; 3] {
    #[inline(always)]
    fn between<L: Lanes>(o: &mut L, [a, b]: [u32; 2], part: u32) -> L::V {
        let range = o.fs(L::dup(b), L::dup(a));
        let angle = o.fma(L::dup(part), range, L::dup(a));
        o.fm(angle, L::dup(0x3C8E_FA35))
    }
    #[inline(always)]
    fn go<L: Lanes>(o: &mut L, m: [W; 3], ranges: [[u32; 2]; 2], parts: [u32; 2]) -> [W; 3] {
        let round = between(o, ranges[1], parts[0]);
        let (s, c) = super::parent::sin_cos(o, round);
        let tilt = between(o, ranges[0], parts[1]);
        let (x, y) = (o.fm(tilt, s), o.fm(tilt, c));
        let by = by_angles(o, L::v([L::w(x)[0], L::w(y)[0], 0, 0]));
        mul3(o, by, m.map(L::v)).map(words::<L>)
    }
    let parts = [(); 2].map(|()| tracks_unit(twist(ls)));
    run!(f, |o| go(o, m, [tilt, round], parts))
}

/// A word as a number from 0 to 1.
fn tracks_unit(x: u32) -> u32 {
    super::parent::lower(from_uint(x), 32)
}

/// Whether what's within `v`'s fourth number of its place is in any view (0x7D68).
pub fn visible(ls: &Ls, f: Fpu, v: W) -> bool {
    #[inline(always)]
    fn go<L: Lanes>(o: &mut L, [x, y, z, size]: W, planes: [[W; 4]; 2]) -> bool {
        let [a, b] = map!(planes, |p| {
            let p = p.map(L::v);
            let d = o.fma(L::dup(x), p[0], p[3]);
            let d = o.fma(L::dup(y), p[1], d);
            o.fma(L::dup(z), p[2], d)
        });
        let least = L::sel(L::gt_spu(b, a), a, b);
        L::w(L::gt_spu(least, L::dup(size ^ SIGN))) == [!0; 4]
    }
    let mut at = ls.w(SHARED).wrapping_add(0x80);
    loop {
        let planes = [at, at.wrapping_add(0x40)].map(|at| matrix_at(ls, at));
        if run!(f, |o| go(o, v, planes)) {
            return true;
        }
        if ls.w(at.wrapping_add(0x7C)) & 1 != 0 {
            return false;
        }
        at = at.wrapping_add(0x100);
    }
}

/// Whether an emitter shows at the group's distance and in this quality (0x9F18).
pub fn wanted(ls: &Ls, settings: u32) -> bool {
    let p = word(ls, settings, 0x60);
    let far = ls.w(FAR);
    let flags = word(ls, p, 0x80);
    let over = |a: u32, b: u32| gt(a, b);
    over(word(ls, p, 0x10), far)
        && over(far, word(ls, p, 0x20))
        && !(flags & 0x80 != 0 && over(far, word(ls, p, 0x50)) || ls.w(0x1_F720) > flags & 3)
}

/// The first level: the group itself (0x9F68).
pub fn first_level(ls: &mut Ls) {
    for (to, from) in [
        (MATRICES, 0x2_13E0),
        (MATRICES + 0x10, 0x2_13F0),
        (MATRICES + 0x20, 0x2_1400),
        (MATRICES + 0x30, 0x2_1410),
        (SCALES, 0x2_1430),
        (0x1_FD60, 0x2_1420),
        (0x1_FEF0, 0x1_F010),
        (0x1_FF40, HIGH),
        (0x1_FE10, 0x2_0E60),
        (0x1_FE60, 0x2_0E70),
        (0x1_FEB0, 0x2_14E0),
        (0x2_00E0, 0x2_14F0),
    ] {
        ls.set_q(to, ls.q(from));
    }
    for at in [0x1_FFA0, 0x1_FDB0, 0x1_FE00, 0x1_FE50, 0x1_FEA0, 0x1_FF90] {
        all(ls, at, 0);
    }
    all(ls, 0x2_0080, 255);
}

/// The flags of an emitter's four pictures: how each wraps (0x9FF8).
fn wraps(job: &mut Parent, settings: u32) {
    if job.ls.w(0x2_1280) == 0 {
        return;
    }
    job.wait(0x1_F0E0);
    let mut wraps = word(job.ls, settings, 0x210);
    for at in (0x2_1208..0x2_1288).step_by(32) {
        let n = match wraps & 3 {
            2 => 3,
            1 => 2,
            3 => 4,
            _ => 1,
        };
        wraps >>= 2;
        let x = job.ls.w(at);
        job.ls.set_w(at, (x & !15 | n) & !0xF00 | n << 8);
    }
}

/// Asks for the four pictures an emitter is drawn with (0x9DD0).
fn pictures(job: &mut Parent, state: u32) {
    let ls = &mut *job.ls;
    let high = ls.q(HIGH).0.map(|x| x.wrapping_sub(32) & !15);
    ls.set_q(HIGH, Q(high));
    let list = high[0];
    let numbers = [0x1A0, 0x1B0, 0x1C0, 0x1D0].map(|by| word(ls, state, by));
    for (i, n) in (0..).zip(numbers) {
        let own = n.cast_signed() >= 0;
        let [first, count] = if own {
            [0x1_F690, 0x1_F6A0]
        } else {
            [0x1_F6B0, 0x1_F6C0]
        }
        .map(|at| ls.w(at));
        let which = n & 0x7FFF;
        let from = if n == !0 || which.cast_signed() >= count.cast_signed() {
            ls.w(0x1_F680)
        } else {
            first.wrapping_add(which * 32)
        };
        set_half(ls, list + 8 * i, 0);
        set_half(ls, list + 8 * i + 2, 32);
        ls.set_w(list + 8 * i + 4, from);
    }
    let tag = ls.w(0x1_F070);
    job.mfc.dma(job.ls, 0x2_1200, list, 32, tag, 0x44);
    all(job.ls, 0x2_1280, 1);
}

/// Turns the group's own axes to face the eye as it comes near (0xA0A8).
fn face(ls: &mut Ls, f: Fpu) {
    #[inline(always)]
    fn unit<L: Lanes>(o: &mut L, v: L::V) -> L::V {
        let square = o.fm(v, v);
        let square = sum(o, square);
        let near = inverse_length(o, square);
        let v = o.fm(v, near);
        let some = L::gt_spu(square, L::dup(TINY));
        L::sel(some, v, L::v([ONE, 0, 0, 0]))
    }
    #[inline(always)]
    fn go<L: Lanes>(o: &mut L, at: W, eye: W, [end, start, by]: [u32; 3]) -> Option<[W; 3]> {
        let way = o.fs(L::v(at), L::v(eye));
        let square = o.fm(way, way);
        let square = sum(o, square);
        let near = inverse_length(o, square);
        let far = o.fm(near, square);
        let far = L::sel(L::gt_spu(square, L::dup(0)), far, L::dup(0));
        if L::w(L::gt_spu(L::dup(end), far))[0] == 0 {
            return None;
        }
        let part = o.fs(far, L::dup(start));
        let part = o.fm(part, L::dup(by));
        let part = clamp::<L>(part, L::dup(0), L::dup(ONE));
        let still = quaternion(o, IDENTITY);
        let z = unit(o, way);
        let up = L::v(IDENTITY[2]);
        let x = super::parent::cross(o, z, up);
        let x = L::and(unit(o, x), L::v(NOT_W));
        let y = super::parent::cross(o, x, z);
        let y = L::and(y, L::v(NOT_W));
        let facing = quaternion(o, [x, z, y].map(L::w));
        let (still, facing) = (L::v(still), L::v(facing));
        // The shorter way round from one to the other.
        let same = o.fm(still, facing);
        let [_, _, _, w] = L::w(same);
        let same = sum(o, same);
        let same = o.fa(same, L::dup(w));
        let back = L::gt_spu(L::dup(0), same);
        let facing = L::sel(back, L::xor(facing, L::dup(SIGN)), facing);
        let range = o.fs(facing, still);
        let part = o.fs(L::dup(ONE), part);
        let q = o.fma(range, part, still);
        let square = o.fm(q, q);
        let [_, _, _, w] = L::w(square);
        let square = sum(o, square);
        let square = o.fa(square, L::dup(w));
        let near = inverse_length(o, square);
        let q = o.fm(q, near);
        Some(from_quaternion(o, q).map(L::w))
    }
    let end = ls.w(0x1_F620);
    let (at, shared) = (ls.q(0x2_1410).0, ls.w(SHARED));
    let eye = quad(ls, shared, 0xF60);
    let numbers = [end, ls.w(0x1_F630), ls.w(0x1_F640)];
    let turned = gt(end, 0).then(|| run!(f, |o| go(o, at, eye, numbers)));
    set_rows(ls, 0x2_0BF0, &turned.flatten().unwrap_or(IDENTITY));
}

/// The quaternion of a matrix (0x1CA60).
#[inline(always)]
fn quaternion<L: Lanes>(o: &mut L, m: [W; 3]) -> W {
    let [[xx, xy, xz, _], [yx, yy, yz, _], [zx, zy, zz, _]] = m;
    let c = L::dup;
    let trace = o.fa(c(xx), c(yy));
    let trace = o.fa(c(zz), trace);
    let more = |a: u32, b: u32| L::w(L::gt_spu(L::dup(a), L::dup(b)))[0] != 0;
    // Which of the four is the largest, so that nothing is divided by a small one.
    let largest = if more(L::w(trace)[0], 0) {
        3
    } else if more(xx, yy) && more(xx, zz) {
        0
    } else if more(yy, zz) {
        1
    } else {
        2
    };
    let square = if largest == 3 {
        o.fa(trace, c(ONE))
    } else {
        let [a, b, d] = [[xx, yy, zz], [yy, xx, zz], [zz, xx, yy]][largest];
        let x = o.fa(c(a), c(ONE));
        let x = o.fs(x, c(b));
        o.fs(x, c(d))
    };
    let near = inverse_length(o, square);
    let half = o.fm(near, c(HALF));
    let over = L::recip(half);
    let quarter = c(0x3E80_0000);
    let q = o.fm(quarter, over);
    let left = o.fnms(q, half, quarter);
    let own = o.fma(left, over, q);
    let mut by = |x: L::V| words::<L>(o.fm(half, x))[0];
    let _ = &mut by;
    let own = words::<L>(own)[0];
    let less = map!([[yz, zy], [zx, xz], [xy, yx]], |[a, b]| {
        let d = o.fs(c(a), c(b));
        words::<L>(o.fm(half, d))[0]
    });
    let both = map!([[yz, zy], [zx, xz], [xy, yx]], |[a, b]| {
        let s = o.fa(c(a), c(b));
        words::<L>(o.fm(half, s))[0]
    });
    match largest {
        0 => [own, both[2], both[1], less[0]],
        1 => [both[2], own, both[0], less[1]],
        2 => [both[1], both[0], own, less[2]],
        _ => [less[0], less[1], less[2], own],
    }
}

/// An angle brought within half a turn either way.
#[inline(always)]
fn wrapped<L: Lanes>(o: &mut L, angle: L::V) -> L::V {
    let (size, sign) = (L::and(angle, L::dup(!SIGN)), L::and(angle, L::dup(SIGN)));
    let halves = L::w(o.fm(size, L::dup(0x3EA2_F983)));
    let turns = halves.map(|x| from_int(to_int(x, 0).wrapping_add(1) & !1));
    L::xor(sign, o.fnms(L::v(turns), L::dup(0x4049_0FDA), size))
}

/// Sets up a group that starts (0xA330).
pub fn start_group(ls: &mut Ls, f: Fpu) {
    #[inline(always)]
    fn go<L: Lanes>(o: &mut L, axis: W, speed: W, varies: W, random: u32) -> W {
        let by = vary(o, L::v(varies), L::v(speed), L::dup(random));
        let by = L::w(by)[0];
        words::<L>(o.fm(L::v(axis), L::dup(by)))
    }
    ls.set_q(NEXT_PARTICLES, ls.q(0x2_0F00));
    let from = ls.q(KEPT).0.map(|x| x.wrapping_add(0x30));
    ls.set_q(0x2_14E0, Q(from));
    let count = ls.q(0x2_0E60).0.map(|n| u32::from(n as u16) * 96);
    let end = pairs(from, count, u32::wrapping_add);
    for at in (from[0]..end[0]).step_by(96) {
        all(ls, at.wrapping_add(0x20), 0);
    }
    for (to, from) in [(LEFT, LENGTH)]
        .into_iter()
        .chain(TIMERS.map(|t| (t.left, t.life)))
    {
        ls.set_q(to, ls.q(from));
    }
    all(ls, 0x2_14F0, 0);
    all(ls, ROUND, 0);
    let bits = next_bits(ls);
    for (i, timer) in (0..).zip(TIMERS) {
        ls.set_q(timer.seed, Q(first(byte_of(bits, i + 1))));
    }
    let turning = ls.w(TURNING);
    if turning != 0 {
        all(ls, ANGLE, 0);
        for by in [0, 0x10, 0x20] {
            ls.set_q(0x2_15C0 + by, ls.q(GROUP + by));
        }
        let random = next_random(ls)[0];
        let axis = face_out(word(ls, turning, 0x10), IDENTITY, rows(ls, 0x2_15C0));
        let [speed, varies] = [0x80, 0x90].map(|by| quad(ls, turning, by));
        let speed = run!(f, |o| go(o, axis, speed, varies, random));
        ls.set_q(0x2_1600, Q(speed));
    }
    ls.set_q(NEXT_KEPT, Q(end));
}

/// How a group turns, if it does, and how far it has.
const TURNING: u32 = 0x2_0E90;
const ANGLE: u32 = 0x2_15F0;

/// One of a group's tracks: how much of its life is left, that life with whether it starts over
/// after it, its bit among the flags for that, and its random numbers' seed.
struct Timer {
    left: u32,
    life: u32,
    bit: u32,
    seed: u32,
}

const fn timer(left: u32, life: u32, bit: u32, seed: u32) -> Timer {
    Timer {
        left,
        life,
        bit,
        seed,
    }
}

/// The tracks: colour, strength, a second pair, size, and turning.
const TIMERS: [Timer; 5] = [
    timer(0x2_1520, 0x2_0F20, 1, 0x2_1570),
    timer(0x2_1530, 0x2_0FA0, 2, 0x2_1580),
    timer(0x2_1540, 0x2_1020, 4, 0x2_1590),
    timer(0x2_1550, 0x2_10E0, 8, 0x2_15A0),
    timer(0x2_1560, 0x2_1160, 16, 0x2_15B0),
];

/// Halfword by halfword.
fn halves(a: W, b: W, f: impl Fn(u32, u32) -> u32) -> W {
    pairs(a, b, f)
}
const fn mask(on: bool) -> u32 {
    if on { 0xFFFF } else { 0 }
}

/// Moves a group on by a frame: what's left of it, its tracks, its turn, how far it is from the
/// views and so how much it has faded (0xAAF0).
pub fn step_group(ls: &mut Ls, f: Fpu) {
    let q = |ls: &Ls, at: u32| ls.q(at).0;
    let some = |x: W| halves(x, x, |x, _| mask(x != 0));
    let and = |a: W, b: W| [0, 1, 2, 3].map(|i| a[i] & b[i]);
    let (length, left) = (q(ls, LENGTH), q(ls, LEFT));
    let mut flags = q(ls, FLAGS);
    let stopped = flags.map(|x| if x & 0x20_0000 == 0 { 0 } else { !0 });
    let timed = some(length);
    let over = and(timed, some(left).map(|x| !x));
    let ended = [0, 1, 2, 3].map(|i| !(stopped[i] | over[i]));
    ls.set_q(ENDED, Q(ended));
    let held = q(ls, 0x2_14F0);
    flags = [0, 1, 2, 3].map(|i| {
        let on = !(ended[i] | if held[i] == 0 { 0 } else { !0 });
        flags[i] | 0x40_0000 & on
    });
    ls.set_q(0x1_FFF0, Q(timed.map(|x| ONE & !x)));
    let step = q(ls, STEP);
    if ended[0] != 0 && timed[0] != 0 {
        let left = halves(left, step, u32::saturating_sub);
        ls.set_q(LEFT, Q(left));
        let number = |x: W| x.map(|x| super::parent::lower(from_uint(x & 0xFFFF), 8));
        let gone = run!(f, |o| share_gone(o, number(left), number(length)));
        ls.set_q(0x1_FFF0, Q(gone));
    }

    let mut round = q(ls, ROUND);
    for t in &TIMERS {
        let (left, life, again) = (q(ls, t.left), q(ls, t.life), q(ls, t.life + 0x10));
        let lives = some(life);
        let passed = halves(left, step, |a, b| mask(a <= b));
        let over = and(and(lives, passed), again);
        let bit = t.bit << 16 | t.bit;
        round = [0, 1, 2, 3].map(|i| round[i] | bit & over[i]);
        let rest = halves(left, step, u32::wrapping_sub);
        let anew = and(halves(life, rest, u32::wrapping_add), again);
        let rest = [0, 1, 2, 3].map(|i| rest[i] & !passed[i] | anew[i] & passed[i]);
        let seed = q(ls, t.seed);
        let next = halves(seed, seed, |x, _| x.wrapping_add(1) & 0xFF);
        let seed = [0, 1, 2, 3].map(|i| seed[i] & !over[i] | next[i] & over[i]);
        ls.set_q(t.seed, Q(seed));
        ls.set_q(t.left, Q(and(rest, lives)));
    }
    ls.set_q(ROUND, Q(round));

    // A track's keys, by where the parts of it are from its life on.
    let track = |ls: &mut Ls, t: &Timer, [sampler, count, keys, a, b, c]: [u32; 6]| {
        let values = [a, b, c].map(|by| {
            if by == 0 {
                [PLACES; 4]
            } else {
                q(ls, t.life + by)
            }
        });
        let track = Track {
            sampler: q(ls, t.life + sampler)[0],
            count: q(ls, t.life + count),
            keys: q(ls, t.life + keys)[0],
            values,
        };
        let (left, life, seed) = (q(ls, t.left), q(ls, t.life), q(ls, t.seed));
        let bit = t.bit << 16 | t.bit;
        sample(ls, f, &track, left, life, seed, round.map(|x| x & bit))
    };
    let s = track(ls, &TIMERS[3], [0x70, 0x20, 0x60, 0x50, 0x30, 0x40]);
    let [numbers, _] = numbers(&s, f);
    let size = [numbers[1]; 4];
    let s = track(ls, &TIMERS[0], [0x70, 0x20, 0x60, 0x50, 0, 0]);
    let tables = [0x2_0F50, 0x2_0F60].map(|at| ls.w(at));
    let tint = colour(ls, f, &s, tables, ONE_FOR_ALL);
    let s = track(ls, &TIMERS[1], [0x70, 0x20, 0x60, 0x50, 0x30, 0x40]);
    let strength = from_uint(whole(&s, [0; 4])[0] & 0xFFFF);
    let strength = run!(f, |o| by_one(o, 0x3B80_8080, strength));

    let turning = ls.w(TURNING);
    if flags[0] & 0x400 == 0 && turning != 0 && (ls.w(turning) & 2 != 0 || ended[0] != 0) {
        let s = track(ls, &TIMERS[4], [0x80, 0x20, 0x60, 0x50, 0x30, 0x40]);
        let speed = whole(&s, [!0; 4]).map(|x| {
            let x = x as i16;
            super::parent::lower(from_int(i32::from(x).cast_unsigned()), 7)
        });
        let (time, angle) = (q(ls, TIME), q(ls, ANGLE));
        let angle = run!(f, |o| turned_by(o, speed, time, angle));
        ls.set_q(ANGLE, Q(angle));
        fly(ls, f, [GROUP, 0x2_1600, MATRICES, turning, 0x2_15C0], angle);
    }

    let (own, by) = (matrix_at(ls, GROUP), matrix_at(ls, MATRICES));
    let m = run!(f, |o| {
        let (own, by) = (all_v(o, own), all_v(o, by));
        let m = mul4(o, own, by);
        all_w(o, m)
    });
    set_rows(ls, MATRICES + 0x40, &m);
    let place = m[3];
    ls.set_q(0x2_1390, Q(place));
    ls.set_q(0x2_13A0, Q(place));
    let shared = ls.w(SHARED);
    for i in 0..word(ls, shared, 0x1780) {
        for (by, x) in [(0, 0x5FFF_0000), (0x10, 0xDFFF_0000), (0x20, 0)] {
            all(ls, 0x2_0790 + 144 * i + by, x);
        }
    }

    // How far the nearest view is.
    let distance = |ls: &Ls, view: u32| {
        let eye = quad(ls, shared, 0x140 + 0x100 * view);
        run!(f, |o| distance(o, place, eye))
    };
    let mut far = distance(ls, 0);
    all(ls, 0x2_0DC0, far);
    for view in 1..ls.w(0x2_0CA0) {
        let to = distance(ls, view);
        all(ls, 0x2_0DC0 + 16 * view, to);
        if gt(far, to) {
            far = to;
        }
    }
    all(ls, FAR, far);

    let ranges = [[0x2_0EB0, 0x2_0EC0], [0x2_0EE0, 0x2_0EF0]].map(|r| r.map(|at| q(ls, at)));
    let [faded, stays] = ranges.map(|r| run!(f, |o| fade(o, far, r)));
    let was = q(ls, SCALES);
    let tint = [tint[0], tint[1], tint[2], strength];
    let whole_tint = q(ls, 0x1_FD60);
    let (scale, tint) = run!(f, |o| shown(o, [was, size], [tint, faded, whole_tint]));
    ls.set_q(0x1_FDC0, ls.q(0x1_FDB0));
    ls.set_q(0x2_0C90, ls.q(0x2_1360));
    ls.set_q(SCALES + 0x10, Q(scale));
    ls.set_q(0x2_0E10, Q(stays));
    ls.set_q(0x2_0E20, Q(stays.map(|x| if gt(x, 0) { 0 } else { !0 })));
    ls.set_q(0x1_FD70, Q(tint));
    let from = ls.w(0x2_0EA0);
    if from != 0 {
        tracks::place(ls, f, from, m, scale);
    }
    ls.set_q(0x1_FF50, ls.q(0x1_FF40));
    ls.set_q(0x1_FF00, ls.q(0x1_FEF0));
    ls.set_q(FLAGS, Q(flags.map(|x| x & !0x400 | 0x1000)));
}

#[inline(always)]
fn all_v<L: Lanes>(_: &L, m: [W; 4]) -> [L::V; 4] {
    m.map(L::v)
}
#[inline(always)]
fn all_w<L: Lanes>(_: &L, m: [L::V; 4]) -> [W; 4] {
    m.map(words::<L>)
}
#[inline(always)]
fn share_gone<L: Lanes>(o: &mut L, left: W, length: W) -> W {
    words::<L>(o.fnms(L::v(left), L::recip(L::v(length)), L::dup(ONE)))
}
#[inline(always)]
fn by_one<L: Lanes>(o: &mut L, a: u32, b: u32) -> u32 {
    words::<L>(o.fm(L::dup(a), L::dup(b)))[0]
}
#[inline(always)]
fn turned_by<L: Lanes>(o: &mut L, speed: W, time: W, angle: W) -> W {
    let angle = o.fma(L::v(speed), L::v(time), L::v(angle));
    L::w(wrapped(o, angle))
}
#[inline(always)]
fn distance<L: Lanes>(o: &mut L, a: W, b: W) -> u32 {
    let d = o.fs(L::v(a), L::v(b));
    let square = o.fm(d, d);
    let square = sum(o, square);
    let near = inverse_length(o, square);
    let far = o.fm(near, square);
    L::w(L::sel(L::gt_spu(square, L::dup(0)), far, L::dup(0)))[0]
}
/// What's left at `far` of what fades out from one distance over another.
#[inline(always)]
fn fade<L: Lanes>(o: &mut L, far: u32, [from, over]: [W; 2]) -> W {
    let part = o.fs(L::dup(far), L::v(from));
    let part = o.fm(part, L::recip(L::v(over)));
    let gone = clamp::<L>(part, L::dup(0), L::dup(ONE));
    words::<L>(o.fs(L::dup(ONE), gone))
}
#[inline(always)]
fn shown<L: Lanes>(o: &mut L, [was, size]: [W; 2], [tint, faded, by]: [W; 3]) -> (W, W) {
    let scale = o.fm(L::v(was), L::v(size));
    let left = L::sel(L::v(W_ONLY), L::v(faded), L::dup(ONE));
    let tint = o.fm(L::v(tint), left);
    (words::<L>(scale), words::<L>(o.fm(L::v(by), tint)))
}

/// `x` and up to `part` of it more or less.
pub(super) fn varied(f: Fpu, x: W, part: W, random: W) -> W {
    #[inline(always)]
    fn go<L: Lanes>(o: &mut L, x: W, part: W, random: W) -> W {
        words::<L>(vary(o, L::v(part), L::v(x), L::v(random)))
    }
    run!(f, |o| go(o, x, part, random))
}

/// Starts an emitter with `settings` in `state`, turned and placed as `start` says; false if it
/// can't be seen from there and needn't be (0xA4E0).
pub fn start_emitter(job: &mut Parent, state: u32, settings: u32, start: u32) -> bool {
    let (ls, f) = (&mut *job.ls, job.f);
    let kept = quad(ls, state, 0).map(|x| x & 0x01E0_0000);
    set(ls, state, 0, kept.map(|x| x & !STARTED));
    let random = [next_random(ls)[0]; 4];
    let kind = word(ls, settings, 0x50);
    let flags = word(ls, settings, 0);
    let many = varied(
        f,
        quad(ls, settings, 0x80),
        quad(ls, settings, 0x90),
        random,
    );
    let many = many.map(|x| to_uint(x, 8) & 0xFFFF).map(|x| x << 16 | x);
    set(ls, state, 0x10, many);

    // Where it is: in the world, or for particles that stay with the group, in that.
    let level = ls.w(EMITTER_AT);
    let own = kind == 4 || flags & 32 != 0;
    let group = q3(ls, MATRICES.wrapping_add(level << 6));
    let [across, back] = if own {
        let [a, b, c] = group;
        let turned = [0, 1, 2].map(|i| [a[i], b[i], c[i], 0]);
        [IDENTITY, turned]
    } else {
        [group, IDENTITY]
    };
    let turned = face_rows(word(ls, start, 0x30), across, back);
    let [most, least, round_most, round_least] =
        [0x40, 0x50, 0x60, 0x70].map(|by| word(ls, start, by));
    let turned = spread(ls, f, turned, [least, most], [round_least, round_most]);
    let along = if own { turned } else { group };
    let place = face_rows(word(ls, start, 0), along, IDENTITY);
    let random = next_signed(ls);
    let from = varied(f, quad(ls, start, 0x10), quad(ls, start, 0x20), random);
    let from = run!(f, |o| moved_to(o, from, place));
    let place = tracks::start(ls, f, from, flags & 64 != 0);
    let [reach, .., size] = quad(ls, word(ls, settings, 0x60), 0);
    if gt(reach, 0) && !visible(ls, f, [place[0], place[1], place[2], size]) {
        return false;
    }
    if kept[0] & STARTED == 0 {
        let at = LIVE.wrapping_add(level << 4);
        ls.set_q(at, Q(ls.q(at).0.map(|x| x.wrapping_add(1))));
    }
    let bits = next_bits(ls);
    set(ls, state, 0xC0, place);
    set(ls, state, 0x60, [from[0], from[1], from[2], ONE]);
    set(ls, state, 0xD0, [0; 4]);
    for (i, row) in (0..).zip(turned) {
        let row = [row[0], row[1], row[2], 0];
        set(ls, state, 0x30 + 16 * i, row);
        set(ls, state, 0x70 + 16 * i, row);
    }
    let either = quad(ls, settings, 0x4D0);
    let kept: W =
        std::array::from_fn(|i| kept[i] | (either[i] & 1 | (bits[i] & either[i] & 2) >> 1) << 20);
    let random = next_unit(ls);
    let angle = if flags & 128 == 0 {
        0
    } else {
        run!(f, |o| any_angle(o, random))
    };
    set(ls, state, 0xA0, [angle; 4]);

    // How it moves on its own, if it does.
    let moves = word(ls, settings, 0x160);
    if moves == 0 {
        let none = ls.q(KEPT).0;
        set(ls, state, 0x290, none);
    } else {
        if word(ls, state, 0) & HAS_BLOCKS == 0 {
            keep(ls, state, 0x290, 16);
        }
        let random = [next_random(ls)[0]; 4];
        let by = varied(f, quad(ls, moves, 0x80), quad(ls, moves, 0x90), random)[0];
        let way = face_out(word(ls, moves, 0x10), IDENTITY, turned);
        let speed = run!(f, |o| words_by(o, way, [by; 4]));
        set(ls, state, 0x2A0, speed);
    }
    set(ls, state, 0x1D0, quad(ls, settings, 0x70));
    let random = [next_random(ls)[0]; 4];
    let size = varied(f, quad(ls, start, 0x80), quad(ls, start, 0x90), random);
    set(ls, state, 0xE0, size);
    let random = [next_random(ls)[0]; 4];
    let strength = varied(f, quad(ls, start, 0xA0), quad(ls, start, 0xB0), random)[3];
    set(ls, state, 0xF0, [ONE, ONE, ONE, strength]);
    let bits = next_bits(ls);
    let turns = quad(ls, settings, 0x180);
    set(ls, state, 0x170, pairs_low(bits, turns).map(|x| x >> 16));
    for (to, from) in [
        (0x1E0, 0x220),
        (0x1F0, 0x2A0),
        (0x200, 0x320),
        (0x210, 0x3E0),
        (0x220, 0x460),
    ] {
        set(ls, state, to, quad(ls, settings, from));
    }
    for to in (0x230..0x280).step_by(16) {
        set(ls, state, to, [0; 4]);
    }
    set(ls, state, 0, kept);
    let kind = word(ls, settings, 0x50);
    match kind {
        0 => start_nested(ls, state, settings),
        1 => start_decal(job, state, settings),
        2 => start_light(ls, state, settings),
        3 => start_wind(ls, state, settings),
        4 => start_particles(ls, f, state, settings),
        _ => panic!("no particle emitter of kind {kind}"),
    }
    let flags = quad(job.ls, state, 0).map(|x| x | STARTED | HAS_BLOCKS);
    set(job.ls, state, 0, flags);
    true
}

#[inline(always)]
fn moved_to<L: Lanes>(o: &mut L, v: W, m: [W; 3]) -> W {
    let v = turn(o, L::v(v), m.map(L::v));
    words::<L>(o.fa(L::v([0, 0, 0, ONE]), v))
}
#[inline(always)]
fn any_angle<L: Lanes>(o: &mut L, part: W) -> u32 {
    let angle = o.fm(L::v(part), L::dup(0x40C9_0FDA));
    L::w(wrapped(o, angle))[0]
}
#[inline(always)]
pub(super) fn words_by<L: Lanes>(o: &mut L, a: W, b: W) -> W {
    words::<L>(o.fm(L::v(a), L::v(b)))
}
/// The low halfwords' products.
fn pairs_low(a: W, b: W) -> W {
    std::array::from_fn(|i| (a[i] & 0xFFFF) * (b[i] & 0xFFFF))
}
/// Signed ones.
fn times(a: W, by: i32) -> W {
    a.map(|x| (i32::from(x as i16) * by).cast_unsigned())
}

/// Takes the next `size` bytes of what's kept, for the state's word at `to`.
fn keep(ls: &mut Ls, state: u32, to: u32, size: u32) {
    let at = ls.q(NEXT_KEPT).0;
    ls.set_q(NEXT_KEPT, Q(at.map(|x| x.wrapping_add(size))));
    set(ls, state, to, at);
}
fn new(ls: &Ls, state: u32) -> bool {
    word(ls, state, 0) & HAS_BLOCKS == 0
}
fn no_time_passed(ls: &mut Ls) {
    for at in PASSED {
        all(ls, at, 0);
    }
}

/// An emitter of emitters (0x19188).
fn start_nested(ls: &mut Ls, state: u32, settings: u32) {
    let own = room(ls, 112, state.wrapping_add(0x120));
    let moves = word(ls, settings, 0x150);
    let size = times(quad(ls, moves, 0x10), 96);
    if new(ls, state) {
        keep(ls, state, 0x110, 16);
        let at = ls.q(NEXT_KEPT).0;
        ls.set_q(NEXT_KEPT, Q(pairs_add(at, size)));
        set(ls, own, 0, at);
    }
    let at = ls.w(own);
    for by in (32..size[0]).step_by(96) {
        set(ls, at, by, [0; 4]);
    }
    set(ls, own, 0x10, [0; 4]);
    no_time_passed(ls);
}

fn pairs_add(a: W, b: W) -> W {
    std::array::from_fn(|i| a[i].wrapping_add(b[i]))
}

/// A mark left on what's hit, which the PPU's code makes from a queue (0x19230).
fn start_decal(job: &mut Parent, state: u32, settings: u32) {
    let ls = &mut *job.ls;
    let own = room(ls, 128, state.wrapping_add(0x120));
    let moves = word(ls, settings, 0x150);
    if new(ls, state) {
        keep(ls, state, 0x110, 32);
    }
    no_time_passed(ls);
    let to = queue(job);
    if to == 0 {
        return;
    }
    let (ls, f) = (&mut *job.ls, job.f);
    let header = [
        0xF7FF << 16 | ls.w(moves) & 0xFFFF,
        word(ls, settings, 0) & 24,
        ls.w(0x2_12C0),
        word(ls, state, 0x110).wrapping_sub(ls.w(KEPT)),
    ];
    ls.set_q(0x2_0780, Q(header));
    let (tag, mask) = (ls.w(QUEUE_TAG), ls.w(QUEUE_TAG_MASK));
    job.mfc.wait_all(mask);
    job.mfc.dma(job.ls, 0x2_0780, to, 16, tag, cmd::PUT);
    let ls = &mut *job.ls;
    let mut turned = q3(ls, state.wrapping_add(0x30));
    if word(ls, settings, 0) & 32 != 0 {
        let m = matrix_at(ls, MATRIX);
        turned = turned.map(|v| run!(f, |o| all_four(o, v, m)));
    }
    set_rows(ls, own.wrapping_add(0x20), &turned);
    set(ls, own, 0, [0; 4]);
    set(ls, own, 0x50, quad(ls, state, 0xC0));
    let (tint, size) = (
        [quad(ls, state, 0xF0), ls.q(COLOUR).0],
        [quad(ls, state, 0xE0), ls.q(SIZE).0],
    );
    set(ls, own, 0x60, run!(f, |o| words_by(o, tint[0], tint[1])));
    set(ls, own, 0x70, run!(f, |o| words_by(o, size[0], size[1])));
    set(ls, state, 0x1D0, [0x2_0002; 4]);
}

/// `v` by all four rows of `m`, added in pairs.
#[inline(always)]
pub(super) fn all_four<L: Lanes>(o: &mut L, [x, y, z, w]: W, m: [W; 4]) -> W {
    let m = m.map(L::v);
    let a = o.fm(m[0], L::dup(x));
    let a = o.fma(m[2], L::dup(z), a);
    let b = o.fm(m[1], L::dup(y));
    let b = o.fma(m[3], L::dup(w), b);
    words::<L>(o.fa(a, b))
}

/// Takes a place in the frame's queue of marks; 0 if it's full (0xDFF8).
fn queue(job: &mut Parent) -> u32 {
    let shared = job.ls.w(SHARED);
    let slot = loop {
        let line = word(job.ls, shared, 0xF78);
        line_get(job.ls, job.mfc, line, QUEUE_LINE);
        let slot = job.ls.w(QUEUE_LINE + 16);
        if slot > 511 {
            return 0;
        }
        job.ls.set_w(QUEUE_LINE + 16, slot + 1);
        if line_put(job.ls, job.mfc, line, QUEUE_LINE) {
            break slot;
        }
    };
    word(job.ls, shared, 0x10).wrapping_add(slot << 4)
}

/// A light (0xECE0).
fn start_light(ls: &mut Ls, state: u32, settings: u32) {
    let own = room(ls, 96, state.wrapping_add(0x120));
    let moves = word(ls, settings, 0x150);
    set(ls, own, 0x30, quad(ls, moves, 0));
    set(ls, own, 0x50, quad(ls, settings, 0x180));
    if new(ls, state) {
        keep(ls, state, 0x110, 16);
    }
    no_time_passed(ls);
}

/// What pushes other things (0xD0E8).
fn start_wind(ls: &mut Ls, state: u32, settings: u32) {
    let own = room(ls, 144, state.wrapping_add(0x120));
    let moves = word(ls, settings, 0x150);
    for (to, from) in [(0, 0), (0x10, 0x80), (0x20, 0x100), (0x30, 0x180)] {
        set(ls, own, to, quad(ls, moves, from));
    }
    let bits = next_bits(ls);
    for i in 0..4 {
        set(ls, own, 0x40 + 16 * i as u32, first(byte_of(bits, i + 1)));
    }
    set(ls, own, 0x80, quad(ls, settings, 0x180));
    if new(ls, state) {
        keep(ls, state, 0x110, 16);
    }
    no_time_passed(ls);
}

/// Particles (0x62A8).
fn start_particles(ls: &mut Ls, f: Fpu, state: u32, settings: u32) {
    let own = room(ls, 416, state.wrapping_add(0x120));
    let moves = word(ls, settings, 0x150);
    for by in [0x40, 0x10, 0] {
        set(ls, own, by, [0; 4]);
    }
    no_time_passed(ls);
    for (to, from) in (0x50..)
        .step_by(16)
        .zip([0x1F0, 0x290, 0x330, 0x3C0, 0x440, 0x4C0, 0x580, 0x600])
    {
        set(ls, own, to, quad(ls, moves, from));
    }
    let bits = next_bits(ls);
    set(ls, own, 0x20, [0x3F7F_0000; 4]);
    for (i, to) in (1..8).zip((0xD0..).step_by(16)).chain([(0, 0x140)]) {
        set(ls, own, to, first(byte_of(bits, i)));
    }
    let more = |ls: &mut Ls, bits: u32| {
        let flags = quad(ls, state, 0).map(|x| x | bits);
        set(ls, state, 0, flags);
    };
    more(ls, 0x4000);
    let which = ls.w(moves);
    if new(ls, state) {
        // How much is kept of it here, and of its particles in main memory.
        let sizes = ls.q(0x1_E3A0 + (which << 2 & !15)).0;
        let at = ls.q(NEXT_KEPT).0;
        let next = std::array::from_fn(|i| at[i].wrapping_add(sizes[(which as usize + i) & 3]));
        ls.set_q(NEXT_KEPT, Q(next));
        set(ls, state, 0x110, at);
        let most = quad(ls, moves, 0x30);
        let views = ls.q(0x2_0CA0).0;
        let four = times(most, 4);
        let by_view = std::array::from_fn(|i| four[i].wrapping_mul(views[i]));
        let corners = quad(ls, moves, 0x690);
        let corners = std::array::from_fn(|i| {
            (i32::from(most[i] as i16) * i32::from(corners[i] as i16)).cast_unsigned()
        });
        let has = quad(ls, moves, 0x6B0);
        let none = ls.q(KEPT).0;
        for (to, size) in (0x150..).step_by(16).zip([
            times(quad(ls, moves, 0x40), 288),
            times(most, 8),
            times(most, 6),
            by_view,
            corners,
        ]) {
            let at = ls.q(NEXT_PARTICLES).0;
            ls.set_q(NEXT_PARTICLES, Q(pairs_add(at, size)));
            let at = if to == 0x190 {
                tracks::sel(has, at, none)
            } else {
                at
            };
            set(ls, own, to, at);
        }
    }
    // What the kinds that make a trail or go along a path keep besides.
    match which {
        3 | 4 => {
            let (size, random_at) = if which == 3 { (384, 0x10) } else { (512, 0x20) };
            let trail = room(ls, size, own.wrapping_add(0x40));
            let varies = quad(ls, word(ls, moves, 0x680), 0);
            let random = next_unit(ls);
            let random = pairs_masked(random, varies);
            set(ls, trail, random_at, random);
            let way = if word(ls, settings, 0) & 32 == 0 {
                let (v, m) = (quad(ls, state, 0x50), matrix_at(ls, MATRIX));
                run!(f, |o| in_turn(o, v, m))
            } else {
                IDENTITY[2]
            };
            set(ls, trail, 0, way);
            if which == 4 {
                set(ls, trail, 0x10, way);
                set(ls, trail, 0x30, ls.q(0x2_0C90).0);
            }
            more(ls, 0x8000);
            set(ls, own, 0x20, [ONE; 4]);
        }
        6 => {
            let path = room(ls, 32, own.wrapping_add(0x40));
            frame(ls, f);
            set(ls, path, 0, ls.q(0x2_1840).0);
        }
        _ => {}
    }
}

/// `x` where `by` isn't 0.
fn pairs_masked(x: W, by: W) -> W {
    std::array::from_fn(|i| if by[i] & !SIGN < 0x80_0000 { 0 } else { x[i] })
}

/// `v` by all four rows of `m`, one after another.
#[inline(always)]
fn in_turn<L: Lanes>(o: &mut L, v: W, m: [W; 4]) -> W {
    let m = m.map(L::v);
    let r = turn(o, L::v(v), [m[0], m[1], m[2]]);
    words::<L>(o.fma(m[3], L::dup(v[3]), r))
}

/// The particles' own first two bytes of the kept block (0x7E28).
pub fn keep_count(ls: &mut Ls, state: u32) {
    let [kept, own] = [0x110, 0x120].map(|by| word(ls, state, by));
    let count = quad(ls, own, 0x10)[0] & 0xFFFF;
    set_half(ls, kept.wrapping_add(0x10), count);
}

/// How long until an emitter starts, how often it has, and a number of its own: as kept
/// (0x8038), and taken apart again (0x8090).
pub fn keep_waits(ls: &mut Ls, saved: u32, wait: u32, times: u32, part: u32) {
    let [x, _, z, _] = quad(ls, saved, 0x20);
    let part = to_uint(part, 16) & 0xFFFF;
    set(ls, saved, 0x20, [x, wait, z, times << 16 | part]);
}
pub fn waits(ls: &Ls, saved: u32) -> [W; 3] {
    let [_, y, z, w] = quad(ls, saved, 0x20);
    let times = w >> 16;
    [
        [y, z, w, 0],
        [times << 16 | times; 4],
        first(super::parent::lower(from_uint(w & 0xFFFF), 16)),
    ]
}

/// Room for an emitter's state, and what it's part of (0x85F8).
pub fn new_state(ls: &mut Ls, [kept, a, b, c]: [W; 4]) -> u32 {
    let at = ls.q(HIGH).0.map(|x| x.wrapping_sub(688) & !15);
    ls.set_q(HIGH, Q(at));
    for (by, x) in [(0x100, kept), (0, a), (0x10, b), (0x20, c)] {
        set(ls, at[0], by, x);
    }
    at[0]
}

impl Parent<'_, '_> {
    pub fn pictures(&mut self, state: u32) {
        pictures(self, state);
    }
    pub fn wraps(&mut self, settings: u32) {
        wraps(self, settings);
    }
    pub fn face(&mut self) {
        face(self.ls, self.f);
    }
}
