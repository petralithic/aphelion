//! The runtime the lifted code runs on here: its calls, returns and indirect branches, and its
//! channels, answered from a recording.
//!
//! Lifted C calls these by the SPU runtime's names, which build.rs renames to `lh_...`, so they
//! can't meet the real runtime's. A [`Run`] starts with the SPU context, so the context the
//! lifted code hands back is the run.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::mem::offset_of;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
#[cfg(lifted_x86)]
use std::sync::atomic::AtomicPtr;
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

/// Code a job loads into local store and calls.
struct Overlay {
    /// The address it was lifted at, and whether it also runs at others.
    base: u32,
    moves: bool,
    /// As it is in the EBOOT, padded to whole lines.
    bytes: &'static [u8],
    register: unsafe extern "C" fn(),
}

// `JOBS`, a slot per recorded function, and `OVERLAYS`.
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
const HOST_DEPTH: usize = offset_of!(SpuCtx, host_depth);
const STEPS: usize = offset_of!(SpuCtx, steps);
/// How far from its lifted address the running overlay is.
const MOVED: usize = HOST_DEPTH - 16;
const INT_ENABLE: usize = offset_of!(SpuCtx, int_enable);
const _: () = {
    assert!(offset_of!(SpuCtx, pc) == 0x4_0808);
    assert!(offset_of!(SpuCtx, event_status) == 0x4_0834);
    // Windows' 32-bit `long` moves all of these together.
    let policy_mode = offset_of!(SpuCtx, policy_mode);
    assert!(cfg!(windows) || policy_mode == 0x4_0E80);
    assert!(offset_of!(SpuCtx, parked) == policy_mode + 0xC0);
    assert!(size_of::<SpuCtx>() == policy_mode + 0xC40);
};

/// # Safety
/// `c` is a live context and `T` the type of the field at `at`.
const unsafe fn field<T>(c: *mut SpuCtx, at: usize) -> *mut T {
    // SAFETY: inside the context.
    unsafe { c.byte_add(at).cast() }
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
/// Set before `main` by code built to reach local store through the context.
#[unsafe(no_mangle)]
static lh_g_spu_ls_in_context: AtomicI32 = AtomicI32::new(0);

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
        overlays: OVERLAYS.iter().map(|o| table(o.register)).collect(),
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
        self.go(job, j.fun, j.at, mfc)
    }

    /// [`Self::call`] for another function of the job's image, or of an overlay it has loaded, by
    /// its address.
    #[cfg(test)]
    pub fn call_at(&mut self, job: usize, at: u32, mfc: &mut ReplayMfc) -> Result<(), String> {
        let table = tables().jobs.get(job).and_then(Option::as_ref);
        let slot = (at >> 2) as usize;
        // SAFETY: the context's own local store, which nothing else writes now.
        let ls = unsafe { std::slice::from_raw_parts(self.ctx.ls, LS_SIZE) };
        self.ctx.pc = at;
        let c = (&raw mut *self).cast::<SpuCtx>();
        // SAFETY: this run's context.
        let loaded = || unsafe { loaded(c, ls, at) };
        let Some(fun) = table.and_then(|t| t[slot]).or_else(loaded) else {
            return Err(format!("no lifted function at {at:05X}"));
        };
        self.go(job, fun, at, mfc)
    }

    fn go(&mut self, job: usize, fun: Fun, at: u32, mfc: &mut ReplayMfc) -> Result<(), String> {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        self.start = Some(fun);
        self.job = tables().jobs[job].as_ref();
        self.mfc = std::ptr::from_mut(mfc).cast();
        self.why.clear();
        self.ctx.image_id = 0;
        self.ctx.event_status.store(0, Ordering::Relaxed);
        self.ctx.pc = at;
        let c = (&raw mut *self).cast::<SpuCtx>();
        // SAFETY: this run's context, which starts it; as the job's own caller leaves it:
        // inside one call, interrupts off. No other run is in progress. A stop unwinds through
        // the lifted frames, which build.rs compiles with unwind tables and which own nothing.
        let end = unsafe {
            *field(c, HOST_DEPTH) = 1;
            *field(c, STEPS) = 1;
            *field(c, INT_ENABLE) = 0;
            (*c).tramp_fn = None;
            #[cfg(lifted_x86)]
            {
                // The helpers' copy of the thread's float mode, as `spu_run_with_halt` sets it.
                spu_xr_rz_g = i32::from(aphelion_engine::jobs::simd::truncates());
            }
            let end = catch_unwind(AssertUnwindSafe(|| enter(c)));
            (*c).tramp_fn = None;
            end
        };
        match end {
            Ok(()) => Ok(()),
            Err(e) if e.is::<Stopped>() => Err(std::mem::take(&mut self.why)),
            Err(_) => Err("replay panicked".into()),
        }
    }
}

#[cfg(lifted_x86)]
unsafe extern "C" {
    static mut spu_xr_rz_g: i32;
}
/// Where the headers leave their way to set that flag; `Run::call` sets it itself.
#[cfg(lifted_x86)]
#[unsafe(no_mangle)]
static lh_g_spu_float_flag: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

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
            *field(c, MOVED) = 0;
            return f;
        }
        let ls = std::slice::from_raw_parts((*c).ls, LS_SIZE);
        loaded(c, ls, pc)
            .unwrap_or_else(|| stop(c, "branch to an address with no lifted function", (*c).pc))
    }
}

/// The function at `pc` of an overlay loaded now, whose place the context is told.
unsafe fn loaded(c: *mut SpuCtx, ls: &[u8], pc: u32) -> Option<Fun> {
    let (o, moved) = overlay(ls, pc)?;
    // SAFETY: a run's context.
    unsafe { *field(c, MOVED) = moved };
    tables().overlays[o][(pc.wrapping_add_signed(-moved) >> 2) as usize]
        .or_else(|| gap(ls, pc).map(|_| across as Fun))
}

/// An instruction the lifter took for data, in front of a jump table's target that it lifted.
enum Skipped {
    /// A call of the next instruction, which finds out where the code is.
    Here(usize),
    /// `ai`.
    Add(usize, usize, i32),
    /// `ilhu`, `ila` and `il` load a splat into a register.
    Load(usize, u32),
    /// `lqd` and `stqd`, by the pointer's register and the offset.
    Read(usize, usize, i32),
    Write(usize, usize, i32),
    /// A branch hint.
    Nothing,
}

/// The instruction at `pc`, if it is one [`across`] knows.
fn gap(ls: &[u8], pc: u32) -> Option<Skipped> {
    let i = u32::from_be_bytes(ls[pc as usize..][..4].try_into().ok()?);
    let (rt, ra) = ((i & 0x7F) as usize, (i >> 7 & 0x7F) as usize);
    let off = ((i as i32) << 8 >> 22) * 16;
    Some(match (i >> 24, i >> 23) {
        (0x1C, _) => Skipped::Add(rt, ra, (i as i32) << 8 >> 22),
        (0x34, _) => Skipped::Read(rt, ra, off),
        (0x24, _) => Skipped::Write(rt, ra, off),
        (_, 0x82) => Skipped::Load(rt, (i >> 7 & 0xFFFF) << 16),
        (_, 0x81) => Skipped::Load(rt, (i << 9) as i32 as u32 >> 16 | sign(i)),
        (0x42 | 0x43, _) => Skipped::Load(rt, i >> 7 & 0x3_FFFF),
        (0x10..=0x13, _) => Skipped::Nothing,
        (0x33, 0x66) if i >> 7 & 0xFFFF == 1 => Skipped::Here(rt),
        _ => return None,
    })
}

/// The upper half of `il`'s value.
const fn sign(i: u32) -> u32 {
    if i >> 22 & 1 == 1 { 0xFFFF_0000 } else { 0 }
}

/// Runs the code at the pc up to the next lifted function, as the game's runtime interprets it.
unsafe extern "C-unwind" fn across(c: *mut SpuCtx) {
    // SAFETY: a run's context, whose store nothing else uses now.
    unsafe {
        loop {
            let pc = (*c).pc & LS_MASK;
            let ls = std::slice::from_raw_parts_mut((*c).ls, LS_SIZE);
            let lifted = overlay(ls, pc).and_then(|(o, moved)| {
                tables().overlays[o][(pc.wrapping_add_signed(-moved) >> 2) as usize]
            });
            if let Some(f) = lifted {
                return f(c);
            }
            let place = |ra: usize, off: i32| {
                ((*c).gpr[ra][0].wrapping_add_signed(off) & LS_MASK & !15) as usize
            };
            match gap(ls, pc) {
                Some(Skipped::Add(rt, ra, n)) => {
                    (*c).gpr[rt] = (*c).gpr[ra].map(|x| x.wrapping_add_signed(n));
                }
                Some(Skipped::Here(rt)) => (*c).gpr[rt] = [pc + 4, 0, 0, 0],
                Some(Skipped::Load(rt, x)) => (*c).gpr[rt] = [x; 4],
                Some(Skipped::Read(rt, ra, off)) => {
                    let at = &ls[place(ra, off)..];
                    (*c).gpr[rt] = std::array::from_fn(|k| {
                        u32::from_be_bytes([at[4 * k], at[4 * k + 1], at[4 * k + 2], at[4 * k + 3]])
                    });
                }
                Some(Skipped::Write(rt, ra, off)) => {
                    let at = place(ra, off);
                    for (k, x) in (*c).gpr[rt].into_iter().enumerate() {
                        ls[at + 4 * k..][..4].copy_from_slice(&x.to_be_bytes());
                    }
                }
                Some(Skipped::Nothing) => {}
                None => stop(c, "an instruction the replay doesn't know", pc),
            }
            (*c).pc = pc + 4;
        }
    }
}

/// How much of an overlay identifies it: its code comes first, and data after the code may have
/// changed since it was loaded. Of several alike that far, the one with the most bytes in common.
const ID_BYTES: usize = 512;
/// The overlay header, which the loader fills in (its first words and the `DEADDEAD`
/// placeholders at 0x28 differ in local store from the EBOOT's bytes), so the comparison starts
/// after it.
const HEADER: usize = 48;

/// The overlay that loads at `base`, as it is in the EBOOT.
#[cfg(test)]
pub fn overlay_at(base: u32) -> Option<&'static [u8]> {
    let found = OVERLAYS.iter().find(|o| o.base == base);
    found.map(|o| o.bytes)
}

/// What [`search`] found for an address, with all of the module's bytes as they were then.
struct Kept {
    found: (usize, i32),
    base: usize,
    bytes: Box<[u8]>,
}

thread_local! {
    static KEPT: RefCell<HashMap<u32, Kept>> = RefCell::default();
}

/// Which overlay local store holds where `pc` points, and how far from its lifted address. A search
/// costs far more than most of what is called, so its answer is kept for as long as every byte
/// of the module is as it was: one loaded over it, or over a part, is searched for again.
fn overlay(ls: &[u8], pc: u32) -> Option<(usize, i32)> {
    let same = |k: &&Kept| ls[k.base..].starts_with(&k.bytes);
    let kept = KEPT.with_borrow(|all| all.get(&pc).filter(same).map(|k| k.found));
    if kept.is_some() {
        return kept;
    }
    let found = search(ls, pc)?;
    let o = &OVERLAYS[found.0];
    let base = o.base.wrapping_add_signed(found.1) as usize;
    let kept = Kept {
        found,
        base,
        bytes: ls[base..][..o.bytes.len()].into(),
    };
    KEPT.with_borrow_mut(|all| all.insert(pc, kept));
    Some(found)
}

/// [`overlay`], by comparing local store with every overlay that could be there.
fn search(ls: &[u8], pc: u32) -> Option<(usize, i32)> {
    let fits = |&(o, base): &(usize, u32)| {
        let bytes = OVERLAYS[o].bytes;
        let b = base as usize;
        let id = HEADER..HEADER + 16;
        // The first bytes settle nearly every place an overlay isn't at.
        if ls
            .get(b..b + bytes.len())
            .is_none_or(|at| at[id.clone()] != bytes[id])
        {
            return false;
        }
        // Its file is padded to whole lines, which the game doesn't load.
        let loaded = bytes.iter().rposition(|x| *x != 0).map_or(0, |i| i + 1);
        let n = loaded.min(ID_BYTES);
        n > HEADER && ls[b + HEADER..b + n] == bytes[HEADER..n]
    };
    let common = |&(o, base): &(usize, u32)| {
        let same = ls[base as usize..]
            .iter()
            .zip(OVERLAYS[o].bytes)
            .skip(HEADER);
        same.take_while(|(a, b)| a == b).count()
    };
    // Where each could be loaded with `pc` inside it.
    let places = |(i, o): (usize, &'static Overlay)| {
        let size = o.bytes.len() as u32;
        let own = (o.base..o.base + size).contains(&pc).then_some(o.base);
        let last = pc & !15;
        let first = (last + 16).saturating_sub(size) & !15;
        let moved = (first..=last).step_by(16).filter(move |&b| b != o.base);
        let moved = moved.filter(move |_| o.moves);
        own.into_iter().chain(moved).map(move |b| (i, b))
    };
    let at = |(o, base): (usize, u32)| (o, base.wrapping_sub(OVERLAYS[o].base) as i32);
    let mut found = OVERLAYS.iter().enumerate().flat_map(places).filter(fits);
    let first = found.next()?;
    let Some(second) = found.next() else {
        return Some(at(first));
    };
    let alike = [first, second].into_iter().chain(found);
    alike.max_by_key(common).map(at)
}

/// Where a job manager asks the SPURS kernel whether another workload should run.
const SELECT: u32 = 0x9D0;

#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn lh_spu_indirect_branch(c: *mut SpuCtx) {
    // SAFETY: called by lifted code with its context.
    unsafe {
        if (*c).pc & LS_MASK == SELECT {
            // As the runtime answers: nothing else wants this SPU.
            (*c).gpr[3] = [0; 4];
            (*c).pc = (*c).gpr[0][0] & LS_MASK;
            return;
        }
        lookup(c)(c)
    }
}

/// A call by address from code that moves, which always links in r0. It runs to its end here: the
/// caller works out where it returns to from where the module is, and only afterwards, when that may
/// be the called module's place.
#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn lh_spu_call_indirect(c: *mut SpuCtx) {
    // SAFETY: called by lifted code with its context.
    unsafe {
        let (ret, moved): (u32, i32) = ((*c).gpr[0][0], *field(c, MOVED));
        lookup(c)(c);
        lh_spu_drain_call_full(c, ret);
        *field(c, MOVED) = moved;
    }
}

/// Runs queued transfers until the call returns to `ret`.
#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn lh_spu_drain_call_full(c: *mut SpuCtx, ret: u32) {
    // SAFETY: as above.
    unsafe {
        let sp = (*c).gpr[1][0];
        for _ in 0..MAX_HOPS {
            let back = ((*c).pc ^ ret) & LS_MASK == 0;
            if let Some(f) = (*c).tramp_fn.take() {
                // A return through another register than r0 is a branch to where the call was.
                let resolver = std::ptr::fn_addr_eq(f, lh_spu_indirect_branch as Fun);
                if back && resolver && (*c).gpr[1][0] >= sp {
                    return;
                }
                f(c);
            } else if back {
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
            #[cfg(test)]
            if TRANSFORMS.with_borrow(Option::is_some) {
                return 0;
            }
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
    lh_aph_narrow_obb => aph_narrow_obb,
    lh_aph_narrow_path => aph_narrow_path,
    lh_aph_vtx_xform => aph_vtx_xform,
    lh_aph_vtx_cull => aph_vtx_cull,
);

/// A local store and the registers at a call.
#[cfg(test)]
pub type Call = (Vec<u8>, aphelion_engine::replay::Regs);

#[cfg(test)]
thread_local! {
    /// While there is a list, no kernel runs in Rust, and it gets every call of the collision
    /// job's vertex transform (0x120), as it starts.
    pub static TRANSFORMS: std::cell::RefCell<Option<Vec<Call>>> =
        const { std::cell::RefCell::new(None) };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn lh_aph_narrow_xform(
    ls: *mut u8,
    gpr: *mut [u32; 4],
    int_enable: u32,
) -> c_int {
    #[cfg(test)]
    if TRANSFORMS.with_borrow_mut(|all| {
        let Some(all) = all else { return false };
        // SAFETY: the lifted code's store and registers, which nothing writes now.
        all.push(unsafe {
            (
                std::slice::from_raw_parts(ls, LS_SIZE).to_vec(),
                *gpr.cast(),
            )
        });
        true
    }) {
        return 0;
    }
    // SAFETY: called by lifted code, as the engine's kernel entry is.
    unsafe { aphelion_engine::ffi::aph_narrow_xform(ls, gpr, int_enable) }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    /// Local store with nothing in it but the overlay `o` at `base`.
    fn load(ls: &mut [u8], o: usize, base: usize) {
        ls[base..][..OVERLAYS[o].bytes.len()].copy_from_slice(OVERLAYS[o].bytes);
    }

    #[test]
    fn a_module_loaded_over_another_is_found() {
        const BASE: usize = 0x2_0000;
        const PC: u32 = BASE as u32 + 0x800;
        let mut ls = vec![0; LS_SIZE];
        // Modules that can go anywhere, reach past the pc and are told from the others there.
        let mut own = Vec::new();
        for (o, module) in OVERLAYS.iter().enumerate() {
            if module.moves && module.bytes.len() > 0x1000 {
                ls.fill(0);
                load(&mut ls, o, BASE);
                if search(&ls, PC).is_some_and(|found| found.0 == o) {
                    own.push(o);
                }
            }
        }
        assert!(own.len() > 1, "{} modules to load", own.len());
        ls.fill(0);
        for pair in own.windows(2) {
            // Each in turn in the same place, asked for twice.
            for o in [pair[0], pair[1], pair[0]] {
                ls.fill(0);
                load(&mut ls, o, BASE);
                let moved = (BASE as u32).wrapping_sub(OVERLAYS[o].base) as i32;
                assert_eq!(overlay(&ls, PC), Some((o, moved)));
                assert_eq!(overlay(&ls, PC), Some((o, moved)));
            }
            // The second over the first's rest, whose head stays.
            load(&mut ls, pair[1], BASE + 0x400);
            assert_eq!(overlay(&ls, PC), search(&ls, PC));
            let moved = (BASE as u32 + 0x400).wrapping_sub(OVERLAYS[pair[1]].base) as i32;
            assert_eq!(overlay(&ls, PC), Some((pair[1], moved)));
        }
    }
}
