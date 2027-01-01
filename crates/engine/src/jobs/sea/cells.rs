//! Which of a grid's cells are seen, which of those are near enough to be made finer, and the
//! corners and triangles of the others.
//!
//! What is known of the corners and the cells is a bit each, a row in a few words, and worked out for
//! a whole row at a time.

use std::ops::Range;

use perihelion_runtime::spu::float::Fpu;

use super::surface::{Turned, lean};
use crate::jobs::fields::from_uint;
use crate::jobs::lanes::{Cast, size, within};
use crate::jobs::simd::map;
use crate::jobs::spu_ops::W;

/// No corner; between two fans of triangles.
const NONE: u16 = 0xFFFF;

/// A grid's place in the world: its first corner, and a step each way.
#[derive(Clone, Copy)]
pub struct Place {
    pub from: W,
    pub steps: [W; 2],
}

/// A row of corners or cells, a bit each, the first in the lowest.
type Row<const N: usize> = [u64; N];

/// The words of a row of the widest grid there is room for.
const MOST_WORDS: usize = 40;

/// Calls a function made for the words a row has.
macro_rules! by_words {
    ($words:expr, $($on:ident).+ ($($with:expr),*)) => {
        match $words {
            1 => $($on).+::<1>($($with),*),
            2 => $($on).+::<2>($($with),*),
            _ => $($on).+::<MOST_WORDS>($($with),*),
        }
    };
}

/// Every other place of a row, from the second on.
const ODD: u64 = 0xAAAA_AAAA_AAAA_AAAA;

/// The planes a corner may be on the wrong side of; the first is how far to make finer.
const PLANES: usize = 5;

#[inline(always)]
fn each<const N: usize>(f: impl Fn(usize) -> u64) -> Row<N> {
    std::array::from_fn(f)
}

/// Every bit a place up, with `first` in the lowest.
#[inline(always)]
fn up<const N: usize>(row: &Row<N>, first: u64) -> Row<N> {
    each(|i| row[i] << 1 | if i == 0 { first } else { row[i - 1] >> 63 })
}

/// Every bit a place down.
#[inline(always)]
fn down<const N: usize>(row: &Row<N>) -> Row<N> {
    each(|i| row[i] >> 1 | if i + 1 == N { 0 } else { row[i + 1] << 63 })
}

/// The places from the first to the last that is set, if any is.
#[inline(always)]
fn span(row: &[u64]) -> Option<[usize; 2]> {
    let first = row.iter().position(|word| *word != 0)?;
    let last = row.iter().rposition(|word| *word != 0)?;
    Some([
        64 * first + row[first].trailing_zeros() as usize,
        64 * last + 63 - row[last].leading_zeros() as usize,
    ])
}

/// The places from the first of `range` on and before its last.
#[inline(always)]
fn between(range: &Range<i32>, word: usize) -> u64 {
    let [from, to] = [range.start, range.end].map(|x| (x - 64 * word as i32).clamp(0, 64) as u32);
    // All the places under one.
    let under = |x: u32| 1_u64.checked_shl(x).map_or(!0, |bit| bit - 1);
    under(to) & !under(from)
}

/// The fours with any place set: the first one's, and which are.
#[inline(always)]
fn fours(row: &[u64]) -> impl Iterator<Item = (usize, usize)> {
    row.iter().enumerate().flat_map(|(i, word)| {
        let mut word = *word;
        std::iter::from_fn(move || {
            let at = word.trailing_zeros() & 0x3C;
            let four = word >> at & 15;
            (word != 0).then(|| {
                word ^= four << at;
                (64 * i + at as usize, four as usize)
            })
        })
    })
}

/// Every corner's marks.
#[derive(Default)]
pub struct Marks {
    pub size: [usize; 2],
    /// How many words a row has.
    words: usize,
    /// The corners the grid is for. The last of a row and those of the last row never are.
    inside: Vec<u64>,
    /// Those too far to make finer. Every other corner counts as far besides, whatever this says: only
    /// a grid's old corners say where to go on.
    far: Vec<u64>,
    /// The corners drawn.
    drawn: Vec<u64>,
    /// Each corner's number among those drawn.
    numbers: Vec<u16>,
    /// How far the planes are from a row's corners before the row's own part, for each four.
    ways: Vec<[W; PLANES]>,
    /// The old corners in the next grid that are inside, and those of them that are far.
    next: Vec<u64>,
}

/// Which of a row's corners aren't inside, or are on the wrong side of each plane.
type Sides<const N: usize> = [Row<N>; PLANES + 1];

impl Marks {
    fn resize(&mut self, size: [usize; 2]) {
        self.size = size;
        let words = size[0].div_ceil(64);
        self.words = [1, 1, 2].get(words).copied().unwrap_or(MOST_WORDS);
    }

    /// The first grid: a border of eight corners round `inner` is outside.
    pub fn start(&mut self, size: [usize; 2], inner: [i32; 2]) {
        self.resize(size);
        self.inside.clear();
        self.inside.resize(self.words * size[1], 0);
        let [w, h] = inner.map(|n| n.max(0) as usize);
        for row in self.inside.chunks_exact_mut(self.words).skip(8).take(h) {
            for (i, word) in row.iter_mut().enumerate() {
                *word = between(&(8..8 + w as i32), i);
            }
        }
    }

    /// Takes a corner out of the grid.
    pub fn take_out(&mut self, x: usize, y: usize) {
        let w = self.size[0];
        let (x, y) = (x % w, y + x / w);
        if let Some(word) = self.inside.get_mut(y * self.words + x / 64) {
            *word &= !(1 << (x % 64));
        }
    }

    /// Takes the corners on the edge of the box from `low` to `high`, in cells, out of the grid.
    pub fn edge(&mut self, low: [i32; 2], high: [i32; 2]) {
        let from = low.map(|n| n - 1);
        let last = high.map(|n| n + 1);
        let [w, h] = self.size.map(|n| n as i32);
        let [columns, rows] = [(0, w), (1, h)].map(|(i, n)| from[i].max(0)..n.min(last[i] + 1));
        for y in rows {
            for x in [from[0], last[0]] {
                if (0..w).contains(&x) {
                    self.take_out(x as usize, y as usize);
                }
            }
        }
        for y in [from[1], last[1]] {
            if (0..h).contains(&y) {
                let row = &mut self.inside[y as usize * self.words..][..self.words];
                for (i, word) in row.iter_mut().enumerate() {
                    *word &= !between(&columns, i);
                }
            }
        }
    }

    /// Finds the cells to draw and those to make finer, by the planes each corner is on the wrong side
    /// of. A corner stays in the grid if a cell round it is to be made finer. No height is further
    /// from 0 than `highest`.
    pub fn choose(
        &mut self,
        f: Fpu,
        heights: &[u32],
        highest: f64,
        place: &Place,
        planes: &[W; PLANES],
    ) {
        let [w, h] = self.size.map(|n| n as f64 + 4.0);
        let most = planes
            .iter()
            .map(|plane| {
                let across = |v: &W| -> f64 { (0..3).map(|i| size(plane[i]) * size(v[i])).sum() };
                let [x, y] = place.steps.each_ref().map(across);
                size(plane[3]) + across(&place.from) + w * x + h * y + highest * size(plane[1])
            })
            .fold(0.0, |a: f64, b| if a > b { a } else { b });
        self.far.resize(self.inside.len(), 0);
        self.drawn.clear();
        self.drawn.resize(self.inside.len(), 0);
        within!(f, most, |o| match self.words {
            1 => self.choose_by::<_, 1>(o, heights, place, planes),
            2 => self.choose_by::<_, 2>(o, heights, place, planes),
            _ => self.choose_by::<_, MOST_WORDS>(o, heights, place, planes),
        });
    }

    #[inline(always)]
    fn choose_by<L: Cast, const N: usize>(
        &mut self,
        o: &mut L,
        heights: &[u32],
        Place { from, steps }: &Place,
        planes: &[W; PLANES],
    ) {
        let [w, h] = self.size;
        let planes = map!(*planes, |plane| {
            let [x, y, z, off] = map!(plane, |x| L::dup(x));
            let start = o.fma(x, L::dup(from[0]), off);
            let start = o.fma(y, L::dup(from[1]), start);
            let start = o.fma(z, L::dup(from[2]), start);
            let ways = map!(*steps, |step| {
                let part = o.fm(x, L::dup(step[0]));
                o.fma(z, L::dup(step[2]), part)
            });
            (start, ways, y)
        });
        self.ways.clear();
        for x in (0..w as u32).step_by(4) {
            let across = L::v(map!([0, 1, 2, 3], |i| from_uint(x + i)));
            self.ways.push(map!(planes, |(start, ways, _)| {
                L::w(o.fma(across, ways[0], start))
            }));
        }

        let inside = &mut self.inside.as_chunks_mut::<N>().0[..h];
        let far = &mut self.far.as_chunks_mut::<N>().0[..h];
        let drawn = &mut self.drawn.as_chunks_mut::<N>().0[..h];
        // A cell is by its last corner, and the first column's are between it and the last.
        let whole = inside.iter().any(|row| row[0] & 1 != 0);
        // Of the row before: the corners inside, where both corners under a cell's are, the last
        // corner, and where a cell next to a corner is drawn or made finer.
        let mut before = [0; N];
        let mut pairs: Sides<N> = [[!0; N]; PLANES + 1];
        let mut last = [1; PLANES + 1];
        let [mut draw, mut finer] = [[0; N]; 2];
        for y in 0..h {
            let here = inside[y];
            let below = inside.get(y + 1).copied().unwrap_or([0; N]);
            // A corner with none inside next to it needs no sides.
            let near: Row<N> = each(|i| before[i] | here[i] | below[i]);
            if !whole && near == [0; N] {
                // The rows before and after have none either, so that no cell next to this one is seen
                // whatever is kept of it.
                continue;
            }
            let eights = if whole {
                0..w / 8
            } else {
                span(&near).map_or(0..0, |[first, last]| (first - 1) / 8..(last + 1) / 8 + 1)
            };
            let along = L::dup(from_uint(y as u32));
            let mut bytes = [[[0; 8]; N]; PLANES];
            let heights = &heights[y * w..][..w].as_chunks::<4>().0[..2 * eights.end];
            let ways = &self.ways[..2 * eights.end];
            for i in eights {
                let two = map!([2 * i, 2 * i + 1], |i| {
                    let height = L::v(heights[i]);
                    let mut sides = L::dup(0);
                    let mut bit = 0;
                    while bit < PLANES {
                        let (_, ways_, up) = planes[bit];
                        let on = o.fma(along, ways_[1], L::v(ways[i][bit]));
                        let on = o.fma(height, up, on);
                        sides = L::signs(L::flush(on), sides);
                        bit += 1;
                    }
                    sides
                });
                let by_plane = turned(L::high_bytes(two[0], two[1])).to_le_bytes();
                // The last plane is in the highest bit.
                for (bytes, byte) in bytes.iter_mut().zip(&by_plane[8 - PLANES..]) {
                    bytes[i / 8 % N][i % 8] = *byte;
                }
            }
            far[y] = each(|i| u64::from_le_bytes(bytes[0][i]));
            let new = if y & 1 == 0 { ODD } else { !ODD };
            let sides: Sides<N> = std::array::from_fn(|k| match k {
                0 => each(|i| far[y][i] | new),
                PLANES => each(|i| !here[i]),
                _ => each(|i| u64::from_le_bytes(bytes[k][i])),
            });

            // Not seen with all four corners outside or on the wrong side of one of the view's planes.
            let mut hidden = [0; N];
            let mut all_far = [0; N];
            for k in 0..=PLANES {
                let side = &sides[k];
                let two = up(side, last[k]);
                last[k] = side[(w - 1) / 64 % N] >> ((w - 1) % 64) & 1;
                for i in 0..N {
                    let two = two[i] & side[i];
                    let four = two & pairs[k][i];
                    pairs[k][i] = two;
                    if k == 0 {
                        all_far[i] = four;
                    } else {
                        hidden[i] |= four;
                    }
                }
            }
            let cells: Row<N> = each(|i| !hidden[i] & all_far[i]);
            let next_draw = down(&cells);
            let next_draw = each(|i| next_draw[i] | cells[i]);
            let cells: Row<N> = each(|i| !hidden[i] & !all_far[i]);
            let next_finer = down(&cells);
            let next_finer = each(|i| next_finer[i] | cells[i]);
            if y != 0 {
                drawn[y - 1] = each(|i| before[i] & (draw[i] | next_draw[i]));
                inside[y - 1] = each(|i| before[i] & (finer[i] | next_finer[i]));
            }
            (before, draw, finer) = (here, next_draw, next_finer);
        }
        if h != 0 {
            drawn[h - 1] = each(|i| before[i] & draw[i]);
            inside[h - 1] = each(|i| before[i] & finer[i]);
        }
    }

    /// The corners drawn, and how the surface leans at each: across, along and the height times
    /// `share` as a halfword, and a byte each way by `ways`, from the heights in `leaning`. How many
    /// corners those are; more is written after them.
    pub fn pack(&mut self, f: Fpu, heights: &Heights, out: &mut [Vec<u32>; 2]) -> usize {
        let [w, h] = self.size;
        for out in &mut *out {
            out.resize(out.len().max(w * h + 4), 0);
        }
        self.numbers.clear();
        self.numbers.resize(w * h, NONE);
        let leaning: f64 = heights.ways.as_flattened().iter().map(|x| size(*x)).sum();
        let most = heights.highest * (size(heights.share) + 2.0 * leaning) + 65536.0;
        within!(f, most, |o| self.packed(o, heights, out))
    }

    #[inline(always)]
    fn packed<L: Cast>(
        &mut self,
        o: &mut L,
        heights: &Heights,
        [leans, corners]: &mut [Vec<u32>; 2],
    ) -> usize {
        let w = self.size[0];
        let mut count = 0;
        let share = L::dup(heights.share);
        for (y, drawn) in self.drawn.chunks_exact(self.words).enumerate() {
            for (x, mask) in fours(drawn) {
                let i = y * w + x;
                let leaning = lean(o, heights.leaning, w, i, &heights.ways);
                let place = u32::from_be_bytes([x as u8, y as u8, 0, 0]);
                let place = L::or(L::dup(place), L::v([0, 1 << 24, 2 << 24, 3 << 24]));
                let height = L::of(heights.drawn, i);
                let high = o.fma(height, share, L::dup(32_768.0_f32.to_bits()));
                let high = L::and(L::whole(high), L::dup(0xFFFF));
                L::to(L::picked(leaning, mask), leans, count);
                L::to(L::picked(L::or(place, high), mask), corners, count);
                for (j, number) in self.numbers[i..][..4].iter_mut().enumerate() {
                    if mask >> j & 1 != 0 {
                        *number = count as u16;
                        count += 1;
                    }
                }
            }
        }
        count
    }

    /// Adds the triangles of the rows of cells `rows` to `out`, in fours: a fan round every other
    /// corner, each of sixteen corners.
    pub fn fans(&self, rows: Range<usize>, out: &mut Vec<[u16; 16]>) {
        /// The middles of four cells each way, and where in the ring round it a fan starts, which is
        /// at the middle of the four.
        const FANS: [([usize; 2], usize); 4] = [([1, 1], 0), ([3, 1], 2), ([3, 3], 4), ([1, 3], 6)];
        let (w, words) = (self.size[0], self.words);
        for y in rows.step_by(4) {
            // The middles are all in the second row and the last.
            let [one, other] = [1, 3].map(|j| &self.drawn[(y + j) * words..][..words]);
            for i in 0..words {
                let mut any = (one[i] | other[i]) & ODD;
                while any != 0 {
                    let at = any.trailing_zeros() & 0x3C;
                    any &= !(15 << at);
                    for ([across, down], start) in FANS {
                        let row = if down == 1 { one } else { other };
                        if row[i] >> (at as usize + across) & 1 == 0 {
                            continue;
                        }
                        let first = (y + down - 1) * w + 64 * i + at as usize + across - 1;
                        let [a, b, c] = [0, w, 2 * w]
                            .map(|down| *self.numbers[first + down..].first_chunk::<3>().unwrap());
                        let middle = b[1];
                        let ring = [c[2], c[1], c[0], b[0], a[0], a[1], a[2], b[2]];
                        let ring = ring.map(|n| if n == NONE { middle } else { n });
                        let mut to = [NONE; 16];
                        to[0] = middle;
                        to[1..10].copy_from_slice(&[ring; 2].as_flattened()[start..start + 9]);
                        out.push(to);
                    }
                }
            }
        }
    }

    /// The part of the grid to make finer, `margin` wider: where the next grid starts in this one and
    /// its size, if there is any.
    pub fn finer(&self, straight: bool, margin: i32) -> Option<([i32; 2], [i32; 2])> {
        let (mut low, mut high) = ([10_000; 2], [-10_000; 2]);
        for (y, row) in (0..).zip(self.inside.chunks_exact(self.words)) {
            let Some(ends) = span(row) else { continue };
            let [first, last] = ends.map(|x| x as i32);
            let ends = if straight {
                [[first + y, last + y], [y - last, y - first]]
            } else {
                [[first - y, last - y], [first + y, last + y]]
            };
            for (k, [first, last]) in ends.into_iter().enumerate() {
                low[k] = low[k].min(first);
                high[k] = high[k].max(last);
            }
        }
        if low[0] > high[0] || low[1] > high[1] {
            return None;
        }
        let low = [(low[0] - margin) & -8, (low[1] - margin) & -4];
        let high = [(high[0] + margin + 5) & -8, (high[1] + margin + 4) & -4];
        let [u, v] = low;
        let at = if straight {
            [u - v, u + v]
        } else {
            [u + v, v - u]
        };
        Some((at.map(|n| n >> 1), [high[0] - u, high[1] - v]))
    }

    /// The marks of the next grid: a middle is inside if both ends of its edge are, and not both far.
    pub fn refine(&mut self, turned: Turned, size: [usize; 2]) {
        let old = self.words;
        self.resize(size);
        let [w, h] = size;
        self.next.clear();
        self.next.resize(2 * self.words * h, 0);
        by_words!(self.words, self.turn(old, turned));
        // All that are next to a middle are the same, old or new.
        let old_ones = (turned.at[0] ^ turned.at[1]) & 1 == 0;
        self.inside.clear();
        self.inside.resize(self.words * h, 0);
        by_words!(
            self.words,
            middles(&self.next, &mut self.inside, w, old_ones)
        );
    }

    /// Puts the old corners inside, of rows of `old` words, where they are in the next grid.
    fn turn<const N: usize>(&mut self, old: usize, turned: Turned) {
        let [w, h] = self.size.map(|n| n as i32);
        let [left, top] = turned.at;
        let next = self.next.as_chunks_mut::<N>().0.as_chunks_mut::<2>().0;
        let inside = self.inside.chunks_exact(old);
        for (y, (inside, far)) in (0..).zip(inside.zip(self.far.chunks_exact(old))) {
            // The new column and row of the old row's first corner. Each next one is a column on, and
            // a row on or back.
            let y = y - top;
            let (from, down, step) = if turned.straight {
                (-left - y, y - left, 1)
            } else {
                (y - left, y + left, -1)
            };
            let rows = if step > 0 {
                -down..h - down
            } else {
                down - h + 1..down + 1
            };
            let there = rows.start.max(-from)..rows.end.min(w - from);
            for (i, (inside, far)) in inside.iter().zip(far).enumerate() {
                let corners = inside & between(&there, i);
                let (from, down) = (from + 64 * i as i32, down + step * 64 * i as i32);
                for (k, mut word) in [corners, corners & far].into_iter().enumerate() {
                    while word != 0 {
                        let x = word.trailing_zeros() as i32;
                        word &= word - 1;
                        let at = (from + x) as usize;
                        next[(down + step * x) as usize][k][at / 64 % N] |= 1 << (at % 64);
                    }
                }
            }
        }
    }

    /// Takes a border of `wide` corners out of the grid.
    pub fn border(&mut self, wide: usize) {
        let [w, h] = self.size;
        for (y, row) in self.inside.chunks_exact_mut(self.words).enumerate() {
            let rows = wide..h.saturating_sub(wide);
            let end = if rows.contains(&y) {
                w.saturating_sub(wide)
            } else {
                wide
            };
            for (i, word) in row.iter_mut().enumerate() {
                *word &= between(&(wide as i32..end as i32), i);
            }
        }
    }
}

/// Eight bytes' bits by their places: the first of each, the second of each and so on.
const fn turned(x: u64) -> u64 {
    let t = (x ^ x >> 7) & 0x00AA_00AA_00AA_00AA;
    let x = x ^ t ^ t << 7;
    let t = (x ^ x >> 14) & 0x0000_CCCC_0000_CCCC;
    let x = x ^ t ^ t << 14;
    let t = (x ^ x >> 28) & 0x0000_0000_F0F0_F0F0;
    x ^ t ^ t << 28
}

/// The corners of a new grid `w` wide that are inside, from the old ones: in even rows a middle is
/// between the corners before and after it, in odd ones between those over and under it.
/// There are none if there aren't `any`, with every corner they're between one that counts as far.
fn middles<const N: usize>(old: &[u64], inside: &mut [u64], w: usize, any: bool) {
    let any = if any { !0 } else { 0 };
    let old = old.as_chunks::<N>().0.as_chunks::<2>().0;
    let rows = inside.as_chunks_mut::<N>().0;
    for (y, (row, [here, far])) in rows.iter_mut().zip(old).enumerate() {
        let ends = if y & 1 == 0 {
            [[up(here, 0), down(here)], [up(far, 0), down(far)]]
        } else if let Some(below) = old.get(y + 1) {
            let above = &old[y - 1];
            [0, 1].map(|k| [above[k], below[k]])
        } else {
            *row = [0; N];
            break;
        };
        let [[a, b], [a_far, b_far]] = ends;
        *row = each(|i| here[i] | any & a[i] & b[i] & !(a_far[i] & b_far[i]));
        row[(w - 1) / 64 % N] &= !(1 << ((w - 1) % 64));
    }
}

/// The heights [`Marks::pack`] takes.
pub struct Heights<'a> {
    pub drawn: &'a [u32],
    /// What the height is drawn in.
    pub share: u32,
    /// The heights the surface leans by, and how much by each way of the grid.
    pub leaning: &'a [u32],
    pub ways: [[u32; 2]; 2],
    /// No height is further from 0.
    pub highest: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether a place is set in a row of words.
    fn set(row: &[u64], at: usize) -> bool {
        row.get(at / 64)
            .is_some_and(|word| word >> (at % 64) & 1 != 0)
    }

    /// Moves, spans and fours of a row go over the ends of its words.
    #[test]
    fn rows_of_bits_go_on_from_word_to_word() {
        const ROWS: [Row<2>; 7] = [
            [0, 0],
            [1, 0],
            [1 << 63, 0],
            [0, 1],
            [0, 1 << 63],
            [1 << 63 | 0b1011, 1 | 1 << 40],
            [0x8421_0F3C_9A5B_7E01, 0x1357_9BDF_0246_8ACE],
        ];
        for row in ROWS {
            for first in [0, 1] {
                let moved = up(&row, first);
                assert_eq!(set(&moved, 0), first == 1);
                assert!((1..128).all(|x| set(&moved, x) == set(&row, x - 1)));
            }
            let moved = down(&row);
            assert!((0..128).all(|x| set(&moved, x) == set(&row, x + 1)));

            let all: Vec<usize> = (0..128).filter(|x| set(&row, *x)).collect();
            let ends = all.first().map(|first| [*first, all[all.len() - 1]]);
            assert_eq!(span(&row), ends);
            let of_fours: Vec<usize> = fours(&row)
                .flat_map(|(at, four)| {
                    (0..4)
                        .filter(move |i| four >> i & 1 != 0)
                        .map(move |i| at + i)
                })
                .collect();
            assert_eq!(of_fours, all);
        }
    }

    #[test]
    fn a_range_is_cut_to_each_word() {
        for range in [
            -5..3,
            0..64,
            10..64,
            60..70,
            64..128,
            100..300,
            7..7,
            -9..-2,
        ] {
            for word in 0..2 {
                let bits = between(&range, word);
                for x in 0..64 {
                    let at = 64 * word as i32 + x;
                    assert_eq!(bits >> x & 1 != 0, range.contains(&at), "{range:?} {at}");
                }
            }
        }
    }

    #[test]
    fn turned_bytes_go_by_bit() {
        for from in 0..64 {
            assert_eq!(turned(1 << from), 1 << (from % 8 * 8 + from / 8));
        }
    }
}
