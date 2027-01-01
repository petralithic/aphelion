//! Where on the mesh something stands: the nearest triangle on the line up and down through it.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::mesh::{CLUSTER, EDGE, Mesh, NUMBER, SIDES, TRIANGLE, TRIANGLES, along_rounded, spread};
use super::{Job, Room, no_w, walker, with_w};
use crate::jobs::effects::ops::{self, dot, over, root};
use crate::jobs::fields::{LockMfc, byte, gt, half, set_byte, set_half};
use crate::jobs::lanes::{HALF, Lanes, ONE, SIGN, run};
use crate::jobs::particles::parent::words;
use crate::jobs::spu_ops::W;

/// A place on the mesh as the job keeps it: the way it was looked for on, which mesh, whether it's
/// outside the triangle it's nearest to, the triangle and its cluster, and the point.
pub mod spot {
    pub const SIZE: u32 = 96;
    pub const WAY: u32 = 16;
    pub const MESH: u32 = 32;
    pub const OUTSIDE: u32 = 33;
    pub const TRIANGLE: u32 = 44;
    pub const CLUSTER: u32 = 46;
    /// The triangle and the cluster together.
    pub const PLACE: u32 = 44;
    pub const POINT: u32 = 48;
}

/// Facing the way less than this, a triangle can't be stood on.
const FACING: u32 = 0x3586_37BD;
const MINUS_ONE: u32 = ONE | SIGN;
const MINUS_HALF: u32 = HALF | SIGN;
const ONE_AND_A_HALF: u32 = 0x3FC0_0000;
const SIXTEENTH: u32 = 0x3D80_0000;

/// What the search has for a triangle.
#[derive(Clone, Copy)]
struct Found {
    point: W,
    triangle: u32,
    cluster: u32,
    outside: bool,
    depth: u32,
}

/// The way down to the mesh from above a walker, whose height is in `up`'s last word.
#[inline(always)]
fn way<L: Lanes>(o: &mut L, place: W, up: W) -> [W; 2] {
    const TEN: u32 = 0x4120_0000;
    const FIVE: u32 = 0x40A0_0000;
    let (long, above) = if gt(up[3], ONE) {
        let long = o.fm(L::dup(up[3]), L::dup(TEN));
        let above = o.fm(long, L::dup(HALF));
        (words::<L>(long)[0], words::<L>(above)[0])
    } else {
        (TEN, FIVE)
    };
    let from = o.fm(L::v(up), spread::<L>(L::dup(above)));
    let from = o.fa(L::v(place), L::v(no_w(words::<L>(from))));
    let down = o.fm(L::v(up), L::v([MINUS_ONE, MINUS_ONE, MINUS_ONE, ONE]));
    let [x, y, z, _] = words::<L>(down);
    [words::<L>(from), [x, y, z, long]]
}

/// Which triangles' planes the way goes through from above, or starts nearer to than the width in
/// `from`'s last word: each one's number, and the point with how far on it is (0xB370).
#[inline(always)]
fn planes<L: Lanes>(o: &mut L, ls: &Ls, [from, dir]: [W; 2], at: u32, count: u32) -> Vec<(u32, W)> {
    let mut all = Vec::new();
    for i in 0..count {
        let plane = ls.q(at + TRIANGLE * i).0;
        let away = dot(o, L::v(from), L::v(plane));
        let away = o.fa(away, L::dup(plane[3]));
        if ops::gt::<L>(L::dup(from[3]), L::and(away, L::dup(!SIGN))) {
            all.push((i, [from[0], from[1], from[2], words::<L>(away)[0]]));
            continue;
        }
        let facing = dot(o, L::v(plane), L::v(dir));
        if ops::gt::<L>(facing, L::dup(FACING)) {
            continue;
        }
        let away = o.fm(away, L::dup(MINUS_ONE));
        let long = over(o, away, facing);
        if ops::gt::<L>(L::dup(0), long) || ops::gt::<L>(long, L::dup(dir[3])) {
            continue;
        }
        let [x, y, z, _] = words::<L>(along_rounded(o, from, L::v(dir), long));
        all.push((i, [x, y, z, words::<L>(long)[0]]));
    }
    all
}

/// How far `point` is from an edge, squared, and how much on its triangle's side.
#[inline(always)]
fn off<L: Lanes>(o: &mut L, point: W, [start, dir, inward]: [W; 3]) -> [u32; 2] {
    let v = o.fs(L::v(point), L::v(no_w(start)));
    let along = dot(o, v, L::v(dir));
    let inside = dot(o, v, L::v(inward));
    let zero = L::dup(0);
    let along = L::sel(L::gt_spu(zero, along), zero, along);
    let long = L::dup(dir[3]);
    let along = L::sel(L::gt_spu(along, long), long, along);
    let rest = o.fnms(L::v(dir), spread::<L>(along), v);
    let rest = dot(o, rest, rest);
    [words::<L>(rest)[0], words::<L>(inside)[0]]
}

/// How far a point is from the middle of the way, with how far it is from its triangle.
#[inline(always)]
fn depth<L: Lanes>(o: &mut L, dir: W, plane: W, long: u32, near: u32) -> u32 {
    let long = L::dup(long);
    let long = o.fm(long, long);
    let facing = dot(o, L::v(plane), L::v(dir));
    let off = o.fm(facing, L::dup(near));
    let square = o.fma(facing, off, long);
    let from = root(o, square);
    words::<L>(o.fma(L::dup(dir[3]), L::dup(MINUS_HALF), from))[0]
}

/// How far, squared, a point is outside a triangle by its nearest edge (0 for inside), and whether
/// it's outside any; nothing when that's more than `most`. What's nearer than `least` is inside.
fn outside(
    ls: &Ls,
    f: Fpu,
    point: W,
    [triangle, sides, edges]: [u32; 3],
    [least, most]: [u32; 2],
) -> Option<(u32, bool)> {
    let (first, count) = (half(ls, triangle + 20), half(ls, triangle + 22));
    let (mut near, mut out) = (0, false);
    for i in first..first + count {
        let side = ls.w(sides + 4 * i);
        let edge = edges + EDGE * (side & NUMBER);
        let inward = edge + 32 + 16 * (side >> 15 & 1);
        let edge = [edge, edge + 16, inward].map(|at| ls.q(at).0);
        let [off, inside] = run!(f, |o| off(o, point, edge));
        let off = if gt(inside, 0) || !gt(off, least) {
            0
        } else {
            off
        };
        if gt(off, most) {
            return None;
        }
        if gt(off, 0) && !(gt(near, 0) && gt(off, near)) {
            near = off;
        }
        out |= gt(0, inside);
    }
    Some((near, out))
}

/// Whether what was found is taken over the best so far: a point inside its triangle over one
/// outside, else the nearer by more than `step`.
fn better(best: Option<&Found>, new: &Found, step: impl Fn(u32, u32) -> bool) -> bool {
    best.is_none_or(|best| {
        (!new.outside && best.outside)
            || (new.outside == best.outside && step(best.depth, new.depth))
    })
}

/// Looks for the mesh along `dir` from `from`, which has the radius in its last word (0xB480).
#[allow(clippy::too_many_arguments)]
fn find(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    mesh: Mesh,
    mut room: Room,
    from: W,
    dir: W,
    least: u32,
) -> Option<Found> {
    let [x, y, z, radius] = from;
    let wide = f.fa(radius, radius);
    let least = if gt(wide, least) { wide } else { least };
    let most = f.fm(radius, ONE_AND_A_HALF);
    let step = f.fm(radius, SIXTEENTH);
    let above = f.fm(step, MINUS_ONE);
    let clusters = mesh.on_the_way(ls, f, from, dir);
    let from = [x, y, z, least];
    let cluster = room.take(CLUSTER);
    // The nearest to the middle of the way from there on, and from there back.
    let (mut on, mut back) = (None::<Found>, None::<Found>);
    for number in clusters {
        mesh.cluster(ls, mfc, number, cluster);
        let mut room = room;
        let triangles = mesh.take(ls, mfc, &mut room, TRIANGLES, cluster);
        let count = TRIANGLES.count(ls, cluster);
        let points = run!(f, |o| planes(o, ls, [from, dir], triangles, count));
        if points.is_empty() {
            continue;
        }
        let sides = mesh.take(ls, mfc, &mut room, SIDES, cluster);
        let edges = mesh.edges(ls, mfc, &mut room, cluster);
        for (triangle, point) in points {
            let at = triangles + TRIANGLE * triangle;
            let Some((near, outside)) = outside(ls, f, point, [at, sides, edges], [least, most])
            else {
                continue;
            };
            let plane = ls.q(at).0;
            let depth = run!(f, |o| depth(o, dir, plane, point[3], near));
            let new = Found {
                point,
                triangle,
                cluster: number,
                outside,
                depth,
            };
            if gt(above, depth) {
                if better(back.as_ref(), &new, |best, new| gt(f.fs(new, best), step)) {
                    back = Some(new);
                }
            } else if better(on.as_ref(), &new, |best, new| gt(f.fs(best, new), step)) {
                on = Some(new);
            }
        }
    }
    match (on, back) {
        (Some(on), Some(back)) if on.outside && !back.outside => Some(back),
        (None, back) => back,
        (on, _) => on,
    }
}

/// Finds the spot at `at` for a walker's place and the way up there, and whether there is one
/// (0x9B90, 0x9CB8).
#[allow(clippy::too_many_arguments)]
fn spot(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    job: &Job,
    room: Room,
    walker: u32,
    [place, up]: [u32; 2],
    at: u32,
) -> bool {
    let place = ls.q(walker + place).0;
    // How high the walker is counts for its goal too: the goal's own height isn't read.
    let up = with_w(ls.q(walker + up).0, ls.w(walker + walker::UP + 12));
    let [[x, y, z, _], dir] = run!(f, |o| way(o, place, up));
    let kind = byte(ls, walker + walker::MESH);
    let from = [x, y, z, ls.w(walker + walker::RADIUS)];
    let least = ls.w(walker + walker::PLACE + 12);
    let found = find(ls, mfc, f, job.mesh(ls, kind), room, from, dir, least);
    ls.set_q(at + spot::WAY, Q(dir));
    set_byte(ls, at + spot::MESH, kind);
    let (point, triangle, cluster, outside) = found.map_or(([0; 4], 0xFFFF, 0xFFFF, true), |s| {
        (s.point, s.triangle, s.cluster, s.outside)
    });
    ls.set_q(at + spot::POINT, Q(point));
    set_half(ls, at + spot::TRIANGLE, triangle);
    set_half(ls, at + spot::CLUSTER, cluster);
    set_byte(ls, at + spot::OUTSIDE, outside.into());
    found.is_some()
}

/// Finds where a walker stands and where it wants to go, at `start` and `goal`; whether it stands
/// on the mesh (0x9DD8).
#[allow(clippy::too_many_arguments)]
pub fn both(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    job: &Job,
    room: Room,
    walker: u32,
    [start, goal]: [u32; 2],
) -> bool {
    use walker::{ENDS, FOUND, GOAL, GOAL_UP, KEEPS, KEPT, MISSED, PLACE, UP};
    let mark = |ls: &mut Ls, at: u32, bit: u32| {
        let now = byte(ls, walker + at);
        set_byte(ls, walker + at, now | bit);
    };
    if ls.w(walker + KEPT) & KEEPS != 0 {
        // It says itself which triangles.
        mark(ls, FOUND, 3);
        let kind = byte(ls, walker + walker::MESH);
        for (spot, place, ends) in [(start, PLACE, ENDS), (goal, GOAL, ENDS + 4)] {
            let point = ls.q(walker + place);
            ls.set_q(spot + spot::POINT, point);
            let on = ls.w(walker + ends);
            ls.set_w(spot + spot::PLACE, on);
            set_byte(ls, spot + spot::MESH, kind);
        }
        let goal = ls.q(walker + GOAL);
        ls.set_q(walker + walker::NEXT, goal);
        ls.set_q(walker + walker::NEXT + 16, goal);
        return true;
    }
    let stands = spot(ls, mfc, f, job, room, walker, [PLACE, UP], start);
    mark(ls, if stands { FOUND } else { MISSED }, 1);
    if spot(ls, mfc, f, job, room, walker, [GOAL, GOAL_UP], goal) {
        let point = ls.q(goal + spot::POINT);
        let wanted = ls.q(walker + GOAL);
        mark(ls, FOUND, 2);
        ls.set_q(walker + walker::WANTED, wanted);
        let on = ls.w(goal + spot::PLACE);
        ls.set_w(walker + walker::WANTED + 12, on.rotate_left(16));
        for at in [walker::NEXT, walker::NEXT + 16, GOAL] {
            ls.set_q(walker + at, point);
        }
        stands
    } else {
        mark(ls, MISSED, 2);
        false
    }
}
