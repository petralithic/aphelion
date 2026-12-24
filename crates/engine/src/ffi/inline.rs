use super::*;

// ---- The transform-constant job on the submitting PPU thread ---------------------------------
//
// The main thread submits 43F00602 (moby_consts_submit, 1.20 func_006458C0, 1.00 func_00644FC0)
// and waits for it right away (moby_consts_wait: func_00645874, func_00644F74, the job wait at lr
// 00645898 / 00644F98), so nothing overlaps it. `APH_INLINE_XFORM` picks how it runs:
//
// - unset or `0`: as before, a job on the SPU lanes.
// - `1`: never queued. The submit leaves the handle at module + 0x388 zero (what a skipped
//   submit leaves, and what the wait itself stores), so the wait returns at once, and the
//   kernel runs right after that wait on the PPU thread against guest memory: its local store
//   is a host buffer, GETs copy from guest memory, PUTs copy into it with the same coherency
//   notices and PUT hook as an SPU PUT, and its GETs and PUTs pass the same DMA guard (the
//   windows the game keeps in a lane's local store, see [`inline_guard`]). A guard trip
//   stops the game with the reason: the SPU job would stop there and never complete. It runs
//   at the wait rather than the submit: no later than the SPU could have finished, so it reads
//   inputs at least as new as the SPU did, and nothing reads the output before the wait
//   returns.
// - `check`: queued as before, and always as the lifted SPU code (`APH_NATIVE_XFORM` is
//   ignored); after the wait the Rust kernel runs the same way with its PUTs held back and
//   compared, byte for byte, with what the lifted job left in guest memory; a guard trip
//   counts as a difference.
//
// The job needs no SPU float state (it only copies), no lock lines, events or peer local
// store, and its only completion signal is the handle the wait polls.

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Inline {
    Off,
    On,
    Check,
}

pub(super) fn inline_mode() -> Inline {
    static MODE: OnceLock<Inline> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("APH_INLINE_XFORM").as_deref() {
        Ok("1") => Inline::On,
        Ok("check") => Inline::Check,
        _ => Inline::Off,
    })
}

/// The submitted jobs not yet run: (module base, descriptor array EA, descriptor count).
/// Submit and wait run on the game's main thread; the lock only makes another thread safe.
pub(super) static INLINE_PENDING: std::sync::Mutex<Vec<(u32, u32, u32)>> =
    std::sync::Mutex::new(Vec::new());
// Statistics only (Relaxed, as for the kernels).
pub(super) static INLINE_RUNS: AtomicU64 = AtomicU64::new(0);
pub(super) static INLINE_DIFFERENT: AtomicU64 = AtomicU64::new(0);

/// The descriptors fit the job's local store (0xD80 up to its first block buffer at 0x10E00).
pub(super) const INLINE_MAX_DESCS: u32 = 0x1_0000 / 16;

/// Guest memory as the job's MFC, from the PPU thread.
pub(super) struct GuestMfc;

impl GuestMfc {
    fn get(ls: &Ls, lsa: u32, ea: u32, n: u32) {
        // SAFETY: get_into hands it a destination with room for the k bytes.
        get_into(ls, lsa, ea, n, |ea, dst, k| unsafe {
            aph_vm_read(ea, dst, k)
        });
    }
}

/// Reads `n` bytes from `ea` straight into local store at `lsa` with `read(ea, dst, k)`: one
/// read, or two when the range wraps past the end of local store.
pub(super) fn get_into(
    ls: &Ls,
    lsa: u32,
    ea: u32,
    n: u32,
    mut read: impl FnMut(u32, *mut u8, u32),
) {
    let p = ls.as_ptr() as *mut u8;
    let (mut at, mut ea, mut left) = (lsa as usize & (LS_SIZE - 1), ea, n as usize);
    while left != 0 {
        let k = left.min(LS_SIZE - at);
        // SAFETY: at < LS_SIZE, so the pointer is inside the local store, with k bytes after it.
        read(ea, unsafe { p.add(at) }, k as u32);
        ea = ea.wrapping_add(k as u32);
        left -= k;
        at = 0;
    }
}

impl Mfc for GuestMfc {
    fn dma(&mut self, ls: &Ls, lsa: u32, eal: u32, size: u32, _tag: u32, c: u32) {
        match c {
            cmd::GET => Self::get(ls, lsa, eal, size),
            cmd::GETL => {
                for (to, ea, n) in list_pieces(ls, lsa, eal, size) {
                    Self::get(ls, to, ea, n);
                }
            }
            cmd::PUT if size != 0 => {
                let bytes = ls.bytes_at(lsa, size as usize);
                // SAFETY: the bytes the SPU would PUT, to the address it would PUT them.
                unsafe { aph_ppu_put(eal, bytes.as_ptr(), bytes.len() as u32) }
            }
            cmd::PUT => {}
            _ => {
                let _ = writeln!(std::io::stderr(), "[aph-inline-xform] MFC command {c:X}");
                std::process::abort()
            }
        }
    }
    fn wait_all(&mut self, _mask: u32) {}
}

/// Another MFC with the PUTs held back and recorded: check mode.
pub(super) struct Held<'a> {
    pub(super) inner: &'a mut dyn Mfc,
    pub(super) puts: &'a mut Vec<Put>,
}

impl Mfc for Held<'_> {
    fn dma(&mut self, ls: &Ls, lsa: u32, eal: u32, size: u32, tag: u32, c: u32) {
        if c == cmd::PUT {
            self.puts.push((eal, ls.bytes_at(lsa, size as usize)));
        } else {
            self.inner.dma(ls, lsa, eal, size, tag, c);
        }
    }
    fn wait_all(&mut self, mask: u32) {
        self.inner.wait_all(mask);
    }
}

thread_local! {
    static INLINE_LS: RefCell<Box<[u8; LS_SIZE]>> =
        RefCell::new(vec![0u8; LS_SIZE].into_boxed_slice().try_into().unwrap());
}

/// Logs, once, a job whose lanes' guard windows differ from another job's: evidence on
/// whether the windows the inline runner borrows (see [`inline_guard`]) are per job.
pub(super) fn log_guard_mismatch(k: &Kernel) {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    let Some(mine) = k.guard.get() else { return };
    for other in KERNELS {
        if std::ptr::eq(other, k) {
            continue;
        }
        if let Some(theirs) = other.guard.get()
            && theirs != mine
            && !LOGGED.swap(true, Ordering::Relaxed)
        {
            let _ = writeln!(
                std::io::stderr(),
                "[aph-guard] {} lanes' DMA guard windows {mine:08X?} differ from {}'s {theirs:08X?}",
                k.name,
                other.name
            );
        }
    }
}

/// The DMA guard windows for the inline transform run. Its local store has no job manager,
/// so it borrows a lane's: the transform job's own lanes' when they've shown them (check
/// mode, or before `APH_INLINE_XFORM=1` took effect), otherwise those every other job's lanes
/// agree on. When they disagree there is no window to trust: the run goes unguarded, and that
/// is logged once.
pub(super) fn inline_guard() -> Option<[u32; 4]> {
    if let Some(w) = XFORM.guard.get() {
        return Some(w);
    }
    match agreed(KERNELS.iter().map(|k| k.guard.get())) {
        Ok(w) => w,
        Err((a, b)) => {
            static LOGGED: AtomicBool = AtomicBool::new(false);
            if !LOGGED.swap(true, Ordering::Relaxed) {
                let _ = writeln!(
                    std::io::stderr(),
                    "[aph-inline-xform] the jobs' DMA guard windows differ ({a:08X?}, {b:08X?}) and the transform job's lanes haven't shown theirs: running unguarded"
                );
            }
            None
        }
    }
}

/// Runs the job's main function over `n` descriptors at `ea`, on this thread, behind the DMA
/// guard `guard` (no guard when `None`): false when the guard tripped, where the SPU job
/// would have stopped.
pub(super) fn run_inline(ea: u32, n: u32, guard: Option<[u32; 4]>, mfc: &mut dyn Mfc) -> bool {
    INLINE_LS.with(|ls| {
        let mut ls = ls.borrow_mut();
        let mut ls = Ls::new(&mut ls);
        let mut gpr: Regs = [[0; 4]; 128];
        // Its frame where an SPU job's stack is, clear of everything the job uses.
        gpr[1] = [0x3_F000, 0, 0, 0];
        gpr[3] = [ea, 0, 0, 0];
        gpr[4] = [n, 0, 0, 0];
        let Some(windows) = guard else {
            xform_consts::run(&mut ls, &mut gpr, mfc);
            return true;
        };
        for (i, w) in windows.into_iter().enumerate() {
            ls.set_w(GUARD + 4 * i as u32, w);
        }
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            xform_consts::run(&mut ls, &mut gpr, &mut Guarded(mfc))
        }));
        match run {
            Ok(()) => true,
            Err(p) if p.is::<jobs::Stop>() => false,
            Err(p) => std::panic::resume_unwind(p),
        }
    })
}

/// `APH_INLINE_XFORM=1`: runs the job inline, and stops the game when the guard trips. The
/// SPU job stops at that point and never completes, so the game would wait for it forever;
/// carrying on instead would hand it half-written transform constants. Stopping with the
/// reason is the honest outcome.
pub(super) fn run_inline_or_stop(ea: u32, n: u32, guard: Option<[u32; 4]>, mfc: &mut dyn Mfc) {
    if !run_inline(ea, n, guard, mfc) {
        let _ = writeln!(
            std::io::stderr(),
            "[aph-inline-xform] the transform job stops at its DMA guard ({n} descriptors at {ea:08X}): on the SPU it would stop here and the game would wait for it forever. Stopping the game; APH_INLINE_XFORM=0 runs the job on the SPU."
        );
        std::process::abort()
    }
}

/// moby_consts_submit, after it read the descriptor array and count from module + 0x108 and
/// + 0x104: 1 when the job won't be queued (the caller zeroes the handle and returns).
///
/// # Safety
/// `base` is the moby module's base (the submit's r31), on the game thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_xform_inline_submit(base: u32) -> i32 {
    let mode = inline_mode();
    if mode == Inline::Off {
        return 0;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: the module's argument words in guest memory.
        let (n, ea) = unsafe {
            (
                aph_vm_read32(base.wrapping_add(0x104)),
                aph_vm_read32(base.wrapping_add(0x108)),
            )
        };
        // The submit skips counts 0 and ~0 itself; leave those, and arrays the job couldn't
        // hold, to it.
        if n.wrapping_sub(1) > 0xFFFF_FFFD || n > INLINE_MAX_DESCS {
            return 0;
        }
        let mut p = INLINE_PENDING.lock().unwrap_or_else(|e| e.into_inner());
        // A second submit before the wait (at most one is pending per base): inline, the
        // first job runs now, in submit order; in check mode the queue ran it and it's
        // dropped unchecked.
        if let Some(i) = p.iter().position(|j| j.0 == base) {
            let (_, ea0, n0) = p.remove(i);
            if mode == Inline::On {
                run_inline_or_stop(ea0, n0, inline_guard(), &mut GuestMfc);
                INLINE_RUNS.fetch_add(1, Ordering::Relaxed);
            }
        }
        p.push((base, ea, n));
        i32::from(mode == Inline::On)
    })
    .unwrap_or_else(|_| {
        let _ = writeln!(std::io::stderr(), "[aph-inline-xform] submit panicked");
        std::process::abort()
    })
}

/// moby_consts_wait, right after its job wait returned.
///
/// # Safety
/// `base` is the moby module's base (the wait's r29), on the game thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_xform_inline_wait(base: u32) {
    let mode = inline_mode();
    if mode == Inline::Off {
        return;
    }
    let run = std::panic::catch_unwind(|| {
        let job = {
            let mut p = INLINE_PENDING.lock().unwrap_or_else(|e| e.into_inner());
            let i = p.iter().position(|j| j.0 == base);
            i.map(|i| p.remove(i))
        };
        let Some((_, ea, n)) = job else { return };
        if mode == Inline::On {
            run_inline_or_stop(ea, n, inline_guard(), &mut GuestMfc);
            INLINE_RUNS.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let mut puts = Vec::new();
        let finished = run_inline(
            ea,
            n,
            inline_guard(),
            &mut Held {
                inner: &mut GuestMfc,
                puts: &mut puts,
            },
        );
        // A trip is a difference: the lifted job got past the wait, so it finished.
        let diff = if finished {
            inline_compare(&puts, |ea, buf| {
                // SAFETY: guest memory the SPU job just wrote.
                unsafe { aph_vm_read(ea, buf.as_mut_ptr(), buf.len() as u32) }
            })
        } else {
            Some(format!(
                "the inline run stops at the DMA guard ({n} descriptors at {ea:08X})"
            ))
        };
        let runs = INLINE_RUNS.fetch_add(1, Ordering::Relaxed) + 1;
        let mut different = INLINE_DIFFERENT.load(Ordering::Relaxed);
        if let Some(why) = diff {
            different = INLINE_DIFFERENT.fetch_add(1, Ordering::Relaxed) + 1;
            if different <= 20 {
                let _ = writeln!(
                    std::io::stderr(),
                    "[aph-inline-xform] run {runs} differs: {why}"
                );
            }
        }
        if runs.is_power_of_two() || runs.is_multiple_of(10_000) {
            let _ = writeln!(
                std::io::stderr(),
                "[aph-inline-xform] check: {runs} runs, {different} different"
            );
        }
    });
    if run.is_err() {
        let _ = writeln!(std::io::stderr(), "[aph-inline-xform] wait panicked");
        std::process::abort()
    }
}

/// The first held-back PUT whose bytes guest memory doesn't hold (`read` fills a buffer from
/// guest memory), as a message; zero-size PUTs move nothing and don't count.
pub(super) fn inline_compare(puts: &[Put], mut read: impl FnMut(u32, &mut [u8])) -> Option<String> {
    let mut buf = Vec::new();
    for (i, (ea, bytes)) in puts.iter().filter(|p| !p.1.is_empty()).enumerate() {
        buf.resize(bytes.len(), 0);
        read(*ea, &mut buf);
        if let Some(at) = (0..bytes.len()).find(|&k| buf[k] != bytes[k]) {
            return Some(format!(
                "put #{i} {ea:08X}+{}: byte {at} memory {:02X} inline {:02X}",
                bytes.len(),
                buf[at],
                bytes[at]
            ));
        }
    }
    None
}
