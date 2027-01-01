//! A record of an SPU job that runs for two seconds without coming back to its job manager
//! (Into the Nexus's collision job, 2026-12-29: the game stood still and nothing said on what).
//!
//! The runtime tells every SPU transfer to [`moved`]. Each lane keeps its last [`KEPT`] ones and
//! when it last reserved or wrote back a line: the job manager does that between two jobs, and a
//! lane waiting for work does it over and over. The frame clock's [`pass`] looks once a
//! second; a job at it for [`LONG_MS`] goes to the log once, with its registers, its last
//! transfers and what the high registers point at in its local store, and the whole local store
//! goes to a file beside the log (`APH_LOG_FILE` only). At most [`MOST`] a game.
//!
//! The job keeps running while it is read, so words may be from different moments, and a loop
//! that keeps its registers in the processor's shows them as they were when it began.
//!
//! Only lanes of a SPURS policy module are watched: their contexts stay for as long as the
//! game's SPURS instance does, so reading one from here is safe. A job that keeps reserving a line
//! itself isn't seen; the stall watch ([`crate::boot::stall`]) covers a game where every lane does.

use std::cell::Cell;
use std::ffi::c_void;
use std::fmt::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use perihelion_runtime::spu::mfc::ctx::SpuCtx;
use perihelion_runtime::spu::private::mfc::{GETLLAR, PUTLLC, PUTLLUC, PUTQLLUC};

use crate::boot::sys::{elog, err};

const LANES: usize = 32;
/// The transfers a lane keeps.
const KEPT: usize = 16;
const LONG_MS: u64 = 2000;
const CHECK_MS: u64 = 1000;
/// The most jobs one run of the game writes down.
const MOST: u32 = 3;
const LS_SIZE: usize = 0x4_0000;

/// One lane's transfers. Written by the lane's own thread, read by the frame clock's.
struct Lane {
    ctx: AtomicPtr<SpuCtx>,
    image: AtomicI32,
    since_ms: AtomicU64,
    count: AtomicUsize,
    /// Command, local store address, guest address, size.
    last: [[AtomicU32; 4]; KEPT],
    /// The `since_ms` already written down.
    told: AtomicU64,
}

static LANE: [Lane; LANES] = [const {
    Lane {
        ctx: AtomicPtr::new(std::ptr::null_mut()),
        image: AtomicI32::new(-1),
        since_ms: AtomicU64::new(0),
        count: AtomicUsize::new(0),
        last: [const { [const { AtomicU32::new(0) }; 4] }; KEPT],
        told: AtomicU64::new(u64::MAX),
    }
}; LANES];

thread_local! {
    /// The slot of the context this thread ran last.
    static MINE: Cell<Option<&'static Lane>> = const { Cell::new(None) };
}

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Whether a transfer reserves a line or writes one back.
const fn on_a_line(cmd: u32) -> bool {
    matches!(cmd, GETLLAR | PUTLLC | PUTLLUC | PUTQLLUC)
}

impl Lane {
    /// The slot of `ctx`, a free one when it has none yet; none when all are taken.
    fn of(ctx: *mut SpuCtx) -> Option<&'static Self> {
        LANE.iter().find(|l| {
            let had = l.ctx.compare_exchange(
                std::ptr::null_mut(),
                ctx,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            had.map_or_else(|p| p == ctx, |_| true)
        })
    }

    fn note(&self, image: i32, xfer: [u32; 4], now: impl FnOnce() -> u64) {
        let n = self.count.load(Ordering::Relaxed);
        if on_a_line(xfer[0]) || self.image.load(Ordering::Relaxed) != image {
            self.since_ms.store(now(), Ordering::Relaxed);
            self.image.store(image, Ordering::Relaxed);
        }
        for (to, v) in self.last[n % KEPT].iter().zip(xfer) {
            to.store(v, Ordering::Relaxed);
        }
        self.count.store(n.wrapping_add(1), Ordering::Release);
    }

    /// The last transfers, oldest first.
    fn recent(&self) -> Vec<[u32; 4]> {
        let n = self.count.load(Ordering::Acquire);
        (n.saturating_sub(KEPT)..n)
            .map(|i| {
                self.last[i % KEPT]
                    .each_ref()
                    .map(|v| v.load(Ordering::Relaxed))
            })
            .collect()
    }

    /// Whether its job is long now and not written down yet.
    fn long(&self, now: u64) -> bool {
        let since = self.since_ms.load(Ordering::Relaxed);
        now.saturating_sub(since) >= LONG_MS
            && self.told.load(Ordering::Relaxed) != since
            && self.recent().last().is_some_and(|x| !on_a_line(x[0]))
    }
}

/// The runtime's transfer hook, on the lane's thread after each transfer.
extern "C" fn moved(ctx: *const c_void, cmd: u32, lsa: u32, ea: u32, size: u32) {
    let ctx = ctx.cast::<SpuCtx>().cast_mut();
    // SAFETY: the runtime's: this thread's live context.
    let (policy, image) = unsafe { ((*ctx).policy_mode, (*ctx).image_id) };
    if policy == 0 {
        return;
    }
    let mine = MINE.get().filter(|l| l.ctx.load(Ordering::Relaxed) == ctx);
    let Some(lane) = mine.or_else(|| Lane::of(ctx)) else {
        return;
    };
    MINE.set(Some(lane));
    lane.note(image, [cmd, lsa, ea, size], now_ms);
}

/// Before any SPU runs, and before anything chains its own hook in front.
pub fn install() {
    // SAFETY: a function of this program.
    unsafe { crate::bridge::aph_xfer_hook_set(moved) };
}

/// Once a frame clock pass.
pub fn pass() {
    static CHECKED: AtomicU64 = AtomicU64::new(0);
    static TOLD: AtomicU32 = AtomicU32::new(0);
    let now = now_ms();
    if now - CHECKED.load(Ordering::Relaxed) < CHECK_MS || TOLD.load(Ordering::Relaxed) >= MOST {
        return;
    }
    CHECKED.store(now, Ordering::Relaxed);
    for lane in &LANE {
        let ctx = lane.ctx.load(Ordering::Acquire);
        if ctx.is_null() || !lane.long(now) {
            continue;
        }
        let since = lane.since_ms.load(Ordering::Relaxed);
        lane.told.store(since, Ordering::Relaxed);
        let n = TOLD.fetch_add(1, Ordering::Relaxed) + 1;
        // SAFETY: a policy module's context outlives its lane's runs (module docs). Its thread
        // may write while this reads, hence the volatile copies.
        let (gpr, pc, spu, ls) = unsafe {
            let c = &raw const *ctx;
            (
                (&raw const (*c).gpr).read_volatile(),
                (&raw const (*c).pc).read_volatile(),
                (&raw const (*c).spu_id).read_volatile(),
                copied((*c).ls),
            )
        };
        let head = format!(
            "[long-job] #{n}: lane {spu} at one job for {} ms, img={} pc=0x{pc:05X}",
            now - since,
            lane.image.load(Ordering::Relaxed)
        );
        err(&report(&head, &gpr, &lane.recent(), &ls));
        keep(n, &gpr, &ls);
        if n >= MOST {
            break;
        }
    }
}

/// The local store at `ls`, which its lane may be writing.
///
/// # Safety
/// `ls` is a live context's local store.
unsafe fn copied(ls: *const u8) -> Vec<u8> {
    (0..LS_SIZE)
        // SAFETY: inside the caller's local store.
        .map(|i| unsafe { ls.add(i).read_volatile() })
        .collect()
}

fn row(ls: &[u8], at: usize) -> String {
    let mut s = String::new();
    for w in ls[at..at + 16].as_chunks::<4>().0 {
        let _ = write!(s, " {:08X}", u32::from_be_bytes(*w));
    }
    s
}

/// What goes to the log.
fn report(head: &str, gpr: &[[u32; 4]; 128], last: &[[u32; 4]], ls: &[u8]) -> String {
    let mut s = format!("{head}\n[long-job] last transfers (command, ls, ea, size):");
    for [cmd, lsa, ea, size] in last {
        let _ = write!(s, " {cmd:02X}:{lsa:05X}:{ea:08X}:{size:X}");
    }
    s.push('\n');
    for (i, two) in gpr.as_chunks::<2>().0.iter().enumerate() {
        let _ = writeln!(
            s,
            "[long-job] r{:<3} {:08X?}  r{:<3} {:08X?}",
            2 * i,
            two[0],
            2 * i + 1,
            two[1]
        );
    }
    // Where the job's lasting pointers go: the stack's and r80 up are kept across calls.
    let mut seen = Vec::new();
    for r in std::iter::once(1).chain(80..128) {
        let at = gpr[r][0] as usize;
        let line = at & !15;
        if !(0x100..LS_SIZE - 0xA0).contains(&at) || seen.contains(&line) {
            continue;
        }
        seen.push(line);
        for k in (0..0xA0).step_by(16) {
            let _ = writeln!(
                s,
                "[long-job] r{r} -> {:05X}:{}",
                line + k,
                row(ls, line + k)
            );
        }
    }
    s
}

/// The registers (big-endian) and then the whole local store, beside the log.
fn keep(n: u32, gpr: &[[u32; 4]; 128], ls: &[u8]) {
    let Some(log) = std::env::var_os("APH_LOG_FILE") else {
        return;
    };
    let path = std::path::Path::new(&log).with_file_name(format!("long-job-{n}.bin"));
    let mut all: Vec<u8> = gpr.iter().flatten().flat_map(|w| w.to_be_bytes()).collect();
    all.extend_from_slice(ls);
    match std::fs::write(&path, all) {
        Ok(()) => elog!(
            "[long-job] #{n}: registers and local store in {}",
            path.display()
        ),
        Err(e) => elog!("[long-job] #{n}: {}: {e}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane() -> Lane {
        Lane {
            ctx: AtomicPtr::new(std::ptr::null_mut()),
            image: AtomicI32::new(-1),
            since_ms: AtomicU64::new(0),
            count: AtomicUsize::new(0),
            last: [const { [const { AtomicU32::new(0) }; 4] }; KEPT],
            told: AtomicU64::new(u64::MAX),
        }
    }

    #[test]
    fn a_job_run_again_starts_over_and_a_long_one_is_told_once() {
        let l = lane();
        l.note(101, [0x40, 0x100, 0, 16], || 1000);
        l.note(101, [0x40, 0x100, 0, 16], || unreachable!());
        assert!(!l.long(2999));
        assert!(l.long(3000));
        // The job manager in between.
        l.note(7, [0x40, 0x100, 0, 16], || 2990);
        l.note(101, [0x40, 0x100, 0, 16], || 2991);
        assert!(!l.long(3000));
        assert!(l.long(4991));
        l.told.store(2991, Ordering::Relaxed);
        assert!(!l.long(9999));
    }

    #[test]
    fn a_lane_waiting_on_its_line_is_not_long() {
        let l = lane();
        l.note(101, [GETLLAR, 0x1_5180, 0x1000, 128], || 0);
        assert!(!l.long(60_000));
    }

    /// The job manager keeps its program's number from job to job (Into the Nexus, 2026-12-30: a
    /// lane was at "one job" for 42 s while the game played on).
    #[test]
    fn jobs_with_the_manager_between_them_are_not_one_long_job() {
        let l = lane();
        for t in 0..60 {
            l.note(100, [GETLLAR, 0x80, 0xF9_2700, 128], || t * 1000);
            l.note(100, [PUTLLC, 0x80, 0xF9_2700, 128], || t * 1000 + 1);
            assert!(!l.long(t * 1000 + 999));
            l.note(100, [0x40, 0xD00, 0xF9_2780, 128], || unreachable!());
            assert!(!l.long(t * 1000 + 999));
        }
        // The last one never comes back.
        assert!(!l.long(61_000));
        assert!(l.long(61_001));
    }

    #[test]
    fn the_last_transfers_come_oldest_first() {
        let l = lane();
        for i in 0..20 {
            l.note(1, [0x40, i, 0, 16], || 0);
        }
        let lsa: Vec<u32> = l.recent().iter().map(|x| x[1]).collect();
        assert_eq!(lsa, (4..20).collect::<Vec<_>>());
    }

    #[test]
    fn the_report_shows_what_the_high_registers_point_at() {
        let mut gpr = [[0u32; 4]; 128];
        gpr[83][0] = 0x2_0000;
        gpr[84][0] = 0xFFFF_FFFF;
        let mut ls = vec![0u8; LS_SIZE];
        ls[0x2_0080..0x2_0084].copy_from_slice(&0x0010_FFFFu32.to_be_bytes());
        let s = report("[long-job] #1", &gpr, &[[0x44, 0x100, 0x2000, 0x20]], &ls);
        assert!(s.contains(" 44:00100:00002000:20\n"));
        assert!(s.contains("r83 -> 20080: 0010FFFF 00000000"));
        assert!(!s.contains("r84 ->"));
    }
}
