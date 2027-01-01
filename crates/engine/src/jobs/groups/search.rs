//! The world's things round a sphere. The original loads a program for this each time
//! (sub_AF7200); it is the big collision job's search of the level ([`broad_static`]) and of the
//! moving things ([`broad_touch`], [`broad_dyn`]) with a sphere, so that's what runs here.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::super::broad_touch::{MOST, Objects, Shape};
use super::super::fields::LockMfc;
use super::super::spu_ops::W;
use super::super::{broad_dyn, broad_query, broad_static, broad_touch};
use super::{Given, HEAP, MOST_NEAR, bring};

/// The query, as the collision job has it: 416 bytes, the first 64 from the game.
const QUERY: u32 = 416;
/// In it: the level's tree in main memory and its size; of the moving things, how many there are,
/// the sphere round each, the place each ID has, the ID of each sphere and what sort of thing each ID
/// is; the address of the first place; where the tree is here (whole, its nodes and their boxes), and
/// what is left to work in.
const TREE: u32 = 0;
const COUNT_AT: u32 = 0x08;
const SPHERES_AT: u32 = 0x0C;
const PLACES_AT: u32 = 0x10;
const IDS_AT: u32 = 0x18;
const SORTS_AT: u32 = 0x1C;
const PLACE: u32 = 0x20;
const HERE: u32 = 0x40;
const LEFT: u32 = 0x70;
/// A command of the collision job, of which a sphere's has its size and its middle.
const COMMAND: u32 = 0x50;
const SIZE: u32 = 0x3C;
const MIDDLE: u32 = 0x40;
/// Room for the search's own stack.
const STACK: u32 = 0x800;
/// What the program may use, and how much of that is the tree's.
const ROOM: u32 = 0x1_F900;
const TREE_ROOM: u32 = 0x1_0000;
/// How many IDs there are.
const MOST_IDS: u32 = 1024;

/// Puts the addresses of those of `kinds` round `sphere` (its size in the last word) at `to`, no
/// more than [`MOST_NEAR`]; how many.
pub fn near(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    given: &Given,
    to: u32,
    kinds: u32,
    sphere: W,
) -> u32 {
    let mark = HEAP.mark(ls);
    let query = HEAP.take(ls, QUERY);
    let command = HEAP.take(ls, COMMAND);
    let stack = HEAP.take(ls, STACK) + STACK - 32;
    let room = HEAP.take(ls, ROOM).next_multiple_of(128);
    for by in (0..QUERY).step_by(16) {
        ls.set_q(query + by, Q::ZERO);
    }
    bring(ls, mfc, query, given.query, 64);
    ls.set_w(command + SIZE, sphere[3]);
    ls.set_q(command + MIDDLE, Q(sphere));
    let mut count = 0;
    if broad_query::sphere(ls, query, command) {
        let (from, size) = (ls.w(query + TREE), ls.w(query + TREE + 4));
        bring(ls, mfc, room, from, size.wrapping_add(15) & !15);
        let [nodes, boxes] = [4, 8].map(|by| ls.w(room + by).wrapping_add(room));
        ls.set_q(query + HERE, Q([room, nodes, boxes, 0]));
        ls.set_q(query + LEFT, Q([room, ROOM - 128, TREE_ROOM, 0]));
        let mut r = [[0; 4]; 128];
        r[1][0] = stack;
        let args = [to, 0, query, MOST_NEAR, broad_static::TEST_SPHERE, kinds];
        for (r, a) in r[3..].iter_mut().zip(args) {
            r[0] = a;
        }
        broad_static::query(ls, &mut r, mfc, f);
        count = r[3][0];
        count += moving(
            ls,
            mfc,
            query,
            [to + 4 * count, MOST_NEAR - count],
            kinds,
            sphere,
        );
    }
    HEAP.back(ls, mark);
    count
}

/// The same among the things that move; `to` is where and how many there is room for.
fn moving(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    query: u32,
    [to, room]: [u32; 2],
    kinds: u32,
    sphere: W,
) -> u32 {
    let header = HEAP.take(ls, 16);
    let from = ls.w(query + COUNT_AT);
    bring(ls, mfc, header, from, 16);
    // The game says so when they aren't to be looked among.
    let n = match [0, 4].map(|by| ls.w(header + by)) {
        [_, 1] => 0,
        [n, _] => n.min(MOST as u32),
    };
    if n == 0 {
        return 0;
    }
    let mut table = |ls: &mut Ls, at: u32, size: u32| {
        let to = HEAP.take(ls, size);
        let from = ls.w(query + at);
        bring(ls, mfc, to, from, size);
        to
    };
    let spheres = table(ls, SPHERES_AT, 16 * n);
    let ids = table(ls, IDS_AT, (2 * n).next_multiple_of(16));
    let map = table(ls, PLACES_AT, 2 * MOST_IDS);
    let sorts = table(ls, SORTS_AT, 16 * MOST_IDS);
    let table = Objects {
        spheres,
        n,
        ids,
        met: None,
    };
    let (mut ids, mut places) = ([0; MOST], [0; MOST]);
    let n = broad_touch::touched(ls, table, Shape::Sphere(sphere), &mut ids);
    let n = broad_dyn::filter(ls, [kinds, 0], [sorts, map], &mut ids, &mut places, n);
    let n = n.min(room as usize);
    let first = ls.w(query + PLACE);
    for (i, &place) in (0..).zip(&places[..n]) {
        ls.set_w(to + 4 * i, first.wrapping_add(u32::from(place) << 7));
    }
    n as u32
}

/// Whether the program the game names is the one there is Rust for: where it is in main memory, how
/// long it is and where its three parts start, then its own first words.
pub fn is_known(program: u32, word: impl Fn(u32) -> u32) -> bool {
    const PARTS: [u32; 2] = [0x0C18_0B38, 0x0348];
    const START: [u32; 4] = [0x4229_2C02, 0x420F_3082, 0x42D5_7B02, 0x42B3_4F82];
    let from = word(program);
    let parts = [8, 12].map(|by| word(program.wrapping_add(by)));
    from != 0
        && from & 15 == 0
        && [parts[0], parts[1] >> 16] == PARTS
        && (0..)
            .zip(START)
            .all(|(i, w)| word(from.wrapping_add(4 * i)) == w)
}
