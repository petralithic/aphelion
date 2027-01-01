//! The vertex job's loop and triangle cull on x86-64 against the lifted ones: A Crack in Time's
//! (job_AFA200 0x120 and 0x3D0) and Into the Nexus's (job_C7CA00 0x120 and 0x3C0), on made-up
//! vertices, matrices and triangles.
//!
//! A run compares all of local store and the registers a caller keeps (r0, r1 and r80 to r127),
//! and r3, but for Into the Nexus's loop. That leaves a vertex's y in r3, which its one caller
//! doesn't read.

use super::Lifted;
use super::particles::Rng;
use aphelion_engine::replay::{Job, Regs, ReplayMfc, Run, regs_bytes, with_spu_float_mode};
use aphelion_engine::vertex_x86::{self, Tables};
use perihelion_runtime::spu::ls::LS_SIZE;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const AT: u32 = 0x120;
const FROM: u32 = 0x1_0000;
const TO: u32 = 0x2_0000;
/// Where the cull's lists come from and go to: its corners are at [`TO`].
const LIST: u32 = 0x1_0000;
const KEPT: u32 = 0x1_8000;

struct Game {
    job: usize,
    image: Vec<u8>,
    tables: &'static Tables,
    r3: bool,
    cull: u32,
}

type Call = (Box<[u8]>, Regs);

fn games() -> Vec<Game> {
    let image = |spu: Option<PathBuf>, name: &str| {
        std::fs::read(spu?.with_file_name("spu_jobs").join(name)).ok()
    };
    let nexus = option_env!("APH_LIFTED_NEXUS_AT").map(PathBuf::from);
    let acit = image(crate::lifted_at(), "job_AFA200.bin").map(|image| Game {
        job: Job::VtxXf.id() as usize,
        image,
        tables: &vertex_x86::ACIT,
        r3: true,
        cull: 0x3D0,
    });
    let nexus = image(nexus, "job_C7CA00.bin").map(|image| Game {
        job: Job::ALL.len(),
        image,
        tables: &vertex_x86::NEXUS,
        r3: false,
        cull: 0x3C0,
    });
    [acit, nexus].into_iter().flatten().collect()
}

fn made_up(g: &mut Rng, image: &[u8], vertices: Option<u32>) -> Call {
    let mut ls = vec![0; LS_SIZE].into_boxed_slice();
    ls[0x100..0x100 + image.len()].copy_from_slice(image);
    let edge = [0, 1, 0xFFFF, 0x7FFF, 0x8000];
    for h in ls[FROM as usize..TO as usize].as_chunks_mut::<2>().0 {
        let any = g.next();
        let v = if any.is_multiple_of(8) {
            edge[(any >> 8) as usize % 5]
        } else {
            any >> 16
        };
        *h = (v as u16).to_be_bytes();
    }
    let mut r: Regs = std::array::from_fn(|_| std::array::from_fn(|_| g.next()));
    r[1] = [0x3_F000, 0x1000, 0, 0];
    r[3][0] = FROM + 4 * (g.next() % 8);
    r[4][0] = TO + g.next() % 64;
    r[5][0] = vertices.unwrap_or(1 + g.next() % 600);
    let small = 1e-37;
    let size = [1.0, 1.0, 7.0, 500.0, small, 1e-41, 1e19, 1e29][(g.next() % 8) as usize];
    for row in &mut r[6..10] {
        *row = [0; 4].map(|_| match (vertices, g.float(size)) {
            // One of the words that are any at all.
            (Some(_), x) if (x >> 23) & 0xFF > 200 => 0,
            (_, x) => x,
        });
    }
    if vertices.is_none() {
        // Vertices right on a side of the view, and zeros of both signs.
        match g.next() % 6 {
            0 => r[6] = r[9],
            1 => r[7] = r[9].map(|x| x ^ 1 << 31),
            2 => r[8] = [1 << 31; 4],
            3 => (r[6][3], r[7][3], r[8][3], r[9][3]) = (0, 1 << 31, 0, 0),
            _ => {}
        }
    }
    (ls, r)
}

fn store(l: &mut Lifted, ls: &[u8]) {
    // SAFETY: the context's own local store, which nothing else uses now.
    unsafe { std::slice::from_raw_parts_mut(l.ls(), LS_SIZE) }.copy_from_slice(ls);
}

fn lifted(l: &mut Lifted, run: &Run, job: usize, at: u32, regs: &mut Regs) {
    l.run.ctx.gpr = *regs;
    // SAFETY: as above, on this thread.
    let mut mfc = unsafe { ReplayMfc::new(l.ls(), run) };
    l.run.call_at(job, at, &mut mfc).unwrap();
    *regs = l.run.ctx.gpr;
}

/// A run that transfers nothing.
fn alone() -> Run {
    let regs = regs_bytes(&[[0; 4]; 128]);
    Run {
        index: 0,
        game_ns: 0,
        entry_regs: regs.clone(),
        entry: Vec::new(),
        xfers: Vec::new(),
        chans: Vec::new(),
        exit_regs: regs,
        exit: Vec::new(),
    }
}

fn seeds() -> u64 {
    std::env::var("APH_CHANGED_SEEDS").map_or(2000, |s| s.parse().unwrap())
}

#[test]
fn the_vertex_loops_match_the_lifted_ones() {
    let none = alone();
    let seeds = seeds();
    let has = is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma");
    let mut l = Lifted::new().expect("lifted code is compiled in");
    let games = games();
    assert!(!games.is_empty(), "no build with the vertex job");
    for game in &games {
        let (mut taken, mut bad) = (0, 0);
        with_spu_float_mode(|| {
            for seed in 1..=seeds {
                let mut g = Rng(u64::wrapping_mul(seed, 0x9E37_79B9_7F4A_7C15));
                let (ls, regs) = made_up(&mut g, &game.image, None);
                if !vertex_x86::takes(&regs, game.tables) {
                    continue;
                }
                taken += 1;
                store(&mut l, &ls);
                let mut want = regs;
                lifted(&mut l, &none, game.job, AT, &mut want);
                for wide in [false, true].into_iter().filter(|w| has || !w) {
                    let (mut got, mut have) = (ls.clone(), regs);
                    let p = got.as_mut_ptr();
                    // SAFETY: a whole store of this thread's, and AVX2 and FMA were asked for.
                    assert!(unsafe { vertex_x86::transform_as(p, &mut have, game.tables, wide) });
                    let r3 = game.r3.then_some(3);
                    let mut kept = [0, 1].into_iter().chain(r3).chain(80..128);
                    let reg = kept.find(|&k| have[k] != want[k]);
                    // SAFETY: as above.
                    let lifted = unsafe { std::slice::from_raw_parts(l.ls(), LS_SIZE) };
                    let at = (0..LS_SIZE).find(|&i| got[i] != lifted[i]);
                    if reg.is_some() || at.is_some() {
                        bad += 1;
                        if bad < 5 {
                            eprintln!("seed {seed} wide {wide}: r{reg:?} at {at:05X?}");
                        }
                    }
                }
            }
            for n in [12, 60, 240] {
                let make = |g: &mut Rng| made_up(g, &game.image, Some(n));
                let way = |wide| {
                    // SAFETY: a whole store of this thread's, and AVX2 and FMA were asked for.
                    move |ls, r: &mut Regs| unsafe {
                        vertex_x86::transform_as(ls, r, game.tables, wide)
                    }
                };
                let name = format!("job {} {n} vertices", game.job);
                time(
                    &mut l,
                    &none,
                    game.job,
                    AT,
                    &format!("{name}, SSE4.1"),
                    make,
                    way(false),
                );
                if has {
                    time(
                        &mut l,
                        &none,
                        game.job,
                        AT,
                        &format!("{name}, AVX2"),
                        make,
                        way(true),
                    );
                }
            }
        });
        eprintln!(
            "job {}: {taken} of {seeds} calls taken, {bad} differ",
            game.job
        );
        assert_eq!(bad, 0);
        assert!(taken > seeds / 2);
    }
}

/// A list of triangles and its corners. With `indices` as many of them, for a time.
fn triangles(g: &mut Rng, image: &[u8], indices: Option<u32>) -> Call {
    let mut ls = vec![0; LS_SIZE].into_boxed_slice();
    ls[0x100..0x100 + image.len()].copy_from_slice(image);
    let some = 3 + g.next() % 600;
    let size = [1.0, 7.0, 500.0, 1e-13, 1e-19, 1e11, 1e19][(g.next() % 7) as usize];
    let size = if indices.is_some() { 500.0 } else { size };
    let mut word = |at: u32, w: u32| {
        ls[at as usize..at as usize + 4].copy_from_slice(&w.to_be_bytes());
    };
    for v in 0..some {
        let at = TO + 16 * v;
        // Each clip flag in one of eight corners.
        word(at, g.next() & g.next() & g.next() & 0xFFFF_FF00);
        for k in 1..4 {
            let x = g.float(size);
            // A word that is any at all only now and then: those lists are left to the lifted code.
            let odd = (x & 0x7FFF_FFFF) > (size * 1.01).to_bits() && !g.next().is_multiple_of(256);
            word(at + 4 * k, if odd { 0x8000_0000 } else { x });
        }
    }
    for a in (KEPT - 0x40..KEPT + 0x3000).step_by(4) {
        word(a, g.next());
    }
    for a in (LIST..LIST + 0x1000).step_by(4) {
        // Some triangles have no size: a corner twice.
        let i = g.next() % some;
        let j = if g.next().is_multiple_of(4) {
            i
        } else {
            g.next() % some
        };
        word(a, i << 16 | j);
    }
    let mut r: Regs = std::array::from_fn(|_| std::array::from_fn(|_| g.next()));
    r[1] = [0x3_F000, 0x1000, 0, 0];
    r[3][0] = KEPT + 2 * (g.next() % 16);
    r[4][0] = LIST + 2 * (g.next() % 16);
    r[5][0] = TO;
    r[6][0] = indices.unwrap_or(1 + g.next() % 900);
    r[7] = [g.next(); 4];
    (ls, r)
}

#[test]
fn the_triangle_culls_match_the_lifted_ones() {
    let (none, seeds) = (alone(), seeds());
    if !(is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma")) {
        eprintln!("the lifted cull runs without AVX2: skipped");
        return;
    }
    let mut l = Lifted::new().expect("lifted code is compiled in");
    let games = games();
    assert!(!games.is_empty(), "no build with the vertex job");
    for game in &games {
        let (mut taken, mut bad, mut kept) = (0, 0, 0);
        with_spu_float_mode(|| {
            for seed in 1..=seeds {
                let mut g = Rng(u64::wrapping_mul(seed, 0x9E37_79B9_7F4A_7C15));
                let (ls, regs) = triangles(&mut g, &game.image, None);
                let (mut got, mut have) = (ls.clone(), regs);
                // SAFETY: a whole store of this thread's, and AVX2 and FMA were asked for.
                let took = unsafe { vertex_x86::cull(got.as_mut_ptr(), &mut have, game.tables) };
                taken += u64::from(took);
                store(&mut l, &ls);
                let mut want = regs;
                lifted(&mut l, &none, game.job, game.cull, &mut want);
                if !took {
                    // The lifted function runs after what the Rust one had written by then.
                    let whole = l.ls();
                    // SAFETY: the context's own local store, which nothing else uses now.
                    let whole = unsafe { std::slice::from_raw_parts(whole, LS_SIZE) }.to_vec();
                    store(&mut l, &got);
                    assert_eq!(have, regs);
                    lifted(&mut l, &none, game.job, game.cull, &mut have);
                    got.copy_from_slice(&whole);
                }
                kept += u64::from(want[3][0]);
                let mut regs = [0, 1, 3].into_iter().chain(80..128);
                let reg = regs.find(|&k| have[k] != want[k]);
                // SAFETY: as above.
                let lifted = unsafe { std::slice::from_raw_parts(l.ls(), LS_SIZE) };
                let at = (0..LS_SIZE).find(|&i| got[i] != lifted[i]);
                if reg.is_some() || at.is_some() {
                    bad += 1;
                    if bad < 5 {
                        eprintln!("seed {seed} taken {took}: r{reg:?} at {at:05X?}");
                    }
                }
            }
            for n in [48, 192, 768] {
                let make = |g: &mut Rng| triangles(g, &game.image, Some(n));
                // SAFETY: a whole store of this thread's, and AVX2 and FMA were asked for.
                let rust = |ls, r: &mut Regs| unsafe { vertex_x86::cull(ls, r, game.tables) };
                let name = format!("job {} {n} indices, AVX2", game.job);
                time(&mut l, &none, game.job, game.cull, &name, make, rust);
            }
        });
        eprintln!(
            "job {} cull: {taken} of {seeds} calls taken, {bad} differ, {kept} indices kept",
            game.job
        );
        assert_eq!(bad, 0);
        assert!(taken > seeds / 2 && taken < seeds && kept > 0);
    }
}

/// With `APH_VERTEX_TIME` (seconds for each): how long a call of the lifted function at `at` and of
/// `rust` takes, in turns. Needs `APH_NATIVE_VTX=0` too, or lifted code that asks for the Rust gets
/// it.
fn time(
    l: &mut Lifted,
    none: &Run,
    job: usize,
    at: u32,
    name: &str,
    make: impl Fn(&mut Rng) -> Call,
    rust: impl Fn(*mut u8, &mut Regs) -> bool,
) {
    const REPS: u32 = 40;
    let Ok(s) = std::env::var("APH_VERTEX_TIME") else {
        return;
    };
    let mut g = Rng(0x1234_5678_9ABC_DEF1);
    let calls: Vec<Call> = (0..32).map(|_| make(&mut g)).collect();
    let end = Instant::now() + Duration::from_secs_f32(s.parse().unwrap());
    let mut rounds: [Vec<f64>; 2] = Default::default();
    while Instant::now() < end || rounds[0].len() < 8 {
        let mut spent = [Duration::ZERO; 2];
        for (ls, regs) in &calls {
            let first = rounds[0].len() % 2;
            for which in [first, 1 - first] {
                store(l, ls);
                let start = Instant::now();
                for _ in 0..REPS {
                    let mut regs = *regs;
                    if which == 0 {
                        lifted(l, none, job, at, &mut regs);
                    } else {
                        assert!(rust(l.ls(), &mut regs));
                    }
                    std::hint::black_box(&regs);
                }
                spent[which] += start.elapsed();
            }
        }
        for (all, t) in rounds.iter_mut().zip(spent) {
            all.push(t.as_nanos() as f64 / f64::from(REPS) / calls.len() as f64);
        }
    }
    let [a, b] = rounds.map(|mut r| {
        r.sort_by(f64::total_cmp);
        r[r.len() / 2]
    });
    println!(
        "time {name}: lifted {a:.0} ns, Rust {b:.0} ns, {:.2} times",
        a / b
    );
}
