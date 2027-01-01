//! Each test of two shapes against the module the original has for it, on made-up shapes.

use super::*;
use aphelion_engine::jobs::physics::touch;
use perihelion_runtime::spu::Q;

/// A shape in the original's numbers, and a triangle of the ground.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Shape {
    Ball,
    Capsule,
    Block,
    Triangle,
}
use Shape::{Ball, Block, Capsule, Triangle};

type Touch = fn(&mut Ls, u32, u32, u32, u32, Fpu, u32) -> u32;

/// The module, where it's lifted to run, its two shapes and ours.
const TESTS: [(&str, u32, [Shape; 2], Touch); 9] = [
    ("DCD180", 0x2_9010, [Ball, Ball], |ls, a, b, to, _, f, _| {
        touch::ball_ball(ls, a, b, to, f)
    }),
    (
        "DCCA00",
        0x2_9010,
        [Ball, Capsule],
        |ls, a, b, to, _, f, _| touch::ball_capsule(ls, a, b, to, f),
    ),
    (
        "DCAE00",
        0x2_9490,
        [Ball, Block],
        |ls, a, b, to, _, f, _| touch::ball_box(ls, a, b, to, f),
    ),
    (
        "DCB600",
        0x2_9990,
        [Capsule, Capsule],
        |ls, a, b, to, most, f, _| touch::capsule_capsule(ls, a, b, to, most, f),
    ),
    (
        "DCD580",
        0x2_A740,
        [Ball, Triangle],
        |ls, a, b, to, _, f, _| touch::ball_triangle(ls, a, b, to, f),
    ),
    (
        "DC5700",
        0x2_A410,
        [Capsule, Block],
        |ls, a, b, to, _, f, _| touch::capsule_box(ls, a, b, to, f),
    ),
    (
        "DCE580",
        0x2_B040,
        [Capsule, Triangle],
        |ls, a, b, to, _, f, _| touch::capsule_triangle(ls, a, b, to, f),
    ),
    (
        "DCFF80",
        0x2_BE40,
        [Block, Triangle],
        |ls, a, b, to, most, f, _| touch::box_triangle(ls, a, b, to, most, f),
    ),
    (
        "DC6A00",
        0x2_AE90,
        [Block, Block],
        |ls, a, b, to, most, f, _| touch::box_box(ls, a, b, to, most, f),
    ),
];
const A: u32 = 0x2_0000;
const B: u32 = 0x2_0100;
const FOUND: u32 = 0x2_1000;
/// Room for 9 points, where 8 are the most wanted.
const FOUND_END: u32 = FOUND + 9 * 112;
const STACK: u32 = 0x3_E000;

type V = [f32; 3];

fn sum(a: V, b: V, by: f32) -> V {
    std::array::from_fn(|i| a[i] + b[i] * by)
}

fn part(g: &mut Rng, most: f32) -> f32 {
    f32::from_bits(g.float(most))
}

/// A direction, often one of the axes.
fn way(g: &mut Rng) -> V {
    if g.next() % 3 == 0 {
        let mut v = [0.0; 3];
        v[(g.next() % 3) as usize] = if g.next() % 2 == 0 { 1.0 } else { -1.0 };
        return v;
    }
    let v = [0; 3].map(|_| part(g, 1.0));
    let long = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-3);
    v.map(|x| x / long)
}

fn put(ls: &mut Ls, at: u32, v: V, w: f32) {
    ls.set_q(at, Q([v[0], v[1], v[2], w].map(f32::to_bits)));
}

/// Three ways square to each other.
fn turned(g: &mut Rng) -> [V; 3] {
    if g.next() % 4 == 0 {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    let a = way(g);
    let mut b = way(g);
    let on: f32 = (0..3).map(|i| a[i] * b[i]).sum();
    b = sum(b, a, -on);
    let long = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if long < 1e-2 {
        b = if a[0].abs() < 0.9 {
            [0.0, -a[2], a[1]]
        } else {
            [-a[2], 0.0, a[0]]
        };
    }
    let long = b.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
    let b = b.map(|x| x / long);
    let c = std::array::from_fn(|i| {
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        a[j] * b[k] - a[k] * b[j]
    });
    [a, b, c]
}

/// A shape of about `size` whose middle is `middle`, its ways those of `like` if there are any.
fn shape(ls: &mut Ls, g: &mut Rng, at: u32, of: Shape, middle: V, like: Option<[V; 3]>) -> [V; 3] {
    for a in (at..at + 0x80).step_by(4) {
        ls.set_w(a, g.float(9.0));
    }
    let ways = like.unwrap_or_else(|| turned(g));
    let mut size = || part(g, 1.0).abs() + 0.05;
    let sizes = [size(), size(), size()];
    match of {
        Ball => put(ls, at + 16, middle, sizes[0]),
        Capsule => {
            let half = if g.next() % 16 == 0 { 0.0 } else { sizes[0] };
            put(ls, at + 16, sum(middle, ways[0], -half), sizes[1]);
            put(ls, at + 32, sum(middle, ways[0], half), sizes[1]);
        }
        Block => {
            for i in 0..3 {
                put(ls, at + 16 + 16 * i as u32, ways[i], sizes[i]);
            }
            put(ls, at + 64, middle, 1.0);
        }
        Triangle => {
            let scale = [1.0, 4.0, 30.0][(g.next() % 3) as usize];
            for i in 0..3 {
                let [x, y] = [0; 2].map(|_| part(g, scale));
                let corner = sum(sum(middle, ways[1], x), ways[2], y);
                put(ls, at + 16 + 16 * i, corner, 1.0);
            }
            if g.next() % 32 == 0 {
                // Flat to a line.
                let a = ls.q(at + 16);
                ls.set_q(at + 48, a);
            }
        }
    }
    ways
}

#[test]
fn shapes_touch_where_the_lifted_ones_do() {
    let mut l = Lifted::new().expect("lifted code is compiled in");
    let lifted = crate::lifted_at();
    let load = |name: &str, base: u32| {
        let (lifted, module) = (
            Path::new(lifted.as_ref()?),
            format!("sub_{name}_{base:05X}"),
        );
        let image = lifted.with_file_name("spu_jobs").join(&module);
        let image = std::fs::read(image.with_extension("bin")).ok()?;
        // The game's own build lifts these without the function the job calls, which only a
        // pointer names.
        let first = u32::from_be_bytes(image[16..20].try_into().unwrap());
        let entry = format!("spu_func_{:08X}(", base + 0x20 + first);
        let code = std::fs::read_to_string(lifted.join(module).join("spu_recomp.c")).ok()?;
        code.contains(&entry).then_some(image)
    };
    // A lift made for the game, found without being asked for, lacks what these tests need.
    if lifted.is_none() || !l.has(Job::Physics) {
        eprintln!("no lifted physics job");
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
    let mut wrong = 0;
    with_spu_float_mode(|| {
        for (which, (name, base, of, ours)) in (0_u64..).zip(TESTS) {
            let module = load(name, base).unwrap_or_else(|| lacks(name));
            let (mut bad, mut found) = (0, [0; 9]);
            for seed in 0..seeds {
                let mut g = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ which);
                // SAFETY: the context's local store, on this thread.
                let ls = unsafe {
                    *p = [0; LS_SIZE];
                    (&mut *p)[base as usize..][..module.len()].copy_from_slice(&module);
                    &mut Ls::from_ptr(p.cast())
                };
                for a in (FOUND..FOUND_END).step_by(4) {
                    ls.set_w(a, g.next());
                }
                // Mostly close enough to touch, in a place that isn't always the middle.
                let place = [0; 3].map(|_| part(&mut g, [1.0, 200.0][(seed % 2) as usize]));
                let far = [0.0, 1.0, 1.0, 2.0, 2.0, 5.0][(g.next() % 6) as usize];
                let apart = part(&mut g, far);
                let to = way(&mut g);
                let ways = shape(ls, &mut g, A, of[0], place, None);
                let like = (g.next() % 3 == 0).then_some(ways);
                shape(ls, &mut g, B, of[1], sum(place, to, apart), like);
                let most = [8, 8, 8, 1, 2, 3, 0, 5][(g.next() % 8) as usize];
                // SAFETY: as above.
                let start = Box::new(unsafe { *p });
                let mut regs = [[0; 4]; 128];
                regs[0] = [0xE3A0; 4];
                regs[1] = [STACK; 4];
                for (r, x) in (3..).zip([A, B, FOUND, most]) {
                    regs[r] = [x; 4];
                }
                // SAFETY: as above.
                let mut mfc = unsafe { ReplayMfc::new(p.cast(), &run) };
                let entry = base + 0x20 + ls.w(base + 16);
                l.call_at(Job::Physics, entry, &mut regs, &mut mfc).unwrap();
                let theirs = regs[3][0];
                let all = FOUND as usize..FOUND_END as usize;
                // SAFETY: as above.
                let want = unsafe { &*p }[all.clone()].to_vec();
                unsafe { *p = *start };
                let n = ours(ls, A, B, FOUND, most, Fpu::current(), STACK);
                found[theirs.min(8) as usize] += 1;
                // SAFETY: as above.
                let got = &unsafe { &*p }[all];
                let at = (0..want.len()).find(|&a| got[a] != want[a]);
                // Of things 10^30 wide the original finds the way before its first, and reads
                // what happens to be there.
                let nowhere =
                    theirs != 0 && of == [Block, Triangle] && want[0x64..0x68] == [0xFF; 4];
                if !nowhere && (at.is_some() || n != theirs) {
                    bad += 1;
                    if bad <= 3 {
                        let a = at.unwrap_or(0) & !15;
                        eprintln!(
                            "{of:?} seed {seed} most {most}: {n} points, lifted {theirs}; point {} + \
                             {:02X} {:02X?} lifted {:02X?}",
                            a / 112,
                            a % 112,
                            &got[a..a + 16],
                            &want[a..a + 16],
                        );
                    }
                }
            }
            eprintln!("{of:?}: {bad} of {seeds} differ; points {found:?}");
            wrong += bad;
        }
    });
    assert_eq!(wrong, 0);
}
