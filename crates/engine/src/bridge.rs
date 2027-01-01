//! The engine's side of the runtime: what the kernels, the recorders and the straight-line
//! PPU interpreter need from ps3recomp that Rust can't name through a crate (was
//! the C file it replaced).
//!
//! A lifted SPU job function patched by rust/acit-lift lift-spu-jobs calls its Rust kernel
//! first. The kernel reads and writes the job's local store and registers directly and issues
//! its DMA through [`aph_spu_dma`] and [`aph_spu_wait_all`], which make the same channel
//! writes as the lifted code, so the runtime's MFC does exactly what it would for the SPU
//! code (coherency notices, put hooks and all).
//!
//! Only `ppu_straight_run` keeps a C symbol (the lifter emits calls to it); everything else is
//! called from Rust alone and is plain Rust.

use std::ffi::{c_int, c_long, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};

use perihelion_runtime::spu::ls::{LS_SIZE, View};
use perihelion_runtime::spu::mfc::direct;

use crate::ppu_native::Ctx;

/// ps3recomp's `u128`: a 16-byte union of integer arrays, 8-byte aligned, passed and returned
/// by value as C passes that union.
#[repr(C)]
#[derive(Clone, Copy)]
union U128 {
    d: [u64; 2],
    w: [u32; 4],
}

impl U128 {
    /// A channel word: the value in the first word, the rest zero.
    const fn word(v: u32) -> Self {
        Self { w: [v, 0, 0, 0] }
    }
    fn first(self) -> u32 {
        // SAFETY: every bit pattern is a valid [u32; 4].
        unsafe { self.w[0] }
    }
}

/// `spu_channel` (runtime/spu/spu_context.h): only sized here. Its lock is a C `long`, four
/// bytes on Windows and eight on the other 64-bit hosts.
#[repr(C)]
struct Channel {
    value: u32,
    count: u32,
    q: [u32; 64],
    head: u32,
    lock: c_long,
}

/// `spu_context` up to the MFC registers the DMA functions set, laid out as C lays it out
/// (Perihelion's crates/runtime/src/spu/mfc/ctx.rs mirrors the same prefix, and spu_dma.h
/// asserts its offsets on LP64 hosts).
#[repr(C, align(16))]
struct SpuCtx {
    gpr: [[u32; 4]; 128],
    ls_store: [u8; LS_SIZE],
    ls: *mut u8,
    pc: u32,
    status: u32,
    stop_code: u32,
    spu_id: u32,
    spu_group_id: u32,
    image_id: c_int,
    park_on_empty_inmbox: c_int,
    decrementer: u32,
    dec_base_ns: u64,
    srr0: u32,
    event_status: u32,
    event_mask: u32,
    ch_out_mbox: Channel,
    ch_in_mbox: Channel,
    rcv_evt: [u32; 4],
    rcv_evt_n: c_int,
    rcv_evt_i: c_int,
    ch_out_intr_mbox: Channel,
    ch_sig_notify: [Channel; 2],
    mfc_lsa: u32,
    mfc_eah: u32,
    mfc_eal: u32,
    mfc_size: u32,
    mfc_tag: u32,
    mfc_tag_mask: u32,
}

#[cfg(all(not(windows), target_pointer_width = "64"))]
const _: () = {
    assert!(std::mem::offset_of!(SpuCtx, ls) == 0x4_0800);
    assert!(std::mem::offset_of!(SpuCtx, mfc_lsa) == 0x4_0DD0);
};

/// The MFC channels (runtime/spu/spu_context.h).
mod ch {
    pub const LSA: u32 = 16;
    pub const EAL: u32 = 18;
    pub const SIZE: u32 = 19;
    pub const TAG_ID: u32 = 20;
    pub const CMD: u32 = 21;
    pub const WR_TAG_MASK: u32 = 22;
    pub const WR_TAG_UPDATE: u32 = 23;
    pub const RD_TAG_STAT: u32 = 24;
}

/// `ppu_inl_cfg` (ppu_recomp.h): the lifted code's guest window, set before any lifted code
/// runs and never again.
#[repr(C)]
struct InlCfg {
    base: *mut u8,
    span: u64,
    lo: u32,
    hole: u32,
}

/// One entry of the lift's function table (ppu_recomp.h `func_entry`).
#[repr(C)]
struct FuncEntry {
    addr: u64,
    func: Option<LiftedFn>,
    name: *const u8,
}

/// A lifted PPU function.
pub type LiftedFn = unsafe extern "C" fn(*mut Ctx);
type PutHook = unsafe extern "C" fn(u32, u32);

unsafe extern "C" {
    fn spu_rdch(ctx: *mut c_void, channel: u32) -> U128;
    fn spu_wrch(ctx: *mut c_void, channel: u32, value: U128);
    /// Nonzero while the channel history records writes: the MFC registers then go through
    /// `spu_wrch` as well, so the history sees them.
    static g_spu_chhist_wr: AtomicI32;
    static vm_base: *mut u8;

    fn spu_coh_is_reserved(addr: u32) -> c_int;
    fn spu_coh_notify_write_except(ea: u32, own: *const c_void);
    fn spu_lockline_lock();
    fn spu_lockline_unlock();
    /// Perihelion `spu::coherency`: a soft line is entered before a PPU copy into it.
    fn spu_coh_soft_enter_impl(ea: u32, n: u32);
    /// Read with acquire and written with release by both sides.
    static g_spu_put_hook: AtomicPtr<c_void>;
    static g_spu_xfer_hook: AtomicPtr<c_void>;
    static g_spu_chan_hook: AtomicPtr<c_void>;

    /// Perihelion ppu/dispatch.rs: the cross-fragment transfers a lifted call left in ctx->tramp.
    fn ppu_tramp_drain(ctx: *mut c_void);
    static ppu_inl_cfg: InlCfg;
    static g_spu_coh_bits: *const u8;
    static mut g_ps3_icall_observer: *const c_void;

    static function_table: [FuncEntry; 0];
    static function_table_count: u64;

    fn vm_read8(a: u64) -> u8;
    fn vm_read16(a: u64) -> u16;
    fn vm_read32(a: u64) -> u32;
    fn vm_read64(a: u64) -> u64;
    fn vm_write8(a: u64, v: u8);
    fn vm_write16(a: u64, v: u16);
    fn vm_write32(a: u64, v: u32);
    fn vm_write64(a: u64, v: u64);
}

fn chhist_wr() -> bool {
    // SAFETY: a runtime global, read as C reads it (relaxed).
    unsafe { g_spu_chhist_wr.load(Ordering::Relaxed) != 0 }
}

/// Whether native jobs use the game's memory directly: their transfers skip the SPU's channels, and
/// a job reads in place what it can. `APH_NATIVE_JOB_MEMORY=0` has them go the SPU's way.
pub fn native_job_memory() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("APH_NATIVE_JOB_MEMORY").as_deref() != Ok("0"))
}

/// Main memory for a native job to read in place of a GET, when it can.
///
/// # Safety
/// As [`aph_spu_dma`].
pub unsafe fn aph_spu_view(c: *mut c_void, ea: u32, size: u32) -> Option<View> {
    // SAFETY: the caller's own context, on its own thread.
    native_job_memory().then(|| unsafe { direct::view(c.cast(), ea, size) })?
}

/// A DMA command as the lifted code issues it: the MFC registers, then the command.
///
/// # Safety
/// `c` is the calling SPU thread's `spu_context`.
pub unsafe fn aph_spu_dma(c: *mut c_void, lsa: u32, eal: u32, size: u32, tag: u32, cmd: u32) {
    // SAFETY: the caller's own context, on its own thread.
    unsafe {
        if native_job_memory() && direct::transfer(c.cast(), lsa, eal, size, tag, cmd) {
            return;
        }
        if chhist_wr() {
            spu_wrch(c, ch::LSA, U128::word(lsa));
            spu_wrch(c, ch::EAL, U128::word(eal));
            spu_wrch(c, ch::SIZE, U128::word(size));
            spu_wrch(c, ch::TAG_ID, U128::word(tag));
        } else {
            let ctx = c.cast::<SpuCtx>();
            (*ctx).mfc_lsa = lsa;
            (*ctx).mfc_eal = eal;
            (*ctx).mfc_size = size;
            (*ctx).mfc_tag = tag & 0x1F;
        }
        spu_wrch(c, ch::CMD, U128::word(cmd));
    }
}

/// A channel read, for a kernel that waits as the lifted code does (jobs::bp_pipe).
///
/// # Safety
/// As [`aph_spu_dma`].
pub unsafe fn aph_spu_rdch(c: *mut c_void, channel: u32) -> u32 {
    // SAFETY: as above.
    unsafe { spu_rdch(c, channel) }.first()
}

/// A channel write, the same way.
///
/// # Safety
/// As [`aph_spu_dma`].
pub unsafe fn aph_spu_wrch(c: *mut c_void, channel: u32, v: u32) {
    // SAFETY: as above.
    unsafe { spu_wrch(c, channel, U128::word(v)) }
}

/// Waits for every tag group in `mask`.
///
/// # Safety
/// As [`aph_spu_dma`].
pub unsafe fn aph_spu_wait_all(c: *mut c_void, mask: u32) {
    // SAFETY: as above.
    unsafe {
        if native_job_memory() && direct::wait_all(c.cast(), mask) {
            return;
        }
        if chhist_wr() {
            spu_wrch(c, ch::WR_TAG_MASK, U128::word(mask));
        } else {
            (*c.cast::<SpuCtx>()).mfc_tag_mask = mask;
        }
        spu_wrch(c, ch::WR_TAG_UPDATE, U128::word(2));
        let _ = spu_rdch(c, ch::RD_TAG_STAT);
    }
}

fn arena() -> *mut u8 {
    // SAFETY: set once at start, before any caller here runs.
    unsafe { vm_base }
}

/// Guest memory, for the kernels' check mode.
///
/// # Safety
/// `dst` holds `n` bytes, and `[ea, ea + n)` is guest memory.
pub unsafe fn aph_vm_read(ea: u32, dst: *mut u8, n: u32) {
    // SAFETY: as the caller promises.
    unsafe { std::ptr::copy_nonoverlapping(arena().add(ea as usize), dst, n as usize) }
}

/// The host address of guest address `ea`, for the aspect probe (aspect.rs).
/// # Safety
/// None beyond the arena being set (it is before any caller runs).
pub unsafe fn aph_vm_host(ea: u32) -> *const u8 {
    arena().wrapping_add(ea as usize)
}

/// A guest word (big-endian) straight from the arena, for a job run on a PPU thread.
///
/// # Safety
/// `ea..ea + 4` is guest memory.
pub unsafe fn aph_vm_read32(ea: u32) -> u32 {
    // SAFETY: as the caller promises.
    u32::from_be(unsafe { arena().add(ea as usize).cast::<u32>().read_unaligned() })
}

/// A PUT from a job's host-side local store, run on a PPU thread (APH_INLINE_XFORM): what an
/// SPU PUT to plain guest memory does (spu_dma.h). The copy goes a 128-byte line at a time;
/// into a line an SPU holds a reservation on it happens under the lock-line lock (so it can't
/// land inside an SPU's PUTLLC compare-and-commit) and the lanes are told before the lock
/// goes. Then the title's PUT hook.
///
/// # Safety
/// `src` holds `n` bytes, and `[ea, ea + n)` is guest memory.
pub unsafe fn aph_ppu_put(ea: u32, src: *const u8, n: u32) {
    if n == 0 {
        return;
    }
    let base = arena();
    let end = ea.wrapping_add(n);
    let mut at = ea;
    while at < end {
        let k = ((at & !127) + 128).min(end) - at;
        // SAFETY: inside [ea, ea + n), which the caller vouches for.
        unsafe {
            let (dst, from) = (base.add(at as usize), src.add((at - ea) as usize));
            if spu_coh_is_reserved(at) != 0 {
                spu_lockline_lock();
                spu_coh_soft_enter_impl(at, k);
                std::ptr::copy_nonoverlapping(from, dst, k as usize);
                spu_coh_notify_write_except(at, std::ptr::null());
                spu_lockline_unlock();
            } else {
                std::ptr::copy_nonoverlapping(from, dst, k as usize);
            }
        }
        at += k;
    }
    // SAFETY: a runtime global the GCM layer sets with release.
    let hook = unsafe { g_spu_put_hook.load(Ordering::Acquire) };
    if !hook.is_null() {
        // SAFETY: the runtime only stores PUT hooks there.
        unsafe { std::mem::transmute::<*mut c_void, PutHook>(hook)(ea, n) }
    }
}

/// What the runtime calls after a transfer.
pub type XferHook = extern "C" fn(*const c_void, u32, u32, u32, u32);

/// The transfer hook check mode chained in front of.
static PREV_XFER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Check mode records the lifted run's transfers through the runtime's hook for them (the context,
/// the command, and where in local store and main memory), chained in front of whatever hook is
/// there. The previous hook is saved before ours goes in, so nothing reaches ours with nothing to
/// forward to.
/// # Safety
/// Called before the hook can be needed (check mode sets it up front).
pub unsafe fn aph_xfer_hook_chain(hook: XferHook) {
    // SAFETY: runtime globals, read with acquire and written with release on both sides.
    unsafe {
        PREV_XFER.store(g_spu_xfer_hook.load(Ordering::Acquire), Ordering::Release);
        g_spu_xfer_hook.store(hook as *mut c_void, Ordering::Release);
    }
}

/// Forwards a transfer to the hook [`aph_xfer_hook_chain`] found there.
/// # Safety
/// The transfer it forwards is one the runtime reported.
pub unsafe fn aph_xfer_hook_prev(ctx: *const c_void, cmd: u32, lsa: u32, ea: u32, size: u32) {
    let p = PREV_XFER.load(Ordering::Acquire);
    if !p.is_null() {
        // SAFETY: only transfer hooks are stored there.
        unsafe { std::mem::transmute::<*mut c_void, XferHook>(p)(ctx, cmd, lsa, ea, size) }
    }
}

/// One call as a lifted caller makes it: the function, then any cross-fragment transfers it
/// left pending (DRAIN_TRAMPOLINE). For the PPU call recorder (ppu_record.rs).
///
/// # Safety
/// `f` is a lifted function and `ctx` the calling thread's `ppu_context`.
pub unsafe fn aph_ppu_call(f: unsafe extern "C" fn(*mut c_void), ctx: *mut c_void) {
    // SAFETY: as the caller promises.
    unsafe {
        f(ctx);
        ppu_tramp_drain(ctx);
    }
}

/// The guest arena, and in `*view` the address the lifted code reaches it through (the
/// fastmem view on Apple arm64, the arena itself elsewhere).
///
/// # Safety
/// `view` is writable.
pub unsafe fn aph_ppu_guest(view: *mut *mut u8) -> *mut u8 {
    // SAFETY: ppu_inl_cfg is set before any lifted code runs and never again.
    unsafe { *view = ppu_inl_cfg.base };
    arena()
}

/// The lifted code's guest window for the native PPU functions (ppu_native): the view, its low
/// bound and span, and the arena.
///
/// # Safety
/// The three pointers are writable.
pub unsafe fn aph_ppu_window(view: *mut *mut u8, lo: *mut u32, span: *mut u64) -> *mut u8 {
    // SAFETY: as aph_ppu_guest.
    unsafe {
        *view = ppu_inl_cfg.base;
        *lo = ppu_inl_cfg.lo;
        *span = ppu_inl_cfg.span;
    }
    arena()
}

/// Where the runtime keeps its SPU reservation bitmap pointer.
/// # Safety
/// None: it only takes an address.
pub unsafe fn aph_ppu_coh_bits() -> *const *const u8 {
    &raw const g_spu_coh_bits
}

/// Installs `o` as the indirect-call observer and returns the one it replaces.
///
/// # Safety
/// `o` is null or an observer function; called before the threads it observes call through it.
pub unsafe fn aph_ppu_icall_observer(o: *const c_void) -> *const c_void {
    // SAFETY: a plain runtime global, set as the C side set it.
    unsafe {
        let prev = (&raw const g_ps3_icall_observer).read();
        (&raw mut g_ps3_icall_observer).write(o);
        prev
    }
}

/// The replay recorder (APH_RECORD, record.rs) sees every GET and PUT through the runtime's
/// transfer hook (lock-line commands included), installed when recording starts. Release,
/// pairing with the runtime's acquire load: a hook that sees it installed sees the recorder
/// state set up before it.
/// # Safety
/// `hook` stays valid for as long as the runtime may call it.
pub unsafe fn aph_xfer_hook_set(hook: extern "C" fn(*const c_void, u32, u32, u32, u32)) {
    // SAFETY: a runtime global, written with release.
    unsafe { g_spu_xfer_hook.store(hook as *mut c_void, Ordering::Release) }
}

/// And every channel read with its value (atomic status, events, mailboxes), the same way.
/// # Safety
/// As [`aph_xfer_hook_set`].
pub unsafe fn aph_chan_hook_set(hook: extern "C" fn(*const c_void, u32, u32)) {
    // SAFETY: as above.
    unsafe { g_spu_chan_hook.store(hook as *mut c_void, Ordering::Release) }
}

/// The registers the straight-line interpreter (ppu.rs) works on.
///
/// # Safety
/// `c` is a `ppu_context`; the three out pointers are writable.
pub unsafe fn aph_ppu_regs(
    c: *mut c_void,
    gpr: *mut *mut u64,
    fpr: *mut *mut u64,
    lr: *mut *mut u64,
) {
    let ctx = c.cast::<Ctx>();
    // SAFETY: as the caller promises.
    unsafe {
        *gpr = (&raw mut (*ctx).gpr).cast();
        *fpr = (&raw mut (*ctx).fpr).cast();
        *lr = &raw mut (*ctx).lr;
    }
}

/// A guest load through the runtime's own accessors.
/// # Safety
/// The guest must be running (the accessors read the arena).
pub unsafe fn aph_ppu_load(ea: u32, size: u32) -> u64 {
    let a = u64::from(ea);
    // SAFETY: the runtime's accessors take any guest address.
    unsafe {
        match size {
            1 => u64::from(vm_read8(a)),
            2 => u64::from(vm_read16(a)),
            4 => u64::from(vm_read32(a)),
            _ => vm_read64(a),
        }
    }
}

/// A guest store through the runtime's own accessors.
#[allow(clippy::cast_possible_truncation)] // the store's width
/// # Safety
/// As [`aph_ppu_load`].
pub unsafe fn aph_ppu_store(ea: u32, size: u32, v: u64) {
    let a = u64::from(ea);
    // SAFETY: as aph_ppu_load.
    unsafe {
        match size {
            1 => vm_write8(a, v as u8),
            2 => vm_write16(a, v as u16),
            4 => vm_write32(a, v as u32),
            _ => vm_write64(a, v),
        }
    }
}

/// The lift's function table by guest address, sorted on first use.
fn by_addr() -> &'static [(u32, LiftedFn)] {
    static INDEX: OnceLock<Box<[(u32, LiftedFn)]>> = OnceLock::new();
    INDEX.get_or_init(|| {
        // SAFETY: the lift's table and its length, constant data.
        let table = unsafe {
            std::slice::from_raw_parts(
                (&raw const function_table).cast::<FuncEntry>(),
                usize::try_from(function_table_count).unwrap_or(0),
            )
        };
        let mut v: Vec<(u32, LiftedFn)> = table
            .iter()
            .filter_map(|e| Some((u32::try_from(e.addr).ok()?, e.func?)))
            .collect();
        v.sort_unstable_by_key(|e| e.0);
        v.into_boxed_slice()
    })
}

/// The lifted function that starts at guest address `addr`, if the lift has one.
pub fn lifted(addr: u32) -> Option<LiftedFn> {
    let t = by_addr();
    t.binary_search_by_key(&addr, |e| e.0).ok().map(|i| t[i].1)
}

/// Calls `f` on `ctx` as a lifted caller does: the function, then the transfers it left.
///
/// # Safety
/// `ctx` is the calling thread's context and `f` a lifted function.
pub unsafe fn call_lifted(f: LiftedFn, ctx: *mut Ctx) {
    // SAFETY: as the caller promises.
    unsafe {
        f(ctx);
        ppu_tramp_drain(ctx.cast());
    }
}

/// Calls the lifted function at `target` as a `bl` does (the caller set LR), draining the
/// trampolines after it as the lifted call does. Returns -1 when there is none.
///
/// # Safety
/// `c` is the calling thread's `ppu_context`.
pub unsafe fn aph_straight_call(c: *mut c_void, target: u32) -> i32 {
    match lifted(target) {
        Some(f) => {
            // SAFETY: as the caller promises.
            unsafe { call_lifted(f, c.cast()) };
            0
        }
        None => -1,
    }
}

/// A straight-line PPU function (ppu.rs). The lifter emits a long function with no branch but
/// its calls as one call to this (PS3RECOMP_STRAIGHT_MIN); the engine runs its instructions
/// from guest memory. Aborts if it can't, as the lifted code can't go on without it.
///
/// # Safety
/// `ctx` is the calling thread's `ppu_context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ppu_straight_run(ctx: *mut c_void, start: u32, end: u32) {
    // SAFETY: as the caller promises.
    if unsafe { crate::ffi::aph_ppu_straight(ctx, start, end) } == 0 {
        return;
    }
    std::process::abort();
}
