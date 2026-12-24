//! Crash reports: a vectored handler (registered after the guest VM's commit handler, so
//! demand-paged guest faults never reach it) logs the first few hard faults (code, faulting
//! module and offset, and the exe-relative return addresses found on the stack) to log.txt, then
//! lets the fault continue as before. Offsets resolve against ACIT.map from the build. A static
//! buffer and a raw WriteFile, no allocation: it must work on an overflowed stack too.

use std::ffi::{c_char, c_int, c_void};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows_sys::Win32::Foundation::{
    EXCEPTION_ACCESS_VIOLATION, EXCEPTION_ILLEGAL_INSTRUCTION, EXCEPTION_IN_PAGE_ERROR,
    EXCEPTION_INT_DIVIDE_BY_ZERO, EXCEPTION_PRIV_INSTRUCTION, EXCEPTION_STACK_OVERFLOW, HMODULE,
};
use windows_sys::Win32::Storage::FileSystem::WriteFile;
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_POINTERS, IMAGE_NT_HEADERS64,
    SetUnhandledExceptionFilter,
};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameA, GetModuleHandleA, GetModuleHandleExA,
};
use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
use windows_sys::Win32::System::SystemServices::IMAGE_DOS_HEADER;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

unsafe extern "C" {
    fn _get_osfhandle(fd: c_int) -> isize;
    /// mods.cpp: which code mods were in.
    fn acit_mods_crash_note(buf: *mut c_char, cap: c_int) -> c_int;
}

const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
/// Fast-fail, or a stack buffer overrun.
const STATUS_FAIL_FAST: i32 = 0xC000_0409_u32 as i32;
const CAP: usize = 4096;

/// The report being written; `BUSY` keeps a second faulting thread out until it is done.
static mut BUF: [u8; CAP] = [0; CAP];
static BUSY: AtomicBool = AtomicBool::new(false);
static FIRST_CHANCE: AtomicU32 = AtomicU32::new(0);

/// `fmt::Write` into the static buffer, cut at its end.
struct Out {
    /// The static buffer, owned while `BUSY` is held.
    buf: *mut u8,
    n: usize,
}

impl std::fmt::Write for Out {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let room = CAP - 1 - self.n;
        let k = s.len().min(room);
        // SAFETY: n + k <= CAP - 1, inside the buffer this writer owns.
        unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), self.buf.add(self.n), k) };
        self.n += k;
        Ok(())
    }
}

/// A module's path into `name`; its length.
fn module_name(m: HMODULE, name: &mut [u8; 260]) -> usize {
    // SAFETY: writes at most 260 bytes into `name`.
    let len = unsafe { GetModuleFileNameA(m, name.as_mut_ptr(), 260) } as usize;
    len.min(260)
}

fn base_name(name: &[u8]) -> &str {
    let start = name.iter().rposition(|&b| b == b'\\').map_or(0, |i| i + 1);
    std::str::from_utf8(&name[start..]).unwrap_or("?")
}

fn module_of(addr: usize) -> HMODULE {
    let mut m: HMODULE = std::ptr::null_mut();
    // SAFETY: a lookup by address that takes no reference.
    let ok = unsafe {
        GetModuleHandleExA(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            addr as *const u8,
            &raw mut m,
        )
    };
    if ok == 0 { std::ptr::null_mut() } else { m }
}

/// Writes the report for one fault.
///
/// # Safety
/// `ep` is the exception the system passed the handler.
#[allow(clippy::too_many_lines)]
unsafe fn describe(tag: &str, ep: *const EXCEPTION_POINTERS) {
    if BUSY.swap(true, Ordering::Acquire) {
        return;
    }
    // SAFETY: BUSY gives this thread the buffer; the record and context are the system's.
    unsafe {
        let mut o = Out {
            buf: (&raw mut BUF).cast::<u8>(),
            n: 0,
        };
        let rec = &*(*ep).ExceptionRecord;
        let ctx = &*(*ep).ContextRecord;
        let code = rec.ExceptionCode;
        let rip = ctx.Rip as usize;
        let exe = GetModuleHandleA(std::ptr::null()) as usize;
        let m = module_of(rip);
        let mut name = [0u8; 260];
        let len = if m.is_null() {
            0
        } else {
            module_name(m, &mut name)
        };
        let modname = if len == 0 {
            "?"
        } else {
            base_name(&name[..len])
        };
        let _ = write!(
            o,
            "\n[CRASH] {tag} code=0x{:08X} tid={} at {modname}+0x{:X} (rip=0x{rip:X})",
            code as u32,
            GetCurrentThreadId(),
            rip.wrapping_sub(m as usize)
        );
        if code == EXCEPTION_ACCESS_VIOLATION && rec.NumberParameters >= 2 {
            let _ = write!(
                o,
                " {} 0x{:X} (guest base 0x{:X})",
                if rec.ExceptionInformation[0] != 0 {
                    "writing"
                } else {
                    "reading"
                },
                rec.ExceptionInformation[1],
                crate::boot::guest_vm::base() as usize
            );
        }
        let _ = write!(o, "\n[CRASH] exe stack:");
        // Return addresses into the exe found on the stack (a heuristic walk).
        let dos = &*(exe as *const IMAGE_DOS_HEADER);
        let nt = &*((exe as isize + dos.e_lfanew as isize) as *const IMAGE_NT_HEADERS64);
        let (lo, hi) = (exe, exe + nt.OptionalHeader.SizeOfImage as usize);
        let sp = ctx.Rsp as usize;
        let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        if VirtualQuery(
            sp as *const c_void,
            &raw mut mbi,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        ) != 0
        {
            let end = mbi.BaseAddress as usize + mbi.RegionSize;
            let words = (sp..end).step_by(8);
            let mut found = 0;
            for q in words.clone() {
                if found >= 24 || o.n >= CAP - 24 {
                    break;
                }
                let v = std::ptr::read_volatile(q as *const usize);
                if (lo..hi).contains(&v) {
                    let _ = write!(o, " 0x{:X}", v - lo);
                    found += 1;
                }
            }
            // Any-module view of the top of the stack: system DLL frames too.
            let _ = write!(o, "\n[CRASH] stack modules:");
            let mut shown = 0;
            for q in words {
                if shown >= 16 || o.n >= CAP - 64 {
                    break;
                }
                let v = std::ptr::read_volatile(q as *const usize);
                if v < 0x10000 || (lo..hi).contains(&v) {
                    continue;
                }
                let m2 = module_of(v);
                if m2.is_null() {
                    continue;
                }
                let mut n2 = [0u8; 260];
                let l2 = module_name(m2, &mut n2);
                let _ = write!(
                    o,
                    " [sp+0x{:X}]{}+0x{:X}",
                    q - sp,
                    base_name(&n2[..l2]),
                    v - m2 as usize
                );
                shown += 1;
            }
            let _ = write!(
                o,
                "\n[CRASH] rsp=0x{:X} rbp=0x{:X} rcx=0x{:X} rdx=0x{:X}",
                ctx.Rsp, ctx.Rbp, ctx.Rcx, ctx.Rdx
            );
        }
        if o.n < CAP - 2 {
            let room = c_int::try_from(CAP - o.n - 1).unwrap_or(0);
            let k = acit_mods_crash_note(o.buf.add(o.n).cast(), room);
            o.n += usize::try_from(k).unwrap_or(0).min(CAP - 1 - o.n);
        }
        let _ = o.write_str("\n");
        let h = _get_osfhandle(2);
        if h != 0 && h != -1 {
            let mut w = 0u32;
            WriteFile(
                h as *mut c_void,
                o.buf,
                o.n as u32,
                &raw mut w,
                std::ptr::null_mut(),
            );
        }
    }
    BUSY.store(false, Ordering::Release);
}

unsafe extern "system" fn first_chance(ep: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system's exception record.
    let code = unsafe { (*(*ep).ExceptionRecord).ExceptionCode };
    if [
        EXCEPTION_ACCESS_VIOLATION,
        EXCEPTION_ILLEGAL_INSTRUCTION,
        EXCEPTION_STACK_OVERFLOW,
        EXCEPTION_INT_DIVIDE_BY_ZERO,
        EXCEPTION_PRIV_INSTRUCTION,
        EXCEPTION_IN_PAGE_ERROR,
        STATUS_FAIL_FAST,
    ]
    .contains(&code)
        && FIRST_CHANCE.fetch_add(1, Ordering::Relaxed) < 6
    {
        // SAFETY: as above.
        unsafe { describe("first-chance", ep) };
    }
    EXCEPTION_CONTINUE_SEARCH
}

unsafe extern "system" fn unhandled(ep: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system's exception record.
    unsafe { describe("UNHANDLED (process ending)", ep) };
    EXCEPTION_CONTINUE_SEARCH
}

/// Registers both handlers.
pub fn install() {
    // SAFETY: registers process-wide handlers that only read the exception and write the log.
    unsafe {
        AddVectoredExceptionHandler(0, Some(first_chance));
        SetUnhandledExceptionFilter(Some(unhandled));
    }
}
