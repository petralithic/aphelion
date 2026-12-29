//! The particle job's own functions, which no module calls, against the lifted ones.

use super::*;

mod groups;
mod real;
mod walk;
mod whole;

use aphelion_engine::jobs::particles::blocks::{self, Parent};
use aphelion_engine::jobs::particles::states;
use aphelion_engine::jobs::particles::unpack;

/// An emitter, what's unpacked of it, and the packed things.
const EMITTER: u32 = 0x3_1000;
const COMMON: u32 = 0x3_1800;
const PACKED: u32 = 0x2_4000;
const NEXT: u32 = 0x3_5000;

type Given = [[u32; 4]; 7];

/// A function: its name, where it is, and the same in Rust given its first registers.
type Case = (&'static str, u32, fn(&mut Parent, Given));

const UNPACKERS: [Case; 11] = [
    ("room", 0xC38, |j, _| unpack::room_for_view(j.ls)),
    ("mover", 0x1338, |j, r| {
        unpack::mover(j.ls, r[0][0]);
    }),
    ("common", 0x1468, |j, r| {
        unpack::common(j.ls, j.f, r[0][0]);
    }),
    ("particles", 0x2A88, |j, r| {
        unpack::particles(j.ls, j.f, r[0], r[1][0]);
    }),
    ("frame", 0x2E38, |j, _| unpack::frame(j.ls, j.f)),
    ("moves 0", 0x12A8, |j, r| moves(j.ls, r, 0)),
    ("moves 1", 0x1270, |j, r| moves(j.ls, r, 1)),
    ("moves 2", 0x2538, |j, r| moves(j.ls, r, 2)),
    ("moves 3", 0x2228, |j, r| moves(j.ls, r, 3)),
    ("moves 4", 0x1908, |j, r| moves(j.ls, r, 4)),
    ("moves", 0xA80, |j, r| {
        let kind = j.ls.w(r[0][0] + 0x50);
        moves(j.ls, r, kind);
    }),
];

fn moves(ls: &mut Ls, r: Given, kind: u32) {
    assert!(unpack::moves(ls, Fpu::current(), r[0][0], kind));
}

/// Packed settings: any bytes, with the tracks' counts small enough to have room.
fn packed(ls: &mut Ls, g: &mut Rng, regs: &mut Regs, name: &str) {
    let kind = g.next() % 5;
    let kinds = ["moves 0", "moves 1", "moves 2", "moves 3", "moves 4"];
    let name = if name == "moves" {
        kinds[kind as usize]
    } else {
        name
    };
    for a in (PACKED..NEXT).step_by(4) {
        ls.set_w(a, g.next());
    }
    let from = PACKED + 0x1000 + 16 * (g.next() % 64);
    let mut byte = |a: u32, x: u32| {
        let shift = 24 - 8 * (a & 3);
        ls.set_w(a, ls.w(a) & !(0xFF << shift) | x << shift);
    };
    // How many values each track has, as every kind has them.
    let counts: &[u32] = match name {
        "particles" | "frame" => &[],
        "moves 2" => &[10],
        "moves 3" => &[0x28, 0x29, 0x2A, 0x2B],
        _ => &[0x38, 0x39, 0x6C, 0x6D, 0x6E, 0x6F, 0x7E, 0x7F, 0x8E],
    };
    for by in counts {
        byte(from + by, g.next() % 9);
    }
    for by in [0x20, 0x30]
        .into_iter()
        .flat_map(|b| (0x2A..0x2F).map(move |i| b + i))
    {
        if counts.is_empty() {
            byte(from + by, g.next() % 9);
        }
    }
    if name.starts_with("moves") {
        byte(from, g.next() % 7);
    }
    // The kinds of start and turning are left out one time in four each.
    // The places among the packed things are whole vectors.
    let offsets: &[u32] = match name {
        "common" => &[10],
        "particles" => &[12, 14],
        "frame" => &[6, 10, 12],
        "moves 0" => &[6],
        _ => &[],
    };
    for by in offsets {
        byte(from + by, 0x10);
        byte(from + by + 1, g.next() & 0xF0);
    }
    if name == "common" && g.next() % 2 == 0 {
        // One of the shared timings.
        byte(from + 10, 0x80);
        byte(from + 11, g.next() % 4);
    }
    let missing = g.next();
    for (bit, by) in [(0, 10), (2, 12), (4, 14), (6, 6)] {
        if missing >> bit & 3 == 0 && (counts.is_empty() || name == "moves 0") {
            byte(from + by, 0);
            byte(from + by + 1, 0);
        }
    }
    if name == "particles" {
        // A track of turns that has a few.
        let turns = 0x2000 + 16 * (g.next() % 64);
        ls.set_w(
            from + 12,
            ls.w(from + 12) & 0xFFFF_0000 | if missing >> 8 & 3 == 0 { 0 } else { turns },
        );
        let a = PACKED + turns + 8;
        ls.set_w(a, ls.w(a) & 0xFFFF_00FF | (g.next() % 9) << 8);
    }
    let base = if name == "frame" { from } else { PACKED };
    ls.set_q(0x1_F410, Q([g.next(), base, g.next(), g.next()]));
    for a in (EMITTER..COMMON + 0x600).step_by(4) {
        ls.set_w(a, g.next());
    }
    ls.set_w(EMITTER + 0x140, from);
    ls.set_w(EMITTER + 0x50, kind);
    ls.set_w(EMITTER + 0x190, from);
    if g.next() % 2 == 0 {
        ls.set_q(COMMON + 0x50, Q([g.next() % 6; 4]));
    }
    ls.set_q(0x1_F010, Q([NEXT + g.next() % 64; 4]));
    ls.set_q(0x1_F580, Q([NEXT + g.next() % 64; 4]));
    ls.set_q(0x2_0F00, Q([g.next() % 0x800; 4]));
    ls.set_q(0x2_0E20, Q([(g.next() & 1).wrapping_neg(); 4]));
    ls.set_q(0x2_0CA0, Q([1 + g.next() % 2; 4]));
    for a in (0x1_F730..0x1_F770).step_by(16) {
        let x = g.float(if a == 0x1_F740 { 3000.0 } else { 2.0 });
        ls.set_q(a, Q([x; 4]));
    }
    (regs[3], regs[4]) = ([EMITTER; 4], [g.next() % 16; 4]);
    match name {
        "common" | "mover" => regs[3] = [from; 4],
        "particles" => (regs[3], regs[4]) = ([from; 4], [COMMON; 4]),
        _ => {}
    }
}

#[test]
fn the_unpackers_match_the_lifted_ones() {
    against(&UNPACKERS, packed);
}

/// Runs each of `cases` both ways from what `fill` makes up.
fn against(cases: &[Case], fill: fn(&mut Ls, &mut Rng, &mut Regs, &str)) {
    let Some(image) = std::env::var_os("APH_LIFTED_SPU")
        .and_then(|s| std::fs::read(Path::new(&s).with_file_name("spu_jobs/job_B68E80.bin")).ok())
    else {
        return;
    };
    let mut l = Lifted::new().expect("lifted code is compiled in");
    if !l.has(Job::Particles) {
        return;
    }
    let seeds: u64 = std::env::var("APH_CHANGED_SEEDS").map_or(200, |s| s.parse().unwrap());
    let p = l.ls().cast::<[u8; LS_SIZE]>();
    let run = Run {
        index: 0,
        game_ns: 0,
        entry_regs: regs_bytes(&[[0; 4]; 128]),
        entry: Vec::new(),
        xfers: Vec::new(),
        chans: Vec::new(),
        exit_regs: regs_bytes(&[[0; 4]; 128]),
        exit: Vec::new(),
    };
    let mut bad = 0;
    with_spu_float_mode(|| {
        for &(name, at, ours) in cases {
            let (mut wrong, mut stopped) = (0, 0);
            for seed in 0..seeds {
                let mut g = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                // SAFETY: the context's local store, on this thread.
                let ls = unsafe {
                    *p = [0; LS_SIZE];
                    (&mut *p)[0x100..0x100 + image.len()].copy_from_slice(&image);
                    &mut Ls::from_ptr(p.cast())
                };
                let mut regs = setup(ls, &mut g);
                fill(ls, &mut g, &mut regs, name);
                // SAFETY: as above.
                let start = Box::new(unsafe { *p });
                let first = [3, 4, 5, 6, 7, 8, 9].map(|i| regs[i]);
                let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, lined()) };
                if let Err(e) = l.call_at(Job::Particles, at, &mut regs, &mut mfc) {
                    // The game's own check that a kind it has no code for never comes.
                    assert!(e.contains("stop (0x3fff)"), "{name} seed {seed}: {e}");
                    stopped += 1;
                    continue;
                }
                // SAFETY: as above.
                let want = Box::new(unsafe { *p });
                let theirs = mfc.puts().to_vec();
                let want = returned(want, name, regs[3]);
                unsafe { *p = *start };
                let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, lined()) };
                let mut job = Parent {
                    ls,
                    mfc: &mut mfc,
                    f: Fpu::current(),
                    modules: [0; 5],
                    stack: STACK,
                };
                ours(&mut job, first);
                let puts = mfc.puts() == theirs;
                let got = unsafe { &*p };
                let differs = (0..LS_SIZE).find(|&a| {
                    got[a] != want[a]
                        && !(0x3_F000..0x3_FD20).contains(&a)
                        && !first_only(a)
                        && !(name == "play group"
                            && walk::STATES.contains(&a)
                            && said_once(got, want.as_slice(), a & !15))
                        && !whole::left_over(name, a)
                        && !(name.ends_with("job") && whole::gone(a as u32))
                        && !(whole::ONCE.iter().any(|r| r.contains(&a))
                            && said_once(got, want.as_slice(), a & !15))
                });
                if differs.is_none() && puts {
                    continue;
                }
                let a = differs.unwrap_or(0);
                wrong += 1;
                if wrong <= 2 {
                    let a = a as u32 & !15;
                    // SAFETY: copies of a store, only read.
                    let (was, is, next) = unsafe {
                        (
                            Ls::from_ptr(want.as_ptr().cast_mut()).q(a).0,
                            ls.q(a).0,
                            Ls::from_ptr(start.as_ptr().cast_mut()).w(0x1_F010),
                        )
                    };
                    eprintln!(
                        "{name} seed {seed}: {a:05X} {is:08X?} lifted {was:08X?}; next was {next:05X}; puts {puts}"
                    );
                }
            }
            eprintln!("{name}: {wrong} of {seeds} differ, {stopped} stopped");
            assert!(stopped * 10 < seeds.max(10));
            // Whole effects without their modules send out some of what was in a place before.
            let left = if name.ends_with("job") || name == "effect" {
                seeds / 201 * 2
            } else {
                0
            };
            if wrong > left {
                bad += wrong;
            }
        }
    });
    assert_eq!(bad, 0);
}

/// Where the test puts what a function returns, for those whose names end in ?.
const RETURNED: u32 = 0x3_FF00;
fn returned(mut ls: Box<[u8; LS_SIZE]>, name: &str, r: [u32; 4]) -> Box<[u8; LS_SIZE]> {
    if name.ends_with('?') {
        // SAFETY: a copy of a store that nothing else has.
        let ls = unsafe { &mut Ls::from_ptr(ls.as_mut_ptr()) };
        ls.set_q(RETURNED, Q([r[0]; 4]));
    }
    ls
}

/// What main memory has: in a line that counts what's queued, how many at its second vector.
fn lined() -> aphelion_engine::replay::Change {
    let mut other = brought();
    Box::new(move |ea, lsa, data| {
        other(ea, lsa, data);
        if ea >> 24 == 0x77 && data.len() == 128 {
            data[16..20].copy_from_slice(&(ea >> 7 & 0x3FF).to_be_bytes());
        }
        whole::MAIN.with_borrow(|m| {
            for (at, bytes) in m {
                let by = ea.wrapping_sub(*at) as usize;
                if let Some(from) = bytes.get(by..) {
                    let n = from.len().min(data.len());
                    data[..n].copy_from_slice(&from[..n]);
                }
            }
        });
        if ea == whole::FRAME && data.len() == 0x1800 {
            data[0x1780..0x1784].copy_from_slice(&2u32.to_be_bytes());
        }
    })
}

/// Whether the vector at `a`, of an emitter's state, has the same first lane, the only one that says
/// anything: the others are as Rust leaves them, 0 or the first again.
fn said_once(got: &[u8], want: &[u8], a: usize) -> bool {
    let q = |i: usize| &got[a + 4 * i..a + 4 * i + 4];
    got[a..a + 4] == want[a..a + 4]
        && ((1..4).all(|i| q(i) == q(0)) || (1..4).all(|i| q(i) == [0; 4]))
}

/// Whether `a` is in a lane that says nothing: of the sets' counts and addresses, which only
/// their first says.
fn first_only(a: usize) -> bool {
    let counts = (0x2_0130..0x2_06C0).contains(&a)
        || (0x1_F010..0x1_F050).contains(&a)
        // How many particles are new.
        || (0x2_1640..0x2_1650).contains(&a)
        || (KEPT_OF as usize..KEPT_OF as usize + 0x200).contains(&a);
    counts && a & 12 != 0
}

/// The emitter's state, what's kept of it, and its moves' settings.
const STATE: u32 = 0x3_1E00;
const KEPT_OF: u32 = 0x3_2200;
const MOVES: u32 = 0x3_2600;
/// The line of the effect in use, and a float's sign.
const LINE: u32 = 0x1_F480;
const SIGN: u32 = 1 << 31;

const BLOCKS: [Case; 6] = [
    ("make room", 0x3D70, |j, r| {
        j.make_room(r[0][0], r[1][0]);
    }),
    ("bring", 0x3538, |j, r| {
        j.bring(r[0][0]);
    }),
    ("put out", 0x3300, |j, r| j.put_out(r[0][0])),
    ("grow", 0x3B60, |j, _| j.grow()),
    ("step", 0x4728, |j, r| {
        let [mut waiting, mut first] = [5, 6].map(|i| j.ls.w(r[i][0]) != 0);
        j.step(r[2][0] >> 7 & 1, r[4][0], &mut waiting, &mut first);
        for (i, on) in [(5, waiting), (6, first)] {
            blocks::all(j.ls, r[i][0], if on { !0 } else { 0 });
        }
    }),
    ("start corners", 0xDD80, |j, _| j.start_corners()),
];

/// A set of blocks to go through, and one half full to add the living to.
fn stepping(ls: &mut Ls, g: &mut Rng, mut regs: Regs, sizes: [u32; 5]) -> Regs {
    let mut next = 0x2_2100;
    let mut take = |blocks: u32| {
        sizes.map(|size| {
            next += (size * blocks + 144) & !15;
            next - ((size * blocks + 15) & !15)
        })
    };
    let (from, to) = (take(6), take(22));
    for a in (from[0]..to[0] + 288 * 22).step_by(4) {
        ls.set_w(a, g.next());
    }
    // From none living to all, a block at a time.
    for at in (from[0]..from[0] + 6 * 288).step_by(288) {
        let most = g.next() % 9;
        for a in (at..at + 16).step_by(4) {
            let mut one = || if g.next() % 8 < most { 0x40 } else { 0 };
            let (a_, b) = (one(), one());
            ls.set_w(a, ls.w(a) & 0xFFBF_FFBF | a_ << 16 | b);
        }
    }
    let mut all = |at: u32, x: u32| ls.set_q(at, Q([x; 4]));
    let which = g.next() % 2;
    let count = g.next() % 100;
    let (set, room) = (0x2_0140 + (which << 7), 0x2_02C0 + (which << 7));
    all(set, [g.next() % 49, 48, 0][g.next() as usize % 3]);
    all(room, g.next() % 160);
    let done = g.next() % (count / 8 + 1);
    all(0x2_0240, count);
    all(0x2_0250, g.next() % 1000);
    all(0x2_0260, count.div_ceil(8));
    all(0x2_0540, done * 8);
    all(0x2_0560, done);
    for i in 0..5 {
        let by = i as u32 * 16 + 0x30;
        all(set + by, from[i]);
        all(0x2_0240 + by, to[i]);
        all(0x2_0440 + by, to[i] + sizes[i] * (count / 8));
        all(0x2_03C0 + by, to[i]);
        all(0x2_0540 + by, 0x6000_0000 + g.next() % 0x100 * 128);
    }
    let flags = [DATA, DATA + 16];
    let waiting = if done != 0 && g.next() % 2 == 0 {
        !0
    } else {
        0
    };
    all(flags[0], waiting);
    all(flags[1], (g.next() % 2).wrapping_neg());
    (regs[5], regs[6]) = ([set; 4], [room; 4]);
    regs[7] = [[0, g.next() % 50][g.next() as usize % 2]; 4];
    (regs[8], regs[9]) = ([flags[0]; 4], [flags[1]; 4]);
    regs
}

/// An emitter with particles in main memory and room for them here.
fn sets(ls: &mut Ls, g: &mut Rng, regs: &mut Regs, name: &str) {
    for a in (0x2_1380..0x2_13B0).step_by(4) {
        ls.set_w(a, g.float(100.0));
    }
    for a in (EMITTER..0x3_4000).step_by(4) {
        ls.set_w(a, g.float(50.0));
    }
    ls.set_q(0x2_1630, Q([EMITTER, STATE, 0, 0]));
    ls.set_w(EMITTER, g.next());
    ls.set_q(EMITTER + 0x150, Q([MOVES; 4]));
    ls.set_q(STATE + 0x120, Q([KEPT_OF; 4]));
    let (kept, drawn) = (g.next() % 16, [8, 16, 32, 48][g.next() as usize % 4]);
    let mut all = |at: u32, x: u32| ls.set_q(at, Q([x; 4]));
    all(0x2_0B40, kept);
    for (i, x) in (0..).zip([288, 64, 48, kept * 8]) {
        all(0x2_1A90 + 16 * i, x);
    }
    all(MOVES + 0x690, drawn);
    all(MOVES + 0x6A0, drawn * 8);
    all(MOVES + 0x6B0, g.next());
    all(MOVES + 0x10, 1);
    all(0x1_F270, 2);
    all(0x2_0BB0, 0);
    if name == "start corners" {
        all(0x2_0BB0, g.next() % 3);
        all(0x1_F280, 0);
    }
    all(0x1_F010, 0x2_2100);
    all(0x1_F040, 0x2_2100 + 0x2000 + g.next() % 0xC000);
    all(0x2_14B0, 0x4000_0000 + (g.next() % 0x1000) * 128);
    all(0x2_14C0, 0x5000_0000 + (g.next() % 0x1000) * 128);
    for i in 0..5 {
        all(KEPT_OF + 0x150 + 16 * i, g.next() % 0x8000 * 16);
        all(0x1_F070 + 16 * (i & 1), g.next() % 16);
    }
    all(KEPT_OF + 0x10, g.next() % 700);
    let more = g.next() % 8;
    // Sets half gone through.
    for set in [
        0x2_0140, 0x2_01C0, 0x2_0240, 0x2_02C0, 0x2_0340, 0x2_03C0, 0x2_04C0, 0x2_0540,
    ] {
        let n = g.next() % 60;
        all(set, 8 * n + if set == 0x2_0240 { more } else { 0 });
        all(set + 0x10, g.next() % 500);
        all(set + 0x20, n);
        for i in 0..5 {
            let here = 0x2_2200 + g.next() % 0xC00 * 16;
            let there = 0x6000_0000 + g.next() % 0x8000 * 16;
            let main = matches!(set, 0x2_04C0 | 0x2_0540);
            all(set + 0x30 + 16 * i, if main { there } else { here });
        }
    }
    all(0x2_0130, g.next() % 2);
    (regs[3], regs[4]) = ([EMITTER; 4], [STATE; 4]);
    if name == "step" {
        *regs = stepping(ls, g, *regs, [288, 64, 48, kept * 8, drawn * 8]);
    }
    if name == "put out" {
        regs[3] = [g.next() % 2 * 7; 4];
    }
}

#[test]
fn the_sets_of_blocks_match_the_lifted_ones() {
    against(&BLOCKS, sets);
}

/// The parent's functions that pack and unpack what's kept, by their first two arguments.
const STATES: [Case; 17] = [
    ("line", 0x9360, |j, _| states::unpack_line(j.ls, j.f)),
    ("pack line", 0x8FE8, |j, r| {
        states::pack_line(j.ls, j.f, r[0][0])
    }),
    ("group", 0x91A0, |j, _| states::unpack_group(j.ls, j.f)),
    ("pack group", 0x8E28, |j, _| states::pack_group(j.ls, j.f)),
    ("placed", 0x9A38, |j, r| {
        states::unpack_placed(j.ls, j.f, r[0], r[1][0])
    }),
    ("pack placed", 0x8A18, |j, r| {
        states::pack_placed(j.ls, j.f, r[0][0], r[1][0])
    }),
    ("blocks", 0x8128, |j, r| states::set_blocks(j.ls, r[0][0])),
    ("state 0", 0x85A0, |j, r| {
        states::unpack(j.ls, j.f, 0, r[0][0], r[2][0])
    }),
    ("state 1", 0x98E8, |j, r| {
        states::unpack(j.ls, j.f, 1, r[0][0], r[2][0])
    }),
    ("state 2", 0x86C8, |j, r| {
        states::unpack(j.ls, j.f, 2, r[0][0], r[2][0])
    }),
    ("state 3", 0x8630, |j, r| {
        states::unpack(j.ls, j.f, 3, r[0][0], r[2][0])
    }),
    ("state 4", 0x8440, |j, r| {
        states::unpack(j.ls, j.f, 4, r[0][0], r[2][0])
    }),
    ("pack state 0", 0x8060, |j, r| {
        states::pack(j.ls, j.f, 0, r[0][0], r[2][0])
    }),
    ("pack state 1", 0x8958, |j, r| {
        states::pack(j.ls, j.f, 1, r[0][0], r[2][0])
    }),
    ("pack state 2", 0x8870, |j, r| {
        states::pack(j.ls, j.f, 2, r[0][0], r[2][0])
    }),
    ("pack state 3", 0x7FD8, |j, r| {
        states::pack(j.ls, j.f, 3, r[0][0], r[2][0])
    }),
    ("pack state 4", 0x7EA0, |j, r| {
        states::pack(j.ls, j.f, 4, r[0][0], r[2][0])
    }),
];

/// Kept things as any bits and unpacked ones as floats, numbers and turns.
fn kept(ls: &mut Ls, g: &mut Rng, regs: &mut Regs, name: &str) {
    let packing = name.starts_with("pack");
    for a in (0x2_1200..0x2_1640).chain(0x3_0000..0x3_4000).step_by(4) {
        let most = [1.0, 3.0, 40.0][g.next() as usize % 3];
        let x = if packing { g.float(most) } else { g.next() };
        ls.set_w(a, x);
    }
    let packed = 0x3_4000;
    for a in (LINE..LINE + 0x100)
        .chain(packed..packed + 0x200)
        .step_by(4)
    {
        ls.set_w(a, g.next());
    }
    ls.set_q(0x1_F580, Q([packed; 4]));
    let mut all = |at: u32, x: u32| ls.set_q(at, Q([x; 4]));
    all(0x1_F600, 0x4000_0000);
    all(0x1_F670, 0x4100_0000);
    all(0x1_F040, 0x2_8000 + g.next() % 0x1000);
    all(0x2_0CA0, g.next() % 5);
    all(0x2_0120, g.next() % 8);
    all(0x2_1630, EMITTER);
    all(EMITTER + 0x150, MOVES);
    all(MOVES, g.next() % 7);
    let (state, unpacked, shape) = (STATE, KEPT_OF, 0x3_2A00);
    all(state + 0x110, packed + g.next() % 8 * 16);
    all(state + 0x120, unpacked);
    all(
        unpacked + 0x40,
        if name == "pack state 2" {
            g.next()
        } else {
            shape
        },
    );
    all(0x2_14A0, packed + g.next() % 0x400 * 16);
    all(0x2_14D0, g.next() % 0x4_0000);
    all(0x2_14E0, packed + g.next() % 0x400 * 16);
    let placed = 0x3_3000;
    if packing {
        all(placed + 0x290, packed + (g.next() % 3) * 0x100);
        all(placed + 0x110, packed + g.next() % 0x400 * 16);
        for at in [placed + 0x20, placed + 0x1C0, unpacked + 0x20] {
            all(at, g.float(1.0) & !SIGN);
        }
        // Real turns, and the angles where they can't be told.
        for at in [
            0x2_1320,
            0x2_15C0,
            placed + 0x30,
            placed + 0x70,
            unpacked + 0x20,
        ] {
            if name == "pack state 4" || name == "pack state 2" {
                break;
            }
            for a in (at..at + 0x30).step_by(4) {
                ls.set_w(a, if g.next() % 12 == 0 { 0 } else { g.float(1.0) });
            }
        }
    } else {
        // Halves with an exponent, or 0.
        for a in (LINE..LINE + 0x100)
            .chain(packed..packed + 0x200)
            .step_by(2)
        {
            let (h, big) = (g.next() & 0xFFFF, g.next() % 4 == 0);
            set_half(
                ls,
                a,
                if h & 0x7C00 == 0 {
                    0
                } else if big {
                    h
                } else {
                    h & 0xC7FF
                },
            );
        }
        set_half(ls, packed + 6, g.next() % 2 * 0x10);
    }
    (regs[3], regs[4], regs[5]) = ([EMITTER; 4], [placed; 4], [state; 4]);
    match name {
        "placed" | "pack placed" => regs[3] = [packed; 4],
        "blocks" => {
            regs[3] = [packed + g.next() % 32 * 2; 4];
            set_half(ls, regs[3][0] + 2, 0xFFF8 + g.next() % 8);
        }
        "pack line" => regs[3] = [g.next() % 16; 4],
        _ => {}
    }
}

#[test]
fn the_kept_states_match_the_lifted_ones() {
    against(&STATES, kept);
}

fn set_half(ls: &mut Ls, at: u32, x: u32) {
    let (w, up) = (ls.w(at & !3), 16 - 8 * (at & 2));
    ls.set_w(at & !3, w & !(0xFFFF << up) | (x & 0xFFFF) << up);
}
