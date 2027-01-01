//! The modules that move an emitter on by a frame, at 0x25000: for emitters that are drawn as one
//! body (a sprite, a flare, a model or a light), and for those of many particles, how many start.
//!
//! An emitter's state holds its body (three rows and a place, then its speed), its size and
//! colour, and five tracks' clocks. What a module works out goes to the emitter's record, for the
//! drawing modules; the record has the clocks of the tracks only some emitters have.

use crate::jobs::simd::map;
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::bounds::grow;
use super::flight::fly;
use super::frame::frame;
use super::pack::{from_half, to_half};
use super::parent::{
    face_out, inverse_length, lower, mul4, next_bits, rows, set_rows, splat, sum, words,
};
use super::tracks::{
    LEAST, ONE_FOR_ALL, PLACES, SAMPLERS, Sample, Track, colour, cone_kind, each, emit, light,
    matrix, numbers, pairs, place, sample, sel, start, turned, turning, whole,
};
use crate::jobs::fields::{LockMfc, from_int, from_uint, to_int, to_uint};
use crate::jobs::lanes::{Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::{Regs, W};

/// Which module it is, by where it is in the executable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Update {
    /// A sprite: its size, colour and strength change with its age, and it can spawn others.
    Sprite,
    /// A model, which keeps to the emitter or its settings' space.
    Model,
    /// A flare: how strong it is depends on how far each view is, and from which side it looks.
    Flare,
    /// A light, all round or a cone.
    Light,
    /// Many particles: how many start in the frame, and with what.
    Many,
    /// As that, for particles that move with the frame they live in.
    Along,
    /// As that, for a ribbon through them that ends at the emitter.
    Ribbon,
    /// As a ribbon, on from the emitter to a target.
    Beam,
}

pub const MODULES: [(u32, Update); 8] = [
    (0xBB_7500, Update::Sprite),
    (0xBB_7C80, Update::Model),
    (0xBB_8180, Update::Flare),
    (0xBB_8C80, Update::Light),
    (0xBB_9880, Update::Many),
    (0xBB_A200, Update::Ribbon),
    (0xBB_B000, Update::Beam),
    (0xBB_BF80, Update::Along),
];

/// In the job's data: the addresses of the settings, the state and the batch.
const OWN: u32 = 0xB30;
/// The clocks' step, the emitter's matrix, its scales and what its colour is multiplied by.
const TICK: u32 = 0xD0;
const MATRIX: u32 = 0x120;
const SCALE: u32 = 0x160;
const TINT: u32 = 0x170;
/// Bit 21 of this: the emitter is over at once.
const ORDERS: u32 = 0x7B0;
const OVER: u32 = 0x20_0000;
/// How many views there are, and where each one's eye is, 64 bytes apart.
const VIEWS: u32 = 0x1A0;
const EYES: u32 = 0x1F0;
/// The state's flags: that it has only just started, and that it starts particles.
const NEW: u32 = 0x100_0000;
const STARTS: u32 = 0x4000;
/// A ribbon's flags: that it gets a last particle when no more start, and that it has begun.
const LAST: u32 = 0x8000;
const BEGUN: u32 = 0x1_0000;
pub const TO_ONE: u32 = 0x3B80_8080;
/// What isn't seen, 0.02, and a degree in radians.
const FAINT: u32 = 0x3CA3_D70A;
const DEGREE: u32 = 0x3C8E_FA35;
const WHOLE_TURN: u32 = 0x40C9_0FDA;
/// The square of the least length that has a way; what a ribbon's is without one.
pub const HARDLY: u32 = 0x33D6_0000;
pub const AHEAD: W = [ONE, 0, 0, 0];
/// Added to a number, it leaves the nearest whole one in the low bits.
pub const WHOLE: u32 = 0x4B40_0000;

/// The state's five clocks and their rounds.
const CLOCKS: u32 = 0x1E0;
const ROUNDS: u32 = 0x230;
/// Where the settings have each one's track, and where that has its sampler.
pub const TRACKS: [(u32, u32); 5] = [
    (0x220, 0x70),
    (0x2A0, 0x70),
    (0x320, 0xB0),
    (0x3E0, 0x70),
    (0x460, 0x80),
];
/// Where the settings of an emitter of many particles have more of them, and those samplers.
const MANY: [(u32, u32); 8] = [
    (0x1F0, 0x90),
    (0x290, 0x90),
    (0x330, 0x80),
    (0x3C0, 0x70),
    (0x440, 0x70),
    (0x4C0, 0xB0),
    (0x580, 0x70),
    (0x600, 0x70),
];

/// The transfer group the modules use, its tag and mask.
pub const TAG: u32 = 0x1_F0B0;
pub const TAG_MASK: u32 = 0x1_F120;

/// What a module was given: the job's data, the settings and more of them, the state and the
/// emitter's record.
struct Emitter {
    job: u32,
    settings: u32,
    more: u32,
    state: u32,
    record: u32,
    f: Fpu,
}

/// A track and its clock: where its settings are, what is left of its time, the round it's in,
/// and its bit in the flags of those that just started over.
#[derive(Clone, Copy)]
struct Clock {
    at: u32,
    sampler: u32,
    left: u32,
    round: u32,
    bit: u32,
}

#[inline(always)]
fn times<L: Lanes>(o: &mut L, a: W, b: W) -> W {
    words::<L>(o.fm(L::v(a), L::v(b)))
}

#[inline(always)]
pub fn plus<L: Lanes>(o: &mut L, a: W, b: W) -> W {
    words::<L>(o.fa(L::v(a), L::v(b)))
}

#[inline(always)]
pub fn less<L: Lanes>(o: &mut L, a: W, b: W) -> W {
    words::<L>(o.fs(L::v(a), L::v(b)))
}

/// 1 less `part` of `whole`.
#[inline(always)]
fn rest<L: Lanes>(o: &mut L, part: W, whole: W) -> W {
    let by = L::recip(L::v(whole));
    words::<L>(o.fnms(L::v(part), by, L::dup(ONE)))
}

#[inline(always)]
fn product<L: Lanes>(o: &mut L, a: [W; 4], b: [W; 4]) -> [W; 4] {
    mul4(o, a.map(L::v), b.map(L::v)).map(words::<L>)
}

/// `v` by `m`, the products added in pairs.
#[inline(always)]
fn by<L: Lanes>(o: &mut L, v: W, m: [W; 4]) -> W {
    let v = L::v(v);
    let a = o.fm(L::v(m[0]), splat::<0, L>(v));
    let a = o.fma(L::v(m[2]), splat::<2, L>(v), a);
    let b = o.fm(L::v(m[1]), splat::<1, L>(v));
    let b = o.fma(L::v(m[3]), splat::<3, L>(v), b);
    words::<L>(o.fa(a, b))
}

/// The most of each lane.
#[inline(always)]
pub fn most<L: Lanes>(_: &mut L, a: W, b: W) -> W {
    let (a, b) = (L::v(a), L::v(b));
    L::w(L::sel(L::gt_spu(a, b), a, b))
}

/// Whether `a` is more than `b`, as the SPU compares.
#[inline(always)]
fn more<L: Lanes>(_: &mut L, a: u32, b: u32) -> bool {
    L::w(L::gt_spu(L::dup(a), L::dup(b)))[0] != 0
}

/// Each halfword's sign: all ones where it's more than 0.
fn any(x: W) -> W {
    each(x, |x| if x > 0 { 0xFFFF } else { 0 })
}

/// All ones in the lanes where `x` has `bit`.
pub fn has(x: W, bit: u32) -> W {
    x.map(|x| if x & bit == 0 { 0 } else { !0 })
}

fn or(a: W, b: W) -> W {
    [0, 1, 2, 3].map(|i| a[i] | b[i])
}

impl Emitter {
    fn new(ls: &Ls, f: Fpu, job: u32) -> Self {
        let [settings, state, ..] = ls.q(job.wrapping_add(OWN)).0;
        Self {
            job,
            settings,
            more: ls.w(settings.wrapping_add(0x150)),
            state,
            record: ls.w(state.wrapping_add(0x120)),
            f,
        }
    }

    fn setting(&self, ls: &Ls, by: u32) -> W {
        ls.q(self.settings.wrapping_add(by)).0
    }

    /// Whether the settings' first word has `bit`.
    fn is(&self, ls: &Ls, bit: u32) -> bool {
        ls.w(self.settings) & bit != 0
    }

    fn more(&self, ls: &Ls, by: u32) -> W {
        ls.q(self.more.wrapping_add(by)).0
    }

    fn state(&self, ls: &Ls, by: u32) -> W {
        ls.q(self.state.wrapping_add(by)).0
    }

    fn set_state(&self, ls: &mut Ls, by: u32, x: W) {
        ls.set_q(self.state.wrapping_add(by), Q(x));
    }

    fn job(&self, ls: &Ls, by: u32) -> W {
        ls.q(self.job.wrapping_add(by)).0
    }

    fn record(&self, ls: &Ls, by: u32) -> W {
        ls.q(self.record.wrapping_add(by)).0
    }

    fn set_record(&self, ls: &mut Ls, by: u32, x: W) {
        ls.set_q(self.record.wrapping_add(by), Q(x));
    }

    /// The settings' `i`th track.
    fn track(&self, i: u32) -> Clock {
        let (at, sampler) = TRACKS[i as usize];
        Clock {
            at: self.settings.wrapping_add(at),
            sampler,
            left: self.state.wrapping_add(CLOCKS + 16 * i),
            round: self.state.wrapping_add(ROUNDS + 16 * i),
            bit: 1 << i,
        }
    }

    /// One of the further settings' tracks, its clock and round in the record.
    fn extra(&self, (at, sampler): (u32, u32), left: u32, round: u32, bit: u32) -> Clock {
        Clock {
            at: self.more.wrapping_add(at),
            sampler,
            left: self.record.wrapping_add(left),
            round: self.record.wrapping_add(round),
            bit,
        }
    }

    /// The turn's track of an emitter of many, which is among the further settings.
    fn many_turn(&self) -> Clock {
        Clock {
            at: self.more.wrapping_add(0x160),
            ..self.track(4)
        }
    }

    /// The tracks a module needs a known sampler for.
    fn needs(&self, which: Update, flies: bool) -> Vec<Clock> {
        let extra = |at: u32| self.extra((at, 0x70), 0, 0, 0);
        let (mut all, turn) = match which {
            Update::Model => (vec![], self.track(4)),
            Update::Sprite => ([0, 1, 2, 3].map(|i| self.track(i)).to_vec(), self.track(4)),
            Update::Flare => {
                let mut all = [0, 1, 2, 3].map(|i| self.track(i)).to_vec();
                all.push(extra(0));
                (all, self.track(4))
            }
            Update::Light => {
                let mut all = [0, 1, 3].map(|i| self.track(i)).to_vec();
                all.extend([0, 0x80, 0x100, 0x180].map(extra));
                (all, self.track(4))
            }
            Update::Many | Update::Along => (vec![self.extra(MANY[0], 0, 0, 0)], self.many_turn()),
            Update::Ribbon | Update::Beam => {
                let mut all = [0, 1, 2, 3].map(|i| self.track(i)).to_vec();
                all.push(self.extra(MANY[0], 0, 0, 0));
                (all, self.many_turn())
            }
        };
        if flies {
            all.push(turn);
        }
        all
    }

    /// Moves a clock on; where it runs out it starts over, if the settings say so, and its bit is
    /// set in `rounds`.
    fn tick(&self, ls: &mut Ls, c: &Clock, rounds: &mut W) {
        let tick = self.job(ls, TICK);
        let left = ls.q(c.left).0;
        let length = ls.q(c.at).0;
        let again = ls.q(c.at.wrapping_add(16)).0;
        let less = pairs(left, tick, u32::wrapping_sub);
        let more = pairs(left, tick, |a, b| if a > b { 0xFFFF } else { 0 });
        let runs = any(length);
        let over = [0, 1, 2, 3].map(|i| runs[i] & !more[i] & again[i]);
        let anew = pairs(length, less, u32::wrapping_add);
        let anew = [0, 1, 2, 3].map(|i| again[i] & anew[i]);
        let next = sel(more, less, anew);
        ls.set_q(c.left, Q([0, 1, 2, 3].map(|i| next[i] & runs[i])));
        let count = ls.q(c.round).0;
        let up = each(count, |x| (x + 1) & 0xFF);
        ls.set_q(c.round, Q(sel(over, up, count)));
        for (r, over) in rounds.iter_mut().zip(over) {
            *r |= (c.bit << 16 | c.bit) & over;
        }
    }

    fn track_of(ls: &Ls, c: &Clock, range: [W; 2]) -> Track {
        let q = |by: u32| ls.q(c.at.wrapping_add(by)).0;
        Track {
            sampler: q(c.sampler)[0],
            count: q(0x20),
            keys: q(0x60)[0],
            values: [q(0x50), range[0], range[1]],
        }
    }

    fn sample(&self, ls: &mut Ls, c: &Clock, track: &Track, rounds: W) -> Sample {
        let (left, life, seed) = (ls.q(c.left).0, ls.q(c.at).0, ls.q(c.round).0);
        let round = rounds.map(|x| x & (c.bit << 16 | c.bit));
        sample(ls, self.f, track, left, life, seed, round)
    }

    fn sampled(&self, ls: &mut Ls, c: &Clock, rounds: W) -> Sample {
        let range = [0x30, 0x40].map(|by| ls.q(c.at.wrapping_add(by)).0);
        let track = Self::track_of(ls, c, range);
        self.sample(ls, c, &track, rounds)
    }

    /// The track's whole number for the emitter.
    fn number(&self, ls: &mut Ls, c: &Clock, rounds: W) -> u32 {
        let s = self.sampled(ls, c, rounds);
        from_uint(whole(&s, [0; 4])[0] & 0xFFFF)
    }

    /// And its other kind of number.
    fn size(&self, ls: &mut Ls, c: &Clock, rounds: W) -> u32 {
        let s = self.sampled(ls, c, rounds);
        numbers(&s, self.f)[0][1]
    }

    /// The colour of the emitter's track, how solid it is by a track of its own.
    fn colour(&self, ls: &mut Ls, rounds: W) -> W {
        let tables = [0x250, 0x260].map(|by| self.setting(ls, by)[0]);
        let c = self.track(0);
        let track = Self::track_of(ls, &c, [[PLACES; 4]; 2]);
        let s = self.sample(ls, &c, &track, rounds);
        let [x, y, z, _] = colour(ls, self.f, &s, tables, ONE_FOR_ALL);
        let solid = self.number(ls, &self.track(1), rounds);
        let [.., w] = run!(self.f, |o| times(o, [solid; 4], [TO_ONE; 4]));
        [x, y, z, w]
    }

    /// Turns the body by the track `c` and moves it, if it flies; its place in the turn is kept
    /// even where `turns` isn't set and the body itself doesn't turn.
    fn flown(&self, ls: &mut Ls, c: &Clock, flags: W, rounds: W, turns: bool) {
        let how = self.setting(ls, 0x160)[0];
        if how == 0 {
            return;
        }
        let s = self.sampled(ls, c, rounds);
        let speed = whole(&s, [!0; 4])[0];
        let back = flags.map(|x| (x & 0x10_0000) << 11);
        let set = has(self.setting(ls, 0x4D0), 4);
        let (angle, time) = (self.state(ls, 0xA0), self.job(ls, 0xE0));
        let speed = turning([speed; 4], back);
        let angle = run!(self.f, |o| turned(o, angle, speed, time, set));
        self.set_state(ls, 0xA0, angle);
        let at = |by: u32| self.state.wrapping_add(by);
        let to = [
            at(0x30),
            at(0x2A0),
            self.job.wrapping_add(MATRIX),
            how,
            at(0x70),
        ];
        fly(ls, self.f, to, if turns { angle } else { [0; 4] });
    }

    /// Where the body is in the world, and how far it has come.
    fn placed(&self, ls: &mut Ls) -> [W; 2] {
        let v = start(ls, self.f, self.state(ls, 0x60), self.is(ls, 64));
        self.set_state(ls, 0xB0, v);
        let was = self.state(ls, 0xC0);
        let come = run!(self.f, |o| less(o, v, was));
        self.set_state(ls, 0xD0, come);
        [v, come]
    }

    /// The body's rows, as the emitter is turned if the settings say so.
    fn body(&self, ls: &Ls) -> [W; 3] {
        let m = matrix(ls, self.job.wrapping_add(MATRIX));
        let turned = self.is(ls, 32);
        [0x30, 0x40, 0x50].map(|at| {
            let v = self.state(ls, at);
            if turned {
                run!(self.f, |o| by(o, v, m))
            } else {
                v
            }
        })
    }

    /// Takes a frame off the emitter's life. Returns where that is over.
    fn aged(&self, ls: &mut Ls) -> W {
        let left = self.state(ls, 0x1D0);
        let next = pairs(left, self.job(ls, 0x70), u32::saturating_sub);
        self.set_state(ls, 0x1D0, next);
        let life = self.setting(ls, 0x70);
        let ended = pairs(life, left, |a, b| if a > 0 && b == 0 { 0xFFFF } else { 0 });
        or(ended, has(self.job(ls, ORDERS), OVER))
    }

    /// What the emitter's flags are when its place in the game's list, kept at `at` in the
    /// record, is another than it was: two of them drawn again, if the settings say so.
    fn redrawn(&self, ls: &mut Ls, at: u32, flags: W) -> W {
        let now = self.state(ls, 0x170);
        if self.record(ls, at)[0] == now[0] {
            return flags;
        }
        self.set_record(ls, at, now);
        let random = next_bits(ls);
        let set = self.setting(ls, 0x200);
        [0, 1, 2, 3].map(|i| {
            let drawn = (set[i] & random[i] & 0x22) >> 1;
            let new = (set[i] & 0x11) | drawn;
            flags[i] & 0x3FFF_FFFF | (new & 1) << 31 | (new & 0x10) << 26
        })
    }

    /// How large the emitter is: the job's scale by its own and by the size's track, that one
    /// first if `size_first`, as they round differently.
    fn scale(&self, ls: &mut Ls, rounds: W, size_first: bool) -> W {
        let size = [self.size(ls, &self.track(3), rounds); 4];
        let (own, all) = (self.state(ls, 0xE0), self.job(ls, SCALE));
        let (a, b) = if size_first { (size, own) } else { (own, size) };
        let x = run!(self.f, |o| times(o, all, a));
        run!(self.f, |o| times(o, x, b))
    }
}

/// The module at `module` of the executable, called as the parent job does; whether it's one of
/// these, with tracks this knows. When not, nothing has been changed.
pub fn call(ls: &mut Ls, mfc: &mut dyn LockMfc, r: &Regs, f: Fpu, module: u32) -> bool {
    let Some(&(_, which)) = MODULES.iter().find(|m| m.0 == module) else {
        return false;
    };
    let e = Emitter::new(ls, f, r[5][0]);
    let flies = e.setting(ls, 0x160)[0] != 0;
    let known = |c: Clock| SAMPLERS.contains(&ls.w(c.at.wrapping_add(c.sampler)));
    if !e.needs(which, flies).into_iter().all(known) {
        return false;
    }
    match which {
        Update::Sprite => sprite(ls, &e),
        Update::Model => model(ls, mfc, &e),
        Update::Flare => flare(ls, &e),
        Update::Light => shine(ls, mfc, &e),
        Update::Many | Update::Along | Update::Ribbon | Update::Beam => many(ls, &e, which),
    }
    true
}

/// `flags` with `rounds` in the first word's low half.
const fn with_rounds(flags: W, rounds: W) -> W {
    let [a, b, c, d] = flags;
    [a & 0xFFFF_0000 | rounds[0] & 0xFFFF, b, c, d]
}

/// `flags` without [`NEW`] where `mask` is set.
fn old(flags: W, mask: W) -> W {
    [0, 1, 2, 3].map(|i| flags[i] & !(NEW & mask[i]))
}

fn sprite(ls: &mut Ls, e: &Emitter) {
    let f = e.f;
    let life = e.setting(ls, 0x70);
    let left = e.state(ls, 0x1D0);
    let was_done = e.record(ls, 0x10).map(|x| if x == 0 { 0 } else { !0 });
    let ended = pairs(life, left, |a, b| if a > 0 && b == 0 { 0xFFFF } else { 0 });
    let lives = or(ended, has(e.job(ls, ORDERS), OVER)).map(|x| !x);
    e.set_record(ls, 0x20, lives);
    let flags = e.state(ls, 0);
    let flags = old(flags, or(lives, was_done).map(|x| !x));

    // How far through its life it is.
    let mut part = [0; 4];
    if lives[0] != 0 && any(life)[0] != 0 {
        let left = pairs(left, e.job(ls, 0x70), u32::saturating_sub);
        e.set_state(ls, 0x1D0, left);
        let low = |x: W| x.map(|x| lower(from_uint(x & 0xFFFF), 8));
        part = run!(f, |o| rest(o, low(left), low(life)));
    }
    e.set_record(ls, 0x30, part);

    let mut rounds = [flags[0] & 0xFFFF, 0, 0, 0];
    for i in 0..5 {
        e.tick(ls, &e.track(i), &mut rounds);
    }
    let flags = with_rounds(flags, rounds);

    let size = e.size(ls, &e.track(3), rounds);
    let scale = e.state(ls, 0xE0);
    e.set_record(ls, 0x40, run!(f, |o| times(o, scale, [size; 4])));
    e.flown(ls, &e.track(4), flags, rounds, true);
    e.placed(ls);

    let colour = e.colour(ls, rounds);
    let by = e.state(ls, 0xF0);
    e.set_record(ls, 0x50, run!(f, |o| times(o, by, colour)));
    let strength = e.number(ls, &e.track(2), rounds);
    e.set_record(ls, 0x60, run!(f, |o| times(o, [strength; 4], [TO_ONE; 4])));

    let new = ls.w(e.more.wrapping_add(0x30));
    if new != 0 {
        let own = matrix(ls, e.state.wrapping_add(0x30));
        let space = matrix(ls, e.job.wrapping_add(MATRIX));
        let m = run!(f, |o| product(o, own, space));
        let (a, b) = (e.job(ls, SCALE), e.state(ls, 0xE0));
        let scale = run!(f, |o| times(o, a, b));
        place(ls, f, new, m, scale);
    }
    e.set_state(ls, 0, flags);
}

fn model(ls: &mut Ls, mfc: &mut dyn LockMfc, e: &Emitter) {
    let f = e.f;
    let mut flags = e.state(ls, 0);
    let mut brought = None;
    if !e.is(ls, 8) {
        flags = old(flags, [!0; 4]);
    } else {
        let id = ls.w(e.record);
        if id == 0 {
            let left = e.state(ls, 0x1D0);
            flags = old(flags, any(left).map(|x| !x));
            e.set_state(ls, 0x1D0, each(left, |x| x.saturating_sub(1)));
        } else {
            // The model's own record, to see if it's still the same one.
            let to = e.job(ls, 0x20)[0];
            let list = ls.w(ls.w(super::commands::SHARED).wrapping_add(0x16F0));
            let from = i32::from((id >> 16) as i16).cast_unsigned() << 7;
            mfc.dma(ls, to, list.wrapping_add(from), 48, ls.w(TAG), cmd::GET);
            brought = Some(to);
        }
    }
    let mut rounds = [flags[0] & 0xFFFF, 0, 0, 0];
    e.tick(ls, &e.track(4), &mut rounds);
    let mut flags = with_rounds(flags, rounds);
    e.flown(ls, &e.track(4), flags, rounds, true);
    e.placed(ls);

    let body = e.body(ls);
    set_rows(ls, e.record.wrapping_add(0x20), &body);
    e.set_record(ls, 0x50, e.state(ls, 0xB0));
    for (to, state, scale) in [(0x60, 0xF0, TINT), (0x70, 0xE0, SCALE)] {
        let (a, b) = (e.state(ls, state), e.job(ls, scale));
        e.set_record(ls, to, run!(f, |o| times(o, a, b)));
    }
    e.set_record(ls, 0x10, has(e.job(ls, ORDERS), OVER));

    if let Some(at) = brought {
        mfc.wait_all(ls.w(TAG_MASK));
        let there = ls.w(at.wrapping_add(0x1C)) & 0x100 != 0;
        let same = there && ls.w(at.wrapping_add(0x20)) == ls.w(e.record);
        flags = old(flags, [if same { 0 } else { !0 }, !0, !0, !0]);
    }
    e.set_state(ls, 0, flags);
}

/// How strong a flare is from an eye: from 0 to 1 as that goes from `near` to where it's whole,
/// by how much it looks along `out`, if that's given, or across it.
#[inline(always)]
fn strength<L: Lanes>(
    o: &mut L,
    [at, eye]: [W; 2],
    [near, from, by]: [u32; 3],
    all: u32,
    out: Option<(W, bool)>,
) -> u32 {
    let zero = L::dup(0);
    let away = o.fs(L::v(at), L::v(eye));
    let square = o.fm(away, away);
    let square = sum(o, square);
    let inverse = inverse_length(o, square);
    let far = o.fm(inverse, square);
    let far = L::sel(L::gt_spu(square, zero), far, zero);
    let part = o.fs(far, L::dup(near));
    let part = o.fs(part, L::dup(from));
    let part = o.fm(part, L::dup(by));
    let part = L::sel(L::gt_spu(part, L::dup(ONE)), L::dup(ONE), part);
    let part = L::sel(L::gt_spu(part, zero), part, zero);
    let mut all = o.fm(L::dup(all), part);
    if let Some((out, along)) = out {
        let way = o.fm(away, inverse);
        let way = L::sel(L::gt_spu(square, L::dup(HARDLY)), way, zero);
        let cosine = o.fm(way, L::v(out));
        let cosine = L::w(sum(o, cosine)).map(|x| x & !SIGN);
        let cosine = L::v(cosine);
        let by = if along {
            cosine
        } else {
            o.fs(L::dup(ONE), cosine)
        };
        all = o.fm(all, by);
    }
    words::<L>(all)[0]
}

fn flare(ls: &mut Ls, e: &Emitter) {
    let f = e.f;
    let over = e.aged(ls);
    let flags = old(e.state(ls, 0), over);
    let mut rounds = [flags[0] & 0xFFFF, 0, 0, 0];
    for i in 0..5 {
        e.tick(ls, &e.track(i), &mut rounds);
    }
    let long = e.extra((0, 0x70), 0x30, 0x40, 0x40);
    e.tick(ls, &long, &mut rounds);
    let flags = e.redrawn(ls, 0x50, with_rounds(flags, rounds));

    let scale = e.scale(ls, rounds, false);
    e.set_record(ls, 0, scale);
    let long = [e.size(ls, &long, rounds); 4];
    let length = run!(f, |o| times(o, scale, long));
    e.set_record(ls, 0x20, long);

    // Its turn is the body's, or its own on the screen, or both.
    let flies = e.setting(ls, 0x160)[0] != 0;
    let (body, screen) = (e.is(ls, 0x20_0000), e.is(ls, 0x10_0000));
    e.flown(ls, &e.track(4), flags, rounds, body);
    let mut angle = e.state(ls, 0xA0);
    if flies && !screen {
        angle = [0; 4];
    }
    #[inline(always)]
    fn upward<L: Lanes>(o: &mut L, angle: W) -> W {
        let x = L::v(angle);
        let round = o.fa(x, L::dup(WHOLE_TURN));
        let x = L::w(L::sel(L::gt_spu(x, L::dup(0)), x, round));
        x.map(|x| if x & !SIGN > LEAST { x } else { LEAST })
    }
    e.set_record(ls, 0x10, run!(f, |o| upward(o, angle)));
    let [at, _] = e.placed(ls);
    let body = e.body(ls);
    #[inline(always)]
    fn ahead<L: Lanes>(o: &mut L, by: W, way: W, at: W) -> W {
        L::w(o.fma(L::v(by), L::v(way), L::v(at)))
    }
    let by = e.more(ls, 0xA0);
    let at = run!(f, |o| ahead(o, by, body[2], at));

    let colour = e.colour(ls, rounds);
    let (own, all) = (e.state(ls, 0xF0), e.job(ls, TINT));
    let tinted = run!(f, |o| times(o, own, colour));
    let tinted = run!(f, |o| times(o, tinted, all));
    if run!(f, |o| more(o, colour[3], FAINT)) {
        let size = run!(f, |o| most(o, scale, length));
        grow(ls, f, at, size);
    }
    let blend = [e.number(ls, &e.track(2), rounds); 4];
    e.set_state(ls, 0x1C0, run!(f, |o| times(o, blend, [TO_ONE; 4])));

    let (sided, along) = (e.is(ls, 0x80_0000), e.is(ls, 0x40_0000));
    let face = e.more(ls, 0x80)[0];
    let out = face_out(face, rows(ls, e.job.wrapping_add(MATRIX)), body);
    let out = sided.then_some((out, along));
    let fade = e.setting(ls, 0x60)[0];
    let near = [
        e.more(ls, 0x90)[0],
        ls.w(fade.wrapping_add(0x60)),
        ls.w(fade.wrapping_add(0x70)),
    ];
    let [x, y, z, w] = tinted;
    for i in 0..ls.w(e.job.wrapping_add(VIEWS)) {
        let eye = e.job(ls, EYES + 64 * i);
        let w = run!(f, |o| strength(o, [at, eye], near, w, out));
        e.set_state(ls, 0x180 + 16 * i, [x, y, z, w]);
    }
    e.set_state(ls, 0, flags);
}

fn shine(ls: &mut Ls, mfc: &mut dyn LockMfc, e: &Emitter) {
    let f = e.f;
    let over = e.aged(ls);
    let flags = old(e.state(ls, 0), over);
    let mut rounds = [flags[0] & 0xFFFF, 0, 0, 0];
    for i in [0, 1, 3, 4] {
        e.tick(ls, &e.track(i), &mut rounds);
    }
    // How far it's whole and how far it reaches, then a cone's two angles.
    let extra = [0, 1, 2, 3].map(|i| e.extra((0x80 * i, 0x70), 16 * i, 0x40 + 16 * i, 0x40 << i));
    e.tick(ls, &extra[0], &mut rounds);
    e.tick(ls, &extra[1], &mut rounds);
    let mut flags = e.redrawn(ls, 0x80, with_rounds(flags, rounds));

    let reach = [0, 1].map(|i| lower(e.number(ls, &extra[i], rounds), 8));
    let scale = e.scale(ls, rounds, true);
    let [whole, reach] = reach.map(|x| run!(f, |o| times(o, scale, [x; 4])));
    e.flown(ls, &e.track(4), flags, rounds, true);
    let [at, come] = e.placed(ls);

    let colour = e.colour(ls, rounds);
    let (own, all) = (e.state(ls, 0xF0), e.job(ls, TINT));
    let tinted = run!(f, |o| times(o, own, colour));
    let tinted = run!(f, |o| times(o, tinted, all));
    let tinted = run!(f, |o| times(o, tinted, [tinted[3]; 4]));
    for i in 0..ls.w(e.job.wrapping_add(VIEWS)) {
        e.set_state(ls, 0x180 + 16 * i, tinted);
    }

    let mut cone = None;
    if e.is(ls, 0x80_0000) {
        e.tick(ls, &extra[2], &mut rounds);
        e.tick(ls, &extra[3], &mut rounds);
        flags = with_rounds(flags, rounds);
        let angles = [2, 3].map(|i| lower(e.number(ls, &extra[i], rounds), 8));
        let angles = angles.map(|x| run!(f, |o| times(o, [x; 4], [DEGREE; 4]))[0]);
        let face = e.more(ls, 0x200)[0];
        let out = face_out(face, rows(ls, e.job.wrapping_add(MATRIX)), e.body(ls));
        cone = Some((out, angles));
    }
    if ls.w(e.job.wrapping_add(0xB0)) != 0 && !e.is(ls, 0x10_0000) {
        let [x, y, z, _] = tinted;
        let bright = run!(f, |o| {
            let xy = most(o, [x; 4], [y; 4]);
            most(o, xy, [z; 4])
        })[0];
        if run!(f, |o| more(o, bright, FAINT) && more(o, reach[0], 0)) {
            grow(ls, f, at, reach);
            let at = run!(f, |o| plus(o, at, come));
            let id = e.more(ls, 0x210)[0];
            let (more, kind) = match cone {
                Some((out, [a, b])) => ([out, tinted, [whole[0], reach[0], a, b]], cone_kind(ls)),
                None => ([[0; 4], tinted, [whole[0], reach[0], 0, 0]], 0),
            };
            light(ls, mfc, f, at, more, id, kind);
        }
    }
    e.set_state(ls, 0, flags);
}

/// How long `v` is: in the first lane, and as much of it as is left in each one after.
#[inline(always)]
fn length<L: Lanes>(o: &mut L, v: L::V) -> L::V {
    let [x, y, z, w] = L::w(o.fm(v, v));
    let s = o.fa(L::v([x, y, z, w]), L::v([y, z, w, 0]));
    let s = o.fa(s, L::v([z, w, 0, 0]));
    let inverse = inverse_length(o, s);
    let far = o.fm(inverse, s);
    L::sel(L::gt_spu(s, L::dup(0)), far, L::dup(0))
}

/// How many particles start a second: what the track says, more the faster the emitter moves and
/// the further off it is, but no more than there's room for.
struct Rate {
    base: u32,
    /// Where it is and how far it came, and the view's place.
    at: W,
    come: W,
    eye: W,
    /// What its speed and its distance add, and what they're multiplied by.
    by_speed: W,
    by_far: W,
    time: W,
    all: W,
    /// How long particles live, and how many there may be.
    life: W,
    room: W,
}

#[inline(always)]
fn rate<L: Lanes>(o: &mut L, r: &Rate) -> W {
    let far = o.fs(L::v(r.eye), L::v(r.at));
    let far = length(o, far);
    let come = length(o, L::v(r.come));
    let x = o.fma(come, L::v(r.by_speed), L::dup(r.base));
    let far = o.fm(far, L::v(r.by_far));
    let x = o.fma(far, L::v(r.time), x);
    let x = o.fm(x, L::v(r.all));
    let there = o.fm(x, L::v(r.life));
    let whole = L::w(there).map(|x| to_int(x, 0));
    let up = L::w(L::gt_spu(there, L::v(whole.map(from_int))));
    let there = [0, 1, 2, 3].map(|i| whole[i].wrapping_add(up[i] & 1));
    let full = [0, 1, 2, 3].map(|i| there[i].cast_signed() > r.room[i].cast_signed());
    let part = L::recip(L::v(there.map(from_int)));
    let part = o.fm(part, L::v(r.room.map(from_int)));
    let some = o.fm(part, x);
    let full = L::v(full.map(|x| if x { !0 } else { 0 }));
    words::<L>(L::sel(full, some, x))
}

/// What starts in a frame: how many, what's left over, how long after the last one the first
/// does and the time between them. At least `least` do.
#[inline(always)]
fn started<L: Lanes>(o: &mut L, rate: W, time: W, left: W, fast: W, least: W) -> [W; 4] {
    let (rate, time, left) = (L::v(rate), L::v(time), L::v(left));
    let x = o.fma(rate, time, left);
    let n = L::w(x).map(|x| to_uint(x, 0));
    let over = words::<L>(o.fs(x, L::v(n.map(from_uint))));
    let n = [0, 1, 2, 3].map(|i| n[i].max(least[i]));
    let between = o.fm(rate, time);
    let between = L::recip(between);
    let first = o.fm(left, between);
    let quick = L::w(L::gt_spu(rate, L::v(fast)));
    // One alone starts at the end of the frame, unless they come quickly.
    let alone = [0, 1, 2, 3].map(|i| if n[i] == 1 { !quick[i] } else { 0 });
    let between = L::w(between);
    [
        n,
        over,
        sel(alone, [ONE; 4], words::<L>(first)),
        [0, 1, 2, 3].map(|i| between[i] & !alone[i]),
    ]
}

/// The way `v` goes, or `none` if it hardly does.
#[inline(always)]
fn way<L: Lanes>(o: &mut L, v: W, none: W) -> W {
    let v = L::v(v);
    let square = o.fm(v, v);
    let square = sum(o, square);
    let inverse = inverse_length(o, square);
    let way = o.fm(v, inverse);
    let some = L::gt_spu(square, L::dup(HARDLY));
    words::<L>(L::sel(some, way, L::v(none)))
}

/// The way the ribbon goes: `was` turned toward where the emitter `come` from, at once if the
/// frame is a 60th of a second or longer.
#[inline(always)]
fn toward<L: Lanes>(o: &mut L, was: W, come: W, time: W) -> W {
    let new = way(o, come, was);
    let (one, zero) = (L::dup(ONE), L::dup(0));
    let part = o.fm(L::dup(60f32.to_bits()), L::v(time));
    let part = L::sel(L::gt_spu(part, one), one, part);
    let part = L::sel(L::gt_spu(part, zero), part, zero);
    let more = o.fs(L::v(new), L::v(was));
    let v = words::<L>(o.fma(more, part, L::v(was)));
    way(o, v, new)
}

/// `x` and `by` times `time`, less the nearest whole number.
#[inline(always)]
fn round_off<L: Lanes>(o: &mut L, x: W, by: W, time: W) -> W {
    let x = o.fma(L::v(by), L::v(time), L::v(x));
    let whole = L::w(o.fa(x, L::dup(WHOLE))).map(|x| from_int(x.wrapping_sub(WHOLE)));
    words::<L>(o.fs(x, L::v(whole)))
}

/// A ribbon's or a beam's record, and what is where in it.
#[derive(Clone, Copy)]
struct Ribbon {
    at: u32,
    beam: bool,
    /// How far its picture is along it, whether particles start, four colours and the strength,
    /// two quadwords of the drawing's, and what's left of a particle.
    along: u32,
    starts: u32,
    colours: u32,
    strength: u32,
    drawn: u32,
    left: u32,
}

impl Ribbon {
    const fn new(at: u32, beam: bool) -> Self {
        let [along, starts, colours, strength, drawn, left] = if beam {
            [0x20, 0xF0, 0xA0, 0xE0, 0x120, 0x160]
        } else {
            [0x10, 0xA0, 0x50, 0x90, 0xC0, 0xF0]
        };
        Self {
            at,
            beam,
            along,
            starts,
            colours,
            strength,
            drawn,
            left,
        }
    }

    fn q(self, ls: &Ls, by: u32) -> W {
        ls.q(self.at.wrapping_add(by)).0
    }

    fn set(self, ls: &mut Ls, by: u32, x: W) {
        ls.set_q(self.at.wrapping_add(by), Q(x));
    }
}

/// The middle between `at` and `target`, and how far they are from it, and 1 more.
#[inline(always)]
pub fn middle<L: Lanes>(o: &mut L, target: W, at: W) -> [W; 2] {
    let half = o.fs(L::v(target), L::v(at));
    let half = o.fm(half, L::dup(0.5f32.to_bits()));
    let long = length(o, half);
    let long = o.fa(splat::<0, L>(long), L::dup(ONE));
    [L::w(o.fa(L::v(at), half)), L::w(long)]
}

/// A beam's target, how far that went since the last frame, and the middle of the beam and how
/// long it is, to grow the bounds by.
fn aim(ls: &mut Ls, e: &Emitter, r: Ribbon, at: W) -> [W; 2] {
    let target = e.job(ls, 0x190);
    let was = r.q(ls, 0x30);
    r.set(ls, 0x40, target);
    r.set(ls, 0x50, run!(e.f, |o| less(o, target, was)));
    run!(e.f, |o| middle(o, target, at))
}

/// A beam's two ends brought nearer the place on it at `part`, or further, as `wide` it is.
#[inline(always)]
fn drawn_in<L: Lanes>(o: &mut L, [a, b]: [W; 2], part: W, wide: W) -> [W; 2] {
    let (a, b) = (L::v(a), L::v(b));
    let way = o.fs(b, a);
    let middle = o.fma(way, L::v(part), a);
    let twice = o.fm(L::v(wide), L::dup(2f32.to_bits()));
    map!([a, b], |x| {
        let off = o.fs(x, middle);
        words::<L>(o.fma(twice, off, middle))
    })
}

/// The end of a ribbon at the emitter, and a beam's other one: where it is and which way it goes,
/// its width, colours and strength. `wide` is what the emitter's own track says of its width.
fn ribbon_end(ls: &mut Ls, e: &Emitter, r: Ribbon, space: u32, wide: W) {
    let f = e.f;
    let set = |ls: &mut Ls, by: u32, x: W| r.set(ls, by, x);
    let here = e.state(ls, 0xB0);
    let own = e.is(ls, 32);
    let ahead = ls.q(space.wrapping_add(0x20)).0;
    let ahead = run!(f, |o| way(o, ahead, AHEAD));
    let time = e.job(ls, 0x80);
    let come = [e.state(ls, 0xD0), r.q(ls, 0x50)];
    if r.beam {
        for i in [0, 1] {
            let by = 16 * i;
            let new = if own {
                ahead
            } else {
                let was = r.q(ls, by);
                set(ls, 0x100 + by, was);
                run!(f, |o| toward(o, was, come[i as usize], time))
            };
            set(ls, 0x80 + by, new);
            set(ls, by, new);
        }
    } else {
        set(ls, 0x20, here);
        let new = if own {
            ahead
        } else {
            let was = r.q(ls, 0);
            set(ls, 0xB0, was);
            run!(f, |o| toward(o, was, come[0], time))
        };
        set(ls, 0x30, new);
        set(ls, 0, new);
    }
    let rounds = [0; 4];
    let size = [e.size(ls, &e.track(3), rounds); 4];
    let (own, all) = (e.state(ls, 0xE0), e.job(ls, SCALE));
    let width = run!(f, |o| times(o, wide, size));
    let width = run!(f, |o| times(o, width, own));
    let width = run!(f, |o| times(o, width, all));
    if r.beam {
        let part = ls.q(e.more(ls, 0x680)[0].wrapping_add(0x30)).0;
        let ends = [here, r.q(ls, 0x40)];
        let [a, b] = run!(f, |o| drawn_in(o, ends, part, width));
        set(ls, 0x60, a);
        set(ls, 0x70, b);
    } else {
        set(ls, 0x40, [width[0], 0, 0, 0]);
    }
    let colour = e.colour(ls, rounds);
    let (own, all) = (e.state(ls, 0xF0), e.job(ls, TINT));
    let tinted = run!(f, |o| times(o, own, colour));
    let tinted = run!(f, |o| times(o, tinted, all));
    for i in 0..4 {
        set(ls, r.colours + 16 * i, tinted);
    }
    let strength = e.number(ls, &e.track(2), rounds);
    let strength = run!(f, |o| times(o, [strength; 4], [TO_ONE; 4]));
    set(ls, r.strength, [strength[0], 0, 0, 0]);
}

fn many(ls: &mut Ls, e: &Emitter, which: Update) {
    let f = e.f;
    let flags = e.state(ls, 0);
    let over = has(e.job(ls, ORDERS), OVER);
    let starts = has(flags, STARTS);
    let starting = [0, 1, 2, 3].map(|i| starts[i] & !over[i]);
    e.set_record(ls, 0x30, starting);
    let none = e.record(ls, 0).map(|x| if x == 0 { !0 } else { 0 });
    let over = e.aged(ls);
    let done = [0, 1, 2, 3].map(|i| over[i] & none[i] & !starts[i]);
    let flags = old(flags, done);
    let mut flags = [0, 1, 2, 3].map(|i| flags[i] & !(STARTS & over[i]));
    let beam = which == Update::Beam;
    let ribbon =
        (beam || which == Update::Ribbon).then(|| Ribbon::new(e.record(ls, 0x40)[0], beam));
    let mut last = [0; 4];
    if let Some(r) = ribbon {
        r.set(ls, r.drawn, [0xFFFF_0000, 0, 0, 0]);
        r.set(ls, r.drawn + 16, [0; 4]);
        r.set(ls, r.starts, starting);
        let asked = has(flags, LAST);
        last = [0, 1, 2, 3].map(|i| asked[i] & !starting[i]);
        flags = [0, 1, 2, 3].map(|i| flags[i] & !(LAST & last[i]));
    }

    let turn = e.many_turn();
    let mut rounds = [flags[0] & 0xFFFF, 0, 0, 0];
    e.tick(ls, &turn, &mut rounds);
    let mut flags = with_rounds(flags, rounds);
    e.flown(ls, &turn, flags, rounds, true);
    let space = frame(ls, f);
    let [at, come] = e.placed(ls);
    let [middle, size] = match ribbon {
        Some(r) if beam => aim(ls, e, r, at),
        _ => [at, [0; 4]],
    };
    grow(ls, f, middle, size);
    if which == Update::Along {
        // How far the frame came since the last one, that place as short floats.
        let last = e.record(ls, 0x40)[0];
        let now = ls.q(space.wrapping_add(0x70)).0;
        let was = ls.q(last).0;
        let near = now.map(|x| from_half(to_half(x)));
        ls.set_q(last.wrapping_add(16), Q(run!(f, |o| less(o, near, was))));
        ls.set_q(last, Q(now));
    }
    if let Some(r) = ribbon {
        let by = ls.q(e.more(ls, 0x680)[0]).0;
        let (x, time) = (r.q(ls, r.along), e.job(ls, 0xE0));
        r.set(ls, r.along, run!(f, |o| round_off(o, x, by, time)));
    }
    if starting[0] | last[0] != 0 {
        let scale = ls.q(space.wrapping_add(0x210)).0;
        let mut from = emit(ls, f, rounds);
        from[0] = run!(f, |o| times(o, from[0], scale));
        let clocks = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| {
            let at = MANY[i as usize];
            e.extra(at, 0x50 + 16 * i, 0xD0 + 16 * i, 0x40 << i)
        });
        for c in &clocks {
            e.tick(ls, c, &mut rounds);
        }
        flags = with_rounds(flags, rounds);
        if let Some(r) = ribbon {
            ribbon_end(ls, e, r, space, from[5]);
        }
        let rate = {
            let base = lower(e.number(ls, &clocks[0], rounds), 4);
            let r = Rate {
                base,
                at,
                come,
                eye: e.job(ls, 0x190),
                by_speed: e.more(ls, 0x260),
                by_far: e.more(ls, 0x270),
                time: e.job(ls, 0x80),
                all: e.job(ls, 0x330),
                life: e.more(ls, 0x310),
                room: e.more(ls, 0x30),
            };
            run!(f, |o| rate(o, &r))
        };
        let mut left = [0; 4];
        if last[0] != 0 || run!(f, |o| more(o, rate[0], 0)) {
            let time = lower(from_uint(e.job(ls, TICK)[0] & 0xFFFF), 8);
            let (was, fast) = (e.record(ls, 0x20), e.job(ls, 0xC0));
            let time = [time, 0, 0, 0];
            let least = last.map(|x| x & 1);
            let [n, over, first, between] = run!(f, |o| started(o, rate, time, was, fast, least));
            left = over;
            if n[0] != 0 {
                let mut to = emit(ls, f, rounds);
                to[0] = run!(f, |o| times(o, to[0], scale));
                if ribbon.is_some() && flags[0] & BEGUN == 0 {
                    // Its first end can't be seen.
                    flags = flags.map(|x| x | BEGUN);
                    from[6][3] = 0;
                    to[6][3] = 0;
                }
                let batch = ls.q(e.job.wrapping_add(OWN)).0[2];
                let mut set = |by: u32, x: W| ls.set_q(batch.wrapping_add(by), Q(x));
                set(0, n);
                set(0x10, first);
                set(0x20, between);
                for (by, x) in (0x60..).step_by(16).zip(from) {
                    set(by, x);
                }
                set(0xE0, [0; 4]);
                let time = e.job(ls, 0x80);
                ls.set_q(batch.wrapping_add(0x30), Q(time));
                // Where the emitter was and is, unless its particles move with it.
                let own = e.is(ls, 32);
                for (by, state) in [(0x40, 0xC0), (0xF0, 0xB0)] {
                    let x = if own { [0; 4] } else { e.state(ls, state) };
                    ls.set_q(batch.wrapping_add(by), Q(x));
                }
                if let Some(r) = ribbon.filter(|r| r.beam) {
                    // The target's place, as those.
                    let [a, b] = [0x70, 0x80].map(|by| ls.q(space.wrapping_add(by)).0);
                    let there = run!(f, |o| plus(o, a, b));
                    for (by, x) in [(0x50, 0x30), (0x100, 0x40)] {
                        let x = if own { there } else { r.q(ls, x) };
                        ls.set_q(batch.wrapping_add(by), Q(x));
                    }
                }
                for (by, x) in (0x110..).step_by(16).zip(to) {
                    ls.set_q(batch.wrapping_add(by), Q(x));
                }
            }
        }
        e.set_record(ls, 0x20, left);
        if let Some(r) = ribbon {
            r.set(ls, r.left, left);
        }
    }
    e.set_state(ls, 0, flags);
}
