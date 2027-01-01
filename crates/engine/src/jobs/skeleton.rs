//! Animation of characters and objects (SPU job GUID 42A6E002, job_BB3980), the whole job: its main
//! function at local store 0x3078.
//!
//! Each model has a tree of clips and blends. A clip's two nearest frames are unpacked over what
//! stays the same in it and mixed, the tree's blends join the poses two at a time, and the pose left
//! goes down the skeleton to a matrix a joint. A clip or a blend can also have single joints
//! changed, or its pose written out to play again later as a clip of its own.
//!
//! r4 is the list of models (32 bytes each) and r5 how many. A model has where the matrices go at 00,
//! its skeleton at 04, its tree at 08 and the tree's size at 0C. The word at 10 gets bit 0 when the model
//! is done. The one at 14 is code of its own to run on each clip's pose ([`has_code`]): those the original
//! job does.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{Fpu, fcgt, fi, frsqest};
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::fields::{LockMfc, byte, from_int, from_uint, half, set_half, to_int};
use super::lanes::{Lanes, ONE, SIGN, load, put, run, st};
use super::particles::parent::words;
use super::simd::{self, V, map, wide};
use super::spu_ops::{Loose, Regs, W};

const SKELETON: u32 = 0x3C80;
/// A recorded pose's header, on its way out.
const HEADER: u32 = 0x3D40;
const FRAME_NUMBERS: u32 = 0x3DB0;
const CLIP_LIST: u32 = 0x45D0;
const MODEL: u32 = 0x4880;
/// From here to the stack is the job's to give out. The program's start says so to the original.
const HEAP: u32 = 0x4A00;

pub const MODEL_SIZE: u32 = 32;
/// A joint's part of a pose: its turn, scale, place and weight. Between unpacking and the matrices,
/// four joints' turns are kept as their x, y, z and w.
const JOINT: u32 = 64;
const SCALE: u32 = 16;
const PLACE: u32 = 32;
const WEIGHT: u32 = 48;
const MAX_NODES: usize = 64;

const DMA_MAX: u32 = 16384;
/// A PUT after the tag's others.
const PUTF: u32 = 0x22;

const HALF: u32 = 0x3F00_0000;
const ROOT_TWO: u32 = 0x3FB5_04F3;

/// The part of local store the job leaves different from the lifted code: what it works in and its
/// stack. Nothing reads them once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    SKELETON..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is above what the job works in.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= 0x3_0000 && r1 < 0x3_FFE0
}

/// Whether a model of the list, read by `word`, has code of its own.
pub fn has_code(list: u32, models: u32, word: impl Fn(u32) -> u32) -> bool {
    (0..models).any(|i| word(list.wrapping_add(MODEL_SIZE * i + 0x14)) != 0)
}

const fn up(x: u32, to: u32) -> u32 {
    x.wrapping_add(to - 1) & !(to - 1)
}

/// A transfer of any size.
fn transfer(ls: &Ls, mfc: &mut dyn LockMfc, at: u32, ea: u32, size: u32, tag: u32, what: u32) {
    let mut done = 0;
    while done < size {
        let n = (size - done).min(DMA_MAX);
        mfc.dma(ls, at + done, ea.wrapping_add(done), n, tag, what);
        done += n;
    }
}

/// Local store taken from the bottom up, line by line (0xFC8).
pub(super) struct Heap(pub u32);

impl Heap {
    pub fn take(&mut self, size: u32) -> u32 {
        let at = up(self.0, 128);
        self.0 = at.wrapping_add(size);
        at
    }
}

/// The model's skeleton, and what its clips and changes are read with.
struct Bones {
    joints: u32,
    /// The pose it was built in: places, turns, scales.
    rest: u32,
    /// 8 bytes a joint: bit 0 of the first half keeps its parent's scale off it, the second is its
    /// parent.
    parents: u32,
    /// How far packed scales and places are shifted up.
    scale: u32,
    place: u32,
    /// A scale of 1, packed.
    one: W,
}

/// A leaf or a blend of the tree, in the order the original lists them: a blend before its two.
#[derive(Clone, Copy, Default)]
struct Node {
    kind: u32,
    at: u32,
    pose: u32,
    /// The pose a blend puts into the first.
    other: u32,
    clip: u32,
}

const CLIP: u32 = 0;
const BLEND: u32 = 1;
const REST: u32 = 3;

struct Tree {
    nodes: [Node; MAX_NODES],
    count: usize,
    first_pose: Option<u32>,
    clips: u32,
}

impl Tree {
    /// Lists the node at `base` + `off` and those under it; its pose (0xFF8).
    fn walk(&mut self, ls: &mut Ls, heap: &mut Heap, base: u32, off: u32, joints: u32) -> u32 {
        let at = base.wrapping_add(off);
        let i = self.count;
        if i == MAX_NODES {
            return 0;
        }
        self.count += 1;
        let mut node = Node {
            kind: half(ls, at),
            at,
            ..Node::default()
        };
        match node.kind {
            BLEND => {
                let [a, b] = [4, 8].map(|k| ls.w(at + k));
                node.pose = self.walk(ls, heap, base, a, joints);
                node.other = self.walk(ls, heap, base, b, joints);
            }
            CLIP | REST => {
                node.pose = heap.take(JOINT * up(joints, 8));
                self.first_pose.get_or_insert(node.pose);
                if node.kind == CLIP {
                    node.clip = self.clips;
                    self.clips += 1;
                    let entry = CLIP_LIST + 8 * node.clip;
                    ls.set_w(entry, CLIP_SIZE);
                    ls.set_w(entry + 4, ls.w(at + 8));
                }
            }
            _ => {}
        }
        self.nodes[i] = node;
        node.pose
    }
}

fn store(ls: &mut Ls, at: u32, q: W) {
    ls.set_q(at, Q(q));
}

fn fill(ls: &mut Ls, at: u32, joints: u32, q: W) {
    for i in 0..joints {
        store(ls, at + JOINT * i, q);
    }
}

/// The packed turns at `from` to a pose, four halves each (0x300). Like the original, whole
/// eights of joints.
fn turns(ls: &mut Ls, pose: u32, from: u32, joints: u32) {
    for i in 0..up(joints, 8) {
        let q = [0, 2, 4, 6].map(|k| half(ls, from + 8 * i + k));
        store(ls, pose + JOINT * i, q);
    }
}

/// The packed places or scales at `from` to a pose's `at`, three halves each (0x258).
fn threes(ls: &mut Ls, at: u32, from: u32, joints: u32) {
    for i in 0..up(joints, 8) {
        let [x, y, z] = [0, 2, 4].map(|k| half(ls, from + 6 * i + k));
        store(ls, at + JOINT * i, [x, y, z, 0]);
    }
}

/// `count` values that stay the same all clip, each to its place in the pose (0x1390).
fn fixed(ls: &mut Ls, pose: u32, values: u32, places: u32, count: u32) {
    for i in 0..count {
        let v = half(ls, values + 2 * i);
        set_half(ls, pose + half(ls, places + 2 * i), v);
    }
}

/// `part` of the way from `a` to `b`, in a half.
fn between(f: Fpu, a: i32, b: i32, part: u32) -> u32 {
    let step = f.fm(from_int((b - a) as u32), part);
    (a as u32).wrapping_add(to_int(step, 0))
}

/// `count` values between two frames, each a half (0x13F8).
fn moving(ls: &mut Ls, f: Fpu, pose: u32, frames: [u32; 2], places: u32, count: u32, part: u32) {
    for i in 0..count {
        let [a, b] = frames.map(|at| i32::from(ls.h(at + 2 * i) as i16));
        let v = between(f, a, b, part);
        set_half(ls, pose + half(ls, places + 2 * i), v);
    }
}

/// The same for values that are a byte on top of a fixed half (0x1490).
struct Small {
    base: u32,
    places: u32,
    count: u32,
}

impl Small {
    fn unpack(&self, ls: &mut Ls, f: Fpu, pose: u32, frames: [u32; 2], part: u32) {
        for i in 0..self.count {
            let base = half(ls, self.base + 2 * i) as i32;
            let [a, b] =
                frames.map(|at| i32::from((base + i32::from(byte(ls, at + i) as i8)) as i16));
            let v = between(f, a, b, part);
            set_half(ls, pose + half(ls, self.places + 2 * i), v);
        }
    }
}

/// 1 / √s, a step closer than the estimate.
#[inline(always)]
fn over_root<L: Lanes>(o: &mut L, s: L::V) -> L::V {
    let guess = L::rsqrt(s);
    let square = o.fm(guess, guess);
    let half = o.fm(guess, L::dup(HALF));
    let left = o.fnms(s, square, L::dup(ONE));
    o.fma(left, half, guess)
}

/// Four turns, by x, y, z and w, made one long. One of all zeros, as past a pose's last joint, stays
/// so: whatever multiplies it, the block can take 1 for what the SPU has for 1 / √0.
#[inline(always)]
fn unit<L: Lanes>(o: &mut L, [x, y, z, w]: [L::V; 4]) -> [W; 4] {
    let s = o.fm(x, x);
    let s = o.fma(y, y, s);
    let s = o.fma(z, z, s);
    let s = o.fma(w, w, s);
    let none = L::flat(s);
    for part in [x, y, z, w] {
        o.need_zero(none, part);
    }
    let over = over_root(o, L::sel(none, L::dup(ONE), s));
    [
        words::<L>(o.fm(x, over)),
        words::<L>(o.fm(y, over)),
        words::<L>(o.fm(z, over)),
        words::<L>(o.fm(w, over)),
    ]
}

#[inline(always)]
fn unit_words<L: Lanes>(o: &mut L, q: [W; 4]) -> [W; 4] {
    unit(o, q.map(L::v))
}

/// [`unpack`] in registers, up to the first four joints that leave the block's range. Each number
/// is a half moved up by at most 16 bits, so it is exact. Returns how many fours it did.
fn unpack_fast(ls: &mut Ls, pose: u32, fours: u32, shifts: [u32; 2]) -> u32 {
    #[inline(always)]
    fn number(x: V, up: V) -> V {
        simd::fmul(simd::from_i32(simd::shl::<16>(x)), up)
    }
    // 2^-31, and as much more as the shift.
    const PART: u32 = 0x3000_0000;
    let p = ls.as_ptr().cast_mut();
    wide!({
        let ups = map!(shifts, |s| simd::dup(PART + (s << 23)));
        let mut done = fours;
        for i in 0..fours {
            let at = pose + 4 * JOINT * i;
            let joints = map!([0, 1, 2, 3], |k| at + JOINT * k);
            let q = map!(joints, |at| number(load(p, at), simd::dup(PART)));
            let mut o = Loose::new();
            let q = unit(&mut o, simd::transpose(q));
            if !o.in_range() {
                done = i;
                break;
            }
            for k in 0..4 {
                let at = joints[k];
                put(p, at, simd::v(q[k]));
                put(p, at + SCALE, number(load(p, at + SCALE), ups[0]));
                put(p, at + PLACE, number(load(p, at + PLACE), ups[1]));
                let weight = simd::from_u32(load(p, at + WEIGHT));
                put(p, at + WEIGHT, simd::fmul(weight, simd::dup(0x3B80_0000)));
            }
        }
        done
    })
}

/// The packed pose as numbers, its turns in fours and one long (0x568).
fn unpack(ls: &mut Ls, f: Fpu, pose: u32, bones: &Bones) {
    let number = |x: u32, shift: u32| {
        let x = i32::from(x as i16).unbounded_shl(shift & 63);
        (x as f32 / 32768.0).to_bits()
    };
    let shifts = [bones.scale & 63, bones.place & 63];
    let fours = bones.joints.div_ceil(4);
    let mut done = 0;
    if simd::truncates() && shifts.into_iter().all(|s| s <= 16) {
        done = unpack_fast(ls, pose, fours, shifts);
    }
    for i in done..fours {
        let at = pose + 4 * JOINT * i;
        let q = [0, 1, 2, 3].map(|k| ls.q(at + JOINT * k).0.map(|x| number(x, 0)));
        let q: [W; 4] = std::array::from_fn(|k| q.map(|q| q[k]));
        let q = run!(f, |o| unit_words(o, q));
        for k in 0..4 {
            let at = at + JOINT * k;
            store(ls, at, q[k as usize]);
            for (part, shift) in [(SCALE, bones.scale), (PLACE, bones.place)] {
                let q = ls.q(at + part).0.map(|x| number(x, shift));
                store(ls, at + part, q);
            }
            let weight = ls.q(at + WEIGHT).0;
            let weight = weight.map(|x| (f32::from_bits(from_uint(x)) / 256.0).to_bits());
            store(ls, at + WEIGHT, weight);
        }
    }
}

/// Four joints of a pose: their turns by x, y, z and w, and each one's scale, place and weight.
struct Four {
    turns: [W; 4],
    scale: [W; 4],
    place: [W; 4],
    weight: [W; 4],
}

impl Four {
    fn read(ls: &Ls, at: u32) -> Four {
        let part = |off: u32| [0, 1, 2, 3].map(|k| ls.q(at + JOINT * k + off).0);
        Four {
            turns: part(0),
            scale: part(SCALE),
            place: part(PLACE),
            weight: part(WEIGHT),
        }
    }
}

/// `b`'s turns added to `a`'s: the turn of both (part of 0x968), and how near it is to `a`.
#[inline(always)]
fn both<L: Lanes>(o: &mut L, a: [L::V; 4], b: [L::V; 4]) -> ([L::V; 4], L::V) {
    let ([ax, ay, az, aw], [bx, by, bz, bw]) = (a, b);
    let s = o.fm(bx, aw);
    let s = o.fma(bw, ax, s);
    let s = o.fnms(bz, ay, s);
    let x = o.fma(by, az, s);
    let s = o.fm(by, aw);
    let s = o.fma(bz, ax, s);
    let s = o.fma(bw, ay, s);
    let y = o.fnms(bx, az, s);
    let s = o.fm(bz, aw);
    let s = o.fnms(by, ax, s);
    let s = o.fma(bx, ay, s);
    let z = o.fma(bw, az, s);
    let s = o.fm(bw, aw);
    let s = o.fnms(bx, ax, s);
    let s = o.fnms(by, ay, s);
    let w = o.fnms(bz, az, s);
    let s = o.fm(ax, x);
    let s = o.fma(ay, y, s);
    let s = o.fma(az, z, s);
    ([x, y, z, w], o.fma(aw, w, s))
}

/// Puts `b` into `a` by `b`'s weights times `amount`: over it (0x738), or `ADDED` to it (0x968).
#[inline(always)]
fn blend_four<const ADDED: bool, L: Lanes>(
    o: &mut L,
    a: &Four,
    b: &Four,
    amount: W,
) -> ([W; 4], [[W; 2]; 4]) {
    let amount = L::v(amount);
    let by = [
        o.fm(L::v(b.weight[0]), amount),
        o.fm(L::v(b.weight[1]), amount),
        o.fm(L::v(b.weight[2]), amount),
        o.fm(L::v(b.weight[3]), amount),
    ];
    let each = L::v([
        L::w(by[0])[0],
        L::w(by[1])[0],
        L::w(by[2])[0],
        L::w(by[3])[0],
    ]);
    let at = a.turns.map(L::v);
    let mut to = b.turns.map(L::v);
    let near = if ADDED {
        let (turn, near) = both(o, at, to);
        to = turn;
        near
    } else {
        let s = o.fm(at[0], to[0]);
        let s = o.fma(at[1], to[1], s);
        let s = o.fma(at[2], to[2], s);
        o.fma(at[3], to[3], s)
    };
    // The short way round.
    let flip = L::and(L::flush(near), L::dup(SIGN));
    let mut q = at;
    for k in 0..4 {
        let way = o.fs(L::xor(to[k], flip), at[k]);
        q[k] = o.fma(way, each, at[k]);
    }
    let q = unit(o, q);
    let mut rest = [[[0; 4]; 2]; 4];
    for k in 0..4 {
        for (out, (a, b)) in rest[k]
            .iter_mut()
            .zip([(a.scale[k], b.scale[k]), (a.place[k], b.place[k])])
        {
            let (a, b) = (L::v(a), L::v(b));
            let way = if ADDED { b } else { o.fs(b, a) };
            *out = words::<L>(o.fma(way, by[k], a));
        }
    }
    (q, rest)
}

fn blend(ls: &mut Ls, f: Fpu, [a, b]: [u32; 2], joints: u32, amount: u32, added: bool) {
    let amount = [amount; 4];
    for i in 0..joints.div_ceil(4) {
        let at = a + 4 * JOINT * i;
        let (x, y) = (Four::read(ls, at), Four::read(ls, b + 4 * JOINT * i));
        let (q, rest) = if added {
            run!(f, |o| blend_four::<true, _>(o, &x, &y, amount))
        } else {
            run!(f, |o| blend_four::<false, _>(o, &x, &y, amount))
        };
        for ((k, q), [scale, place]) in (0..).zip(q).zip(rest) {
            store(ls, at + JOINT * k, q);
            store(ls, at + JOINT * k + SCALE, scale);
            store(ls, at + JOINT * k + PLACE, place);
        }
    }
}

/// `p`, then `q`, as one turn (0x19F0).
fn then(f: Fpu, p: W, q: W) -> W {
    let s = f.fma4([q[3]; 4], p, f.fm4([p[3]; 4], q));
    let s = f.fma4([p[1], p[2], p[0], p[0]], [q[2], q[0], q[1], q[0]], s);
    let [x, y, z, _] = f.fnms4([p[2], p[0], p[1], p[0]], [q[1], q[2], q[0], q[0]], s);
    let d = f.fm4(p, q);
    let w = f.fs(f.fs(f.fs(d[3], d[0]), d[1]), d[2]);
    [x, y, z, w]
}

fn dot(f: Fpu, a: W, b: W) -> u32 {
    let [x, y, z, w] = f.fm4(a, b);
    f.fa(f.fa(f.fa(x, y), z), w)
}

/// Where the turn `q` puts `v` (0x1988).
fn turned(f: Fpu, q: W, v: W) -> W {
    let next = |a: W| [a[1], a[2], a[0], a[0]];
    let cross = |a: W, b: W| next(f.fnms4(next(a), b, f.fm4(a, next(b))));
    let q = f.fm4(q, [ROOT_TWO; 4]);
    let side = f.fa4(cross(q, v), f.fm4(v, [q[3]; 4]));
    f.fa4(v, cross(q, side))
}

/// The turn `b`, by the short way from `a`, one long (0x1C70 with all of the way to go).
fn toward(f: Fpu, a: W, b: W) -> W {
    let b = if fcgt(0, dot(f, a, b)) == 0 {
        b
    } else {
        b.map(|x| x ^ SIGN)
    };
    let q = f.fma4(f.fs4(b, a), [ONE; 4], a);
    let s = dot(f, q, q);
    let guess = fi(s, frsqest(s));
    let left = f.fnms(s, f.fm(guess, guess), ONE);
    f.fm4(q, [f.fma(left, f.fm(guess, HALF), guess); 4])
}

/// The changes a clip or a blend makes to its pose (0x1CF0).
struct Changes {
    at: u32,
    count: u32,
}

impl Changes {
    fn apply(&self, ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, pose: u32, bones: &Bones) {
        for i in 0..self.count {
            let change = self.at + 64 * i;
            if half(ls, change) == 4 {
                record(ls, mfc, pose, ls.w(change + 8), bones.joints);
                continue;
            }
            let joint = half(ls, change + 4);
            let how = byte(ls, change + 6);
            if how & 1 != 0 {
                straighten(ls, f, pose, joint, bones.parents);
                continue;
            }
            let at = pose + JOINT * joint;
            let turn = ls.q(change + 16).0;
            let scale = f.fm4(ls.q(at + SCALE).0, ls.q(change + 32).0);
            store(ls, at + SCALE, scale);
            let was = ls.q(at).0;
            let now = toward(f, was, then(f, turn, was));
            store(ls, at, now);
            let mut place = ls.q(at + PLACE).0;
            if how & 2 != 0 {
                place = turned(f, turn, place);
            }
            let place = f.fa4(place, ls.q(change + 48).0);
            store(ls, at + PLACE, place);
        }
    }
}

/// Turns a joint back by all the turns from the root to it.
fn straighten(ls: &mut Ls, f: Fpu, pose: u32, joint: u32, parents: u32) {
    let mut up_to_root = [0; 256];
    let (mut n, mut j) = (0, joint);
    while j != 0 && n < up_to_root.len() {
        up_to_root[n] = j;
        n += 1;
        j = i32::from(ls.h(parents.wrapping_add(j << 3).wrapping_add(2)) as i16) as u32;
    }
    let mut turn = ls.q(pose).0;
    for &j in up_to_root[..n].iter().rev() {
        turn = then(f, turn, ls.q(pose.wrapping_add(j << 6)).0);
    }
    let [x, y, z, w] = turn;
    store(ls, pose + JOINT * joint, [x ^ SIGN, y ^ SIGN, z ^ SIGN, w]);
}

/// Writes the pose out as a clip of one frame, to go on from later (0x1720).
fn record(ls: &mut Ls, mfc: &mut dyn LockMfc, pose: u32, ea: u32, joints: u32) {
    let size = JOINT * joints;
    let mut header = [0; 16];
    header[0] = RECORDED | 8;
    header[1] = joints << 16;
    header[9] = ea.wrapping_add(64);
    header[12] = size & 0xFFFF;
    for (i, x) in (0..).zip(header) {
        ls.set_w(HEADER + 4 * i, x);
    }
    mfc.dma(ls, HEADER, ea, 64, 5, cmd::PUT);
    transfer(ls, mfc, pose, ea.wrapping_add(64), size, 5, cmd::PUT);
    mfc.wait_all(1 << 5);
}

const CLIP_SIZE: u32 = 64;
/// Bits of a clip: it goes round; it has weights; its frames are packed to 16 bytes, not 128; it
/// is a pose written out earlier.
const ROUND: u32 = 1;
const WEIGHTS: u32 = 2;
const CLOSE: u32 = 4;
const RECORDED: u32 = 0x80;

/// Where a clip is read to: what stays the same in it, and two of its frames.
struct Room {
    fixed: u32,
    frames: u32,
}

/// A clip's pose at its node's time (0x2270).
struct Sample<'a> {
    node: &'a Node,
    clip: u32,
    room: &'a Room,
    bones: &'a Bones,
}

impl Sample<'_> {
    /// The frame before the time, and how far it is to the next.
    fn when(&self, ls: &Ls, f: Fpu, flags: u32) -> (u32, u32) {
        let at = f.fm(ls.w(self.node.at + 4), ls.w(self.clip + 24));
        let whole = if fcgt(0, at) == 0 { at } else { f.fs(at, ONE) };
        let whole = to_int(whole, 0) as i32;
        let part = f.fs(at, from_int(whole as u32));
        let frames = half(ls, self.clip + 6) as i32;
        let frame = if flags & ROUND != 0 && frames != 0 {
            whole.wrapping_rem_euclid(frames)
        } else if whole >= frames - 1 {
            frames - 1
        } else {
            whole.max(0)
        };
        (frame as u32, part)
    }

    /// Fetches the two frames, `size` bytes each and `stride` apart.
    fn fetch(&self, ls: &Ls, mfc: &mut dyn LockMfc, frame: u32, size: u32, stride: u32) {
        let frames = self.room.frames;
        let [numbers, from] = [12, 36].map(|k| ls.w(self.clip + k));
        let ea = |n: u32| from.wrapping_add(n.wrapping_mul(stride));
        if numbers == 0 {
            transfer(ls, mfc, frames, ea(frame), stride + size, 6, cmd::GET);
            return;
        }
        // Frames that are the same are there once: a list says which each is.
        let line = numbers.wrapping_add(2 * (frame & !7));
        mfc.dma(ls, FRAME_NUMBERS, line, 32, 6, cmd::GET);
        mfc.wait_all(1 << 6);
        for k in 0..2 {
            let n = half(ls, FRAME_NUMBERS + 2 * (frame % 8 + k));
            transfer(ls, mfc, frames + k * stride, ea(n), size, 6, cmd::GET);
        }
    }

    fn unpack(&self, ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu) {
        let (bones, clip, pose) = (self.bones, self.clip, self.node.pose);
        let n = bones.joints;
        let flags = half(ls, clip + 2);
        let size = half(ls, clip + 50);
        if flags & RECORDED != 0 {
            let from = ls.w(clip + 36);
            transfer(ls, mfc, pose, from, up(size, 16), 5, cmd::GET);
            mfc.wait_all(1 << 5);
            return;
        }
        let fixed_size = half(ls, clip + 48);
        let packed = self.room.fixed;
        transfer(ls, mfc, packed, ls.w(clip + 32), fixed_size, 5, cmd::GET);
        let stride = up(size, if flags & CLOSE == 0 { 128 } else { 16 });
        let (frame, part) = self.when(ls, f, flags);
        self.fetch(ls, mfc, frame, size, stride);

        let [stay, halves, bytes] = [52, 54, 56].map(|k| half(ls, clip + k));
        let mut at = packed;
        let mut next = |size: u32| {
            let was = at;
            at += up(size, 16);
            was
        };
        let turned = next(8 * n);
        let values = next(2 * stay);
        let stay_at = next(2 * stay);
        let halves_at = next(2 * halves);
        let small = Small {
            places: next(2 * bytes),
            base: next(2 * bytes),
            count: bytes,
        };
        let weights = next(0);

        fill(ls, pose + SCALE, up(n, 8), bones.one);
        threes(ls, pose + PLACE, bones.rest, n);
        mfc.wait_all(1 << 5);
        turns(ls, pose, turned, n);
        fixed(ls, pose, values, stay_at, stay);
        for i in 0..n {
            let w = if flags & WEIGHTS == 0 {
                255
            } else {
                byte(ls, weights + i)
            };
            store(ls, pose + JOINT * i + WEIGHT, [w; 4]);
        }
        mfc.wait_all(1 << 6);
        let first = self.room.frames;
        let frames = [first, first + stride];
        moving(ls, f, pose, frames, halves_at, halves, part);
        let frames = frames.map(|x| x + up(2 * halves, 16));
        small.unpack(ls, f, pose, frames, part);
        unpack(ls, f, pose, bones);
    }
}

/// The skeleton's own pose (0x20B0).
fn at_rest(ls: &mut Ls, f: Fpu, pose: u32, bones: &Bones) {
    let n = bones.joints;
    let from = bones.rest + up(6 * n, 16);
    turns(ls, pose, from, n);
    threes(ls, pose + SCALE, from + up(8 * n, 16), n);
    threes(ls, pose + PLACE, bones.rest, n);
    fill(ls, pose + WEIGHT, n, [255; 4]);
    unpack(ls, f, pose, bones);
}

/// Moves the places by the model's own shape: a scale, then three halves a joint (0xBA0).
fn shape(ls: &mut Ls, f: Fpu, pose: u32, from: u32, joints: u32) {
    let scale = ls.q(from).0;
    for i in 0..up(joints, 8) {
        let way = [0, 2, 4].map(|k| half(ls, from + 16 + 6 * i + k));
        let [x, y, z] = way.map(|x| (f32::from(x as i16) / 32768.0).to_bits());
        let at = pose + JOINT * i + PLACE;
        let place = f.fma4([x, y, z, 0], scale, ls.q(at).0);
        store(ls, at, place);
    }
}

/// A joint's matrix from its parent's: its three axes, not yet scaled, and its place (0xE48).
#[inline(always)]
fn joint_matrix<L: Lanes>(
    o: &mut L,
    parent: &[W; 4],
    q: W,
    parent_scale: W,
    own_scale: W,
    place: W,
) -> [W; 4] {
    let twice = L::v(q);
    let twice = o.fa(twice, twice);
    let t = L::w(twice);
    let (next, last) = (L::v([q[1], q[2], q[0], 0]), L::v([q[2], q[0], q[1], 0]));
    let w = L::dup(t[3]);
    let s = o.fm(next, twice);
    let under = L::w(o.fnms(last, w, s));
    let s = o.fm(next, w);
    let over = L::w(o.fma(last, twice, s));
    let s = o.fnms(next, L::v([t[1], t[2], t[0], 0]), L::dup(ONE));
    let main = L::w(o.fnms(last, L::v([t[2], t[0], t[1], 0]), s));
    let own = L::v(own_scale);
    let axes = [
        o.fm(L::v([main[0], over[1], under[2], 0]), own),
        o.fm(L::v([under[0], main[1], over[2], 0]), own),
        o.fm(L::v([over[0], under[1], main[2], 0]), own),
    ];
    let place = o.fm(L::v(place), L::v(parent_scale));
    let [p0, p1, p2, p3] = parent.map(L::v);
    let mut out = [[0; 4]; 4];
    for (out, axis) in out.iter_mut().zip(axes) {
        let a = L::w(axis);
        let s = o.fm(p0, L::dup(a[0]));
        let s = o.fma(p1, L::dup(a[1]), s);
        *out = words::<L>(o.fma(p2, L::dup(a[2]), s));
    }
    let a = L::w(place);
    let s = o.fma(p0, L::dup(a[0]), p3);
    let s = o.fma(p1, L::dup(a[1]), s);
    out[3] = words::<L>(o.fma(p2, L::dup(a[2]), s));
    out
}

/// Before the matrices: puts each joint's turn back together, a mask over its weight for whether
/// it keeps its parent's scale off, and where the parents are into a list after the matrices.
/// Whole fours of joints, as the original does: a later model can meet what was left here.
fn parents(ls: &mut Ls, matrices: u32, pose: u32, bones: &Bones) -> u32 {
    let list = matrices + JOINT * bones.joints;
    for i in 0..bones.joints.div_ceil(4) {
        let four = pose + 4 * JOINT * i;
        let joints = [0, 1, 2, 3].map(|k| bones.parents + 32 * i + 8 * k);
        let mut offsets = joints.map(|at| half(ls, at + 2) << 6);
        let turns = Four::read(ls, four).turns;
        for (k, at) in joints.into_iter().enumerate() {
            let own = (half(ls, at) & 1).wrapping_neg();
            let to = JOINT * k as u32;
            store(ls, four + to, turns.map(|part| part[k]));
            store(ls, four + to + WEIGHT, [own; 4]);
            store(ls, list + 16 * (4 * i + k as u32), offsets);
            offsets.rotate_left(1);
        }
    }
    store(ls, list, [JOINT.wrapping_neg(); 4]);
    list
}

/// The pose as a matrix a joint, down the skeleton from the root (0xCC0). `matrices` has the
/// root's parent before it, and `pose` that one's scale.
fn matrices(ls: &mut Ls, f: Fpu, matrices: u32, pose: u32, bones: &Bones) {
    let one = bones.one.map(|x| {
        let x = x.unbounded_shl(bones.scale & 63);
        (f32::from_bits(from_int(x)) / 32768.0).to_bits()
    });
    let parents = parents(ls, matrices, pose, bones);
    for i in 0..bones.joints {
        let parent = ls.w(parents + 16 * i);
        let from = matrices.wrapping_add(parent);
        let m = [0, 16, 32, 48].map(|k| ls.q(from + k).0);
        let above = ls.q(pose.wrapping_add(parent) + SCALE).0;
        let at = pose + JOINT * i;
        let own = if ls.w(at + WEIGHT) == 0 { above } else { one };
        let (q, place) = (ls.q(at).0, ls.q(at + PLACE).0);
        let m = run!(f, |o| joint_matrix(o, &m, q, above, own, place));
        for (k, row) in (0..).zip(m) {
            store(ls, matrices + JOINT * i + 16 * k, row);
        }
    }
    let p = ls.as_ptr().cast_mut();
    let fast = simd::truncates();
    wide!(for i in 0..bones.joints {
        let scale = simd::w(load(p, pose + JOINT * i + SCALE));
        let at = map!([0, 16, 32], |k| matrices + JOINT * i + k);
        let rows = map!(at, |at| load(p, at));
        let mut o = Loose::new();
        let mut to = rows;
        for k in 0..3 {
            to[k] = o.fm(rows[k], simd::dup(scale[k]));
        }
        let exact = !(fast && o.in_range());
        for k in 0..3 {
            if exact {
                st(p, at[k], f.fm4(simd::w(rows[k]), [scale[k]; 4]));
            } else {
                put(p, at[k], simd::flush(to[k]));
            }
        }
    });
}

/// One model, its entry at [`MODEL`] and at `ea` in main memory (0x2980).
fn model(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, ea: u32) {
    mfc.dma(ls, SKELETON, ls.w(MODEL + 4), 48, 0, cmd::GET);
    mfc.wait_all(1);
    let n = half(ls, SKELETON);
    if n == 0 {
        return;
    }
    let mut heap = Heap(HEAP);
    let (sixes, eights) = (up(6 * n, 16), up(8 * n, 16));
    let size = 2 * sixes + eights;
    let rest = heap.take(size);
    transfer(ls, mfc, rest, ls.w(SKELETON + 20), size, 1, cmd::GET);
    // The byte between the shifts is 0: the original stops when it isn't.
    let [scale, place] = [16, 18].map(|k| byte(ls, SKELETON + k));
    let one = 1u32.unbounded_shl(15u32.wrapping_sub(scale) & 63) & 0xFFFF;
    let parents = heap.take(eights);
    let shape_ea = ls.w(SKELETON + 24);
    let shape_size = if shape_ea == 0 { 0 } else { sixes + 16 };
    let shape_at = heap.take(shape_size);
    let tree_size = half(ls, MODEL + 12);
    let tree_at = heap.take(tree_size);
    transfer(ls, mfc, tree_at, ls.w(MODEL + 8), tree_size, 2, cmd::GET);
    transfer(ls, mfc, parents, ls.w(SKELETON + 4), eights, 3, cmd::GET);
    transfer(ls, mfc, shape_at, shape_ea, shape_size, 7, cmd::GET);
    mfc.wait_all(1 << 2);
    let bones = Bones {
        joints: n,
        rest,
        parents,
        scale,
        place,
        one: [one, one, one, 0],
    };

    // Before the first pose there is room for the scale of the root's parent.
    heap.take(64);
    let mut tree = Tree {
        nodes: [Node::default(); MAX_NODES],
        count: 0,
        first_pose: None,
        clips: 0,
    };
    let root = ls.w(tree_at + 12);
    tree.walk(ls, &mut heap, tree_at + 64, root, n);
    let clips = heap.take(CLIP_SIZE * tree.clips);
    mfc.dma(ls, clips, CLIP_LIST, 8 * tree.clips, 4, cmd::GETL);
    // And before the first matrix for the root's parent.
    heap.take(64);
    let matrices_at = heap.take(up(88 * n, 128));
    let room = Room {
        fixed: matrices_at,
        frames: heap.take(2 * up(20 * n, 128)),
    };
    mfc.wait_all(1 << 4 | 1 << 1 | 1);
    // Whether a clip or a blend needs the parents.
    let early = half(ls, tree_at + 4) & 1 != 0;
    if early {
        mfc.wait_all(1 << 3);
    }

    for node in tree.nodes[..tree.count].iter().rev() {
        let changes = match node.kind {
            CLIP => {
                let sample = Sample {
                    node,
                    clip: clips + CLIP_SIZE * node.clip,
                    room: &room,
                    bones: &bones,
                };
                sample.unpack(ls, mfc, f);
                16
            }
            BLEND => {
                let (how, amount) = (ls.w(node.at + 12), ls.w(node.at + 16));
                // The original stops at the third way, 2.
                if matches!(how, 0 | 1 | 3) {
                    blend(ls, f, [node.pose, node.other], n, amount, how == 3);
                }
                32
            }
            REST => {
                at_rest(ls, f, node.pose, &bones);
                16
            }
            _ => continue,
        };
        let changes = Changes {
            at: node.at + changes,
            count: half(ls, node.at + 2),
        };
        changes.apply(ls, mfc, f, node.pose, &bones);
    }

    let pose = tree.first_pose.unwrap_or(rest);
    if shape_ea != 0 {
        mfc.wait_all(1 << 7);
        shape(ls, f, pose, shape_at, n);
    }
    if !early {
        mfc.wait_all(1 << 3);
    }
    for k in 0..4 {
        let mut row = [0; 4];
        row[k as usize] = ONE;
        store(ls, matrices_at - 64 + 16 * k, row);
    }
    let whole = bones.one.map(|x| {
        let x = x.unbounded_shl(scale & 63);
        (f32::from_bits(from_uint(x)) / 32768.0).to_bits()
    });
    store(ls, pose - JOINT + SCALE, whole);
    matrices(ls, f, matrices_at, pose, &bones);
    ls.set_w(MODEL + 16, ls.w(MODEL + 16) | 1);
    transfer(ls, mfc, matrices_at, ls.w(MODEL), JOINT * n, 10, cmd::PUT);
    mfc.dma(ls, MODEL + 16, ea.wrapping_add(16), 4, 10, PUTF);
    mfc.wait_all(1 << 10);
}

pub fn run(ls: &mut Ls, gpr: &mut Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    work(ls, mfc, f, [gpr[4][0], gpr[5][0]]);
    gpr[3] = [0x7FF; 4];
}

/// The job on the `models` in the list at `list`. It needs nothing in local store.
pub fn work(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, [list, models]: [u32; 2]) {
    for i in 0..models {
        let ea = list.wrapping_add(MODEL_SIZE * i);
        mfc.dma(ls, MODEL, ea, MODEL_SIZE, 0, cmd::GET);
        mfc.wait_all(1);
        model(ls, mfc, f, ea);
    }
    mfc.wait_all(0x7FF);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Turns of all zeros stay in the block's range, and come out as the exact ops have them.
    #[test]
    fn an_empty_turn_stays_empty() {
        const HALF_OFF: u32 = HALF | 1 << 31;
        // By x, y, z and w: two turns, one of zeros and one of the smallest number a pose has.
        let turns = std::hint::black_box([
            [HALF, 0, 0, 0x3800_0000],
            [HALF_OFF, ONE, 0, 0],
            [HALF, 0, 0, 0],
            [HALF, 0, 0, 0],
        ]);
        simd::in_spu_mode(|| {
            let (unit, ok) = wide!({
                let mut o = Loose::new();
                let unit = unit_words(&mut o, turns);
                (unit, o.in_range())
            });
            assert!(ok);
            assert_eq!(unit, unit_words(&mut Fpu::current(), turns));
            assert_eq!(unit.map(|x| x[2]), [0; 4]);
        });
    }
}
