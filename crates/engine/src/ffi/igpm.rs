//! igPm, the game's job manager, in place of the lifted module ([`crate::jobs::igpm`]), at its entry
//! 0xA00. `APH_NATIVE_IGPM=0` runs the lifted one, `APH_NATIVE_JOB_MEMORY=0` has it load every job.

use std::ffi::c_void;
use std::io::Write;
use std::sync::{Once, OnceLock};

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::dispatch::spu_call_indirect;
use perihelion_runtime::spu::ls::{Ls, Mfc};
use perihelion_runtime::spu::mfc::ctx::SpuCtx;
use perihelion_runtime::spu::run::{spu_drain_call_full, spu_stop};
use perihelion_runtime::spu::steps::spu_img_restore;

use super::kernels::{self, CtxMfc, Kernel, Mode};
use super::{
    RD_EVENT_STAT, WR_EVENT_ACK, aph_spu_rdch, aph_spu_view, aph_spu_wrch, aph_vm_read,
    aph_vm_read32,
};
use crate::jobs::direct::{self, Header, Known, PROGRAMS};
use crate::jobs::fields::LockMfc;
use crate::jobs::igpm::{Lane, Queues};

/// The event of a reserved line that somebody wrote.
const LINE_LOST: u32 = 0x400;
/// The channels the module starts with: its lane's number, and the events it waits for.
const RD_SIGNAL_1: u32 = 3;
const WR_EVENT_MASK: u32 = 1;
/// Where the lifted loop has its job come back to.
const RETURN: u32 = 0x3_F940;

/// What a job's own check stops the SPU with.
const STOP: u32 = 0x3FFF;

/// The switches of [`PROGRAMS`].
static KERNELS: [&Kernel; direct::COUNT] = [
    &kernels::VTX,
    &kernels::TIE,
    &kernels::PRERENDER,
    &kernels::SORT,
    &kernels::JOINTS,
    &kernels::SKELETON,
    &kernels::CLOTH,
    &kernels::SHAPES,
    &kernels::DUST,
    &kernels::XFORM,
    &kernels::MATS,
    &kernels::CAUSTICS,
];

/// Whether a job can go without its program: not when that is to run, beside its Rust or in place of
/// it, when it is followed, or when interrupts could stop it partway.
fn may_call(mode: Mode, interrupts: bool, recorded: bool) -> bool {
    mode == Mode::Native && !interrupts && !recorded
}

/// The lane's SPU, and the jobs it has seen there is Rust for.
struct Spu(*mut SpuCtx, Known);

impl Spu {
    fn new(ctx: *mut SpuCtx) -> Self {
        Self(ctx, Known::default())
    }
    const fn mfc(&self) -> CtxMfc {
        CtxMfc(self.0.cast())
    }
}

impl Mfc for Spu {
    fn dma(&mut self, ls: &Ls, lsa: u32, eal: u32, size: u32, tag: u32, cmd: u32) {
        // A job may have left another high word. SAFETY: this thread's context.
        unsafe { (*self.0).mfc_eah = 0 };
        self.mfc().dma(ls, lsa, eal, size, tag, cmd);
    }
    fn wait_all(&mut self, mask: u32) {
        self.mfc().wait_all(mask);
    }
}

impl LockMfc for Spu {
    fn atomic_stat(&mut self) -> u32 {
        self.mfc().atomic_stat()
    }
    fn clock(&mut self) -> u32 {
        self.mfc().clock()
    }
}

impl Lane for Spu {
    /// Its number in [`PROGRAMS`].
    type Direct = usize;

    fn direct(&mut self, _: &Ls, h: &Header) -> Option<usize> {
        let ctx = self.0;
        // SAFETY: this thread's context, and guest memory the view vouches for: an image's pages are
        // all there when its first is, since the game's program is loaded whole.
        let read = |ea: u32, to: &mut [u8]| unsafe {
            let there = aph_spu_view(ctx.cast(), ea & !15, 16).is_some();
            if there {
                aph_vm_read(ea, to.as_mut_ptr(), to.len() as u32);
            }
            there
        };
        let i = self.1.find(crate::discord::current_level(), h, read)?;
        // SAFETY: the job itself reads these words from the same place.
        let word = |ea: u32| unsafe { aph_vm_read32(ea) };
        // SAFETY: this thread's context.
        let interrupts = unsafe { (*ctx).int_enable != 0 };
        let rust = may_call(KERNELS[i].mode(), interrupts, crate::record::on());
        (rust && PROGRAMS[i].takes(h, &word)).then_some(i)
    }

    fn call(&mut self, ls: &mut Ls, i: usize, h: &Header) {
        static SAID: Once = Once::new();
        say(&SAID, "jobs are called directly");
        let mut mfc = self.mfc();
        PROGRAMS[i].bring(ls, &mut mfc, h);
        let done = kernels::call(KERNELS[i], ls, &mut mfc, |ls, mfc| {
            PROGRAMS[i].run(ls, mfc, h)
        });
        if !done {
            // SAFETY: this thread's context. This leaves from inside, as the job's own stop does, and
            // no frame up to the runner has anything to drop.
            unsafe {
                (*self.0).stop_code = STOP;
                spu_stop(self.0);
            }
        }
    }

    fn wait_for_line(&mut self) {
        // SAFETY: this thread's context. The read ends the run from here when the SPU is stopped,
        // and no frame up to the runner has anything to drop.
        unsafe {
            aph_spu_rdch(self.0.cast(), RD_EVENT_STAT);
            aph_spu_wrch(self.0.cast(), WR_EVENT_ACK, LINE_LOST);
        }
    }

    fn set_reg(&mut self, reg: usize, v: Q) {
        // SAFETY: this thread's context.
        unsafe { (*self.0).gpr[reg] = v.0 };
    }

    fn job(&mut self, entry: u32, sp: Q, r3: Q, r4: Q) {
        let ctx = self.0;
        // SAFETY: this thread's context, reached by pointer around the calls that change it: a
        // lifted `bisl`, step by step.
        unsafe {
            let c = &mut *ctx;
            let image = c.image_id;
            c.gpr[0] = [RETURN, 0, 0, 0];
            c.gpr[1] = sp.0;
            c.gpr[3] = r3.0;
            c.gpr[4] = r4.0;
            c.pc = entry;
            c.host_depth += 1;
            spu_call_indirect(ctx);
            spu_drain_call_full(ctx, RETURN);
            (*ctx).host_depth -= 1;
            spu_img_restore(ctx, image);
        }
    }
}

fn say(once: &Once, what: &str) {
    once.call_once(|| {
        let _ = writeln!(std::io::stderr(), "[aph-igpm] {what}");
    });
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("APH_NATIVE_IGPM").as_deref() != Ok("0"))
}

/// Runs a lane's jobs until its SPU is stopped, which leaves from inside: it only returns, 0, for
/// the lifted module to run.
///
/// # Safety
/// `ctx` is this thread's running context, at the module's entry as the SPURS kernel starts it, and
/// no frame up to its runner needs dropping.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn aph_igpm_run(ctx: *mut c_void) -> i32 {
    let ctx = ctx.cast::<SpuCtx>();
    // SAFETY: the caller's.
    let c = unsafe { &*ctx };
    // The module's argument: its data's address. The module stops at an odd high word.
    let [high, data, ..] = c.gpr[4];
    if !on() || c.int_enable != 0 || high & 1 != 0 {
        return 0;
    }
    static SAID: Once = Once::new();
    say(&SAID, "the job manager runs in Rust");
    // SAFETY: the context's local store, which only this thread and its DMA touch.
    let mut ls = unsafe { Ls::from_ptr(c.ls) };
    let mut spu = Spu::new(ctx);
    // SAFETY: this thread's context.
    let lane = unsafe { aph_spu_rdch(ctx.cast(), RD_SIGNAL_1) };
    let queues = Queues::read(&mut ls, &mut spu, data, lane);
    // SAFETY: as above.
    unsafe { aph_spu_wrch(ctx.cast(), WR_EVENT_MASK, LINE_LOST) };
    queues.start(&mut ls, &mut spu);
    loop {
        queues.turn(&mut ls, &mut spu);
    }
}

/// The top of the game's own loop, which a lane reaches when the runtime went on in it after a job
/// that left the call stack behind: takes the lane back. It only returns, 0, for the lifted loop to
/// run.
///
/// # Safety
/// `ctx` is this thread's running context, at the loop's top, 0x3F67C, and no frame up to its
/// runner needs dropping.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn aph_igpm_again(ctx: *mut c_void) -> i32 {
    let ctx = ctx.cast::<SpuCtx>();
    // SAFETY: the caller's.
    let c = unsafe { &*ctx };
    if !on() || c.int_enable != 0 {
        return 0;
    }
    static SAID: Once = Once::new();
    say(&SAID, "a lane came back to Rust");
    let queues = Queues::kept(|reg| c.gpr[reg][0]);
    // SAFETY: the context's local store, which only this thread and its DMA touch.
    let mut ls = unsafe { Ls::from_ptr(c.ls) };
    let mut spu = Spu::new(ctx);
    loop {
        queues.turn(&mut ls, &mut spu);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_program_has_its_own_switch() {
        for (k, p) in KERNELS.iter().zip(&PROGRAMS) {
            assert_eq!(k.var, p.switch);
        }
    }

    #[test]
    fn only_a_job_that_runs_in_rust_alone_goes_without_its_program() {
        assert!(may_call(Mode::Native, false, false));
        assert!(!may_call(Mode::Native, true, false));
        assert!(!may_call(Mode::Native, false, true));
        assert!(!may_call(Mode::Lifted, false, false));
        assert!(!may_call(Mode::Check, false, false));
    }

    /// A job's stop comes back as one, and its transfers go through the guard.
    #[test]
    fn a_called_job_can_stop() {
        use perihelion_runtime::spu::ls::cmd;
        let mut store = crate::replay::zeroed_ls();
        let mut ls = Ls::new(&mut store);
        let mut mfc = CtxMfc(std::ptr::null_mut());
        let k = KERNELS[0];
        assert!(kernels::call(k, &mut ls, &mut mfc, |_, _| ()));
        assert!(!kernels::call(k, &mut ls, &mut mfc, |_, _| {
            crate::jobs::stop()
        }));
        // Windows that take in everything: the transfer never gets to the context, which isn't there.
        for (i, w) in (0..).zip([0, i32::MAX as u32, 0, i32::MAX as u32]) {
            ls.set_w(crate::jobs::GUARD + 4 * i, w);
        }
        let get = |ls: &mut Ls, mfc: &mut dyn LockMfc| mfc.dma(ls, 0x1000, 0x2000, 16, 0, cmd::GET);
        assert!(!kernels::call(k, &mut ls, &mut mfc, get));
    }
}
