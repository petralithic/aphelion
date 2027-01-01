//! The particle job from its start to its end: where everything goes in local store, what all the
//! frame's effects share, and then each effect in turn.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{Fpu, fi, frest};
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::blocks::{HIGH, Parent, all};
use super::commands::{ALL_VIEWS, BUFFER, Commands, SHARED, SPACES};
use super::groups::{first_level, seed, start_group, start_random, twist};
use super::parent::{about, cross, lower, set_rows, splat, sum, turn, words};
use super::states::{pack_group, pack_line, set_blocks, unpack_group, unpack_line};
use super::unpack;
use crate::jobs::fields::{LockMfc, from_uint, half, to_uint};
use crate::jobs::lanes::{Lanes, ONE, run};
use crate::jobs::spu_ops::Regs;
use crate::jobs::spu_ops::W;

/// The heap's end, which the image has, and where it starts.
const HEAP_END: u32 = 0x50;
const HEAP: u32 = 0x2_2060;
/// The free part of local store: as the job found it, and now.
const LOW_KEPT: u32 = 0x1_F000;
const LOW: u32 = 0x1_F010;
const LOW_FRAME: u32 = 0x1_F020;
const HIGH_KEPT: u32 = 0x1_F030;
/// The transfers' tags, and the masks of some.
const TAGS: u32 = 0x1_F050;
const EFFECT_TAG: u32 = 0x1_F060;
const LINE_OUT_TAG: u32 = 0x1_F070;
const LINE_TAG: u32 = 0x1_F080;
const TAGS_MASK: u32 = 0x1_F0C0;
const EFFECT_MASK: u32 = 0x1_F0D0;
const LINE_OUT_MASK: u32 = 0x1_F0E0;
const LINE_MASK: u32 = 0x1_F0F0;
const EVERY_MASK: u32 = 0x1_F130;
const QUEUED_MASK: u32 = 0x1_F140;
const LAST_MASK: u32 = 0x1_F150;
/// The job's number and the tables it brings, and the numbers from them that views have.
const TABLES: u32 = 0x1_F300;
const MORE_TABLES: u32 = 0x1_F310;
const VIEW_LIGHTS: u32 = 0x1_F320;
/// The effect whose settings are here, and where they are.
const LOADED: u32 = 0x1_F410;
const PACKED: u32 = 0x1_F580;
/// The effect's line, and as it goes back.
const LINE: u32 = 0x1_F480;
const LINE_OUT: u32 = 0x1_F500;
/// How long it took.
pub const TIME: u32 = 0x1_F528;
/// How long a frame is, and how long the effect has yet to play: two halves in every word.
const FRAME_TIME: u32 = 0x1_F610;
const LEFT: u32 = 0x2_12E0;
/// The step being played.
const STEP: u32 = 0x2_0B70;
const DRAWS: u32 = 0x2_0BA0;
/// Room for two lines of numbers from the tables.
const NUMBERS: u32 = 0x2_0B20;
/// The group's particles in main memory, where they are, how much there is, and where it goes.
const FROM: u32 = 0x2_14B0;
const TO: u32 = 0x2_14C0;
const SIZE: u32 = 0x2_1490;
const PUT_SIZE: u32 = 0x2_0F00;
const PLACES: u32 = 0x2_1450;
/// The group starts now.
const STARTS: u32 = 0x400;
const SHARED_SIZE: u32 = 0x1800;
const SIGN: u32 = 1 << 31;

/// The part of local store the job leaves different from the lifted code: what it works in, where
/// the lanes of an address or a count but the first say nothing and aren't kept the same, and its
/// stack. Nothing reads it once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    0x1_F000..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is where the frames fit.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= 0x3_F000 && r1 < 0x3_FFE0
}

/// The word at `at` and those after it, going round the quadword.
fn from(ls: &Ls, at: u32) -> W {
    let q = ls.q(at).0;
    let i = (at >> 2 & 3) as usize;
    [0, 1, 2, 3].map(|j| q[(i + j) % 4])
}

/// The job as it is called (0xD9C0). It returns nothing, and leaves its last tags' mask in r3.
pub fn run(ls: &mut Ls, gpr: &mut Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    play(ls, mfc, f, gpr[1][0], [gpr[3][0], gpr[4][0]]);
    gpr[3] = ls.q(LAST_MASK).0;
}

/// The job: the frame's shared data is at `shared` in main memory, and `number` says which of its
/// lists to go through (0xD9C0). What's from `stack` on isn't the job's.
pub fn play(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, stack: u32, [shared, number]: [u32; 2]) {
    let mut job = Parent {
        ls,
        mfc,
        f,
        modules: [0; 5],
        stack,
    };
    job.take_heap();
    set_tags(job.ls);
    job.bring_shared(shared, number);
    place_modules(job.ls);
    place_buffers(job.ls);
    let here = job.ls.w(SHARED);
    let with = job.ls.w(here.wrapping_add(0xFDC)).wrapping_add(number);
    seed(job.ls, with);
    turn_randoms(job.ls, f);
    job.frame_numbers();
    first_tables(job.ls);
    all(job.ls, ALL_VIEWS, 0);
    job.wait(EFFECT_MASK);
    job.effects();
    let masks = [EVERY_MASK, QUEUED_MASK, LAST_MASK].map(|at| job.ls.w(at));
    job.mfc.wait_all(masks[0] | masks[1] | masks[2]);
}

/// The tags (0xD430).
pub fn set_tags(ls: &mut Ls) {
    let masks = [1, 2, 4, 8, 16, 32, 64, 15, 16, 96];
    for (at, x) in (TAGS..).step_by(16).zip((0..7).chain(masks)) {
        all(ls, at, x);
    }
}

/// Where each kind of module goes, and what's after them (0xD3B8).
pub fn place_modules(ls: &mut Ls) {
    let mut at = ls.w(LOW_KEPT);
    for (to, size) in [
        (0x1_F200, 4608),
        (0x1_F210, 2560),
        (0x1_F220, 7680),
        (0x1_F230, 4608),
        (0x1_F240, 2048),
        (NUMBERS, 3072),
    ] {
        all(ls, to, at);
        at = at.wrapping_add(size);
    }
    all(ls, 0x2_0B30, 3072);
    for to in [0x1_F250, 0x1_F260, 0x1_F270, 0x1_F280] {
        all(ls, to, 0);
    }
    all(ls, 0x1_F290, 61);
    all(ls, LOW, at);
    all(ls, LOW_KEPT, at);
}

/// Room for each view's graphics commands, and one more (0xD368).
pub fn place_buffers(ls: &mut Ls) {
    const EACH: u32 = BUFFER + 128;
    let views = ls.w(ls.w(SHARED).wrapping_add(0x1780));
    let mut at = ls.w(LOW_KEPT);
    for i in 0..=views {
        all(ls, SPACES + 16 * i, at);
        at = at.wrapping_add(EACH);
    }
    all(ls, LOW, at);
    all(ls, LOW_KEPT, at);
}

/// Turns the shared random directions some way of this job's own (0x1B1D8).
pub fn turn_randoms(ls: &mut Ls, f: Fpu) {
    const RANDOMS: u32 = 0x740;
    let unit = |ls: &mut Ls| lower(from_uint(twist(ls)), 32);
    let to_127 = |x: u32| to_uint(f.fm(x, 0x42FE_0000), 0);
    let randoms = ls.w(SHARED).wrapping_add(RANDOMS);
    let axis = to_127(unit(ls));
    let axis = ls.q(randoms.wrapping_add(16 * axis)).0;
    let angle = f.fma(unit(ls), 0x40C9_0FDA, 0xC049_0FDA);
    let m = run!(f, |o| rows_about(o, axis, angle));
    for i in 0..128 {
        let at = randoms.wrapping_add(16 * i);
        let v = ls.q(at).0;
        let v = run!(f, |o| turned(o, v, m));
        ls.set_q(at, Q(v));
    }
    let at = to_127(unit(ls));
    all(ls, 0x2_2040, at);
}
#[inline(always)]
fn rows_about<L: Lanes>(o: &mut L, axis: W, angle: u32) -> [W; 3] {
    about(o, L::v(axis), L::dup(angle)).map(words::<L>)
}
#[inline(always)]
fn turned<L: Lanes>(o: &mut L, v: W, m: [W; 3]) -> W {
    words::<L>(turn(o, L::v(v), m.map(L::v)))
}

/// What a view's matrix is undone by.
#[inline(always)]
pub fn undo<L: Lanes>(o: &mut L, [a, b, c, at]: [W; 4]) -> [W; 4] {
    let [a, b, c] = [a, b, c].map(L::v);
    let sides = [cross(o, b, c), cross(o, c, a), cross(o, a, b)];
    let whole = o.fm(a, sides[0]);
    let whole = sum(o, whole);
    let guess = L::recip(whole);
    let one = L::dup(ONE);
    let first = o.fm(one, guess);
    let less = o.fnms(first, whole, one);
    let by = o.fma(less, guess, first);
    let by = splat::<0, L>(by);
    let [x, y, z, _] = L::tr([sides[0], sides[1], sides[2], L::dup(0)]);
    let rows = crate::jobs::simd::map!([x, y, z], |r| L::flush(o.fm(r, by)));
    let at = L::xor(L::v(at), L::v([SIGN, SIGN, SIGN, 0]));
    let place = turn(o, at, rows);
    let place = L::sel(L::v([0, 0, 0, !0]), at, L::flush(place));
    [rows[0], rows[1], rows[2], place].map(L::w)
}

/// What's kept of the last frame's and this one's sizes (0x194F0).
pub fn first_tables(ls: &mut Ls) {
    let shared = ls.w(SHARED);
    all(ls, 0x2_1A90, 288);
    all(ls, 0x2_1AA0, 64);
    all(ls, 0x2_1AB0, 48);
    let views = ls.q(0x2_0CA0).0;
    ls.set_q(0x2_1AC0, Q(views.map(|x| x << 5)));
    ls.set_q(0x2_0B40, Q(views.map(|x| x << 2)));
    let place = ls.w(shared.wrapping_add(0x1750));
    for i in 0..ls.w(shared.wrapping_add(0x1780)) {
        let at = 0x2_07C0 + 144 * i;
        ls.set_q(at, Q([place, 0x0001_A529, 0x0073_0303, SIGN]));
        ls.set_q(at + 16, Q([0x0000_AAE4, 0x0202_2000, 0, 0]));
    }
}

impl Parent<'_, '_> {
    fn shared(&self, by: u32) -> u32 {
        self.ls.w(self.ls.w(SHARED).wrapping_add(by))
    }

    fn move_now(&mut self, here: u32, there: u32, size: u32, tag: u32, command: u32) {
        let tag = self.ls.w(tag);
        self.mfc.dma(self.ls, here, there, size, tag, command);
    }

    /// The free part of local store (0xD4B8).
    pub fn take_heap(&mut self) {
        let size = self.ls.w(HEAP_END);
        let start = if size.cast_signed() > 0 { HEAP } else { 0 };
        let end = start.wrapping_add(size) & !127;
        let start = start.wrapping_add(127) & !127;
        for (at, x) in [
            (LOW, start),
            (LOW_KEPT, start),
            (HIGH, end),
            (HIGH_KEPT, end),
        ] {
            all(self.ls, at, x);
        }
    }

    /// Brings what all the particle jobs share, the job's list and the lights (0xD538).
    pub fn bring_shared(&mut self, shared: u32, number: u32) {
        let here = self.ls.w(LOW_KEPT);
        let list = self.ls.w(HIGH) - 128;
        let last = list - 128;
        all(self.ls, SHARED, here);
        self.move_now(here, shared, SHARED_SIZE, TAGS, cmd::GET);

        // Sizes of tables with 84 and 32 records of 11 bytes, in whole lines.
        let [records, few] = [84u32, 32].map(|n| (11 * n).next_multiple_of(128));
        let first = here.wrapping_add(SHARED_SIZE);
        let b = first.wrapping_add(3072);
        let c = b.wrapping_add(records);
        self.ls.set_q(TABLES, Q([number, first, b, c]));
        let d = c.wrapping_add(few);
        let [.., w] = self.ls.q(MORE_TABLES).0;
        self.ls
            .set_q(MORE_TABLES, Q([d, d.wrapping_add(few), last, w]));
        for (i, size) in (0..).zip([3072, records, few, few, 384]) {
            self.ls.set_w(list + 8 * i, size);
        }
        self.wait(TAGS_MASK);
        let from_there = self.shared(0x1718);
        self.move_now(last, from_there, 128, TAGS, cmd::GET);

        let views = self.shared(0x1780);
        let here = self.ls.w(SHARED);
        for i in 0..views {
            for (to, by) in [(0, 0xF80), (0x60, 0xF98), (0xA0, 0xFA8)] {
                let x = from(self.ls, here.wrapping_add(by + 4 * i));
                self.ls.set_q(VIEW_LIGHTS + to + 16 * i, Q(x));
            }
        }
        let size = views << 8;
        let mut lights = d.wrapping_add(2 * few).wrapping_add(384 - few);
        for at in [0x1_F360, 0x1_F370, 0x1_F400] {
            all(self.ls, at, lights);
            lights = lights.wrapping_add(size);
        }
        for i in 5..8 {
            self.ls.set_w(list + 8 * i, size);
        }
        let places = [0, 0x175C, 0x1760, 0x1764, 0x1768, 0xF90, 0xF94, 0xFB8];
        for (i, by) in (0..).zip(places) {
            let x = self.shared(by);
            self.ls.set_w(list + 8 * i + 4, x);
        }
        self.move_now(first, list, 64, EFFECT_TAG, cmd::GETL);
        all(self.ls, HIGH, last);
        all(self.ls, LOW, lights);
        all(self.ls, LOW_KEPT, lights);
    }

    /// The numbers the frame's effects share, and each view's matrix undone (0x19580).
    pub fn frame_numbers(&mut self) {
        let shared = self.ls.w(SHARED);
        let here = |by: u32| shared.wrapping_add(by);
        for (to, by) in [
            (0x1_F600, 0xFE8),
            (0x1_F650, 0x173C),
            (0x1_F660, 0x1740),
            (0x1_F680, 0x176C),
            (0x1_F690, 0x1770),
            (0x1_F6A0, 0x1774),
            (0x1_F6B0, 0x1778),
            (0x1_F6C0, 0x177C),
            (0x2_0CA0, 0x1780),
            (0x1_F6D0, 0x1784),
            (0x1_F6E0, 0x1788),
            (0x1_F6F0, 0x178C),
            (0x1_F700, 0x1790),
            (0x1_F720, 0xFD8),
            (0x1_E360, 0x1794),
            (0x1_E370, 0x1798),
            (0x1_E380, 0x179C),
            (0x1_E390, 0x17A0),
            (0x2_1290, 0x17A4),
            (0x2_12A0, 0x17A8),
        ] {
            let x = from(self.ls, here(by));
            self.ls.set_q(to, Q(x));
        }
        for (to, by) in [
            (0x2_0BC0, 0x171C),
            (0x1_F620, 0xF70),
            (0x1_F630, 0xF74),
            (0x1_F670, 0x1744),
            (0x1_F730, 0xFC0),
            (0x1_F740, 0xFC4),
            (0x1_F750, 0xFC8),
            (0x1_F760, 0xFCC),
            (0x1_F780, 0xFD4),
            (0x2_0E30, 0xFD4),
        ] {
            let x = self.ls.w(here(by));
            all(self.ls, to, x);
        }
        let some = if self.ls.w(here(0xFD0)) == 0 { 0 } else { !0 };
        all(self.ls, 0x1_F770, some);
        let time = half(self.ls, here(0x1728));
        all(self.ls, FRAME_TIME, time << 16 | time);
        let range = self.f.fs(self.ls.w(0x1_F620), self.ls.w(0x1_F630));
        all(self.ls, 0x1_F640, fi(range, frest(range)));
        self.ls.set_w(0x2_0CB0, here(0x80));

        for i in 0..self.ls.w(here(0x1780)) {
            let m = [0, 1, 2, 3].map(|j| self.ls.q(here(0x100 + 256 * i + 16 * j)).0);
            let m = run!(self.f, |o| undo(o, m));
            set_rows(self.ls, 0x2_0CC0 + 64 * i, &m);
        }
        self.wait(TAGS_MASK);
        let timings = self.ls.w(MORE_TABLES + 8);
        unpack::shared_timings(self.ls, self.f, timings);
        self.ls.set_w(MORE_TABLES + 8, 0);
        for i in 0..32 {
            all(self.ls, 0x1_F790 + 16 * i, i * 0x10_0010);
        }
    }

    /// The effect at `i` of the job's list: its number, its views, a bit each, and where its line
    /// is in main memory.
    fn listed(&self, i: u32) -> [u32; 3] {
        let list = self.ls.w(TABLES + 4);
        let x = half(self.ls, list.wrapping_add(2 * i));
        let number = x & 0xFFF;
        [
            number,
            x >> 12,
            self.shared(0x16F0).wrapping_add(128 * number),
        ]
    }

    /// Brings four words at `at` in main memory; where they are here once it's done.
    fn numbers(&mut self, at: u32) -> u32 {
        let to = self.ls.w(NUMBERS);
        let start = at & !127;
        let size = (at.wrapping_add(19) & !15).wrapping_sub(start);
        self.move_now(to, start, size, LINE_TAG, cmd::GET);
        to.wrapping_add(at & 127)
    }

    fn not_clock(&mut self) -> u32 {
        !self.mfc.clock()
    }

    /// The views' graphics commands.
    pub fn commands(&mut self, does: impl FnOnce(&mut Commands)) {
        does(&mut Commands {
            ls: self.ls,
            mfc: self.mfc,
            line: self.stack.wrapping_sub(0x400) & !127,
            fpu: self.f,
        });
    }

    /// Goes through the effects of the job's list (0x19AC8).
    pub fn effects(&mut self) {
        let shared = self.ls.w(SHARED);
        let job = self.ls.w(TABLES);
        let ends = |ls: &Ls, i: u32| half(ls, shared.wrapping_add(2 * i + 4));
        let first = if job == 0 { 0 } else { ends(self.ls, job - 1) };
        let end = ends(self.ls, job);

        let mut now = self.listed(first);
        self.move_now(LINE, now[2], 128, LINE_TAG, cmd::GET);
        let base = self.ls.w(LOW_KEPT);
        self.ls.set_w(LOADED, 0xFFFF);
        self.ls.set_w(LOADED + 4, base);
        for i in first..end {
            let next = (i + 1 < end).then(|| self.listed(i + 1));
            self.effect(now, next);
            now = next.unwrap_or(now);
        }
    }

    /// Plays an effect for a frame, and starts bringing the next one.
    fn effect(&mut self, [number, views, line]: [u32; 3], next: Option<[u32; 3]>) {
        let began = self.not_clock();
        self.wait(LINE_MASK);
        let settings = half(self.ls, LINE + 8);
        let new = settings != self.ls.w(LOADED);
        if new {
            self.ls.set_w(LOADED, settings);
            let at = self.shared(0x1708).wrapping_add(4 * settings);
            let at = self.numbers(at);
            self.wait(LINE_MASK);
            let [place, size] = [0, 2].map(|by| half(self.ls, at.wrapping_add(by)));
            self.wait(EFFECT_MASK);
            let base = self.ls.w(LOADED + 4);
            let there = self.shared(0xFE4).wrapping_add(place << 7);
            self.get(base, there, size, TAGS);
            let after = self.ls.w(LOW_KEPT).wrapping_add(size.next_multiple_of(128));
            all(self.ls, 0x2_0B00, after);
            all(self.ls, LOW, after);
            self.ls.set_w(PACKED, after);
        }
        let at = self.shared(0x16F4).wrapping_add(4 * number);
        let blocks = self.numbers(at);
        unpack_line(self.ls, self.f);
        start_random(self.ls, self.ls.w(0x2_12F0));

        // The frame's time in steps of at most 64; no more than what's left of the effect.
        let left = self.ls.w(LEFT) & 0xFFFF;
        let frame = self.ls.w(FRAME_TIME) & 0xFFFF;
        let both = |x: u32| x << 16 | x & 0xFFFF;
        let (mut time, steps) = if left > frame {
            all(self.ls, LEFT, both(left - frame));
            (frame, frame >> 5)
        } else {
            all(self.ls, LEFT, 0);
            let steps = left >> 5;
            (left, steps + u32::from(left != steps & 63))
        };
        let steps = steps.max(1);

        self.wait(EFFECT_MASK);
        if new {
            self.wait(TAGS_MASK);
            unpack::room_for_view(self.ls);
        }
        self.wait(LINE_MASK);
        set_blocks(self.ls, blocks);
        let starts = self.ls.w(0x2_12B0) & STARTS != 0;
        if !starts {
            let [to, from, size] = [PACKED, FROM, SIZE].map(|at| self.ls.w(at));
            self.get(to, from, size, TAGS);
        }
        if new {
            unpack::frame(self.ls, self.f);
        }
        self.ls.set_q(LOW, self.ls.q(LOW_FRAME));
        self.ls.set_q(HIGH, self.ls.q(HIGH_KEPT));
        if starts {
            start_group(self.ls, self.f);
        } else {
            self.wait(TAGS_MASK);
            unpack_group(self.ls, self.f);
        }
        all(self.ls, ALL_VIEWS, views);
        if views != 0 {
            self.wait(QUEUED_MASK);
            self.commands(|c| c.start_views(PLACES));
        }
        self.wait(LINE_OUT_MASK);
        for by in (0..128).step_by(16) {
            self.ls.set_q(LINE_OUT + by, self.ls.q(LINE + by));
        }
        if let Some([.., line]) = next {
            self.move_now(LINE, line, 128, LINE_TAG, cmd::GET);
        }

        self.face();
        first_level(self.ls);
        let ready = self.not_clock();
        for i in 1..=steps {
            let now = time.min(64);
            time -= now;
            all(self.ls, DRAWS, if i == steps { views } else { 0 });
            all(self.ls, STEP, both(now));
            let part = lower(from_uint(now), 8);
            all(self.ls, STEP + 0x10, part);
            all(self.ls, STEP + 0x20, fi(part, frest(part)));
            self.play_group();
            self.ls.set_q(FROM, self.ls.q(TO));
        }
        let played = self.not_clock();

        pack_group(self.ls, self.f);
        let [from, to, size] = [PACKED, TO, PUT_SIZE].map(|at| self.ls.w(at));
        self.put(from, to, size, EFFECT_TAG);
        if views != 0 {
            self.commands(|c| c.end_views());
        }
        pack_line(self.ls, self.f, views);
        self.wait(LINE_OUT_MASK);
        let done = self.not_clock();
        self.ls.set_q(HIGH, self.ls.q(0x1_FF40));
        // As if it had played only one step.
        let playing = played.wrapping_sub(ready) / steps;
        let took = ready
            .wrapping_sub(began)
            .wrapping_add(done.wrapping_sub(played))
            .wrapping_add(playing);
        self.ls.set_w(TIME, took);
        self.move_now(LINE_OUT, line, 128, LINE_OUT_TAG, cmd::PUT);
    }
}
