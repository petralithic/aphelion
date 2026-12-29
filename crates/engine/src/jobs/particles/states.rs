//! What's kept of the particle job's groups and emitters between frames, unpacked to work on and
//! packed again: colours as bytes, turns as three angles, and the rest as 16-bit numbers.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::blocks::{EMITTER, HIGH};
use super::pack::{from_half, halves, round_halves, to_half};
use super::parent::{sin_cos, words};
use super::spawn::{FOUR, colour as pack_colour};
use crate::jobs::fields::{byte, from_uint, half, to_uint};
use crate::jobs::lanes::{HALF, Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::W;

/// Where the groups are kept.
const GROUPS: u32 = 0x1_F580;
/// A little over 1, as the refining steps have it.
const OVER_1: u32 = ONE | 1;
const HALF_PI: u32 = 0x3FC9_0FDA;
/// 1 over 255, and 4 over it.
const BYTE: u32 = 0x3B80_8080;
const BYTE_4: u32 = 0x3C80_8080;

pub(super) fn quad(ls: &Ls, at: u32, by: u32) -> W {
    ls.q(at.wrapping_add(by)).0
}
pub(super) fn word(ls: &Ls, at: u32, by: u32) -> u32 {
    ls.w(at.wrapping_add(by))
}
pub(super) fn set(ls: &mut Ls, at: u32, by: u32, x: W) {
    ls.set_q(at.wrapping_add(by), Q(x));
}
/// A number in the first lane.
pub(super) const fn first(x: u32) -> W {
    [x, 0, 0, 0]
}
/// A half in both halves of each lane.
const fn both(x: u32) -> W {
    [x << 16 | x & 0xFFFF; 4]
}
const fn two(a: u32, b: u32) -> u32 {
    a << 16 | b & 0xFFFF
}
const fn four(a: u32, b: u32, c: u32, d: u32) -> u32 {
    (a & 0xFF) << 24 | (b & 0xFF) << 16 | (c & 0xFF) << 8 | d & 0xFF
}
fn half_at(ls: &Ls, at: u32, by: u32) -> u32 {
    half(ls, at.wrapping_add(by))
}
fn byte_at(ls: &Ls, at: u32, by: u32) -> u32 {
    byte(ls, at.wrapping_add(by))
}
/// Halves added on their own.
fn add_halves(a: W, b: W) -> W {
    [0, 1, 2, 3].map(|i| two((a[i] >> 16) + (b[i] >> 16), a[i].wrapping_add(b[i])))
}
/// A block's number among the kept, as an address in every lane that has one.
fn kept(ls: &Ls, number: u32) -> W {
    let base = ls.q(GROUPS).0;
    [base[0].wrapping_add(number << 4), base[1], base[2], base[3]]
}
/// And back.
fn number(ls: &Ls, at: u32) -> u32 {
    at.wrapping_sub(ls.w(GROUPS)) >> 4 & 0xFFFF
}
/// Room of `size` at the heap's end, whose address goes to `to`.
pub(super) fn room(ls: &mut Ls, size: u32, to: u32) -> u32 {
    let at = ls.q(HIGH).0.map(|x| x.wrapping_sub(size) & !15);
    ls.set_q(HIGH, Q(at));
    ls.set_q(to, Q(at));
    at[0]
}

/// The angle whose tangent is `y` over `x`, the way round that they say.
#[inline(always)]
fn angle<L: Lanes>(o: &mut L, y: L::V, x: L::V) -> L::V {
    let c = L::dup;
    let refined = |o: &mut L, y: L::V, x: L::V| {
        let near = L::recip(x);
        let q = o.fm(y, near);
        let left = o.fnms(x, near, c(OVER_1));
        o.fma(left, q, q)
    };
    let q = refined(o, y, x);
    let steep = L::gt_spu(L::and(q, c(!SIGN)), c(ONE));
    let near = L::recip(q);
    let left = o.fnms(q, near, c(OVER_1));
    let over = o.fma(left, near, near);
    let t = L::sel(steep, L::xor(over, c(SIGN)), q);
    let from = L::and(steep, L::or(L::and(q, c(SIGN)), c(HALF_PI)));
    let t2 = o.fm(t, t);
    let t4 = o.fm(t2, t2);
    let high = o.fma(t2, c(0x3B3B_D74A), c(0xBC84_6E02));
    let high = o.fma(high, t2, c(0x3D2F_C1FE));
    let high = o.fma(high, t2, c(0xBD9A_3174));
    let high = o.fma(high, t2, c(0x3DDA_3D83));
    let low = o.fma(t2, c(0xBE11_7FC7), c(0x3E4C_BBE5));
    let low = o.fma(low, t2, c(0xBEAA_AA6C));
    let (t3, t8) = (o.fm(t2, t), o.fm(t4, t4));
    let t9 = o.fm(t8, t);
    let r = o.fa(t, from);
    let r = o.fma(low, t3, r);
    let r = o.fma(high, t9, r);
    let round = L::sel(L::gt_spu(c(0), y), c(0xC049_0FDA), c(0x4049_0FDA));
    let far = o.fa(round, r);
    L::sel(L::gt_spu(c(0), x), far, r)
}

/// The angle whose sine is `x`.
#[inline(always)]
fn arcsine<L: Lanes>(o: &mut L, x: L::V) -> L::V {
    let c = L::dup;
    let size = L::and(x, c(!SIGN));
    let large = L::gt_spu(size, c(HALF));
    let (square, other) = (o.fm(size, size), o.fma(size, c(HALF | SIGN), c(HALF)));
    let z = L::sel(large, other, square);
    // The root of it, refined once.
    let near = L::rsqrt(z);
    let root = o.fm(near, z);
    let left = o.fnms(near, root, c(OVER_1));
    let half_root = o.fm(root, c(HALF));
    let root = o.fma(left, half_root, root);
    let from = o.fm(root, c(0xC000_0000));
    let from = L::sel(large, from, size);
    let under = o.fa(z, c(0xC0B1_8D0B));
    let under = o.fma(under, z, c(0x40B3_50B7));
    let over = o.fma(z, c(0xBF01_2065), c(0x3F6F_163F));
    let by = o.fm(from, z);
    let over = o.fm(by, over);
    let near = L::recip(under);
    let q = o.fm(over, near);
    let left = o.fnms(under, near, c(OVER_1));
    let q = o.fma(left, q, q);
    let r = o.fa(from, q);
    let more = o.fa(r, c(HALF_PI));
    let r = L::sel(large, more, r);
    L::sel(L::gt_spu(x, c(0)), r, L::xor(r, c(SIGN)))
}

/// The three angles of the turn at `at`, as halves (0x8188).
fn angles_of(ls: &Ls, f: Fpu, at: u32) -> [u32; 3] {
    #[inline(always)]
    fn go<L: Lanes>(o: &mut L, [a, b, c]: [W; 3]) -> [u32; 3] {
        let x = arcsine(o, L::dup(c[1] ^ SIGN));
        let round = angle(o, L::v([c[0], a[1], 0, 0]), L::v([c[2], b[1], ONE, ONE]));
        let [y, z, ..] = words::<L>(round);
        [L::w(x)[0], y, z]
    }
    let m = [0, 16, 32].map(|by| quad(ls, at, by));
    run!(f, |o| go(o, m)).map(to_half)
}

/// The turn by three angles, its rows (0x1CDB8).
fn set_turn(ls: &mut Ls, f: Fpu, to: u32, angles: W) {
    #[inline(always)]
    fn go<L: Lanes>(o: &mut L, angles: W) -> [W; 3] {
        let (s, c) = sin_cos(o, L::v(angles));
        let ([sx, sy, sz, _], [cx, cy, cz, _]) = (L::w(s), L::w(c));
        let v = |x: u32| L::dup(x);
        let (xz, xc) = (o.fm(v(sx), v(sz)), o.fm(v(cz), v(sx)));
        let (yxz, yxc) = (o.fm(v(sy), xz), o.fm(v(sy), xc));
        let (cxz, cxc) = (o.fm(v(cy), xz), o.fm(v(cy), xc));
        let first = o.fma(v(cy), v(cz), yxz);
        let second = o.fnms(v(sz), v(cy), yxc);
        let by_x = o.fm(v(cx), L::v([sy, sz, cz, cy]));
        let third = o.fnms(v(sy), v(cz), cxz);
        let fourth = o.fma(v(sy), v(sz), cxc);
        let by_x = words::<L>(by_x);
        let one = |x: L::V| words::<L>(x)[0];
        [
            [one(first), by_x[1], one(third), 0],
            [one(second), by_x[2], one(fourth), 0],
            [by_x[0], sx ^ SIGN, by_x[3], 0],
        ]
    }
    let rows = run!(f, |o| go(o, angles));
    for (row, by) in rows.into_iter().zip([0, 16, 32]) {
        set(ls, to, by, row);
    }
}

/// A colour of four bytes, the last how bright it is.
fn colour(f: Fpu, x: u32) -> W {
    let x = [x >> 24, x >> 16 & 0xFF, x >> 8 & 0xFF, x & 0xFF].map(from_uint);
    let x = [0, 1, 2, 3].map(|i| f.fm(x[i], [BYTE, BYTE, BYTE, BYTE_4][i]));
    [0, 1, 2, 3].map(|i| f.fm(x[i], [x[3], x[3], x[3], ONE][i]))
}

/// Up to four colours as bytes with one brightness, which goes first (0x1A290).
fn pack_colours(ls: &Ls, f: Fpu, at: u32, count: u32) -> (u32, W) {
    #[inline(always)]
    fn most<L: Lanes>(o: &mut L, c: W, so_far: u32) -> u32 {
        let _ = o;
        let more = |a: L::V, b: L::V| L::sel(L::gt_spu(a, b), a, b);
        let x = more(more(L::dup(c[0]), L::dup(c[1])), L::dup(c[2]));
        let x = more(L::dup(ONE), x);
        let x = L::sel(L::gt_spu(x, L::dup(FOUR)), L::dup(FOUR), x);
        L::w(more(x, L::dup(so_far)))[0]
    }
    #[inline(always)]
    fn pack<L: Lanes>(o: &mut L, c: W, bright: u32) -> W {
        let by = L::w(L::recip(L::dup(bright)))[0];
        let x = o.fm(L::v(c), L::v([by, by, by, ONE]));
        L::w(o.fma(x, L::dup(0x437F_8000), L::dup(HALF)))
    }
    let mut bright = 0;
    for i in 0..count {
        let c = quad(ls, at, 16 * i);
        bright = run!(f, |o| most(o, c, bright));
    }
    let mut out = [0; 4];
    for i in 0..count.min(4) {
        let c = quad(ls, at, 16 * i);
        let x = run!(f, |o| pack(o, c, bright)).map(|x| to_uint(x, 24) >> 24);
        out[i as usize] = four(x[0], x[1], x[2], x[3]);
    }
    let strength = f.fma(bright, 0x427F_0000, HALF);
    (to_uint(strength, 0), out)
}

/// What an emitter keeps, by how it makes particles: how the job's table has them.
const EMITTERS: u32 = 5;
/// What it keeps of its shape, which depends on the kind of that.
const SHAPES: u32 = 7;

/// Unpacks what `emitter` keeps, where its state says (0x1D800's functions).
pub fn unpack(ls: &mut Ls, f: Fpu, kind: u32, emitter: u32, state: u32) {
    debug_assert!(kind < EMITTERS);
    let from = word(ls, state, 0x110);
    let sizes = [112, 128, 96, 144, 416];
    let to = room(ls, sizes[kind as usize], state.wrapping_add(0x120));
    let h = |ls: &Ls, by: u32| half_at(ls, from, by);
    let b = |ls: &Ls, by: u32| byte_at(ls, from, by);
    match kind {
        0 => {
            let x = first(b(ls, 2));
            set(ls, to, 0x10, x);
            let x = kept(ls, h(ls, 0));
            set(ls, to, 0, x);
        }
        1 => {
            let q = quad(ls, from, 0);
            set(ls, to, 0, q);
            let x = first(b(ls, 14));
            set(ls, to, 0x10, x);
            let c = colour(f, q[1]);
            set_turn(ls, f, to.wrapping_add(0x20), halves(q)[1]);
            let q = quad(ls, from, 0x10);
            set(ls, to, 0x50, [q[0], q[1], q[2], ONE]);
            set(ls, to, 0x60, [c[0], c[1], c[2], from_half(q[3] & 0xFFFF)]);
            set(ls, to, 0x70, [from_half(q[3] >> 16); 4]);
        }
        2 => {
            let x = [10].map(|by| both(h(ls, by)));
            set(ls, to, 0x30, x[0]);
            for (at, by) in [(0x50, 13), (0x40, 12)] {
                let x = first(b(ls, by));
                set(ls, to, at, x);
            }
            for (at, by) in [(0x20, 6), (0, 0), (0x10, 2)] {
                let x = from_half(h(ls, by)) & !SIGN;
                set(ls, to, at, [x; 4]);
            }
        }
        3 => {
            for i in 0..4 {
                let x = both(h(ls, 2 * i));
                set(ls, to, 16 * i, x);
                let x = first(b(ls, 8 + i));
                set(ls, to, 0x40 + 16 * i, x);
            }
            let x = first(b(ls, 12));
            set(ls, to, 0x80, x);
        }
        _ => {
            for i in 0..8 {
                let x = both(h(ls, 2 * i));
                set(ls, to, 0x50 + 16 * i, x);
                let x = first(b(ls, 0x14 + i));
                set(ls, to, 0xD0 + 16 * i, x);
            }
            let x = h(ls, 0x10);
            set(ls, to, 0, first(x));
            set(ls, to, 0x10, first(x));
            let x = lower(from_uint(h(ls, 0x12)), 15);
            set(ls, to, 0x20, [x; 4]);
            let x = first(h(ls, 0x1C) << 4);
            set(ls, to, 0x180, x);
            let q = quad(ls, from, 0x20);
            let high = q.map(|x| x >> 16 << 4);
            set(ls, to, 0x150, high);
            set(ls, to, 0x160, q.map(|x| (x & 0xFFFF) << 4));
            set(ls, to, 0x170, [high[1], high[2], high[3], 0]);
            unpack_shape(ls, emitter, state);
        }
    }
}

/// `x` with `bits` behind its point.
const fn lower(x: u32, bits: u32) -> u32 {
    if x == 0 { 0 } else { x - (bits << 23) }
}

/// Unpacks what's kept of an emitter's shape (0x1D7C0's functions).
fn unpack_shape(ls: &mut Ls, emitter: u32, state: u32) {
    let from = word(ls, state, 0x110);
    let to = word(ls, state, 0x120);
    let kind = word(ls, word(ls, emitter, 0x150), 0);
    debug_assert!(kind < SHAPES);
    if matches!(kind, 0 | 5) {
        set(ls, to, 0x190, [0; 4]);
        set(ls, to, 0x40, [0; 4]);
        return;
    }
    let x = first(half_at(ls, from, 0x26) << 4);
    set(ls, to, 0x190, x);
    if matches!(kind, 1 | 2) {
        set(ls, to, 0x40, [0; 4]);
        return;
    }
    let size = [384, 512, 0, 32][kind as usize - 3];
    let at = room(ls, size, to.wrapping_add(0x40));
    let [_, [x, y, z, w]] = halves(quad(ls, from, 0x20));
    match kind {
        3 => {
            set(ls, at, 0, [x, y, z, 0]);
            set(ls, at, 0x10, [w; 4]);
        }
        4 => {
            set(ls, at, 0x30, [x, y, z, 0]);
            let [[x, y, z, w], [a, b, c, _]] = halves(quad(ls, from, 0x30));
            set(ls, at, 0, [x, y, z, 0]);
            set(ls, at, 0x10, [a, b, c, 0]);
            set(ls, at, 0x20, [w; 4]);
        }
        _ => set(ls, at, 0, [x, y, z, ONE]),
    }
}

/// Packs what `emitter` keeps again (0x1D820's functions).
pub fn pack(ls: &mut Ls, f: Fpu, kind: u32, emitter: u32, state: u32) {
    debug_assert!(kind < EMITTERS);
    let to = word(ls, state, 0x110);
    let from = word(ls, state, 0x120);
    let w = |ls: &Ls, by: u32| word(ls, from, by);
    let x = match kind {
        0 => first(number(ls, w(ls, 0)) << 16 | (w(ls, 0x10) & 0xFF) << 8),
        1 => {
            let q = quad(ls, from, 0x60);
            let c = run!(f, |o| pack_colour(o, q).0);
            let [ax, ay, az] = angles_of(ls, f, from.wrapping_add(0x20));
            let x = [
                w(ls, 0),
                c,
                two(ax, ay),
                az << 16 | (w(ls, 0x10) & 0xFF) << 8,
            ];
            set(ls, to, 0, x);
            let [x, y, z, _] = quad(ls, from, 0x50);
            let last = two(to_half(w(ls, 0x78)), to_half(q[3]));
            set(ls, to, 0x10, [x, y, z, last]);
            return;
        }
        2 => {
            let [a, b, ..] = quad(ls, state, 0);
            let sign = |x: u32| x & SIGN | (x & 0x4000_0000) >> 15;
            let [size, grow, part] = [0, 0x10, 0x20].map(|by| w(ls, by));
            let product = f.fm(size, part);
            [
                two(to_half(size), to_half(grow)) ^ sign(a),
                two(to_half(product), to_half(part)) ^ (sign(b) | a & SIGN),
                w(ls, 0x30) & 0xFFFF,
                four(w(ls, 0x40), w(ls, 0x50), 0, 0),
            ]
        }
        3 => {
            // Not the bytes of what's at 40, but the game has it like this.
            let [a, b, c, d] = [0, 0x10, 0x20, 0x30].map(|by| w(ls, by));
            [two(a, b), two(c, d), four(a, b, c, d), w(ls, 0x80) << 24]
        }
        _ => {
            let [a, b, c, d] = [0x50, 0x60, 0x70, 0x80].map(|by| w(ls, by));
            let [e, g, h, _] = [0x90, 0xA0, 0xB0, 0].map(|by| w(ls, by));
            // The last twice, as the game has it.
            set(ls, to, 0, [two(a, b), two(c, d), two(e, g), two(h, h)]);
            let bytes = [0xD0, 0x110].map(|at| {
                let [a, b, c, d] = [0, 0x10, 0x20, 0x30].map(|by| w(ls, at + by));
                four(a, b, c, d)
            });
            let speed = to_uint(w(ls, 0x20), 15);
            let last = w(ls, 0x180) >> 4 << 16;
            set(
                ls,
                to,
                0x10,
                [two(w(ls, 0x10), speed), bytes[0], bytes[1], last],
            );
            let [a, b] = [0x150, 0x170].map(|by| w(ls, by) >> 4);
            let c = quad(ls, from, 0x160).map(|x| x >> 4);
            set(
                ls,
                to,
                0x20,
                [a << 16 | b >> 16 | c[0], b << 16 | c[1], c[2], c[3]],
            );
            pack_shape(ls, emitter, state);
            return;
        }
    };
    set(ls, to, 0, x);
}

/// Packs what's kept of an emitter's shape again (0x1D7A0's functions).
fn pack_shape(ls: &mut Ls, emitter: u32, state: u32) {
    let to = word(ls, state, 0x110);
    let from = word(ls, state, 0x120);
    let kind = word(ls, word(ls, emitter, 0x150), 0);
    debug_assert!(kind < SHAPES);
    if matches!(kind, 0 | 5) {
        return;
    }
    let at = word(ls, from, 0x40);
    let [x, y, ..] = quad(ls, to, 0x20);
    let y = y & 0xFFFF_0000 | word(ls, from, 0x190) >> 4 & 0xFFFF;
    let v = match kind {
        1 | 2 => [0; 4],
        3 => {
            let [a, b, c, _] = quad(ls, at, 0);
            [a, b, c, word(ls, at, 0x10)]
        }
        4 => quad(ls, at, 0x40),
        _ => quad(ls, at, 0),
    };
    let [z, w, ..] = round_halves(v, v);
    set(ls, to, 0x20, [x, y, z, w]);
    if kind == 4 {
        let [a, b, c, _] = quad(ls, at, 0);
        let more = round_halves([a, b, c, word(ls, at, 0x20)], quad(ls, at, 0x10));
        set(ls, to, 0x30, more);
    }
}

/// Unpacks a placed emitter's line at `from` to `to` (0x9A38).
pub fn unpack_placed(ls: &mut Ls, f: Fpu, line: W, to: u32) {
    let from = line[0];
    let q = quad(ls, from, 0);
    let [turn, [x, y, z, w]] = halves(q);
    set_turn(ls, f, to.wrapping_add(0x30), turn);
    set(ls, to, 0x60, [x, y, z, ONE]);
    set(ls, to, 0xA0, [w; 4]);
    let last = q[1] & 0xFFFF;
    let at = kept(ls, last);
    set(ls, to, 0x290, at);
    if last != 0 {
        let [[x, y, z, _], _] = halves(quad(ls, at[0], 0));
        set(ls, to, 0x2A0, [x, y, z, 0]);
    }

    let [a, b] = halves(quad(ls, from, 0x10));
    set(ls, to, 0xE0, [b[3]; 4]);
    let q = quad(ls, from, 0x20);
    let c = colour(f, q[0]);
    set(ls, to, 0xF0, [c[0], c[1], c[2], a[3]]);
    set(ls, to, 0x1D0, both(q[2] & 0xFFFF));
    let x = kept(ls, q[2] >> 16);
    set(ls, to, 0x110, x);
    for (at, by) in [(0x1E0, 0), (0x1F0, 2), (0x200, 4), (0x210, 6), (0x220, 8)] {
        let x = both(half_at(ls, from, 0x30 + by));
        set(ls, to, at, x);
    }
    for (at, by) in [(0x170, 10), (0x270, 11)] {
        let x = first(byte_at(ls, from, 0x30 + by));
        set(ls, to, at, x);
    }
    let x = lower(from_uint(byte_at(ls, from, 0x3D)), 8);
    set(ls, to, 0x1C0, first(x));
    // The game takes the three bytes before the brightness with it. The colours are set again from
    // their tracks before they're used.
    let strength = [9, 10, 11, 12].map(|by| byte_at(ls, from, 0x30 + by));
    let strength = four(strength[0], strength[1], strength[2], strength[3]);
    let strength = f.fm(from_uint(strength), BYTE_4);
    for i in 0..4 {
        let x = word(ls, from, 0x40 + 4 * i);
        let x = [x >> 24, x >> 16 & 0xFF, x >> 8 & 0xFF, x & 0xFF].map(from_uint);
        let x = x.map(|x| f.fm(x, BYTE));
        let by = [strength, strength, strength, ONE];
        set(
            ls,
            to,
            0x180 + 16 * i,
            [0, 1, 2, 3].map(|i| f.fm(by[i], x[i])),
        );
    }

    let q = quad(ls, from, 0x50);
    set_turn(ls, f, to.wrapping_add(0x70), halves(q)[0]);
    for i in 0..4 {
        let x = first(byte_at(ls, from, 0x56 + i));
        set(ls, to, 0x230 + 16 * i, x);
    }
    let by = [q[2] & 0xFFFF, q[3] >> 16, q[3] & 0xFFFF].map(from_half);
    let at = quad(ls, 0x2_1300, 0);
    let [x, y, z] = [0, 1, 2].map(|i| f.fa(at[i], by[i]));
    set(ls, to, 0xC0, [x, y, z, ONE]);
    let base = add_halves(quad(ls, 0x2_1620, 0), quad(ls, 0x2_0120, 0));
    // All four lanes of the address count: they are what the four seeds differ by.
    let group = ls.q(GROUPS).0;
    let by = [0, 1, 2, 3].map(|i| line[i].wrapping_sub(group[i]));
    set(ls, to, 0x280, add_halves(base, by));
}

/// Packs a placed emitter again (0x8A18).
pub fn pack_placed(ls: &mut Ls, f: Fpu, to: u32, from: u32) {
    let w = |ls: &Ls, by: u32| word(ls, from, by);
    let [ax, ay, az] = angles_of(ls, f, from.wrapping_add(0x30));
    let last = number(ls, w(ls, 0x290));
    let [x, y, z, _] = quad(ls, from, 0x60).map(to_half);
    let more = to_half(w(ls, 0xA0));
    set(
        ls,
        to,
        0,
        [two(ax, ay), az << 16 | last, two(x, y), two(z, more)],
    );
    if last != 0 {
        let q = quad(ls, from, 0x2A0);
        set(ls, w(ls, 0x290), 0, round_halves(q, q));
    }
    // The corners are from the group's middle where the emitter has its own turn.
    let own = ls.w(ls.w(EMITTER)) & 32 != 0;
    let middle = quad(ls, 0x2_1310, 0);
    let from_middle = |by: u32, last: u32| {
        let mut x = quad(ls, from, by);
        if own {
            x = [0, 1, 2, 3].map(|i| f.fs(x[i], middle[i]));
        }
        [x[0], x[1], x[2], word(ls, from, last)]
    };
    let (a, b) = (from_middle(0x150, 0xFC), from_middle(0x160, 0xEC));
    set(ls, to, 0x10, round_halves(a, b));
    let c = quad(ls, from, 0xF0);
    let c = run!(f, |o| pack_colour(o, c).0);
    let time = to_uint(w(ls, 0x20), 16);
    let at = number(ls, w(ls, 0x110));
    let x = [c, w(ls, 0), two(at, w(ls, 0x1D0)), two(w(ls, 0x10), time)];
    set(ls, to, 0x20, x);
    let (strength, colours) = pack_colours(ls, f, from.wrapping_add(0x180), ls.w(0x2_0CA0));
    let wide = to_uint(w(ls, 0x1C0), 8);
    let x = [
        two(w(ls, 0x1E0), w(ls, 0x1F0)),
        two(w(ls, 0x200), w(ls, 0x210)),
        w(ls, 0x220) << 16 | four(0, 0, w(ls, 0x170), w(ls, 0x270)),
        four(strength, wide, 0, 0),
    ];
    set(ls, to, 0x30, x);
    set(ls, to, 0x40, colours);
    let [ax, ay, az] = angles_of(ls, f, from.wrapping_add(0x70));
    let at = quad(ls, from, 0xB0);
    let [x, y, z] = [0, 1, 2].map(|i| to_half(f.fs(at[i], middle[i])));
    let x = [
        two(ax, ay),
        az << 16 | four(0, 0, w(ls, 0x230), w(ls, 0x240)),
        four(w(ls, 0x250), w(ls, 0x260), 0, 0) | x,
        two(y, z),
    ];
    set(ls, to, 0x50, x);
}

/// Unpacks the group in use (0x91A0).
pub fn unpack_group(ls: &mut Ls, f: Fpu) {
    let from = ls.w(GROUPS);
    let q = quad(ls, from, 0);
    ls.set_q(0x2_14F0, Q(first(q[3] >> 24)));
    ls.set_q(0x2_1500, Q(both(q[3] & 0xFFFF)));
    ls.set_q(0x2_14D0, Q(first((q[1] & 0xFFFF) << 4)));
    ls.set_q(0x2_1510, Q(first(q[3] >> 16 & 0xFF)));
    let x = kept(ls, q[2] & 0xFFFF);
    ls.set_q(0x2_14E0, Q(x));
    for i in 0..5 {
        let x = both(half_at(ls, from, 0x10 + 2 * i));
        ls.set_q(0x2_1520 + 16 * i, Q(x));
    }
    let [[_, _, _, _], [_, x, y, z]] = halves(quad(ls, from, 0x10));
    set_turn(ls, f, 0x2_15C0, [x, y, z, 0]);
    let [[x, y, z, w], _] = halves(quad(ls, from, 0x20));
    ls.set_q(0x2_15F0, Q([w; 4]));
    ls.set_q(0x2_1600, Q([x, y, z, 0]));
    for i in 0..5 {
        let x = both(byte_at(ls, from, 0x28 + i));
        ls.set_q(0x2_1570 + 16 * i, Q(x));
    }
    let [a, b, c, d] = ls.q(0x2_12C0).0;
    let on = [a >> 16, two(a, b >> 16), two(b, c >> 16), two(c, d >> 16)];
    let x = add_halves(add_halves([a, b, c, d], on), ls.q(0x2_12D0).0);
    ls.set_q(0x2_1620, Q(x));
}

/// Packs the group in use again (0x8E28).
pub fn pack_group(ls: &mut Ls, f: Fpu) {
    let to = ls.w(GROUPS);
    let w = |ls: &Ls, at: u32| ls.w(at);
    let x = [
        w(ls, 0x2_12C0),
        w(ls, 0x2_14D0) >> 4 & 0xFFFF,
        two(0u32.wrapping_sub(to) >> 4, number(ls, w(ls, 0x2_14E0))),
        four(w(ls, 0x2_14F0), w(ls, 0x2_1510), 0, 0) | w(ls, 0x2_1500) & 0xFFFF,
    ];
    set(ls, to, 0, x);
    let [ax, ay, az] = angles_of(ls, f, 0x2_15C0);
    let [a, b, c, d] = [0, 0x10, 0x20, 0x30].map(|by| w(ls, 0x2_1520 + by));
    let x = [two(a, b), two(c, d), two(w(ls, 0x2_1560), ax), two(ay, az)];
    set(ls, to, 0x10, x);
    let [x, y, z, _] = ls.q(0x2_1600).0.map(to_half);
    let [a, b, c, d] = [0, 0x10, 0x20, 0x30].map(|by| w(ls, 0x2_1570 + by));
    let x = [
        two(x, y),
        two(z, to_half(w(ls, 0x2_15F0))),
        four(a, b, c, d),
        w(ls, 0x2_15B0) << 24,
    ];
    set(ls, to, 0x20, x);
}

/// Where a group's line is, and the vectors in it.
const LINE: u32 = 0x1_F480;

/// Unpacks the line of the effect in use (0x9360).
pub fn unpack_line(ls: &mut Ls, f: Fpu) {
    let line = [0, 1, 2, 3, 4, 5, 6].map(|i| ls.q(LINE + 16 * i).0);
    ls.set_q(0x2_12C0, Q(line[2]));
    let base = ls.q(0x1_F670).0;
    let by = [line[0][0] >> 16, line[0][0], line[0][1] >> 16, line[0][1]];
    for i in 0..4 {
        let by = i32::from(by[i] as u16 as i16) * 128;
        let x = base[i].wrapping_sub(by.cast_unsigned());
        ls.set_q(0x2_1450 + 16 * i as u32, Q([x; 4]));
    }
    let [px, py, pz, more] = line[1];
    let at = [px, py, pz, ONE];
    let place = |v: W| [0, 1, 2, 3].map(|i| f.fa(v[i], at[i]));
    let whole = |[x, y, z, _]: W| [x, y, z, ONE];
    let ([a, b], [turn, _]) = (halves(line[3]), halves(line[4]));
    let [c, d, ..] = [line[2][3], line[4][3]].map(|c| colour(f, c));
    let mut put = |at: u32, x: W| ls.set_q(at, Q(x));
    put(0x2_12B0, first(more));
    put(0x2_12D0, first(line[0][2] >> 16));
    put(0x2_1370, [a[3]; 4]);
    put(0x2_1490, first((line[0][2] & 0xFFFF) << 4));
    put(0x2_1380, [c[0], c[1], c[2], b[3]]);
    put(0x2_1360, whole(place(b)));
    put(0x2_1350, whole(a));
    put(0x2_1300, at);
    let x = kept(ls, line[0][2] & 0xFFFF);
    ls.set_q(0x2_14A0, Q(x));
    set_turn(ls, f, 0x2_1320, turn);

    let ([a, b], [low, high]) = (halves(line[5]), halves(line[6]));
    let mut put = |at: u32, x: W| ls.set_q(at, Q(x));
    put(0x2_13D0, [line[4][2], line[4][3], 0, 0]);
    put(0x2_1430, [a[3]; 4]);
    put(0x2_1440, [lower(from_uint(line[4][1] & 0xFFFF), 14); 4]);
    let there = whole(place(a));
    put(0x2_1410, there);
    put(0x2_12F0, both(line[5][3] & 0xFFFF));
    put(0x2_1420, [d[0], d[1], d[2], low[3]]);
    let [x, y, z] = [0, 1, 2].map(|i| {
        let by = f.fs(there[i], at[i]);
        f.fm(by, by)
    });
    let far = f.fa(f.fa(x, y), z);
    let is_far = perihelion_runtime::spu::float::fcgt(far, 0x4480_0000) != 0;
    put(0x2_1310, if is_far { there } else { at });
    put(0x2_13B0, place(low));
    put(0x2_13C0, place(high));
    put(0x2_12E0, both(line[6][3] & 0xFFFF));
    set_turn(ls, f, 0x2_13E0, b);
}

/// Packs the line of the effect in use again, with those of its first four halves that `keep` has
/// (0x8FE8).
pub fn pack_line(ls: &mut Ls, f: Fpu, keep: u32) {
    let middle = ls.q(0x2_1310).0;
    let from = |ls: &Ls, at: u32| {
        let q = ls.q(at).0;
        [0, 1, 2, 3].map(|i| f.fs(q[i], middle[i]))
    };
    let with = |[x, y, z, _]: W, w: u32| [x, y, z, w];
    let x = with(middle, ls.w(0x2_12B0));
    ls.set_q(LINE + 0x90, Q(x));
    let mask = |i: u32| if keep >> i & 1 == 0 { 0 } else { 0xFFFF };
    let [a, b, c, d] = ls.q(LINE + 0x80).0;
    let last = number(ls, ls.w(0x2_14A0));
    let x = [
        a & two(mask(0), mask(1)),
        b & two(mask(2), mask(3)),
        c & 0xFFFF_0000 | last,
        d,
    ];
    ls.set_q(LINE + 0x80, Q(x));
    let a = with(ls.q(0x2_1350).0, ls.w(0x2_137C));
    let b = with(from(ls, 0x2_1360), ls.w(0x2_138C));
    ls.set_q(LINE + 0xB0, Q(round_halves(a, b)));
    let [ax, ay, az] = angles_of(ls, f, 0x2_1320);
    ls.set_w(LINE + 0xC0, two(ax, ay));
    crate::jobs::fields::set_half(ls, LINE + 0xC4, az);
    let [x, y, z, _] = from(ls, 0x2_1410).map(to_half);
    ls.set_w(LINE + 0xD0, two(x, y));
    crate::jobs::fields::set_half(ls, LINE + 0xD4, z);
    let a = with(from(ls, 0x2_1390), ls.w(0x2_142C));
    let mut x = round_halves(a, from(ls, 0x2_13A0));
    x[3] = x[3] & 0xFFFF_0000 | ls.w(0x2_12E0) & 0xFFFF;
    ls.set_q(LINE + 0xE0, Q(x));
}

/// Where a group's particles are in main memory, and where they go: the two numbers at `at`
/// (0x8128).
pub fn set_blocks(ls: &mut Ls, at: u32) {
    let base = ls.q(0x1_F600).0;
    let [a, b] = [0, 2].map(|by| half_at(ls, at, by));
    // The last few numbers are for none.
    let b = if b < 65533 { b } else { a };
    for (to, x) in [(0x2_14B0, a), (0x2_14C0, b)] {
        ls.set_q(
            to,
            Q([base[0].wrapping_add(x << 7), base[1], base[2], base[3]]),
        );
    }
}
