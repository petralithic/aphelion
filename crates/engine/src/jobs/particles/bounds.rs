//! How much of the world and of each view an emitter covers: the second table's functions at 20
//! (one particle, or the emitter's box), 40 (up to eight particles) and 44 (up to eight lines).

use crate::jobs::simd::map;
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

pub use super::commands::VIEW;
use super::commands::{SHARED, first_view, next_view};
use super::flight::unit;
use super::parent::{X_AXIS, face_rows, mul4, rows, set_rows, splat, turn, words};
use super::tracks::{EMITTER_AT, FRAME, MATRICES, SCALES, matrix, sel};
use crate::jobs::lanes::{HALF, Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::W;

/// The least and greatest corner of all this job's particles, and whether to keep them by view.
const LEAST: u32 = 0x2_1390;
const GREATEST: u32 = 0x2_13A0;
const BY_VIEW: u32 = 0x2_0BB0;
/// How large the particles are drawn.
const SCALE: u32 = 0x2_0C60;
/// Each view's turn from a sprite's corners to the world, 64 bytes apart.
const SPRITES: u32 = 0x2_0CC0;
/// The corners on each view's screen, 16 bytes apart.
pub const SCREEN_LEAST: u32 = 0x2_09D0;
pub const SCREEN_GREATEST: u32 = 0x2_0A10;
/// The records of the parts of the level, 144 bytes apart: each starts with its two corners.
pub const PARTS: u32 = 0x2_0790;
const HALF_DIAGONAL: u32 = 0x3FB5_04F3;

/// `v`, all four words of it, by `m`: the products added in pairs.
#[inline(always)]
pub fn by<L: Lanes>(o: &mut L, v: W, m: [L::V; 4]) -> L::V {
    let [x, y, z, w] = v.map(L::dup);
    let (a, b) = (o.fm(m[0], x), o.fm(m[1], y));
    let (a, b) = (o.fma(m[2], z, a), o.fma(m[3], w, b));
    o.fa(a, b)
}

/// The least and greatest corner of the box in `state`, turned and moved by `m` (0xE278).
#[inline(always)]
fn around<L: Lanes>(o: &mut L, state: [W; 6], scale: W, m: [W; 4]) -> (W, W) {
    let [x, y, z, place, centre, half] = state;
    let m = m.map(L::v);
    let [px, py, pz, _] = words::<L>(o.fm(L::v(place), L::v(scale)));
    let place = by(o, [px, py, pz, ONE], m);
    let [x, y, z] = map!([x, y, z], |v| by(o, v, m));
    let c = centre.map(L::dup);
    let v = o.fm(x, c[0]);
    let v = o.fma(y, c[1], v);
    let v = o.fma(z, c[2], v);
    let v = o.fa(v, place);
    let h = half.map(L::dup);
    let (x, y, z) = (o.fm(x, h[0]), o.fm(y, h[1]), o.fm(z, h[2]));
    let (more, less) = (o.fa(v, x), o.fs(v, x));
    let sides = [o.fa(more, y), o.fs(more, y), o.fs(less, y), o.fa(less, y)];
    let up = map!(sides, |s| o.fa(s, z));
    let down = map!(sides, |s| o.fs(s, z));
    let (mut low, mut high) = (up[0], up[0]);
    for x in [down[0], up[1], down[1], up[3], down[3], up[2], down[2]] {
        low = L::sel(L::gt_spu(low, x), x, low);
        high = L::sel(L::gt_spu(high, x), high, x);
    }
    (words::<L>(low), words::<L>(high))
}

/// The lesser of each number, and the greater.
#[inline(always)]
fn less<L: Lanes>(_: &mut L, a: W, b: W) -> W {
    let (a, b) = (L::v(a), L::v(b));
    L::w(L::sel(L::gt_spu(a, b), b, a))
}

#[inline(always)]
fn greater<L: Lanes>(_: &mut L, a: W, b: W) -> W {
    let (a, b) = (L::v(a), L::v(b));
    L::w(L::sel(L::gt_spu(a, b), a, b))
}

/// `place` less and more `size`.
#[inline(always)]
fn either_side<L: Lanes>(o: &mut L, place: W, size: W) -> (W, W) {
    let (place, size) = (L::v(place), L::v(size));
    (words::<L>(o.fs(place, size)), words::<L>(o.fa(place, size)))
}

#[inline(always)]
fn half_size<L: Lanes>(o: &mut L, scale: W, by: W, size: W) -> W {
    let s = o.fm(L::v(scale), L::v(by));
    let s = o.fm(s, L::v(size));
    let s = words::<L>(o.fm(s, L::dup(HALF_DIAGONAL)))[0];
    [s, s, s, 0]
}

/// One view: where the camera is, the world to its screen, and what's nearest it that is drawn.
pub struct View {
    eye: W,
    pub camera: [W; 4],
    pub screen: [W; 4],
    pub near: u32,
    sprite: [W; 4],
}

impl View {
    /// The view being gone through.
    pub fn now(ls: &Ls) -> Self {
        // The game means to pick one of two matrices here, but its mask has this one bit only.
        let other = [ls.w(0x2_12B0) & 0x1_0000; 4];
        let (view, shared) = (ls.w(VIEW), ls.w(SHARED));
        let camera = shared.wrapping_add(view << 8).wrapping_add(0x100);
        let screen = shared
            .wrapping_add(view.wrapping_mul(176))
            .wrapping_add(0x480);
        let [a, b] = [screen, screen.wrapping_add(64)].map(|at| matrix(ls, at));
        Self {
            eye: ls.q(camera.wrapping_add(0x40)).0,
            camera: matrix(ls, camera),
            screen: [0, 1, 2, 3].map(|i| sel(other, b[i], a[i])),
            near: ls.w(screen.wrapping_add(128)),
            sprite: matrix(ls, SPRITES.wrapping_add(view << 6)),
        }
    }
}

/// The two corners on the screen of a sprite at `place`, `push` nearer the eye; none if it's
/// behind the view.
#[inline(always)]
fn on_screen<L: Lanes>(o: &mut L, v: &View, place: W, push: W, corner: W) -> Option<[W; 2]> {
    let camera = mul4(o, v.camera.map(L::v), v.screen.map(L::v));
    let corner = by(o, corner, v.sprite.map(L::v));
    let corner = by(o, L::w(corner), camera);
    let to = o.fs(L::v(v.eye), L::v(place));
    let (to, _) = unit(o, to, X_AXIS);
    let at = o.fma(to, L::v(push), L::v(place));
    let at = by(o, L::w(at), camera);
    let far = L::dup(L::w(at)[3]);
    if L::w(L::gt_spu(far, L::dup(v.near)))[0] == 0 {
        return None;
    }
    let near = L::recip(far);
    let (more, less) = (o.fa(at, corner), o.fs(at, corner));
    Some([o.fm(less, near), o.fm(more, near)].map(words::<L>))
}

/// Grows the bounds at `at` by the corners `by`.
pub fn include(ls: &mut Ls, f: Fpu, at: [u32; 2], by: [W; 2]) {
    let [l, g] = at.map(|at| ls.q(at).0);
    let l = run!(f, |o| less(o, l, by[0]));
    let g = run!(f, |o| greater(o, g, by[1]));
    ls.set_q(at[0], Q(l));
    ls.set_q(at[1], Q(g));
}

/// The corners of all an emitter's particles, in the world: its box, turned as it is if that is
/// its own (the start of 0x3B60).
pub fn emitters(ls: &mut Ls, f: Fpu, emitter: u32, state: u32) -> [W; 2] {
    #[inline(always)]
    fn middle<L: Lanes>(o: &mut L, [low, high]: [W; 2], scale: W) -> [W; 2] {
        let (low, high) = (L::v(low), L::v(high));
        let half = o.fm(L::v(scale), L::dup(HALF));
        let (size, sum) = (o.fs(high, low), o.fa(high, low));
        [words::<L>(o.fm(size, half)), words::<L>(o.fm(sum, half))]
    }
    let corners = [0x130, 0x140].map(|by| ls.q(state.wrapping_add(by)).0);
    if ls.w(emitter) & 32 == 0 {
        set_rows(ls, state.wrapping_add(0x150), &corners);
        return corners;
    }
    let scale = ls.q(0x2_19E0).0;
    let [[a, b, c, _], [x, y, z, _]] = run!(f, |o| middle(o, corners, scale));
    set_rows(
        ls,
        state.wrapping_add(0x150),
        &[[x, y, z, ONE], [a, b, c, 0]],
    );
    let which = ls.w(EMITTER_AT);
    let m = matrix(ls, MATRICES.wrapping_add(which << 6));
    let scale = ls.q(SCALES.wrapping_add(which << 4)).0;
    let own = [0x30, 0x40, 0x50, 0x60, 0x150, 0x160].map(|by| ls.q(state.wrapping_add(by)).0);
    let (low, high) = run!(f, |o| around(o, own, scale, m));
    [low, high]
}

/// At 20: grows the job's bounds by a particle's, `size` large at `place`, or by the emitter's
/// box; and keeps where it is on each view's screen, if the emitter asks for that.
pub fn grow(ls: &mut Ls, f: Fpu, place: W, size: W) {
    let q = |ls: &Ls, at: u32| ls.q(at).0;
    let [emitter, state, ..] = q(ls, FRAME);
    let [scale, by] = [q(ls, SCALE), q(ls, state.wrapping_add(0xE0))];
    let half = run!(f, |o| half_size(o, scale, by, size));
    let (low, high) = if ls.w(emitter) & 32 == 0 {
        let (low, high) = run!(f, |o| either_side(o, place, half));
        set_rows(ls, state.wrapping_add(0x130), &[low, high, low, high]);
        (low, high)
    } else {
        let (low, _) = run!(f, |o| either_side(o, [0; 4], half));
        let middle = [0, 0, 0, ONE];
        set_rows(ls, state.wrapping_add(0x130), &[low, half, middle, half]);
        let which = ls.w(EMITTER_AT);
        let m = matrix(ls, MATRICES.wrapping_add(which << 6));
        let scale = q(ls, SCALES.wrapping_add(which << 4));
        let own = [0x30, 0x40, 0x50, 0x60, 0x150, 0x160].map(|by| q(ls, state.wrapping_add(by)));
        run!(f, |o| around(o, own, scale, m))
    };
    let grow = |ls: &mut Ls, least: u32, greatest: u32| {
        include(ls, f, [least, greatest], [low, high]);
    };
    grow(ls, LEAST, GREATEST);
    if ls.w(BY_VIEW) == 0 || ls.w(emitter.wrapping_add(0xF0)) != ls.w(0x1_F260) {
        return;
    }
    if ls.w(emitter) & 0x4000 != 0 {
        let push = if ls.w(emitter.wrapping_add(0x50)) == 2 {
            q(ls, ls.w(emitter.wrapping_add(0x150)).wrapping_add(0x90))
        } else {
            [0; 4]
        };
        let corner = [half[0] ^ SIGN, half[1], 0, 0];
        first_view(ls);
        while next_view(ls)[0] != 0 {
            let view = ls.w(VIEW);
            let v = View::now(ls);
            if let Some([low, high]) = run!(f, |o| on_screen(o, &v, place, push, corner)) {
                ls.set_q(SCREEN_GREATEST.wrapping_add(view << 4), Q(high));
                ls.set_q(SCREEN_LEAST.wrapping_add(view << 4), Q(low));
            }
        }
    }
    if ls.w(emitter) & 0x2000 != 0 {
        let shared = ls.w(SHARED);
        let mut i = 0;
        while ls.w(shared.wrapping_add(0x1780)) > i {
            let at = PARTS.wrapping_add(i.wrapping_mul(144));
            grow(ls, at, at.wrapping_add(16));
            i += 1;
        }
    }
}

/// The world the particles are in, and how large they and the tall ones' halves are drawn.
const WORLD: u32 = 0x2_17D0;
const SIZES: u32 = 0x2_1980;
const TALL: u32 = 0x2_1990;
/// The rows a particle's face is turned by, and a place.
const FACES: u32 = 0x2_0C20;

/// Up to eight particles.
struct Group {
    flags: W,
    places: u32,
    sizes: [W; 2],
    count: u32,
}

impl Group {
    /// The size of each one that lives, and which it is.
    fn living(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        let lives = |i: &u32| {
            let i = i % 8;
            self.flags[i as usize / 2] >> (16 - 16 * (i % 2)) & 64 != 0
        };
        (0..self.count).filter(lives).map(|i| {
            let size = self.sizes[i as usize / 4 % 2][i as usize % 4];
            (size, i)
        })
    }

    /// The size and place of each one that lives.
    fn placed<'a>(&'a self, ls: &'a Ls) -> impl Iterator<Item = (u32, W)> + 'a {
        let at = |i: u32| ls.q(self.places.wrapping_add(16 * i)).0;
        self.living().map(move |(size, i)| (size, at(i)))
    }
}

/// Whether the emitter asks for its corners in each view, and its `kind` of drawing is loaded.
fn by_view(ls: &Ls, emitter: u32, kind: u32) -> bool {
    ls.w(emitter) & 0x4000 != 0 && ls.w(BY_VIEW) != 0 && kind == ls.w(0x1_F280)
}

/// Goes through the views, growing the corners each has so far by `f`.
fn grow_views(ls: &mut Ls, mut f: impl FnMut(&Ls, &View, [W; 2]) -> [W; 2]) {
    first_view(ls);
    while next_view(ls)[0] != 0 {
        let by = ls.w(VIEW) << 4;
        let v = View::now(ls);
        let [least, greatest] = [SCREEN_LEAST, SCREEN_GREATEST].map(|at| at.wrapping_add(by));
        let so_far = [least, greatest].map(|at| ls.q(at).0);
        let [low, high] = f(ls, &v, so_far);
        ls.set_q(least, Q(low));
        ls.set_q(greatest, Q(high));
    }
}

/// How a group's particles stand in a view.
enum Stand {
    /// Flat to the screen.
    Flat,
    /// As tall as they're wide, twice over, times this.
    Tall(W),
    /// Each turned by these rows.
    Turned([W; 3]),
}

/// The corners so far, grown to take in `low` and `high` unless `hide` or they're off the screen.
#[inline(always)]
fn widen<L: Lanes>([least, greatest]: [L::V; 2], [low, high]: [L::V; 2], hide: bool) -> [L::V; 2] {
    let left = L::w(L::gt_spu(L::dup(ONE | SIGN), high));
    let right = L::w(L::gt_spu(low, L::dup(ONE)));
    if hide || left[0] | left[1] | right[0] | right[1] != 0 {
        return [least, greatest];
    }
    [
        L::sel(L::gt_spu(least, low), low, least),
        L::sel(L::gt_spu(greatest, high), greatest, high),
    ]
}

/// A view's two corners on the screen after a group's particles.
#[inline(always)]
fn group_on_screen<L: Lanes>(
    o: &mut L,
    (ls, g, v): (&Ls, &Group, &View),
    stand: &Stand,
    corner: W,
    so_far: [W; 2],
) -> [W; 2] {
    let camera = mul4(o, v.camera.map(L::v), v.screen.map(L::v));
    let world = matrix(ls, WORLD).map(L::v);
    let sprite = v.sprite.map(L::v);
    let corner = by(o, corner, sprite);
    let mut so_far = so_far.map(L::v);
    for (size, place) in g.placed(ls) {
        let at = by(o, place, world);
        let signed = [size ^ SIGN, size, SIGN, 0];
        match stand {
            Stand::Flat => {
                let at = o.fs(at, corner);
                let at = by(o, L::w(at), camera);
                let out = by(o, signed, sprite);
                let out = by(o, L::w(out), camera);
                let (seen, hide) = shown(o, at, out, v.near);
                so_far = widen::<L>(so_far, seen, hide);
            }
            Stand::Tall(by_this) => {
                let by_this = L::v(*by_this);
                let up = o.fa(sprite[2], L::dup(0));
                let up = o.fm(up, by_this);
                let up = o.fm(up, L::v([size, size, size, 0]));
                let ends = [o.fa(at, up), o.fs(at, up)];
                let out = by(o, signed, sprite);
                let out = o.fm(out, by_this);
                let out = by(o, L::w(out), camera);
                let [top, bottom] = map!(ends, |at| {
                    let at = o.fs(at, corner);
                    let at = by(o, L::w(at), camera);
                    shown(o, at, out, v.near)
                });
                // Only the top is looked at for being behind the view.
                let ([low, high], hide) = top;
                let [lower, higher] = bottom.0;
                let low = L::sel(L::gt_spu(lower, low), low, lower);
                let high = L::sel(L::gt_spu(higher, high), higher, high);
                so_far = widen::<L>(so_far, [low, high], hide);
            }
            Stand::Turned(rows) => {
                let rows = rows.map(L::v);
                let at = o.fs(at, corner);
                let [size, ..] = words::<L>(o.fm(L::dup(size), L::dup(ONE)));
                let mut seen: Option<[L::V; 2]> = None;
                let mut signs = [SIGN, 0, SIGN, 0];
                let mut way = [size, size, 0, 0];
                for _ in 0..4 {
                    way = [0, 1, 2, 3].map(|i| way[i] ^ signs[i]);
                    signs.rotate_left(1);
                    let out = turn(o, L::v(way), rows);
                    let p = o.fa(out, at);
                    let p = by(o, L::w(p), camera);
                    let (near, far) = (L::dup(v.near), L::dup(L::w(p)[3]));
                    let behind = L::w(L::gt_spu(near, far))[0] != 0;
                    let near = L::recip(if behind { near } else { far });
                    let p = L::flush(o.fm(p, near));
                    // The first corner in front of the view starts the box; from then on all count.
                    seen = match seen {
                        None if behind => None,
                        None => Some([p, p]),
                        Some([low, high]) => Some([
                            L::sel(L::gt_spu(low, p), p, low),
                            L::sel(L::gt_spu(high, p), high, p),
                        ]),
                    };
                }
                if let Some(seen) = seen {
                    so_far = widen::<L>(so_far, seen, false);
                }
            }
        }
    }
    so_far.map(L::w)
}

/// `at` less and more `out` on the screen, and whether it's behind the view.
#[inline(always)]
fn shown<L: Lanes>(o: &mut L, at: L::V, out: L::V, near: u32) -> ([L::V; 2], bool) {
    let far = L::dup(L::w(at)[3]);
    let by = L::recip(far);
    let (more, less) = (o.fa(at, out), o.fs(at, out));
    let behind = L::w(L::gt_spu(L::dup(near), far))[0] != 0;
    ([o.fm(less, by), o.fm(more, by)].map(L::flush), behind)
}

/// `place` less and more `size` in every direction, and the corners so far grown to take them in.
#[inline(always)]
fn take_in<L: Lanes>(o: &mut L, [low, high]: [W; 2], size: u32, place: W) -> [W; 2] {
    let (place, size) = (L::v(place), L::dup(size));
    let (more, less) = (o.fa(place, size), o.fs(place, size));
    let (low, high) = (L::v(low), L::v(high));
    let low = L::sel(L::gt_spu(low, less), less, low);
    let high = L::sel(L::gt_spu(more, high), more, high);
    [low, high].map(L::w)
}

#[inline(always)]
fn times<L: Lanes>(o: &mut L, x: W, y: W) -> W {
    words::<L>(o.fm(L::v(x), L::v(y)))
}

/// The rows the emitter's particles are turned by when all face one way.
#[inline(always)]
fn whole_turn<L: Lanes>(o: &mut L, own: [W; 4], faces: [W; 4]) -> [W; 4] {
    mul4(o, own.map(L::v), faces.map(L::v)).map(words::<L>)
}

/// At 40: grows the emitter's bounds by those of `count` particles at `places` that live by
/// `flags`, `sizes` large, and the screen's corners in each view if the emitter asks for that.
pub fn cover(ls: &mut Ls, f: Fpu, flags: W, [places, sizes, count]: [u32; 3]) {
    let q = |ls: &Ls, at: u32| ls.q(at).0;
    let [emitter, state, ..] = q(ls, FRAME);
    let settings = ls.w(emitter.wrapping_add(0x150));
    let scale = q(ls, SIZES);
    let sizes = [sizes, sizes.wrapping_add(16)].map(|at| {
        let size = q(ls, at);
        run!(f, |o| times(o, size, scale))
    });
    let g = Group {
        flags,
        places,
        sizes,
        count,
    };
    let box_at = state.wrapping_add(0x130);
    let mut corners = [q(ls, box_at), q(ls, box_at.wrapping_add(16))];
    for (size, place) in g.placed(ls) {
        corners = run!(f, |o| take_in(o, corners, size, place));
    }
    set_rows(ls, box_at, &corners);

    let kind = ls.w(settings.wrapping_add(0x20));
    let stand = if ls.w(settings) == 5 {
        Stand::Tall(q(ls, TALL))
    } else if kind == 47 {
        let (own, faces) = (matrix(ls, state.wrapping_add(0x30)), matrix(ls, FACES));
        let [a, b, c, _] = run!(f, |o| whole_turn(o, own, faces));
        let face = ls.w(settings.wrapping_add(0x140));
        Stand::Turned(face_rows(face, [a, b, c], rows(ls, FACES)))
    } else {
        Stand::Flat
    };
    if !by_view(ls, emitter, kind) {
        return;
    }
    let corner = [0, 0, q(ls, settings.wrapping_add(0x130))[2], 0];
    grow_views(ls, |ls, v, so_far| {
        run!(f, |o| group_on_screen(
            o,
            (ls, &g, v),
            &stand,
            corner,
            so_far
        ))
    });
}

/// The corners so far, grown to take in a line's two ends and `size` round them.
#[inline(always)]
fn take_in_line<L: Lanes>(o: &mut L, [low, high]: [W; 2], size: u32, ends: [W; 2]) -> [W; 2] {
    let ([a, b], size) = (ends.map(L::v), L::dup(size));
    let more = L::gt_spu(a, b);
    let (greater, less) = (L::sel(more, a, b), L::sel(more, b, a));
    let (greater, less) = (o.fa(greater, size), o.fs(less, size));
    let (low, high) = (L::v(low), L::v(high));
    let high = L::sel(L::gt_spu(greater, high), greater, high);
    let low = L::sel(L::gt_spu(low, less), less, low);
    [low, high].map(L::w)
}

/// A view's two corners on the screen after a group's lines, whose other ends are at `others`.
#[inline(always)]
fn lines_on_screen<L: Lanes>(
    o: &mut L,
    (ls, g, v): (&Ls, &Group, &View),
    others: u32,
    corner: W,
    so_far: [W; 2],
) -> [W; 2] {
    let camera = mul4(o, v.camera.map(L::v), v.screen.map(L::v));
    let world = matrix(ls, WORLD).map(L::v);
    let sprite = v.sprite.map(L::v);
    let corner = by(o, corner, sprite);
    let near = L::dup(v.near);
    let mut so_far = so_far.map(L::v);
    for (size, i) in g.living() {
        let out = by(o, [size ^ SIGN, size, SIGN, 0], sprite);
        let out = by(o, L::w(out), camera);
        let [a, b] = map!([g.places, others], |at| {
            let at = by(o, ls.q(at.wrapping_add(16 * i)).0, world);
            let at = o.fs(at, corner);
            by(o, L::w(at), camera)
        });
        let depth = splat::<3, L>;
        let a_far = L::w(L::gt_spu(depth(a), depth(b)))[0] != 0;
        let (far, close) = if a_far { (a, b) } else { (b, a) };
        let behind = |x: L::V| L::w(L::gt_spu(near, depth(x)))[0] != 0;
        // An end behind the view is moved along the line to where the view starts.
        let close = if behind(close) {
            let line = o.fs(close, far);
            let past = o.fs(depth(close), near);
            let part = o.fm(L::recip(depth(line)), past);
            o.fnms(line, part, close)
        } else {
            close
        };
        let [near_box, far_box] = map!([close, far], |at| {
            let by = L::recip(depth(at));
            let (more, less) = (o.fa(at, out), o.fs(at, out));
            [o.fm(less, by), o.fm(more, by)].map(L::flush)
        });
        let low = L::sel(L::gt_spu(near_box[0], far_box[0]), far_box[0], near_box[0]);
        let high = L::sel(L::gt_spu(near_box[1], far_box[1]), near_box[1], far_box[1]);
        so_far = widen::<L>(so_far, [low, high], behind(far));
    }
    so_far.map(L::w)
}

/// At 44: [`cover`] for lines from `places` to `others`, `sizes` thick as they are.
pub fn cover_lines(ls: &mut Ls, f: Fpu, flags: W, [places, others, sizes, count]: [u32; 4]) {
    let q = |ls: &Ls, at: u32| ls.q(at).0;
    let [emitter, state, ..] = q(ls, FRAME);
    let g = Group {
        flags,
        places,
        sizes: [sizes, sizes.wrapping_add(16)].map(|at| q(ls, at)),
        count,
    };
    let box_at = state.wrapping_add(0x130);
    let mut corners = [q(ls, box_at), q(ls, box_at.wrapping_add(16))];
    for (size, i) in g.living() {
        let ends = [places, others].map(|at| q(ls, at.wrapping_add(16 * i)));
        corners = run!(f, |o| take_in_line(o, corners, size, ends));
    }
    set_rows(ls, box_at, &corners);
    let settings = ls.w(emitter.wrapping_add(0x150));
    if !by_view(ls, emitter, ls.w(settings.wrapping_add(0x20))) {
        return;
    }
    let corner = [0, 0, q(ls, settings.wrapping_add(0x130))[2], 0];
    grow_views(ls, |ls, v, so_far| {
        run!(f, |o| lines_on_screen(
            o,
            (ls, &g, v),
            others,
            corner,
            so_far
        ))
    });
}
