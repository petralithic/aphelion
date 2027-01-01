//! The narrow lane's part of a collision command, run by the broad lane itself. Off by default
//! (`APH_BP_ONE`: `1` when the command is alone, `all` always, `check` never but compared, see
//! [`compare`]).
//!
//! The two lanes hand every command from one to the other through the control line Q, and the main
//! thread waits for the result: about a third of that wait is one lane waking up for the other.
//! Here the broad lane goes on with the contact tests as soon as it has its list, on a copy of the
//! narrow job's local store that only it uses. The narrow lane never hears of the command.
//!
//! With more commands waiting, two lanes are the quicker way: one searches for the next command
//! while the other tests the last ([`super::broad_cmd::crowded`]).
//!
//! The copy is taken when the narrow lane has run a command, so the first one goes to it as before
//! ([`offer`]), and again each time the jobs start: they set themselves up anew then ([`started`]).
//! So does one that needs a contact test that is still lifted: that is found out
//! before anything is written to main memory ([`Here::run`] is false).

use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError};

use perihelion_runtime::spu::ls::{LS_SIZE, Ls, Mfc, cmd};
use perihelion_runtime::spu::private::mfc::{GETLLAR, PUTLLC};

use super::broad_cmd::{self, LINE_EA, Lane};
use super::fields::LockMfc;
use super::narrow_cmd::{self, COMMAND, CONTROL, LINE, MIRROR, RESULT, Ran};
use super::{GUARD, stop, window_clear};

/// Main memory, to read from.
pub trait Guest {
    fn read(&self, ea: u32, to: &mut [u8]);
}

/// The narrow lane is at work on a command.
const BUSY: u32 = 0x20;
/// Where in the broad lane's store a transfer to main memory starts from: its staging area, which
/// a command that is run here has no other use for.
const OUTBOX: u32 = 0x3_6000;
const TAG: u32 = 1;
/// The result's buffer and the one after it, which the narrow job's loop (0x10410) zeroes before
/// each command, this much of both.
const CLEARED: [u32; 2] = [RESULT, RESULT + 4];
const CLEAR: usize = 0x4060;

/// Which commands are run here.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Which {
    None,
    /// Those with no other command around them.
    Alone,
    All,
    /// None, but each is tried here first and the narrow lane's result compared with that.
    Check,
}

pub fn which() -> Which {
    static WHICH: OnceLock<Which> = OnceLock::new();
    *WHICH.get_or_init(|| match std::env::var("APH_BP_ONE").as_deref() {
        Ok("1") => Which::Alone,
        Ok("all") => Which::All,
        Ok("check") => Which::Check,
        _ => Which::None,
    })
}

/// Whether commands are run here at all.
pub fn on() -> bool {
    which() != Which::None
}

/// The narrow lane's store and stack pointer, as a command finds them.
#[derive(Clone)]
pub struct Store {
    pub ls: Box<[u8; LS_SIZE]>,
    pub r1: u32,
}

impl Store {
    fn w(&self, at: u32) -> u32 {
        u32::from_be_bytes(std::array::from_fn(|k| self.ls[at as usize + k]))
    }

    /// The control line its job works with.
    fn line(&self) -> u32 {
        self.w(LINE)
    }

    /// What the job's loop does before a command. A miss leaves most of its result as it finds
    /// it, and the game gets all of it.
    fn clear(&mut self) {
        for buffer in CLEARED {
            let at = self.w(buffer) as usize & (LS_SIZE - 1);
            self.ls[at..(at + CLEAR).min(LS_SIZE)].fill(0);
        }
    }
}

/// The broad job's mark of which start of the jobs this is: beside Q's address in its store. The
/// job stores that quadword once, when it starts (0x7CC), and only uses the address after.
const START: u32 = LINE_EA + 4;
/// The last start's mark.
static STARTED: AtomicU32 = AtomicU32::new(0x4150_0000);
static OFFERED: Mutex<Option<Arc<Store>>> = Mutex::new(None);

fn offered() -> std::sync::MutexGuard<'static, Option<Arc<Store>>> {
    OFFERED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Which start of the jobs the broad lane with the store `ls` is in. A new one is marked there,
/// and the copy of the narrow job's store from before it is dropped.
pub fn started(ls: &mut Ls) -> u32 {
    let last = STARTED.load(Ordering::Relaxed);
    if ls.w(START) == last {
        return last;
    }
    let mut offered = offered();
    let start = STARTED.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    *offered = None;
    drop(offered);
    ls.set_w(START, start);
    start
}

/// Called by the narrow lane after a command it ran in Rust with the stack at `r1`: leaves a copy
/// of its store for the broad lane, unless there is one of this job already.
pub fn offer(ls: &Ls, r1: u32) {
    let mut offered = offered();
    if offered.as_ref().is_none_or(|s| s.line() != ls.w(LINE)) {
        let ls = ls.snapshot();
        *offered = Some(Arc::new(Store { ls, r1 }));
    }
}

/// The narrow job as the broad lane runs it.
pub struct Here<G> {
    store: Store,
    /// The start of the jobs it is from ([`started`]).
    start: u32,
    /// As it was copied, for after a command that was given up half way.
    first: Arc<Store>,
    guest: G,
}

/// A command's work: its address, and its items as the narrow lane would see them, `window` being
/// where the broad lane's store starts.
#[derive(Clone, Copy)]
pub struct Work {
    pub command: u32,
    pub window: u32,
    pub items: u32,
    pub count: u32,
}

impl<G: Guest> Here<G> {
    pub fn new(first: Arc<Store>, guest: G) -> Self {
        let store = Store::clone(&first);
        Self {
            store,
            start: 0,
            first,
            guest,
        }
    }

    /// The narrow job of the control line at `line`, once its lane has left a copy since `start`.
    pub fn of(line: u32, start: u32, guest: G) -> Option<Self> {
        let offered = offered().clone().filter(|s| s.line() == line)?;
        let mut here = Self::new(offered, guest);
        here.start = start;
        Some(here)
    }

    /// The job's store, as its last command left it.
    pub fn into_store(self) -> Store {
        self.store
    }

    /// Whether this is the narrow job of the control line at `line`, since `start`.
    pub fn is_of(&self, line: u32, start: u32) -> bool {
        self.start == start && self.store.line() == line
    }

    /// Runs a command's contact tests, with at least one item, and puts its result where it goes.
    /// False, with nothing written there, when they need the lifted code. A stop in a transfer can
    /// leave this and the frames it calls with a longjmp: none of them has anything to drop.
    pub fn run(&mut self, outer: &mut Ls, lane: &mut impl Lane, work: Work) -> bool {
        self.store.clear();
        let p = self.store.ls.as_mut_ptr();
        // SAFETY: a whole local store that is this lane's alone.
        let mut ls = unsafe { Ls::from_ptr(p) };
        // The line as the narrow lane finds it: the broad lane done, the first item taken.
        let at = ls.w(CONTROL);
        let end = work.items.wrapping_add(16 * work.count);
        let words = [BUSY, work.items.wrapping_add(16), end, work.command];
        for (to, w) in (at..).step_by(4).zip(words) {
            ls.set_w(to, w);
        }
        let mut inside = Inside {
            store: p,
            line: [0; 128],
            status: 0,
            outer,
            lane,
            guest: &self.guest,
            window: work.window,
            command: work.command,
            tried: (which() == Which::Check).then_some([0; 128]),
        };
        inside.dma(&ls, MIRROR, 0, 128, 0, PUTLLC);
        let r1 = self.store.r1;
        let ran = narrow_cmd::run(&mut ls, &mut inside, r1, work.items);
        let tried = inside.tried;
        match ran {
            Ran::Done if let Some(result) = tried => {
                expect(work.command, result);
                false
            }
            Ran::Done => {
                static SAID: Once = Once::new();
                SAID.call_once(|| {
                    // Nothing to do about a closed stderr.
                    let _ = writeln!(
                        std::io::stderr(),
                        "[contact] the search lane runs the contact tests"
                    );
                });
                true
            }
            Ran::Not => false,
            Ran::Partly(_) => {
                self.store.clone_from(&self.first);
                false
            }
        }
    }
}

/// The results of commands tried here that the narrow lane has yet to run, by address.
static TRIED: Mutex<Vec<(u32, [u8; 128])>> = Mutex::new(Vec::new());

fn tried() -> std::sync::MutexGuard<'static, Vec<(u32, [u8; 128])>> {
    TRIED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn expect(command: u32, result: [u8; 128]) {
    let mut tried = tried();
    tried.retain(|t| t.0 != command);
    // One that the lifted code ran is never asked for.
    if tried.len() == 8 {
        tried.remove(0);
    }
    tried.push((command, result));
}

/// The words, by offset, in which two results differ.
fn differing(a: &[u8; 128], b: &[u8; 128]) -> Vec<(usize, u32, u32)> {
    let words = |r: &[u8; 128]| {
        r.as_chunks::<4>()
            .0
            .iter()
            .map(|w| u32::from_be_bytes(*w))
            .collect::<Vec<_>>()
    };
    let pairs = words(a).into_iter().zip(words(b));
    let all = pairs.enumerate().map(|(k, (x, y))| (4 * k, x, y));
    all.filter(|(_, x, y)| x != y).collect()
}

/// Called by the narrow lane after a command it ran in Rust: with `APH_BP_ONE=check`, compares its
/// result with the one tried here. The first 60 that differ are logged, the first 20 that do in
/// the answer (the word at 0x54) whole, and a count every 50,000 commands. The world can change
/// between the two, so a few that differ needn't mean anything.
pub fn compare(ls: &Ls) {
    static COUNT: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];
    if which() != Which::Check {
        return;
    }
    let command = ls.w(ls.w(CONTROL) + 12);
    let mine = {
        let mut tried = tried();
        let at = tried.iter().position(|t| t.0 == command);
        at.map(|at| tried.remove(at).1)
    };
    let Some(mine) = mine else {
        return;
    };
    let mut lanes = [0; 128];
    lanes.copy_from_slice(&ls.bytes_at(ls.w(RESULT), 128));
    let differ = differing(&mine, &lanes);
    let answer = differ.iter().any(|d| d.0 == 0x54);
    let [n, any, answers] = [true, !differ.is_empty(), answer];
    let [n, any, answers] = [(0, n), (1, any), (2, answers)]
        .map(|(k, yes)| COUNT[k].fetch_add(yes.into(), Ordering::Relaxed) + u32::from(yes));
    // Nothing to do about a closed stderr.
    let mut e = std::io::stderr();
    if !differ.is_empty() && any <= 60 {
        let quad = [16, 20, 24, 28].map(|at| ls.w(COMMAND + at));
        let _ = writeln!(
            e,
            "[contact] {command:08X} (+10: {quad:08X?}) differs, one lane then two: {differ:X?}"
        );
    }
    if answer && answers <= 20 {
        let [one, two] = [&mine, &lanes].map(|r| {
            let words = r.as_chunks::<4>().0.iter();
            words.map(|w| u32::from_be_bytes(*w)).collect::<Vec<_>>()
        });
        let selector = ls.w(COMMAND + 24) >> 16 & 0x7FFF;
        let _ = writeln!(
            e,
            "[contact] {command:08X} (test {selector}) has another answer\n  one lane {one:08X?}\n  two      {two:08X?}"
        );
    }
    if n % 50_000 == 0 {
        let _ = writeln!(
            e,
            "[contact] {n} commands compared, {any} differ, {answers} of them in the answer"
        );
    }
}

/// The narrow lane as its job sees it from here.
struct Inside<'a, 'b, L, G> {
    /// The job's own store.
    store: *mut u8,
    /// The control line, which nobody else has.
    line: [u8; 128],
    status: u32,
    /// The broad lane, whose store the work items are in and which writes to main memory.
    outer: &'a mut Ls<'b>,
    lane: &'a mut L,
    guest: &'a G,
    window: u32,
    /// The command's address.
    command: u32,
    /// When it is only tried: the result, which then stays here with everything else.
    tried: Option<[u8; 128]>,
}

impl<L: Lane, G: Guest> Inside<'_, '_, L, G> {
    /// `n` bytes of the store at `lsa`, for a transfer to write.
    fn place(&mut self, lsa: u32, n: usize) -> &mut [u8] {
        let at = lsa as usize & (LS_SIZE - 1);
        assert!(
            at + n <= LS_SIZE,
            "a transfer past the store: {lsa:X}+{n:X}"
        );
        // SAFETY: in the store, as just checked. The job keeps no reference into it over a
        // transfer.
        unsafe { std::slice::from_raw_parts_mut(self.store.add(at), n) }
    }

    fn get(&mut self, lsa: u32, ea: u32, size: u32) {
        let n = size as usize;
        let inside = ea.wrapping_sub(self.window);
        if (inside as usize) < LS_SIZE {
            let from = self.outer.bytes_at(inside, n);
            self.place(lsa, n).copy_from_slice(&from);
        } else {
            let guest = self.guest;
            guest.read(ea, self.place(lsa, n));
        }
    }
}

impl<L: Lane, G: Guest> Mfc for Inside<'_, '_, L, G> {
    fn dma(&mut self, ls: &Ls, lsa: u32, ea: u32, size: u32, _tag: u32, c: u32) {
        match c {
            GETLLAR => {
                let line = self.line;
                self.place(lsa, 128).copy_from_slice(&line);
                self.status = 4;
            }
            PUTLLC => {
                self.line.copy_from_slice(&ls.bytes_at(lsa, 128));
                self.status = 0;
            }
            cmd::GETL => {
                for (to, ea, n) in crate::ffi::list_pieces(ls, lsa, ea, size) {
                    self.get(to, ea, n);
                }
            }
            // The narrow job's own guard, as on its lane (the broad lane's is on its own store).
            cmd::GET | cmd::PUT
                if !window_clear(ls, GUARD + 8 * u32::from(c == cmd::PUT), ea, size) =>
            {
                stop();
            }
            cmd::GET => self.get(lsa, ea, size),
            cmd::PUT if let Some(result) = &mut self.tried => {
                if size == 128 {
                    result.copy_from_slice(&ls.bytes_at(lsa, 128));
                }
            }
            // The done mark leaves from the broad job's own copy of the command. The guard against
            // marking a record the game has used again (crate::collrec) goes by that address, and
            // by when this lane fetched the record.
            cmd::PUT if (ea, size) == (self.command.wrapping_add(16), 16) => {
                let from = broad_cmd::COMMAND + 16;
                self.outer.set_q(from, ls.q(lsa));
                self.lane.dma(self.outer, from, ea, size, TAG, cmd::PUT);
                self.lane.wait_all(1 << TAG);
            }
            cmd::PUT => {
                for k in (0..size).step_by(16) {
                    self.outer.set_q(OUTBOX + k, ls.q(lsa + k));
                }
                self.lane.dma(self.outer, OUTBOX, ea, size, TAG, cmd::PUT);
                self.lane.wait_all(1 << TAG);
            }
            _ => unreachable!("the job has no command {c:X}"),
        }
    }
    fn wait_all(&mut self, _: u32) {}
}

impl<L: Lane, G: Guest> LockMfc for Inside<'_, '_, L, G> {
    fn atomic_stat(&mut self) -> u32 {
        self.status
    }
    fn clock(&mut self) -> u32 {
        self.lane.clock()
    }
}

impl<L: Lane, G: Guest> Lane for Inside<'_, '_, L, G> {
    fn wait_for_line(&mut self) {
        unreachable!("nobody else changes the line");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perihelion_runtime::spu::Q;

    /// The job's loop zeroes both buffers before each command, and nothing around them.
    #[test]
    fn a_command_starts_with_empty_results() {
        let mut ls: Box<[u8; LS_SIZE]> = vec![7; LS_SIZE].try_into().expect("its size");
        for (at, to) in CLEARED.into_iter().zip([0x2_0000u32, 0x2_8000]) {
            ls[at as usize..at as usize + 4].copy_from_slice(&to.to_be_bytes());
        }
        let mut store = Store { ls, r1: 0 };
        store.clear();
        for at in [0x2_0000, 0x2_8000] {
            assert!(store.ls[at..at + CLEAR].iter().all(|&b| b == 0));
            assert_eq!([store.ls[at - 1], store.ls[at + CLEAR]], [7, 7]);
        }
    }

    #[test]
    fn results_differ_by_word() {
        let a = [0; 128];
        let mut b = a;
        assert!(differing(&a, &b).is_empty());
        b[0x57] = 2;
        assert_eq!(differing(&a, &b), [(0x54, 0, 2)]);
    }

    /// The done mark leaves from where the reused-record guard looks for it, the result from the
    /// staging area.
    #[test]
    fn the_done_mark_leaves_from_the_jobs_own_copy() {
        struct Nothing;
        impl Guest for Nothing {
            fn read(&self, _: u32, _: &mut [u8]) {}
        }
        #[derive(Default)]
        struct Puts(Vec<(u32, u32, Q)>);
        impl Mfc for Puts {
            fn dma(&mut self, ls: &Ls, lsa: u32, ea: u32, _: u32, _: u32, _: u32) {
                self.0.push((lsa, ea, ls.q(lsa)));
            }
            fn wait_all(&mut self, _: u32) {}
        }
        impl LockMfc for Puts {
            fn atomic_stat(&mut self) -> u32 {
                0
            }
            fn clock(&mut self) -> u32 {
                0
            }
        }
        impl Lane for Puts {
            fn wait_for_line(&mut self) {}
        }
        const C: u32 = 0x205D_F780;
        let mut broad = vec![0u8; LS_SIZE];
        let mut narrow = vec![0u8; LS_SIZE];
        let store = narrow.as_mut_ptr();
        // SAFETY: whole stores, this test's alone.
        let (mut outer, mut ls) = unsafe {
            (
                Ls::from_ptr(broad.as_mut_ptr().cast()),
                Ls::from_ptr(store.cast()),
            )
        };
        let mark = Q([1, 2, 0x8004_0000, 3]);
        ls.set_q(COMMAND + 16, mark);
        let mut puts = Puts::default();
        let mut inside = Inside {
            store,
            line: [0; 128],
            status: 0,
            outer: &mut outer,
            lane: &mut puts,
            guest: &Nothing,
            window: 0xF000_0000,
            command: C,
            tried: None,
        };
        inside.dma(&ls, COMMAND + 16, C + 16, 16, 3, cmd::PUT);
        inside.dma(&ls, COMMAND + 16, 0x3000_0000, 16, 3, cmd::PUT);
        assert_eq!(
            puts.0,
            [(0xCA10, C + 16, mark), (OUTBOX, 0x3000_0000, mark)]
        );
    }

    /// A start of the jobs, which rewrites the quadword of Q's address, drops the copy from before
    /// it; until then the copy stays.
    #[test]
    fn a_new_start_drops_the_copy() {
        struct Nothing;
        impl Guest for Nothing {
            fn read(&self, _: u32, _: &mut [u8]) {}
        }
        const Q: u32 = 0x00F3_D100;
        let mut broad = vec![0u8; LS_SIZE];
        let mut narrow = vec![0u8; LS_SIZE];
        // SAFETY: whole stores, this test's alone.
        let (mut b, mut n) = unsafe {
            (
                Ls::from_ptr(broad.as_mut_ptr().cast()),
                Ls::from_ptr(narrow.as_mut_ptr().cast()),
            )
        };
        n.set_w(LINE, Q);
        b.set_w(LINE_EA, Q);
        let first = started(&mut b);
        assert!(Here::of(Q, first, Nothing).is_none());
        offer(&n, 0x3_F000);
        let kept = Here::of(Q, first, Nothing).expect("the copy");
        assert_eq!(started(&mut b), first);
        assert!(kept.is_of(Q, first));
        for k in 0..4 {
            b.set_w(LINE_EA + 4 * k, Q);
        }
        let second = started(&mut b);
        assert!(!kept.is_of(Q, second));
        assert!(Here::of(Q, second, Nothing).is_none());
    }
}
