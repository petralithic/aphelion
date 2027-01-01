//! The collision command records' guard (was games/acit/game/stubs.cpp's `acit_collrec_*`).
//!
//! The narrow-phase job CollNarrow (B8A980) runs on several SPU lanes at once: each claims an
//! item, fetches the record, and ends the item by writing the record's +0x10 quad back from
//! that fetched copy with bit 15 ("done") set in the type halfword at +0x18 (its F5E8; the
//! broad phase does the same at 0x1790 when it posted nothing). On a PS3 that write lands long
//! before the PPU writes the next command. Here a lane thread the OS deschedules for a few ms
//! can write it AFTER: the new command then reads "old type 4, done" (0x8004), the lane that
//! claims its item indexes the finish-callback table at LS 0x14F2C with 0x8004, branches into
//! data and dies, and the main thread waits on the record forever.
//!
//! The record's +0x10 quad is marked in the coherence bitmap as a soft line
//! (`spu_coh_soft_mark`), so every PPU store into that quad takes the lock-line lock and
//! reaches `spu_coh_notify_write`, which bumps the record's generation ([`acit_collrec_write`]).
//! The rest of the line stays on the lock-free store path: marking the whole line sent all ~30
//! of the record's stores through the lock, ~15% of the main thread's lifted code time on 1.20.
//! A lane's fetch of the record (copied under the same lock) remembers the generation, and its
//! write-back is dropped if the PPU has written the quad since: the state a PS3 ends in (its
//! write lands first and the PPU's overwrites it). Logged as "[collrec] stale done-mark
//! dropped"; `APH_COLLREC_KEEP=1` logs it but lets the write through (the old behaviour).
//!
//! The backstop for the records that are not protected (RACiT 1.4, after two freezes on an
//! i9-13900F in Space Sectors 1 and 3): the narrow phase fetched a ring record whose type
//! already had the done bit (nobody watched it, so the write-back guard could not drop the
//! late write), and the lane never came back: it looped in CollNarrow 0xED28 while every
//! other lane idled and the main thread waited. CollNarrow at 0xFA98 reads the type from its
//! copy (LS 0x14F78) and calls the pre-handler at LS[0x10BD0 + 4 * type] without masking bit
//! 15, so 0x8000 reads LS 0x30BD0, which is data. When that word is 0 nothing is called and the
//! later table lookups wrap back to the plain type, so the bit does no harm; when it is not 0
//! the lane calls into it. So the lane's copy goes in with bit 15 cleared (the same path as a
//! zero word, without the call), and the record is protected from then on. Logged as "...
//! cleared in the lane's copy" with the word it would have called. `APH_COLLREC_CLEAR=0` turns
//! it off; `APH_COLLREC_INJECT=<n>` sets the bit in the copy of every n-th narrow-phase fetch
//! (a test of this path).
//!
//! Into the Nexus runs the same two jobs (C2BA80 narrow, C1F680 broad) with a shorter record
//! head: the type and its done bit (0x80) are one byte at +0x15. A done bit in the lane's copy
//! costs it more there: the lookups that follow don't wrap round the local store to the plain
//! type's, so the pre-handler (0xFCC8) and then the callback for each item (0xFD20) are whatever
//! data lies past their tables. 7 of 46 kept logs have lanes that ended in such a call
//! ("[pm-end] ... lr=0x0FD18", 31 times), and one that lands in code can keep the lane, and the
//! main thread's wait for it, going for seconds.
//! [`LAYOUTS`] has both games' places; a lane is recognised by its job's GUID.
//!
//! Locking: the table and the counters' writes happen only inside the runtime's lock-line lock
//! (`spu_lockline_lock`): the GET hook takes it, and the runtime calls the PUT and write hooks
//! with it held. The counters are atomics so the stall report can read them without the lock.

use std::cell::{Cell, UnsafeCell};
use std::ffi::c_void;
use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering::Relaxed};

type GetHook =
    unsafe extern "C" fn(*mut c_void, *const u8, u32, u32, u32, *mut u8, *const u8) -> i32;
type PutHook = unsafe extern "C" fn(*mut c_void, *const u8, u32, u32, u32) -> i32;

unsafe extern "C" {
    fn spu_lockline_lock();
    fn spu_lockline_unlock();
    fn spu_coh_soft_mark(ea: u32, n: u32);
    fn spu_coh_soft_unmark(ea: u32, n: u32);
    fn spu_coh_soft_enter_impl(ea: u32, n: u32);
    fn ps3_qpc_us() -> u64;
    static mut g_coh_write_hook: Option<unsafe extern "C" fn(u32)>;
    static mut g_spu_get_copy_hook: Option<GetHook>;
    static mut g_spu_get_copy_hook_size: u32;
    static mut g_spu_put_skip_hook: Option<PutHook>;
}

/// Where one game's two jobs, narrow and broad, keep the record and what is in it.
#[derive(Clone, Copy)]
struct Layout {
    /// Job GUID at LS 0x100.
    guid: [u32; 2],
    /// Each job's copy of the record in its local store.
    copy: [u32; 2],
    /// The type's bytes in the record, big-endian; the first one's top bit is "done".
    ty: (usize, usize),
    /// The narrow job's pre-handler table in its local store, indexed by the type.
    pre_handlers: u32,
}

impl Layout {
    fn ty(&self, record: &[u8]) -> u32 {
        record[self.ty.0..self.ty.0 + self.ty.1]
            .iter()
            .fold(0, |v, &b| v << 8 | u32::from(b))
    }
}

/// A Crack in Time's and Into the Nexus's.
const LAYOUTS: [Layout; 2] = [
    Layout {
        guid: [0x4359_3402, 0x4248_D602],
        copy: [0x14F60, 0xCA00],
        ty: (0x18, 2),
        pre_handlers: 0x10BD0,
    },
    Layout {
        guid: [0x429F_1A02, 0x43EE_1C02],
        copy: [0x150E0, 0xC680],
        ty: (0x15, 1),
        pre_handlers: 0x10D50,
    },
];

/// The job whose copy of the record, `into` bytes in, is at `lsa`: its game's layout, and 0 for
/// the narrow phase or 1 for the broad one.
fn job_at(ls: &[u8], lsa: u32, into: u32) -> Option<(&'static Layout, usize)> {
    LAYOUTS.iter().find_map(|l| {
        let k = l.copy.iter().position(|&c| c + into == lsa)?;
        (be32(&ls[0x100..]) == l.guid[k]).then_some((l, k))
    })
}

const WHO: [&str; 2] = ["narrow-phase", "broad-phase"];
/// The record's size, and the size of every fetch the hook takes.
const REC: u32 = 0xA0;
const LS_MASK: u32 = 0x3FFFC;

/// Besides a few fixed records (0x00F3CE00, the one in both owner freezes, is rewritten every
/// frame) the game cycles through rings of them (0x205DF780, +0xA0, ...): ~4100 distinct ones
/// in Great Clock D, each reused about every 2 s, far longer than any lane is held up, so they
/// cannot race. Only a record the broad phase fetches again within 500 ms (a new command), or
/// one the narrow phase fetched already done, gets its line marked and its write-backs
/// checked. Kept at most half full; when new pools fill it, it starts over and the lines it
/// marked go back to the lock-free path. `inc` tells a lane's copy from before a restart from
/// the record's new entry: that one write goes unchecked.
const SLOTS: usize = 16384;
const MAX: usize = SLOTS / 2;

#[derive(Clone, Copy)]
struct Rec {
    ea: u32,
    generation: u32,
    done_gen: u32,
    inc: u32,
    done_by: i32,
    marked: bool,
    last_prod: u64,
}

const FREE: Rec = Rec {
    ea: 0,
    generation: 0,
    done_gen: 0,
    inc: 0,
    done_by: -1,
    marked: false,
    last_prod: 0,
};

struct Table {
    recs: [Rec; SLOTS],
    inc: u32,
}

/// How many records the table holds. Changed under the lock; an atomic so the stall report
/// can read it without the lock.
static TRACKED: AtomicUsize = AtomicUsize::new(0);

/// The table, touched only under the lock-line lock (module docs).
struct Locked(UnsafeCell<Table>);
// SAFETY: every access is inside spu_lockline_lock / unlock (module docs).
unsafe impl Sync for Locked {}

static TABLE: Locked = Locked(UnsafeCell::new(Table {
    recs: [FREE; SLOTS],
    inc: 0,
}));

static RESETS: AtomicI64 = AtomicI64::new(0);
static DROPS: AtomicI64 = AtomicI64::new(0);
static FETCHED_DONE: AtomicI64 = AtomicI64::new(0);
static NARROW_GETS: AtomicI64 = AtomicI64::new(0);

/// A lane's fetch of a protected record: which lane, the record and its generation then.
#[derive(Clone, Copy)]
struct Snap {
    spu: *const c_void,
    ea: u32,
    generation: u32,
    inc: u32,
}

const NO_SNAP: Snap = Snap {
    spu: std::ptr::null(),
    ea: 0,
    generation: 0,
    inc: 0,
};

/// What to log, filled under the lock and printed after it.
#[derive(Clone, Copy)]
enum Log {
    None,
    /// A write-back dropped (or kept) as stale: lane, record, type, generations.
    Stale {
        k: usize,
        ea: u32,
        ty: u32,
        was: u32,
        now: u32,
    },
    /// A narrow-phase fetch of a record already done.
    FetchedDone {
        done_by: i32,
        ea: u32,
        ty: u32,
        earlier: bool,
        slot: u32,
        word: u32,
        injected: bool,
    },
    /// A record newly protected, `us` after its last command.
    Protect {
        ea: u32,
        us: u32,
    },
    /// The table restarted at this record.
    Full {
        ea: u32,
    },
}

thread_local! {
    static SNAPS: Cell<[Snap; 2]> = const { Cell::new([NO_SNAP; 2]) };
    static LOG: Cell<Log> = const { Cell::new(Log::None) };
}

fn env_flag(name: &str, default: bool) -> bool {
    std::env::var(name).map_or(default, |v| {
        v.as_bytes()
            .first()
            .map_or(default, |&c| if default { c != b'0' } else { c == b'1' })
    })
}

fn keep() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| env_flag("APH_COLLREC_KEEP", false))
}

fn clear() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| env_flag("APH_COLLREC_CLEAR", true))
}

fn inject_every() -> i64 {
    static V: OnceLock<i64> = OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("APH_COLLREC_INJECT")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(-1)
    })
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

impl Table {
    fn find(&mut self, ea: u32, add: bool) -> Option<usize> {
        if ea == 0 {
            return None;
        }
        let h = ((ea >> 4).wrapping_mul(0x9E37_79B1) >> 18) as usize;
        for p in 0..SLOTS {
            let i = (h + p) & (SLOTS - 1);
            if self.recs[i].ea == ea {
                return Some(i);
            }
            if self.recs[i].ea != 0 {
                continue;
            }
            if !add {
                return None;
            }
            self.inc = self.inc.wrapping_add(1);
            self.recs[i] = Rec {
                ea,
                inc: self.inc,
                ..FREE
            };
            TRACKED.fetch_add(1, Relaxed);
            return Some(i);
        }
        None
    }

    /// From here on the PPU's stores into the record's +0x10 quad come through the lock. A
    /// line an SPU has reserved stays an ordinary reserved line (every store locked) and
    /// unmarking leaves it so.
    fn mark(&mut self, i: usize) {
        // SAFETY: a runtime call on a guest address; the lock is held.
        unsafe { spu_coh_soft_mark(self.recs[i].ea + 0x10, 16) };
        self.recs[i].marked = true;
    }

    fn reset(&mut self) {
        for r in &self.recs {
            if r.ea != 0 && r.marked {
                // SAFETY: as in `mark`.
                unsafe { spu_coh_soft_unmark(r.ea + 0x10, 16) };
            }
        }
        self.recs.fill(FREE);
        TRACKED.store(0, Relaxed);
        RESETS.fetch_add(1, Relaxed);
    }
}

fn print_log() {
    let l = LOG.replace(Log::None);
    let mut e = std::io::stderr().lock();
    match l {
        Log::None => {}
        Log::Stale {
            k,
            ea,
            ty,
            was,
            now,
        } => {
            let d = DROPS.load(Relaxed);
            if d <= 16 || d & 63 == 0 {
                let what = if keep() {
                    "KEPT (APH_COLLREC_KEEP)"
                } else {
                    "dropped"
                };
                let _ = writeln!(
                    e,
                    "[collrec] stale done-mark {what} (#{d}): a {} lane wrote back record 0x{ea:08X} \
                     (type 0x{ty:04X}) after the PPU had written the next command (gen {was} -> {now})",
                    WHO[k]
                );
            }
        }
        Log::Protect { ea, us } => {
            let _ = writeln!(
                e,
                "[collrec] protecting collision record 0x{ea:08X} (a new command {us} us after the last)"
            );
        }
        Log::Full { ea } => {
            let _ = writeln!(
                e,
                "[collrec] record table full ({MAX} records): restarted (#{}) at record 0x{ea:08X}",
                RESETS.load(Relaxed)
            );
        }
        Log::FetchedDone {
            done_by,
            ea,
            ty,
            earlier,
            slot,
            word,
            injected,
        } => {
            let n = FETCHED_DONE.load(Relaxed);
            if n <= 16 || n & 255 == 0 {
                let who = usize::try_from(done_by).map_or("none seen", |k| WHO[k]);
                let when = if done_by < 0 {
                    "-"
                } else if earlier {
                    "an EARLIER command"
                } else {
                    "this command"
                };
                let test = if injected { " (INJECTED test)" } else { "" };
                let fix = if clear() {
                    "; cleared in the lane's copy"
                } else {
                    "; NOT cleared (APH_COLLREC_CLEAR=0)"
                };
                let _ = writeln!(
                    e,
                    "[collrec] narrow-phase lane fetched record 0x{ea:08X} already marked done (type 0x{ty:04X}, \
                     #{n}); last done-mark: {who}, {when}; pre-handler LS[0x{slot:05X}] = 0x{word:08X}{test}{fix}"
                );
            }
        }
    }
}

/// A narrow-phase lane's copy of a record already done: sets the done bit when `inject`
/// tests the path, and clears it when `clear` (the lane then takes the zero-word path without
/// the call). Returns the type the lane would have read, its pre-handler slot in the local
/// store and the word there.
fn backstop(l: &Layout, copy: &mut [u8], ls: &[u8], inject: bool, clear: bool) -> (u32, u32, u32) {
    if inject {
        copy[l.ty.0] |= 0x80;
    }
    let ty = l.ty(copy);
    let slot = (l.pre_handlers + 4 * ty) & LS_MASK;
    let word = be32(&ls[slot as usize..]);
    if clear {
        copy[l.ty.0] &= 0x7F;
    }
    (ty, slot, word)
}

/// Every 0xA0-byte DMA GET (`g_spu_get_copy_hook_size`). A protected record's fetch, and a
/// narrow-phase fetch of a record already done, is copied here under the lock (returns 1);
/// otherwise the runtime makes its plain copy (returns 0).
///
/// # Safety
/// The runtime's GET hook contract: `ls` is the lane's 256 KB local store, `dst` and `src`
/// hold `size` bytes, and the lock-line lock is not held.
unsafe extern "C" fn acit_collrec_get(
    spu: *mut c_void,
    ls: *const u8,
    lsa: u32,
    ea: u32,
    size: u32,
    dst: *mut u8,
    src: *const u8,
) -> i32 {
    if size != REC {
        return 0;
    }
    if !matches!(LOG.get(), Log::None) {
        print_log();
    }
    // SAFETY: the local store is 256 KB (hook contract).
    let ls = unsafe { std::slice::from_raw_parts(ls, 0x40000) };
    let Some((l, k)) = job_at(ls, lsa, 0) else {
        return 0;
    };
    // SAFETY: the lock guards the table (module docs).
    unsafe { spu_lockline_lock() };
    // SAFETY: inside the lock.
    let t = unsafe { &mut *TABLE.0.get() };
    let i = match t.find(ea, false) {
        Some(i) => i,
        None => {
            if TRACKED.load(Relaxed) >= MAX {
                t.reset();
                LOG.set(Log::Full { ea });
            }
            let Some(i) = t.find(ea, true) else {
                // SAFETY: taken above.
                unsafe { spu_lockline_unlock() };
                return 0;
            };
            i
        }
    };
    if k == 1 {
        // The broad phase: once per command.
        // SAFETY: a plain runtime clock read.
        let now = unsafe { ps3_qpc_us() };
        let r = t.recs[i];
        if !r.marked && r.last_prod != 0 && now.saturating_sub(r.last_prod) < 500_000 {
            t.mark(i);
            static TOLD: AtomicI64 = AtomicI64::new(0);
            if TOLD.fetch_add(1, Relaxed) < 8 {
                LOG.set(Log::Protect {
                    ea,
                    us: now.saturating_sub(r.last_prod) as u32,
                });
            }
        }
        t.recs[i].last_prod = now;
    }
    let every = inject_every();
    let inject = k == 0 && every > 0 && (NARROW_GETS.fetch_add(1, Relaxed) + 1) % every == 0;
    // SAFETY: `src` holds `size` bytes (hook contract); read under the lock.
    let src = unsafe { std::slice::from_raw_parts(src, REC as usize) };
    let done = k == 0 && (src[l.ty.0] & 0x80 != 0 || inject);
    if done && clear() && !t.recs[i].marked {
        // It raced once: check its write-backs from now on.
        t.mark(i);
    }
    let r = t.recs[i];
    if !r.marked && !done {
        // Reused too rarely to race: the plain copy.
        SNAPS.with(|s| {
            let mut v = s.get();
            v[k].spu = std::ptr::null();
            s.set(v);
        });
        // SAFETY: taken above.
        unsafe { spu_lockline_unlock() };
        return 0;
    }
    if r.marked {
        // SAFETY: no lock-free PPU store into the record's soft line inside the copy.
        unsafe { spu_coh_soft_enter_impl(ea, size) };
    }
    // SAFETY: `dst` holds `size` bytes in the lane's local store (hook contract).
    let dst = unsafe { std::slice::from_raw_parts_mut(dst, REC as usize) };
    dst.copy_from_slice(src);
    SNAPS.with(|s| {
        let mut v = s.get();
        v[k] = if r.marked {
            Snap {
                spu: spu.cast_const(),
                ea,
                generation: r.generation,
                inc: r.inc,
            }
        } else {
            NO_SNAP
        };
        s.set(v);
    });
    if done {
        // The lane would call LS[0x10BD0 + 4 * type]: module docs.
        FETCHED_DONE.fetch_add(1, Relaxed);
        let (ty, slot, word) = backstop(l, dst, ls, inject, clear());
        LOG.set(Log::FetchedDone {
            done_by: r.done_by,
            ea,
            ty,
            earlier: r.done_gen != r.generation,
            slot,
            word,
            injected: inject,
        });
    }
    // SAFETY: taken above.
    unsafe { spu_lockline_unlock() };
    if !matches!(LOG.get(), Log::None) {
        print_log();
    }
    1
}

/// A DMA PUT into a reserved line, lock-line lock held: 1 drops the write.
///
/// # Safety
/// The runtime's PUT hook contract: `ls` is the lane's local store and the lock is held.
unsafe extern "C" fn acit_collrec_put(
    spu: *mut c_void,
    ls: *const u8,
    lsa: u32,
    ea: u32,
    size: u32,
) -> i32 {
    if size != 16 {
        return 0;
    }
    // SAFETY: the local store is 256 KB (hook contract).
    let ls = unsafe { std::slice::from_raw_parts(ls, 0x40000) };
    let Some((l, k)) = job_at(ls, lsa, 0x10) else {
        return 0;
    };
    let s = SNAPS.with(|s| s.get()[k]);
    if s.spu != spu.cast_const() || ea != s.ea + 0x10 {
        return 0;
    }
    // SAFETY: the lock is held (hook contract).
    let t = unsafe { &mut *TABLE.0.get() };
    let Some(i) = t.find(s.ea, false) else {
        return 0;
    };
    if t.recs[i].inc != s.inc {
        return 0; // table restarted since this copy: unchecked, as before
    }
    let copy = &ls[lsa as usize - 0x10..lsa as usize + 0x10];
    let r = &mut t.recs[i];
    if r.generation == s.generation || keep() {
        if copy[l.ty.0] & 0x80 != 0 {
            r.done_gen = s.generation;
            r.done_by = k as i32;
        }
        if r.generation == s.generation {
            return 0;
        }
    }
    DROPS.fetch_add(1, Relaxed);
    LOG.set(Log::Stale {
        k,
        ea: s.ea,
        ty: l.ty(copy),
        was: s.generation,
        now: r.generation,
    });
    i32::from(!keep())
}

/// A PPU (or SPU atomic) write into a reserved line, lock-line lock held. The +0x10 quad is
/// 16-aligned, so a store into it names its record by address (the PPU writes it in halfwords
/// and words, none straddling the quad).
extern "C" fn acit_collrec_write(ea: u32) {
    // SAFETY: the lock is held (hook contract).
    let t = unsafe { &mut *TABLE.0.get() };
    if TRACKED.load(Relaxed) == 0 {
        return;
    }
    if let Some(i) = t.find((ea & !15).wrapping_sub(0x10), false) {
        t.recs[i].generation = t.recs[i].generation.wrapping_add(1);
    }
}

/// The stall report ([`crate::boot::stall`]): the counts, since a thread's own log line waits for its next fetch.
#[unsafe(no_mangle)]
pub extern "C" fn acit_collrec_stats() {
    let n = TRACKED.load(Relaxed);
    let _ = writeln!(
        std::io::stderr(),
        "[collrec] {n} records tracked, {} done-marks dropped as stale, {} fetches of a record already done, {} restarts",
        DROPS.load(Relaxed),
        FETCHED_DONE.load(Relaxed),
        RESETS.load(Relaxed)
    );
}

/// Installs the hooks. The boot (boot/start.rs) calls it first thing, before any SPU or PPU thread starts.
#[unsafe(no_mangle)]
pub extern "C" fn acit_collrec_install() {
    // SAFETY: single-threaded start-up; the runtime reads these pointers only once threads run.
    unsafe {
        (&raw mut g_coh_write_hook).write(Some(acit_collrec_write as unsafe extern "C" fn(u32)));
        (&raw mut g_spu_get_copy_hook).write(Some(acit_collrec_get));
        (&raw mut g_spu_get_copy_hook_size).write(REC);
        (&raw mut g_spu_put_skip_hook).write(Some(acit_collrec_put));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy of type 0x8004 ("done", type 4) would make CollNarrow call the word at
    /// LS 0x30BE0 (0x10BD0 + 4 * 0x8004); the backstop leaves the lane plain type 4.
    #[test]
    fn done_bit_cleared_in_the_lanes_copy() {
        let mut ls = vec![0u8; 0x40000];
        ls[0x30BE0..0x30BE4].copy_from_slice(&0xDEAD_BEEFu32.to_be_bytes());
        let mut copy = [0u8; REC as usize];
        copy[0x18] = 0x80;
        copy[0x19] = 0x04;
        assert_eq!(
            backstop(&LAYOUTS[0], &mut copy, &ls, false, true),
            (0x8004, 0x30BE0, 0xDEAD_BEEF)
        );
        assert_eq!((copy[0x18], copy[0x19]), (0x00, 0x04));
    }

    /// `APH_COLLREC_CLEAR=0`: logged, the copy left as fetched (the old behaviour).
    #[test]
    fn copy_kept_when_clearing_is_off() {
        let ls = vec![0u8; 0x40000];
        let mut copy = [0u8; REC as usize];
        copy[0x18] = 0x80;
        assert_eq!(
            backstop(&LAYOUTS[0], &mut copy, &ls, false, false),
            (0x8000, 0x30BD0, 0)
        );
        assert_eq!(copy[0x18], 0x80);
    }

    /// `APH_COLLREC_INJECT`: a plain type-4 copy gets the bit, is reported as 0x8004, and is
    /// cleared again on the way to the lane.
    #[test]
    fn injected_fetch_reports_the_done_type_and_clears_it() {
        let ls = vec![0u8; 0x40000];
        let mut copy = [0u8; REC as usize];
        copy[0x19] = 0x04;
        assert_eq!(backstop(&LAYOUTS[0], &mut copy, &ls, true, true).0, 0x8004);
        assert_eq!(copy[0x18], 0x00);
    }

    /// Into the Nexus's type is a byte: 0x82 is command 2 already done, and its
    /// pre-handler would be the word 0x208 past the table's start.
    #[test]
    fn nexus_done_bit_is_in_the_type_byte() {
        let l = &LAYOUTS[1];
        let mut ls = vec![0u8; 0x40000];
        ls[0x100..0x104].copy_from_slice(&0x429F_1A02u32.to_be_bytes());
        ls[0x10F58..0x10F5C].copy_from_slice(&0x3F80_0000u32.to_be_bytes());
        let mut copy = [0u8; REC as usize];
        copy[0x15] = 0x82;
        assert_eq!(
            backstop(l, &mut copy, &ls, false, true),
            (0x82, 0x10F58, 0x3F80_0000)
        );
        assert_eq!(copy[0x15], 0x02);
        assert_eq!(job_at(&ls, 0x150E0, 0).map(|j| j.1), Some(0));
        assert_eq!(job_at(&ls, 0x150F0, 0x10).map(|j| j.1), Some(0));
        // The other job's place, the other game's, and another job at the same place.
        assert!(job_at(&ls, 0xC680, 0).is_none());
        assert!(job_at(&ls, 0x14F60, 0).is_none());
        ls[0x100] = 0;
        assert!(job_at(&ls, 0x150E0, 0).is_none());
    }

    /// The table finds what it added, and only that. (`reset` calls into the runtime, which
    /// the engine's unit tests don't link.)
    #[test]
    fn table_find() {
        let mut t = Table {
            recs: [FREE; SLOTS],
            inc: 0,
        };
        TRACKED.store(0, Relaxed);
        assert_eq!(t.find(0x205D_F780, false), None);
        let i = t.find(0x205D_F780, true).unwrap();
        assert_eq!(t.find(0x205D_F780, false), Some(i));
        assert_eq!(t.recs[i].inc, 1);
        assert_eq!(t.find(0, true), None);
        assert_eq!(t.find(0x205D_F7A0, false), None);
        assert_eq!(TRACKED.load(Relaxed), 1);
    }
}
