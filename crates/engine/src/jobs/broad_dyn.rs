//! The broad-phase collision job (SPU job GUID 4248D602, job_B9B580): its dynamic query.
//!
//! The metadata filter, the function at local store 0x36B8, takes the objects the query's test
//! listed and keeps the ones the command wants. An object's row in the metadata table (16 bytes,
//! see [`super::bp_ring`]) has its kind bits in word 2 and its class and category in word 3. The
//! command's + 0x30 leaves out objects by them:
//!
//! | + 0x30 | Leaves out |
//! | --- | --- |
//! | word 0, 0x10000 | rows with word 2 bit 0x2 |
//! | word 0, 0x20000 | rows without it |
//! | word 0, 0x40000 | class 1 (word 3's low four bits) |
//! | word 0, 0x80000 | class 2 |
//! | word 1, 0x70 | rows with any of these bits in word 3 |
//!
//! What is left is kept when the object has a place in the object table (its map entry isn't
//! 0xFFFF). [`query`] is the whole of it:
//! the shape by the command's type, the objects it touches ([`super::broad_touch`]), this filter,
//! then the results and their work items.

use super::broad_touch::{MOST, Objects, Shape, touched};
use perihelion_runtime::spu::{Q, ls::Ls};

/// Whether the command with `want` at + 0x30 takes the object with this metadata row.
#[must_use]
pub fn wanted(want: [u32; 2], row: [u32; 4]) -> bool {
    let [flags, but] = want;
    let bit = |m: u32| flags & m != 0;
    let left_out = if row[2] & 2 != 0 {
        bit(0x1_0000)
    } else {
        bit(0x2_0000)
    };
    let class = match row[3] & 15 {
        1 => bit(0x4_0000),
        2 => bit(0x8_0000),
        _ => false,
    };
    !(left_out || class || row[3] & but & 0x70 != 0)
}

/// Where the job keeps a command's data in local store.
mod at {
    /// The prepared query, 0x3828 onward: its shape at + 0x80 (a sphere) or + 0x90 and + 0xA0 (the
    /// two ends of a way), where its tables are at + 0x20, + 0x40 and + 0x50.
    pub const QUERY: u32 = 0xC800;
    pub const COMMAND: u32 = 0xCA00;
    /// How many results the command has so far.
    pub const RESULTS: u32 = 0xCB00;
    /// The results' addresses in the game's memory.
    pub const ADDRESSES: u32 = 0xCB80;
    /// The narrow job's work items, 16 bytes a result.
    pub const ITEMS: u32 = 0x7700;
    /// How many objects the table holds, and the table.
    pub const OBJECTS: u32 = 0x2D390;
    pub const SPHERES: u32 = 0x2D400;
    /// The ID of each object of the table.
    pub const IDS: u32 = 0x31C00;
    /// The IDs the command has met already.
    pub const MET: u32 = 0x32480;
}

/// The most results a command can have.
const MOST_RESULTS: u32 = 1056;

/// What the command looks for among the moving objects: the table at 0xC120, by its type.
fn shape(ls: &Ls) -> Option<Shape> {
    let way = || (ls.q(at::QUERY + 0x90).0, ls.q(at::QUERY + 0xA0).0);
    match ls.h(at::COMMAND + 12) {
        0 => {
            let (a, b) = way();
            Some(Shape::Capsule { a, b, r: 0 })
        }
        1 | 3 => Some(Shape::Sphere(ls.q(at::QUERY + 0x80).0)),
        2 => {
            let (a, b) = way();
            Some(Shape::Capsule { a, b, r: a[3] })
        }
        _ => None,
    }
}

/// 0x36B8: of the first `n` of `ids`, keeps the ones the command wants ([`wanted`]) that have a place
/// in the object table, and puts their places in `places`; returns how many. `rows` is where the
/// metadata is and `map` where each ID's place is.
pub(super) fn filter(
    ls: &Ls,
    want: [u32; 2],
    [rows, map]: [u32; 2],
    ids: &mut [u16; MOST],
    places: &mut [u16; MOST],
    n: usize,
) -> usize {
    let mut kept = 0;
    for i in 0..n {
        let id = ids[i];
        let row = rows + 16 * u32::from(id);
        let place = ls.h(map + 2 * u32::from(id));
        if place != 0xFFFF && wanted(want, [0, 4, 8, 12].map(|o| ls.w(row + o))) {
            ids[kept] = id;
            places[kept] = place;
            kept += 1;
        }
    }
    kept
}

/// What a command's dynamic query did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// The results it added.
    pub added: u32,
    /// The narrow job has work items of them to be told about.
    pub items: bool,
}

/// 0x1908 up to its message to the narrow job: the moving objects the prepared command touches,
/// added to its results, with a work item each when the command wants the narrow test (+ 0x1C).
/// None for a type the job has no query for.
pub fn query(ls: &mut Ls) -> Option<Found> {
    let shape = shape(ls)?;
    let table = Objects {
        spheres: at::SPHERES,
        n: ls.w(at::OBJECTS),
        ids: at::IDS,
        met: Some(at::MET),
    };
    let (mut ids, mut places) = ([0; MOST], [0; MOST]);
    let n = touched(ls, table, shape, &mut ids);
    let want = [ls.w(at::COMMAND + 0x30), ls.w(at::COMMAND + 0x34)];
    let tables = [ls.w(at::QUERY + 0x4C), ls.w(at::QUERY + 0x50)];
    let n = filter(ls, want, tables, &mut ids, &mut places, n) as u32;
    let first = ls.w(at::RESULTS);
    let added = n.min(MOST_RESULTS.saturating_sub(first));
    let base = ls.w(at::QUERY + 0x20);
    for (k, &place) in (first..).zip(&places[..added as usize]) {
        ls.set_w(
            at::ADDRESSES + 4 * k,
            base.wrapping_add(u32::from(place) << 7),
        );
    }
    ls.set_w(at::RESULTS, first + added);
    let items = added != 0 && ls.w(at::COMMAND + 0x1C) != 0;
    if items {
        let rows = ls.w(at::QUERY + 0x4C);
        for (k, &id) in (first..).zip(&ids[..added as usize]) {
            let row = rows + 16 * u32::from(id);
            let item = [ls.w(at::ADDRESSES + 4 * k), ls.w(row), ls.w(row + 4), 0];
            ls.set_q(at::ITEMS + 16 * k, Q(item));
        }
    }
    Some(Found { added, items })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay::zeroed_ls;

    #[test]
    fn each_flag_leaves_out_its_own() {
        let row = |w2, w3| [0, 0, w2, w3];
        for (want, out, kept) in [
            ([0x1_0000, 0], row(2, 0), row(0, 0)),
            ([0x2_0000, 0], row(0, 0), row(2, 0)),
            ([0x4_0000, 0], row(0, 1), row(0, 2)),
            ([0x8_0000, 0], row(0, 2), row(0, 1)),
            ([0, 0x20], row(0, 0x20), row(0, 0x50)),
        ] {
            assert!(!wanted(want, out), "{want:x?}");
            assert!(wanted(want, kept), "{want:x?}");
        }
        assert!(wanted([0, !0x70], row(2, !0)), "only 0x70 of word 1 counts");
    }

    fn set_h(ls: &mut Ls, a: u32, h: u16) {
        let shift = if a & 2 == 0 { 16 } else { 0 };
        let w = ls.w(a & !3) & !(0xFFFF << shift);
        ls.set_w(a & !3, w | u32::from(h) << shift);
    }

    /// Objects of radius 1 at x = 0, 10, 20 and so on, with IDs from 40 and places from 100.
    fn level(ls: &mut Ls, n: u16) {
        const ROWS: u32 = 0x20000;
        const MAP: u32 = 0x28000;
        ls.set_w(at::OBJECTS, u32::from(n));
        ls.set_w(at::QUERY + 0x20, 0x4000_0000);
        ls.set_w(at::QUERY + 0x4C, ROWS);
        ls.set_w(at::QUERY + 0x50, MAP);
        for i in 0..n {
            let (id, a) = (40 + i, at::SPHERES + 16 * u32::from(i));
            ls.set_w(a, (10.0 * f32::from(i)).to_bits());
            ls.set_w(a + 12, 1f32.to_bits());
            set_h(ls, at::IDS + 2 * u32::from(i), id);
            set_h(ls, MAP + 2 * u32::from(id), 100 + i);
            ls.set_w(ROWS + 16 * u32::from(id), 0xA000 + u32::from(id));
            ls.set_w(ROWS + 16 * u32::from(id) + 4, 0xB000 + u32::from(id));
        }
    }

    #[test]
    fn a_way_past_objects_lists_the_ones_it_wants() {
        let mut mem = zeroed_ls();
        let mut ls = Ls::new(&mut mem);
        level(&mut ls, 6);
        // From x = 0 to 35: objects 0 to 3. ID 41 has been met, 42 has no place.
        ls.set_w(at::QUERY + 0xA0, 35f32.to_bits());
        ls.set_w(at::MET + 4, 1 << (41 - 32));
        set_h(&mut ls, 0x28000 + 2 * 42, 0xFFFF);
        ls.set_w(at::RESULTS, 5);
        let found = query(&mut ls).unwrap();
        assert_eq!(
            (found.added, found.items),
            (2, false),
            "no narrow test asked"
        );
        assert_eq!(ls.w(at::RESULTS), 7);
        assert_eq!(ls.w(at::ADDRESSES + 4 * 5), 0x4000_0000 + (100 << 7));
        assert_eq!(ls.w(at::ADDRESSES + 4 * 6), 0x4000_0000 + (103 << 7));
        assert_eq!(ls.q(at::ITEMS + 16 * 5).0, [0; 4]);

        ls.set_w(at::COMMAND + 0x1C, 1);
        let found = query(&mut ls).unwrap();
        assert_eq!((found.added, found.items), (2, true));
        let item = [0x4000_0000 + (103 << 7), 0xA000 + 43, 0xB000 + 43, 0];
        assert_eq!(ls.q(at::ITEMS + 16 * 8).0, item);
    }

    #[test]
    fn the_type_picks_the_shape_and_the_results_have_a_limit() {
        let mut mem = zeroed_ls();
        let mut ls = Ls::new(&mut mem);
        level(&mut ls, 6);
        ls.set_w(at::QUERY + 0x80, 20f32.to_bits());
        ls.set_w(at::QUERY + 0x8C, 9.5f32.to_bits());
        ls.set_w(at::QUERY + 0x9C, 9.5f32.to_bits());
        for (kind, added) in [(0, 1), (1, 3), (2, 2), (3, 3)] {
            set_h(&mut ls, at::COMMAND + 12, kind);
            ls.set_w(at::RESULTS, 0);
            assert_eq!(query(&mut ls).unwrap().added, added, "type {kind}");
        }
        ls.set_w(at::RESULTS, MOST_RESULTS - 1);
        assert_eq!(query(&mut ls).unwrap().added, 1);
        assert_eq!(
            query(&mut ls),
            Some(Found {
                added: 0,
                items: false
            })
        );
        set_h(&mut ls, at::COMMAND + 12, 4);
        assert_eq!(query(&mut ls), None);
    }
}
