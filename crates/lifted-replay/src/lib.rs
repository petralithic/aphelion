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

#[cfg(all(test, lifted))]
mod broad;
#[cfg(test)]
mod here;
#[cfg(test)]
mod narrow;
#[cfg(all(test, lifted))]
mod particles;
#[cfg(all(test, lifted))]
mod shapes;

#[cfg(all(test, lifted))]
mod tests {
    use super::*;
    use aphelion_engine::replay::{Bench, default_dir, load_job};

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
}
