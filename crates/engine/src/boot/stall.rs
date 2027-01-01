//! The stall watch: no guest flip request for 5 s once the game is up (300 flips) logs where
//! the game is stuck, from the player's own log. At most 3 dumps a run, one per stall
//! (re-armed by the next flip). `APH_STALL_DUMP=0` turns it off.
//!
//! A dump has every guest thread's stack (the runtime's), the 128-byte guest lines
//! `APH_STALL_PEEK=<hex>[,<hex>...]` names, the state of the game's SPU job queues and the
//! collision record's dropped write-backs. The job queue part is for the open "job posted, never
//! taken" freeze (v40 level 14, v91 Vorselon: the main thread in job_wait, 1.00 func_00696614,
//! every lane idle): which queue the wait is on and what each side thinks it holds.
//!
//! - igPm block `B = [[igpm] - 0x8000]`: per queue q (0-4) the done count `B+0x9480+0x80q`, the
//!   posted count `B+0x9700+0x80q` (job_submit, 1.00 func_00695E84), the kick-line pointer
//!   `B+0x9994+4q` and `B+0x99A8+4q`.
//! - A job handle (job_wait): bits 0-9 the target count, 10-12 the queue, 13 the other path, 14+
//!   the frame. moby_prerender waits on `[[moby] - 0x7FD8] + 0x3B0`.
//! - The job manager's lines (the v40 freeze's record and queue).
//!
//! In main.cpp these reads were bounded by `ppu_vm_size`, which is 0 once the whole 4 GB guest
//! space is mapped, so the queue part never printed anything; here they are bounded by the
//! guest space itself.

use super::sys::{self, elog};
#[cfg(feature = "game-acit")]
use crate::hero_health::Guest;
use std::fmt::Write;

/// One version's addresses (from versions/BCUS98124-1.20-host-bindings.tsv for 1.20).
// TODO(guest-addr): keep only the USA 1.00 set and resolve it once through crates/guest-addr
// (versions/<TITLE>/retarget.toml) when that crate is on main; V120 and the
// layout match below then go.
#[cfg(feature = "game-acit")]
struct Addrs {
    igpm: u32,
    moby: u32,
    jobmgr: [u32; 3],
}

#[cfg(feature = "game-acit")]
const V100: Addrs = Addrs {
    igpm: 0x00D2_FAA4,
    moby: 0x00D2_F988,
    jobmgr: [0x00F3_CE00, 0x00F3_CE80, 0x00F3_CF00],
};
#[cfg(feature = "game-acit")]
const V120: Addrs = Addrs {
    igpm: 0x00D2_F884,
    moby: 0x00D2_F770,
    jobmgr: [0x00F3_D000, 0x00F3_D080, 0x00F3_D100],
};

/// The guest address space, read-only, with reads below 64 KB or past 4 GB answering 0.
pub struct Mem(pub *const u8);

impl Mem {
    fn ok(&self, ea: u32, len: u32) -> bool {
        !self.0.is_null() && ea >= 0x10000 && u64::from(ea) + u64::from(len) <= 1 << 32
    }

    fn byte(&self, ea: u32) -> u8 {
        if !self.ok(ea, 1) {
            return 0;
        }
        // SAFETY: the whole 4 GB guest space is mapped readable from the base; game threads may
        // be writing, so the read is volatile.
        unsafe { self.0.wrapping_add(ea as usize).read_volatile() }
    }
}

#[cfg(feature = "game-acit")]
impl Guest for Mem {
    fn r32(&self, ea: u32) -> u32 {
        if !self.ok(ea, 4) {
            return 0;
        }
        u32::from_be_bytes([0, 1, 2, 3].map(|k| self.byte(ea + k)))
    }
}

#[cfg(feature = "game-acit")]
fn line(out: &mut String, what: &str, m: &Mem, ea: u32) {
    let ea = ea & !127;
    if !m.ok(ea, 128) {
        return;
    }
    let _ = write!(out, "[stall-jobs] {what} {ea:08X}:");
    for o in (0..128).step_by(4) {
        let _ = write!(out, " {:08X}", m.r32(ea + o));
    }
    out.push('\n');
}

/// The job queues' state as text (empty for an unknown game or before it is in memory).
#[cfg(feature = "game-acit")]
pub fn jobs_dump(m: &Mem) -> String {
    let mut out = String::new();
    let a = match guest_addr::Version::detect(|ea| m.r32(ea)) {
        Some(guest_addr::Version::Usa100) => V100,
        Some(guest_addr::Version::Usa120) => V120,
        Some(v @ guest_addr::Version::Eu100) => Addrs {
            igpm: v.addr(V100.igpm),
            moby: v.addr(V100.moby),
            jobmgr: V100.jobmgr.map(|ea| v.addr(ea)),
        },
        None => return out,
    };
    let b = m.r32(m.r32(a.igpm).wrapping_sub(0x8000));
    if b != 0 {
        let _ = writeln!(
            out,
            "[stall-jobs] igPm block 0x{b:08X}, frame word {:08X}",
            m.r32(b.wrapping_add(4))
        );
        for q in 0..5 {
            let _ = writeln!(
                out,
                "[stall-jobs]   queue {q}: done {:08X} posted {:08X}  99A8 {:08X}  kick line 0x{:08X}",
                m.r32(b.wrapping_add(0x9480 + 0x80 * q)),
                m.r32(b.wrapping_add(0x9700 + 0x80 * q)),
                m.r32(b.wrapping_add(0x99A8 + 4 * q)),
                m.r32(b.wrapping_add(0x9994 + 4 * q))
            );
        }
        for q in 0..5 {
            let k = m.r32(b.wrapping_add(0x9994 + 4 * q));
            if k != 0 {
                line(&mut out, "kick", m, k);
            }
        }
    }
    let mo = m.r32(m.r32(a.moby).wrapping_sub(0x7FD8));
    if mo != 0 {
        // A doubleword, zeroed by job_wait once the job is done: non-zero = still waited on.
        let (hi, h) = (m.r32(mo.wrapping_add(0x3B0)), m.r32(mo.wrapping_add(0x3B4)));
        let _ = writeln!(
            out,
            "[stall-jobs] moby_prerender handle {hi:08X}{h:08X}: queue {} target {}{} frame {}",
            (h >> 10) & 7,
            h & 0x3FF,
            if h & 0x2000 != 0 { " (other path)" } else { "" },
            h >> 14
        );
    }
    for j in a.jobmgr {
        line(&mut out, "jobmgr", m, j);
    }
    out
}

/// `APH_STALL_PEEK`: each listed address's 128-byte line, 16 bytes a row.
fn peek_dump(m: &Mem, list: &str) -> String {
    let mut out = String::new();
    for item in list.split(',') {
        // strtoul(.., 16): blanks, an optional 0x, then hex digits.
        let t = item.trim_start();
        let t = t
            .strip_prefix("0x")
            .or_else(|| t.strip_prefix("0X"))
            .unwrap_or(t);
        let digits: String = t.chars().take_while(char::is_ascii_hexdigit).collect();
        let Ok(ea) = u32::from_str_radix(&digits, 16) else {
            break;
        };
        let ea = ea & !127;
        for o in (0..128).step_by(16) {
            let _ = write!(out, "[stall-peek] {:08X}:", ea + o);
            for g in 0..4 {
                out.push(' ');
                for k in 0..4 {
                    let _ = write!(out, "{:02X}", m.byte(ea + o + 4 * g + k));
                }
            }
            out.push('\n');
        }
        if digits.len() != t.len() {
            break;
        }
    }
    out
}

/// The watch's state, owned by the frame clock.
pub struct Watch {
    on: bool,
    checked_ms: u64,
    last: u32,
    since_ms: Option<u64>,
    dumps: u32,
}

impl Watch {
    pub fn from_env() -> Self {
        Self {
            on: std::env::var("APH_STALL_DUMP").map_or(true, |v| !v.starts_with('0')),
            checked_ms: 0,
            last: 0,
            since_ms: None,
            dumps: 0,
        }
    }

    /// Once a pass, at `now_ms`, with `flips` guest flip requests so far: dumps at a stall.
    pub fn pass(&mut self, now_ms: u64, flips: u32) {
        if self.stalled(now_ms, flips) {
            dump(flips);
        }
    }

    /// Instead of [`Self::pass`] while the world is held (the menu): no flip is due, so the time
    /// without one starts over.
    pub fn hold(&mut self, now_ms: u64) {
        if let Some(s) = &mut self.since_ms {
            *s = now_ms;
        }
    }

    /// Whether a stall is to be dumped now: no flip for 5 s after the game had flipped 300
    /// times, checked once a second, once per stall and three times at most.
    fn stalled(&mut self, now_ms: u64, flips: u32) -> bool {
        if !self.on || now_ms - self.checked_ms < 1000 {
            return false;
        }
        self.checked_ms = now_ms;
        if flips != self.last {
            self.last = flips;
            self.since_ms = Some(now_ms);
        } else if flips >= 300
            && self.since_ms.is_some_and(|s| now_ms - s >= 5000)
            && self.dumps < 3
        {
            self.dumps += 1;
            self.since_ms = None; // once per stall: re-armed by the next flip
            return true;
        }
        false
    }
}

fn dump(flips: u32) {
    elog!("[stall] no guest flip for 5 s at flip {flips}: guest thread stacks follow");
    // SAFETY: the runtime walks its own thread table; the main context is the lift's.
    unsafe {
        sys::ppu_threads_dump_stacks(super::game::main_context().cast());
    }
    let m = Mem(super::guest_vm::base());
    if let Ok(list) = std::env::var("APH_STALL_PEEK") {
        sys::err(&peek_dump(&m, &list));
    }
    super::game::stalled(&m);
    // SAFETY: a log call with no arguments.
    unsafe { sys::aph_ring_dump() };
    sys::flush_all();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A guest space of 4 GB backed only where written: a sparse map behind [`Mem`]'s base.
    fn mem(words: &[(u32, u32)]) -> (Vec<u8>, u32) {
        // A small buffer standing for guest addresses [base, base + len).
        let base = 0x00A0_0000u32;
        let mut v = vec![0u8; 0x0060_0000];
        for &(ea, w) in words {
            let o = (ea - base) as usize;
            v[o..o + 4].copy_from_slice(&w.to_be_bytes());
        }
        (v, base)
    }

    #[test]
    fn peek_rows_match_the_old_format() {
        let (v, base) = mem(&[(0x00C0_1000, 0x0102_0304)]);
        // Shift the base so guest address `base` is v[0].
        let m = Mem(v.as_ptr().wrapping_sub(base as usize));
        let out = peek_dump(&m, "C01004,zz");
        let first = out.lines().next().unwrap();
        assert_eq!(
            first,
            "[stall-peek] 00C01000: 01020304 00000000 00000000 00000000"
        );
        assert_eq!(out.lines().count(), 8);
    }

    #[cfg(all(feature = "game-acit", unix, target_pointer_width = "64"))]
    #[test]
    fn guest_words_near_4gb_do_not_overflow() {
        // USA 1.00 by its signature ("hero_get_health"), an igPm block pointer of 0xFFFFFFF0
        // and a moby pointer of 0xFFFFFC80: the offsets wrap instead of panicking.
        let sig = [0x6865_726F, 0x5F67_6574, 0x5F68_6561, 0x6C74_6800];
        let mut words: Vec<(u32, u32)> = (0..4)
            .map(|k| (0x00AB_6960 + 4 * k, sig[k as usize]))
            .collect();
        words.extend([
            (V100.igpm, 0x00C0_8000),
            (0x00C0_0000, 0xFFFF_FFF0),
            (V100.moby, 0x00C1_7FD8),
            (0x00C1_0000, 0xFFFF_FC80),
        ]);
        // A real 4 GB space, lazily backed, as the game has.
        // SAFETY: an anonymous private mapping, written below only inside it and unmapped after.
        let space = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                1 << 32,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        assert_ne!(space, libc::MAP_FAILED);
        let p = space.cast::<u8>();
        for (ea, w) in words {
            // SAFETY: inside the mapping.
            unsafe {
                std::ptr::copy_nonoverlapping(w.to_be_bytes().as_ptr(), p.add(ea as usize), 4)
            };
        }
        let out = jobs_dump(&Mem(p));
        // SAFETY: the mapping made above.
        unsafe { libc::munmap(space, 1 << 32) };
        assert!(out.contains("igPm block 0xFFFFFFF0"), "{out}");
        assert!(out.contains("moby_prerender"), "{out}");
    }

    #[cfg(feature = "game-acit")]
    #[test]
    fn unknown_game_dumps_nothing() {
        let (v, base) = mem(&[]);
        let m = Mem(v.as_ptr().wrapping_sub(base as usize));
        assert!(jobs_dump(&m).is_empty());
    }

    #[test]
    fn watch_dumps_once_per_stall() {
        let mut w = Watch {
            on: true,
            checked_ms: 0,
            last: 0,
            since_ms: None,
            dumps: 0,
        };
        w.hold(500);
        assert_eq!(w.since_ms, None, "nothing to time yet");
        assert!(!w.stalled(1000, 400));
        assert_eq!(w.since_ms, Some(1000));
        assert!(!w.stalled(1500, 400)); // under a second since the last check
        assert_eq!(w.checked_ms, 1000);
        assert!(!w.stalled(5000, 400)); // 4 s without a flip
        assert!(w.stalled(6000, 400));
        assert!(!w.stalled(12000, 400)); // once per stall
        assert!(!w.stalled(13000, 401)); // a flip re-arms it
        assert!(w.stalled(18000, 401));
        assert!(!w.stalled(19000, 402));
        w.hold(28000); // a long look at the menu is no stall
        assert!(!w.stalled(28500, 402) && w.stalled(33000, 402));
        assert!(!w.stalled(34000, 299) && !w.stalled(40000, 299)); // not before 300 flips
        assert_eq!(w.dumps, 3);
        w.dumps = 3;
        assert!(!w.stalled(41000, 500) && !w.stalled(47000, 500)); // three dumps at most
    }
}
