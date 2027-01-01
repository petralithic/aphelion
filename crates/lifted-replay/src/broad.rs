//! The Rust pieces of the broad-phase collision job against the lifted functions they stand for,
//! on made-up commands over a recorded run's local store (which holds the job's image). Needs
//! that recording (`APH_REPLAY_DIR`).

use super::Lifted;
use super::here::Reads;
use aphelion_engine::jobs::broad_cmd::Contacts;
use aphelion_engine::jobs::fields::LockMfc;
use aphelion_engine::jobs::{broad_cmd, broad_dyn, broad_query};
use aphelion_engine::replay::{Bench, Job, Recording, Regs, ReplayMfc, Run};
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::{
    Q,
    ls::{LS_SIZE, Ls, Mfc},
};

const QUERY: u32 = 0xC800;
const COMMAND: u32 = 0xCA00;
const SPHERES: u32 = 0x2D400;
const ROWS: u32 = 0x20000;
const MAP: u32 = 0x24000;
const SCRATCH: u32 = 0x36000;

type Prepare = fn(&mut Ls, u32, u32) -> bool;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
    fn one_in(&mut self, n: u32) -> bool {
        self.next().is_multiple_of(n)
    }
    /// A float from -size to size, and now and then any word at all.
    fn float(&mut self, size: f32) -> u32 {
        if self.one_in(200) {
            return self.next();
        }
        (((self.next() % 20001) as f32 / 10000.0 - 1.0) * size).to_bits()
    }
}

/// The lifted code and the store both sides start from.
struct Pair {
    lifted: Lifted,
    regs: Regs,
    rec: Recording,
    start: Box<[u8; LS_SIZE]>,
}

impl Pair {
    fn new() -> Option<Self> {
        let mut lifted = Lifted::new()?;
        let rec = crate::recorded(Job::BpCmd)?;
        // SAFETY: the context's own local store, which outlives the bench.
        let mut b = unsafe { Bench::over(lifted.ls()) };
        let regs = b.prepare(&rec, &rec.runs[0]);
        // SAFETY: as above; read while nothing writes it.
        let start = Box::new(unsafe { *lifted.ls().cast::<[u8; LS_SIZE]>() });
        Some(Self {
            lifted,
            regs,
            rec,
            start,
        })
    }

    /// Runs the lifted function at `at` on `self.start`; returns r3 (None when it stopped at a
    /// transfer, which these runs have no recording of) and the store it left.
    fn lifted(&mut self, at: u32, args: [u32; 3]) -> (Option<u32>, Box<[u8; LS_SIZE]>) {
        let p = self.lifted.ls().cast::<[u8; LS_SIZE]>();
        // SAFETY: the context's local store, on this thread.
        unsafe { *p = *self.start };
        let mut run = self.rec.runs[0].clone();
        run.xfers.clear();
        run.chans.clear();
        // SAFETY: as above.
        let mut mfc = unsafe { ReplayMfc::new(p.cast(), &run) };
        let mut regs = self.regs;
        for (r, x) in regs[3..].iter_mut().zip(args) {
            *r = [x; 4];
        }
        let mut end = self.lifted.call_at(Job::BpCmd, at, &mut regs, &mut mfc);
        // The capsule test returns past its caller (0x6450's `bi r0`), to addresses that begin no
        // lifted function. The game's runtime interprets from there to the next one that does;
        // here is what those few instructions do.
        for (from, to) in [(0x5700, 0x5714), (0x561C, 0x562C), (0x19B8, 0x19C0)] {
            let Err(why) = &end else { break };
            if !why.contains(&format!("no lifted function ({from:#x})")) {
                continue;
            }
            if to != 0x19C0 {
                // SAFETY: as above.
                let n = unsafe { Ls::from_ptr(p.cast()) }.q(0x2D390).0;
                (regs[7], regs[6], regs[5]) = ([0x31C00; 4], n, [0x32400; 4]);
            }
            end = self.lifted.call_at(Job::BpCmd, to, &mut regs, &mut mfc);
        }
        // SAFETY: as above.
        (end.ok().map(|()| regs[3][0]), Box::new(unsafe { *p }))
    }

    /// The first address from `from` to `to` the two stores differ at.
    fn differs(a: &[u8; LS_SIZE], b: &[u8; LS_SIZE], from: u32, to: u32) -> Option<String> {
        let at = (from as usize..to as usize).find(|&i| a[i] != b[i])? & !3;
        Some(format!(
            "{at:05X}: {:x?}, lifted {:x?}",
            &a[at..at + 4],
            &b[at..at + 4]
        ))
    }
}

fn command(ls: &mut Ls, g: &mut Rng) {
    for o in (0x30..0x90).step_by(4) {
        let x = g.float(if o < 0x60 { 3000.0 } else { 20.0 });
        ls.set_w(COMMAND + o, x);
    }
    ls.set_w(COMMAND + 0x3C, g.float(5.0) & 0x7FFF_FFFF);
    if g.one_in(8) {
        // Nowhere to go, or a flat box.
        let q = ls.q(COMMAND + 0x40);
        ls.set_q(COMMAND + 0x50, q);
        ls.set_q(COMMAND + 0x70, Q([0; 4]));
    }
}

#[test]
fn a_command_is_prepared_as_the_lifted_code_does() {
    let Some(mut p) = Pair::new() else { return };
    let mut g = Rng(0x39D0);
    let sp = p.regs[1][0];
    let kinds: [(u32, Prepare); 4] = [
        (0x39D0, broad_query::line),
        (0x3AA8, broad_query::sphere),
        (0x3B58, broad_query::capsule),
        (0x3C60, broad_query::turned_box),
    ];
    let mut took = [0; 4];
    for round in 0..4000 {
        command(&mut Ls::new(&mut p.start), &mut g);
        for (k, (at, rust)) in kinds.into_iter().enumerate() {
            let (r3, want) = p.lifted(at, [QUERY, COMMAND, 0]);
            let mut got = p.start.clone();
            let took_it = rust(&mut Ls::new(&mut got), QUERY, COMMAND);
            assert_eq!(Some(u32::from(took_it)), r3, "round {round}, {at:X}");
            let diff = Pair::differs(&got, &want, 0, sp - 0x400);
            assert_eq!(diff, None, "round {round}, {at:X}");
            took[k] += u32::from(took_it);
        }
    }
    assert!(took.iter().all(|&n| n > 2000 && n < 4000), "{took:?}");
}

#[test]
fn a_query_finds_what_the_lifted_code_finds() {
    let Some(mut p) = Pair::new() else { return };
    let mut g = Rng(0x1908);
    let (mut added, mut items) = ([0; 4], 0);
    for round in 0..6000u32 {
        let kind = round % 4;
        let ls = &mut Ls::new(&mut p.start);
        let n = g.next() % 200;
        ls.set_w(0x2D390, n);
        for i in 0..n + 4 {
            for o in 0..3 {
                ls.set_w(SPHERES + 16 * i + 4 * o, g.float(12.0));
            }
            ls.set_w(SPHERES + 16 * i + 12, g.float(2.0) & 0x7FFF_FFFF);
        }
        for i in 0..100 {
            // IDs in any order, some of them twice.
            ls.set_w(0x31C00 + 4 * i, g.next() & 0x03FF_03FF);
        }
        for i in 0..64 {
            ls.set_w(0x32480 + 4 * i, g.next() & g.next() & g.next());
        }
        for i in 0..1024 {
            let row = [g.next(), g.next(), g.next() & 2, g.next() & 0x73];
            ls.set_q(ROWS + 16 * i, Q(row));
        }
        for i in 0..512 {
            let w = g.next();
            ls.set_w(
                MAP + 4 * i,
                if w & 0xF == 0 {
                    w | 0xFFFF
                } else {
                    w & 0x07FF_07FF
                },
            );
        }
        command(ls, &mut g);
        let flags = [0x1_0000, 0x2_0000, 0x4_0000, 0x8_0000, 0, 0, 0, 0];
        ls.set_w(COMMAND + 0x30, flags[g.next() as usize % 8]);
        ls.set_w(COMMAND + 0x34, g.next() & g.next() & g.next() & 0x70);
        ls.set_w(COMMAND + 0x1C, g.next() & 1);
        ls.set_w(COMMAND + 12, kind << 16 | g.next() & 0xFFFF);
        for o in (0x80..0xB0).step_by(4) {
            ls.set_w(QUERY + o, g.float(12.0));
        }
        for o in [0x8C, 0x9C] {
            ls.set_w(QUERY + o, g.float(4.0) & 0x7FFF_FFFF);
        }
        ls.set_q(QUERY + 0x20, Q([0x4010_0000, 0, 0, 0]));
        ls.set_w(QUERY + 0x4C, ROWS);
        ls.set_w(QUERY + 0x50, MAP);
        ls.set_q(QUERY + 0x70, Q([SCRATCH, 0, 0, 0x4000]));
        let first = if round.is_multiple_of(50) {
            1050
        } else {
            g.next() % 40
        };
        ls.set_w(0xCB00, first);

        // It stops at its message to the narrow job, which comes after all this compares.
        let (_, want) = p.lifted(0x1908, [QUERY, COMMAND, 0x32480]);
        let mut got = p.start.clone();
        let found = broad_dyn::query(&mut Ls::new(&mut got)).expect("a type with a query");
        for (from, to) in [(0xCB00, 0xCB04), (0xCB80, 0xDC00), (0x7700, 0xB900)] {
            let diff = Pair::differs(&got, &want, from, to);
            assert_eq!(diff, None, "round {round}, type {kind}, {found:?}");
        }
        added[kind as usize] += found.added;
        items += u32::from(found.items);
    }
    assert!(
        added.iter().all(|&n| n > 500) && items > 200,
        "{added:?} {items}"
    );
}

/// Whether a recorded command was handed over after its static search: the first line it wrote
/// then has items already.
fn searched_ahead(run: &Run) -> bool {
    let line = run.xfers.iter().find(|x| x.put && x.data.len() == 128);
    line.is_some_and(|x| x.data[4..8] != x.data[8..12])
}

/// Whole commands, as the game ran them: every transfer, what goes to main memory, and what the
/// next command finds in the local store. The recording has to be made with `APH_BP_PIPE=0`,
/// the order the replay has: after a search ahead, the lifted code writes the line once more than
/// this does. [`a_search_ahead_finds_the_same`] covers that order.
#[test]
fn a_command_does_what_the_recorded_one_did() {
    let Some(rec) = crate::recorded(Job::BpCmd) else {
        eprintln!("no bp-cmd recording: skipped");
        return;
    };
    if rec.runs.iter().any(searched_ahead) {
        eprintln!("the bp-cmd recording wasn't made with APH_BP_PIPE=0: skipped");
        return;
    }
    let mut b = Bench::default();
    let (mut ran, mut left, mut bad) = (0, 0, Vec::new());
    for (i, run) in rec.runs.iter().enumerate() {
        let regs = b.prepare(&rec, run);
        let p = b.ls_ptr();
        // SAFETY: the bench's own local store, on this thread.
        let mut mfc = unsafe { ReplayMfc::new(p, run) };
        // SAFETY: as above.
        let mut ls = unsafe { Ls::from_ptr(p) };
        let [r1, ea, mode] = [1, 3, 4].map(|r: usize| regs[r][0]);
        assert!(broad_cmd::supported(r1), "r1 {r1:x}");
        let contacts = Contacts::<Reads>::Lane;
        if !broad_cmd::run(&mut ls, &mut mfc, r1, ea, mode, contacts, Fpu::current()) {
            left += 1;
            continue;
        }
        ran += 1;
        let mut why = mfc.err.clone();
        if why.is_none() && mfc.unused() != 0 {
            why = Some(format!("{} transfers or reads not made", mfc.unused()));
        }
        // SAFETY: as above; nothing writes it now.
        let got = Box::new(unsafe { *p.cast::<[u8; LS_SIZE]>() });
        let want = b.expected(&rec, run);
        let n = ls.w(0xCB00);
        for (from, to) in [
            (QUERY, QUERY + 0x80),
            (COMMAND, COMMAND + 0xA0),
            (0xCB00, 0xCB04),
            (0xCB80, 0xCB80 + 4 * n),
            (0x7700, 0x7700 + 16 * n),
            (0xDE00, 0xDF00),
            (SPHERES, SPHERES + 0x4000),
        ] {
            why = why.or_else(|| Pair::differs(&got, want, from, to));
        }
        bad.extend(why.map(|w| (i, w)));
    }
    eprintln!("{ran} commands in Rust, {left} left to the lifted code");
    assert!(
        bad.is_empty(),
        "{} differ: {:?}",
        bad.len(),
        &bad[..bad.len().min(4)]
    );
    assert!(ran > 0);
}

/// Main memory as a recorded run first saw it, and a narrow lane that is done with its last
/// command as soon as someone waits for it.
struct Memory {
    bytes: std::collections::HashMap<u32, u8>,
    ls: *mut u8,
    line: u32,
    status: u32,
}

impl Memory {
    fn new(run: &Run, ls: *mut u8) -> Self {
        let mut bytes = std::collections::HashMap::new();
        for x in run.xfers.iter().filter(|x| !x.put) {
            for (a, &b) in (x.ea..).zip(x.data.iter()) {
                bytes.entry(a).or_insert(b);
            }
        }
        Self {
            bytes,
            ls,
            line: 0,
            status: 0,
        }
    }
    fn get(&mut self, lsa: u32, ea: u32, size: u32) {
        for i in 0..size {
            let b = *self.bytes.get(&(ea + i)).unwrap_or(&0);
            // SAFETY: the test's local store, on this thread, masked to it.
            unsafe { *self.ls.add((lsa + i) as usize & (LS_SIZE - 1)) = b };
        }
    }
}

impl Mfc for Memory {
    fn dma(&mut self, ls: &Ls, lsa: u32, ea: u32, size: u32, _tag: u32, c: u32) {
        match c {
            0xD0 => {
                self.line = ea;
                self.get(lsa, ea, size);
                self.status = 4;
            }
            0x44 => {
                for i in 0..size / 8 {
                    assert_eq!(ls.w(ea + 8 * i) >> 31, 0, "no stalls in this job");
                }
                let mut to = lsa;
                for i in 0..size / 8 {
                    let (n, from) = (ls.w(ea + 8 * i) & 0x7FFF, ls.w(ea + 8 * i + 4));
                    if n != 0 {
                        self.get((to & !15) | (from & 15), from, n);
                        to = (to & !15) + ((n + 15) & !15);
                    }
                }
            }
            0x40 => self.get(lsa, ea, size),
            0x20 | 0x22 | 0xB4 => {
                for i in 0..size {
                    let b = ls.bytes_at(lsa + i, 1)[0];
                    self.bytes.insert(ea + i, b);
                }
                self.status = 0;
            }
            _ => panic!("command {c:x}"),
        }
    }
    fn wait_all(&mut self, _: u32) {}
}

impl LockMfc for Memory {
    fn atomic_stat(&mut self) -> u32 {
        self.status
    }
    fn clock(&mut self) -> u32 {
        unreachable!("the job has no use for the clock")
    }
}

impl broad_cmd::Lane for Memory {
    fn wait_for_line(&mut self) {
        let low = self.bytes.get_mut(&(self.line + 3)).expect("a line");
        assert_ne!(*low & 0x20, 0, "waits for a lane that is free");
        *low &= !0x20;
    }
}

/// Searching while the narrow lane still works on the last command leaves everything as
/// searching after it does.
#[test]
fn a_search_ahead_finds_the_same() {
    let Some(rec) = crate::recorded(Job::BpCmd) else {
        eprintln!("no bp-cmd recording: skipped");
        return;
    };
    let mut b = Bench::default();
    for (i, run) in rec.runs.iter().enumerate() {
        let [after, ahead, busy] =
            [(false, false), (true, false), (true, true)].map(|(ahead, busy)| {
                let regs = b.prepare(&rec, run);
                let p = b.ls_ptr();
                // SAFETY: the bench's own local store, on this thread.
                let mut ls = unsafe { Ls::from_ptr(p) };
                let mut lane = Memory::new(run, p);
                if busy {
                    *lane.bytes.get_mut(&(ls.w(0xDE80) + 3)).expect("Q") |= 0x20;
                }
                let [r1, ea, mode] = [1, 3, 4].map(|r: usize| regs[r][0]);
                assert!(broad_cmd::run(
                    &mut ls,
                    &mut lane,
                    r1,
                    ea,
                    mode,
                    if ahead {
                        Contacts::<Reads>::LaneAfter
                    } else {
                        Contacts::Lane
                    },
                    Fpu::current()
                ));
                let n = ls.w(0xCB00);
                // SAFETY: as above.
                let left = unsafe { *p.cast::<[u8; LS_SIZE]>() };
                // The rest of the staging area and the stack are scratch.
                let kept = [
                    (0x7700, 16 * n),
                    (0xC800, 0x80),
                    (0xCA00, 0xA0),
                    (0xCB00, 4 * n + 0x80),
                    (0xDE00, 0x100),
                ]
                .map(|(at, len): (usize, u32)| left[at..at + len as usize].to_vec());
                b = Bench::default();
                (kept, lane.bytes)
            });
        assert!(after == ahead, "run {i}: ahead");
        assert!(after == busy, "run {i}: ahead of a busy lane");
    }
}
