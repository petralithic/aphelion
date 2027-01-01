//! How loud a voice is: its envelope, its place among the speakers, and the ramp each gain takes
//! to its new value over a run.

use super::super::fields::{from_int, from_uint, to_int, to_uint};
use super::super::lanes::{HALF, Lanes, ONE, SIGN, run};
use super::super::spu_ops::W;
use super::filter::{div, recip};
use super::free::{Block, load};
use super::{FRAMES, Plane, QUADS, RATE, Raw, Samples, set_quads};
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::Ls;

fn gt(a: u32, b: u32) -> bool {
    float::fcgt(a, b) != 0
}

/// A voice's envelope: up to eight stages of 16 bytes (the level it goes to, its curve, its time
/// in seconds, the next stage), and where it is in them.
pub mod envelope {
    use super::*;

    const LEVEL: u32 = 0x0;
    const CURVE: u32 = 0x4;
    const TIME: u32 = 0x8;
    const NEXT: u32 = 0xC;

    /// The state: frames left in the stage, the stage, what a level gains in four samples and is
    /// first multiplied by, the level it stops at, and the last four samples' levels.
    const LEFT: u32 = 0x00;
    const STAGE: u32 = 0x04;
    const ADD: u32 = 0x10;
    const TIMES: u32 = 0x14;
    const STOP: u32 = 0x1C;
    const LEVELS: u32 = 0x20;

    /// The stage a released voice fades in, and the end.
    const RELEASE: u32 = 7;
    const END: u32 = 8;

    /// Moves to the stage the voice is in this run.
    pub fn advance(ls: &mut Ls, f: Fpu, [stages, at]: [u32; 2], starts: bool, released: bool) {
        if released && ls.w(at + STAGE) != RELEASE {
            ls.set_w(at + LEFT, 0);
            ls.set_w(at + STAGE, RELEASE);
        }
        if ls.w(at + LEFT) != 0 {
            return;
        }
        let mut stage = ls.w(at + STAGE);
        let last = ls.w(at + LEVELS + 12);
        if !released {
            loop {
                let from = stages + 16 * stage;
                if starts {
                    for i in 0..4 {
                        ls.set_w(at + LEVELS + 4 * i, ls.w(from + LEVEL));
                    }
                }
                stage = ls.w(from + NEXT);
                if stage == END || !float::is_zero(ls.w(stages + 16 * stage + TIME)) {
                    break;
                }
            }
        }
        let ramp = if stage == END {
            Ramp::line(4 * FRAMES as u32, 0, 0)
        } else {
            let [level, curve, time] = [LEVEL, CURVE, TIME].map(|o| ls.w(stages + 16 * stage + o));
            Ramp::new(f, [last, level], curve, time)
        };
        // The levels run back from the last one, so that adding a step gives the next four.
        let mut level = last;
        for i in (0..4).rev() {
            level = f.fm(f.fa(level, ramp.back), ramp.over);
            ls.set_w(at + LEVELS + 4 * i, level);
        }
        ls.set_w(at + LEFT, ramp.frames);
        ls.set_w(at + STAGE, stage);
        ls.set_w(at + ADD, ramp.add);
        ls.set_w(at + TIMES, ramp.times);
        ls.set_w(at + STOP, ramp.stop);
    }

    /// A stage as steps: four samples on, a level is `level * times + add`, and one back
    /// `(level + back) * over`.
    struct Ramp {
        frames: u32,
        add: u32,
        times: u32,
        back: u32,
        over: u32,
        stop: u32,
    }

    impl Ramp {
        /// The same step from each sample to the next.
        const fn line(frames: u32, step: u32, stop: u32) -> Self {
            Self {
                frames,
                add: 0,
                times: ONE,
                back: step ^ SIGN,
                over: ONE,
                stop,
            }
        }

        fn new(f: Fpu, [from, to]: [u32; 2], curve: u32, time: u32) -> Self {
            const LEAST: u32 = 0x4180_0000;
            let frames = f.fm(from_uint(RATE), time);
            let (frames, each) = if gt(LEAST, frames) {
                (LEAST, 0x3D80_0000)
            } else {
                (frames, recip(f, frames))
            };
            let count = to_uint(frames, 0);
            if float::is_zero(curve) {
                let step = f.fm(each, f.fs(to, from));
                return Self {
                    add: f.fm(step, 0x4080_0000),
                    ..Self::line(count, step, to)
                };
            }
            let whole = exp(f, curve);
            let one = exp(f, f.fm(each, curve));
            let rest = f.fm(f.fnms(from, whole, to), f.fs(ONE, one));
            let step = div(f, rest, f.fs(ONE, whole));
            let two = f.fm(one, one);
            let sum = f.fma(two, one, f.fa(f.fa(two, one), ONE));
            Self {
                frames: count,
                add: f.fm(sum, step),
                times: f.fm(two, two),
                back: step ^ SIGN,
                over: recip(f, one),
                stop: to,
            }
        }
    }

    /// e to the `x`.
    fn exp(f: Fpu, x: u32) -> u32 {
        const FRACTION: u32 = 0x7F80_0000;
        let near = if gt(0, x) { HALF | SIGN } else { HALF };
        let n = to_int(f.fma(x, 0x3FB8_AA3B, near), 0);
        let k = from_int(n);
        let t = f.fma(k, 0xB3FB_E8E7, f.fma(k, 0xBF31_7216, x));
        let t2 = f.fm(t, t);
        let even = f.fm(t2, 0x3DCC_BF9E);
        let odd = f.fm(t, f.fma(t2, 0x3C08_5412, 0x3EFF_FFFF));
        let under = f.fa(f.fs(even, odd), ONE);
        let r = float::fi(under, float::frest(under));
        let y = f.fm(f.fa(f.fa(even, odd), ONE), r);
        let y = f.fma(f.fnms(under, r, ONE | 1), y, y);
        let n = n as i32;
        let e = (y >> 23 & 0xFF) as i32 + n;
        if n > 255 || e > 255 {
            0x7FFF_FFFF
        } else if n < -255 || float::is_zero(y) || e < 0 {
            0
        } else {
            y & !FRACTION | (e as u32) << 23
        }
    }

    /// The level the run is heard at where it doesn't change, or else where a stage's step is
    /// nothing: moves the envelope on. None if [`apply`] is to.
    pub fn still(ls: &mut Ls, f: Fpu, at: u32) -> Option<W> {
        let [add, times, stop] = [ADD, TIMES, STOP].map(|o| ls.w(at + o));
        if !float::is_zero(add) || times != ONE {
            return None;
        }
        let levels = f.fa4(ls.q(at + LEVELS).0, [0; 4]);
        let up = gt(f.fs(stop, levels[3]), 0);
        let over = levels.map(|l| if up { gt(l, stop) } else { gt(stop, l) });
        let levels = std::array::from_fn(|i| if over[i] { stop } else { levels[i] });
        ls.set_q(at + LEVELS, Q(levels));
        moved(ls, at, over[0]);
        Some(levels)
    }

    /// A run later; `reached` if a level got to where the stage stops.
    fn moved(ls: &mut Ls, at: u32, reached: bool) {
        let left = ls.w(at + LEFT).wrapping_sub(FRAMES as u32) as i32;
        ls.set_w(
            at + LEFT,
            if left > 0 && !reached { left as u32 } else { 0 },
        );
    }

    /// Whether the voice has reached its end.
    pub fn ended(ls: &Ls, at: u32) -> bool {
        ls.w(at + STAGE) == END
    }

    /// Applies the run's part of the envelope.
    pub fn apply(ls: &mut Ls, f: Fpu, at: u32, x: &mut Plane) {
        let [add, times, stop] = [ADD, TIMES, STOP].map(|o| ls.w(at + o));
        let levels = ls.q(at + LEVELS).0;
        let up = gt(f.fs(stop, levels[3]), 0);
        let (out, levels, reached) = run!(f, |o| shape(o, x, levels, [add, times, stop], up));
        *x = out;
        ls.set_q(at + LEVELS, Q(levels));
        moved(ls, at, reached);
    }

    /// The samples times their levels, the levels after them, and whether the last of a step had
    /// passed where the stage stops.
    #[inline(always)]
    fn shape<L: Lanes>(
        o: &mut L,
        x: &Plane,
        levels: W,
        [add, times, stop]: [u32; 3],
        up: bool,
    ) -> (Plane, W, bool) {
        let [add, times, stop] = [L::dup(add), L::dup(times), L::dup(stop)];
        let add2 = o.fma(add, times, add);
        let times2 = o.fm(times, times);
        let add4 = o.fma(times2, add2, add2);
        let times4 = o.fm(times2, times2);
        let start = L::v(levels);
        let l0 = o.fma(start, times, add);
        let l1 = o.fma(start, times2, add2);
        let l2 = o.fma(times2, l0, add2);
        let l3 = o.fma(times2, l1, add2);
        let mut l = [l0, l1, l2, l3];
        let mut out = [[0; 4]; QUADS];
        let mut passed = L::dup(0);
        let mut last = l3;
        for q in 0..QUADS / 4 {
            for i in 0..4 {
                let over = if up {
                    L::gt_spu(l[i], stop)
                } else {
                    L::gt_spu(stop, l[i])
                };
                l[i] = L::sel(over, stop, l[i]);
                if i == 3 {
                    passed = L::or(passed, over);
                    last = l[3];
                }
                out[4 * q + i] = L::w(L::flush(o.fm(l[i], L::v(x[4 * q + i]))));
                l[i] = o.fma(times4, l[i], add4);
            }
        }
        (out, L::w(L::flush(last)), L::w(passed)[0] != 0)
    }
}

/// Eight gains and what each gains in a sample, 0x20 bytes of each.
pub mod gains {
    use super::*;

    const SLOPES: u32 = 0x20;

    /// Aims the gains at `at` at the ones at `to`, over the run or, as a voice starts, at once.
    /// `each` is one over the run's samples.
    pub fn aim(ls: &mut Ls, f: Fpu, [to, at]: [u32; 2], each: u32, starts: bool) {
        for i in [0, 16] {
            let goal = ls.q(to + i).0;
            let slope = if starts {
                ls.set_q(at + i, Q(goal));
                [0; 4]
            } else {
                f.fm4(f.fs4(goal, ls.q(at + i).0), [each; 4])
            };
            ls.set_q(at + SLOPES + i, Q(slope));
        }
    }

    /// Whether gain `i` lets anything through.
    pub fn open(ls: &Ls, at: u32, i: u32) -> bool {
        let at = at + 4 * i;
        !(float::is_zero(ls.w(at)) && float::is_zero(ls.w(at + SLOPES)))
    }

    /// Gain `i` and what it gains in a sample.
    pub fn get(ls: &Ls, at: u32, i: u32) -> [u32; 2] {
        [ls.w(at + 4 * i), ls.w(at + SLOPES + 4 * i)]
    }
}

/// A voice in a channel: its samples, its gain and what that gains in a sample.
#[derive(Clone, Copy)]
pub struct Part<'a> {
    pub x: &'a Plane,
    pub gain: u32,
    pub slope: u32,
}

/// The sum of `from` and `parts` to `to`; the gains after it.
#[inline(always)]
pub fn sum<L: Block, S: Samples>(o: &mut L, parts: &[Part], from: &S, to: &mut Raw) -> [u32; 8] {
    let mut gains = [0; 8];
    let mut n = 0;
    while n < parts.len() {
        let now = &mut gains[n..];
        // More than four go on top of the first ones.
        n += match (&parts[n..], n) {
            ([a, b, c, d, ..], 0) => some(o, [a, b, c, d], from, to, now),
            ([a, b, c], 0) => some(o, [a, b, c], from, to, now),
            ([a, b], 0) => some(o, [a, b], from, to, now),
            ([a, ..], 0) => some(o, [a], from, to, now),
            ([a, ..], _) => {
                let so_far = *to;
                some(o, [a], &so_far, to, now)
            }
            _ => break,
        };
    }
    gains
}

#[inline(always)]
fn some<L: Block, S: Samples, const N: usize>(
    o: &mut L,
    parts: [&Part; N],
    from: &S,
    to: &mut Raw,
    gains: &mut [u32],
) -> usize {
    let now = if parts.iter().all(|p| float::is_zero(p.slope)) {
        sum_pass::<_, _, N, true>(o, parts, from, to)
    } else {
        sum_pass::<_, _, N, false>(o, parts, from, to)
    };
    gains[..N].copy_from_slice(&now);
    N
}

/// With `STILL`, no gain changes.
#[inline(always)]
fn sum_pass<L: Block, S: Samples, const N: usize, const STILL: bool>(
    o: &mut L,
    parts: [&Part; N],
    from: &S,
    to: &mut Raw,
) -> [u32; N] {
    let zero = L::dup(0);
    let mut g = [[zero; 4]; N];
    let mut by = [zero; N];
    for n in 0..N {
        let (gain, slope) = (L::dup(parts[n].gain), L::dup(parts[n].slope));
        g[n] = super::super::lanes::map4([0.0f32, 4.0, 8.0, 12.0], |k| {
            let k = [k, k + 1.0, k + 2.0, k + 3.0].map(f32::to_bits);
            o.fma(L::v(k), slope, gain)
        });
        by[n] = o.fm(L::dup(0x4180_0000), slope);
    }
    for q in 0..QUADS / 4 {
        for i in 0..4 {
            let k = 4 * q + i;
            let mut y = from.four::<L>(k);
            for n in 0..N {
                let gain = if STILL { g[n][0] } else { g[n][i] };
                y = o.fma(L::v(parts[n].x[k]), gain, y);
                if !STILL {
                    g[n][i] = o.fa(gain, by[n]);
                }
            }
            L::put(&mut to[k], L::settle(o.take(y)));
        }
    }
    let mut now = [0; N];
    for n in 0..N {
        now[n] = L::w(L::settle(o.take(g[n][0])))[0];
    }
    now
}

/// The speakers round the listener, up to seven.
pub struct Speakers {
    /// Where they are in the local store.
    at: u32,
    /// The game's own list, to choose from.
    all: u32,
    /// Work the distances out again for every sound.
    anew: bool,
    angles: Round,
    /// The room to the next speaker round, and to the last: 16 over the angle between them.
    next: Round,
    last: Round,
    /// The speakers in use.
    mask: u32,
    several: bool,
}

/// A word for each speaker; the low channel's place in the second four stays empty.
type Round = [W; 2];

fn round(each: impl Fn(usize) -> u32) -> Round {
    std::array::from_fn(|g| {
        std::array::from_fn(|i| if (g, i) == (1, 3) { 0 } else { each(4 * g + i) })
    })
}

/// A whole turn.
const TURN: u32 = 0x40C9_0FDA;

impl Speakers {
    /// The output's speakers at `at`, their distances worked out by the game.
    pub fn read(ls: &Ls, at: u32) -> Self {
        let each = |o: u32| round(|k| ls.w(at + o + 4 * k as u32));
        Self {
            at,
            all: ls.w(at + 0x10),
            anew: ls.w(at) & 1 != 0,
            angles: each(0x40),
            next: each(0xA0),
            last: each(0xC0),
            mask: ls.w(at + 0x0C),
            several: ls.w(at + 0x08) > 1,
        }
    }

    /// The speakers in use, the low channel with them.
    pub const fn mask(&self) -> u32 {
        self.mask
    }

    /// Uses the speakers that `mask` names (all of them for -1), those `among` the output's. They stay
    /// chosen for whatever sounds next.
    pub fn choose(&mut self, ls: &mut Ls, f: Fpu, mask: u32, among: bool) {
        let mask = if mask == u32::MAX { self.all } else { mask };
        let mask = if among { mask & self.all } else { mask };
        if mask == self.mask && !self.anew {
            return;
        }
        self.mask = mask;
        self.several = false;
        // One in use alone keeps what it had, which nothing reads.
        for k in (0..7).filter(|k| mask >> k & 1 == 0) {
            (self.next[k / 4][k % 4], self.last[k / 4][k % 4]) = (0, 0);
            for o in [0x60, 0x80, 0xA0, 0xC0] {
                ls.set_w(self.at + o + 4 * k as u32, 0);
            }
        }
        self.join(ls, f);
        ls.set_w(self.at + 0x04, mask.count_ones());
        ls.set_w(self.at + 0x08, (mask & 0x7F).count_ones());
        ls.set_w(self.at + 0x0C, mask);
    }

    /// Works out the room between each two neighbours in use.
    fn join(&mut self, ls: &mut Ls, f: Fpu) {
        let mask = self.mask;
        let mut on = (0..7).filter(|k| mask >> k & 1 != 0);
        let Some(first) = on.next() else {
            return;
        };
        let mut prev = first;
        for k in on {
            self.between(ls, f, prev, k);
            prev = k;
        }
        if prev != first {
            self.several = true;
            self.between(ls, f, prev, first);
        }
    }

    fn between(&mut self, ls: &mut Ls, f: Fpu, a: usize, b: usize) {
        let angle = f.fs(self.angles[b / 4][b % 4], self.angles[a / 4][a % 4]);
        let angle = if a > b { f.fa(angle, TURN) } else { angle };
        let near = div(f, 0x4180_0000, angle);
        self.next[a / 4][a % 4] = near;
        self.last[b / 4][b % 4] = near;
        let [a, b] = [a, b].map(|k| self.at + 4 * k as u32);
        for (to, x) in [
            (a + 0x60, angle),
            (b + 0x80, angle),
            (a + 0xA0, near),
            (b + 0xC0, near),
        ] {
            ls.set_w(to, x);
        }
    }

    /// Each speaker's gain for a sound at `angle` that is `width` wide; `even` keeps the whole
    /// from being louder than one speaker. `fade` is the cosine's table: 16 values with their
    /// slopes.
    fn gains(
        &self,
        ls: &Ls,
        f: Fpu,
        fade: u32,
        [angle, width, gain]: [u32; 3],
        even: bool,
    ) -> Round {
        let ends = [HALF, HALF | SIGN].map(|half| f.fma(width, half, angle));
        let used = round(|k| (self.mask >> k & 1).wrapping_neg());
        let shares: Round = std::array::from_fn(|g| {
            if used[g] == [0; 4] || !self.several {
                return used[g].map(|used| used & ONE);
            }
            let round = [self.angles, self.last, self.next].map(|x| x[g]);
            let [before, after, inside] = run!(f, |o| near(o, round, ends, width));
            if inside == [0; 4] {
                return used[g].map(|used| used & ONE);
            }
            // The louder of the two, by the cosine's table.
            let faded = |x: W| {
                let i = x.map(|x| to_int(x, 0));
                let at = i.map(|i| fade.wrapping_add(i << 4));
                let part = f.fs4(x, i.map(from_int));
                f.fnms4(part, at.map(|a| ls.w(a + 4)), at.map(|a| ls.w(a)))
            };
            let (a, b) = (faded(before), faded(after));
            let louder = Fpu::sel(Fpu::gt(a, b), a, b);
            Fpu::and(Fpu::sel(inside, louder, [ONE; 4]), used[g])
        });
        // 1 times 1 is 1.
        let squares = shares.map(|s| f.fm4(s, s));
        let on = (0..7).filter(|k| self.mask >> k & 1 != 0);
        let sum = on.fold(0, |sum, k| f.fa(sum, squares[k / 4][k % 4]));
        let loud = shares.map(|s| f.fm4(s, [gain; 4]));
        if even && gt(sum, ONE) {
            let less = super::super::lanes::inv_sqrt(f, sum);
            return loud.map(|g| f.fm4(g, [less; 4]));
        }
        loud
    }
}

/// How far each of four speakers (its angle, and the room to the last one and to the next) is from
/// the sound's two ends, in sixteenths of the way to its neighbours, and whether it is outside
/// them: between them it is as loud as it gets.
#[inline(always)]
fn near<L: Lanes>(o: &mut L, round: [W; 3], [high, low]: [u32; 2], width: u32) -> [W; 3] {
    let [angles, last, next] = load::<L, 3>(&round);
    let (turn, sixteen) = (L::dup(TURN), L::dup(0x4180_0000));
    let mut from = [o.fs(L::dup(high), angles), o.fs(angles, L::dup(low))];
    let mut near = [last, next];
    for i in 0..2 {
        let more = o.fa(from[i], turn);
        let x = L::sel(L::gt_spu(L::dup(0), from[i]), more, from[i]);
        let less = o.fs(x, turn);
        from[i] = L::sel(L::gt_spu(x, turn), less, x);
        let left = o.fs(turn, from[i]);
        let x = o.fm(left, near[i]);
        near[i] = L::sel(L::gt_spu(x, sixteen), sixteen, x);
    }
    let both = o.fa(from[1], from[0]);
    let both = o.fs(both, L::dup(0x3586_37BD));
    let outside = L::gt_spu(both, L::dup(width));
    [
        L::w(L::flush(near[1])),
        L::w(L::flush(near[0])),
        L::w(outside),
    ]
}

/// Which of a sound's `COUNT` parts each speaker in use takes, by how the setting shares them
/// out (one after another, there and back, or half the speakers to a part); the low channel's
/// place is left out, and so are the speakers past the parts.
pub fn shares(mask: u32, how: u32) -> [u32; 8] {
    const COUNT: i32 = 4;
    let used = (mask & 0x7F).count_ones() + u32::from(mask & !0x7F != 0);
    let half = used.div_ceil(2) as i32;
    let (mut part, mut by) = (-1i32, i32::from(how != 3));
    std::array::from_fn(|k| {
        if k == 7 || mask >> k & 1 == 0 {
            return u32::MAX;
        }
        match how {
            1 => part = if part + 1 < COUNT { part + 1 } else { 0 },
            2 => {
                let last = part;
                while part == last {
                    if (0..COUNT).contains(&(part + by)) {
                        part += by;
                    } else {
                        by = -by;
                    }
                }
            }
            3 if half > by + 1 => by += 1,
            3 => (part, by) = (part + 1, 0),
            _ => {}
        }
        part as u32
    })
}

/// In a setting's seventh word: it is a place, not gains.
pub const PLACED: u32 = 0xE496_9569;

/// A voice's place: the setting's 0x20 bytes, which the gains for its eight channels replace
/// unless they are already there.
pub fn place(ls: &mut Ls, f: Fpu, fade: u32, setting: u32, speakers: &mut Speakers) {
    if ls.w(setting + 0x18) != PLACED {
        return;
    }
    let [angle, width, among, mask, gain, low, _, flags]: [u32; 8] =
        std::array::from_fn(|i| ls.w(setting + 4 * i as u32));
    speakers.choose(ls, f, mask, among != 0);
    let out = speakers.gains(ls, f, fade, [angle, width, gain], flags & 2 != 0);
    set_quads(ls, setting, &out);
    ls.set_w(setting + 0x1C, f.fm(gain, low));
}

/// Whether [`place`] knows the voice's place: not one that moves to the other side (never seen).
pub fn known(ls: &Ls, setting: u32) -> bool {
    ls.w(setting + 0x1C) & 1 == 0 || ls.w(setting + 0x18) != PLACED
}
