//! The jobs the job manager calls as functions ([`aphelion_engine::jobs::direct`]) on recorded game
//! runs, against loading their programs first.
//!
//! Each recorded run of such a job is called once with local store full of noise, with only what the
//! job says it brings of its image, and has to PUT what the game's did. Then `direct` is timed (the
//! job is known by its image, and called) and `loaded` (its image is copied, its memory cleared, and
//! the same Rust called as its program does). The lifted start of the program and finding its code
//! come on top of `loaded` in the game.
//!
//! No recordings (CI, a fresh clone): nothing to time, and it says so.

use std::cell::Cell;
use std::time::{Duration, Instant};

use aphelion_engine::jobs::direct::{self, Header, Known, PROGRAMS, Program};
use aphelion_engine::jobs::fields::clear;
use aphelion_engine::replay::{self, Bench, Job, Kernel, Recording, ReplayMfc, Run};
use criterion::{BenchmarkId, Criterion, SamplingMode, criterion_group, criterion_main};
use perihelion_runtime::spu::ls::Ls;

const HEADER: u32 = 0x3_FA00;
/// The job manager's stack: everything below is the job's.
const TOP: usize = 0x3_F440;
/// The record sort's entries, whose last two words nobody sets or reads: they go out as they were.
const UNSET: std::ops::Range<usize> = 0x3_1F90..0x3_2790;
const IMAGE: usize = 0x100;

/// What a run brings of main memory, joined where it meets.
struct Memory {
    parts: Vec<(u32, Vec<u8>)>,
    last: Cell<usize>,
}

impl Memory {
    fn of(run: &Run) -> Self {
        let mut gets: Vec<_> = run.xfers.iter().filter(|x| !x.put).collect();
        gets.sort_by_key(|x| x.ea);
        let mut parts: Vec<(u32, Vec<u8>)> = Vec::new();
        for x in gets {
            match parts.last_mut() {
                Some((ea, bytes)) if *ea + bytes.len() as u32 >= x.ea => {
                    let have = (*ea + bytes.len() as u32 - x.ea) as usize;
                    bytes.extend(x.data.iter().skip(have));
                }
                _ => parts.push((x.ea, x.data.to_vec())),
            }
        }
        Self {
            parts,
            last: Cell::new(0),
        }
    }

    fn word(&self, ea: u32) -> u32 {
        let there = |i: usize| {
            let (from, bytes) = self.parts.get(i)?;
            let at = ea.checked_sub(*from)? as usize;
            let word = bytes.get(at..at + 4)?;
            Some(u32::from_be_bytes(word.try_into().expect("four bytes")))
        };
        there(self.last.get()).unwrap_or_else(|| {
            let i = self.parts.partition_point(|p| p.0 <= ea).saturating_sub(1);
            self.last.set(i);
            there(i).unwrap_or(0)
        })
    }
}

/// One job's program as its runs were given it.
struct Loaded {
    program: &'static Program,
    header: Header,
    image: Vec<u8>,
    memory: Vec<Memory>,
}

impl Loaded {
    fn of(rec: &Recording, b: &mut Bench) -> Option<Self> {
        b.prepare(rec, &rec.runs[0]);
        // SAFETY: the bench's own local store, on this thread.
        let ls = unsafe { Ls::from_ptr(b.ls_ptr()) };
        let header = Header::read(&ls, HEADER);
        let image = ls.bytes_at(IMAGE as u32, header.size() as usize);
        let i = Known::default().find(1, &header, |ea, to| read(&header, &image, ea, to));
        if i.is_none() {
            eprintln!("  no program: digest {:#018X}", direct::digest(&image));
        }
        Some(Self {
            program: &PROGRAMS[i?],
            header,
            image,
            memory: rec.runs.iter().map(Memory::of).collect(),
        })
    }

    /// The job's tables, which no recording has the GET of.
    fn bring(&self, ls: *mut u8) {
        let t = &self.program.tables;
        let from = &self.image[t.start.saturating_sub(IMAGE as u32) as usize..][..t.len()];
        // SAFETY: the bench's own local store, which the tables are inside.
        unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), ls.add(t.start as usize), t.len()) };
    }
}

/// Main memory with only the image in it.
fn read(h: &Header, image: &[u8], ea: u32, to: &mut [u8]) -> bool {
    to.copy_from_slice(&image[(ea - h.image) as usize..][..to.len()]);
    true
}

/// The first run that PUTs something else when all it finds is noise.
fn differs(rec: &Recording, l: &Loaded, b: &mut Bench) -> Option<String> {
    let mut noise = 0x2545_F491_4F6C_DD1Du64;
    for (i, run) in rec.runs.iter().enumerate() {
        let regs = b.prepare(rec, run);
        let p = b.ls_ptr();
        for at in (0..TOP).filter(|at| !UNSET.contains(at)) {
            noise = noise.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
            // SAFETY: inside the bench's own local store.
            unsafe { *p.add(at) = (noise >> 56) as u8 };
        }
        l.bring(p);
        // SAFETY: as above, on this thread.
        let (mut ls, mut mfc) = unsafe { (Ls::from_ptr(p), ReplayMfc::new(p, run)) };
        let h = Header::read(&ls, HEADER);
        if !l.program.takes(&h, &|ea| l.memory[i].word(ea)) {
            return Some(format!("run {i} isn't taken"));
        }
        l.program.run(&mut ls, &mut mfc, &h);
        let got = b.check(rec, run, &regs, &mfc);
        b.forget();
        // Local store and registers are the job's own business here; what it PUTs isn't.
        if let Err(e) = got
            && (e.contains("not made") || !e.starts_with(" ls@") && !e.starts_with(" r"))
        {
            return Some(format!("run {i}:{e}"));
        }
    }
    None
}

fn time_direct(rec: &Recording, l: &Loaded, iters: u64, b: &mut Bench) -> Duration {
    let mut known = Known::default();
    replay::per_run(iters, rec.runs.len(), |i| {
        let run = &rec.runs[i];
        b.prepare(rec, run);
        let p = b.ls_ptr();
        // SAFETY: the bench's own local store, on this thread.
        let (mut ls, mut mfc) = unsafe { (Ls::from_ptr(p), ReplayMfc::new(p, run)) };
        let t = Instant::now();
        let h = Header::read(&ls, HEADER);
        let found = known.find(1, &h, |ea, to| read(&l.header, &l.image, ea, to));
        let p2 = &PROGRAMS[found.expect("the job is known")];
        assert!(p2.takes(&h, &|ea| l.memory[i].word(ea)));
        l.bring(p);
        p2.run(&mut ls, &mut mfc, &h);
        t.elapsed()
    })
}

fn time_loaded(rec: &Recording, l: &Loaded, k: Kernel, iters: u64, b: &mut Bench) -> Duration {
    replay::per_run(iters, rec.runs.len(), |i| {
        let run = &rec.runs[i];
        let mut regs = b.prepare(rec, run);
        let p = b.ls_ptr();
        // SAFETY: the bench's own local store, on this thread.
        let (mut ls, mut mfc) = unsafe { (Ls::from_ptr(p), ReplayMfc::new(p, run)) };
        let t = Instant::now();
        let [from, size] = l.header.cleared();
        // SAFETY: the image was read from there.
        unsafe { std::ptr::copy_nonoverlapping(l.image.as_ptr(), p.add(IMAGE), l.image.len()) };
        clear(&mut ls, from, size);
        k(&mut ls, &mut regs, &mut mfc);
        t.elapsed()
    })
}

fn jobs(c: &mut Criterion) {
    let dir = replay::default_dir();
    for job in Job::ALL {
        let (Some(k), Some(all)) = (replay::rust_kernel(job), replay::load_job(&dir, job)) else {
            continue;
        };
        let rec = all.into_rust();
        let mut b = Bench::default();
        let Some(l) = (!rec.runs.is_empty())
            .then(|| Loaded::of(&rec, &mut b))
            .flatten()
        else {
            eprintln!("direct {}: loaded, as always", job.name());
            continue;
        };
        let n = rec.runs.len();
        let bad = replay::with_spu_float_mode(|| differs(&rec, &l, &mut b));
        let how = if bad.is_some() {
            "one differs"
        } else {
            "0 differ"
        };
        let [_, cleared] = l.header.cleared();
        eprintln!(
            "direct {}: {n} runs, {how}; not copied {}, not cleared {cleared} bytes a run",
            job.name(),
            l.image.len() - l.program.tables.len(),
        );
        assert!(bad.is_none(), "{}: {}", job.name(), bad.unwrap_or_default());
        let mut g = c.benchmark_group(format!("job/{}", job.name()));
        g.sampling_mode(SamplingMode::Flat);
        for name in ["loaded", "direct"] {
            g.bench_with_input(BenchmarkId::new(name, n), &n, |bn, _| {
                bn.iter_custom(|iters| {
                    replay::with_spu_float_mode(|| match name {
                        "loaded" => time_loaded(&rec, &l, k, iters, &mut b),
                        _ => time_direct(&rec, &l, iters, &mut b),
                    })
                });
            });
        }
        g.finish();
    }
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .warm_up_time(Duration::from_millis(200))
        .measurement_time(Duration::from_millis(1000))
        .sample_size(10);
    targets = jobs
}
criterion_main!(benches);
