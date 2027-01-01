//! The drawing module whose particles are curves (0x28A00, BCBD80): each from the holder to the
//! emitter by two points of its own. The programs bend them, so a curve is only constants and how
//! many corners to draw.

use crate::jobs::simd::map;
use perihelion_runtime::spu::ls::Ls;

use super::commands::Commands;
use super::draw::{Drawn, STRIP, TRAILS, TRAILS_DRAWN, over_0, placed};
use super::pack::{self, halves, vectors};
use super::parent::{face_out, inverse_length, lower, pieces, rows, sum, words};
use crate::jobs::fields::{from_uint, to_uint};
use crate::jobs::lanes::{Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::{Regs, W};

/// In the settings' first word: a curve has another beside it.
const TWO_SIDED: u32 = 0x40_0000;
const LEAST: u32 = 0x3A83_126E;
const THIRD: u32 = 0x3EAA_AAAA;
const TWO_THIRDS: u32 = 0x3F2A_AAAA;
/// A particle that is drawn, in its flags.
const DRAWN: u32 = 0x40;
/// Eight particles' bytes in the lists of flags, points, sizes and first points.
const FLAGS: u32 = 288;
const POINTS: u32 = 64;
const SIZES: u32 = 48;

/// What a curve fades by at its ends: from `at` over `over`.
#[inline(always)]
fn ends<L: Lanes>(o: &mut L, at: [u32; 2], over: [u32; 2]) -> W {
    let one = L::dup(ONE);
    let less = L::dup(LEAST);
    let start = o.fs(L::dup(at[0]), less);
    let end = o.fs(one, L::dup(at[1]));
    let end = o.fa(end, less);
    let mut part = |x: u32, of: u32| {
        let x = L::dup(x);
        let x = L::sel(L::gt_spu(x, less), x, less);
        let near = L::recip(x);
        let q = o.fm(L::dup(of), near);
        let rest = o.fnms(q, x, L::dup(of));
        words::<L>(o.fma(rest, near, q))[0]
    };
    let [a, b] = [part(over[0], ONE), part(over[1], ONE | SIGN)];
    [words::<L>(start)[0], a, words::<L>(end)[0], b]
}

/// How far `b` is from `a`.
#[inline(always)]
fn distance<L: Lanes>(o: &mut L, a: W, b: W) -> W {
    let d = o.fs(L::v(b), L::v(a));
    let square = o.fm(d, d);
    let square = sum(o, square);
    let near = inverse_length(o, square);
    let long = o.fm(near, square);
    words::<L>(L::sel(L::gt_spu(square, L::dup(0)), long, L::dup(0)))
}

/// How many pieces a curve takes, and `step` over one less than that.
#[inline(always)]
fn joints<L: Lanes>(o: &mut L, ls: &Ls, curve: [W; 4], long: W, step: W) -> [u32; 3] {
    let n = pieces(o, ls, curve.map(L::v), L::v(long));
    let less = o.fs(n, L::dup(ONE));
    let step = o.fm(L::v(step), L::recip(less));
    [L::w(n)[0], words::<L>(less)[0], words::<L>(step)[0]]
}

/// A curve's `width` at its two ends, and the curve beside it: `curve` further along `way`, by
/// twice the width there.
#[inline(always)]
fn beside<L: Lanes>(
    o: &mut L,
    curve: [W; 4],
    way: W,
    width: u32,
    by: [u32; 2],
) -> ([u32; 2], [W; 4]) {
    let way = L::v(way);
    let widths = map!(by, |by| o.fm(L::dup(width), L::dup(by)));
    let [first, last] = map!(widths, |w| {
        let twice = words::<L>(o.fm(w, L::dup(0x4000_0000)))[0];
        L::dup(twice & !SIGN)
    });
    let more = o.fs(last, first);
    let second = o.fma(more, L::dup(THIRD), first);
    let third = o.fma(more, L::dup(TWO_THIRDS), first);
    let [a, b, c, d] = curve.map(L::v);
    let other =
        map!(
            [(a, first), (b, second), (c, third), (d, last)],
            |(p, w)| words::<L>(o.fma(way, w, p))
        );
    (widths.map(|w| words::<L>(w)[0]), other)
}

/// `colour` with its light by `glow`, by each of `by`.
#[inline(always)]
fn lights<L: Lanes>(o: &mut L, colour: W, glow: u32, by: [W; 2]) -> [W; 2] {
    let colour = o.fm(L::v(colour), L::v([glow, glow, glow, ONE]));
    map!(by, |by| words::<L>(o.fm(colour, L::v(by))))
}

/// What the views have in common, set for each of them.
fn settings(d: &Drawn, c: &mut Commands, look: u32, two_sided: bool) {
    let ends_at = [0x60, 0xA0].map(|by| c.ls.w(look.wrapping_add(by)));
    let over = [0x70, 0xB0].map(|by| c.ls.w(look.wrapping_add(by)));
    let part = c.ls.w(d.emitter.wrapping_add(0x310));
    let fade = [
        c.fpu.fm(part, d.its(c.ls, 0x1E0)),
        d.its(c.ls, 0x3A0),
        d.its(c.ls, 0x3B0),
        c.ls.w(look.wrapping_add(0x20)),
    ];
    let [from, to] = whole_way(d, c.ls);
    let mut constants = vec![
        (67, from),
        (70, to),
        (58, fade),
        (63, run!(c.fpu, |o| ends(o, ends_at, over))),
    ];
    if d.lit(c.ls) || over_0(d.its(c.ls, 0x390)) {
        constants.push((60, c.ls.q(d.settings.wrapping_add(0x3C0)).0));
    }
    let chip = d.its(c.ls, 0x1F0);
    c.first_view();
    while c.next_view()[0] != 0 {
        c.material(chip);
        c.constants(&constants);
        d.programs(c, if two_sided { 0x30 } else { 0x50 });
        d.textures(c, 1);
        c.formats(&[[8, 3, 1, 2, 2, 1], [9, 3, 1, 2, 2, 0]]);
        c.attributes(&[(8, d.corners), (9, d.corners)]);
    }
}

/// Where the curves start, at the holder, and end, at the emitter.
fn whole_way(d: &Drawn, ls: &Ls) -> [W; 2] {
    [
        ls.q(d.holder.wrapping_add(0xB0)).0,
        ls.q(d.emitter.wrapping_add(0x190)).0,
    ]
}

pub(super) fn curves(d: &Drawn, c: &mut Commands) {
    let look = c.ls.w(d.light.wrapping_add(0x680));
    let two_sided = d.its(c.ls, 0) & TWO_SIDED != 0;
    if c.ls.w(d.shared.wrapping_add(TRAILS_DRAWN)) != 0 {
        settings(d, c, look, two_sided);
    }

    let list = c.ls.w(d.shared.wrapping_add(TRAILS));
    let its = |ls: &Ls, by: u32| ls.w(list.wrapping_add(by));
    let [mut flags, mut seconds, mut sizes, mut colours, mut thirds] =
        [0x30, 0x40, 0x50, 0x60, 0x70].map(|by| its(c.ls, by));
    let [from, to] = whole_way(d, c.ls);
    let long = run!(c.fpu, |o| distance(o, to, from));
    let face = c.ls.w(look.wrapping_add(0x30));
    let way = face_out(
        face,
        rows(c.ls, d.emitter.wrapping_add(0x120)),
        rows(c.ls, d.shared.wrapping_add(0x1D0)),
    );
    let matrix = d.shared_matrix(c.ls);
    let q = |ls: &Ls, by: u32| ls.q(look.wrapping_add(by)).0;
    let step = q(c.ls, 0x10);
    let widths = [q(c.ls, 0x50)[0], q(c.ls, 0x90)[0]];
    let ends = [q(c.ls, 0x40), q(c.ls, 0x80)];
    // A particle's colours are a view's each. They're made into floats below the commands' line.
    let views = c.ls.w(d.emitter.wrapping_add(0x1A0));
    let floats = c.line.wrapping_sub(512);

    let mut left = its(c.ls, 0);
    while left != 0 {
        let n = left.min(8);
        left -= n;
        let points = vectors(c.ls, thirds, 0);
        let mut r: Regs = [[0; 4]; 128];
        r[3] = [colours; 4];
        r[4] = [views.wrapping_mul(8); 4];
        r[5] = [floats; 4];
        r[6] = [32; 4];
        pack::call(c.ls, &mut r, c.fpu, 0x5C);
        for i in 0..n {
            let drawn = c.byte(flags.wrapping_add(2 * i + 1));
            if drawn & DRAWN == 0 {
                continue;
            }
            let two = halves(c.ls.q(seconds.wrapping_add(16 * (i / 2))).0);
            let second = two[(i & 1) as usize];
            let along = second[3];
            let [second, third] =
                [second, points[i as usize]].map(|p| run!(c.fpu, |o| placed(o, p, matrix)));
            let size = sizes.wrapping_add(6 * i);
            let [a, b, glow, shade] = [0, 1, 2, 3].map(|j| c.byte(size.wrapping_add(j)));
            let width = pack::from_half(a << 8 | b);
            let glow = lower(from_uint(glow), 6);
            let shade = lower(from_uint(shade + 1), 8);

            let curve = [from, second, third, to];
            let [n, last, step] = run!(c.fpu, |o| joints(o, c.ls, curve, long, step));
            let corners = to_uint(n, 0) << 1;
            let (widths, other) = run!(c.fpu, |o| beside(o, curve, way, width, widths));
            c.first_view();
            while c.next_view()[0] != 0 {
                let at = i.wrapping_mul(views).wrapping_add(c.view());
                let colour = c.ls.q(floats.wrapping_add(16 * at)).0;
                let [near, far] = run!(c.fpu, |o| lights(o, colour, glow, ends));
                c.constants(&[
                    (68, second),
                    (69, third),
                    (64, near),
                    (65, far),
                    (66, [shade, shade, widths[0], widths[1]]),
                    (62, [last, along, step, 0]),
                ]);
                if two_sided {
                    c.constants(&[
                        (71, other[0]),
                        (72, other[1]),
                        (73, other[2]),
                        (74, other[3]),
                    ]);
                }
                c.draw(corners, STRIP);
            }
        }
        flags = flags.wrapping_add(FLAGS);
        seconds = seconds.wrapping_add(POINTS);
        sizes = sizes.wrapping_add(SIZES);
        thirds = thirds.wrapping_add(SIZES);
        colours = colours.wrapping_add(views << 5);
    }
}
