//! Whole-job kernels against the lifted jobs on changed input. The recordings miss cases (tie
//! render never has a full stream buffer or a group drawn as one entry), so recorded runs get
//! their switches, limits and distances changed, and both versions have to agree on each.

use crate::Lifted;
use aphelion_engine::replay::{
    Bench, Change, Job, Recording, ReplayMfc, Run, default_dir, load_job, regs_bytes, rust_kernel,
};
use perihelion_runtime::spu::ls::{LS_SIZE, Ls};
use std::path::Path;

struct Rng(u64);

impl Rng {
    /// The numbers for the bytes at `ea`: the same whichever version asks.
    fn of(seed: u64, ea: u32) -> Self {
        let mut r = Self((seed << 32 | u64::from(ea)).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        r.next();
        r
    }
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 32) as u32
    }
    /// True once in `n`.
    fn one_in(&mut self, n: u32) -> bool {
        self.next().is_multiple_of(n)
    }
    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.next() as usize % of.len()]
    }
}

fn word(d: &mut [u8], at: usize, v: u32) {
    d[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

fn half(d: &mut [u8], at: usize, v: u32) {
    d[at..at + 2].copy_from_slice(&(v as u16).to_be_bytes());
}

fn context(r: &mut Rng, d: &mut [u8]) {
    let stream = u32::from_be_bytes(d[0x110..0x114].try_into().unwrap());
    if r.one_in(2) {
        word(d, 0x114, stream.wrapping_add(r.next() % 60_000));
    }
    if r.one_in(8) {
        word(d, 0x110, 0);
    }
    if r.one_in(3) {
        word(d, 0xD4, r.next() % 900);
    }
    if r.one_in(4) {
        word(d, 0xDC, r.next() % 200);
    }
    if r.one_in(2) {
        word(d, 0x138, r.next());
        word(d, 0x13C, ((r.next() % 200) as f32).to_bits());
    }
    if r.one_in(4) {
        word(d, 0x11C, (r.next() as i32 as f32 / 1e6).to_bits());
    }
    if r.one_in(6) {
        word(d, 0xFC, 0);
    }
    if r.one_in(6) {
        word(d, 0xE0, 0);
    }
    if r.one_in(3) {
        half(d, 0x12E, r.next() % 100);
    }
}

fn group(r: &mut Rng, d: &mut [u8]) {
    if r.one_in(6) {
        d[0xF] = (r.next() % 9) as u8;
    } else if r.one_in(3) {
        // Enough parts to fill the stream buffer.
        d[0xF] = 20 + (r.next() % 45) as u8;
    }
    if r.one_in(3) {
        let whole = d[0xF] << 2;
        d[0x7C] = r.pick(&[whole, whole, 0, 4, 255]);
    }
    if r.one_in(3) {
        word(d, 0x1C, ((r.next() % 500) as f32).to_bits());
    }
    if r.one_in(2) {
        word(d, 0x70, ((r.next() % 500) as f32).to_bits());
    }
    if r.one_in(30) {
        d[0xE] ^= 1;
    }
}

fn part(r: &mut Rng, d: &mut [u8]) {
    let small = |r: &mut Rng| r.next() % 60;
    if r.one_in(2) {
        d[0x24] = r.pick(&[0, 4, 1, 5, 12, 24, 29, 31, 255]);
        d[0x25] = (r.next() % 9) as u8;
        d[0x26] = r.pick(&[0, 0, 0, 2, 32, 32, 34]);
        d[0x27] = r.pick(&[0, 0, 0, 0x40, 0xC0, 1]);
        d[0xE] ^= (r.next() & 1) as u8;
    }
    if r.one_in(3) {
        d[0x2A] = r.next() as u8;
        d[0x2B] = r.pick(&[0xFF, 3, 200]);
    }
    if r.one_in(3) {
        d[0xF] = (r.next() % 5) as u8;
        half(d, 0x2C, r.pick(&[0, 0, 5, 40, 400]));
        let v = small(r);
        half(d, 0x2E, v);
    }
    if r.one_in(4) {
        d[0xD] = (r.next() % 4) as u8;
    }
    if r.one_in(3) {
        for at in [0x30, 0x32, 0x34] {
            let v = small(r);
            half(d, at, v);
        }
        half(d, 0x22, r.pick(&[0xFFFF, 7]));
        half(d, 0x12, r.pick(&[0, 9]));
    }
}

fn record(r: &mut Rng, d: &mut [u8]) {
    if r.one_in(3) {
        d[0x5E] = r.pick(&[0, 1, 4, 5, 2]);
        d[0x5C] = r.pick(&[0, 1]);
        d[0x5D] = r.next() as u8 & 7;
        half(d, 0x5A, r.pick(&[0xFFFF, 0, 5]));
    }
    if r.one_in(3) {
        word(d, 0x6C, r.pick(&[0.01f32, 0.5, 1.0, 3.0, 40.0]).to_bits());
    }
}

/// The same change for the same address, whichever version asks.
fn changed_tie(seed: u64) -> Change {
    Box::new(move |ea, lsa, d| {
        let mut r = Rng::of(seed, ea);
        match lsa {
            0x3880 => context(&mut r, d),
            0xD780 => group(&mut r, d),
            0xD800 => d
                .as_chunks_mut::<64>()
                .0
                .iter_mut()
                .for_each(|p| part(&mut r, p)),
            0x1_1000..0x1_2000 => record(&mut r, d),
            _ => {}
        }
    })
}

fn prerender_context(r: &mut Rng, d: &mut [u8]) {
    let float = |r: &mut Rng, n: u32| ((r.next() % n) as f32).to_bits();
    if r.one_in(3) {
        word(d, 0x430, r.next() & 1);
    }
    if r.one_in(3) {
        word(d, 0x434, r.pick(&[0.1f32, 0.5, 2.0, 50.0]).to_bits());
    }
    if r.one_in(2) {
        word(d, 0x440, r.next() & 1);
        word(d, 0x44C, r.pick(&[0f32, 5.0, 40.0]).to_bits());
        let v = float(r, 90);
        word(d, 0x450, v);
    }
    if r.one_in(2) {
        word(d, 0x428, r.next() & 3);
    }
    if r.one_in(4) {
        word(d, 0x4A8, r.next() % 9000);
    }
    if r.one_in(3) {
        word(d, 0x448, r.next() & 3);
    }
    if r.one_in(4) {
        word(d, 0x424, r.next() % 900);
    }
    for at in [0x42C, 0x444] {
        if r.one_in(2) {
            word(d, at, r.next() & 3);
        }
    }
}

fn moby(r: &mut Rng, d: &mut [u8]) {
    if r.one_in(3) {
        d[0x6E] = r.next() as u8;
    }
    if r.one_in(2) {
        let bits = r.next() & r.next();
        word(d, 0x68, bits & !0x8_0001 | 1 << 20);
    }
    if r.one_in(12) {
        d[0x100] ^= 1;
    }
    if r.one_in(3) {
        half(d, 0x6C, r.pick(&[0, 0x100, 0x100, 4]));
        word(d, 0x178, r.next() & 3);
    }
    if r.one_in(2) {
        half(d, 0x108, r.next() % 1000);
        half(d, 0x10A, r.pick(&[0xFFFF, 3]));
    }
    if r.one_in(2) {
        word(d, 0x110, r.pick(&[1f32, 80.0, 900.0]).to_bits());
    }
    if r.one_in(2) {
        word(d, 0x160, r.next() & 3);
        word(d, 0x16C, r.next() & 31);
    }
    if r.one_in(2) {
        word(d, 0x170, r.next() & 3);
    }
    if r.one_in(2) {
        word(d, 0x14C, r.pick(&[1f32, 0.5, 0.2, 0.97]).to_bits());
        word(d, 0x134, r.pick(&[-1f32, 0.0, 30.0]).to_bits());
    }
    if r.one_in(4) {
        half(d, 0x124, r.next() % 200);
    }
}

fn changed_prerender(seed: u64) -> Change {
    Box::new(move |ea, lsa, d| {
        let mut r = Rng::of(seed, ea);
        match lsa {
            0x1F80 => prerender_context(&mut r, d),
            0x2480..0x2A80 => moby(&mut r, d),
            0x2A80..0x2E80 if r.one_in(3) => half(d, 0x1C, r.pick(&[0, 1, 30, 90])),
            0x2E80 => d.iter_mut().for_each(|b| *b = (r.next() & 1) as u8),
            _ => {}
        }
    })
}

/// Fewer lists, a small output area, and other shares of dropped indices worth a new list.
fn vertex_context(r: &mut Rng, d: &mut [u8]) {
    let word_at = |d: &[u8], at: usize| u32::from_be_bytes(d[at..at + 4].try_into().unwrap());
    if r.one_in(3) {
        let lists = word_at(d, 0);
        word(d, 0, 1 + r.next() % lists.max(1));
    }
    if r.one_in(3) {
        let out = word_at(d, 0x10);
        word(d, 0x14, out.wrapping_add(r.next() % 30_000));
    }
    if r.one_in(2) {
        word(d, 0x28, r.pick(&[0, 1, 2, 5, 31, 32, 40]));
    }
}

/// Some of a list's meshes, and shorter ones.
fn meshes(r: &mut Rng, d: &mut [u8]) {
    let mask = u64::from_be_bytes(d[..8].try_into().unwrap());
    if r.one_in(2) {
        let some = mask & (u64::from(r.next()) << 32 | u64::from(r.next()));
        if some != 0 {
            d[..8].copy_from_slice(&some.to_be_bytes());
        }
    }
    for i in 0..(64 - mask.leading_zeros()) as usize {
        let at = 12 + 12 * i;
        if at + 12 <= d.len() && r.one_in(3) {
            let was = u32::from(d[at + 8]) << 8 | u32::from(d[at + 9]);
            half(d, at + 8, 1 + r.next() % was.max(1));
        }
    }
}

fn matrix(r: &mut Rng, d: &mut [u8]) {
    if r.one_in(3) {
        d[0xCC] ^= 0x80;
    }
    if r.one_in(5) {
        // Past the host's range.
        word(d, 0xC0, r.pick(&[1e30f32, 3e38]).to_bits());
    }
    if r.one_in(4) {
        let v = (r.next() as i32 as f32 / 1e8).to_bits();
        word(d, 4 * (r.next() % 16) as usize, v);
    }
}

fn changed_vtx(seed: u64) -> Change {
    Box::new(move |ea, lsa, d| {
        let mut r = Rng::of(seed, ea);
        match lsa {
            0x2_C100 => vertex_context(&mut r, d),
            0x2_C180 | 0x2_C280 => matrix(&mut r, d),
            0x2_C380..0x2_DC00 => meshes(&mut r, d),
            _ => {}
        }
    })
}

/// Runs `job` both ways on every loaded run, changed by `change` for each seed.
fn compare(job: Job, change: fn(u64) -> Change) {
    match load_job(&default_dir(), job) {
        Some(rec) => compare_runs(&rec, change),
        None => eprintln!("{}: no recording", job.name()),
    }
}

/// One run of `job` from its main function's entry with these arguments, where main memory holds
/// only what `change` puts there: for a job with no recording. None without the job's image.
fn made_up(job: Job, image: &str, args: &[u32]) -> Option<Recording> {
    let spu = std::env::var_os("APH_LIFTED_SPU")?;
    let image = Path::new(&spu).with_file_name("spu_jobs").join(image);
    let image = std::fs::read(image).ok()?;
    let mut base: Box<[u8; LS_SIZE]> = vec![0; LS_SIZE].into_boxed_slice().try_into().unwrap();
    base[0x100..0x100 + image.len()].copy_from_slice(&image);
    let mut regs = [[0; 4]; 128];
    regs[1][0] = 0x3_FD00;
    for (r, a) in regs[3..].iter_mut().zip(args) {
        r[0] = *a;
    }
    let run = Run {
        index: 0,
        game_ns: 0,
        entry_regs: regs_bytes(&regs),
        entry: Vec::new(),
        xfers: Vec::new(),
        chans: Vec::new(),
        exit_regs: regs_bytes(&regs),
        exit: Vec::new(),
    };
    let runs = vec![run];
    Some(Recording { job, base, runs })
}

fn compare_runs(rec: &Recording, change: fn(u64) -> Change) {
    let job = rec.job;
    let mut l = Lifted::new().expect("lifted code is compiled in");
    if !l.has(job) {
        eprintln!("{}: no lifted job", job.name());
        return;
    }
    let rust = rust_kernel(job).unwrap();
    let seeds = std::env::var("APH_CHANGED_SEEDS").map_or(4, |s| s.parse().unwrap());
    // SAFETY: the context's own local store, which outlives `b`.
    let mut b = unsafe { Bench::over(l.ls()) };
    let (mut ran, mut bad, mut bytes) = (0, 0, 0);
    aphelion_engine::replay::with_spu_float_mode(|| {
        for (i, run) in rec.runs.iter().enumerate() {
            for s in 0..seeds {
                let seed = 1 + s + seeds * i as u64;
                let mut go = |lifted: bool| {
                    let mut regs = b.prepare(rec, run);
                    let p = b.ls_ptr();
                    // SAFETY: the bench's local store, on this thread.
                    let mut mfc = unsafe { ReplayMfc::open(p, run, change(seed)) };
                    if lifted {
                        l.call(job, &mut regs, &mut mfc).unwrap();
                    } else {
                        // SAFETY: as above.
                        rust(&mut unsafe { Ls::from_ptr(p) }, &mut regs, &mut mfc);
                    }
                    // SAFETY: as above.
                    let ls = unsafe { Ls::from_ptr(p) }.snapshot();
                    // Changed runs write outside the recorded ranges.
                    b.forget();
                    (ls, regs, mfc.puts().to_vec())
                };
                let (want, got) = (go(true), go(false));
                ran += 1;
                bytes += want.2.iter().map(|p| p.1.len()).sum::<usize>();
                let dead = job.dead(&run.entry_regs());
                let at = (0..want.0.len()).find(|a| want.0[*a] != got.0[*a] && !dead.contains(a));
                let put = (0..want.2.len().max(got.2.len()))
                    .find(|&k| want.2.get(k) != got.2.get(k))
                    .map(|k| {
                        let show = |p: Option<&(u32, Vec<u8>)>| p.map(|p| (p.0, p.1.len()));
                        (k, show(want.2.get(k)), show(got.2.get(k)))
                    });
                let reg = (0..128).find(|&r| job.kept() >> r & 1 != 0 && want.1[r] != got.1[r]);
                if at.is_some() || put.is_some() || reg.is_some() {
                    bad += 1;
                    if bad <= 8 {
                        eprintln!("run {i} seed {seed}: ls {at:05X?} put {put:X?} r{reg:?}");
                    }
                }
            }
        }
    });
    assert_eq!(bad, 0, "of {ran}");
    assert!(bytes > 0, "{ran} runs wrote nothing");
    eprintln!(
        "{}: {ran} changed runs match, {} bytes written a run",
        job.name(),
        bytes / ran
    );
}

#[test]
fn changed_tie_runs_match_the_lifted_code() {
    compare(Job::Tie, changed_tie);
}

#[test]
fn changed_prerender_runs_match_the_lifted_code() {
    compare(Job::Prerender, changed_prerender);
}

#[test]
fn changed_vertex_runs_match_the_lifted_code() {
    compare(Job::Vtx, changed_vtx);
}

/// A line with two or three lists left, and lists of records with keys from a few or many groups.
fn made_up_lists(seed: u64) -> Change {
    let mut taken = 0;
    Box::new(move |ea, _, d| {
        let mut r = Rng::of(seed, ea);
        match ea {
            0x10_0000 => {
                let lists = 2 + (seed & 1) as u32;
                word(d, 0, lists - taken);
                word(d, 4, taken);
                taken = (taken + 1).min(lists);
            }
            0x20_0000..0x20_1000 => {
                let most = r.pick(&[7, 1000, 1024, 2100, 6965, 6966, 11_143, 20_000]);
                let fewer = 1 + r.next() % most;
                let n = r.pick(&[most, fewer]);
                word(d, 0, 0x100_0000 + 0x10_0000 * (ea >> 4 & 0xF));
                word(d, 4, n);
            }
            0x100_0000.. => {
                let mask = [u32::MAX, 0xFF_00FF, 0x7F_0003, 0x1F][seed as usize & 3];
                for q in d.as_chunks_mut::<16>().0 {
                    let key = r.next() & mask;
                    word(q, 0, key);
                    word(q, 4, r.next());
                }
            }
            _ => {}
        }
    })
}

#[test]
fn made_up_lists_sort_as_in_the_lifted_code() {
    let args = [0x20_0000, 0x30_0000, 0x10_0000];
    if let Some(rec) = made_up(Job::RecordSort, "job_BA8800.bin", &args) {
        compare_runs(&rec, made_up_lists);
    }
}

/// Mesh lists with random meshes, matrices, vertices and indices.
fn made_up_meshes(seed: u64) -> Change {
    Box::new(move |ea, lsa, d| {
        let mut r = Rng::of(seed, ea);
        match lsa {
            0x2_C100 => {
                let room = r.pick(&[0x10_0000, 0x10_0000, 0x3000]);
                let out = 0x50_0000 + 16 * (r.next() & 7);
                let words = [
                    1 + r.next() % 6,
                    0x20_0000,
                    0x30_0000,
                    0x40_0000,
                    out,
                    out + room,
                    0x100_0000,
                    0x1234_0000,
                    0,
                    0,
                    r.pick(&[0, 1, 2, 5, 31, 32]),
                    7,
                ];
                for (i, w) in words.into_iter().enumerate() {
                    word(d, 4 * i, w);
                }
            }
            0x2_8100 => {
                for (i, w) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    *w = (0x3100_0000 | (i as u32 * 0x1000)).to_be_bytes();
                }
            }
            0x2_C180 | 0x2_C280 => {
                // The view's size changes how much is clipped.
                let w = r.pick(&[0.5f32, 4.0, 100.0]);
                for q in d.as_chunks_mut::<4>().0 {
                    *q = (r.next() as i32 as f32 / 1e9).to_be_bytes();
                }
                word(d, 0x3C, (w * 32768.0).to_bits());
                if r.one_in(6) {
                    word(d, 4 * (r.next() % 16) as usize, 3e38f32.to_bits());
                }
                if r.one_in(6) {
                    word(d, 0xC4, 1e-30f32.to_bits());
                }
            }
            0x2_C380..0x2_DC00 => {
                let many = r.pick(&[u32::MAX, 0x11, 0]);
                word(d, 0, r.next() & many);
                word(d, 4, r.next() & many | 1 << (r.next() & 31));
                half(d, 8, r.next() % 50);
                for m in d[12..].as_chunks_mut::<12>().0 {
                    let from = r.next();
                    word(m, 0, (from & 0xF_FFFE) | from & 0x8000_0000);
                    word(m, 4, 0x10_0000 | r.next() & 0xF_FFFC);
                    let (tris, verts) = (r.pick(&[9, 300, 1000]), r.pick(&[5, 200, 1500]));
                    half(m, 8, 3 * (1 + r.next() % tris));
                    half(m, 10, 1 + r.next() % verts);
                }
            }
            0xFE00..0x1_2F00 => {
                for i in d.as_chunks_mut::<2>().0 {
                    *i = (r.next() as u16 & 0x1FF).to_be_bytes();
                }
            }
            _ => d.iter_mut().for_each(|b| *b = r.next() as u8),
        }
    })
}

#[test]
fn made_up_meshes_come_out_as_from_the_lifted_code() {
    if let Some(rec) = made_up(Job::Vtx, "job_AFA200.bin", &[0x10_0000]) {
        compare_runs(&rec, made_up_meshes);
    }
}

/// A context and slopes from calm to wild.
fn made_up_water(seed: u64) -> Change {
    Box::new(move |ea, _, d| {
        let mut r = Rng::of(seed, ea);
        if ea == 0x10_0000 {
            word(d, 0, 0x30_0000);
            word(d, 4, r.pick(&[0.0f32, 1.0, 20.0, -300.0]).to_bits());
            word(d, 8, r.pick(&[0.25f32, 1.0, 9.0, 0.0]).to_bits());
            word(d, 12, r.pick(&[1.33f32, 1.0, 0.5, 0.0]).to_bits());
        } else {
            let most = r.pick(&[0.0f32, 0.01, 0.3, 5.0, 1e18]);
            for q in d.as_chunks_mut::<4>().0 {
                *q = (r.next() as i32 as f32 / 2_147_483_648.0 * most).to_be_bytes();
            }
            if r.one_in(5) {
                let at = 4 * (r.next() & 2047) as usize;
                word(d, at, r.next());
            }
        }
    })
}

#[test]
fn made_up_water_lights_as_in_the_lifted_code() {
    let args = [0x10_0000, 0x20_0000];
    if let Some(rec) = made_up(Job::Caustics, "job_BA7C00.bin", &args) {
        compare_runs(&rec, made_up_water);
    }
}

/// Two meshes of up to 5 patches, with bones near and far.
fn made_up_waves(seed: u64) -> Change {
    Box::new(move |ea, _, d| {
        let mut r = Rng::of(seed, ea);
        let mut s = Rng::of(seed, 0);
        let (patches, bones) = (1 + s.next() % 5, 1 + s.next() % 60);
        let small =
            |r: &mut Rng, most: f32| (r.next() as i32 as f32 / 2_147_483_648.0 * most).to_bits();
        match ea {
            0x10_0000..0x10_0100 => {
                word(d, 0, r.pick(&[6, 7, 0xE, 4]) | r.next() & 0xFF00);
                word(d, 8, r.next() & 0xFFFF_0000 | bones);
                word(d, 12, small(&mut r, 3.0));
                for (i, a) in [
                    0x20_0000, 0x20_8000, 0x21_0000, 0, 0x30_0000, 0x38_0000, 0x40_0000, 0x48_0000,
                ]
                .into_iter()
                .enumerate()
                {
                    word(d, 16 + 4 * i, a);
                }
            }
            0x21_0000 => {
                word(d, 0, 0x22_0000);
                word(d, 4, 0x24_0000);
                word(d, 8, 0x23_0000);
                word(d, 12, r.pick(&[1.0f32, 256.0, 4096.0, 0.1]).to_bits());
                half(d, 20, patches);
                half(d, 22, 1 + r.next() % 40);
            }
            0x22_0000 => {
                for (i, p) in d.as_chunks_mut::<16>().0.iter_mut().enumerate() {
                    word(p, 0, small(&mut r, 2.0));
                    half(p, 4, i as u32 * 40);
                    let n = r.pick(&[0, 1, 13, 200, 512]);
                    half(p, 6, n);
                    let (rows, columns) = (r.pick(&[1, 2, 5, 16]), r.pick(&[1, 4, 8, 32]));
                    half(p, 8, rows << 8 | columns);
                }
            }
            0x23_0000 => {
                for i in d.as_chunks_mut::<2>().0 {
                    *i = ((r.next() % bones) as u16).to_be_bytes();
                }
            }
            0x24_0000..0x25_0000 => {
                for q in d.as_chunks_mut::<16>().0 {
                    for w in 0..4 {
                        word(q, 4 * w, r.next());
                    }
                    half(q, 12, r.next() % 40);
                    half(q, 14, r.next() % 40);
                }
            }
            _ => {
                let most = r.pick(&[1.0, 1.0, 30.0, 1e19]);
                for q in d.as_chunks_mut::<4>().0 {
                    *q = small(&mut r, most).to_be_bytes();
                }
            }
        }
    })
}

#[test]
fn made_up_waves_move_as_in_the_lifted_code() {
    for time in [0.0f32, 1.5, 700.3, -4.0, 1e9] {
        let args = [0x10_0000, 2, time.to_bits(), 0.03f32.to_bits(), 0x50_0000];
        if let Some(rec) = made_up(Job::WavyMesh, "job_B61B00.bin", &args) {
            compare_runs(&rec, made_up_waves);
        }
    }
}
