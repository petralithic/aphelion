//! Recorded SPU job runs replayed through the lifted C code (benches/lifted.rs,
//! docs/replay-benchmarks.md).
//!
//! build.rs compiles a game build's lifted job sources, which run on a stand-in runtime
//! (`stub`): the lifted code's calls, returns and indirect branches, and its MFC channels,
//! whose DMA commands are answered from the recording through the same [`ReplayMfc`] the Rust
//! kernels' replay uses. Without lifted sources (CI, a fresh clone)
//! nothing is compiled and [`Lifted::new`] returns `None`.

use aphelion_engine::replay::{Job, Regs, ReplayMfc};

#[cfg(all(test, lifted))]
mod changed;
#[cfg(lifted)]
mod stub;

/// An SPU context for the lifted code, with the jobs build.rs compiled.
pub struct Lifted {
    #[cfg(lifted)]
    run: Box<stub::Run>,
}

impl Lifted {
    /// A context, or None when no lifted code was compiled in.
    pub fn new() -> Option<Self> {
        #[cfg(lifted)]
        {
            Some(Self {
                run: stub::Run::new(),
            })
        }
        #[cfg(not(lifted))]
        {
            None
        }
    }

    /// Whether `job`'s lifted function is compiled in.
    pub fn has(&self, job: Job) -> bool {
        #[cfg(lifted)]
        {
            stub::has(job.id() as usize)
        }
        #[cfg(not(lifted))]
        {
            let _ = job;
            false
        }
    }

    /// The context's local store ([`LS_SIZE`](perihelion_runtime::spu::ls::LS_SIZE) bytes),
    /// for a replay bench to work in.
    pub fn ls(&mut self) -> *mut u8 {
        #[cfg(lifted)]
        {
            self.run.ctx.ls
        }
        #[cfg(not(lifted))]
        {
            std::ptr::null_mut()
        }
    }

    /// Runs `job`'s lifted function with `regs` in and out, DMA through `mfc` (made over
    /// [`Self::ls`]). Err says why the run stopped before it returned.
    pub fn call(&mut self, job: Job, regs: &mut Regs, mfc: &mut ReplayMfc) -> Result<(), String> {
        #[cfg(lifted)]
        {
            self.run.ctx.gpr = *regs;
            let r = self.run.call(job.id() as usize, mfc);
            *regs = self.run.ctx.gpr;
            r
        }
        #[cfg(not(lifted))]
        {
            let _ = (job, regs, mfc);
            Err("no lifted code".into())
        }
    }

    /// [`Self::call`] for another function of `job`'s image, by its address: a Rust kernel for
    /// a piece the recorder doesn't wrap can be compared with the lifted one on made-up input.
    #[cfg(test)]
    fn call_at(
        &mut self,
        job: Job,
        at: u32,
        regs: &mut Regs,
        mfc: &mut ReplayMfc,
    ) -> Result<(), String> {
        #[cfg(lifted)]
        {
            self.run.ctx.gpr = *regs;
            let r = self.run.call_at(job.id() as usize, at, mfc);
            *regs = self.run.ctx.gpr;
            r
        }
        #[cfg(not(lifted))]
        {
            let _ = (job, at, regs, mfc);
            Err("no lifted code".into())
        }
    }
}

/// The recorded runs of `job`, and how many there are on stderr. Without a recording a test compares
/// nothing: it stops when `APH_REPLAY_DIR` says where they are, and is skipped (None) when it isn't
/// set.
#[cfg(test)]
fn recorded(job: Job) -> Option<aphelion_engine::replay::Recording> {
    let dir = aphelion_engine::replay::default_dir();
    let rec = aphelion_engine::replay::load_job(&dir, job);
    match &rec {
        Some(r) => eprintln!("{}: {} recorded runs", job.name(), r.runs.len()),
        None if std::env::var_os("APH_REPLAY_DIR").is_some() => {
            panic!("no {} recording in {}", job.name(), dir.display())
        }
        None => eprintln!("no {} recording: skipped", job.name()),
    }
    rec
}

/// The lift the tests were asked to use: `APH_LIFTED_SPU`, now or when they were built.
#[cfg(all(test, lifted))]
fn lifted_at() -> Option<std::path::PathBuf> {
    std::env::var_os("APH_LIFTED_SPU")
        .or_else(|| option_env!("APH_LIFTED_AT").map(Into::into))
        .map(Into::into)
}

/// Stops a test whose module the lift lacks, which would pass without having compared anything.
#[cfg(all(test, lifted))]
fn lacks(module: &str) -> ! {
    panic!(
        "no {module} in {}: make a lift for these tests with `lift-spu-jobs --replay DIR`",
        lifted_at().unwrap_or_default().display()
    )
}

#[cfg(all(test, lifted))]
mod broad;
#[cfg(test)]
mod here;
#[cfg(test)]
mod narrow;
#[cfg(all(test, lifted))]
mod particles;
#[cfg(all(test, lifted))]
mod physics;
#[cfg(all(test, lifted))]
mod shapes;
#[cfg(all(test, lifted))]
mod transform;
#[cfg(all(test, lifted, target_arch = "x86_64"))]
mod vertex;

#[cfg(all(test, lifted))]
mod tests {
    use super::*;
    use aphelion_engine::jobs::sound;
    use aphelion_engine::replay::{Bench, default_dir, load_job, rust_kernel, with_spu_float_mode};
    use perihelion_runtime::spu::ls::Ls;

    /// A run that asks for something its recording doesn't hold stops inside the lifted code,
    /// says why, and leaves the context fit for the next run. Needs the recordings.
    #[test]
    fn a_run_that_stops_says_why() {
        let mut l = Lifted::new().expect("lifted code is compiled in");
        // SAFETY: the context's own local store, which outlives `b`.
        let mut b = unsafe { Bench::over(l.ls()) };
        let mut stopped = 0;
        for job in Job::ALL {
            if !l.has(job) {
                continue;
            }
            let Some(mut rec) = load_job(&default_dir(), job) else {
                continue;
            };
            let Some(k) = rec.runs.iter().position(|r| !r.chans.is_empty()) else {
                continue;
            };
            let chans = std::mem::take(&mut rec.runs[k].chans);
            let mut go = |rec: &aphelion_engine::replay::Recording| {
                let mut regs = b.prepare(rec, &rec.runs[k]);
                // SAFETY: as above.
                let mut mfc = unsafe { ReplayMfc::new(b.ls_ptr(), &rec.runs[k]) };
                l.call(job, &mut regs, &mut mfc)
            };
            let why = go(&rec).expect_err("a channel read is missing");
            assert!(why.starts_with("channel read not recorded here"), "{why}");
            rec.runs[k].chans = chans;
            assert_eq!(go(&rec), Ok(()), "{}", job.name());
            stopped += 1;
        }
        eprintln!("{stopped} jobs stopped and ran again");
    }

    /// The sound programs' own code gives what was recorded, so that a kernel can be held to it.
    /// Needs the recordings.
    #[test]
    fn the_lifted_sound_programs_give_what_was_recorded() {
        let mut l = Lifted::new().expect("lifted code is compiled in");
        // SAFETY: the context's own local store, which outlives `b`.
        let mut b = unsafe { Bench::over(l.ls()) };
        for job in [Job::Synth, Job::Reverb] {
            let Some(rec) = recorded(job).filter(|_| l.has(job)) else {
                continue;
            };
            let mut wrong = std::collections::BTreeMap::<String, usize>::new();
            for run in &rec.runs {
                let mut regs = b.prepare(&rec, run);
                // SAFETY: as above.
                let mut mfc = unsafe { ReplayMfc::new(b.ls_ptr(), run) };
                let r = l.call(job, &mut regs, &mut mfc);
                // The kernel's copy of its first line, which it renews when the manager asks.
                let kernel = |e: &String| e.starts_with(" ls@001") && e.ends_with("(1 bytes);");
                if let Err(e) = r.and_then(|()| b.check(&rec, run, &regs, &mfc))
                    && !kernel(&e)
                {
                    *wrong.entry(e).or_default() += 1;
                }
            }
            let bad: usize = wrong.values().sum();
            eprintln!("{}: {bad} of {} runs differ", job.name(), rec.runs.len());
            for (e, n) in wrong.iter().take(12) {
                eprintln!("{}: {n} runs: {e}", job.name());
            }
            assert!(wrong.is_empty());
        }
    }

    /// The sound programs in Rust give what was recorded, all of it, and know every run. Needs the
    /// recordings.
    #[test]
    fn the_sound_programs_in_rust_give_what_was_recorded() {
        type Knows = fn(&Ls, u32) -> bool;
        let programs: [(Job, Knows); 2] = [
            (Job::Synth, sound::synth::supported),
            (Job::Reverb, sound::reverb::supported),
        ];
        let mut b = Bench::default();
        for (job, knows) in programs {
            let Some(rec) = recorded(job) else { continue };
            let kernel = rust_kernel(job).expect("both are in Rust");
            let (mut wrong, mut unknown) = (Vec::new(), 0);
            with_spu_float_mode(|| {
                for (i, run) in rec.runs.iter().enumerate() {
                    let mut regs = b.prepare(&rec, run);
                    // SAFETY: the bench's own local store, which outlives both.
                    let (mut ls, mut mfc) =
                        unsafe { (Ls::from_ptr(b.ls_ptr()), ReplayMfc::new(b.ls_ptr(), run)) };
                    if !knows(&ls, regs[3][0]) {
                        unknown += 1;
                        continue;
                    }
                    kernel(&mut ls, &mut regs, &mut mfc);
                    if let Err(e) = b.check(&rec, run, &regs, &mfc) {
                        wrong.push(format!("run {i}: {e}"));
                    }
                }
            });
            let (name, n) = (job.name(), rec.runs.len());
            eprintln!(
                "{name}: {} of {n} runs differ, {unknown} unknown",
                wrong.len()
            );
            for e in wrong.iter().take(12) {
                eprintln!("{name}: {e}");
            }
            assert!(wrong.is_empty() && unknown == 0);
        }
    }
}
