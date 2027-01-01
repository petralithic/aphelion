//! The physics job's functions against the lifted ones, on made-up numbers.

mod kinds;
mod real;
mod touch;

use super::particles::Rng;
use super::{Lifted, lacks};
use aphelion_engine::jobs::physics::{bones, shapes};
use aphelion_engine::replay::{Job, Regs, ReplayMfc, Run, regs_bytes, with_spu_float_mode};
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{LS_SIZE, Ls};
use std::path::Path;

/// Where the made-up inputs and the outputs are.
const DATA: u32 = 0x3_0000;
const OUT: u32 = 0x3_8000;
const STACK: u32 = 0x3_FD00;

/// Runs the lifted function at `at` and `ours` on the same made-up store, `seeds` times, and says
/// how many of them differ.
fn compare(
    name: &str,
    at: u32,
    setup: impl Fn(&mut Ls, &mut Rng, &mut Regs),
    ours: impl Fn(&mut Ls, &mut Regs),
) -> u32 {
    let image = crate::lifted_at()
        .and_then(|s| std::fs::read(Path::new(&s).with_file_name("spu_jobs/job_B39700.bin")).ok());
    let mut l = Lifted::new().expect("lifted code is compiled in");
    let Some(image) = image.filter(|_| l.has(Job::Physics)) else {
        eprintln!("no lifted physics job");
        return 0;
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
        for seed in 0..seeds {
            let mut g = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            // SAFETY: the context's local store, on this thread.
            let ls = unsafe {
                *p = [0; LS_SIZE];
                (&mut *p)[0x100..0x100 + image.len()].copy_from_slice(&image);
                &mut Ls::from_ptr(p.cast())
            };
            let mut regs = [[0; 4]; 128];
            for r in &mut regs {
                *r = [0; 4].map(|_| g.next());
            }
            regs[1] = [STACK; 4];
            setup(ls, &mut g, &mut regs);
            // SAFETY: as above.
            let start = Box::new(unsafe { *p });
            let mut mine = regs;
            let mut mfc = unsafe { ReplayMfc::new(p.cast(), &run) };
            l.call_at(Job::Physics, at, &mut regs, &mut mfc).unwrap();
            // SAFETY: as above.
            let want = Box::new(unsafe { *p });
            unsafe { *p = *start };
            ours(ls, &mut mine);
            let got = unsafe { &*p };
            let stack = 0x3_F000..STACK as usize + 0x20;
            let differs = (0..LS_SIZE).find(|&a| got[a] != want[a] && !stack.contains(&a));
            if let Some(a) = differs {
                wrong += 1;
                if wrong <= 2 {
                    let a = a as u32 & !15;
                    // SAFETY: a copy of a store, only read.
                    let was = unsafe { Ls::from_ptr(want.as_ptr().cast_mut()) }.q(a).0;
                    eprintln!(
                        "{name} seed {seed}: {a:05X} {:08X?} lifted {was:08X?}",
                        ls.q(a).0
                    );
                }
            }
        }
    });
    eprintln!("{name}: {wrong} of {seeds} differ");
    wrong
}

/// Numbers from -size to size, `size` one of a few for each run.
fn numbers(ls: &mut Ls, g: &mut Rng, at: std::ops::Range<u32>) {
    let size = [1.0, 1.0, 7.0, 500.0, 1e19][(g.next() % 5) as usize];
    for a in at.step_by(4) {
        ls.set_w(a, g.float(size));
    }
}

#[test]
fn the_shapes_move_as_the_lifted_ones() {
    let fpu = Fpu::current;
    let mut bad = compare(
        "unpack",
        0x238,
        |ls, g, regs| {
            numbers(ls, g, DATA..DATA + 0x2000);
            ls.set_w(DATA + 0x20, DATA + 0x100);
            ls.set_w(OUT + 0x20, OUT + 0x100);
            ls.set_w(OUT + 0x24, g.next());
            ls.set_w(DATA + 0x100, g.next());
            // None to six of each kind.
            let some = [0; 4].map(|_| (g.next() % 7) as u8);
            ls.set_w(DATA + 0x110, u32::from_be_bytes(some));
            (regs[3], regs[4]) = ([OUT; 4], [DATA; 4]);
        },
        |ls, r| shapes::unpack(ls, r[3][0], r[4][0], fpu()),
    );
    let one = |ls: &mut Ls, g: &mut Rng, regs: &mut Regs| {
        numbers(ls, g, DATA..DATA + 0x400);
        ls.set_w(DATA, g.next());
        // Bones 0 to 7, and now and then no second one.
        let second = if g.next() % 3 == 0 {
            0xFFFF
        } else {
            g.next() % 8
        };
        ls.set_w(DATA + 4, (g.next() % 8) << 16 | second);
        (regs[3], regs[4]) = ([OUT; 4], [DATA; 4]);
        (regs[5], regs[6], regs[7]) = ([DATA + 0x80; 4], [DATA + 0xC0; 4], [DATA + 0x100; 4]);
        regs[8] = [g.float(3.0); 4];
    };
    bad += compare("box", 0x9E8, one, |ls, r| {
        shapes::block(
            ls,
            r[3][0],
            r[4][0],
            r[5][0],
            r[6][0],
            r[7][0],
            r[8][0],
            fpu(),
        );
    });
    bad += compare("ball", 0xC18, one, |ls, r| {
        shapes::ball(ls, r[3][0], r[4][0], r[5][0], r[7][0], r[8][0], fpu());
    });
    bad += compare("capsule", 0x818, one, |ls, r| {
        shapes::capsule(ls, r[3][0], r[4][0], r[5][0], r[7][0], r[8][0], fpu());
    });
    assert_eq!(bad, 0);
}

/// Twelve bones, each hanging on one before it, some with extra matrices, and which have a body.
fn skeleton(ls: &mut Ls, g: &mut Rng, bones: u32, bodies: u32) {
    const ALL: u32 = 12;
    for a in (bones..bones + 592 * ALL).step_by(4) {
        ls.set_w(a, g.next());
    }
    let mut children = [0u32; ALL as usize];
    for b in 0..ALL {
        let bone = bones + 592 * b;
        ls.set_w(bone + 0x244, b);
        let extra = if g.next() % 2 == 0 { 0 } else { g.next() % 4 };
        for i in 0..extra {
            ls.set_w(bone + 0x40 + 4 * i, ALL + g.next() % 8);
        }
        ls.set_w(bone + 0x24C, extra << 16 | g.next() & 0xFFFF);
        if b > 0 {
            let on = g.next() % b;
            ls.set_w(bones + 592 * on + 4 * children[on as usize], b);
            children[on as usize] += 1;
        }
    }
    for (b, n) in (0..).zip(children) {
        let at = bones + 592 * b + 0x24C;
        ls.set_w(at, n << 24 | ls.w(at) & 0xFF_FFFF);
    }
    for a in (bodies..bodies + 2 * ALL).step_by(4) {
        let one = |g: &mut Rng| {
            if g.next() % 4 == 0 {
                g.next() % 8
            } else {
                0xFFFF
            }
        };
        ls.set_w(a, one(g) << 16 | one(g));
    }
}

#[test]
fn the_bones_turn_as_the_lifted_ones() {
    let fpu = Fpu::current;
    let bad = compare(
        "undo",
        0x9DE8,
        |ls, g, regs| {
            skeleton(ls, g, DATA, DATA + 0x3000);
            numbers(ls, g, DATA + 0x4000..DATA + 0x4000 + 64 * 20);
            (regs[4], regs[5]) = ([DATA; 4], [OUT; 4]);
            (regs[6], regs[7], regs[8]) =
                ([DATA + 0x3000; 4], [DATA + 0x4000; 4], [g.next() % 12; 4]);
        },
        |ls, r| bones::undo(ls, r[4][0], r[5][0], r[6][0], r[7][0], r[8][0], fpu()),
    );
    assert_eq!(bad, 0);
}

/// Turns by `angle` round one of the axes, or round none in particular, as four rows.
fn turned(g: &mut Rng) -> [[f32; 4]; 4] {
    let unit = |g: &mut Rng| (g.next() % 2001) as f32 / 1000.0 - 1.0;
    let mut q = match g.next() % 6 {
        0 => [1.0, 0.0, 0.0, 0.0],
        1 => [0.0, 0.0, 0.0, 1.0],
        2 => [0.0, 1.0, 0.0, 0.0],
        3 => [0.0, 0.0, 1.0, 1.0],
        _ => [0; 4].map(|_| unit(g)),
    };
    let size = q.iter().map(|x| x * x).sum::<f32>().sqrt().max(0.01);
    q = q.map(|x| x / size);
    let [x, y, z, w] = q;
    let at = [0; 3].map(|_| unit(g) * 10.0);
    [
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
        [at[0], at[1], at[2], 1.0],
    ]
}

#[test]
fn the_bones_follow_as_the_lifted_ones() {
    let fpu = Fpu::current;
    let bad = compare(
        "follow",
        0xA300,
        |ls, g, regs| {
            skeleton(ls, g, DATA, DATA + 0x3000);
            numbers(ls, g, DATA + 0x4000..DATA + 0x4800);
            if g.next() % 4 != 0 {
                for i in 0..21 {
                    for (j, x) in (0..).zip(turned(g).concat()) {
                        ls.set_w(DATA + 0x4000 + 64 * i + 4 * j, x.to_bits());
                    }
                }
            }
            for i in 0..12 {
                let weight = [0.0, 0.25, 0.8, 1.0][g.next() as usize % 4];
                ls.set_w(DATA + 0x4600 + 4 * i, f32::to_bits(weight));
            }
            (regs[4], regs[5]) = ([DATA; 4], [DATA + 0x4000; 4]);
            (regs[7], regs[8]) = ([DATA + 0x3000; 4], [DATA + 0x4600; 4]);
            (regs[9], regs[10]) = ([g.next() % 12; 4], [DATA + 0x4000 + 64 * 20; 4]);
            regs[11] = [[0.1f32, 0.5, 1.0, 1.5][g.next() as usize % 4].to_bits(); 4];
        },
        |ls, r| {
            let [bones, matrices, bodies, weights, bone, now, amount] =
                [4, 5, 7, 8, 9, 10, 11].map(|i| r[i][0]);
            bones::follow(
                ls,
                bones,
                matrices,
                bodies,
                weights,
                bone,
                now,
                amount,
                fpu(),
            );
        },
    );
    assert_eq!(bad, 0);
}
