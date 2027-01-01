//! What's behind a batch of particles, for the ones that bend it: the part of the picture they
//! cover, copied into a smaller texture by the graphics chip, half as wide and as high.

use crate::jobs::simd::map;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::Ls;

use super::bounds::{PARTS, View, by};
use super::commands::{Commands, SHARED, header};
use super::parent::{inverse_length, mul4, sum, words};
use crate::jobs::fields::{from_int, from_uint, to_int, to_uint};
use crate::jobs::lanes::{Lanes, ONE, run};
use crate::jobs::spu_ops::W;

/// The texture of the whole picture.
const WHOLE: u32 = 0x2_1240;
/// In a view's part: its corners, whether it's been copied this frame, its texture, the texture's
/// size and pitch, and where on the picture it is, from 0 to 1.
const CORNERS: [u32; 2] = [0, 0x10];
const COPIED: u32 = 0x20;
const PART: u32 = 0x30;
const SIZE: u32 = 0x48;
const PITCH: u32 = 0x4C;
const WHERE: [u32; 4] = [0x50, 0x60, 0x70, 0x80];

/// In the shared data: the picture's texture, and the parts', as the chip's addresses with the
/// top bit set for main memory, and the picture's pitch; the picture's size, and its inverse.
const TO: u32 = 0x1750;
const FROM: u32 = 0x1754;
const FROM_PITCH: u32 = 0x1758;
const PICTURE_SIZE: [u32; 2] = [0x1784, 0x1788];
const PICTURE_INVERSE: [u32; 2] = [0x178C, 0x1790];

const CONSTANT: u32 = 0x1EFC;
const COPY_TO: u32 = 0x6188;
const COPY_FORMAT: u32 = 0x6300;
const COPY_OFFSET: u32 = 0x630C;
const SCALE_FROM: u32 = 0xC184;
const SCALE_SURFACE: u32 = 0xC198;
const SCALE_OUT: u32 = 0xC2FC;
const SCALE_IN: u32 = 0xC400;
/// The chip's own memory and main memory, as sources and targets of a copy.
const LOCAL: u32 = 0xFEED_0000;
const MAIN: u32 = 0xFEED_0001;
const SURFACE: u32 = 0x3133_71C3;
/// Four bytes a pixel, eight bits a colour.
const COLOURS: u32 = 10;

const HALF: u32 = 0x3F00_0000;
const MINUS_HALF: u32 = 0xBF00_0000;
/// Added to a number, leaves it whole in the low bits.
const TO_WHOLE: u32 = 0x4B40_0000;

/// A box's corners' signs, the ends of its edges, and how many of each.
const SIGNS: u32 = 0x1_DA10;
const EDGES: u32 = 0x1_D9B0;

/// A rectangle on the picture: left, top, right and bottom.
type Area = [u32; 4];

pub fn over(a: u32, b: u32) -> bool {
    float::fcgt(a, b) != 0
}

pub fn less(a: u32, b: u32) -> u32 {
    if over(a, b) { b } else { a }
}

pub fn more(a: u32, b: u32) -> u32 {
    if over(a, b) { a } else { b }
}

/// `a` over `b`.
pub fn part(f: Fpu, a: u32, b: u32) -> u32 {
    let near = float::fi(b, float::frest(b));
    let x = f.fm(a, near);
    f.fma(f.fnms(x, b, a), near, x)
}

/// The next whole number up.
pub fn up(x: u32) -> u32 {
    let whole = to_int(x, 0);
    whole.wrapping_add(u32::from(over(x, from_int(whole))))
}

/// The box's middle and half its size.
#[inline(always)]
fn middle<L: Lanes>(o: &mut L, [low, high]: [W; 2]) -> [W; 2] {
    let half = o.fs(L::v(high), L::v(low));
    let [x, y, z, _] = words::<L>(o.fm(half, L::dup(HALF)));
    let half = [x, y, z, 0];
    let [x, y, z, _] = words::<L>(o.fa(L::v(half), L::v(low)));
    [[x, y, z, ONE], half]
}

/// The eight corners of a box as the view has them.
#[inline(always)]
fn seen<L: Lanes>(o: &mut L, v: &View, [middle, half]: [W; 2], signs: [W; 8]) -> [W; 8] {
    let m = mul4(o, v.camera.map(L::v), v.screen.map(L::v));
    map!(signs, |s| {
        let at = o.fma(L::v(half), L::v(s), L::v(middle));
        let at = by(o, L::w(at), m);
        words::<L>(at)
    })
}

/// Where the line from `a` to `b` meets the near plane, `near` away.
#[inline(always)]
fn meets<L: Lanes>(o: &mut L, a: W, b: W, share: u32) -> W {
    let d = o.fs(L::v(b), L::v(a));
    words::<L>(o.fma(d, L::dup(share), L::v(a)))
}

/// The part of the screen a box covers, from -1 to 1: its least x and y, then its greatest; none
/// if it's behind the view (0xFBD0).
fn covered(ls: &Ls, f: Fpu, corners: [W; 2]) -> Option<[u32; 4]> {
    let v = View::now(ls);
    let signs = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| ls.q(SIGNS + 16 * i).0);
    let at = run!(f, |o| {
        let middle = middle(o, corners);
        seen(o, &v, middle, signs)
    });
    let shown = at.map(|p| over(p[3], v.near));
    let mut area = [ONE, ONE, ONE | 1 << 31, ONE | 1 << 31];
    let mut add = |[x, y, _, far]: W| {
        let near = part(f, ONE, far);
        let (x, y) = (f.fm(x, near), f.fm(y, near));
        area = [
            less(area[0], x),
            less(area[1], y),
            more(area[2], x),
            more(area[3], y),
        ];
    };
    for (p, _) in at.iter().zip(shown).filter(|x| x.1) {
        add(*p);
    }
    match shown.iter().filter(|x| **x).count() {
        0 => return None,
        8 => {}
        _ => {
            for i in 0..12 {
                let edge = |j: u32| ls.w(EDGES + 8 * i + 4 * j) as usize & 7;
                let (mut from, mut to) = (edge(0), edge(1));
                if shown[from] == shown[to] {
                    continue;
                }
                if !shown[from] {
                    (from, to) = (to, from);
                }
                let (from, to) = (at[from], at[to]);
                let share = part(f, f.fs(from[3], v.near), f.fs(from[3], to[3]));
                add(run!(f, |o| meets(o, from, to, share)));
            }
        }
    }
    (over(area[2], area[0]) && over(area[3], area[1])).then_some(area)
}

/// How far a box's middle is from the eye, less how far its corners are from its middle.
#[inline(always)]
fn distance<L: Lanes>(o: &mut L, corners: [W; 2], eye: W) -> u32 {
    let [middle, half] = middle(o, corners);
    let to = o.fs(L::v(middle), L::v(eye));
    let mut length = |v: L::V| {
        let square = o.fm(v, v);
        let square = sum(o, square);
        let near = inverse_length(o, square);
        let long = o.fm(near, square);
        L::sel(L::gt_spu(square, L::dup(0)), long, L::dup(0))
    };
    let own = length(L::v(half));
    let far = length(to);
    words::<L>(o.fs(far, own))[0]
}

/// What part of the picture to copy, and where that is from 0 to 1.
struct Cut {
    area: Area,
    share: [u32; 4],
}

/// The part of the picture behind the box, `strength` over its distance wider on each side; all
/// of the view's if the eye is in the box.
fn cut(ls: &Ls, f: Fpu, view: u32, corners: [W; 2], strength: u32) -> Option<Cut> {
    let shared = ls.w(SHARED);
    let its = |by: u32| ls.w(shared.wrapping_add(by));
    let own = shared
        .wrapping_add(view.wrapping_mul(176))
        .wrapping_add(0x480);
    // The view's own area: left and top, width and height.
    let q = ls.q(own.wrapping_add(0x80)).0;
    let [left, top, wide, high] = [q[2] >> 16, q[2] & 0xFFFF, q[3] >> 16, q[3] & 0xFFFF];
    let whole = [left, top, left + wide, top + high];

    let eye = ls.q(shared.wrapping_add(view << 8).wrapping_add(0x140)).0;
    let [low, high] = corners;
    if (0..3).all(|i| over(high[i], eye[i]) && over(eye[i], low[i])) {
        return Some(Cut {
            area: whole,
            share: [0, 0, ONE, ONE],
        });
    }
    let [x0, y0, x1, y1] = covered(ls, f, corners)?;
    let edges = ls.q(own.wrapping_add(0x90)).0;
    let size = ls.q(own.wrapping_add(0xA0)).0;
    // From -1 to 1, up, to the view's share of the picture, down.
    let onto = |from: u32, to: u32, by: u32, i: usize| {
        let (from, to) = (f.fma(from, by, HALF), f.fma(to, by, HALF));
        let low = f.fma(from, size[i], edges[i]);
        (low, f.fma(f.fs(to, from), size[i], low))
    };
    let (x0, x1) = onto(x0, x1, HALF, 0);
    let (y0, y1) = onto(y1, y0, MINUS_HALF, 1);
    if !(over(x1, edges[0]) && over(y1, edges[1]) && over(edges[2], x0) && over(edges[3], y0)) {
        return None;
    }
    let (x0, y0) = (more(x0, edges[0]), more(y0, edges[1]));
    let (x1, y1) = (less(x1, edges[2]), less(y1, edges[3]));
    if !(over(x1, x0) && over(y1, y0)) {
        return None;
    }

    let far = run!(f, |o| distance(o, corners, eye));
    let wider = part(f, strength, more(far, ONE));
    let sizes = PICTURE_SIZE.map(its);
    let down = |x: u32| f.fa(x, TO_WHOLE).wrapping_sub(TO_WHOLE);
    // To whole pixels, wider, inside the view, 32 columns and 2 rows at a time if there is room.
    let line = |low: u32, high: u32, i: usize| {
        let pixels = sizes[i];
        let (low, high) = (down(f.fm(low, pixels)), up(f.fm(high, pixels)));
        let by = up(f.fm(wider, pixels));
        // Without a sign: past the picture's left or top is past its right or bottom.
        let low = low.min(low.wrapping_sub(by)).max(whole[i]);
        let high = high.wrapping_add(by).min(whole[i + 2]);
        let rest = |n: u32| n.wrapping_neg() & [31, 1][i];
        let high = high
            .wrapping_add(rest(high.wrapping_sub(low)))
            .min(whole[i + 2]);
        let low = low.min(low.wrapping_sub(rest(high.wrapping_sub(low))));
        let share = |x: u32| {
            let x = f.fms(from_uint(x), its(PICTURE_INVERSE[i]), edges[i]);
            part(f, x, size[i])
        };
        ([low, high], [share(low), share(high)])
    };
    let ([x0, x1], [a, c]) = line(x0, x1, 0);
    let ([y0, y1], [b, d]) = line(y0, y1, 1);
    Some(Cut {
        area: [x0, y0, x1, y1],
        share: [a, b, c, d],
    })
}

/// The texture with what's behind the view's part, and, for the programs, where it is on the
/// picture; none if nothing of it is seen (0x11558). `whole` for the whole picture instead.
pub fn behind(c: &mut Commands, strength: u32, whole: bool) -> Option<u32> {
    let view = c.view();
    if whole {
        c.room(88);
        let at = c.ls.w(SHARED).wrapping_add(view.wrapping_mul(176));
        let share = c.ls.q(at.wrapping_add(0x480 + 0x90)).0;
        place(c, share);
        return Some(WHOLE);
    }
    let own = PARTS.wrapping_add(view.wrapping_mul(144));
    if c.ls.w(own.wrapping_add(COPIED)) != 0 {
        c.room(88);
        let share = WHERE.map(|by| c.ls.w(own.wrapping_add(by)));
        place(c, share);
        return Some(own.wrapping_add(PART));
    }
    let corners = CORNERS.map(|by| c.ls.q(own.wrapping_add(by)).0);
    if (0..3).any(|i| !over(corners[1][i], corners[0][i])) {
        return None;
    }
    c.room(192);
    let Cut { area, share } = cut(c.ls, c.fpu, view, corners, strength)?;
    let [left, top, right, bottom] = area;
    if right <= left || bottom <= top {
        return None;
    }
    let (wide, high) = (right - left, bottom - top);
    let (columns, rows) = (wide >> 1, high >> 1);
    if columns == 0 || rows == 0 {
        return None;
    }
    let pitch = columns << 2;
    c.ls.set_w(own.wrapping_add(SIZE), columns << 16 | rows);
    c.ls.set_w(own.wrapping_add(PITCH), pitch | 0x10_0000);

    let shared = c.ls.w(SHARED);
    let [to, from, from_pitch] = [TO, FROM, FROM_PITCH].map(|by| c.ls.w(shared.wrapping_add(by)));
    let memory = |at: u32| if at >> 31 == 0 { LOCAL } else { MAIN };
    let f = c.fpu;
    let step = |n: u32, by: u32| to_uint(part(f, from_uint(n), from_uint(by)), 20);
    let first = top
        .wrapping_mul(from_pitch)
        .wrapping_add(left << 2)
        .wrapping_add(from & 0x7FFF_FFFF);
    let size = rows << 16 | columns;
    c.add(&[header(COPY_TO, 1), memory(to)]);
    c.add(&[header(SCALE_FROM, 1), memory(from)]);
    c.add(&[header(SCALE_SURFACE, 1), SURFACE]);
    c.add(&[header(COPY_FORMAT, 2), COLOURS, pitch << 16 | pitch]);
    c.add(&[header(COPY_OFFSET, 1), to & 0x7FFF_FFFF]);
    // The colours as they are, copied over what's there, into all of the texture.
    c.add(&[header(SCALE_OUT, 9), 1, 3, 3, 0, size, 0, size]);
    c.add(&[step(wide, columns), step(high, rows)]);
    // The nearest pixel's middle.
    c.add(&[header(SCALE_IN, 4), high << 16 | wide]);
    c.add(&[from_pitch | 0x0102_0000, first, 0]);

    c.ls.set_w(own.wrapping_add(COPIED), !0);
    for (by, x) in WHERE.into_iter().zip(share) {
        c.ls.set_w(own.wrapping_add(by), x);
    }
    place(c, share);
    Some(own.wrapping_add(PART))
}

/// Tells the programs where on the picture the texture is, and one over its size.
fn place(c: &mut Commands, [x0, y0, x1, y1]: [u32; 4]) {
    let f = c.fpu;
    let [wide, high] = [(x0, x1), (y0, y1)].map(|(a, b)| part(f, ONE, f.fs(b, a)));
    c.add(&[header(CONSTANT, 5), 59, x0, y0, wide, high]);
}
