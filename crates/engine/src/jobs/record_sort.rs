//! Record sort (SPU job GUID 43192002, job_BA8800), the whole job: its main function at local
//! store 0x760.
//!
//! r3 is a table of lists (address and count of 16-byte records), r4 a table of 128 groups and r5
//! a line the lanes share: how many lists are left and which is next. A lane takes a list, sorts
//! it in place by the low 23 bits of each record's first word and, for each group (the top 7 of
//! those bits) with records in this list, writes where they start and how many there are.
//!
//! The sort is two counting passes, 12 bits and then 11. A list too long for a second copy in
//! local store has its order worked out first and its records then swapped into place. Local store
//! ends as the lifted code leaves it, because the group entries' last two words go out with
//! whatever was there.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::fields::{GETLLAR, LockMfc, PUTLLC, half, set_half};
use super::spu_ops::Regs;

const RECORDS: u32 = 0x1000;
/// The second copy's place, and the most records that leave room for it.
const COPY: u32 = 0x1_C350;
const COPIED_MAX: u32 = 6965;
const RECORDS_MAX: u32 = 11144;
/// A long list's order: for each record twice its place, for each place twice its record. The
/// group entries and the DMA list that puts them use the same room.
const PLACES: u32 = 0x2_C880;
const SOURCES: u32 = 0x3_1F90;
/// The counts by digit, and the groups'.
const COUNTS: u32 = 0x3_76A0;
const GROUPS: u32 = 0x3_A6A0;
const LINE: u32 = 0x3_9700;
/// Where the job keeps its three arguments.
const ARGS: u32 = 0x3_9780;
const DMA_MAX: u32 = 16384;
const PUTL: u32 = 0x24;

/// The main function's frame, and the one a list is done in.
const MAIN_FRAME: u32 = 144;
const LIST_FRAME: u32 = 240;

/// The part of local store the job leaves different from the lifted code: its own stack frames,
/// for the stack pointer it was called with. Nothing reads them once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    r1.wrapping_sub(MAIN_FRAME + LIST_FRAME)..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is where the frames fit.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= 0x3_A7A0 + MAIN_FRAME + LIST_FRAME && r1 < 0x3_FFE0
}

/// A digit of a record's key, as a pass sorts by it.
#[derive(Clone, Copy)]
struct Digit {
    shift: u32,
    mask: u32,
}

const LOW: Digit = Digit {
    shift: 0,
    mask: 0xFFF,
};
const HIGH: Digit = Digit {
    shift: 12,
    mask: 0x7FF,
};

impl Digit {
    /// The digit of the record at `a`.
    fn of(self, ls: &Ls, a: u32) -> u32 {
        ls.w(a) >> self.shift & self.mask
    }
}

/// Entry `i` of a table of halfwords that runs backwards in each quadword.
const fn entry(table: u32, i: u32) -> u32 {
    table + ((2 * i) ^ 14)
}

fn clear(ls: &mut Ls, entries: u32) {
    for q in 0..entries / 8 {
        ls.set_q(COUNTS + 16 * q, Q([0; 4]));
    }
}

/// Adds 2 for each record's digit, in the entry after its own.
fn count(ls: &mut Ls, records: u32, n: u32, d: Digit) {
    for i in 0..n {
        let at = entry(COUNTS, d.of(ls, records + 16 * i) + 1);
        let c = half(ls, at);
        set_half(ls, at, c + 2);
    }
}

/// Turns the counts into twice the place where each digit's records start.
fn add_up(ls: &mut Ls, entries: u32) {
    let mut sum = 0;
    for i in 0..entries {
        sum += half(ls, entry(COUNTS, i));
        set_half(ls, entry(COUNTS, i), sum);
    }
}

/// Twice the next place for a digit's record.
fn place(ls: &mut Ls, digit: u32) -> u32 {
    let at = entry(COUNTS, digit);
    let p = half(ls, at);
    set_half(ls, at, p + 2);
    p
}

/// Twice how many records each group has, from the second digit's starts.
fn count_groups(ls: &mut Ls) {
    for g in 0..128 {
        let start = |g: u32| half(ls, entry(COUNTS, 16 * g));
        let n = start(g + 1).wrapping_sub(start(g));
        set_half(ls, entry(GROUPS, g), n);
    }
}

fn move_all(ls: &mut Ls, to: u32, from: u32, n: u32, d: Digit) {
    for i in 0..n {
        let a = from + 16 * i;
        let p = place(ls, d.of(ls, a));
        ls.set_q(to + 8 * p, ls.q(a));
    }
}

/// [`move_all`] in place, for a list with no room for a copy.
fn move_within(ls: &mut Ls, n: u32, d: Digit) {
    let mut places = [0u16; 8];
    for i in 0..n {
        let p = place(ls, d.of(ls, RECORDS + 16 * i));
        // Whole quadwords are stored, the last one with the places before it at its end.
        places[i as usize & 7] = p as u16;
        let two = |k: usize| u32::from(places[k]) << 16 | u32::from(places[k + 1]);
        ls.set_q(PLACES + 2 * i, Q([two(0), two(2), two(4), two(6)]));
        set_half(ls, SOURCES + p, 2 * i);
    }
    for i in 0..n {
        let (to, from) = (half(ls, PLACES + 2 * i), half(ls, SOURCES + 2 * i));
        // The record here goes where the wanted one is.
        set_half(ls, SOURCES + to, from);
        set_half(ls, PLACES + from, to);
        let (a, b) = (RECORDS + 16 * i, RECORDS + 8 * from);
        let (here, wanted) = (ls.q(a), ls.q(b));
        ls.set_q(b, here);
        ls.set_q(a, wanted);
    }
}

/// Reads a list, counting the first digit of each piece while the next comes in.
fn read(ls: &mut Ls, mfc: &mut dyn LockMfc, ea: u32, bytes: u32) {
    let mut at = 0;
    let mut last = 0;
    while at < bytes {
        let size = (bytes - at).min(DMA_MAX);
        mfc.dma(ls, RECORDS + at, ea.wrapping_add(at), size, 2, cmd::GET);
        if at == 0 {
            clear(ls, 4096);
        } else {
            count(ls, RECORDS + at - DMA_MAX, DMA_MAX / 16, LOW);
        }
        mfc.wait_all(1 << 2);
        last = at;
        at += size;
    }
    count(ls, RECORDS + last, (bytes - last) / 16, LOW);
}

/// Sorts the list whose table entry is at `entry_ea` and writes its groups' entries in `table`.
fn list(ls: &mut Ls, mfc: &mut dyn LockMfc, entry_ea: u32, frame: u32, table: u32) {
    let buffer = frame + 0x20;
    mfc.dma(ls, buffer, entry_ea, 16, 1, cmd::GET);
    mfc.wait_all(1 << 1);
    let (ea, n) = (ls.w(buffer), ls.w(buffer + 4).min(RECORDS_MAX));
    if n == 0 {
        // The SPU code would count down from 2^32 here. The game has no empty lists.
        return;
    }
    read(ls, mfc, ea, 16 * n);
    add_up(ls, 4096);
    let copied = n <= COPIED_MAX;
    if copied {
        move_all(ls, COPY, RECORDS, n, LOW);
    } else {
        move_within(ls, n, LOW);
    }
    clear(ls, 2064);
    count(ls, RECORDS, n, HIGH);
    add_up(ls, 2056);
    count_groups(ls);
    if copied {
        move_all(ls, RECORDS, COPY, n, HIGH);
    } else {
        move_within(ls, n, HIGH);
    }
    for at in (0..16 * n).step_by(DMA_MAX as usize) {
        let size = (16 * n - at).min(DMA_MAX);
        mfc.dma(ls, RECORDS + at, ea.wrapping_add(at), size, 3, cmd::PUT);
    }

    let (mut start, mut used) = (0, 0);
    for g in 0..128 {
        let records = half(ls, entry(GROUPS, g)) >> 1;
        if records != 0 {
            ls.set_w(PLACES + 8 * used, 16);
            ls.set_w(PLACES + 8 * used + 4, table.wrapping_add(16 * g));
            ls.set_w(SOURCES + 16 * used, ea.wrapping_add(16 * start));
            ls.set_w(SOURCES + 16 * used + 4, records);
            start += records;
            used += 1;
        }
    }
    mfc.dma(ls, SOURCES, PLACES, 8 * used, 4, PUTL);
    mfc.wait_all(1 << 4);
}

/// The job as its main function is called: with registers, which it keeps in local store.
pub fn run(ls: &mut Ls, r: &mut Regs, mfc: &mut dyn LockMfc) {
    for (i, a) in r[3..6].iter().enumerate() {
        ls.set_q(ARGS + 16 * i as u32, Q(*a));
    }
    work(ls, mfc, r[1][0], [r[3][0], r[4][0], r[5][0]]);
    r[3] = [2; 4];
}

/// The job: sorts lists of the table at `lists` into the groups at `groups` until the lanes' shared
/// `line` has none left. It needs nothing in local store, and works below `sp`.
pub fn work(ls: &mut Ls, mfc: &mut dyn LockMfc, sp: u32, [lists, groups, line]: [u32; 3]) {
    loop {
        mfc.dma(ls, LINE, line, 128, 0, GETLLAR);
        if mfc.atomic_stat() == 0 {
            continue;
        }
        let (left, next) = (ls.w(LINE), ls.w(LINE + 4));
        if left == 0 {
            break;
        }
        ls.set_w(LINE, left - 1);
        ls.set_w(LINE + 4, next.wrapping_add(1));
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        mfc.dma(ls, LINE, line, 128, 0, PUTLLC);
        if mfc.atomic_stat() != 0 {
            // Another lane took one first.
            for _ in 0..256 {
                std::hint::spin_loop();
            }
            continue;
        }
        let at = lists.wrapping_add(next << 4);
        list(ls, mfc, at, sp - MAIN_FRAME - LIST_FRAME, groups);
    }
    mfc.wait_all(0x1E);
}
