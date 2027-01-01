//! igPm, the game's own job manager (a SPURS policy module): takes jobs off a lane's two queues,
//! loads each into local store and runs it, or calls the Rust there is for it ([`super::direct`]).
//!
//! The module (LS 0xA00) reads which lane it is and where the queues are, brings 0x580 bytes of
//! code to local store 0x3F580 and stays in that for good. Both are here. Each lane has, in main
//! memory:
//!
//! | What | Size | Holds |
//! | --- | --- | --- |
//! | Its counts | 128 bytes | How far it got in the queue and in the slots ([`DONE`]) |
//! | The game's counts | 128 bytes | How far the game got in each ([`PUSHED`]) |
//! | The queue | 256 words | Addresses of job headers |
//! | The slots | 8 quadwords | For jobs that go first: a last word of 0 is a job ready to run |
//! | The slots' headers | 8 of 64 bytes | Their job headers |
//! | The bell | 128 bytes | A line written when there is a new job, which an idle lane waits on |
//!
//! A job header's first three words are pairs of halfwords, each a number of words: where the job
//! goes, its size, the start of the memory it wants cleared, that memory's size and its entry.
//! Its arguments follow, then the address of its image.
//!
//! A job can leave the runtime's own call stack behind (it loads other code over its callers, say).
//! The runtime then goes on from the SPU's registers at the address the job returns to, in the
//! game's loop. So what that loop has in the registers a job must keep is in them here too
//! ([`Queues::keep`]), and at its next turn it comes back to this one ([`Queues::kept`]).

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::ls::{Ls, cmd};
use perihelion_runtime::spu::private::mfc::PUTLLUC;

use super::direct::{FINISHED, Header};
use super::fields::{GETLLAR, LockMfc, clear, pieces};

/// The tag of everything the loop transfers but the lock lines.
const TAG: u32 = 31;

/// Where the module reads where the queues are, on its own stack.
const DATA: u32 = 0x3_DF70;
/// Where the loop's code is, which its stack is below.
const BASE: u32 = 0x3_F580;
/// Its stack frame while a job runs.
const SP: u32 = BASE - 48 - 272;
/// Where it reads the queue's quadword with a job's address.
const ENTRY: u32 = SP + 32;
/// The running job's header, after the loop's code.
const HEADER: u32 = 0x3_FA00;
/// This lane's counts: jobs of the queue done, and at 16 those of the slots.
const DONE: u32 = 0x3_FE00;
/// The game's: jobs pushed, in the same places.
const PUSHED: u32 = 0x3_FE80;
const SLOTS: u32 = 0x3_FF00;
const BELL: u32 = 0x3_FF80;

/// The registers the game's loop keeps, and a job has to: where the queues are.
const SLOTS_REG: usize = 83;
const DONE_REG: usize = 84;
const BELL_REG: usize = 85;
const HEADERS_REG: usize = 86;
const PUSHED_REG: usize = 87;
const QUEUE_REG: usize = 88;
/// The high words of their addresses.
const HIGH_REGS: [usize; 4] = [89, 90, 91, 92];
/// Where the loop's code is.
const BASE_REG: usize = 126;
/// The running job's header in main memory, whether it came from a slot (all ones), and the high
/// word of the header's address.
const HEADER_REG: usize = 80;
const FROM_SLOT_REG: usize = 81;
const HEADER_HIGH_REG: usize = 82;

/// What a slot holds while its job runs and after.
const TAKEN: Q = Q([0xBEBE_BEBE; 4]);

/// The SPU a lane runs on.
pub trait Lane: LockMfc {
    /// A job there is Rust for.
    type Direct;
    /// The Rust for the job of header `h`, if it can run it without the job's program.
    fn direct(&mut self, ls: &Ls, h: &Header) -> Option<Self::Direct>;
    /// Calls it.
    fn call(&mut self, ls: &mut Ls, job: Self::Direct, h: &Header);
    /// Waits until the line last read with a reservation is written, and takes note of it.
    fn wait_for_line(&mut self);
    /// Sets one of the SPU's registers, which a job leaves as it was.
    fn set_reg(&mut self, reg: usize, v: Q);
    /// Runs the loaded job at `entry`, with `r3` and `r4` its arguments and `sp` its stack.
    fn job(&mut self, entry: u32, sp: Q, r3: Q, r4: Q);
}

/// Where a lane's queues are in main memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Queues {
    pub queue: u32,
    pub done: u32,
    pub pushed: u32,
    pub slots: u32,
    pub bell: u32,
    pub headers: u32,
}

impl Queues {
    /// The module's start on lane `lane_no`: reads the 48 bytes at `data` that say where every
    /// lane's queues are, and brings the loop's code, which nothing here runs but a job can see.
    pub fn read(ls: &mut Ls, lane: &mut impl Lane, data: u32, lane_no: u32) -> Self {
        lane.dma(ls, DATA, data, 48, TAG, cmd::GET);
        lane.wait_all(1 << TAG);
        let w = |i: u32| ls.w(DATA + 4 * i);
        // Lane 0's place and the bytes a lane has.
        let of = |i, size: u32| w(i).wrapping_add(size.wrapping_mul(lane_no));
        let queues = Self {
            queue: of(2, 1024),
            done: of(3, 128),
            pushed: of(4, 128),
            slots: of(5, 128),
            bell: of(6, 128),
            headers: of(8, 512),
        };
        lane.dma(ls, BASE, w(0), w(1), TAG, cmd::GET);
        lane.wait_all(1 << TAG);
        // Where a job that jumps to nothing ends up.
        ls.set_q(0, Q([0xDEAD; 4]));
        queues
    }

    /// Puts where the queues are in the registers the game's loop has them in.
    fn keep(self, lane: &mut impl Lane) {
        for (reg, at) in [
            (SLOTS_REG, self.slots),
            (DONE_REG, self.done),
            (BELL_REG, self.bell),
            (HEADERS_REG, self.headers),
            (PUSHED_REG, self.pushed),
            (QUEUE_REG, self.queue),
            (BASE_REG, BASE),
        ] {
            lane.set_reg(reg, Q([at; 4]));
        }
        for reg in HIGH_REGS {
            lane.set_reg(reg, Q([0; 4]));
        }
    }

    /// The queues of a loop that is under way, from the first words of its registers.
    pub fn kept(reg: impl Fn(usize) -> u32) -> Self {
        Self {
            queue: reg(QUEUE_REG),
            done: reg(DONE_REG),
            pushed: reg(PUSHED_REG),
            slots: reg(SLOTS_REG),
            bell: reg(BELL_REG),
            headers: reg(HEADERS_REG),
        }
    }

    /// What the loop does once, at its start: its stack, and the counts as the game left them.
    pub fn start(self, ls: &mut Ls, lane: &mut impl Lane) {
        self.keep(lane);
        ls.set_q(BASE - 16, Q([0; 4]));
        ls.set_q(BASE - 32, Q([0; 4]));
        ls.set_q(BASE - 48, Q([BASE - 16; 4]));
        ls.set_q(SP, Q([BASE - 48; 4]));
        lane.dma(ls, DONE, self.done, 128, TAG, cmd::GET);
        lane.wait_all(1 << TAG);
    }

    /// Runs the next job, or waits for the game to push one. A slot's job goes first.
    pub fn turn(self, ls: &mut Ls, lane: &mut impl Lane) {
        // The reservation comes first: a job pushed after the counts were read rings the bell.
        lane.dma(ls, BELL, self.bell, 128, 0, GETLLAR);
        lane.atomic_stat();
        lane.dma(ls, PUSHED, self.pushed, 128, TAG, cmd::GET);
        lane.dma(ls, SLOTS, self.slots, 128, TAG, cmd::GET);
        lane.wait_all(1 << TAG);
        let slot = ls.w(DONE + 16);
        if slot != ls.w(PUSHED + 16) && ls.w(SLOTS + 16 * slot + 12) == 0 {
            self.run_slot(ls, lane, slot);
        } else if ls.w(DONE) != ls.w(PUSHED) {
            let at = self.queue.wrapping_add(4 * ls.w(DONE));
            lane.dma(ls, ENTRY, at & !15, 16, TAG, cmd::GET);
            lane.wait_all(1 << TAG);
            let header = ls.w(ENTRY + (at & 12));
            let job = load(ls, lane, header);
            run(ls, lane, job, header, false);
            count(ls, DONE, 255);
        } else {
            lane.wait_for_line();
            return;
        }
        lane.dma(ls, DONE, self.done, 128, 0, PUTLLUC);
        lane.atomic_stat();
    }

    fn run_slot(self, ls: &mut Ls, lane: &mut impl Lane, slot: u32) {
        let header = self.headers.wrapping_add(64 * slot);
        let job = load(ls, lane, header);
        ls.set_q(SLOTS + 16 * slot, TAKEN);
        let at = self.slots.wrapping_add(16 * slot);
        lane.dma(ls, SLOTS + 16 * slot, at, 16, TAG, cmd::PUT);
        run(ls, lane, job, header, true);
        let flags = ls.w(HEADER + 12);
        ls.set_w(HEADER + 12, flags | FINISHED);
        lane.dma(ls, HEADER, header, 16, TAG, cmd::PUT);
        count(ls, DONE + 16, 7);
    }
}

/// The next number of a count that goes back to 0 after `last`.
fn count(ls: &mut Ls, at: u32, last: u32) {
    let Q(w) = ls.q(at);
    // The game's code counts the quadword's other words along; nothing reads them.
    ls.set_q(at, Q(w.map(|w| w.wrapping_add(1) & last)));
}

/// Brings a job's header, and starts to bring its image unless there is Rust for it.
fn load<L: Lane>(ls: &Ls, lane: &mut L, header: u32) -> (Header, Option<L::Direct>) {
    lane.dma(ls, HEADER, header, 64, TAG, cmd::GET);
    lane.wait_all(1 << TAG);
    let h = Header::read(ls, HEADER);
    let rust = lane.direct(ls, &h);
    if rust.is_none() {
        pieces(ls, lane, [h.place(), h.image, h.size()], TAG, cmd::GET);
    }
    (h, rust)
}

/// Runs a job: calls its Rust, or clears its memory and starts it once its image is here.
fn run<L: Lane>(
    ls: &mut Ls,
    lane: &mut L,
    (h, rust): (Header, Option<L::Direct>),
    header: u32,
    from_slot: bool,
) {
    let first = ls.q(HEADER);
    if rust.is_none() {
        let [from, size] = h.cleared();
        clear(ls, from, size & !15);
        lane.wait_all(1 << TAG);
    }
    // An SPU `sync`: what the game wrote before it pushed the job is there to read, and the code
    // just loaded is what runs.
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    if let Some(rust) = rust {
        lane.call(ls, rust, &h);
        return;
    }
    let args = Q([HEADER + 16, 0x3C8, 0x3C8, 0x3C8]);
    lane.set_reg(HEADER_REG, Q([header; 4]));
    lane.set_reg(FROM_SLOT_REG, Q([if from_slot { !0 } else { 0 }; 4]));
    lane.set_reg(HEADER_HIGH_REG, Q([0; 4]));
    lane.job(h.entry(), Q([SP; 4]), first, args);
}

#[cfg(test)]
mod tests {
    use perihelion_runtime::spu::ls::{LS_SIZE, Mfc};

    use super::*;
    use crate::jobs::test_mem::Mem;

    const Q0: Queues = Queues {
        queue: 0x1000,
        done: 0x2000,
        pushed: 0x2080,
        slots: 0x2100,
        bell: 0x2180,
        headers: 0x2200,
    };

    /// Main memory, and what the lane was asked to do.
    struct Fake {
        store: *mut u8,
        mem: Mem,
        /// (command, main memory address, size) of each transfer.
        moves: Vec<(u32, u32, u32)>,
        waits: u32,
        /// (entry, arguments' address, the image's first word, a word of the cleared memory).
        ran: Vec<(u32, u32, u32, u32)>,
        /// The slot in main memory while its job ran.
        slot: Vec<u32>,
        /// The registers' first words.
        regs: [u32; 128],
        /// (the job's header, whether from a slot) as each job's registers had them.
        said: Vec<(u32, u32)>,
        /// The image there is Rust for, and the headers it was called with, each with the slot in
        /// main memory then.
        rust: Option<u32>,
        called: Vec<(Header, u32)>,
    }

    impl Fake {
        fn new(store: &mut [u8]) -> Self {
            Self {
                store: store.as_mut_ptr(),
                mem: Mem(vec![0; 0x2_0000]),
                moves: Vec::new(),
                waits: 0,
                ran: Vec::new(),
                slot: Vec::new(),
                regs: [7; 128],
                said: Vec::new(),
                rust: None,
                called: Vec::new(),
            }
        }
        fn w(&self, at: u32) -> u32 {
            self.mem.w(at)
        }
        fn set(&mut self, at: u32, words: &[u32]) {
            self.mem.set(at, words);
        }
        /// A job of `size` bytes with 32 cleared bytes at 0x9000.
        fn header(&mut self, at: u32, image: u32, size: u32) {
            let words = |a: u32, b: u32| (a / 4) << 16 | (b / 4);
            let [place, sizes, entry] =
                [(0x4000, 0), (size, 0x9000), (32, 0x4010)].map(|(a, b)| words(a, b));
            self.set(at, &[place, sizes, entry, 0x40]);
            self.set(at + 48, &[image]);
        }
    }

    impl Mfc for Fake {
        fn dma(&mut self, ls: &Ls, lsa: u32, ea: u32, size: u32, tag: u32, c: u32) {
            self.moves.push((c, ea, size));
            self.mem.dma(ls, lsa, ea, size, tag, c);
        }
        fn wait_all(&mut self, mask: u32) {
            assert_eq!(mask, 1 << 31);
        }
    }

    impl LockMfc for Fake {
        fn atomic_stat(&mut self) -> u32 {
            0
        }
        fn clock(&mut self) -> u32 {
            0
        }
    }

    impl Lane for Fake {
        type Direct = u32;
        fn direct(&mut self, _: &Ls, h: &Header) -> Option<u32> {
            self.rust.filter(|&image| h.image == image)
        }
        fn call(&mut self, _: &mut Ls, image: u32, h: &Header) {
            assert!(h.image == image);
            self.called.push((*h, self.w(Q0.slots)));
        }
        fn wait_for_line(&mut self) {
            self.waits += 1;
        }
        fn set_reg(&mut self, reg: usize, v: Q) {
            assert_eq!(v, Q([v.0[0]; 4]));
            self.regs[reg] = v.0[0];
        }
        fn job(&mut self, entry: u32, sp: Q, r3: Q, r4: Q) {
            self.said.push((self.regs[80], self.regs[81]));
            // SAFETY: the test's own store, on its thread.
            let ls = unsafe { Ls::from_ptr(self.store) };
            assert_eq!(sp, Q([0x3_F440; 4]));
            assert_eq!(r3, ls.q(HEADER));
            self.ran.push((entry, r4.0[0], ls.w(0x4000), ls.w(0x9010)));
            self.slot.push(self.w(Q0.slots));
        }
    }

    fn with(setup: impl FnOnce(&mut Fake), turns: usize) -> Fake {
        let mut store = vec![7; LS_SIZE];
        let mut lane = Fake::new(&mut store);
        setup(&mut lane);
        // SAFETY: the test's own store, on one thread, which outlives the view.
        let mut ls = unsafe { Ls::from_ptr(lane.store) };
        Q0.start(&mut ls, &mut lane);
        for _ in 0..turns {
            Q0.turn(&mut ls, &mut lane);
        }
        lane
    }

    #[test]
    fn a_clear_is_quadword_by_quadword() {
        for (from, size) in [
            (0x9000, 0x40),
            (0x9004, 0x20),
            (0, 0),
            (0x3_FFE0, 0x20),
            (0x3_FFE8, 0x40),
            (0x4_0010, 0x10),
        ] {
            let mut stores = [vec![7u8; LS_SIZE], vec![7u8; LS_SIZE]];
            // SAFETY: the test's own stores, on one thread, which outlive the views.
            let [mut a, mut b] = stores
                .each_mut()
                .map(|s| unsafe { Ls::from_ptr(s.as_mut_ptr()) });
            clear(&mut a, from, size);
            for at in (from..from + size).step_by(16) {
                b.set_q(at, Q([0; 4]));
            }
            assert!(stores[0] == stores[1], "{from:X}+{size:X}");
        }
    }

    #[test]
    fn each_lane_has_its_own_part_of_every_queue() {
        let mut store = vec![7; LS_SIZE];
        let mut lane = Fake::new(&mut store);
        let words = [
            0x5000, 0x580, 0x1000, 0x8000, 0x8800, 0x9000, 0x9800, 1, 0xA000, 0xF000,
        ];
        lane.set(0x4000, &words);
        lane.set(0x5000, &[0x42EC_1402]);
        // SAFETY: the test's own store, on one thread, which outlives the view.
        let mut ls = unsafe { Ls::from_ptr(lane.store) };
        let q = Queues::read(&mut ls, &mut lane, 0x4000, 3);
        let expected = Queues {
            queue: 0x1C00,
            done: 0x8180,
            pushed: 0x8980,
            slots: 0x9180,
            bell: 0x9980,
            headers: 0xA600,
        };
        assert_eq!(q, expected);
        assert_eq!((ls.w(BASE), ls.w(0)), (0x42EC_1402, 0xDEAD));
        assert_eq!(lane.moves[1], (cmd::GET, 0x5000, 0x580));
    }

    #[test]
    fn with_nothing_pushed_it_waits_for_the_bell() {
        let f = with(|_| (), 2);
        assert_eq!((f.waits, f.ran.len()), (2, 0));
        // The reservation is taken before the counts are read, or a push could be missed.
        assert_eq!(f.moves[1], (GETLLAR, Q0.bell, 128));
        assert_eq!(f.moves[2], (cmd::GET, Q0.pushed, 128));
        assert!(!f.moves.iter().any(|m| m.0 == PUTLLUC));
    }

    #[test]
    fn a_queued_job_is_loaded_run_and_counted_and_the_count_goes_round() {
        let f = with(
            |f| {
                f.set(Q0.done, &[255]);
                f.set(Q0.pushed, &[1]);
                f.set(Q0.queue + 4 * 255, &[0x3000]);
                f.set(Q0.queue, &[0x3040]);
                // More than one transfer can move.
                f.header(0x3000, 0x8000, 0x4010);
                f.header(0x3040, 0x7000, 0x20);
                f.set(0x8000, &[0xAAAA]);
                f.set(0x7000, &[0xBBBB]);
            },
            3,
        );
        assert_eq!(
            f.ran,
            [
                (0x4010, HEADER + 16, 0xAAAA, 0),
                (0x4010, HEADER + 16, 0xBBBB, 0)
            ]
        );
        assert!(f.moves.contains(&(cmd::GET, 0x8000, 0x4000)));
        assert!(f.moves.contains(&(cmd::GET, 0xC000, 0x10)));
        assert_eq!((f.w(Q0.done), f.waits), (1, 1));
        assert_eq!(f.w(0x300C), 0x40, "only a slot's job is marked finished");
    }

    #[test]
    fn a_slots_job_goes_first_and_is_marked_taken_then_finished() {
        let f = with(
            |f| {
                f.set(Q0.pushed, &[1]);
                f.set(Q0.pushed + 16, &[1]);
                f.set(Q0.queue, &[0x3000]);
                f.header(0x3000, 0x8000, 0x20);
                f.header(Q0.headers, 0x7000, 0x20);
                f.set(0x8000, &[0xAAAA]);
                f.set(0x7000, &[0xBBBB]);
            },
            2,
        );
        let images: Vec<u32> = f.ran.iter().map(|r| r.2).collect();
        assert_eq!(images, [0xBBBB, 0xAAAA]);
        assert_eq!(f.slot[0], 0xBEBE_BEBE);
        assert_eq!(f.w(Q0.headers + 12), 0x42);
        // The game's loop can go on from the registers after either job.
        assert_eq!(f.said, [(Q0.headers, !0), (0x3000, 0)]);
        assert_eq!(Queues::kept(|r| f.regs[r]), Q0);
        assert_eq!((f.regs[126], f.regs[82]), (BASE, 0));
        assert_eq!(f.regs[89..93], [0; 4]);
        assert_eq!((f.w(Q0.done), f.w(Q0.done + 16)), (1, 1));
    }

    /// A job there is Rust for is called with its header, counted and marked like any other, and
    /// nothing of its image is touched; the job after it is loaded as ever.
    #[test]
    fn a_job_with_rust_is_called_and_not_loaded() {
        let f = with(
            |f| {
                f.rust = Some(0x8000);
                f.set(Q0.pushed, &[2]);
                f.set(Q0.pushed + 16, &[1]);
                f.set(Q0.queue, &[0x3000, 0x3040]);
                f.header(Q0.headers, 0x8000, 0x20);
                f.header(0x3000, 0x8000, 0x20);
                f.header(0x3040, 0x7000, 0x20);
                f.set(0x3010, &[5, 6]);
                f.set(0x7000, &[0xBBBB]);
            },
            3,
        );
        assert_eq!(f.called.len(), 2);
        assert_eq!(f.called[0].1, 0xBEBE_BEBE, "a slot's job is taken first");
        assert_eq!(f.called[1].0.args[..2], [5, 6]);
        assert_eq!(f.w(Q0.headers + 12), 0x42);
        assert!(!f.moves.iter().any(|m| m.1 == 0x8000));
        assert_eq!(f.ran, [(0x4010, HEADER + 16, 0xBBBB, 0)]);
        assert_eq!((f.w(Q0.done), f.w(Q0.done + 16)), (2, 1));
    }

    #[test]
    fn a_slot_that_is_not_ready_doesnt_hold_up_the_queue() {
        let f = with(
            |f| {
                f.set(Q0.pushed, &[1]);
                f.set(Q0.pushed + 16, &[1]);
                f.set(Q0.slots + 12, &[5]);
                f.set(Q0.queue, &[0x3000]);
                f.header(0x3000, 0x8000, 0x20);
            },
            2,
        );
        assert_eq!((f.ran.len(), f.waits), (1, 1));
        assert_eq!((f.w(Q0.done), f.w(Q0.done + 16)), (1, 0));
    }
}
