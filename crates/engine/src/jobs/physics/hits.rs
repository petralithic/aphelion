//! The module the game adds to the job (0xB28D00): for each two bodies that touch, the contact that
//! hit hardest goes on a list in main memory, for the game's sounds and effects.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{Fpu, fcgt, fi, frest};
use perihelion_runtime::spu::ls::Ls;

use super::load::{byte, get_as, put_as};
use crate::jobs::fields::LockMfc;

/// What it's called with: the tag for its transfers, room to work in, the contacts, and which list.
const ROOM: u32 = 0x0C;
const TAG: u32 = 0x10;
const CONTACTS: u32 = 0x20;
const LIST: u32 = 0x28;
/// How a list starts in main memory: how many hits are on it, and where they are.
const HEADER: u32 = 128;
const HITS: u32 = 4;
const HIT: u32 = 48;
const MOST: u32 = 255;

/// A contact: its two bodies, where it is and which way, how fast they met, and what of.
const CONTACT: u32 = 112;
const AT: u32 = 0x20;
const WAY: u32 = 0x30;
const SPEED: u32 = 0x5C;
const KIND: u32 = 0x60;

/// Slower than this isn't a hit, and [`HARDEST`] or more is a full one.
const SLOWEST: u32 = 0xC080_0000;
const HARDEST: u32 = 0x41C8_0000;
const SIGN: u32 = 0x8000_0000;

/// How hard the contact at `at` hits, or 0.
fn hardness(ls: &Ls, at: u32) -> u32 {
    let speed = ls.w(at.wrapping_add(SPEED));
    if fcgt(SLOWEST, speed) == 0 {
        0
    } else if fcgt(0, speed) == 0 {
        speed
    } else {
        speed ^ SIGN
    }
}

/// Puts the contact at `at` at the end of the list.
fn add(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, [room, tag, at]: [u32; 3], hard: u32) {
    let hit = room.wrapping_add(HEADER);
    let part = |by: u32| hit.wrapping_add(by);
    for (to, from) in [(0x10, WAY), (0, AT)] {
        let q = ls.q(at.wrapping_add(from));
        ls.set_q(part(to), q);
    }
    let hard = if fcgt(hard, HARDEST) == 0 {
        hard
    } else {
        HARDEST
    };
    let one = fi(HARDEST, frest(HARDEST));
    let near = f.fm(hard, one);
    let of_full = f.fma(f.fnms(near, HARDEST, hard), one, near);
    let kind = byte(ls, at.wrapping_add(KIND));
    let two = [0, 4].map(|by| ls.w(at.wrapping_add(by)));
    ls.set_q(part(0x20), Q([two[0], two[1], kind, of_full]));
    let count = ls.w(room);
    let to = ls
        .w(room.wrapping_add(HITS))
        .wrapping_add(HIT.wrapping_mul(count));
    put_as(ls, mfc, hit, to, HIT, tag);
    let count = ls.w(room);
    ls.set_w(room, count.wrapping_add(1));
}

/// Notes the step's hits on the list at `lists`.
pub fn note(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, calls: u32, lists: u32) {
    let [room, tag, contacts, list] =
        [ROOM, TAG, CONTACTS, LIST].map(|by| ls.w(calls.wrapping_add(by)));
    let touching = |ls: &Ls| ls.w(contacts.wrapping_add(4));
    if touching(ls) == 0 {
        return;
    }
    let list = lists.wrapping_add(HEADER.wrapping_mul(list));
    get_as(ls, mfc, room, list, HEADER, tag);

    let contact = |i: u32| contacts.wrapping_add(16 + CONTACT * i);
    // The two bodies whose contacts these are, and the hardest hit so far, if any was.
    let mut two = ls.w(contact(0));
    let mut hardest = Some(0);
    let mut hard = hardness(ls, contact(0));
    let mut i = 1;
    while i < touching(ls) {
        // A full list isn't looked at any further.
        if ls.w(room) <= MOST {
            let at = contact(i);
            let these = ls.w(at);
            if these != two {
                if fcgt(hard, 0) != 0 {
                    add(ls, mfc, f, [room, tag, contact(hardest.unwrap_or(0))], hard);
                }
                (two, hardest, hard) = (these, None, 0);
            }
            let this = hardness(ls, at);
            if fcgt(this, hard) != 0 {
                (hardest, hard) = (Some(i), this);
            }
        }
        i += 1;
    }
    if let Some(i) = hardest
        && ls.w(room) <= MOST
        && fcgt(hard, 0) != 0
    {
        add(ls, mfc, f, [room, tag, contact(i)], hard);
    }
    put_as(ls, mfc, room, list, HEADER, tag);
}
