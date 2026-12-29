//! The broad-phase collision job (job_B9B580), one command: the function at 0x1128 with the two
//! queries it runs (0x1BF8, the static one, and 0x1908, the moving objects), whole.
//!
//! It takes the command from main memory, hands it to the narrow lane through the control line
//! Q, looks for what the command touches, tells the narrow lane of each batch of work items as it
//! is there, and puts the list of what was found where the command wants it. docs/spu-jobs.md has
//! the command's fields and Q's.
//!
//! A command that takes over an earlier one's list (type 0xFFFF, 0xDA0) still runs lifted.

use std::sync::atomic::{Ordering, fence};

use perihelion_runtime::spu::{
    Q,
    ls::{Ls, Mfc, cmd},
};

use perihelion_runtime::spu::private::mfc::{GETLLAR, PUTLLC};

use perihelion_runtime::spu::float::Fpu;

use super::contact_here::{Guest, Here, Work};
use super::{broad_dyn, broad_query, broad_static};

/// An SPU lane as this job uses it: its transfers and the two channels its lock-line commands
/// need.
pub trait Lane: Mfc {
    /// The status of the last lock-line command.
    fn atomic_status(&mut self) -> u32;
    /// Waits until a reserved line changes, and takes note of it.
    fn wait_for_line(&mut self);
}

const QUERY: u32 = 0xC800;
/// The allocator's cursor and end in the query block: each command gives its scratch back.
const SCRATCH: u32 = QUERY + 0x78;
/// L, the broad lane's local store as the narrow lane sees it.
const WINDOW: u32 = 0xC794;
pub(super) const COMMAND: u32 = 0xCA00;
const RESULTS: u32 = 0xCB00;
const ADDRESSES: u32 = 0xCB80;
/// The job's copy of Q, Q's address, and where the copy's two control words are.
const LINE: u32 = 0xDE00;
pub const LINE_EA: u32 = 0xDE80;
const BROAD_WORD: u32 = 0xDE90;
const NARROW_WORD: u32 = 0xDEA0;
/// The two banks candidate lists are allocated from.
const BANKS: u32 = 0xDEF0;
const MET: u32 = 0x32480;
/// The static query's box test for each type of command.
const BOX_TESTS: u32 = 0xC110;

/// The work items the narrow lane reads.
const ITEMS: u32 = 0x7700;
/// Where the static query puts them while the narrow lane still reads the last command's: in
/// the job's heap, which nothing else uses (see [`super::bp_pipe`]).
const STAGE: u32 = 0x36000;
/// The most the static query writes from its item pointer.
const SPAN: u32 = 0x4900;
/// What the stack below this function's frame must have above the staging area.
const STACK_ROOM: u32 = 0x2000;

/// PUT with a fence: after what the tag already has in flight.
const PUTF: u32 = 0x22;
/// The narrow lane's word in Q: a command is there for it, and it is still at work on one.
const NARROW_BUSY: u32 = 0x20;

/// The broad lane's word in Q: the fixed command waits.
const FIXED_WAITS: u32 = 0x02;
/// The two rings' read and write indices in the job's copy of Q.
const RING_A: u32 = LINE + 0x40;
const RING_B: u32 = LINE + 0x48;

/// How the job took the command: 1 for the fixed one, else from a ring.
const FIXED: u32 = 1;

/// This function's stack frame, and 0x1BF8's.
const FRAME: u32 = 224;
const STATIC_FRAME: u32 = 48;

/// Changes the lane's copy of Q with `change` and writes it back, until no other lane was
/// faster; false from `change` means it has to wait for the line to change first.
fn update(ls: &mut Ls, lane: &mut impl Lane, mut change: impl FnMut(&mut Ls) -> bool) {
    let q = ls.w(LINE_EA);
    loop {
        lane.dma(ls, LINE, q, 128, 0, GETLLAR);
        let _ = lane.atomic_status();
        if change(ls) {
            fence(Ordering::SeqCst);
            lane.dma(ls, LINE, q, 128, 0, PUTLLC);
            if lane.atomic_status() == 0 {
                return;
            }
        }
        lane.wait_for_line();
    }
}

pub(super) fn set_h(ls: &mut Ls, a: u32, h: u32) {
    let shift = if a & 2 == 0 { 16 } else { 0 };
    let w = ls.w(a & !3) & !(0xFFFF << shift);
    ls.set_w(a & !3, w | (h & 0xFFFF) << shift);
}

/// Clears `bits` of the control word that `pointer` leads to.
fn clear(ls: &mut Ls, lane: &mut impl Lane, pointer: u32, bits: u32) {
    update(ls, lane, |ls| {
        let at = ls.w(pointer);
        let w = ls.w(at) & !bits;
        ls.set_w(at, w);
        true
    });
}

/// The command on its way to the narrow lane.
struct HandOver {
    flags: u32,
    /// L + 0x7700: where the narrow lane finds the work items.
    base: u32,
    command: u32,
}

impl HandOver {
    /// 0x12C8: gives the narrow lane the command once it is done with the last one, with the
    /// first `ready` work items (`staged` ones first go where it reads them).
    fn run(&self, ls: &mut Ls, lane: &mut impl Lane, staged: u32, ready: u32) {
        let q = ls.w(LINE_EA);
        loop {
            lane.dma(ls, LINE, q, 128, 0, GETLLAR);
            if lane.atomic_status() == 0 {
                // As the job has it: asked again. The runtime always answers otherwise.
                continue;
            }
            let at = ls.w(NARROW_WORD);
            let word = ls.w(at);
            if word & NARROW_BUSY == 0 {
                for i in 0..staged {
                    let item = ls.q(STAGE + 16 * i);
                    ls.set_q(ITEMS + 16 * i, item);
                }
                ls.set_w(at, word | self.flags);
                ls.set_w(at + 4, self.base);
                ls.set_w(at + 8, self.base.wrapping_add(16 * ready));
                ls.set_w(at + 12, self.command);
                fence(Ordering::SeqCst);
                lane.dma(ls, LINE, q, 128, 0, PUTLLC);
                if lane.atomic_status() == 0 {
                    return;
                }
            }
            lane.wait_for_line();
        }
    }
}

/// Tells the narrow lane it has the first `n` work items.
fn publish(ls: &mut Ls, lane: &mut impl Lane, base: u32, n: u32) {
    update(ls, lane, |ls| {
        let at = ls.w(NARROW_WORD) + 8;
        ls.set_w(at, base.wrapping_add(16 * n));
        true
    });
}

/// Waits until the narrow lane is done with an earlier command, and its work items.
fn idle(ls: &mut Ls, lane: &mut impl Lane) {
    let q = ls.w(LINE_EA);
    loop {
        lane.dma(ls, LINE, q, 128, 0, GETLLAR);
        let _ = lane.atomic_status();
        if ls.w(ls.w(NARROW_WORD)) & NARROW_BUSY == 0 {
            return;
        }
        lane.wait_for_line();
    }
}

/// Whether the narrow lane has something to do beside this command: it still works on an earlier
/// one, or more commands wait in Q. Then this lane can search while that one tests.
pub fn crowded(ls: &mut Ls, lane: &mut impl Lane) -> bool {
    let q = ls.w(LINE_EA);
    lane.dma(ls, LINE, q, 128, 0, GETLLAR);
    let _ = lane.atomic_status();
    more(ls)
}

/// [`crowded`], from the job's copy of Q.
fn more(ls: &Ls) -> bool {
    let waits = |ring: u32, mask: u32| (ls.w(ring) ^ ls.w(ring + 4)) & mask != 0;
    ls.w(ls.w(NARROW_WORD)) & NARROW_BUSY != 0
        || ls.w(ls.w(BROAD_WORD)) & FIXED_WAITS != 0
        || waits(RING_A, 0x7FF)
        || waits(RING_B, 0x3FF)
}

/// The stack this function can run with.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= STAGE + SPAN + STACK_ROOM
}

/// 0x4B80 as 0x1BF8 calls it: lists what the command touches of the level and puts its work items
/// at `items`; returns how many.
fn still(ls: &mut Ls, lane: &mut impl Lane, r1: u32, items: u32, f: Fpu) -> u32 {
    let kind = u32::from(ls.h(COMMAND + 12));
    let mut r = [[0; 4]; 128];
    r[1] = [r1 - FRAME - STATIC_FRAME; 4];
    r[3] = [ADDRESSES; 4];
    r[4] = [items; 4];
    r[5] = [QUERY; 4];
    r[6] = [1024; 4];
    r[7] = [ls.w(BOX_TESTS + 4 * kind); 4];
    r[8] = ls.q(COMMAND + 0x30).0;
    broad_static::query(ls, &mut r, lane, f);
    ls.set_q(RESULTS, Q(r[3]));
    r[3][0]
}

/// Who runs a command's contact tests.
pub enum Contacts<'a, G> {
    /// The narrow lane, which gets the command before the search.
    Lane,
    /// The narrow lane, which gets it after the static search: that starts while the narrow lane
    /// still works on the last command.
    LaneAfter,
    /// This one, after its search. The narrow lane only gets what that can't run.
    Here(&'a mut Here<G>),
}

/// Runs the command at `ea`, which the job took as `mode` says ([`FIXED`] or a ring); `r1` is the
/// stack pointer it was called with ([`supported`]).///
/// False for a command this doesn't know, before it has changed anything but the job's copy of
/// it: the lifted function runs it.
#[must_use]
pub fn run(
    ls: &mut Ls,
    lane: &mut impl Lane,
    r1: u32,
    ea: u32,
    mode: u32,
    contacts: Contacts<impl Guest>,
    f: Fpu,
) -> bool {
    let scratch = [ls.w(SCRATCH), ls.w(SCRATCH + 4)];
    lane.dma(ls, COMMAND, ea, 160, 1, cmd::GET);
    lane.wait_all(1 << 1);
    let kind = u32::from(ls.h(COMMAND + 12));
    if kind > 3 || !broad_static::supported(r1, ls.w(BOX_TESTS + 4 * kind)) {
        return false;
    }
    let wants_items = ls.w(COMMAND + 0x1C) != 0;
    let options = ls.w(COMMAND + 0x20) >> 24;

    lane.dma(ls, MET, ls.w(COMMAND + 0x24), 128, 5, cmd::GET);
    let mut hand_over = HandOver {
        flags: match (ls.h(COMMAND + 0x18), mode) {
            (0xFFFF, _) => 0,
            (_, FIXED) => 0x22,
            _ => 0x2A,
        },
        base: ls.w(WINDOW).wrapping_add(ITEMS),
        command: ea,
    };
    let (mut waiting, here) = match contacts {
        Contacts::Lane => (false, None),
        Contacts::LaneAfter => (true, None),
        Contacts::Here(here) => (false, Some(here)),
    };
    let one = here.is_some();
    // How many items the contact tests are to have.
    let mut told = 0;
    if one {
        idle(ls, lane);
    } else if !waiting {
        hand_over.run(ls, lane, 0, 0);
    }

    ls.set_q(RESULTS, Q([0; 4]));
    let ready = match kind {
        0 => broad_query::line(ls, QUERY, COMMAND),
        1 => broad_query::sphere(ls, QUERY, COMMAND),
        2 => broad_query::capsule(ls, QUERY, COMMAND),
        _ => broad_query::turned_box(ls, QUERY, COMMAND),
    };
    if ready {
        if ls.w(COMMAND + 0x30) & 0x1_0000 == 0 {
            let items = if waiting { STAGE } else { ITEMS };
            let n = still(ls, lane, r1, items, f);
            told = if wants_items { n } else { 0 };
            if std::mem::take(&mut waiting) {
                hand_over.run(ls, lane, n, told);
            } else if wants_items && !one {
                publish(ls, lane, hand_over.base, n);
            }
        }
        lane.wait_all(1 << 5);
        if std::mem::take(&mut waiting) {
            hand_over.run(ls, lane, 0, 0);
        }
        // The type is one it knows.
        if broad_dyn::query(ls).is_some_and(|found| found.items) {
            told = ls.w(RESULTS);
            if !one {
                publish(ls, lane, hand_over.base, told);
            }
        }
    }
    if waiting {
        hand_over.run(ls, lane, 0, 0);
    }
    if !one {
        // No more items to come.
        clear(ls, lane, NARROW_WORD, 0x02);
    }

    let n = ls.w(RESULTS);
    let kept = n.min(u32::from(ls.h(COMMAND + 8)));
    let bytes = (4 * kept + 15) & !15;
    if options & 1 != 0 {
        // The list's place comes from the bank the command names.
        let bank = BANKS + 4 * (ls.w(COMMAND + 0x20) >> 16 & 0xFF);
        let to = ls.w(bank);
        ls.set_w(bank, to.wrapping_add(bytes));
        ls.set_w(COMMAND + 4, to);
        set_h(ls, COMMAND + 8, bytes / 4);
    }
    if options & 2 != 0 {
        lane.dma(ls, ADDRESSES, ls.w(COMMAND + 4), bytes, 1, cmd::PUT);
    }
    set_h(ls, COMMAND + 10, n);
    set_h(ls, COMMAND + 12, kind | 0x100);
    set_h(ls, COMMAND + 14, kept);
    fence(Ordering::SeqCst);
    lane.dma(ls, COMMAND, ea, 16, 1, PUTF);
    if n == 0 {
        // Nothing for the narrow lane to do: the command is done here.
        let done = u32::from(ls.h(COMMAND + 0x18)) | 0x8000;
        set_h(ls, COMMAND + 0x18, done);
        fence(Ordering::SeqCst);
        lane.dma(ls, COMMAND + 0x10, ea.wrapping_add(16), 16, 1, PUTF);
        if !one {
            let bits = if mode == FIXED { 0x20 } else { 0x28 };
            clear(ls, lane, NARROW_WORD, bits);
        }
    }
    lane.wait_all(1 << 1);
    if let Some(here) = here
        && n != 0
        && hand_over.flags != 0
    {
        let work = Work {
            command: ea,
            window: ls.w(WINDOW),
            items: hand_over.base,
            count: told,
        };
        if told == 0 || !here.run(ls, lane, work) {
            // Whole, so with no more items to come.
            hand_over.flags &= !0x02;
            hand_over.run(ls, lane, 0, told);
        }
    }
    let bits = if mode == FIXED { 0x04 } else { 0x44 };
    clear(ls, lane, BROAD_WORD, bits);
    ls.set_w(SCRATCH, scratch[0]);
    ls.set_w(SCRATCH + 4, scratch[1]);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use perihelion_runtime::spu::ls::LS_SIZE;

    #[test]
    fn a_command_is_alone_with_empty_rings_and_an_idle_narrow_lane() {
        let mut store = vec![0u8; LS_SIZE];
        // SAFETY: a whole store, this test's alone.
        let mut ls = unsafe { Ls::from_ptr(store.as_mut_ptr().cast()) };
        ls.set_w(NARROW_WORD, LINE);
        ls.set_w(BROAD_WORD, LINE + 0x30);
        // The broad lane's own busy bits, and indices that are equal but not zero.
        ls.set_w(LINE + 0x30, 0x44);
        for at in [RING_A, RING_A + 4, RING_B, RING_B + 4] {
            ls.set_w(at, 0x123);
        }
        assert!(!more(&ls));
        for (at, busy, idle) in [
            (LINE, 0x20, 0),
            (LINE + 0x30, 0x46, 0x44),
            (RING_A + 4, 0x124, 0x123),
            (RING_B + 4, 0x124, 0x123),
        ] {
            ls.set_w(at, busy);
            assert!(more(&ls), "{at:X}");
            ls.set_w(at, idle);
            assert!(!more(&ls), "{at:X}");
        }
    }
}
