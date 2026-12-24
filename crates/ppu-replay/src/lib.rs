//! Recorded calls of hot lifted PPU functions, replayed through the lifted C code
//! (benches/ppu.rs, the `ppu-replay` tool, docs/replay-benchmarks.md).
//!
//! The game records calls with `APH_PPU_RECORD` (crates/engine/src/ppu_record.rs): for each,
//! the registers at entry and exit, every guest page the call touched as it was at entry,
//! and every page it wrote as it was at exit. A replay puts the entry pages into a 4 GiB
//! arena standing in for guest memory, runs the lifted function on the entry registers
//! (build.rs compiled it, and everything it can reach, from a game build's lift) and checks
//! the exit registers and every touched page bit for bit: written pages against their exit
//! contents, the rest against their entry contents. Each call starts on fresh memory holding
//! only the pages it touched when it was recorded (the ones it only read, read-only), so a
//! run that touches any other page, or writes one of those, fails as a difference. Without
//! a lift or recordings [`Replay::new`] returns `None`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use aphelion_engine::ppu_record::format::Record;

/// One recorded call, read from its file.
pub struct Call {
    pub func: u32,
    pub path: PathBuf,
    /// The record file, mapped read-only: its pages are the file's own, so not the process's
    /// memory (a heap copy per call was, until macOS's deferred reclaim freed it).
    bytes: memmap2::Mmap,
    /// Byte ranges into `bytes`.
    entry_ctx: (usize, usize),
    exit_ctx: (usize, usize),
    /// (guest address, offset of its contents) per page.
    read: Vec<(u32, usize)>,
    written: Vec<(u32, usize)>,
    pub icalls: Vec<u32>,
    pub page_size: usize,
    pub ctx_size: usize,
    /// The call's time in the recording child, page faults included (not comparable).
    pub rec_ns: u64,
}

impl Call {
    pub fn load(path: &Path) -> Option<Call> {
        let file = std::fs::File::open(path).ok()?;
        // SAFETY: a read-only private mapping; nothing writes the record files while it runs.
        let bytes = unsafe { memmap2::Mmap::map(&file) }.ok()?;
        let base = bytes.as_ptr() as usize;
        let off = |s: &[u8]| s.as_ptr() as usize - base;
        let r = Record::parse(&bytes)?;
        let range = |s: &[u8]| (off(s), off(s) + s.len());
        let c = (
            r.head.func,
            range(r.entry_ctx),
            range(r.exit_ctx),
            r.read.iter().map(|(a, p)| (*a, off(p))).collect(),
            r.written.iter().map(|(a, p)| (*a, off(p))).collect(),
            r.icalls.clone(),
            r.head.page_size as usize,
            r.head.ctx_size as usize,
            r.head.run_ns,
        );
        Some(Call {
            func: c.0,
            path: path.to_path_buf(),
            bytes,
            entry_ctx: c.1,
            exit_ctx: c.2,
            read: c.3,
            written: c.4,
            icalls: c.5,
            page_size: c.6,
            ctx_size: c.7,
            rec_ns: c.8,
        })
    }

    fn slice(&self, r: (usize, usize)) -> &[u8] {
        &self.bytes[r.0..r.1]
    }

    fn page(&self, off: usize) -> &[u8] {
        &self.bytes[off..off + self.page_size]
    }

    /// Pages the call touched, and of those, wrote.
    pub fn pages(&self) -> (usize, usize) {
        (self.read.len(), self.written.len())
    }
}

/// Every recorded call in a recording folder, by function.
pub struct Corpus {
    pub funcs: BTreeMap<u32, Vec<Call>>,
}

impl Corpus {
    /// The folder the bench was built from (build.rs), or `APH_PPU_REPLAY_DIR` at run time.
    pub fn default_dir() -> PathBuf {
        std::env::var_os("APH_PPU_REPLAY_DIR")
            .map(PathBuf::from)
            .or(option_env!("APH_PPU_REPLAY_DIR_BUILT").map(PathBuf::from))
            .unwrap_or_else(|| "ppu-replay".into())
    }

    /// The calls in `dir/<FUNC>/*.ppurec`, in file order; `only` keeps those functions.
    /// Every call in memory at once: for a pass that cycles through all of them.
    pub fn load(dir: &Path, only: &[u32]) -> std::io::Result<Corpus> {
        let funcs = Corpus::index(dir, only)?
            .into_iter()
            .filter_map(|(func, files)| {
                let calls: Vec<Call> = files.iter().filter_map(|p| Call::load(p)).collect();
                (!calls.is_empty()).then_some((func, calls))
            })
            .collect();
        Ok(Corpus { funcs })
    }

    /// The record files in `dir/<FUNC>/*.ppurec`, in file order, by function; `only` keeps
    /// those functions. For a pass that needs one call at a time ([`Call::load`] each).
    pub fn index(dir: &Path, only: &[u32]) -> std::io::Result<BTreeMap<u32, Vec<PathBuf>>> {
        let mut funcs = BTreeMap::new();
        for e in std::fs::read_dir(dir)?.flatten() {
            let Some(func) = e
                .file_name()
                .to_str()
                .and_then(|n| u32::from_str_radix(n, 16).ok())
            else {
                continue;
            };
            if !only.is_empty() && !only.contains(&func) {
                continue;
            }
            let mut files: Vec<PathBuf> = std::fs::read_dir(e.path())?
                .flatten()
                .map(|f| f.path())
                .filter(|p| p.extension().is_some_and(|x| x == "ppurec"))
                .collect();
            files.sort();
            if !files.is_empty() {
                funcs.insert(func, files);
            }
        }
        Ok(funcs)
    }
}

/// The guest words around the first differing byte `i` of a page, as `got/want`: a wrong value
/// and a wrong place look alike from the address alone.
fn words(got: &[u8], want: &[u8], i: usize) -> String {
    let from = i & !15;
    let split = |page: &[u8]| -> Vec<u32> {
        page[from..]
            .as_chunks()
            .0
            .iter()
            .take(8)
            .map(|w| u32::from_be_bytes(*w))
            .collect()
    };
    let pairs = split(got).into_iter().zip(split(want));
    pairs.fold(String::from(", got/want from 0x..0:"), |s, (g, w)| {
        format!("{s} {g:08X}/{w:08X}{}", if g == w { "" } else { "!" })
    })
}

/// Why a replay didn't match.
#[derive(Debug)]
pub enum Fail {
    /// The call needed something the stub runtime doesn't do (build.rs).
    Unsupported(String),
    /// The lifted code isn't compiled in.
    Missing,
    /// It ran and came out different.
    Differs(String),
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Unsupported(w) => write!(f, "unsupported: {w}"),
            Fail::Missing => write!(f, "not compiled in"),
            Fail::Differs(w) => write!(f, "differs: {w}"),
        }
    }
}

/// Where a byte of `ppu_context` is, by name (runtime/ppu/ppu_context.h's layout).
fn ctx_field(off: usize) -> String {
    match off {
        0..256 => format!("r{}", off / 8),
        256..512 => format!("f{}", (off - 256) / 8),
        512..1024 => format!("v{}", (off - 512) / 16),
        1024..1028 => "cr".into(),
        _ => format!("ctx+0x{off:X} (lr, ctr, xer, fpscr, vscr or later)"),
    }
}

#[cfg(lifted)]
mod sys {
    use std::ffi::{c_char, c_int, c_void};
    pub type Fn = unsafe extern "C" fn(*mut c_void);
    unsafe extern "C" {
        pub fn lh_init(arena: *mut u8);
        pub fn lh_lookup(addr: u32) -> Option<Fn>;
        pub fn lh_ctx_size() -> usize;
        pub fn lh_call(f: Fn, ctx: *mut c_void, why: *mut *const c_char, addr: *mut u32) -> c_int;
        fn lh_stray(at: usize) -> usize;
        fn lh_unwind(sp: usize, end: c_int) -> !;
    }

    /// How [`lh_call`] ended: it ran, needed the runtime, or made a guest access the recording
    /// did not.
    pub const RAN: c_int = 0;
    pub const UNSUPPORTED: c_int = 1;
    const STRAY: c_int = 2;

    /// Turns a lifted call's faults on guest memory into `STRAY` ends: the arena maps only the
    /// pages a call touched when it was recorded ([`super::Replay::load`]), the ones it only read
    /// read-only.
    pub fn catch_faults() {
        // SAFETY: a zeroed sigaction with its handler and an empty mask set.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            let f: extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) = fault;
            sa.sa_sigaction = f as usize;
            sa.sa_flags = libc::SA_SIGINFO;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(libc::SIGSEGV, &sa, std::ptr::null_mut());
            libc::sigaction(libc::SIGBUS, &sa, std::ptr::null_mut());
        }
    }

    /// The faulting thread resumes in `lh_unwind`, out of the signal handler, so the kernel puts
    /// its signal mask back. Any other fault keeps the default action.
    extern "C" fn fault(sig: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
        // SAFETY: the kernel's own siginfo and thread state for this fault.
        unsafe {
            match lh_stray((*info).si_addr as usize) {
                0 => {
                    libc::signal(sig, libc::SIG_DFL);
                }
                sp => {
                    let state = &mut (*(*context.cast::<libc::ucontext_t>()).uc_mcontext).__ss;
                    let to = lh_unwind as *const () as u64;
                    #[cfg(target_arch = "aarch64")]
                    {
                        state.__x[0] = sp as u64;
                        state.__x[1] = STRAY as u64;
                        state.__pc = to;
                    }
                    #[cfg(target_arch = "x86_64")]
                    {
                        state.__rdi = sp as u64;
                        state.__rsi = STRAY as u64;
                        state.__rip = to;
                    }
                }
            }
        }
    }
}

/// How far below the entry stack pointer subtree mode treats the stack as scratch.
const SUBTREE_STACK: u32 = 1 << 20;

/// Subtree mode's registers (the 64-bit PowerPC ELF ABI's callee-saved ones and the
/// returns): r1, r2, r3, r13 to r31, f1, f14 to f31, v2, v20 to v31 and CR fields 2 to 4.
/// The first byte offset where they differ.
fn subtree_regs_differ(want: &[u8], got: &[u8]) -> Option<usize> {
    let mut ranges: Vec<(usize, usize)> = vec![(8, 32), (13 * 8, 256)];
    ranges.push((256 + 8, 256 + 16));
    ranges.push((256 + 14 * 8, 512));
    ranges.push((512 + 2 * 16, 512 + 3 * 16));
    ranges.push((512 + 20 * 16, 1024));
    for (s, e) in ranges {
        if let Some(i) = (s..e).find(|&i| want[i] != got[i]) {
            return Some(i);
        }
    }
    let cr = |b: &[u8]| u32::from_le_bytes(b[1024..1028].try_into().unwrap()) & 0x00FF_F000;
    (cr(want) != cr(got)).then_some(1024)
}

/// The CR fields the ABI calls volatile (cr0, cr1, cr5, cr6 and cr7): no caller reads them
/// after a call, so a lift may leave them unwritten where they are dead.
const VOLATILE_CR: u32 = 0xFF00_0FFF;

/// The exact check's registers: every byte of the context, or with `ignore_volatile_cr` every
/// byte and CR bit but the [`VOLATILE_CR`] fields. The first byte offset where they differ.
fn exact_regs_differ(want: &[u8], got: &[u8], ignore_volatile_cr: bool) -> Option<usize> {
    let ignored = if ignore_volatile_cr {
        VOLATILE_CR.to_le_bytes()
    } else {
        [0; 4]
    };
    (0..want.len()).find(|&i| {
        let skip = i
            .checked_sub(1024)
            .and_then(|b| ignored.get(b))
            .unwrap_or(&0);
        (want[i] ^ got[i]) & !skip != 0
    })
}

/// Guest memory size, and a guard after it.
const ARENA: usize = (1 << 32) + (1 << 16);

/// The replay machine: the arena and one PPU context.
pub struct Replay {
    arena: *mut u8,
    ctx: Vec<u128>,
    ctx_size: usize,
    subtree: bool,
    ignore_volatile_cr: bool,
}

impl Drop for Replay {
    fn drop(&mut self) {
        // SAFETY: our own mapping.
        unsafe { libc::munmap(self.arena as *mut libc::c_void, ARENA) };
    }
}

impl Replay {
    /// The machine, or None when no lifted code was compiled in.
    pub fn new() -> Option<Replay> {
        #[cfg(lifted)]
        {
            // A fastmem lift (Apple arm64) uses its guest view's fixed address, PPU_FASTMEM_BASE
            // in ppu_recomp.h, as an immediate: the arena has to be there.
            let at: usize = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                0x2000_0000_0000
            } else {
                0
            };
            // SAFETY: a fresh private mapping, inaccessible until a call's pages are loaded.
            let p = unsafe {
                libc::mmap(
                    at as *mut libc::c_void,
                    ARENA,
                    libc::PROT_NONE,
                    libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE,
                    -1,
                    0,
                )
            };
            if p == libc::MAP_FAILED || (at != 0 && p as usize != at) {
                return None;
            }
            let arena = p as *mut u8;
            // SAFETY: the stub runtime keeps the arena's address; it outlives every call.
            let ctx_size = unsafe {
                sys::lh_init(arena);
                sys::catch_faults();
                sys::lh_ctx_size()
            };
            Some(Replay {
                arena,
                ctx: vec![0; ctx_size.div_ceil(16)],
                ctx_size,
                subtree: false,
                ignore_volatile_cr: false,
            })
        }
        #[cfg(not(lifted))]
        {
            None
        }
    }

    /// Subtree mode for [`Replay::check`]: a call only has to leave guest memory (outside its
    /// stack scratch) and the returns and callee-saved registers as recorded, as a native
    /// version of a whole subtree does.
    pub fn set_subtree(&mut self, on: bool) {
        self.subtree = on;
    }

    /// The exact check without the CR fields the ABI calls volatile (cr0, cr1, cr5 to cr7),
    /// for a lift that drops their dead writes. Every other register and all of guest memory,
    /// the stack included, still has to match.
    pub fn set_ignore_volatile_cr(&mut self, on: bool) {
        self.ignore_volatile_cr = on;
    }

    /// Whether `func` is compiled in.
    pub fn has(&self, func: u32) -> bool {
        #[cfg(lifted)]
        {
            // SAFETY: a table lookup.
            unsafe { sys::lh_lookup(func).is_some() }
        }
        #[cfg(not(lifted))]
        {
            let _ = func;
            false
        }
    }

    fn ctx_bytes(&mut self) -> &mut [u8] {
        // SAFETY: the context buffer, at least ctx_size bytes.
        unsafe { std::slice::from_raw_parts_mut(self.ctx.as_mut_ptr() as *mut u8, self.ctx_size) }
    }

    fn guest(&mut self, addr: u32, n: usize) -> &mut [u8] {
        // SAFETY: inside the arena (addr < 4 GiB, n a page), used by this thread only.
        unsafe { std::slice::from_raw_parts_mut(self.arena.add(addr as usize), n) }
    }

    /// Zeroes guest memory and makes all of it inaccessible again: a fresh mapping over the
    /// arena drops every page the last call (and anything it touched) left behind.
    fn reset(&mut self) -> Result<(), Fail> {
        // SAFETY: replaces our own mapping in place; nothing holds references into it.
        let p = unsafe {
            libc::mmap(
                self.arena as *mut libc::c_void,
                ARENA,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE | libc::MAP_FIXED,
                -1,
                0,
            )
        };
        if p != self.arena as *mut libc::c_void {
            return Err(Fail::Unsupported("remapping the arena failed".into()));
        }
        Ok(())
    }

    fn protect(&mut self, addr: u32, n: usize, prot: libc::c_int) -> Result<(), Fail> {
        // SAFETY: a page-aligned range inside our own mapping.
        let r =
            unsafe { libc::mprotect(self.arena.add(addr as usize) as *mut libc::c_void, n, prot) };
        if r != 0 {
            return Err(Fail::Unsupported(format!(
                "mprotect 0x{addr:08X}: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(())
    }

    /// Puts the call's entry state in place, in fresh memory: only the pages the call
    /// touched when it was recorded are there, the ones it only read read-only, so a run
    /// that touches any other page or writes one of those stops as a difference.
    pub fn load(&mut self, call: &Call) -> Result<(), Fail> {
        if call.ctx_size != self.ctx_size {
            return Err(Fail::Differs(format!(
                "recorded with a {}-byte context, the lift's is {}",
                call.ctx_size, self.ctx_size
            )));
        }
        let ps = call.page_size;
        // SAFETY: sysconf has no preconditions.
        let host = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
        if ps == 0 || !ps.is_multiple_of(host) {
            return Err(Fail::Unsupported(format!(
                "recorded with {ps}-byte pages, the host's are {host}"
            )));
        }
        self.reset()?;
        let rw = libc::PROT_READ | libc::PROT_WRITE;
        for &(a, off) in &call.read {
            self.protect(a, ps, rw)?;
            self.guest(a, ps).copy_from_slice(call.page(off));
        }
        for &(a, _) in &call.read {
            if !call.written.iter().any(|w| w.0 == a) {
                self.protect(a, ps, libc::PROT_READ)?;
            }
        }
        for &(a, _) in &call.written {
            self.protect(a, ps, rw)?;
        }
        let e = call.entry_ctx;
        let entry = call.slice(e).to_vec();
        self.ctx_bytes().copy_from_slice(&entry);
        Ok(())
    }

    /// Runs the call on the state [`Replay::load`] put in place; returns its time.
    pub fn run(&mut self, call: &Call) -> Result<Duration, Fail> {
        #[cfg(lifted)]
        {
            // SAFETY: looks the function up in the compiled table.
            let Some(f) = (unsafe { sys::lh_lookup(call.func) }) else {
                return Err(Fail::Missing);
            };
            self.guarded(f)
        }
        #[cfg(not(lifted))]
        {
            let _ = call;
            Err(Fail::Missing)
        }
    }

    /// Runs `f` on the context through the stub runtime's `lh_call`, which ends it at an
    /// unsupported runtime service or a guest access the recording didn't make.
    #[cfg(lifted)]
    fn guarded(&mut self, f: sys::Fn) -> Result<Duration, Fail> {
        {
            let mut why: *const std::ffi::c_char = std::ptr::null();
            let mut addr = 0u32;
            let ctx = self.ctx.as_mut_ptr() as *mut std::ffi::c_void;
            let t = Instant::now();
            // SAFETY: the lifted function on its own context, guest memory in the arena.
            let r = unsafe { sys::lh_call(f, ctx, &mut why, &mut addr) };
            let d = t.elapsed();
            match r {
                sys::RAN => Ok(d),
                sys::UNSUPPORTED => {
                    let w = if why.is_null() {
                        "?".into()
                    } else {
                        // SAFETY: a static string from the stub runtime.
                        unsafe { std::ffi::CStr::from_ptr(why) }.to_string_lossy()
                    };
                    Err(Fail::Unsupported(format!("{w} (0x{addr:08X})")))
                }
                _ => Err(Fail::Differs(format!(
                    "guest access the recording did not make (an untouched page, or a write to a page it only read) (0x{addr:08X})"
                ))),
            }
        }
    }

    /// Compares the state after [`Replay::run`] with the recording: the exit registers, the
    /// written pages' exit contents and the other touched pages' entry contents.
    pub fn check(&mut self, call: &Call) -> Result<(), Fail> {
        let want = call.slice(call.exit_ctx).to_vec();
        let got = self.ctx_bytes().to_vec();
        let reg = if self.subtree {
            subtree_regs_differ(&want, &got)
        } else {
            exact_regs_differ(&want, &got, self.ignore_volatile_cr)
        };
        if let Some(i) = reg {
            return Err(Fail::Differs(format!("register {}", ctx_field(i))));
        }
        // Subtree mode: the stack below the entry stack pointer is the subtree's scratch, and
        // the CR and LR save words in the caller's frame header are only read back by it.
        let r1 = u64::from_le_bytes(call.slice(call.entry_ctx)[8..16].try_into().unwrap()) as u32;
        let sub = self.subtree;
        let dead = |ea: u32| {
            sub && (ea < r1 && ea >= r1.wrapping_sub(SUBTREE_STACK)
                || (r1.wrapping_add(8)..r1.wrapping_add(24)).contains(&ea))
        };
        let ps = call.page_size;
        for &(a, off) in &call.written {
            let g = self.guest(a, ps);
            if let Some(i) = (0..ps).find(|&i| g[i] != call.page(off)[i] && !dead(a + i as u32)) {
                return Err(Fail::Differs(format!(
                    "guest byte 0x{:08X} (written page){}",
                    a as usize + i,
                    words(g, call.page(off), i)
                )));
            }
        }
        for &(a, off) in &call.read {
            if call.written.iter().any(|w| w.0 == a) {
                continue;
            }
            let g = self.guest(a, ps);
            if let Some(i) = (0..ps).find(|&i| g[i] != call.page(off)[i]) {
                return Err(Fail::Differs(format!(
                    "guest byte 0x{:08X} (a page the recording only read){}",
                    a as usize + i,
                    words(g, call.page(off), i)
                )));
            }
        }
        Ok(())
    }

    /// Load, run and check one call.
    pub fn verify(&mut self, call: &Call) -> Result<Duration, Fail> {
        self.load(call)?;
        let d = self.run(call)?;
        self.check(call)?;
        Ok(d)
    }

    /// Whether the engine has a Rust version of `func` (crates/engine ppu_native).
    pub fn has_native(func: u32) -> bool {
        aphelion_engine::ppu_native::lookup(func).is_some()
    }

    /// Runs the call's Rust version on the state [`Replay::load`] put in place, with guest
    /// memory the arena as the stub runtime maps it; returns its time. [`Replay::check`]
    /// then holds it to the same recording as the lifted code.
    pub fn run_native(&mut self, call: &Call) -> Result<Duration, Fail> {
        #[allow(unused_imports)]
        use aphelion_engine::ppu_native::{Ctx, Guest, lookup};
        let Some(n) = lookup(call.func) else {
            return Err(Fail::Missing);
        };
        let mut g = Guest {
            view: self.arena,
            arena: self.arena,
            lo: 0x10000,
            span: 0xE000_0000 - 0x10000,
            coh: std::ptr::null(),
        };
        #[cfg(lifted)]
        {
            // Through lh_call like the lifted code, so a slow-path access (the stub ends the
            // call) or a stray one (a fault) fails the call instead of the process.
            type Run = fn(&mut Ctx, &mut Guest);
            thread_local! {
                static NATIVE: std::cell::Cell<(Option<Run>, *mut Guest)> =
                    const { std::cell::Cell::new((None, std::ptr::null_mut())) };
            }
            unsafe extern "C" fn tramp(ctx: *mut std::ffi::c_void) {
                let (run, g) = NATIVE.get();
                // SAFETY: run_native set both for this call; the context buffer is at least
                // ctx_size (> size_of::<Ctx>()) bytes, 16-byte aligned, and only used here.
                unsafe { run.unwrap()(&mut *(ctx as *mut Ctx), &mut *g) }
            }
            NATIVE.set((Some(n.run), &mut g));
            let r = self.guarded(tramp);
            NATIVE.set((None, std::ptr::null_mut()));
            r
        }
        #[cfg(not(lifted))]
        {
            let _ = (n, &mut g, Instant::now());
            Err(Fail::Missing)
        }
    }

    /// Load, run the Rust version and check one call.
    pub fn verify_native(&mut self, call: &Call) -> Result<Duration, Fail> {
        self.load(call)?;
        let d = self.run_native(call)?;
        self.check(call)?;
        Ok(d)
    }
}

#[cfg(lifted)]
mod nested {
    include!(concat!(env!("OUT_DIR"), "/nested.rs"));
}
#[cfg(not(lifted))]
mod nested {
    pub const NESTED: &[u32] = &[];
}

/// Calls per game second of each recorded function the corpus has, from the recording's
/// `calls.txt`, for the outermost ones only: a function another recorded function can reach
/// (build.rs) is inside that one's time. Multiplied by a function's mean time per call this
/// is its share of the main thread's time; empty without `calls.txt`.
pub fn weights(dir: &Path, has: impl Fn(u32) -> bool) -> BTreeMap<u32, f64> {
    let mut w = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(dir.join("calls.txt")) else {
        return w;
    };
    let mut secs = 0.0;
    for line in text.lines() {
        let mut it = line.split_whitespace();
        match (it.next(), it.next()) {
            (Some("seconds"), Some(s)) => secs = s.parse().unwrap_or(0.0),
            (Some(f), Some(n)) => {
                if let (Ok(f), Ok(n)) = (u32::from_str_radix(f, 16), n.parse::<f64>())
                    && secs > 0.0
                    && has(f)
                    && !nested::NESTED.contains(&f)
                {
                    w.insert(f, n / secs);
                }
            }
            _ => {}
        }
    }
    w
}

/// How a call that isn't a replay ends: needs a lift compiled in, as the replays do.
#[cfg(all(test, lifted))]
mod tests {
    use super::{Fail, Replay, sys};
    use std::ffi::c_void;

    unsafe extern "C" {
        fn vm_read32(ea: u64) -> u32;
    }
    unsafe extern "C" fn runs(ctx: *mut c_void) {
        // SAFETY: the context's r3.
        unsafe { *ctx.cast::<u64>().add(3) = 7 }
    }
    unsafe extern "C" fn asks_the_runtime(_: *mut c_void) {
        // SAFETY: the stub ends the call.
        unsafe { vm_read32(0xE000_0010) };
    }
    /// Writes through r3, a host address.
    unsafe extern "C" fn strays(ctx: *mut c_void) {
        // SAFETY: faults: nothing is mapped there.
        unsafe { (*ctx.cast::<*mut u32>().add(3)).write_volatile(1) };
    }

    #[test]
    fn calls_end_as_they_should_and_the_next_one_runs() {
        let mut r = Replay::new().expect("an arena");
        let blocked = || {
            // SAFETY: reads this thread's signal mask.
            unsafe {
                let mut m: libc::sigset_t = std::mem::zeroed();
                libc::pthread_sigmask(libc::SIG_SETMASK, std::ptr::null(), &mut m);
                libc::sigismember(&m, libc::SIGSEGV) + libc::sigismember(&m, libc::SIGBUS)
            }
        };
        for _ in 0..3 {
            let f: sys::Fn = asks_the_runtime;
            match r.guarded(f) {
                Err(Fail::Unsupported(w)) => {
                    assert_eq!(w, "vm_read32 outside plain memory (0xE0000010)");
                }
                _ => panic!("not unsupported"),
            }
            let at = r.arena as u64 + 0x0123_4560;
            r.ctx_bytes()[24..32].copy_from_slice(&at.to_le_bytes());
            match r.guarded(strays) {
                Err(Fail::Differs(w)) => assert!(w.ends_with("(0x01234560)"), "{w}"),
                _ => panic!("not a stray"),
            }
            assert_eq!(blocked(), 0);
            assert!(r.guarded(runs).is_ok());
            assert_eq!(r.ctx_bytes()[24], 7);
        }
    }
}

#[cfg(test)]
mod check_tests {
    use super::*;

    /// A `ppu_context` is larger than this; the check walks whatever it is given.
    const CTX: usize = 1536;

    #[test]
    fn the_exact_check_sees_every_byte() {
        let want = vec![0u8; CTX];
        for i in 0..CTX {
            let mut got = want.clone();
            got[i] = 1;
            assert_eq!(exact_regs_differ(&want, &got, false), Some(i));
        }
        assert_eq!(exact_regs_differ(&want, &want, false), None);
    }

    #[test]
    fn ignoring_volatile_cr_ignores_those_fields_and_nothing_else() {
        let want = vec![0u8; CTX];
        for i in 0..CTX {
            for bit in 0..8 {
                let mut got = want.clone();
                got[i] = 1 << bit;
                // CR field N is bits 28-4N and up of the little-endian word at 1024.
                let field = (1024..1028)
                    .contains(&i)
                    .then(|| 7 - ((i - 1024) * 8 + bit) / 4);
                let volatile = matches!(field, Some(0 | 1 | 5 | 6 | 7));
                let expect = (!volatile).then_some(i);
                assert_eq!(
                    exact_regs_differ(&want, &got, true),
                    expect,
                    "byte {i} bit {bit}"
                );
            }
        }
    }

    #[test]
    fn a_volatile_cr_difference_does_not_hide_a_later_one() {
        let want = vec![0u8; CTX];
        let mut got = want.clone();
        got[1027] = 0xF0; // cr0
        got[1032] = 1; // lr
        assert_eq!(exact_regs_differ(&want, &got, true), Some(1032));
    }
}
