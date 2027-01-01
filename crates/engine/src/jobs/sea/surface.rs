//! The surface's heights over a grid, and how a grid's next level, finer and turned an eighth, is
//! made of it.

use perihelion_runtime::spu::float::Fpu;

use super::waves::{ROW, SIDE};
use crate::jobs::lanes::{Cast, HALF, ONE, largest, size, within};
use crate::jobs::simd::map;

/// Which corner of the old grid a place in the new one is at. A new grid's rows go in pairs; the
/// even places of a pair's first row and the odd ones of its second are old corners, the others are
/// the middles of old edges.
#[derive(Clone, Copy)]
pub struct Turned {
    /// Where the new grid's first corner is in the old one.
    pub at: [i32; 2],
    /// Whether the new grid stands straight.
    pub straight: bool,
}

impl Turned {
    /// The old corner of place `x` in pair `k`.
    pub const fn corner(self, x: usize, k: usize) -> [i32; 2] {
        let (p, b, k) = ((x / 2) as i32, (x & 1) as i32, k as i32);
        let [x, y] = self.at;
        if self.straight {
            [x + k + p + b, y + k - p]
        } else {
            [x + p - k, y + p + k + b]
        }
    }

    /// The old corner with the smoothed height for place `x` in pair `k`.
    const fn middle(self, x: usize, k: usize) -> [i32; 2] {
        let (p, b, k) = ((x / 2) as i32, (x & 1) as i32, k as i32);
        let [x, y] = self.at;
        if self.straight {
            [x + k - 1 + p, y + k - 1 - p - b]
        } else {
            [x + p - 2 - k + b, y + p - 1 + k]
        }
    }

    /// The first and last old row with a [`Self::middle`] of a new grid of this size, and in row `y`
    /// the first and last column with one, if there is any.
    fn middles(self, size: [usize; 2]) -> ([i32; 2], impl Fn(i32) -> Option<[i32; 2]>) {
        let [across, pairs] = size.map(|n| (n / 2) as i32);
        let [left, top] = self.at;
        let rows = if self.straight {
            [top - 1 - across, top + pairs - 2]
        } else {
            [top - 1, top + across + pairs - 3]
        };
        let columns = move |y: i32| {
            // How much more `k` is than `p + b`, or what `p` and `k` make.
            let t = y - top + 1;
            let [low, high, first, last] = if self.straight {
                let (low, high) = (0.max(-t), across.min(pairs - 1 - t));
                let from = left - 1 + t;
                let [p, q] = [(low - 1).max(0), high.min(across - 1)];
                [low, high, from + low + p, from + high + q]
            } else {
                let (low, high) = (0.max(t - pairs + 1), t.min(across - 1));
                let from = left - 2 - t;
                [low, high, from + 2 * low, from + 2 * high + 1]
            };
            (low <= high).then_some([first, last])
        };
        (rows, columns)
    }
}

/// How a level fades in: by its height, and from the start by how far across and along it is.
pub struct Fade {
    pub start: u32,
    pub across: u32,
    pub along: u32,
    pub height: u32,
}

/// A tile of waves to add, where in it the grid starts, and how high it is.
pub struct Waves<'a> {
    /// [`SIDE`] rows, each with its first few again at its end.
    pub tile: &'a [u32],
    pub at: [usize; 2],
    pub high: u32,
}

/// The heights of one level, and room to make the next.
#[derive(Default)]
pub struct Surface {
    pub size: [usize; 2],
    /// Where the surface is drawn, this level's waves faded in.
    pub drawn: Vec<u32>,
    /// With this level's waves in full.
    pub full: Vec<u32>,
    /// No height is, or was since the first level, further from 0.
    pub highest: f64,
    /// Whether no level had waves yet, and every height drawn is 0. Then `full` isn't kept up.
    pub flat: bool,
    /// How many of the heights drawn are known to be 0.
    zeros: usize,
    /// The level before, and how far its cells' middles are under a smooth surface.
    before: Vec<u32>,
    under: Vec<u32>,
    /// Rows of the grid being made: the old corners of a pair of them and of the next, and the pair's
    /// middles. Before each is the room of one, and after it of some.
    rows: [Vec<u32>; 3],
    /// The way in, for each four.
    fades: Vec<[u32; 4]>,
}

/// Where a row starts in [`Surface::rows`].
const ROW_AT: usize = 1;

impl Surface {
    /// Without waves.
    pub fn flat(&mut self, size: [usize; 2]) {
        self.size = size;
        self.highest = 0.0;
        self.flat = true;
        let end = past_end(size);
        fit(&mut self.drawn, end);
        if self.zeros < end {
            self.drawn[..end].fill(0);
            self.zeros = end;
        }
    }

    /// The next level's grid. Between the old corners the surface is made as smooth as `sharp` says,
    /// and what the level adds is faded in for `drawn`.
    pub fn refine(
        &mut self,
        f: Fpu,
        turned: Turned,
        grid: [usize; 2],
        sharp: u32,
        waves: Option<&Waves>,
        fade: &Fade,
    ) {
        if self.flat && waves.is_none() {
            // The middles between heights of 0 are 0, and nothing is added.
            self.flat(grid);
            return;
        }
        self.flat = false;
        self.zeros = 0;
        std::mem::swap(&mut self.drawn, &mut self.before);
        let old = std::mem::replace(&mut self.size, grid);
        let [w, h] = grid;

        fit(&mut self.under, past_end(old));
        for heights in [&mut self.drawn, &mut self.full] {
            fit(heights, past_end(grid));
        }

        // A bound of every number on the way.
        let high = self.highest;
        let curve = 2.0 * size(sharp).mul_add(2.0, 0.5) + 2.0;
        let middle = high * (curve * curve + 1.0);
        let added = middle + waves.map_or(0.0, |waves| size(waves.high) * largest(waves.tile));
        self.highest = added + 2.0 * high;
        let ways = size(fade.across) * (w + 4) as f64 + size(fade.along) * (h + 1) as f64;
        let share = size(fade.start) + ways + size(fade.height) * high;
        let most = self.highest + share;

        within!(f, most, |o| smooth(
            o,
            &self.before,
            &mut self.under,
            old,
            sharp,
            (turned, grid)
        ));
        within!(f, most, |o| self.fill(o, old, turned, waves, fade));
        self.drawn[w * h..past_end(grid)].fill(0);
    }

    /// The rows, each from the old corners and middles on it.
    #[inline(always)]
    fn fill<L: Cast>(
        &mut self,
        o: &mut L,
        old: [usize; 2],
        turned: Turned,
        waves: Option<&Waves>,
        fade: &Fade,
    ) {
        let [w, h] = self.size;
        let Self { rows, fades, .. } = self;
        for row in &mut *rows {
            row.resize(row.len().max(w + 8), 0);
        }
        let [corners, next, middles] = rows;
        let across = L::dup(fade.across);
        let four = o.fm(across, L::dup(4.0_f32.to_bits()));
        let mut start = o.fma(
            across,
            L::v([0, ONE, 2.0_f32.to_bits(), 3.0_f32.to_bits()]),
            L::dup(fade.start),
        );
        fades.clear();
        for _ in 0..w / 4 {
            fades.push(L::w(start));
            start = o.fa(start, four);
        }

        let (odd, even) = (L::v([0, !0, 0, !0]), L::v([!0, 0, !0, 0]));
        let (half, along) = (L::dup(HALF), L::dup(fade.along));
        let by_height = L::dup(fade.height);
        let wave_high = L::dup(waves.map_or(0, |waves| waves.high));
        // The old corners of pair `k`, or its middles. From the first place or the second on, two are next
        // to each other in the old grid.
        let [wide, high] = old;
        let step = if turned.straight {
            1 - wide as isize
        } else {
            1 + wide as isize
        };
        let take = |middle: bool, k: usize, row: &mut [u32]| {
            let from = &(if middle { &self.under } else { &self.before })[..wide * high];
            let at = |x: usize| {
                let [x, y] = if middle {
                    turned.middle(x, k)
                } else {
                    turned.corner(x, k)
                };
                (y * wide as i32 + x) as isize
            };
            let first = usize::from(middle == turned.straight);
            row[ROW_AT] = one(from, at(0));
            pairs(from, at(first), step, &mut row[ROW_AT + first..][..w]);
        };
        take(false, 0, corners);
        for y in 0..h {
            if y & 1 == 0 {
                take(false, y / 2 + 1, next);
                take(true, y / 2, middles);
                // The last place's edge goes on in the next pair.
                corners[ROW_AT + w] = next[ROW_AT];
            }
            let row = waves.map(|waves| {
                let from = (waves.at[1] + y) % SIDE * ROW;
                &waves.tile[from..from + ROW]
            });
            // Every row of as many fours, so that none is looked up past its end.
            let n = w / 4;
            let drawn = &mut self.drawn[y * w..].as_chunks_mut::<4>().0[..n];
            let full = &mut self.full[y * w..].as_chunks_mut::<4>().0[..n];
            let here = fours(corners, ROW_AT, n);
            // Which places are old corners and which are middles, and what those are between.
            let ([old, new], [one, other]) = if y & 1 == 0 {
                (
                    [even, odd],
                    [ROW_AT + 1, ROW_AT - 1].map(|at| fours(corners, at, n)),
                )
            } else {
                ([odd, even], [here, fours(next, ROW_AT, n)])
            };
            let middles = fours(middles, ROW_AT, n);
            let fades = &mut fades[..n];
            for i in 0..n {
                let (at, middle) = (L::v(here[i]), L::v(middles[i]));
                let two = o.fa(L::v(one[i]), L::v(other[i]));
                let between = o.fm(two, half);
                let height = L::sel(old, at, between);
                let mut add = L::and(middle, new);
                if let (Some(row), Some(waves)) = (row, waves) {
                    let wave = L::of(row, (waves.at[0] + 4 * i) % SIDE);
                    let wave = o.fm(wave, wave_high);
                    add = o.fa(wave, add);
                }
                let way = L::v(fades[i]);
                let share = o.fma(height, by_height, way);
                drawn[i] = L::w(o.fma(L::share(share), add, height));
                full[i] = L::w(o.fa(height, add));
                fades[i] = L::w(o.fa(way, along));
            }
            if y & 1 == 1 {
                std::mem::swap(corners, next);
            }
        }
    }
}

/// How many places a grid's heights have: some rows past the end are read, for places outside its
/// border.
const fn past_end([w, h]: [usize; 2]) -> usize {
    w * h + 4 * w + 8
}

/// Makes sure `room` has `n` places.
fn fit(room: &mut Vec<u32>, n: usize) {
    if room.len() < n {
        // None of the old ones are of use. The game has most grids under 9216.
        *room = vec![0; n.max(10_240)];
    }
}

/// `n` fours of `from`, from `at` on.
#[inline(always)]
fn fours(from: &[u32], at: usize, n: usize) -> &[[u32; 4]] {
    &from[at..].as_chunks::<4>().0[..n]
}

/// How the surface leans at the four corners from `i` on of a grid `w` wide, a byte each way, from
/// the grid's two directions.
#[inline(always)]
pub fn lean<L: Cast>(o: &mut L, heights: &[u32], w: usize, i: usize, ways: &[[u32; 2]; 2]) -> L::V {
    let [across, along] = ways;
    let before = if i == 0 {
        L::v([0, heights[0], heights[1], heights[2]])
    } else {
        L::of(heights, i - 1)
    };
    let dx = o.fs(L::of(heights, i + 1), before);
    let above = L::of(heights, i.saturating_sub(w));
    let dy = o.fs(L::of(heights, i + w), above);
    let [x, z] = map!([0, 1], |k| {
        let part = o.fm(dx, L::dup(across[k]));
        let way = o.fma(dy, L::dup(along[k]), part);
        L::high_byte(o.fa(way, L::dup(ONE)))
    });
    L::or(L::shl::<24>(x), L::shl::<16>(z))
}

fn one(from: &[u32], at: isize) -> u32 {
    let at = usize::try_from(at).ok();
    at.and_then(|at| from.get(at)).copied().unwrap_or(0)
}

/// Fills `to` with pairs of `from`, the first at `at` and each next one `step` on. What isn't there
/// is 0.
fn pairs(from: &[u32], at: isize, step: isize, to: &mut [u32]) {
    let to = to.as_chunks_mut::<2>().0;
    let last = at + step * (to.len() as isize - 1);
    let there = 0..from.len() as isize - 1;
    if there.contains(&at) && there.contains(&last) {
        let mut at = at;
        for to in to {
            // SAFETY: `at` goes evenly from the first to the last, and both and the ones after them
            // are in `from`.
            *to = unsafe { from.as_ptr().offset(at).cast::<[u32; 2]>().read() };
            at += step;
        }
    } else {
        for (i, to) in (0..).zip(to) {
            let at = at + step * i;
            *to = [one(from, at), one(from, at + 1)];
        }
    }
}

/// How far the middle of each cell is under a smooth curve through the sixteen corners round it, for
/// the cells the next grid takes them from. A cell is two triangles, and its middle is on the edge
/// between them.
#[inline(always)]
fn smooth<L: Cast>(
    o: &mut L,
    from: &[u32],
    to: &mut [u32],
    [w, h]: [usize; 2],
    sharp: u32,
    (turned, size): (Turned, [usize; 2]),
) {
    let ([top, bottom], columns) = turned.middles(size);
    // Places past a row's ends are on the next one.
    let whole = (top..=bottom)
        .filter_map(&columns)
        .any(|[first, last]| first < 0 || last >= w as i32);
    let far = L::dup(sharp);
    let near = o.fs(L::dup(HALF), far);
    let half = L::dup(HALF);
    let odd = L::v([0, !0, 0, !0]);
    for y in 0..h {
        let span = if whole {
            Some([0, w])
        } else {
            columns(y as i32)
                .map(|[first, last]| [first as usize & !3, (last as usize + 1).next_multiple_of(4)])
        };
        let Some([start, end]) = span else { continue };
        let n = (end - start) / 4;
        let row = |k: usize, at: usize| fours(from, (y + k) * w + start + at, n);
        let first = map!([0, 1, 2, 3], |k| L::of(from, (y + k) * w + start));
        // The curves down four columns, and down the next four.
        let mut left = curve(o, [near, far], first);
        let rows = [row(0, 4), row(1, 4), row(2, 4), row(3, 4)];
        let (one, two) = ([row(1, 1), row(1, 2)], [row(2, 1), row(2, 2)]);
        // Which way a cell's edge goes.
        let [falls, rises] = if y & 1 == 0 { [0, 1] } else { [1, 0] };
        let to = &mut to[y * w + start..].as_chunks_mut::<4>().0[..n];
        for i in 0..n {
            let right = curve(o, [near, far], map!(rows, |row| L::v(row[i])));
            let round = [
                left,
                L::after::<1>(left, right),
                L::after::<2>(left, right),
                L::after::<3>(left, right),
            ];
            let round = curve(o, [near, far], round);
            let first = L::sel(odd, L::v(one[rises][i]), L::v(one[falls][i]));
            let second = L::sel(odd, L::v(two[falls][i]), L::v(two[rises][i]));
            let edge = o.fa(first, second);
            to[i] = L::w(o.fnms(half, edge, round));
            left = right;
        }
    }
}

#[inline(always)]
fn curve<L: Cast>(o: &mut L, [near, far]: [L::V; 2], [a, b, c, d]: [L::V; 4]) -> L::V {
    let outer = o.fa(a, d);
    let outer = o.fm(far, outer);
    let inner = o.fa(b, c);
    o.fma(near, inner, outer)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows and columns of a new grid's middles are those they are found at.
    #[test]
    fn middles_are_where_they_are_said_to_be() {
        for straight in [false, true] {
            for size in [[8, 4], [8, 40], [48, 8], [24, 24], [16, 12]] {
                let turned = Turned {
                    at: [30, 41],
                    straight,
                };
                let ([top, bottom], columns) = turned.middles(size);
                let all: Vec<_> = (0..size[1] / 2)
                    .flat_map(|k| (0..size[0]).map(move |x| turned.middle(x, k)))
                    .collect();
                assert_eq!(all.iter().map(|at| at[1]).min(), Some(top));
                assert_eq!(all.iter().map(|at| at[1]).max(), Some(bottom));
                for y in top..=bottom {
                    let row = || all.iter().filter(|at| at[1] == y).map(|at| at[0]);
                    let want = row().min().zip(row().max()).map(|(a, b)| [a, b]);
                    assert_eq!(columns(y), want, "{size:?} {y}");
                }
            }
        }
    }
}
