//! The entry and exit of the game's SPU waits (patch-lift step 10: job_wait func_00696614 and
//! batch_wait func_00660924; render_build_views makes ~9 round trips per view per frame).
//!
//! The main game thread's wait on MobyPreRender, once a frame, is where the hooks that need the
//! main thread outside any Lua run: the test file, the cheat menu, the level fixes and the helmet
//! look. With SPU_KICK_ON_WAIT the runtime's kick wakes parked SPU lanes (measured: no effect).
//!
//! APH_WAIT_STATS=1 (or APH_PROFILE=1 on Android) times every wait by its caller and prints the
//! top ones every 5 s as ms per second of play: two clock reads and a locked table update per
//! wait, on the main thread's critical path, so it is off unless asked for. APH_FRAME_TRACE
//! takes the main thread's waits per frame.

use std::cell::Cell;
use std::ffi::{c_char, c_ulong};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicI32, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use super::{cheat_menu, env_set, host_options, log, low32, lua, mem, profile};
use crate::ppu_native::Ctx;
use crate::{coll_trace, frame_trace};

unsafe extern "C" {
    fn aph_spu_kick();
    fn ps3_tl_at(t: u64, ev: c_char, a: u32, b: u32);
    /// The runtime's spin watch (APH_SPIN_WATCH): the address watched, the SPU image that last
    /// wrote it (-1 none) and when.
    static g_aph_watch_ea: AtomicU32;
    static g_aph_watch_img: AtomicI32;
    static g_aph_watch_t: AtomicU64;
    /// PPU stores into coherence-marked lines (locked, lock-free on soft lines) and the lines
    /// the SPUs softened.
    static g_ppu_coh_stores: c_ulong;
    static g_ppu_coh_soft_stores: c_ulong;
    static g_spu_coh_softened: c_ulong;
}

/// The wait the main thread is in (its key), 0 none.
#[unsafe(no_mangle)]
pub static g_aph_main_wait_lr: AtomicU32 = AtomicU32::new(0);

/// The main game thread's context, for the stall watch (main.cpp): the one that waits on
/// MobyPreRender every frame.
#[unsafe(no_mangle)]
pub static g_acit_main_ctx: AtomicPtr<Ctx> = AtomicPtr::new(std::ptr::null_mut());

/// Android: set by main.cpp when the main thread has a core of its own.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub static g_acit_main_core_own: AtomicI32 = AtomicI32::new(0);

/// Android: time the main thread waited on SPU jobs in timebase ticks, for the companion's
/// Status page. Nothing adds to it yet: the lift has no wait-poll hook on main.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub static g_acit_main_wait_ticks: AtomicU64 = AtomicU64::new(0);

fn stats() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| {
        #[cfg(target_os = "android")]
        return crate::boot::android::plan::diag_switch(
            std::env::var("APH_WAIT_STATS").ok().as_deref(),
            std::env::var("APH_PROFILE").ok().as_deref(),
        );
        #[cfg(not(target_os = "android"))]
        env_set("APH_WAIT_STATS")
    })
}

fn timed() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| stats() || frame_trace::aph_ftr_on() != 0)
}

/// APH_WAIT_HIST=<lr in hex> (with APH_WAIT_STATS): how that site's waits spread over
/// power-of-two microsecond buckets, printed under the [frame-waits] line. 0 off.
fn hist_lr() -> u32 {
    static V: OnceLock<u32> = OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("APH_WAIT_HIST").map_or(0, |v| {
            let h = v.trim().trim_start_matches("0x").trim_start_matches("0X");
            let end = h.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(h.len());
            u32::from_str_radix(&h[..end], 16).unwrap_or(0)
        })
    })
}

fn now_us() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    u64::try_from(T0.get_or_init(Instant::now).elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// This thread's open wait.
#[derive(Clone, Copy, Default)]
struct Open {
    depth: i32,
    t0: u64,
    lr: u32,
    main: bool,
    coll: Option<u32>,
    /// For the histogram site's collision command: how far it had got (see [`CLASS`]).
    class: Option<usize>,
    watch: u32,
}

impl Open {
    /// One wait ends: the outermost one, whole, when that was it. A nested one takes nothing
    /// from it.
    const fn end(&mut self) -> Option<Self> {
        if self.depth <= 0 {
            return None;
        }
        self.depth -= 1;
        if self.depth > 0 {
            return None;
        }
        let whole = *self;
        self.coll = None;
        self.watch = 0;
        Some(whole)
    }
}

/// The microseconds since `start` when a report is due. Threads read the clock before they take
/// the window's lock, so `now` may be before the `start` another one has just set.
const fn window_over(now: u64, start: u64) -> Option<u64> {
    let us = now.saturating_sub(start);
    if us < 5_000_000 { None } else { Some(us) }
}

thread_local! {
    static OPEN: Cell<Open> = const { Cell::new(Open { depth: 0, t0: 0, lr: 0, main: false, coll: None, class: None, watch: 0 }) };
}

/// The histogram site's command state at the start of its wait (1.20's func_0055674C, the
/// B9B580 collision command wait, r3 the 160-byte command): narrow result already posted
/// (+0x18 negative), broad phase done (+0x0C has the job's 0x0100 flag), a bypass command
/// (+0x0C 0xFFFF), or not through the broad phase.
const CLASS: [&str; 4] = ["already done", "broad done", "bypass", "before broad"];

/// The class of a command whose halfwords at +0x0C and +0x18 are `sel` and `res`.
pub const fn class(sel: u16, res: i16) -> usize {
    if res < 0 {
        0
    } else if sel == 0xFFFF {
        2
    } else if sel & 0x100 != 0 {
        1
    } else {
        3
    }
}

/// The power-of-two bucket of a wait of `d` us: 0, 1, 2-3, 4-7, ..., 4096 and more.
pub const fn bucket(d: u64) -> usize {
    let b = (u64::BITS - d.leading_zeros()) as usize;
    if b > 13 { 13 } else { b }
}

/// patch-lift's call at a wait's entry.
///
/// # Safety
/// `ctx` is the calling thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_wait_begin(ctx: *mut Ctx) {
    // SAFETY: a runtime call.
    unsafe { aph_spu_kick() };
    // SAFETY: as the caller promises.
    let c = unsafe { &mut *ctx };
    let a = profile::addrs();
    if low32(c.lr) == a.main_wait_lr {
        g_acit_main_ctx.store(ctx, Ordering::Relaxed);
        lua::file(c, lua::main_state());
        cheat_menu::tick(c);
        super::mods::tick(c);
        super::auto_save::tick(c);
        super::skip_part::tick(c);
        crate::hero_health::hoverboots_frame();
        super::skip_part::easy_trial(c);
        super::photo::tick(c);
        super::levels::level_fix(c, 0, true);
        let look = host_options().armor_look;
        // SAFETY: the arena, on the main thread outside any Lua.
        unsafe {
            crate::helmet::aph_helmet_apply(
                mem::arena(),
                if (1..=4).contains(&look) {
                    look.cast_unsigned()
                } else {
                    0
                },
            )
        };
    }
    if !timed() {
        return;
    }
    let mut o = OPEN.get();
    o.depth += 1;
    if o.depth == 1 {
        o.t0 = now_us();
        o.lr = low32(c.lr);
        o.main = std::ptr::eq(ctx, g_acit_main_ctx.load(Ordering::Relaxed));
        let sp = low32(c.gpr[1]);
        // func_00929FFC (resolve a handle and wait until its object is ready) has dozens of
        // callers: key on its caller, whose return address it saved at its frame + 0x90.
        if o.lr == a.resolve_lr {
            o.lr = mem::r32(sp + 0x94);
        }
        // ...and func_004E7D60 is a one-line wrapper of it: its caller.
        if o.lr == a.wrap_lr {
            o.lr = mem::r32(sp + 0x80 + 0x94);
        }
        if o.main {
            g_aph_main_wait_lr.store(o.lr, Ordering::Relaxed);
        }
        o.class = None;
        o.coll = None;
        let cmd = low32(c.gpr[3]);
        if o.lr == a.coll_wait_lr {
            o.coll = Some(cmd);
            coll_trace::aph_coll_trace_wait(1, cmd);
        }
        if o.lr == hist_lr() && (0x10000..0x4000_0000 - 0xA0).contains(&cmd) {
            #[allow(clippy::cast_possible_truncation)]
            let (sel, res) = (
                (mem::r32(cmd + 0x0C) >> 16) as u16,
                (mem::r32(cmd + 0x18) >> 16) as u16,
            );
            o.class = Some(class(sel, res.cast_signed()));
        }
        // APH_SPIN_WATCH=1: for the 6 ms-a-frame wait in func_002A7E88, who sets the object's
        // ready bit (halfword +0x18).
        static SW: OnceLock<bool> = OnceLock::new();
        if *SW.get_or_init(|| env_set("APH_SPIN_WATCH")) && o.lr == a.spin_lr {
            o.watch = cmd;
            // SAFETY: the runtime's atomics.
            unsafe {
                g_aph_watch_img.store(-1, Ordering::Relaxed);
                g_aph_watch_ea.store(cmd + 0x18, Ordering::Release);
            }
        }
    }
    OPEN.set(o);
}

#[derive(Default)]
struct Site {
    lr: u32,
    us: u64,
    n: u64,
}

/// One 5 s window of main-thread waits by call site, emptied (sites included) after each:
/// a table kept for the whole run filled with boot and loading sites and silently dropped every
/// new one (2026-12-01). Waits at a site that still doesn't fit are counted as lost.
struct Window {
    sites: Vec<Site>,
    start: Option<u64>,
    lost: u64,
    lost_us: u64,
    hist: [(u64, u64); 14],
    classes: [(u64, u64); 4],
    coh: (c_ulong, c_ulong, c_ulong),
}

const SITES: usize = 64;

static WINDOW: Mutex<Window> = Mutex::new(Window {
    sites: Vec::new(),
    start: None,
    lost: 0,
    lost_us: 0,
    hist: [(0, 0); 14],
    classes: [(0, 0); 4],
    coh: (0, 0, 0),
});

fn coh_counters() -> (c_ulong, c_ulong, c_ulong) {
    // SAFETY: counters the runtime bumps; a stale read only shifts a count to the next window.
    unsafe {
        (
            std::ptr::read_volatile(&raw const g_ppu_coh_stores),
            std::ptr::read_volatile(&raw const g_ppu_coh_soft_stores),
            std::ptr::read_volatile(&raw const g_spu_coh_softened),
        )
    }
}

/// patch-lift's call at a wait's exit.
#[unsafe(no_mangle)]
pub extern "C" fn aph_wait_end() {
    if !timed() {
        return;
    }
    let mut open = OPEN.get();
    let ended = open.end();
    OPEN.set(open);
    let Some(o) = ended else { return };
    let (coll, watch) = (o.coll, o.watch);
    let now = now_us();
    let d = now.saturating_sub(o.t0);
    if o.main {
        g_aph_main_wait_lr.store(0, Ordering::Relaxed);
        frame_trace::aph_ftr_wait(d * 1000);
    }
    if let Some(cmd) = coll {
        coll_trace::aph_coll_trace_wait(0, cmd);
    }
    if !stats() {
        return;
    }
    let q = super::misc::qpc_us();
    if d > 50 {
        // PS3_TIMELINE: the wait as a 'Q' span (lr, us).
        #[allow(clippy::cast_possible_truncation)]
        // SAFETY: a runtime call.
        unsafe {
            ps3_tl_at(q.wrapping_sub(d), b'Q' as c_char, o.lr, d as u32);
        }
    }
    if watch != 0 {
        static LOGS: AtomicU32 = AtomicU32::new(0);
        // SAFETY: the runtime's atomics.
        let (img, hit) = unsafe {
            g_aph_watch_ea.store(0, Ordering::Relaxed);
            (
                g_aph_watch_img.load(Ordering::Acquire),
                g_aph_watch_t.load(Ordering::Relaxed),
            )
        };
        if LOGS.fetch_add(1, Ordering::Relaxed) < 60 {
            log!(
                "[spin-watch] obj 0x{watch:08X} waited {d} us; ready bit written by {} img {img} {} us before the end; +0x18={:04X} +0x30={:08X}",
                if img >= 0 {
                    "SPU"
                } else {
                    "no SPU write seen,"
                },
                if img >= 0 {
                    q.wrapping_sub(hit).cast_signed()
                } else {
                    -1
                },
                mem::r32(watch + 0x18) >> 16,
                mem::r32(watch + 0x30)
            );
        }
    }
    let mut w = WINDOW
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(s) = w.sites.iter_mut().find(|s| s.lr == o.lr) {
        s.us += d;
        s.n += 1;
    } else if w.sites.len() < SITES {
        w.sites.push(Site {
            lr: o.lr,
            us: d,
            n: 1,
        });
    } else {
        w.lost += 1;
        w.lost_us += d;
    }
    let hl = hist_lr();
    if o.lr != 0 && o.lr == hl {
        let b = bucket(d);
        w.hist[b].0 += 1;
        w.hist[b].1 += d;
        if let Some(c) = o.class {
            w.classes[c].0 += 1;
            w.classes[c].1 += d;
        }
    }
    let Some(start) = w.start else {
        w.start = Some(now);
        // The counters have run since the game started: this window's part begins here.
        w.coh = coh_counters();
        return;
    };
    let Some(us) = window_over(now, start) else {
        return;
    };
    #[allow(clippy::cast_precision_loss)]
    let secs = us as f64 / 1e6;
    #[allow(clippy::cast_precision_loss)]
    let per_s = |us: u64| us as f64 / 1000.0 / secs;
    let coh = coh_counters();
    #[allow(clippy::cast_precision_loss)]
    let rate = |a: c_ulong, b: c_ulong| a.wrapping_sub(b) as f64 / secs;
    log!(
        "[coh-stores] PPU stores into marked lines: {:.0}/s locked, {:.0}/s lock-free (soft lines); {:.0}/s lines softened",
        rate(coh.0, w.coh.0),
        rate(coh.1, w.coh.1),
        rate(coh.2, w.coh.2)
    );
    w.coh = coh;
    let tot = w.lost_us + w.sites.iter().map(|s| s.us).sum::<u64>();
    let mut line = format!("[frame-waits] {:.0} ms/s waiting on SPU jobs:", per_s(tot));
    let mut top: Vec<&Site> = w.sites.iter().collect();
    top.sort_by_key(|s| std::cmp::Reverse(s.us));
    for s in top.into_iter().take(8) {
        #[allow(clippy::cast_precision_loss)]
        let avg = s.us as f64 / s.n as f64;
        let _ = write!(
            line,
            " lr={:08X} {:.1}ms/s ({}x, {avg:.0}us)",
            s.lr,
            per_s(s.us),
            s.n
        );
    }
    if w.lost != 0 {
        let _ = write!(
            line,
            " ({:.1}ms/s in {} waits at sites past the table's {SITES})",
            per_s(w.lost_us),
            w.lost
        );
    }
    log!("{line}");
    if hl != 0 {
        let mut line = format!("[wait-hist] lr={hl:08X}, us: waits (ms/s):");
        for (b, (n, us)) in w.hist.iter().enumerate() {
            if *n == 0 {
                continue;
            }
            let lo = if b > 0 { 1u32 << (b - 1) } else { 0 };
            if b == 13 {
                let _ = write!(line, " {lo}+ {n} ({:.1})", per_s(*us));
            } else {
                let _ = write!(
                    line,
                    " {lo}-{} {n} ({:.1})",
                    if b > 0 { (1u32 << b) - 1 } else { 0 },
                    per_s(*us)
                );
            }
        }
        log!("{line}");
        if w.classes.iter().any(|c| c.0 != 0) {
            let mut line = format!(
                "[wait-hist] lr={hl:08X}, command state at the start: waits, avg us (ms/s):"
            );
            for (name, (n, us)) in CLASS.iter().zip(w.classes) {
                if n != 0 {
                    #[allow(clippy::cast_precision_loss)]
                    let avg = us as f64 / n as f64;
                    let _ = write!(line, " {name} {n}, {avg:.1} ({:.1})", per_s(us));
                }
            }
            log!("{line}");
        }
    }
    w.sites.clear();
    w.lost = 0;
    w.lost_us = 0;
    w.hist = [(0, 0); 14];
    w.classes = [(0, 0); 4];
    w.start = Some(now);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_are_powers_of_two() {
        assert_eq!(bucket(0), 0);
        assert_eq!(bucket(1), 1);
        assert_eq!(bucket(3), 2);
        assert_eq!(bucket(4), 3);
        assert_eq!(bucket(4095), 12);
        assert_eq!(bucket(4096), 13);
        assert_eq!(bucket(1 << 40), 13);
    }

    #[test]
    fn a_nested_wait_leaves_the_outer_one_whole() {
        let mut o = Open {
            depth: 2,
            coll: Some(7),
            watch: 9,
            ..Open::default()
        };
        assert!(o.end().is_none());
        let whole = o.end().unwrap();
        assert_eq!((whole.coll, whole.watch), (Some(7), 9));
        assert_eq!((o.coll, o.watch), (None, 0));
        assert!(o.end().is_none());
    }

    #[test]
    fn a_clock_read_before_the_window_began_is_no_report() {
        assert_eq!(window_over(1_000, 2_000), None);
        assert_eq!(window_over(6_000_000, 2_000_000), None);
        assert_eq!(window_over(7_000_000, 2_000_000), Some(5_000_000));
    }

    #[test]
    fn command_classes() {
        assert_eq!(class(0x0100, -1), 0);
        assert_eq!(class(0xFFFF, 0), 2);
        assert_eq!(class(0x0100, 0), 1);
        assert_eq!(class(0, 0), 3);
    }
}
