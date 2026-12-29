//! The particle job's groups and the starting of emitters.

use super::*;
use aphelion_engine::jobs::particles::groups;

/// How an emitter is to start, its light and how far it shows.
const START: u32 = 0x3_3000;
const LIGHT: u32 = 0x3_3200;
const REACH: u32 = 0x3_3300;
/// How a group turns, and where its place comes from.
const TURNS: u32 = 0x3_3400;
const FROM: u32 = 0x3_3500;
pub(super) const THESE: u32 = 0x3_A000;
pub(super) const ROOM: u32 = 0x2_4000;

pub(super) const fn yes(is: bool) -> [u32; 4] {
    [if is { !0 } else { 0 }; 4]
}

/// Those whose names end in ? are for what they return.
const GROUPS: [Case; 14] = [
    ("start random", 0x1_AA48, |j, r| {
        groups::start_random(j.ls, r[0][0])
    }),
    ("visible?", 0x7D68, |j, r| {
        let seen = groups::visible(j.ls, j.f, r[0]);
        j.ls.set_q(RETURNED, Q([u32::from(seen); 4]));
    }),
    ("wanted?", 0x9F18, |j, r| {
        let on = groups::wanted(j.ls, r[1][0]);
        j.ls.set_q(RETURNED, Q(yes(on)));
    }),
    ("first level", 0x9F68, |j, _| groups::first_level(j.ls)),
    ("wraps", 0x9FF8, |j, r| j.wraps(r[0][0])),
    ("pictures", 0x9DD0, |j, r| j.pictures(r[0][0])),
    ("face", 0xA0A8, |j, _| j.face()),
    ("start group", 0xA330, |j, _| groups::start_group(j.ls, j.f)),
    ("step group", 0xAAF0, |j, _| groups::step_group(j.ls, j.f)),
    ("start emitter?", 0xA4E0, |j, r| {
        let on = groups::start_emitter(j, r[0][0], r[1][0], r[2][0]);
        j.ls.set_q(RETURNED, Q([u32::from(on); 4]));
    }),
    ("keep count", 0x7E28, |j, r| {
        groups::keep_count(j.ls, r[2][0])
    }),
    ("keep waits", 0x8038, |j, r| {
        groups::keep_waits(j.ls, r[0][0], r[1][0], r[2][0], r[3][0]);
    }),
    ("waits", 0x8090, |j, r| {
        let to = [r[1], r[2], r[3]].map(|r| r[0]);
        for (at, x) in to.into_iter().zip(groups::waits(j.ls, r[0][0])) {
            j.ls.set_q(at, Q(x));
        }
    }),
    ("new state", 0x85F8, |j, r| {
        groups::new_state(j.ls, [r[0], r[1], r[2], r[3]]);
    }),
];

/// A group and an emitter to start in it.
pub(super) fn starting(ls: &mut Ls, g: &mut Rng, regs: &mut Regs, name: &str) {
    let two = |x: u32| [x << 16 | x & 0xFFFF; 4];
    for a in (0x1_FBD0..0x2_0100)
        .chain(0x2_0B00..0x2_1600)
        .chain(EMITTER..0x3_4000)
        .chain(THESE..THESE + 0x1800)
        .step_by(4)
    {
        ls.set_w(a, g.float(3.0));
    }
    ls.set_w(0x2_1C40, THESE);
    let all = |ls: &mut Ls, at: u32, x: u32| ls.set_q(at, Q([x; 4]));

    // The tracks, some over and some starting anew.
    let step = [0, 4, 9, 200][g.next() as usize % 4];
    let own = [
        (0x2_0F20, 0x70, 0x2_1520),
        (0x2_0FA0, 0x70, 0x2_1530),
        (0x2_10E0, 0x70, 0x2_1550),
        (0x2_1160, 0x80, 0x2_1560),
    ];
    for (i, (at, sampler, left)) in own.into_iter().enumerate() {
        let sized = i == 2;
        track_arguments(ls, g, regs, if sized { 0x18 } else { 0x14 });
        let r = if sized { 3 } else { 4 };
        ls.set_q(left, Q(regs[r]));
        if g.next() % 3 == 0 {
            ls.set_q(left, Q(two(g.next() % (step + 1))));
        }
        let places = [0, sampler, 0x20, 0x60, 0x50, 0x30, 0x40];
        for (by, x) in places.into_iter().zip(&regs[r + 1..]) {
            ls.set_q(at + by, Q(*x));
        }
        if g.next() % 8 == 0 {
            ls.set_q(at, Q([0; 4]));
        }
        ls.set_q(at + 0x10, Q(two([0, 0xFFFF][g.next() as usize % 2])));
        if i == 0 {
            if regs[r + 2][0] == tracks::SAMPLERS[0] {
                ls.set_q(at + sampler, Q([tracks::SAMPLERS[2]; 4]));
                ls.set_q(at + 0x50, Q([KEYS + 0x100; 4]));
            }
            ls.set_q(at + 0x30, Q([COLOURS; 4]));
            ls.set_q(at + 0x40, Q([COLOURS + 0x100; 4]));
        }
        all(ls, 0x2_1570 + 16 * i as u32, g.next() & 0xFF);
    }
    ls.set_q(0x2_1020, Q(two(g.next() % 500)));
    ls.set_q(0x2_1030, Q(two([0, 0xFFFF][g.next() as usize % 2])));
    ls.set_q(0x2_1540, Q(two(g.next() % 300)));
    all(ls, 0x2_1510, 0);
    ls.set_q(0x2_0B70, Q(two(step)));
    ls.set_q(0x2_0E80, Q(two(g.next() % 3 * (g.next() % 900))));
    ls.set_q(0x2_1500, Q(two(g.next() % 3 * (g.next() % 400))));
    all(ls, 0x2_0E90, g.next() % 2 * TURNS);
    ls.set_w(TURNS, g.next());
    all(ls, 0x2_0EA0, g.next() % 2 * FROM);
    all(ls, 0x2_0E40, FROM);
    all(ls, 0x2_12B0, g.next() & !(g.next() & 0x20_0000));
    all(ls, 0x2_14F0, g.next() % 2);
    all(ls, 0x2_0CA0, 1 + g.next() % 4);
    all(ls, 0x2_0CB0, THESE + 0x80);
    all(ls, 0x2_0BC0, g.next() % 2);
    all(ls, THESE + 0x1780, 1 + g.next() % 4);

    // Views whose planes something can be in.
    let views = 1 + g.next() % 3;
    for view in 0..views {
        let at = THESE + 0x80 + 0x100 * view;
        for a in (at + 0x30..at + 0x40)
            .chain(at + 0x70..at + 0x80)
            .step_by(4)
        {
            ls.set_w(a, g.float(9.0) & !(g.next() & SIGN));
        }
        let last = ls.w(at + 0x7C) & !1;
        ls.set_w(at + 0x7C, last | u32::from(view + 1 < views));
    }
    ls.set_w(THESE + 0xF78, 0x7700_0000 + g.next() % 600 * 128);
    ls.set_w(THESE + 0x10, 0x4000_0000 + g.next() % 0x1000 * 16);
    for at in [0x1_F620, 0x1_F630, 0x1_F640] {
        let most = [1.0, 20.0][g.next() as usize % 2];
        let x = g.float(most);
        all(ls, at, x & !(g.next() & SIGN));
    }

    // Room, and how much is taken of it.
    all(ls, 0x1_F010, 0x2_2100);
    all(ls, 0x1_F040, ROOM + 0x3000 + g.next() % 0x1000);
    all(ls, 0x1_F580, ROOM);
    all(ls, 0x2_0E60, g.next() % 12);
    all(ls, 0x2_0F00, 0x4000_0000 + g.next() % 0x1000 * 16);
    all(ls, 0x2_14A0, ROOM + 0x3800 + g.next() % 64 * 16);
    all(ls, 0x2_14D0, 0x4000_0000 + g.next() % 0x1000 * 16);
    all(ls, 0x2_0120, g.next() % 5);
    all(ls, 0x2_1280, g.next() % 4);
    for at in [0x1_F6A0, 0x1_F6C0] {
        all(ls, at, g.next() % 200);
    }
    for at in [0x1_F680, 0x1_F690, 0x1_F6B0] {
        all(ls, at, 0x5000_0000 + g.next() % 0x1000 * 32);
    }
    all(ls, 0x1_F720, g.next() % 4);
    for at in (0x1_F070..0x1_F130).step_by(16) {
        all(ls, at, g.next() % 16);
    }
    for a in (0x2_1200..0x2_1280).step_by(4) {
        ls.set_w(a, g.next());
    }

    // The emitter: where it starts, its light, what its kind has.
    let kind = match name {
        "nested" => 0,
        _ => g.next() % 5,
    };
    all(ls, EMITTER, g.next());
    all(ls, EMITTER + 0x50, kind);
    all(ls, EMITTER + 0x60, REACH);
    all(ls, EMITTER + 0x150, MOVES);
    all(ls, EMITTER + 0x160, g.next() % 2 * LIGHT);
    ls.set_q(EMITTER + 0x4D0, Q([0; 4].map(|_| g.next())));
    ls.set_q(EMITTER + 0x180, Q([0; 4].map(|_| g.next())));
    ls.set_q(EMITTER + 0x210, Q([g.next(); 4]));
    all(ls, EMITTER + 0x80, g.float(200.0) & !SIGN);
    all(ls, EMITTER + 0x90, g.float(0.9) & !SIGN);
    if g.next() % 2 == 0 {
        all(ls, REACH, 0);
    }
    all(ls, REACH + 0x80, g.next());
    all(ls, START, g.next() % 7);
    all(ls, START + 0x30, g.next() % 7);
    all(ls, TURNS + 0x10, g.next() % 7);
    all(ls, LIGHT + 0x10, g.next() % 7);
    for at in (START + 0x40..START + 0x80).step_by(16) {
        all(ls, at, g.float(200.0));
    }
    all(ls, STATE, g.next());
    for at in (STATE + 0x1A0..STATE + 0x1E0).step_by(16) {
        let n = [g.next() % 256, (g.next() % 256) | 1 << 31, !0][g.next() as usize % 3];
        all(ls, at, n);
    }
    all(ls, STATE + 0x110, ROOM + 0x3800);
    all(ls, STATE + 0x120, KEPT_OF);
    all(ls, KEPT_OF + 0x10, g.next() % 700);
    match kind {
        0 => all(ls, MOVES + 0x10, g.next() % 9),
        4 => {
            all(ls, MOVES, g.next() % 7);
            for by in [0x30, 0x40, 0x690] {
                all(ls, MOVES + by, g.next() % 60);
            }
            all(ls, MOVES + 0x680, LIGHT);
            all(ls, MOVES + 0x6B0, yes(g.next() % 2 == 0)[0]);
            ls.set_w(LIGHT, g.next() % 2 * ls.w(LIGHT));
        }
        _ => {}
    }

    (regs[3], regs[4], regs[5]) = ([STATE; 4], [EMITTER; 4], [START; 4]);
    match name {
        "start random" => regs[3] = [g.next(); 4],
        "visible?" => regs[3] = [0; 4].map(|_| g.float(4.0)),
        "wraps" => regs[3] = [EMITTER; 4],
        "keep count" => regs[5] = [STATE; 4],
        "keep waits" => {
            (regs[4], regs[5]) = ([g.next(); 4], [g.next(); 4]);
            regs[6] = [g.float(1.0) & !SIGN; 4];
        }
        "waits" => (regs[4], regs[5], regs[6]) = ([DATA; 4], [DATA + 16; 4], [DATA + 32; 4]),
        _ => {}
    }
}

#[test]
fn the_groups_match_the_lifted_ones() {
    against(&GROUPS, starting);
}
