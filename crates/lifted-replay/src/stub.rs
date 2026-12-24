//! The runtime the lifted code runs on here: its calls, returns and indirect branches, and its
//! channels, answered from a recording.
//!
//! Lifted C calls these by the SPU runtime's names, which build.rs renames to `lh_...`, so they
//! can't meet the real runtime's. A [`Run`] starts with the SPU context, so the context the
//! lifted code hands back is the run.

use std::cell::RefCell;
use std::ffi::{c_int, c_void};
use std::mem::offset_of;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use aphelion_engine::replay::ReplayMfc;
use perihelion_runtime::spu::ls::{LS_SIZE, Ls, Mfc};
use perihelion_runtime::spu::mfc::SpuCtx;

/// A lifted function.
pub type Fun = unsafe extern "C-unwind" fn(*mut SpuCtx);

/// One recorded function of a job, and the call that registers the job's functions.
pub struct Entry {
    pub fun: Fun,
    pub register: unsafe extern "C" fn(),
    pub at: u32,
}

// `JOBS`, a slot per recorded function, and `OVERLAYS` (base, bytes, registration).
include!(concat!(env!("OUT_DIR"), "/lifted.rs"));

const LS_MASK: u32 = LS_SIZE as u32 - 1;
/// How deep lifted calls may nest, and how many transfers one may take to return.
const MAX_DEPTH: u32 = 1 << 16;
const MAX_HOPS: u32 = 1 << 24;

// The context's fields that `SpuCtx` keeps to its own crate, by their place beside the public
// ones. Perihelion checks its struct against spu_context.h; this checks that it is the one these
// places were read from.
const STOP_CODE: usize = offset_of!(SpuCtx, pc) + 8;
const EVENT_MASK: usize = offset_of!(SpuCtx, event_status) + 4;
const HOST_DEPTH: usize = offset_of!(SpuCtx, policy_mode) + 136;
const STEPS: usize = HOST_DEPTH + 4;
const INT_ENABLE: usize = offset_of!(SpuCtx, parked) - 16;
/// The thread that took the transfer slot, the count it was taken at, and the slot.
const TRAMP_OWNER: usize = size_of::<SpuCtx>() - 72;
const TRAMP_EPOCH: usize = TRAMP_OWNER + 8;
const TRAMP_SLOT: usize = TRAMP_OWNER + 16;
const _: () = {
    assert!(offset_of!(SpuCtx, pc) == 0x4_0808);
    assert!(offset_of!(SpuCtx, event_status) == 0x4_0834);
    assert!(offset_of!(SpuCtx, policy_mode) == 0x4_0E80);
    assert!(offset_of!(SpuCtx, parked) == 0x4_0F50);
    assert!(size_of::<SpuCtx>() == 0x4_1AC0);
};

/// # Safety
/// `c` is a live context and `T` the type of the field at `at`.
const unsafe fn field<T>(c: *mut SpuCtx, at: usize) -> *mut T {
    // SAFETY: inside the context.
    unsafe { c.byte_add(at).cast() }
}

/// The transfer a lifted function queued for the call that is waiting for it. The runtime keeps
/// one a thread. build.rs makes the headers' declaration a plain variable, and one run happens at
/// a time.
#[unsafe(no_mangle)]
static mut lh_g_spu_trampoline_fn: Option<Fun> = None;
#[unsafe(no_mangle)]
static lh_g_spu_tramp_epoch: u32 = 0;

/// On arm64 lifted code reaches the queued transfer through the context, and calls this when the
/// context last ran on another thread.
#[unsafe(no_mangle)]
unsafe extern "C" fn lh_spu_tramp_slot_take(c: *mut SpuCtx, owner: usize) -> *mut Option<Fun> {
    let slot = &raw mut lh_g_spu_trampoline_fn;
    // SAFETY: called by lifted code with its context.
    unsafe {
        *field(c, TRAMP_OWNER) = owner;
        *field(c, TRAMP_EPOCH) = lh_g_spu_tramp_epoch;
        *field(c, TRAMP_SLOT) = slot;
    }
    slot
}

// The switches the runtime's headers read, as the game runs: direct tail calls on, channel
// parameters stored by the lifted code itself, no stack resets registered.
#[unsafe(no_mangle)]
static lh_g_spu_direct: AtomicI32 = AtomicI32::new(1);
#[unsafe(no_mangle)]
static lh_g_spu_stack_reset_hint: [u8; 1024] = [0; 1024];
#[unsafe(no_mangle)]
static lh_g_spu_stack_reset_count: u32 = 0;
#[unsafe(no_mangle)]
static lh_g_spu_depth_guard_limit: u32 = MAX_DEPTH;
#[unsafe(no_mangle)]
static lh_g_spu_chhist_wr: c_int = 0;

/// A program's functions by local store address, a slot a word.
type Table = Box<[Option<Fun>]>;

thread_local! {
    /// The program whose functions are being registered.
    static FILLING: RefCell<Option<Table>> = const { RefCell::new(None) };
}

fn table(register: unsafe extern "C" fn()) -> Table {
    FILLING.set(Some(vec![None; LS_SIZE / 4].into_boxed_slice()));
    // SAFETY: a lifted program's registration, which only calls `lh_spu_register_function`.
    unsafe { register() };
    FILLING.take().expect("set above")
}

#[unsafe(no_mangle)]
extern "C" fn lh_spu_register_function(addr: u32, f: Fun) {
    FILLING.with_borrow_mut(|t| {
        if let Some(t) = t {
            t[((addr & LS_MASK) >> 2) as usize] = Some(f);
        }
    });
}

struct Tables {
    jobs: Vec<Option<Table>>,
    overlays: Vec<Table>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| Tables {
        jobs: JOBS
            .iter()
            .map(|j| j.as_ref().map(|j| table(j.register)))
            .collect(),
        overlays: OVERLAYS.iter().map(|o| table(o.2)).collect(),
    })
}

/// Whether recorded function `job` has lifted code here.
pub fn has(job: usize) -> bool {
    JOBS.get(job).is_some_and(Option::is_some)
}

/// An SPU context and the run in progress on it.
#[repr(C, align(128))]
pub struct Run {
    pub ctx: SpuCtx,
    start: Option<Fun>,
    job: Option<&'static Table>,
    mfc: *mut ReplayMfc<'static>,
    why: String,
}

/// What a stopped run unwinds with; the reason is in the run.
struct Stopped;

/// One run at a time: the pending transfer is one variable.
static ONE: Mutex<()> = Mutex::new(());

impl Run {
    pub fn new() -> Box<Self> {
        let mut run = Box::<Self>::new_uninit();
        let p = run.as_mut_ptr();
        // SAFETY: every field is written before the box is taken as initialised; a context is
        // valid as zeroes, and `reset` then sets it up in place.
        unsafe {
            (&raw mut (*p).ctx).write_bytes(0, 1);
            (&raw mut (*p).start).write(None);
            (&raw mut (*p).job).write(None);
            (&raw mut (*p).mfc).write(std::ptr::null_mut());
            (&raw mut (*p).why).write(String::new());
            let mut run = run.assume_init();
            perihelion_runtime::spu::lifted_thread::reset(&mut run.ctx, 0);
            run
        }
    }

    /// Runs recorded function `job` with the local store and registers as they are, DMA and
    /// channel reads through `mfc`. Err says why it stopped before it returned.
    pub fn call(&mut self, job: usize, mfc: &mut ReplayMfc) -> Result<(), String> {
        let Some(Some(j)) = JOBS.get(job) else {
            return Err("no lifted code".into());
        };
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        self.start = Some(j.fun);
        self.job = tables().jobs[job].as_ref();
        self.mfc = std::ptr::from_mut(mfc).cast();
        self.why.clear();
        self.ctx.image_id = 0;
        self.ctx.event_status.store(0, Ordering::Relaxed);
        self.ctx.pc = j.at;
        let c = (&raw mut *self).cast::<SpuCtx>();
        // SAFETY: this run's context, which starts it; as the job's own caller leaves it:
        // inside one call, interrupts off. No other run is in progress. A stop unwinds through
        // the lifted frames, which build.rs compiles with unwind tables and which own nothing.
        let end = unsafe {
            *field(c, HOST_DEPTH) = 1;
            *field(c, STEPS) = 1;
            *field(c, INT_ENABLE) = 0;
            lh_g_spu_trampoline_fn = None;
            let end = catch_unwind(AssertUnwindSafe(|| enter(c)));
            lh_g_spu_trampoline_fn = None;
            end
        };
        match end {
            Ok(()) => Ok(()),
            Err(e) if e.is::<Stopped>() => Err(std::mem::take(&mut self.why)),
            Err(_) => Err("replay panicked".into()),
        }
    }
}

unsafe fn enter(c: *mut SpuCtx) {
    // SAFETY: from `Run::call`, with a job that has code.
    unsafe {
        let ret = (*c).gpr[0][0];
        (*run(c)).start.expect("set by `Run::call`")(c);
        lh_spu_drain_call_full(c, ret);
    }
}

const fn run(c: *mut SpuCtx) -> *mut Run {
    c.cast()
}

/// Ends the run with a reason.
unsafe fn stop(c: *mut SpuCtx, why: &str, a: u32) -> ! {
    // SAFETY: a run's context.
    unsafe { (*run(c)).why = format!("{why} ({a:#x}) at pc {:05X}", (*c).pc & LS_MASK) };
    resume_unwind(Box::new(Stopped))
}

/// The function at the pc: the job's, or an overlay's that local store holds there now.
unsafe fn lookup(c: *mut SpuCtx) -> Fun {
    // SAFETY: a run's context.
    unsafe {
        let pc = (*c).pc & LS_MASK;
        let slot = (pc >> 2) as usize;
        if let Some(f) = (*run(c)).job.and_then(|t| t[slot]) {
            return f;
        }
        let ls = std::slice::from_raw_parts((*c).ls, LS_SIZE);
        overlay(ls, pc)
            .and_then(|o| tables().overlays[o][slot])
            .unwrap_or_else(|| stop(c, "branch to an address with no lifted function", (*c).pc))
    }
}

/// How much of an overlay identifies it: its code comes first, and data after the code may have
/// changed since it was loaded.
const ID_BYTES: usize = 512;
/// The overlay header, which the loader fills in (its first words and the `DEADDEAD`
/// placeholders at 0x28 differ in local store from the EBOOT's bytes), so the comparison starts
/// after it.
const HEADER: usize = 48;

/// Which overlay local store holds where `pc` points.
fn overlay(ls: &[u8], pc: u32) -> Option<usize> {
    OVERLAYS.iter().position(|&(base, bytes, _)| {
        let (b, n) = (base as usize, bytes.len().min(ID_BYTES));
        (base..base + bytes.len() as u32).contains(&pc)
            && n > HEADER
            && b + n <= ls.len()
            && ls[b + HEADER..b + n] == bytes[HEADER..n]
    })
}

#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn lh_spu_indirect_branch(c: *mut SpuCtx) {
    // SAFETY: called by lifted code with its context.
    unsafe { lookup(c)(c) }
}

/// Runs queued transfers until the call returns to `ret`.
#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn lh_spu_drain_call_full(c: *mut SpuCtx, ret: u32) {
    // SAFETY: as above.
    unsafe {
        for _ in 0..MAX_HOPS {
            if let Some(f) = lh_g_spu_trampoline_fn {
                lh_g_spu_trampoline_fn = None;
                f(c);
            } else if ((*c).pc ^ ret) & LS_MASK == 0 {
                return;
            } else {
                lookup(c)(c);
            }
        }
        stop(c, "call never returned to", ret)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn lh_spu_depth_guard(c: *mut SpuCtx) {
    // SAFETY: as above.
    unsafe {
        let depth: u32 = *field(c, HOST_DEPTH);
        if depth >= MAX_DEPTH {
            stop(c, "call depth", depth)
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn lh_spu_img_restore(c: *mut SpuCtx, image: c_int) {
    // SAFETY: as above.
    unsafe { (*c).image_id = image }
}

#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn lh_spu_stop(c: *mut SpuCtx) {
    // SAFETY: as above.
    unsafe { stop(c, "stop", *field(c, STOP_CODE)) }
}

#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn lh_spu_halt(c: *mut SpuCtx) {
    // SAFETY: as above.
    unsafe { stop(c, "halt", 0) }
}

/// The runtime's 16-byte register value, passed as two words; channels use the first.
#[repr(C)]
#[derive(Clone, Copy)]
union Quad {
    w: [u32; 4],
    d: [u64; 2],
}

const fn word(v: u32) -> Quad {
    Quad { w: [v, 0, 0, 0] }
}

#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn lh_spu_wrch(c: *mut SpuCtx, ch: u32, v: Quad) {
    // SAFETY: as above; every bit pattern is a word.
    unsafe {
        let (v, x) = (v.w[0], &mut *c);
        match ch {
            16 => x.mfc_lsa = v,
            17 => x.mfc_eah = v,
            18 => x.mfc_eal = v,
            19 => x.mfc_size = v,
            20 => x.mfc_tag = v & 0x1F,
            21 => dma(run(c), v),
            22 => x.mfc_tag_mask = v,
            1 => *field(c, EVENT_MASK) = v,
            // The tag update and the event acknowledge: every transfer is already done, and
            // events come from the recording.
            23 | 2 => {}
            _ => stop(c, "channel write with no replay", ch),
        }
    }
}

/// An MFC command, answered from the recording.
unsafe fn dma(r: *mut Run, cmd: u32) {
    // SAFETY: the run's context and local store, and the `ReplayMfc` its caller lent, used by
    // this thread only.
    let (c, mfc, ls) = unsafe { (&(*r).ctx, &mut *(*r).mfc, Ls::from_ptr((*r).ctx.ls)) };
    mfc.dma(
        &ls,
        c.mfc_lsa & LS_MASK,
        c.mfc_eal,
        c.mfc_size,
        c.mfc_tag,
        cmd,
    );
}

#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn lh_spu_rdch(c: *mut SpuCtx, ch: u32) -> Quad {
    // SAFETY: as above.
    unsafe {
        match ch {
            // The tag status and mask: every tag asked about is done.
            24 | 12 => word((*c).mfc_tag_mask),
            _ => match (*(*run(c)).mfc).chan(ch) {
                Some(v) => word(v),
                None => stop(c, "channel read not recorded here", ch),
            },
        }
    }
}

/// The tag update channel is always free: every transfer is already done (tie render polls it
/// before each write to it).
#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn lh_spu_rchcnt(c: *mut SpuCtx, ch: u32) -> u32 {
    if ch == 23 {
        return 1;
    }
    // SAFETY: as above.
    unsafe { stop(c, "channel count with no replay", ch) }
}

/// The loop kernels the lifted code calls (games/acit/rust/acit-lift, `NATIVE_LOOPS`): the
/// engine's own, so the replay checks them against the recordings.
macro_rules! forward {
    ($($name:ident => $kernel:ident),* $(,)?) => {$(
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $name(ls: *mut u8, gpr: *mut [u32; 4], int_enable: u32) -> c_int {
            // SAFETY: called by lifted code, as the engine's kernel entry is.
            unsafe { aphelion_engine::ffi::$kernel(ls, gpr, int_enable) }
        }
    )*};
}
forward!(
    lh_aph_tie_list => aph_tie_list,
    lh_aph_tie_filter => aph_tie_filter,
    lh_aph_tie_cull => aph_tie_cull,
    lh_aph_tie_box => aph_tie_box,
    lh_aph_narrow_xform => aph_narrow_xform,
    lh_aph_narrow_gather => aph_narrow_gather,
    lh_aph_narrow_mesh => aph_narrow_mesh,
    lh_aph_narrow_mesh_check => aph_narrow_mesh_check,
    lh_aph_narrow_closest => aph_narrow_closest,
    lh_aph_narrow_capsule => aph_narrow_capsule,
    lh_aph_narrow_tri => aph_narrow_tri,
    lh_aph_narrow_tris => aph_narrow_tris,
    lh_aph_narrow_rays => aph_narrow_rays,
    lh_aph_narrow_sphere => aph_narrow_sphere,
    lh_aph_narrow_box => aph_narrow_box,
    lh_aph_narrow_path => aph_narrow_path,
    lh_aph_vtx_xform => aph_vtx_xform,
    lh_aph_vtx_cull => aph_vtx_cull,
);

// The recorder's wrapper, switched off.
#[unsafe(no_mangle)]
static lh_g_aph_record: AtomicI32 = AtomicI32::new(0);
#[unsafe(no_mangle)]
const extern "C" fn lh_aph_record_begin(
    _job: c_int,
    _spu: *mut c_void,
    _ls: *const u8,
    _gpr: *const u32,
    _entry: u32,
) -> c_int {
    0
}
#[unsafe(no_mangle)]
const extern "C" fn lh_aph_record_end(_job: c_int, _ls: *const u8, _gpr: *const u32, _on: c_int) {}

// The broad phase's hand-over (`jobs::bp_pipe`): the work stays where the lifted code has it.
#[unsafe(no_mangle)]
const extern "C" fn lh_aph_bp_defer(
    _spu: *mut c_void,
    _ls: *const u8,
    _gpr: *const u32,
    _at: u32,
) -> c_int {
    0
}
#[unsafe(no_mangle)]
const extern "C" fn lh_aph_bp_items(_spu: *mut c_void, _ls: *mut u8) -> u32 {
    0x7700
}
#[unsafe(no_mangle)]
const extern "C" fn lh_aph_bp_flush(_spu: *mut c_void, _ls: *mut u8, _gpr: *const u32) {}

/// The entries of the engine's whole-function kernels, by the names the lifted sources use
/// (build.rs): each declines, so the lifted code itself runs.
macro_rules! declined {
    (batch: $($batch:ident)*; check: $($check:ident)*;) => {
        $(
            #[unsafe(no_mangle)]
            const extern "C" fn $batch(_: *mut c_void, _: *mut u8, _: *mut u32, _: u32) -> c_int {
                0
            }
        )*
        $(
            #[unsafe(no_mangle)]
            const extern "C" fn $check(_: *mut c_void, _: *const u8, _: *const u32) {}
        )*
    };
}
include!(concat!(env!("OUT_DIR"), "/declined.rs"));
