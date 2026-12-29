//! What the particle job unpacks an emitter's settings into before its modules run: the settings
//! are packed into bytes and 16-bit numbers, and the modules want each in a vector of its own.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::Ls;

use super::pack::{from_half, to_half};
use crate::jobs::fields::{byte, from_int, from_uint, half};
use crate::jobs::lanes::ONE;
use crate::jobs::spu_ops::{W, rotqbyi, splat, zip};

/// Where the next unpacked thing goes, and where the packed ones are (its second word).
const NEXT: u32 = 0x1_F010;
const PACKED: u32 = 0x1_F410;
/// The number of the view, and how the frame's time is limited: over `LIMIT`, by `SLOWER`.
const VIEW: u32 = 0x2_0CA0;
const SLOWER: u32 = 0x1_F730;
const LIMIT: u32 = 0x1_F740;

/// How a settings' track is gone through: it has one value, is one of bytes for colours, or has
/// more than one value. They were the addresses of the job's functions, which modules compare.
const ONE_VALUE: u32 = 0xBFF0;
const ONE_COLOUR: u32 = 0xC028;
const VALUES: u32 = 0xC068;

/// What a packed number becomes. The number of bits is how many are behind the point.
#[derive(Clone, Copy)]
enum As {
    /// A byte or 16 bits as a whole number, in the first lane only.
    Byte,
    Short,
    /// The same in all four.
    Bytes,
    Shorts,
    /// 16 bits twice in every lane.
    Pairs,
    /// Whether those aren't 0, as a mask.
    Any,
    /// Those, or the emitter's own if they are 0.
    Else,
    /// Floats, in all four lanes.
    Unsigned(i32),
    Signed(i32),
    /// A byte's float.
    Small,
}
use As::{Any, Byte, Bytes, Else, Pairs, Short, Shorts, Signed, Small, Unsigned};

/// Where to, where from and what as.
type Field = (u32, u32, As);

/// How a track's values are packed: two or one of 16 bits, a byte, or the four bytes of a colour.
#[derive(Clone, Copy)]
enum Packed {
    Pair,
    Byte,
    Colour,
}

/// A track of values: where its kind and count are, and its times' lengths, times, first and
/// second values and what's added, each a place among the packed things and then an address.
struct Track(u32, u32, [u32; 4], u32, Packed);

const fn shift(x: u32, bits: i32) -> u32 {
    if x & 0x7F80_0000 == 0 {
        0
    } else {
        x.wrapping_sub((bits as u32) << 23)
    }
}

fn unsigned(x: u32, bits: i32) -> u32 {
    shift(from_uint(x), bits)
}

fn signed(x: u32, bits: i32) -> u32 {
    shift(
        from_int(
            x.cast_signed()
                .wrapping_shl(16)
                .wrapping_shr(16)
                .cast_unsigned(),
        ),
        bits,
    )
}

fn inverse(x: W) -> W {
    x.map(|x| float::fi(x, float::frest(x)))
}

/// Room for `size` bytes of unpacked things.
fn take(ls: &mut Ls, size: u32) -> W {
    take_wide(ls, [size; 4])
}

/// The same, by a size for each lane: only the first is an address, but all are kept.
fn take_wide(ls: &mut Ls, size: W) -> W {
    let at = ls.q(NEXT).0.map(|x| x.wrapping_add(15) & !15);
    ls.set_q(NEXT, Q(zip(at, size, u32::wrapping_add)));
    at
}

/// Where the packed things are, and how far after that.
fn packed(ls: &Ls) -> W {
    rotqbyi(ls.q(PACKED).0, 4)
}

fn set(ls: &mut Ls, at: u32, x: W) {
    ls.set_q(at, Q(x));
}

/// Unpacks `fields` from `from` to `to`; `own` is for what isn't set.
fn fields(ls: &mut Ls, to: u32, from: u32, own: W, fields: &[Field]) {
    for &(at, by, kind) in fields {
        let by = from.wrapping_add(by);
        let (one, two) = (byte(ls, by), half(ls, by));
        let pair = [two << 16 | two; 4];
        let x = match kind {
            Byte => [one, 0, 0, 0],
            Short => [two, 0, 0, 0],
            Bytes => [one; 4],
            Shorts => [two; 4],
            Pairs => pair,
            Any => [if two == 0 { 0 } else { !0 }; 4],
            Else => {
                if two == 0 {
                    own
                } else {
                    pair
                }
            }
            Unsigned(bits) => [unsigned(two, bits); 4],
            Signed(bits) => [signed(two, bits); 4],
            Small => [from_uint(one); 4],
        };
        set(ls, to.wrapping_add(at), x);
    }
}

/// Four 16-bit numbers from `at`, `None` being 0.
fn four(ls: &Ls, at: [u32; 4], f: impl Fn(u32) -> u32) -> W {
    at.map(|a| if a == 0 { 0 } else { f(half(ls, a)) })
}

/// 1.0, or -1.0 in the first lane if the byte is odd.
fn sign(ls: &Ls, at: u32) -> W {
    [byte(ls, at) << 31 | ONE, ONE, ONE, ONE]
}

/// Unpacks a track's values (0x1738): each `[time, length, first, second]` is `1 << size` apart.
fn track(ls: &mut Ls, count: u32, at: [u32; 4], added: Option<u32>, kind: Packed) {
    let base = ls.w(PACKED + 4);
    let bytes = [count << 4, 0, 0, 0];
    let from = at.map(|a| (ls.w(a) & 0xFFFF).wrapping_add(base));
    let to = at.map(|a| {
        let room = take_wide(ls, bytes);
        set(ls, a, room);
        room[0]
    });
    // How the original turns the vector a value is in, to have it in the first lane.
    let value = |ls: &Ls, from: u32, by: u32, less: u32| {
        rotqbyi(ls.q(from.wrapping_add(by)).0, by.wrapping_sub(less) & 15)[0]
    };
    let pair = |x: u32| [(x & 0xFFFF) << 16 | x & 0xFFFF; 4];
    let small = |x: u32| [(x & 0xFF) << 16 | x & 0xFF; 4];
    for i in 0..count {
        let x = [
            pair(value(ls, from[0], 2 * i, 2)),
            small(value(ls, from[1], i, 3)),
        ];
        let y = [2, 3].map(|j| match kind {
            Packed::Pair => pair(value(ls, from[j], 2 * i, 2)),
            Packed::Byte => small(value(ls, from[j], i, 3)),
            Packed::Colour => value(ls, from[j], 4 * i, 0).to_be_bytes().map(u32::from),
        });
        for (to, x) in to.iter().zip([x[0], x[1], y[0], y[1]]) {
            set(ls, to.wrapping_add(16 * i), x);
        }
    }
    let Some(added) = added.filter(|&a| ls.w(a) & 0xFFFF != 0) else {
        return;
    };
    let from = (ls.w(added) & 0xFFFF).wrapping_add(base);
    let room = take_wide(ls, bytes);
    set(ls, added, room);
    for i in 0..count {
        let x = pair(value(ls, from, 2 * i, 2));
        set(ls, room[0].wrapping_add(16 * i), x);
    }
}

/// Unpacks the tracks of the thing at `at`.
fn tracks(ls: &mut Ls, f: Fpu, at: u32, all: &[Track]) {
    for &Track(kind, count, values, added, packed) in all {
        let [kind, count] = [kind, count].map(|by| at.wrapping_add(by));
        let values = values.map(|by| at.wrapping_add(by));
        let n = ls.w(count);
        let colour = matches!(packed, Packed::Colour);
        ls.set_w(
            kind,
            if n > 1 {
                VALUES
            } else if colour {
                ONE_COLOUR
            } else {
                ONE_VALUE
            },
        );
        if n > 1 {
            let added = (added != 0).then(|| at.wrapping_add(added));
            track(ls, n, values, added, packed);
        } else if colour {
            // The one colour gets room too (0x16E8).
            let x = [values[2], values[3]].map(|a| ls.w(a).to_be_bytes().map(u32::from));
            for (a, x) in [values[2], values[3]].into_iter().zip(x) {
                let room = take(ls, 16);
                set(ls, a, room);
                set(ls, room[0], x);
            }
        }
        if colour {
            colours(ls, f, ls.w(count), [values[2], values[3]]);
        }
    }
}

/// Colours of bytes as floats, times their opacity (0xC88).
fn colours(ls: &mut Ls, f: Fpu, count: u32, at: [u32; 2]) {
    /// 1 over 255, and 4 over it for the opacity.
    const SCALE: W = [0x3B80_8080, 0x3B80_8080, 0x3B80_8080, 0x3C80_8080];
    for i in 0..count {
        for at in at {
            let at = ls.w(at).wrapping_add(16 * i);
            let x = zip(ls.q(at).0.map(from_uint), SCALE, |x, by| f.fm(x, by));
            let x = zip(x, [x[3], x[3], x[3], ONE], |x, by| f.fm(x, by));
            set(ls, at, x);
        }
    }
}

/// The start of an emitter's life: when it begins, how long it lasts and how fast it fades
/// (0x1574).
fn timing(ls: &mut Ls, f: Fpu, to: u32, from: u32) {
    let time = |ls: &Ls, by: u32, bits: i32| [unsigned(half(ls, from.wrapping_add(by)), bits); 4];
    for i in 0..3 {
        let x = time(ls, 2 * i, 3);
        set(ls, to.wrapping_add(16 * i), x);
    }
    let [start, long] = [time(ls, 6, 4), time(ls, 8, 4)];
    let [inwards, out] = [time(ls, 10, 8), time(ls, 12, 8)];
    let start = limit(ls, f, start);
    let scale = ls.q(0x1_F750).0;
    let out = zip(out, scale, |a, b| f.fm(a, b));
    set(ls, to.wrapping_add(0x30), start);
    set(ls, to.wrapping_add(0x40), inverse(long));
    set(
        ls,
        to.wrapping_add(0x50),
        zip(start, long, |a, b| f.fa(a, b)),
    );
    set(
        ls,
        to.wrapping_add(0x60),
        zip(inwards, scale, |a, b| f.fm(a, b)),
    );
    set(ls, to.wrapping_add(0x70), inverse(out));
    set(
        ls,
        to.wrapping_add(0x80),
        [half(ls, from.wrapping_add(14)), 0, 0, 0],
    );
}

/// What's over the limit counts for less.
fn limit(ls: &Ls, f: Fpu, x: W) -> W {
    let (slower, limit) = (ls.q(SLOWER).0, ls.q(LIMIT).0);
    [0, 1, 2, 3].map(|i| {
        if float::fcgt(x[i], limit[i]) == 0 {
            x[i]
        } else {
            f.fma(f.fs(x[i], limit[i]), slower[i], limit[i])
        }
    })
}

/// The box or ball particles start in, and which way (0xAD0).
fn start(ls: &mut Ls, to: u32, from: u32) {
    fields(
        ls,
        to,
        from,
        [0; 4],
        &[
            (0x10, 0, Bytes),
            (0x30, 2, Unsigned(10)),
            (0x20, 1, Bytes),
            (0x40, 4, Unsigned(14)),
            (0x50, 6, Signed(10)),
            (0x60, 8, Unsigned(6)),
            (0x70, 10, Unsigned(6)),
            (0x80, 12, Unsigned(6)),
            (0x90, 14, Unsigned(14)),
            (0, 0x16, Short),
        ],
    );
    let at = [0x10, 0x12, 0x14].map(|by| from.wrapping_add(by));
    let x = four(ls, [at[0], at[1], at[2], 0], |x| signed(x, 15));
    set(ls, to.wrapping_add(0xA0), x);
}

/// A push and how much it differs, each y, z, x (0xAA0).
fn push(ls: &mut Ls, to: u32, from: u32) {
    let at = |by: [u32; 3]| {
        let [x, y, z] = by.map(|by| from.wrapping_add(by));
        [x, y, z, 0]
    };
    let differs = four(ls, at([8, 10, 6]), |x| unsigned(x, 14));
    let x = four(ls, at([2, 4, 0]), |x| signed(x, 7));
    set(ls, to.wrapping_add(0x10), differs);
    set(ls, to, x);
}

/// Two of the picture's sizes for this view, times `by` (0xC38's and 0x1338's).
fn for_view(ls: &Ls, at: u32, up: u32) -> [W; 2] {
    let q = ls.q(at).0;
    let by = (ls.w(VIEW) << 16).cast_signed() >> 15;
    [0u32.wrapping_sub(4), 4].map(|more| {
        let turn = by.cast_unsigned().wrapping_add(more) & 15;
        [(rotqbyi(q, turn)[0] & 0xFFFF) << up, 0, 0, 0]
    })
}

/// How much room this view's emitters' unpacked and moving parts need (0xC38).
pub fn room_for_view(ls: &mut Ls) {
    let base = ls.w(PACKED + 4);
    let [a, b] = for_view(ls, base.wrapping_add(0x20), 7);
    set(ls, 0x2_0F10, b);
    set(ls, 0x2_0F00, a);
}

/// The emitter's own way to move (0x1338): where it was put.
pub fn mover(ls: &mut Ls, from: u32) -> W {
    let at = take(ls, 0xE0);
    let to = at[0];
    let a = |by: u32| from.wrapping_add(0x60 + by);
    let x = four(ls, [a(12), a(14), a(10), 0], |x| unsigned(x, 14));
    set(ls, to.wrapping_add(0x20), x);
    let x = four(ls, [a(6), a(8), a(4), 0], |x| signed(x, 7));
    set(ls, to.wrapping_add(0x10), x);
    fields(
        ls,
        to,
        from.wrapping_add(0x70),
        [0; 4],
        &[
            (0x60, 4, Signed(0)),
            (0x40, 2, Small),
            (0x50, 3, Small),
            (0x70, 6, Signed(0)),
            (0x80, 8, Unsigned(8)),
            (0x90, 10, Unsigned(14)),
            (0xA0, 12, Unsigned(9)),
            (0x30, 1, Byte),
            (0, 0, Byte),
            (0xB0, 14, Unsigned(14)),
        ],
    );
    let [c, d] = for_view(ls, from.wrapping_add(0x80), 4);
    set(ls, to.wrapping_add(0xD0), d);
    set(ls, to.wrapping_add(0xC0), c);
    at
}

/// An emitter's settings that every kind has (0x1468): where they were put.
pub fn common(ls: &mut Ls, f: Fpu, from: u32) -> W {
    let at = take(ls, 0x4F0);
    let to = at[0];
    let switches = ls.q(from).0;
    let mask = |x: W, bit: u32| x.map(|x| if x & bit == 0 { 0 } else { !0u32 });
    let (first, second) = (mask(switches, 0x100), mask(switches, 0x200));
    let high = switches.map(|x| if x >> 24 > 66 { !0 } else { 0u32 });
    let either = splat(first)[0] | splat(second)[0];
    let kinds = [0, 1, 2, 3]
        .map(|i| first[i] & 0x8000 | second[i] & 0x1_0000 | either & 0x4000 | high[i] & 0x2_4000);
    let by = |i: u32| [byte(ls, from.wrapping_add(i)), 0, 0, 0];
    let (four, five, six) = (by(4), by(5), by(6));
    for (a, x) in [
        (0, switches),
        (0x20, splat(second)),
        (0x10, splat(first)),
        (0x30, [either; 4]),
        (0xF0, six),
        (0x40, kinds),
        (0x50, four),
        (0xE0, five),
    ] {
        set(ls, to.wrapping_add(a), x);
    }
    let timings = switches[2] & 0xFFFF;
    let which = if timings & 0x8000 == 0 {
        let from = packed(ls)[0].wrapping_add(timings);
        let at = take(ls, 0x90)[0];
        timing(ls, f, at, from);
        at
    } else {
        // One of the four many share.
        (timings & 0x7FFF)
            .wrapping_mul(144)
            .wrapping_add(0x1_F600 + 912)
    };
    ls.set_w(to.wrapping_add(0x60), which);
    let next = from.wrapping_add(0x10);
    fields(
        ls,
        to,
        next,
        [0; 4],
        &[
            (0x70, 2, Pairs),
            (0x80, 4, Unsigned(8)),
            (0x90, 6, Unsigned(14)),
            (0xA0, 8, Unsigned(16)),
            (0xB0, 10, Unsigned(16)),
            (0xC0, 12, Unsigned(14)),
            (0xD0, 14, Unsigned(16)),
        ],
    );
    let base = packed(ls);
    let x = zip([half(ls, next), 0, 0, 0], base, u32::wrapping_add);
    set(ls, to.wrapping_add(0x190), x);
    at
}

/// The four timings that many emitters share, from the frame's table of them (0x199A0's loop).
pub fn shared_timings(ls: &mut Ls, f: Fpu, from: u32) {
    for i in 0..4 {
        timing(ls, f, 0x1_F600 + 912 + 144 * i, from.wrapping_add(16 * i));
    }
}

/// How an emitter's particles look (0x2660), for what isn't set `own`.
fn look(ls: &mut Ls, f: Fpu, to: u32, own: W, from: u32) {
    fields(
        ls,
        to,
        from,
        own,
        &[
            (0x170, 0xA, Byte),
            (0x10, 0, Any),
            (0x110, 4, Any),
            (0x1D0, 6, Any),
            (0x90, 2, Any),
            (0x250, 8, Any),
            (0, 0, Else),
            (0x240, 8, Else),
            (0x80, 2, Else),
            (0x100, 4, Else),
            (0x1C0, 6, Else),
            (0x1F0, 0x10, Pairs),
            (0xB0, 0x14, Pairs),
            (0xC0, 0x16, Pairs),
            (0x130, 0x18, Pairs),
            (0x140, 0x1A, Pairs),
            (0x270, 0x1C, Pairs),
            (0x280, 0x1E, Pairs),
            (0x200, 0x12, Pairs),
            (0x20, 0x2A, Byte),
            (0xA0, 0x2B, Byte),
            (0x50, 0x20, Pairs),
            (0x260, 0x2E, Byte),
            (0x150, 0x24, Pairs),
            (0x120, 0x2C, Byte),
            (0x210, 0x26, Pairs),
            (0x1E0, 0x2D, Byte),
            (0x290, 0x28, Pairs),
            (0xD0, 0x22, Pairs),
            (0x60, 0x38, Pairs),
            (0xE0, 0x3A, Pairs),
            (0x160, 0x3C, Pairs),
            (0x220, 0x3E, Pairs),
            (0x2A0, 0x40, Pairs),
        ],
    );
    let small = |by: u32| byte(ls, from.wrapping_add(by));
    let more = [
        (0x190, inverse([unsigned(small(0xB), 8), 0, 0, 0])),
        (0x1A0, [0xC, 0xD, 0xE, 0xF].map(|i| unsigned(small(i), 8))),
        (0x180, sign(ls, from.wrapping_add(0xA))),
        (0x2B0, [small(0x2F) * 0x1_0001; 4]),
        (0x30, [ls.w(from.wrapping_add(0x30)); 4]),
        (0x40, [ls.w(from.wrapping_add(0x34)); 4]),
    ];
    for (a, x) in more {
        set(ls, to.wrapping_add(a), x);
    }
    tracks(
        ls,
        f,
        to,
        &[
            Track(0x70, 0x20, [0x60, 0x50, 0x30, 0x40], 0, Packed::Colour),
            Track(0xF0, 0xA0, [0xE0, 0xD0, 0xB0, 0xC0], 0, Packed::Byte),
            Track(0x1B0, 0x120, [0x160, 0x150, 0x130, 0x140], 0, Packed::Byte),
            Track(0x230, 0x1E0, [0x220, 0x210, 0x1F0, 0x200], 0, Packed::Pair),
            Track(0x2C0, 0x260, [0x2A0, 0x290, 0x270, 0x280], 0, Packed::Pair),
        ],
    );
}

/// Four signed bytes, 1 as 128, as halves, twice.
fn directions(q: W) -> W {
    let h = q.map(|x| {
        let x = (x << 24).cast_signed() >> 24;
        to_half(shift(from_int(x.cast_unsigned()), 7))
    });
    let (a, b) = (h[0] << 16 | h[1], h[2] << 16 | h[3]);
    [a, b, a, b]
}

/// What the particles of the emitter `common` are like, from its second part (0x2A88).
pub fn particles(ls: &mut Ls, f: Fpu, from: W, common: u32) {
    let (from, whole) = (from[0], from);
    let base = packed(ls);
    set(ls, common.wrapping_add(0x130), whole);
    set(ls, common.wrapping_add(0x160), [0; 4]);
    let switches = ls.q(from).0;
    set(
        ls,
        common.wrapping_add(0x180),
        [switches[1] & 0xFF, 0, 0, 0],
    );
    let x = zip([switches[2] >> 16, 0, 0, 0], base, u32::wrapping_add);
    set(ls, common.wrapping_add(0x140), x);
    if switches[3] >> 16 != 0 {
        let at = take(ls, 0xB0);
        set(ls, common.wrapping_add(0x160), at);
        start(ls, at[0], (switches[3] >> 16).wrapping_add(base[0]));
    }
    set(ls, common.wrapping_add(0x170), [0; 4]);
    if switches[3] & 0xFFFF != 0 {
        let at = take(ls, 0xA0);
        set(ls, common.wrapping_add(0x170), at);
        turns(
            ls,
            f,
            at[0],
            (switches[3] & 0xFFFF).wrapping_add(base[0]),
            common,
        );
    }

    let plain = ls.w(common.wrapping_add(0x50)) == 4;
    let own = ls.q(common.wrapping_add(0x70)).0;
    let own = if plain { [0; 4] } else { own };
    look(
        ls,
        f,
        common.wrapping_add(0x220),
        own,
        from.wrapping_add(0x20),
    );
    let more = from.wrapping_add(0x60);
    let x = [byte(ls, more.wrapping_add(3)), 0, 0, 0];
    set(ls, common.wrapping_add(0x110), x);
    let late = ls.q(0x2_0E20).0;
    let (a, b) = (byte(ls, more.wrapping_add(2)), switches[0] >> 24);
    let x = zip(late, [a, 0, 0, 0], |m, a| m & a);
    let y = zip(late, [b, 0, 0, 0], |m, b| !m & b);
    set(ls, common.wrapping_add(0x100), zip(x, y, |a, b| a | b));
    let q = ls.q(from.wrapping_add(0x90)).0;
    let x = [q[0] >> 16, q[0] & 0xFFFF, q[1] >> 16, q[1] & 0xFFFF].map(from_half);
    set(ls, common.wrapping_add(0x120), x);
}

/// The way particles turn, a track of directions (0x2B3C).
fn turns(ls: &mut Ls, f: Fpu, to: u32, from: u32, common: u32) {
    let own = ls.q(common.wrapping_add(0x70)).0;
    fields(
        ls,
        to,
        from,
        own,
        &[
            (0x40, 0xA, Byte),
            (0x30, 4, Any),
            (0x50, 0, Pairs),
            (0x20, 4, Else),
            (0x80, 6, Pairs),
            (0x70, 8, Pairs),
            (0x10, 14, Signed(13)),
            (0, 0xB, Byte),
            (0x60, 2, Pairs),
        ],
    );
    let all = [Track(0x90, 0x40, [0x80, 0x70, 0x50, 0x60], 0, Packed::Byte)];
    tracks(ls, f, to, &all);
    let count = ls.w(to.wrapping_add(0x40));
    for at in [0x50, 0x60].map(|by| to.wrapping_add(by)) {
        let (at, n) = if count > 1 {
            (ls.w(at), count)
        } else {
            (at, 1)
        };
        for at in (0..n).map(|i| at.wrapping_add(16 * i)) {
            let x = directions(ls.q(at).0);
            set(ls, at, x);
        }
    }
}

/// What the whole frame's particles share, from its own settings (0x2E38).
pub fn frame(ls: &mut Ls, f: Fpu) {
    let from = ls.w(PACKED + 4);
    let next = zip(ls.q(0x1_F580).0, ls.q(0x2_0F00).0, u32::wrapping_add);
    set(ls, NEXT, next);
    let q = ls.q(from).0;
    set(ls, 0x2_0E90, [0; 4]);
    set(ls, 0x2_0E60, [q[0] & 0xFF, 0, 0, 0]);
    set(ls, 0x2_0E80, [(q[1] & 0xFFFF) * 0x1_0001; 4]);
    set(ls, 0x2_0E40, [q[0] >> 16, 0, 0, 0]);
    let parts = [q[1] >> 16, q[2] & 0xFFFF, q[3] >> 16, 0];
    set(ls, 0x2_0E70, parts.map(|x| x.wrapping_add(from)));
    let x = (q[0] << 16).cast_signed() >> 24;
    set(ls, 0x2_0E50, [x.cast_unsigned(), 0, 0, 0]);
    if parts[1] != 0 {
        let at = take(ls, 0xB0);
        set(ls, 0x2_0E90, at);
        start(ls, at[0], parts[1].wrapping_add(from));
    }
    set(ls, 0x2_0EA0, [0; 4]);
    if parts[2] != 0 {
        let at = take(ls, 0x20);
        set(ls, 0x2_0EA0, at);
        push(ls, at[0], parts[2].wrapping_add(from));
    }
    let time = |by: u32| [unsigned(half(ls, from.wrapping_add(by)), 4); 4];
    let [starts, long, a, b] = [0x12, 0x14, 0x16, 0x18].map(time);
    let scale = ls.q(0x1_F760).0;
    let starts = limit(ls, f, starts);
    for (at, x) in [
        (0x2_0EC0, long),
        (0x2_0EF0, zip(b, scale, |x, by| f.fm(x, by))),
        (0x2_0EE0, zip(a, scale, |x, by| f.fm(x, by))),
        (0x2_0EB0, starts),
        (0x2_0ED0, zip(starts, long, |a, b| f.fa(a, b))),
    ] {
        set(ls, at, x);
    }
    let own = ls.q(0x2_0E80).0;
    look(ls, f, 0x2_0F20, own, from.wrapping_add(0x30));
    let next = ls.q(NEXT).0;
    set(ls, 0x1_F020, next);
}

/// Unpacks how `emitter` moves its particles, by which of five kinds that is (0x1D4F0's table).
pub fn moves(ls: &mut Ls, f: Fpu, emitter: u32, kind: u32) -> bool {
    let from = ls.w(emitter.wrapping_add(0x140));
    let own = ls.q(emitter.wrapping_add(0x70)).0;
    let size = match kind {
        0 => 0x40,
        1 => 0x10,
        2 => 0xB0,
        3 => 0x220,
        4 => 0x6E0,
        _ => return false,
    };
    let at = take(ls, size);
    set(ls, emitter.wrapping_add(0x150), at);
    let to = at[0];
    match kind {
        0 => {
            let base = packed(ls);
            let q = ls.q(from).0;
            let (a, b) = (q[2] >> 16, q[1] & 0xFFFF);
            set(ls, to.wrapping_add(0x30), [0; 4]);
            set(
                ls,
                to.wrapping_add(0x20),
                zip([a, b, 0, 0], base, u32::wrapping_add),
            );
            set(ls, to, [q[0] >> 16, 0, 0, 0]);
            set(ls, to.wrapping_add(0x10), [q[0] >> 8 & 0xFF, 0, 0, 0]);
            if b != 0 {
                let at = take(ls, 0x20);
                set(ls, to.wrapping_add(0x30), at);
                push(ls, at[0], b.wrapping_add(base[0]));
            }
        }
        1 => fields(ls, to, from, own, &[(0, 0, Shorts)]),
        2 => {
            let rows = [
                (0x10, 0, Any),
                (0x20, 10, Byte),
                (0x40, 4, Pairs),
                (0x60, 6, Pairs),
                (0x30, 2, Pairs),
                (0x50, 8, Pairs),
                (0x80, 11, Byte),
                (0x90, 12, Signed(8)),
                (0xA0, 14, Signed(8)),
                (0, 0, Else),
            ];
            fields(ls, to, from, own, &rows);
            let values = [0x60, 0x50, 0x30, 0x40];
            tracks(ls, f, to, &[Track(0x70, 0x20, values, 0, Packed::Pair)]);
        }
        3 => sizes(ls, f, to, from, own),
        _ => many(ls, f, emitter, to, from, own),
    }
    true
}

/// At 0x2228: a size for each side.
fn sizes(ls: &mut Ls, f: Fpu, to: u32, from: u32, own: W) {
    let rows = [
        (0x10, 0, Any),
        (0x90, 2, Any),
        (0, 0, Else),
        (0x110, 4, Any),
        (0x80, 2, Else),
        (0x190, 6, Any),
        (0x100, 4, Else),
        (0x60, 8, Pairs),
        (0xE0, 10, Pairs),
        (0x160, 12, Pairs),
        (0x1E0, 14, Pairs),
        (0x180, 6, Else),
        (0x30, 0x10, Pairs),
        (0xB0, 0x14, Pairs),
        (0xC0, 0x16, Pairs),
        (0x130, 0x18, Pairs),
        (0x140, 0x1A, Pairs),
        (0x1B0, 0x1C, Pairs),
        (0x1C0, 0x1E, Pairs),
        (0x40, 0x12, Pairs),
        (0x20, 0x28, Byte),
        (0x200, 0x2E, Byte),
        (0xA0, 0x29, Byte),
        (0x210, 0x2C, Short),
        (0x50, 0x20, Pairs),
        (0x150, 0x24, Pairs),
        (0x120, 0x2A, Byte),
        (0x1A0, 0x2B, Byte),
        (0x1D0, 0x26, Pairs),
        (0xD0, 0x22, Pairs),
    ];
    fields(ls, to, from, own, &rows);
    let one = |i: u32| {
        let i = 0x80 * i;
        let values = [0x60 + i, 0x50 + i, 0x30 + i, 0x40 + i];
        Track(0x70 + i, 0x20 + i, values, 0, Packed::Pair)
    };
    tracks(ls, f, to, &[one(0), one(1), one(2), one(3)]);
}

/// At 0x1908: the kind most emitters are.
fn many(ls: &mut Ls, f: Fpu, emitter: u32, to: u32, from: u32, own: W) {
    let small = |ls: &Ls, by: u32| byte(ls, from.wrapping_add(by));
    let rows = [
        (0x20, 3, Byte),
        (0x70, 5, Small),
        (0x80, 6, Small),
        (0x30, 8, Short),
        (0xB0, 7, Bytes),
        (0x130, 10, Signed(8)),
        (0x140, 1, Bytes),
        (0, 0, Byte),
        (0x10, 2, Byte),
        (0x60, 4, Byte),
        (0x150, 12, Signed(8)),
        (0xA0, 0x10, Unsigned(16)),
        (0xE0, 0x12, Signed(10)),
        (0xF0, 0x14, Unsigned(6)),
        (0x100, 0x16, Unsigned(6)),
        (0x110, 0x18, Unsigned(16)),
        (0x120, 0x1A, Unsigned(14)),
        (0xC0, 0x1C, Unsigned(10)),
        (0xD0, 0x1E, Unsigned(10)),
    ];
    fields(ls, to, from, own, &rows);
    let x = f.fs(from_uint(small(ls, 6)), from_uint(small(ls, 5)));
    set(ls, to.wrapping_add(0x90), [x; 4]);
    let x = half(ls, from.wrapping_add(8)) >> 3;
    set(ls, to.wrapping_add(0x40), [x, 0, 0, 0]);

    let (more, by) = (to.wrapping_add(0x160), from.wrapping_add(0x20));
    fields(ls, more, by, own, MORE);
    let more_from = by;
    let small = |by: u32| byte(ls, more_from.wrapping_add(by));
    let extra = [
        (
            0x400,
            [0x1C, 0x1D, 0x1E, 0x1F].map(|i| unsigned(small(i), 8)),
        ),
        (0x3F0, inverse([unsigned(small(0x1B), 8), 0, 0, 0])),
        (0x70, [small(0x1A) * 0x1_0001; 4]),
        (0x3E0, sign(ls, by.wrapping_add(0x6F))),
        (0x4E0, [ls.w(by.wrapping_add(0x74)); 4]),
        (0x4D0, [ls.w(by.wrapping_add(0x70)); 4]),
    ];
    for (a, x) in extra {
        set(ls, more.wrapping_add(a), x);
    }
    let pair = Packed::Pair;
    tracks(
        ls,
        f,
        more,
        &[
            Track(0x80, 0x20, [0x60, 0x50, 0x30, 0x40], 0, pair),
            Track(0x120, 0xB0, [0xF0, 0xE0, 0xC0, 0xD0], 0, pair),
            Track(0x1C0, 0x150, [0x190, 0x180, 0x160, 0x170], 0x1A0, pair),
            Track(0x250, 0x1F0, [0x230, 0x220, 0x200, 0x210], 0x240, pair),
            Track(0x2D0, 0x280, [0x2C0, 0x2B0, 0x290, 0x2A0], 0, pair),
            Track(
                0x510,
                0x4C0,
                [0x500, 0x4F0, 0x4D0, 0x4E0],
                0,
                Packed::Colour,
            ),
            Track(0x350, 0x300, [0x340, 0x330, 0x310, 0x320], 0, Packed::Byte),
            Track(0x410, 0x380, [0x3C0, 0x3B0, 0x390, 0x3A0], 0, Packed::Byte),
            Track(0x490, 0x440, [0x480, 0x470, 0x450, 0x460], 0, pair),
        ],
    );
    set(ls, to.wrapping_add(0x50), [0; 4]);
    set(ls, to.wrapping_add(0x6D0), [ONE; 4]);
    // Its size from corner to corner, at least 1.
    let x = ls.q(to.wrapping_add(0x150)).0.map(|x| {
        let x = f.fm(x, 0x3FB5_04F3);
        if float::fcgt(x, ONE) == 0 { ONE } else { x }
    });
    set(ls, to.wrapping_add(0x6C0), x);
    let kind = ls.w(to);
    shape(ls, f, emitter, to, kind);
}

/// The second half of the fields of [`many`].
const MORE: &[Field] = &[
    (0xA0, 2, Any),
    (0x10, 0, Any),
    (0, 0, Else),
    (0x90, 2, Else),
    (0x30, 4, Pairs),
    (0x40, 6, Pairs),
    (0xC0, 8, Pairs),
    (0xD0, 10, Pairs),
    (0x60, 12, Pairs),
    (0xF0, 14, Pairs),
    (0x20, 0x18, Byte),
    (0xE0, 0x12, Pairs),
    (0x100, 0x14, Signed(5)),
    (0x110, 0x16, Signed(5)),
    (0xB0, 0x19, Byte),
    (0x50, 0x10, Pairs),
    (0x1E0, 0x24, Any),
    (0x270, 0x26, Any),
    (0x1B0, 0x20, Unsigned(8)),
    (0x2F0, 0x28, Any),
    (0x430, 0x2C, Any),
    (0x140, 0x22, Any),
    (0x4B0, 0x2E, Any),
    (0x4A0, 0x2E, Else),
    (0x130, 0x22, Else),
    (0x1D0, 0x24, Else),
    (0x260, 0x26, Else),
    (0x2E0, 0x28, Else),
    (0x360, 0x2A, Else),
    (0x420, 0x2C, Else),
    (0x370, 0x2A, Any),
    (0x160, 0x30, Pairs),
    (0x210, 0x36, Pairs),
    (0x310, 0x38, Pairs),
    (0x200, 0x34, Pairs),
    (0x320, 0x3A, Pairs),
    (0x390, 0x3C, Pairs),
    (0x3A0, 0x3E, Pairs),
    (0x170, 0x32, Pairs),
    (0x440, 0x4F, Byte),
    (0x150, 0x4C, Byte),
    (0x290, 0x40, Pairs),
    (0x450, 0x44, Pairs),
    (0x1F0, 0x4D, Byte),
    (0x280, 0x4E, Byte),
    (0x460, 0x46, Pairs),
    (0x1A0, 0x48, Pairs),
    (0x240, 0x4A, Pairs),
    (0x2A0, 0x42, Pairs),
    (0x190, 0x50, Pairs),
    (0x2C0, 0x54, Pairs),
    (0x340, 0x56, Pairs),
    (0x3C0, 0x58, Pairs),
    (0x300, 0x5E, Byte),
    (0x4C0, 0x5F, Byte),
    (0x480, 0x5A, Pairs),
    (0x500, 0x5C, Pairs),
    (0x230, 0x52, Pairs),
    (0x3D0, 0x6F, Byte),
    (0x180, 0x60, Pairs),
    (0x2B0, 0x64, Pairs),
    (0x330, 0x66, Pairs),
    (0x3B0, 0x68, Pairs),
    (0x380, 0x6E, Byte),
    (0x470, 0x6A, Pairs),
    (0x4F0, 0x6C, Pairs),
    (0x220, 0x62, Pairs),
];

/// The settings of the shape particles are drawn as, by which of seven it is (0x1D510's table),
/// and how many corners each has, their bytes and whether they are drawn at all.
fn shape(ls: &mut Ls, f: Fpu, emitter: u32, to: u32, kind: u32) -> bool {
    let from = ls.w(emitter.wrapping_add(0x140)).wrapping_add(0x90);
    let (size, corners, bytes, drawn) = match kind {
        0 => (0, 0, 0, 0),
        1 => (0x30, 6, 48, !0),
        2 => (0x90, 0, 0, !0),
        3 => (0x60, 4, 32, !0),
        4 => (0x80, 16, 128, !0),
        5 => (0x60, 0, 0, 0),
        6 => (0x120, 6, 48, !0),
        _ => return false,
    };
    let at = if size == 0 { [0; 4] } else { take(ls, size) };
    for (by, x) in [
        (0x680, at),
        (0x690, [corners; 4]),
        (0x6A0, [bytes; 4]),
        (0x6B0, [drawn; 4]),
    ] {
        set(ls, to.wrapping_add(by), x);
    }
    let at = at[0];
    let rows: &[Field] = match kind {
        1 => &[
            (0, 8, Unsigned(6)),
            (0x10, 10, Unsigned(6)),
            (0x20, 12, Signed(10)),
        ],
        2 => &[
            (0x30, 14, Unsigned(16)),
            (0, 8, Unsigned(6)),
            (0x10, 10, Unsigned(8)),
            (0x20, 12, Unsigned(8)),
            (0x60, 0x1C, Bytes),
            (0x50, 0x1A, Unsigned(10)),
            (0x40, 0x18, Signed(10)),
        ],
        3 => &[
            (0x10, 10, Signed(10)),
            (0, 8, Signed(10)),
            (0x20, 0x10, Unsigned(16)),
            (0x30, 0x12, Unsigned(16)),
            (0x40, 0x14, Unsigned(16)),
            (0x50, 0x16, Unsigned(16)),
        ],
        4 => &[
            (0, 8, Signed(10)),
            (0x20, 10, Signed(10)),
            (0x30, 12, Signed(10)),
            (0x10, 14, Signed(10)),
            (0x40, 0x10, Unsigned(16)),
            (0x50, 0x12, Unsigned(16)),
            (0x60, 0x14, Unsigned(16)),
            (0x70, 0x16, Unsigned(16)),
        ],
        5 => &[(0x30, 15, Bytes), (0, 14, Bytes), (0x50, 0x1F, Byte)],
        6 => &[
            (0xB0, 0x1E, Unsigned(16)),
            (0xA0, 0x1C, Unsigned(16)),
            (0x60, 0x18, Unsigned(16)),
            (0x70, 0x1A, Unsigned(16)),
            (0x20, 0x16, Signed(10)),
            (0, 0x14, Signed(10)),
            (0xD0, 0x16, Unsigned(14)),
            (0x30, 0x23, Bytes),
            (0x110, 0x22, Bytes),
            (0xE0, 0x20, Small),
            (0xF0, 0x21, Small),
            (0xC0, 0x24, Unsigned(8)),
            (0x10, 0x28, Unsigned(8)),
        ],
        _ => &[],
    };
    fields(ls, at, from, [0; 4], rows);
    let small = |ls: &Ls, by: u32| byte(ls, from.wrapping_add(by));
    let wide = |ls: &Ls, by: [u32; 4]| by.map(|by| from_half(half(ls, from.wrapping_add(by))));
    match kind {
        2 => {
            // One strip a particle, of so many pieces.
            let pieces = small(ls, 0x1C) * 6;
            let switches = ls.q(emitter).0;
            let unless = |bit: u32| switches.map(|x| if x & bit == 0 { ONE } else { 0 });
            set(ls, to.wrapping_add(0x690), [pieces; 4]);
            set(ls, to.wrapping_add(0x6A0), [pieces * 8; 4]);
            set(ls, at.wrapping_add(0x70), unless(0x40_0000));
            set(ls, at.wrapping_add(0x80), unless(0x20_0000));
        }
        5 => {
            let first = four(
                ls,
                [8, 10, 12, 0].map(|a| if a == 0 { 0 } else { from.wrapping_add(a) }),
                |x| unsigned(x, 15),
            );
            let [ax, ay, az, _] = wide(ls, [0x10, 0x12, 0x14, 0x16]);
            let [bx, by, bz, _] = wide(ls, [0x18, 0x1A, 0x1C, 0x1E]);
            let more = |a: u32, b: u32| if float::fcgt(a, b) == 0 { b } else { a };
            set(ls, at.wrapping_add(0x10), first);
            set(ls, at.wrapping_add(0x20), [ax, ay, az, 0]);
            set(ls, at.wrapping_add(0x40), [bx, by, bz, 0]);
            set(ls, to.wrapping_add(0x6D0), [bx, by, bz, 0]);
            set(ls, to.wrapping_add(0x6C0), [more(more(ax, ay), az); 4]);
        }
        6 => {
            let sides = |by: u32| [0, 1, 2, 3].map(|i| unsigned(small(ls, by + i), 8));
            let (a, b) = (sides(12), sides(8));
            let [x, y, _, _] = wide(ls, [0x10, 0x12, 0x14, 0x16]);
            let between = zip(
                ls.q(at.wrapping_add(0xF0)).0,
                ls.q(at.wrapping_add(0xE0)).0,
                |a, b| f.fs(a, b),
            );
            set(ls, at.wrapping_add(0x80), a);
            set(ls, at.wrapping_add(0x40), b);
            set(ls, at.wrapping_add(0x90), [y; 4]);
            set(ls, at.wrapping_add(0x50), [x; 4]);
            set(ls, at.wrapping_add(0x100), between);
        }
        _ => {}
    }
    true
}
