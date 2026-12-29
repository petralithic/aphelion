//! How the particle job goes through an emitter's particles: in blocks of eight, brought from main
//! memory two buffers ahead, packed together as particles end, and put back as a third fills.
//!
//! A particle is in five streams: its record, its place, 6 bytes more, what a module keeps of
//! it, and what's drawn of it.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::bounds::{self, PARTS};
use super::commands::{self, first_view, next_view};
use super::{draw, live, tracks, update};
use crate::jobs::fields::{LockMfc, byte, half, set_byte, set_half};
use crate::jobs::lanes::ONE;
use crate::jobs::spu_ops::W;

/// A set of blocks: how many particles, which is first and how many blocks, then each stream.
#[derive(Clone, Copy)]
pub(super) struct Set(u32);

impl Set {
    /// The two sets of particles to work on, and which of them is in use.
    pub(super) const fn loaded(which: u32) -> Self {
        Self(0x2_0140 + (which << 7))
    }
    /// The room for those, and for the set being filled.
    pub(super) const fn room(which: u32) -> Self {
        Self(0x2_02C0 + (which << 7))
    }
    const FULL: Self = Self::room(2);
    /// The set being filled: from its start, and from where the next goes.
    pub(super) const NOW: Self = Self(0x2_0240);
    const NEXT: Self = Self(0x2_0440);
    /// What's left to bring from main memory, and what was put there last.
    pub(super) const LEFT: Self = Self(0x2_04C0);
    const OUT: Self = Self(0x2_0540);
    /// What was put out last, for drawing: here and in main memory.
    const DRAWN: Self = Self(0x2_05C0);
    const KEPT: Self = Self(0x2_0640);

    pub(super) const fn count(self) -> u32 {
        self.0
    }
    pub(super) const fn first(self) -> u32 {
        self.0 + 0x10
    }
    pub(super) const fn blocks(self) -> u32 {
        self.0 + 0x20
    }
    pub(super) const fn stream(self, i: u32) -> u32 {
        self.0 + 0x30 + 16 * i
    }
    fn streams(self, ls: &Ls) -> [u32; 5] {
        [0, 1, 2, 3, 4].map(|i| ls.w(self.stream(i)))
    }
    fn set_streams(self, ls: &mut Ls, x: [u32; 5]) {
        for (i, x) in (0..).zip(x) {
            all(ls, self.stream(i), x);
        }
    }
}

/// The set in use of [`Set::loaded`].
pub(super) const WHICH: u32 = 0x2_0130;
/// The bytes of a block in each of the first four streams.
const SIZES: u32 = 0x2_1A90;
/// The bytes a particle's module keeps of it.
const KEPT_BYTES: u32 = 0x2_0B40;
/// The free part of local store.
const LOW: u32 = 0x1_F010;
pub const HIGH: u32 = 0x1_F040;
/// The emitter's settings and state in use.
pub const EMITTER: u32 = 0x2_1630;
/// The table of the job's functions its modules are given, and the lowest it uses of its stack.
const FUNCTIONS: u32 = 0x1_E200;
/// The corners so far.
const LEAST: u32 = 0x2_1390;
const GREATEST: u32 = 0x2_13A0;

/// Tags' masks and numbers.
pub(super) const READING: u32 = 0x1_F0F0;
const WRITING: u32 = 0x1_F0E0;
const READ_TAG: u32 = 0x1_F080;
const WRITE_TAG: u32 = 0x1_F070;

/// A list of an emitter's modules to run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Module {
    Update,
    Draw,
    Place,
    /// Those of an emitter itself, not of its particles.
    Own,
    OwnDraw,
}

/// The job at work.
pub struct Parent<'a, 'l> {
    pub ls: &'a mut Ls<'l>,
    pub mfc: &'a mut dyn LockMfc,
    pub f: Fpu,
    /// The modules loaded: where each is in the executable.
    pub modules: [u32; 5],
    /// The stack pointer the job was called with: what's from there on is the caller's.
    pub stack: u32,
}

/// The same number in all four lanes.
pub fn all(ls: &mut Ls, at: u32, x: u32) {
    ls.set_q(at, Q([x; 4]));
}

fn aligned(x: u32, by: u32) -> u32 {
    x.wrapping_add(by - 1) & !(by - 1)
}

/// Copies `size` bytes, as if a vector at a time.
fn copy(ls: &mut Ls, to: u32, from: u32, size: u32) {
    let (vectors, rest) = (size >> 4, size & 15);
    if (to | from) & 15 == 0 {
        for by in (0..vectors << 4).step_by(16) {
            let x = ls.q(from.wrapping_add(by));
            ls.set_q(to.wrapping_add(by), x);
        }
    } else {
        for by in 0..vectors << 4 {
            let x = byte(ls, from.wrapping_add(by));
            set_byte(ls, to.wrapping_add(by), x);
        }
    }
    for by in vectors << 4..(vectors << 4) + rest {
        let x = byte(ls, from.wrapping_add(by));
        set_byte(ls, to.wrapping_add(by), x);
    }
}

impl Parent<'_, '_> {
    /// Where the emitter's settings are, and those of how it moves.
    pub fn emitter(&self) -> u32 {
        self.ls.w(EMITTER)
    }
    fn moves(&self) -> u32 {
        self.ls.w(self.emitter().wrapping_add(0x150))
    }
    fn state(&self) -> u32 {
        self.ls.w(EMITTER + 4)
    }

    /// Puts (0x1C678) and brings (0x1C758) in pieces of 16 KB.
    pub fn put(&mut self, from: u32, to: u32, size: u32, tag: u32) {
        self.move_all(from, to, size, tag, 0x20);
    }
    pub fn get(&mut self, to: u32, from: u32, size: u32, tag: u32) {
        self.move_all(to, from, size, tag, 0x40);
    }
    fn move_all(&mut self, here: u32, there: u32, size: u32, tag: u32, command: u32) {
        let tag = self.ls.w(tag);
        let mut by = 0;
        while by < size {
            let n = (size - by).min(0x4000);
            let (here, there) = (here.wrapping_add(by), there.wrapping_add(by));
            self.mfc.dma(self.ls, here, there, n, tag, command);
            by += n;
        }
    }
    /// Waits for the tags whose mask is at `mask`.
    pub fn wait(&mut self, mask: u32) {
        let mask = self.ls.w(mask);
        self.mfc.wait_all(mask);
    }

    /// The bytes of a block in each stream; the last is of what `drawn` says.
    fn sizes(&self, drawn: u32) -> [u32; 5] {
        [288, 64, 48, self.ls.w(KEPT_BYTES) * 8, drawn]
    }
    /// The bytes a block's drawn stream has, as the emitter's settings have them.
    fn drawn_block(&self) -> u32 {
        self.ls.w(self.moves().wrapping_add(0x6A0))
    }
    fn drawn_corners(&self) -> u32 {
        self.ls.w(self.moves().wrapping_add(0x690)) * 8
    }

    /// Makes room for the three sets (0x3D70): whether there is enough.
    pub fn make_room(&mut self, emitter: u32, state: u32) -> bool {
        let moves = self.ls.w(emitter.wrapping_add(0x150));
        let ends = self.ls.w(moves.wrapping_add(0x6B0)) & 0xC0;
        let mut sizes = [0, 1, 2, 3, 4].map(|i| self.ls.w(SIZES + 16 * i));
        sizes[4] = self.ls.w(moves.wrapping_add(0x6A0));
        let block: u32 = sizes.iter().sum();
        let free = self.ls.w(HIGH).wrapping_sub(self.ls.w(LOW));
        let free = free.wrapping_sub(1024 + 3 * (ends + 768));
        if (block << 2).cast_signed() > free.cast_signed() || block == 0 {
            return false;
        }
        // The set being filled has half of it.
        let share = (free / block) >> 2;
        for which in 0..3 {
            let to = Set::room(which);
            let blocks = share << u32::from(which == 2);
            all(self.ls, to.count(), blocks << 3);
            all(self.ls, to.first(), 0);
            all(self.ls, to.blocks(), blocks);
            for (i, size) in (0..).zip(sizes) {
                let more = if i == 4 { ends >> 1 } else { 128 };
                let size = aligned(size.wrapping_mul(blocks), 128) + more;
                let at = self.ls.w(HIGH).wrapping_sub(size) & !127;
                all(self.ls, HIGH, at);
                all(self.ls, to.stream(i), at);
            }
        }
        // The particles in main memory: as they were, and where they go.
        let state = self.ls.w(state.wrapping_add(0x120));
        for (set, at) in [(Set::LEFT, 0x2_14B0), (Set::OUT, 0x2_14C0)] {
            let at = self.ls.w(at);
            for by in [set.count(), set.first(), set.blocks()] {
                all(self.ls, by, 0);
            }
            for i in 0..5 {
                let by = self.ls.w(state.wrapping_add(0x150 + 16 * i));
                all(self.ls, set.stream(i), at.wrapping_add(by));
            }
        }
        let count = self.ls.w(state.wrapping_add(0x10));
        all(self.ls, Set::LEFT.count(), count);
        all(self.ls, Set::LEFT.blocks(), aligned(count, 8) >> 3);
        for at in [state.wrapping_add(0x10), 0x2_1AD0, WHICH] {
            all(self.ls, at, 0);
        }
        for set in [Set::NOW, Set::NEXT] {
            for at in [set.count(), set.first(), set.blocks()] {
                all(self.ls, at, 0);
            }
            let to = self.filled();
            set.set_streams(self.ls, to);
        }
        true
    }

    /// Where the set being filled starts: as far into a line as it goes in main memory.
    fn filled(&self) -> [u32; 5] {
        let (out, room) = (Set::OUT.streams(self.ls), Set::FULL.streams(self.ls));
        [0, 1, 2, 3, 4].map(|i| (out[i] & 127).wrapping_add(room[i]))
    }

    /// Brings the next particles from main memory (0x3538): how many blocks.
    pub fn bring(&mut self, emitter: u32) -> u32 {
        let which = self.ls.w(WHICH) ^ 1;
        all(self.ls, WHICH, which);
        let (room, to) = (Set::room(which), Set::loaded(which));
        let left = self.ls.w(Set::LEFT.blocks());
        let n = left.min(self.ls.w(room.blocks()));
        let moves = self.ls.w(emitter.wrapping_add(0x150));
        let mut sizes = [0, 1, 2, 3, 4].map(|i| self.ls.w(SIZES + 16 * i) * n);
        sizes[4] = self.ls.w(moves.wrapping_add(0x6A0)) * n;
        let from = Set::LEFT.streams(self.ls);
        let rooms = room.streams(self.ls);
        let at = [0, 1, 2, 3, 4].map(|i| (from[i] & 127).wrapping_add(rooms[i]));
        // The other two are only written.
        for i in [4, 0, 1] {
            self.get(at[i], from[i], sizes[i], READ_TAG);
        }
        let next = [0, 1, 2, 3, 4].map(|i| from[i].wrapping_add(sizes[i]));
        Set::LEFT.set_streams(self.ls, next);
        let count = self.ls.w(Set::LEFT.count());
        let these = (n << 3).min(count);
        all(self.ls, Set::LEFT.blocks(), left - n);
        all(self.ls, Set::LEFT.count(), count - these);
        let first = self.ls.w(Set::LEFT.first());
        all(self.ls, Set::LEFT.first(), first.wrapping_add(these));
        to.set_streams(self.ls, at);
        all(self.ls, to.count(), these);
        all(self.ls, to.first(), first);
        all(self.ls, to.blocks(), n);
        n
    }

    /// Puts the whole blocks of the set being filled in main memory (0x3300); with `more` 7, the
    /// last one too.
    pub fn put_out(&mut self, more: u32) {
        let count = self.ls.w(Set::NOW.count());
        let whole = count.wrapping_add(more) & !7;
        let blocks = whole >> 3;
        let sizes = self.sizes(self.drawn_corners()).map(|size| size * blocks);
        let from = Set::NOW.streams(self.ls);
        let to = Set::OUT.streams(self.ls);
        for i in [4, 0, 1, 2, 3] {
            self.put(from[i], to[i], sizes[i], WRITE_TAG);
        }
        let first = self.ls.w(Set::NOW.first());
        for (set, count, at) in [(Set::DRAWN, count.min(whole), from), (Set::KEPT, whole, to)] {
            all(self.ls, set.count(), count);
            all(self.ls, set.first(), first);
            all(self.ls, set.blocks(), blocks);
            set.set_streams(self.ls, at);
        }
        all(self.ls, Set::OUT.count(), whole);
        all(self.ls, Set::OUT.blocks(), blocks);
        let next = [0, 1, 2, 3, 4].map(|i| to[i].wrapping_add(sizes[i]));
        Set::OUT.set_streams(self.ls, next);
    }

    /// Grows the job's bounds by the emitter's particles' (0x3B60).
    pub fn grow(&mut self) {
        let (emitter, state) = (self.emitter(), self.state());
        let [low, high] = bounds::emitters(self.ls, self.f, emitter, state);
        let mut grow = |least: u32, greatest: u32| {
            bounds::include(self.ls, self.f, [least, greatest], [low, high]);
        };
        grow(LEAST, GREATEST);
        if self.ls.w(emitter) & 0x2000 == 0 {
            return;
        }
        let shared = self.ls.w(0x2_1C40);
        for i in 0..self.ls.w(shared.wrapping_add(0x1780)) {
            let at = PARTS.wrapping_add(i.wrapping_mul(144));
            bounds::include(self.ls, self.f, [at, at.wrapping_add(16)], [low, high]);
        }
    }

    /// Moves a block's living particles to its start (0x4280).
    fn pack(&mut self, at: [u32; 5], drawn: u32) {
        let ls = &mut *self.ls;
        let kept = ls.w(KEPT_BYTES);
        let alive: Vec<u32> = (0..8)
            .filter(|i| half(ls, at[0] + 2 * i) & 0x40 != 0)
            .collect();
        for (to, &from) in (0..).zip(&alive) {
            copy(ls, at[0] + 240 + 6 * to, at[0] + 240 + 6 * from, 6);
            for (at, size) in [(at[1], 8), (at[2], 6), (at[3], kept)] {
                one_more(ls, at + size * to, at + size * from, size);
            }
            copy(ls, at[4] + drawn * to, at[4] + drawn * from, drawn);
        }
        // The record is halves, words and bytes, a vector or two of each.
        for by in [0, 0x10, 0x20, 0x30, 0x40, 0x70, 0x80, 0x90, 0xA0, 0xB0] {
            let x = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| half(ls, at[0] + by + 2 * i));
            for i in 0..8 {
                let x = alive.get(i as usize).map_or(0, |&i| x[i as usize]);
                set_half(ls, at[0] + by + 2 * i, x);
            }
        }
        for (part, by) in [(0, 0x50), (4, 0x60)] {
            let x = ls.q(at[0] + by).0;
            // The second four come from the same vector.
            let x = [0, 1, 2, 3].map(|i| alive.get(part + i).map_or(0, |&i| x[i as usize & 3]));
            ls.set_q(at[0] + by, Q(x));
        }
        for by in [0xC0, 0xC8, 0xD0, 0xD8, 0xE0, 0xE8] {
            let x = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| byte(ls, at[0] + by + i));
            for i in 0..8 {
                let x = alive.get(i as usize).map_or(0, |&i| x[i as usize]);
                set_byte(ls, at[0] + by + i, x);
            }
        }
    }

    /// Adds a block's first particles after the `had` that another has (0x3048).
    fn append(&mut self, from: [u32; 5], to: [u32; 5], had: u32, drawn: u32) {
        let more = 8 - had;
        let ls = &mut *self.ls;
        let kept = ls.w(KEPT_BYTES);
        copy(ls, to[0] + 240 + 6 * had, from[0] + 240, 6 * more);
        for (i, size) in [(1, 8), (2, 6), (3, kept), (4, drawn)] {
            copy(ls, to[i] + size * had, from[i], size * more);
        }
        for by in [0, 0x10, 0x20, 0x30, 0x40, 0x70, 0x80, 0x90, 0xA0, 0xB0] {
            for i in had..8 {
                let x = half(ls, from[0] + by + 2 * (i - had));
                set_half(ls, to[0] + by + 2 * i, x);
            }
        }
        for i in had..8 {
            let x = ls.w(from[0] + 0x50 + 4 * (i - had));
            ls.set_w(to[0] + 0x50 + 4 * i, x);
        }
        for by in [0xC0, 0xC8, 0xD0, 0xD8, 0xE0, 0xE8] {
            for i in had..8 {
                let x = byte(ls, from[0] + by + i - had);
                set_byte(ls, to[0] + by + i, x);
            }
        }
    }

    /// Moves on the particles of a set and keeps the living ones, and puts what's full out to
    /// main memory and draws it (0x4728). `left` is how many will be spawned after these.
    /// `waiting` is whether a set is on its way out, and `first` if none was drawn before.
    pub fn step(&mut self, which: u32, left: u32, waiting: &mut bool, first: &mut bool) {
        let (set, room) = (Set::loaded(which), Set::room(which));
        let moves = self.moves();
        if self.ls.w(moves.wrapping_add(0x10)) == self.ls.w(0x1_F270) {
            all(self.ls, 0x2_1A60, if left == 0 { !0 } else { 0 });
            let [_, _, z, w] = self.ls.q(0x2_1A50).0;
            self.ls.set_q(0x2_1A50, Q([set.0, 0, z, w]));
            self.run(Module::Update);
        }
        let moves = self.moves();
        if *waiting {
            // What didn't make a whole block starts the next set.
            self.wait(WRITING);
            let done = self.ls.w(Set::OUT.blocks());
            let count = self.ls.w(Set::OUT.count());
            let blocks = self.ls.w(Set::NOW.blocks()).wrapping_sub(done);
            let sizes = self.sizes(self.drawn_block());
            let was = Set::NOW.streams(self.ls);
            let drawn = self.ls.w(moves.wrapping_add(0x690));
            let one = [36, 8, 6, self.ls.w(KEPT_BYTES), drawn];
            let to = self.filled();
            for i in 0..5 {
                let from = was[i].wrapping_add(one[i] * count);
                copy(self.ls, to[i], from, sizes[i] * blocks);
            }
            let left = self.ls.w(Set::NOW.count()).wrapping_sub(count);
            let first = self.ls.w(Set::NOW.first()).wrapping_add(count);
            all(self.ls, Set::NOW.count(), left);
            all(self.ls, Set::NOW.first(), first);
            all(self.ls, Set::NOW.blocks(), blocks);
            Set::NOW.set_streams(self.ls, to);
            let next = [0, 1, 2, 3, 4].map(|i| to[i].wrapping_add(sizes[i] * (left >> 3)));
            Set::NEXT.set_streams(self.ls, next);
            *waiting = false;
        }

        let drawn = self.ls.w(moves.wrapping_add(0x690));
        let sizes = self.sizes(drawn * 8);
        let kept = self
            .ls
            .w(self.state().wrapping_add(0x120))
            .wrapping_add(0x10);
        let mut total = self.ls.w(kept);
        let mut count = self.ls.w(Set::NOW.count());
        let mut from = set.streams(self.ls);
        let mut to = Set::NEXT.streams(self.ls);
        let on = |at: [u32; 5]| [0, 1, 2, 3, 4].map(|i| at[i].wrapping_add(sizes[i]));
        for _ in 0..self.ls.w(set.count()).div_ceil(8) {
            let alive = |ls: &Ls| {
                (0..8)
                    .filter(|i| half(ls, from[0] + 2 * i) & 0x40 != 0)
                    .count()
            };
            let living = alive(self.ls) as u32;
            if living != 0 {
                total = total.wrapping_add(living);
                self.pack(from, drawn);
                let had = count & 7;
                count = count.wrapping_add(living);
                let mut full = had + living;
                if had != 0 {
                    self.append(from, to, had, drawn);
                }
                if had == 0 || full > 8 {
                    if had != 0 {
                        // Those that didn't fit start the next block.
                        to = on(to);
                        full -= 8;
                        for i in 0..living - full {
                            set_half(self.ls, from[0] + 2 * i, 0);
                        }
                        self.pack(from, drawn);
                    }
                    for i in 0..5 {
                        copy(self.ls, to[i], from[i], sizes[i]);
                    }
                }
                if full > 7 {
                    to = on(to);
                }
            }
            from = on(from);
        }
        Set::NEXT.set_streams(self.ls, to);
        all(self.ls, Set::NOW.count(), count);
        all(self.ls, Set::NOW.blocks(), aligned(count, 8) >> 3);
        all(self.ls, kept, total);
        if left == 0 || count <= self.ls.w(room.count()) {
            return;
        }
        self.grow();
        self.put_out(0);
        *waiting = true;
        self.draw(first);
    }

    /// Draws what was put out, if the module for that is loaded.
    pub fn draw(&mut self, first: &mut bool) {
        let module = self.ls.w(self.moves().wrapping_add(0x20));
        if self.ls.w(0x2_0BB0) == 0 || module != self.ls.w(0x1_F280) {
            return;
        }
        let [_, _, z, w] = self.ls.q(0x2_1A50).0;
        self.ls
            .set_q(0x2_1A50, Q([Set::DRAWN.0, Set::KEPT.0, z, w]));
        all(self.ls, 0x2_1A70, if *first { !0 } else { 0 });
        *first = false;
        self.run(Module::Draw);
    }

    /// Runs a module that is loaded, or skips it if it isn't one of the game's.
    pub(super) fn run(&mut self, module: Module) {
        let mut r = [[0; 4]; 128];
        r[1] = [self.stack; 4];
        // Its functions, the frame's settings and the views'.
        let more = if matches!(module, Module::Draw | Module::OwnDraw) {
            commands::TABLE
        } else {
            tracks::TABLE
        };
        for (r, at) in r[3..].iter_mut().zip([FUNCTIONS, more, 0x2_0B00, 0x2_17D0]) {
            *r = [at; 4];
        }
        let at = self.modules[module as usize];
        let (ls, f) = (&mut *self.ls, self.f);
        let ran = draw::call(ls, self.mfc, &r, f, at)
            || update::call(ls, self.mfc, &r, f, at)
            || live::call(ls, self.mfc, &r, f, at);
        if !ran {
            // All the game's modules are here, but one whose emitter places its particles with a
            // module that isn't loaded can't run. Better a batch of particles less than no game.
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| eprintln!("[aph-particles] module {at:06X} can't run: skipped"));
        }
    }

    /// Starts the corners on each view's screen (0xDD80).
    pub fn start_corners(&mut self) {
        if self.ls.w(0x2_0BB0) == 0 {
            return;
        }
        first_view(self.ls);
        while next_view(self.ls)[0] != 0 {
            let by = self.ls.w(bounds::VIEW) << 4;
            all(self.ls, bounds::SCREEN_LEAST.wrapping_add(by), ONE);
            all(
                self.ls,
                bounds::SCREEN_GREATEST.wrapping_add(by),
                ONE | 1 << 31,
            );
        }
    }
}

/// Moves a particle's `size` bytes, and one more as the original does.
fn one_more(ls: &mut Ls, to: u32, from: u32, size: u32) {
    let x: W = [0, 4, 8, 12].map(|by| {
        [0, 1, 2, 3]
            .iter()
            .fold(0, |x, i| x << 8 | byte(ls, from.wrapping_add(by + i)))
    });
    for by in 0..=(size & 0xFF).min(31 - (to & 15)) {
        let x = x[(by >> 2 & 3) as usize] >> (24 - 8 * (by & 3));
        set_byte(ls, to.wrapping_add(by), x & 0xFF);
    }
}
