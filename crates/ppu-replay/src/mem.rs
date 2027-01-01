//! The arena's memory: address space with nothing in it, pages of which are opened one by one.

use std::io::{Error, Result};

/// What a page may be used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    ReadWrite,
}

/// `len` bytes that can't be touched yet, at `at` or anywhere (0).
#[cfg_attr(
    not(lifted),
    allow(dead_code, reason = "only a replay reserves an arena")
)]
pub fn reserve(at: usize, len: usize) -> Result<*mut u8> {
    // SAFETY: a fresh mapping; nothing that exists is replaced.
    let p = unsafe { sys::reserve(at, len) }?;
    if at != 0 && p as usize != at {
        // SAFETY: the mapping just made.
        unsafe { release(p, len) };
        return Err(Error::other("that address is taken"));
    }
    Ok(p)
}

/// Makes all of it untouchable again, and zero when it is next opened.
///
/// # Safety
/// `base` and `len` are a [`reserve`] of this module's, and nothing refers into it.
pub unsafe fn reset(base: *mut u8, len: usize) -> Result<()> {
    // SAFETY: as this function's own.
    unsafe { sys::reset(base, len) }
}

/// Opens whole pages of it, keeping what is in the ones already open.
///
/// # Safety
/// The range is page-aligned and inside a [`reserve`] of this module's.
pub unsafe fn open(at: *mut u8, len: usize, access: Access) -> Result<()> {
    // SAFETY: as this function's own.
    unsafe { sys::open(at, len, access) }
}

/// Gives it back.
///
/// # Safety
/// `base` and `len` are a [`reserve`] of this module's, not used again.
pub unsafe fn release(base: *mut u8, len: usize) {
    // SAFETY: as this function's own.
    unsafe { sys::release(base, len) }
}

pub use sys::page_size;

#[cfg(unix)]
mod sys {
    use super::{Access, Error, Result};
    use libc::{MAP_ANON, MAP_FAILED, MAP_FIXED, MAP_NORESERVE, MAP_PRIVATE};
    use libc::{PROT_NONE, PROT_READ, PROT_WRITE, c_int, c_void};

    unsafe fn map(at: *mut u8, len: usize, more: c_int) -> Result<*mut u8> {
        let flags = MAP_PRIVATE | MAP_ANON | MAP_NORESERVE | more;
        // SAFETY: the callers' ranges.
        let p = unsafe { libc::mmap(at.cast::<c_void>(), len, PROT_NONE, flags, -1, 0) };
        if p == MAP_FAILED {
            return Err(Error::last_os_error());
        }
        Ok(p.cast())
    }

    pub unsafe fn reserve(at: usize, len: usize) -> Result<*mut u8> {
        // SAFETY: without MAP_FIXED it takes only free addresses.
        unsafe { map(at as *mut u8, len, 0) }
    }

    /// A fresh mapping in its place drops every page.
    pub unsafe fn reset(base: *mut u8, len: usize) -> Result<()> {
        // SAFETY: the caller's own mapping, replaced.
        unsafe { map(base, len, MAP_FIXED) }.map(|_| ())
    }

    pub unsafe fn open(at: *mut u8, len: usize, access: Access) -> Result<()> {
        let prot = match access {
            Access::Read => PROT_READ,
            Access::ReadWrite => PROT_READ | PROT_WRITE,
        };
        // SAFETY: the caller's own pages.
        if unsafe { libc::mprotect(at.cast::<c_void>(), len, prot) } != 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    pub unsafe fn release(base: *mut u8, len: usize) {
        // SAFETY: the caller's own mapping.
        unsafe { libc::munmap(base.cast::<c_void>(), len) };
    }

    pub fn page_size() -> usize {
        // SAFETY: sysconf has no preconditions.
        unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
    }
}

#[cfg(windows)]
mod sys {
    use super::{Access, Error, Result};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY,
        PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};

    fn check(ok: i32) -> Result<()> {
        if ok == 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    pub unsafe fn reserve(at: usize, len: usize) -> Result<*mut u8> {
        // SAFETY: it takes only free addresses.
        let p = unsafe { VirtualAlloc(at as *const _, len, MEM_RESERVE, PAGE_NOACCESS) };
        if p.is_null() {
            return Err(Error::last_os_error());
        }
        Ok(p.cast())
    }

    /// Pages given back stay reserved, and are zero when they are committed again.
    pub unsafe fn reset(base: *mut u8, len: usize) -> Result<()> {
        // SAFETY: the caller's own range.
        check(unsafe { VirtualFree(base.cast(), len, MEM_DECOMMIT) })
    }

    pub unsafe fn open(at: *mut u8, len: usize, access: Access) -> Result<()> {
        let prot = match access {
            Access::Read => PAGE_READONLY,
            Access::ReadWrite => PAGE_READWRITE,
        };
        // SAFETY: the caller's own pages. Committing one that is open keeps what is in it.
        if unsafe { VirtualAlloc(at.cast(), len, MEM_COMMIT, prot) }.is_null() {
            return Err(Error::last_os_error());
        }
        let mut before = 0;
        // SAFETY: the same pages, committed now.
        check(unsafe { VirtualProtect(at.cast(), len, prot, &raw mut before) })
    }

    pub unsafe fn release(base: *mut u8, _len: usize) {
        // SAFETY: the caller's own range, released as a whole.
        unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE) };
    }

    pub fn page_size() -> usize {
        // SAFETY: an all-zero SYSTEM_INFO is a valid one to fill in.
        let mut info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
        // SAFETY: a struct of our own.
        unsafe { GetSystemInfo(&raw mut info) };
        info.dwPageSize as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As a replay uses it: a page is opened, filled, made read-only, and gone after a reset.
    #[test]
    fn a_reset_leaves_nothing_behind() {
        let page = page_size();
        let len = 1 << 32;
        let base = reserve(0, len).unwrap();
        // SAFETY: pages inside the reserve, open when they are touched.
        unsafe {
            let last = base.add(len - page);
            open(last, page, Access::ReadWrite).unwrap();
            assert_eq!(*last, 0);
            last.write_bytes(7, page);
            open(last, page, Access::Read).unwrap();
            assert_eq!(*last.add(page - 1), 7);
            reset(base, len).unwrap();
            open(last, page, Access::ReadWrite).unwrap();
            assert_eq!(*last, 0);
            release(base, len);
        }
    }

    #[test]
    fn a_taken_address_is_refused() {
        let page = page_size();
        let base = reserve(0, 16 * page).unwrap();
        assert!(reserve(base as usize, 16 * page).is_err());
        // SAFETY: the reserve above.
        unsafe { release(base, 16 * page) };
    }
}
