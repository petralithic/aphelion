//! The two meshes that things walk on: clusters of triangles, the edges between them, and the boxes
//! round them. What's needed comes from main memory a cluster at a time.

use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::{Room, no_w};
use crate::jobs::effects::ops::over;
use crate::jobs::fields::{LockMfc, half};
use crate::jobs::lanes::{Lanes, ONE, SIGN, run};
use crate::jobs::physics::load::{get, get_as};
use crate::jobs::spu_ops::W;

/// About 1e-5, and more than any way is long.
const LEVEL: u32 = 0x3727_C5AC;
const FAR: u32 = 0x5F80_0000;
const BOX: u32 = 32;

/// The parts of a mesh: where its address is in the mesh's part of the job's data, the size of one,
/// and which of the cluster's halfwords is its first and which how many there are.
#[derive(Clone, Copy)]
pub struct Part {
    base: u32,
    size: u32,
    first: u32,
    count: u32,
}

impl Part {
    const fn new(base: u32, size: u32, first: u32, count: u32) -> Self {
        Self {
            base,
            size,
            first,
            count,
        }
    }
    /// How many the cluster at `cluster` has.
    pub fn count(self, ls: &Ls, cluster: u32) -> u32 {
        half(ls, cluster + self.count)
    }
}

/// A plane, the edges' numbers and the middle.
pub const TRIANGLES: Part = Part::new(24, TRIANGLE, 0, 16);
/// The triangles' edges: a number in the cluster, and in the top bit which side of it they're on.
pub const SIDES: Part = Part::new(20, 4, 2, 18);
/// Which of the mesh's shared edges are the cluster's.
pub const SHARED: Part = Part::new(36, 2, 4, 24);
/// The edges between its own triangles, and what each is between.
pub const OWN: Part = Part::new(4, EDGE, 6, 22);
pub const OWN_LINKS: Part = Part::new(12, LINK, 6, 22);
/// The edges with nothing beyond them.
pub const BORDERS: Part = Part::new(0, EDGE, 8, 20);

pub const TRIANGLE: u32 = 48;
pub const EDGE: u32 = 64;
pub const LINK: u32 = 16;
pub const CLUSTER: u32 = 32;
const CLUSTERS: u32 = 28;
const SHARED_EDGES: u32 = 8;
const SHARED_LINKS: u32 = 16;
/// The bits of a shared edge's number.
pub const NUMBER: u32 = 0x7FFF;

#[derive(Clone, Copy)]
pub struct Mesh {
    /// Its part of the job's data, and its boxes in local store.
    pub data: u32,
    pub boxes: u32,
    pub count: u32,
}

impl Mesh {
    fn base(self, ls: &Ls, part: u32) -> u32 {
        ls.w(self.data + part)
    }

    /// Brings a part of the cluster at `cluster` (0x3CE0, 0x3D80, 0x3E08, 0x3EA0, 0x3F38, 0x3FD8).
    pub fn bring(self, ls: &mut Ls, mfc: &mut dyn LockMfc, part: Part, cluster: u32, to: u32) {
        let first = half(ls, cluster + part.first);
        let from = self.base(ls, part.base).wrapping_add(first * part.size);
        let size = (part.count(ls, cluster) * part.size + 15) & !15;
        get_as(ls, mfc, to, from, size, 0);
    }

    /// [`Self::bring`]s a part to room taken for it.
    pub fn take(
        self,
        ls: &mut Ls,
        mfc: &mut dyn LockMfc,
        room: &mut Room,
        part: Part,
        cluster: u32,
    ) -> u32 {
        let to = room.take((part.count(ls, cluster) * part.size + 15) & !15);
        self.bring(ls, mfc, part, cluster, to);
        to
    }

    /// Brings the cluster of that number (0x4050).
    pub fn cluster(self, ls: &mut Ls, mfc: &mut dyn LockMfc, number: u32, to: u32) {
        let from = self.base(ls, CLUSTERS).wrapping_add(CLUSTER * number);
        get_as(ls, mfc, to, from, CLUSTER, 0);
    }

    /// Where a shared edge is in main memory, and one of the mesh's own.
    pub fn shared_edge(self, ls: &Ls, number: u32) -> u32 {
        self.base(ls, SHARED_EDGES).wrapping_add(EDGE * number)
    }
    pub fn shared_link(self, ls: &Ls, number: u32) -> u32 {
        self.base(ls, SHARED_LINKS).wrapping_add(LINK * number)
    }
    pub fn own_edge(self, ls: &Ls, number: u32) -> u32 {
        self.base(ls, OWN.base).wrapping_add(EDGE * number)
    }

    /// Brings all the edges of a cluster, in the order [`SIDES`] numbers them: the shared ones, its
    /// own and the borders (0x4698 and what follows it).
    pub fn edges(self, ls: &mut Ls, mfc: &mut dyn LockMfc, room: &mut Room, cluster: u32) -> u32 {
        let [shared, own, borders] = [SHARED, OWN, BORDERS].map(|p| p.count(ls, cluster));
        let numbers = self.take(ls, mfc, room, SHARED, cluster);
        let to = room.take((shared + own + borders) * EDGE);
        for i in 0..shared {
            let from = self.shared_edge(ls, half(ls, numbers + 2 * i) & NUMBER);
            get(ls, mfc, to + EDGE * i, from, EDGE);
        }
        self.bring(ls, mfc, OWN, cluster, to + EDGE * shared);
        self.bring(ls, mfc, BORDERS, cluster, to + EDGE * (shared + own));
        to
    }

    /// The clusters whose boxes the way from `from` along `dir` goes through, by number. The last
    /// words are how wide and how long it is (0x4118).
    pub fn on_the_way(self, ls: &Ls, f: Fpu, from: W, dir: W) -> Vec<u32> {
        let mut all = Vec::new();
        for first in (0..self.count).step_by(4) {
            let boxes = std::array::from_fn(|i| {
                let at = self.boxes + BOX * (first + i as u32);
                [ls.q(at).0, ls.q(at + 16).0]
            });
            let through = run!(f, |o| through(o, boxes, from, dir));
            all.extend(
                (first..self.count)
                    .zip(through)
                    .filter_map(|(i, m)| (m != 0).then_some(i)),
            );
        }
        all
    }
}

/// Which of four boxes, each a middle and half its size, a way goes through.
#[inline(always)]
fn through<L: Lanes>(o: &mut L, boxes: [[W; 2]; 4], from: W, dir: W) -> W {
    let middle = L::tr(boxes.map(|b| L::v(b[0])));
    let size = L::tr(boxes.map(|b| L::v(b[1])));
    let zero = L::dup(0);
    let wide = L::dup(from[3]);
    let mut near = L::dup(FAR | SIGN);
    let mut far = L::dup(FAR);
    let mut inside = L::dup(!0);
    for i in 0..3 {
        let (at, along) = (L::dup(from[i]), dir[i]);
        let least = o.fs(middle[i], size[i]);
        let least = o.fs(least, wide);
        let most = o.fa(middle[i], size[i]);
        let most = o.fa(most, wide);
        // Level with the sides it must be between them already.
        if L::w(L::gt_spu(L::dup(LEVEL), L::dup(along & !SIGN)))[0] != 0 {
            let within = L::and(L::gt_spu(at, least), L::gt_spu(most, at));
            inside = L::and(inside, within);
            continue;
        }
        let per = over(o, L::dup(ONE), L::dup(along));
        let a = o.fs(least, at);
        let a = o.fm(a, per);
        let b = o.fs(most, at);
        let b = o.fm(b, per);
        let first = L::gt_spu(a, b);
        let (enter, leave) = (L::sel(first, b, a), L::sel(first, a, b));
        near = L::sel(L::gt_spu(enter, near), enter, near);
        far = L::sel(L::gt_spu(leave, far), far, leave);
    }
    let long = L::dup(dir[3]);
    let missed = L::or(
        L::or(L::gt_spu(near, long), L::gt_spu(near, far)),
        L::gt_spu(zero, far),
    );
    L::w(L::sel(missed, zero, inside))
}

/// `length` in the first three words and 1 in the last, which a direction with its own length in the
/// last word is multiplied by.
#[inline(always)]
pub fn spread<L: Lanes>(length: L::V) -> L::V {
    L::sel(L::v(crate::jobs::effects::ops::NO_W), length, L::dup(ONE))
}

/// The point `length` along `dir` from `start`; its last word is `dir`'s.
#[inline(always)]
pub fn along<L: Lanes>(o: &mut L, start: W, dir: L::V, length: L::V) -> L::V {
    o.fma(dir, spread::<L>(length), L::v(no_w(start)))
}

/// [`along`], rounded before it's added.
#[inline(always)]
pub fn along_rounded<L: Lanes>(o: &mut L, start: W, dir: L::V, length: L::V) -> L::V {
    let way = o.fm(dir, spread::<L>(length));
    o.fa(way, L::v(no_w(start)))
}
