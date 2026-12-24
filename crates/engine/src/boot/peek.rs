//! `PS3_PEEK=1` (dev): every 100 ms, if peek.txt exists in the working directory, its lines run
//! against guest memory and the file is deleted: memory snapshots at moments a test script picks.
//!
//! - `<ea_hex> <len_hex> <out_path>`: the bytes to a file.
//! - `u <value_hex> <start_hex> <len_hex>`: every aligned big-endian u32 equal to value, with
//!   the 32 bytes around it (where a structure holding that word lives).
//! - `f <value> <tolerance> <start_hex> <len_hex>`: every aligned big-endian float within
//!   tolerance.
//! - `w <slot 0-3> <ea_hex> [<lo> <hi>]` / `r <slot> <ea_hex>` (Windows x86_64): a hardware
//!   watch on writes (or reads and writes) of those 4 bytes ([`hw`]).
//!
//! It was Windows-only in main.cpp; the memory commands now work on every platform.

use super::sys::elog;
use std::fmt::Write as _;

#[derive(Debug, PartialEq)]
pub enum Cmd {
    Dump {
        ea: u32,
        len: u32,
        out: String,
    },
    FindU32 {
        value: u32,
        start: u32,
        len: u32,
    },
    FindF32 {
        value: f32,
        tol: f32,
        start: u32,
        len: u32,
    },
    Watch {
        slot: usize,
        ea: u32,
        range: Option<(f32, f32)>,
        reads: bool,
    },
}

fn hex(s: &str) -> Option<u32> {
    let s = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u32::from_str_radix(s, 16).ok()
}

/// One peek.txt line.
pub fn parse(line: &str) -> Option<Cmd> {
    let t: Vec<&str> = line.split_whitespace().collect();
    let f = |i: usize| t.get(i).and_then(|s| s.parse::<f32>().ok());
    let h = |i: usize| t.get(i).and_then(|s| hex(s));
    match *t.first()? {
        "w" | "r" => {
            let slot = t.get(1)?.parse::<usize>().ok().filter(|&s| s < 4)?;
            let reads = t[0] == "r";
            let range = if reads { None } else { f(3).zip(f(4)) };
            Some(Cmd::Watch {
                slot,
                ea: h(2)?,
                range,
                reads,
            })
        }
        "u" => Some(Cmd::FindU32 {
            value: h(1)?,
            start: h(2)?,
            len: h(3)?,
        }),
        "f" => Some(Cmd::FindF32 {
            value: f(1)?,
            tol: f(2)?,
            start: h(3)?,
            len: h(4)?,
        }),
        _ => {
            let (ea, len) = (h(0)?, h(1)?);
            let out = t.get(2)?.to_string();
            (len != 0 && len <= 0x100_0000).then_some(Cmd::Dump { ea, len, out })
        }
    }
}

/// The readable span from `ea`: whether it can be read, and where it ends (guest offsets).
#[cfg(windows)]
fn region(base: *const u8, ea: u32) -> Option<(bool, u64)> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
    };
    // SAFETY: a query about this process's own address space.
    unsafe {
        let mut m: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        let p = base.wrapping_add(ea as usize).cast();
        if VirtualQuery(p, &raw mut m, size_of::<MEMORY_BASIC_INFORMATION>()) == 0 {
            return None;
        }
        let end = (m.BaseAddress as usize + m.RegionSize).wrapping_sub(base as usize) as u64;
        Some((
            m.State == MEM_COMMIT && m.Protect & (PAGE_NOACCESS | PAGE_GUARD) == 0,
            end,
        ))
    }
}

/// Off Windows the whole space is mapped readable (unbacked pages read as zero).
#[cfg(not(windows))]
fn region(_: *const u8, _: u32) -> Option<(bool, u64)> {
    Some((true, 1 << 32))
}

/// The guest space's end: nothing past it is mapped on Unix, and only the guard on Windows.
const SPACE: u64 = 1 << 32;

/// A dump's bytes, when they lie inside the guest space.
fn dump_span(ea: u32, len: u32) -> Option<std::ops::Range<usize>> {
    let end = u64::from(ea) + u64::from(len);
    (end <= SPACE).then_some(ea as usize..end as usize)
}

/// The bytes shown around a hit at `p`: 16 either side, inside the guest space.
fn around(p: u32) -> std::ops::Range<u64> {
    u64::from(p.saturating_sub(16))..(u64::from(p) + 16).min(SPACE)
}

/// A watch hit to skip: an unchanged value, unless reads are watched. The last value is
/// recorded on every hit (`prev` is what it was), so a slot re-armed from reads to writes
/// compares against the current value.
#[cfg_attr(not(all(windows, target_arch = "x86_64")), allow(dead_code))]
fn unchanged(reads: bool, prev: u32, vb: u32) -> bool {
    !reads && prev == vb
}

/// Every aligned word in `[start, start + len)` on readable pages, until `f` says stop.
fn scan(base: *const u8, start: u32, len: u32, mut f: impl FnMut(u32, u32) -> bool) {
    let end = u64::from(start) + u64::from(len);
    let mut a = u64::from(start & !3);
    while a < end {
        let Some((readable, rend)) = region(base, a as u32) else {
            break;
        };
        if readable {
            let mut p = a;
            while p + 4 <= rend && p < end {
                // SAFETY: inside a readable region of the guest space.
                let w = u32::from_be(unsafe {
                    std::ptr::read_unaligned(base.add(p as usize).cast::<u32>())
                });
                if !f(p as u32, w) {
                    return;
                }
                p += 4;
            }
        }
        a = if rend > a { rend } else { a + 0x1000 };
    }
}

fn run(base: *mut u8, cmd: Cmd) {
    match cmd {
        Cmd::Dump { ea, len, out } => {
            let Some(span) = dump_span(ea, len) else {
                elog!("[peek] 0x{ea:08X}+0x{len:X} runs past the guest space");
                return;
            };
            // SAFETY: inside the 4 GB guest space (checked above); pages read as mapped.
            let bytes = unsafe { std::slice::from_raw_parts(base.add(span.start), span.len()) };
            let _ = std::fs::write(&out, bytes);
            elog!("[peek] 0x{ea:08X}+0x{len:X} -> {out}");
        }
        Cmd::FindU32 { value, start, len } => {
            let mut hits = 0;
            scan(base, start, len, |p, w| {
                if w == value {
                    let mut ctx = String::new();
                    for q in around(p) {
                        // SAFETY: within a few bytes of a readable word.
                        let b = unsafe { *base.add(q as usize) };
                        let mark = if q + 1 == u64::from(p) || q + 1 == u64::from(p) + 4 {
                            "|"
                        } else {
                            ""
                        };
                        let _ = write!(ctx, "{b:02X}{mark}");
                    }
                    elog!("[peek-u] 0x{p:08X} = {value:08X}  around: {ctx}");
                    hits += 1;
                }
                hits < 64
            });
            elog!("[peek-u] {value:08X}: {hits} hit(s)");
        }
        Cmd::FindF32 {
            value,
            tol,
            start,
            len,
        } => {
            let mut hits = 0;
            scan(base, start, len, |p, w| {
                let x = f32::from_bits(w);
                if !x.is_nan() && (x - value).abs() <= tol {
                    elog!("[peek-f] 0x{p:08X} = {x}");
                    hits += 1;
                }
                hits < 64
            });
            elog!("[peek-f] {value} +- {tol}: {hits} hit(s)");
        }
        Cmd::Watch {
            slot,
            ea,
            range,
            reads,
        } => {
            #[cfg(all(windows, target_arch = "x86_64"))]
            hw::arm(
                slot,
                base.wrapping_add((ea & !3) as usize) as u64,
                range,
                reads,
            );
            #[cfg(not(all(windows, target_arch = "x86_64")))]
            let _ = (range, reads);
            elog!("[hwwatch] slot {slot} armed on 0x{:08X}", ea & !3);
        }
    }
}

fn thread() {
    loop {
        std::thread::sleep(std::time::Duration::from_millis(100));
        #[cfg(all(windows, target_arch = "x86_64"))]
        hw::apply(); // threads created since the last pass
        let Ok(text) = std::fs::read("peek.txt") else {
            continue;
        };
        let base = super::guest_vm::base();
        for line in String::from_utf8_lossy(&text).lines() {
            if let Some(c) = parse(line) {
                run(base, c);
            }
        }
        let _ = std::fs::remove_file("peek.txt");
    }
}

/// Starts the peek thread when `PS3_PEEK` is set.
pub fn start() {
    if std::env::var_os("PS3_PEEK").is_some() {
        let _ = std::thread::Builder::new()
            .name("peek".into())
            .spawn(thread);
    }
}

/// The hardware write watch: DR0-3 on every thread trap writes (or reads) of 4 bytes of guest
/// memory; the handler logs the host instruction (exe RVA, which scripts/dev/symbolize.py names)
/// and the code addresses on the stack, for SPU DMA copies whose own frame is in the CRT.
#[cfg(all(windows, target_arch = "x86_64"))]
mod hw {
    use crate::boot::sys::elog;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
    use windows_sys::Win32::Foundation::{
        CloseHandle, EXCEPTION_SINGLE_STEP, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, CONTEXT, CONTEXT_DEBUG_REGISTERS_AMD64, EXCEPTION_POINTERS,
        GetThreadContext, SetThreadContext,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleA;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, GetCurrentThreadStackLimits, OpenThread,
        ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
    };

    const EXCEPTION_CONTINUE_EXECUTION: i32 = -1;
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    /// Host addresses (0: slot unused), whether reads trap too, and optional float ranges.
    static ADDR: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
    static READS: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4];
    static RANGE: Mutex<[Option<(f32, f32)>; 4]> = Mutex::new([None; 4]);
    static LAST: [AtomicU32; 4] = [const { AtomicU32::new(0x7FC0_0001) }; 4];
    static HITS: AtomicI32 = AtomicI32::new(0);
    static HANDLER: AtomicBool = AtomicBool::new(false);

    pub fn arm(slot: usize, host: u64, range: Option<(f32, f32)>, reads: bool) {
        if !HANDLER.swap(true, Ordering::AcqRel) {
            // SAFETY: a process-wide handler that reads the context and writes the log.
            unsafe { AddVectoredExceptionHandler(1, Some(handler)) };
        }
        READS[slot].store(reads, Ordering::Relaxed);
        RANGE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[slot] =
            range.filter(|(lo, hi)| lo < hi);
        ADDR[slot].store(host, Ordering::Release);
    }

    unsafe extern "system" fn handler(ep: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system's exception record and this thread's context.
        let (code, c) = unsafe {
            (
                (*(*ep).ExceptionRecord).ExceptionCode,
                &mut *(*ep).ContextRecord,
            )
        };
        if code != EXCEPTION_SINGLE_STEP {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let Some(slot) = (0..4).find(|i| c.Dr6 & (1 << i) != 0) else {
            return EXCEPTION_CONTINUE_SEARCH;
        };
        let addr = ADDR[slot].load(Ordering::Acquire);
        if addr == 0 {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        c.Dr6 = 0;
        // SAFETY: the watched guest word.
        let vb = u32::from_be(unsafe { std::ptr::read_unaligned(addr as *const u32) });
        let fv = f32::from_bits(vb);
        // Value changes only, unless reads are watched.
        if super::unchanged(
            READS[slot].load(Ordering::Relaxed),
            LAST[slot].swap(vb, Ordering::Relaxed),
            vb,
        ) {
            return EXCEPTION_CONTINUE_EXECUTION;
        }
        // With a range: only values in it. Without: the first 20 changes, then only those leaving
        // a NaN or Inf (PS3_HWWATCH_ALL=1: every change). At most 400 lines.
        let range = RANGE.try_lock().ok().and_then(|r| r[slot]);
        if let Some((lo, hi)) = range {
            if !(fv >= lo && fv <= hi) || HITS.fetch_add(1, Ordering::Relaxed) + 1 > 400 {
                return EXCEPTION_CONTINUE_EXECUTION;
            }
        } else {
            let all = std::env::var_os("PS3_HWWATCH_ALL").is_some();
            let hit = HITS.fetch_add(1, Ordering::Relaxed) + 1;
            if hit > 400 || (!all && hit > 20 && (vb >> 23) & 0xFF != 0xFF) {
                if hit > 20 {
                    HITS.fetch_sub(1, Ordering::Relaxed);
                }
                return EXCEPTION_CONTINUE_EXECUTION;
            }
        }
        // SAFETY: plain queries; the stack read stays below this thread's stack top.
        unsafe {
            let base = GetModuleHandleA(std::ptr::null()) as u64;
            let mut line = format!(
                "[hwwatch] t={} slot {slot} tid={} value={vb:08X} ({fv}) rip=0x{:X} rva=0x{:X} stack:",
                crate::boot::sys::now_us(),
                GetCurrentThreadId(),
                c.Rip,
                c.Rip.wrapping_sub(base)
            );
            let (mut lo, mut hi) = (0usize, 0usize);
            GetCurrentThreadStackLimits(&raw mut lo, &raw mut hi);
            let sp = c.Rsp as usize;
            let words = if hi > sp { (hi - sp) / 8 } else { 0 };
            let mut k = 0;
            for i in 0..words.min(256) {
                if k >= 8 {
                    break;
                }
                let a = std::ptr::read((sp + i * 8) as *const u64);
                if a > base + 0x1000 && a < base + 0x800_0000 {
                    line += &format!(" 0x{:X}", a - base);
                    k += 1;
                }
            }
            elog!("{line}");
        }
        EXCEPTION_CONTINUE_EXECUTION
    }

    /// Sets the debug registers on every other thread that doesn't have them yet.
    pub fn apply() {
        let want: [u64; 4] = std::array::from_fn(|i| ADDR[i].load(Ordering::Acquire));
        if want.iter().all(|&a| a == 0) {
            return;
        }
        // SAFETY: a thread snapshot of this process; each thread suspended while its registers
        // are set, then resumed; every handle closed.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap == INVALID_HANDLE_VALUE {
                return;
            }
            let mut te: THREADENTRY32 = std::mem::zeroed();
            te.dwSize = size_of::<THREADENTRY32>() as u32;
            let (me, pid) = (GetCurrentThreadId(), GetCurrentProcessId());
            let mut ok = Thread32First(snap, &raw mut te);
            while ok != 0 {
                if te.th32OwnerProcessID == pid && te.th32ThreadID != me {
                    set(te.th32ThreadID, want);
                }
                ok = Thread32Next(snap, &raw mut te);
            }
            CloseHandle(snap);
        }
    }

    /// # Safety
    /// `tid` is a thread of this process other than the caller.
    unsafe fn set(tid: u32, want: [u64; 4]) {
        // SAFETY: as the caller's; the context is a 16-aligned CONTEXT of our own.
        unsafe {
            let t = OpenThread(
                THREAD_GET_CONTEXT | THREAD_SET_CONTEXT | THREAD_SUSPEND_RESUME,
                0,
                tid,
            );
            if t.is_null() {
                return;
            }
            if SuspendThread(t) != u32::MAX {
                let mut c: CONTEXT = std::mem::zeroed();
                c.ContextFlags = CONTEXT_DEBUG_REGISTERS_AMD64;
                if GetThreadContext(t, &raw mut c) != 0 && [c.Dr0, c.Dr1, c.Dr2, c.Dr3] != want {
                    [c.Dr0, c.Dr1, c.Dr2, c.Dr3] = want;
                    let mut d7 = 0u64;
                    for (i, &a) in want.iter().enumerate() {
                        if a != 0 {
                            // Local enable, write (or read/write), 4 bytes.
                            let rw = if READS[i].load(Ordering::Relaxed) {
                                3
                            } else {
                                1
                            };
                            d7 |= (1 << (2 * i)) | (rw << (16 + 4 * i)) | (3 << (18 + 4 * i));
                        }
                    }
                    c.Dr7 = d7;
                    SetThreadContext(t, &raw const c);
                }
                ResumeThread(t);
            }
            CloseHandle(t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Cmd, SPACE, around, dump_span, parse, unchanged};

    #[test]
    fn dumps_stay_in_the_guest_space() {
        assert_eq!(dump_span(0x1000, 0x10), Some(0x1000..0x1010));
        assert_eq!(
            dump_span(0xFFFF_F000, 0x1000),
            Some(0xFFFF_F000..0x1_0000_0000)
        );
        // Ran 0xFF000 bytes past the 4 GB mapping (SIGSEGV on Unix).
        assert_eq!(dump_span(0xFFFF_F000, 0x10_0000), None);
    }

    #[test]
    fn context_bytes_stay_in_the_guest_space() {
        assert_eq!(around(0x100), 0xF0..0x110);
        assert_eq!(around(8), 0..24);
        // `p + 16` overflowed u32 here (a panic in debug, an empty range in release).
        assert_eq!(around(0xFFFF_FFFC), 0xFFFF_FFEC..SPACE);
    }

    #[test]
    fn watches_skip_only_unchanged_writes() {
        assert!(unchanged(false, 5, 5));
        assert!(!unchanged(false, 4, 5));
        assert!(!unchanged(true, 5, 5));
    }

    #[test]
    fn peek_lines() {
        assert_eq!(
            parse("C01000 40 out.bin"),
            Some(Cmd::Dump {
                ea: 0xC0_1000,
                len: 0x40,
                out: "out.bin".into()
            })
        );
        assert_eq!(parse("0xC01000 0 out.bin"), None);
        assert_eq!(parse("10 2000000 big.bin"), None);
        assert_eq!(
            parse("u 3F800000 D00000 10000"),
            Some(Cmd::FindU32 {
                value: 0x3F80_0000,
                start: 0xD0_0000,
                len: 0x1_0000
            })
        );
        assert_eq!(
            parse("f 1.5 0.01 100 200"),
            Some(Cmd::FindF32 {
                value: 1.5,
                tol: 0.01,
                start: 0x100,
                len: 0x200
            })
        );
        assert_eq!(
            parse("w 2 D2FAA4"),
            Some(Cmd::Watch {
                slot: 2,
                ea: 0xD2_FAA4,
                range: None,
                reads: false
            })
        );
        assert_eq!(
            parse("w 0 10 -1 1"),
            Some(Cmd::Watch {
                slot: 0,
                ea: 0x10,
                range: Some((-1.0, 1.0)),
                reads: false
            })
        );
        assert_eq!(
            parse("r 1 20"),
            Some(Cmd::Watch {
                slot: 1,
                ea: 0x20,
                range: None,
                reads: true
            })
        );
        assert_eq!(parse("w 4 10"), None);
        assert_eq!(parse(""), None);
    }
}
