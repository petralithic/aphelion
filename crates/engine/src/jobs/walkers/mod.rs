//! Which way the things that walk go (SPU job GUID 4372FE02, job_B18180), the whole job: its main
//! function at local store 0x4B58.
//!
//! The level has a mesh of what can be walked on, in clusters ([`mesh`]), of two kinds. For each
//! walker the job is asked about it finds where on the mesh the walker and its goal are
//! ([`locate`]), the triangles to go over from one to the other ([`search`], unless the way from an
//! earlier frame still does), and the shortest way through their edges ([`follow`]). Then it makes a
//! curve to the next turn that keeps clear of the mesh's borders, and looks how far the way is free
//! ([`sweep`]).
//!
//! r3 is the job's data in main memory: the meshes, the lists of who to work for, and the ways kept
//! from one frame to the next. Things that fly have a list of their own, which this doesn't do; no
//! level seen so far has any.

mod follow;
mod locate;
mod mesh;
mod search;
mod sweep;

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use self::follow::{MOST_STEPS, follow, step};
use self::locate::spot;
use self::mesh::{Mesh, spread};
use self::search::{Spot, Trip, search};
use self::sweep::sweep;
use super::effects::ops::{NO_W, dot, gt as over_it, length, root};
use super::fields::{LockMfc, byte, gt, half, set_byte, set_half};
use super::lanes::{HALF, Lanes, ONE, SIGN, run};
use super::particles::parent::{X_AXIS, inverse_length, words};
use super::physics::load::{get_as, put_as};
use super::spu_ops::{Regs, W};

/// The job's data, and in it what's used here.
const DATA: u32 = 0xD400;
const DATA_SIZE: u32 = 304;
mod data {
    /// The meshes, for those on foot second; each has its boxes and how many.
    pub const SECOND: u32 = 0x40;
    pub const BOXES: u32 = 0x20;
    pub const COUNT: u32 = 0x30;
    /// 2 when the job is done.
    pub const STATE: u32 = 0x3C;
    /// The walkers: a bit for each to work for, their entries, and how many there may be.
    pub const WALK: u32 = 0x84;
    pub const ENTRIES: u32 = 0x88;
    pub const WALKERS: u32 = 0x100;
    /// The same for those that fly, and two lists of theirs.
    pub const FLY: u32 = 0xF4;
    pub const FLIERS: u32 = 0xEE;
    pub const FLY_LISTS: [u32; 2] = [0xBE, 0xAE];
    /// How many bits of two lists nothing uses.
    pub const UNUSED: [u32; 2] = [0x102, 0x104];
    /// The kept ways: how many there may be, their steps, the ways, and how many ways and steps are
    /// taken.
    pub const WAYS: u32 = 0x112;
    pub const STEPS: u32 = 0x114;
    pub const WAYS_AT: u32 = 0x118;
    pub const TAKEN: u32 = 0x11C;
    pub const STEPS_TAKEN: u32 = 0x11E;
    /// And those of what flies.
    pub const FLY_WAYS: u32 = 0x122;
    pub const FLY_WAYS_AT: u32 = 0x128;
}

/// A walker, by the offsets of its fields.
mod walker {
    pub const SIZE: u32 = 304;
    /// Which way it goes now.
    pub const HEADING: u32 = 0;
    /// Where it wanted to go, and in the last word where on the mesh that is.
    pub const WANTED: u32 = 0x10;
    /// Where it is and which way is up, then the same for its goal.
    pub const PLACE: u32 = 0x20;
    pub const UP: u32 = 0x30;
    pub const GOAL: u32 = 0x40;
    pub const GOAL_UP: u32 = 0x50;
    /// Where it goes over the last edge.
    pub const LAST: u32 = 0x60;
    /// The curve to the next turn, between the two.
    pub const BENDS: [u32; 2] = [0x70, 0x80];
    pub const RADIUS: u32 = 0x90;
    pub const LEAST: u32 = 0x94;
    pub const MOST: u32 = 0x98;
    pub const STEEP: u32 = 0x9C;
    /// What touches were found: 16 on the way, 64 straight on.
    pub const TOUCHES: u32 = 0xA0;
    pub const LONG: u32 = 0xA4;
    pub const TURNS: u32 = 0xAC;
    /// How many steps of its way there are up to the goal, and which mesh it's on.
    pub const STEPS: u32 = 0xAD;
    pub const MESH: u32 = 0xAE;
    /// How often its way was used again.
    pub const REUSED: u32 = 0xAF;
    /// The kept way, or 0xFFFF.
    pub const WAY: u32 = 0xB0;
    /// The triangles and clusters it's on and goes to.
    pub const ENDS: u32 = 0xB4;
    pub const UNSURE: u32 = 0xBC;
    pub const KEPT: u32 = 0xC0;
    /// In [`KEPT`]: it says itself which triangles; and it needs edges it fits through.
    pub const KEEPS: u32 = 4;
    pub const WIDE: u32 = 0x4000_0000;
    /// The next step, and how many there are.
    pub const AT: u32 = 0xC8;
    pub const PATH: u32 = 0xC9;
    pub const FOUND: u32 = 0xCA;
    pub const MISSED: u32 = 0xCB;
    /// The cluster and the triangle the way starts from.
    pub const FROM: u32 = 0xCC;
    /// The next two turns.
    pub const NEXT: u32 = 0xD0;
    /// Where it is when it touches a border and the border's point there: on the way, and straight
    /// on.
    pub const ON_WAY: [u32; 2] = [0xF0, 0x100];
    pub const STRAIGHT: [u32; 2] = [0x110, 0x120];
}

/// What the job has for each: the state, and where the walker is.
mod entry {
    pub const SIZE: u32 = 16;
    pub const WALKER: u32 = 12;
    pub const WORKING: u32 = 1;
    pub const TAKEN: u32 = 2;
    pub const NO_WAY: u32 = 4;
    pub const DONE: u32 = 8;
}

/// A kept way: how many steps it has room for, the first, and whose it is.
mod way {
    pub const SIZE: u32 = 8;
    pub const ROOM: u32 = 0;
    pub const FIRST: u32 = 2;
    pub const OWNER: u32 = 4;
    pub const WALKERS: u32 = 0x20_0000;
}

/// A little more than 1, which a sweep's part starts at.
const WHOLE: u32 = 0x3F80_20C4;
const TINY: u32 = 0x33D6_0000;
const SMALL: u32 = 0x3D4C_CCCC;
const MORE: u32 = 0x38D1_B717;
const MINUS_ONE: u32 = ONE | SIGN;
const EIGHT: u32 = 0x4100_0000;
const SIX: u32 = 0x40C0_0000;

/// The part of local store the job leaves different from the lifted code: what it works in and its
/// stack. Nothing reads it once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    DATA..r1.wrapping_add(0x20)
}

/// `x` without its last word.
const fn no_w([x, y, z, _]: W) -> W {
    [x, y, z, 0]
}

/// The free part of local store from there on.
#[derive(Clone, Copy)]
struct Room(u32);

impl Room {
    /// Takes `size` bytes from the next line on.
    const fn take(&mut self, size: u32) -> u32 {
        let at = self.0.next_multiple_of(128);
        self.0 = at + size;
        at
    }
}

/// What stays in local store all through the job.
struct Job {
    ways: u32,
    boxes: [u32; 2],
}

impl Job {
    /// The mesh for that kind of walker.
    fn mesh(&self, ls: &Ls, kind: u32) -> Mesh {
        let (data, boxes) = if kind == 0 {
            (DATA + data::SECOND, self.boxes[1])
        } else {
            (DATA, self.boxes[0])
        };
        Mesh {
            data,
            boxes,
            count: half(ls, data + data::COUNT),
        }
    }
}

/// A direction, its length in the last word; `none` for one of no length.
#[inline(always)]
fn direction<L: Lanes>(o: &mut L, v: L::V, square: L::V) -> L::V {
    if over_it::<L>(square, L::dup(TINY)) {
        let per = inverse_length(o, square);
        o.fm(v, per)
    } else {
        L::v(X_AXIS)
    }
}

#[inline(always)]
fn with_w([x, y, z, _]: W, w: u32) -> W {
    [x, y, z, w]
}

/// `at` + `dir` `by`.
#[inline(always)]
fn on<L: Lanes>(o: &mut L, at: W, dir: W, by: u32) -> W {
    words::<L>(mesh::along(o, at, L::v(dir), L::dup(by)))
}

/// Part of the curve to the next turn that's to be made on each side, as long as it touches
/// nothing: from the walker on, and back from the turn (0xA090).
fn curve(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, mesh: Mesh, room: Room, a: u32) {
    let [place, next] = [walker::PLACE, walker::NEXT].map(|at| ls.q(a + at).0);
    let after = if byte(ls, a + walker::TURNS) > 1 {
        walker::NEXT + 16
    } else {
        walker::GOAL
    };
    let after = ls.q(a + after).0;
    let radius = ls.w(a + walker::RADIUS);
    let back = run!(f, |o| back(o, [place, next, after], radius));
    let heading = ls.q(a + walker::HEADING).0;
    for (to, at, dir) in [
        (walker::BENDS[1], next, back),
        (walker::BENDS[0], place, with_w(heading, back[3])),
    ] {
        let from = with_w(at, radius);
        let touch = sweep(ls, mfc, f, mesh, room, from, dir, WHOLE);
        let by = touch.map_or(dir[3], |t| f.fm(dir[3], f.fa(t.part, MORE)));
        let point = run!(f, |o| on(o, at, dir, by));
        ls.set_q(a + to, Q(point));
    }
}

/// Which way the curve comes to the turn from, backwards, and how long each side's part is.
#[inline(always)]
fn back<L: Lanes>(o: &mut L, [place, next, after]: [W; 3], radius: u32) -> W {
    let to = o.fs(L::v(next), L::v(no_w(place)));
    let on = o.fs(L::v(after), L::v(no_w(next)));
    let square = dot(o, to, to);
    let long = length(o, square);
    let reach = o.fm(L::dup(radius), L::dup(SIX));
    let by = if over_it::<L>(reach, long) {
        o.fm(long, L::dup(HALF))
    } else {
        reach
    };
    let square = dot(o, on, on);
    let on = direction(o, on, square);
    let back = o.fm(on, L::v([MINUS_ONE, MINUS_ONE, MINUS_ONE, ONE]));
    with_w(words::<L>(back), words::<L>(by)[0])
}

/// The middle of the curve between two points and the two that bend it.
#[inline(always)]
fn middle<L: Lanes>(o: &mut L, [a, b, c, d]: [W; 4]) -> W {
    const EIGHTH: u32 = 0x3E00_0000;
    const REST: u32 = 0x3EC0_0000;
    let part = |o: &mut L, v: W, by: u32| {
        let v = o.fm(L::v(v), spread::<L>(L::dup(by)));
        L::and(v, L::v(NO_W))
    };
    let b = part(o, b, REST);
    let sum = o.fma(L::v(a), spread::<L>(L::dup(EIGHTH)), b);
    let c = part(o, c, REST);
    let sum = o.fa(sum, c);
    let d = part(o, d, EIGHTH);
    words::<L>(o.fa(sum, d))
}

/// From one point to another, with how far in the last word. The way is as long as that, not 1.
#[inline(always)]
fn between<L: Lanes>(o: &mut L, from: W, to: W) -> W {
    let way = o.fs(L::v(to), L::v(no_w(from)));
    let square = dot(o, way, way);
    let long = length(o, square);
    with_w(words::<L>(way), words::<L>(long)[0])
}

/// How far along `dir` a point is from another.
#[inline(always)]
fn reach<L: Lanes>(o: &mut L, [from, to]: [W; 2], dir: W) -> u32 {
    let to = o.fs(L::v(to), L::v(no_w(from)));
    words::<L>(dot(o, to, L::v(dir)))[0]
}

/// What came of looking for a walker's way.
#[derive(PartialEq, Eq)]
enum Route {
    None,
    /// The one it had still does.
    Kept,
    New,
}

/// Whether the way the walker has still goes from `start` to `goal`, and from which step to which.
fn still_good(ls: &mut Ls, a: u32, saved: u32, [start, goal]: [u32; 2]) -> bool {
    use walker::{AT, FROM, PATH, STEPS};
    let place = |ls: &Ls, at: u32| [half(ls, at), half(ls, at + 2)];
    let of = |ls: &Ls, at: u32| [spot::CLUSTER, spot::TRIANGLE].map(|i| half(ls, at + i));
    let beyond = |ls: &Ls, i: u32| place(ls, saved + step::SIZE * i + step::PLACE);
    let here = of(ls, start);
    let Some(at) = (0..byte(ls, a + STEPS)).find(|&i| {
        here == match i {
            0 => place(ls, a + FROM),
            i => beyond(ls, i - 1),
        }
    }) else {
        return false;
    };
    set_byte(ls, a + AT, at);
    let there = of(ls, goal);
    let Some(last) = (at..byte(ls, a + PATH))
        .rev()
        .find(|&i| beyond(ls, i) == there)
    else {
        return false;
    };
    set_byte(ls, a + STEPS, last + 1);
    true
}

/// The walker's way from `start` to `goal`, its steps at `saved` (0xA3D0).
#[allow(clippy::too_many_arguments)]
fn route(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    mesh: Mesh,
    room: Room,
    a: u32,
    [start, goal]: [u32; 2],
    saved: u32,
) -> Route {
    use walker::*;
    let good = still_good(ls, a, saved, [start, goal]);
    let ends = [start, goal].map(|s| ls.w(s + spot::PLACE));
    let points = [start, goal].map(|s| ls.q(s + spot::POINT).0);
    ls.set_w(a + ENDS, ends[0]);
    ls.set_w(a + ENDS + 4, ends[1]);
    for (at, up, spot, point) in [
        (PLACE, UP, start, points[0]),
        (GOAL, GOAL_UP, goal, points[1]),
    ] {
        let w = ls.w(a + at + 12);
        ls.set_q(a + at, Q(with_w(point, w)));
        let height = f.fs(0, ls.w(a + up + 12));
        let [x, y, z, _] = ls.q(spot + spot::WAY).0;
        ls.set_q(
            a + up,
            Q([
                f.fm(x, MINUS_ONE),
                f.fm(y, MINUS_ONE),
                f.fm(z, MINUS_ONE),
                height,
            ]),
        );
    }
    ls.set_q(a + NEXT, Q(points[1]));
    ls.set_q(a + NEXT + 16, Q(points[1]));
    let to = ls.q(a + GOAL);
    ls.set_q(a + LAST, to);
    let flags = ls.w(a + KEPT);
    let mut found = Route::Kept;
    if ends[0] == ends[1] {
        set_byte(ls, a + STEPS, 0);
        set_byte(ls, a + AT, 0);
    } else if !good || flags & KEEPS == 0 && byte(ls, a + REUSED) > 7 {
        let [from, to] = [0, 1].map(|i| Spot {
            cluster: ends[i] & 0xFFFF,
            triangle: ends[i] >> 16,
            point: points[i],
        });
        let steep = ls.w(a + STEEP);
        let trip = Trip {
            start: from,
            goal: to,
            radius: ls.w(a + RADIUS),
            wide: flags & WIDE != 0,
            least: ls.w(a + LEAST) ^ SIGN,
            most: ls.w(a + MOST),
            steep: [steep ^ SIGN, steep],
        };
        set_byte(ls, a + REUSED, 0);
        let Some(steps) = search(ls, mfc, f, mesh, room, &trip, saved) else {
            return Route::None;
        };
        set_byte(ls, a + STEPS, steps);
        set_byte(ls, a + PATH, steps);
        set_byte(ls, a + AT, 0);
        ls.set_w(a + FROM, ends[0].rotate_left(16));
        found = Route::New;
    }
    let used = byte(ls, a + REUSED);
    set_byte(ls, a + REUSED, used + 1);
    let mark = |ls: &mut Ls, bits: u32| {
        let now = byte(ls, a + FOUND);
        set_byte(ls, a + FOUND, now | bits);
    };
    mark(ls, 7);
    let rounds = if used == 0 { 4 } else { 1 };
    let mut aims = [[0; 4]; MOST_STEPS];
    let mut passed = Vec::new();
    for round in 0..rounds {
        passed = follow(ls, mfc, f, mesh, room, round == 0, a, saved, &mut aims);
    }
    mark(ls, 8);
    if byte(ls, a + TURNS) == 0 || flags & KEEPS != 0 {
        return found;
    }
    curve(ls, mfc, f, mesh, room, a);
    // When its middle touches something, it turns at a point before that too.
    let ends = [PLACE, BENDS[0], BENDS[1], NEXT].map(|at| ls.q(a + at).0);
    let middle = run!(f, |o| middle(o, ends));
    let dir = run!(f, |o| between(o, ends[0], middle));
    let from = with_w(ends[0], ls.w(a + RADIUS));
    if let Some(touch) = sweep(ls, mfc, f, mesh, room, from, dir, WHOLE)
        && let Some(&last) = passed.last()
    {
        let far = f.fm(dir[3], f.fa(touch.part, MORE));
        let far = f.fm(far, far);
        let past = |p: &W| {
            let on = run!(f, |o| reach(o, [ends[0], *p], dir));
            gt(f.fm(on, on), far)
        };
        let point = passed.iter().copied().find(past).unwrap_or(last);
        let next = ls.q(a + NEXT);
        ls.set_q(a + NEXT + 16, next);
        ls.set_q(a + NEXT, Q(point));
        set_byte(ls, a + TURNS, 2);
        curve(ls, mfc, f, mesh, room, a);
    }
    found
}

/// Keeps a new way's steps for the frames to come, where the old one was if they fit there
/// (0xB19C).
fn keep(ls: &mut Ls, mfc: &mut dyn LockMfc, job: &Job, a: u32, id: u32, saved: u32) {
    let steps = byte(ls, a + walker::PATH).next_multiple_of(2);
    let old = half(ls, a + walker::WAY);
    let mut at = job.ways + way::SIZE * old;
    if old == 0xFFFF || half(ls, at + way::ROOM) < steps {
        if old != 0xFFFF {
            ls.set_w(at + way::OWNER, !0);
        }
        let new = half(ls, DATA + data::TAKEN);
        let first = half(ls, DATA + data::STEPS_TAKEN);
        set_half(ls, a + walker::WAY, new);
        at = job.ways + way::SIZE * new;
        set_half(ls, at + way::FIRST, first);
        set_half(ls, at + way::ROOM, steps);
        ls.set_w(at + way::OWNER, id | way::WALKERS);
        set_half(ls, DATA + data::STEPS_TAKEN, first + steps);
        set_half(ls, DATA + data::TAKEN, new + 1);
    }
    let to = steps_at(ls, at);
    put_as(ls, mfc, saved, to, half(ls, at + way::ROOM) * step::SIZE, 1);
}

/// Where a kept way's steps are in main memory.
fn steps_at(ls: &Ls, way: u32) -> u32 {
    ls.w(DATA + data::STEPS)
        .wrapping_add(step::SIZE * half(ls, way + way::FIRST))
}

/// The way to the next turn, no farther than `most`; up, and a little, when there's none.
#[inline(always)]
fn ahead<L: Lanes>(o: &mut L, place: W, next: W, most: u32) -> (W, bool) {
    let way = o.fs(L::v(next), L::v(no_w(place)));
    let square = dot(o, way, way);
    let long = root(o, square);
    let most = L::dup(most);
    let long = if over_it::<L>(most, long) { long } else { most };
    if over_it::<L>(L::dup(SMALL), long) {
        return ([0, 0, ONE, SMALL], true);
    }
    let dir = direction(o, way, square);
    let way = o.fm(dir, spread::<L>(long));
    let square = dot(o, way, way);
    let long = length(o, square);
    let dir = direction(o, way, square);
    (with_w(words::<L>(dir), words::<L>(long)[0]), false)
}

/// Looks what the walker touches on the way to its next turn, and the way it goes now (0xAE80).
fn look(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, mesh: Mesh, room: Room, a: u32, outside: bool) {
    use walker::*;
    let [place, next, heading] = [PLACE, NEXT, HEADING].map(|at| ls.q(a + at).0);
    let radius = ls.w(a + RADIUS);
    let most = f.fm(radius, EIGHT);
    let (dir, still) = run!(f, |o| ahead(o, place, next, most));
    let wide = if still { f.fa(radius, SMALL) } else { radius };
    let long = ls.w(a + LONG);
    let straight = with_w(heading, if gt(long, most) { most } else { long });
    if outside {
        return;
    }
    for (wide, dir, part, [middle, border], bit) in [
        (wide, dir, WHOLE, ON_WAY, 16),
        (radius, straight, ONE, STRAIGHT, 64),
    ] {
        let from = with_w(place, wide);
        if let Some(touch) = sweep(ls, mfc, f, mesh, room, from, dir, part) {
            ls.set_q(a + border, Q(touch.border));
            ls.set_q(a + middle, Q(touch.middle));
            let now = ls.w(a + TOUCHES);
            ls.set_w(a + TOUCHES, now | bit);
        }
    }
}

/// Works for one walker (0xAAB8).
#[allow(clippy::too_many_arguments)]
fn walk(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    job: &Job,
    mut room: Room,
    id: u32,
    entry: u32,
) {
    use walker::*;
    const MOST_KEPT: u32 = 512;
    set_byte(ls, entry, entry::TAKEN);
    let a = room.take(SIZE);
    let from = ls.w(entry + entry::WALKER);
    get_as(ls, mfc, a, from, SIZE, 1);
    let saved = room.take(MOST_KEPT);
    let old = half(ls, a + WAY);
    if old != 0xFFFF {
        let way = job.ways + way::SIZE * old;
        let from = steps_at(ls, way);
        get_as(
            ls,
            mfc,
            saved,
            from,
            half(ls, way + way::ROOM) * step::SIZE,
            1,
        );
    }
    for at in [MISSED, TURNS, FOUND] {
        set_byte(ls, a + at, 0);
    }
    let goal = ls.q(a + GOAL);
    ls.set_q(a + NEXT, goal);
    ls.set_q(a + NEXT + 16, goal);
    let spots = [0; 2].map(|_: u32| room.take(spot::SIZE));
    let mesh = job.mesh(ls, byte(ls, a + MESH));
    let found = if locate::both(ls, mfc, f, job, room, a, spots) {
        route(ls, mfc, f, mesh, room, a, spots, saved)
    } else {
        Route::None
    };
    ls.set_w(a + TOUCHES, 0);
    set_byte(ls, a + UNSURE, 0);
    let state = if found == Route::None {
        entry::NO_WAY
    } else {
        if found == Route::New {
            keep(ls, mfc, job, a, id, saved);
        }
        let outside = byte(ls, spots[0] + spot::OUTSIDE) != 0;
        look(ls, mfc, f, mesh, room, a, outside);
        set_byte(ls, a + FOUND, 0xFF);
        entry::DONE
    };
    set_byte(ls, entry, (entry::TAKEN | state) & !entry::WORKING);
    put_as(ls, mfc, a + 16, from.wrapping_add(16), SIZE - 16, 1);
}

/// Whether the kernel takes a call: the stack pointer is where the frames fit, and nothing that
/// flies wants a way. `word` reads main memory.
pub fn supported(r: &Regs, word: impl Fn(u32) -> u32) -> bool {
    let [r1, data] = [1, 3].map(|i: usize| r[i][0]);
    let there = r1 & 15 == 0 && (0x3_F000..0x3_FFE0).contains(&r1) && data & 15 == 0 && data != 0;
    there && {
        let fliers = word(data + (data::FLIERS & !3)) & 0xFFFF;
        let bits = word(data + data::FLY);
        (0..fliers).step_by(32).all(|i| {
            let last = !0 << 32_u32.saturating_sub(fliers - i);
            word(bits + i / 8) & last == 0
        })
    }
}

/// The job (0x4B58).
pub fn run(ls: &mut Ls, r: &Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    const PUT_IN_ORDER: u32 = 0x22;
    let from = r[3][0];
    get_as(ls, mfc, DATA, from, DATA_SIZE, 1);
    let count = |ls: &Ls, at: u32| half(ls, DATA + at);
    let mut room = Room(DATA + DATA_SIZE);
    for at in data::UNUSED {
        room.take(count(ls, at) >> 5);
    }
    // Where everything is stays as it was: rounded up sizes send what the frames before left there.
    let [walkers, fliers] = [data::WALKERS, data::FLIERS].map(|at| count(ls, at));
    room.take(2 * walkers);
    room.take(2 * fliers);
    let bits = room.take(walkers >> 3);
    room.take(fliers >> 3);
    room.take(2 * walkers.max(fliers));
    let boxes = [0, data::SECOND].map(|at| count(ls, at + data::COUNT));
    let most = boxes[0].max(boxes[1]).next_multiple_of(128);
    room.take(2 * most + (most >> 3));
    let mut bring = |ls: &mut Ls, part: u32, size: u32| {
        let to = room.take(size);
        let from = ls.w(DATA + part);
        get_as(ls, mfc, to, from, size, 1);
        to
    };
    let [ways, fly_ways] = [data::WAYS, data::FLY_WAYS].map(|at| count(ls, at) * way::SIZE);
    let ways = [
        (data::WAYS_AT, bring(ls, data::WAYS_AT, ways), ways),
        (
            data::FLY_WAYS_AT,
            bring(ls, data::FLY_WAYS_AT, fly_ways),
            fly_ways,
        ),
    ];
    let job = Job {
        ways: ways[0].1,
        boxes: [
            bring(ls, data::BOXES, boxes[0] * 32),
            bring(ls, data::SECOND + data::BOXES, boxes[1] * 32),
        ],
    };
    let list = ls.w(DATA + data::WALK);
    get_as(ls, mfc, bits, list, walkers >> 3, 1);
    for at in data::FLY_LISTS {
        room.take(count(ls, at) * 16 + 16);
    }
    let entry = room.take(entry::SIZE);
    for word in 0..walkers.div_ceil(32) {
        let mut left = ls.w(bits + 4 * word);
        while left != 0 {
            let bit = left.leading_zeros();
            left &= !(1 << (31 - bit));
            let id = 32 * word + bit;
            if id >= walkers {
                break;
            }
            // The game counts a word's bits from the lowest.
            let id = id ^ 31;
            let from = ls.w(DATA + data::ENTRIES).wrapping_add(entry::SIZE * id);
            get_as(ls, mfc, entry, from, entry::SIZE, 1);
            walk(ls, mfc, f, &job, room, id, entry);
            put_as(ls, mfc, entry, from, entry::SIZE, 1);
        }
    }
    for (part, at, size) in ways {
        let to = ls.w(DATA + part);
        put_as(ls, mfc, at, to, size.next_multiple_of(64), 1);
    }
    ls.set_w(DATA + data::STATE, 2);
    mfc.dma(ls, DATA, from, DATA_SIZE, 1, PUT_IN_ORDER);
    mfc.wait_all(1 << 1);
}
