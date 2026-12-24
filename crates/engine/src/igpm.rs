//! igPm's job queue push (A Crack in Time; 1.20 func_00695C70, 1.00 func_00695E84): queue
//! choice by backlog.
//!
//! igPm gives each SPU its own FIFO job queue, and the PPU picks the queue when it pushes a
//! job. FXVis's three runs (job 4360B202) are pushed onto fixed queues at the frame boundary
//! in the same burst as the render jobs, so a run can sit behind a long job (42061402, about
//! 5 ms at 2x) while another SPU idles, and the main thread waits for it at 006AFB94 (about
//! 2 ms a frame at 2x). Steering to an SPU that is *idle* at push time
//! never helped, because at that moment every SPU is idle: the burst hasn't started yet.
//! What the push can see is each queue's backlog in guest memory: the posted counter
//! (base + 0x9700 + 0x80 q, which this push advances) and the done counter
//! (base + 0x9480 + 0x80 q, which the wait func_00696400 compares against), both mod 256.
//!
//! By default (`APH_IGPM_BALANCE=0` turns it off), a push from a listed submitter (`APH_IGPM_BALANCE_LR`, hex
//! return addresses; by default FXVis's submit sites on 1.20) whose queue already has work
//! goes to the queue with the least work instead (an idle one unless `APH_IGPM_BALANCE_MAX`
//! allows more). Candidates are only the queues the listed
//! submitters themselves push to (02 to 04 on the route) whose done counter moved within
//! the last 100 ms. The queue is the push's r4, from which the push also forms
//! the job handle, so the job's wait follows it. Every push is timeline event 'P'
//! (`PS3_TIMELINE`): the submitter, then queue << 24 | the descriptor's low 24 bits.

use std::ffi::c_void;
use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use crate::ppu_native::Ctx;

use crate::bridge::aph_vm_read32;

unsafe extern "C" {
    fn ps3_tl(ev: std::ffi::c_char, a: u32, b: u32);
}

/// Queues considered (igPm on A Crack in Time uses five).
const QUEUES: usize = 8;
/// FXVis's submit sites on update 1.20: func_006AFBF0's loop, func_006AFD20 (queue 02) and
/// the pair at 006AFE6C (queues 03 and 04), which the timeline shows submitting the frame's
/// other two runs.
const DEFAULT_LR_120: [u32; 3] = [0x006A_FCAC, 0x006A_FD80, 0x006A_FE6C];

struct Config {
    on: bool,
    lrs: Vec<u32>,
    /// The list came from `APH_IGPM_BALANCE_LR` rather than the 1.20 default.
    explicit: bool,
    /// The most work a queue may hold to take a moved run (`APH_IGPM_BALANCE_MAX`, default
    /// 0: only an idle queue). Backlog counts jobs, not their length, so a queue holding one
    /// long job (42061402, about 5 ms) looks lighter than one with two short ones; a run
    /// moved behind it waits longer than where it was.
    max: u32,
}

fn config() -> &'static Config {
    static C: OnceLock<Config> = OnceLock::new();
    C.get_or_init(|| {
        let on = std::env::var("APH_IGPM_BALANCE").map_or(true, |v| v != "0");
        let lrs = std::env::var("APH_IGPM_BALANCE_LR").map_or_else(
            |_| DEFAULT_LR_120.to_vec(),
            |v| {
                v.split(',')
                    .filter_map(|s| {
                        u32::from_str_radix(
                            s.trim().trim_start_matches("0x").trim_start_matches("0X"),
                            16,
                        )
                        .ok()
                    })
                    .collect()
            },
        );
        let explicit = std::env::var_os("APH_IGPM_BALANCE_LR").is_some();
        if on {
            let l: Vec<String> = lrs.iter().map(|lr| format!("{lr:08X}")).collect();
            eprintln!(
                "[igpm-balance] on; submitters {} ({})",
                l.join(","),
                if explicit {
                    "APH_IGPM_BALANCE_LR"
                } else {
                    "1.20 default"
                }
            );
        }
        let max = std::env::var("APH_IGPM_BALANCE_MAX")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        Config {
            on,
            lrs,
            explicit,
            max,
        }
    })
}

/// Per queue: the done counter last seen (bit 8 set once seen) and when it last moved (us
/// since the first push). A queue counts as drained while its counter moved within
/// `LIVE_US`: a queue held by a persistent job (the collision pair's) stops moving, and a
/// run moved onto it would never start. Pushing threads race on these only to store the
/// same observations, so relaxed is enough.
static LAST_DONE: [AtomicU32; QUEUES] = [const { AtomicU32::new(0) }; QUEUES];
static MOVED_AT: [AtomicU64; QUEUES] = [const { AtomicU64::new(0) }; QUEUES];
const LIVE_US: u64 = 100_000;
/// Queues the listed submitters themselves push to (before any move): the only queues a
/// run may move between. A run moved to any other queue can find it owned by a persistent
/// job and never start (the first try, without this, hung the game at the level start).
static OWN_QUEUES: AtomicU8 = AtomicU8::new(0);
static PUSHES: AtomicU64 = AtomicU64::new(0);
static MOVED: AtomicU64 = AtomicU64::new(0);

/// Jobs posted and not yet done on each queue, and which queues have been seen to drain.
///
/// # Safety
/// `base` is igPm's block in guest memory.
unsafe fn backlog(base: u32) -> ([u32; QUEUES], u8) {
    static T0: OnceLock<std::time::Instant> = OnceLock::new();
    let now = T0
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_micros() as u64
        + 1;
    let mut out = [0u32; QUEUES];
    let mut drained = 0u8;
    for (q, slot) in out.iter_mut().enumerate() {
        let off = 0x80 * q as u32;
        // SAFETY: the counters' words in guest memory (caller).
        let (posted, done) = unsafe {
            (
                aph_vm_read32(base.wrapping_add(0x9700 + off)),
                aph_vm_read32(base.wrapping_add(0x9480 + off)),
            )
        };
        *slot = posted.wrapping_sub(done) & 0xFF;
        let last = LAST_DONE[q].swap(0x100 | (done & 0xFF), Ordering::Relaxed);
        if last & 0x100 != 0 && last & 0xFF != done & 0xFF {
            MOVED_AT[q].store(now, Ordering::Relaxed);
        }
        let at = MOVED_AT[q].load(Ordering::Relaxed);
        if at != 0 && now.saturating_sub(at) <= LIVE_US {
            drained |= 1 << q;
        }
    }
    (out, drained)
}

/// The queue for a push to `q` with these backlogs: `q` unless it has work and a drained
/// queue has less, and at most `max`.
fn pick(q: usize, backlog: &[u32; QUEUES], drained: u8, max: u32) -> usize {
    if backlog[q] == 0 {
        return q;
    }
    let best = (0..QUEUES)
        .filter(|&k| drained & (1 << k) != 0)
        .min_by_key(|&k| (backlog[k], k != q));
    match best {
        Some(k) if backlog[k] < backlog[q] && backlog[k] <= max => k,
        _ => q,
    }
}

/// The push's first line (both lifts): `toc_slot` is the TOC word the push loads its base
/// pointer from, with bit 0 set on 1.00, whose FXVis submitters are at other addresses: there
/// only an explicit `APH_IGPM_BALANCE_LR` list moves anything.
///
/// # Safety
/// `ctx` is the pushing PPU thread's context, on that thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_igpm_push(ctx: *mut c_void, toc_slot: u32) {
    // SAFETY: the caller's context (see above).
    let ctx = unsafe { &mut *ctx.cast::<Ctx>() };
    let lr = ctx.lr as u32;
    let q = ctx.gpr[4] as u32;
    // SAFETY: a plain call into the runtime's timeline (a load and a branch when it's off).
    unsafe {
        ps3_tl(
            b'P' as std::ffi::c_char,
            lr,
            (q << 24) | (ctx.gpr[3] as u32 & 0xFF_FFFF),
        )
    };
    let c = config();
    if !c.on || q as usize >= QUEUES {
        return;
    }
    let v100 = toc_slot & 1 != 0;
    let toc_slot = toc_slot & !3;
    if !c.lrs.contains(&lr) || (v100 && !c.explicit) {
        return;
    }
    let own = OWN_QUEUES.fetch_or(1 << q, Ordering::Relaxed) | (1 << q);
    // SAFETY: the push's own base load: [[toc_slot] - 0x8000].
    let base = unsafe { aph_vm_read32(aph_vm_read32(toc_slot).wrapping_sub(0x8000)) };
    // SAFETY: igPm's block, read as the wait reads it.
    let (b, drained) = unsafe { backlog(base) };
    let k = pick(q as usize, &b, drained & own, c.max);
    let n = PUSHES.fetch_add(1, Ordering::Relaxed) + 1;
    if k != q as usize {
        ctx.gpr[4] = k as u64;
        let m = MOVED.fetch_add(1, Ordering::Relaxed) + 1;
        if m <= 16 {
            let _ = writeln!(
                std::io::stderr(),
                "[igpm-balance] move {m}: lr {lr:08X} queue {q} -> {k}, backlog {b:?}, live {drained:08b}"
            );
        }
    }
    if n.is_multiple_of(5000) {
        let _ = writeln!(
            std::io::stderr(),
            "[igpm-balance] {n} pushes from the listed submitters, {} moved to a queue with less work",
            MOVED.load(Ordering::Relaxed)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_an_empty_queue() {
        let b = [0, 3, 0, 1, 0, 0, 0, 0];
        assert_eq!(pick(0, &b, 0b1_1111, 255), 0);
    }

    #[test]
    fn moves_to_the_least_loaded_drained_queue() {
        let b = [0, 3, 2, 1, 0, 0, 0, 0];
        // Queue 2 has work; 0 and 4 are empty and drained: the lowest wins.
        assert_eq!(pick(2, &b, 0b1_1111, 255), 0);
        // Only queues seen to drain count.
        assert_eq!(pick(2, &b, 0b0_1110, 255), 3);
    }

    #[test]
    fn never_moves_to_more_work() {
        let b = [2, 3, 1, 4, 5, 0, 0, 0];
        assert_eq!(pick(2, &b, 0b1_1111, 255), 2);
    }

    #[test]
    fn idle_only_by_default() {
        let b = [3, 3, 2, 1, 4, 0, 0, 0];
        // Queue 3 has less work than 2 but isn't idle.
        assert_eq!(pick(2, &b, 0b1_1111, 0), 2);
        assert_eq!(pick(2, &b, 0b1_1111, 1), 3);
    }
}
