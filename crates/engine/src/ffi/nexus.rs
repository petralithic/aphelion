//! Into the Nexus's lifted functions that run in Rust: the entries the lift calls at their heads
//! (acit-lift, `lift-spu-jobs/nexus.rs`). 1 means the function ran, 0 that the lifted code runs.
//! `APH_NATIVE_VTX=0` runs the vertex job's (job_C7CA00) lifted, as A Crack in Time's.

#[cfg(target_arch = "x86_64")]
use crate::vertex_x86::{self, NEXUS};

/// The vertex job's loop (0x120), whole.
///
/// # Safety
/// `ls` is the SPU's local store and `gpr` its 128 registers, both touched only by this thread
/// during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_nexus_vtx_xform(
    ls: *mut u8,
    gpr: *mut [u32; 4],
    int_enable: u32,
) -> i32 {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: the caller's contract.
    return unsafe { leaf(gpr, int_enable, |r| vertex_x86::transform(ls, r, &NEXUS)) };
    #[cfg(not(target_arch = "x86_64"))]
    lifted(ls, gpr, int_enable)
}

/// The vertex job's triangle cull (0x3C0), whole.
///
/// # Safety
/// As for [`aph_nexus_vtx_xform`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_nexus_vtx_cull(
    ls: *mut u8,
    gpr: *mut [u32; 4],
    int_enable: u32,
) -> i32 {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: the caller's contract.
    return unsafe { leaf(gpr, int_enable, |r| vertex_x86::cull(ls, r, &NEXUS)) };
    #[cfg(not(target_arch = "x86_64"))]
    lifted(ls, gpr, int_enable)
}

/// Elsewhere than on x86-64 the lifted function runs.
#[cfg(not(target_arch = "x86_64"))]
fn lifted(_ls: *mut u8, _gpr: *mut [u32; 4], _int_enable: u32) -> i32 {
    0
}

/// Runs `kernel` on the caller's registers, unless its switch is off or the SPU's interrupts are on.
///
/// # Safety
/// As for [`aph_nexus_vtx_xform`].
#[cfg(target_arch = "x86_64")]
unsafe fn leaf(
    gpr: *mut [u32; 4],
    int_enable: u32,
    kernel: impl FnOnce(&mut vertex_x86::Regs) -> bool,
) -> i32 {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let on = || std::env::var("APH_NATIVE_VTX").as_deref() != Ok("0");
    if int_enable != 0 || !*ON.get_or_init(on) {
        return 0;
    }
    // SAFETY: the caller's contract.
    let gpr = unsafe { &mut *gpr.cast::<vertex_x86::Regs>() };
    let run = std::panic::AssertUnwindSafe(|| kernel(gpr));
    std::panic::catch_unwind(run).map_or(0, i32::from)
}
