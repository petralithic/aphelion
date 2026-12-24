use super::*;

/// A recorded PUT: where it went and the bytes it wrote.
pub(super) type Put = (u32, Vec<u8>);

thread_local! {
    /// The lifted run's PUTs, while check mode is recording them on this thread.
    static LIFTED_PUTS: RefCell<Option<Vec<Put>>> = const { RefCell::new(None) };
}

/// Most PUTs one lifted run records. A run that never reaches [`check`] (the lifted code left
/// through `spu_halt`'s longjmp) would otherwise record every later PUT on its thread until the
/// next check; past the cap recording stops, and that check then reports a PUT mismatch.
pub(super) const MAX_LIFTED_PUTS: usize = 1 << 16;

/// The runtime's PUT hook while check mode is on: notes this thread's PUTs during a lifted
/// run, then hands every PUT to the hook it replaced. Called from C on every thread, so it must
/// not panic: `try_with` because the thread-local may already be gone while a thread exits.
extern "C" fn put_seen(ea: u32, size: u32) {
    let _ = LIFTED_PUTS.try_with(|l| {
        if let Ok(mut l) = l.try_borrow_mut()
            && let Some(puts) = l.as_mut()
        {
            if puts.len() >= MAX_LIFTED_PUTS {
                *l = None;
                return;
            }
            let mut bytes = vec![0u8; size as usize];
            // SAFETY: the bytes the PUT just wrote, in guest memory.
            unsafe { aph_vm_read(ea, bytes.as_mut_ptr(), size) };
            puts.push((ea, bytes));
        }
    });
    // SAFETY: forwards to the runtime's own hook, as if ours weren't there.
    unsafe { aph_put_hook_prev(ea, size) };
}

/// Puts [`put_seen`] in front of the runtime's PUT hook, once.
pub(super) fn chain_put_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: the C side saves the old hook before installing ours.
    ONCE.call_once(|| unsafe { aph_put_hook_chain(put_seen) });
}

/// The runtime's MFC for one SPU context.
pub(super) struct CtxMfc(pub(super) *mut c_void);

impl Mfc for CtxMfc {
    fn dma(&mut self, _ls: &Ls, lsa: u32, eal: u32, size: u32, tag: u32, cmd: u32) {
        // SAFETY: the context the lifted code was called with, on its own thread.
        unsafe { aph_spu_dma(self.0, lsa, eal, size, tag, cmd) }
    }
    fn wait_all(&mut self, mask: u32) {
        // SAFETY: as above.
        unsafe { aph_spu_wait_all(self.0, mask) }
    }
}

/// The MFC with PUTs held back and recorded: the check mode's first run.
///
/// Guest memory doesn't see the held-back PUTs, so a later GET of the same
/// bytes in the same run (a group whose sphere an earlier group just put)
/// would read stale data. Each GET is noted and, once its wait completes, the
/// recorded PUTs issued before it that it overlaps are laid over what arrived,
/// oldest first.
pub(super) struct Recording<'a> {
    inner: CtxMfc,
    puts: &'a mut Vec<Put>,
    /// GETs not yet overlaid, as (lsa, ea, size, tag, PUTs issued before it) pieces.
    gets: Vec<(u32, u32, u32, u32, usize)>,
    ls: *mut u8,
}

impl Recording<'_> {
    /// Overlays the GETs whose tag is in `mask` (the ones a wait just completed).
    pub(super) fn overlay(&mut self, mask: u32) {
        let (done, rest) = self
            .gets
            .drain(..)
            .partition(|g| mask & (1 << (g.3 & 31)) != 0);
        self.gets = rest;
        for (lsa, ea, size, _, before) in done {
            let end = ea.wrapping_add(size);
            for (pea, bytes) in &self.puts[..before] {
                let pend = pea.wrapping_add(bytes.len() as u32);
                let (from, to) = (ea.max(*pea), end.min(pend));
                for a in from..to {
                    let at = (lsa.wrapping_add(a - ea) as usize) & (LS_SIZE - 1);
                    // SAFETY: inside the context's local store (masked), on its own thread.
                    unsafe { *self.ls.add(at) = bytes[(a - pea) as usize] };
                }
            }
        }
    }
}

/// The transfers a list command makes, as the runtime's list runner walks it (spu_dma.h
/// `mfc_run_list`): one (local store address, EA, size) per non-empty element, each element
/// starting a new quadword at its EA's offset in one, up to an element with the
/// stall-and-notify bit.
///
/// The whole list is read before any piece moves (a GET may land on it). Up to 64 pieces
/// stay on the stack; a longer list goes to the heap.
pub(crate) fn list_pieces(
    ls: &Ls,
    lsa: u32,
    list: u32,
    size: u32,
) -> impl Iterator<Item = (u32, u32, u32)> + use<> {
    const FEW: usize = 64;
    let (mut few, mut len, mut many) = ([(0u32, 0u32, 0u32); FEW], 0, Vec::new());
    let mut to = lsa;
    for e in 0..size / 8 {
        let el = list.wrapping_add(8 * e);
        let (word, ea) = (ls.w(el), ls.w(el.wrapping_add(4)));
        let n = word & 0x7FFF;
        if n != 0 {
            let p = ((to & !15) | (ea & 15), ea, n);
            if len < FEW {
                few[len] = p;
                len += 1;
            } else {
                if many.is_empty() {
                    many.extend_from_slice(&few);
                }
                many.push(p);
            }
            to = (to & !15).wrapping_add((n + 15) & !15);
        }
        if word >> 31 != 0 {
            break;
        }
    }
    let k = if many.is_empty() { len } else { 0 };
    few.into_iter().take(k).chain(many)
}

impl Mfc for Recording<'_> {
    fn dma(&mut self, ls: &Ls, lsa: u32, eal: u32, size: u32, tag: u32, c: u32) {
        // GET and PUT in all their forms (barrier, fence, list); atomic and sync commands
        // (bit 7) go through as they are.
        let (get, put) = (c & 0xC0 == 0x40, c & 0xE0 == 0x20);
        let pieces = || match c & 4 {
            0 => vec![(lsa, eal, size)],
            _ => list_pieces(ls, lsa, eal, size).collect(),
        };
        if put {
            for (at, ea, n) in pieces() {
                self.puts.push((ea, ls.bytes_at(at, n as usize)));
            }
            return;
        }
        if get {
            for (at, ea, n) in pieces() {
                self.gets.push((at, ea, n, tag, self.puts.len()));
            }
        }
        self.inner.dma(ls, lsa, eal, size, tag, c);
    }
    fn wait_all(&mut self, mask: u32) {
        self.inner.wait_all(mask);
        self.overlay(mask);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Lifted,
    Native,
    Check,
}

pub(super) type Regs = [[u32; 4]; 128];

/// One kernel: its switch, its counters and the function itself.
pub(super) struct Kernel {
    pub(super) name: &'static str,
    var: &'static str,
    /// How it runs when its switch is unset or set to anything but `0`, `1` or `check`.
    default: Mode,
    /// When this says so, the kernel runs lifted whatever its switch says: another check
    /// needs the lifted code here.
    lifted_when: fn() -> bool,
    mode: OnceLock<Mode>,
    /// The registers the caller relies on after the call, one bit each: what check mode
    /// compares.
    kept: u128,
    // Statistics only: nothing else is ordered by them, so they're Relaxed, and a log line
    // may pair counts read a moment apart.
    checked: AtomicU64,
    different: AtomicU64,
    run: fn(&mut Ls, &mut Regs, &mut dyn Mfc),
    /// The DMA guard windows this job's lanes last had, for the inline runner.
    pub(super) guard: GuardSlot,
}

/// A job's DMA guard windows ([`Guarded`]: GET low and high, PUT low and high, at [`GUARD`])
/// as its lanes last had them in local store, where the game's job manager keeps them. Each
/// kernel has its own: nothing says every job's lanes keep the same windows.
/// The words are Relaxed: they're written only when they change (they don't, in practice),
/// and a reader that catches an update midway checks against a mix of two windows the game
/// set. `seen` is set (Release) after the words first hold a lane's windows; read with Acquire.
pub(super) struct GuardSlot {
    words: [AtomicU32; 4],
    seen: AtomicBool,
}

impl GuardSlot {
    pub(super) const fn new() -> Self {
        Self {
            words: [const { AtomicU32::new(0) }; 4],
            seen: AtomicBool::new(false),
        }
    }

    /// Notes the windows in a lane's local store, writing only when they changed so the lanes
    /// don't fight over the cache line: true when they changed.
    pub(super) fn note(&self, ls: &Ls) -> bool {
        let mut changed = !self.seen.load(Ordering::Acquire);
        for (i, w) in self.words.iter().enumerate() {
            let v = ls.w(GUARD + 4 * i as u32);
            if w.load(Ordering::Relaxed) != v {
                w.store(v, Ordering::Relaxed);
                changed = true;
            }
        }
        if changed {
            self.seen.store(true, Ordering::Release);
        }
        changed
    }

    /// The windows, once a lane has shown them.
    pub(super) fn get(&self) -> Option<[u32; 4]> {
        self.seen
            .load(Ordering::Acquire)
            .then(|| self.words.each_ref().map(|w| w.load(Ordering::Relaxed)))
    }
}

/// One job's DMA guard windows: GET low and high, PUT low and high.
pub(super) type Windows = [u32; 4];

/// The windows every seen slot agrees on: `Ok(None)` when no slot has been seen, `Err` with
/// two that differ.
pub(super) fn agreed(
    slots: impl IntoIterator<Item = Option<Windows>>,
) -> Result<Option<Windows>, (Windows, Windows)> {
    let mut common = None;
    for w in slots.into_iter().flatten() {
        match common {
            None => common = Some(w),
            Some(c) if c != w => return Err((c, w)),
            Some(_) => {}
        }
    }
    Ok(common)
}

/// r0, r1, r3 and the callee-saved r80..r127: what every job function's caller keeps.
pub(super) const KEPT: u128 = 0b1011 | (!0u128 << 80);

impl Kernel {
    pub(super) const fn new(
        name: &'static str,
        var: &'static str,
        kept: u128,
        run: fn(&mut Ls, &mut Regs, &mut dyn Mfc),
    ) -> Self {
        Self {
            name,
            var,
            kept,
            default: Mode::Native,
            lifted_when: || false,
            mode: OnceLock::new(),
            checked: AtomicU64::new(0),
            different: AtomicU64::new(0),
            run,
            guard: GuardSlot::new(),
        }
    }

    /// A kernel that runs only when its switch is `1` or `check`: one whose A/B hasn't
    /// settled yet.
    #[allow(dead_code)] // none off by default now; kept for the next kernel under A/B
    pub(super) const fn off_by_default(mut self) -> Self {
        self.default = Mode::Lifted;
        self
    }

    /// A kernel that runs lifted whenever `when` returns true, read once with its switch.
    pub(super) const fn lifted_when(mut self, when: fn() -> bool) -> Self {
        self.lifted_when = when;
        self
    }

    pub(super) fn mode(&self) -> Mode {
        *self.mode.get_or_init(|| {
            if (self.lifted_when)() {
                return Mode::Lifted;
            }
            match std::env::var(self.var).as_deref() {
                Ok("0") => Mode::Lifted,
                Ok("1") => Mode::Native,
                Ok("check") => Mode::Check,
                _ => self.default,
            }
        })
    }
}

pub(super) static BOUNDS: Kernel =
    Kernel::new("aph-bounds", "APH_NATIVE_BOUNDS", KEPT, |ls, gpr, mfc| {
        moby_bounds::batch(ls, gpr, mfc, Fpu::current())
    });
// The transform job also leaves its last tag status in r2. With `APH_INLINE_XFORM=check` the
// queued job always runs the lifted code, so that check compares the Rust kernel (inline) with
// the lifted SPU code rather than with itself.
pub(super) static XFORM: Kernel = Kernel::new(
    "aph-xform",
    "APH_NATIVE_XFORM",
    KEPT | 0b100,
    |ls, gpr, mfc| xform_consts::run(ls, gpr, mfc),
)
.lifted_when(|| inline_mode() == Inline::Check);

// The static query returns its count in r3 and restores everything else it touches.
pub(super) static COLLIDE: Kernel =
    Kernel::new("aph-collide", "APH_NATIVE_COLLIDE", KEPT, |ls, gpr, mfc| {
        broad_static::query(ls, gpr, mfc, Fpu::current())
    });

// The render-matrix job, like the transform job, leaves its last tag status in r2. On by
// default since 2026-12-04: the main thread waits for moby prerender and then this job (a
// serial chain) beside tie render; once the list GET prefetch shortened tie render, the
// chain set the wait, and the Rust job took 0.24 ms a frame off the main thread at 2x
//.
pub(super) static MATS: Kernel = Kernel::new(
    "aph-mats",
    "APH_NATIVE_MATS",
    KEPT | 0b100,
    |ls, gpr, mfc| render_mats::run(ls, gpr, mfc, Fpu::current()),
);

/// Every job kernel, for comparing their lanes' guard windows.
pub(super) static KERNELS: [&Kernel; 4] = [&BOUNDS, &XFORM, &COLLIDE, &MATS];

/// What a native run left, for the comparison after the lifted run.
pub(super) struct Pending {
    ls: Box<[u8; LS_SIZE]>,
    gpr: Regs,
    puts: Vec<Put>,
}

thread_local! {
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

/// The jobs' own DMA guard (job_B89800 0x1080 and 0x1050, job_B63680 0xAE0 and 0xAB0): before
/// each GET or PUT the SPU code stops unless the transfer is clear of a window in local store
/// ([`jobs::window_clear`]). List gathers (GETL) aren't guarded. A trip unwinds out of the
/// kernel with [`jobs::Stop`], as a kernel's own [`jobs::stop`] does, to [`enter`].
pub(super) struct Guarded<'a>(pub(super) &'a mut dyn Mfc);

impl Mfc for Guarded<'_> {
    fn dma(&mut self, ls: &Ls, lsa: u32, eal: u32, size: u32, tag: u32, c: u32) {
        let window = match c {
            cmd::GET => Some(GUARD),
            cmd::PUT => Some(GUARD + 8),
            _ => None,
        };
        if let Some(w) = window
            && !jobs::window_clear(ls, w, eal, size)
        {
            jobs::stop();
        }
        self.0.dma(ls, lsa, eal, size, tag, c);
    }
    fn wait_all(&mut self, mask: u32) {
        self.0.wait_all(mask);
    }
}

/// Runs a kernel behind the jobs' DMA guard: false when the guard tripped.
pub(super) fn run_guarded(k: &Kernel, ls: &mut Ls, regs: &mut Regs, mfc: &mut dyn Mfc) -> bool {
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        (k.run)(ls, regs, &mut Guarded(mfc))
    }));
    match run {
        Ok(()) => true,
        Err(p) if p.is::<jobs::Stop>() => false,
        Err(p) => std::panic::resume_unwind(p),
    }
}

pub(super) fn guarded<T>(k: &Kernel, f: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(_) => {
            let _ = writeln!(std::io::stderr(), "[{}] kernel panicked", k.name);
            std::process::abort()
        }
    }
}

/// Returns 1 when the function ran in Rust (the lifted code returns at once), 0 when the
/// lifted code should run, 2 when the lifted code should run and then [`check`] compare, and
/// 3 when the SPU stops where the job's own checks stop it (a DMA guard, see [`Guarded`], or
/// a kernel's [`jobs::stop`]).
///
/// The kernel works on a copy of the registers, written back when it's done: the DMA calls
/// hand C the whole context, and the runtime's MFC can write `gpr` itself (its cri-chain
/// injection writes r4), so no Rust reference into `gpr` lives across them.
///
/// The runtime can also stop the SPU from inside a DMA with a longjmp (`spu_halt`: 256
/// identical transfers in a row, or `YDKJ_STOP_HALT`), which would skip these frames. Neither
/// job repeats a transfer that way (each group or descriptor has its own addresses), and
/// `YDKJ_STOP_HALT` is a debugging switch for another title; don't use it with a kernel on.
///
/// # Safety
/// `ctx` is the SPU context the lifted code was called with, `ls` its local store
/// ([`LS_SIZE`] bytes) and `gpr` its 128 registers, all used only by this thread.
pub(super) unsafe fn enter(
    k: &Kernel,
    ctx: *mut c_void,
    ls: *mut u8,
    gpr: *mut [u32; 4],
    int_enable: u32,
) -> i32 {
    if inline_mode() != Inline::Off {
        // SAFETY: the caller's contract; read only, and dropped before anything else uses it.
        if k.guard.note(&unsafe { Ls::from_ptr(ls) }) {
            log_guard_mismatch(k);
        }
    }
    let m = k.mode();
    // With SPU interrupts on, the lifted code can stop partway: leave those to it.
    if m == Mode::Lifted || int_enable != 0 {
        return 0;
    }
    guarded(k, || {
        // SAFETY: the caller's contract.
        let mut lsv = unsafe { Ls::from_ptr(ls) };
        // SAFETY: as above; a plain copy, no reference kept.
        let mut copy: Regs = unsafe { std::ptr::read(gpr as *const Regs) };
        let regs = &mut copy;
        if m == Mode::Native {
            let done = run_guarded(k, &mut lsv, regs, &mut CtxMfc(ctx));
            // SAFETY: as above.
            unsafe { std::ptr::write(gpr as *mut Regs, copy) };
            // A stop (guard trip or failed check) stops the SPU where the lifted code would have.
            return if done { 1 } else { 3 };
        }
        let before_ls = lsv.snapshot();
        let mut puts = Vec::new();
        let mut rec = Recording {
            inner: CtxMfc(ctx),
            puts: &mut puts,
            gets: Vec::new(),
            ls: lsv.as_ptr() as *mut u8,
        };
        if !run_guarded(k, &mut lsv, regs, &mut rec) {
            // The native run would stop the SPU: let the lifted code run alone and stop it.
            // SAFETY: the caller's contract.
            unsafe { std::ptr::copy_nonoverlapping(before_ls.as_ptr(), ls, LS_SIZE) };
            let _ = writeln!(
                std::io::stderr(),
                "[{}] the SPU stops (DMA guard or bounds check)",
                k.name
            );
            return 0;
        }
        let after = Pending {
            ls: lsv.snapshot(),
            gpr: *regs,
            puts,
        };
        // Put the local store back for the lifted run (the registers were never touched).
        // SAFETY: the caller's contract.
        unsafe { std::ptr::copy_nonoverlapping(before_ls.as_ptr(), ls, LS_SIZE) };
        PENDING.with(|p| *p.borrow_mut() = Some(after));
        // Record the lifted run's PUTs, to compare with the native run's one by one.
        chain_put_hook();
        LIFTED_PUTS.with(|l| *l.borrow_mut() = Some(Vec::new()));
        2
    })
}

/// After the lifted run in check mode: compare it with the native run's results.
///
/// # Safety
/// As for [`enter`], right after the lifted function returned.
pub(super) unsafe fn check(k: &Kernel, ls: *const u8, gpr: *const [u32; 4]) {
    guarded(k, || {
        // Stop recording first, whatever happens next.
        let lifted_puts = LIFTED_PUTS
            .with(|l| l.borrow_mut().take())
            .unwrap_or_default();
        let Some(n) = PENDING.with(|p| p.borrow_mut().take()) else {
            return;
        };
        // SAFETY: the caller's contract.
        let (ls, gpr) = unsafe {
            (
                std::slice::from_raw_parts(ls, LS_SIZE),
                &*(gpr as *const Regs),
            )
        };
        let mut why = String::new();
        if let Some(a) = (0..LS_SIZE).find(|&i| ls[i] != n.ls[i]) {
            let diff = (a..LS_SIZE).filter(|&i| ls[i] != n.ls[i]).count();
            why += &format!(
                " ls@{a:05X} lifted {:02X} native {:02X} ({diff} bytes);",
                ls[a], n.ls[a]
            );
        }
        for r in (0..128).filter(|&r| k.kept >> r & 1 != 0) {
            if gpr[r] != n.gpr[r] {
                why += &format!(" r{r} lifted {:08X?} native {:08X?};", gpr[r], n.gpr[r]);
                break;
            }
        }
        // The same PUTs in the same order: address, size and bytes. A zero-size PUT moves
        // nothing and the runtime doesn't report it to the hook (the transform job opens with
        // one to EA 0), so those don't count on either side.
        let lifted_puts: Vec<&Put> = lifted_puts.iter().filter(|p| !p.1.is_empty()).collect();
        let native_puts: Vec<&Put> = n.puts.iter().filter(|p| !p.1.is_empty()).collect();
        if lifted_puts.len() != native_puts.len() {
            why += &format!(
                " puts: lifted {} native {};",
                lifted_puts.len(),
                native_puts.len()
            );
        }
        if let Some((i, (l, nat))) = lifted_puts
            .iter()
            .zip(&native_puts)
            .enumerate()
            .find(|(_, (l, nat))| l != nat)
        {
            why += &format!(
                " put #{i}: lifted {:08X}+{} native {:08X}+{};",
                l.0,
                l.1.len(),
                nat.0,
                nat.1.len()
            );
        }
        tally(k.name, &k.checked, &k.different, 20, &why);
    })
}

/// A check-mode run's count: `why` (empty when the run matched) on stderr for the first
/// `shown` that differ, and the totals at each power of two and every 10000 runs.
fn tally(name: &str, checked: &AtomicU64, different: &AtomicU64, shown: u64, why: &str) {
    let checked = checked.fetch_add(1, Ordering::Relaxed) + 1;
    let mut diff = different.load(Ordering::Relaxed);
    if !why.is_empty() {
        diff = different.fetch_add(1, Ordering::Relaxed) + 1;
        if diff <= shown {
            let _ = writeln!(std::io::stderr(), "[{name}] run {checked} differs:{why}");
        }
    }
    if checked.is_power_of_two() || checked.is_multiple_of(10_000) {
        let _ = writeln!(
            std::io::stderr(),
            "[{name}] check: {checked} runs, {diff} different"
        );
    }
}

/// A kernel's two entry points for the lift: `$batch` in place of the job function ([`enter`])
/// and `$check` after it in check mode ([`check`]). With a gate, calls it turns down (given
/// the 128 registers) run lifted.
macro_rules! entry {
    ($batch:ident, $check:ident, $k:expr $(, |$r:ident| $gate:expr)?) => {
        /// # Safety
        /// See [`enter`].
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $batch(
            ctx: *mut c_void,
            ls: *mut u8,
            gpr: *mut [u32; 4],
            int_enable: u32,
        ) -> i32 {
            $(
                // SAFETY: the caller's contract: 128 registers behind `gpr`, read here only.
                let $r = unsafe { &*gpr.cast::<Regs>() };
                if !$gate {
                    return 0;
                }
            )?
            // SAFETY: the caller's contract.
            unsafe { enter(&$k, ctx, ls, gpr, int_enable) }
        }

        /// # Safety
        /// See [`check`].
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $check(_ctx: *mut c_void, ls: *const u8, gpr: *const [u32; 4]) {
            // SAFETY: the caller's contract.
            unsafe { check(&$k, ls, gpr) }
        }
    };
}

// The moby bounds batch (lifted job_B89800 function 0x168).
entry!(aph_moby_bounds_batch, aph_moby_bounds_check, BOUNDS);
// The transform-constant job (lifted job_B63680 function 0x168).
entry!(aph_xform_consts_batch, aph_xform_consts_check, XFORM);
// The broad-phase collision job's static query (lifted job_B9B580 function 0x4B80). Calls
// whose box test or stack the kernel doesn't cover run lifted.
entry!(
    aph_collide_static_batch,
    aph_collide_static_check,
    COLLIDE,
    |r| { broad_static::supported(r[1][0], r[7][0]) }
);
// The render-matrix job (lifted job_B5D900 function 0x168). Calls with a stack pointer that
// isn't 16-aligned run lifted.
entry!(aph_render_mats_batch, aph_render_mats_check, MATS, |r| {
    render_mats::supported(r[1][0])
});

// ---- Tie render's hot loops ------------------------------------------------------------------
//
// `APH_NATIVE_TIE` picks how tie render's (42F58202, job_B5A280) list, filter and cull loops
// run: in Rust (jobs::tie_loops, jobs::tie_cull) unless it is `0`, then as the lifted SPU code.
// The lift calls the list and filter kernels at each loop's preheader and the cull kernel at
// the top of every trip; 1 means the loop ran and the lifted code goes on after it, 0 that it
// runs the lifted loop (switch off, SPU interrupts on, or the kernel's preconditions unmet). The replay benchmark checks them on recorded runs of the whole job.

pub(super) fn tie_loops_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("APH_NATIVE_TIE").as_deref() != Ok("0"))
}

/// # Safety
/// `ls` is the context's local store ([`LS_SIZE`] bytes) and `gpr` its 128 registers, both
/// touched only by this thread during the call.
pub(super) unsafe fn tie_loop(
    ls: *mut u8,
    gpr: *mut [u32; 4],
    int_enable: u32,
    run: fn(&mut Ls, &mut jobs::tie_loops::Regs) -> i32,
) -> i32 {
    if int_enable != 0 || !tie_loops_on() {
        return 0;
    }
    // SAFETY: the caller's contract.
    let (mut ls, gpr) = unsafe { (Ls::from_ptr(ls), &mut *gpr.cast::<Regs>()) };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut ls, gpr))).unwrap_or(0)
}

macro_rules! tie {
    ($($(#[$doc:meta])* $name:ident => $run:expr;)*) => {$(
        $(#[$doc])*
        ///
        /// # Safety
        /// See [`tie_loop`].
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(ls: *mut u8, gpr: *mut [u32; 4], int_enable: u32) -> i32 {
            // SAFETY: the caller's contract.
            unsafe { tie_loop(ls, gpr, int_enable, $run) }
        }
    )*};
}

tie! {
    /// Tie render's list loop (lifted job_B5A280 0xEE0).
    aph_tie_list => |ls, r| i32::from(jobs::tie_loops::list(ls, r));
    /// Tie render's filter loop (lifted job_B5A280 0xFC8).
    aph_tie_filter => |ls, r| i32::from(jobs::tie_loops::filter(ls, r));
    /// Tie render's cull loop (lifted job_B5A280 0x10B4), from the top of a trip: 1 when the
    /// loop ran to its end, 2 when its last trip straddled a plane (the lift leaves for 0x2288
    /// as that trip does), 0 when the lifted code runs it ([`jobs::tie_cull::cull`]).
    aph_tie_cull => jobs::tie_cull::run;
    /// Tie render's box test (lifted job_B5A280 function 0x270), whole: 1 when it ran (r3 is
    /// the result; the function returns), 0 when the lifted function runs
    /// ([`jobs::tie_box::test`]).
    aph_tie_box => jobs::tie_box::run;
}

// ---- The narrow-phase collision job's mesh leaves --------------------------------------------
//
// `APH_NATIVE_NARROW` picks how the narrow-phase collision job's (job_B8A980) vertex transform
// (0x120) and triangle gather (0x380) run: in Rust (jobs::narrow_mesh) unless it is `0`. On
// x86-64 only with `1` or `check`: without NEON each step is the exact scalar form, and the
// lifted SSE code with the same results is quicker. The lift enters each at its wrapper; 1 means the function ran (the lifted code returns), 0 that the
// lifted function runs (switch off, SPU interrupts on, or the kernel declined).

use jobs::narrow_seg as seg;

fn narrow_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| narrow_from(std::env::var("APH_NATIVE_NARROW").ok().as_deref()))
}

/// `APH_NATIVE_NARROW`'s answer: its default is the quicker one on this processor.
fn narrow_from(v: Option<&str>) -> bool {
    v.map_or(cfg!(target_arch = "aarch64"), |v| v != "0")
}

/// # Safety
/// As for [`tie_loop`].
unsafe fn narrow_leaf(
    ls: *mut u8,
    gpr: *mut [u32; 4],
    on: bool,
    run: impl FnOnce(*mut u8, &mut jobs::spu_ops::Regs) -> bool,
) -> i32 {
    if !on || !narrow_on() {
        return 0;
    }
    // SAFETY: the caller's contract.
    let gpr = unsafe { &mut *gpr.cast::<jobs::spu_ops::Regs>() };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(ls, gpr))).map_or(0, i32::from)
}

/// The narrow-phase collision job's vertex transform (lifted job_B8A980 function 0x120), whole
/// ([`jobs::narrow_mesh::transform`]).
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_xform(ls: *mut u8, gpr: *mut [u32; 4], int_enable: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { narrow_leaf(ls, gpr, int_enable == 0, jobs::narrow_mesh::transform) }
}

/// The narrow-phase collision job's triangle gather (lifted job_B8A980 function 0x380), whole
/// ([`jobs::narrow_mesh::gather`]).
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_gather(
    ls: *mut u8,
    gpr: *mut [u32; 4],
    int_enable: u32,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { narrow_leaf(ls, gpr, int_enable == 0, jobs::narrow_mesh::gather) }
}

/// The narrow-phase collision job's per-object mesh path (lifted job_B8A980, 0x9948 up to
/// the overlay call at 0x9BC0, with 0x6EA0, 0xCEC0, 0x120, 0xCCE8 and 0x380), whole
/// ([`jobs::narrow_obj::mesh`]). 1 means the lifted code goes on at the overlay call, 0 that
/// it runs from 0x9948.
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_mesh(ls: *mut u8, gpr: *mut [u32; 4], int_enable: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { mesh_path(ls, gpr, int_enable == 0, jobs::narrow_obj::mesh) }
}

/// The same path of the moving sphere's callback (0xC888 up to the overlay call after 0xCB10),
/// whole ([`jobs::narrow_obj::sweep`]). 1 means the lifted code goes on at 0xCB10, 0 that it
/// runs from 0xC888.
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_sweep(ls: *mut u8, gpr: *mut [u32; 4], int_enable: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { mesh_path(ls, gpr, int_enable == 0, jobs::narrow_obj::sweep) }
}

/// A mesh path's kernel, or in check mode its run on a copy.
///
/// # Safety
/// See [`tie_loop`].
unsafe fn mesh_path(
    ls: *mut u8,
    gpr: *mut [u32; 4],
    on: bool,
    kernel: fn(*mut u8, &mut Regs) -> bool,
) -> i32 {
    if !mesh_check() {
        // SAFETY: the caller's contract.
        return unsafe { narrow_leaf(ls, gpr, on, kernel) };
    }
    if on {
        // Check mode: the kernel on a copy of the store and registers; the lifted span runs.
        // SAFETY: the caller's contract.
        let (store, regs) = unsafe { view(ls, gpr) };
        let (mut copy, mut r) = (store.to_vec(), *regs);
        let took = kernel(copy.as_mut_ptr(), &mut r);
        MESH_RUN.with(|c| *c.borrow_mut() = took.then_some((copy, r)));
    }
    0
}

/// The whole store behind `ls` and the 128 registers at `gpr`.
///
/// # Safety
/// Both valid, and not written while the borrows live.
unsafe fn view<'a>(ls: *mut u8, gpr: *mut [u32; 4]) -> (&'a [u8], &'a Regs) {
    // SAFETY: the caller's contract.
    unsafe {
        (
            std::slice::from_raw_parts(ls, LS_SIZE),
            &*gpr.cast::<Regs>(),
        )
    }
}

/// `APH_NATIVE_NARROW=check`: the mesh path runs lifted, and [`aph_narrow_mesh_check`]
/// compares it with the kernel's run on a copy.
fn mesh_check() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("APH_NATIVE_NARROW").as_deref() == Ok("check"))
}

thread_local! {
    /// The kernel's store and registers in check mode, until the lifted span ends.
    static MESH_RUN: std::cell::RefCell<Option<(Vec<u8>, jobs::spu_ops::Regs)>> =
        const { std::cell::RefCell::new(None) };
}

/// Where a lifted mesh path reaches 0x9BC0 or 0xCB10 (after the kernel, or after the lifted span):
/// in check mode, the span's store and registers (r0, r1, r3 and r80 to r100) against the
/// kernel's, a count and the first differences on stderr. Returns 0.
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_mesh_check(ls: *mut u8, gpr: *mut [u32; 4], _: u32) -> i32 {
    static RUNS: AtomicU64 = AtomicU64::new(0);
    static DIFFERENT: AtomicU64 = AtomicU64::new(0);
    if !mesh_check() {
        return 0;
    }
    let Some((copy, r)) = MESH_RUN.with(|c| c.borrow_mut().take()) else {
        return 0;
    };
    // SAFETY: the caller's contract.
    let (store, regs) = unsafe { view(ls, gpr) };
    let quads: Vec<usize> = (0..LS_SIZE)
        .step_by(16)
        .filter(|&q| store[q..q + 16] != copy[q..q + 16])
        .take(8)
        .collect();
    let kept: Vec<usize> = [0, 1, 3]
        .into_iter()
        .chain(80..101)
        .filter(|&k| regs[k] != r[k])
        .collect();
    let mut why = String::new();
    if !quads.is_empty() || !kept.is_empty() {
        why = format!(" quadwords {quads:X?} registers {kept:?}");
    }
    tally("aph-narrow-mesh", &RUNS, &DIFFERENT, 8, &why);
    0
}

/// The narrow-phase collision job's segment closest points (its overlay module
/// sub_DBF400_10D00, function 0x10F70 with its tail 0x11000), whole
/// ([`jobs::narrow_seg::closest`]). `delta` is the module's frame (ls_delta plus reloc_delta);
/// 1 means the function ran, 0 that the lifted function runs.
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_closest(ls: *mut u8, gpr: *mut [u32; 4], delta: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { narrow_leaf(ls, gpr, true, |ls, r| seg::closest(ls, r, delta)) }
}

/// The narrow-phase collision job's capsule test end (its overlay module sub_DBF400_10D00,
/// 0x11450 through the return in 0x11418), whole ([`jobs::narrow_seg::capsule`]). `delta` is
/// the module's frame; 1 means the function returned, 0 that the lifted code runs.
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_capsule(ls: *mut u8, gpr: *mut [u32; 4], delta: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { narrow_leaf(ls, gpr, true, |ls, r| seg::capsule(ls, r, delta)) }
}

/// The narrow-phase collision job's capsule-against-triangle test (its overlay module
/// sub_DBF400_10D00, 0x11190 through the return in 0x11418), whole
/// ([`jobs::narrow_seg::triangle`]). `delta` is the module's frame; 1 means the function
/// returned, 0 that the lifted code runs.
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_tri(ls: *mut u8, gpr: *mut [u32; 4], delta: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { narrow_leaf(ls, gpr, true, |ls, r| seg::triangle(ls, r, delta)) }
}

/// The narrow-phase collision job's capsule-against-triangles loop (its overlay module
/// sub_DBF400_10D00, entry 0x10D30 through its return), whole
/// ([`jobs::narrow_seg::triangles`]). `delta` is the module's frame; 1 means the function
/// returned, 0 that the lifted code runs.
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_tris(ls: *mut u8, gpr: *mut [u32; 4], delta: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { narrow_leaf(ls, gpr, true, |ls, r| seg::triangles(ls, r, delta)) }
}

/// The narrow-phase collision job's segment-against-triangles loop (its overlay module
/// sub_DBDB00_10D00, entry 0x10D30 through its return), whole ([`jobs::narrow_ray::rays`]).
/// `delta` is the module's frame; 1 means the function returned, 0 that the lifted code runs.
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_rays(ls: *mut u8, gpr: *mut [u32; 4], delta: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { narrow_leaf(ls, gpr, true, |ls, r| jobs::narrow_ray::rays(ls, r, delta)) }
}

/// The narrow-phase collision job's path-against-sphere test (its overlay module
/// sub_DBBB80_11F00, function 0x12C70 with its tails), whole ([`jobs::narrow_box::sphere`]). 1
/// means the function returned, 0 that the lifted code runs.
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_sphere(ls: *mut u8, gpr: *mut [u32; 4], _delta: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { narrow_leaf(ls, gpr, true, jobs::narrow_box::sphere) }
}

/// The narrow-phase collision job's path-against-box test (sub_DBBB80_11F00, function 0x13410
/// with its tails and calls), whole ([`jobs::narrow_box::capsule_box`]). `delta` is the module's
/// frame; 1 means the function returned, 0 that the lifted code runs.
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_box(ls: *mut u8, gpr: *mut [u32; 4], delta: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        narrow_leaf(ls, gpr, true, |ls, r| {
            jobs::narrow_box::capsule_box(ls, r, delta)
        })
    }
}

/// The narrow-phase collision job's moving-sphere-against-triangles loop (its overlay module
/// sub_DBA980_10D00, function 0x10D30 with its tails and calls), whole
/// ([`jobs::narrow_path::path`]). `delta` is the module's frame; 1 means the function returned, 0
/// that the lifted code runs.
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_path(ls: *mut u8, gpr: *mut [u32; 4], delta: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { narrow_leaf(ls, gpr, true, |ls, r| jobs::narrow_path::path(ls, r, delta)) }
}

// ---- The vertex-transform job's leaves ---------------------------------------------------------
//
// `APH_NATIVE_VTX` picks how the vertex-transform job's (job_AFA200) vertex loop (0x120) and
// triangle cull (0x3D0) run: in Rust (jobs::vtx) unless it is `0`. As for the narrow leaves, 1
// means the function ran and 0 that the lifted function runs.

fn vtx_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("APH_NATIVE_VTX").as_deref() != Ok("0"))
}

/// # Safety
/// As for [`tie_loop`].
unsafe fn vtx_leaf(
    ls: *mut u8,
    gpr: *mut [u32; 4],
    int_enable: u32,
    run: fn(*mut u8, &mut jobs::spu_ops::Regs) -> bool,
) -> i32 {
    if int_enable != 0 || !vtx_on() {
        return 0;
    }
    // SAFETY: the caller's contract.
    let gpr = unsafe { &mut *gpr.cast::<jobs::spu_ops::Regs>() };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(ls, gpr))).map_or(0, i32::from)
}

/// The vertex-transform job's vertex loop (lifted job_AFA200 function 0x120), whole
/// ([`jobs::vtx::transform`]).
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_vtx_xform(ls: *mut u8, gpr: *mut [u32; 4], int_enable: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { vtx_leaf(ls, gpr, int_enable, jobs::vtx::transform) }
}

/// The vertex-transform job's triangle cull (lifted job_AFA200 function 0x3D0), whole
/// ([`jobs::vtx::cull`]).
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_vtx_cull(ls: *mut u8, gpr: *mut [u32; 4], int_enable: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { vtx_leaf(ls, gpr, int_enable, jobs::vtx::cull) }
}

#[cfg(test)]
mod tests {
    use super::narrow_from;

    #[test]
    fn narrow_kernels_run_where_they_are_quicker() {
        assert_eq!(narrow_from(None), cfg!(target_arch = "aarch64"));
        assert!(!narrow_from(Some("0")));
        assert!(narrow_from(Some("1")) && narrow_from(Some("check")));
    }
}
