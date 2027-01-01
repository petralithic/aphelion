//! The guest address space (was main.cpp's `alloc_guest_vm`): the whole 32-bit PS3 space plus
//! a 64 KB guard, 4 GB-aligned, so every 32-bit guest offset is valid. The flat VM must span
//! every region the PS3 memory map uses, not just the game image: sys_ppu_thread_create puts
//! thread stacks at 0xD0000000.

use std::sync::atomic::{AtomicPtr, Ordering};

/// The full 32-bit guest space and a 64 KB guard.
#[cfg(target_pointer_width = "64")]
pub const VM_SIZE: usize = 0x1_0001_0000;

/// `uint8_t* vm_base`: the guest space's host address, which the runtime and the HLE libraries
/// read. Set once, before any guest or host thread that reads it starts (Release here, plain
/// reads there).
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static vm_base: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());

/// The guest space's base (null before [`alloc`]).
pub fn base() -> *mut u8 {
    vm_base.load(Ordering::Acquire)
}

unsafe extern "C" {
    /// Perihelion ppu/memory.rs: the loader's bounds check; 0 when the whole space is backed.
    static mut ppu_vm_size: u32;
}

/// Reserves the space; false when it could not.
pub fn alloc() -> bool {
    let Some(p) = imp::reserve() else {
        return false;
    };
    vm_base.store(p, Ordering::Release);
    // SAFETY: written before any guest thread; the whole space is backed, so no bounds check.
    unsafe { ppu_vm_size = 0 };
    true
}

#[cfg(all(unix, target_pointer_width = "64"))]
mod imp {
    /// Reserve an 8 GB window inaccessible, then open up only its 4 GB-aligned half, lazily
    /// backed by the OS: only pages the game touches cost anything. A writable 8 GB request is
    /// refused outright by heuristic overcommit on phones with less RAM than that. (calloc's
    /// pointer was never page-aligned, so every mprotect on the guest space failed.)
    /// On an arm64 phone the memory is a memfd: the lifted code reads and writes it through a
    /// second mapping, with no range test (PPU_FASTMEM_LINUX, game/CMakeLists.txt).
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    pub fn reserve() -> Option<*mut u8> {
        let p = perihelion_runtime::ppu::arena::reserve(true);
        (!p.is_null()).then_some(p)
    }

    #[cfg(not(all(target_os = "android", target_arch = "aarch64")))]
    pub fn reserve() -> Option<*mut u8> {
        const SPAN: usize = 1 << 32;
        // SAFETY: an anonymous reservation, trimmed to the aligned span and opened up.
        unsafe {
            let p = libc::mmap(
                std::ptr::null_mut(),
                SPAN * 2,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            );
            if p == libc::MAP_FAILED {
                return None;
            }
            let lo = p as usize;
            let a = (lo + SPAN - 1) & !(SPAN - 1);
            if a > lo {
                libc::munmap(p, a - lo);
            }
            let (tail, end) = (a + SPAN, lo + SPAN * 2);
            if end > tail {
                libc::munmap(tail as *mut libc::c_void, end - tail);
            }
            if libc::mprotect(
                a as *mut libc::c_void,
                SPAN,
                libc::PROT_READ | libc::PROT_WRITE,
            ) != 0
            {
                return None;
            }
            Some(a as *mut u8)
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::VM_SIZE;
    use windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, EXCEPTION_POINTERS,
    };
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc,
        VirtualFree,
    };

    const EXCEPTION_CONTINUE_EXECUTION: i32 = -1;
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
    /// winnt.h; windows-sys has no name for it.
    const MEM_WRITE_WATCH: u32 = 0x0020_0000;

    /// Demand paging: the whole space reserved (no commit), each 64 KB page committed on first
    /// access, so a garbage guest pointer reads zero instead of killing the process. Faults
    /// outside the space fall through untouched.
    unsafe extern "system" fn commit(ep: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system's exception record.
        let rec = unsafe { &*(*ep).ExceptionRecord };
        let base = super::base() as usize;
        if rec.ExceptionCode == EXCEPTION_ACCESS_VIOLATION && base != 0 {
            let fault = rec.ExceptionInformation[1];
            if (base..base + VM_SIZE).contains(&fault) {
                let page = (fault & !0xFFFF) as *const std::ffi::c_void;
                // SAFETY: commits one page inside this process's own reservation.
                if !unsafe { VirtualAlloc(page, 0x10000, MEM_COMMIT, PAGE_READWRITE) }.is_null() {
                    return EXCEPTION_CONTINUE_EXECUTION;
                }
            }
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    /// 4 GB-aligned like the POSIX space: probe an 8 GB window, release it and reserve its
    /// aligned half (again if another thread took the hole). `MEM_WRITE_WATCH` has the OS record
    /// which guest pages get written, by anyone, so the renderer's caches recheck only those
    /// (`APH_NO_WRITE_WATCH=1` drops it).
    pub fn reserve() -> Option<*mut u8> {
        // SAFETY: registers the commit handler first, then reservations of this process's own.
        unsafe {
            AddVectoredExceptionHandler(1, Some(commit));
            let no_ww = std::env::var("APH_NO_WRITE_WATCH")
                .is_ok_and(|v| !v.is_empty() && !v.starts_with('0'));
            let ww = if no_ww { 0 } else { MEM_WRITE_WATCH };
            for _ in 0..16 {
                let probe =
                    VirtualAlloc(std::ptr::null(), 0x2_0000_0000, MEM_RESERVE, PAGE_NOACCESS);
                if probe.is_null() {
                    break;
                }
                let a = (probe as usize + 0xFFFF_FFFF) & !0xFFFF_FFFF;
                VirtualFree(probe, 0, MEM_RELEASE);
                let p = VirtualAlloc(
                    a as *const std::ffi::c_void,
                    VM_SIZE,
                    MEM_RESERVE | ww,
                    PAGE_READWRITE,
                );
                if !p.is_null() {
                    return Some(p.cast());
                }
            }
            let p = VirtualAlloc(std::ptr::null(), VM_SIZE, MEM_RESERVE | ww, PAGE_READWRITE);
            (!p.is_null()).then_some(p.cast())
        }
    }
}

#[cfg(not(any(all(unix, target_pointer_width = "64"), windows)))]
mod imp {
    pub fn reserve() -> Option<*mut u8> {
        None
    }
}
