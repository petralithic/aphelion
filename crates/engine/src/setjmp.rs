//! The guest's setjmp and longjmp (Lua's error handling), for any game.
//!
//! patch-lift puts a frame on the host stack around the guest's protected call: its `jmp_buf`
//! first, filled by the lifted code's own setjmp, then registered here under the 16-byte-aligned
//! guest jmp_buf address (the guest routines align it the same way). A guest longjmp to that
//! buffer jumps to the host frame that registered it.

use std::cell::RefCell;
use std::ffi::{c_int, c_void};

thread_local! {
    /// This thread's live frames, innermost last: the host frame and its guest buffer.
    static FRAMES: RefCell<Vec<(usize, u32)>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "C" {
    #[cfg(target_vendor = "apple")]
    #[link_name = "_longjmp"]
    fn host_longjmp(env: *mut c_void, val: c_int) -> !;
    #[cfg(all(windows, target_env = "gnu", target_arch = "x86_64"))]
    #[link_name = "ps3_longjmp"]
    fn host_longjmp(env: *mut c_void, val: c_int) -> !;
    // Everything else uses the C library's pair, as ps3_setjmp.h does (Windows arm64 included).
    #[cfg(not(any(
        target_vendor = "apple",
        all(windows, target_env = "gnu", target_arch = "x86_64")
    )))]
    #[link_name = "longjmp"]
    fn host_longjmp(env: *mut c_void, val: c_int) -> !;
}

/// A protected guest call's host frame, `f`, starts for guest buffer `guest_buf`.
#[unsafe(no_mangle)]
pub extern "C" fn acit_jb_push(f: *mut c_void, guest_buf: u32) {
    let g = guest_buf.wrapping_add(15) & !15;
    FRAMES.with_borrow_mut(|v| v.push((f as usize, g)));
}

/// The protected frame `f` ended normally: it goes, with anything above it (which can only be
/// stale if an inner frame was skipped).
#[unsafe(no_mangle)]
pub extern "C" fn acit_jb_pop(f: *mut c_void) {
    FRAMES.with_borrow_mut(|v| {
        if let Some(i) = v.iter().rposition(|e| e.0 == f as usize) {
            v.truncate(i);
        }
    });
}

/// The guest's longjmp to `guest_buf`: unwinds to the innermost frame registered for it, or
/// aborts when there is none.
#[unsafe(no_mangle)]
pub extern "C" fn acit_longjmp(guest_buf: u32) {
    let g = guest_buf.wrapping_add(15) & !15;
    // The frames above the target are dropped; the borrow ends before the jump.
    let target = FRAMES.with_borrow_mut(|v| {
        let i = v.iter().rposition(|e| e.1 == g)?;
        v.truncate(i + 1);
        Some(v[i].0)
    });
    let Some(f) = target else {
        crate::boot::sys::elog!(
            "[acit] guest longjmp to 0x{guest_buf:08X} with no live setjmp frame"
        );
        std::process::abort();
    };
    // SAFETY: `f` is a live host frame whose first member is the jmp_buf its setjmp filled;
    // nothing in this function owns anything that needs dropping.
    unsafe { host_longjmp(f as *mut c_void, 1) }
}
