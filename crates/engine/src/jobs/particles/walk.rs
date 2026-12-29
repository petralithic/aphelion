//! How the particle job goes through a group's emitters, some of which are groups of their own:
//! which play, what each needs, and running its modules.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::ls::cmd;

use super::blocks::{HIGH, Module, Parent, READING, Set, WHICH, all};
use super::commands::SHARED;
use super::groups::{
    HAS_BLOCKS, LIVE, STARTED, STEP, TIME, all_four, keep_count, keep_waits, new_state,
    start_emitter, step_group, varied, waits, wanted, words_by,
};
use super::modules::named;
use super::parent::{clamp, next_random, next_unit, set_rows, splat, words};
use super::states::{self, quad, set, word};
use super::tracks::{self, EMITTER_AT, FRAME, MATRICES, SCALES, pairs};
use super::unpack;
use crate::jobs::fields::{from_uint, gt, half, to_uint};
use crate::jobs::lanes::{Lanes, ONE, run};
use crate::jobs::spu_ops::W;

/// What each level of groups has, by its number: how many emitters, where they are and what's
/// kept of them; the free part of local store as it begins; whose state it is, how old it is; and
/// which emitter it goes on with.
const COUNT: u32 = 0x1_FE00;
const EMITTERS: u32 = 0x1_FE50;
const SAVED: u32 = 0x1_FEA0;
const LOWS: u32 = 0x1_FEF0;
const HIGHS: u32 = 0x1_FF40;
const OWNERS: u32 = 0x1_FF90;
const AGES: u32 = 0x1_FFE0;
/// Whether each level is still going.
const GOING: u32 = 0x2_0030;
const NEXT: u32 = 0x2_0080;
/// The colour and one more of each level.
const COLOURS: u32 = 0x1_FD60;
const THIRDS: u32 = 0x1_FDB0;
const LOW: u32 = 0x1_F010;
/// Whether the emitter is drawn: as its settings say, and at this distance.
const DRAWS: u32 = 0x2_0BA0;
const DRAWN: u32 = 0x2_0BB0;
/// How far the group is from the nearest view.
const FAR: u32 = 0x2_0E00;
/// The new particles this frame.
const NEW: u32 = 0x2_1640;

/// An emitter waits to start, or has begun to wait.
const WAITS: u32 = 0x0040_0000;
const BEGUN: u32 = 0x0020_0000;

/// A module's number and where it's loaded, and where the shared data has its address and size.
struct Slot {
    number: u32,
    at: u32,
    tag: u32,
    addresses: u32,
    sizes: u32,
}

const fn slot(module: Module) -> Slot {
    let (number, at, tag) = match module {
        Module::Own => (0x1_F250, 0x1_F200, 0x1_F050),
        Module::OwnDraw => (0x1_F260, 0x1_F210, 0x1_F060),
        Module::Update => (0x1_F270, 0x1_F220, 0x1_F050),
        Module::Draw => (0x1_F280, 0x1_F230, 0x1_F050),
        Module::Place => (0x1_F290, 0x1_F240, 0x1_F050),
    };
    let (addresses, sizes) = match module {
        Module::Own | Module::Update => (0xFF0, 0x1104),
        Module::OwnDraw | Module::Draw => (0x1190, 0x1324),
        Module::Place => (0x13F0, 0x15F0),
    };
    Slot {
        number,
        at,
        tag,
        addresses,
        sizes,
    }
}

/// An emitter being worked on.
struct Now {
    /// Its number in its level and its level's times 16.
    number: u32,
    level: u32,
    settings: u32,
    state: u32,
    saved: u32,
    kind: u32,
    draws: bool,
    far: bool,
}

impl Parent<'_, '_> {
    /// Loads the module of a kind that is `number`, unless it is loaded (0xB578 and on); whether
    /// it had to.
    fn load(&mut self, module: Module, number: W) -> bool {
        let slot = slot(module);
        if self.ls.w(slot.number) == number[0] {
            return false;
        }
        let shared = self.ls.w(SHARED);
        let from = word(self.ls, shared, slot.addresses + 4 * number[0]);
        if from == 0 {
            return false;
        }
        let size = half(self.ls, shared.wrapping_add(slot.sizes + 2 * number[0]));
        let (at, tag) = (self.ls.w(slot.at), self.ls.w(slot.tag));
        self.mfc.dma(self.ls, at, from, size, tag, cmd::GET);
        self.modules[module as usize] = named(module, number[0], size);
        self.ls.set_q(slot.number, Q(number));
        true
    }

    /// An emitter of particles: those that live, a set of blocks at a time, then the new ones
    /// (0x4EA0).
    pub fn particles(&mut self, settings: u32, state: u32) {
        self.start_corners();
        let moves = word(self.ls, settings, 0x150);
        let own = word(self.ls, state, 0x120);
        let mut left = self.ls.w(Set::loaded(self.ls.w(WHICH)).blocks());
        all(self.ls, 0x2_1A80, 0);
        let (mut waiting, mut first) = (false, true);
        self.wait(0x1_F0C0);
        self.wraps(settings);
        while left != 0 {
            self.wait(READING);
            let which = self.ls.w(WHICH);
            left = if self.ls.w(Set::LEFT.blocks()) == 0 {
                0
            } else {
                self.bring(settings)
            };
            let more = left | self.ls.w(NEW);
            self.step(which, more, &mut waiting, &mut first);
        }

        let most = quad(self.ls, moves, 0x30);
        let room = pairs_sub(most, quad(self.ls, own, 0x10));
        let new = self.ls.q(NEW).0;
        let new: W = std::array::from_fn(|i| new[i].min(room[i]));
        self.ls.set_q(NEW, Q(new));
        if new[0] != 0 {
            for which in [0, 1] {
                all(self.ls, Set::loaded(which).count(), 0);
            }
            self.start_ramps();
        }
        while self.ls.w(NEW) != 0 {
            let before = self.ls.w(WHICH);
            let done = self.ls.w(Set::loaded(before).count());
            let which = self.ls.q(WHICH).0.map(|x| x ^ 1);
            self.ls.set_q(WHICH, Q(which));
            let (to, room) = (Set::loaded(which[0]), Set::room(which[0]));
            all(self.ls, to.first(), 0);
            let (new, most) = (self.ls.q(NEW).0, self.ls.q(room.count()).0);
            let count: W = std::array::from_fn(|i| new[i].min(most[i]));
            self.ls.set_q(to.count(), Q(count));
            self.ls.set_q(NEW, Q(pairs_sub(new, count)));
            let blocks = count.map(|x| x.wrapping_add(7) >> 3);
            self.ls.set_q(to.blocks(), Q(blocks));
            self.move_ramps(done);
            for i in 0..5 {
                self.ls.set_q(to.stream(i), self.ls.q(room.stream(i)));
            }
            let at = self.ls.w(room.stream(0));
            for i in 0..blocks[0] {
                all(self.ls, at.wrapping_add(288 * i), 0);
            }
            all(self.ls, 0x2_1AD0, !0);
            let more = self.ls.w(NEW);
            self.step(which[0], more, &mut waiting, &mut first);
        }

        if self.ls.w(Set::NOW.count()) != 0 && !waiting {
            self.put_out(7);
        }
        keep_count(self.ls, state);
        if word(self.ls, own, 0x10) != 0 {
            self.grow();
            all(self.ls, 0x2_1A80, !0);
            self.draw(&mut first);
        }
    }

    /// What new particles start with goes evenly from the last frame's to this one's.
    fn start_ramps(&mut self) {
        #[inline(always)]
        fn go<L: Lanes>(o: &mut L, [from, to]: [W; 2], [part, by]: [u32; 2], own: bool) -> [W; 2] {
            let by = L::dup(by);
            let range = o.fs(L::v(to), L::v(from));
            if own {
                // Four particles at a time, a step apart.
                let range = splat::<0, L>(range);
                let four = L::v([1.0f32, 2.0, 3.0, 4.0].map(f32::to_bits));
                let ahead = L::v(fms(o, by, four));
                let at = o.fa(ahead, L::dup(part));
                let first = o.fma(range, at, L::v(from));
                let by = o.fm(by, L::dup(0x4080_0000));
                [first, o.fm(range, by)].map(words::<L>)
            } else {
                let first = o.fma(range, L::dup(part), L::v(from));
                [first, o.fm(range, by)].map(words::<L>)
            }
        }
        /// `x * y - x`.
        #[inline(always)]
        fn fms<L: Lanes>(o: &mut L, x: L::V, y: L::V) -> W {
            let less = L::xor(x, L::dup(1 << 31));
            words::<L>(o.fma(x, y, less))
        }
        let numbers = [self.ls.w(0x2_1650), self.ls.w(0x2_1660)];
        for &(from, to, at, step, own) in &RAMPS {
            let ends = [self.ls.q(from).0, self.ls.q(to).0];
            let [first, by] = run!(self.f, |o| go(o, ends, numbers, own));
            self.ls.set_q(at, Q(first));
            self.ls.set_q(step, Q(by));
        }
        // The size's step is where the drift's belongs.
        self.ls.set_q(0x2_1BB0, self.ls.q(0x2_1BA0));
    }

    /// Moves those on by `count` particles.
    fn move_ramps(&mut self, count: u32) {
        #[inline(always)]
        fn go<L: Lanes>(o: &mut L, at: W, by: W, count: u32) -> W {
            words::<L>(o.fma(L::v(by), L::dup(count), L::v(at)))
        }
        let count = from_uint(count);
        for &(_, _, at, step, _) in RAMPS.iter().filter(|r| r.2 != 0x2_1B00) {
            let (x, by) = (self.ls.q(at).0, self.ls.q(step).0);
            let x = run!(self.f, |o| go(o, x, by, count));
            self.ls.set_q(at, Q(x));
        }
    }

    /// Plays the group for a frame: itself, then its emitters and theirs (0xB298).
    pub fn play_group(&mut self) {
        step_group(self.ls, self.f);
        let mut number = 0;
        all(self.ls, EMITTER_AT, 1);
        loop {
            let level = self.ls.w(EMITTER_AT);
            if level == 0 {
                break;
            }
            let at = 16 * level;
            if self.ls.w(COUNT + at) > number {
                number = self.play_emitter(level, number);
                continue;
            }
            if level > 1 {
                // Back to the group this one is in.
                let owner = self.ls.w(OWNERS + at);
                let own = word(self.ls, owner, 0x120);
                let live = self.ls.q(LIVE + at).0;
                set(self.ls, own, 0x10, live);
                states::pack(self.ls, self.f, 0, 0, owner);
                number = self.ls.w(NEXT + at);
            }
            all(self.ls, EMITTER_AT, level - 1);
        }
        self.ls.set_q(0x2_14F0, self.ls.q(LIVE + 16));
        self.ls.set_q(LOW, self.ls.q(LOWS));
    }

    /// Plays an emitter for a frame, if it does; which to go on with.
    fn play_emitter(&mut self, level: u32, number: u32) -> u32 {
        let at = 16 * level;
        let f = self.f;
        let ls = &mut *self.ls;
        ls.set_q(LOW, ls.q(LOWS + at));
        let add = |x: W, by: u32| x.map(|x| x.wrapping_add(by));
        let from = add(ls.q(EMITTERS + at).0, 160 * number);
        let saved = add(ls.q(SAVED + at).0, 96 * number);
        let settings = unpack::common(ls, f, from[0])[0];
        let draws = ls.q(DRAWS).0;
        let mut w = waits(ls, saved[0]);
        let start = self.starts(level, settings, &mut w);
        let ls = &mut *self.ls;
        let [flags, wait, part] = w;
        if flags[0] & STARTED == 0 && !start {
            keep_waits(ls, saved[0], flags[0], wait[0], part[0]);
            return number + 1;
        }

        let limits = word(ls, settings, 0x60);
        let (away, least) = (ls.q(FAR).0, quad(ls, limits, 0x50));
        let drawn: W = std::array::from_fn(|i| if gt(away[i], least[i]) { 0 } else { draws[i] });
        ls.set_q(DRAWN, Q(drawn));
        let mut now = Now {
            number,
            level,
            settings,
            state: 0,
            saved: saved[0],
            kind: 0,
            draws: drawn[0] != 0,
            far: gt(away[0], least[0]),
        };
        let own = quad(ls, settings, 0xE0);
        self.load(Module::Own, own);
        if now.draws {
            let own = quad(self.ls, settings, 0xF0);
            if self.load(Module::OwnDraw, own) {
                self.start_corners();
            }
        }
        self.wait(0x1_F0E0);
        let ls = &mut *self.ls;
        ls.set_q(HIGH, ls.q(HIGHS + at));
        unpack::particles(ls, f, from, settings);
        let kind = word(ls, settings, 0x50);
        let known = unpack::moves(ls, f, settings, kind);
        assert!(known, "no particle emitter of kind {kind}");
        let state = new_state(ls, [saved, flags, wait, part]);
        (now.state, now.kind) = (state, kind);
        if flags[0] & HAS_BLOCKS != 0 {
            states::unpack_placed(ls, f, saved, state);
            states::unpack(ls, f, kind, settings, state);
        }
        self.place_in_level(&now);
        if start {
            let place = unpack::mover(self.ls, from[0])[0];
            if !start_emitter(self, state, settings, place) {
                return number + 1;
            }
        }
        self.wait(0x1_F0C0);
        if kind == 4 && !self.ready_particles(&now) {
            let flags = quad(self.ls, state, 0).map(|x| x & !STARTED);
            set(self.ls, state, 0, flags);
            self.save(&now);
            return number + 1;
        }
        self.run_emitter(&now, saved)
    }

    /// Whether an emitter that isn't started starts now, and how long it waits (0xB370).
    fn starts(&mut self, level: u32, settings: u32, [flags, wait, part]: &mut [W; 3]) -> bool {
        let (ls, f) = (&mut *self.ls, self.f);
        let age = ls.q(AGES + 16 * level).0;
        if ls.w(GOING + 16 * level) == 0 {
            return false;
        }
        let up_to = |x: W, y: W| gt(x[0], y[0]);
        if flags[0] & WAITS == 0 {
            // It hasn't begun to wait: it does once the group is old enough.
            let random = [next_random(ls)[0]; 4];
            let when = varied(
                f,
                quad(ls, settings, 0xB0),
                quad(ls, settings, 0xC0),
                random,
            );
            for i in 0..4 {
                if flags[i] & BEGUN == 0 {
                    part[i] = when[i];
                }
                flags[i] |= BEGUN | if gt(age[i], part[i]) { WAITS } else { 0 };
            }
            let on = up_to(age, *part);
            let wanted = wanted(ls, settings);
            let chance = next_unit(ls);
            return on && wanted && !up_to(chance, quad(ls, settings, 0xD0));
        }
        let step = ls.q(STEP).0;
        *wait = pairs(*wait, step, u32::saturating_sub);
        // 0 starts once with the group; 1 again and again, 2 and 3 once it has ended.
        let again = word(ls, settings, 0) & 3;
        if again == 0 || wait[0] & 0xFFFF != 0 {
            return false;
        }
        let started = flags[0] & STARTED != 0;
        let anew = again == 1 || !started;
        let wanted = wanted(ls, settings);
        let random = [next_random(ls)[0]; 4];
        let chance = next_unit(ls);
        if anew || again == 3 {
            let long = varied(
                f,
                quad(ls, settings, 0x90),
                quad(ls, settings, 0x80),
                random,
            );
            *wait = long.map(|x| {
                let x = to_uint(x, 8) & 0xFFFF;
                x << 16 | x
            });
        }
        wanted && anew && up_to(quad(ls, settings, 0xA0), chance)
    }

    /// The matrix, size and colour the emitter has from its level (0xB74C).
    fn place_in_level(&mut self, now: &Now) {
        #[inline(always)]
        fn go<L: Lanes>(o: &mut L, colour: W, far: W, [from, by]: [W; 2]) -> W {
            let part = o.fs(L::v(far), L::v(from));
            let part = o.fm(part, L::v(by));
            let gone = clamp::<L>(part, L::dup(0), L::dup(ONE));
            let left = o.fs(L::dup(ONE), gone);
            let left = L::sel(L::v([0, 0, 0, !0]), left, L::dup(ONE));
            words::<L>(o.fm(L::v(colour), left))
        }
        let ls = &mut *self.ls;
        let at = 16 * now.level;
        ls.set_q(0x2_0BD0, ls.q(STEP));
        ls.set_q(0x2_0BE0, ls.q(TIME));
        let m = tracks::matrix(ls, MATRICES + 4 * at);
        set_rows(ls, 0x2_0C20, &m);
        let flags = word(ls, now.settings, 0);
        let alone = |bit: u32, x: W| if flags & bit == 0 { x } else { [ONE; 4] };
        let size = alone(0x1000, ls.q(SCALES + at).0);
        ls.set_q(0x2_0C60, Q(size));
        ls.set_q(0x2_0C80, ls.q(THIRDS + at));
        let colour = ls.q(COLOURS + at).0;
        let [x, y, z, _] = alone(0x400, colour);
        let [.., w] = alone(0x800, colour);
        let limits = word(ls, now.settings, 0x60);
        let range = [quad(ls, limits, 0x30), quad(ls, limits, 0x40)];
        let far = ls.q(FAR).0;
        let colour = run!(self.f, |o| go(o, [x, y, z, w], far, range));
        ls.set_q(0x2_0C70, Q(colour));
    }

    /// Loads what an emitter of particles needs and starts to bring them; false if there's no
    /// room for them.
    fn ready_particles(&mut self, now: &Now) -> bool {
        let moves = word(self.ls, now.settings, 0x150);
        let [update, place, draw] = [0x10, 0x60, 0x20].map(|by| quad(self.ls, moves, by));
        self.load(Module::Update, update);
        self.load(Module::Place, place);
        if now.draws {
            self.load(Module::Draw, draw);
        }
        if !self.make_room(now.settings, now.state) {
            return false;
        }
        self.bring(now.settings);
        self.ls.set_w(FRAME + 8, NEW);
        true
    }

    /// Runs an emitter's modules, and its particles or the group it is (0xBAC8).
    fn run_emitter(&mut self, now: &Now, saved: W) -> u32 {
        let (settings, state) = (now.settings, now.state);
        let next = now.number + 1;
        self.ls.set_q(0x2_0B10, Q(saved));
        self.ls.set_w(FRAME, settings);
        self.ls.set_w(FRAME + 4, state);
        let turns = quad(self.ls, settings, 0x180);
        let pictures = turns.map(|x| if x.cast_signed() > 0 { !0 } else { 0 });
        self.ls.set_q(0x2_11F0, Q(pictures));
        if turns[0] != 0 {
            let which = word(self.ls, state, 0x170);
            tracks::unpack(self.ls, settings, which);
        }
        if word(self.ls, settings, 0xE0) == self.ls.w(slot(Module::Own).number) {
            self.run(Module::Own);
            let limits = word(self.ls, settings, 0x60);
            let mut flags = quad(self.ls, state, 0);
            if now.far && word(self.ls, limits, 0x80) & 256 != 0 {
                flags = flags.map(|x| x & !STARTED);
                set(self.ls, state, 0, flags);
            }
            if flags[0] & STARTED == 0 {
                let at = LIVE + 16 * now.level;
                let live = self.ls.q(at).0.map(|x| x.wrapping_sub(1));
                self.ls.set_q(at, Q(live));
            }
        }
        if word(self.ls, state, 0) & STARTED == 0 {
            self.save(now);
            return next;
        }
        all(self.ls, 0x2_1280, 0);
        self.ls.set_w(FRAME + 8, 0);
        if now.draws && pictures[0] != 0 {
            self.pictures(settings);
        }
        self.save(now);
        if now.draws && word(self.ls, settings, 0xF0) == self.ls.w(slot(Module::OwnDraw).number) {
            self.wait(0x1_F0D0);
            self.wraps(settings);
            self.run(Module::OwnDraw);
        }
        match now.kind {
            0 => {
                self.enter(now);
                return 0;
            }
            4 => self.particles(settings, state),
            _ => {}
        }
        next
    }

    /// Packs an emitter's state again.
    fn save(&mut self, now: &Now) {
        states::pack_placed(self.ls, self.f, now.saved, now.state);
        states::pack(self.ls, self.f, now.kind, now.settings, now.state);
    }

    /// Goes on with the emitters of one that is a group of its own (0xBCC8).
    fn enter(&mut self, now: &Now) {
        let f = self.f;
        let ls = &mut *self.ls;
        let at = 16 * (now.level + 1);
        let own = word(ls, now.state, 0x120);
        let moves = word(ls, now.settings, 0x150);
        let mut turned = [0x30, 0x40, 0x50].map(|by| quad(ls, now.state, by));
        if word(ls, now.settings, 0) & 32 != 0 {
            let m = tracks::matrix(ls, 0x2_0C20);
            turned = turned.map(|v| run!(f, |o| all_four(o, v, m)));
        }
        set_rows(ls, MATRICES + 4 * at, &turned);
        ls.set_q(MATRICES + 4 * at + 48, Q(quad(ls, now.state, 0xB0)));
        for (to, own_at, by) in [
            (SCALES, 0x40, 0x2_0C60),
            (COLOURS, 0x50, 0x2_0C70),
            (THIRDS, 0x60, 0x2_0C80),
        ] {
            let (a, b) = (quad(ls, own, own_at), ls.q(by).0);
            ls.set_q(to + at, Q(run!(f, |o| words_by(o, a, b))));
        }
        for (to, x) in [
            (COUNT, quad(ls, moves, 0x10)),
            (EMITTERS, quad(ls, moves, 0x20)),
            (SAVED, quad(ls, own, 0)),
            (LOWS, ls.q(LOW).0),
            (HIGHS, ls.q(HIGH).0),
            (OWNERS, [now.state; 4]),
            (AGES, quad(ls, own, 0x30)),
            (GOING, quad(ls, own, 0x20)),
            (NEXT, [now.number + 1; 4]),
            (LIVE, quad(ls, own, 0x10)),
        ] {
            ls.set_q(to + at, Q(x));
        }
        all(ls, EMITTER_AT, now.level + 1);
    }
}

/// What new particles start with: the last frame's and this one's, then where it is for the next
/// four and its step; whether each particle has its own.
const RAMPS: [(u32, u32, u32, u32, bool); 11] = [
    (0x2_1670, 0x2_1720, 0x2_1AE0, 0x2_1B90, true),
    (0x2_1690, 0x2_1740, 0x2_1B00, 0x2_1BB0, false),
    (0x2_1680, 0x2_1730, 0x2_1AF0, 0x2_1BA0, false),
    (0x2_16A0, 0x2_1750, 0x2_1B10, 0x2_1BC0, true),
    (0x2_16B0, 0x2_1760, 0x2_1B20, 0x2_1BD0, true),
    (0x2_16C0, 0x2_1770, 0x2_1B30, 0x2_1BE0, true),
    (0x2_16D0, 0x2_1780, 0x2_1B40, 0x2_1BF0, true),
    (0x2_16E0, 0x2_1790, 0x2_1B50, 0x2_1C00, true),
    (0x2_16F0, 0x2_17A0, 0x2_1B60, 0x2_1C10, true),
    (0x2_1700, 0x2_17B0, 0x2_1B70, 0x2_1C20, false),
    (0x2_1710, 0x2_17C0, 0x2_1B80, 0x2_1C30, true),
];

fn pairs_sub(a: W, b: W) -> W {
    std::array::from_fn(|i| a[i].wrapping_sub(b[i]))
}
