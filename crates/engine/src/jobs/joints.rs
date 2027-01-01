//! Moving parts of characters and objects (SPU job GUID 43BAE602, job_B87D00), the whole job: its
//! main function at local store 0x1380.
//!
//! A part hangs from a joint of its model and has a list of the joints that go with it. Its joints'
//! matrices come from the model's, as they are or turned from one place and turn to another, or its
//! own are turned again. For parts drawn with motion blur, the job also works out how the part
//! stands to the camera, packs how far it moved and turned since the last frame into two words, and
//! keeps where it is now for the next one.
//!
//! r3 is the models (32 bytes each) and r4 how many. A model is + 00 whether to blur (bit 0) and
//! whether the last frame counts (bit 1), + 06 how many matrices, + 08 the kinds of part (592 bytes
//! each: + 40 its joints, + 244 the joint it hangs from, + 24D how many it has), + 0C the matrices
//! the parts use, + 10 the model's own, + 14 more that nothing here reads, + 18 the parts (112 bytes
//! each) with their count in the low 7 bits, and + 1C the camera's matrix.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{Fpu, fcgt, fi, frest, is_zero};
use perihelion_runtime::spu::ls::{Ls, Mfc, cmd};

use super::fields::{byte, from_int, half, to_uint};
use super::lanes::{Lanes, ONE, SIGN, load, put, run};
use super::particles::parent::{from_quaternion, mul4, sum, turn, words};
use super::simd::{self, map, wide};
use super::spu_ops::{Loose, Regs, W};

const KINDS: u32 = 0x1C00;
const KINDS_SIZE: u32 = 0xA400;
const KIND_SIZE: u32 = 592;
/// The matrices the parts use, the model's own and the ones nothing here reads.
const USED: u32 = 0xC000;
const OWN: u32 = 0x1_2000;
const SPARE: u32 = 0x1_8000;
const PARTS: u32 = 0x1_E000;
const PART_SIZE: u32 = 112;
const CAMERA: u32 = 0x2_4000;

const DMA_MAX: u32 = 16384;
/// The list's frame, a model's and that of its transfers.
const LIST_FRAME: u32 = 352;
const FRAMES: u32 = LIST_FRAME + 752 + 96;

/// What a part does with its joints.
const KIND_OF: u32 = 0x7_0000;
const AS_THEY_ARE: u32 = 0x5_0000;
const TURN_AGAIN: u32 = 0x6_0000;
const TURN: u32 = 0x7_0000;
/// The part's two words say how it moved.
const MOVED: u32 = 0x10_0000;
/// The part keeps where it was the last frame.
const KEPT: u32 = 0x20_0000;

const TWO: u32 = 0x4000_0000;
const QUARTER: u32 = 0x3E80_0000;
const THREE_QUARTERS: u32 = 0x3F40_0000;
const C255: u32 = 0x437F_0000;
const MINUS: u32 = ONE | SIGN;

/// The part of local store the job leaves different from the lifted code: its own stack frames,
/// for the stack pointer it was called with. Nothing reads them once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    r1.wrapping_sub(FRAMES)..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is where the frames fit.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= CAMERA + 64 + FRAMES && r1 < 0x3_FFE0
}

fn rows(ls: &Ls, at: u32) -> [W; 4] {
    [0, 16, 32, 48].map(|i| ls.q(at.wrapping_add(i)).0)
}

fn set_rows(ls: &mut Ls, at: u32, m: [W; 4]) {
    for (i, row) in (0u32..).zip(m) {
        ls.set_q(at.wrapping_add(16 * i), Q(row));
    }
}

/// A place without its quadword's last word, which isn't part of it and may be no number: a block
/// that worked with it would leave its range and run again on the exact ops.
#[inline(always)]
fn place_of([x, y, z, _]: W) -> W {
    [x, y, z, 0]
}

/// The inverse of `m` with `from` as its place, then `n` with `to` as its place (0x210).
#[inline(always)]
fn between<L: Lanes>(o: &mut L, m: [W; 3], from: W, n: [W; 3], to: W) -> [W; 4] {
    let [a, b, c] = m;
    // The columns twice, a row further round each time.
    let at = |i: usize| L::v([a[i], b[i], c[i], 0]);
    let next = |i: usize| L::v([b[i], c[i], a[i], 0]);
    let last = |i: usize| L::v([c[i], a[i], b[i], 0]);
    let mut cross = |i: usize, j: usize| {
        let x = o.fm(last(j), next(i));
        o.fnms(last(i), next(j), x)
    };
    let (p, q, r) = (cross(1, 2), cross(2, 0), cross(0, 1));
    let size = o.fm(at(0), p);
    let size = o.fma(at(1), q, size);
    let size = o.fma(at(2), r, size);

    let n = n.map(L::v);
    let turned = map!([p, q, r], |v| turn(o, v, n));
    // The last word is nothing over nothing, which is 0 here.
    let none = L::flat(size);
    let size = L::sel(none, L::dup(ONE), size);
    for v in turned {
        o.need_zero(none, v);
    }
    let over = L::recip(size);
    let left = o.fnms(over, size, L::dup(ONE));
    let over = o.fma(left, over, over);
    let to = place_of(to);
    let place = turn(o, L::v(from), turned);
    let place = o.fnms(over, place, L::v(to));
    let [x, y, z, _] = words::<L>(place);
    let [p, q, r] = map!(turned, |v| words::<L>(o.fm(v, over)));
    [p, q, r, [x, y, z, ONE]]
}

/// The quaternion of a turn, from the largest of its four parts (0x488).
#[inline(always)]
fn quaternion<L: Lanes>(o: &mut L, [a, b, c]: [W; 3]) -> W {
    let [xx, yy, zz] = [a[0], b[1], c[2]].map(L::dup);
    // Four times each part, squared.
    let sides = L::v([ONE, MINUS, MINUS, ONE]);
    let squares = o.fma(xx, sides, L::dup(ONE));
    let rest = o.fma(sides, zz, yy);
    let squares = o.fma(L::v([MINUS, ONE, MINUS, ONE]), rest, squares);
    let squares = words::<L>(squares);

    let two = o.fa(yy, xx);
    let all = o.fa(two, zz);
    let more = |a: L::V, b: L::V| L::gt_spu(a, b);
    let (y, w) = (more(yy, xx), more(two, L::dup(0)));
    let end = more(L::sel(w, all, zz), L::sel(y, yy, xx));
    let [y, w, end] = map!([y, w, end], |m| L::w(m)[0] != 0);
    let largest = if end {
        2 + usize::from(w)
    } else {
        usize::from(y)
    };

    let square = L::dup(squares[largest]);
    let guess = L::rsqrt(square);
    let less = o.fm(L::dup(QUARTER), square);
    let less = o.fm(guess, less);
    let guess2 = o.fm(guess, guess);
    let most = o.fm(L::dup(THREE_QUARTERS), guess);
    let scale = o.fnms(guess2, less, most);

    let (i, j) = (L::v([c[1], a[2], b[0], 0]), L::v([b[2], c[0], a[1], 0]));
    let (sums, lefts) = (words::<L>(o.fa(i, j)), words::<L>(o.fs(i, j)));
    let row = match largest {
        0 => [squares[0], sums[2], sums[1], lefts[0]],
        1 => [sums[2], squares[1], sums[0], lefts[1]],
        2 => [sums[1], sums[0], squares[2], lefts[2]],
        _ => [lefts[0], lefts[1], lefts[2], squares[3]],
    };
    words::<L>(o.fm(L::v(row), scale))
}

/// A turn and place by its sides: the straight, next and last words of its rows, and its place.
type Sides<L> = [<L as Lanes>::V; 4];

#[inline(always)]
fn sides<L: Lanes>([a, b, c, place]: [W; 4]) -> Sides<L> {
    [
        L::v([a[0], b[1], c[2], a[3]]),
        L::v([b[0], c[1], a[2], b[3]]),
        L::v([c[0], a[1], b[2], c[3]]),
        L::v(place),
    ]
}

/// The joint's matrix `j` turned by `m` (0x3FC). `next` and `last` are its rows with their words
/// moved: y, z, x, w and z, x, y, w.
#[inline(always)]
fn joint<L: Lanes>(
    o: &mut L,
    j: [L::V; 4],
    next: [L::V; 4],
    last: [L::V; 4],
    m: Sides<L>,
) -> [L::V; 4] {
    let mut to = j;
    for k in 0..4 {
        let r = if k == 3 {
            o.fma(j[k], m[0], m[3])
        } else {
            o.fm(m[0], j[k])
        };
        let r = o.fma(m[1], next[k], r);
        to[k] = o.fma(m[2], last[k], r);
    }
    to
}

#[cold]
#[inline(never)]
fn joint_exactly(mut f: Fpu, j: [W; 4], m: [W; 4]) -> [W; 4] {
    let next = j.map(|[x, y, z, w]| [y, z, x, w]);
    let last = j.map(|[x, y, z, w]| [z, x, y, w]);
    joint(&mut f, j, next, last, sides::<Fpu>(m))
}

/// Three numbers in 32 bits (0x688): 5 bits of how far they were scaled down to be at most 1, then
/// a bit for not below 0 and 8 bits of size each.
fn pack(f: Fpu, v: W) -> u32 {
    let below = v.map(|x| fcgt(0, x) != 0);
    let size: [u32; 3] = std::array::from_fn(|i| if below[i] { v[i] ^ SIGN } else { v[i] });
    let most = |a: u32, b: u32| if fcgt(b, a) != 0 { b } else { a };
    let largest = most(most(size[0], size[1]), size[2]);
    let (mut scale, mut power) = (ONE, 0);
    if fcgt(largest, ONE) != 0 {
        power = (largest.cast_signed() >> 23)
            .cast_unsigned()
            .wrapping_sub(126);
        let whole = 1u32.checked_shl(power & 63).unwrap_or(0);
        let whole = from_int(whole);
        let guess = fi(whole, frest(whole));
        let first = f.fm(ONE, guess);
        scale = f.fma(f.fnms(first, whole, ONE), guess, first);
    }
    let part = |i: usize| {
        let x = f.fm(f.fm(size[i], scale), C255);
        let x = if fcgt(x, C255) != 0 {
            255
        } else {
            to_uint(x, 0)
        };
        x | u32::from(!below[i]) << 8
    };
    part(0) << 18 | part(1) << 9 | part(2) | power << 27
}

#[inline(always)]
fn turn_rows<L: Lanes>(o: &mut L, q: W) -> [W; 3] {
    from_quaternion(o, L::v(q)).map(|v| words::<L>(v))
}

/// Where the part's turns and places, + 40, 50, 10 and 20, take its joints.
fn part_turn(ls: &Ls, f: Fpu, part: u32) -> [W; 4] {
    let [from, to, a, b] = [0x10, 0x20, 0x40, 0x50].map(|i| ls.q(part + i).0);
    run!(f, |o| {
        let (a, b) = (turn_rows(o, a), turn_rows(o, b));
        between(o, a, from, b, to)
    })
}

/// The matrix `m` as the camera sees it.
#[inline(always)]
fn seen<L: Lanes>(o: &mut L, m: [W; 4], camera: [W; 4]) -> [W; 4] {
    mul4(o, m.map(L::v), camera.map(L::v)).map(|v| words::<L>(v))
}

/// How the part moved and turned since the last frame, or None if it stayed in place (0xEE8).
fn since(ls: &Ls, f: Fpu, part: u32, at: u32) -> Option<[W; 2]> {
    #[inline(always)]
    fn go<L: Lanes>(o: &mut L, [was, was_at]: [W; 2], [m, camera]: [[W; 4]; 2]) -> (bool, [W; 2]) {
        let was = turn_rows(o, was);
        let [a, b, c, place] = seen(o, m, camera);
        let [x, y, z, _] = between(o, was, was_at, [a, b, c], place);
        let turned = quaternion(o, [x, y, z]);
        let turned = o.fm(L::v(turned), L::dup(TWO));
        let way = o.fs(L::v(place), L::v(place_of(was_at)));
        let square = o.fm(way, way);
        let square = sum(o, square);
        let stayed = is_zero(words::<L>(square)[0]);
        (!stayed, [words::<L>(way), words::<L>(turned)])
    }
    let was = [0x60, 0x30].map(|i| ls.q(part + i).0);
    let both = [rows(ls, at), rows(ls, CAMERA)];
    let (moved, how) = run!(f, |o| go(o, was, both));
    moved.then_some(how)
}

/// Keeps where the part is now for the next frame (0xB50).
fn keep(ls: &mut Ls, f: Fpu, part: u32, at: u32) {
    #[inline(always)]
    fn go<L: Lanes>(o: &mut L, m: [W; 4], camera: [W; 4]) -> (W, W) {
        let [a, b, c, place] = seen(o, m, camera);
        (quaternion(o, [a, b, c]), place)
    }
    let (m, camera) = (rows(ls, at), rows(ls, CAMERA));
    let (turned, [x, y, z, _]) = run!(f, |o| go(o, m, camera));
    ls.set_q(part + 0x60, Q(turned));
    let w = ls.w(part + 0x3C);
    ls.set_q(part + 0x30, Q([x, y, z, w]));
}

/// The joints a kind of part lists.
struct Joints {
    list: u32,
    n: u32,
}

impl Joints {
    /// Where the joint `i` of the list is among matrices.
    fn at(&self, ls: &Ls, i: u32) -> u32 {
        ls.w(self.list.wrapping_add(4 * i)) << 6
    }

    /// Copies them to `used`.
    fn copy(&self, ls: &mut Ls, used: u32) {
        for i in 0..self.n {
            let at = self.at(ls, i);
            let m = rows(ls, OWN.wrapping_add(at));
            set_rows(ls, used.wrapping_add(at), m);
        }
    }

    /// Those at `from` turned by `m`, to `used`.
    fn turn(&self, ls: &mut Ls, f: Fpu, used: u32, from: u32, m: [W; 4]) {
        let p = ls.as_ptr().cast_mut();
        let fast = simd::truncates();
        wide!({
            let by = sides::<Loose>(m);
            // Bytes of a register, which has word 0 lowest.
            let next = simd::index(simd::v([
                0x0706_0504,
                0x0B0A_0908,
                0x0302_0100,
                0x0F0E_0D0C,
            ]));
            let last = simd::index(simd::v([
                0x0B0A_0908,
                0x0302_0100,
                0x0706_0504,
                0x0F0E_0D0C,
            ]));
            for i in 0..self.n {
                // SAFETY: the local store behind `p`, and no other reference to it is in use.
                let at = self.at(&unsafe { Ls::from_ptr(p) }, i);
                let j = map!([0, 16, 32, 48], |k| load(p, from.wrapping_add(at + k)));
                let mut o = Loose::new();
                let mut to = joint(
                    &mut o,
                    j,
                    map!(j, |x| simd::lookup(x, x, next)),
                    map!(j, |x| simd::lookup(x, x, last)),
                    by,
                );
                if fast && o.in_range() {
                    to = map!(to, |x| simd::flush(x));
                } else {
                    to = map!(joint_exactly(f, map!(j, |x| simd::w(x)), m), |x| simd::v(x));
                }
                for (k, row) in [0, 16, 32, 48].into_iter().zip(to) {
                    put(p, used.wrapping_add(at + k), row);
                }
            }
        });
    }
}

/// The square of `v`'s length.
#[inline(always)]
fn square<L: Lanes>(o: &mut L, v: W) -> u32 {
    let v = o.fm(L::v(v), L::v(v));
    words::<L>(sum(o, v))[0]
}

/// A model's part (0xC94 to 0xC78); `used` is its matrices.
fn part(ls: &mut Ls, f: Fpu, at: u32, used: u32, blur: bool, last: bool) {
    let mut flags = ls.w(at);
    if blur {
        ls.set_w(at + 4, 0);
        ls.set_w(at + 8, 0);
    }
    let kind = KINDS + (flags & 0xFFFF) * KIND_SIZE;
    let own = used.wrapping_add(ls.w(kind + 0x244) << 6);
    let joints = Joints {
        list: kind + 0x40,
        n: byte(ls, kind + 0x24D),
    };
    match flags & KIND_OF {
        AS_THEY_ARE => joints.copy(ls, used),
        does @ (TURN_AGAIN | TURN) => {
            let m = part_turn(ls, f, at);
            let from = if does == TURN { OWN } else { used };
            joints.turn(ls, f, used, from, m);
        }
        _ => {}
    }

    if last && blur && flags & KEPT != 0 {
        if let Some([way, turned]) = since(ls, f, at, own) {
            ls.set_w(at + 4, pack(f, way));
            ls.set_w(at + 8, pack(f, turned));
        }
        flags |= MOVED;
    }
    let first = ls.q(own).0;
    let size = run!(f, |o| square(o, first));
    if is_zero(size) {
        // Scaled away: it isn't drawn, so there's nothing to keep.
        let still = pack(f, [0; 4]);
        ls.set_w(at + 4, still);
        ls.set_w(at + 8, still);
        flags &= !(MOVED | KEPT);
    } else if blur || flags & KEPT == 0 {
        flags |= KEPT;
        keep(ls, f, at, own);
    }
    ls.set_w(at, flags);
}

/// A transfer in pieces (0x1670 and 0x1750).
pub(super) fn transfer(
    ls: &mut Ls,
    mfc: &mut dyn Mfc,
    lsa: u32,
    ea: u32,
    size: u32,
    tag: u32,
    cmd: u32,
) {
    let mut done = 0;
    while done < size {
        let piece = (size - done).min(DMA_MAX);
        mfc.dma(
            ls,
            lsa.wrapping_add(done),
            ea.wrapping_add(done),
            piece,
            tag,
            cmd,
        );
        done += piece;
    }
}

/// A model's parts (0x810), from its 32 bytes at `model`.
fn model(ls: &mut Ls, mfc: &mut dyn Mfc, f: Fpu, model: u32) {
    let get = cmd::GET;
    let does = half(ls, model);
    let (blur, last) = (does & 1 != 0, does & 2 != 0);
    let matrices = 64 * half(ls, model + 6);
    let [kinds, used, own, spare, parts, camera] = [8, 12, 16, 20, 24, 28].map(|i| ls.w(model + i));

    transfer(ls, mfc, KINDS, kinds, KINDS_SIZE, 1, get);
    mfc.wait_all(1 << 1);
    // From the line the matrices start in.
    let past = used & 127;
    let (used, used_size) = (used - past, (past + matrices + 15) & !15);
    transfer(ls, mfc, USED, used, used_size, 2, get);
    mfc.wait_all(1 << 2);
    let size = (matrices + 1023) & 0x7F_FC00;
    transfer(ls, mfc, OWN, own, size, 3, get);
    mfc.wait_all(1 << 3);
    transfer(ls, mfc, SPARE, spare, size, 4, get);
    mfc.wait_all(1 << 4);
    let (parts, n) = (parts & !127, parts & 127);
    let parts_size = PART_SIZE * n;
    mfc.dma(ls, PARTS, parts, parts_size, 5, get);
    mfc.wait_all(1 << 5);
    mfc.dma(ls, CAMERA, camera, 64, 6, get);
    mfc.wait_all(1 << 6);

    for i in 0..n {
        part(ls, f, PARTS + PART_SIZE * i, USED + past, blur, last);
    }

    transfer(ls, mfc, USED, used, used_size, 2, cmd::PUT);
    mfc.wait_all(1 << 2);
    mfc.dma(ls, PARTS, parts, parts_size, 5, cmd::PUT);
    mfc.wait_all(1 << 5);
}

/// The job: `r[3]`'s list of `r[4]` models.
pub fn run(ls: &mut Ls, r: &mut Regs, mfc: &mut dyn Mfc, f: Fpu) {
    let n = r[4][0];
    if n == 0 {
        return;
    }
    work(ls, mfc, f, r[1][0], [r[3][0], n]);
    // The compare that ends the loop.
    r[3] = r[4].map(|x| if x == n { !0 } else { 0 });
}

/// The job on the `n` models listed at `list`. It needs nothing in local store, and works below
/// `sp`.
pub fn work(ls: &mut Ls, mfc: &mut dyn Mfc, f: Fpu, sp: u32, [list, n]: [u32; 2]) {
    let at = (sp - LIST_FRAME + 159) & !127;
    for i in 0..n {
        mfc.dma(ls, at, list.wrapping_add(32 * i), 32, 0, cmd::GET);
        mfc.wait_all(1);
        model(ls, mfc, f, at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What follows a place in its quadword neither changes a part's turn nor sends the block to
    /// the exact ops.
    #[test]
    fn the_word_after_a_place_is_not_used() {
        let turns = [[ONE, 0, 0, 0], [0, ONE, 0, 0], [0, 0, ONE, 0]];
        let [from, to] = [[ONE, TWO, QUARTER], [TWO, C255, ONE]];
        let go = |[a, b]: [u32; 2]| {
            simd::in_spu_mode(|| {
                wide!({
                    let mut o = Loose::new();
                    let [x, y, z] = from;
                    let from = [x, y, z, a];
                    let [x, y, z] = to;
                    let m = between(&mut o, turns, from, turns, [x, y, z, b]);
                    (m, o.in_range())
                })
            })
        };
        let plain = go([0; 2]);
        assert!(plain.1);
        // The largest float, infinity, NaNs, and what isn't a float at all.
        for w in [0x7F7F_FFFF, 0x7F80_0000, 0xFF80_0000, 0x7FC0_0000, !0, 1] {
            assert_eq!(go([w, w]), plain, "{w:X}");
        }
    }
}
