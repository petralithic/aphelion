//! The narrow-phase collision job's command, 0xF830 of job_B8A980: it takes the work items the
//! broad lane publishes, runs the command's contact test on each and hands the result back.
//!
//! The next item is fetched while the current one is tested, so the item, data and list buffers
//! come in pairs that swap after each test.
//!
//! What isn't in Rust isn't called from here: the lifted code takes the command over at that step
//! ([`Left`]) and finishes it. A contact test can branch to where no lifted function starts, and
//! the runtime then drops every host frame and goes on from the guest's own state, so a frame of
//! Rust waiting for one would be lost with its half of the command.

use std::sync::atomic::{Ordering, fence};

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::ls::{Ls, cmd};
use perihelion_runtime::spu::private::mfc::{GETLLAR, PUTLLC};

use super::broad_cmd::{Lane, set_h};
use super::narrow_item;
use super::spu_ops::Regs;

/// The control line's address and copies, the item buffers, the data buffers and the result.
pub(super) const LINE: u32 = 0x14F00;
/// Where the job keeps a pointer to its control words in [`MIRROR`].
pub(super) const CONTROL: u32 = LINE + 8;
const RESULT_EA: u32 = LINE + 4;
const ITEMS: [u32; 2] = [LINE + 0x0C, LINE + 0x10];
const DATA: [u32; 2] = [LINE + 0x14, LINE + 0x18];
pub(super) const RESULT: u32 = LINE + 0x1C;
const LISTS: [u32; 2] = [LINE + 0x24, LINE + 0x28];
/// What a test ends with, by selector; 0 for none.
const ENDS: u32 = LINE + 0x2C;
pub(super) const COMMAND: u32 = 0x14F60;
const SELECTOR: u32 = COMMAND + 0x18;
/// The control line's copy.
pub(super) const MIRROR: u32 = 0x15000;
/// What a test begins with, by selector; 0 for none.
const BEGINS: u32 = 0x10BD0;
/// The one of these that is there: before a sweep's first item.
const REST: u32 = 0xC1E8;
/// Each test: its function, and the two pieces of its overlay with their sizes.
const TESTS: u32 = 0x10C00;
const OVERLAY: u32 = 0x10D00;
const FRAME: u32 = 320;
const TAG: u32 = 3;

/// The control word: someone else has it, and the broad lane is still searching.
const HELD: u32 = 1;
const SEARCHING: u32 = 2;
/// What a finished command clears: the narrow lane is busy, and has a command.
const BUSY: u32 = 0x28;
/// Set in the command's selector when its result is in.
const DONE: u32 = 0x8000;

/// The lifted code's own steps that a command can be left at: the test of an item with the next
/// one taken, the test of the last of several, and what comes after the tests.
const TEST: u32 = 0xFB30;
const LAST_TEST: u32 = 0xFDF4;
const AFTER: u32 = 0xFC90;

/// A contact test met something that is still lifted. It may have changed its scratch space and
/// its result.
#[derive(Debug)]
pub struct Unported;

/// How a command ended here.
#[derive(Debug)]
pub enum Ran {
    /// Whole.
    Done,
    /// Not at all, with nothing done but the command read: the lifted function runs it.
    Not,
    /// Up to a step that is still lifted.
    Partly(Left),
}

/// Where the lifted code takes over, and what its registers hold there.
#[derive(Debug)]
pub struct Left {
    /// The step's address.
    pub at: u32,
    command: u32,
    test: u32,
    moved: [u32; 2],
    result: u32,
    /// The item to test next, if there is one: its shape's data and its object.
    data: u32,
    object: u32,
    /// How many items are taken, how many of them tested, and whether one follows this.
    taken: u32,
    tested: u32,
    more: bool,
}

impl Left {
    /// Sets the command's frame and registers up for the lifted code at [`Self::at`]. `r` has the
    /// registers the command was called with, which that code puts back at its end.
    pub fn enter(&self, ls: &mut Ls, r: &mut Regs) {
        let caller = r[1][0];
        ls.set_q(caller + 16, Q(r[0]));
        for (below, saved) in (1..).zip(80..=96) {
            ls.set_q(caller - 16 * below, Q(r[saved]));
        }
        ls.set_q(caller - FRAME, Q(r[1]));
        r[1] = r[1].map(|x| x.wrapping_sub(FRAME));
        let now = [
            (80, 0xFFFF),
            (82, self.object),
            (83, self.moved[1]),
            (84, self.data),
            (85, self.tested),
            (86, self.taken),
            (87, self.result),
            (88, u32::from(self.more)),
            (89, self.moved[0]),
            (90, self.test),
            (91, self.command),
            (92, 0),
            (93, 64),
            (94, 3),
            (95, 16),
            (96, 0),
        ];
        for (k, x) in now {
            r[k] = [x; 4];
        }
    }
}

/// Whether the test `selector` is in Rust, or most of it.
const fn supported(selector: u16) -> bool {
    matches!(selector, 0 | 3..=5)
}

/// Take the next work item: its address, or None when the broad lane is done and none is left.
fn take(ls: &mut Ls, lane: &mut impl Lane) -> Option<u32> {
    loop {
        lane.dma(ls, MIRROR, ls.w(LINE), 128, 0, GETLLAR);
        lane.atomic_status();
        let at = ls.w(CONTROL);
        let (control, read, written) = (ls.w(at), ls.w(at + 4), ls.w(at + 8));
        if control & HELD == 0 {
            if written > read {
                ls.set_w(at + 4, read.wrapping_add(16));
                fence(Ordering::SeqCst);
                lane.dma(ls, MIRROR, ls.w(LINE), 128, 0, PUTLLC);
                if lane.atomic_status() == 0 {
                    return Some(read);
                }
            } else if control & SEARCHING == 0 {
                return None;
            }
        }
        lane.wait_for_line();
    }
}

/// Fetch what an item points at: 128 bytes of its object, then its shape.
fn fetch(ls: &mut Ls, lane: &mut impl Lane, item: u32, list: u32, to: u32) {
    let [object, shape, size] = [0, 4, 8].map(|at| ls.w(item + at));
    for (at, v) in [
        (0, 128),
        (4, object),
        (8, size.wrapping_add(1043) & !15),
        (12, shape),
    ] {
        ls.set_w(list + at, v);
    }
    lane.dma(ls, to, list, 16, TAG, cmd::GETL);
}

/// Load the overlay of the test at `entry`; what its two pieces are moved by.
fn overlay(ls: &mut Ls, lane: &mut impl Lane, entry: u32) -> [u32; 2] {
    let first = ls.w(entry + 4);
    if first == 0 {
        return [0; 2];
    }
    let size = u32::from(ls.h(entry + 12));
    let second = OVERLAY + size.next_multiple_of(128);
    lane.dma(ls, OVERLAY, first, size, TAG, cmd::GET);
    let more = u32::from(ls.h(entry + 14));
    lane.dma(ls, second, ls.w(entry + 8), more, TAG, cmd::GET);
    lane.wait_all(1 << TAG);
    [OVERLAY, second].map(|at| at.wrapping_add(ls.w(at + 0x10)).wrapping_add(32))
}

/// Run the command the control line names, from its first work item, at `item`.
pub fn run(ls: &mut Ls, lane: &mut impl Lane, r1: u32, item: u32) -> Ran {
    run_up_to(ls, lane, r1, item, u32::MAX)
}

/// [`run`], but leaving the command to the lifted code after `most` contact tests even if the next
/// step is in Rust: for the replay to try every such step.
pub fn run_up_to(ls: &mut Ls, lane: &mut impl Lane, r1: u32, item: u32, most: u32) -> Ran {
    let r1 = r1.wrapping_sub(FRAME);
    let command = ls.w(ls.w(CONTROL) + 12);
    lane.dma(ls, COMMAND, command, 160, TAG, cmd::GET);
    lane.wait_all(1 << TAG);
    let begin = ls.w(BEGINS + 4 * u32::from(ls.h(SELECTOR)));
    if !supported(ls.h(SELECTOR)) || !matches!(begin, 0 | REST) {
        return Ran::Not;
    }
    lane.dma(ls, ls.w(ITEMS[0]), item, 16, TAG, cmd::GET);
    lane.wait_all(1 << TAG);
    fence(Ordering::SeqCst);
    let mut next = take(ls, lane);
    fetch(ls, lane, ls.w(ITEMS[0]), ls.w(LISTS[0]), ls.w(DATA[0]));
    // With no next item the lifted code fetches the first again, and never looks at it.
    lane.dma(ls, ls.w(ITEMS[1]), next.unwrap_or(item), 16, TAG, cmd::GET);

    let result = ls.w(RESULT);
    match ls.h(SELECTOR) {
        4 => ls.set_w(result + 84, 0),
        3 => {
            ls.set_w(result + 84, 0x3F80_0053);
            ls.set_w(result + 88, 0x7149_F2C9);
        }
        _ => ls.set_w(result + 84, 0x3F80_0053),
    }
    ls.set_w(RESULT_EA, ls.w(COMMAND + 0x1C));
    if begin == REST {
        // This can turn the command into another test.
        narrow_item::rest(ls, COMMAND);
    }
    let entry = TESTS + 16 * u32::from(ls.h(SELECTOR));
    let test = ls.w(entry);
    let moved = overlay(ls, lane, entry);

    // How many items are taken, and how many of them tested.
    let mut taken = 1 + u32::from(next.is_some());
    let mut tested = 0;
    let left = |at, more, [taken, tested]: [u32; 2], [data, object]: [u32; 2]| {
        Ran::Partly(Left {
            at,
            command,
            test,
            moved,
            result,
            data,
            object,
            taken,
            tested,
            more,
        })
    };
    loop {
        lane.wait_all(1 << TAG);
        let (data, object) = (ls.w(DATA[0]), ls.w(ls.w(ITEMS[0])));
        // There is another item to test after this one: fetch what it points at meanwhile.
        let more = next.is_some();
        if more {
            next = take(ls, lane);
            taken += u32::from(next.is_some());
            fetch(ls, lane, ls.w(ITEMS[1]), ls.w(LISTS[1]), ls.w(DATA[1]));
            if let Some(next) = next {
                lane.dma(ls, ls.w(ITEMS[0]), next, 16, TAG, cmd::GET);
            }
        }
        let args = [COMMAND, result, data, object, moved[0], moved[1]];
        // The last of several items leaves the buffers as they are, for the next command.
        let last = !more && tested != 0;
        let before: [Q; 8] = std::array::from_fn(|k| ls.q(result + 16 * k as u32));
        if tested == most || narrow_item::run(ls, test, r1, &args).is_err() {
            for (at, q) in (result..).step_by(16).zip(before) {
                ls.set_q(at, q);
            }
            let at = if last { LAST_TEST } else { TEST };
            return left(at, next.is_some(), [taken, tested], [data, object]);
        }
        tested += 1;
        if last {
            break;
        }
        for [a, b] in [ITEMS, DATA, LISTS] {
            let (x, y) = (ls.w(a), ls.w(b));
            ls.set_w(a, y);
            ls.set_w(b, x);
        }
        if !more {
            break;
        }
    }

    let end = ls.w(ENDS + 4 * u32::from(ls.h(SELECTOR)));
    if tested == most || (end != 0 && !narrow_item::finish(ls, end, COMMAND, result)) {
        return left(AFTER, false, [taken, tested], [0; 2]);
    }
    lane.dma(ls, result, ls.w(RESULT_EA), 128, TAG, cmd::PUT);
    lane.wait_all(1 << TAG);
    set_h(ls, SELECTOR, u32::from(ls.h(SELECTOR)) | DONE);
    lane.dma(ls, COMMAND + 16, command + 16, 16, TAG, cmd::PUT);
    lane.wait_all(1 << TAG);
    loop {
        lane.dma(ls, MIRROR, ls.w(LINE), 128, 0, GETLLAR);
        lane.atomic_status();
        let at = ls.w(CONTROL);
        ls.set_w(at, ls.w(at) & !BUSY);
        fence(Ordering::SeqCst);
        lane.dma(ls, MIRROR, ls.w(LINE), 128, 0, PUTLLC);
        if lane.atomic_status() == 0 {
            return Ran::Done;
        }
        lane.wait_for_line();
    }
}
