use super::*;

// ---- straight-line PPU functions (crate::ppu) ----------------------------------------------

use crate::bridge::{aph_ppu_load, aph_ppu_regs, aph_ppu_store, aph_straight_call};

/// The guest as C hands it over: the context's registers, read and written in place (the
/// lifted callees change them between steps), and the runtime's memory and function table.
/// Nothing here has a destructor, so a guest longjmp through a call (Lua's error handling)
/// unwinds no Rust state.
struct CGuest {
    ctx: *mut c_void,
    gpr: *mut u64,
    fpr: *mut u64,
    lr: *mut u64,
}

// SAFETY (every method): `gpr` and `fpr` point at the context's 32-entry arrays and `lr` at
// its link register (aph_ppu_regs), alive for the whole run, and register numbers are 5-bit
// fields of the instruction, below 32. No Rust reference into the context is held across a
// call into C.
impl crate::ppu::Guest for CGuest {
    fn gpr(&self, r: usize) -> u64 {
        unsafe { self.gpr.add(r).read() }
    }
    fn set_gpr(&mut self, r: usize, v: u64) {
        unsafe { self.gpr.add(r).write(v) }
    }
    fn fpr(&self, r: usize) -> u64 {
        unsafe { self.fpr.add(r).read() }
    }
    fn set_fpr(&mut self, r: usize, bits: u64) {
        unsafe { self.fpr.add(r).write(bits) }
    }
    fn lr(&self) -> u64 {
        unsafe { self.lr.read() }
    }
    fn set_lr(&mut self, v: u64) {
        unsafe { self.lr.write(v) }
    }
    fn load(&mut self, ea: u32, size: u32) -> u64 {
        // SAFETY: the runtime's own guest load (vm_read*), as the lifted code makes it.
        unsafe { aph_ppu_load(ea, size) }
    }
    fn store(&mut self, ea: u32, size: u32, v: u64) {
        // SAFETY: the runtime's own guest store (vm_write*), side effects and all.
        unsafe { aph_ppu_store(ea, size, v) }
    }
    fn call(&mut self, target: u32) -> bool {
        // SAFETY: `ctx` is the context the lifted function was called with.
        unsafe { aph_straight_call(self.ctx, target) == 0 }
    }
}

/// Runs the straight-line function at `[start, end)` (bridge.rs ppu_straight_run).
/// Returns 0 when it reached its `blr`; otherwise it has written why to stderr and returns 1.
///
/// # Safety
/// `ctx` is a live `ppu_context` that only this thread uses during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_ppu_straight(ctx: *mut c_void, start: u32, end: u32) -> i32 {
    let (mut gpr, mut fpr, mut lr) = (
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    );
    // SAFETY: fills the three pointers from the live context.
    unsafe { aph_ppu_regs(ctx, &mut gpr, &mut fpr, &mut lr) };
    let mut g = CGuest { ctx, gpr, fpr, lr };
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::ppu::run(&mut g, start, end)
    }));
    let why = match run {
        Ok(Ok(())) => return 0,
        Ok(Err(stop)) => format!("{stop:?}"),
        Err(_) => "panicked".to_string(),
    };
    let _ = writeln!(std::io::stderr(), "[ppu straight] func_{start:08X}: {why}");
    1
}
