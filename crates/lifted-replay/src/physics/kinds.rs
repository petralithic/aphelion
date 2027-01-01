//! What each kind of joint and a contact asks of its bodies, against the module the original has
//! for it, on made-up ones: hardly any recording has a joint or a contact.

use super::*;
use aphelion_engine::jobs::fields::LockMfc;
use aphelion_engine::jobs::physics::kinds::{self, Link};
use aphelion_engine::jobs::physics::load::Heap;
use aphelion_engine::jobs::physics::places;
use aphelion_engine::jobs::physics::solver::{self, Island};

/// Each kind's module, by its address in the program.
const KINDS: [(u32, &str); 11] = [
    (1, "B30A80"),
    (2, "B2F380"),
    (4, "B2E900"),
    (5, "B2DC80"),
    (6, "B2D400"),
    (7, "B2C880"),
    (9, "B31780"),
    (10, "B2FA80"),
    (11, "B30980"),
    (12, "B32480"),
    (15, "B31180"),
];
const MODULE: u32 = 0x2_C890;
const CALLS: u32 = 0x2_0000;
const STATE: u32 = 0x2_1000;
const BODIES: u32 = 0x2_4000;
const WHAT: u32 = 0x2_5000;
const EACH: u32 = 0x2_5200;
const ROWS: u32 = 0x2_6000;
const STACK: u32 = 0x3_E000;
const WORLD: u32 = 0x4000_0000;

fn len(v: &[f32]) -> f32 {
    v.iter().map(|x| x * x).sum::<f32>().sqrt()
}

/// `N` words from -1 to 1, mostly 1 long together.
fn line<const N: usize>(g: &mut Rng) -> [u32; N] {
    let v = [0; N].map(|_| f32::from_bits(g.float(1.0)));
    let size = len(&v);
    match g.next() % 12 {
        0 => v.map(f32::to_bits),
        1 => std::array::from_fn(|i| if i == N - 1 { 0x3F80_0000 } else { 0 }),
        2 => std::array::from_fn(|i| if i == 0 { 0x3F80_0000 } else { 0 }),
        _ => v.map(|x| (x / size).to_bits()),
    }
}

fn words(ls: &mut Ls, at: u32, all: &[u32]) {
    for (i, x) in (0..).zip(all) {
        ls.set_w(at + 4 * i, *x);
    }
}

/// The job's functions that the modules call.
fn calls(ls: &mut Ls) {
    for (i, x) in (0..).zip([
        0xE600, 0xFD08, 0xFFC0, 0x1_02A0, 0x1_0388, 0x1_0588, 0x1_0478, 0, // near
        0x1_0958, 0, 0x9918, 0xB0B8, 0x9A28, 0x9A20, 0x99A8, 0x9930, 0, 0, 0, 0, 0, 0, 0,
        0, // main
        0x91A8, 0x8CC8, 0x9888, 0x9838, 0x8C48, 0, 0, 0, // joints
    ]) {
        ls.set_w(CALLS + 4 * i, x);
    }
}

/// Two bodies, a joint of `kind` between them, and rows with nothing much in them.
fn setup(ls: &mut Ls, g: &mut Rng, kind: u32) {
    calls(ls);
    let size = [1.0, 1.0, 7.0, 500.0][(g.next() % 4) as usize];
    for i in 0..4 {
        ls.set_w(STATE + 96 * i + 0x90, WORLD + 64 * i);
    }
    for i in 0..3 {
        body(ls, g, BODIES + 368 * i, i, size);
    }
    let second = [1, 1, 2, 0xFFFF, 0xFFFF][(g.next() % 5) as usize];
    link(ls, g, kind, second, size);
    for i in 0..8 {
        ls.set_w(EACH + 4 * i, ROWS + 96 * i);
        for a in (ROWS + 96 * i..ROWS + 96 * (i + 1)).step_by(4) {
            ls.set_w(a, g.float(1.0));
        }
    }
}

/// Body `i`, at `b`.
fn body(ls: &mut Ls, g: &mut Rng, b: u32, i: u32, size: f32) {
    {
        for a in (b..b + 368).step_by(4) {
            ls.set_w(a, g.float(size));
        }
        words(ls, b + 0x50, &line::<4>(g));
        let own = [0.0, 0.2, 0.7, 1.3, -0.1].map(f32::to_bits);
        for by in [0x12C, 0x130, 0x134, 0x13C, 0x140] {
            ls.set_w(b + by, own[(g.next() % 5) as usize]);
        }
        ls.set_w(b + 0x14C, i << 16 | u32::from(g.next() % 6 != 0));
        ls.set_w(b + 0x15C, g.next() % 4);
    }
}

/// A joint or a contact, at [`WHAT`], whose second body is `second`.
fn link(ls: &mut Ls, g: &mut Rng, kind: u32, second: u32, size: f32) {
    for a in (WHAT..WHAT + 208).step_by(4) {
        ls.set_w(a, g.float(size));
    }
    ls.set_w(WHAT + 0x0C, second);
    ls.set_w(
        WHAT + 0x14,
        kind << 24 | (g.next() & 0x48) << 16 | g.next() & 0xFFFF,
    );
    if kind != 1 {
        words(ls, WHAT + 0x40, &line::<4>(g));
        words(ls, WHAT + 0x50, &line::<4>(g));
        if g.next() % 3 == 0 {
            // The same line on both.
            let [a, b] = [0x40, 0x50].map(|by| ls.q(WHAT + by));
            ls.set_q(WHAT + 0x50, a);
            let _ = b;
        }
    } else {
        words(ls, WHAT + 0x30, &line::<3>(g));
    }
    for by in [0x80, 0xA0, 0xB0] {
        if kind == 7 && by == 0x80 {
            continue;
        }
        words(ls, WHAT + by, &line::<4>(g));
    }
    // The stops, in the order the joints have them, and the springs.
    for at in [0x60, 0x80] {
        if at == 0x80 && kind != 7 {
            continue;
        }
        let mut stops = [0; 4].map(|_| f32::from_bits(g.float(3.0)));
        if g.next() % 8 != 0 {
            stops.sort_by(f32::total_cmp);
            stops.swap(0, 2);
            stops.swap(1, 2);
            stops.swap(0, 1);
            stops = [stops[0], stops[2], stops[1], stops[3]];
        }
        words(ls, WHAT + at, &stops.map(f32::to_bits));
        let spring = [0.0, 0.0, 50.0, -3.0].map(f32::to_bits);
        for by in [0x10, 0x14] {
            ls.set_w(WHAT + at + by, spring[(g.next() % 4) as usize]);
        }
    }
    if kind == 12 {
        ls.set_w(WHAT + 0x84, g.next());
        ls.set_w(WHAT + 0x70, 0.1_f32.to_bits());
    }
    if kind == 5 {
        ls.set_w(WHAT + 0x90, g.float(3.0));
        ls.set_w(WHAT + 0x94, (g.next() % 3) << 24);
    }
    if kind == 7 {
        ls.set_w(WHAT + 0xC0, g.float(3.0));
        ls.set_w(WHAT + 0xC4, g.float(3.0));
        ls.set_w(WHAT + 0xC8, (g.next() % 3) << 24 | (g.next() % 3) << 16);
    }
}

#[test]
fn each_kind_asks_what_the_lifted_one_does() {
    let mut l = Lifted::new().expect("lifted code is compiled in");
    let jobs = crate::lifted_at().map(|s| Path::new(&s).with_file_name("spu_jobs"));
    let load = |name: &str| {
        let path = jobs.as_ref()?.join(format!("{name}.bin"));
        std::fs::read(path).ok()
    };
    let Some(image) = load("job_B39700").filter(|_| l.has(Job::Physics)) else {
        eprintln!("no lifted physics job");
        return;
    };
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
    let mut wrong = 0;
    with_spu_float_mode(|| {
        for (kind, name) in KINDS {
            let module = load(&format!("sub_{name}_2C890")).unwrap_or_else(|| lacks(name));
            let (mut bad, mut most) = (0, [0; 9]);
            for seed in 0..seeds {
                let mut g = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(kind));
                // SAFETY: the context's local store, on this thread.
                let ls = unsafe {
                    *p = [0; LS_SIZE];
                    let store = &mut *p;
                    store[0x100..0x100 + image.len()].copy_from_slice(&image);
                    store[MODULE as usize..][..module.len()].copy_from_slice(&module);
                    &mut Ls::from_ptr(p.cast())
                };
                setup(ls, &mut g, kind);
                let turn = line::<4>(&mut g).map(f32::from_bits);
                let place = [0; 4].map(|_| g.float(7.0));
                let world = Box::new(move |_: u32, _: u32, data: &mut [u8]| {
                    let [x, y, z, w] = turn;
                    let m = [
                        [
                            1.0 - 2.0 * (y * y + z * z),
                            2.0 * (x * y + z * w),
                            2.0 * (x * z - y * w),
                            0.0,
                        ],
                        [
                            2.0 * (x * y - z * w),
                            1.0 - 2.0 * (x * x + z * z),
                            2.0 * (y * z + x * w),
                            0.0,
                        ],
                        [
                            2.0 * (x * z + y * w),
                            2.0 * (y * z - x * w),
                            1.0 - 2.0 * (x * x + y * y),
                            0.0,
                        ],
                        place.map(f32::from_bits),
                    ];
                    for (to, x) in data
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(m.iter().flatten())
                    {
                        to.copy_from_slice(&x.to_bits().to_be_bytes());
                    }
                });
                let per_step = [30.0_f32, 60.0, 59.94][(g.next() % 3) as usize].to_bits();
                // SAFETY: as above.
                let start = Box::new(unsafe { *p });
                let call = |l: &mut Lifted, mfc: &mut ReplayMfc, at: u32, args: &[u32]| {
                    let mut regs = [[0; 4]; 128];
                    regs[1] = [STACK; 4];
                    for (r, &x) in (3..).zip(args) {
                        regs[r] = [x; 4];
                    }
                    l.call_at(Job::Physics, at, &mut regs, mfc).unwrap();
                    regs[3][0]
                };
                // SAFETY: as above.
                let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, world.clone()) };
                let [share, soft] =
                    [0x9888, 0x9838].map(|at| call(&mut l, &mut mfc, at, &[STATE, BODIES, WHAT]));
                let args = [
                    WHAT,
                    STATE,
                    BODIES,
                    16,
                    per_step,
                    share,
                    soft,
                    EACH,
                    CALLS,
                    CALLS + 0x20,
                    CALLS + 0x60,
                ];
                let entry = MODULE + (u32::from(ls.h(MODULE + 26)) << 2);
                let theirs = call(&mut l, &mut mfc, entry, &args);
                // SAFETY: as above.
                let want = Box::new(unsafe { *p });
                unsafe { *p = *start };
                let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, world) };
                let f = Fpu::current();
                let link = Link {
                    what: WHAT,
                    state: STATE,
                    bodies: BODIES,
                    per_step,
                    share,
                    softness: soft,
                    each: EACH,
                    stack: STACK,
                };
                assert_eq!(
                    kinds::share(ls, f, BODIES, WHAT),
                    share,
                    "share, seed {seed}"
                );
                assert_eq!(
                    kinds::softness(ls, f, BODIES, WHAT),
                    soft,
                    "softness, seed {seed}"
                );
                let ours = kinds::rows(ls, &mut mfc, f, kind, link);
                most[theirs.min(8) as usize] += 1;
                // SAFETY: as above.
                let got = unsafe { &*p };
                let stack = 0x3_C000..STACK as usize + 0x20;
                let at = (0..LS_SIZE).find(|&a| got[a] != want[a] && !stack.contains(&a));
                if at.is_some() || ours != theirs {
                    bad += 1;
                    if bad <= 2 {
                        let a = at.unwrap_or(0) as u32 & !15;
                        // SAFETY: a copy of a store, only read.
                        let was = unsafe { Ls::from_ptr(want.as_ptr().cast_mut()) }.q(a).0;
                        eprintln!(
                            "kind {kind} seed {seed}: {ours} rows, lifted {theirs}; row {} + {:02X} \
                             {:08X?} lifted {was:08X?}; pair {:08X} flags {:08X}",
                            a.wrapping_sub(ROWS) / 96,
                            a.wrapping_sub(ROWS) % 96,
                            ls.q(a).0,
                            ls.w(WHAT + 0x0C),
                            ls.w(WHAT + 0x14),
                        );
                    }
                }
            }
            eprintln!("kind {kind}: {bad} of {seeds} differ; rows {most:?}");
            wrong += bad;
        }
    });
    assert_eq!(wrong, 0);
}

/// Whole islands: a few bodies with joints and contacts of every kind between them, gone through
/// until they agree. No recording has one.
#[test]
fn islands_are_worked_out_as_by_the_lifted_solver() {
    islands("sub_B33480_28D50", solver::solve);
}

/// The same with the solver for places alone.
#[test]
fn places_are_worked_out_as_by_the_lifted_solver() {
    islands("sub_B36A80_28D50", places::solve);
}

fn islands(name: &str, solve: fn(&mut Ls, &mut dyn LockMfc, Fpu, Island, u32)) {
    const SOLVER: u32 = 0x1_D000;
    const ISLAND: u32 = 0x2_2A00;
    const NODES: u32 = 0x2_2A40;
    const LINKS: u32 = 0x2_2B00;
    const HERE: u32 = 0x2_2C00;
    const TABLES: u32 = 0x2_3800;
    const HEAP: u32 = 0x2_3900;
    const FREE: [u32; 3] = [0x2_4000, 0x1_7000, 0];
    /// In main memory: the modules by kind, the bodies, the joints and the rows' places.
    const MODULES: u32 = 0x5000_0000;
    const FAR_BODIES: u32 = 0x6000_0000;
    const FAR_JOINTS: u32 = 0x6100_0000;
    const PLACES: u32 = 0x6200_0000;
    const FAR_ROWS: u32 = 0x7000_0000;

    let mut l = Lifted::new().expect("lifted code is compiled in");
    let jobs = crate::lifted_at().map(|s| Path::new(&s).with_file_name("spu_jobs"));
    let load = |name: &str| std::fs::read(jobs.as_ref()?.join(format!("{name}.bin"))).ok();
    let Some(image) = load("job_B39700") else {
        eprintln!("no lifted physics job");
        return;
    };
    let solver = load(name).unwrap_or_else(|| lacks(name));
    let mut all = vec![Vec::new(); 16];
    for (kind, name) in KINDS {
        all[kind as usize] = load(&format!("sub_{name}_2C890")).unwrap_or_else(|| lacks(name));
    }
    let modules = std::sync::Arc::new(all);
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
    let (mut wrong, mut calm, mut moved, mut rows, mut used) = (0, 0, 0, 0, [0; 16]);
    with_spu_float_mode(|| {
        for seed in 0..seeds {
            let mut g = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            // SAFETY: the context's local store, on this thread.
            let ls = unsafe {
                *p = [0; LS_SIZE];
                &mut Ls::from_ptr(p.cast())
            };
            // SAFETY: as above.
            let store = || unsafe { &mut *p };
            let size = [1.0, 1.0, 1.0, 7.0][(g.next() % 4) as usize];
            let bodies = 1 + g.next() % 5;
            let far_bodies: Vec<Vec<u8>> = (0..bodies)
                .map(|i| {
                    body(ls, &mut g, BODIES, 3 + 2 * i, size);
                    ls.set_w(
                        BODIES + 0x14C,
                        (3 + 2 * i) << 16 | g.next() & 0x402 | u32::from(g.next() % 6 != 0),
                    );
                    ls.set_w(
                        BODIES + 0x144,
                        [1, 8, 20, 0xFFFF_FFFF][(g.next() % 4) as usize],
                    );
                    for by in [0x120, 0x124, 0x128, 0x158] {
                        ls.set_w(BODIES + by, ls.w(BODIES + by) & 0x7FFF_FFFF | 0x3E80_0000);
                    }
                    store()[BODIES as usize..][..368].to_vec()
                })
                .collect();
            let links = g.next() % 9;
            let mut records = Vec::new();
            for _ in 0..links {
                let (kind, _) = KINDS[(g.next() % 11) as usize];
                used[kind as usize] += 1;
                let mut pick = || g.next() % bodies;
                let (a, b) = (pick(), pick());
                let second = if a == b { 0xFFFF } else { 3 + 2 * b };
                link(ls, &mut g, kind, (3 + 2 * a) << 16 | second, size);
                records.push((kind, store()[WHAT as usize..][..208].to_vec()));
            }
            store().fill(0);
            store()[0x100..0x100 + image.len()].copy_from_slice(&image);
            store()[SOLVER as usize..][..solver.len()].copy_from_slice(&solver);
            calls(ls);
            let which = g.next() % 4;
            ls.set_w(CALLS + 0x20 + 0x2C, which);
            for i in 0..4 {
                ls.set_w(STATE + 96 * i + 0x90, WORLD + 64 * i);
                ls.set_w(STATE + 96 * i + 0xDC, (g.next() & 0x20) << 8);
            }
            ls.set_w(STATE + 0x40, g.next() & g.next());
            ls.set_w(STATE + 0x1898, (1.0_f32 / 60.0).to_bits());
            ls.set_w(STATE + 0x18B4, PLACES);
            ls.set_w(
                STATE + 0x18BC,
                if g.next() % 20 == 0 { 2 } else { 64 } << 16,
            );
            for i in 0..bodies {
                let at = NODES + 32 * i;
                let next = if i + 1 < bodies { at + 32 } else { 0 };
                for (by, x) in [(0, next), (4, FAR_BODIES + 0x200 * i), (0x10, g.next() % 4)] {
                    ls.set_w(at + by, x);
                }
            }
            ls.set_w(ISLAND, NODES);
            ls.set_w(ISLAND + 8, if links == 0 { 0 } else { LINKS });
            for (i, (kind, record)) in (0..).zip(&records) {
                let (at, here) = (LINKS + 16 * i, HERE + 224 * i);
                store()[here as usize..][..208].copy_from_slice(record);
                let next = if i + 1 < links { at + 16 } else { 0 };
                let two = if *kind == 1 { [0, here] } else { [here, 0] };
                for (j, x) in (0..).zip([two[0], two[1], next]) {
                    ls.set_w(at + 4 * j, x);
                }
                if *kind != 1 {
                    ls.set_w(here + 0x20, FAR_JOINTS + 0x100 * i);
                }
            }
            for (i, m) in (0..).zip(modules.iter()) {
                ls.set_w(TABLES + 4 * i, MODULES + (i << 16));
                ls.set_w(TABLES + 0x40 + 4 * i, m.len() as u32);
            }
            for (i, x) in (0..).zip(FREE) {
                ls.set_w(HEAP + 4 * i, x);
            }
            // SAFETY: as above.
            let start = Box::new(unsafe { *p });
            let modules = modules.clone();
            let place = [0; 16].map(|_| g.float(1.0).to_be_bytes()).concat();
            let far = Box::new(move |ea: u32, _: u32, data: &mut [u8]| {
                let i = (ea >> 8 & 0xFF) as usize;
                let from: &[u8] = match ea >> 24 {
                    0x40 => &place,
                    0x50 => &modules[(ea >> 16 & 0xFF) as usize][ea as usize & 0xFFFF..],
                    0x60 => &far_bodies[i / 2],
                    0x61 => &records[i].1,
                    0x62 => {
                        for (j, x) in (0_u32..).zip(data.as_chunks_mut::<4>().0) {
                            x.copy_from_slice(&(FAR_ROWS + (j << 20)).to_be_bytes());
                        }
                        return;
                    }
                    _ => return,
                };
                data.copy_from_slice(&from[..data.len()]);
            });
            // SAFETY: as above.
            let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, far.clone()) };
            let mut regs = [[0; 4]; 128];
            // Where the job calls it from: the harness stops there.
            regs[0] = [0xE3A0; 4];
            regs[1] = [STACK; 4];
            let args = [
                ISLAND,
                STATE,
                0x1_BE60,
                TABLES,
                TABLES + 0x40,
                HEAP,
                CALLS + 0x20,
                CALLS,
                CALLS + 0x60,
            ];
            for (r, x) in (3..).zip(args) {
                regs[r] = [x; 4];
            }
            let entry = SOLVER + (u32::from(ls.h(SOLVER + 26)) << 2);
            l.call_at(Job::Physics, entry, &mut regs, &mut mfc).unwrap();
            let theirs = mfc.puts().to_vec();
            // SAFETY: as above.
            let want = Box::new(unsafe { *p });
            store().copy_from_slice(&*start);
            // SAFETY: as above.
            let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, far) };
            let it = Island {
                island: ISLAND,
                state: STATE,
                rows: 0x1_BE60,
                modules: TABLES,
                sizes: TABLES + 0x40,
                heap: Heap(HEAP),
                calls: CALLS + 0x20,
            };
            solve(ls, &mut mfc, Fpu::current(), it, STACK);
            let ours = mfc.puts();
            rows = rows.max(theirs.len());
            for (at, b) in theirs.iter().filter(|(at, _)| at >> 24 == 0x60) {
                let _ = at;
                let speed = |by: usize| f32::from_be_bytes(b[by..by + 4].try_into().unwrap()).abs();
                moved += 1;
                calm += usize::from((0..3).all(|i| speed(0x30 + 4 * i) < 59.0));
            }
            let first = (0..theirs.len().max(ours.len())).find(|&i| theirs.get(i) != ours.get(i));
            let kept = STATE as usize..STATE as usize + 0x1980;
            let state = store()[kept.clone()] != want[kept];
            if first.is_some() || state {
                wrong += 1;
                if wrong <= 4 {
                    let show = |x: Option<&(u32, Vec<u8>)>| x.map(|(at, b)| (*at, b.len()));
                    let i = first.unwrap_or(0);
                    let by = theirs.get(i).zip(ours.get(i)).and_then(|(a, b)| {
                        let by = a.1.iter().zip(&b.1).position(|(a, b)| a != b)? & !3;
                        Some((by, a.1[by..][..4].to_vec(), b.1[by..][..4].to_vec()))
                    });
                    eprintln!(
                        "seed {seed}: {bodies} bodies, {links} links; state {state}; transfer {i} of \
                         {}: {:08X?}, ours {:08X?}; {by:02X?}",
                        theirs.len(),
                        show(theirs.get(i)),
                        show(ours.get(i)),
                    );
                }
            }
        }
    });
    eprintln!(
        "{name}: {wrong} of {seeds} differ; links by kind {used:?}; {calm} of {moved} bodies end \
         slower than the most; up to {rows} transfers"
    );
    assert_eq!(wrong, 0);
}
