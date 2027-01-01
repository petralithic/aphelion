//! igPm's job queue push (A Crack in Time; 1.20 func_00695C70, 1.00 func_00695E84), on the
//! timeline.
//!
//! igPm gives each SPU its own FIFO job queue, and the PPU picks the queue when it pushes a
//! job. Moving FXVis's runs to an idle queue here was worth 3 FPS at 2x on 2026-12-04 and
//! nothing on 2026-12-29, on a Mac or on Windows, so the game's own choice stands (the notes'
//! experiments.md).

use std::ffi::c_void;

use crate::ppu_native::Ctx;

unsafe extern "C" {
    fn ps3_tl(ev: std::ffi::c_char, a: u32, b: u32);
}

/// The push's first line (both lifts): timeline event 'P' (`PS3_TIMELINE`), the submitter, then
/// queue << 24 | the descriptor's low 24 bits. The lifts' hook also passes the TOC word the push
/// loads its base pointer from.
///
/// # Safety
/// `ctx` is the pushing PPU thread's context, on that thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_igpm_push(ctx: *mut c_void, _toc_slot: u32) {
    // SAFETY: the caller's context (see above).
    let ctx = unsafe { &*ctx.cast::<Ctx>() };
    // SAFETY: a plain call into the runtime's timeline (a load and a branch when it's off).
    unsafe {
        ps3_tl(
            b'P' as std::ffi::c_char,
            ctx.lr as u32,
            ((ctx.gpr[4] as u32) << 24) | (ctx.gpr[3] as u32 & 0xFF_FFFF),
        )
    };
}
