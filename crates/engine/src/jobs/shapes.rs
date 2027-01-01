//! Shapes a model blends into, such as a face's expressions, and textures that slide over a model
//! (SPU job GUID 4346CE02, job_BAEB80), the whole job: its main function at local store 0x1DC8.
//!
//! r3 and r4 are how many models with moving textures there are and their list (80 bytes each), r5
//! a word to clear once they're done. r6 and r7 are the same for models with shapes (32 bytes
//! each), r8 a word to clear at the end.
//!
//! A model with shapes has an animation: a frame is up to 16 shapes' numbers and how much of each.
//! Two frames are mixed, and every shape with a part in it moves the vertices it knows from where
//! the model has them. The model's vertices are put back first when no shape has a part.

use std::sync::atomic::{Ordering, fence};

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::fields::{LockMfc, byte, from_int, half, set_half, to_int};
use super::lanes::{Lanes, ONE, SIGN, ld, load, map3, put, st};
use super::particles::parent::inverse_length;
use super::simd::{self, V, map, wide};
use super::spu_ops::{Loose, Regs, W, shufb_v};

/// Where the job's working memory starts, a little after its image.
const HEAP: u32 = 0x4F00;
const DEAD: u32 = 0x4EF0;
/// How the vertices with texture coordinates are laid out: 96 bytes a kind.
const LAYOUTS: u32 = 0x4D40;
const MODEL: u32 = 80;
const SHAPED: u32 = 32;
/// The most vertices with moving textures at a time, and with shapes.
const TEXTURED: u32 = 584;
const SOME: u32 = 256;
const GETL: u32 = 0x44;
/// A shape's part up to this is none.
const LITTLE: u32 = 0x3A83_126E;

/// The part of local store the job leaves different from the lifted code: what it works in and its
/// stack. Nothing reads them once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    DEAD..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is above what the job works in.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= 0x3_4000 && r1 < 0x3_FFE0
}

/// Whether a model with moving textures, read by `word`, has code of its own.
pub fn has_code(models: u32, list: u32, word: impl Fn(u32) -> u32) -> bool {
    (0..models).any(|i| word(list.wrapping_add(MODEL * i)) >> 16 & 5 == 5)
}

const fn up(x: u32, to: u32) -> u32 {
    x.wrapping_add(to - 1) & !(to - 1)
}

fn q(ls: &Ls, at: u32) -> W {
    ls.q(at).0
}

fn store(ls: &mut Ls, at: u32, x: W) {
    ls.set_q(at, Q(x));
}

/// Each signed word as a part of 1, for words with at most 24 bits that count: those are exact in
/// any float mode.
#[inline(always)]
fn parts_of(x: V) -> V {
    simd::fmul(simd::from_i32(x), simd::dup(0x3000_0000))
}

/// `to_int(x, 31)` of each word: parts of 1 as signed words, those from 1 up at the end.
#[inline(always)]
fn of_parts(x: V) -> V {
    let past = simd::gt_u(simd::shl::<1>(x), simd::dup(0x7EFF_FFFF));
    let end = simd::add(simd::dup(0x7FFF_FFFF), simd::shr::<31>(x));
    let within = simd::to_i32(simd::fmul(x, simd::dup(0x4F00_0000)));
    simd::sel(past, end, within)
}

/// A quadword's two sides, each half in a word's high half.
#[inline(always)]
fn halves_v(x: V) -> [V; 2] {
    map!(
        [
            [0x0302_FFFF, 0x0100_FFFF, 0x0706_FFFF, 0x0504_FFFF],
            [0x0B0A_FFFF, 0x0908_FFFF, 0x0F0E_FFFF, 0x0D0C_FFFF],
        ],
        |i| simd::lookup(x, x, simd::index(simd::v(i)))
    )
}

fn wait(mfc: &mut dyn LockMfc, tag: u32) {
    mfc.wait_all(1 << tag);
}

// Moving textures.

/// Four half floats, high in their words, as floats.
#[inline(always)]
fn widen(x: V) -> V {
    let none = simd::eq(simd::and(x, simd::dup(0x7C00_0000)), simd::dup(0));
    let size = simd::and(simd::shr::<3>(x), simd::dup(0x0FFF_FFFF));
    let size = simd::add(size, simd::andn(simd::dup(0x3800_0000), none));
    simd::or(size, simd::and(x, simd::dup(SIGN)))
}

/// Floats as half floats, low in their words, too small ones as 0.
#[inline(always)]
fn narrow(x: V) -> V {
    let size = simd::and(x, simd::dup(!SIGN));
    let some = simd::gt_u(size, simd::dup(0x37FF_FFFF));
    let size = simd::shr::<13>(simd::sub(size, simd::dup(0x3800_0000)));
    let sign = simd::and(simd::shr::<16>(x), simd::dup(0x8000));
    simd::and(some, simd::or(sign, simd::and(size, simd::dup(0x7FFF))))
}

/// Texture coordinates turned, scaled and moved.
#[inline(always)]
fn moved<L: Lanes>(o: &mut L, [u, v]: [L::V; 2], [a, b]: [W; 2]) -> [L::V; 2] {
    map!([[a[0], b[0], a[3]], [a[1], b[1], b[3]]], |[x, y, to]| {
        let r = o.fma(u, L::dup(x), L::dup(to));
        o.fma(v, L::dup(y), r)
    })
}

#[cold]
#[inline(never)]
fn moved_exactly(mut f: Fpu, uv: [W; 2], by: [W; 2]) -> [W; 2] {
    moved(&mut f, uv, by)
}

/// Moves the coordinates of `count` vertices, half floats at `uv`, and puts them where `places`
/// says in every four vertices from `to` on, `four` bytes, each shuffled in by its `into`.
fn move_all(
    ls: &mut Ls,
    f: Fpu,
    count: u32,
    [uv, to, four]: [u32; 3],
    (places, into): (W, [W; 4]),
    by: [W; 2],
) {
    // The low halves of eight words.
    const TOGETHER: W = [0x0100_0504, 0x0908_0D0C, 0x1110_1514, 0x1918_1D1C];
    let p = ls.as_ptr().cast_mut();
    let fast = simd::truncates();
    wide!({
        let into = map!(into, |x| simd::v(x));
        for i in 0..count.div_ceil(4) {
            let from = map!(halves_v(load(p, uv + 16 * i)), |x| widen(x));
            let mut o = Loose::new();
            let mut new = moved(&mut o, from, by);
            if !(fast && o.in_range()) {
                let from = map!(from, |x| simd::w(x));
                new = map!(moved_exactly(f, from, by), |x| simd::v(x));
            }
            let [u, v] = map!(new, |x| narrow(x));
            let new = simd::lookup(u, v, simd::index(simd::v(TOGETHER)));
            let at = map!(places, |place| to + four * i + place);
            let was = map!(at, |at| load(p, at));
            for k in 0..4 {
                put(p, at[k], shufb_v(was[k], new, into[k]));
            }
        }
    });
}

/// One model with moving textures (0x3C68), three buffers taking turns: one coming in, one worked
/// on, one going out.
fn textures(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, at: u32) {
    let kind = half(ls, at);
    if kind & 1 == 0 {
        return;
    }
    let layout = LAYOUTS + 96 * (kind >> 12);
    let [stride, four] = [0, 4].map(|k| ls.w(layout + k));
    let places = q(ls, layout + 16);
    let into = [32, 48, 64, 80].map(|k| q(ls, layout + k));
    let by = [q(ls, at + 0x30), q(ls, at + 0x40)];

    let mut left = half(ls, at + 2);
    let mut from = ls.w(at + 8);
    let mut to = from;
    let mut from_uv = ls.w(at + 12);
    let [mut done, mut here, mut next] = [0xE300, 0x6200, 0xA280];
    let [mut uv, mut next_uv] = [0x1_2D00, 0x1_2380];
    // The one worked on, and how much goes out.
    let (mut count, mut out) = (0u32, 0);
    loop {
        mfc.dma(ls, done, to, out, 1, cmd::PUT);
        let coming = left.min(TEXTURED);
        let (size, size_uv) = (up(stride * coming, 16), up(4 * coming, 16));
        mfc.dma(ls, next, from, size, 1, cmd::GET);
        mfc.dma(ls, next_uv, from_uv, size_uv, 1, cmd::GET);
        move_all(ls, f, count, [uv, here, four], (places, into), by);
        wait(mfc, 1);
        let ready = up(stride * count, 16);
        if coming + ready == 0 {
            wait(mfc, 1);
            return;
        }
        to = to.wrapping_add(out);
        out = ready;
        from = from.wrapping_add(size);
        from_uv = from_uv.wrapping_add(size_uv);
        left -= coming;
        count = coming;
        [done, here, next] = [here, next, done];
        [uv, next_uv] = [next_uv, uv];
    }
}

// Shapes.

/// Where the model's animation is in main memory and how far it has got: from the first chunk of
/// the model's file that says (0x2088).
fn animation(ls: &Ls, file: u32) -> [u32; 2] {
    let size = ls.w(file + 8);
    let mut at = 64;
    while at < size {
        let chunk = file + at;
        at += match half(ls, chunk) {
            0 if half(ls, chunk + 14) & 1 != 0 => {
                return [ls.w(chunk + 8), ls.w(chunk + 4)];
            }
            0 | 3 => 16,
            1 => 32,
            2 | 4 => 64,
            _ => break,
        };
    }
    [0; 2]
}

/// The shapes with a part in the model now, and how much (0x21A8). `at` has two frames.
fn parts(ls: &mut Ls, f: Fpu, at: u32, between: u32, flags: u32) -> Vec<(u32, u32)> {
    if flags & 0x10 != 0 {
        // Four shapes a frame.
        for (from, to) in [(16, 48), (0, 0)] {
            let [names, a, b, _] = q(ls, at + from);
            store(ls, at + to + 16, [a, b, 0, 0]);
            store(ls, at + to, [names, !0, !0, !0]);
        }
        for k in [0x20, 0x50] {
            store(ls, at + k, [0; 4]);
        }
    } else if flags & 0x20 != 0 {
        // Eight.
        let next = [0x20, 0x30].map(|k| q(ls, at + k));
        store(ls, at + 0x30, next[0]);
        store(ls, at + 0x40, next[1]);
        store(ls, at + 0x20, [0; 4]);
        store(ls, at + 0x50, [0; 4]);
    }
    // The shapes either frame has some of, a bit each: the others have no part.
    let mut some = [0u64; 4];
    let [now, then] = [0, 48].map(|k| {
        let mut all = [0; 256];
        for i in 0..16 {
            let amount = ls.h(at + k + 16 + 2 * i) as i16 as i32 as u32;
            let name = byte(ls, at + k + i) as usize;
            all[name] = f.fm(from_int(amount), 0x3880_0000);
            some[name / 64] |= u64::from(amount != 0) << (name % 64);
        }
        all
    });
    let mut parts = Vec::with_capacity(32);
    for (first, mut some) in (0..).step_by(64).zip(some) {
        while some != 0 {
            let i = first + some.trailing_zeros();
            some &= some - 1;
            let [a, b] = [now[i as usize], then[i as usize]];
            let x = f.fma(f.fs(b, a), between, a);
            if x & 0x7FFF_FFFF > LITTLE {
                parts.push((i, x));
            }
        }
    }
    parts
}

/// A mesh's vertices that shapes move.
#[derive(Clone, Copy)]
struct Mesh {
    /// Bytes a vertex: 28 with a second pair of coordinates, else 20.
    stride: u32,
    count: u32,
    /// Where the model has them: places, then normals, then tangents.
    rest: u32,
    vertices: u32,
}

impl Mesh {
    /// The 16 bytes at `at`.
    fn read(ls: &Ls, at: u32) -> Self {
        Self {
            stride: if half(ls, at) & 0x80 == 0 { 20 } else { 28 },
            count: half(ls, at + 4),
            rest: ls.w(at + 8),
            vertices: ls.w(at + 12),
        }
    }

    /// Where its places, normals and tangents are.
    fn parts(&self) -> [u32; 3] {
        let normals = self.rest.wrapping_add(up(6 * self.count, 16));
        [
            self.rest,
            normals,
            normals.wrapping_add(up(4 * self.count, 16)),
        ]
    }
}

/// Gets `count` vertices of `mesh` from `done` on and what the model has for them.
fn get(ls: &mut Ls, mfc: &mut dyn LockMfc, tag: u32, to: [u32; 4], from: [u32; 4], size: [u32; 4]) {
    for ((to, from), size) in to.into_iter().zip(from).zip(size) {
        mfc.dma(ls, to, from, size, tag, cmd::GET);
    }
}

/// Puts back the vertices of the meshes the shapes in `list` know (0x2420).
fn put_back(ls: &mut Ls, mfc: &mut dyn LockMfc, list: u32, shapes: u32, heap: u32) {
    let table = up(heap, 128);
    let mut order = Vec::new();
    for i in 0..shapes {
        let [count, first] = [0, 4].map(|k| ls.w(list + 16 * i + k));
        for k in 0..count {
            let from = list.wrapping_add(first).wrapping_add(16 * k);
            let name = half(ls, from + 2);
            let at = table + 16 * name;
            let was = ls.w(at) & 0xFFFF;
            ls.set_w(at, half(ls, from) << 16 | was);
            set_half(ls, at + 4, half(ls, from + 4));
            ls.set_w(at + 8, ls.w(from + 8));
            ls.set_w(at + 12, ls.w(from + 12));
            if !order.contains(&name) {
                order.push(name);
            }
        }
    }
    let vertices = table + 4096;
    let places = vertices + 7168;
    let normals = places + 1536;
    let tangents = normals + 1024;
    for name in order {
        let mesh = Mesh::read(ls, table + 16 * name);
        let [a, b, c] = mesh.parts();
        let mut from = [mesh.vertices, a, b, c];
        let mut left = mesh.count;
        while left != 0 {
            let count = left.min(SOME);
            let size = [mesh.stride, 6, 4, 4].map(|n| up(n * count, 16));
            get(
                ls,
                mfc,
                0,
                [vertices, places, normals, tangents],
                from,
                size,
            );
            wait(mfc, 0);
            as_the_model(
                ls,
                mesh.stride,
                up(count, 8),
                vertices,
                [places, normals, tangents],
            );
            mfc.dma(ls, vertices, from[0], size[0], 0, cmd::PUT);
            wait(mfc, 0);
            left -= count;
            for (from, size) in from.iter_mut().zip(size) {
                *from = from.wrapping_add(size);
            }
        }
    }
}

/// How a quadword of eight vertices is put back: shuffles, each of what's there so far with another
/// quadword, then the mask of what stays. The quadwords are three of places (0 to 2), two of
/// normals (3 and 4) and two of tangents (5 and 6). The number before the
/// shuffles is what they start with; shuffles and masks are where the job's image has them.
type Back = (usize, &'static [(usize, u32)], u32);

/// Vertices of 20 bytes (0x1850). It clears the halfword after a place in some of them.
const BACK_20: [Back; 10] = [
    (0, &[(3, 0x4850)], 0x4930),
    (5, &[(0, 0x4830)], 0x4940),
    (3, &[(5, 0x4800), (0, 0x4870), (1, 0x48E0)], 0x4950),
    (3, &[(5, 0x4770), (1, 0x48D0)], 0x4730),
    (1, &[(3, 0x47F0), (5, 0x48A0)], 0x4910),
    (1, &[(4, 0x47E0)], 0x4930),
    (6, &[(1, 0x4820), (2, 0x4860)], 0x4940),
    (4, &[(6, 0x4800), (2, 0x4880)], 0x4950),
    (4, &[(6, 0x4770), (2, 0x48B0)], 0x4730),
    (2, &[(4, 0x4790), (6, 0x48A0)], 0x4740),
];

/// Vertices of 28 bytes (0x19C0). The first one's tangent is the fifth's normal, as in the job.
const BACK_28: [Back; 14] = [
    (0, &[(0, 0x4840)], 0x4920),
    (3, &[(4, 0x4780), (0, 0x48C0)], 0x4730),
    (0, &[(0, 0x47A0)], 0x4900),
    (3, &[(5, 0x4800), (0, 0x4870), (1, 0x48E0)], 0x4950),
    (3, &[(3, 0x4750)], 0x4710),
    (5, &[(1, 0x47C0)], 0x4940),
    (3, &[(5, 0x4760)], 0x4720),
    (1, &[(1, 0x47D0)], 0x4920),
    (4, &[(6, 0x4780), (1, 0x4890), (2, 0x48F0)], 0x4730),
    (2, &[(2, 0x4810)], 0x4900),
    (4, &[(6, 0x4800), (2, 0x4880)], 0x4950),
    (4, &[(4, 0x4750)], 0x4710),
    (6, &[(2, 0x47B0)], 0x4940),
    (4, &[(6, 0x4760)], 0x4720),
];

/// Writes places, normals and tangents into vertices, eight at a time.
fn as_the_model(
    ls: &mut Ls,
    stride: u32,
    count: u32,
    to: u32,
    [places, normals, tangents]: [u32; 3],
) {
    let back: &[Back] = if stride == 20 { &BACK_20 } else { &BACK_28 };
    let ls = ls.as_ptr().cast_mut();
    wide!(for i in 0..count / 8 {
        let [p, n, t] = [places + 48 * i, normals + 32 * i, tangents + 32 * i];
        let from = map!([p, p + 16, p + 32, n, n + 16, t, t + 16], |at| load(ls, at));
        for (k, (first, shuffles, stays)) in (0..).zip(back) {
            let mut new = from[*first];
            for (with, how) in *shuffles {
                new = shufb_v(new, from[*with], load(ls, *how));
            }
            let at = to + 8 * stride * i + 16 * k;
            put(ls, at, simd::sel(load(ls, *stays), load(ls, at), new));
        }
    });
}

/// Packed places as floats (0x1C8), 24 of them.
fn unpack_places(ls: &mut Ls, to: u32, from: u32, count: u32) {
    let p = ls.as_ptr().cast_mut();
    wide!(for i in 0..count.div_ceil(8) * 3 {
        let [a, b] = halves_v(load(p, from + 16 * i));
        put(p, to + 32 * i, parts_of(a));
        put(p, to + 32 * i + 16, parts_of(b));
    });
}

/// Packed directions as floats, x, y and z of four in turn (0x3C0).
fn unpack_ways(ls: &mut Ls, to: u32, from: u32, count: u32) {
    let p = ls.as_ptr().cast_mut();
    wide!(for i in 0..count.div_ceil(4) {
        let x = load(p, from + 16 * i);
        let to = to + 48 * i;
        let y = simd::and(simd::shl::<10>(x), simd::dup(0xFFE0_0000));
        put(p, to, parts_of(simd::shl::<21>(x)));
        put(p, to + 16, parts_of(y));
        put(p, to + 32, parts_of(simd::and(x, simd::dup(0xFFC0_0000))));
    });
}

/// Adds `by` times `x` to the `N` quadwords from `at` on, for code inside [`wide!`]. `fast` is
/// [`simd::truncates`].
#[inline(always)]
fn add_to<const N: usize>(p: *mut u8, f: Fpu, fast: bool, at: u32, x: [V; N], by: u32) {
    let mut o = Loose::new();
    let mut new = x;
    for k in 0..N {
        new[k] = o.fma(x[k], simd::dup(by), load(p, at + 16 * k as u32));
    }
    if fast && o.in_range() {
        for (k, x) in (0..).zip(new) {
            put(p, at + 16 * k, simd::flush(x));
        }
    } else {
        add_exactly(p, f, at, &map!(x, |x| simd::w(x)), by);
    }
}

#[cold]
#[inline(never)]
fn add_exactly(p: *mut u8, mut f: Fpu, at: u32, x: &[W], by: u32) {
    for (k, x) in (0..).zip(x) {
        let at = at + 16 * k;
        st(p, at, Lanes::fma(&mut f, *x, [by; 4], ld(p, at)));
    }
}

/// Adds a shape's signed bytes, 48 at a time (0x5B8).
fn add_bytes(ls: &mut Ls, f: Fpu, to: u32, from: u32, count: u32, by: u32) {
    // A word's bytes, each at the top of a word.
    const APART: W = [0x03FF_FFFF, 0x02FF_FFFF, 0x01FF_FFFF, 0x00FF_FFFF];
    let p = ls.as_ptr().cast_mut();
    let fast = simd::truncates();
    wide!(for i in 0..count.div_ceil(16) * 3 {
        let x = load(p, from + 16 * i);
        let x = map!([0, 0x0400_0000, 0x0800_0000, 0x0C00_0000], |word| {
            let i = simd::add(simd::v(APART), simd::dup(word));
            parts_of(simd::lookup(x, x, simd::index(i)))
        });
        add_to(p, f, fast, to + 64 * i, x, by);
    });
}

/// Adds a shape's signed halfwords, 24 at a time (0x4B8).
fn add_halves(ls: &mut Ls, f: Fpu, to: u32, from: u32, count: u32, by: u32) {
    let p = ls.as_ptr().cast_mut();
    let fast = simd::truncates();
    wide!(for i in 0..count.div_ceil(8) * 3 {
        let [a, b] = halves_v(load(p, from + 16 * i));
        add_to(p, f, fast, to + 32 * i, [parts_of(a), parts_of(b)], by);
    });
}

/// The directions in `v` made one long.
#[cfg_attr(target_arch = "x86_64", inline(always))]
fn one_long<L: Lanes>(o: &mut L, v: [L::V; 3]) -> [L::V; 3] {
    let s = o.fm(v[0], v[0]);
    let s = o.fma(v[1], v[1], s);
    let s = o.fma(v[2], v[2], s);
    let over = inverse_length(o, s);
    map3(v, |x| o.fm(x, over))
}

/// Directions made one long, scaled to the sizes [`pack`] packs.
#[inline(always)]
fn ways<L: Lanes>(o: &mut L, normal: [L::V; 3], t: [L::V; 3]) -> [[L::V; 3]; 2] {
    let n = one_long(o, normal);
    // The tangent without what it has along the normal.
    let d = o.fm(t[0], n[0]);
    let d = o.fma(t[1], n[1], d);
    let d = o.fma(t[2], n[2], d);
    let x = o.fnms(d, n[0], t[0]);
    let y = o.fnms(d, n[1], t[1]);
    let z = o.fnms(d, n[2], t[2]);
    let t = one_long(o, [x, y, z]);
    map!([n, t], |[x, y, z]| {
        let (by, less) = (L::dup(0x3F7F_E000), L::dup(0xBA00_0000));
        let x = o.fma(x, by, less);
        let y = o.fma(y, by, less);
        [x, y, o.fma(z, L::dup(0x3F7F_C000), L::dup(0xBA80_0000))]
    })
}

#[cold]
#[inline(never)]
fn ways_exactly(mut f: Fpu, n: [W; 3], t: [W; 3]) -> [[W; 3]; 2] {
    ways(&mut f, n, t)
}

/// The moved vertices, packed and written into the mesh's (0xB18, then 0xFA8 or 0x1090).
fn pack(ls: &mut Ls, f: Fpu, stride: u32, count: u32, to: u32, from: [u32; 3]) {
    let p = ls.as_ptr().cast_mut();
    let fast = simd::truncates();
    wide!(for i in 0..count.div_ceil(4) {
        let [places, n, t] = map!(from, |from| {
            map!([0, 16, 32], |k| load(p, from + 48 * i + k))
        });
        let mut o = Loose::new();
        let mut new = ways(&mut o, n, t);
        if !(fast && o.in_range()) {
            let [n, t] = map!([n, t], |x| map!(x, |x| simd::w(x)));
            new = map!(ways_exactly(f, n, t), |x| map!(x, |x| simd::v(x)));
        }
        let [n, t] = map!(new, |x| {
            let [x, y, z] = map!(x, |x| of_parts(x));
            let y = simd::and(simd::shr::<10>(y), simd::dup(0x003F_F800));
            let z = simd::and(z, simd::dup(0xFFC0_0000));
            simd::w(simd::or(simd::or(simd::shr::<21>(x), y), z))
        });
        let places = map!(places, |x| simd::w(simd::shr::<16>(of_parts(x))));
        // SAFETY: the local store behind `p`, and no other reference to it is in use.
        let ls = &mut unsafe { Ls::from_ptr(p) };
        for (k, to) in (0..4).zip((to + 4 * stride * i..).step_by(stride as usize)) {
            let [x, y, z] = [0, 1, 2].map(|j| places[(3 * k + j) / 4][(3 * k + j) % 4]);
            ls.set_w(to, x << 16 | y);
            set_half(ls, to + 4, z);
            ls.set_w(to + stride - 8, n[k]);
            ls.set_w(to + stride - 4, t[k]);
        }
    });
}

/// One model with shapes (0x2A00).
fn shaped(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, at: u32, gather: u32) {
    let [kind, file_ea, list_ea, shapes_ea, file_size, list_size] =
        [0, 4, 8, 12, 16, 20].map(|k| ls.w(at + k));
    let list = up(HEAP + file_size, 128);
    mfc.dma(ls, HEAP, file_ea, file_size, 1, cmd::GET);
    mfc.dma(ls, list, list_ea, list_size, 1, cmd::GET);
    // The meshes the shapes move, 16 at most: what they are, what's to be added to each, the
    // number each name has here, how many are to be added.
    let meshes = list + 4096;
    let adds = meshes + 256;
    let numbers = adds + 8192;
    let counts = numbers + 128;
    let film = counts + 128;
    let frames = film + 128;
    let rest = frames + 96;
    for i in 0..4 {
        store(ls, numbers + 16 * i, [!0; 4]);
    }
    wait(mfc, 1);
    let [film_ea, time] = animation(ls, HEAP);
    mfc.dma(ls, film, film_ea, 64, 1, cmd::GET);
    for i in 0..4 {
        store(ls, counts + 16 * i, [0; 4]);
    }
    wait(mfc, 1);

    let flags = half(ls, film + 2);
    let last = half(ls, film + 6);
    let now = f.fm(ls.w(film + 24), time);
    let whole = if now as i32 >= 0 || now << 1 == 0 {
        to_int(now, 0)
    } else {
        to_int(f.fs(now, ONE), 0)
    } as i32;
    let frame = if flags & 1 != 0 {
        whole.checked_rem_euclid(last as i32).unwrap_or(0)
    } else {
        whole.max(0).min(last as i32 - 1)
    } as u32;
    let size = match flags & 0x30 {
        0 => 48,
        0x20 => 32,
        _ => 16,
    };
    let from = ls.w(film + 40).wrapping_add(size * frame);
    mfc.dma(ls, frames, from, 2 * size, 1, cmd::GET);
    wait(mfc, 1);
    let between = f.fs(now, from_int(whole as u32));
    let parts = parts(ls, f, frames, between, flags);
    if parts.is_empty() {
        let mut shapes = 0;
        let mut left = list_size as i32;
        while left > 0 {
            left -= 16 + 16 * ls.w(list + 16 * shapes) as i32;
            shapes += 1;
        }
        return put_back(ls, mfc, list, shapes, rest);
    }

    let shapes = up(rest, 128);
    let used = parts.len() as u32;
    for (i, (name, _)) in (0..).zip(&parts) {
        ls.set_w(gather + 8 * i, 16);
        ls.set_w(gather + 8 * i + 4, shapes_ea.wrapping_add(16 * name));
    }
    mfc.dma(ls, shapes, gather, 8 * used, 1, GETL);
    wait(mfc, 1);
    let mut known = 0;
    for (i, (_, amount)) in (0..).zip(&parts) {
        let [first, ea, scale, wide] = [0, 4, 8, 12].map(|k| ls.w(shapes + 16 * i + k));
        let entry = list.wrapping_add(16 * first);
        let entries = ls.w(entry + 4).wrapping_add(list);
        let mut ea = ea;
        for k in 0..ls.w(entry) {
            let from = entries.wrapping_add(16 * k);
            let name = numbers + 4 * half(ls, from + 2);
            let mut mesh = ls.w(name);
            if mesh == !0 {
                mesh = known;
                known += 1;
                ls.set_w(name, mesh);
                let count = half(ls, from + 4);
                ls.set_w(meshes + 16 * mesh, ls.w(from));
                ls.set_w(meshes + 16 * mesh + 4, count << 16 | count);
                ls.set_w(meshes + 16 * mesh + 8, ls.w(from + 8));
                ls.set_w(meshes + 16 * mesh + 12, ls.w(from + 12));
            }
            let before = ls.w(counts + 4 * mesh);
            ls.set_w(counts + 4 * mesh, before + 1);
            let count = half(ls, from + 4);
            let ways = ea.wrapping_add(up(width(ls, wide) * count, 16));
            let add = adds + 32 * (16 * mesh + before);
            store(ls, add, [ea, ways, 0, 0]);
            store(ls, add + 16, [*amount, scale, wide, 0]);
            ea = ways.wrapping_add(up(3 * up(count, 4), 16));
        }
    }

    let vertices = up(shapes + 16 * used, 128);
    let packed_places = vertices + 7168;
    let places = packed_places + 1536;
    let packed_normals = places + 4096;
    let normals = packed_normals + 1024;
    let packed_tangents = normals + 4096;
    let tangents = packed_tangents + 1024;
    let more = tangents + 4096;
    let more_ways = more + 1536;
    let packed = [packed_places, packed_normals, packed_tangents];
    for m in 0..known {
        let mesh = Mesh::read(ls, meshes + 16 * m);
        let [a, b, c] = mesh.parts();
        let mut from = [mesh.vertices, a, b, c];
        let mut left = mesh.count;
        while left != 0 {
            let count = left.min(SOME);
            let size = [mesh.stride, 6, 4, 4].map(|n| up(n * count, 16));
            let [a, b, c] = packed;
            get(ls, mfc, 1, [vertices, a, b, c], from, size);
            wait(mfc, 1);
            unpack_places(ls, places, packed_places, count);
            unpack_ways(ls, normals, packed_normals, count);
            unpack_ways(ls, tangents, packed_tangents, count);
            for k in 0..ls.w(counts + 4 * m) {
                let add = adds + 512 * m + 32 * k;
                let ([ea, ways, ..], [amount, scale, wide, _]) = (q(ls, add), q(ls, add + 16));
                let size = up(width(ls, wide) * count, 16);
                let size_ways = up(3 * up(count, 4), 16);
                mfc.dma(ls, more, ea, size, 1, cmd::GET);
                mfc.dma(ls, more_ways, ways, size_ways, 1, cmd::GET);
                wait(mfc, 1);
                let by = f.fm(amount, scale);
                if wide == 0 {
                    add_bytes(ls, f, places, more, count, by);
                } else {
                    add_halves(ls, f, places, more, count, by);
                }
                if kind & 4 == 0 {
                    add_bytes(ls, f, normals, more_ways, count, f.fm(amount, ONE));
                }
                ls.set_w(add, ea.wrapping_add(size));
                ls.set_w(add + 4, ways.wrapping_add(size_ways));
            }
            pack(
                ls,
                f,
                mesh.stride,
                count,
                vertices,
                [places, normals, tangents],
            );
            mfc.dma(ls, vertices, from[0], size[0], 1, cmd::PUT);
            wait(mfc, 1);
            left -= count;
            for (from, size) in from.iter_mut().zip(size) {
                *from = from.wrapping_add(size);
            }
        }
    }
}

/// Bytes a vertex in a shape: three signed bytes or halfwords.
fn width(ls: &Ls, wide: u32) -> u32 {
    ls.w(0x4C30 + (wide & 12))
}

/// The tables of the job's image that it reads, where they are in local store.
pub const TABLES: std::ops::Range<u32> = 0x4700..0x4EE0;

/// The job as its main function is called: with registers.
pub fn run(ls: &mut Ls, gpr: &mut Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    let args = [3, 4, 5, 6, 7, 8].map(|r| gpr[r][0]);
    work(ls, mfc, f, gpr[1][0], args);
    gpr[3] = gpr[8].map(|x| x.wrapping_add(4));
}

/// The job: `models` with moving textures in a list, a word to clear when they are done, then the
/// same for blended shapes. It needs its [`TABLES`] in local store, and works below `sp`.
pub fn work(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    sp: u32,
    [models, list, done, shapes, shape_list, all_done]: [u32; 6],
) {
    let stack = sp - 640;
    let zero = stack + 0x190;
    ls.set_w(zero, 0);
    let at = up(stack + 32, 128);
    for i in 0..models {
        mfc.dma(ls, at, list.wrapping_add(MODEL * i), MODEL, 1, cmd::GET);
        wait(mfc, 1);
        textures(ls, mfc, f, at);
    }
    fence(Ordering::SeqCst);
    mfc.dma(ls, zero, done, 4, 1, cmd::PUT);
    let at = up(stack + 240, 128);
    let gather = up(stack - 1184 + 32, 128);
    for i in 0..shapes {
        mfc.dma(
            ls,
            at,
            shape_list.wrapping_add(SHAPED * i),
            SHAPED,
            1,
            cmd::GET,
        );
        wait(mfc, 1);
        shaped(ls, mfc, f, at, gather);
    }
    fence(Ordering::SeqCst);
    mfc.dma(ls, zero, all_done, 4, 1, cmd::PUT);
    wait(mfc, 1);
}

#[cfg(test)]
mod tests {
    use super::super::particles::parent::lower;
    use super::super::simd::{v, w};
    use super::*;

    /// A signed word as a part of 1, as the SPU code converts it.
    fn part(x: u32) -> u32 {
        lower(from_int(x), 31)
    }

    /// [`widen`] a word at a time.
    fn widened(x: W) -> W {
        x.map(|x| {
            let up = if x & 0x7C00_0000 == 0 { 0 } else { 0x3800_0000 };
            ((x as i32 >> 3) as u32 & 0x8FFF_FFFF).wrapping_add(up)
        })
    }

    /// [`narrow`] of a word.
    const fn narrowed(x: u32) -> u32 {
        let size = x >> 16 & 0x7FFF;
        if size < 0x3800 {
            return 0;
        }
        x >> 16 & 0x8000 | x >> 13 & 0x3FF | (size - 0x3800) << 3 & 0x7C00
    }

    /// [`halves_v`] a word at a time.
    fn halves([a, b, c, d]: W) -> [W; 2] {
        let two = |a: u32, b: u32| [a & 0xFFFF_0000, a << 16, b & 0xFFFF_0000, b << 16];
        [two(a, b), two(c, d)]
    }

    #[test]
    fn registers_give_what_the_words_do() {
        let mut x = 0x2545_F491u32;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        let ends = [0, 1 << 31, ONE, SIGN_ONE, 0x3F7F_FFFF, 0xBF7F_FFFF];
        let past = [0x7F80_0000, 0xFF80_0001, 0x7FFF_FFFF, !0, 1, 0x807F_FFFF];
        let ends = ends.into_iter().chain(past);
        for a in ends.chain((0..20_000).map(|_| next())) {
            // A word of any kind, one near 1, a halfword and a byte.
            let near = a & 0x81FF_FFFF | 0x3E00_0000;
            let q = [a, near, a << 16, a & 0xFF00_0000];
            wide!({
                assert_eq!(w(of_parts(v(q))), q.map(|x| to_int(x, 31)), "{q:X?}");
                assert_eq!(map!(halves_v(v(q)), |x| w(x)), halves(q), "{q:X?}");
                assert_eq!(w(narrow(v(q))), q.map(narrowed), "{q:X?}");
                let q = map!(q, |x| x & 0xFFFF_0000);
                assert_eq!(w(parts_of(v(q))), q.map(part), "{q:X?}");
                assert_eq!(w(widen(v(q))), widened(q), "{q:X?}");
            });
        }
    }

    const SIGN_ONE: u32 = ONE | 1 << 31;
}
