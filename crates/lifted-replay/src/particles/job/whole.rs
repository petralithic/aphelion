//! The job's start and end, and each view's commands.

use super::groups::{ROOM, THESE, yes};
use super::walk::{MOST, SETTINGS, TABLES, saved, set_byte, table, tree};
use super::*;
use aphelion_engine::jobs::particles::whole;

/// What the jobs share, as it is here, and what it says is elsewhere.
const HERE: u32 = 0x2_3000;
const LISTS: u32 = 0x2_5000;
const VIEWS: u32 = 0x2_1450;
const BUFFERS: u32 = 0x2_8000;

/// The shared data in main memory.
pub(super) const FRAME: u32 = 0x4000_0000;
/// Where vectors say what they do in their first word: addresses, mostly.
pub(super) const ONCE: [std::ops::Range<usize>; 7] = [
    0x1_F000..0x1_F050,
    0x1_F160..0x1_F250,
    0x1_F360..0x1_F410,
    0x2_0B00..0x2_0B30,
    0x2_0BA0..0x2_0BC0,
    0x2_1FB0..0x2_1FE0,
    0x2_1C40..0x2_1C50,
];

const START: [Case; 10] = [
    ("heap", 0xD4B8, |j, _| j.take_heap()),
    ("tags", 0xD430, |j, _| whole::set_tags(j.ls)),
    ("shared", 0xD538, |j, r| j.bring_shared(r[0][0], r[1][0])),
    ("modules", 0xD3B8, |j, _| whole::place_modules(j.ls)),
    ("buffers", 0xD368, |j, _| whole::place_buffers(j.ls)),
    ("randoms", 0x1_B1D8, |j, _| whole::turn_randoms(j.ls, j.f)),
    ("numbers", 0x1_9580, |j, _| j.frame_numbers()),
    ("tables", 0x1_94F0, |j, _| whole::first_tables(j.ls)),
    ("start views", 0x1_87C0, |j, r| {
        j.commands(|c| c.start_views(r[0][0]));
    }),
    ("end views", 0x1_86D0, |j, _| j.commands(|c| c.end_views())),
];

fn frame(ls: &mut Ls, g: &mut Rng, regs: &mut Regs, name: &str) {
    let all = |ls: &mut Ls, at: u32, x: u32| ls.set_q(at, Q([x; 4]));
    let size = [1.0, 3.0, 700.0][g.next() as usize % 3];
    for a in (0x1_F160..0x1_FBD0)
        .chain(0x2_0B00..0x2_1000)
        .chain(0x2_1290..0x2_1500)
        .chain(HERE..HERE + 0x1800)
        .chain(LISTS..LISTS + 0x1000)
        .step_by(4)
    {
        ls.set_w(a, g.float(size));
    }
    let views = 1 + g.next() % 2;
    ls.set_w(HERE + 0x1780, views);
    for a in (HERE + 0x1700..HERE + 0x17B0).step_by(4) {
        if a != HERE + 0x1780 {
            ls.set_w(a, g.next() & 0x7FFF_FFFF);
        }
    }
    ls.set_w(HERE + 0xFD0, g.next() % 2);
    all(ls, 0x2_1C40, HERE);
    ls.set_w(0x50, 0x1_9000 + g.next() % 0x4000);
    for at in [0x1_F000, 0x1_F010] {
        all(ls, at, LISTS);
    }
    for at in [0x1_F030, 0x1_F040] {
        all(ls, at, 0x3_9000 + g.next() % 0x40 * 128);
    }
    for i in 0..17 {
        all(ls, 0x1_F050 + 16 * i, g.next() % 7);
    }
    ls.set_w(0x1_EF40, [1, 624, g.next() % 624][g.next() as usize % 3]);
    for a in (0x1_E580..0x1_EF40).step_by(4) {
        ls.set_w(a, g.next());
    }
    for a in (0x2_1C60..0x2_2040).step_by(4) {
        ls.set_w(a, g.next());
    }
    all(ls, 0x2_1FB0, g.next() % (1 << views));
    for a in (0x1_F300..0x1_F320).step_by(4) {
        ls.set_w(a, LISTS + g.next() % 0x40 * 16);
    }
    all(ls, 0x2_0CA0, views);
    (regs[3], regs[4]) = ([FRAME; 4], [g.next() % 6; 4]);
    if name == "shared" {
        for at in [0x1_F000, 0x1_F010] {
            all(ls, at, HERE);
        }
    }
    if !name.ends_with("views") {
        return;
    }

    all(ls, 0x2_12B0, g.next());
    regs[3] = [VIEWS; 4];
    for (i, at) in (0..).zip([0x1_F360, 0x1_F370, 0x1_F400]) {
        all(ls, at, LISTS + 0x400 * i);
    }
    // Most of the lights reach the group.
    for a in (0..0x400).step_by(4) {
        let near = g.float(1.0) & !(1 << 31);
        ls.set_w(LISTS + a, near | 1 << 31);
        ls.set_w(LISTS + 0x400 + a, near);
    }
    for i in 0..2 {
        ls.set_w(HERE + 0xF80 + 4 * i, g.next() % 16);
        ls.set_w(HERE + 0xF98 + 4 * i, g.next() % 9);
        ls.set_w(HERE + 0xFA8 + 4 * i, g.next() % 8);
    }
    for i in 0..5 {
        let at = BUFFERS + 0x1080 * i;
        all(ls, 0x1_F160 + 16 * i, at);
        if i < 4 {
            let used = [g.next() % 0x400 * 4, 0xE00 + g.next() % 0x7F * 4];
            let next = at + used[g.next() as usize % 2];
            ls.set_q(0x2_1EF0 + 32 * i, Q([at, at + 0x1000, next, 0]));
            all(ls, 0x1_F1B0 + 16 * i, i);
        }
    }
    all(ls, 0x1_F1F0, 4);
    for a in (0x2_1C60..0x2_1C70).step_by(4) {
        // Half have the spare picture to put on the main one.
        let x = g.next() & !0x00C0_0000;
        ls.set_w(a, x | (g.next() % 2 * 0x0040_0000));
        ls.set_w(a + 0x1C, 1 + g.next() % 9);
    }
    all(ls, 0x2_0E20, yes(g.next() % 2 == 0)[0]);
}

#[test]
fn the_job_starts_and_ends_as_the_lifted_one() {
    against(&START, frame);
}

/// Main memory where it isn't made up as it's asked for.
type Main = Vec<(u32, Vec<u8>)>;
thread_local! {
    pub(super) static MAIN: std::cell::RefCell<Main> = const { std::cell::RefCell::new(Vec::new()) };
}
/// The states of an effect's emitters.
const STATES: std::ops::Range<usize> = 0x3_1000..0x3_9000;

/// Whether what's at `a` isn't for anything: a state's words but the first, which only [`walk`]'s
/// test compares, and whether an emitter is drawn in all but its first. When there are several
/// effects a state may have what the one before left there.
pub(super) fn left_over(name: &str, a: usize) -> bool {
    match name {
        "effect" => a & 12 != 0 && (STATES.contains(&a) || a & !15 == 0x2_0BB0),
        "effects" => STATES.contains(&a) || a & !15 == 0x2_0BB0 && a & 12 != 0,
        _ => false,
    }
}

const EFFECTS: [Case; 2] = [
    ("effect", 0x1_9AC8, |j, _| j.effects()),
    ("effects", 0x1_9AC8, |j, _| j.effects()),
];

/// A list of up to three effects, each a tree of emitters. No module runs here, so nothing writes the
/// two streams of particles that are never loaded. In 2 of 40,000 (seeds 21472 and 22350) such a
/// stream is where an emitter's state was, over how long it waited, whose lanes but the first say
/// nothing: those two differ.
fn effects(ls: &mut Ls, g: &mut Rng, regs: &mut Regs, name: &str) {
    const PACKED: u32 = 0x2000;
    const KEPT: u32 = 0x1000;
    const LIST: u32 = 0x3_B900;
    const SETTINGS_OF: u32 = 0x4100_0000;
    const BLOCKS_OF: u32 = 0x4110_0000;
    const LINES: u32 = 0x4120_0000;
    const SETTINGS_AT: u32 = 0x4200_0000;
    const KEPT_AT: u32 = 0x5000_0000;
    tree(ls, g, regs, name);
    let all = |ls: &mut Ls, at: u32, x: u32| ls.set_q(at, Q([x; 4]));
    let bytes = |ls: &Ls, at: u32, n: u32| -> Vec<u8> {
        (at..at + n)
            .step_by(4)
            .flat_map(|a| ls.w(a).to_be_bytes())
            .collect()
    };

    // What the group itself has: its tracks, how it starts and its emitters.
    let from = SETTINGS;
    set_byte(ls, from + 3, 1 + g.next() % MOST);
    set_half(ls, from + 4, table(0));
    set_half(ls, from + 6, g.next() % 2 * (g.next() % 900));
    set_half(ls, from + 10, g.next() % 2 * 0x500);
    set_half(ls, from + 12, g.next() % 2 * 0x5C0);
    for by in (0x20..0x30).step_by(2) {
        set_half(ls, from + by, KEPT >> 7);
    }
    for by in 0x2A..0x2F {
        set_byte(ls, from + 0x30 + by, g.next() % 5);
    }
    for level in 0..TABLES {
        for i in 0..MOST {
            let at = from + table(level) + 160 * i;
            set_half(ls, at + 0x10, g.next() % 0x1F00);
        }
    }
    set_half(ls, ROOM + 10, saved(0) >> 4);
    let (packed, kept) = (bytes(ls, SETTINGS, PACKED), bytes(ls, ROOM, KEPT));

    let mut main: Main = Vec::new();
    let mut tables = [Vec::new(), Vec::new(), Vec::new()];
    for i in 0..4u32 {
        let two = |a: u32, b: u32| (a << 16 | b).to_be_bytes();
        tables[0].extend(two(i * 0x80, PACKED - g.next() % 100));
        tables[1].extend(two(
            i * 0x20,
            [i * 0x20 + 0x400, 0xFFFE][g.next() as usize % 2],
        ));
        main.push((KEPT_AT + 0x1000 * i, kept.clone()));
        main.push((SETTINGS_AT + 0x4000 * i, packed.clone()));
        // A line: its settings, size, place, turn, flags, seed and time left.
        let mut line = [0u32; 32];
        for x in &mut line {
            let half = |g: &mut Rng| {
                let h = g.next() & 0xC7FF;
                if h & 0x400 == 0 { 0 } else { h }
            };
            *x = half(g) << 16 | half(g);
        }
        line[2] = (g.next() % 2) << 16 | KEPT >> 4;
        for x in &mut line[4..7] {
            *x = g.float(20.0);
        }
        line[7] = g.next();
        line[23] = line[23] & 0xFFFF_0000 | g.next() & 0xFFFF;
        line[27] = line[27] & 0xFFFF_0000 | (g.next() % 300);
        tables[2].extend(line.iter().flat_map(|x| x.to_be_bytes()));
    }
    for (at, bytes) in [SETTINGS_OF, BLOCKS_OF, LINES].into_iter().zip(tables) {
        main.push((at, bytes));
    }
    MAIN.set(main);

    let views = 1 + g.next() % 4;
    for (by, x) in [
        (0x1780, views),
        (0x1708, SETTINGS_OF),
        (0x16F4, BLOCKS_OF),
        (0x16F0, LINES),
        (0xFE4, SETTINGS_AT),
        (0x1748, 0x4000_0000),
        (0x174C, 0x7700_0010),
    ] {
        ls.set_w(THESE + by, x);
    }
    all(ls, 0x2_0CA0, views);
    for at in [0x1_F620, 0x1_F630, 0x1_F640] {
        let most = [1.0, 20.0][g.next() as usize % 2];
        all(ls, at, g.float(most) & !SIGN);
    }
    all(ls, 0x1_F600, KEPT_AT);
    all(ls, 0x1_F610, (g.next() % 150) * 0x1_0001);
    let n = if name == "effect" {
        1
    } else {
        2 + g.next() % 3
    };
    let job = g.next() % 2;
    set_half(ls, THESE + 4, if job == 0 { n } else { 2 });
    set_half(ls, THESE + 6, 2 + n);
    ls.set_q(0x1_F300, Q([job, LIST, 0, 0]));
    for i in 0..8 {
        let seen = [0, g.next() % (1 << views)][g.next() as usize % 2];
        set_half(ls, LIST + 2 * i, seen << 12 | (g.next() % 4));
    }

    // Where things are here.
    for i in 0..5 {
        all(ls, 0x1_F160 + 16 * i, 0x2_4000 + 0x1080 * i);
    }
    for (i, at) in (0..).zip([0x1_F360, 0x1_F370, 0x1_F400]) {
        all(ls, at, 0x2_A000 + 0x400 * i);
    }
    for a in (0x2_A000..0x2_AC00).step_by(4) {
        ls.set_w(a, g.float(9.0));
    }
    for a in (THESE + 0xF80..THESE + 0xFB8).step_by(4) {
        ls.set_w(a, g.next() % 7);
    }
    ls.set_w(THESE + 0xFE4, SETTINGS_AT);
    all(ls, 0x1_F000, SETTINGS);
    all(ls, 0x1_F030, 0x3_9000);
    all(ls, 0x2_0B20, 0x3_BA00);
    for i in 0..7 {
        all(ls, 0x1_F050 + 16 * i, i);
    }
}

const JOB: [Case; 2] = [
    ("job", 0xD9C0, |j, r| {
        whole::play(j.ls, j.mfc, j.f, STACK, [r[0][0], r[1][0]]);
    }),
    ("long job", 0xD9C0, |j, r| {
        whole::play(j.ls, j.mfc, j.f, STACK, [r[0][0], r[1][0]]);
    }),
];

/// What nothing reads once the job has ended.
pub(super) fn gone(a: u32) -> bool {
    whole::dead(0x3_FD00).contains(&a)
}

/// The same with all of it in main memory, and nothing here but the job's image. As in [`effects`],
/// about 1 run in 1,000 differs in what only a module would have written, such as an emitter's box:
/// there it's what was in that place before.
fn job(ls: &mut Ls, g: &mut Rng, regs: &mut Regs, name: &str) {
    // Up to the stack.
    const HEAP_SIZE: u32 = 0x3_E000 - 0x2_2060;
    let image: Vec<Q> = (0..0x4000).map(|i| ls.q(16 * i)).collect();
    effects(
        ls,
        g,
        regs,
        if name == "job" { "effect" } else { "effects" },
    );
    const LISTED: u32 = 0x4130_0000;
    let copied = |ls: &Ls, at: u32, n: u32| -> Vec<u8> {
        (at..at + n)
            .step_by(4)
            .flat_map(|a| ls.w(a).to_be_bytes())
            .collect()
    };
    let number = ls.w(0x1_F300);
    let list = ls.w(0x1_F304);
    ls.set_w(THESE, LISTED);
    // What the job itself takes from there.
    for (by, at) in [(0xFE8, 0x1_F600), (0xF70, 0x1_F620), (0xF74, 0x1_F630)] {
        ls.set_w(THESE + by, ls.w(at));
    }
    let time = ls.w(0x1_F610) & 0xFFFF;
    set_half(ls, THESE + 0x1728, time);
    // The timings, the tables and the lights.
    let there = [0x1718, 0x175C, 0x1760, 0x1764, 0x1768, 0xF90, 0xF94, 0xFB8];
    for (i, by) in (1..).zip(there) {
        ls.set_w(THESE + by, LISTED + 0x1_0000 * i);
    }
    let shared = copied(ls, THESE, 0x1800);
    // There are two views.
    let list: Vec<u8> = (0..16)
        .flat_map(|i| {
            let x = ls.w(list + ((i * 2) & !3)) >> (16 * (i & 1 ^ 1));
            (x as u16 & 0x3FFF).to_be_bytes()
        })
        .collect();
    MAIN.with_borrow_mut(|m| {
        m.push((FRAME, shared));
        m.push((LISTED, list));
    });
    for (i, q) in (0..).zip(image) {
        ls.set_q(16 * i, q);
    }
    ls.set_w(0x50, HEAP_SIZE);
    *regs = [[0; 4]; 128];
    regs[1] = [0x3_FD00; 4];
    regs[3] = [FRAME; 4];
    regs[4] = [number; 4];
}

#[test]
fn the_whole_job_plays_as_the_lifted_one() {
    against(&JOB, job);
    MAIN.take();
}

#[test]
fn effects_play_as_the_lifted_ones() {
    against(&EFFECTS, effects);
    MAIN.take();
}
