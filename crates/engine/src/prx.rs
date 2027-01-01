//! The firmware library a build may carry lifted, libsre (SPURS), for any game.

use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicPtr, Ordering};

unsafe extern "C" {
    fn ppu_register_function(addr: u64, f: unsafe extern "C" fn(*mut c_void));
    fn prx_load_module(
        m: *const c_void,
        reg: extern "C" fn(u32, unsafe extern "C" fn(*mut c_void)),
    ) -> PrxLoadResult;
    fn prx_export_registry_count() -> u32;
}

#[repr(C)]
struct PrxLoadResult {
    ok: c_int,
    funcs_registered: u32,
    base: u32,
    image_size: u32,
}

/// The lifted libsre's `prx_module`, offered by the generated `prx/libsre_module.c` (rust/acit-lift
/// lift-libsre) when the build has it; null means HLE cellSpurs.
static LIBSRE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// The generated module file's constructor hands its module over (before `main`).
#[unsafe(no_mangle)]
pub extern "C" fn aph_prx_offer(m: *const c_void) {
    // Release: the module's fields were written before this.
    LIBSRE.store(m.cast_mut(), Ordering::Release);
}

extern "C" fn prx_register(guest: u32, host: unsafe extern "C" fn(*mut c_void)) {
    // SAFETY: a runtime call registering a lifted function.
    unsafe { ppu_register_function(u64::from(guest), host) }
}

/// The boot, once the lifted function table and the arena are live and before the HLE table
/// is filled.
pub fn load() {
    let m = LIBSRE.load(Ordering::Acquire);
    if m.is_null() {
        println!("[prx] libsre not lifted -- using HLE cellSpurs");
        return;
    }
    if std::env::var_os("APH_HLE_SPURS").is_some() {
        println!("[prx] APH_HLE_SPURS set -- skipping real libsre");
        return;
    }
    // SAFETY: `m` is the generated module, alive for the whole run.
    let r = unsafe { prx_load_module(m, prx_register) };
    // SAFETY: a runtime query.
    let n = unsafe { prx_export_registry_count() };
    println!(
        "[prx] libsre LLE: ok={} funcs={} base=0x{:08X} size=0x{:X} exports={n}",
        r.ok, r.funcs_registered, r.base, r.image_size
    );
}
