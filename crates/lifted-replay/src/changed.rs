//! Whole-job kernels against the lifted jobs on changed input. The recordings miss cases (tie
//! render never has a full stream buffer or a group drawn as one entry), so recorded runs get
//! their switches, limits and distances changed, and both versions have to agree on each.

use crate::Lifted;
use aphelion_engine::replay::{
    Bench, Change, Id, Job, Recording, ReplayMfc, Run, regs_bytes, rust_kernel,
};
use perihelion_runtime::spu::ls::{LS_SIZE, Ls};
use std::path::Path;
use std::time::{Duration, Instant};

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
    fn fill(&mut self, d: &mut [u8]) {
        for d in d.as_chunks_mut::<4>().0 {
            *d = self.next().to_be_bytes();
        }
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
    match crate::recorded(job) {
        Some(rec) => compare_runs(&rec, change),
        None => eprintln!("{}: no recording", job.name()),
    }
}

/// One run of `job` from its main function's entry with these arguments, where main memory holds
/// only what `change` puts there: for a job with no recording. None without the job's image.
fn made_up(job: Job, image: &str, args: &[u32]) -> Option<Recording> {
    let spu = crate::lifted_at()?;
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
    Some(Recording {
        id: Id::new(),
        job,
        base,
        runs,
    })
}

/// Past a thing's parts, the original's list of which body each became has what its stack held, and
/// the Rust's has none.
fn forget_what_the_stack_held(want: &mut [(u32, Vec<u8>)], got: &[(u32, Vec<u8>)]) {
    for ((_, want), (_, got)) in want.iter_mut().zip(got) {
        if want.len() == 256 && got.len() == 256 {
            let parts = got.iter().rposition(|&b| b != 0xFF).map_or(0, |i| i + 1);
            want[parts..].fill(0xFF);
        }
    }
}

/// Before it counts itself off, the original effects job adds its notes to a buffer whose length is in
/// the same line (+ 0xC). No program there is in Rust makes notes, so it writes the line as it was,
/// and the Rust doesn't. Takes out that write, only if the last one differs from it by the count.
fn forget_the_empty_notes(want: &mut Vec<(u32, Vec<u8>)>) {
    let [.., (ea, notes), (last, line)] = &want[..] else {
        return;
    };
    let count = |line: &[u8]| line.first_chunk().map(|w| u32::from_be_bytes(*w));
    if ea == last
        && notes.len() == 128
        && line.len() == 128
        && notes[4..] == line[4..]
        && count(notes).map(|n| n.wrapping_sub(1)) == count(line)
    {
        want.remove(want.len() - 2);
    }
}

fn compare_runs(rec: &Recording, change: fn(u64) -> Change) {
    compare_set(rec, |_, _| (), change);
}

/// [`compare_runs`] with what the job finds in its local store changed first.
fn compare_set(rec: &Recording, set: fn(u64, &mut Ls), change: fn(u64) -> Change) {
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
    let (mut ran, mut bad, mut bytes, mut stopped) = (0, 0, 0, 0);
    // How long the Rust and the lifted code took, their transfers' copies included.
    let mut took = [Duration::ZERO; 2];
    aphelion_engine::replay::with_spu_float_mode(|| {
        for (i, run) in rec.runs.iter().enumerate() {
            for s in 0..seeds {
                let seed = 1 + s + seeds * i as u64;
                let mut go = |lifted: bool| {
                    let mut regs = b.prepare(rec, run);
                    let p = b.ls_ptr();
                    // SAFETY: the bench's local store, on this thread.
                    set(seed, &mut unsafe { Ls::from_ptr(p) });
                    // SAFETY: as above.
                    let mut mfc = unsafe { ReplayMfc::open(p, run, change(seed)) };
                    let start = Instant::now();
                    if lifted {
                        if let Err(e) = l.call(job, &mut regs, &mut mfc) {
                            // A guard of the job's own: input the game never gives it.
                            assert!(e.starts_with("stop (0x3fff)"), "run {i} seed {seed}: {e}");
                            b.forget();
                            return None;
                        }
                    } else {
                        // SAFETY: as above.
                        rust(&mut unsafe { Ls::from_ptr(p) }, &mut regs, &mut mfc);
                    }
                    took[usize::from(lifted)] += start.elapsed();
                    // SAFETY: as above.
                    let ls = unsafe { Ls::from_ptr(p) }.snapshot();
                    // Changed runs write outside the recorded ranges.
                    b.forget();
                    Some((ls, regs, mfc.puts().to_vec()))
                };
                let Some(mut want) = go(true) else {
                    stopped += 1;
                    continue;
                };
                let got = go(false).expect("only the lifted code stops");
                if job == Job::Groups {
                    forget_what_the_stack_held(&mut want.2, &got.2);
                } else if job == Job::Effects {
                    forget_the_empty_notes(&mut want.2);
                }
                ran += 1;
                bytes += want.2.iter().map(|p| p.1.len()).sum::<usize>();
                let dead = job.dead(&run.entry_regs());
                let at = (0..want.0.len()).find(|a| want.0[*a] != got.0[*a] && !dead.contains(*a));
                let put = (0..want.2.len().max(got.2.len()))
                    .find(|&k| want.2.get(k) != got.2.get(k))
                    .map(|k| {
                        let show = |p: Option<&(u32, Vec<u8>)>| p.map(|p| (p.0, p.1.len()));
                        // Where the bytes part, for two of one size.
                        let apart = want.2.get(k).zip(got.2.get(k)).map(|(a, b)| {
                            let at = (0..a.1.len().min(b.1.len())).filter(|&i| a.1[i] != b.1[i]);
                            at.take(8).map(|i| (i, a.1[i], b.1[i])).collect::<Vec<_>>()
                        });
                        (k, show(want.2.get(k)), show(got.2.get(k)), apart)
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
    assert!(ran > 9 * stopped, "{stopped} runs stop in the lifted code");
    eprintln!(
        "{}: {ran} changed runs match, {} bytes written a run; {stopped} more stop in the lifted code; {:.1?} a run lifted, {:.1?} in Rust",
        job.name(),
        bytes / ran,
        took[1] / u32::try_from(ran).unwrap(),
        took[0] / u32::try_from(ran).unwrap(),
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

/// Models with parts of every kind, blurred or not, with calm, flat and wild matrices.
fn made_up_models(seed: u64) -> Change {
    Box::new(move |ea, _, d| {
        let mut r = Rng::of(seed, ea);
        let mut s = Rng::of(seed, 0);
        let (parts, matrices) = (s.next() % 9, 1 + s.next() % 300);
        let off = s.pick(&[0, 0, 16, 64, 112]);
        let calm = s.one_in(3);
        let number =
            |r: &mut Rng, most: f32| (r.next() as i32 as f32 / 2_147_483_648.0 * most).to_bits();
        // Four rows, or a quaternion and what's near it.
        let turn = |r: &mut Rng| {
            let mut q = [0; 4].map(|_: i32| r.next() as i32 as f32 / 2_147_483_648.0);
            let long = q.iter().map(|x| x * x).sum::<f32>().sqrt();
            q = q.map(|x| x / long);
            if r.one_in(4) {
                q = r.pick(&[
                    [0.0, 0.0, 0.0, 1.0],
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                ]);
            }
            q
        };
        let matrix = |r: &mut Rng, m: &mut [u8]| {
            let [x, y, z, w] = turn(r);
            let size = r.pick(&[1.0f32, 1.0, 0.3, 20.0]);
            let rows = [
                [
                    1.0 - 2.0 * (y * y + z * z),
                    2.0 * (x * y + z * w),
                    2.0 * (x * z - y * w),
                ],
                [
                    2.0 * (x * y - z * w),
                    1.0 - 2.0 * (x * x + z * z),
                    2.0 * (y * z + x * w),
                ],
                [
                    2.0 * (x * z + y * w),
                    2.0 * (y * z - x * w),
                    1.0 - 2.0 * (x * x + y * y),
                ],
            ];
            for (i, row) in rows.into_iter().enumerate() {
                for (k, v) in row.into_iter().enumerate() {
                    word(m, 16 * i + 4 * k, (v * size).to_bits());
                }
                word(m, 16 * i + 12, 0);
            }
            for k in 0..3 {
                word(m, 48 + 4 * k, number(r, 300.0));
            }
            word(m, 60, 1f32.to_bits());
            if calm {
                return;
            }
            match r.next() % 12 {
                0 => m[..48].fill(0),
                1 => word(m, 4 * (r.next() & 15) as usize, r.next()),
                2 => m[16..32].fill(0),
                3 => word(m, 4 * (r.next() & 15) as usize, 1e18f32.to_bits()),
                _ => {}
            }
        };
        match ea {
            0x10_0000..0x10_0100 => {
                half(d, 0, r.pick(&[0, 1, 2, 3, 3, 3]));
                half(d, 6, matrices);
                for (i, a) in [
                    0x20_0000,
                    0x30_0000 + off,
                    0x40_0000,
                    0x50_0000,
                    0x60_0000 | parts,
                    0x70_0000,
                ]
                .into_iter()
                .enumerate()
                {
                    word(d, 8 + 4 * i, a);
                }
            }
            0x20_0000..0x30_0000 => {
                for w in d.as_chunks_mut::<4>().0 {
                    *w = (r.next() % matrices).to_be_bytes();
                }
                // Each kind's count of joints, wherever the piece starts.
                for k in 0..70 {
                    let at = 592 * k + 589;
                    if let Some(at) = (0x20_0000 + at as u64).checked_sub(u64::from(ea))
                        && let Some(n) = d.get_mut(at as usize)
                    {
                        *n = (r.next() % 20) as u8;
                    }
                }
            }
            0x30_0000..0x60_0000 | 0x70_0000 => {
                for m in d.as_chunks_mut::<64>().0 {
                    matrix(&mut r, m);
                }
            }
            0x60_0000..0x70_0000 => {
                for p in d.as_chunks_mut::<112>().0 {
                    let kind = r.pick(&[0, 1, 4, 5, 5, 6, 6, 7, 7]) << 16;
                    let kept = r.pick(&[0, 1, 1]) << 21;
                    word(p, 0, r.next() & 0xFF90_0000 | kind | kept | (r.next() % 70));
                    for i in 1..12 {
                        word(p, 4 * i, number(&mut r, 50.0));
                    }
                    for i in [0x40, 0x50, 0x60] {
                        for (k, v) in turn(&mut r).into_iter().enumerate() {
                            word(p, i + 4 * k, v.to_bits());
                        }
                    }
                    if !calm && r.one_in(8) {
                        word(p, 4 * (4 + r.next() % 24) as usize, r.next());
                    }
                }
            }
            _ => {}
        }
    })
}

/// [`made_up_models`] whose parts' places are followed by words that are no places' numbers.
fn made_up_words_after_places(seed: u64) -> Change {
    let mut models = made_up_models(seed);
    Box::new(move |ea, lsa, d| {
        models(ea, lsa, d);
        if (0x60_0000..0x70_0000).contains(&ea) {
            let mut r = Rng::of(!seed, ea);
            for p in d.as_chunks_mut::<112>().0 {
                for at in [0x1C, 0x2C, 0x3C] {
                    // The largest float, infinities, NaNs and any bits at all.
                    let any = r.next();
                    let of = [0x7F7F_FFFF, 0x7F80_0000, 0xFF80_0000, 0x7FC0_0000, !0, any];
                    word(p, at, r.pick(&of));
                }
            }
        }
    })
}

#[test]
fn made_up_words_after_places_do_as_in_the_lifted_code() {
    for n in [1, 3] {
        if let Some(rec) = made_up(Job::Joints, "job_B87D00.bin", &[0x10_0000, n]) {
            compare_runs(&rec, made_up_words_after_places);
        }
    }
}

#[test]
fn made_up_parts_move_as_in_the_lifted_code() {
    for n in [1, 2, 3] {
        if let Some(rec) = made_up(Job::Joints, "job_B87D00.bin", &[0x10_0000, n]) {
            compare_runs(&rec, made_up_models);
        }
    }
}

/// A camera somewhere, what it sees, and how thick the dust is.
fn made_up_dust(seed: u64) -> Change {
    Box::new(move |ea, _, d| {
        let mut s = Rng::of(seed, 0);
        let mut number = |most: f32| s.next() as i32 as f32 / 2_147_483_648.0 * most;
        let corner = [0; 3].map(|_: i32| number(300.0));
        let camera = [0; 3].map(|_: i32| number(300.0));
        // Where it looks, and across and up from there.
        let unit = |v: [f32; 3]| {
            let long = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-3);
            v.map(|x| x / long)
        };
        let cross = |a: [f32; 3], b: [f32; 3]| {
            [0, 1, 2].map(|i| {
                let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                a[j] * b[k] - a[k] * b[j]
            })
        };
        let ahead = unit([0; 3].map(|_: i32| number(1.0)));
        let across = unit(cross(ahead, [0.1, 1.0, 0.2]));
        let up = cross(across, ahead);
        let wide = 0.3 + number(0.25).abs() * 3.0;
        let side = |v: [f32; 3], by: f32| unit([0, 1, 2].map(|i| ahead[i] * wide + v[i] * by));
        let deep = 2.0 + number(22.0).abs();
        let mut r = Rng::of(seed, ea);
        match ea {
            0x10_0000 => {
                let thick = r.pick(&[0.0, 0.3, 1.0, 2.5, 8.0, 60.0, 470.0]);
                let thick = thick * (1.0 + number(0.02));
                let then = r.pick(&[thick, thick * 0.9, thick + 0.2, 0.0]);
                let (drift, wind) = (number(2.0), r.pick(&[0.0, 1e-6, 0.4, 3.0]));
                let values = [
                    [corner[0], corner[1], corner[2], 1.0],
                    [0.0; 4],
                    [number(wind), number(wind), number(wind), 5.0],
                    [0.0; 4],
                    [0.0; 4],
                    [0.0; 4],
                    [number(0.1), number(900.0), 0.0, 0.0],
                    [thick, then, drift, drift + number(0.1)],
                    [0.0, 0.0, deep, number(0.2).abs()],
                    [0.0; 4],
                ];
                for (i, v) in values.into_iter().flatten().enumerate() {
                    word(d, 4 * i, v.to_bits());
                }
                for (i, v) in [0x20_0000, 0x30_0000, 0x40_0000].into_iter().enumerate() {
                    word(d, 0x40 + 4 * i, v);
                }
                word(d, 0x50, 0x6000_0000 + 16 * (r.next() % 64));
            }
            0x20_0000 => {
                let sides = [
                    ahead,
                    side(across, 1.0),
                    side(across, -1.0),
                    side(up, 1.0),
                    side(up, -1.0),
                    ahead.map(|x| -x),
                ];
                for (i, n) in sides.into_iter().enumerate() {
                    let w = -(n[0] * camera[0] + n[1] * camera[1] + n[2] * camera[2]);
                    for (k, v) in [n[0], n[1], n[2], w].into_iter().enumerate() {
                        word(d, 16 * i + 4 * k, v.to_bits());
                    }
                }
            }
            0x30_0000 => {
                for (k, v) in camera.into_iter().enumerate() {
                    word(d, 4 * k, v.to_bits());
                }
                word(d, 12, 1f32.to_bits());
            }
            0x40_0000 => {
                for i in 0..32 {
                    let v = r.next() as i32 as f32 / 2_147_483_648.0;
                    word(d, 4 * i, (v * r.pick(&[1.0, 1.0, 40.0])).to_bits());
                }
            }
            _ => {}
        }
    })
}

#[test]
fn made_up_dust_is_as_in_the_lifted_code() {
    if let Some(rec) = made_up(Job::Dust, "job_B5E400.bin", &[0x10_0000]) {
        compare_runs(&rec, made_up_dust);
    }
}

/// What a made-up clip has in it.
#[derive(Debug)]
struct Clip {
    flags: u32,
    frames: u32,
    /// Values that stay, that move by halves, and by bytes.
    counts: [u32; 3],
    listed: bool,
}

impl Clip {
    fn of(seed: u64, model: u32, clip: u32, joints: u32) -> Self {
        let mut r = Rng::of(seed, 0xC11 + model * 64 + clip);
        let written = r.one_in(8);
        Self {
            flags: (r.next() % 8) | if written { 0x80 } else { 0 },
            frames: r.pick(&[1, 2, 9, 40]),
            counts: [0; 3].map(|_: i32| r.next() % (joints + 1)),
            listed: r.one_in(2),
        }
    }
    fn frame_size(&self) -> u32 {
        (2 * self.counts[1]).next_multiple_of(16) + self.counts[2]
    }
}

fn joints_of(seed: u64, model: u32) -> u32 {
    let mut r = Rng::of(seed, 0x101 + model);
    let any = 3 + r.next() % 88;
    r.pick(&[3, 4, 8, 21, any, any])
}

fn made_up_floats(r: &mut Rng, d: &mut [u8], most: f32) {
    for q in d.as_chunks_mut::<4>().0 {
        let v = r.next() as i32 as f32 / 2_147_483_648.0 * most;
        *q = v.to_bits().to_be_bytes();
    }
}

/// A node of a made-up tree and those under it; where it is.
fn made_up_node(r: &mut Rng, t: &mut Vec<u8>, deep: u32, model: u32, clips: &mut u32) -> u32 {
    let joints = u32::from_be_bytes(t[..4].try_into().unwrap());
    let changes = r.pick(&[0, 0, 1, 3]);
    let kind = if deep == 0 {
        r.pick(&[0, 0, 0, 3])
    } else {
        r.pick(&[1, 1, 1, 0])
    };
    let (at, head) = (t.len(), if kind == 1 { 32 } else { 16 });
    t.resize(at + head + 64 * changes, 0);
    half(t, at, kind);
    half(t, at + 2, changes as u32);
    if kind == 0 {
        let time = r.next() as i32 as f32 / 2_147_483_648.0;
        let time = time * r.pick(&[0.01, 1.0, 20.0]);
        word(t, at + 4, time.to_bits());
        word(t, at + 8, 0x500_0000 + (model << 16) + (*clips << 6));
        *clips += 1;
    }
    for i in 0..changes {
        let c = at + head + 64 * i;
        half(t, c, r.pick(&[0, 0, 0, 1, 4]));
        half(t, c + 4, r.next() % joints);
        t[c + 6] = r.pick(&[0, 0, 1, 2]);
        word(t, c + 8, 0x6100_0000 + ((r.next() % 256) << 16));
        made_up_floats(r, &mut t[c + 16..c + 32], 1.0);
        made_up_floats(r, &mut t[c + 32..c + 48], 2.0);
        made_up_floats(r, &mut t[c + 48..c + 64], 30.0);
    }
    if kind == 1 {
        for k in 0..2 {
            let under = made_up_node(r, t, deep - 1, model, clips);
            word(t, at + 4 + 4 * k, under);
        }
        word(t, at + 12, r.pick(&[0, 1, 3]));
        let part = r.next() as f32 / 4_294_967_296.0;
        word(t, at + 16, r.pick(&[0.0, 1.0, part, part]).to_bits());
    }
    at as u32 - 64
}

fn made_up_tree(seed: u64, model: u32) -> Vec<u8> {
    let mut r = Rng::of(seed, 0x7EE + model);
    let mut t = vec![0; 64];
    word(&mut t, 0, joints_of(seed, model));
    half(&mut t, 4, r.next() & 1);
    let deep = r.next() % 4;
    let root = made_up_node(&mut r, &mut t, deep, model, &mut 0);
    word(&mut t, 12, root);
    t
}

/// Skeletons of a few to 90 joints, each with a tree of clips and blends.
fn made_up_skeletons(seed: u64) -> Change {
    Box::new(move |ea, _, d| {
        let model = ea >> 16 & 0xF;
        let joints = joints_of(seed, model);
        let mut r = Rng::of(seed, ea);
        match ea >> 20 {
            0x10 => {
                let model = ea >> 5 & 0xF;
                let tree = made_up_tree(seed, model).len() as u32;
                let words = [
                    0x6000_0000 + (model << 16),
                    0x200_0000 + (model << 16),
                    0x300_0000 + (model << 16),
                    tree << 16,
                    r.next() << 1,
                    0,
                ];
                for (i, w) in words.into_iter().enumerate() {
                    word(d, 4 * i, w);
                }
            }
            0x20 => {
                half(d, 0, joints);
                word(d, 4, 0x400_0000 + (model << 16));
                d[16] = r.pick(&[0, 1, 2, 5]);
                d[17] = 0;
                d[18] = r.pick(&[0, 3, 6, 11]);
                word(d, 20, 0x410_0000 + (model << 16));
                word(d, 24, r.pick(&[0, 0x420_0000 + (model << 16)]));
            }
            0x30 => {
                let tree = made_up_tree(seed, model);
                let from = (ea & 0xFFFF) as usize;
                let n = d.len();
                d.copy_from_slice(&tree[from..from + n]);
            }
            0x40 => {
                for (i, d) in d.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                    half(d, 0, r.next() & 3);
                    half(d, 2, if i == 0 { 0 } else { r.next() % i as u32 });
                }
            }
            0x42 => {
                r.fill(d);
                made_up_floats(&mut r, &mut d[..16], 3.0);
            }
            0x50 => {
                let clip = Clip::of(seed, model, ea >> 6 & 0x3FF, joints);
                let own = (model << 16) + ((ea >> 6 & 7) << 13);
                let packed = clip.flags & 0x80 != 0;
                half(d, 2, clip.flags);
                half(d, 6, clip.frames);
                word(d, 12, if clip.listed { 0x900_0000 + own } else { 0 });
                word(d, 24, r.pick(&[30f32, 60.0, 1.0]).to_bits());
                word(d, 32, 0x700_0000 + own);
                word(d, 36, if packed { 0x800_0000 } else { 0xA00_0000 } + own);
                let [a, b, c] = clip.counts.map(|n| (2 * n).next_multiple_of(16));
                let fixed = (8 * joints).next_multiple_of(16) + 2 * a + b + 2 * c + joints;
                half(d, 48, fixed.next_multiple_of(16));
                let size = if packed {
                    64 * joints
                } else {
                    clip.frame_size()
                };
                half(d, 50, size.next_multiple_of(16));
                for (i, n) in clip.counts.into_iter().enumerate() {
                    half(d, 52 + 2 * i, n);
                }
            }
            0x70 => {
                let clip = Clip::of(seed, model, ea >> 13 & 7, joints);
                r.fill(d);
                let [a, b, c] = clip.counts.map(|n| (2 * n).next_multiple_of(16) as usize);
                let at = (8 * joints).next_multiple_of(16) as usize + a;
                for i in (at..at + a + b + c).step_by(2) {
                    let place = r.next() % joints * 64 + r.next() % 3 * 16 + r.next() % 4 * 4 + 2;
                    half(d, i, place);
                }
            }
            0x80 => made_up_floats(&mut r, d, 1.5),
            0x90 => {
                let clip = Clip::of(seed, model, ea >> 13 & 7, joints);
                for d in d.as_chunks_mut::<2>().0 {
                    half(d, 0, r.next() % clip.frames);
                }
            }
            _ => r.fill(d),
        }
    })
}

#[test]
fn made_up_skeletons_move_as_in_the_lifted_code() {
    if let Some(mut rec) = made_up(Job::Skeleton, "job_BB3980.bin", &[0, 0x100_0000, 3]) {
        // There is memory after the job's image: the job system says so.
        word(&mut rec.base[..], 0x50, 1);
        // And where it may not read and write, here far from all of it.
        for at in (0x3_FEA0..0x3_FEB0).step_by(4) {
            word(&mut rec.base[..], at, 0x7F00_0000);
        }
        compare_runs(&rec, made_up_skeletons);
    }
}

/// How a made-up loose part is built, the same wherever it's asked for: bones, points, points that
/// move with the forces, points that are simulated, links.
struct Loose {
    bones: u32,
    count: u32,
    following: u32,
    moving: u32,
    links: u32,
}

impl Loose {
    fn of(seed: u64, part: u32) -> Self {
        let mut r = Rng::of(seed, 0xC107 + part);
        let moving = 1 + r.next() % r.pick(&[3, 12, 30]);
        let following = moving + r.next() % 2;
        let count = following + 1 + r.next() % 3;
        Self {
            bones: count + r.next() % 4,
            count,
            following,
            moving,
            links: moving + r.next() % 6,
        }
    }
}

fn made_up_unit(r: &mut Rng, d: &mut [u8], n: usize) {
    let v: Vec<f32> = (0..n).map(|_| r.next() as i32 as f32 / 2.2e9).collect();
    let long = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
    for (i, x) in v.iter().enumerate() {
        word(d, 4 * i, (x / long).to_bits());
    }
}

fn made_up_part(r: &mut Rng, of: f32) -> f32 {
    r.next() as f32 / 4_294_967_296.0 * of
}

/// How a loose part is built: its groups, links, bones, balls and capsules.
fn made_up_form(seed: u64, part: u32) -> Vec<u8> {
    let l = Loose::of(seed, part);
    let mut r = Rng::of(seed, 0xF04 + part);
    let (balls, capsules) = (r.next() % 4, r.next() % 4);
    let groups = [r.next() % 4, r.next() % 4];
    let mut t = vec![0u8; 48];
    let room = |t: &mut Vec<u8>, n: u32| {
        let at = t.len();
        t.resize((at + n as usize).next_multiple_of(16), 0);
        at
    };
    let at = room(&mut t, 4 * (groups[0] + groups[1]) + 4);
    word(&mut t, 0, at as u32);
    for g in 0..(groups[0] + groups[1]) as usize {
        let from = r.next() % l.links;
        half(&mut t, at + 4 * g, from);
        half(&mut t, at + 4 * g + 2, r.next() % (l.links - from + 1));
    }
    let at = room(&mut t, 96 * l.links);
    word(&mut t, 4, at as u32);
    for i in 0..l.links {
        let at = at + 96 * i as usize;
        r.fill(&mut t[at..at + 96]);
        let second = if i < l.moving { i } else { r.next() % l.moving };
        let first = (second + 1 + r.next() % (l.count - 1)) % l.count;
        t[at] = first as u8;
        t[at + 1] = second as u8;
        t[at + 3] = r.next() as u8 & 3;
        let swing = made_up_part(&mut r, 1.6);
        word(&mut t, at + 4, r.pick(&[swing, 0.0, 0.2, 3.2]).to_bits());
        word(&mut t, at + 8, made_up_part(&mut r, 40.0).to_bits());
        word(&mut t, at + 12, made_up_part(&mut r, 1.0).to_bits());
        made_up_unit(&mut r, &mut t[at + 16..at + 28], 3);
        word(
            &mut t,
            at + 28,
            (0.05 + made_up_part(&mut r, 0.4)).to_bits(),
        );
        made_up_unit(&mut r, &mut t[at + 48..at + 64], 4);
    }
    let at = room(&mut t, 2 * l.bones);
    word(&mut t, 8, at as u32);
    for i in 0..l.bones as usize {
        half(&mut t, at + 2 * i, r.next() % 60);
    }
    let at = room(&mut t, 16 * balls + 32 * capsules + 16);
    word(&mut t, 32, at as u32);
    for i in 0..(balls + 2 * capsules) as usize {
        made_up_floats(&mut r, &mut t[at + 16 * i..at + 16 * i + 12], 1.0);
        word(
            &mut t,
            at + 16 * i + 12,
            made_up_part(&mut r, 1.0).to_bits(),
        );
    }
    let at = room(&mut t, balls + 2 * capsules + 1);
    word(&mut t, 36, at as u32);
    for i in 0..(balls + 2 * capsules) as usize {
        t[at + i] = (r.next() % l.bones) as u8;
    }
    let near: Vec<[u32; 2]> = (0..l.moving)
        .map(|_| [balls, capsules].map(|n| r.next() % (n + 1)))
        .collect();
    let at = room(&mut t, 2 * near.iter().flatten().sum::<u32>() + 2);
    let counts = room(&mut t, 4 * l.moving);
    word(&mut t, 40, at as u32);
    word(&mut t, 44, counts as u32);
    let mut next = 0;
    for (i, [a, b]) in near.into_iter().enumerate() {
        half(&mut t, counts + 4 * i, 2 * next as u32);
        t[counts + 4 * i + 2] = a as u8;
        t[counts + 4 * i + 3] = b as u8;
        for k in 0..a + b {
            let of = if k < a { balls } else { capsules };
            half(&mut t, at + 2 * next, r.next() % of);
            next += 1;
        }
    }
    t[20] = groups[0] as u8;
    t[21] = groups[1] as u8;
    t[23] = l.moving as u8;
    t[24] = l.bones as u8;
    t[25] = balls as u8;
    t[26] = capsules as u8;
    half(&mut t, 28, r.next() % (l.links + 1));
    t
}

/// A character's matrix: a turn, sometimes stretched, and a place.
fn made_up_matrix(r: &mut Rng, d: &mut [u8], far: f32) {
    let mut q = [0u8; 16];
    made_up_unit(r, &mut q, 4);
    let [x, y, z, w] = [0, 4, 8, 12].map(|k| f32::from_be_bytes(q[k..k + 4].try_into().unwrap()));
    let size = if r.one_in(4) {
        1.0 + made_up_part(r, 1.0)
    } else {
        1.0
    };
    let rows = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y + z * w),
            2.0 * (x * z - y * w),
        ],
        [
            2.0 * (x * y - z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z + x * w),
        ],
        [
            2.0 * (x * z + y * w),
            2.0 * (y * z - x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    for (i, row) in rows.iter().enumerate() {
        for (k, v) in row.iter().enumerate() {
            word(d, 16 * i + 4 * k, (v * size).to_bits());
        }
        word(d, 16 * i + 12, 0);
    }
    made_up_floats(r, &mut d[48..60], far);
    word(d, 60, 1f32.to_bits());
}

/// Characters with loose parts, a few at a time.
fn made_up_cloth(seed: u64) -> Change {
    Box::new(move |ea, _, d| {
        let part = ea >> 16 & 0xF;
        let l = Loose::of(seed, part);
        let mut r = Rng::of(seed, ea);
        match ea >> 20 {
            0x10 => {
                r.fill(d);
                word(d, 12, 0x200_0000);
                word(d, 32, 0x300_0000);
                word(d, 40, r.pick(&[1.0f32 / 60.0, 1.0 / 30.0, 0.0]).to_bits());
            }
            0x20 => {
                let part = ea % 0x1_0000 / 48 % 16;
                let l = Loose::of(seed, part);
                r.fill(d);
                word(d, 0, 0x400_0000 + (part << 16));
                word(d, 4, 0x500_0000 + (part << 16));
                half(d, 12, made_up_form(seed, part).len() as u32);
                d[14] = l.following as u8;
                d[15] = l.count as u8;
                word(d, 16, 0x410_0000 + (part << 16));
                word(d, 20, r.pick(&[1f32, 0.5, 2.3]).to_bits());
                word(d, 24, 0x600_0000 + (part << 16));
                let pull = made_up_part(&mut r, 1.0);
                word(d, 28, r.pick(&[0.0, 1.0, pull, pull]).to_bits());
                made_up_floats(&mut r, &mut d[32..44], 20.0);
                word(d, 44, made_up_part(&mut r, 0.6).to_bits());
            }
            0x30 => {
                d.fill(0);
                for _ in 0..=r.next() % 3 {
                    // The first 16 of the parts, their bits last to first in each 64.
                    let i = 48 + r.next() % 16;
                    d[i as usize / 8] |= 0x80 >> (i % 8);
                }
            }
            0x40 => made_up_matrix(&mut r, d, 1.0),
            0x41 => made_up_matrix(&mut r, d, 200.0),
            0x50 => {
                let form = made_up_form(seed, part);
                let from = (ea & 0xFFFF) as usize;
                let n = d.len();
                d.copy_from_slice(&form[from..from + n]);
            }
            0x60 => {
                let mut near = [0u8; 16];
                made_up_floats(&mut Rng::of(seed, 0x700 + part), &mut near[..12], 200.0);
                let near =
                    [0, 4, 8].map(|k| f32::from_be_bytes(near[k..k + 4].try_into().unwrap()));
                for d in d.as_chunks_mut::<112>().0.iter_mut().take(l.count as usize) {
                    made_up_floats(&mut r, d, 2.0);
                    for at in [0, 32] {
                        for (k, x) in near.iter().enumerate() {
                            let y = f32::from_be_bytes(d[k * 4..k * 4 + 4].try_into().unwrap());
                            let y = if at == 0 {
                                x + y
                            } else {
                                y + made_up_part(&mut r, 0.1)
                            };
                            word(d, at + 4 * k, y.to_bits());
                        }
                    }
                    made_up_unit(&mut r, &mut d[16..32], 4);
                }
            }
            _ => r.fill(d),
        }
    })
}

#[test]
fn made_up_cloth_moves_as_in_the_lifted_code() {
    if let Some(mut rec) = made_up(Job::Cloth, "job_B55980.bin", &[0x100_0000]) {
        word(&mut rec.base[..], 0x50, 1);
        for at in (0x3_FEA0..0x3_FEB0).step_by(4) {
            word(&mut rec.base[..], at, 0x7F00_0000);
        }
        compare_runs(&rec, made_up_cloth);
    }
}

/// Vertices a mesh of the made-up models has, the same wherever it's asked for.
fn made_up_count(seed: u64, mesh: u32) -> u32 {
    let mut r = Rng::of(seed, 0x5EA + mesh);
    1 + r.next() % r.pick(&[4, 40, 300, 700])
}

/// Bit 7 of a mesh's flags: whether a vertex has 28 bytes, not 20.
fn made_up_wide(seed: u64, mesh: u32) -> u32 {
    Rng::of(seed, 0x51DE + mesh).pick(&[0, 0x80])
}

/// The meshes each of a made-up model's shapes moves: how many shapes, then the list the job reads.
fn made_up_shape_list(seed: u64, model: u32) -> (u32, Vec<u8>) {
    let mut r = Rng::of(seed, 0x115 + model);
    let shapes = 1 + r.next() % 6;
    // A header each, then their meshes.
    let mut t = vec![0; 16 * shapes as usize];
    for shape in 0..shapes as usize {
        let meshes = r.next() % 4;
        let at = t.len();
        t.resize(at + 16 * meshes as usize, 0);
        word(&mut t, 16 * shape, meshes);
        // From the list's start.
        word(&mut t, 16 * shape + 4, at as u32);
        let first = r.next() % 6;
        for k in 0..meshes {
            let name = (first + k) % 6;
            let mesh = 8 * model + name;
            let at = at + 16 * k as usize;
            half(&mut t, at, made_up_wide(seed, mesh));
            half(&mut t, at + 2, name);
            half(&mut t, at + 4, made_up_count(seed, mesh));
            word(&mut t, at + 8, 0x3000_0000 + (mesh << 16));
            word(&mut t, at + 12, 0x4000_0000 + (mesh << 16));
        }
    }
    (shapes, t)
}

/// Models with moving textures, and models with shapes.
fn made_up_shapes(seed: u64) -> Change {
    Box::new(move |ea, _, d| {
        let mut r = Rng::of(seed, ea);
        let model = ea >> 16 & 0xF;
        match ea >> 24 {
            0x01 => {
                r.fill(d);
                let model = (ea / 80) & 0xF;
                let kind = r.pick(&[1, 1, 1, 0, 3]);
                half(d, 0, kind | (r.next() & 3) << 12);
                let most = r.pick(&[10, 600, 1500]);
                half(d, 2, r.next() % most);
                word(d, 8, 0x6000_0000 + (model << 20));
                word(d, 12, 0x7000_0000 + (model << 20));
                made_up_floats(&mut r, &mut d[0x30..0x50], 2.0);
            }
            0x02 => {
                r.fill(d);
                let model = ea >> 5 & 0xF;
                let to = model << 16;
                word(d, 0, r.next() & 4);
                word(d, 4, 0x300_0000 + to);
                word(d, 8, 0x400_0000 + to);
                word(d, 12, 0x500_0000 + to);
                word(d, 16, 64 + 16 * 11);
                word(d, 20, made_up_shape_list(seed, model).1.len() as u32);
            }
            0x03 => {
                // Chunks to step over, then the animation's.
                r.fill(d);
                word(d, 8, d.len() as u32);
                let mut at = 64;
                for _ in 0..r.next() % 3 {
                    let kind = r.next() % 5;
                    half(d, at, kind);
                    half(d, at + 14, 0);
                    at += [16, 32, 64, 16, 64][kind as usize];
                    if at >= 64 + 16 * 10 {
                        break;
                    }
                }
                half(d, at.min(64 + 160), 0);
                let at = at.min(64 + 160);
                half(d, at + 14, 1);
                word(d, at + 4, (made_up_part(&mut r, 9.0) - 1.0).to_bits());
                word(d, at + 8, 0x800_0000 + (model << 16));
            }
            0x04 => {
                let t = made_up_shape_list(seed, model).1;
                let n = d.len();
                d.copy_from_slice(&t[..n]);
            }
            0x05 => {
                // One shape: its header's place in the list.
                word(d, 0, ea >> 4 & 0xFF);
                word(d, 4, 0x2000_0000 + (model << 24) + ((ea >> 4 & 0xFF) << 18));
                word(d, 8, made_up_part(&mut r, 0.2).to_bits());
                word(d, 12, r.pick(&[0, 4]));
            }
            0x08 => {
                r.fill(d);
                half(d, 2, r.pick(&[0, 0x10, 0x20]) | (r.next() & 1));
                half(d, 6, 1 + r.next() % 12);
                word(d, 24, r.pick(&[1f32, 2.5]).to_bits());
                word(d, 40, 0x900_0000 + (model << 16));
            }
            0x09 => {
                // Frames: names among the model's shapes, some with no part.
                let shapes = made_up_shape_list(seed, model).0;
                let some = !Rng::of(seed, 0x2E0 + model).one_in(5);
                for x in d.as_chunks_mut::<16>().0 {
                    for x in x {
                        *x = (r.next() % shapes) as u8;
                    }
                }
                // Which bytes are names depends on the frame's size, so all of them are.
                if !some {
                    d.fill(0);
                }
            }
            0x40..=0x4F if d.len() >= 16 => r.fill(d),
            _ => r.fill(d),
        }
    })
}

#[test]
fn made_up_shapes_blend_as_in_the_lifted_code() {
    let args = [2, 0x100_0000, 0x5000_0000, 2, 0x200_0000, 0x5000_0010];
    if let Some(mut rec) = made_up(Job::Shapes, "job_BAEB80.bin", &args) {
        word(&mut rec.base[..], 0x50, 1);
        for at in (0x3_FEA0..0x3_FEB0).step_by(4) {
            word(&mut rec.base[..], at, 0x7F00_0000);
        }
        compare_runs(&rec, made_up_shapes);
    }
}

/// A program of the effects job's, from the lifted build.
fn program(name: &str) -> Vec<u8> {
    let spu = std::env::var_os("APH_LIFTED_SPU").unwrap();
    let at = Path::new(&spu).with_file_name("spu_jobs").join(name);
    std::fs::read(at).unwrap()
}

/// Swarms of creatures (0x90_0000), the creatures (0xA0_0000), a ground of 16 squares (0xB0_0000 its
/// corners, 0xB8_0000 its faces) and the bodies in it (0xC0_0000).
fn made_up_swarm(r: &mut Rng, ea: u32, d: &mut [u8]) {
    let float = |d: &mut [u8], at: usize, v: f32| word(d, at, v.to_bits());
    match ea >> 19 {
        0x12 => {
            for (i, d) in (0..).zip(d.as_chunks_mut::<3744>().0) {
                made_up_floats(r, d, 2.0);
                // Edges, ramps and mounds, with boxes that are often big.
                for (at, size, boxes) in [(0, 160, 8), (0x280, 96, 12), (0xCC0, 64, 1)] {
                    for k in 0..boxes {
                        let d = &mut d[at + size * k..][..size];
                        for row in 0..size / 64 * 4 {
                            made_up_floats(r, &mut d[16 * row..][..16], 0.6);
                            if row % 4 == 3 {
                                made_up_floats(r, &mut d[16 * row..][..16], 8.0);
                            }
                        }
                        if size == 160 {
                            made_up_floats(r, &mut d[0x80..0x8C], 8.0);
                            float(d, 0x8C, 1.0 + made_up_part(r, 9.0));
                            made_up_unit(r, &mut d[0x90..0xA0], 3);
                        } else if size == 96 {
                            made_up_unit(r, &mut d[0x40..0x50], 3);
                            float(d, 0x54, 1.0 + made_up_part(r, 9.0));
                        }
                    }
                }
                made_up_floats(r, &mut d[0x880..0x980], 9.0);
                let some = |r: &mut Rng, most: u32| if r.one_in(3) { 0 } else { r.next() % most };
                for part in 0..4 {
                    word(
                        d,
                        0xD60 + 4 * part,
                        0xA0_0000 + (ea & 0xF_0000) + (i << 15) + ((part as u32) << 13),
                    );
                }
                float(d, 0xD90, r.pick(&[1.0 / 60.0, 1.0 / 30.0, 0.0]));
                word(d, 0xD94, u32::from(r.one_in(3)));
                for (at, most) in [
                    (0xD98, 9.0),
                    (0xD9C, 3.0),
                    (0xDA0, 90.0),
                    (0xDA4, 3.0),
                    (0xDA8, 1.0),
                    (0xDAC, 1.0),
                ] {
                    float(d, at, made_up_part(r, most));
                }
                let ground = i == 0 || r.one_in(2);
                let mut all = Rng::of(u64::from(ea), 1);
                word(
                    d,
                    0xDB0,
                    if all.one_in(6) {
                        0
                    } else {
                        1 + all.next() % 16
                    },
                );
                word(d, 0xDB4, 0xB8_0000);
                word(d, 0xDB8, 64);
                word(d, 0xDBC, 0xB0_0000);
                for (at, most) in [
                    (0xDC0, 90.0),
                    (0xDC4, 2.0),
                    (0xDD4, 3.0),
                    (0xDD8, 200.0),
                    (0xDE0, 3.0),
                    (0xDE4, 9.0),
                    (0xDE8, 30.0),
                    (0xDEC, 4.0),
                    (0xDF8, 5.0),
                    (0xDFC, 3.0),
                    (0xE08, 2.0),
                    (0xE0C, 2.0),
                ] {
                    float(d, at, made_up_part(r, most));
                }
                word(d, 0xDC8, u32::from(r.one_in(3)));
                // The swarms share the room of the first one's ground, so they have as much.
                word(d, 0xDCC, r.next() % 6);
                float(d, 0xDD0, -made_up_part(r, 9.0));
                let edges = some(r, 5);
                word(d, 0xDF4, edges);
                word(d, 0xE00, u32::from(ground));
                let mounds = some(r, 12);
                word(d, 0xE04, mounds);
                let ramps = some(r, 7);
                word(d, 0xE14, ramps);
                for body in 0..8 {
                    word(d, 0xE20 + 4 * body, 0xC0_0000 + 80 * body as u32);
                }
            }
        }
        0x14 | 0x15 => {
            for d in d.as_chunks_mut::<176>().0 {
                made_up_floats(r, d, 9.0);
                made_up_floats(r, &mut d[..16], 3.0);
                if r.one_in(12) {
                    d[..16].fill(0);
                }
                float(d, 0x44, made_up_part(r, 1.5) - 0.7);
                float(d, 0x4C, 1.0);
                float(d, 0x84, r.pick(&[0.0, 0.01, 0.034, 1.5]));
                half(d, 0x8E, r.pick(&[0, 1, 2, 3, 3, 3, 3, 4, 5, 5, 6, 7, 8, 9]));
                let height = made_up_part(r, 2.0);
                float(d, 0x94, r.pick(&[height, height, 0.0, -1.0]));
                for at in [0x9C, 0xA0, 0xA4, 0xA8] {
                    float(d, at, made_up_part(r, 5.0));
                }
            }
        }
        0x16 => {
            for (i, d) in (ea as usize % 0x1_0000 / 48..).zip(d.as_chunks_mut::<48>().0) {
                let (face, corner) = (i / 4, i % 4);
                let round = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];
                let [x, z] = round[corner];
                let way = [[0.0, 1.0], [1.0, 0.0], [0.0, -1.0], [-1.0, 0.0]][corner];
                let place = [
                    (face % 4) as f32 + x,
                    made_up_part(r, 0.02),
                    (face / 4) as f32 + z,
                ];
                for (k, v) in place.into_iter().enumerate() {
                    float(d, 4 * k, if k == 1 { v } else { v * 4.0 - 8.0 });
                }
                for (k, v) in [way[0], 0.0, way[1], 4.0, way[1], 0.0, -way[0]]
                    .into_iter()
                    .enumerate()
                {
                    float(d, 16 + 4 * k, v);
                }
                float(d, 0x2C, r.pick(&[0.0, 1.0]));
            }
        }
        0x17 => {
            for d in d.as_chunks_mut::<32>().0 {
                r.fill(d);
                made_up_floats(r, &mut d[..16], 0.05);
                float(d, 4, 1.0);
                word(d, 16, 4);
            }
        }
        _ => {
            for d in d.as_chunks_mut::<80>().0 {
                made_up_floats(r, d, 8.0);
                made_up_unit(r, &mut d[0x20..0x30], 3);
                float(d, 0x30, made_up_part(r, 1.0));
                float(d, 0x34, 1.0 + made_up_part(r, 5.0));
                half(d, 0x48, r.next() % 4);
                half(d, 0x4A, r.next() % 4);
            }
        }
    }
}

/// Lists of things (0xD0_0000) and of which to do (0xD8_0000), the things (0xE0_0000), their paths
/// (0xE8_0000) and the paths' points (0xF0_0000).
fn made_up_path(r: &mut Rng, seed: u64, ea: u32, d: &mut [u8]) {
    let float = |d: &mut [u8], at: usize, v: f32| word(d, at, v.to_bits());
    // How many points path `i` has, and the points.
    let path = |i: u32| {
        let mut r = Rng::of(seed, 0xF0_0000 + i);
        let most = r.pick(&[2, 3, 6, 30]);
        let n = if i > 3 && r.one_in(2) {
            1
        } else {
            2 + r.next() % most
        };
        let long = r.pick(&[0.2, 4.0, 9.0]);
        let mut far = 0.0f32;
        let mut at = [0.0f32; 3];
        let points: Vec<[f32; 4]> = (0..n)
            .map(|k| {
                if k == 1 || k > 1 && !r.one_in(9) {
                    let step = [0; 3].map(|_: i32| made_up_part(&mut r, 2.0 * long) - long);
                    far += step.iter().map(|x| x * x).sum::<f32>().sqrt();
                    at = std::array::from_fn(|i| at[i] + step[i]);
                }
                [at[0], at[1], at[2], far]
            })
            .collect();
        points
    };
    match ea >> 19 {
        0x1A => {
            for d in d.as_chunks_mut::<4>().0 {
                // Those of a closed path in the first half.
                let most = if ea & 0x800 == 0 { 64 } else { 32 };
                word(d, 0, 0xE0_0000 + 256 * (r.next() % most));
            }
        }
        0x1B => {
            for d in d.as_chunks_mut::<2>().0 {
                half(d, 0, r.next() % 8);
            }
        }
        0x1C => {
            r.fill(d);
            made_up_floats(r, &mut d[0x10..], 3.0);
            // On a closed path without a length, the program goes on for ever.
            let i = r.next() % if ea & 0x2000 == 0 { 4 } else { 6 };
            let points = path(i);
            word(d, 4, if r.one_in(12) { 0 } else { 0xE8_0000 + 16 * i });
            word(d, 8, 0xF0_0000 + (i << 12));
            let flags = r.next();
            word(d, 12, if r.one_in(12) { flags } else { flags | 2 });
            for (at, most) in [
                (0x10, 1.0),
                (0x14, 2.0),
                (0x18, 5.0),
                (0x1C, 2.0),
                (0x20, 6.0),
                (0x24, 9.0),
                (0x28, 9.0),
                (0x2C, 30.0),
                (0x70, 9.0),
            ] {
                let any = made_up_part(r, most);
                float(d, at, r.pick(&[any, any, any, any, any, 0.0]));
            }
            made_up_unit(r, &mut d[0x50..0x60], 3);
            let n = points.len() as f32;
            let speed = made_up_part(r, 40.0) - 20.0;
            float(d, 0x74, r.pick(&[speed, speed, speed.abs(), 0.0]));
            let at = made_up_part(r, n - 0.01);
            float(d, 0x78, r.pick(&[at, at, at, at.floor(), 0.0]));
            let stop = made_up_part(r, n - 0.01);
            float(d, 0x7C, r.pick(&[stop, stop, at, -1.0, -1.0]));
            let lean = made_up_part(r, 2.0) - 1.0;
            float(d, 0x80, r.pick(&[lean, lean, 0.0]));
            let leans = made_up_part(r, 8.0) - 4.0;
            float(d, 0x84, r.pick(&[leans, leans, 0.0]));
        }
        0x1D => {
            r.fill(d);
            let points = path(ea >> 4 & 15);
            half(d, 4, points.len() as u32);
            float(d, 8, points.last().unwrap()[3]);
        }
        _ => {
            for (d, p) in d
                .as_chunks_mut::<16>()
                .0
                .iter_mut()
                .zip(path(ea >> 12 & 15))
            {
                for (k, v) in p.into_iter().enumerate() {
                    float(d, 4 * k, v);
                }
            }
        }
    }
}

/// Calls to the program that draws rings and domes, to the creatures' and to those of things on a
/// path, with what they go through.
fn made_up_effects(seed: u64) -> Change {
    let programs = ["sub_BF2200_10680.bin", "sub_DD3100_05660.bin"].map(program);
    let more = [
        "sub_BEB600_10680.bin",
        "sub_BE3880_10680.bin",
        "sub_BE7280_10680.bin",
    ]
    .map(program);
    Box::new(move |ea, _, d| {
        let mut r = Rng::of(seed, ea);
        match ea >> 20 {
            1 => {
                r.fill(d);
                for (i, d) in (0..).zip(d.as_chunks_mut::<64>().0) {
                    word(d, 0, 0x20_0000 + (i << 12));
                    word(d, 4, 0x40_0000);
                    half(d, 8, programs[0].len() as u32 / 4);
                    half(d, 14, r.next() % 5);
                    word(d, 16, 0x30_0000 + (r.next() % 2) * 256);
                    half(d, 0x24, r.next() & !6);
                    word(d, 0x28, r.next() & 1);
                    word(d, 0x2C, 0x50);
                    half(d, 0x34, r.next() % 4);
                    if r.one_in(3) {
                        word(d, 0, 0x90_0000 + (i << 16));
                        word(d, 4, 0x41_0000);
                        half(d, 8, more[0].len() as u32 / 4);
                        half(d, 14, r.next() % 3);
                        word(d, 16, 0x31_0000 + (r.next() % 2) * 256);
                        word(d, 0x2C, 0x70);
                    } else if r.one_in(2) {
                        let kind = 1 + r.next() % 2;
                        word(d, 0, 0xCF_F800 + (i << 12) + (kind << 11));
                        word(d, 4, 0x41_0000 + (kind << 16));
                        half(d, 8, more[kind as usize].len() as u32 / 4);
                        word(d, 16, 0x32_0000 + (r.next() % 2) * 256);
                        word(d, 0x1C, 0xD8_0000 + (i << 8) + 2 * (r.next() % 8));
                        half(d, 0x24, r.next() | 6);
                        half(d, 0x26, 8);
                        // Else the program isn't told of the second list.
                        word(d, 0x28, 0);
                        word(d, 0x2C, 20);
                        half(d, 0x32, 16 * (r.next() % 3));
                    }
                }
            }
            2 => {
                r.fill(d);
                let [rows, columns] = [0; 2].map(|_: i32| {
                    let any = r.next() % 24;
                    1 + r.pick(&[0, 1, 2, 3, any, any, any, 40])
                });
                made_up_floats(&mut r, &mut d[0x18..0x30], 3.0);
                made_up_floats(&mut r, &mut d[0x30..0x70], 20.0);
                word(d, 0x10, rows);
                word(d, 0x14, columns);
                if r.one_in(2) {
                    d[0x70..0x78].fill(0xFF);
                    d[0x90..0x98].fill(0xFF);
                }
                // With no quad at all, the program's sort leaves its buffers.
                d[0x77] |= 1;
                d[0x97] |= 1;
                made_up_floats(&mut r, &mut d[0x80..0x88], 2.0);
                for at in [0x88, 0x8C] {
                    let any = made_up_part(&mut r, 1.5);
                    word(d, at, r.pick(&[1.0, any, any]).to_bits());
                }
            }
            3 if ea & 0x1_0000 != 0 => {
                for i in 0..d.len() / 4 {
                    word(d, 4 * i, made_up_part(&mut r, 5.0).to_bits());
                }
            }
            3 if ea & 0x2_0000 != 0 => {
                word(d, 0, r.pick(&[1.0f32 / 60.0, 1.0 / 30.0, 0.0]).to_bits());
                for at in [4, 8, 12, 16] {
                    let any = made_up_part(&mut r, 3.0);
                    word(d, at, r.pick(&[any, any, any, any, 0.0]).to_bits());
                }
            }
            9..=12 => made_up_swarm(&mut r, ea, d),
            13..=15 => made_up_path(&mut r, seed, ea, d),
            3 => {
                made_up_floats(&mut r, d, 30.0);
                made_up_unit(&mut r, &mut d[0x30..0x40], 3);
                word(d, 0, 0x50_0000 + 16 * (seed as u32 % 8));
            }
            4 => {
                let whole = (ea >> 16 & 15)
                    .checked_sub(1)
                    .map_or(&programs[0], |i| &more[i as usize]);
                let left = &whole[(ea & 0xFFFF) as usize..];
                let n = d.len().min(left.len());
                d[..n].copy_from_slice(&left[..n]);
            }
            5 => {
                for d in d.as_chunks_mut::<16>().0 {
                    word(d, 0, 0x5000_0000);
                    word(d, 4, 0x5080_0000 + (r.next() & 0xFFFC));
                }
            }
            6 => {
                // A header that says where the program starts, then the program.
                let (from, d) = if ea == 0x60_0000 {
                    word(d, 0x10, 0x30);
                    word(d, 0x20, 0x80);
                    (0, &mut d[0x60..])
                } else {
                    (ea as usize - 0x60_0060, d)
                };
                let left = programs[1].get(from..).unwrap_or_default();
                let n = d.len().min(left.len());
                d[..n].copy_from_slice(&left[..n]);
            }
            _ => r.fill(d),
        }
    })
}

#[test]
fn made_up_effects_come_out_as_from_the_lifted_code() {
    let args = [
        5, 0x70_0000, 0x10_0000, 0, 0x80_0000, 0x81_0000, 0x82_0000, 0x60_0000,
    ];
    if let Some(mut rec) = made_up(Job::Effects, "job_BA9700.bin", &args) {
        // The free part of local store, and how far the stack may go.
        word(&mut rec.base[..], 0x50, 0x2_0000);
        for at in (0x3_FEA0..0x3_FEB0).step_by(4) {
            word(&mut rec.base[..], at, 0x7F00_0000);
        }
        compare_runs(&rec, made_up_effects);
    }
}

/// Runs recorded in play, as they were: against the lifted code and against the recording.
fn compare_real(job: Job) {
    if let Some(rec) = crate::recorded(job) {
        compare_runs(&rec, |_| Box::new(|_, _, _| ()));
        let rust = rust_kernel(job).unwrap();
        let bad = aphelion_engine::replay::with_spu_float_mode(|| {
            aphelion_engine::replay::verify(&rec, |ls, regs, mfc| {
                rust(ls, regs, mfc);
            })
        });
        assert!(
            bad.is_empty(),
            "{} not as recorded: {:?}",
            bad.len(),
            &bad[..bad.len().min(6)]
        );
    }
}

#[test]
fn real_shapes_blend_as_in_the_lifted_code() {
    compare_real(Job::Shapes);
}

/// Recorded physics groups with some of their numbers other ones, blocks to be made anew and things
/// of other kinds.
fn changed_groups(seed: u64) -> Change {
    const BLOCK: usize = 6704;
    const STALE: usize = 0x2D;
    const KIND: usize = 0x26;
    let often = [0, 200, 40, 8][seed as usize & 3];
    Box::new(move |ea, _, d| {
        let mut r = Rng::of(seed, ea);
        // Low addresses hold the programs and the lists' headers.
        if often == 0 || ea < 0x1000_0000 {
            return;
        }
        for w in d.as_chunks_mut::<4>().0 {
            let x = u32::from_be_bytes(*w);
            // A number from about a millionth to a million, not an address, a count or flags.
            if (0x35..0x4A).contains(&(x >> 24 & 0x7F)) && r.one_in(often) {
                let x = f32::from_bits(x);
                let y = r.pick(&[-x, x * 1.01, x * 0.7, x * 3.0, 0.0]);
                *w = y.to_bits().to_be_bytes();
            }
        }
        match d.len() {
            BLOCK if r.one_in(2) => d[STALE] = 1,
            128 if r.one_in(4) => d[KIND] = r.pick(&[1, 4, 0x12, 0x11]),
            _ => {}
        }
    })
}

#[test]
fn changed_physics_groups_match_the_lifted_code() {
    compare(Job::Groups, changed_groups);
}

#[test]
fn real_physics_groups_are_as_from_the_lifted_code() {
    // Not against the recording itself: the Rust brings a counter elsewhere than to the stack.
    compare(Job::Groups, |_| Box::new(|_, _, _| ()));
}

#[test]
fn real_effects_play_as_in_the_lifted_code() {
    // Not against the recording itself: the Rust brings a call's data elsewhere on the stack.
    compare(Job::Effects, |_| Box::new(|_, _, _| ()));
}

#[test]
fn real_skeletons_move_as_in_the_lifted_code() {
    compare_real(Job::Skeleton);
}

/// Recorded walkers that want to go elsewhere, are wider, or look for their way anew, and a mesh
/// with some of its numbers other ones.
fn changed_walkers(seed: u64) -> Change {
    const DATA: u32 = 0xD400;
    const WALKER: usize = 304;
    let often = [0, 0, 400, 60][seed as usize & 3];
    Box::new(move |ea, lsa, d| {
        let mut r = Rng::of(seed, ea);
        if lsa == DATA || ea < 0x1000_0000 {
            return;
        }
        let change = |d: &mut [u8], at: usize, by: &mut dyn FnMut(f32) -> f32| {
            let w = d[at..].first_chunk_mut::<4>().unwrap();
            *w = by(f32::from_be_bytes(*w)).to_be_bytes();
        };
        if d.len() == WALKER {
            for at in [0x20, 0x28, 0x40, 0x48] {
                let by = r.pick(&[0.0, 0.0, 0.5, -0.5, 2.0, -3.0, 9.0, -14.0]);
                change(d, at, &mut |x| x + by);
            }
            // How high it is, and its goal.
            for at in [0x3C, 0x5C] {
                let by = r.pick(&[1.0, 1.0, -1.0, 0.3, 4.0]);
                change(d, at, &mut |x| x * by);
            }
            let by = r.pick(&[1.0, 1.0, 0.5, 1.6]);
            change(d, 0x90, &mut |x| x * by);
            for at in [0x94, 0x98, 0x9C] {
                let by = r.pick(&[1.0, 1.0, 1.0, 0.3]);
                change(d, at, &mut |x| x * by);
            }
            if r.one_in(2) {
                // Its way is too old.
                d[0xAF] = 9;
            }
            d[0xC0] ^= r.pick(&[0, 0, 0x40]);
            d[0xC3] ^= r.pick(&[0, 0, 1, 2]);
            d[0xAE] ^= r.pick(&[0, 0, 0, 1]);
        } else if often != 0 {
            for w in d.as_chunks_mut::<4>().0 {
                let x = u32::from_be_bytes(*w);
                if (0x3A..0x46).contains(&(x >> 24 & 0x7F)) && r.one_in(often) {
                    let x = f32::from_bits(x);
                    *w = r.pick(&[-x, x * 1.01, x * 0.9]).to_be_bytes();
                }
            }
        }
    })
}

#[test]
fn changed_walkers_match_the_lifted_code() {
    compare(Job::MeshPair, changed_walkers);
}

#[test]
fn real_walkers_go_as_in_the_lifted_code() {
    // The same writes: it brings the mesh to other places than the lifted code does, so not `compare_real`.
    compare(Job::MeshPair, |_| Box::new(|_, _, _| ()));
}

/// A recorded sea with the camera, its box, the waves and the time other ones; in some the camera is
/// just over the water, with holes round it.
fn changed_sea(seed: u64) -> Change {
    const DATA: u32 = 0x3_BEA0;
    const VIEW: u32 = 0x3_C220;
    const HOLES: u32 = 0x3000_0000;
    const HOLE_COUNT: u32 = 6;
    let over = seed.is_multiple_of(3);
    // Where the box starts, for those.
    let mut start = [0.0_f32; 3];
    let mut cell = 0.0;
    Box::new(move |ea, lsa, d| {
        let mut r = Rng::of(seed, ea);
        let get = |d: &[u8], at: usize| f32::from_be_bytes(*d[at..].first_chunk().unwrap());
        let set = |d: &mut [u8], at: usize, x: f32| d[at..at + 4].copy_from_slice(&x.to_be_bytes());
        let mut change = |d: &mut [u8], at: usize, by: &[f32], add: &[f32]| {
            set(d, at, get(d, at) * r.pick(by) + r.pick(add));
        };
        let same = &[1.0];
        let none = &[0.0];
        if ea == HOLES {
            let mut r = Rng::of(seed, ea);
            for hole in d.as_chunks_mut::<16>().0 {
                for (at, low) in [(0, start[0]), (4, start[2])] {
                    set(
                        hole,
                        at,
                        low + cell * r.pick(&[1.0, 4.0, 4.5, 5.0, 5.25, 7.0]),
                    );
                }
                let id = start[0].to_bits() ^ start[2].to_bits();
                hole[8..12].copy_from_slice(&id.to_be_bytes());
                hole[12] = r.pick(&[0, 2, 2, 4, 6, 3]);
                hole[13] = r.pick(&[0, 1]);
                hole[14] = r.pick(&[1, 3, 8]);
            }
        } else if lsa == DATA && d.len() == 0x380 {
            // The camera, the planes' places, the time, how sharp, how far, and the heights' scale.
            for at in [0x80, 0x88] {
                change(d, at, same, &[0.0, 0.0, 700.0, -350.0, 4000.0]);
            }
            change(d, 0x84, same, &[0.0, 0.0, 90.0, -30.0, 900.0]);
            for at in [0xAC, 0xBC, 0xCC, 0xDC] {
                change(d, at, same, &[0.0, 0.0, 0.0, 500.0, -500.0]);
            }
            change(d, 0x264, &[1.0, 1.0, 0.3, 2.5], none);
            change(d, 0x268, &[1.0, 1.0, 0.5, 1.4], none);
            change(d, 0x26C, &[1.0, 1.0, 0.4, 2.0], none);
            if over {
                cell = get(d, 0x270);
                let by = r.pick(&[4.25, 4.75, 5.125, 5.625]);
                let and = r.pick(&[4.125, 4.625, 5.0625, 5.75]);
                start = [
                    get(d, 0x80) - cell * by,
                    get(d, 0x84) - r.pick(&[2.0, 20.0, -5.0]),
                    get(d, 0x88) - cell * and,
                ];
                d[0x24C..0x250].copy_from_slice(&HOLES.to_be_bytes());
                d[0x298] = HOLE_COUNT as u8;
            }
        } else if lsa == VIEW && d.len() == 0xF0 {
            for at in [0, 8] {
                change(d, at, same, &[0.0, 0.0, 333.0, -1200.0]);
            }
            change(d, 4, same, &[0.0, 0.0, 40.0]);
            for at in [0x10, 0x18] {
                change(d, at, &[1.0, 1.0, 0.5, 0.1], none);
            }
            change(d, 0xD0, &[1.0, 1.0, 0.25, 1.7], none);
            if over {
                for (at, x) in start.iter().enumerate() {
                    set(d, 4 * at, *x);
                }
                for at in [0x10, 0x18] {
                    set(d, at, 10.0 * cell);
                }
            }
        }
    })
}

#[test]
fn changed_seas_match_the_lifted_code() {
    compare(Job::Sea, changed_sea);
}

#[test]
fn real_seas_are_as_in_the_lifted_code() {
    // The same writes: it brings its waves to other places than the lifted code does, so not `compare_real`.
    compare(Job::Sea, |_| Box::new(|_, _, _| ()));
}

#[test]
fn real_joints_come_out_as_in_the_lifted_code() {
    compare_real(Job::Joints);
}

#[test]
fn real_cloth_hangs_as_in_the_lifted_code() {
    compare_real(Job::Cloth);
}

#[test]
fn real_dust_flies_as_in_the_lifted_code() {
    compare_real(Job::Dust);
}

/// Recorded sound with the voices set otherwise: other filters, places, envelopes, speeds and
/// lengths, and voices that start, fade and stop.
fn changed_voices(seed: u64, ls: &mut Ls) {
    let mut r = Rng::of(seed, 0);
    let mut within = |low: f32, high: f32| {
        let x = r.next() as f32 / u32::MAX as f32;
        (x * (high - low) + low).to_bits()
    };
    let command = ls.w(0x1330 + 0x20);
    let filter = |ls: &mut Ls, at: u32, within: &mut dyn FnMut(f32, f32) -> u32| {
        ls.set_w(at, u32::from(within(0.0, 1.0) < 0x3F00_0000));
        ls.set_w(at + 8, within(10.0, 30_000.0));
        ls.set_w(at + 12, within(0.2, 6.0));
    };
    let once_in = |n: f32, within: &mut dyn FnMut(f32, f32) -> u32| within(0.0, n) < 0x3F80_0000;
    if ls.w(command + 12) & 4 != 0 {
        for k in 1..6 {
            filter(ls, 0x3_7400 + 16 * k, &mut within);
        }
        ls.set_w(0x3_7408, u32::from(once_in(2.0, &mut within)) * 3);
        if once_in(2.0, &mut within) {
            ls.set_w(0x3_7408, ls.w(0x3_7408) & 1);
        }
        return;
    }
    for i in 0..ls.w(command + 8) {
        let (s, state) = (0x3_7400 + 0x200 * i, 0x3_8400 + 0x300 * i);
        for k in 0..5 {
            filter(ls, s + 0x150 + 16 * k, &mut within);
        }
        if once_in(2.0, &mut within) {
            ls.set_w(s + 4, within(0.05, 3.5));
        }
        if once_in(8.0, &mut within) {
            ls.set_w(
                s + 0x18,
                ls.w(state + 0x10) + f32::from_bits(within(0.0, 900.0)) as u32,
            );
        }
        if once_in(8.0, &mut within) {
            ls.set_w(s + 0x14, f32::from_bits(within(0.0, 900.0)) as u32);
        }
        if once_in(4.0, &mut within) {
            ls.set_w(s + 0x80, f32::from_bits(within(0.0, 7.99)) as u32);
        }
        for k in 0..8 {
            if once_in(3.0, &mut within) {
                ls.set_w(s + 0xB0 + 4 * k, within(-1.0, 1.0));
            }
        }
        ls.set_w(s + 0x90, within(0.0, std::f32::consts::TAU));
        ls.set_w(
            s + 0x94,
            if once_in(3.0, &mut within) {
                0
            } else {
                within(0.0, std::f32::consts::TAU)
            },
        );
        ls.set_w(s + 0x98, u32::from(once_in(2.0, &mut within)));
        let some = f32::from_bits(within(0.0, 128.0)) as u32;
        ls.set_w(
            s + 0x9C,
            if once_in(3.0, &mut within) {
                u32::MAX
            } else {
                some
            },
        );
        ls.set_w(s + 0xA0, within(0.0, 1.5));
        ls.set_w(s + 0xA4, within(0.0, 1.5));
        ls.set_w(s + 0xAC, 2 * u32::from(once_in(2.0, &mut within)));
        for k in 0..8 {
            let at = s + 0xD0 + 16 * k;
            ls.set_w(at, within(0.0, 1.0));
            ls.set_w(
                at + 4,
                if once_in(3.0, &mut within) {
                    0
                } else {
                    within(-8.0, 8.0)
                },
            );
            ls.set_w(
                at + 8,
                if once_in(4.0, &mut within) {
                    0
                } else {
                    within(0.0, 0.03)
                },
            );
            ls.set_w(
                at + 12,
                k + 1 + u32::from(k < 7 && once_in(3.0, &mut within)),
            );
        }
        if once_in(2.0, &mut within) {
            ls.set_w(state + 0x190, 0);
        }
    }
}

/// Blocks of other sound, each led by the way it was compressed (five there are).
fn other_blocks(seed: u64) -> Change {
    Box::new(move |ea, _, d| {
        let mut r = Rng::of(seed, ea);
        if seed & 1 == 0 {
            for b in d.as_chunks_mut::<16>().0 {
                r.fill(&mut b[..]);
                b[0] = b[0] & 15 | (b[1] % 5) << 4;
            }
        }
    })
}

#[test]
fn changed_voices_sound_as_from_the_lifted_code() {
    if let Some(rec) = crate::recorded(Job::Synth) {
        compare_set(&rec, changed_voices, other_blocks);
    }
}

/// A recorded reverb with the settings set otherwise: levels, echoes, how long it lasts, its
/// filters, its place, and one that starts afresh.
fn changed_reverbs(seed: u64, ls: &mut Ls) {
    const SETTINGS: u32 = 0x3_7800;
    const PLACE: u32 = SETTINGS + 0x6E0;
    let mut r = Rng::of(seed, 0);
    let mut within = |low: f32, high: f32| {
        let x = r.next() as f32 / u32::MAX as f32;
        (x * (high - low) + low).to_bits()
    };
    let mut once_in = |n: f32| within(0.0, n) < 0x3F80_0000;
    let [starts, silent, dry, short, far, muted, back] =
        [8.0, 12.0, 4.0, 4.0, 4.0, 4.0, 2.0].map(&mut once_in);
    let or = |none: bool, x: u32| if none { 0 } else { x };
    if starts {
        ls.set_w(SETTINGS + 4, !ls.w(SETTINGS + 4));
    }
    ls.set_w(SETTINGS + 0x14, or(silent, within(0.0, 1.5)));
    let reach = if far { 1.6 } else { 0.4 };
    ls.set_w(SETTINGS + 0x18, or(dry, within(0.0, reach)));
    ls.set_w(SETTINGS + 0x1C, or(dry, within(0.0, reach)));
    ls.set_w(SETTINGS + 0x20, or(muted, within(0.0, 1.0)));
    ls.set_w(SETTINGS + 0x24, or(!back, within(-0.2, 0.9)));
    ls.set_w(SETTINGS + 0x28, within(0.01, 1.0));
    ls.set_w(SETTINGS + 0x2C, or(short, within(0.05, 12.0)));
    ls.set_w(SETTINGS + 0x30, or(muted && !dry, within(0.0, 1.0)));
    ls.set_w(SETTINGS + 0x34, within(0.01, 1.0));
    ls.set_w(SETTINGS + 0x3C, within(0.01, 1.0));
    ls.set_w(SETTINGS + 0x40, or(dry, within(0.0, 0.3)));
    for k in 0..8 {
        let none = within(0.0, 1.0) < 0x3F00_0000;
        ls.set_w(SETTINGS + 0x6C0 + 4 * k, or(none, within(-1.0, 1.0)));
    }
    ls.set_w(PLACE, within(0.0, std::f32::consts::TAU));
    ls.set_w(PLACE + 4, or(short, within(0.0, std::f32::consts::TAU)));
    ls.set_w(PLACE + 8, f32::from_bits(within(0.0, 3.99)) as u32);
    let some = f32::from_bits(within(0.0, 256.0)) as u32;
    ls.set_w(PLACE + 12, if back { u32::MAX } else { some });
    ls.set_w(PLACE + 16, within(0.0, 1.5));
    ls.set_w(PLACE + 20, within(0.0, 1.5));
    ls.set_w(PLACE + 28, 2 * u32::from(muted));
    for k in (0..16).step_by(4) {
        ls.set_w(
            SETTINGS + 0x700 + k,
            f32::from_bits(within(0.0, 2.99)) as u32,
        );
        ls.set_w(SETTINGS + 0x720 + k, within(10.0, 20_000.0));
        ls.set_w(SETTINGS + 0x730 + k, within(0.2, 6.0));
    }
}

/// Other sound in the reverb's lines.
fn other_sound(seed: u64) -> Change {
    Box::new(move |ea, _, d| {
        let mut r = Rng::of(seed, ea);
        for x in d.as_chunks_mut::<4>().0 {
            *x = (r.next() as f32 / u32::MAX as f32 - 0.5).to_be_bytes();
        }
    })
}

#[test]
fn changed_reverbs_sound_as_from_the_lifted_code() {
    if let Some(rec) = crate::recorded(Job::Reverb) {
        compare_set(&rec, changed_reverbs, other_sound);
    }
}
