//! The console runtime as the replayed lifted PPU code sees it (build.rs, src/lib.rs).
//!
//! build.rs compiles this file on its own (no std) and links it into the lifted code's dylib, so
//! the lifted code reaches these symbols as it reaches the game's own: directly, in the same
//! image. Only the object file is linked, not core: nothing here may call into it.
//!
//! Guest memory is one arena the bench owns ([`lh_init`]): the lifted code's inline accesses go
//! straight to it, as they go to the game's fastmem view. Everything the runtime does beyond
//! plain memory -- the accessors' slow paths (the null page, the RSX and SPU windows), system
//! calls, firmware imports, game hooks, the clock -- ends the call as unsupported
//! ([`lh_unsupported`]), since a recorded call that needed it can't be replayed exactly. Indirect
//! calls go to the compiled functions (build.rs's table); a target that isn't compiled in is
//! unsupported too. Store-conditionals are compare-and-swaps on the arena, as the runtime's
//! are when nothing else holds a reservation: the replay is single-threaded.
//!
//! Ending a call: [`lh_call`] keeps the stack pointer its [`enter`] ran with, and [`lh_unwind`]
//! goes back to it. The frames in between are the lifted code's and this file's, none of which
//! owns anything to drop. macOS only, as the bench is; the
//! x86-64 one runs under Rosetta.
#![no_std]
#![allow(non_upper_case_globals)]

use core::arch::{asm, naked_asm};
use core::ffi::{CStr, c_char, c_int, c_void};
use core::mem::offset_of;
use core::ptr;
use core::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};

/// A lifted function; its argument is the PPU context.
type Lifted = unsafe extern "C" fn(*mut Context);

/// The start of ppu_recomp.h's `ppu_context`, as far as this file reads it. build.rs's table
/// asserts the two offsets it uses against the lift's own.
#[repr(C, align(16))]
pub struct Context {
    gpr: [u64; 32],
    fpr: [u64; 32],
    vr: [u128; 32],
    cr: u32,
    lr: u64,
    ctr: u64,
    xer: u32,
    fpscr: u32,
    vscr: u32,
    cia: u64,
    thread_id: u64,
    /// A cross-fragment transfer the last function left for its caller to make.
    tramp: Option<Lifted>,
}
const _: () = assert!(offset_of!(Context, ctr) == 1040 && offset_of!(Context, tramp) == 1080);

/// ppu_recomp.h's `ppu_inl_cfg_t`: plain memory is `[lo, lo + span)`.
#[repr(C)]
pub struct InlineConfig {
    base: *mut u8,
    span: u64,
    lo: u32,
    hole: u32,
}

/// One row of build.rs's table of compiled functions, sorted by address.
#[repr(C)]
pub struct Func {
    addr: u32,
    func: Lifted,
}

unsafe extern "C" {
    static lh_funcs: [Func; 0];
    static lh_nfuncs: usize;
}

/// Guest memory from here up is not plain: the RSX, GCM and SPU windows.
const PLAIN_END: u32 = 0xE000_0000;
/// Nor is the first 64 KB, the null page and what follows it.
const PLAIN_START: u32 = 0x1_0000;
/// The arena with its guard, as src/lib.rs maps it.
const ARENA: usize = (1 << 32) + (1 << 16);

// What the lifted code reads directly. Written by lh_init, before any of it runs.
#[unsafe(no_mangle)]
static mut vm_base: *mut u8 = ptr::null_mut();
#[unsafe(no_mangle)]
static mut ppu_inl_cfg: InlineConfig = InlineConfig {
    base: ptr::null_mut(),
    span: 0,
    lo: PLAIN_START,
    hole: 0,
};
/// The lifted stores' line gate (spu_coh_bitmap.h): no line reserved; lines from `PLAIN_END` up
/// are marked (lh_init), as ppu_inl_cfg_refresh marks them, and end the call there.
#[unsafe(no_mangle)]
static mut ppu_st_slow_g: [u8; 1 << 25] = [0; 1 << 25];
/// Lines a PPU thread has reserved (the lifter's ppu_resv_publish marks them); nothing reads it.
#[unsafe(no_mangle)]
static mut ppu_resv_line_g: [u8; 1 << 22] = [0; 1 << 22];
#[unsafe(no_mangle)]
static mut g_spu_coh_bits: *const u8 = ptr::null();
#[unsafe(no_mangle)]
static mut vm_inline_ok: c_int = 1;
#[unsafe(no_mangle)]
static mut vm_inline_st_ok: c_int = 1;
#[unsafe(no_mangle)]
static mut ppu_vm_size: u32 = 0;
#[unsafe(no_mangle)]
static mut ppu_hle_inject_base: u32 = 0;
#[unsafe(no_mangle)]
static mut g_barrier_sync_watch: u32 = 0;
#[unsafe(no_mangle)]
static mut g_null_sweep_hi: u32 = 0;
/// The recorder's switch: always off here.
#[unsafe(no_mangle)]
static mut g_aph_ppu_record: c_int = 0;

// The running call. One thread replays, so relaxed is enough: these are atomics only because
// the fault handler reads them.
/// The stack pointer to go back to, 0 when no call runs.
static RETURN_SP: AtomicUsize = AtomicUsize::new(0);
/// Why the call ended early.
static WHY: AtomicPtr<c_char> = AtomicPtr::new(ptr::null_mut());
static WHY_ADDR: AtomicU32 = AtomicU32::new(0);

/// How a call ended ([`lh_call`]); src/lib.rs has the third, a stray access.
const RAN: c_int = 0;
const UNSUPPORTED: c_int = 1;

fn trap() -> ! {
    // SAFETY: stops the process.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        asm!("brk #1", options(noreturn))
    }
    // SAFETY: as above.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        asm!("ud2", options(noreturn))
    }
}

/// Ends the running call: it needed something this runtime doesn't have (`why`, static).
#[unsafe(no_mangle)]
extern "C" fn lh_unsupported(why: *const c_char) -> ! {
    WHY.store(why.cast_mut(), Relaxed);
    match RETURN_SP.load(Relaxed) {
        0 => trap(),
        // SAFETY: the running call's `enter`, whose frame is further up this stack.
        sp => unsafe { lh_unwind(sp, UNSUPPORTED) },
    }
}

fn unsupported(why: &'static CStr, addr: u32) -> ! {
    WHY_ADDR.store(addr, Relaxed);
    lh_unsupported(why.as_ptr())
}

/// The accessors' slow paths: the lifted code's inline ones handle plain memory themselves.
macro_rules! accessors {
    ($($read:ident $write:ident $t:ty;)*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $read(ea: u64) -> $t {
            const WHY: &CStr = outside(concat!(stringify!($read), " outside plain memory\0"));
            unsupported(WHY, ea as u32)
        }
        #[unsafe(no_mangle)]
        extern "C" fn $write(ea: u64, _: $t) {
            const WHY: &CStr = outside(concat!(stringify!($write), " outside plain memory\0"));
            unsupported(WHY, ea as u32)
        }
    )*};
}
accessors! {
    vm_read8 vm_write8 u8;
    vm_read16 vm_write16 u16;
    vm_read32 vm_write32 u32;
    vm_read64 vm_write64 u64;
}

const fn outside(text: &'static str) -> &'static CStr {
    match CStr::from_bytes_with_nul(text.as_bytes()) {
        Ok(s) => s,
        Err(_) => c"outside plain memory",
    }
}

/// A lift built with PPU_SO_ALWAYS_ZERO: an instruction that would set XER[SO].
#[unsafe(no_mangle)]
extern "C" fn ppu_so_set_fatal(addr: u32) -> ! {
    unsupported(c"sets XER[SO] (built with PPU_SO_ALWAYS_ZERO)", addr)
}

/// Host address of a guest one.
fn host(ea: u32) -> *mut u8 {
    // SAFETY: reads the pointer lh_init set; every guest address is inside the arena.
    unsafe { vm_base.add(ea as usize) }
}

/// Only reached for a line an SPU holds a reservation on, which never happens here.
#[unsafe(no_mangle)]
unsafe extern "C" fn ppu_vst_coh(ea: u32, src: *const c_void, n: u32) {
    // SAFETY: the caller's `n` bytes, into the arena; a page the recording didn't touch faults.
    unsafe { ptr::copy_nonoverlapping(src.cast(), host(ea), n as usize) }
}

#[unsafe(no_mangle)]
extern "C" fn ppu_stwcx32(ea: u64, expected: u32, val: u32) -> c_int {
    // SAFETY: a guest word, aligned as the instruction requires.
    let word = unsafe { AtomicU32::from_ptr(host(ea as u32).cast()) };
    word.compare_exchange(expected.to_be(), val.to_be(), SeqCst, SeqCst)
        .is_ok()
        .into()
}

#[unsafe(no_mangle)]
extern "C" fn ppu_stdcx64(ea: u64, expected: u64, val: u64) -> c_int {
    // SAFETY: a guest doubleword, aligned as the instruction requires.
    let word = unsafe { AtomicU64::from_ptr(host(ea as u32).cast()) };
    word.compare_exchange(expected.to_be(), val.to_be(), SeqCst, SeqCst)
        .is_ok()
        .into()
}

// Aphelion's hooks in the lift, as they behave switched off (their default, and how the
// recording run ran).

/// The inline transform job (APH_INLINE_XFORM) declines.
#[unsafe(no_mangle)]
extern "C" fn aph_xform_inline_submit(_: u32) -> c_int {
    0
}
#[unsafe(no_mangle)]
extern "C" fn aph_xform_inline_wait(_: u32) {}
/// igPm's push on the timeline (crates/engine igpm.rs): none here. A recording made between
/// 2026-12-04 and 2026-12-29 can differ in the queue a run went to, which the hook then chose.
#[unsafe(no_mangle)]
extern "C" fn acit_igpm_push(_: *mut c_void, _: u32) {}
/// Poll pauses (crates/engine poll.rs): the guest's usleep.
#[unsafe(no_mangle)]
extern "C" fn aph_spin_pause() {}
#[unsafe(no_mangle)]
extern "C" fn aph_poll_pause(_: *mut c_void) -> c_int {
    0
}
#[unsafe(no_mangle)]
extern "C" fn aph_ppu_record(_: *mut c_void, _: u32, _: Lifted, _: u32) {}

/// The compiled function at a guest address, or null.
#[unsafe(no_mangle)]
extern "C" fn lh_lookup(addr: u32) -> Option<Lifted> {
    // SAFETY: build.rs's table and its length.
    let funcs =
        unsafe { core::slice::from_raw_parts((&raw const lh_funcs).cast::<Func>(), lh_nfuncs) };
    let i = funcs.partition_point(|f| f.addr < addr);
    funcs.get(i).filter(|f| f.addr == addr).map(|f| f.func)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ps3_indirect_call_to(ctx: *mut Context, target: u32) {
    match lh_lookup(target) {
        // SAFETY: a lifted function on the caller's context.
        Some(f) => unsafe { f(ctx) },
        None => unsupported(c"indirect call to a function not compiled in", target),
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ps3_indirect_call(ctx: *mut Context) {
    // SAFETY: the lifted code's own context.
    unsafe { ps3_indirect_call_to(ctx, (*ctx).ctr as u32) }
}

/// Makes `arena` (src/lib.rs, `ARENA` bytes) the guest memory.
///
/// # Safety
/// No lifted code runs, and the arena outlives every call.
#[unsafe(no_mangle)]
unsafe extern "C" fn lh_init(arena: *mut u8) {
    // SAFETY: nothing else reads these yet.
    unsafe {
        vm_base = arena;
        ppu_inl_cfg.base = arena;
        ppu_inl_cfg.span = u64::from(PLAIN_END - PLAIN_START);
        let first = (PLAIN_END >> 7) as usize;
        (&raw mut ppu_st_slow_g)
            .cast::<u8>()
            .add(first)
            .write_bytes(1, (1 << 25) - first);
    }
}

/// For the bench's fault handler: whether a fault at `at` is the running call touching guest
/// memory. If so, the stack pointer for [`lh_unwind`], and the call's `addr` is the guest
/// address; 0 for any other fault.
#[unsafe(no_mangle)]
extern "C" fn lh_stray(at: usize) -> usize {
    let sp = RETURN_SP.load(Relaxed);
    // SAFETY: reads the pointer lh_init set.
    let off = at.wrapping_sub(unsafe { vm_base } as usize);
    if sp == 0 || off >= ARENA {
        return 0;
    }
    WHY_ADDR.store(off as u32, Relaxed);
    sp
}

/// One call as a lifted caller makes it: the function, then the cross-fragment transfers it
/// left pending. `RAN`; or what ended it early, with `addr` the guest address it was about and,
/// for `UNSUPPORTED`, `why`.
///
/// # Safety
/// `f` is a lifted function (or keeps to its ABI and owns nothing), `ctx` its context; `why` and
/// `addr` are writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn lh_call(
    f: Lifted,
    ctx: *mut Context,
    why: *mut *const c_char,
    addr: *mut u32,
) -> c_int {
    WHY.store(ptr::null_mut(), Relaxed);
    WHY_ADDR.store(0, Relaxed);
    // SAFETY: the caller's promise. An early end leaves only frames with nothing to drop.
    unsafe {
        (*ctx).tramp = None;
        let end = enter(f, ctx, RETURN_SP.as_ptr());
        RETURN_SP.store(0, Relaxed);
        if end != RAN {
            (*ctx).tramp = None;
            *why = WHY.load(Relaxed);
            *addr = WHY_ADDR.load(Relaxed);
        }
        end
    }
}

unsafe extern "C" fn run(f: Lifted, ctx: *mut Context) {
    // SAFETY: lh_call's caller's promise.
    unsafe {
        f(ctx);
        while let Some(next) = (*ctx).tramp.take() {
            next(ctx);
        }
    }
}

/// Saves what the ABI says a call keeps, leaves the stack pointer in `sp` and runs the call.
/// Returns `RAN`, or what [`lh_unwind`] was given.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn enter(f: Lifted, ctx: *mut Context, sp: *mut usize) -> c_int {
    naked_asm!(
        "stp x29, x30, [sp, #-160]!",
        "stp x19, x20, [sp, #16]",
        "stp x21, x22, [sp, #32]",
        "stp x23, x24, [sp, #48]",
        "stp x25, x26, [sp, #64]",
        "stp x27, x28, [sp, #80]",
        "stp d8, d9, [sp, #96]",
        "stp d10, d11, [sp, #112]",
        "stp d12, d13, [sp, #128]",
        "stp d14, d15, [sp, #144]",
        "mov x29, sp",
        "str x29, [x2]",
        "bl {run}",
        "mov x0, sp",
        "mov w1, #{ran}",
        "b {unwind}",
        run = sym run,
        ran = const RAN,
        unwind = sym lh_unwind,
    )
}

/// Returns `end` from the [`enter`] whose stack pointer is `sp`.
#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
#[unsafe(naked)]
unsafe extern "C" fn lh_unwind(sp: usize, end: c_int) -> ! {
    naked_asm!(
        "mov sp, x0",
        "mov w0, w1",
        "ldp x19, x20, [sp, #16]",
        "ldp x21, x22, [sp, #32]",
        "ldp x23, x24, [sp, #48]",
        "ldp x25, x26, [sp, #64]",
        "ldp x27, x28, [sp, #80]",
        "ldp d8, d9, [sp, #96]",
        "ldp d10, d11, [sp, #112]",
        "ldp d12, d13, [sp, #128]",
        "ldp d14, d15, [sp, #144]",
        "ldp x29, x30, [sp], #160",
        "ret",
    )
}

/// As the arm64 one. Six registers and 8 bytes keep the stack 16-byte aligned at the call.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn enter(f: Lifted, ctx: *mut Context, sp: *mut usize) -> c_int {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "sub rsp, 8",
        "mov [rdx], rsp",
        "call {run}",
        "mov rdi, rsp",
        "mov esi, {ran}",
        "jmp {unwind}",
        run = sym run,
        ran = const RAN,
        unwind = sym lh_unwind,
    )
}

/// As the arm64 one.
#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
#[unsafe(naked)]
unsafe extern "C" fn lh_unwind(sp: usize, end: c_int) -> ! {
    naked_asm!(
        "mov rsp, rdi",
        "mov eax, esi",
        "add rsp, 8",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}
