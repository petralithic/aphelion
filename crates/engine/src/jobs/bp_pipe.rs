//! The broad-phase collision job (4248D602, job_B9B580) runs a command's static query while
//! the narrow lane still works on the previous command (`APH_BP_PIPE`, on unless `0`).
//!
//! The broad lane runs one command at a time in 0x1128. Before anything else it waits until
//! the narrow lane (job_B8A980) is free (control line Q, word 0 bit 0x20), then hands the
//! command over (Q + 0x00 |= the narrow flags, Q + 0x04 = Q + 0x08 = its work-item base
//! L + 0x7700, Q + 0x0C = the command), and only then prepares the query and runs the static
//! query 0x4B80, whose items it publishes by moving Q + 0x08. So in a burst of commands the
//! narrow lane sits idle through the next command's preparation and static query (about 7 µs
//! of a 19 µs cycle in the 2026-12-10 trace, `APH_COLL_TRACE`), and the main thread, which waits
//! on every command in turn at 002A8904, waits for that too.
//!
//! The hand-over only has to come before the broad lane touches what the narrow lane still
//! reads: Q, and the work items at 0x7700, which the narrow lane reads through the lane window
//! while it runs (and nothing else of the broad lane's local store; the np-cmd recordings show
//! only 16-byte item reads there). So with this on:
//!
//! - At 0x12C8, the hand-over loop, [`aph_bp_defer`] notes what the loop would write and skips
//!   it (the lifted code goes on at 0x13B8, the preparation).
//! - The static query (0x1BF8 calls 0x4B80 with r4 = 0x7700) gets a staging area instead
//!   ([`aph_bp_items`]): first a copy of 0x7700.., so whatever the query doesn't write is as it
//!   was, which is why copying back more than the query wrote changes nothing.
//! - Right after the query, and at every other point that touches Q or 0x7700 (the dynamic
//!   query 0x1908, 0x13FC, the next pick 0x168), [`aph_bp_flush`] runs the deferred hand-over
//!   loop exactly as the lifted code would (the same lock-line commands, event waits and mirror
//!   writes) and then copies the staged items to 0x7700. The lifted code then publishes them.
//!
//! Every value the broad lane writes is the same; only when it writes its own scratch changes,
//! so the narrow lane, the main thread and guest memory see the same results, sooner. The
//! staging area is in the job's heap, between its image's end (0x32510) and its stack, which
//! no recorded run of the job (start, ring, query, command: 4,300 runs) ever wrote.
//! A command that runs in Rust ([`super::broad_cmd`]) does the same itself; what follows is for
//! the lifted ones.
//!
//! `APH_BP_PIPE=check` also hashes the staging area after each use and counts any change
//! made by anyone else before the next ([`stats`], every 5 s).

use std::cell::Cell;
use std::ffi::c_void;
use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use perihelion_runtime::spu::ls::Ls;
use perihelion_runtime::spu::private::ch::{RD_ATOMIC_STAT, RD_EVENT_STAT, WR_EVENT_ACK};
use perihelion_runtime::spu::private::mfc::{GETLLAR, PUTLLC};

use crate::coll_trace::{H0, H1, event};

use crate::bridge::{aph_spu_dma, aph_spu_rdch, aph_spu_wrch};

/// The work items the narrow lane reads.
const ITEMS: u32 = 0x7700;
/// The staging area, in the job's heap.
const STAGE: u32 = 0x36000;
/// What the static query can write from its item pointer: 1,024 items, one more slot, and a
/// last batch of up to 128 past the capacity, rounded up.
const SPAN: u32 = 0x4900;
/// Room the stack below 0x1128's frame must have above the staging area: the deepest
/// recorded frame of the job is about 0x3E800, under 3 KiB below 0x1128's.
const STACK_ROOM: u32 = 0x2000;

/// Where Q's EA and the mirror's control word pointer live in the broad lane's local store.
const Q_EA: u32 = 0xDE80;
const CW_PTR: u32 = 0xDEA0;

const EVENT_LR: u32 = 0x400;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    On,
    Check,
}

fn mode() -> Mode {
    static M: OnceLock<Mode> = OnceLock::new();
    *M.get_or_init(|| match std::env::var("APH_BP_PIPE").as_deref() {
        Ok("0") => Mode::Off,
        Ok("check") => Mode::Check,
        _ => Mode::On,
    })
}

/// Whether commands are searched for while the narrow lane works on the last one.
pub fn on() -> bool {
    mode() != Mode::Off
}

/// A hand-over the broad lane has deferred.
#[derive(Clone, Copy)]
struct Pending {
    ctx: usize,
    /// r13: the flags ORed into Q + 0x00.
    flags: u32,
    /// r15 + r14: L + 0x7700, for Q + 0x04 and + 0x08.
    base: u32,
    /// r81: the command's EA, for Q + 0x0C.
    cmd: u32,
    /// r83: the mirror of Q in local store (the lock-line commands' LSA).
    mirror: u32,
    /// Whether the static query wrote its items to [`STAGE`].
    staged: bool,
    /// Check mode: a hash of 0x7700.. at the deferral, which nothing may change before the
    /// hand-over (the narrow lane only reads it).
    items_hash: Option<u64>,
}

thread_local! {
    static PENDING: Cell<Option<Pending>> = const { Cell::new(None) };
    /// Check mode: the hash this lane left in the staging area.
    static STAGE_HASH: Cell<Option<u64>> = const { Cell::new(None) };
}

static DEFERRED: AtomicU64 = AtomicU64::new(0);
static STAGED: AtomicU64 = AtomicU64::new(0);
static CLOBBERED: AtomicU64 = AtomicU64::new(0);
static ITEMS_CHANGED: AtomicU64 = AtomicU64::new(0);

/// FNV-1a, a word at a time, of `SPAN` bytes at `at` in local store `ls`: cheap, and only for
/// check mode.
///
/// # Safety
/// `ls` is a context's local store.
unsafe fn hash(ls: *const u8, at: u32) -> u64 {
    // SAFETY: the caller's contract; inside local store.
    let b = unsafe { std::slice::from_raw_parts(ls.add(at as usize), SPAN as usize) };
    b.as_chunks::<8>()
        .0
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |h, c| {
            (h ^ u64::from_le_bytes(*c)).wrapping_mul(0x100_0000_01b3)
        })
}

/// Check mode: one line every 5 s.
fn stats() {
    static NEXT: AtomicU64 = AtomicU64::new(5);
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    let now = EPOCH
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs();
    let next = NEXT.load(Relaxed);
    if now >= next
        && NEXT
            .compare_exchange(next, now + 5, Relaxed, Relaxed)
            .is_ok()
    {
        let [d, s, c, i] =
            [&DEFERRED, &STAGED, &CLOBBERED, &ITEMS_CHANGED].map(|a| a.load(Relaxed));
        let _ = writeln!(
            std::io::stderr(),
            "[bp-pipe] deferred {d} staged {s} staging area changed by others {c} 0x7700.. changed while deferred {i}"
        );
    }
}

/// At 0x12C8 (the hand-over loop), with the lifted code's registers: 1 when the hand-over is
/// deferred (the lifted code goes on at 0x13B8), 0 to run the loop.
///
/// # Safety
/// `ls` is the context's local store and `gpr` its 128 registers, on its thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_bp_defer(
    ctx: *mut c_void,
    ls: *const u8,
    gpr: *const [u32; 4],
    int_enable: u32,
) -> i32 {
    // SAFETY: the caller's contract.
    let r = |k: usize| unsafe { (*gpr.add(k))[0] };
    // The stack grows down towards the staging area: keep the lifted order unless there are
    // STACK_ROOM bytes between them (0x1128's frame sits near 0x3F290 in every recorded run).
    if int_enable != 0 || mode() == Mode::Off || r(1) < STAGE + SPAN + STACK_ROOM {
        return 0;
    }
    PENDING.set(Some(Pending {
        ctx: ctx as usize,
        flags: r(13),
        base: r(15).wrapping_add(r(14)),
        cmd: r(81),
        mirror: r(83),
        staged: false,
        // SAFETY: the caller's contract.
        items_hash: (mode() == Mode::Check).then(|| unsafe { hash(ls, ITEMS) }),
    }));
    DEFERRED.fetch_add(1, Relaxed);
    1
}

/// Where the static query puts its items (r4 at 0x1C24): the staging area while a hand-over is
/// deferred (filled first with what 0x7700.. holds), else 0x7700.
///
/// # Safety
/// `ls` is the context's local store, on its thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_bp_items(ctx: *mut c_void, ls: *mut u8) -> u32 {
    let Some(p) = PENDING.get().filter(|p| p.ctx == ctx as usize && !p.staged) else {
        return ITEMS;
    };
    // SAFETY: the caller's contract; both ranges are inside local store and apart.
    unsafe {
        if mode() == Mode::Check && STAGE_HASH.get().is_some_and(|h| hash(ls, STAGE) != h) {
            CLOBBERED.fetch_add(1, Relaxed);
        }
        std::ptr::copy_nonoverlapping(
            ls.add(ITEMS as usize),
            ls.add(STAGE as usize),
            SPAN as usize,
        );
    }
    PENDING.set(Some(Pending { staged: true, ..p }));
    STAGED.fetch_add(1, Relaxed);
    STAGE
}

/// Runs a deferred hand-over, if there is one: the lifted loop at 0x12C8..0x13B4, then the
/// staged items back to 0x7700. `gpr` is the context's registers when called right after the
/// static query (r3 its item count, r80 non-zero when 0x1BF8 then publishes them), else null.
///
/// Right after the query the items go back before the hand-over, and the hand-over sets
/// Q + 0x08 to where 0x1BF8's publish is about to set it (L + 0x7700 + 16 × r3), so the
/// narrow lane wakes once, with the items there; the lifted publish then writes the same
/// value again.
///
/// # Safety
/// `ls` is the context's local store, on its thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_bp_flush(ctx: *mut c_void, ls: *mut u8, gpr: *const [u32; 4]) {
    let Some(p) = PENDING.get().filter(|p| p.ctx == ctx as usize) else {
        return;
    };
    PENDING.set(None);
    // SAFETY: the caller's contract.
    let mut l = unsafe { Ls::from_ptr(ls) };
    // SAFETY: the caller's contract: null (no item count: copy the whole span back), or the
    // context's registers.
    let (n, publish) = unsafe {
        gpr.as_ref().map_or((u32::MAX, false), |_| {
            ((*gpr.add(3))[0], (*gpr.add(80))[0] != 0)
        })
    };
    let end = if publish && p.staged {
        p.base.wrapping_add(n << 4)
    } else {
        p.base
    };
    let q = l.w(Q_EA);
    event(H0, 0, p.cmd);
    let mut checked = mode() != Mode::Check;
    for passes in 1.. {
        // SAFETY: the context, on its thread, as the lifted code would.
        while unsafe {
            aph_spu_dma(ctx, p.mirror, q, 128, 0, GETLLAR);
            aph_spu_rdch(ctx, RD_ATOMIC_STAT) == 0
        } {}
        let cw = l.w(CW_PTR);
        let word = l.w(cw);
        if word & 0x20 == 0 {
            // The narrow lane is done with 0x7700: the staged items go back before the line
            // is written (a merged hand-over publishes them). Again after a lost reservation
            // changes nothing.
            // SAFETY: inside local store, apart.
            unsafe {
                if !std::mem::replace(&mut checked, true) && p.items_hash != Some(hash(ls, ITEMS)) {
                    ITEMS_CHANGED.fetch_add(1, Relaxed);
                }
                if p.staged {
                    let len = n.saturating_add(129).saturating_mul(16).min(SPAN) as usize;
                    std::ptr::copy_nonoverlapping(
                        ls.add(STAGE as usize),
                        ls.add(ITEMS as usize),
                        len,
                    );
                }
            }
            l.set_w(cw, word | p.flags);
            for (k, v) in [(4, p.base), (8, end), (12, p.cmd)] {
                let a = l.w(CW_PTR).wrapping_add(k);
                l.set_w(a, v);
            }
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            let q = l.w(Q_EA);
            // SAFETY: as above.
            if unsafe {
                aph_spu_dma(ctx, p.mirror, q, 128, 0, PUTLLC);
                aph_spu_rdch(ctx, RD_ATOMIC_STAT) == 0
            } {
                event(H1, passes, p.cmd);
                break;
            }
        }
        // SAFETY: as above: the reservation was lost, wait for the line to change.
        unsafe {
            aph_spu_rdch(ctx, RD_EVENT_STAT);
            aph_spu_wrch(ctx, WR_EVENT_ACK, EVENT_LR);
        }
    }
    if mode() == Mode::Check {
        if p.staged {
            // SAFETY: inside local store.
            STAGE_HASH.set(Some(unsafe { hash(ls, STAGE) }));
        }
        stats();
    }
}
