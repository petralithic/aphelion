//! Water caustics (SPU job GUID 43FB6402, job_BA7C00), the whole job: its main function at local
//! store 0x818.
//!
//! r3 is the context (128 bytes, to 0xD00: + 00 where the vertices go, + 04 how deep the light
//! falls, + 08 the brightness of a cell that keeps its size, + 0C the water's refractive index)
//! and r4 the water's slopes, 32 by 32 pairs of floats that wrap round. The slopes are doubled to
//! 64 by 64, light straight down is refracted through each one to where it lands, and a cell is as
//! bright as its light ends up close together. Out goes a 76 by 76 grid, the 64 with 6 more round
//! it, 6 bytes a vertex: x and y in 64ths, brightness in a byte and one byte left as it was.

use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, Mfc, cmd};

use super::fields::{pieces, set_half, to_int};
use super::lanes::{HALF, Lanes, ONE, SIGN, ld, run, st};
use super::spu_ops::{Regs, W};

const CONTEXT: u32 = 0xD00;
/// The slopes spread out to a quadword each, and later the cells' brightness.
const SMALL: u32 = 0xD80;
/// The slopes as they come in, then doubled (a quadword each), then where the light lands (two
/// floats each).
const LARGE: u32 = 0x4D80;
const OUT: u32 = 0x1_4D80;
const OUT_SIZE: u32 = 6 * 76 * 76;

const TWO: u32 = 0x4000_0000;
const FOUR: u32 = 0x4080_0000;
/// 64, the grid's size.
const SIZE: u32 = 0x4280_0000;
const QUARTER: u32 = 0x3E80_0000;
const C255: u32 = 0x437F_0000;

/// The main function's frame, and the one the vertices are put in.
const FRAMES: u32 = 80 + 96;

/// The part of local store the job leaves different from the lifted code: its own stack frames,
/// for the stack pointer it was called with. Nothing reads them once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    r1.wrapping_sub(FRAMES)..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is where the frames fit.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= OUT + OUT_SIZE + FRAMES && r1 < 0x3_FFE0
}

/// Four slopes in a row of the doubled grid's rows 2`r` and 2`r` + 1, from the slope at (`r`,
/// `c`) and its neighbours.
fn double(ls: &mut Ls, f: Fpu, r: u32, c: u32) {
    let at = |r: u32, c: u32| SMALL + 512 * (r % 32) + 16 * (c % 32);
    let store = ls.as_ptr().cast_mut();
    let [here, right, down, across] =
        [(r, c), (r, c + 1), (r + 1, c), (r + 1, c + 1)].map(|(r, c)| ld(store, at(r, c)));
    let out = run!(f, |o| double_by(o, [here, right, down, across], r & 1 != 0));
    let to = LARGE + 2048 * r + 32 * c;
    for (i, q) in out.into_iter().enumerate() {
        let i = i as u32;
        st(store, to + 1024 * (i >> 1) + 16 * (i & 1), q);
    }
}

#[inline(always)]
fn double_by<L: Lanes>(o: &mut L, q: [W; 4], odd: bool) -> [W; 4] {
    let [here, right, down, across] = q.map(L::v);
    let (row, column) = (o.fa(here, right), o.fa(here, down));
    // The truncated sums are taken by rows in even rows and by columns in odd ones.
    let middle = if odd {
        let other = o.fa(right, across);
        o.fa(column, other)
    } else {
        let other = o.fa(down, across);
        o.fa(row, other)
    };
    let twice = o.fm(here, L::dup(TWO));
    let middle = o.fm(middle, L::dup(HALF));
    [twice, row, column, middle].map(|x| L::w(L::flush(x)))
}

/// What refraction needs of the context, a word in every lane.
#[derive(Clone, Copy)]
struct Water {
    depth: u32,
    /// -1 / the refractive index, and its square.
    bend: u32,
    bend2: u32,
}

#[inline(always)]
fn water<L: Lanes>(o: &mut L, depth: u32, index: u32) -> Water {
    let index = L::dup(index);
    let minus = L::dup(ONE | SIGN);
    let near = L::recip(index);
    let quotient = o.fm(minus, near);
    let rest = o.fnms(quotient, index, minus);
    let bend = L::flush(o.fma(rest, near, quotient));
    let bend2 = L::flush(o.fm(bend, bend));
    Water {
        depth,
        bend: L::w(bend)[0],
        bend2: L::w(bend2)[0],
    }
}

/// Where the light through four slopes lands: x of each, then y.
#[inline(always)]
fn refract<L: Lanes>(o: &mut L, slopes: [W; 4], water: Water, x: W, y: u32) -> [W; 2] {
    let one = L::dup(ONE);
    let [sx, _, sy, _] = L::tr(slopes.map(L::v));
    let half = L::dup(HALF | SIGN);
    let (nx, ny) = (o.fm(sx, half), o.fm(sy, half));
    // The normal (nx, 1, ny), made a unit long by the estimate alone.
    let (xx, yy) = (o.fm(nx, nx), o.fm(ny, ny));
    let sum = o.fa(xx, one);
    let sum = o.fa(sum, yy);
    let short = L::rsqrt(sum);
    let (nx, up, ny) = (o.fm(nx, short), o.fm(one, short), o.fm(ny, short));

    let (bend, bend2) = (L::dup(water.bend), L::dup(water.bend2));
    let sin2 = o.fnms(up, up, one);
    let along = o.fm(bend, up);
    let cos2 = o.fnms(bend2, sin2, one);
    let near = L::rsqrt(cos2);
    let k = o.fma(cos2, near, along);
    let k = o.fm(k, L::dup(ONE | SIGN));
    let falls = o.fma(up, k, bend);
    let (dx, dy) = (o.fm(nx, k), o.fm(ny, k));
    let near = L::recip(falls);
    let t = o.fm(L::dup(water.depth), near);
    let x = o.fma(dx, t, L::v(x));
    let y = o.fma(dy, t, L::dup(y));
    [x, y].map(|v| L::w(L::flush(v)))
}

/// The brightness of four cells whose light lands at `corners`: the cell's own corner, the next
/// in the row, the one across and the one below, x and y of each.
#[inline(always)]
fn brightness<L: Lanes>(o: &mut L, corners: [[W; 2]; 4], past: [W; 2], full: u32) -> W {
    let [a, b, c, d] = corners.map(|c| c.map(L::v));
    // The grid goes on round the edge, 64 further.
    let (size, [past_x, past_y]) = (L::dup(SIZE), past.map(L::v));
    let mut on = |x, past| {
        let further = o.fa(x, size);
        L::sel(past, further, x)
    };
    let (bx, cx) = (on(b[0], past_x), on(c[0], past_x));
    let (cy, dy) = (on(c[1], past_y), on(d[1], past_y));

    let (ax, ay) = (o.fs(a[0], cx), o.fs(a[1], cy));
    let (bx, by) = (o.fs(bx, cx), o.fs(b[1], cy));
    let (dx, dy) = (o.fs(d[0], cx), o.fs(dy, cy));
    // The diagonal's length, with a step of Newton's method.
    let yy = o.fm(ay, ay);
    let len2 = o.fma(ax, ax, yy);
    let near = L::rsqrt(len2);
    let len = o.fm(near, len2);
    let rest = o.fnms(near, len, L::dup(ONE + 1));
    let half = o.fm(len, L::dup(HALF));
    let len = o.fma(rest, half, len);
    let near = L::recip(len);
    let mut unit = |x| {
        let q = o.fm(x, near);
        let rest = o.fnms(q, len, x);
        o.fma(rest, near, q)
    };
    let (ux, uy) = (unit(ax), unit(ay));
    // How far the other two corners are from it.
    let turned = L::xor(uy, L::dup(SIGN));
    let mut away = |x, y| {
        let part = o.fm(y, ux);
        let whole = o.fma(x, turned, part);
        L::and(whole, L::dup(!SIGN))
    };
    let (from_b, from_d) = (away(bx, by), away(dx, dy));
    let width = o.fa(from_d, from_b);
    let area = o.fm(len, width);
    let area = o.fm(area, L::dup(QUARTER));
    let near = L::recip(area);
    let full = L::dup(full);
    let q = o.fm(full, near);
    let rest = o.fnms(q, area, full);
    let lit = o.fma(rest, near, q);
    L::w(L::flush(lit))
}

/// Where a cell's light lands is at this address.
const fn landing(row: u32, column: u32) -> u32 {
    LARGE + 512 * (row & 63) + 8 * (column & 63)
}

/// A brightness of 255 times 1 or less as a byte.
fn in_a_byte(x: u32) -> u32 {
    match x {
        _ if x & SIGN != 0 => 0,
        C255.. => 255,
        _ => f32::from_bits(x) as u32,
    }
}

/// A row of the vertices, whose coordinates go on past the grid's edges.
fn vertices(ls: &mut Ls, f: Fpu, row: u32) {
    // 64 more or less for the 6 on either side.
    let past = |i: u32| match i {
        0..6 => SIZE | SIGN,
        6..70 => 0,
        _ => SIZE,
    };
    let (down, further_down) = ((row + 58) & 63, past(row));
    for four in (0..76).step_by(4) {
        let columns: [u32; 4] = std::array::from_fn(|i| four + i as u32);
        let at = columns.map(|c| landing(down, c + 58));
        let (x, y) = (at.map(|a| ls.w(a)), at.map(|a| ls.w(a + 4)));
        let lit = columns.map(|c| ls.w(SMALL + 256 * down + 4 * ((c + 58) & 63)));
        let further = columns.map(past);
        let [x, y, lit] = run!(f, |o| moved(o, [x, y, lit], further, further_down));
        for i in 0..4 {
            let to = OUT + 456 * row + 6 * columns[i];
            set_half(ls, to, to_int(x[i], 6));
            set_half(ls, to + 2, to_int(y[i], 6));
            // The brightness, and a byte that is always 0.
            set_half(ls, to + 4, in_a_byte(lit[i]) << 8);
        }
    }
}

#[inline(always)]
fn moved<L: Lanes>(o: &mut L, [x, y, lit]: [W; 3], x_by: W, y_by: u32) -> [W; 3] {
    let x = o.fa(L::v(x_by), L::v(x));
    let y = o.fa(L::dup(y_by), L::v(y));
    let lit = o.fm(L::v(lit), L::dup(C255));
    [x, y, lit].map(|v| L::w(L::flush(v)))
}

/// The job as its main function is called: with registers, and memory that was cleared.
pub fn run(ls: &mut Ls, r: &mut Regs, mfc: &mut dyn Mfc, f: Fpu) {
    work(ls, mfc, f, [r[3][0], r[4][0]]);
    // The size of the last PUT.
    r[3] = [OUT_SIZE % 16384; 4];
}

/// The job with its context at `context`, on the slopes at `slopes`. It needs nothing in local store.
pub fn work(ls: &mut Ls, mfc: &mut dyn Mfc, f: Fpu, [context, slopes]: [u32; 2]) {
    mfc.dma(ls, CONTEXT, context, 128, 0, cmd::GET);
    mfc.dma(ls, LARGE, slopes, 8192, 0, cmd::GET);
    mfc.wait_all(1);
    for i in 0..1024 {
        let a = LARGE + 8 * i;
        let (x, y) = (ls.w(a), ls.w(a + 4));
        st(ls.as_ptr().cast_mut(), SMALL + 16 * i, [x, 0, y, 0]);
    }
    for r in 0..32 {
        for c in 0..32 {
            double(ls, f, r, c);
        }
    }

    let [out, depth, full, index] = ld(ls.as_ptr().cast_mut(), CONTEXT);
    let water = run!(f, |o| water(o, depth, index));
    let store = ls.as_ptr().cast_mut();
    for row in 0..64u32 {
        let y = (row as f32).to_bits();
        let mut x = [0f32, 1.0, 2.0, 3.0].map(f32::to_bits);
        for four in 0..16 {
            let from = LARGE + 1024 * row + 64 * four;
            let slopes = [0, 16, 32, 48].map(|i| ld(store, from + i));
            let [lx, ly] = run!(f, |o| refract(o, slopes, water, x, y));
            let to = landing(row, 4 * four);
            st(store, to, [lx[0], ly[0], lx[1], ly[1]]);
            st(store, to + 16, [lx[2], ly[2], lx[3], ly[3]]);
            x = x.map(|x| (f32::from_bits(x) + f32::from_bits(FOUR)).to_bits());
        }
    }

    for row in 0..64 {
        for four in (0..64).step_by(4) {
            let columns: [u32; 4] = std::array::from_fn(|i| four + i as u32);
            let corner = |r: u32, right: u32| {
                [0, 4].map(|word| columns.map(|c| ls.w(landing(r, c + right) + word)))
            };
            let corners = [
                corner(row, 0),
                corner(row, 1),
                corner(row + 1, 1),
                corner(row + 1, 0),
            ];
            let past = [
                columns.map(|c| if c == 63 { !0 } else { 0 }),
                [if row == 63 { !0 } else { 0 }; 4],
            ];
            let lit = run!(f, |o| brightness(o, corners, past, full));
            st(store, SMALL + 256 * row + 4 * four, lit);
        }
    }
    for row in 0..76 {
        vertices(ls, f, row);
    }

    pieces(ls, mfc, [OUT, out, OUT_SIZE], 0, cmd::PUT);
    mfc.wait_all(1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::test_mem::Mem;
    use crate::replay::zeroed_ls;

    /// What was in the store before makes no difference to what comes out.
    #[test]
    fn it_needs_nothing_in_the_store() {
        let mut rng = crate::jobs::spu_ops::Rng(0x0CA5_71C5);
        let mut mem = vec![0; 0x4000 + OUT_SIZE as usize];
        for w in mem[128..128 + 8192].as_chunks_mut::<4>().0 {
            *w = (rng.next() as f32 / u32::MAX as f32 - 0.5).to_be_bytes();
        }
        let [zeros, noise] = [0, 0xA5].map(|fill| {
            let (mut store, mut m) = (zeroed_ls(), Mem(mem.clone()));
            store.fill(fill);
            // Where it goes, the depth, the full brightness and the refractive index.
            m.set(0, &[0x4000]);
            m.set_f(4, &[3.0, 0.5, 1.33]);
            work(&mut Ls::new(&mut store), &mut m, Fpu::exact(), [0, 128]);
            m.0.split_off(0x4000)
        });
        assert!(zeros == noise);
        assert!(zeros.as_chunks::<6>().0.iter().all(|v| v[5] == 0));
        assert!(zeros.as_chunks::<6>().0.iter().any(|v| v[4] != 0));
    }

    #[test]
    fn brightness_saturates() {
        let bits = f32::to_bits;
        assert_eq!(in_a_byte(bits(-3.0)), 0);
        assert_eq!(in_a_byte(bits(254.9)), 254);
        assert_eq!(in_a_byte(0x7FFF_FFFF), 255);
    }
}
