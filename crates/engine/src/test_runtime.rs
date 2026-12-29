//! The runtime's symbols that only the game links, for this crate's own tests.
//!
//! No test calls them. But the linker keeps a function that a kept one shares a block of globals
//! with, and which do is up to how the compiler splits the crate, so any change could leave the
//! tests without them.

macro_rules! absent {
    ($($name:ident)*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $name() {
            std::process::abort();
        }
    )*};
}

absent! {
    vm_read8 vm_read16 vm_read32 vm_read64
    vm_write8 vm_write16 vm_write32 vm_write64
    ppu_vst_coh ppu_stwcx32
}

#[unsafe(no_mangle)]
static ppu_resv_line_g: [std::sync::atomic::AtomicU8; 1 << 22] =
    [const { std::sync::atomic::AtomicU8::new(0) }; 1 << 22];
