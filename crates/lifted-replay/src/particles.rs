//! The particle job's functions for its modules, and the modules, against the lifted ones, on made-up numbers.

use super::Lifted;
use aphelion_engine::jobs::particles::commands::{self, Commands};
use aphelion_engine::jobs::particles::live::{self, Live};
use aphelion_engine::jobs::particles::update::{self, Update};
use aphelion_engine::jobs::particles::{draw, parent, place, tracks};
use aphelion_engine::replay::{Job, Regs, ReplayMfc, Run, regs_bytes, with_spu_float_mode};
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{LS_SIZE, Ls};
use std::path::Path;

mod job;

/// The table's offset in the job's image.
const TABLE: u32 = 0x1_E200;
/// Matrices in and out, and the shared data with the random numbers.
const DATA: u32 = 0x3_0000;
const SHARED: u32 = 0x3_4000;
const STACK: u32 = 0x3_FD00;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }

    /// A float from -size to size; one in 60 is any word at all, one in 20 is 0.
    fn float(&mut self, size: f32) -> u32 {
        match self.next() % 60 {
            0 => self.next(),
            1..4 => 0,
            _ => (((self.next() % 20001) as f32 / 10000.0 - 1.0) * size).to_bits(),
        }
    }
}

fn setup(ls: &mut Ls, g: &mut Rng) -> Regs {
    let size = [1.0, 1.0, 7.0, 500.0, 1e19][(g.next() % 5) as usize];
    for a in (DATA..DATA + 0x100).step_by(4) {
        ls.set_w(a, g.float(size));
    }
    for a in (SHARED..SHARED + 0x1000).step_by(4) {
        ls.set_w(a, g.float(1.0));
    }
    ls.set_q(0x2_1C40, Q([SHARED, g.next(), g.next(), g.next()]));
    ls.set_q(0x2_2040, Q([g.next() & 127; 4]));
    ls.set_q(0x2_2050, Q([0; 4].map(|_| g.next())));
    ls.set_w(0x2_0E00, (20.0 + (g.next() % 90) as f32).to_bits());
    let mut regs = [[0; 4]; 128];
    for r in &mut regs {
        *r = [0; 4].map(|_| g.next());
    }
    regs[1] = [STACK; 4];
    regs
}

#[test]
fn the_parents_functions_match_the_lifted_ones() {
    let Some(image) = std::env::var_os("APH_LIFTED_SPU")
        .and_then(|s| std::fs::read(Path::new(&s).with_file_name("spu_jobs/job_B68E80.bin")).ok())
    else {
        return;
    };
    let mut l = Lifted::new().expect("lifted code is compiled in");
    if !l.has(Job::Particles) {
        eprintln!("no lifted particle job");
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
        for offset in (0..0x6C).step_by(4) {
            let mut wrong = 0;
            for seed in 0..seeds {
                let mut g = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                // SAFETY: the context's local store, on this thread.
                let ls = unsafe {
                    *p = [0; LS_SIZE];
                    (&mut *p)[0x100..0x100 + image.len()].copy_from_slice(&image);
                    &mut Ls::from_ptr(p.cast())
                };
                let mut regs = setup(ls, &mut g);
                let row = |i: u32| DATA + 0x40 * i;
                let q = |i: u32| ls.q(DATA + 16 * i).0;
                match offset {
                    0x04 | 0x08 | 0x0C => {
                        (regs[3], regs[4], regs[5]) = ([row(8); 4], [row(0); 4], [row(1); 4]);
                    }
                    0x10 | 0x14 => (regs[3], regs[4], regs[5]) = ([row(8); 4], q(0), q(1)),
                    0x20 => {
                        (regs[3], regs[4], regs[5]) = ([g.next() % 12; 4], [row(0); 4], [row(1); 4])
                    }
                    0x24 => {
                        (regs[3], regs[4]) = ([row(8); 4], [g.next() % 12; 4]);
                        (regs[5], regs[6]) = ([row(0); 4], [row(1); 4]);
                    }
                    0x40..0x64 => {
                        for a in (DATA..DATA + 0x100).step_by(4) {
                            if offset != 0x60 && g.next() % 8 != 0 {
                                ls.set_w(a, g.next());
                            }
                        }
                        (regs[3], regs[4], regs[5]) = ([row(0); 4], [row(8); 4], [row(9); 4]);
                        match offset {
                            0x44 => regs[5] = ls.q(DATA + 0x80).0,
                            0x48 | 0x4C => {
                                regs[3] = ls.q(DATA).0;
                                (regs[6], regs[7]) = ([row(10); 4], [row(11); 4]);
                            }
                            0x50..0x60 => (regs[4], regs[5]) = ([g.next() % 65; 4], [row(8); 4]),
                            _ => {}
                        }
                    }
                    _ => {
                        for (i, r) in (0..).zip(&mut regs[3..8]) {
                            *r = q(i);
                        }
                        if offset == 0x18 {
                            regs[7] = [row(8); 4];
                        }
                    }
                }
                // SAFETY: as above.
                let start = Box::new(unsafe { *p });
                let begin = regs;
                let mut mfc = unsafe { ReplayMfc::new(p.cast(), &run) };
                let at = ls.w(TABLE + offset);
                l.call_at(Job::Particles, at, &mut regs, &mut mfc).unwrap();
                // SAFETY: as above.
                let want = (Box::new(unsafe { *p }), regs[3]);
                unsafe { *p = *start };
                let mut regs = begin;
                assert!(parent::call(ls, &mut regs, Fpu::current(), offset));
                let got = unsafe { &*p };
                let differs = (0..LS_SIZE)
                    .find(|&a| got[a] != want.0[a] && !(0x3_F000..0x3_FD20).contains(&a));
                let returns = matches!(offset, 0 | 0x18..=0x20 | 0x28..0x40 | 0x64..);
                if differs.is_some() || returns && regs[3] != want.1 {
                    wrong += 1;
                    if wrong <= 2 {
                        let a = differs.unwrap_or(0) as u32 & !15;
                        // SAFETY: a copy of a store, only read.
                        let was = unsafe { Ls::from_ptr(want.0.as_ptr().cast_mut()) }.q(a).0;
                        eprintln!(
                            "+{offset:02X} seed {seed}: {differs:05X?} {:08X?} lifted {was:08X?}; r3 {:08X?} lifted {:08X?}",
                            ls.q(a).0,
                            regs[3],
                            want.1
                        );
                    }
                }
            }
            eprintln!("+{offset:02X}: {wrong} of {seeds} differ");
            bad += wrong;
        }
    });
    assert_eq!(bad, 0);
}

/// Where a placement module's emitter, its settings, its frame and what it writes are.
const EMITTER: u32 = 0x3_1000;
const MORE: u32 = 0x3_2000;
const SETTINGS: u32 = 0x3_2800;
const FRAME: u32 = 0x3_3000;
const OUT: u32 = 0x3_3800;

#[test]
fn the_placement_modules_match_the_lifted_ones() {
    let Some(dir) =
        std::env::var_os("APH_LIFTED_SPU").map(|s| Path::new(&s).with_file_name("spu_jobs"))
    else {
        return;
    };
    let Ok(image) = std::fs::read(dir.join("job_B68E80.bin")) else {
        return;
    };
    let mut l = Lifted::new().expect("lifted code is compiled in");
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
    let (mut bad, mut ran) = (0, 0);
    with_spu_float_mode(|| {
        for (module, shape, face) in place::MODULES {
            let Ok(code) = std::fs::read(dir.join(format!("sub_{module:X}_29C00.bin"))) else {
                continue;
            };
            ran += 1;
            let mut wrong = 0;
            for seed in 0..seeds {
                let mut g = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                // SAFETY: the context's local store, on this thread.
                let ls = unsafe {
                    *p = [0; LS_SIZE];
                    (&mut *p)[0x100..0x100 + image.len()].copy_from_slice(&image);
                    (&mut *p)[0x2_9C00..0x2_9C00 + code.len()].copy_from_slice(&code);
                    &mut Ls::from_ptr(p.cast())
                };
                let mut regs = setup(ls, &mut g);
                let size = [1.0, 1.0, 7.0, 500.0, 1e19][(g.next() % 5) as usize];
                for a in (EMITTER + 0x190..EMITTER + 0x1A0)
                    .chain(SETTINGS + 0x70..SETTINGS + 0xA0)
                    .chain(FRAME + 0x1D0..FRAME + 0x210)
                    .step_by(4)
                {
                    ls.set_w(a, g.float(size));
                }
                ls.set_q(EMITTER + 0xB30, Q([MORE, g.next(), g.next(), g.next()]));
                ls.set_q(MORE + 0x150, Q([SETTINGS, g.next(), g.next(), g.next()]));
                for (r, v) in [
                    (3, TABLE),
                    (4, EMITTER),
                    (5, FRAME),
                    (8, OUT),
                    (9, OUT + 0x80),
                ] {
                    regs[r] = [v; 4];
                }
                regs[6] = [0; 4].map(|_| g.float(size));
                regs[7] = [0; 4].map(|_| g.float(size));
                // SAFETY: as above.
                let start = Box::new(unsafe { *p });
                let begin = regs;
                let mut mfc = unsafe { ReplayMfc::new(p.cast(), &run) };
                l.call_at(Job::Particles, 0x2_9C20, &mut regs, &mut mfc)
                    .unwrap();
                // SAFETY: as above.
                let want = Box::new(unsafe { *p });
                unsafe { *p = *start };
                assert!(place::call(ls, &begin, Fpu::current(), module));
                let got = unsafe { &*p };
                let differs =
                    (0..LS_SIZE).find(|&a| got[a] != want[a] && !(0x3_F000..0x3_FD20).contains(&a));
                if let Some(a) = differs {
                    wrong += 1;
                    if wrong <= 1 {
                        let a = a as u32 & !15;
                        // SAFETY: a copy of a store, only read.
                        let was = unsafe { Ls::from_ptr(want.as_ptr().cast_mut()) }.q(a).0;
                        eprintln!("seed {seed}: {a:05X} {:08X?} lifted {was:08X?}", ls.q(a).0);
                    }
                }
            }
            if wrong > 0 {
                eprintln!("{module:X} {shape:?} {face:?}: {wrong} of {seeds} differ");
            }
            bad += wrong;
        }
    });
    eprintln!("{ran} modules match on {seeds} each but for {bad} runs");
    assert_eq!(bad, 0);
}

/// Three 4 KB command buffers: two views' and a spare one.
const BUFFERS: u32 = 0x2_B000;

/// Two views with buffers filled up to somewhere, the shared data's addresses and what the
/// writers read.
fn drawing(ls: &mut Ls, g: &mut Rng) {
    for i in 0..3 {
        ls.set_w(0x1_F160 + 16 * i, BUFFERS + 0x1000 * i);
    }
    for v in 0..2 {
        let start = BUFFERS + 0x1000 * v;
        let used = [g.next() % 0x1000, 0x1000 - g.next() % 0x200][(g.next() % 2) as usize] & !3;
        let record = [start, start + 0x1000, start + used, g.next()];
        ls.set_q(0x2_1EF0 + 32 * v, Q(record));
        ls.set_q(0x2_1F70 + 16 * v, Q([0; 4].map(|_| g.next() & !127)));
        ls.set_q(0x1_F1B0 + 16 * v, Q([v, 0, 0, 0]));
        ls.set_w(SHARED + 0x172C + 4 * v, g.float(1.0));
        ls.set_w(0x1_E3C0 + 4 * v, g.next() % 8);
    }
    ls.set_q(0x1_F1F0, Q([2, 0, 0, 0]));
    ls.set_w(
        0x2_1C80,
        [0x0A00_0000, 0x000A_0000][(g.next() % 2) as usize],
    );
    ls.set_q(0x2_1FD0, Q([g.next() % 2; 4]));
    ls.set_q(0x2_1FB0, Q([g.next() % 16; 4]));
    ls.set_q(0x2_1FC0, Q([g.next() % 16; 4]));
    ls.set_w(SHARED + 6052, g.next() & !127);
    ls.set_w(SHARED + 0x1748, g.next() & 0xFFF_FFF0);
    ls.set_w(SHARED + 0x174C, 0x4000_0000 | g.next() & 0xFFF0);
    ls.set_w(SHARED + 0x1768, g.next() & !127);
    ls.set_q(0x1_F770, Q([g.next() % 2, 0, 0, 0]));
}

/// The object being drawn and the pictures to draw into.
const OBJECT: u32 = 0x3_3400;
const PICTURES: u32 = 0x3_3800;

/// The chip's settings: with a spare picture half the time, and that blurred now and then.
fn some_settings(g: &mut Rng) -> u32 {
    let settings = g.next() & g.next() | g.next() & 0x3F00;
    match g.next() % 4 {
        0 | 1 => settings & !0xC0_0000,
        2 => settings & !0x700_0000,
        _ => settings,
    }
}

/// The pictures as textures, the small programs, and what the particles covered.
fn spare_pictures(ls: &mut Ls, g: &mut Rng) {
    const TABLES: u32 = 0x2_E800;
    for a in (TABLES..TABLES + 0x600).step_by(4) {
        ls.set_w(a, g.next());
    }
    for i in 0..3 {
        ls.set_w(0x1_F30C + 4 * i, TABLES + 0x200 * i);
    }
    for v in 0..2 {
        for at in [0x2_09D0, 0x2_0A50] {
            let at = at + 16 * v;
            for i in (0..16).step_by(4) {
                let (a, b) = (g.float(1.5), g.float(1.5));
                let (a, b) = (f32::from_bits(a), f32::from_bits(b));
                // The other way round when nothing was covered.
                let (a, b) = match g.next() % 32 {
                    0 => (a.max(b), a.min(b)),
                    // To the picture's corners, where the small pictures it's blurred in start.
                    1..12 => (-1.5, a.max(b)),
                    12..20 => (a.min(b), 1.5),
                    _ => (a.min(b), a.max(b)),
                };
                ls.set_w(at + i, a.to_bits());
                ls.set_w(at + 64 + i, b.to_bits());
            }
        }
    }
    for a in (0x2_1CB0..0x2_1ED0).step_by(4) {
        ls.set_w(a, g.next());
    }
    ls.set_q(0x1_FC40, Q([0; 4].map(|_| g.float(2.0))));
    ls.set_w(0x2_1440, g.float(1.0));
    // A material with its own program in one case of three.
    for a in [0x2_1CA0, 0x2_1CA4] {
        let material = [g.next() % 3, 3 + g.next() % 6];
        ls.set_w(a, material[usize::from(g.next() % 3 == 0)]);
    }
}

/// An object's material and the views' settings, `settings` or others.
fn chip_settings(ls: &mut Ls, g: &mut Rng, settings: u32) {
    ls.set_w(0x2_1630, OBJECT);
    for a in (OBJECT..OBJECT + 0x200).step_by(4) {
        ls.set_w(a, g.next() % 3);
    }
    for a in (PICTURES..PICTURES + 84 * 11).step_by(4) {
        ls.set_w(a, g.next() & 0x7FF_F7FF);
    }
    ls.set_w(0x1_F308, PICTURES);
    ls.set_w(0x2_0E20, g.next() % 2);
    for v in 0..2 {
        let now = [settings, some_settings(g)];
        ls.set_w(0x2_1C60 + 4 * v, now[(g.next() % 2) as usize]);
        ls.set_w(0x2_1CA0 + 4 * v, g.next() % 3);
        ls.set_w(0x2_1C90 + 4 * v, g.float(1.0));
    }
    spare_pictures(ls, g);
}

/// The same bytes for each address in main memory.
fn brought() -> aphelion_engine::replay::Change {
    Box::new(|ea, _, data| {
        for (i, b) in data.iter_mut().enumerate() {
            *b = (ea as usize >> 4).wrapping_mul(31).wrapping_add(i * 7) as u8;
        }
    })
}

/// Where a drawing module's emitter's batch is, and what points to it.
const BATCH: u32 = 0x3_3C00;
const HOLDER: u32 = 0x3_0800;
/// The light's part for meshes and trails, the list of trails and its blocks.
const LOOK: u32 = 0x3_3300;
const TRAILS: u32 = 0x3_0940;
const BLOCKS: u32 = 0x3_09C0;

/// A view's part of the world and of the picture, for particles that bend what's behind them.
fn bent(ls: &mut Ls, g: &mut Rng) {
    ls.set_w(MORE + 0x170, LAST);
    ls.set_w(LAST, g.next());
    if g.next() % 4 != 0 {
        ls.set_w(LAST, g.next() & !8);
    }
    ls.set_w(LAST + 0x10, g.float(1.0) & 0x7FFF_FFFF);
    ls.set_w(0x2_12B0, g.next());
    let (wide, high) = (640 + g.next() % 1400, 360 + g.next() % 800);
    for (by, x) in [(0x1784, wide), (0x1788, high)] {
        ls.set_w(SHARED + by, (x as f32).to_bits());
        ls.set_w(SHARED + by + 8, (1.0 / x as f32).to_bits());
    }
    for by in [0x1750, 0x1754] {
        ls.set_w(SHARED + by, g.next());
    }
    ls.set_w(SHARED + 0x1758, wide * 4);
    for v in 0..2 {
        let part = 0x2_0790 + 144 * v;
        for a in (part..part + 144).step_by(4) {
            ls.set_w(a, g.float(1.0));
        }
        let camera = SHARED + 0x100 + 256 * v;
        let own = SHARED + 0x480 + 176 * v;
        // A camera that looks along z, turned a little.
        for i in 0..4 {
            for j in 0..4 {
                let same = f32::from(u8::from(i == j));
                let bit = f32::from_bits(g.float(0.2));
                ls.set_w(camera + 16 * i + 4 * j, (same + bit).to_bits());
                let screen = [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.6, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 1.0],
                    [0.0, 0.0, -0.1, 0.0],
                ];
                let x: f32 = screen[i as usize][j as usize];
                ls.set_w(own + 16 * i + 4 * j, x.to_bits());
                ls.set_w(own + 64 + 16 * i + 4 * j, x.to_bits());
            }
        }
        ls.set_w(own + 0x80, 0.1f32.to_bits());
        // Its share of the picture: all, or a half.
        let split = g.next() % 2 == 0;
        let (x, w) = if split {
            (v * (wide / 2), wide / 2)
        } else {
            (0, wide)
        };
        ls.set_w(own + 0x88, x << 16);
        ls.set_w(own + 0x8C, w << 16 | high);
        let share = [
            x as f32 / wide as f32,
            0.0,
            (x + w) as f32 / wide as f32,
            1.0,
        ];
        ls.set_q(own + 0x90, Q(share.map(f32::to_bits)));
        let size = [w as f32 / wide as f32, 1.0, 0.0, 0.0];
        ls.set_q(own + 0xA0, Q(size.map(f32::to_bits)));
        for a in (camera + 0x40..camera + 0x50).step_by(4) {
            ls.set_w(a, g.float(1.0));
        }
        let far = [0.5, 3.0, 20.0][(g.next() % 3) as usize];
        // The eye is in the box now and then, or a small one is across the near plane.
        let (inside, across) = (g.next() % 5 == 0, g.next() % 5 == 0);
        for i in 0..3 {
            let mut middle = f32::from_bits(g.float(far)) + if i == 2 { far } else { 0.0 };
            let mut half = f32::from_bits(g.float(far * 0.4) & 0x7FFF_FFFF);
            if inside {
                middle = f32::from_bits(ls.w(camera + 0x40 + 4 * i));
                half += 0.1;
            } else if across {
                let ahead = if i == 2 { 0.1 } else { 0.0 };
                let eye = f32::from_bits(ls.w(camera + 0x30 + 4 * i));
                middle = ahead - eye + f32::from_bits(g.float(0.05));
                half = 0.01 + half.min(0.04);
            }
            ls.set_w(part + 4 * i, (middle - half).to_bits());
            ls.set_w(part + 16 + 4 * i, (middle + half).to_bits());
        }
        if g.next() % 4 != 0 {
            ls.set_w(part + 0x20, 0);
        }
    }
}

/// What else curves are made of: what sets how they look, and which particles there are.
fn curves(ls: &mut Ls, g: &mut Rng, size: f32) {
    for a in (LOOK + 0x40..LOOK + 0xC0)
        .chain(FRAME + 0x1D0..FRAME + 0x210)
        .step_by(4)
    {
        ls.set_w(a, g.float(size));
    }
    ls.set_w(LOOK + 0x30, g.next() % 9);
    for a in [0x70, 0xB0] {
        if g.next() % 2 == 0 {
            ls.set_w(LOOK + a, g.float(0.002));
        }
    }
    for (by, at) in [
        (0x30, SEEN),
        (0x40, PLACES),
        (0x50, SHAPES),
        (0x60, PARTICLES),
        (0x70, BESIDES),
    ] {
        ls.set_w(TRAILS + by, at);
    }
    for a in (PARTICLES..PARTICLES + 0x600)
        .chain(SHAPES..SHAPES + 0x90)
        .step_by(4)
    {
        ls.set_w(a, g.next());
    }
    for a in (PLACES..PLACES + 0x100)
        .chain(BESIDES..BESIDES + 0x180)
        .step_by(16)
    {
        ls.set_q(a, Q(float_halves(g)));
    }
    for a in (SEEN..SEEN + 3 * 288).step_by(4) {
        ls.set_w(a, g.next());
    }
}

/// Particles that strips join, and the record of the last one.
fn strips(ls: &mut Ls, g: &mut Rng, size: f32) {
    ls.set_w(BATCH + 0x40, LAST);
    for a in (LAST..LAST + 0x200).step_by(4) {
        ls.set_w(a, g.float(size));
    }
    if g.next() % 8 == 0 {
        // The last particle is where the emitter is, and there are no others since.
        let at = ls.q(LAST + 0x100);
        ls.set_q(LAST + 0x20, at);
        ls.set_w(TRAILS, 0);
    }
    for (by, at) in [
        (0x30, PARTICLES),
        (0x40, PLACES),
        (0x50, SHAPES),
        (0x60, SEEN),
        (0x70, BESIDES),
    ] {
        ls.set_w(TRAILS + by, at);
    }
    for a in (PARTICLES..PARTICLES + 0x600).step_by(4) {
        ls.set_w(a, g.next() | g.next() & 0x4040_4040);
    }
    for a in (PLACES..PLACES + 0x100)
        .chain(SHAPES..SHAPES + 0x90)
        .chain(BESIDES..BESIDES + 0x180)
        .step_by(16)
    {
        ls.set_q(a, Q(float_halves(g)));
    }
    for a in (SEEN..SEEN + 0x200).step_by(4) {
        ls.set_w(a, g.next());
    }
    for a in (FRAME + 0x240..FRAME + 0x280).step_by(4) {
        ls.set_w(a, g.float(size));
    }
    // The second view is drawn too, so there are at least two.
    let views = 2 + g.next() % 3;
    ls.set_w(EMITTER + 0x1A0, views);
    ls.set_w(FRAME + 0x290, (g.next() & 1).wrapping_neg());
}

/// Whether `a` is where strips' colours are kept for views there aren't: the job has whatever was
/// on its stack there.
fn unseen(look: draw::Look, views: u32, a: u32) -> bool {
    let colours = match look {
        // Only the first words of where a view's part is mean anything.
        draw::Look::Bent => {
            let at = a.wrapping_sub(0x2_0790) % 144;
            let ours = (0x2_0790..0x2_0790 + 288).contains(&a);
            return ours && ((0x20..0x30).contains(&at) || at >= 0x50) && at & 12 != 0;
        }
        draw::Look::Ribbon => LAST + 0x130,
        draw::Look::Beam => LAST + 0x1B0,
        _ => return false,
    };
    (colours + 16 * views..colours + 64).contains(&a)
}

#[test]
fn the_drawing_modules_match_the_lifted_ones() {
    let Some(dir) =
        std::env::var_os("APH_LIFTED_SPU").map(|s| Path::new(&s).with_file_name("spu_jobs"))
    else {
        return;
    };
    let Ok(image) = std::fs::read(dir.join("job_B68E80.bin")) else {
        return;
    };
    let mut l = Lifted::new().expect("lifted code is compiled in");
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
    let (mut bad, mut drew) = (0, 0);
    with_spu_float_mode(|| {
        for (module, look) in draw::MODULES {
            let Some((base, code)) =
                [0x2_6200_usize, 0x2_8A00, 0x2_9C00]
                    .into_iter()
                    .find_map(|base| {
                        let file = dir.join(format!("sub_{module:X}_{base:X}.bin"));
                        std::fs::read(file).ok().map(|code| (base, code))
                    })
            else {
                continue;
            };
            let mut wrong = 0;
            for seed in 0..seeds {
                let mut g = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                // SAFETY: the context's local store, on this thread.
                let ls = unsafe {
                    *p = [0; LS_SIZE];
                    (&mut *p)[0x100..0x100 + image.len()].copy_from_slice(&image);
                    (&mut *p)[base..base + code.len()].copy_from_slice(&code);
                    &mut Ls::from_ptr(p.cast())
                };
                let mut regs = setup(ls, &mut g);
                drawing(ls, &mut g);
                let chip = some_settings(&mut g);
                chip_settings(ls, &mut g, chip);
                for a in (EMITTER..EMITTER + 0xC00)
                    .chain(MORE..MORE + 0x400)
                    .chain(FRAME + 0x240..FRAME + 0x280)
                    .chain(HOLDER..HOLDER + 0x130)
                    .chain(SETTINGS..SETTINGS + 0x160)
                    .chain(BATCH..BATCH + 0x200)
                    .step_by(4)
                {
                    ls.set_w(a, g.next());
                }
                let size = [1.0, 1.0, 7.0, 500.0, 1e19][(g.next() % 5) as usize];
                for a in (EMITTER + 0x120..EMITTER + 0x260)
                    .chain(HOLDER + 0x30..HOLDER + 0xC0)
                    .chain(BATCH..BATCH + 0x30)
                    .chain(SETTINGS + 0xA0..SETTINGS + 0xB0)
                    .step_by(4)
                {
                    ls.set_w(a, g.float(size));
                }
                if g.next() % 3 == 0 {
                    ls.set_w(SETTINGS + 0xA0, [0, 0x8000_0000][(g.next() % 2) as usize]);
                }
                for at in [0x80, 0x140] {
                    ls.set_w(SETTINGS + at, g.next() % 9);
                }
                ls.set_w(SETTINGS + 0x15C, g.float(3.0));
                for a in (LOOK..LOOK + 0x90)
                    .chain(FRAME + 0x210..FRAME + 0x220)
                    .step_by(4)
                {
                    ls.set_w(a, g.float(size));
                }
                ls.set_w(LOOK, g.next() % 9);
                ls.set_w(SETTINGS + 0x680, LOOK);
                ls.set_w(SETTINGS + 0x690, g.next());
                ls.set_w(FRAME + 0x2A0, g.next() % 3);
                ls.set_w(FRAME + 0x280, TRAILS);
                ls.set_w(TRAILS, g.next() % 21);
                ls.set_w(TRAILS + 0x10, g.next() % 900);
                ls.set_w(TRAILS + 0x30, BLOCKS);
                for at in [0x40, 0x50, 0x60] {
                    ls.set_w(TRAILS + at, BLOCKS + 4 * at);
                }
                ls.set_w(EMITTER + 0x1A0, 1 + g.next() % 4);
                if g.next() % 3 == 0 {
                    ls.set_w(EMITTER + 0x7A0, 0);
                }
                if look == draw::Look::Queued {
                    ls.set_w(LOOK + 0x50, g.next() % 30);
                }
                for a in (BLOCKS..BLOCKS + 3 * 288).step_by(4) {
                    ls.set_w(a, g.next() & 0x3F01_3F3F);
                }
                for at in [0x60, 0x70] {
                    ls.set_w(commands::TABLE + at, g.next());
                }
                ls.set_w(commands::TABLE + 0x80, g.next() % 40);
                ls.set_w(EMITTER + 0x310, g.float(7.0));
                ls.set_w(MORE + 0x1E0, g.float(7.0));
                ls.set_q(EMITTER + 0xB30, Q([MORE, HOLDER, g.next(), g.next()]));
                ls.set_w(MORE + 0x150, SETTINGS);
                ls.set_w(MORE + 0x1F0, chip);
                ls.set_w(MORE + 0x100, g.next() % 9);
                ls.set_w(MORE + 0x390, g.next() % 2);
                ls.set_w(SETTINGS + 0x130, g.next());
                ls.set_w(SETTINGS + 0x530, g.next() % 2);
                ls.set_w(HOLDER + 0x120, BATCH);
                let most = [40, 1500][usize::from(look != draw::Look::Mesh)];
                ls.set_w(BATCH + 0x10, g.next() % most);
                ls.set_w(FRAME + 0x2B0, g.next() % 8);
                ls.set_q(0x2_1FB0, Q([g.next() % 4; 4]));
                if look == draw::Look::Curve {
                    curves(ls, &mut g, size);
                }
                if matches!(look, draw::Look::Ribbon | draw::Look::Beam) {
                    strips(ls, &mut g, size);
                }
                if look == draw::Look::Bent {
                    bent(ls, &mut g);
                }
                for (r, v) in [(3, TABLE), (4, commands::TABLE), (5, EMITTER), (6, FRAME)] {
                    regs[r] = [v; 4];
                }
                let views = ls.w(EMITTER + 0x1A0);
                // SAFETY: as above.
                let start = Box::new(unsafe { *p });
                let begin = regs;
                let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, brought()) };
                if let Err(e) = l.call_at(Job::Particles, base as u32 + 0x20, &mut regs, &mut mfc) {
                    panic!("{module:X} seed {seed}: {e}");
                }
                // SAFETY: as above.
                let want = (Box::new(unsafe { *p }), mfc.puts().to_vec());
                unsafe { *p = *start };
                let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, brought()) };
                assert!(draw::call(ls, &mut mfc, &begin, Fpu::current(), module));
                let got = unsafe { &*p };
                drew += u64::from(*got != *start);
                let differs = (0..LS_SIZE)
                    .filter(|&a| got[a] != want.0[a])
                    .find(|a| !(0x3_E000..0x3_FD20).contains(a) && !unseen(look, views, *a as u32));
                let puts = mfc.puts() == want.1;
                if differs.is_some() || !puts {
                    wrong += 1;
                    if wrong <= 2 {
                        let a = differs.unwrap_or(0) as u32 & !15;
                        // SAFETY: a copy of a store, only read.
                        let was = unsafe { Ls::from_ptr(want.0.as_ptr().cast_mut()) }.q(a).0;
                        eprintln!(
                            "seed {seed}: {a:05X} {:08X?} lifted {was:08X?}; puts {puts}",
                            ls.q(a).0
                        );
                    }
                }
            }
            eprintln!("{module:X} {look:?}: {wrong} of {seeds} differ");
            bad += wrong;
        }
    });
    eprintln!("{drew} runs drew something");
    assert_eq!(bad, 0);
}

#[test]
fn the_command_writers_match_the_lifted_ones() {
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
        for offset in (0..0x3C).step_by(4).chain([0x40]) {
            let mut wrong = 0;
            for seed in 0..seeds {
                let mut g = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                // SAFETY: the context's local store, on this thread.
                let ls = unsafe {
                    *p = [0; LS_SIZE];
                    (&mut *p)[0x100..0x100 + image.len()].copy_from_slice(&image);
                    &mut Ls::from_ptr(p.cast())
                };
                let mut regs = setup(ls, &mut g);
                drawing(ls, &mut g);
                for a in (DATA..DATA + 0x100).step_by(4) {
                    ls.set_w(a, g.next());
                }
                (regs[3], regs[4]) = ([DATA; 4], [g.next() % 16; 4]);
                if matches!(offset, 0x20 | 0x28) {
                    regs[4] = [g.next() % 8 * 2; 4];
                }
                match offset {
                    0x0C => (regs[3], regs[4]) = ([g.next() % 400; 4], [DATA + 0x20; 4]),
                    0x10 => {
                        // Settings with or without a spare picture, sometimes the ones in use.
                        bent(ls, &mut g);
                        let settings = some_settings(&mut g);
                        regs[3] = [settings; 4];
                        chip_settings(ls, &mut g, settings);
                    }
                    0x14 => regs[3] = [g.next() % 9; 4],
                    0x18 => (regs[3], regs[4]) = ([g.next() % 16; 4], [DATA; 4]),
                    0x20 => {
                        for i in 0..8 {
                            ls.set_w(DATA + 8 * i + 4, DATA + 0x80 + 16 * i);
                        }
                    }
                    0x24 => {
                        for i in 0..16 {
                            // SAFETY: as above.
                            unsafe { (*p)[(DATA + 6 * i) as usize] &= 15 };
                        }
                    }
                    0x2C => regs[3] = [g.next() % 5000; 4],
                    0x40 => (regs[3], regs[4]) = ([g.next() % 9; 4], [DATA; 4]),
                    0x1C | 0x30 | 0x34 => regs[3] = [g.next(); 4],
                    _ => {}
                }
                // SAFETY: as above.
                let start = Box::new(unsafe { *p });
                let begin = regs;
                let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, brought()) };
                let at = ls.w(commands::TABLE + offset);
                l.call_at(Job::Particles, at, &mut regs, &mut mfc).unwrap();
                // SAFETY: as above.
                let want = (Box::new(unsafe { *p }), regs[3], mfc.puts().to_vec());
                unsafe { *p = *start };
                let mut regs = begin;
                let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, brought()) };
                let mut c = Commands {
                    ls,
                    mfc: &mut mfc,
                    line: (STACK - 0x400) & !127,
                    fpu: Fpu::current(),
                };
                assert!(commands::call(&mut c, &mut regs, offset));
                let got = unsafe { &*p };
                let differs = (0..LS_SIZE)
                    .find(|&a| got[a] != want.0[a] && !(0x3_F000..0x3_FD20).contains(&a));
                let returns = matches!(offset, 4 | 8 | 0xC);
                let puts = mfc.puts() == want.2;
                if differs.is_some() || !puts || returns && regs[3][0] != want.1[0] {
                    wrong += 1;
                    if wrong <= 2 {
                        let a = differs.unwrap_or(0) as u32 & !15;
                        // SAFETY: copies of a store, only read.
                        let (was, is) = unsafe {
                            (
                                Ls::from_ptr(want.0.as_ptr().cast_mut()).q(a).0,
                                Ls::from_ptr(p.cast()).q(a).0,
                            )
                        };
                        eprintln!(
                            "+{offset:02X} seed {seed}: {differs:05X?} {is:08X?} lifted {was:08X?}; puts {puts}; r3 {:08X?} lifted {:08X?}",
                            regs[3], want.1
                        );
                    }
                }
            }
            eprintln!("+{offset:02X}: {wrong} of {seeds} differ");
            bad += wrong;
        }
    });
    assert_eq!(bad, 0);
}

/// Where the tracks' keys are, and the tables they name colours in.
const KEYS: u32 = 0x3_4000;
const COLOURS: u32 = 0x3_5000;

/// The parent's functions for updating and spawning, each against the job's own.
#[test]
fn the_update_functions_match_the_lifted_ones() {
    let Some(dir) =
        std::env::var_os("APH_LIFTED_SPU").map(|s| Path::new(&s).with_file_name("spu_jobs"))
    else {
        return;
    };
    let dir = dir.as_path();
    let Ok(image) = std::fs::read(dir.join("job_B68E80.bin")) else {
        return;
    };
    let mut l = Lifted::new().expect("lifted code is compiled in");
    if !l.has(Job::Particles) {
        eprintln!("no lifted particle job");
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
        for offset in (0..0x20).step_by(4).chain([
            0x20, 0x24, 0x28, 0x2C, 0x30, 0x34, 0x38, 0x3C, 0x40, 0x44, 0x48, 0x4C, 0x50,
        ]) {
            let mut wrong = 0;
            for seed in 0..seeds {
                let mut g = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                // SAFETY: the context's local store, on this thread.
                let ls = unsafe {
                    *p = [0; LS_SIZE];
                    (&mut *p)[0x100..0x100 + image.len()].copy_from_slice(&image);
                    &mut Ls::from_ptr(p.cast())
                };
                let mut regs = setup(ls, &mut g);
                ls.set_q(0x2_1630, Q([EMITTER, SETTINGS, g.next(), g.next()]));
                ls.set_w(SETTINGS + 0x280, g.next());
                if matches!(offset, 0x38 | 0x3C) && !spawning(ls, &mut g, dir) {
                    continue;
                }
                if offset == 0x30 {
                    framing(ls, &mut g);
                }
                update_arguments(ls, &mut g, &mut regs, offset);
                // SAFETY: as above.
                let start = Box::new(unsafe { *p });
                let begin = regs;
                let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, brought()) };
                let at = ls.w(tracks::TABLE + offset);
                l.call_at(Job::Particles, at, &mut regs, &mut mfc).unwrap();
                // SAFETY: as above.
                let want = (Box::new(unsafe { *p }), regs[3]);
                let sent = format!("{:X?}", mfc.puts());
                unsafe { *p = *start };
                let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, brought()) };
                let mut regs = begin;
                assert!(tracks::call(
                    ls,
                    &mut mfc,
                    &mut regs,
                    Fpu::current(),
                    offset
                ));
                let got = unsafe { &*p };
                let differs = (0..LS_SIZE)
                    .find(|&a| got[a] != want.0[a] && !(0x3_F000..0x3_FD20).contains(&a));
                if differs.is_some()
                    || sent != format!("{:X?}", mfc.puts())
                    || (offset <= 0x08 || offset == 0x30) && regs[3] != want.1
                {
                    wrong += 1;
                    if wrong <= 2 {
                        let a = differs.unwrap_or(0) as u32 & !15;
                        // SAFETY: a copy of a store, only read.
                        let was = unsafe { Ls::from_ptr(want.0.as_ptr().cast_mut()) }.q(a).0;
                        eprintln!(
                            "+{offset:02X} seed {seed}: {differs:05X?} {:08X?} lifted {was:08X?}; r3 {:08X?} lifted {:08X?}",
                            ls.q(a).0,
                            regs[3],
                            want.1
                        );
                    }
                }
            }
            eprintln!("+{offset:02X}: {wrong} of {seeds} differ");
            bad += wrong;
        }
    });
    assert_eq!(bad, 0);
}

/// An emitter to work a frame out for: its settings, state, matrix and views.
fn framing(ls: &mut Ls, g: &mut Rng) {
    let size = [1.0, 1.0, 7.0, 500.0][(g.next() % 4) as usize];
    let floats = (SETTINGS + 0x30..SETTINGS + 0x70)
        .chain(SETTINGS + 0xE0..SETTINGS + 0x100)
        .chain(SETTINGS + 0x1C0..SETTINGS + 0x1D0)
        .chain(MORE + 0xB0..MORE + 0x120)
        .chain(MORE + 0x6C0..MORE + 0x6E0)
        .chain(0x2_0B80..0x2_0B90)
        .chain(0x2_0BF0..0x2_0CA0)
        .chain(0x2_0CE0..0x2_0DE0)
        .chain(0x2_1300..0x2_1320)
        .chain(SHARED + 0xF40..SHARED + 0xF50)
        .chain(0x3_5000..0x3_5500);
    for a in floats.step_by(4) {
        ls.set_w(a, g.float(size));
    }
    ls.set_w(EMITTER, g.next());
    ls.set_w(EMITTER + 0x60, 0x3_5400);
    ls.set_q(EMITTER + 0x150, Q([MORE, g.next(), g.next(), g.next()]));
    ls.set_q(MORE + 0xB0, Q([g.next() % 12; 4]));
    ls.set_q(0x2_0CA0, Q([g.next() % 5; 4]));
    ls.set_q(0x2_0CB0, Q([0x3_5000; 4]));
}

/// A batch of new particles, what they start with, and the module that places them, loaded;
/// whether there is one.
fn spawning(ls: &mut Ls, g: &mut Rng, dir: &Path) -> bool {
    let which = g.next() % 61;
    let module = place::NUMBERED[which as usize];
    let Ok(code) = std::fs::read(dir.join(format!("sub_{module:X}_29C00.bin"))) else {
        return false;
    };
    for (a, b) in (0x2_9C00..).step_by(4).zip(code.as_chunks::<4>().0) {
        ls.set_w(a, u32::from_be_bytes(*b));
    }
    ls.set_q(place::LOADED, Q([which; 4]));
    ls.set_q(0x1_F240, Q([0x2_9C00; 4]));
    let size = [1.0, 1.0, 7.0, 500.0][(g.next() % 4) as usize];
    // The settings, more of them, the state, the emitter's target, the frame, the middle.
    let floats = (EMITTER + 0x220..EMITTER + 0x480)
        .chain(MORE + 0x70..MORE + 0xB0)
        .chain(SETTINGS + 0xD0..SETTINGS + 0xE0)
        .chain(0x2_0B90..0x2_0BA0)
        .chain(0x2_0C90..0x2_0CA0)
        .chain(0x2_19A0..0x2_19E0)
        .chain(0x2_1850..0x2_1860);
    for a in floats.step_by(4) {
        ls.set_w(a, g.float(size));
    }
    for a in (EMITTER + 0x200..EMITTER + 0x210)
        .chain(EMITTER + 0x4D0..EMITTER + 0x4E0)
        .step_by(4)
    {
        ls.set_w(a, g.next());
    }
    ls.set_q(EMITTER + 0x150, Q([MORE, g.next(), g.next(), g.next()]));
    ls.set_q(MORE + 0x60, Q([which; 4]));
    for a in (0x2_1AE0..0x2_1B90).step_by(4) {
        ls.set_w(a, g.float(size));
        ls.set_w(a + 0xB0, g.float(size / 8.0));
    }
    let count = g.next() % 40;
    ls.set_q(0x2_1A50, Q([MORE + 0x200; 4]));
    ls.set_q(MORE + 0x200, Q([count, g.next(), g.next(), g.next()]));
    ls.set_q(MORE + 0x230, Q([0x3_5000, g.next(), 0, 0]));
    ls.set_q(MORE + 0x240, Q([0x3_6000, g.next(), 0, 0]));
    true
}

/// What the update function at `offset` might be called with.
fn update_arguments(ls: &mut Ls, g: &mut Rng, regs: &mut Regs, offset: u32) {
    let float = |g: &mut Rng| [0; 4].map(|_| g.float(8.0));
    if matches!(offset, 0x04 | 0x28 | 0x2C | 0x50) {
        let which = g.next() % 4;
        ls.set_w(0x2_0120, which);
        for a in (0x1_FBD0 + 64 * which..).step_by(4).take(16) {
            ls.set_w(a, g.float(8.0));
        }
        for i in 0..4 {
            ls.set_w(0x1_FD10 + 16 * which + 4 * i, g.float(8.0));
            for at in [0x2_0C90, 0x2_1360, 0x2_0ED0, 0x2_12C0, 0x2_11F0, 0x2_0BB0] {
                ls.set_w(at + 4 * i, g.float(8.0));
            }
        }
        ls.set_w(0x2_0E40, g.next() & 0x600);
        ls.set_w(0x1_F580, g.next());
        ls.set_w(0x2_0CA0, g.next() % 6);
        ls.set_w(0x2_12B0, g.next() & 0x1_000F);
        for at in [3960, 3964] {
            ls.set_w(SHARED + at, g.next() & !127);
        }
        ls.set_w(EMITTER + 0x60, KEYS);
        ls.set_w(KEYS + 0x50, g.float(8.0));
        ls.set_w(EMITTER + 0x1A0, g.next());
        ls.set_w(SETTINGS + 0x100, g.next());
    }
    match offset {
        0x00 => {
            (regs[3], regs[4]) = (float(g), float(g));
            if g.next() % 4 == 0 {
                regs[4] = [0; 4].map(|_| g.float(200.0));
            }
        }
        0x04 => {
            regs[3] = float(g);
            regs[4][0] = g.next() & 1;
        }
        0x08 => (regs[6], regs[7]) = (float(g), float(g)),
        0x28 | 0x2C => {
            for r in &mut regs[3..11] {
                *r = float(g);
            }
        }
        0x50 => {
            (regs[4], regs[5]) = ([DATA; 4], [DATA + 64; 4]);
            regs[6] = float(g);
        }
        0x0C => flight(ls, g, regs),
        0x20 => bounds(ls, g, regs),
        0x3C => {
            (regs[3], regs[4]) = ([0; 4].map(|_| g.float(2.0)), [0; 4].map(|_| g.float(2.0)));
            (regs[5], regs[6]) = ([OUT; 4], [OUT + 0x80; 4]);
            // Now and then another module is loaded.
            if g.next() % 8 == 0 {
                ls.set_q(place::LOADED, Q([61; 4]));
            }
        }
        0x40 => group(ls, g, regs),
        0x44 => {
            group(ls, g, regs);
            for a in (DATA..DATA + 0x120).step_by(4) {
                ls.set_w(a, g.float(4.0));
            }
            (regs[6], regs[7]) = ([DATA + 0x100; 4], regs[6]);
        }
        0x10 => {
            ls.set_w(EMITTER + 0x190, KEYS);
            (regs[3], regs[4]) = ([EMITTER; 4], [g.next() % 8; 4]);
            for a in (KEYS..KEYS + 128).step_by(4) {
                ls.set_w(a, g.next());
            }
        }
        0x24 => {
            (regs[3], regs[4], regs[5]) = ([OUT; 4], [OUT + 16; 4], [DATA; 4]);
            regs[6] = [g.next() % 7; 4];
        }
        0x48 => {
            (regs[3], regs[4]) = ([OUT; 4], [OUT + 16; 4]);
            (regs[5], regs[6], regs[10]) = (float(g), float(g), float(g));
            regs[9] = [0; 4].map(|_| (g.next() & 1).wrapping_neg());
        }
        0x34 => emitter_tracks(ls, g, regs),
        0x4C => regs[3] = [DATA; 4],
        _ => track_arguments(ls, g, regs, offset),
    }
}

/// Up to eight particles of an emitter whose sprites stand in one of the three ways.
fn group(ls: &mut Ls, g: &mut Rng, regs: &mut Regs) {
    bounds(ls, g, regs);
    ls.set_w(EMITTER, 0x4000 * u32::from(g.next() % 8 != 0));
    let kind = [47, 12][(g.next() % 2) as usize];
    let first = [5, 6][(g.next() % 2) as usize];
    ls.set_w(FRAME, first);
    ls.set_w(FRAME + 0x20, kind);
    ls.set_w(0x1_F280, if g.next() % 8 == 0 { 3 } else { kind });
    ls.set_q(FRAME + 0x130, Q([0; 4].map(|_| g.float(2.0))));
    ls.set_q(FRAME + 0x140, Q([g.next() % 13; 4]));
    for a in (0x2_17D0..0x2_1810)
        .step_by(4)
        .chain((0x2_1980..0x2_19A0).step_by(4))
    {
        ls.set_w(a, g.float(2.0));
    }
    for a in (SETTINGS + 0x130..SETTINGS + 0x150).step_by(4) {
        ls.set_w(a, g.float(8.0));
    }
    // Some views have seen nothing yet.
    for i in 0..4 {
        if g.next() % 2 == 0 {
            ls.set_q(0x2_09D0 + 16 * i, Q([1f32.to_bits(); 4]));
            ls.set_q(0x2_0A10 + 16 * i, Q([(-1f32).to_bits(); 4]));
        } else {
            ls.set_q(0x2_09D0 + 16 * i, Q([0; 4].map(|_| g.float(1.0))));
            ls.set_q(0x2_0A10 + 16 * i, Q([0; 4].map(|_| g.float(1.0))));
        }
    }
    regs[3] = [0; 4].map(|_| g.next());
    (regs[4], regs[5]) = ([DATA; 4], [DATA + 0x80; 4]);
    regs[6] = [g.next() % 9; 4];
}

/// An emitter of any kind with up to four views, mostly in front of them.
fn bounds(ls: &mut Ls, g: &mut Rng, regs: &mut Regs) {
    let mut fill = |ls: &mut Ls, from: u32, n: u32, size: f32| {
        for a in (from..from + n).step_by(4) {
            ls.set_w(a, g.float(size));
        }
    };
    // The box and its matrices; the views' cameras, screens and sprites.
    fill(ls, SETTINGS + 0x30, 0x140, 4.0);
    fill(ls, 0x1_FBD0, 0x180, 4.0);
    fill(ls, SHARED + 0x100, 0x700, 2.0);
    fill(ls, 0x2_0C60, 0x160, 2.0);
    fill(ls, 0x2_1390, 0x20, 9.0);
    fill(ls, 0x2_0790, 144 * 3, 9.0);
    fill(ls, FRAME + 0x90, 16, 4.0);
    ls.set_w(0x2_0120, g.next() % 4);
    ls.set_w(
        EMITTER,
        g.next() & 0x2020 | (0x4000 * u32::from(g.next() % 4 != 0)),
    );
    ls.set_w(EMITTER + 0x50, g.next() % 4);
    ls.set_w(EMITTER + 0x150, FRAME);
    let ours = g.next() % 8 != 0;
    ls.set_w(EMITTER + 0xF0, 7);
    ls.set_w(0x1_F260, if ours { 7 } else { 8 });
    ls.set_w(0x2_0BB0, g.next() % 8);
    ls.set_w(0x2_12B0, g.next());
    ls.set_q(0x2_1FB0, Q([g.next() % 16; 4]));
    ls.set_w(SHARED + 0x1780, g.next() % 4);
    (regs[3], regs[4]) = ([0; 4].map(|_| g.float(8.0)), [0; 4].map(|_| g.float(2.0)));
    if g.next() % 8 == 0 {
        // At the eye of view 0.
        regs[3] = ls.q(SHARED + 0x140).0;
    }
}

/// A body that flies: often one that already looks the way it goes, or the other way.
fn flight(ls: &mut Ls, g: &mut Rng, regs: &mut Regs) {
    let (body, speed, basis) = (OUT, OUT + 64, DATA + 0x40);
    for a in (body..speed + 16)
        .step_by(4)
        .chain((FRAME..FRAME + 0xB0).step_by(4))
    {
        ls.set_w(a, g.float(8.0));
    }
    ls.set_q(
        0x2_0B80,
        Q([(1.0 / (1 + g.next() % 240) as f32).to_bits(); 4]),
    );
    ls.set_q(FRAME, Q([g.next(); 4]));
    ls.set_q(FRAME + 0x20, Q([g.next() % 13; 4]));
    let own = g.next() % 3 == 0;
    (regs[3], regs[4], regs[5]) = ([body; 4], [speed; 4], [DATA; 4]);
    (regs[6], regs[7]) = ([FRAME; 4], [if own { body } else { basis }; 4]);
    regs[8] = [g.float(4.0); 4];
    if g.next() % 2 == 0 {
        // Nothing but its speed moves it, along one of the axes, and it isn't turned.
        let to = g.next() % 3;
        let one = |on: bool, x: f32| if on { x.to_bits() } else { 0 };
        for i in 0..3 {
            let row = [0, 1, 2, 3].map(|j| one(j == (i + to) % 3, 1.0));
            ls.set_q(regs[7][0] + 16 * i, Q(row));
        }
        let long = [2.0, -2.0, 0.0, 0.001][(g.next() % 4) as usize];
        let off = [0.0, 0.0, 0.005, 1.0][(g.next() % 4) as usize];
        let way = [0, 1, 2, 3].map(|j| one(j < 3, if j == (2 + to) % 3 { long } else { off }));
        ls.set_q(speed, Q(way));
        ls.set_q(FRAME, Q([1; 4]));
        for by in [0x30, 0x40, 0x50, 0x60] {
            ls.set_q(FRAME + by, Q([0; 4]));
        }
        ls.set_q(FRAME + 0x70, Q([10f32.to_bits(); 4]));
        regs[8] = [0; 4];
    }
}

/// The nine tracks an emitter has of its own, all with the same keys.
fn emitter_tracks(ls: &mut Ls, g: &mut Rng, regs: &mut Regs) {
    track_arguments(ls, g, regs, 0x18);
    let track = *regs;
    ls.set_w(EMITTER + 0x150, MORE);
    ls.set_w(SETTINGS + 0x120, FRAME);
    let tracks: [(u32, [u32; 4]); 9] = [
        (0x3C0, [0x70, 0x60, 0x30, 0x40]),
        (0x290, [0x90, 0x60, 0x30, 0x40]),
        (0x290, [0x90, 0x60, 0x70, 0x70]),
        (0x330, [0x80, 0x60, 0x30, 0x40]),
        (0x330, [0x80, 0x60, 0x70, 0x70]),
        (0x580, [0x70, 0x60, 0x30, 0x40]),
        (0x600, [0x70, 0x60, 0x30, 0x40]),
        (0x440, [0x70, 0x60, 0x30, 0x40]),
        (0x4C0, [0xB0, 0x60, 0x30, 0x40]),
    ];
    for (at, [sampler, keys, low, high]) in tracks {
        let mut set = |by: u32, r: usize| ls.set_q(MORE + at + by, Q(track[r]));
        set(0, 4);
        set(0x20, 6);
        set(sampler, 5);
        set(keys, 7);
        set(keys - 0x10, 8);
        set(low, 9);
        set(high, 10);
    }
    ls.set_q(MORE + 0x630, Q([COLOURS; 4]));
    ls.set_q(MORE + 0x640, Q([COLOURS + 0x100; 4]));
    for i in 0..7 {
        ls.set_q(FRAME + 0x60 + 16 * i, Q(track[3]));
        ls.set_q(FRAME + 0xE0 + 16 * i, Q([0; 4].map(|_| g.next())));
    }
    regs[3] = [0; 4].map(|_| g.next());
    for (i, r) in (0..).zip(&mut regs[4..12]) {
        *r = [OUT + 16 * i; 4];
    }
}

/// A track of up to six keys for eight particles, most of them younger than their lives.
fn track_arguments(ls: &mut Ls, g: &mut Rng, regs: &mut Regs, offset: u32) {
    let two = |f: &mut dyn FnMut() -> u32| [0; 4].map(|_| f() << 16 | f() & 0xFFFF);
    let count = 1 + g.next() % 6;
    let mut times = [0u32; 8];
    for i in 0..count {
        for t in &mut times {
            *t = (*t + g.next() % (0x1_8000 / count)).min(0xFFFF);
        }
        let mut lanes = times.iter();
        ls.set_q(KEYS + 16 * i, Q(two(&mut || *lanes.next().unwrap())));
        let mut kind = || [0, 1, 2, 4][(g.next() % 4) as usize] | g.next() & 0x80;
        ls.set_q(KEYS + 0x100 + 16 * i, Q(two(&mut kind)));
        for at in [0x200, 0x300] {
            let halves = offset == 0x18;
            let mut value = || match g.next() {
                x if halves && x % 9 == 0 => 0,
                x if halves => (0x2C00 + x % 0x2400) | x >> 9 & 0x8000,
                x => x & 0xFFFF,
            };
            ls.set_q(KEYS + at + 16 * i, Q(two(&mut value)));
        }
        ls.set_q(0x1_F790 + 16 * i, Q([((16 * i) << 16) | (16 * i); 4]));
        for at in [0, 0x100] {
            ls.set_q(COLOURS + at + 16 * i, Q([0; 4].map(|_| g.float(2.0))));
        }
    }
    let life = two(&mut || 1 + g.next() % 5000);
    let left = life.map(|l| {
        let part = |l: u32, x: u32| x % (l + 1);
        part(l >> 16, g.next()) << 16 | part(l & 0xFFFF, g.next())
    });
    let round = two(&mut || g.next() & 1);
    let seed = two(&mut || g.next() & 0xFFFF);
    let last = if offset == 0x1C { 3 } else { 2 };
    let sampler = tracks::SAMPLERS[(g.next() % last) as usize];
    // A colour's one key can't be given directly: its place is always looked up.
    let sampler = if offset == 0x1C && sampler == 0xBFF0 {
        0xC068
    } else {
        sampler
    };
    let values = [1, 2, 3].map(|i| {
        let at = KEYS + 0x100 * i;
        let direct = sampler == 0xBFF0 || sampler == 0xC028 && i == 1;
        if direct { ls.q(at).0 } else { [at; 4] }
    });
    let mut put = |i: usize, track: &[[u32; 4]]| regs[i..i + track.len()].copy_from_slice(track);
    let ([a, b, c], keys) = (values, [KEYS; 4]);
    let (count, sampler) = ([count; 4], [sampler; 4]);
    let flags = two(&mut || g.next() & 3);
    match offset {
        0x14 => {
            let signed = two(&mut || (g.next() & 1).wrapping_neg() & 0xFFFF);
            put(3, &[signed, left, life, sampler, count, keys, a, b, c]);
            put(12, &[seed, round, flags, [OUT; 4]]);
        }
        0x18 => {
            put(3, &[left, life, sampler, count, keys, a, b, c]);
            put(11, &[seed, round, flags, [OUT; 4], [OUT + 16; 4]]);
        }
        _ => {
            let n = g.next() % 9;
            put(3, &[left, life, sampler, count, keys, a]);
            put(9, &[[COLOURS; 4], [COLOURS + 0x100; 4], seed, round, flags]);
            put(14, &[[n; 4], [OUT; 4]]);
        }
    }
}

/// Where an update module's emitter's state and record are, what it brings, and the box its new
/// particles start in.
const STATE: u32 = 0x3_0800;
const RECORD: u32 = 0x3_3C00;
const TO: u32 = 0x3_3900;
const START: u32 = 0x3_3A00;

/// Where its settings have how it fades, where a frame's place is kept, and the batch.
const FADE: u32 = 0x3_5400;
const LAST: u32 = 0x3_1E00;
const AT_ONCE: u32 = 0x3_1C00;

/// The tracks only some emitters have, with what those need of the job's: the quadwords to put
/// in place when the rest is.
fn further_tracks(ls: &mut Ls, g: &mut Rng, mut regs: Regs, which: Update) -> Vec<(u32, [u32; 4])> {
    let mut further = Vec::new();
    if matches!(which, Update::Sprite | Update::Model) {
        return further;
    }
    framing(ls, g);
    bounds(ls, g, &mut regs);
    update_arguments(ls, g, &mut regs, 0x2C);
    // The views, which each of those sets its own way.
    ls.set_q(0x2_0CA0, Q([g.next() % 5; 4]));
    ls.set_q(0x2_0CB0, Q([0x3_5000; 4]));
    for a in (MORE..MORE + 0x700).step_by(4) {
        ls.set_w(a, g.next());
    }
    // Each one's place in the further settings, its sampler's, and its clock's and round's.
    let own: &[(u32, u32, u32, u32)] = match which {
        Update::Flare => &[(0, 0x70, 0x30, 0x40)],
        Update::Light => &[
            (0, 0x70, 0, 0x40),
            (0x80, 0x70, 0x10, 0x50),
            (0x100, 0x70, 0x20, 0x60),
            (0x180, 0x70, 0x30, 0x70),
        ],
        _ => &[(0x1F0, 0x90, 0x50, 0xD0), (0x160, 0x80, 0x400, 0x410)],
    };
    if matches!(
        which,
        Update::Many | Update::Along | Update::Ribbon | Update::Beam
    ) {
        emitter_tracks(ls, g, &mut regs);
        for i in 0..7 {
            further.push((RECORD + 0x60 + 16 * i, ls.q(FRAME + 0x60 + 16 * i).0));
            let round = [0; 4].map(|_| g.next() & 0xFF_00FF);
            further.push((RECORD + 0xE0 + 16 * i, round));
        }
    }
    for &(at, sampler, left, round) in own {
        let kind = if which == Update::Flare { 0x18 } else { 0x14 };
        track_arguments(ls, g, &mut regs, kind);
        let r = if which == Update::Flare { 3 } else { 4 };
        let places = [0, sampler, 0x20, 0x60, 0x50, 0x30, 0x40];
        for (by, x) in places.into_iter().zip(&regs[r + 1..]) {
            ls.set_q(MORE + at + by, Q(*x));
        }
        further.push((RECORD + left, regs[r]));
        further.push((RECORD + round, [0; 4].map(|_| g.next() & 0xFF_00FF)));
    }
    let float = |g: &mut Rng| [0; 4].map(|_| g.float(2.0));
    match which {
        Update::Flare => {
            ls.set_w(MORE + 0x80, g.next() % 12);
            ls.set_q(MORE + 0x90, Q(float(g)));
            ls.set_q(MORE + 0xA0, Q(float(g)));
        }
        Update::Light => ls.set_w(MORE + 0x200, g.next() % 12),
        _ => {
            for by in [0x70, 0x80, 0x90, 0xA0, 0xC0, 0xD0, 0xE0, 0xF0, 0x100, 0x110] {
                ls.set_q(MORE + by, Q(float(g)));
            }
            ls.set_q(MORE + 0xB0, Q([g.next() % 12; 4]));
            ls.set_q(MORE + 0x30, Q([1 + g.next() % 60; 4]));
            for by in [0x260, 0x270, 0x310] {
                ls.set_q(MORE + by, Q(float(g)));
            }
        }
    }
    further
}

/// An emitter to move on by a frame. Returns what its record's first word is.
fn updating(ls: &mut Ls, g: &mut Rng, regs: &mut Regs, which: Update) -> u32 {
    let further = further_tracks(ls, g, *regs, which);
    let mut flying = *regs;
    flight(ls, g, &mut flying);
    let size = [1.0, 1.0, 7.0, 500.0][(g.next() % 4) as usize];
    for a in (EMITTER..EMITTER + 0xC00)
        .chain(SETTINGS..SETTINGS + 0x500)
        .chain(STATE..STATE + 0x300)
        .chain(RECORD..RECORD + 0x100)
        .step_by(4)
    {
        ls.set_w(a, g.next());
    }
    for a in (EMITTER + 0xE0..EMITTER + 0xF0)
        .chain(EMITTER + 0x120..EMITTER + 0x180)
        .chain(STATE + 0x30..STATE + 0x100)
        .chain(STATE + 0x2A0..STATE + 0x2B0)
        .chain(START..START + 0x20)
        .chain(tracks::MATRICES..tracks::SCALES + 80)
        .chain(0x2_0C90..0x2_0CA0)
        .step_by(4)
    {
        ls.set_w(a, g.float(size));
    }
    ls.set_w(tracks::EMITTER_AT, g.next() % 5);
    ls.set_w(0x2_0E40, g.next());
    for i in 0..5 {
        track_arguments(ls, g, regs, if i == 3 { 0x18 } else { 0x14 });
        // The keys are the last track's, but each has its own clock and kind of sampler.
        let (at, [sampler, count, keys, kind, low, high]) = [
            (0x220, [0x290, 0x240, 0x280, 0x270, 0x250, 0x260]),
            (0x2A0, [0x310, 0x2C0, 0x300, 0x2F0, 0x2D0, 0x2E0]),
            (0x320, [0x3D0, 0x340, 0x380, 0x370, 0x350, 0x360]),
            (0x3E0, [0x450, 0x400, 0x440, 0x430, 0x410, 0x420]),
            (0x460, [0x4E0, 0x480, 0x4C0, 0x4B0, 0x490, 0x4A0]),
        ][i as usize];
        let r = if i == 3 { 3 } else { 4 };
        let life = if g.next() % 8 == 0 {
            [0; 4]
        } else {
            regs[r + 1]
        };
        ls.set_q(STATE + 0x1E0 + 16 * i, Q(regs[r]));
        ls.set_q(SETTINGS + at, Q(life));
        let again = [0; 4].map(|_| [0, 0xFFFF, 0xFFFF_0000, !0][(g.next() % 4) as usize]);
        ls.set_q(SETTINGS + at + 16, Q(again));
        ls.set_q(
            STATE + 0x230 + 16 * i,
            Q([0; 4].map(|_| g.next() & 0xFF_00FF)),
        );
        for (by, r) in [sampler, count, keys, kind, low, high]
            .into_iter()
            .zip(r + 2..)
        {
            ls.set_q(SETTINGS + by, Q(regs[r]));
        }
        if i == 0 {
            if regs[r + 2][0] == tracks::SAMPLERS[0] {
                ls.set_q(SETTINGS + sampler, Q([tracks::SAMPLERS[2]; 4]));
                for (by, at) in [(kind, 0x100), (low, 0x200), (high, 0x300)] {
                    ls.set_q(SETTINGS + by, Q([KEYS + at; 4]));
                }
            }
            ls.set_q(SETTINGS + low, Q([COLOURS; 4]));
            ls.set_q(SETTINGS + high, Q([COLOURS + 0x100; 4]));
        }
    }
    let two = |x: u32| [x << 16 | x; 4];
    ls.set_q(
        EMITTER + 0xD0,
        Q(two([0, 1, 60, 900][(g.next() % 4) as usize])),
    );
    ls.set_q(EMITTER + 0x70, Q(two(g.next() % 400)));
    if g.next() % 3 != 0 {
        ls.set_w(EMITTER + 0x7B0, g.next() & !0x20_0000);
    }
    ls.set_q(SETTINGS + 0x70, Q(two(g.next() % 3 * (g.next() % 9000))));
    ls.set_q(STATE + 0x1D0, Q(two((g.next() % 4) * (g.next() % 900))));
    ls.set_w(SETTINGS + 0x150, MORE);
    ls.set_w(MORE + 0x30, [0, START][(g.next() % 2) as usize]);
    ls.set_w(SETTINGS + 0x160, [0, FRAME, FRAME][(g.next() % 3) as usize]);
    ls.set_w(EMITTER + 0x20, TO);
    ls.set_q(EMITTER + 0xB30, Q([SETTINGS, STATE, g.next(), g.next()]));
    ls.set_w(STATE + 0x120, RECORD);
    if g.next() % 2 == 0 {
        ls.set_q(RECORD + 0x10, Q([0; 4]));
    }
    let id = [0, g.next(), g.next()][(g.next() % 3) as usize];
    ls.set_w(RECORD, id);
    ls.set_q(0x2_1630, Q([SETTINGS, STATE, g.next(), g.next()]));
    ls.set_w(SETTINGS + 0x60, FADE);
    ls.set_w(SETTINGS + 0x50, g.next() % 4);
    ls.set_w(SETTINGS + 0xF0, 7);
    ls.set_w(EMITTER + 0x1A0, g.next() % 5);
    for a in (EMITTER + 0x80..EMITTER + 0x90)
        .chain(EMITTER + 0xC0..EMITTER + 0xD0)
        .chain(EMITTER + 0x190..EMITTER + 0x1A0)
        .chain(EMITTER + 0x1F0..EMITTER + 0x340)
        .chain(RECORD + 0x20..RECORD + 0x30)
        .chain(LAST..LAST + 0x10)
        .step_by(4)
    {
        ls.set_w(a, g.float(size));
    }
    ls.set_w(EMITTER + 0xB0, g.next() % 4);
    ls.set_w(EMITTER + 0xB38, AT_ONCE);
    for (at, x) in further {
        ls.set_q(at, Q(x));
    }
    match which {
        Update::Along => ls.set_w(RECORD + 0x40, LAST),
        Update::Ribbon | Update::Beam => {
            ls.set_w(RECORD + 0x40, LAST);
            for a in (LAST + 0x10..LAST + 0x60).step_by(4) {
                ls.set_w(a, g.float(1.0));
            }
            ls.set_w(MORE + 0x680, FADE);
        }
        _ => {}
    }
    if g.next() % 2 == 0 {
        let now = ls.q(STATE + 0x170);
        match which {
            Update::Flare => ls.set_q(RECORD + 0x50, now),
            Update::Light => ls.set_q(RECORD + 0x80, now),
            _ => {}
        }
    }
    (regs[3], regs[4], regs[5]) = ([TABLE; 4], [tracks::TABLE; 4], [EMITTER; 4]);
    id
}

/// Runs each of the modules loaded at `base` as the job's own code does and as `call` does, from
/// what `make` made up; that says what the record's first word is.
fn compare_modules(
    base: usize,
    modules: &[u32],
    make: impl Fn(&mut Ls, &mut Rng, &mut Regs, u32, &Path) -> u32,
    call: impl Fn(&mut Ls, &mut ReplayMfc, &Regs, u32) -> bool,
) {
    let Some(dir) =
        std::env::var_os("APH_LIFTED_SPU").map(|s| Path::new(&s).with_file_name("spu_jobs"))
    else {
        return;
    };
    let Ok(image) = std::fs::read(dir.join("job_B68E80.bin")) else {
        return;
    };
    let mut l = Lifted::new().expect("lifted code is compiled in");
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
    // The record of a model: often the one that's asked for.
    let brought = |id: u32| -> aphelion_engine::replay::Change {
        Box::new(move |ea, _, data| {
            for (i, b) in data.iter_mut().enumerate() {
                *b = (ea as usize >> 7).wrapping_mul(31).wrapping_add(i * 7) as u8;
            }
            if data.len() == 128 {
                // A list with room.
                data[..3].fill(0);
                data[3] &= 63;
            } else if id & 1 == 0 && data.len() >= 48 {
                data[0x20..0x24].copy_from_slice(&id.to_be_bytes());
                data[0x1E] = (id >> 1) as u8;
            }
        })
    };
    let mut bad = 0;
    with_spu_float_mode(|| {
        for &module in modules {
            let Ok(code) = std::fs::read(dir.join(format!("sub_{module:X}_{base:X}.bin"))) else {
                continue;
            };
            let mut wrong = 0;
            for seed in 0..seeds {
                let mut g = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                // SAFETY: the context's local store, on this thread.
                let ls = unsafe {
                    *p = [0; LS_SIZE];
                    (&mut *p)[0x100..0x100 + image.len()].copy_from_slice(&image);
                    (&mut *p)[base..base + code.len()].copy_from_slice(&code);
                    &mut Ls::from_ptr(p.cast())
                };
                let mut regs = setup(ls, &mut g);
                let id = make(ls, &mut g, &mut regs, module, &dir);
                // SAFETY: as above.
                let start = Box::new(unsafe { *p });
                let begin = regs;
                let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, brought(id)) };
                if let Err(e) = l.call_at(Job::Particles, base as u32 + 0x20, &mut regs, &mut mfc) {
                    panic!("{module:X} seed {seed}: {e}");
                }
                // SAFETY: as above.
                let want = (Box::new(unsafe { *p }), mfc.puts().to_vec());
                unsafe { *p = *start };
                let mut mfc = unsafe { ReplayMfc::open(p.cast(), &run, brought(id)) };
                assert!(call(ls, &mut mfc, &begin, module));
                let got = unsafe { &*p };
                let differs = (0..LS_SIZE)
                    .find(|&a| got[a] != want.0[a] && !(0x3_E000..0x3_FD20).contains(&a));
                let puts = mfc.puts() == want.1;
                if differs.is_some() || !puts {
                    wrong += 1;
                    if wrong <= 3 {
                        let a = differs.unwrap_or(0) as u32 & !15;
                        // SAFETY: a copy of a store, only read.
                        let was = unsafe { Ls::from_ptr(want.0.as_ptr().cast_mut()) }.q(a).0;
                        eprintln!(
                            "seed {seed}: {a:05X} {:08X?} lifted {was:08X?}; puts {puts}",
                            ls.q(a).0
                        );
                    }
                }
            }
            eprintln!("{module:X}: {wrong} of {seeds} differ");
            bad += wrong;
        }
    });
    assert_eq!(bad, 0);
}

#[test]
fn the_update_modules_match_the_lifted_ones() {
    let modules = update::MODULES.map(|m| m.0);
    compare_modules(
        0x2_5000,
        &modules,
        |ls, g, regs, module, _| {
            let which = update::MODULES.iter().find(|m| m.0 == module).unwrap().1;
            updating(ls, g, regs, which)
        },
        |ls, mfc, regs, module| update::call(ls, mfc, regs, Fpu::current(), module),
    );
}

/// The job's data and the batch, where the modules at 0x26C00 are called with them, and the
/// batch's lists, the settings some kinds have and their record, and a track some sprites have.
const JOB: u32 = 0x2_0B00;
const WORLD: u32 = 0x2_17D0;
const LISTS: u32 = 0x3_1700;
const THIRD: u32 = 0x3_1800;
const OWN: u32 = 0x3_3D00;
const PARTICLES: u32 = 0x3_6000;
const PLACES: u32 = 0x3_6800;
const SHAPES: u32 = 0x3_6A00;
const SEEN: u32 = 0x3_6C00;
const BESIDES: u32 = 0x3_7000;
const PICTURE: u32 = 0x3_8800;
const ROOM: u32 = 0x3_9000;

/// Eight numbers as 16-bit floats, about 0.3 to 8 of either sign, now and then 0.
fn float_halves(g: &mut Rng) -> [u32; 4] {
    let mut one = || match g.next() {
        x if x % 19 == 0 => 0,
        x => (0x3400 + x % 0x1400) | (x >> 9 & 0x8000),
    };
    [0; 4].map(|_| one() << 16 | one())
}

fn half_words(g: &mut Rng, most: u32) -> [u32; 4] {
    [0; 4].map(|_| ((g.next() % most) << 16) | (g.next() % most))
}

/// A batch of particles to move on by a frame.
fn living(ls: &mut Ls, g: &mut Rng, regs: &mut Regs, which: Live, dir: &Path) {
    let size = [1.0, 1.0, 7.0, 500.0][(g.next() % 4) as usize];
    for a in (EMITTER..EMITTER + 0x500)
        .chain(MORE..MORE + 0x700)
        .chain(PARTICLES..PARTICLES + 0x600)
        .chain(JOB..JOB + 0xE0)
        .step_by(4)
    {
        ls.set_w(a, g.next());
    }
    for a in (WORLD..WORLD + 0x240)
        .chain(LAST..LAST + 0x160)
        .chain(OWN..OWN + 0x120)
        .chain(FADE..FADE + 0x80)
        .chain(SETTINGS..SETTINGS + 0x170)
        .chain(MORE + 0x70..MORE + 0xB0)
        .chain(MORE + 0xF0..MORE + 0x140)
        .step_by(4)
    {
        ls.set_w(a, g.float(size));
    }
    bounds(ls, g, regs);
    // The module that places new particles is loaded where the resting ones' is.
    let starts = which != Live::Resting && g.next() % 4 == 0 && spawning(ls, g, dir);
    ls.set_w(JOB + 0x8D0, g.next() % 0x900);
    ls.set_w(0x1_F650, 0x7FF);
    ls.set_w(0x1_F660, 0x20_0000);
    ls.set_w(WORLD + 0x300, u32::from(starts));

    // The settings' tracks, all with the same keys, and what is left of each one.
    let mut lefts = [[0; 4]; 6];
    let own = [
        (EMITTER + 0x220, 0x70),
        (EMITTER + 0x2A0, 0x70),
        (EMITTER + 0x320, 0xB0),
        (EMITTER + 0x3E0, 0x70),
        (EMITTER + 0x460, 0x80),
        (THIRD + 0x20, 0x70),
    ];
    for (i, (at, sampler)) in own.into_iter().enumerate() {
        let sized = i == 3 || i == 5;
        track_arguments(ls, g, regs, if sized { 0x18 } else { 0x14 });
        let r = if sized { 3 } else { 4 };
        lefts[i] = regs[r];
        let places = [0, sampler, 0x20, 0x60, 0x50, 0x30, 0x40];
        for (by, x) in places.into_iter().zip(&regs[r + 1..]) {
            ls.set_q(at + by, Q(*x));
        }
        if g.next() % 8 == 0 {
            ls.set_q(at, Q([0; 4]));
        }
        let again = [0; 4].map(|_| [0, 0xFFFF, 0xFFFF_0000, !0][(g.next() % 4) as usize]);
        ls.set_q(at + 0x10, Q(again));
        if i == 0 {
            if regs[r + 2][0] == tracks::SAMPLERS[0] {
                ls.set_q(at + sampler, Q([tracks::SAMPLERS[2]; 4]));
                ls.set_q(at + 0x50, Q([KEYS + 0x100; 4]));
            }
            ls.set_q(at + 0x30, Q([COLOURS; 4]));
            ls.set_q(at + 0x40, Q([COLOURS + 0x100; 4]));
        }
    }
    ls.set_q(THIRD + 0x10, Q([g.float(4.0); 4]));
    let third = matches!(which, Live::Sprite | Live::Resting) && g.next() % 2 == 0;
    ls.set_w(EMITTER + 0x170, if third { THIRD } else { 0 });

    let count = g.next() % 40;
    ls.set_w(LISTS, count);
    for (i, at) in (0..).zip([PARTICLES, PLACES, SHAPES, SEEN, BESIDES]) {
        ls.set_w(LISTS + 0x30 + 16 * i, at);
    }
    let most = 1 + g.next() % 24;
    let ticks = [0, 1, 60, 900][(g.next() % 4) as usize];
    for i in 0..5 {
        let at = PARTICLES + 288 * i;
        // Most are there; a chain's start at few of them, or many.
        let first = [0, 0x4000][(g.next() % 2) as usize];
        let flags = [0; 4].map(|_| {
            let mut one = || match g.next() {
                x if x & 0x7000_0000 == 0 => x & 0xFFFF,
                x => x & 0xFFFF & !0x4000 | 0x40 | first,
            };
            one() << 16 | one()
        });
        ls.set_q(at, Q(flags));
        ls.set_q(at + 0x10, Q(half_words(g, 5000)));
        let delay = if g.next() % 2 == 0 {
            half_words(g, 1200)
        } else {
            half_words(g, 2)
        };
        ls.set_q(at + 0x20, Q(delay));
        ls.set_q(at + 0x30, Q(float_halves(g)));
        for (by, left) in [0x70, 0x80, 0x90, 0xA0, 0xB0].into_iter().zip(lefts) {
            let left = if by == 0x70 && third { lefts[5] } else { left };
            ls.set_q(at + by, Q(left));
        }
        if which == Live::Trail {
            for by in [0xE8, 0xEC] {
                let points = [0; 4].map(|_| (1 + g.next() % most) as u8);
                ls.set_w(at + by, u32::from_be_bytes(points));
            }
        }
        for by in [0xF0, 0x100, 0x110] {
            ls.set_q(at + by, Q(float_halves(g)));
        }
    }
    for a in (PLACES..PLACES + 0x180)
        .chain(BESIDES..BESIDES + 0x1700)
        .step_by(16)
    {
        ls.set_q(a, Q(float_halves(g)));
    }

    // The job's: the frame, the views, and where it has room.
    ls.set_q(JOB + 0x70, Q([ticks << 16 | ticks; 4]));
    let time = [0.0, 0.004, 1.0 / 60.0, 0.1][(g.next() % 4) as usize];
    ls.set_q(JOB + 0x80, Q([f32::to_bits(time); 4]));
    ls.set_w(JOB + 0x10, PICTURE);
    ls.set_w(JOB + 0x20, ROOM);
    for a in (JOB + 0x120..JOB + 0x150).step_by(4) {
        ls.set_w(a, g.float(2.0));
    }
    ls.set_q(JOB + 0x1A0, Q([g.next() % 5; 4]));
    ls.set_q(JOB + 0xB30, Q([EMITTER, SETTINGS, g.next(), g.next()]));
    ls.set_w(WORLD + 0x280, LISTS);
    ls.set_w(WORLD + 0x290, g.next() % 2);
    for a in (WORLD + 0x330..WORLD + 0x350)
        .chain(WORLD + 0x3E0..WORLD + 0x400)
        .step_by(4)
    {
        ls.set_w(a, g.float(size));
    }

    // The settings, more of them, and the record.
    let bits = ls.w(EMITTER) | g.next() & 0xBC_0000;
    ls.set_w(EMITTER, bits);
    ls.set_w(EMITTER + 0x60, FADE);
    ls.set_w(EMITTER + 0x150, MORE);
    ls.set_w(EMITTER + 0x4D0, g.next());
    ls.set_w(MORE + 0x20, [47, 12][(g.next() % 2) as usize]);
    ls.set_w(0x1_F280, [47, 12][(g.next() % 2) as usize]);
    ls.set_q(MORE + 0x140, Q([g.next() % 13; 4]));
    ls.set_w(MORE + 0x680, OWN);
    ls.set_w(MORE + 0x690, 144);
    if g.next() % 2 == 0 {
        ls.set_q(MORE + 0x100, Q([1e9f32.to_bits(); 4]));
        ls.set_q(MORE + 0xF0, Q([0; 4]));
    }
    ls.set_w(OWN + 0x60, most);
    ls.set_q(OWN + 0x110, Q([g.next() % 14; 4]));
    if g.next() % 4 == 0 {
        ls.set_q(OWN + 0x40, Q([0; 4]));
    }
    ls.set_w(SETTINGS + 0x120, RECORD);
    ls.set_w(RECORD + 0x30, g.next() % 2);
    ls.set_w(RECORD + 0x40, LAST);
    let marks = if which == Live::Ribbon { 0xC0 } else { 0x120 };
    for by in [marks, marks + 16] {
        let mark = [0; 4].map(|_| [0, 0xFFFF, 0xFFFF_0000, !0][(g.next() % 4) as usize]);
        ls.set_q(LAST + by, Q(mark));
    }
    (regs[3], regs[4], regs[5]) = ([TABLE; 4], [tracks::TABLE; 4], [JOB; 4]);
    regs[6] = [WORLD; 4];
}

#[test]
fn the_moving_modules_match_the_lifted_ones() {
    let modules = live::MODULES.map(|m| m.0);
    for (base, modules) in [(0x2_6C00, &modules[..6]), (0x2_9C00, &modules[6..])] {
        compare_modules(
            base,
            modules,
            |ls, g, regs, module, dir| {
                let which = live::MODULES.iter().find(|m| m.0 == module).unwrap().1;
                living(ls, g, regs, which, dir);
                0
            },
            |ls, mfc, regs, module| live::call(ls, mfc, regs, Fpu::current(), module),
        );
    }
}
