//! Effects that need a program of their own (SPU job GUID 431AFA02, job_BA9700), the whole job: its
//! main function at local store 0x1E8.
//!
//! The job goes through a list of up to 32 calls, in the order of their keys. A call names a
//! program, which is loaded at 0x10680 and run on the call's things. A program and its data stay
//! for the calls after that name the same one.
//!
//! r3 is how many calls there are and r5 where they are, r4 a line that counts the jobs still
//! going, r6 the job's flags, r9 512 bytes and r10 a program they all may use.
//!
//! A call is 64 bytes, by offset: 00 the program's things, 04 the program, 08 a quarter of its size
//! (h), 0E how many things (h), 10 its data, 1C a second list, of halves, 24 flags (h), 26 the
//! length the first list has at least (h), 28 not 0 if it needn't wait for the lists, 2C the data's
//! size, 32 how far from its address a thing is (h), 34 its key (h).

mod creatures;
pub(in crate::jobs) mod ops;
mod paths;
mod rings;

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::fields::{LockMfc, half, line_get, line_put};
use super::spu_ops::{Regs, W};

/// Where the 512 bytes, the calls, the lists and the programs go.
const SHARED: u32 = 0x1_8EE0;
const COMMON: u32 = 0x5600;
const CALLS: u32 = 0x1_8680;
const FIRST: u32 = 0xE630;
const SECOND: u32 = 0xD630;
const PROGRAM: u32 = 0x1_0680;
/// What a program can take up, and the shared one.
const PROGRAM_ROOM: u32 = 0x8000;
/// The line with how many jobs are going.
const GOING: u32 = 0x5580;
/// The free part of local store and, in the image, how much of it there is.
const FREE: u32 = 0x1_A280;
const FREE_SIZE: u32 = 0x50;
/// The most of it a program is told of.
const MOST_FREE: u32 = 0x2_0000;

const CALL: u32 = 64;
const MOST_CALLS: u32 = 32;
/// The most one transfer brings.
const CHUNK: u32 = 0x4000;
/// The job's own kind of run, which goes through another list.
const OTHER_LIST: u32 = 0x1_0000;
/// A call's flags: its first or its second list is brought to local store.
const HAS_FIRST: u32 = 2;
const HAS_SECOND: u32 = 4;

/// How far below the stack the job starts with a program's stack ends.
const FRAMES: u32 = 688;

/// The programs there are in Rust, by the word they start with.
const RINGS: u32 = 0x4296_8202;
const CREATURES: u32 = 0x43E6_4802;
const PATHS: u32 = 0x420C_FA02;
const CLOSED_PATHS: u32 = 0x42B3_5002;

/// The part of local store the job leaves different from the lifted code: what it works in, its
/// programs and its stack. Nothing reads it once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    0x4B00..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack is where the frames fit, and every program its calls
/// name is in Rust. `word` reads main memory.
pub fn supported(r: &Regs, word: impl Fn(u32) -> u32) -> bool {
    let [r1, count, calls, flags] = [1, 3, 5, 6].map(|i: usize| r[i][0]);
    r1 & 15 == 0
        && (0x3_F000..0x3_FFE0).contains(&r1)
        && flags & OTHER_LIST == 0
        && calls & 15 == 0
        && (0..count.min(MOST_CALLS)).all(|i| {
            let program = word(calls.wrapping_add(i * CALL + 4));
            program & 15 == 0
                && program != 0
                && matches!(word(program), RINGS | CREATURES | PATHS | CLOSED_PATHS)
        })
}

/// Brings `size` bytes of any length to `at`, or sends them from there, in pieces.
fn transfer(ls: &Ls, mfc: &mut dyn LockMfc, at: u32, ea: u32, size: u32, tag: u32, c: u32) {
    for done in (0..size).step_by(CHUNK as usize) {
        let n = (size - done).min(CHUNK);
        mfc.dma(ls, at + done, ea.wrapping_add(done), n, tag, c);
    }
}

/// Brings `size` bytes from any address; where they are, as far past a line of 16 as there.
fn bring_any(ls: &Ls, mfc: &mut dyn LockMfc, to: u32, from: u32, size: u32, tag: u32) -> u32 {
    let past = from & 15;
    let size = size.wrapping_add(past + 15) & !15;
    mfc.dma(ls, to, from & !15, size, tag, cmd::GET);
    to + past
}

/// Puts the calls in the order of their keys as the job does, which decides between two alike.
fn sort(calls: &mut [[W; 4]]) {
    let key = |c: &[W; 4]| c[3][1] >> 16;
    let Some(last) = calls.len().checked_sub(1).filter(|&n| n > 0) else {
        return;
    };
    calls.swap(last / 2, last);
    let (mut i, mut j) = (0, last);
    // `j` is one past the calls still to be looked at.
    loop {
        while i < j && key(&calls[i]) < key(&calls[last]) {
            i += 1;
        }
        while i < j && key(&calls[j - 1]) >= key(&calls[last]) {
            j -= 1;
        }
        if i >= j {
            break;
        }
        calls.swap(i, j - 1);
    }
    calls.swap(i, last);
    let (before, after) = calls.split_at_mut(i + 1);
    sort(before);
    sort(after);
}

/// What the calls of a list share.
struct Loader {
    /// What local store has now: the program, its data, and the two lists by address and length.
    program: u32,
    data: u32,
    data_at: u32,
    first: u32,
    second: u32,
    /// The free part of local store.
    free: u32,
    free_size: u32,
}

impl Loader {
    /// Brings the call's program and its data.
    fn load(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc, at: u32) {
        self.program = ls.w(at + 4);
        self.free = FREE;
        let size = half(ls, at + 8) * 4;
        transfer(ls, mfc, PROGRAM, self.program, size, 0, cmd::GET);
        for to in (PROGRAM + size..PROGRAM + PROGRAM_ROOM).step_by(4) {
            ls.set_w(to, 0);
        }
        mfc.wait_all(1);
        let data = ls.w(at + 0x10);
        if data != 0 && data != self.data {
            self.data = data;
            let size = ls.w(at + 0x2C);
            self.data_at = bring_any(ls, mfc, self.free, data, size, 0);
            self.free += size.wrapping_add((data & 15) + 15) & !15;
            mfc.wait_all(1);
        }
        self.free_size = ls.w(FREE_SIZE).min(MOST_FREE);
    }

    fn call(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, frame: u32, at: u32) {
        let count = half(ls, at + 0xE);
        let flags = half(ls, at + 0x24);
        let mut things = ls.w(at);
        // The same list with the same length is still there.
        let is = |from: u32| from << 11 | count;
        let second = ls.w(at + 0x1C);
        if flags & HAS_SECOND != 0 && is(second) != self.second {
            self.second = is(second);
            bring_any(ls, mfc, SECOND, second, 2 * count, 1);
        }
        // But then the program gets the first list's address in main memory.
        if flags & HAS_FIRST != 0 && is(things) != self.first {
            self.first = is(things);
            let most = count.max(half(ls, at + 0x26));
            things = bring_any(ls, mfc, FIRST, things, 4 * most, 1);
        }
        if ls.w(at + 4) != self.program {
            self.load(ls, mfc, at);
        }
        // It isn't told of the second list then either.
        let both = flags & HAS_SECOND != 0 && ls.w(at + 0x28) == 0;
        if ls.w(at + 0x28) == 0 {
            mfc.wait_all(2);
        }
        match ls.w(PROGRAM) {
            RINGS => {
                let call = rings::Call {
                    frame: frame - rings::STACK,
                    view: self.data_at,
                    shapes: things,
                    count,
                    room: self.free,
                    size: self.free_size,
                    tags: [2, 3, 4, 5],
                };
                rings::run(ls, mfc, f, &call);
            }
            CREATURES => {
                let call = creatures::Call {
                    traits: self.data_at,
                    swarms: things,
                    count,
                    room: self.free,
                    size: self.free_size,
                    tag: 2,
                };
                creatures::run(ls, mfc, f, &call);
            }
            program @ (PATHS | CLOSED_PATHS) if both => {
                let call = paths::Call {
                    closed: program == CLOSED_PATHS,
                    frame: frame - paths::STACK,
                    traits: self.data_at,
                    things,
                    which: SECOND + (second & 14),
                    count,
                    past: half(ls, at + 0x32),
                    room: self.free,
                    tags: [2, 3, 4],
                };
                paths::run(ls, mfc, f, &call);
            }
            _ => {}
        }
    }
}

/// The job.
pub fn run(ls: &mut Ls, r: &Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    let [r1, count, going, calls, shared, common] = [1, 3, 4, 5, 9, 10].map(|i: usize| r[i][0]);
    mfc.dma(ls, SHARED, shared, 512, 0, cmd::GET);
    mfc.wait_all(1);
    transfer(ls, mfc, COMMON, common, PROGRAM_ROOM, 0, cmd::GET);
    mfc.wait_all(1);

    let mut left = count;
    while left != 0 {
        // Past the first 32, the job goes through the same ones again.
        let n = left.min(MOST_CALLS);
        mfc.dma(ls, CALLS, calls, n * CALL, 0, cmd::GET);
        mfc.wait_all(1);
        let place = |i: u32, k: u32| CALLS + CALL * i + 16 * k;
        let mut all: Vec<[W; 4]> = (0..n)
            .map(|i| [0, 1, 2, 3].map(|k| ls.q(place(i, k)).0))
            .collect();
        sort(&mut all);
        for (i, call) in (0..).zip(&all) {
            for (k, &q) in (0..).zip(call) {
                ls.set_q(place(i, k), Q(q));
            }
        }
        let mut loader = Loader {
            program: 0,
            data: 0,
            data_at: 0,
            first: 0,
            second: 0,
            free: 0,
            free_size: 0,
        };
        for i in 0..n {
            loader.call(ls, mfc, f, r1 - FRAMES, place(i, 0));
        }
        left -= n;
    }
    mfc.wait_all(3);
    // One job fewer is going.
    loop {
        line_get(ls, mfc, going, GOING);
        ls.set_w(GOING, ls.w(GOING).wrapping_sub(1));
        if line_put(ls, mfc, going, GOING) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_go_by_their_keys() {
        let mut calls: Vec<[W; 4]> = [5, 1, 4, 1, 3, 9, 2]
            .map(|k| [[k; 4], [0; 4], [0; 4], [0, k << 16 | 7, 0, 0]])
            .to_vec();
        sort(&mut calls);
        let keys: Vec<u32> = calls.iter().map(|c| c[0][0]).collect();
        assert_eq!(keys, [1, 1, 2, 3, 4, 5, 9]);
    }

    #[test]
    fn a_program_that_isnt_in_rust_leaves_the_run_to_the_lifted_code() {
        let mut r = [[0; 4]; 128];
        (r[1][0], r[3][0], r[5][0]) = (0x3_FD00, 2, 0x1000);
        let memory = |other: u32| {
            move |ea| match ea {
                0x1004 => 0x2000,
                0x1044 => 0x3000,
                0x2000 => RINGS,
                0x3000 => other,
                _ => 0,
            }
        };
        assert!(supported(&r, memory(RINGS)));
        assert!(!supported(&r, memory(RINGS + 1)));
        r[6][0] = OTHER_LIST;
        assert!(!supported(&r, memory(RINGS)));
    }
}
