//! The way over the mesh from one triangle to another, the nearest there is by the middles of the
//! edges between them (0x9418).
//!
//! The clusters are brought as the search comes to them. Each triangle is entered at a point of the
//! edge it's come over; the way's length to there and straight on to the goal is what it's ordered
//! by. What the way climbs is counted by itself, and there's a most and a least it may be.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::follow::{MOST_STEPS, step};
use super::mesh::{
    CLUSTER, EDGE, LINK, Mesh, NUMBER, OWN, OWN_LINKS, SHARED, SIDES, TRIANGLE, TRIANGLES,
    along_rounded, spread,
};
use super::{Room, no_w};
use crate::jobs::effects::ops::{dot, fms, gt as over_it, length, over};
use crate::jobs::fields::{LockMfc, gt, half, set_byte, set_half};
use crate::jobs::lanes::{HALF, Lanes, ONE, run};
use crate::jobs::particles::parent::words;
use crate::jobs::physics::load::get_as;
use crate::jobs::spu_ops::W;

const LEVEL: u32 = 0x3727_C5AC;
const MINUS_ONE: u32 = 0xBF80_0000;

const MOST_CLUSTERS: usize = 64;
const MOST_TRIANGLES: usize = 768;
const MOST_EDGES: usize = 768;
const MOST_SIDES: usize = 1024;

/// What a walker can do, and where it goes.
pub struct Trip {
    pub start: Spot,
    pub goal: Spot,
    pub radius: u32,
    /// Whether an edge must be wide enough for it.
    pub wide: bool,
    /// The least and the most it may climb in all, and how steep something is that counts.
    pub least: u32,
    pub most: u32,
    pub steep: [u32; 2],
}

#[derive(Clone, Copy)]
pub struct Spot {
    pub cluster: u32,
    pub triangle: u32,
    pub point: W,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    New,
    /// To go on from, with when it was put there.
    Open(u32),
    Done,
}

/// A triangle.
struct Node {
    /// Its middle, and in the last word how much the way there climbs.
    middle: W,
    /// Where it's entered, and how long the way there is.
    entry: W,
    /// The way's length with what's left; less than 0 before there is one.
    whole: u32,
    from: Option<u16>,
    over: Option<u16>,
    depth: u8,
    state: State,
    /// Its edges, in [`Graph::sides`].
    sides: std::ops::Range<usize>,
}

/// An edge between two triangles.
struct Edge {
    start: W,
    /// Its middle, and how long it is.
    middle: W,
    shared: bool,
    number: u32,
    nodes: [Option<u16>; 2],
    clusters: [u32; 2],
    triangles: [u32; 2],
}

struct Graph<'a> {
    f: Fpu,
    mesh: Mesh,
    room: Room,
    trip: &'a Trip,
    clusters: Vec<u32>,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    /// How many of the edges are the clusters' own.
    own: usize,
    /// By node, its edges and which side of them it's on.
    sides: Vec<(u16, u8)>,
    open: BinaryHeap<Reverse<(u32, Reverse<u32>, u16)>>,
    opened: u32,
    goal: Option<u16>,
}

/// The point of an edge from `start` to `middle` nearest to the way from `entry` to the goal
/// (0x7320).
#[inline(always)]
fn nearest<L: Lanes>(o: &mut L, [start, middle]: [W; 2], [entry, goal]: [W; 2]) -> L::V {
    let zero = L::dup(0);
    let level = L::dup(LEVEL);
    let start = L::v(start);
    let u = o.fs(L::v(middle), start);
    let v = o.fs(L::v(entry), L::v(goal));
    let w = o.fs(L::v(goal), start);
    let uu = dot(o, u, u);
    let vu = dot(o, v, u);
    let vv = dot(o, v, v);
    let vw = dot(o, v, w);
    let uw = dot(o, u, w);
    let square = o.fm(vu, vu);
    let whole = fms(o, vv, uu, square);
    let (mut n, mut of) = (uw, uu);
    if !over_it::<L>(level, whole) {
        let k = o.fm(uu, vw);
        let k = fms(o, vu, uw, k);
        if over_it::<L>(k, whole) {
            // Past the entry.
            let r = o.fs(L::v(entry), start);
            let rr = dot(o, r, r);
            let ru = dot(o, r, u);
            let m = o.fm(uu, rr);
            let most = o.fm(m, level);
            let rest = o.fnms(ru, ru, m);
            if over_it::<L>(most, rest) {
                n = o.fa(uw, vu);
            }
        } else if !over_it::<L>(zero, k) {
            let k = o.fm(vu, vw);
            n = fms(o, vv, uw, k);
            of = whole;
        }
    }
    let n = if over_it::<L>(zero, n) {
        zero
    } else if over_it::<L>(n, of) {
        of
    } else {
        n
    };
    let part = over(o, n, of);
    let part = if over_it::<L>(zero, part) { zero } else { part };
    let part = if over_it::<L>(part, L::dup(ONE)) {
        L::dup(ONE)
    } else {
        part
    };
    o.fma(u, spread::<L>(part), start)
}

#[inline(always)]
fn far<L: Lanes>(o: &mut L, a: L::V, b: L::V) -> L::V {
    let v = o.fs(a, b);
    let square = dot(o, v, v);
    length(o, square)
}

/// Where a triangle is entered over an edge, with how long the way there is, and how long it'd be
/// to the goal.
#[inline(always)]
fn enter<L: Lanes>(o: &mut L, edge: [W; 2], entry: W, goal: W) -> (W, u32) {
    let at = nearest(o, edge, [entry, goal]);
    let to = far(o, at, L::v(entry));
    let to = o.fa(to, L::dup(entry[3]));
    let rest = far(o, L::v(goal), at);
    let whole = o.fa(rest, to);
    let [x, y, z, _] = words::<L>(at);
    ([x, y, z, words::<L>(to)[0]], words::<L>(whole)[0])
}

/// How much the way over `edge`'s middle climbs from the middle of one triangle to the next, with
/// what it climbed before. What isn't steep doesn't count (0x89A0).
#[inline(always)]
fn climb<L: Lanes>(o: &mut L, [from, edge, to]: [W; 3], [least, most]: [u32; 2]) -> u32 {
    let first = rise(o, from, edge, [least, most]);
    let second = rise(o, edge, to, [least, most]);
    let sum = climbed(o, L::dup(from[3]), first);
    let sum = climbed(o, sum, second);
    words::<L>(sum)[0]
}

/// How much higher `to` is than `from`, or 0 if the way isn't steep.
#[inline(always)]
fn rise<L: Lanes>(o: &mut L, from: W, to: W, [least, most]: [u32; 2]) -> L::V {
    let way = o.fs(L::v(to), L::v(from));
    let up = L::dup(L::w(way)[1]);
    let square = dot(o, way, way);
    let long = length(o, square);
    let long = o.fa(long, L::dup(LEVEL));
    let slope = over(o, up, long);
    if over_it::<L>(slope, L::dup(most)) || over_it::<L>(L::dup(least), slope) {
        up
    } else {
        L::dup(0)
    }
}

/// `sum` with `up`, from 0 again where it goes the other way.
#[inline(always)]
fn climbed<L: Lanes>(o: &mut L, sum: L::V, up: L::V) -> L::V {
    let zero = L::dup(0);
    let turned = o.fm(up, sum);
    if over_it::<L>(zero, turned) {
        zero
    } else {
        o.fa(up, sum)
    }
}

#[inline(always)]
fn middle_of<L: Lanes>(o: &mut L, start: W, dir: W) -> W {
    let half = o.fm(L::dup(dir[3]), L::dup(HALF));
    let [x, y, z, _] = words::<L>(along_rounded(o, start, L::v(dir), half));
    [x, y, z, dir[3]]
}

impl Graph<'_> {
    fn edge(&mut self, ls: &Ls, [edge, link]: [u32; 2], shared: bool, number: u32) -> u16 {
        let [start, dir] = [0, 16].map(|by| ls.q(edge + by).0);
        let two = |at: u32| [half(ls, link + at), half(ls, link + at + 2)];
        self.edges.push(Edge {
            start,
            middle: run!(self.f, |o| middle_of(o, start, dir)),
            shared,
            number,
            nodes: [None; 2],
            triangles: two(4),
            clusters: two(12),
        });
        self.edges.len() as u16 - 1
    }

    /// Whether the walker is too wide for the edge at `at`.
    fn narrow(&self, ls: &Ls, at: u32) -> bool {
        const TWICE: u32 = 0x400C_CCCC;
        self.trip.wide && gt(self.f.fm(self.trip.radius, TWICE), ls.w(at + 28))
    }

    /// Brings a cluster's triangles and edges, if they aren't there; false when there's no room
    /// (0x6118).
    fn load(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc, number: u32) -> bool {
        if self.clusters.contains(&number) {
            return true;
        }
        if self.clusters.len() == MOST_CLUSTERS {
            return false;
        }
        self.clusters.push(number);
        let mut room = self.room;
        let cluster = room.take(CLUSTER);
        self.mesh.cluster(ls, mfc, number, cluster);
        let [shared, own, triangles, sides] =
            [SHARED, OWN, TRIANGLES, SIDES].map(|p| p.count(ls, cluster));
        let mut map = Vec::with_capacity((shared + own) as usize);
        let numbers = self.mesh.take(ls, mfc, &mut room, SHARED, cluster);
        let before = self.edges.len();
        let one = room.take(EDGE);
        let link = room.take(LINK);
        for i in 0..shared {
            let number = half(ls, numbers + 2 * i) & NUMBER;
            let known = self.edges[..before]
                .iter()
                .position(|e| e.shared && e.number == number);
            map.push(if let Some(known) = known {
                Some(known as u16)
            } else {
                let from = self.mesh.shared_edge(ls, number);
                get_as(ls, mfc, one, from, EDGE, 0);
                if self.narrow(ls, one) {
                    None
                } else if self.edges.len() + 2 >= MOST_EDGES {
                    return false;
                } else {
                    let from = self.mesh.shared_link(ls, number);
                    get_as(ls, mfc, link, from, LINK, 0);
                    Some(self.edge(ls, [one, link], true, number))
                }
            });
        }
        if self.edges.len() + own as usize + 1 >= MOST_EDGES
            || self.nodes.len() + triangles as usize >= MOST_TRIANGLES
            || self.sides.len() + sides as usize >= MOST_SIDES
        {
            return false;
        }
        let edges = self.mesh.take(ls, mfc, &mut room, OWN, cluster);
        let links = self.mesh.take(ls, mfc, &mut room, OWN_LINKS, cluster);
        let first = half(ls, cluster + 6);
        for i in 0..own {
            let at = edges + EDGE * i;
            map.push((!self.narrow(ls, at)).then(|| {
                self.own += 1;
                self.edge(ls, [at, links + LINK * i], false, first + i)
            }));
        }
        let at = self.mesh.take(ls, mfc, &mut room, TRIANGLES, cluster);
        let words = self.mesh.take(ls, mfc, &mut room, SIDES, cluster);
        for i in 0..triangles {
            self.triangle(ls, [number, i], at + TRIANGLE * i, words, &map);
        }
        true
    }

    fn triangle(
        &mut self,
        ls: &Ls,
        [cluster, triangle]: [u32; 2],
        at: u32,
        words: u32,
        map: &[Option<u16>],
    ) {
        let node = self.nodes.len() as u16;
        let goal = &self.trip.goal;
        let middle = if [cluster, triangle] == [goal.cluster, goal.triangle] {
            self.goal = Some(node);
            goal.point
        } else {
            ls.q(at + 32).0
        };
        let first = self.sides.len();
        let (from, count) = (half(ls, at + 20), half(ls, at + 22));
        for i in from..from + count {
            let word = ls.w(words + 4 * i);
            let side = (word >> 15 & 1) as u8;
            if let Some(&Some(edge)) = map.get((word & NUMBER) as usize) {
                self.edges[usize::from(edge)].nodes[usize::from(side)] = Some(node);
                self.sides.push((edge, side));
            }
        }
        self.nodes.push(Node {
            middle: no_w(middle),
            entry: [0; 4],
            whole: MINUS_ONE,
            from: None,
            over: None,
            depth: u8::MAX,
            state: State::New,
            sides: first..self.sides.len(),
        });
    }

    fn put_open(&mut self, node: u16) {
        let n = &mut self.nodes[usize::from(node)];
        let when = if let State::Open(when) = n.state {
            when
        } else {
            self.opened += 1;
            n.state = State::Open(self.opened);
            self.opened
        };
        self.open.push(Reverse((n.whole, Reverse(when), node)));
    }

    /// The open triangle with the shortest way, of those as short the one put there last.
    fn next(&mut self) -> Option<u16> {
        loop {
            let Reverse((whole, Reverse(when), node)) = self.open.pop()?;
            let n = &self.nodes[usize::from(node)];
            if n.state == State::Open(when) && n.whole == whole {
                return Some(node);
            }
        }
    }

    /// Goes on from a triangle to those next to it; false when there's no room for them (0x8CA0).
    fn expand(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc, node: u16) -> bool {
        let trip = self.trip;
        let here = usize::from(node);
        // It's open until this is done, but it can't be next to itself.
        for i in self.nodes[here].sides.clone() {
            let (edge, side) = self.sides[i];
            let (at, other) = (usize::from(edge), usize::from(side ^ 1));
            if self.edges[at].nodes[other].is_none()
                && !self.load(ls, mfc, self.edges[at].clusters[other])
            {
                return false;
            }
            let Some(next) = self.edges[at].nodes[other] else {
                continue;
            };
            let from = &self.nodes[here];
            if Some(next) == from.from {
                continue;
            }
            let (e, to) = (&self.edges[at], &self.nodes[usize::from(next)]);
            let way = [from.middle, e.middle, to.middle];
            let climbed = run!(self.f, |o| climb(o, way, trip.steep));
            if gt(trip.least, climbed) || gt(climbed, trip.most) {
                continue;
            }
            let ends = [e.start, e.middle];
            let (entry, whole) = run!(self.f, |o| enter(o, ends, from.entry, trip.goal.point));
            if !gt(0, to.whole) && !gt(to.whole, whole) {
                continue;
            }
            let depth = from.depth.wrapping_add(1);
            let to = &mut self.nodes[usize::from(next)];
            to.entry = entry;
            to.whole = whole;
            to.middle[3] = climbed;
            to.from = Some(node);
            to.over = Some(edge);
            to.depth = depth;
            self.put_open(next);
        }
        self.nodes[here].state = State::Done;
        true
    }
}

#[inline(always)]
fn straight<L: Lanes>(o: &mut L, a: W, b: W) -> u32 {
    words::<L>(far(o, L::v(a), L::v(b)))[0]
}

/// Finds the way, and writes its steps at `path`; how many there are, if there is one.
pub fn search(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    mesh: Mesh,
    room: Room,
    trip: &Trip,
    path: u32,
) -> Option<u32> {
    let mut graph = Graph {
        f,
        mesh,
        room,
        trip,
        clusters: Vec::with_capacity(MOST_CLUSTERS),
        nodes: Vec::with_capacity(MOST_TRIANGLES),
        edges: Vec::with_capacity(MOST_EDGES),
        own: 0,
        sides: Vec::with_capacity(MOST_SIDES),
        open: BinaryHeap::new(),
        opened: 0,
        goal: None,
    };
    if !graph.load(ls, mfc, trip.start.cluster) {
        return None;
    }
    let start = graph.nodes.get_mut(trip.start.triangle as usize)?;
    start.middle = no_w(trip.start.point);
    start.entry = start.middle;
    start.whole = run!(f, |o| straight(o, trip.goal.point, start.middle));
    start.depth = 0;
    graph.put_open(trip.start.triangle as u16);
    while let Some(node) = graph.next() {
        if let Some(goal) = graph.goal {
            let whole = graph.nodes[usize::from(goal)].whole;
            // Nothing longer than the way there can make it shorter.
            if !gt(0, whole) && !gt(whole, graph.nodes[usize::from(node)].entry[3]) {
                break;
            }
        }
        if !graph.expand(ls, mfc, node) {
            break;
        }
    }
    let mut at = graph.goal?;
    let goal = &graph.nodes[usize::from(at)];
    let depth = u32::from(goal.depth);
    if goal.state == State::New || depth >= MOST_STEPS as u32 {
        return None;
    }
    for i in (0..depth).rev() {
        let node = &graph.nodes[usize::from(at)];
        let edge = &graph.edges[usize::from(node.over?)];
        let side = usize::from(edge.nodes[0] != Some(at));
        let to = path + step::SIZE * i;
        set_byte(
            ls,
            to + step::KIND,
            if edge.shared { step::SHARED } else { step::OWN },
        );
        set_byte(ls, to + step::ALONG, 0x80);
        set_half(ls, to + step::PLACE, edge.clusters[side]);
        set_half(ls, to + step::PLACE + 2, edge.triangles[side]);
        set_half(ls, to + step::EDGE, edge.number);
        at = node.from?;
    }
    Some(depth)
}
