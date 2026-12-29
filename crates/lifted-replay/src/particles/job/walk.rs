//! A group's emitters played for a frame: a tree of them, of every kind, none of whose modules is
//! there (each module has tests of its own).

use super::groups::{ROOM, THESE, starting, yes};
use super::*;

/// The packed settings, where no offset from them reaches the stack, and local store that's free.
pub(super) const SETTINGS: u32 = 0x2_F000;
const FREE: u32 = 0x2_6000;
const HIGH: u32 = SETTINGS;
/// Where the states of its emitters go.
pub(super) const STATES: std::ops::Range<usize> = 0x2_6000..0x2_F000;
/// How many emitters a table has room for, and the tables: each level's groups go to the next.
pub(super) const MOST: u32 = 4;
pub(super) const TABLES: u32 = 3;
const STARTED: u32 = 0x0100_0000;
const HAS_BLOCKS: u32 = 0x0080_0000;

pub(super) const fn table(level: u32) -> u32 {
    0x800 + 0x300 * level
}
/// What's kept of a table's emitters, from the start of what's kept.
pub(super) const fn saved(level: u32) -> u32 {
    0x100 + 0x180 * level
}

const WALK: [Case; 1] = [("play group", 0xB298, |j, _| j.play_group())];

pub(super) fn set_byte(ls: &mut Ls, at: u32, x: u32) {
    let shift = 24 - 8 * (at & 3);
    let w = ls.w(at & !3) & !(0xFF << shift);
    ls.set_w(at & !3, w | (x & 0xFF) << shift);
}

/// An emitter's settings, and what's kept of it.
fn emitter(ls: &mut Ls, g: &mut Rng, level: u32, i: u32) {
    let last = level + 1 == TABLES;
    let kind = if last { 1 + g.next() % 4 } else { g.next() % 5 };
    let n = level * MOST + i;
    let at = SETTINGS + table(level) + 160 * i;
    let (moves, start, turns) = (0x1200 + 0x100 * n, 0x400 + 0x20 * n, 0x600 + 0x20 * n);
    // Some that are always up to start, or to end.
    if g.next() % 2 == 0 {
        ls.set_w(at, ls.w(at) & !3 | 1);
    }
    set_byte(ls, at + 4, kind);
    set_byte(ls, at + 5, 1 + g.next() % 255);
    set_byte(ls, at + 6, 1 + g.next() % 255);
    set_byte(ls, at + 7, g.next() % 2 * (1 + g.next() % 4));
    set_half(ls, at + 8, moves);
    let timings = [0x10 + g.next() % 0x40 * 16, 0x8000 + g.next() % 4];
    set_half(ls, at + 10, timings[g.next() as usize % 2]);
    set_half(ls, at + 12, g.next() % 2 * start);
    set_half(ls, at + 14, g.next() % 2 * turns);
    set_half(ls, at + 0x10, g.next() % 0xE000);
    // How long it waits, and how likely it starts.
    for by in [0x14, 0x1A] {
        set_half(ls, at + by, g.next() % 3 * (g.next() % 0x400));
    }
    if g.next() % 3 != 0 {
        set_half(ls, at + 0x18, 0xFFFF);
        set_half(ls, at + 0x1E, 0);
    }
    for by in 0x4A..0x4F {
        set_byte(ls, at + by, g.next() % 5);
    }
    set_byte(ls, at + 0x60, g.next() % 7);
    set_byte(ls, at + 0x61, g.next() % 7);
    set_byte(ls, SETTINGS + start, g.next() % 7);
    set_byte(ls, SETTINGS + start + 1, g.next() % 7);
    set_byte(ls, SETTINGS + turns + 8, g.next() % 9);
    set_byte(ls, SETTINGS + turns + 10, g.next() % 5);

    let from = SETTINGS + moves;
    let counts: &[u32] = match kind {
        2 => &[10],
        3 => &[0x28, 0x29, 0x2A, 0x2B],
        4 => &[0x38, 0x39, 0x6C, 0x6D, 0x6E, 0x6F, 0x7E, 0x7F, 0x8E],
        _ => &[],
    };
    for by in counts {
        set_byte(ls, from + by, g.next() % 5);
    }
    match kind {
        0 => {
            set_byte(ls, from + 2, g.next() % (MOST + 1));
            set_half(ls, from + 6, g.next() % 2 * 0x40);
            set_half(ls, from + 8, table(level + 1));
        }
        4 => {
            set_byte(ls, from, g.next() % 7);
            for by in 2..5 {
                set_byte(ls, from + by, 1 + g.next() % 100);
            }
        }
        _ => {}
    }

    // What's kept: halves with an exponent, or 0.
    let kept = ROOM + saved(level) + 96 * i;
    let own = 0x800 + 0x80 * n;
    for a in (kept..kept + 96)
        .chain(ROOM + own..ROOM + own + 0x80)
        .step_by(2)
    {
        let h = g.next() & 0xC7FF;
        set_half(ls, a, if h & 0x400 == 0 { 0 } else { h });
    }
    set_half(ls, kept + 6, g.next() % 2 * 0xF0);
    set_half(ls, kept + 0x28, own >> 4);
    let flags = g.next() & !(STARTED | HAS_BLOCKS);
    let running = [0, STARTED | HAS_BLOCKS][g.next() as usize % 2];
    ls.set_w(kept + 0x24, flags | running);
    set_half(ls, kept + 0x2C, g.next() % 3 * (g.next() % 20));
    if kind == 4 {
        set_half(ls, ROOM + own + 0x10, g.next() % 300);
    }
    if kind == 0 {
        set_half(ls, ROOM + own, saved(level + 1) >> 4);
    }
}

pub(super) fn tree(ls: &mut Ls, g: &mut Rng, regs: &mut Regs, name: &str) {
    starting(ls, g, regs, name);
    let all = |ls: &mut Ls, at: u32, x: u32| ls.set_q(at, Q([x; 4]));
    // A track that isn't in the settings would be read from what is being unpacked.
    let most = if name == "effect" { 0x1DFF_1DFF } else { !0 };
    for a in (SETTINGS..THESE).step_by(4) {
        ls.set_w(a, g.next() & most);
    }
    ls.set_q(0x1_F410, Q([g.next(), SETTINGS, g.next(), g.next()]));
    for level in 0..TABLES {
        for i in 0..MOST {
            emitter(ls, g, level, i);
        }
    }
    // No modules.
    for a in (THESE + 0xFF0..THESE + 0x1740).step_by(4) {
        ls.set_w(a, 0);
    }
    for at in (0x1_F250..0x1_F2A0).step_by(16) {
        all(ls, at, 0x1000);
    }
    for (i, at) in (0x1_F200..0x1_F250).step_by(16).enumerate() {
        all(ls, at, 0x2_2100 + 0x400 * i as u32);
    }
    for a in (0x1_F600..0x1_F790).chain(0x1_F990..0x1_FBD0).step_by(4) {
        ls.set_w(a, g.float(3.0) & !SIGN);
    }

    // The group's own level, as it's made from the group.
    all(ls, 0x1_FE10, 1 + g.next() % MOST);
    all(ls, 0x1_FE60, SETTINGS + table(0));
    all(ls, 0x1_FEB0, ROOM + saved(0));
    for at in [0x1_FEF0, 0x1_F010] {
        all(ls, at, FREE);
    }
    for at in [0x1_FF40, 0x1_F040] {
        all(ls, at, HIGH);
    }
    all(ls, 0x2_00E0, g.next() % 9);
    // Half have no end, and so are old at once.
    ls.set_q(0x2_0E80, Q([g.next() % 2 * (g.next() % 900) * 0x1_0001; 4]));
    all(ls, 0x2_0BA0, yes(g.next() % 3 != 0)[0]);
    all(ls, 0x2_0E20, yes(g.next() % 2 == 0)[0]);
    all(ls, 0x1_F580, ROOM);
    all(ls, 0x2_14A0, ROOM + 0x1000 + g.next() % 64 * 16);
    all(ls, 0x1_F740, g.float(3000.0) & !SIGN);
    for at in [0x2_14B0, 0x2_14C0] {
        all(ls, at, 0x5000_0000 + g.next() % 0x1000 * 128);
    }
    let kept = g.next() % 16;
    all(ls, 0x2_0B40, kept);
    for (i, x) in (0..).zip([288, 64, 48, kept * 8]) {
        all(ls, 0x2_1A90 + 16 * i, x);
    }
    all(ls, 0x2_1640, g.next() % 3 * (g.next() % 100));
}

#[test]
fn groups_play_as_the_lifted_ones() {
    against(&WALK, tree);
}
