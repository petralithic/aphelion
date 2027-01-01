//! How far something round can go along the mesh before it touches a border (0xC4B0).

use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::mesh::{BORDERS, CLUSTER, EDGE, Mesh, along, along_rounded};
use super::{Room, no_w};
use crate::jobs::effects::ops::{NO_W, dot, fms, gt, over, root};
use crate::jobs::fields::LockMfc;
use crate::jobs::lanes::{HALF, Lanes, ONE, SIGN, run};
use crate::jobs::particles::parent::{cross, words};
use crate::jobs::spu_ops::W;

/// Less than this is no way at all.
const NONE: u32 = 0x3400_0000;
const MINUS_TWO: u32 = 0xC000_0000;
const MINUS_FOUR: u32 = 0xC080_0000;

/// What a sweep ends at: the part of the way before it, the border's nearest point, and where the
/// thing's middle is then.
#[derive(Clone, Copy)]
pub struct Touch {
    pub part: u32,
    pub border: W,
    pub middle: W,
}

/// Sweeps from `from`, with the radius in its last word, along `dir`, with the length in its. Only
/// `part` of the way counts.
#[allow(clippy::too_many_arguments)]
pub fn sweep(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    mesh: Mesh,
    mut room: Room,
    from: W,
    dir: W,
    mut part: u32,
) -> Option<Touch> {
    let clusters = mesh.on_the_way(ls, f, from, dir);
    let end = run!(f, |o| end_of(o, from, dir));
    let cluster = room.take(CLUSTER);
    let mut touch = None;
    for number in clusters {
        mesh.cluster(ls, mfc, number, cluster);
        let mut room = room;
        let borders = mesh.take(ls, mfc, &mut room, BORDERS, cluster);
        for i in 0..BORDERS.count(ls, cluster) {
            let at = borders + EDGE * i;
            let (start, edge) = (ls.q(at).0, ls.q(at + 16).0);
            let near = run!(f, |o| near(o, [from, end], dir[3], start, edge));
            let Some(far) = near else { continue };
            let met = run!(f, |o| meet(o, [from, end], [start, far], part));
            if let Some((to, border)) = met {
                part = to;
                touch = Some(Touch {
                    part,
                    border,
                    middle: run!(f, |o| middle(o, [from, end], to)),
                });
            }
        }
    }
    touch
}

#[inline(always)]
fn end_of<L: Lanes>(o: &mut L, from: W, dir: W) -> W {
    words::<L>(along(o, from, L::v(dir), L::dup(dir[3])))
}

/// Where the thing's middle is that part of the way on.
#[inline(always)]
fn middle<L: Lanes>(o: &mut L, [from, end]: [W; 2], part: u32) -> W {
    let way = o.fs(L::v(end), L::v(no_w(from)));
    let way = o.fm(way, spread_word::<L>(part));
    words::<L>(o.fa(L::v(from), L::and(way, L::v(NO_W))))
}

#[inline(always)]
fn spread_word<L: Lanes>(x: u32) -> L::V {
    super::mesh::spread::<L>(L::dup(x))
}

/// The far end of an edge, when the edge may be near enough to the way to touch.
#[inline(always)]
fn near<L: Lanes>(o: &mut L, [from, end]: [W; 2], length: u32, start: W, edge: W) -> Option<W> {
    let half = L::v([HALF, HALF, HALF, ONE]);
    let middle = o.fa(L::v(from), L::v(no_w(end)));
    let middle = o.fm(middle, half);
    let far = along_rounded(o, start, L::v(edge), L::dup(edge[3]));
    let both = o.fa(far, L::v(no_w(start)));
    let apart = fms(o, both, half, middle);
    let reach = o.fma(L::dup(length), L::dup(HALF), L::dup(edge[3]));
    let reach = o.fa(reach, L::dup(from[3]));
    let reach = o.fm(reach, reach);
    let apart = dot(o, apart, apart);
    (!gt::<L>(apart, reach)).then(|| words::<L>(far))
}

/// The part of the way before the thing touches an edge, if that's less than `part`, and where on
/// the edge (0xC390).
#[inline(always)]
fn meet<L: Lanes>(
    o: &mut L,
    [from, end]: [W; 2],
    [start, far]: [W; 2],
    part: u32,
) -> Option<(u32, W)> {
    let way = o.fs(L::v(end), L::v(no_w(from)));
    let wide = L::dup(from[3]);
    let wide = o.fm(wide, wide);
    let long = dot(o, way, way);
    let (to, border) = match side(o, from, [way, long], [start, far], wide, part)? {
        Side::Along(to, border) => (to, border),
        Side::Start => (ball(o, from, [way, long], start, wide, part)?, start),
        Side::End => (ball(o, from, [way, long], far, wide, part)?, far),
    };
    Some((L::w(L::flush(to))[0], border))
}

enum Side<V> {
    Along(V, W),
    Start,
    End,
}

/// Where the way meets the line through an edge: along the edge, or past one of its ends (0xC0D0).
#[inline(always)]
fn side<L: Lanes>(
    o: &mut L,
    from: W,
    [way, _]: [L::V; 2],
    [start, far]: [W; 2],
    wide: L::V,
    part: u32,
) -> Option<Side<L::V>> {
    let zero = L::dup(0);
    let base = L::v(no_w(start));
    let edge = o.fs(L::v(far), base);
    let apart = o.fs(L::v(from), base);
    let across = cross(o, way, edge);
    let off = cross(o, apart, edge);
    let long = dot(o, edge, edge);
    let a = dot(o, across, across);
    let c = dot(o, off, off);
    let b = dot(o, off, across);
    let to = if gt::<L>(a, L::dup(NONE)) {
        let c = o.fnms(long, wide, c);
        let a4 = o.fm(a, L::dup(MINUS_FOUR));
        let b = o.fa(b, b);
        let ac = o.fm(c, a4);
        let square = o.fma(b, b, ac);
        if gt::<L>(zero, square) {
            return None;
        }
        let per = over(o, L::dup(ONE), a);
        let half = o.fm(per, L::dup(HALF));
        let root = root(o, square);
        let enter = o.fs(L::xor(b, L::dup(SIGN)), root);
        let enter = o.fm(half, enter);
        if gt::<L>(enter, L::dup(part)) {
            return None;
        }
        if gt::<L>(zero, enter) {
            let leave = o.fs(root, b);
            let leave = o.fm(half, leave);
            if gt::<L>(zero, leave) {
                return None;
            }
            zero
        } else {
            enter
        }
    } else {
        // Along the edge: it's as far from it all the way.
        let at = dot(o, apart, edge);
        let at = over(o, at, long);
        let at = along(o, start, edge, at);
        let off = o.fs(L::v(from), at);
        let off = dot(o, off, off);
        if !gt::<L>(wide, off) {
            return None;
        }
        zero
    };
    let at = along_rounded(o, from, way, to);
    let at = o.fs(at, base);
    let at = dot(o, at, edge);
    Some(if gt::<L>(zero, at) {
        Side::Start
    } else if gt::<L>(at, long) {
        Side::End
    } else {
        let at = over(o, at, long);
        Side::Along(to, words::<L>(along_rounded(o, start, edge, at)))
    })
}

/// The part of the way before the thing touches a point (0xBF98).
#[inline(always)]
fn ball<L: Lanes>(
    o: &mut L,
    from: W,
    [way, long]: [L::V; 2],
    point: W,
    wide: L::V,
    part: u32,
) -> Option<L::V> {
    let zero = L::dup(0);
    if gt::<L>(L::dup(NONE), long) {
        return None;
    }
    let to = o.fs(L::v(point), L::v(no_w(from)));
    let c = dot(o, to, to);
    let b = dot(o, way, to);
    let c = o.fs(c, wide);
    if !gt::<L>(c, zero) {
        return Some(zero);
    }
    let a4 = o.fm(long, L::dup(MINUS_FOUR));
    let b = o.fm(b, L::dup(MINUS_TWO));
    let ac = o.fm(c, a4);
    let square = o.fma(b, b, ac);
    if gt::<L>(zero, square) {
        return None;
    }
    let per = over(o, L::dup(ONE), long);
    let root = root(o, square);
    let half = o.fm(per, L::dup(HALF));
    let enter = o.fs(L::xor(b, L::dup(SIGN)), root);
    let enter = o.fm(half, enter);
    (!gt::<L>(zero, enter) && gt::<L>(L::dup(part), enter)).then_some(enter)
}
