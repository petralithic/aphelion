//! The PPU call recorder: `APH_PPU_RECORD` writes sampled calls of hot lifted PPU functions
//! for the replay benchmark (crates/ppu-replay, docs/replay-benchmarks.md).
//!
//! The lift wraps each function on rust/acit-lift's list (`patch-lift`, `PPU_RECORDED`): with
//! [`g_aph_ppu_record`] non-zero it calls [`aph_ppu_record`] first. For a call the recorder
//! keeps, it forks. The child is a frozen copy of the game at the function's entry: it runs
//! the call there under page protection, so every guest page the call touches faults once,
//! and the page's contents at entry are saved before the access goes ahead. A second fault on
//! a page is a write. When the call returns the child writes the entry and exit registers,
//! the indirect-call targets it took (so the bench can compile them), the pages it read and
//! the pages it wrote, as they are at exit, then exits. The game (the parent) runs the call
//! as usual and goes on. Nothing in the child can reach the game's memory: the guest arena
//! is copy-on-write across the fork, and the child re-creates the lifted code's second view
//! of it (the fastmem view, which the fork doesn't inherit) over its own copy.
//!
//! A call that needs anything but plain guest memory (the null page, the RSX and SPU windows
//! the runtime emulates on a fault) or doesn't finish within the time limit (it waited on
//! another thread, which the child doesn't have) leaves no record.
//!
//! Switches (read once): `APH_PPU_RECORD` the functions, hex addresses separated by `,` or
//! `+`, or `all`; `APH_PPU_RECORD_DIR` where the records go (default `ppu-replay`, one folder
//! per function); `APH_PPU_RECORD_CALLS` the most records per function (100);
//! `APH_PPU_RECORD_GAP_MS` the least time between two records of a function (100);
//! `APH_PPU_RECORD_EVERY_MS` the least time between two records of any function (20);
//! `APH_PPU_RECORD_AFTER_S` seconds after the first call before recording starts (0);
//! `APH_PPU_RECORD_MB` the most megabytes in all (4000). macOS only.

use std::ffi::c_void;
use std::sync::atomic::AtomicI32;

/// The record file's layout, shared with the replay crate.
pub mod format {
    /// `APHPPU`, then the format version.
    pub const MAGIC: [u8; 8] = *b"APHPPU\x00\x01";
    /// Bytes before the entry registers.
    pub const HEADER: usize = 40;

    /// A record's fixed header.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Header {
        /// The guest address of the recorded function.
        pub func: u32,
        /// `sizeof(ppu_context)` as the lift compiled it.
        pub ctx_size: u32,
        /// The host page size the recorder tracked pages at.
        pub page_size: u32,
        /// Indirect-call targets the call took.
        pub n_icall: u32,
        /// Pages the call touched, with their contents at entry.
        pub n_read: u32,
        /// Pages the call wrote, with their contents at exit.
        pub n_written: u32,
        /// How long the call took in the recording child, in ns (page faults included).
        pub run_ns: u64,
    }

    impl Header {
        pub fn to_bytes(&self) -> [u8; HEADER] {
            let mut b = [0u8; HEADER];
            b[..8].copy_from_slice(&MAGIC);
            for (i, v) in [
                self.func,
                self.ctx_size,
                self.page_size,
                self.n_icall,
                self.n_read,
                self.n_written,
            ]
            .into_iter()
            .enumerate()
            {
                b[8 + 4 * i..12 + 4 * i].copy_from_slice(&v.to_le_bytes());
            }
            b[32..40].copy_from_slice(&self.run_ns.to_le_bytes());
            b
        }

        pub fn parse(b: &[u8]) -> Option<Header> {
            if b.len() < HEADER || b[..8] != MAGIC {
                return None;
            }
            let w = |i: usize| u32::from_le_bytes(b[8 + 4 * i..12 + 4 * i].try_into().unwrap());
            Some(Header {
                func: w(0),
                ctx_size: w(1),
                page_size: w(2),
                n_icall: w(3),
                n_read: w(4),
                n_written: w(5),
                run_ns: u64::from_le_bytes(b[32..40].try_into().unwrap()),
            })
        }

        /// The whole record's size.
        pub fn record_len(&self) -> usize {
            let ps = self.page_size as usize;
            HEADER
                + 2 * self.ctx_size as usize
                + 4 * self.n_icall as usize
                + (4 + ps) * (self.n_read + self.n_written) as usize
        }
    }

    /// One recorded call.
    pub struct Record<'a> {
        pub head: Header,
        pub entry_ctx: &'a [u8],
        pub exit_ctx: &'a [u8],
        pub icalls: Vec<u32>,
        /// (guest address, contents at entry) of every page the call touched.
        pub read: Vec<(u32, &'a [u8])>,
        /// (guest address, contents at exit) of every page the call wrote.
        pub written: Vec<(u32, &'a [u8])>,
    }

    impl<'a> Record<'a> {
        pub fn parse(b: &'a [u8]) -> Option<Record<'a>> {
            let head = Header::parse(b)?;
            if b.len() != head.record_len() {
                return None;
            }
            let cs = head.ctx_size as usize;
            let ps = head.page_size as usize;
            let mut at = HEADER;
            let mut take = |n: usize| {
                let s = &b[at..at + n];
                at += n;
                s
            };
            let entry_ctx = take(cs);
            let exit_ctx = take(cs);
            let words = |s: &[u8]| -> Vec<u32> {
                s.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| u32::from_le_bytes(*c))
                    .collect()
            };
            let icalls = words(take(4 * head.n_icall as usize));
            let mut pages = |n: u32| {
                let addrs = words(take(4 * n as usize));
                addrs.into_iter().map(|a| (a, take(ps))).collect::<Vec<_>>()
            };
            let read = pages(head.n_read);
            let written = pages(head.n_written);
            Some(Record {
                head,
                entry_ctx,
                exit_ctx,
                icalls,
                read,
                written,
            })
        }
    }
}

/// -1 until the switches are read, then 0 (off: the wrappers skip the recorder) or 1. The
/// lifted wrappers read it with a relaxed load: it only gates whether they call in.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static g_aph_ppu_record: AtomicI32 = AtomicI32::new(-1);

/// A wrapped function's entry: maybe records this call (see the module docs). Returns to the
/// caller, which then runs the function as usual.
///
/// # Safety
/// `ctx` is the calling PPU thread's context, `ctx_size` bytes, and `f` the lifted function
/// being entered.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_ppu_record(
    ctx: *mut c_void,
    func: u32,
    f: unsafe extern "C" fn(*mut c_void),
    ctx_size: u32,
) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: the caller's contract.
            unsafe { mac::record(ctx, func, f, ctx_size) }
        }));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (ctx, func, f, ctx_size);
        g_aph_ppu_record.store(0, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashMap;
    use std::ffi::{CString, c_int, c_void};
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock, mpsc};
    use std::time::Instant;

    use super::format::{HEADER, Header};
    use super::g_aph_ppu_record;

    /// Guest addresses: the arena is 4 GiB.
    const GUEST: usize = 1 << 32;
    /// Ordinary guest memory: below is the null page, above the RSX and SPU windows (the
    /// runtime emulates both on a fault).
    const LO: usize = 0x10000;
    const HI: usize = 0xE000_0000;
    const MAX_PAGES: usize = 8192;
    const MAX_ICALLS: usize = 1024;
    const MAX_CTX: usize = 4096;
    /// How long a call may take in the child before it is given up on. A call that waits on
    /// another thread never finishes there, and only one child runs at a time: the first
    /// recording run (10 s) spent most of its time on those.
    const CHILD_SECONDS: u32 = 2;

    use crate::bridge::{aph_ppu_call, aph_ppu_guest, aph_ppu_icall_observer};

    unsafe extern "C" {
        fn mach_vm_remap(
            target: u32,
            addr: *mut u64,
            size: u64,
            mask: u64,
            flags: c_int,
            src_task: u32,
            src_addr: u64,
            copy: c_int,
            cur: *mut c_int,
            max: *mut c_int,
            inherit: u32,
        ) -> c_int;
    }

    struct Config {
        all: bool,
        funcs: Vec<u32>,
        dir: PathBuf,
        calls: u32,
        gap_ns: u64,
        every_ns: u64,
        after_ns: u64,
        max_bytes: u64,
    }

    fn env_num(k: &str, default: u64) -> u64 {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    }

    fn config() -> &'static Config {
        static C: OnceLock<Config> = OnceLock::new();
        C.get_or_init(|| {
            let want = std::env::var("APH_PPU_RECORD").unwrap_or_default();
            let words: Vec<&str> = want
                .split([',', '+'])
                .map(str::trim)
                .filter(|w| !w.is_empty())
                .collect();
            let c = Config {
                all: words.contains(&"all"),
                funcs: words
                    .iter()
                    .filter_map(|w| {
                        u32::from_str_radix(
                            w.trim_start_matches("0x").trim_start_matches("func_"),
                            16,
                        )
                        .ok()
                    })
                    .collect(),
                dir: std::env::var_os("APH_PPU_RECORD_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| "ppu-replay".into()),
                calls: env_num("APH_PPU_RECORD_CALLS", 100) as u32,
                gap_ns: env_num("APH_PPU_RECORD_GAP_MS", 100) * 1_000_000,
                every_ns: env_num("APH_PPU_RECORD_EVERY_MS", 20) * 1_000_000,
                after_ns: env_num("APH_PPU_RECORD_AFTER_S", 0) * 1_000_000_000,
                max_bytes: env_num("APH_PPU_RECORD_MB", 4000) << 20,
            };
            let on = c.all || !c.funcs.is_empty();
            if on {
                let _ = writeln!(
                    std::io::stderr(),
                    "[aph-ppu-record] recording {want} into {}",
                    c.dir.display()
                );
            }
            g_aph_ppu_record.store(on as i32, Ordering::Relaxed);
            c
        })
    }

    fn epoch() -> Instant {
        static E: OnceLock<Instant> = OnceLock::new();
        *E.get_or_init(Instant::now)
    }

    #[derive(Default)]
    struct Slot {
        /// Records written, and children started.
        ok: u32,
        tries: u32,
        last_ns: u64,
    }

    struct State {
        slots: HashMap<u32, Slot>,
        bytes: u64,
        /// Children by exit: 0 written, 10-13 an access outside plain guest memory or a
        /// buffer limit, 14 a write error, 100+ killed by that signal (SIGALRM: too slow).
        exits: HashMap<i32, u32>,
        fork_ns: u64,
        forks: u32,
    }

    fn state() -> &'static Mutex<State> {
        static S: OnceLock<Mutex<State>> = OnceLock::new();
        S.get_or_init(|| {
            Mutex::new(State {
                slots: HashMap::new(),
                bytes: 0,
                exits: HashMap::new(),
                fork_ns: 0,
                forks: 0,
            })
        })
    }

    /// One child at a time; also the gate other threads see while a fork is being set up.
    static BUSY: AtomicBool = AtomicBool::new(false);
    /// When the next record may start (ns from [`epoch`]).
    static NEXT_NS: AtomicU64 = AtomicU64::new(0);
    /// Set in the child: nested wrapped functions run plain.
    static IN_CHILD: AtomicBool = AtomicBool::new(false);

    struct Pending {
        pid: i32,
        func: u32,
        tmp: PathBuf,
        path: PathBuf,
    }

    fn reaper() -> &'static Mutex<mpsc::Sender<Pending>> {
        static R: OnceLock<Mutex<mpsc::Sender<Pending>>> = OnceLock::new();
        R.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<Pending>();
            std::thread::Builder::new()
                .name("aph-ppu-record".into())
                .spawn(move || {
                    for p in rx {
                        let mut status = 0;
                        // SAFETY: waits for our own child.
                        unsafe { libc::waitpid(p.pid, &mut status, 0) };
                        let code = if libc::WIFEXITED(status) {
                            libc::WEXITSTATUS(status)
                        } else {
                            100 + libc::WTERMSIG(status)
                        };
                        let size = if code == 0 {
                            std::fs::rename(&p.tmp, &p.path)
                                .and_then(|_| std::fs::metadata(&p.path))
                                .map(|m| m.len())
                                .ok()
                        } else {
                            let _ = std::fs::remove_file(&p.tmp);
                            None
                        };
                        BUSY.store(false, Ordering::Release);
                        let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
                        *s.exits.entry(code).or_default() += 1;
                        if let Some(n) = size {
                            s.bytes += n;
                            s.slots.entry(p.func).or_default().ok += 1;
                        }
                        write_counts(&config().dir);
                        let done: u32 = s.exits.values().sum();
                        if done.is_power_of_two() || done.is_multiple_of(200) {
                            let mut ex: Vec<_> = s.exits.iter().collect();
                            ex.sort();
                            let _ = writeln!(
                                std::io::stderr(),
                                "[aph-ppu-record] {done} calls, {} MB, fork {:.1} ms avg, exits {ex:?}",
                                s.bytes >> 20,
                                s.fork_ns as f64 / s.forks.max(1) as f64 / 1e6
                            );
                        }
                    }
                })
                .expect("recorder thread");
            Mutex::new(tx)
        })
    }

    /// Calls of each recorded function since recording started: the bench weighs each
    /// function's time by them. A fixed table, claimed slot by slot, so counting takes no lock.
    const COUNTED: usize = 64;
    static COUNT_FUNC: [AtomicU32; COUNTED] = [const { AtomicU32::new(0) }; COUNTED];
    static COUNT_N: [AtomicU64; COUNTED] = [const { AtomicU64::new(0) }; COUNTED];

    fn count(func: u32) {
        for (f, n) in COUNT_FUNC.iter().zip(&COUNT_N) {
            // An empty slot (0) goes to the first function that asks for it.
            let cur = match f.compare_exchange(0, func, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => func,
                Err(cur) => cur,
            };
            if cur == func {
                n.fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
    }

    /// `calls.txt` in the record folder: the seconds counted, then `FUNC calls` per function.
    fn write_counts(dir: &std::path::Path) {
        let after = config().after_ns;
        let secs = epoch().elapsed().as_nanos().saturating_sub(after as u128) as f64 / 1e9;
        let mut t = format!("seconds {secs:.1}\n");
        for (f, n) in COUNT_FUNC.iter().zip(&COUNT_N) {
            let f = f.load(Ordering::Acquire);
            if f != 0 {
                t += &format!("{f:08X} {}\n", n.load(Ordering::Relaxed));
            }
        }
        let _ = std::fs::write(dir.join("calls.txt"), t);
    }

    pub unsafe fn record(
        ctx: *mut c_void,
        func: u32,
        f: unsafe extern "C" fn(*mut c_void),
        ctx_size: u32,
    ) {
        if IN_CHILD.load(Ordering::Relaxed) {
            return;
        }
        let c = config();
        if !(c.all || c.funcs.contains(&func)) || ctx_size as usize > MAX_CTX {
            return;
        }
        let now = epoch().elapsed().as_nanos() as u64;
        if now < c.after_ns {
            return;
        }
        count(func);
        if now < NEXT_NS.load(Ordering::Relaxed) {
            return;
        }
        if BUSY
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let go = (|| {
            let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
            if s.bytes >= c.max_bytes {
                return None;
            }
            let slot = s.slots.entry(func).or_default();
            if slot.ok >= c.calls || slot.tries >= 3 * c.calls.max(1) {
                return None;
            }
            if slot.last_ns != 0 && now < slot.last_ns + c.gap_ns {
                return None;
            }
            slot.last_ns = now;
            slot.tries += 1;
            let n = slot.tries;
            let dir = c.dir.join(format!("{func:08X}"));
            std::fs::create_dir_all(&dir).ok()?;
            Some((
                dir.join(format!("{n:05}.tmp")),
                dir.join(format!("{n:05}.ppurec")),
            ))
        })();
        let Some((tmp, path)) = go else {
            BUSY.store(false, Ordering::Release);
            return;
        };
        NEXT_NS.store(now + c.every_ns, Ordering::Relaxed);
        let Ok(ctmp) = CString::new(tmp.as_os_str().as_encoded_bytes()) else {
            BUSY.store(false, Ordering::Release);
            return;
        };
        let tx = reaper().lock().unwrap_or_else(|e| e.into_inner()).clone();
        let t = Instant::now();
        // SAFETY: the child only makes system calls and touches memory set up before the fork
        // (see `child`); it never returns.
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // SAFETY: the caller's contract, in the child.
            unsafe { child(ctx, func, f, ctx_size, &ctmp) }
        }
        let fork_ns = t.elapsed().as_nanos() as u64;
        if pid < 0 {
            BUSY.store(false, Ordering::Release);
            return;
        }
        {
            let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
            s.fork_ns += fork_ns;
            s.forks += 1;
        }
        let _ = tx.send(Pending {
            pid,
            func,
            tmp,
            path,
        });
    }

    /// The child's state. The child is a copy of the game with one thread, and nothing here
    /// is touched by the parent after the fork.
    struct Child {
        vm: usize,
        view: usize,
        ps: usize,
        /// Per guest page: 0 untouched, 1 read (saved), 2 written.
        page: [u8; GUEST / 4096],
        read: [u32; MAX_PAGES],
        n_read: usize,
        saved: *mut u8,
        icalls: [u32; MAX_ICALLS],
        n_icall: usize,
        prev_observer: *const c_void,
        entry_ctx: [u8; MAX_CTX],
        written: [u32; MAX_PAGES],
    }

    static mut CHILD: Child = Child {
        vm: 0,
        view: 0,
        ps: 16384,
        page: [0; GUEST / 4096],
        read: [0; MAX_PAGES],
        n_read: 0,
        saved: std::ptr::null_mut(),
        icalls: [0; MAX_ICALLS],
        n_icall: 0,
        prev_observer: std::ptr::null(),
        entry_ctx: [0; MAX_CTX],
        written: [0; MAX_PAGES],
    };

    /// # Safety
    /// Only in the child, which has one thread; the fault handler runs on that thread too.
    #[allow(clippy::deref_addrof)] // `&mut CHILD` is a static_mut_refs error
    unsafe fn me() -> &'static mut Child {
        // SAFETY: the caller's contract.
        unsafe { &mut *&raw mut CHILD }
    }

    fn die(code: i32) -> ! {
        // SAFETY: ends the child without running the game's exit handlers.
        unsafe { libc::_exit(code) }
    }

    /// The child's page-fault handler: a first touch saves the page and opens it for reads,
    /// a second opens it for writes. Anything else ends the child.
    extern "C" fn on_fault(_sig: c_int, info: *mut libc::siginfo_t, _uc: *mut c_void) {
        // SAFETY: the child's own state, on its only thread (the fault interrupted the call,
        // which holds no reference to it).
        let s = unsafe { me() };
        // SAFETY: the kernel's siginfo for this fault.
        let a = unsafe { (*info).si_addr() } as usize;
        let off = if a.wrapping_sub(s.vm) < GUEST {
            a - s.vm
        } else if s.view != s.vm && a.wrapping_sub(s.view) < GUEST {
            a - s.view
        } else {
            die(10)
        };
        if !(LO..HI).contains(&off) {
            die(11);
        }
        let ps = s.ps;
        let page = off & !(ps - 1);
        let idx = page / ps;
        let both = |prot: c_int| {
            // SAFETY: protection changes on the child's own copy of the arena and its view.
            unsafe {
                if libc::mprotect((s.vm + page) as *mut c_void, ps, prot) != 0
                    || (s.view != s.vm
                        && libc::mprotect((s.view + page) as *mut c_void, ps, prot) != 0)
                {
                    die(13);
                }
            }
        };
        match s.page[idx] {
            0 => {
                if s.n_read == MAX_PAGES {
                    die(12);
                }
                both(libc::PROT_READ);
                // SAFETY: the page is readable now; `saved` holds MAX_PAGES pages.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        (s.vm + page) as *const u8,
                        s.saved.add(s.n_read * ps),
                        ps,
                    )
                };
                s.read[s.n_read] = page as u32;
                s.n_read += 1;
                s.page[idx] = 1;
            }
            1 => {
                both(libc::PROT_READ | libc::PROT_WRITE);
                s.page[idx] = 2;
            }
            _ => die(12),
        }
    }

    extern "C" fn on_icall(ctx: *mut c_void, target: u32, phase: c_int) {
        // SAFETY: the child's own state, on its only thread.
        let s = unsafe { me() };
        if phase == 0 && !s.icalls[..s.n_icall].contains(&target) {
            if s.n_icall == MAX_ICALLS {
                die(12);
            }
            s.icalls[s.n_icall] = target;
            s.n_icall += 1;
        }
        if !s.prev_observer.is_null() {
            // SAFETY: the observer this one replaced, with the runtime's observer signature.
            unsafe {
                let prev: extern "C" fn(*mut c_void, u32, c_int) =
                    std::mem::transmute(s.prev_observer);
                prev(ctx, target, phase);
            }
        }
    }

    fn put(fd: c_int, b: &[u8]) {
        let mut at = 0;
        while at < b.len() {
            // SAFETY: writes from a live slice.
            let n = unsafe { libc::write(fd, b[at..].as_ptr() as *const c_void, b.len() - at) };
            if n <= 0 {
                die(14);
            }
            at += n as usize;
        }
    }

    fn words(w: &[u32]) -> &[u8] {
        // SAFETY: u32s viewed as their (little-endian, on this host) bytes.
        unsafe { std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 4) }
    }

    /// The recording child: runs the call under page tracking and writes the record. Makes
    /// no heap allocation and takes no lock another thread could have held at the fork.
    ///
    /// # Safety
    /// In the child just forked by [`record`], with its arguments.
    unsafe fn child(
        ctx: *mut c_void,
        func: u32,
        f: unsafe extern "C" fn(*mut c_void),
        ctx_size: u32,
        path: &CString,
    ) -> ! {
        IN_CHILD.store(true, Ordering::Relaxed);
        // SAFETY: the child's own state, then system calls on its own memory, then the call
        // as the game makes it (the caller's contract).
        unsafe {
            let s = me();
            libc::alarm(CHILD_SECONDS);
            let mut view: *mut u8 = std::ptr::null_mut();
            s.vm = aph_ppu_guest(&mut view) as usize;
            s.view = if view.is_null() { s.vm } else { view as usize };
            s.ps = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            if s.vm == 0 || !s.ps.is_power_of_two() || s.ps < 4096 {
                die(13);
            }
            // The fastmem view isn't inherited: alias it to this child's copy of the arena.
            if s.view != s.vm {
                #[allow(deprecated)]
                let task = libc::mach_task_self();
                let mut at = s.view as u64;
                let (mut cur, mut max) = (0, 0);
                let kr = mach_vm_remap(
                    task,
                    &mut at,
                    GUEST as u64,
                    0,
                    0x4000, // VM_FLAGS_FIXED | VM_FLAGS_OVERWRITE
                    task,
                    s.vm as u64,
                    0,
                    &mut cur,
                    &mut max,
                    2, // VM_INHERIT_NONE
                );
                if kr != 0 || at != s.view as u64 {
                    die(13);
                }
            }
            let saved = libc::mmap(
                std::ptr::null_mut(),
                MAX_PAGES * s.ps,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            if saved == libc::MAP_FAILED {
                die(13);
            }
            s.saved = saved as *mut u8;
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_fault as *const () as usize;
            sa.sa_flags = libc::SA_SIGINFO;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(libc::SIGSEGV, &sa, std::ptr::null_mut());
            libc::sigaction(libc::SIGBUS, &sa, std::ptr::null_mut());
            let cs = ctx_size as usize;
            std::ptr::copy_nonoverlapping(ctx as *const u8, s.entry_ctx.as_mut_ptr(), cs);
            s.prev_observer = aph_ppu_icall_observer(on_icall as *const c_void);
            if libc::mprotect(s.vm as *mut c_void, GUEST, libc::PROT_NONE) != 0
                || (s.view != s.vm
                    && libc::mprotect(s.view as *mut c_void, GUEST, libc::PROT_NONE) != 0)
            {
                die(13);
            }
            let t = Instant::now();
            aph_ppu_call(f, ctx);
            let run_ns = t.elapsed().as_nanos() as u64;
            // Only the fault handler touched `s` during the call.
            let s = me();
            let mut n_written = 0;
            for i in 0..s.n_read {
                let p = s.read[i];
                if s.page[p as usize / s.ps] == 2 {
                    s.written[n_written] = p;
                    n_written += 1;
                }
            }
            let head = Header {
                func,
                ctx_size,
                page_size: s.ps as u32,
                n_icall: s.n_icall as u32,
                n_read: s.n_read as u32,
                n_written: n_written as u32,
                run_ns,
            };
            let fd = libc::open(
                path.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
                0o644,
            );
            if fd < 0 {
                die(14);
            }
            let hb: [u8; HEADER] = head.to_bytes();
            put(fd, &hb);
            put(fd, &s.entry_ctx[..cs]);
            put(fd, std::slice::from_raw_parts(ctx as *const u8, cs));
            put(fd, words(&s.icalls[..s.n_icall]));
            put(fd, words(&s.read[..s.n_read]));
            put(fd, std::slice::from_raw_parts(s.saved, s.n_read * s.ps));
            put(fd, words(&s.written[..n_written]));
            for &p in &s.written[..n_written] {
                put(
                    fd,
                    std::slice::from_raw_parts((s.vm + p as usize) as *const u8, s.ps),
                );
            }
            libc::close(fd);
            die(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::format::{HEADER, Header, Record};

    #[test]
    fn a_record_parses_back() {
        let head = Header {
            func: 0x0055_C828,
            ctx_size: 8,
            page_size: 16,
            n_icall: 1,
            n_read: 2,
            n_written: 1,
            run_ns: 1234,
        };
        let mut b = head.to_bytes().to_vec();
        b.extend([1u8; 8]);
        b.extend([2u8; 8]);
        b.extend(0x0064_0000u32.to_le_bytes());
        b.extend(0x10000u32.to_le_bytes());
        b.extend(0x20000u32.to_le_bytes());
        b.extend([3u8; 16]);
        b.extend([4u8; 16]);
        b.extend(0x20000u32.to_le_bytes());
        b.extend([5u8; 16]);
        assert_eq!(b.len(), head.record_len());
        let r = Record::parse(&b).unwrap();
        assert_eq!(r.head, head);
        assert_eq!(r.entry_ctx, &[1u8; 8]);
        assert_eq!(r.exit_ctx, &[2u8; 8]);
        assert_eq!(r.icalls, vec![0x0064_0000]);
        assert_eq!(r.read[1], (0x20000, &[4u8; 16][..]));
        assert_eq!(r.written, vec![(0x20000, &[5u8; 16][..])]);
        assert!(Record::parse(&b[..b.len() - 1]).is_none());
        assert!(Header::parse(&b[..HEADER - 1]).is_none());
    }
}
