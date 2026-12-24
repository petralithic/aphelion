//! Lifted PPU functions replaced by Rust, one at a time, behind the same interface.
//!
//! A replaced function keeps its lifted body. The lift gives it a first line that asks its
//! Rust entry (`aph_ppu_<name>`, made by `natives!`) first: 1 means the Rust code ran and
//! the lifted body returns at once, 0 that the lifted body runs as before. The rules that
//! add the line are in games/acit: update 1.20's in versions/BCUS98124-1.20-hooks.json, the
//! discs' in rust/acit-lift patch-lift step 31.
//!
//! A replacement has the same guest-visible effects as the lifted code: the same guest
//! memory writes and the same value in every register the lifted code leaves set,
//! volatile ones included, so nothing has to assume which registers its callers read.
//! It reaches guest memory through [`Mem`]: [`Guest`] does what the lifted code's inline
//! accesses do (ppu_recomp.h, `PPU_RECOMP_INLINE_VM`), and [`Shadow`] keeps the writes
//! aside for check mode.
//!
//! Switches (read once per function): `APH_NATIVE_PPU` for every function, and
//! `APH_NATIVE_PPU_<KEY>` for one (`APH_NATIVE_PPU_VEC_POW`), which wins. `0` runs the lifted
//! code, `1` the Rust code, `check` both on the same state: the Rust code on a copy of the
//! registers with its writes held aside, then the lifted code for real, then the two
//! compared (every register, and each byte the Rust code wrote against what the lifted
//! code left there), reported on stderr as `[aph-ppu KEY]` lines. Unset, a function
//! runs in Rust on hosts it has a Rust version for (arm64) and lifted elsewhere.

#[cfg(target_arch = "aarch64")]
pub mod buildcmd;
#[cfg(target_arch = "aarch64")]
pub mod cmdrec;
#[cfg(target_arch = "aarch64")]
pub mod cull;
#[cfg(target_arch = "aarch64")]
pub mod geom;
#[cfg(target_arch = "aarch64")]
pub mod vecmath;
#[cfg(target_arch = "aarch64")]
pub mod vmx;

use std::cell::Cell;
use std::ffi::c_void;
use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

/// The lifted code's `ppu_context`, as far as a replacement reads or writes it
/// (runtime/ppu/ppu_context.h). Vector registers hold their bytes in guest (big-endian)
/// order, as `lvx` loads them.
#[repr(C, align(16))]
pub struct Ctx {
    pub gpr: [u64; 32],
    pub fpr: [f64; 32],
    pub vr: [[u8; 16]; 32],
    pub cr: u32,
    pub lr: u64,
    pub ctr: u64,
    pub xer: u32,
    pub fpscr: u32,
    pub vscr: u32,
    pub cia: u64,
    pub thread_id: u64,
    /// The runtime's padding that keeps the reservation off the registers' cache lines
    /// (games/acit/tools/perihelion/ps3recomp, `resv_pad0`).
    pub resv_pad0: [u8; 128],
    /// The `lwarx` reservation: its address (0 for none) and the value it loaded.
    pub reserve_addr: u64,
    pub reserve_value: u64,
}

const _: () = {
    assert!(std::mem::offset_of!(Ctx, vr) == 512);
    assert!(std::mem::offset_of!(Ctx, cr) == 1024);
    assert!(std::mem::offset_of!(Ctx, lr) == 1032);
    assert!(std::mem::offset_of!(Ctx, xer) == 1048);
    assert!(std::mem::offset_of!(Ctx, vscr) == 1056);
    assert!(std::mem::offset_of!(Ctx, reserve_addr) == 1208);
    assert!(std::mem::offset_of!(Ctx, reserve_value) == 1216);
};

/// VSCR's saturation bit, which `vctsxs` and friends set.
pub const VSCR_SAT: u32 = 1;
/// VSCR's non-Java bit: denormal float inputs and results flush to zero.
pub const VSCR_NJ: u32 = 0x0001_0000;

/// Guest memory as a lifted function sees it. Scalar loads and stores are big-endian and
/// return or take the value; vector loads and stores move 16 raw bytes at a 16-byte aligned
/// address, as `lvx` and `stvx` do.
pub trait Mem {
    fn r8(&mut self, ea: u32) -> u8;
    fn r16(&mut self, ea: u32) -> u16;
    fn r32(&mut self, ea: u32) -> u32;
    fn r64(&mut self, ea: u32) -> u64;
    fn w8(&mut self, ea: u32, v: u8);
    fn w16(&mut self, ea: u32, v: u16);
    fn w32(&mut self, ea: u32, v: u32);
    fn w64(&mut self, ea: u32, v: u64);
    fn vld(&mut self, ea: u32) -> [u8; 16];
    fn vst(&mut self, ea: u32, v: [u8; 16]);
    /// `b` at `ea`: what that many byte stores leave in guest memory, written as a block
    /// where the memory allows it (one coherent store per SPU-reserved line instead of one
    /// per scalar store).
    fn wblock(&mut self, ea: u32, b: &[u8]) {
        for (i, &x) in b.iter().enumerate() {
            self.w8(ea.wrapping_add(i as u32), x);
        }
    }
    /// `lwarx` of `ea`, before the reservation is published: marks the line as one a PPU
    /// thread has reserved (the runtime's `ppu_resv_line_g`), so stores into it break the
    /// reservation. Nothing to do where no other thread stores.
    fn lwarx_mark(&mut self, _ea: u32) {}
    /// `stwcx.` after an `lwarx` of `ea` that loaded `expected` (the reservation already in
    /// the context): stores `v` and returns true while the word still holds `expected`.
    fn stwcx32(&mut self, ea: u32, expected: u32, v: u32) -> bool {
        if self.r32(ea) != expected {
            return false;
        }
        self.w32(ea, v);
        true
    }
}

/// The runtime's out-of-line accessors: the lifted code's slow paths (anything outside
/// ordinary memory, and stores to a line an SPU holds a reservation on).
mod slow {
    unsafe extern "C" {
        pub fn vm_read8(a: u64) -> u8;
        pub fn vm_read16(a: u64) -> u16;
        pub fn vm_read32(a: u64) -> u32;
        pub fn vm_read64(a: u64) -> u64;
        pub fn vm_write8(a: u64, v: u8);
        pub fn vm_write16(a: u64, v: u16);
        pub fn vm_write32(a: u64, v: u32);
        pub fn vm_write64(a: u64, v: u64);
        pub fn ppu_vst_coh(ea: u32, src: *const u8, n: u32);
        pub fn ppu_stwcx32(ea: u64, expected: u32, val: u32) -> i32;
        /// A bit per 128-byte line a PPU thread has ever reserved (Perihelion ppu_loader.cpp).
        pub static ppu_resv_line_g: [std::sync::atomic::AtomicU8; 1 << 22];
    }
}

/// Guest memory through the same window and tests as the lifted code's inline accesses
/// (ppu_recomp.h `ppu_inl_ok`, `ppu_inl_wok`, `ppu_vld`, `ppu_vst`): an access inside
/// `[lo, lo + span)` goes straight to the view, a store also only when no SPU has reserved
/// its 128-byte line, and anything else goes to the runtime.
#[derive(Clone, Copy)]
pub struct Guest {
    /// The lifted code's view of guest memory (`ppu_inl_cfg.base`).
    pub view: *mut u8,
    /// The arena (`vm_base`), which vector accesses use.
    pub arena: *mut u8,
    pub lo: u32,
    pub span: u64,
    /// `g_spu_coh_bits`: one bit per 128-byte line an SPU holds a reservation on, or null.
    pub coh: *const u8,
}

impl Guest {
    #[inline(always)]
    fn ok(&self, ea: u32, n: u64) -> bool {
        u64::from(ea.wrapping_sub(self.lo)) + n <= self.span
    }

    #[inline(always)]
    fn reserved(&self, ea: u32) -> bool {
        if self.coh.is_null() {
            return false;
        }
        let l = ea >> 7;
        // SAFETY: the runtime's bitmap covers every line of the 4 GiB guest space.
        unsafe { (*self.coh.add((l >> 3) as usize) >> (l & 7)) & 1 != 0 }
    }

    #[inline(always)]
    fn wok(&self, ea: u32, n: u64) -> bool {
        self.ok(ea, n) && !self.reserved(ea)
    }
}

macro_rules! guest_rw {
    ($r:ident, $w:ident, $t:ty, $sr:ident, $sw:ident) => {
        #[inline(always)]
        fn $r(&mut self, ea: u32) -> $t {
            if self.ok(ea, size_of::<$t>() as u64) {
                // SAFETY: inside the window the runtime maps for the lifted code.
                <$t>::from_be(unsafe { self.view.add(ea as usize).cast::<$t>().read_unaligned() })
            } else {
                // SAFETY: the runtime's accessor takes any guest address.
                unsafe { slow::$sr(u64::from(ea)) }
            }
        }
        #[inline(always)]
        fn $w(&mut self, ea: u32, v: $t) {
            if self.wok(ea, size_of::<$t>() as u64) {
                // SAFETY: as above.
                unsafe {
                    self.view
                        .add(ea as usize)
                        .cast::<$t>()
                        .write_unaligned(v.to_be())
                }
            } else {
                // SAFETY: as above.
                unsafe { slow::$sw(u64::from(ea), v) }
            }
        }
    };
}

impl Mem for Guest {
    guest_rw!(r8, w8, u8, vm_read8, vm_write8);
    guest_rw!(r16, w16, u16, vm_read16, vm_write16);
    guest_rw!(r32, w32, u32, vm_read32, vm_write32);
    guest_rw!(r64, w64, u64, vm_read64, vm_write64);

    #[inline(always)]
    fn vld(&mut self, ea: u32) -> [u8; 16] {
        // SAFETY: lvx goes straight to the arena, as the lifted code's ppu_vld does.
        unsafe {
            self.arena
                .add(ea as usize)
                .cast::<[u8; 16]>()
                .read_unaligned()
        }
    }

    fn wblock(&mut self, ea: u32, b: &[u8]) {
        let mut at = 0usize;
        while at < b.len() {
            let a = ea.wrapping_add(at as u32);
            // Up to the end of this 128-byte line.
            let n = (128 - (a as usize & 127)).min(b.len() - at);
            let part = &b[at..at + n];
            if !self.ok(a, n as u64) {
                for (i, &x) in part.iter().enumerate() {
                    // SAFETY: the runtime's accessor takes any guest address.
                    unsafe { slow::vm_write8(u64::from(a.wrapping_add(i as u32)), x) };
                }
            } else if self.reserved(a) {
                // SAFETY: the runtime's coherent store: copies, then notifies the line once.
                unsafe { slow::ppu_vst_coh(a, part.as_ptr(), n as u32) };
            } else {
                // SAFETY: inside the window the runtime maps for the lifted code.
                unsafe {
                    std::ptr::copy_nonoverlapping(part.as_ptr(), self.view.add(a as usize), n)
                };
            }
            at += n;
        }
    }

    fn lwarx_mark(&mut self, ea: u32) {
        use std::sync::atomic::Ordering::Relaxed;
        // SAFETY: the runtime's bitmap, a byte per eight lines of the 32-bit space, written
        // only with atomic or.
        let b = unsafe { &slow::ppu_resv_line_g[(ea >> 10) as usize] };
        let bit = 1u8 << ((ea >> 7) & 7);
        if b.load(Relaxed) & bit == 0 {
            b.fetch_or(bit, Relaxed);
        }
    }

    fn stwcx32(&mut self, ea: u32, expected: u32, v: u32) -> bool {
        // SAFETY: the runtime's store-conditional, as the lifted `stwcx.` calls it; it checks
        // the calling thread's context, whose reservation the caller set to `ea`.
        unsafe { slow::ppu_stwcx32(u64::from(ea), expected, v) != 0 }
    }

    #[inline(always)]
    fn vst(&mut self, ea: u32, v: [u8; 16]) {
        if self.reserved(ea) {
            // SAFETY: the runtime's coherent vector store.
            unsafe { slow::ppu_vst_coh(ea, v.as_ptr(), 16) };
        } else {
            // SAFETY: as vld.
            unsafe {
                self.arena
                    .add(ea as usize)
                    .cast::<[u8; 16]>()
                    .write_unaligned(v)
            }
        }
    }
}

/// Check mode's memory: reads see the Rust code's own earlier writes, then guest memory;
/// writes are kept here, byte by byte in order, and never reach the guest.
pub struct Shadow {
    pub guest: Guest,
    pub writes: Vec<(u32, u8)>,
}

impl Shadow {
    fn byte(&mut self, ea: u32) -> u8 {
        if let Some(&(_, b)) = self.writes.iter().rev().find(|&&(a, _)| a == ea) {
            return b;
        }
        self.guest.r8(ea)
    }

    fn read<const N: usize>(&mut self, ea: u32) -> [u8; N] {
        std::array::from_fn(|i| self.byte(ea.wrapping_add(i as u32)))
    }

    fn write(&mut self, ea: u32, b: &[u8]) {
        for (i, &x) in b.iter().enumerate() {
            self.writes.push((ea.wrapping_add(i as u32), x));
        }
    }
}

impl Mem for Shadow {
    fn r8(&mut self, ea: u32) -> u8 {
        self.byte(ea)
    }
    fn r16(&mut self, ea: u32) -> u16 {
        u16::from_be_bytes(self.read(ea))
    }
    fn r32(&mut self, ea: u32) -> u32 {
        u32::from_be_bytes(self.read(ea))
    }
    fn r64(&mut self, ea: u32) -> u64 {
        u64::from_be_bytes(self.read(ea))
    }
    fn w8(&mut self, ea: u32, v: u8) {
        self.write(ea, &[v]);
    }
    fn w16(&mut self, ea: u32, v: u16) {
        self.write(ea, &v.to_be_bytes());
    }
    fn w32(&mut self, ea: u32, v: u32) {
        self.write(ea, &v.to_be_bytes());
    }
    fn w64(&mut self, ea: u32, v: u64) {
        self.write(ea, &v.to_be_bytes());
    }
    fn vld(&mut self, ea: u32) -> [u8; 16] {
        self.read(ea)
    }
    fn vst(&mut self, ea: u32, v: [u8; 16]) {
        self.write(ea, &v);
    }
}

/// One replaced function: its address, its Rust versions and its switch.
pub struct Native {
    /// Its guest address on update 1.20 (the replay bench's recordings are 1.20's).
    pub addr: u32,
    /// Its switch: `APH_NATIVE_PPU_<key>`.
    pub key: &'static str,
    /// What it is in the game.
    pub name: &'static str,
    pub run: fn(&mut Ctx, &mut Guest),
    pub check: fn(&mut Ctx, &mut Shadow),
    mode: AtomicU8,
    checked: AtomicU64,
    different: AtomicU64,
    /// Calls whose registers differed (the rest of `different` differed only in memory).
    reg_different: AtomicU64,
}

const UNSET: u8 = 0;
const LIFTED: u8 = 1;
const NATIVE: u8 = 2;
const CHECK: u8 = 3;

impl Native {
    pub const fn new(
        addr: u32,
        key: &'static str,
        name: &'static str,
        run: fn(&mut Ctx, &mut Guest),
        check: fn(&mut Ctx, &mut Shadow),
    ) -> Self {
        Self {
            addr,
            key,
            name,
            run,
            check,
            mode: AtomicU8::new(UNSET),
            checked: AtomicU64::new(0),
            different: AtomicU64::new(0),
            reg_different: AtomicU64::new(0),
        }
    }

    #[cold]
    fn read_mode(&self) -> u8 {
        let var = |k: String| std::env::var(k).ok();
        let m = match var(format!("APH_NATIVE_PPU_{}", self.key))
            .or_else(|| var("APH_NATIVE_PPU".into()))
            .as_deref()
        {
            Some("0") => LIFTED,
            Some("1") => NATIVE,
            Some("check") => CHECK,
            _ if cfg!(target_arch = "aarch64") => NATIVE,
            _ => LIFTED,
        };
        // Relaxed: every thread computes the same value from the same environment.
        self.mode.store(m, Ordering::Relaxed);
        m
    }

    #[inline(always)]
    fn mode(&self) -> u8 {
        match self.mode.load(Ordering::Relaxed) {
            UNSET => self.read_mode(),
            m => m,
        }
    }
}

thread_local! {
    /// Set while check mode runs a function's lifted body, whose first line asks again.
    static IN_CHECK: Cell<bool> = const { Cell::new(false) };
}

/// The guest window, read once from the runtime (bridge.rs): the runtime
/// sets it before any lifted code runs and never changes it. The reservation bitmap's
/// pointer can appear later, so only where it lives is kept.
struct Window {
    view: usize,
    arena: usize,
    lo: u32,
    span: u64,
    coh: usize,
}

use crate::bridge::{aph_ppu_coh_bits, aph_ppu_window};

fn guest() -> Guest {
    static W: OnceLock<Window> = OnceLock::new();
    let w = W.get_or_init(|| {
        let (mut view, mut lo, mut span) = (std::ptr::null_mut(), 0, 0);
        // SAFETY: the runtime's accessors fill the three values and return the arena.
        let arena = unsafe { aph_ppu_window(&mut view, &mut lo, &mut span) };
        Window {
            view: view as usize,
            arena: arena as usize,
            lo,
            span,
            // SAFETY: a plain address-of in C.
            coh: unsafe { aph_ppu_coh_bits() } as usize,
        }
    });
    // SAFETY: the runtime's own pointer variable. The runtime stores it once, before the
    // bitmap's first bit is set, and the lifted code reads it the same plain way.
    let coh = unsafe { std::ptr::read_volatile(w.coh as *const *const u8) };
    Guest {
        view: w.view as *mut u8,
        arena: w.arena as *mut u8,
        lo: w.lo,
        span: w.span,
        coh,
    }
}

/// What a lifted function's first line calls: 1 when this handled the call (the Rust
/// code ran, or check mode ran both), 0 when the lifted body should run.
///
/// # Safety
/// `ctx` is the calling PPU thread's `ppu_context`, `ctx_size` its size, `lifted` the lifted
/// function itself.
#[inline(always)]
pub unsafe fn enter(
    n: &Native,
    ctx: *mut c_void,
    ctx_size: u32,
    lifted: unsafe extern "C" fn(*mut c_void),
) -> i32 {
    match n.mode() {
        NATIVE => {
            let mut g = guest();
            // SAFETY: the caller's contract; nothing else uses the context meanwhile.
            let c = unsafe { &mut *(ctx as *mut Ctx) };
            no_unwind(n, || (n.run)(c, &mut g));
            1
        }
        CHECK if !IN_CHECK.get() => {
            // SAFETY: the caller's contract.
            unsafe { check(n, ctx, ctx_size, lifted) };
            1
        }
        _ => 0,
    }
}

fn no_unwind(n: &Native, f: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
        let _ = writeln!(std::io::stderr(), "[aph-ppu {}] panicked", n.key);
        std::process::abort();
    }
}

/// Check mode: the Rust code on a copy of the context with its writes held aside, then
/// the lifted body for real, then the two compared.
#[cold]
unsafe fn check(
    n: &Native,
    ctx: *mut c_void,
    ctx_size: u32,
    lifted: unsafe extern "C" fn(*mut c_void),
) {
    let size = ctx_size as usize;
    // SAFETY: the caller's contract: `size` bytes of context.
    let entry: Vec<u8> = unsafe { std::slice::from_raw_parts(ctx as *const u8, size) }.to_vec();
    let mut mine = vec![0u128; size.div_ceil(16)];
    // SAFETY: a copy into a buffer at least as large and 16-byte aligned.
    unsafe { std::ptr::copy_nonoverlapping(entry.as_ptr(), mine.as_mut_ptr() as *mut u8, size) };
    let mut shadow = Shadow {
        guest: guest(),
        writes: Vec::new(),
    };
    no_unwind(n, || {
        // SAFETY: our own buffer, laid out as the context.
        (n.check)(
            unsafe { &mut *(mine.as_mut_ptr() as *mut Ctx) },
            &mut shadow,
        )
    });
    IN_CHECK.set(true);
    // SAFETY: the lifted function on its own context, as its caller made the call.
    unsafe { lifted(ctx) };
    IN_CHECK.set(false);

    // SAFETY: as above.
    let after = unsafe { std::slice::from_raw_parts(ctx as *const u8, size) };
    // SAFETY: as above.
    let mine = unsafe { std::slice::from_raw_parts(mine.as_ptr() as *const u8, size) };
    let mut why = String::new();
    if let Some(i) = (0..size.min(1064)).find(|&i| after[i] != mine[i]) {
        why = format!(" register {}", field(i));
        n.reg_different.fetch_add(1, Ordering::Relaxed);
    }
    // Each byte the Rust code wrote, its last value, against what the lifted code left.
    let mut last: Vec<(u32, u8)> = Vec::with_capacity(shadow.writes.len());
    for &(a, b) in shadow.writes.iter().rev() {
        if !last.iter().any(|&(x, _)| x == a) {
            last.push((a, b));
        }
    }
    last.sort_unstable_by_key(|&(a, _)| a);
    let mut g = shadow.guest;
    // Up to eight differing bytes, so a run can tell where they fall (a function that
    // publishes work to an SPU can see that SPU's later writes here, not its own).
    for (a, b, real) in last
        .iter()
        .map(|&(a, b)| (a, b, g.r8(a)))
        .filter(|&(_, b, real)| b != real)
        .take(8)
    {
        why += &format!(" guest 0x{a:08X} lifted {real:02X} rust {b:02X}");
    }
    let checked = n.checked.fetch_add(1, Ordering::Relaxed) + 1;
    let mut different = n.different.load(Ordering::Relaxed);
    if !why.is_empty() {
        different = n.different.fetch_add(1, Ordering::Relaxed) + 1;
        if different <= 20 {
            let _ = writeln!(
                std::io::stderr(),
                "[aph-ppu {}] call {checked} differs:{why}",
                n.key
            );
        }
    }
    if checked.is_power_of_two() || checked.is_multiple_of(100_000) {
        let _ = writeln!(
            std::io::stderr(),
            "[aph-ppu {}] check: {checked} calls, {different} different, {} in registers ({})",
            n.key,
            n.reg_different.load(Ordering::Relaxed),
            n.name
        );
    }
}

/// A context byte's register, by name.
fn field(off: usize) -> String {
    match off {
        0..256 => format!("r{}", off / 8),
        256..512 => format!("f{}", (off - 256) / 8),
        512..1024 => format!("v{}", (off - 512) / 16),
        1024..1028 => "cr".into(),
        1032..1040 => "lr".into(),
        1040..1048 => "ctr".into(),
        1048..1052 => "xer".into(),
        1052..1056 => "fpscr".into(),
        _ => "vscr".into(),
    }
}

/// Declares the replaced functions: each gets its [`Native`] and its C entry,
/// `aph_ppu_<name>(ctx, ctx_size, lifted)`, and [`NATIVES`] lists them for the replay
/// bench. The Rust versions are written for arm64 (NEON); on other hosts every entry
/// declines and the lifted code runs.
macro_rules! natives {
    ($($addr:literal $key:literal $entry:ident $stat:ident $name:literal => $f:path;)*) => {
        $(
            #[cfg(target_arch = "aarch64")]
            pub static $stat: Native = Native::new($addr, $key, $name, $f, $f);
            /// # Safety
            /// See [`enter`].
            #[unsafe(no_mangle)]
            pub unsafe extern "C" fn $entry(
                ctx: *mut c_void,
                ctx_size: u32,
                lifted: unsafe extern "C" fn(*mut c_void),
            ) -> i32 {
                #[cfg(target_arch = "aarch64")]
                // SAFETY: the caller's contract.
                return unsafe { enter(&$stat, ctx, ctx_size, lifted) };
                #[cfg(not(target_arch = "aarch64"))]
                {
                    let _ = (ctx, ctx_size, lifted);
                    0
                }
            }
        )*
        /// Every replaced function (none off arm64).
        #[cfg(target_arch = "aarch64")]
        pub static NATIVES: &[&Native] = &[$(&$stat),*];
        #[cfg(not(target_arch = "aarch64"))]
        pub static NATIVES: &[&Native] = &[];
    };
}

natives! {
    0x0094A31C "VEC_LOG" aph_ppu_vec_log VEC_LOG "vector ln" => vecmath::log4;
    0x0094A428 "VEC_EXP" aph_ppu_vec_exp VEC_EXP "vector exp" => vecmath::exp4;
    0x0094A51C "VEC_POW" aph_ppu_vec_pow VEC_POW "vector pow" => vecmath::pow4;
    0x005E79C4 "SPHERE_CULL" aph_ppu_sphere_cull SPHERE_CULL "bounding sphere cull" => cull::sphere_cull;
    0x0062A410 "MAT4_MUL" aph_ppu_mat4_mul MAT4_MUL "4x4 matrix product" => geom::mat4_mul;
    0x00623E24 "SPHERE_VISIBLE" aph_ppu_sphere_visible SPHERE_VISIBLE "sphere in view" => geom::sphere_visible;
    0x005552C4 "CMD_RECORD" aph_ppu_cmd_record CMD_RECORD "collision command record" => cmdrec::cmd_record;
    0x0055ABFC "BUILD_CMD" aph_ppu_build_cmd BUILD_CMD "collision command builder" => buildcmd::build_cmd;
}

/// The replaced function at a guest address.
pub fn lookup(addr: u32) -> Option<&'static Native> {
    NATIVES.iter().copied().find(|n| n.addr == addr)
}
