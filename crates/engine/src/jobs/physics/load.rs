//! What a run starts with: each ragdoll's shapes, bones and bodies brought from main memory, and
//! where its bodies touch the planes and the rigid objects round it.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::bones::set_rows;
use super::shapes;
use crate::jobs::fields::{LockMfc, line_get, line_put, to_uint};
use crate::jobs::lanes::{Lanes, ONE, SIGN, run};
use crate::jobs::particles::parent::{sum, words};
use crate::jobs::simd::map;
use crate::jobs::spu_ops::W;

/// The line of main memory the run shares with others is worked on here.
const LINE: u32 = 0x1_C980;
/// Where the next contact goes, and how many there is room for.
const CONTACTS: u32 = 0x1_C380;
const MOST_CONTACTS: u32 = 329;
const CONTACT: u32 = 112;
/// Where a test leaves what it finds, and the points in it.
pub const FOUND: u32 = 0x1_C570;
const POINTS: u32 = FOUND + 16;
/// The plane tests' addresses and sizes by a shape's kind (box, ball, capsule), and where they
/// start once they're loaded.
const TESTS: [[u32; 2]; 3] = [
    [0x1_C478, 0x1_C568],
    [0x1_C46C, 0x1_C55C],
    [0x1_C470, 0x1_C560],
];
pub const ENTRIES: u32 = 0x1_C8F0;

/// The tests of two shapes: two balls, a ball and a capsule, a ball and a box, two capsules, a
/// capsule and a box, two boxes.
const PAIRS: [[u32; 2]; 6] = [
    [0x1_C430, 0x1_C520],
    [0x1_C434, 0x1_C524],
    [0x1_C440, 0x1_C530],
    [0x1_C444, 0x1_C534],
    [0x1_C450, 0x1_C540],
    [0x1_C460, 0x1_C550],
];
pub const PAIR_ENTRIES: u32 = 0x1_C900;
/// The first kind of shape: a box, then a ball and a capsule.
const BOX: u32 = 4;

/// In the run's state: what kind it is, the shared line's address, and how many ragdolls.
const KIND: u32 = 0x18C4;
const SHARED: u32 = 0x18B0;
pub const RAGDOLLS: u32 = 0x18C2;
/// A ragdoll's part of the state, from its number by this: its flags' third bit says it's there.
pub const RAGDOLL: u32 = 96;
pub const FLAGS: u32 = 0xDE;
/// Its flags: that it has bodies, and that the others are nothing to it.
pub const BODIES: u32 = 4;
const ALONE: u32 = 16;
/// The world's own shapes in the state: their address, and a mask of those that count.
const WORLD: u32 = 0x18A4;
/// Which of its bodies are in play, a bit each.
const IN_PLAY: u32 = 0x80;

/// The block a ragdoll's planes come in: how many, and the first, each of 48 bytes.
pub const PLANES_SIZE: u32 = 6704;
const PLANES: u32 = 0x29;
/// How many rigid objects are near, whose addresses are at 0x30.
const OBJECTS: u32 = 0x2A;
const PLANE: u32 = 0x230;
pub const BODY: u32 = 368;
const SHAPE: u32 = 80;

/// `size` bits of the word at `at`, the first at `at` itself.
fn part(ls: &Ls, at: u32, size: u32) -> u32 {
    ls.w(at) >> (32 - size - 8 * (at & 3)) & ((1 << size) - 1)
}

pub fn set_part(ls: &mut Ls, at: u32, size: u32, to: u32) {
    let by = 32 - size - 8 * (at & 3);
    let mask = ((1 << size) - 1) << by;
    ls.set_w(at, ls.w(at) & !mask | to << by & mask);
}

pub fn byte(ls: &Ls, at: u32) -> u32 {
    part(ls, at, 8)
}

pub fn set_byte(ls: &mut Ls, at: u32, to: u32) {
    set_part(ls, at, 8, to);
}

/// Room to work in, from its first word up, and how much is left, from its second.
#[derive(Clone, Copy)]
pub struct Heap(pub u32);

impl Heap {
    /// Takes `size` bytes (0xB058).
    pub fn take(self, ls: &mut Ls, size: u32) -> u32 {
        let size = size.wrapping_add(15) & !15;
        let [at, left] = self.mark(ls);
        self.back(ls, [at.wrapping_add(size), left.wrapping_sub(size)]);
        at.wrapping_add(ls.w(self.0.wrapping_add(8)))
    }

    /// Where it is now, to go [`Self::back`] to.
    pub fn mark(self, ls: &Ls) -> [u32; 2] {
        [ls.w(self.0), ls.w(self.0.wrapping_add(4))]
    }

    pub fn back(self, ls: &mut Ls, [at, left]: [u32; 2]) {
        ls.set_w(self.0, at);
        ls.set_w(self.0.wrapping_add(4), left);
    }
}

pub fn get(ls: &mut Ls, mfc: &mut dyn LockMfc, to: u32, from: u32, size: u32) {
    pieces(ls, mfc, [to, from, size], 0, cmd::GET);
}

pub fn put(ls: &mut Ls, mfc: &mut dyn LockMfc, from: u32, to: u32, size: u32) {
    pieces(ls, mfc, [from, to, size], 0, cmd::PUT);
}

/// [`get`] with a tag of its own, done when it returns (0x10AE8).
pub fn get_as(ls: &mut Ls, mfc: &mut dyn LockMfc, to: u32, from: u32, size: u32, tag: u32) {
    pieces(ls, mfc, [to, from, size], tag, cmd::GET);
    mfc.wait_all(1 << tag);
}

/// [`put`] with a tag of its own, done when it returns (0x10B58).
pub fn put_as(ls: &mut Ls, mfc: &mut dyn LockMfc, from: u32, to: u32, size: u32, tag: u32) {
    pieces(ls, mfc, [from, to, size], tag, cmd::PUT);
    mfc.wait_all(1 << tag);
}

/// Moves `size` bytes, at most 16 KB at a time (0x11198, 0x110B8).
fn pieces(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    [here, there, size]: [u32; 3],
    tag: u32,
    command: u32,
) {
    const MOST: u32 = 0x4000;
    for by in (0..size).step_by(MOST as usize) {
        let n = (size - by).min(MOST);
        mfc.dma(
            ls,
            here.wrapping_add(by),
            there.wrapping_add(by),
            n,
            tag,
            command,
        );
    }
}

/// [`get`] into room of its own.
pub fn bring(ls: &mut Ls, mfc: &mut dyn LockMfc, heap: Heap, from: u32, size: u32) -> u32 {
    let to = heap.take(ls, size);
    get(ls, mfc, to, from, size);
    to
}

/// Swaps this run's part of the shared line for the other's: its first half comes to the state,
/// and the state's second 64 bytes go to its second half (0x9A30).
pub fn share(ls: &mut Ls, mfc: &mut dyn LockMfc, state: u32) {
    let ea = ls.w(state.wrapping_add(SHARED));
    loop {
        line_get(ls, mfc, ea, LINE);
        for by in (0..64).step_by(16) {
            let q = ls.q(LINE + by);
            ls.set_q(state.wrapping_add(by), q);
        }
        for by in (64..128).step_by(16) {
            let q = ls.q(state.wrapping_add(by));
            ls.set_q(LINE + by, q);
        }
        if line_put(ls, mfc, ea, LINE) {
            return;
        }
    }
}

/// The two bones of each shape in `list`, by their numbers in the ragdoll's own list of bones, if
/// it has one, made their places in it (0xCE8). `header` is 48 bytes to work in.
pub fn renumber(ls: &mut Ls, mfc: &mut dyn LockMfc, heap: Heap, info: u32, list: u32, header: u32) {
    let from = ls.w(info.wrapping_add(0x28));
    if from == 0 {
        return;
    }
    let mark = heap.mark(ls);
    let _ = heap.take(ls, 400);
    get(ls, mfc, header, from, 48);
    mfc.wait_all(1);
    let numbers = bring(ls, mfc, heap, ls.w(header.wrapping_add(0x1C)), 128);
    mfc.wait_all(1);
    let mut places = [0xFF_u8; 400];
    for i in 0..ls.h(header.wrapping_add(8)) {
        let number = ls.h(numbers.wrapping_add(2 * u32::from(i)));
        if let Some(place) = places.get_mut(usize::from(number)) {
            *place = i as u8;
        }
    }
    let first = list.wrapping_add(u32::from(ls.h(list)));
    for i in 0..u32::from(ls.h(list.wrapping_add(2))) {
        let shape = first.wrapping_add(SHAPE * i);
        for at in [4, 6].map(|by| shape.wrapping_add(by)) {
            let bone = ls.h(at);
            match places.get(usize::from(bone)) {
                None | Some(0xFF) => {}
                Some(&place) => set_part(ls, at, 16, place.into()),
            }
        }
    }
    heap.back(ls, mark);
}

/// How fast a body moves out of a plane at `at`, by its speed and by its spin: `middle` is its
/// middle.
#[inline(always)]
fn closing<L: Lanes>(o: &mut L, at: W, out: W, [middle, speed, spin]: [W; 3]) -> [L::V; 2] {
    let yzx = |x: L::V| {
        let [x, y, z, _] = L::w(x);
        L::v([y, z, x, x])
    };
    let n = L::v(out);
    let arm = o.fs(L::v(at), L::v(middle));
    let straight = o.fm(n, L::v(speed));
    let turned = o.fm(arm, yzx(n));
    let turned = o.fnms(yzx(arm), n, turned);
    let round = o.fm(yzx(turned), L::v(spin));
    [sum(o, straight), sum(o, round)]
}

#[inline(always)]
fn words_of<L: Lanes>(_: &L, x: L::V) -> W {
    words::<L>(x)
}

/// The other way.
fn away([x, y, z, w]: W) -> W {
    [x ^ SIGN, y ^ SIGN, z ^ SIGN, w]
}

/// `rows` by `scale`, but for the last.
#[inline(always)]
fn scaled<L: Lanes>(o: &mut L, [x, y, z, at]: [W; 4], scale: u32) -> [W; 4] {
    let [x, y, z] = map!([x, y, z], |r| words::<L>(o.fm(L::v(r), L::dup(scale))));
    [x, y, z, at]
}

/// What a contact is of: the body, and what it touches there. `way` is 1, or -1 when the way out points from the body; none leaves
/// it as the test gave it.
struct Touched {
    of: Body,
    other: Other,
    way: Option<u32>,
}

/// A body: its ragdoll, its number among all of them, and where it is.
#[derive(Clone, Copy)]
struct Body {
    ragdoll: u32,
    number: u32,
    at: u32,
}

/// The other side of a contact.
#[derive(Clone, Copy)]
enum Other {
    /// Something that doesn't move with the bodies, by its number.
    Thing(u32),
    /// The world's own shapes: neither what it is nor how fast it nears is told.
    World,
    /// Another ragdoll's body, by the number its shape has; whether it comes first in the contact.
    Body(Body, u32, bool),
}

/// The next contact's place; none when there's no more room.
fn room(ls: &mut Ls) -> Option<u32> {
    let left = ls.w(CONTACTS + 4);
    if left == 0 {
        return None;
    }
    let at = ls.w(CONTACTS);
    ls.set_w(CONTACTS, at.wrapping_add(CONTACT));
    ls.set_w(CONTACTS + 4, left - 1);
    (at != 0).then_some(at)
}

/// Adds the `found` contacts a test left; false when there's no more room.
fn add(ls: &mut Ls, f: Fpu, to: &Touched, found: u32, contacts: u32) -> bool {
    for n in 0..found {
        let from = POINTS.wrapping_add(CONTACT * n);
        let Some(at) = room(ls) else {
            return false;
        };
        let moves = |ls: &Ls, at: u32| [0x60, 0x30, 0x40].map(|by| ls.q(at.wrapping_add(by)).0);
        let (place, out) = (ls.q(from).0, ls.q(from.wrapping_add(0x20)).0);
        let own = moves(ls, to.of.at);
        let others = match to.other {
            Other::Body(body, ..) => Some(moves(ls, body.at)),
            Other::Thing(_) | Other::World => None,
        };
        let (out, closing) = run!(f, |o| {
            let out = to.way.map_or(out, |way| times(o, out, way));
            let [a, b] = closing(o, place, out, own);
            let nears = o.fa(a, b);
            let nears = others.map_or(nears, |others| {
                let [a, b] = closing(o, place, away(out), others);
                let nears = o.fa(nears, a);
                o.fa(nears, b)
            });
            (out, words_of(o, nears)[0])
        });
        let side = |ls: &Ls, b: Body| {
            let name = ls.w(b.at.wrapping_add(0x138));
            [
                name,
                b.ragdoll,
                b.number,
                byte(ls, b.at.wrapping_add(0x16C)),
            ]
        };
        let (mut a, mut b) = (side(ls, to.of), [0, !0, !0, 0xFF]);
        if let Other::Body(body, _, first) = to.other {
            b = side(ls, body);
            if first {
                std::mem::swap(&mut a, &mut b);
            }
        }
        let halves = |k: usize| a[k] << 16 | b[k] & 0xFFFF;
        ls.set_q(at, Q([a[0], b[0], halves(1), halves(2)]));
        ls.set_w(at.wrapping_add(0x14), 0x0101_0000 | a[3] << 8 | b[3]);
        ls.set_q(at.wrapping_add(0x20), Q(place));
        ls.set_q(at.wrapping_add(0x30), Q(out));
        let deep = ls.w(from.wrapping_add(0x48));
        ls.set_w(at.wrapping_add(0x40), deep ^ SIGN);
        if let Other::Thing(number) | Other::Body(_, number, _) = to.other {
            ls.set_w(at.wrapping_add(0x50), closing);
            set_byte(ls, at.wrapping_add(0x60), number);
        }
        let n = ls.w(contacts.wrapping_add(4));
        ls.set_w(contacts.wrapping_add(4), n.wrapping_add(1));
        let end = ls.w(contacts);
        ls.set_w(contacts, end.wrapping_add(CONTACT));
    }
    true
}

#[inline(always)]
fn times<L: Lanes>(o: &mut L, x: W, by: u32) -> W {
    words::<L>(o.fm(L::v(x), L::dup(by)))
}

/// What is wanted of a ragdoll: all of it, all but its bodies, or all but its moved shapes (the
/// others then stand for them).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    All,
    Shapes,
    Unmoved,
}

/// What a ragdoll brings with it: its shapes, with room for them moved; its bodies and
/// bones; which groups its shapes are in; and its matrix, with and without its size.
#[derive(Clone, Copy)]
struct Brought {
    /// Its part of the state, and its number.
    at: u32,
    number: u32,
    /// How many shapes there are.
    count: u32,
    shapes: u32,
    moved: u32,
    bodies: u32,
    bones: u32,
    groups: u32,
    turn: u32,
    world: u32,
}

/// Brings one ragdoll, `at` its part of the state.
fn ragdoll(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    heap: Heap,
    [number, at, work]: [u32; 3],
    want: Want,
) -> Brought {
    let w = |ls: &Ls, by: u32| ls.w(at.wrapping_add(by));
    let b = |ls: &Ls, by: u32| byte(ls, at.wrapping_add(by));
    // A set of shapes is behind a header that says where and how long it is.
    let set = |ls: &Ls, header: u32| {
        let size = u32::from(ls.h(header.wrapping_add(0x24)));
        (ls.w(header.wrapping_add(0x20)), size)
    };
    let from = w(ls, 0x90);
    let turn = bring(ls, mfc, heap, from, 64);
    mfc.wait_all(1);
    let scale = w(ls, 0xB8);
    let world = heap.take(ls, 64);
    let m = shapes::rows(ls, turn);
    set_rows(ls, world, run!(f, |o| scaled(o, m, scale)));

    let from = w(ls, 0x9C);
    let header = bring(ls, mfc, heap, from, 128);
    mfc.wait_all(1);
    let (from, size) = set(ls, header);
    let list = bring(ls, mfc, heap, from, size);
    let mut moved = list;
    if want != Want::Unmoved {
        moved = heap.take(ls, size);
        let mark = heap.mark(ls);
        let from = w(ls, 0xD4);
        let header = bring(ls, mfc, heap, from, 128);
        mfc.wait_all(1);
        let (from, size) = set(ls, header);
        get(ls, mfc, moved, from, size);
        heap.back(ls, mark);
    }

    let size = u32::from(ls.h(at.wrapping_add(0xD8))) << 6;
    let from = w(ls, 0x94);
    let bones = bring(ls, mfc, heap, from, size);
    let named = b(ls, 0xDD);
    let groups = if named == 0 {
        let groups = heap.take(ls, 16);
        ls.set_w(groups, 0);
        groups
    } else {
        let from = w(ls, 0xA4);
        bring(ls, mfc, heap, from, (named + 15) & 0x1F0)
    };
    let mut bodies = 0;
    if want != Want::Shapes {
        let (from, size) = (w(ls, 0xB0), b(ls, 0xDB) * BODY);
        bodies = bring(ls, mfc, heap, from, size);
    }
    mfc.wait_all(1);
    renumber(ls, mfc, heap, at.wrapping_add(IN_PLAY), list, work);

    let first = |ls: &Ls, list: u32| list.wrapping_add(u32::from(ls.h(list)));
    Brought {
        at,
        number,
        count: u32::from(ls.h(list.wrapping_add(2))),
        shapes: first(ls, list),
        moved: first(ls, moved),
        bodies,
        bones,
        groups,
        turn,
        world,
    }
}

/// Whether the planes can touch the shape at `at`: it's one that does, and it's in play. The
/// first bit in play stands for the whole ragdoll, and the shapes in no group (0xFF) go by it.
fn touches(ls: &Ls, at: u32, groups: u32, in_play: u64) -> bool {
    let group = byte(ls, at.wrapping_add(3));
    if byte(ls, at.wrapping_add(10)) & 0x88 != 8 {
        return false;
    }
    let bit = byte(ls, groups.wrapping_add(group));
    let own = byte(ls, at.wrapping_add(3)) & 0x80 == 0
        && in_play.checked_shr(bit).is_some_and(|b| b & 1 != 0);
    if in_play & 1 != 0 {
        group == 0xFF || own
    } else {
        group != 0xFF && own
    }
}

/// The tests of one shape against another. They leave what they find at [`FOUND`], at most 8
/// points, and say how many. `stack` is the caller's.
pub trait Tests {
    /// A shape against a plane, by the shape's kind (0 a box, 1 a ball, 2 a capsule).
    fn plane(&mut self, ls: &mut Ls, kind: u32, shape: u32, plane: u32, stack: u32) -> u32;
    /// Two shapes, the simpler first: 4 x the second's kind and the first's, as [`simple`] has
    /// them. At most `most` points are wanted.
    fn pair(&mut self, ls: &mut Ls, kinds: u32, of: [u32; 2], most: u32, stack: u32) -> u32;
}

impl Brought {
    /// Its shape `k`, where its bones have it, at `to`: its kind.
    fn shape(&self, ls: &mut Ls, f: Fpu, to: u32, k: u32) -> u32 {
        let scale = ls.w(self.at.wrapping_add(0xB8));
        let from = self.shapes.wrapping_add(SHAPE * k);
        let kind = byte(ls, from).wrapping_sub(BOX);
        let (world, bones) = (self.world, self.bones);
        match kind {
            0 => shapes::block(ls, to, from, world, self.turn, bones, scale, f),
            1 => shapes::ball(ls, to, from, world, bones, scale, f),
            2 => shapes::capsule(ls, to, from, world, bones, scale, f),
            _ => panic!("a body's shape of kind {kind}"),
        }
        kind
    }

    /// The shapes of `body` that things can touch now, a bit each.
    fn shapes_of(&self, ls: &Ls, body: u32) -> u64 {
        let own = [0x150, 0x154].map(|by| ls.w(body.wrapping_add(by)));
        let own = u64::from(own[0]) << 32 | u64::from(own[1]);
        let most = byte(ls, body.wrapping_add(0x16B)).min(64);
        (0..most)
            .filter(|k| own >> k & 1 != 0)
            .filter(|&k| self.touches(ls, k))
            .fold(0, |all, k| all | 1 << k)
    }

    fn touches(&self, ls: &Ls, k: u32) -> bool {
        let shape = self.moved.wrapping_add(SHAPE * k);
        touches(ls, shape, self.groups, in_play(ls, self.at))
    }

    /// Its bodies, and their numbers in it.
    fn all(&self, ls: &Ls) -> impl Iterator<Item = (u32, Body)> + use<> {
        let [count, first] = [0xDB, 0xDC].map(|by| byte(ls, self.at.wrapping_add(by)));
        let (ragdoll, bodies) = (self.number, self.bodies);
        (0..count).map(move |i| {
            let at = bodies.wrapping_add(BODY * i);
            let number = first.wrapping_add(i);
            (
                i,
                Body {
                    ragdoll,
                    number,
                    at,
                },
            )
        })
    }
}

/// The set bits' numbers.
fn bits(of: u64) -> impl Iterator<Item = u32> {
    (0..64).filter(move |k| of >> k & 1 != 0)
}

fn in_play(ls: &Ls, at: u32) -> u64 {
    let [a, b] = [IN_PLAY, IN_PLAY + 4].map(|by| ls.w(at.wrapping_add(by)));
    u64::from(a) << 32 | u64::from(b)
}

/// How simple a kind of shape is, as the pair tests are ordered by: a ball, a capsule, a box.
const fn simple(kind: u32) -> u32 {
    [2, 0, 1][kind as usize]
}

/// A pass over the bodies: the job's state, room to work in, the contacts, and the stack of the
/// caller.
#[derive(Clone, Copy)]
pub struct Pass {
    pub state: u32,
    pub heap: Heap,
    pub contacts: u32,
    pub stack: u32,
}

/// Brings code modules the tests call and returns where they start.
fn modules<const N: usize>(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    rooms: [u32; N],
    of: [[u32; 2]; N],
) -> [u32; N] {
    for (to, [from, size]) in rooms.into_iter().zip(of) {
        let [from, size] = [from, size].map(|at| ls.w(at));
        get(ls, mfc, to, from, size);
    }
    mfc.wait_all(1);
    rooms.map(|to| start(ls, to))
}

fn rooms<const N: usize>(ls: &mut Ls, heap: Heap, of: [[u32; 2]; N]) -> [u32; N] {
    of.map(|[_, size]| {
        let size = ls.w(size);
        heap.take(ls, size)
    })
}

fn start(ls: &Ls, to: u32) -> u32 {
    to.wrapping_add(ls.w(to.wrapping_add(0x10)))
        .wrapping_add(32)
}

impl Pass {
    /// Whether the state is of the kind that isn't tested.
    fn idle(self, ls: &Ls) -> bool {
        byte(ls, self.state.wrapping_add(KIND)) & 3 == 1
    }

    /// The ragdolls that are there and not at rest, by their number: up to the first that isn't
    /// there.
    fn ragdolls(self, ls: &Ls) -> impl Iterator<Item = u32> + use<> {
        let state = self.state;
        let there = (0..byte(ls, state.wrapping_add(RAGDOLLS)))
            .take_while(|i| byte(ls, state.wrapping_add(RAGDOLL * i + FLAGS)) & 4 != 0)
            .filter(|i| byte(ls, state.wrapping_add(*i)) == 0)
            .collect::<Vec<_>>();
        there.into_iter()
    }

    /// Starts the contacts, and adds the bodies' with the planes round them (0x1050).
    pub fn planes(self, ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, tests: &mut dyn Tests) {
        let Self {
            state,
            heap,
            contacts,
            stack,
        } = self;
        if self.idle(ls) {
            ls.set_w(contacts.wrapping_add(4), 0);
            return;
        }
        let frame = stack.wrapping_sub(752);
        let start = heap.mark(ls);
        let planes = heap.take(ls, PLANES_SIZE);
        ls.set_w(CONTACTS, contacts.wrapping_add(16));
        ls.set_w(CONTACTS + 4, MOST_CONTACTS);
        ls.set_w(contacts.wrapping_add(4), 0);
        ls.set_w(contacts, 16);
        // The balls' test comes first, then the capsules' and the boxes'.
        for kind in [1, 2, 0] {
            let room = rooms(ls, heap, [TESTS[kind]]);
            let [entry] = modules(ls, mfc, room, [TESTS[kind]]);
            ls.set_w(ENTRIES + 4 * kind as u32, entry);
        }
        share(ls, mfc, state);
        for i in self.ragdolls(ls) {
            let at = state.wrapping_add(RAGDOLL * i);
            let mark = heap.mark(ls);
            let from = ls.w(at.wrapping_add(0xA0));
            let it = ragdoll(
                ls,
                mfc,
                f,
                heap,
                [i, at, frame.wrapping_sub(224)],
                Want::All,
            );
            get(ls, mfc, planes, from, PLANES_SIZE);
            if !against_planes(ls, mfc, f, &it, [planes, contacts, frame], tests) {
                break;
            }
            heap.back(ls, mark);
        }
        heap.back(ls, start);
    }

    /// Adds the bodies' contacts with the rigid objects round them (0x7920).
    pub fn objects(self, ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, tests: &mut dyn Tests) {
        let Self {
            state,
            heap,
            contacts,
            stack,
        } = self;
        if self.idle(ls) {
            return;
        }
        let frame = stack.wrapping_sub(944);
        let start = heap.mark(ls);
        self.go_on(ls);
        let near = heap.take(ls, PLANES_SIZE);
        let rooms = rooms(ls, heap, PAIRS);
        pair_tests(ls, mfc, rooms);
        share(ls, mfc, state);
        for i in self.ragdolls(ls) {
            let at = state.wrapping_add(RAGDOLL * i);
            let mark = heap.mark(ls);
            let from = ls.w(at.wrapping_add(0xA0));
            get(ls, mfc, near, from, PLANES_SIZE);
            mfc.wait_all(1);
            if byte(ls, near.wrapping_add(OBJECTS)) == 0 {
                continue;
            }
            let it = ragdoll(
                ls,
                mfc,
                f,
                heap,
                [i, at, frame.wrapping_sub(224)],
                Want::All,
            );
            if !against_objects(ls, mfc, f, heap, &it, [near, contacts, frame], tests) {
                break;
            }
            heap.back(ls, mark);
        }
        heap.back(ls, start);
    }

    /// The number of ragdolls, and whether the `i`th has bodies, is at rest, and is left out of
    /// what they do to each other.
    fn count(self, ls: &Ls) -> u32 {
        byte(ls, self.state.wrapping_add(RAGDOLLS))
    }

    fn flag(self, ls: &Ls, i: u32, bit: u32) -> bool {
        byte(ls, self.state.wrapping_add(RAGDOLL * i + FLAGS)) & bit != 0
    }

    fn rests(self, ls: &Ls, i: u32) -> bool {
        byte(ls, self.state.wrapping_add(i)) != 0
    }

    /// Starts a pass that has the tests of a pair, by the room its caller took on the stack: its
    /// frame, and the heap as it was.
    fn pairs(self, ls: &mut Ls, mfc: &mut dyn LockMfc, size: u32) -> (u32, [u32; 2]) {
        let start = self.heap.mark(ls);
        self.go_on(ls);
        let rooms = rooms(ls, self.heap, PAIRS);
        pair_tests(ls, mfc, rooms);
        share(ls, mfc, self.state);
        (self.stack.wrapping_sub(size), start)
    }

    fn ragdoll(
        self,
        ls: &mut Ls,
        mfc: &mut dyn LockMfc,
        f: Fpu,
        [i, frame]: [u32; 2],
        want: Want,
    ) -> Brought {
        let at = self.state.wrapping_add(RAGDOLL * i);
        let work = frame.wrapping_sub(224);
        ragdoll(ls, mfc, f, self.heap, [i, at, work], want)
    }

    /// Adds the contacts of the ragdolls' bodies with each other's (0x4750).
    pub fn bodies(self, ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, tests: &mut dyn Tests) {
        if byte(ls, self.state.wrapping_add(KIND)) & 3 != 0 {
            return;
        }
        let (frame, start) = self.pairs(ls, mfc, 1424);
        let count = self.count(ls);
        'all: for i in self.ragdolls(ls) {
            if i + 1 >= count || self.flag(ls, i, ALONE) {
                continue;
            }
            let mark = self.heap.mark(ls);
            let a = self.ragdoll(ls, mfc, f, [i, frame], Want::All);
            for j in i + 1..count {
                if !self.flag(ls, j, BODIES) || self.flag(ls, j, ALONE) || self.rests(ls, j) {
                    continue;
                }
                let mark = self.heap.mark(ls);
                let b = self.ragdoll(ls, mfc, f, [j, frame], Want::All);
                if !against_bodies(ls, f, [&a, &b], [self.contacts, frame], tests) {
                    break 'all;
                }
                self.heap.back(ls, mark);
            }
            self.heap.back(ls, mark);
        }
        self.heap.back(ls, start);
    }

    /// Adds the ragdolls' bodies' contacts with the shapes of those that have no bodies (0x2FE0).
    pub fn shapes(self, ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, tests: &mut dyn Tests) {
        if byte(ls, self.state.wrapping_add(KIND)) & 3 != 0 {
            return;
        }
        let (frame, start) = self.pairs(ls, mfc, 1120);
        let count = self.count(ls);
        'all: for i in self.ragdolls(ls) {
            if i + 1 >= count || self.flag(ls, i, ALONE) {
                continue;
            }
            let mark = self.heap.mark(ls);
            let a = self.ragdoll(ls, mfc, f, [i, frame], Want::All);
            for j in i + 1..count {
                if self.flag(ls, j, BODIES) || self.flag(ls, j, ALONE) || self.rests(ls, j) {
                    continue;
                }
                let mark = self.heap.mark(ls);
                let b = self.ragdoll(ls, mfc, f, [j, frame], Want::Shapes);
                let to = [frame.wrapping_add(128), self.contacts, frame];
                if !against_shapes(ls, f, [&a, &b], &mut (0..b.count), to, tests) {
                    break 'all;
                }
                self.heap.back(ls, mark);
            }
            self.heap.back(ls, mark);
        }
        self.heap.back(ls, start);
    }

    /// Adds the ragdolls' bodies' contacts with the shapes others have for that (0x61B0).
    pub fn marked(self, ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, tests: &mut dyn Tests) {
        if byte(ls, self.state.wrapping_add(KIND)) & 0x83 != 0x80 {
            return;
        }
        let (frame, start) = self.pairs(ls, mfc, 1072);
        'all: for i in self.ragdolls(ls) {
            if self.flag(ls, i, ALONE) {
                continue;
            }
            let mark = self.heap.mark(ls);
            let a = self.ragdoll(ls, mfc, f, [i, frame], Want::All);
            for j in 0..self.count(ls) {
                if j == i {
                    continue;
                }
                if !self.flag(ls, j, BODIES) {
                    break;
                }
                let at = self.state.wrapping_add(RAGDOLL * j);
                let [high, low] = [0xC0, 0xC4].map(|by| ls.w(at.wrapping_add(by)));
                let marked = u64::from(high) << 32 | u64::from(low);
                if self.rests(ls, j) || marked == 0 {
                    continue;
                }
                let mark = self.heap.mark(ls);
                let b = self.ragdoll(ls, mfc, f, [j, frame], Want::Shapes);
                let to = [frame.wrapping_add(192), self.contacts, frame];
                if !against_shapes(ls, f, [&a, &b], &mut bits(marked), to, tests) {
                    break 'all;
                }
                self.heap.back(ls, mark);
            }
            self.heap.back(ls, mark);
        }
        self.heap.back(ls, start);
    }

    /// Adds the ragdolls' bodies' contacts with the state's own shapes, those its mask has
    /// (0x1FD8).
    pub fn world(self, ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, tests: &mut dyn Tests) {
        let Self { state, heap, .. } = self;
        let mask = ls.w(state.wrapping_add(WORLD + 4));
        if byte(ls, state.wrapping_add(KIND)) & 3 != 0 || mask == 0 {
            return;
        }
        let frame = self.stack.wrapping_sub(976);
        let start = heap.mark(ls);
        self.go_on(ls);
        let header = heap.take(ls, 128);
        let rooms = rooms(ls, heap, PAIRS);
        let from = ls.w(state.wrapping_add(WORLD));
        get(ls, mfc, header, from, 128);
        mfc.wait_all(1);
        let size = u32::from(ls.h(header.wrapping_add(0x24)));
        let from = ls.w(header.wrapping_add(0x20));
        let list = bring(ls, mfc, heap, from, size);
        pair_tests(ls, mfc, rooms);
        share(ls, mfc, state);
        let first = list.wrapping_add(u32::from(ls.h(list)));
        let shapes = (0..u32::from(ls.h(list.wrapping_add(2))))
            .filter(|n| *n > 31 || mask >> n & 1 != 0)
            .map(|n| first.wrapping_add(SHAPE * n))
            .collect::<Vec<_>>();
        for i in 0..self.count(ls) {
            if self.rests(ls, i) {
                continue;
            }
            if !self.flag(ls, i, BODIES) {
                break;
            }
            let mark = heap.mark(ls);
            let at = state.wrapping_add(RAGDOLL * i);
            let it = ragdoll(
                ls,
                mfc,
                f,
                heap,
                [i, at, frame.wrapping_sub(224)],
                Want::Unmoved,
            );
            if !against_world(ls, f, &it, &shapes, [self.contacts, frame], tests) {
                break;
            }
            heap.back(ls, mark);
        }
        heap.back(ls, start);
    }

    /// The next contact goes after those there are.
    fn go_on(self, ls: &mut Ls) {
        let n = ls.w(self.contacts.wrapping_add(4));
        let to = self.contacts.wrapping_add(n.wrapping_mul(CONTACT));
        ls.set_w(CONTACTS, to.wrapping_add(16));
    }
}

/// Brings the six tests of a pair of shapes to their rooms, and says where they start.
fn pair_tests(ls: &mut Ls, mfc: &mut dyn LockMfc, rooms: [u32; 6]) {
    let starts = modules(ls, mfc, rooms, PAIRS);
    pair_table(ls, starts);
}

/// Where the tests of [`PAIRS`] start, by four times the second shape's kind and the first's.
pub(super) fn pair_table(ls: &mut Ls, starts: [u32; 6]) {
    let [balls, ball_capsule, ball_box, capsules, capsule_box, boxes] = starts;
    let none = 0xDEAD_DEAD;
    ls.set_q(PAIR_ENTRIES, Q([balls, ball_capsule, ball_box, none]));
    let second = Q([ball_capsule, capsules, capsule_box, none]);
    ls.set_q(PAIR_ENTRIES + 16, second);
    let third = [ball_box, capsule_box, boxes];
    for (i, to) in (0..).zip(third) {
        ls.set_w(PAIR_ENTRIES + 32 + 4 * i, to);
    }
}

/// A ragdoll's bodies against its planes; false when there's no more room for contacts.
fn against_planes(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    it: &Brought,
    [planes, contacts, frame]: [u32; 3],
    tests: &mut dyn Tests,
) -> bool {
    let (shape, plane) = (frame.wrapping_add(96), frame.wrapping_add(176));
    for (i, of) in it.all(ls) {
        let body = of.at;
        for k in bits(it.shapes_of(ls, body)) {
            let kind = it.shape(ls, f, shape, k);
            for p in 0..byte(ls, planes.wrapping_add(PLANES)) {
                let from = planes.wrapping_add(PLANE + 48 * p);
                for by in [0, 16, 32] {
                    let q = ls.q(from.wrapping_add(by));
                    ls.set_q(plane.wrapping_add(16 + by), q);
                }
                let number = to_uint(ls.w(from.wrapping_add(0x2C)), 0) & 0xFF;
                set_byte(ls, plane.wrapping_add(1), number);
                let found = tests.plane(ls, kind, shape, plane, frame);
                if found == 0 {
                    continue;
                }
                // The body is told of what the plane sets off, and of the one it waits for.
                let sets = ls.w(from.wrapping_add(0x1C));
                let waited = ls.w(body.wrapping_add(0x164)) == number;
                if waited {
                    set_byte(ls, body.wrapping_add(0x168), 1);
                }
                if sets != 0 {
                    ls.set_w(body.wrapping_add(0x160), sets);
                }
                if waited || sets != 0 {
                    let to = ls.w(it.at.wrapping_add(0xB0)).wrapping_add(BODY * i);
                    mfc.dma(ls, body, to, BODY, 0, cmd::PUT);
                    mfc.wait_all(1);
                }
                let to = Touched {
                    of,
                    other: Other::Thing(number),
                    way: None,
                };
                if !add(ls, f, &to, found, contacts) {
                    return false;
                }
            }
        }
    }
    true
}

/// A ragdoll's bodies against the rigid objects round it; false when there's no more room for
/// contacts.
fn against_objects(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    heap: Heap,
    it: &Brought,
    [near, contacts, frame]: [u32; 3],
    tests: &mut dyn Tests,
) -> bool {
    let shape = frame.wrapping_add(128);
    for (_, of) in it.all(ls) {
        for k in bits(it.shapes_of(ls, of.at)) {
            let kind = simple(it.shape(ls, f, shape, k));
            for n in 0..byte(ls, near.wrapping_add(OBJECTS)) {
                let mark = heap.mark(ls);
                let from = ls.w(near.wrapping_add(0x30 + 4 * n));
                let list = object(ls, mfc, f, heap, from);
                for j in 0..u32::from(ls.h(list.wrapping_add(2))) {
                    let other = list.wrapping_add(16 + SHAPE * j);
                    let Some(others) = solid(ls, other) else {
                        continue;
                    };
                    let both = [(kind, shape), (others, other)];
                    let (found, way) = meet(ls, tests, both, 8, frame);
                    let other = Other::Thing(byte(ls, other.wrapping_add(1)));
                    let way = Some(way);
                    if !add(ls, f, &Touched { of, other, way }, found, contacts) {
                        return false;
                    }
                }
                heap.back(ls, mark);
            }
        }
    }
    true
}

/// Tests two shapes, of kinds as [`simple`] has them: how many points are found, and 1, or -1 when
/// the second came first.
fn meet(
    ls: &mut Ls,
    tests: &mut dyn Tests,
    [(a, of_a), (b, of_b)]: [(u32, u32); 2],
    most: u32,
    frame: u32,
) -> (u32, u32) {
    let flip = a > b;
    let of = if flip { [of_b, of_a] } else { [of_a, of_b] };
    let found = tests.pair(ls, 4 * b + a, of, most, frame);
    (found, if flip { ONE | SIGN } else { ONE })
}

/// One ragdoll's bodies against another's; false when there's no more room for contacts.
fn against_bodies(
    ls: &mut Ls,
    f: Fpu,
    [a, b]: [&Brought; 2],
    [contacts, frame]: [u32; 2],
    tests: &mut dyn Tests,
) -> bool {
    let [shape, other] = [272, 192].map(|by| frame.wrapping_add(by));
    for (_, of) in a.all(ls) {
        for k in bits(a.shapes_of(ls, of.at)) {
            let kind = simple(a.shape(ls, f, shape, k));
            for (_, to) in b.all(ls) {
                for k in bits(b.shapes_of(ls, to.at)) {
                    let others = simple(b.shape(ls, f, other, k));
                    let both = [(kind, shape), (others, other)];
                    let (found, way) = meet(ls, tests, both, 8, frame);
                    let number = byte(ls, other.wrapping_add(1));
                    let touched = Touched {
                        of,
                        other: Other::Body(to, number, way != ONE),
                        way: None,
                    };
                    if !add(ls, f, &touched, found, contacts) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

/// A ragdoll's bodies against `which` of another's shapes, which are where they were brought;
/// false when there's no more room for contacts. Its boxes go by its matrix with its size in it.
fn against_shapes(
    ls: &mut Ls,
    f: Fpu,
    [a, b]: [&Brought; 2],
    which: &mut dyn Iterator<Item = u32>,
    [shape, contacts, frame]: [u32; 3],
    tests: &mut dyn Tests,
) -> bool {
    let a = Brought {
        turn: a.world,
        ..*a
    };
    let others = which
        .filter(|&n| b.touches(ls, n))
        .map(|n| b.shapes.wrapping_add(SHAPE * n))
        .collect::<Vec<_>>();
    for (_, of) in a.all(ls) {
        if ls.h(of.at.wrapping_add(0x14E)) & 0x40 != 0 {
            continue;
        }
        for k in bits(a.shapes_of(ls, of.at)) {
            let kind = simple(a.shape(ls, f, shape, k));
            for &other in &others {
                let both = [(kind, shape), (fixed(ls, other), other)];
                let (found, way) = meet(ls, tests, both, 8, frame);
                let other = Other::Thing(byte(ls, other.wrapping_add(1)));
                let way = Some(way);
                if !add(ls, f, &Touched { of, other, way }, found, contacts) {
                    return false;
                }
            }
        }
    }
    true
}

/// A ragdoll's bodies against the world's `shapes`; false when there's no more room for contacts.
fn against_world(
    ls: &mut Ls,
    f: Fpu,
    it: &Brought,
    shapes: &[u32],
    [contacts, frame]: [u32; 2],
    tests: &mut dyn Tests,
) -> bool {
    let shape = frame.wrapping_add(144);
    for (_, of) in it.all(ls) {
        for k in bits(it.shapes_of(ls, of.at)) {
            let kind = simple(it.shape(ls, f, shape, k));
            for &other in shapes {
                let both = [(kind, shape), (fixed(ls, other), other)];
                let (found, way) = meet(ls, tests, both, 4, frame);
                let (other, way) = (Other::World, Some(way));
                if !add(ls, f, &Touched { of, other, way }, found, contacts) {
                    return false;
                }
            }
        }
    }
    true
}

/// The kind of a shape that's where it was brought.
fn fixed(ls: &Ls, at: u32) -> u32 {
    match byte(ls, at).wrapping_sub(BOX) {
        kind @ 0..=2 => simple(kind),
        kind => panic!("a shape of kind {kind}"),
    }
}

/// Brings the rigid object at `from`, and lists its shapes where it is now.
fn object(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, heap: Heap, from: u32) -> u32 {
    let body = bring(ls, mfc, heap, from, 128);
    mfc.wait_all(1);
    let size = u32::from(ls.h(body.wrapping_add(0x24)));
    let from = ls.w(body.wrapping_add(0x20));
    let packed = bring(ls, mfc, heap, from, size);
    mfc.wait_all(1);
    ls.set_w(body.wrapping_add(0x20), packed);
    let n = u32::from(ls.h(packed.wrapping_add(2)));
    let out = heap.take(ls, 128);
    let list = heap.take(ls, n.next_multiple_of(4) * SHAPE + 16);
    ls.set_w(out.wrapping_add(0x20), list);
    shapes::unpack(ls, out, body, f);
    ls.set_w(list, 16 << 16 | n);
    list
}

/// The kind of an object's shape as [`simple`] has it, if it's one that is tested. The second
/// kind of capsule becomes the first.
fn solid(ls: &mut Ls, at: u32) -> Option<u32> {
    match byte(ls, at).wrapping_sub(BOX) {
        kind @ 0..=2 => Some(simple(kind)),
        4 => {
            set_byte(ls, at, BOX + 2);
            Some(simple(2))
        }
        _ => None,
    }
}
