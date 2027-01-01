use super::*;

use std::cell::UnsafeCell;

use crate::jobs::broad_cmd::Contacts;
use crate::jobs::contact_here::{self, Guest, Here};
use crate::jobs::narrow_cmd::Ran;
use crate::replay::{self, Job, Xfer};

/// A recorded transfer: where in main memory and the bytes.
pub(super) type Put = (u32, Vec<u8>);
/// What a GET brought from where, and how many PUTs the run had done.
type Get = (Put, usize);

/// A transfer of the lifted run, and whether it was a lock line's.
type Seen = (bool, Xfer);

thread_local! {
    /// The lifted run's local store and its transfers, while check mode is recording them on this
    /// thread.
    static LIFTED_XFERS: RefCell<Option<(*const u8, Vec<Seen>)>> = const { RefCell::new(None) };
}

/// The runtime's transfer hook while check mode is on: notes this thread's GETs and PUTs during a
/// lifted run, then hands every one to the hook it replaced. The bytes are the local store's: in
/// main memory the game's own threads can have changed them by now. Called from C on every thread,
/// so it must not panic: `try_with` because the thread-local may already be gone while a thread
/// exits.
extern "C" fn xfer_seen(ctx: *const c_void, c: u32, lsa: u32, ea: u32, size: u32) {
    let _ = LIFTED_XFERS.try_with(|l| {
        if let Ok(mut l) = l.try_borrow_mut()
            && let Some((ls, xfers)) = l.as_mut()
            && (lsa as usize) < LS_SIZE
        {
            if xfers.len() >= MAX_LIFTED_XFERS {
                *l = None;
                return;
            }
            let n = (size as usize).min(LS_SIZE - lsa as usize);
            // SAFETY: inside the running context's local store, on its own thread.
            let bytes = unsafe { std::slice::from_raw_parts(ls.add(lsa as usize), n) };
            let xfer = Xfer {
                put: c & 0x40 == 0,
                lsa,
                ea,
                data: bytes.to_vec().into(),
            };
            xfers.push((c & 0x80 != 0, xfer));
        }
    });
    // SAFETY: forwards to the hook that was there, as if ours weren't.
    unsafe { aph_xfer_hook_prev(ctx, c, lsa, ea, size) };
}

/// Most transfers one lifted run records. A run that never reaches [`check`] (the lifted code left
/// through `spu_halt`'s longjmp) would otherwise record every later one on its thread until the
/// next check; past the cap recording stops, and that check then reports a PUT mismatch.
const MAX_LIFTED_XFERS: usize = 1 << 16;

/// Puts [`xfer_seen`] in front of the runtime's hook, once.
pub(super) fn chain_xfer_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: the C side saves the old hook before installing ours.
    ONCE.call_once(|| unsafe { aph_xfer_hook_chain(xfer_seen) });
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
    fn view(&mut self, _ls: &Ls, ea: u32, size: u32) -> Option<View> {
        // SAFETY: as above.
        unsafe { aph_spu_view(self.0, ea, size) }
    }
}

impl LockMfc for CtxMfc {
    fn atomic_stat(&mut self) -> u32 {
        // SAFETY: as above.
        unsafe { aph_spu_rdch(self.0, RD_ATOMIC_STAT) }
    }
    fn clock(&mut self) -> u32 {
        // SAFETY: as above.
        unsafe { aph_spu_rdch(self.0, 8) }
    }
}

/// The MFC with PUTs held back and recorded: the check mode's first run.
///
/// Guest memory doesn't see the held-back PUTs, so a later GET of the same
/// bytes in the same run (a group whose sphere an earlier group just put)
/// would read stale data: the PUTs recorded so far that it overlaps are laid
/// over what arrived, oldest first. The runtime moves data as a command is
/// given, so this happens then too, and not at the wait for its tag: by then
/// the job may have changed what it read.
pub(super) struct Recording<'a> {
    inner: CtxMfc,
    puts: &'a mut Vec<Put>,
    ls: *mut u8,
    /// What the last lock-line command gave.
    stat: u32,
    /// Which of `puts` are lock lines.
    lines: Vec<usize>,
    /// What the GETs brought, with this run's own PUTs over it.
    gets: Vec<Get>,
}

impl Recording<'_> {
    /// Lays the PUTs so far over a GET of `size` bytes from `ea` to `lsa`.
    pub(super) fn lay_over(&mut self, lsa: u32, ea: u32, size: u32) {
        let end = ea.wrapping_add(size);
        for (pea, bytes) in &*self.puts {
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
        match c {
            // A line is there at once, with what this run wrote to it.
            GETLLAR => {
                self.inner.dma(ls, lsa, eal, size, tag, c);
                self.stat = self.inner.atomic_stat();
                self.lay_over(lsa, eal, 128);
                return;
            }
            // Held back too, as if nobody else wanted the line: the lifted run writes it.
            PUTLLC => {
                self.lines.push(self.puts.len());
                self.puts.push((eal, ls.bytes_at(lsa, 128)));
                self.stat = 0;
                return;
            }
            _ => {}
        }
        // GET and PUT in all their forms (barrier, fence, list); other atomic and sync
        // commands (bit 7) go through as they are.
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
        // A list can land on itself: its pieces are taken before anything moves.
        let brought = if get { pieces() } else { Vec::new() };
        self.inner.dma(ls, lsa, eal, size, tag, c);
        for (at, ea, n) in brought {
            self.lay_over(at, ea, n);
            let done = self.puts.len();
            self.gets.push(((ea, ls.bytes_at(at, n as usize)), done));
        }
    }
    fn wait_all(&mut self, mask: u32) {
        self.inner.wait_all(mask);
    }
}

impl LockMfc for Recording<'_> {
    fn clock(&mut self) -> u32 {
        self.inner.clock()
    }
    fn atomic_stat(&mut self) -> u32 {
        self.stat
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
    pub(super) var: &'static str,
    /// How it runs when its switch is unset or set to anything but `0`, `1` or `check`.
    default: Mode,
    /// When this says so, the kernel runs lifted whatever its switch says: another check
    /// needs the lifted code here.
    lifted_when: fn() -> bool,
    mode: OnceLock<Mode>,
    /// The registers the caller relies on after the call, one bit each: what check mode
    /// compares.
    kept: u128,
    /// The part of local store the kernel leaves as it was, for the entry registers: check mode
    /// doesn't compare it.
    dead: fn(&Regs) -> Dead,
    /// A word that says how long the run took: its local store address, and where it is in the
    /// last PUT. Check mode takes the lifted run's.
    time: Option<(u32, usize)>,
    /// Whether that word is in every PUT of a line instead: a job that times each thing it does.
    each_timed: bool,
    /// A program of the sound's job manager, which keeps no guard windows and lets the SPU's
    /// interrupts on: a kernel has nothing they could stop partway.
    sound: bool,
    // Statistics only: nothing else is ordered by them, so they're Relaxed, and a log line
    // may pair counts read a moment apart.
    checked: AtomicU64,
    different: AtomicU64,
    /// Check mode's runs that differ but can't be compared: another SPU changed a lock line.
    raced: AtomicU64,
    run: fn(&mut Ls, &mut Regs, &mut dyn LockMfc),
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
        run: fn(&mut Ls, &mut Regs, &mut dyn LockMfc),
    ) -> Self {
        Self {
            name,
            var,
            kept,
            dead: |_| Dead::default(),
            sound: false,
            time: None,
            each_timed: false,
            default: Mode::Native,
            lifted_when: || false,
            mode: OnceLock::new(),
            checked: AtomicU64::new(0),
            different: AtomicU64::new(0),
            raced: AtomicU64::new(0),
            run,
            guard: GuardSlot::new(),
        }
    }

    /// A kernel that runs only when its switch is `1` or `check`: one whose A/B hasn't
    /// settled yet.
    pub(super) const fn off_by_default(mut self) -> Self {
        self.default = Mode::Lifted;
        self
    }

    /// For now, a kernel that is off by default on x86-64: the render matrices, which have not been
    /// timed there yet.
    pub(super) const fn lifted_on_x86(self) -> Self {
        if cfg!(target_arch = "x86_64") {
            self.off_by_default()
        } else {
            self
        }
    }

    /// A kernel that doesn't write the lifted function's own stack frame.
    pub(super) const fn without(mut self, dead: fn(&Regs) -> Dead) -> Self {
        self.dead = dead;
        self
    }

    /// A program of the sound's job manager ([`Kernel::sound`]).
    pub(super) const fn of_the_sound(mut self) -> Self {
        self.sound = true;
        self
    }

    /// A kernel that writes how long it took ([`Kernel::time`]).
    pub(super) const fn timing(mut self, at: u32, in_last_put: usize) -> Self {
        self.time = Some((at, in_last_put));
        self
    }

    /// A kernel that writes how long each of its lines took, at `in_line` in the PUT.
    pub(super) const fn timing_lines(mut self, at: u32, in_line: usize) -> Self {
        self.each_timed = true;
        self.timing(at, in_line)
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
)
.lifted_on_x86();

/// Tie render, whole. `APH_NATIVE_TIE=0` runs it lifted, its hot loops included.
pub(super) static TIE: Kernel = Kernel::new("aph-tie", "APH_NATIVE_TIE", KEPT, |ls, gpr, mfc| {
    tie_render::run(ls, gpr, mfc, Fpu::current());
})
.without(|r| tie_render::dead(r[1][0]).into());

/// Moby prerender, whole.
pub(super) static PRERENDER: Kernel = Kernel::new(
    "aph-prerender",
    "APH_NATIVE_PRERENDER",
    KEPT,
    |ls, gpr, mfc| moby_prerender::run(ls, gpr, mfc, Fpu::current()),
)
.without(|r| moby_prerender::dead(r[1][0]).into());

/// Vertex transform, whole.
pub(super) static VTX: Kernel = Kernel::new("aph-vtx", "APH_NATIVE_VTX", KEPT, |ls, gpr, mfc| {
    vtx_job::run(ls, gpr, mfc, Fpu::current());
})
.without(|r| vtx_job::dead(r[1][0]).into())
.timing(vtx_job::TIME, 0x24);

/// The record sort, whole.
pub(super) static SORT: Kernel = Kernel::new(
    "aph-record-sort",
    "APH_NATIVE_SORT",
    KEPT,
    |ls, gpr, mfc| {
        record_sort::run(ls, gpr, mfc);
    },
)
.without(|r| record_sort::dead(r[1][0]).into());

/// Water caustics, whole.
pub(super) static CAUSTICS: Kernel = Kernel::new(
    "aph-caustics",
    "APH_NATIVE_CAUSTICS",
    KEPT,
    |ls, gpr, mfc| {
        caustics::run(ls, gpr, mfc, Fpu::current());
    },
)
.without(|r| caustics::dead(r[1][0]).into());

/// Wavy meshes, whole.
pub(super) static WAVY: Kernel =
    Kernel::new("aph-wavy-mesh", "APH_NATIVE_WAVY", KEPT, |ls, gpr, mfc| {
        wavy_mesh::run(ls, gpr, mfc, Fpu::current());
    })
    .without(|r| wavy_mesh::dead(r[1][0]).into());

/// Particles, whole. `APH_NATIVE_PARTICLES=0` runs it lifted, its modules included.
pub(super) static PARTICLES: Kernel = Kernel::new(
    "aph-particles",
    "APH_NATIVE_PARTICLES",
    KEPT,
    |ls, gpr, mfc| {
        jobs::particles::whole::run(ls, gpr, mfc, Fpu::current());
    },
)
.without(|r| jobs::particles::whole::dead(r[1][0]).into())
.timing_lines(jobs::particles::whole::TIME, 0x28);

/// Physics, whole, its modules included. Lifted for now: with contacts the Rust job leaves other
/// numbers than the lifted one, which no recorded run shows. `APH_NATIVE_PHYSICS=1` runs it in Rust.
pub(super) static PHYSICS: Kernel = Kernel::new(
    "aph-physics",
    "APH_NATIVE_PHYSICS",
    // The job returns nothing.
    KEPT & !0b1000,
    |ls, gpr, mfc| {
        jobs::physics::native::run(ls, gpr, mfc, Fpu::current(), &mut log_first_contact);
    },
)
.without(|r| jobs::physics::native::dead(r[1][0]).into())
.off_by_default();

/// Says once in which level a physics step first had contacts, and how many: no recorded run has
/// any, so this is how a place to record one is found.
fn log_first_contact(contacts: u32) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    if contacts == 0 {
        return;
    }
    ONCE.call_once(|| {
        let level = crate::discord::current_level();
        let name = crate::discord::LEVELS[level as usize].name;
        let _ = writeln!(
            std::io::stderr(),
            "[aph-physics] first contacts: {contacts} in a step, level {level} ({})",
            name.unwrap_or("none")
        );
    });
}

/// Moving parts, whole.
pub(super) static JOINTS: Kernel =
    Kernel::new("aph-joints", "APH_NATIVE_JOINTS", KEPT, |ls, gpr, mfc| {
        joints::run(ls, gpr, mfc, Fpu::current());
    })
    .without(|r| joints::dead(r[1][0]).into());

/// Dust in the air, whole.
pub(super) static DUST: Kernel =
    Kernel::new("aph-dust", "APH_NATIVE_DUST", KEPT, |ls, gpr, mfc| {
        dust::run(ls, gpr, mfc, Fpu::current());
    })
    .without(|r| dust::dead(r[1][0]).into());

/// Animation of characters and objects, whole.
pub(super) static SKELETON: Kernel = Kernel::new(
    "aph-skeleton",
    "APH_NATIVE_SKELETON",
    KEPT,
    |ls, gpr, mfc| {
        skeleton::run(ls, gpr, mfc, Fpu::current());
    },
)
.without(|r| skeleton::dead(r[1][0]).into());

/// Cloth and other loose parts, whole.
pub(super) static CLOTH: Kernel =
    Kernel::new("aph-cloth", "APH_NATIVE_CLOTH", KEPT, |ls, gpr, mfc| {
        cloth::run(ls, gpr, mfc, Fpu::current());
    })
    .without(|r| cloth::dead(r[1][0]).into());

/// Blended shapes and moving textures, whole.
pub(super) static SHAPES: Kernel =
    Kernel::new("aph-shapes", "APH_NATIVE_SHAPES", KEPT, |ls, gpr, mfc| {
        shapes::run(ls, gpr, mfc, Fpu::current());
    })
    .without(|r| shapes::dead(r[1][0]).into());

/// Effects with programs of their own, whole.
pub(super) static EFFECTS: Kernel = Kernel::new(
    "aph-effects",
    "APH_NATIVE_EFFECTS",
    // The job returns nothing.
    KEPT & !0b1000,
    |ls, gpr, mfc| {
        effects::run(ls, gpr, mfc, Fpu::current());
    },
)
.without(|r| effects::dead(r[1][0]).into());

/// Which ragdolls and objects physics works out together, whole.
pub(super) static GROUPS: Kernel = Kernel::new(
    "aph-groups",
    "APH_NATIVE_GROUPS",
    // The job returns nothing.
    KEPT & !0b1000,
    |ls, gpr, mfc| {
        groups::run(ls, gpr, mfc, Fpu::current());
    },
)
.without(|r| groups::dead(r[1][0]).into());

/// Which way the things that walk go, whole.
pub(super) static WALKERS: Kernel = Kernel::new(
    "aph-walkers",
    "APH_NATIVE_WALKERS",
    // The job returns nothing.
    KEPT & !0b1000,
    |ls, gpr, mfc| {
        walkers::run(ls, gpr, mfc, Fpu::current());
    },
)
.without(|r| walkers::dead(r[1][0]).into());
pub(super) static SEA: Kernel = Kernel::new(
    "aph-sea",
    "APH_NATIVE_SEA",
    // The job returns nothing.
    KEPT & !0b1000,
    |ls, gpr, mfc| {
        sea::run(ls, gpr, mfc, Fpu::current());
    },
)
.without(|r| sea::dead(r[1][0]).into())
.timing(sea::TIME.0, sea::TIME.1);

/// The sound's voices (nextsynth): a run of up to eight.
pub(super) static VOICES: Kernel = Kernel::new(
    "aph-voices",
    "APH_NATIVE_SOUND",
    // Neither step of the program returns anything.
    KEPT & !0b1000,
    |ls, gpr, mfc| synth::voices(ls, gpr, mfc, Fpu::current()),
)
.without(|r| synth::dead(r[1][0]))
.of_the_sound();

/// The sound's last step, the same program's: the output filtered and measured.
pub(super) static OUTPUT: Kernel = Kernel::new(
    "aph-output",
    "APH_NATIVE_SOUND",
    KEPT & !0b1000,
    |ls, gpr, mfc| synth::output(ls, gpr, mfc, Fpu::current()),
)
.without(|r| synth::dead(r[1][0]))
.of_the_sound();

/// The sound's reverb: the one step its program has.
pub(super) static REVERB: Kernel = Kernel::new(
    "aph-reverb",
    "APH_NATIVE_SOUND",
    // It returns that it went well, which its caller doesn't look at.
    KEPT & !0b1000,
    |ls, gpr, mfc| reverb::reverb(ls, gpr, mfc, Fpu::current()),
)
.without(|r| reverb::reverb_dead(r[1][0]))
.of_the_sound();

/// Every job kernel but the sound's, for comparing their lanes' guard windows.
pub(super) static KERNELS: [&Kernel; 21] = [
    &BOUNDS, &XFORM, &COLLIDE, &MATS, &TIE, &PRERENDER, &VTX, &SORT, &CAUSTICS, &WAVY, &PARTICLES,
    &PHYSICS, &JOINTS, &DUST, &SKELETON, &CLOTH, &SHAPES, &EFFECTS, &GROUPS, &WALKERS, &SEA,
];

/// What a native run left, for the comparison after the lifted run.
pub(super) struct Pending {
    /// The local store and registers both runs started with.
    entry: (Box<[u8; LS_SIZE]>, Regs),
    /// Which of `puts` are lock lines.
    lines: Vec<usize>,
    gets: Vec<Get>,
    ls: Box<[u8; LS_SIZE]>,
    gpr: Regs,
    puts: Vec<Put>,
    dead: Dead,
}

thread_local! {
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

/// The jobs' own DMA guard (job_B89800 0x1080 and 0x1050, job_B63680 0xAE0 and 0xAB0): before
/// each GET or PUT the SPU code stops unless the transfer is clear of a window in local store
/// ([`jobs::window_clear`]). List gathers (GETL) aren't guarded. A trip unwinds out of the
/// kernel with [`jobs::Stop`], as a kernel's own [`jobs::stop`] does, to [`enter`].
pub(super) struct Guarded<'a, M: ?Sized>(pub(super) &'a mut M);

impl<M: Mfc + ?Sized> Mfc for Guarded<'_, M> {
    fn dma(&mut self, ls: &Ls, lsa: u32, eal: u32, size: u32, tag: u32, c: u32) {
        /// A PUT with a fence, which the broad-phase command ends with.
        const PUTF: u32 = 0x22;
        let window = match c {
            cmd::GET => Some(GUARD),
            cmd::PUT | PUTF => Some(GUARD + 8),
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
    fn view(&mut self, ls: &Ls, ea: u32, size: u32) -> Option<View> {
        // The guard is on the GET this is in place of.
        if !jobs::window_clear(ls, GUARD, ea, size) {
            jobs::stop();
        }
        self.0.view(ls, ea, size)
    }
}

impl<M: LockMfc + ?Sized> LockMfc for Guarded<'_, M> {
    fn atomic_stat(&mut self) -> u32 {
        self.0.atomic_stat()
    }
    fn clock(&mut self) -> u32 {
        self.0.clock()
    }
}

/// Runs a kernel behind the jobs' DMA guard: false when the guard tripped.
pub(super) fn run_guarded(k: &Kernel, ls: &mut Ls, regs: &mut Regs, mfc: &mut dyn LockMfc) -> bool {
    not_stopped(|| {
        if k.sound {
            (k.run)(ls, regs, mfc);
        } else {
            (k.run)(ls, regs, &mut Guarded(mfc));
        }
    })
}

/// Runs a job; false when it stopped the SPU ([`jobs::stop`]).
fn not_stopped(run: impl FnOnce()) -> bool {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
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

/// Says once, from the first SPU thread that gets here, how the kernels' floats are worked out:
/// with the processor's float ops, or with integers where the thread's float mode isn't the SPU's.
fn log_float_form() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let form = |host| if host { "the processor's" } else { "integer" };
        let _ = writeln!(
            std::io::stderr(),
            "[spu-float] on an SPU thread Fpu::current() uses {} ops, vector blocks {} ops",
            form(perihelion_runtime::spu::float::host_truncates()),
            form(jobs::simd::truncates()),
        );
    });
}

/// Notes what the log and the inline runner want of a job about to run.
fn begins(k: &Kernel, ls: &Ls) {
    log_float_form();
    if !k.sound && inline_mode() != Inline::Off && k.guard.note(ls) {
        log_guard_mismatch(k);
    }
}

/// Runs a job in Rust that the job manager calls itself, behind the DMA guard, as [`enter`] runs
/// one its program calls. False when the SPU stops there.
pub(super) fn call(
    k: &Kernel,
    ls: &mut Ls,
    mfc: &mut CtxMfc,
    run: impl FnOnce(&mut Ls, &mut dyn LockMfc),
) -> bool {
    begins(k, ls);
    guarded(k, || not_stopped(|| run(ls, &mut Guarded(mfc))))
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
    // SAFETY: the caller's contract; read only, and dropped before anything else uses it.
    begins(k, &unsafe { Ls::from_ptr(ls) });
    let m = k.mode();
    // With SPU interrupts on, the lifted code can stop partway: leave those to it.
    if m == Mode::Lifted || int_enable != 0 && !k.sound {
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
        let dead = (k.dead)(regs);
        let before_ls = lsv.snapshot();
        let entry_regs = *regs;
        let mut puts = Vec::new();
        let mut rec = Recording {
            inner: CtxMfc(ctx),
            puts: &mut puts,
            ls: lsv.as_ptr() as *mut u8,
            stat: 0,
            lines: Vec::new(),
            gets: Vec::new(),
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
        let (lines, gets) = (rec.lines, rec.gets);
        let after_ls = lsv.snapshot();
        // Put the local store back for the lifted run (the registers were never touched).
        // SAFETY: the caller's contract.
        unsafe { std::ptr::copy_nonoverlapping(before_ls.as_ptr(), ls, LS_SIZE) };
        let after = Pending {
            entry: (before_ls, entry_regs),
            lines,
            gets,
            ls: after_ls,
            gpr: *regs,
            puts,
            dead,
        };
        PENDING.with(|p| *p.borrow_mut() = Some(after));
        // Record the lifted run's transfers, to compare with the native run's one by one.
        chain_xfer_hook();
        LIFTED_XFERS.with(|l| *l.borrow_mut() = Some((ls.cast_const(), Vec::new())));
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
        let lifted_xfers = LIFTED_XFERS
            .with(|l| l.borrow_mut().take())
            .unwrap_or((std::ptr::null(), Vec::new()))
            .1;
        let Some(mut n) = PENDING.with(|p| p.borrow_mut().take()) else {
            return;
        };
        // Lock lines are compared by what they leave in local store, below.
        let lifted = |lines: bool| -> Vec<Put> {
            let puts = lifted_xfers.iter().filter(|(l, x)| x.put && (lines || !l));
            puts.map(|(_, x)| (x.ea, x.data.to_vec())).collect()
        };
        let lifted_puts = lifted(false);
        // SAFETY: the caller's contract.
        let (ls, gpr) = unsafe {
            (
                std::slice::from_raw_parts(ls, LS_SIZE),
                &*(gpr as *const Regs),
            )
        };
        if let Some((at, put)) = k.time {
            let word = at as usize..at as usize + 4;
            n.ls[word.clone()].copy_from_slice(&ls[word]);
            let timed = |l: &Put, nat: &mut Put| {
                if l.1.len() == nat.1.len() && (!k.each_timed || l.1.len() == 128) {
                    nat.1[put..put + 4].copy_from_slice(&l.1[put..put + 4]);
                }
            };
            if k.each_timed {
                // Lock lines aren't among the lifted ones.
                let mine = (0..).zip(&mut n.puts).filter(|(i, _)| !n.lines.contains(i));
                for (l, (_, nat)) in lifted_puts.iter().zip(mine) {
                    timed(l, nat);
                }
            } else if let (Some(l), Some(nat)) = (lifted_puts.last(), n.puts.last_mut()) {
                timed(l, nat);
            }
        }
        let mut why = String::new();
        let differs = |i: &usize| ls[*i] != n.ls[*i] && !n.dead.contains(*i);
        if let Some(a) = (0..LS_SIZE).find(differs) {
            let diff = (a..LS_SIZE).filter(differs).count();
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
        // one to EA 0), so those don't count on either side. Nor does it report lock lines: what
        // the native run put in one is in its local store too, compared above.
        let lifted_puts: Vec<&Put> = lifted_puts.iter().filter(|p| !p.1.is_empty()).collect();
        let native_puts: Vec<&Put> = (0..)
            .zip(&n.puts)
            .filter(|(i, p)| !p.1.is_empty() && !n.lines.contains(i))
            .map(|(_, p)| p)
            .collect();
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
            why += &where_apart(&l.1, &nat.1);
        }
        // The native run came first, so another SPU can have changed a lock line (taken from the
        // heap they share) before the lifted run read it: then the two had different inputs, and
        // what follows from the line differs. Main memory tells: with nobody else in between,
        // the lifted run left there what the native run would have. A run where it didn't can't
        // be compared, and is counted by itself. A mistake in what this kernel writes to a line
        // would show as a race in every run, not in some.
        // The game's main thread can also move on what a GET brought (a model's animation time).
        let moved = if why.is_empty() {
            None
        } else {
            let all_puts = lifted(true);
            let mut done = 0;
            let mut gets: Vec<Get> = Vec::new();
            for (line, x) in &lifted_xfers {
                if x.put {
                    done += 1;
                } else if !line {
                    gets.push(((x.ea, x.data.to_vec()), done));
                }
            }
            // Whether either run had itself written that byte when it read it.
            let own = |ea: u32, [native, lifted]: [usize; 2]| {
                let within = |p: &Put| ea.wrapping_sub(p.0) < p.1.len() as u32;
                n.puts[..native].iter().any(within) || all_puts[..lifted].iter().any(within)
            };
            if let Some(back) = input_moved(&n.gets, &gets, |ea, done| !own(ea, done)) {
                why += &format!(" its own writes read back: {back};");
            }
            let alone = unmatched(&n.gets, &gets) + unmatched(&gets, &n.gets);
            if alone != 0 {
                why += &format!(" {alone} reads by one run only;");
            }
            input_moved(&n.gets, &gets, own)
        };
        let raced = moved.is_some() || !why.is_empty() && !lines_as_left(&n);
        if raced {
            if k.raced.fetch_add(1, Ordering::Relaxed) < 6
                && let Some(moved) = moved
            {
                let _ = writeln!(std::io::stderr(), "[{}] raced: {moved}", k.name);
            }
            why.clear();
        }
        if !why.is_empty() {
            save(k, &n, &lifted_xfers, ls, gpr);
        }
        let raced = k.raced.load(Ordering::Relaxed);
        tally(k.name, &k.checked, &k.different, raced, 20, &why);
    })
}

/// The words where two PUTs of a size differ: how many, and the first few.
fn where_apart(lifted: &[u8], native: &[u8]) -> String {
    if lifted.len() != native.len() {
        return String::new();
    }
    let apart = || {
        (0..)
            .step_by(4)
            .zip(lifted.chunks(4).zip(native.chunks(4)))
            .filter(|(_, (l, n))| l != n)
    };
    let few: Vec<String> = apart()
        .take(8)
        .map(|(at, (l, n))| format!("+{at:X} {l:02X?} {n:02X?}"))
        .collect();
    format!(" {} words apart: {};", apart().count(), few.join(", "))
}

/// With `APH_CHECK_SAVE=DIR`, writes a run that differs as a recording of its own (the first
/// few), `DIR/N/JOB.aphrec`, so it can be replayed outside the game.
fn save(k: &Kernel, n: &Pending, xfers: &[Seen], ls: &[u8], gpr: &Regs) {
    static SAVED: AtomicU32 = AtomicU32::new(0);
    let Some(dir) = std::env::var_os("APH_CHECK_SAVE") else {
        return;
    };
    let Some(job) = Job::ALL
        .into_iter()
        .find(|j| k.name.strip_prefix("aph-") == Some(j.name()))
    else {
        return;
    };
    let i = SAVED.fetch_add(1, Ordering::Relaxed);
    if i >= 16 {
        return;
    }
    let mut out = replay::header(job);
    out.extend(replay::encode(
        0,
        &replay::zeroed_ls(),
        &n.entry.1,
        &n.entry.0,
        &xfers.iter().map(|(_, x)| x.clone()).collect::<Vec<_>>(),
        &[],
        gpr,
        ls.try_into().unwrap(),
    ));
    let dir = std::path::Path::new(&dir).join(i.to_string());
    let written = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(job.file(&dir), out));
    if let Err(e) = written {
        let _ = writeln!(std::io::stderr(), "[{}] {}: {e}", k.name, dir.display());
    }
}

/// How many of `a`'s GETs have none in `b` with the same address and size.
fn unmatched(a: &[Get], b: &[Get]) -> usize {
    let mut taken = vec![false; b.len()];
    a.iter()
        .filter(|(x, _)| {
            let same = |p: &Put| p.0 == x.0 && p.1.len() == x.1.len();
            let k = (0..b.len()).find(|&k| !taken[k] && same(&b[k].0));
            k.map(|k| taken[k] = true).is_none()
        })
        .count()
}

/// The first GET that brought the lifted run something else than the native one: they had
/// different inputs. Bytes either run had written itself by then (`own`, from the address and how
/// many PUTs each had done) don't count, so that a wrong write read back isn't taken for an input.
/// GETs go together by address, size and turn.
fn input_moved(
    native: &[Get],
    lifted: &[Get],
    own: impl Fn(u32, [usize; 2]) -> bool,
) -> Option<String> {
    let mut taken = vec![false; lifted.len()];
    native.iter().find_map(|((ea, bytes), done)| {
        let same = |p: &Put| p.0 == *ea && p.1.len() == bytes.len();
        let k = (0..lifted.len()).find(|&k| !taken[k] && same(&lifted[k].0))?;
        let done = [*done, lifted[k].1];
        taken[k] = true;
        let (i, _) = (0..)
            .zip(bytes.iter().zip(&lifted[k].0.1))
            .find(|(i, (a, b))| a != b && !own(ea.wrapping_add(*i), done))?;
        Some(format!("{ea:08X}+{} changed at +{i:X}", bytes.len()))
    })
}

/// A byte of main memory as it is now.
fn guest_byte(ea: u32) -> u8 {
    unsafe extern "C" {
        /// The guest space's host address, set by the port before guest code runs.
        static vm_base: *mut u8;
    }
    // SAFETY: a pointer the port writes once before any guest code runs, and an address a transfer
    // of this run used; a racing store only gives a newer byte.
    unsafe { std::ptr::read_volatile(std::ptr::read_volatile(&raw const vm_base).add(ea as usize)) }
}

/// Whether main memory holds, in each lock line the native run wrote, what it last wrote there.
fn lines_as_left(n: &Pending) -> bool {
    let last = |i: &usize| {
        let later = |l: &usize| l > i && n.puts[*l].0 == n.puts[*i].0;
        !n.lines.iter().any(later)
    };
    n.lines.iter().filter(|i| last(i)).all(|&i| {
        let (ea, bytes) = &n.puts[i];
        (0..)
            .zip(bytes)
            .all(|(j, b)| *b == guest_byte(ea.wrapping_add(j)))
    })
}

/// A check-mode run's count: `why` (empty when the run matched) on stderr for the first
/// `shown` that differ, and the totals at each power of two and every 10000 runs. `raced` of
/// them couldn't be compared.
fn tally(
    name: &str,
    checked: &AtomicU64,
    different: &AtomicU64,
    raced: u64,
    shown: u64,
    why: &str,
) {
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
            "[{name}] check: {checked} runs, {diff} different, {raced} raced"
        );
    }
}

/// A kernel's two entry points for the lift: `$batch` in place of the job function ([`enter`])
/// and `$check` after it in check mode ([`check`]). With a gate, calls it turns down (given
/// the 128 registers) run lifted.
macro_rules! entry {
    ($batch:ident, $check:ident, $k:expr $(, |$r:ident $(, $ls:ident)?| $gate:expr)?) => {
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
                $(
                    // SAFETY: the caller's contract: the context's local store, read here only.
                    let $ls = &unsafe { Ls::from_ptr(ls) };
                )?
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
// The broad-phase collision job's whole command (lifted job_B9B580 function 0x1128), with both its
// queries. `APH_NATIVE_BROAD=0` runs it lifted; so do the recorder, the trace and a static query
// that is off or compared, which all need the lifted code around it. It talks to the narrow lane
// as it goes, so it can't run twice: the replay (crates/lifted-replay `broad`) is its check.

impl broad_cmd::Lane for CtxMfc {
    fn wait_for_line(&mut self) {
        const LINE_CHANGED: u32 = 0x400;
        // SAFETY: the context the lifted code was called with, on its own thread.
        unsafe {
            aph_spu_rdch(self.0, RD_EVENT_STAT);
            aph_spu_wrch(self.0, WR_EVENT_ACK, LINE_CHANGED);
        }
    }
}

/// [`CtxMfc`] behind the job's DMA guard, as [`Guarded`].
struct GuardedLane(CtxMfc);

impl Mfc for GuardedLane {
    fn dma(&mut self, ls: &Ls, lsa: u32, eal: u32, size: u32, tag: u32, c: u32) {
        Guarded(&mut self.0).dma(ls, lsa, eal, size, tag, c);
    }
    fn wait_all(&mut self, mask: u32) {
        self.0.wait_all(mask);
    }
}

impl LockMfc for GuardedLane {
    fn atomic_stat(&mut self) -> u32 {
        self.0.atomic_stat()
    }
    fn clock(&mut self) -> u32 {
        self.0.clock()
    }
}

impl broad_cmd::Lane for GuardedLane {
    fn wait_for_line(&mut self) {
        self.0.wait_for_line();
    }
}

/// Main memory, as the PPU has it.
struct Memory;

impl Guest for Memory {
    fn read(&self, ea: u32, to: &mut [u8]) {
        // SAFETY: the job's own transfers, which the runtime makes with the same copy.
        unsafe { aph_vm_read(ea, to.as_mut_ptr(), to.len() as u32) }
    }
}

thread_local! {
    /// The narrow job, on the broad lane's thread. It stays here while a command runs: a DMA can
    /// leave with a longjmp (see [`enter`]), which must not pass a frame that owns it.
    static HERE: UnsafeCell<Option<Box<Here<Memory>>>> = const { UnsafeCell::new(None) };
}

/// The narrow job for the broad lane to run itself, once there is a copy of it.
fn here(ls: &mut Ls) -> Option<*mut Here<Memory>> {
    if !contact_here::on() || !contact_on() {
        return None;
    }
    let start = contact_here::started(ls);
    let line = ls.w(broad_cmd::LINE_EA);
    HERE.with(|kept| {
        // SAFETY: this thread's own, and no command is running on it: they don't nest.
        let kept = unsafe { &mut *kept.get() };
        if !kept.as_ref().is_some_and(|h| h.is_of(line, start)) {
            *kept = Here::of(line, start, Memory).map(Box::new);
        }
        kept.as_deref_mut().map(std::ptr::from_mut)
    })
}

fn broad_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("APH_NATIVE_BROAD").as_deref() != Ok("0") && COLLIDE.mode() == Mode::Native
    })
}

/// # Safety
/// See [`enter`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_collide_command_batch(
    ctx: *mut c_void,
    ls: *mut u8,
    gpr: *mut [u32; 4],
    int_enable: u32,
) -> i32 {
    // SAFETY: the caller's contract: 128 registers behind `gpr`, copied here.
    let [r1, ea, mode] = [1, 3, 4].map(|r| unsafe { (*gpr.add(r))[0] });
    let recorded = crate::record::g_aph_record.load(Ordering::Relaxed) != 0;
    if int_enable != 0 || recorded || !broad_on() || !broad_cmd::supported(r1) {
        return 0;
    }
    guarded(&COLLIDE, || {
        // SAFETY: the caller's contract.
        let mut ls = unsafe { Ls::from_ptr(ls) };
        let mut lane = GuardedLane(CtxMfc(ctx));
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let two = contact_here::which() == contact_here::Which::Alone
                && broad_cmd::crowded(&mut ls, &mut lane);
            let contacts = match here(&mut ls).filter(|_| !two) {
                // SAFETY: in this thread's `HERE`, which only the next command looks at.
                Some(here) => Contacts::Here(unsafe { &mut *here }),
                None if jobs::bp_pipe::on() => Contacts::LaneAfter,
                None => Contacts::Lane,
            };
            let f = Fpu::current();
            broad_cmd::run(&mut ls, &mut lane, r1, ea, mode, contacts, f)
        }));
        match run {
            Ok(ran) => i32::from(ran),
            Err(p) if p.is::<jobs::Stop>() => 3,
            Err(p) => std::panic::resume_unwind(p),
        }
    })
}

/// Never called: [`aph_collide_command_batch`] doesn't ask for a comparison.
#[unsafe(no_mangle)]
pub const extern "C" fn aph_collide_command_check(
    _ctx: *mut c_void,
    _ls: *const u8,
    _gpr: *const [u32; 4],
) {
}

// The narrow-phase collision job's whole command (lifted job_B8A980 function 0xF830), with its
// contact tests. For one that no recording reaches the lifted code takes over, from that step on.
// `APH_NATIVE_CONTACT=0` runs the command lifted; so do the recorder and `APH_NATIVE_NARROW` at
// `0` or `check`. As the broad command it can't run twice: the replay (crates/lifted-replay
// `narrow`) is its check.

fn contact_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("APH_NATIVE_CONTACT").as_deref() != Ok("0") && narrow_on() && !mesh_check()
    })
}

/// Besides [`enter`]'s answers: the address in the job where the lifted code goes on with the
/// command, its registers and frame set up for that.
///
/// # Safety
/// See [`enter`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_contact_command_batch(
    ctx: *mut c_void,
    ls: *mut u8,
    gpr: *mut [u32; 4],
    int_enable: u32,
) -> i32 {
    let recorded = crate::record::g_aph_record.load(Ordering::Relaxed) != 0;
    if int_enable != 0 || recorded || !contact_on() {
        return 0;
    }
    // SAFETY: the caller's contract: 128 registers behind `gpr`, copied here.
    let [r1, item] = [1, 3].map(|r| unsafe { (*gpr.add(r))[0] });
    let mut lane = GuardedLane(CtxMfc(ctx));
    guarded(&COLLIDE, || {
        // SAFETY: the caller's contract.
        let mut ls = unsafe { Ls::from_ptr(ls) };
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            match narrow_cmd::run(&mut ls, &mut lane, r1, item) {
                Ran::Done => {
                    contact_here::compare(&ls);
                    if contact_here::on() {
                        contact_here::offer(&ls, r1);
                    }
                    1
                }
                Ran::Not => 0,
                Ran::Partly(left) => {
                    // SAFETY: the caller's contract; no transfer is made while this is borrowed.
                    left.enter(&mut ls, unsafe { &mut *gpr.cast::<Regs>() });
                    left.at as i32
                }
            }
        }));
        match run {
            Ok(end) => end,
            Err(p) if p.is::<jobs::Stop>() => 3,
            Err(p) => std::panic::resume_unwind(p),
        }
    })
}

/// Never called: [`aph_contact_command_batch`] doesn't ask for a comparison.
#[unsafe(no_mangle)]
pub const extern "C" fn aph_contact_command_check(
    _ctx: *mut c_void,
    _ls: *const u8,
    _gpr: *const [u32; 4],
) {
}

// The render-matrix job (lifted job_B5D900 function 0x168). Calls with a stack pointer that
// isn't 16-aligned run lifted.
entry!(aph_render_mats_batch, aph_render_mats_check, MATS, |r| {
    render_mats::supported(r[1][0])
});

// Tie render (lifted job_B5A280 function 0x818), the whole job.
entry!(aph_tie_render_batch, aph_tie_render_check, TIE, |r| {
    tie_render::supported(r[1][0])
});

// Moby prerender (lifted job_B5FC80 function 0x14A0), the whole job.
entry!(
    aph_moby_prerender_batch,
    aph_moby_prerender_check,
    PRERENDER,
    |r| { moby_prerender::supported(r[1][0]) }
);

// Vertex transform (lifted job_AFA200 function 0x900), the whole job.
entry!(aph_vtx_job_batch, aph_vtx_job_check, VTX, |r| {
    vtx_job::supported(r[1][0])
});

// The record sort (lifted job_BA8800 function 0x760), the whole job.
entry!(aph_record_sort_batch, aph_record_sort_check, SORT, |r| {
    record_sort::supported(r[1][0])
});

// Moving parts (lifted job_B87D00 function 0x1380), the whole job.
entry!(aph_joints_batch, aph_joints_check, JOINTS, |r| {
    joints::supported(r[1][0])
});

// Dust in the air (lifted job_B5E400 function 0xE50), the whole job.
entry!(aph_dust_batch, aph_dust_check, DUST, |r| {
    dust::supported(r[1][0])
});

// Animation (lifted job_BB3980 function 0x3078), the whole job. A list with a model that has code
// of its own runs lifted.
entry!(aph_skeleton_batch, aph_skeleton_check, SKELETON, |r| {
    skeleton::supported(r[1][0])
        && !skeleton::has_code(r[4][0], r[5][0], |ea| {
            // SAFETY: the job itself reads these entries from the same place.
            unsafe { crate::bridge::aph_vm_read32(ea) }
        })
});

// Cloth and other loose parts (lifted job_B55980 function 0x3778), the whole job.
entry!(aph_cloth_batch, aph_cloth_check, CLOTH, |r| {
    cloth::supported(r[1][0])
});

// Blended shapes and moving textures (lifted job_BAEB80 function 0x1DC8), the whole job. A list
// with a model that has code of its own runs lifted.
entry!(aph_shapes_batch, aph_shapes_check, SHAPES, |r| {
    shapes::supported(r[1][0])
        && !shapes::has_code(r[3][0], r[4][0], |ea| {
            // SAFETY: the job itself reads these entries from the same place.
            unsafe { crate::bridge::aph_vm_read32(ea) }
        })
});

// Effects with programs of their own (lifted job_BA9700 function 0x1E8), the whole job. A list that
// names a program there is no Rust for runs lifted.
entry!(aph_effects_batch, aph_effects_check, EFFECTS, |r| {
    effects::supported(r, |ea| {
        // SAFETY: the job itself reads its list and the programs from there.
        unsafe { crate::bridge::aph_vm_read32(ea) }
    })
});

// Which ragdolls and objects physics works out together (lifted job_B25480 function 0x5610), the
// whole job.
entry!(aph_groups_batch, aph_groups_check, GROUPS, |r| {
    groups::supported(r, |ea| {
        // SAFETY: the job itself reads the program from there.
        unsafe { crate::bridge::aph_vm_read32(ea) }
    })
});

// Which way the things that walk go (lifted job_B18180 function 0x4B58), the whole job. With things
// that fly it runs lifted.
entry!(aph_walkers_batch, aph_walkers_check, WALKERS, |r| {
    walkers::supported(r, |ea| {
        // SAFETY: the job itself reads its data from there.
        unsafe { crate::bridge::aph_vm_read32(ea) }
    })
});

// The sound's voices (lifted nextsynth function 0x83F8) and its last step (0x8960). What the game
// was never seen to ask of either runs lifted.
entry!(aph_voices_batch, aph_voices_check, VOICES, |r, ls| {
    synth::voices_supported(ls, r)
});
entry!(aph_output_batch, aph_output_check, OUTPUT, |_r, ls| {
    synth::output_supported(ls)
});

// The reverb (its program's lifted function 0xC3E0), under the same rule.
entry!(aph_reverb_batch, aph_reverb_check, REVERB, |r, ls| {
    reverb::reverb_supported(ls, r)
});

// The sea (lifted job_B04E80 function 0x11E78), the whole job. With rings on the water, or when the
// game asks how high the water is, it runs lifted.
entry!(aph_sea_batch, aph_sea_check, SEA, |r| {
    sea::supported(r, |ea| {
        // SAFETY: the job runs, so the VM is up, and its data stays mapped while it does.
        unsafe { crate::bridge::aph_vm_read32(ea) }
    })
});

// Water caustics (lifted job_BA7C00 function 0x818), the whole job.
entry!(aph_caustics_batch, aph_caustics_check, CAUSTICS, |r| {
    caustics::supported(r[1][0])
});

// Wavy meshes (lifted job_B61B00 function 0x15A8), the whole job.
entry!(aph_wavy_mesh_batch, aph_wavy_mesh_check, WAVY, |r| {
    wavy_mesh::supported(r[1][0])
});

// Particles (lifted job_B68E80 function 0xD9C0), the whole job.
entry!(aph_particles_batch, aph_particles_check, PARTICLES, |r| {
    jobs::particles::whole::supported(r[1][0])
});

// Physics (lifted job_B39700 function 0xB288), the whole job.
entry!(aph_physics_batch, aph_physics_check, PHYSICS, |r| {
    jobs::physics::native::supported(r[1][0])
});

// ---- Tie render's hot loops ------------------------------------------------------------------
//
// `APH_NATIVE_TIE` picks how tie render's (42F58202, job_B5A280) list, filter and cull loops
// run: in Rust (jobs::tie_loops, jobs::tie_cull), or as the lifted SPU code with `0`.
// The lift calls the list and filter kernels at each loop's preheader and the cull kernel at
// the top of every trip; 1 means the loop ran and the lifted code goes on after it, 0 that it
// runs the lifted loop (switch off, SPU interrupts on, or the kernel's preconditions unmet). The replay benchmark checks them on recorded runs of the whole job.

pub(super) fn tie_loops_on() -> bool {
    TIE.mode() != Mode::Lifted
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
// (0x120), triangle gather (0x380) and the module's other leaves run: in Rust (jobs::narrow_*)
// unless it is `0`. The lift enters each at its wrapper; 1 means the function ran (the lifted
// code returns), 0 that the lifted function runs (switch off, SPU interrupts on, or the kernel
// declined).

use jobs::narrow_seg as seg;

fn narrow_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| narrow_from(std::env::var("APH_NATIVE_NARROW").ok().as_deref()))
}

/// `APH_NATIVE_NARROW`'s answer: its default is the quicker one on this processor.
fn narrow_from(v: Option<&str>) -> bool {
    v.map_or(
        cfg!(any(target_arch = "aarch64", target_arch = "x86_64")),
        |v| v != "0",
    )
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
    tally("aph-narrow-mesh", &RUNS, &DIFFERENT, 0, 8, &why);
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

/// The narrow-phase collision job's capsule-against-box test (sub_DBFC80_11580, function 0x12B00
/// with its tails and its call), whole ([`jobs::narrow_obb::capsule_box`]). `delta` is the
/// module's frame; 1 means the function returned, 0 that the lifted code runs.
///
/// # Safety
/// See [`tie_loop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_narrow_obb(ls: *mut u8, gpr: *mut [u32; 4], delta: u32) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        narrow_leaf(ls, gpr, true, |ls, r| {
            jobs::narrow_obb::capsule_box(ls, r, delta)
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
    use super::{
        CtxMfc, GETLLAR, KERNELS, LIFTED_XFERS, LS_SIZE, Mode, PUTLLC, Recording, input_moved,
        narrow_from, xfer_seen,
    };

    /// The bytes are the local store's: main memory (here there is none) can change once written.
    #[test]
    fn a_transfer_is_noted_from_local_store() {
        let mut ls = vec![0u8; LS_SIZE];
        ls[0x100..0x104].copy_from_slice(&[1, 2, 3, 4]);
        LIFTED_XFERS.with(|l| *l.borrow_mut() = Some((ls.as_ptr(), Vec::new())));
        xfer_seen(std::ptr::null(), 0x20, 0x100, 0x5000, 4);
        xfer_seen(std::ptr::null(), 0x40, 0x102, 0x6000, 2);
        // A lock line read, and written if nobody else did.
        xfer_seen(std::ptr::null(), GETLLAR, 0x80, 0x7000, 128);
        xfer_seen(std::ptr::null(), PUTLLC, 0x80, 0x7000, 128);
        let (_, xfers) = LIFTED_XFERS.with(|l| l.borrow_mut().take()).unwrap();
        let lines: Vec<_> = xfers.iter().map(|(line, x)| (*line, x.put)).collect();
        assert_eq!(
            lines,
            [(false, true), (false, false), (true, false), (true, true)]
        );
        assert_eq!(xfers[0].1.data.to_vec(), [1, 2, 3, 4]);
        assert_eq!(xfers[1].1.data.to_vec(), [3, 4]);
    }

    /// Two runs that read the same place twice, with a change before the second time.
    #[test]
    fn a_changed_input_is_found_unless_the_run_wrote_it() {
        let native = [
            ((0x1000, vec![1; 8]), 0),
            ((0x2000, vec![5]), 0),
            ((0x1000, vec![1; 8]), 1),
        ];
        let mut lifted = [native[1].clone(), native[0].clone(), native[2].clone()];
        assert_eq!(input_moved(&native, &lifted, |_, _| false), None);
        lifted[2].0.1[6] = 2;
        let moved = input_moved(&native, &lifted, |_, _| false).unwrap();
        assert_eq!(moved, "00001000+8 changed at +6");
        // Written by the first of the run's PUTs, after its first read.
        let own = |ea, [native, _]: [usize; 2]| ea == 0x1006 && native > 0;
        assert_eq!(input_moved(&native, &lifted, own), None);
        lifted[1].0.1[6] = 3;
        assert!(input_moved(&native, &lifted, own).is_some());
    }

    /// A read gets what the run wrote there before it: the newest of two writes, the part that
    /// overlaps, and round the end of local store.
    #[test]
    fn a_read_sees_the_runs_own_writes() {
        let mut ls = vec![0_u8; LS_SIZE];
        let mut puts = vec![(0x1000, vec![1; 8]), (0x1004, vec![2; 8])];
        let mut rec = Recording {
            inner: CtxMfc(std::ptr::null_mut()),
            puts: &mut puts,
            ls: ls.as_mut_ptr(),
            stat: 0,
            lines: Vec::new(),
            gets: Vec::new(),
        };
        rec.lay_over(LS_SIZE as u32 - 4, 0x0FFE, 12);
        assert_eq!(ls[LS_SIZE - 4..], [0, 0, 1, 1]);
        assert_eq!(ls[..9], [1, 1, 2, 2, 2, 2, 2, 2, 0]);
    }

    #[test]
    fn some_kernels_run_lifted_for_now() {
        let lifted = KERNELS.iter().filter(|k| k.default == Mode::Lifted);
        let names: Vec<_> = lifted.map(|k| k.name).collect();
        let on_x86 = ["aph-mats", "aph-physics"];
        let expected: &[&str] = if cfg!(target_arch = "x86_64") {
            &on_x86
        } else {
            &["aph-physics"]
        };
        assert_eq!(names, expected);
    }

    #[test]
    fn narrow_kernels_run_where_they_are_quicker() {
        let vectors = cfg!(any(target_arch = "aarch64", target_arch = "x86_64"));
        assert_eq!(narrow_from(None), vectors);
        assert!(!narrow_from(Some("0")));
        assert!(narrow_from(Some("1")) && narrow_from(Some("check")));
    }
}
