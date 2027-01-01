//! The two drawing modules whose particles are joined: ribbons, a bent strip from each particle to
//! the next, and beams, the same with two sides. The vertex program bends the strip; a draw only
//! gives it the curves' points, the two ends' colours and how many pieces to make.

use crate::jobs::simd::map;
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::ls::Ls;

use super::commands::Commands;
use super::draw::{DRAWS, Drawn, Layout, STRIP, TRAILS, TRAILS_DRAWN, over_0};
use super::pack::{four_directions, from_half, halves, two_directions};
use super::parent::{curve, inverse_length, lower, pieces, sum, turn, words};
use crate::jobs::fields::{from_uint, to_uint};
use crate::jobs::lanes::{Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::W;

/// Both of a vertex's numbers count its corners.
const LAYOUT: [Layout; 2] = [[8, 3, 1, 2, 2, 1], [9, 3, 1, 2, 2, 0]];

/// In the shared constants: whether this batch isn't the last one, and the particles' matrix.
const MORE_COME: u32 = 0x290;
const MATRIX: u32 = 0x240;
/// In the holder's first word: the strip goes on to the emitter.
const TO_EMITTER: u32 = 0x8000;
/// In a particle's flags: it shows, and a strip leads to it.
const SHOWS: u32 = 0x40;
const JOINED: u32 = 0x4000;
/// Nearly 0, and the least a strip to the emitter is long, squared.
const LEAST: u32 = 0x3A83_126E;
const SHORT: u32 = 0x38D1_B716;

/// Where a kind of strip has what.
struct Places {
    /// In the settings for strips: how far from the ends it fades in and out.
    fades: u32,
    switches: u32,
    /// In the emitter's record: the last particle's ends and their ways, how wide it was, what
    /// its colour was in each view, and which picture it showed.
    ends: &'static [[u32; 2]],
    colours: u32,
    picture: u32,
    /// The same of the emitter itself.
    own_ends: &'static [[u32; 2]],
    own_colours: u32,
    own_picture: u32,
}

const RIBBON: Places = Places {
    fades: 0x20,
    switches: 0x50,
    ends: &[[0x100, 0x110]],
    colours: 0x130,
    picture: 0x170,
    own_ends: &[[0x20, 0x30]],
    own_colours: 0x50,
    own_picture: 0x90,
};
const BEAM: Places = Places {
    fades: 0x40,
    switches: 0x30,
    ends: &[[0x170, 0x180], [0x190, 0x1A0]],
    colours: 0x1B0,
    picture: 0x1F0,
    own_ends: &[[0x60, 0x80], [0x70, 0x90]],
    own_colours: 0xA0,
    own_picture: 0xE0,
};
/// A ribbon's width, the last particle's and the emitter's.
const WIDTH: u32 = 0x120;
const OWN_WIDTH: u32 = 0x40;

/// An end of a strip: a place, or a beam's two, and the way it goes there.
type Ends = Vec<[W; 2]>;

struct Strips<'a> {
    d: &'a Drawn,
    p: &'static Places,
    beam: bool,
    record: u32,
    look: u32,
    matrix: [W; 4],
}

/// A particle that a strip leads to or from.
struct Particle {
    ends: Ends,
    width: u32,
    picture: u32,
    colours: Vec<W>,
}

/// `x` a number of words on, zeros before it.
fn along(x: W, by: usize) -> W {
    [0, 1, 2, 3].map(|i| if i < by { 0 } else { x[i - by] })
}

fn both(a: W, b: W) -> W {
    [0, 1, 2, 3].map(|i| a[i] | b[i])
}

/// `x` divides 1, or -1.
#[inline(always)]
fn under<L: Lanes>(o: &mut L, one: u32, x: L::V) -> L::V {
    let (one, near) = (L::dup(one), L::recip(x));
    let y = o.fm(one, near);
    let rest = o.fnms(y, x, one);
    o.fma(rest, near, y)
}

/// Where a strip starts to show and how fast, and the same for where it ends.
#[inline(always)]
fn fades<L: Lanes>(o: &mut L, [from, over, to, last]: W) -> W {
    let (one, least) = (L::dup(ONE), L::dup(LEAST));
    let longer = |x: u32| L::sel(L::gt_spu(L::dup(x), least), L::dup(x), least);
    let from = o.fs(L::dup(from), least);
    let to = o.fs(one, L::dup(to));
    let to = o.fa(to, least);
    let (over, last) = (
        under(o, ONE, longer(over)),
        under(o, ONE | SIGN, longer(last)),
    );
    [from, over, to, last].map(|x| words::<L>(x)[0])
}

/// The four points of the curve between two ends, and how many pieces it takes.
#[inline(always)]
fn bent<L: Lanes>(o: &mut L, ls: &Ls, [a, da]: [W; 2], [b, db]: [W; 2]) -> ([W; 4], u32) {
    let (points, long) = curve(o, [a, da, b, db].map(L::v));
    let n = pieces(o, ls, points, long);
    (points.map(L::w), words::<L>(n)[0])
}

#[inline(always)]
fn greater<L: Lanes>(_: &mut L, a: u32, b: u32) -> u32 {
    let (a, b) = (L::dup(a), L::dup(b));
    L::w(L::sel(L::gt_spu(b, a), b, a))[0]
}

/// How many joints `n` pieces have, and `part` of 1 for each.
#[inline(always)]
fn joints<L: Lanes>(o: &mut L, n: u32, part: Option<u32>) -> [u32; 2] {
    let n = o.fs(L::dup(n), L::dup(ONE));
    let mut each = L::recip(n);
    if let Some(part) = part {
        each = o.fm(L::dup(part), each);
    }
    [words::<L>(n)[0], words::<L>(each)[0]]
}

/// How far `a` is from `b`.
#[inline(always)]
fn between<L: Lanes>(o: &mut L, a: W, b: W) -> u32 {
    let square = squared(o, a, b);
    let near = inverse_length(o, square);
    let far = o.fm(near, square);
    words::<L>(L::sel(L::gt_spu(square, L::dup(0)), far, L::dup(0)))[0]
}

#[inline(always)]
fn squared<L: Lanes>(o: &mut L, a: W, b: W) -> L::V {
    let v = o.fs(L::v(a), L::v(b));
    let v = o.fm(v, v);
    sum(o, v)
}

/// Whether a strip to the emitter is long enough to draw.
#[inline(always)]
fn far_enough<L: Lanes>(o: &mut L, a: W, b: W) -> bool {
    let square = squared(o, a, b);
    L::w(L::gt_spu(square, L::dup(SHORT)))[0] != 0
}

/// A beam's two sides as `wide` as they are at a particle: that much further from the place
/// `part` of the way between them.
#[inline(always)]
fn sides<L: Lanes>(o: &mut L, [a, b]: [W; 2], part: W, wide: u32) -> [W; 2] {
    let (a, b, wide) = (L::v(a), L::v(b), L::dup(wide));
    let across = o.fs(b, a);
    let middle = o.fma(across, L::v(part), a);
    map!([a, b], |x| {
        let off = o.fs(x, middle);
        words::<L>(o.fma(off, wide, middle))
    })
}

#[inline(always)]
fn turned<L: Lanes>(o: &mut L, v: W, [x, y, z, _]: [W; 4]) -> W {
    words::<L>(turn(o, L::v(v), [x, y, z].map(L::v)))
}

#[inline(always)]
fn placed<L: Lanes>(o: &mut L, v: W, [x, y, z, at]: [W; 4]) -> W {
    let v = turn(o, L::v(v), [x, y, z].map(L::v));
    words::<L>(o.fa(v, L::v(at)))
}

#[inline(always)]
fn times<L: Lanes>(o: &mut L, a: W, b: W) -> W {
    words::<L>(o.fm(L::v(a), L::v(b)))
}

impl Strips<'_> {
    fn kept(&self, ls: &Ls, by: u32) -> W {
        ls.q(self.record.wrapping_add(by)).0
    }

    fn keep(&self, ls: &mut Ls, by: u32, x: W) {
        ls.set_q(self.record.wrapping_add(by), Q(x));
    }

    /// Sets every view's chip up for the strips of all batches.
    fn start(&self, c: &mut Commands, chip: u32) {
        let (d, f) = (self.d, c.fpu);
        let look = |by: u32| c.ls.w(self.look.wrapping_add(by));
        let part = c.ls.w(d.emitter.wrapping_add(0x310));
        let fade = [
            f.fm(part, d.its(c.ls, 0x1E0)),
            d.its(c.ls, 0x3A0),
            d.its(c.ls, 0x3B0),
            look(0x10),
        ];
        let ends = [0, 16, 32, 48].map(|by| look(self.p.fades + by));
        let ends = run!(f, |o| fades(o, ends));
        let mut constants = vec![(58, fade), (63, ends)];
        if d.lit(c.ls) || over_0(d.its(c.ls, 0x390)) {
            constants.push((60, c.ls.q(d.settings.wrapping_add(0x3C0)).0));
        }
        c.first_view();
        while c.next_view()[0] != 0 {
            c.material(chip);
            c.constants(&constants);
            d.programs(c, self.p.switches);
            d.textures(c, 1);
            c.formats(&LAYOUT);
            c.attributes(&[(8, d.corners), (9, d.corners)]);
        }
    }

    /// Draws the strip from the particle the record has to the one at `ends`. `shape` is its
    /// widths and pictures, and `part` what each joint is of its length, if not the same; `last`
    /// that its far end can't be seen.
    fn strip(
        &self,
        c: &mut Commands,
        ends: &[[W; 2]],
        shape: W,
        part: Option<u32>,
        colours: impl Fn(&Ls, u32) -> W,
        last: bool,
    ) {
        let f = c.fpu;
        let mut points = Vec::new();
        let mut n = None;
        for (&end, kept) in ends.iter().zip(self.p.ends) {
            let from = kept.map(|by| self.kept(c.ls, by));
            let (p, pieces) = run!(f, |o| bent(o, c.ls, from, end));
            points.extend(p);
            n = Some(n.map_or(pieces, |n| run!(f, |o| greater(o, n, pieces))));
        }
        let n = n.unwrap_or_default();
        let [joints, each] = run!(f, |o| joints(o, n, part));
        let (time, wide) = if self.beam {
            (0x20, run!(f, |o| between(o, ends[1][0], ends[0][0])))
        } else {
            (0x10, 0)
        };
        let long = [joints, self.kept(c.ls, time)[0], each, wide];
        c.first_view();
        while c.next_view()[0] != 0 {
            let view = c.view();
            let from = self.kept(c.ls, self.p.colours.wrapping_add(16 * view));
            let mut to = colours(c.ls, view);
            if last {
                to[3] = 0;
            }
            let mut constants: Vec<_> = (67..).zip(points.iter().copied()).collect();
            constants.extend([(64, from), (65, to), (66, shape), (62, long)]);
            c.constants(&constants);
            c.draw(2 * to_uint(n, 0), STRIP);
        }
    }

    /// The eight particles whose places, shapes, colours and ways are `at` these.
    fn particles(&self, c: &Commands, at: [u32; 4], n: usize, views: u32) -> Vec<Particle> {
        let (ls, f, m) = (&*c.ls, c.fpu, self.matrix);
        let q = |at: u32, i: u32| ls.q(at.wrapping_add(16 * i)).0;
        let [places, shapes, colours, ways] = at;
        let part = ls.q(self.look.wrapping_add(0x30)).0;
        let half = |i: u32| {
            c.byte(shapes.wrapping_add(2 * i)) << 8 | c.byte(shapes.wrapping_add(2 * i + 1))
        };
        let world = |v: W| run!(f, |o| placed(o, v, m));
        let way = |v: W| run!(f, |o| turned(o, v, m));
        (0..n as u32)
            .map(|i| {
                let place = world(halves(q(places, i / 2))[(i % 2) as usize]);
                let (width, look) = (from_half(half(3 * i)), half(3 * i + 1));
                let ends = if self.beam {
                    let [other, both] = halves(q(ways, i));
                    let [a, b] = two_directions(f, both).map(way);
                    let [near, far] = run!(f, |o| sides(o, [place, world(other)], part, width));
                    vec![[near, a], [far, b]]
                } else {
                    let ways = four_directions(f, q(ways, i / 4));
                    vec![[place, way(ways[(i % 4) as usize])]]
                };
                let glow = lower(from_uint(look >> 8), 6);
                let colours = (0..views)
                    .map(|v| {
                        let at = colours.wrapping_add(4 * (views * i + v));
                        let x =
                            [0, 1, 2, 3].map(|j| lower(from_uint(c.byte(at.wrapping_add(j))), 8));
                        run!(f, |o| times(o, x, [glow, glow, glow, ONE]))
                    })
                    .collect();
                Particle {
                    ends,
                    width,
                    picture: lower(from_uint((look & 0xFF) + 1), 8),
                    colours,
                }
            })
            .collect()
    }
}

/// Draws a batch's strips, `beam`s or ribbons.
pub fn strips(d: &Drawn, c: &mut Commands, chip: u32, beam: bool) {
    let w = |ls: &Ls, base: u32, by: u32| ls.w(base.wrapping_add(by));
    let s = Strips {
        d,
        p: if beam { &BEAM } else { &RIBBON },
        beam,
        record: w(c.ls, d.batch, 0x40),
        look: w(c.ls, d.light, 0x680),
        matrix: d.four(c.ls, d.shared, MATRIX),
    };
    if w(c.ls, d.shared, TRAILS_DRAWN) != 0 {
        s.start(c, chip);
    }
    let to_emitter = w(c.ls, d.holder, 0) & TO_EMITTER != 0;
    let no_more = !to_emitter && w(c.ls, d.shared, MORE_COME) == !0;
    let views = w(c.ls, d.emitter, 0x1A0);
    let list = w(c.ls, d.shared, TRAILS);
    let mut left = w(c.ls, list, 0);
    let [mut flags, mut places, mut shapes, mut colours, mut ways] =
        [0x30, 0x40, 0x50, 0x60, 0x70].map(|by| w(c.ls, list, by));
    while left != 0 {
        let n = left.min(8);
        left -= n;
        let all = s.particles(c, [places, shapes, colours, ways], n as usize, views);
        for (i, p) in (0..).zip(&all) {
            let at = flags.wrapping_add(2 * i);
            let its = c.byte(at) << 8 | c.byte(at.wrapping_add(1));
            if its & SHOWS != 0 && its & JOINED != 0 {
                let mut shape = both(s.kept(c.ls, s.p.picture), along([p.picture, 0, 0, 0], 1));
                if !beam {
                    let width = both(s.kept(c.ls, WIDTH), along([p.width, 0, 0, 0], 1));
                    shape = both(shape, along(width, 2));
                }
                let last = no_more && left == 0 && i + 1 == n;
                let seen = |_: &Ls, v: u32| p.colours.get(v as usize).copied().unwrap_or_default();
                s.strip(c, &p.ends, shape, None, seen, last);
            }
            for (end, by) in p.ends.iter().zip(s.p.ends) {
                s.keep(c.ls, by[0], end[0]);
                s.keep(c.ls, by[1], end[1]);
            }
            if !beam {
                s.keep(c.ls, WIDTH, [p.width, 0, 0, 0]);
            }
            s.keep(c.ls, s.p.picture, [p.picture, 0, 0, 0]);
            for (v, x) in (0..4).zip(&p.colours) {
                s.keep(c.ls, s.p.colours + 16 * v, *x);
            }
        }
        flags = flags.wrapping_add(288);
        places = places.wrapping_add(64);
        shapes = shapes.wrapping_add(48);
        colours = colours.wrapping_add(32 * views);
        ways = ways.wrapping_add(if beam { 128 } else { 32 });
    }
    if to_emitter && w(c.ls, d.shared, DRAWS) != 0 {
        s.last(c);
    }
}

impl Strips<'_> {
    /// The strip from the last particle to the emitter.
    fn last(&self, c: &mut Commands) {
        let mut ends: Ends = self
            .p
            .own_ends
            .iter()
            .map(|end| end.map(|by| self.kept(c.ls, by)))
            .collect();
        let own = along(self.kept(c.ls, self.p.own_picture), 1);
        let mut shape = both(self.kept(c.ls, self.p.picture), own);
        let part = if self.beam {
            if self.d.its(c.ls, 0x200) & 1 != 0 {
                ends.reverse();
            }
            0x160
        } else {
            let from = self.kept(c.ls, self.p.ends[0][0]);
            if !run!(c.fpu, |o| far_enough(o, from, ends[0][0])) {
                return;
            }
            let own = along(self.kept(c.ls, OWN_WIDTH), 1);
            let width = both(self.kept(c.ls, WIDTH), own);
            shape = both(shape, along(width, 2));
            0xF0
        };
        let part = self.kept(c.ls, part)[0];
        let seen = |ls: &Ls, v: u32| self.kept(ls, self.p.own_colours.wrapping_add(16 * v));
        self.strip(c, &ends, shape, Some(part), seen, false);
    }
}
