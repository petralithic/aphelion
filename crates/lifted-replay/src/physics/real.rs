//! The physics job's passes on runs recorded in the game (`APH_REPLAY_DIR`,
//! docs/replay-benchmarks.md): each starts from the same local store in the original's code and
//! in Rust.

use super::*;
use aphelion_engine::jobs::fields::LockMfc;
use aphelion_engine::jobs::physics::load::{ENTRIES, FOUND, Heap, PAIR_ENTRIES, Pass, Tests};
use aphelion_engine::jobs::physics::{hits, islands, native, poses};
use aphelion_engine::replay::{Bench, Xfer};
use perihelion_runtime::spu::ls::Mfc;

/// What each collision pass is, by its function.
const PASSES: [(&str, u32); 8] = [
    ("planes", 0x1050),
    ("objects", 0x7920),
    ("bodies", 0x4750),
    ("shapes", 0x2FE0),
    ("marked", 0x61B0),
    ("world", 0x1FD8),
    ("solve", 0xDA10),
    ("poses", 0xB528),
];
/// The run's state and how much room the contacts take.
const STATE: u32 = 6528;
const CONTACTS: u32 = 0x9010;

/// The shape tests in the original's code, from the modules the pass brought.
struct Theirs<'a> {
    l: &'a mut Lifted,
    run: &'a Run,
}

impl Theirs<'_> {
    fn call(&mut self, ls: &Ls, entry: u32, args: [u32; 4], stack: u32) -> u32 {
        let mut regs = [[0; 4]; 128];
        regs[1] = [stack; 4];
        for (r, x) in (3..).zip(args) {
            regs[r] = [x; 4];
        }
        let entry = ls.w(entry);
        let p = self.l.ls();
        // SAFETY: the context's local store, on this thread. The tests move no data.
        let mut mfc = unsafe { ReplayMfc::new(p, self.run) };
        self.l
            .call_at(Job::Physics, entry, &mut regs, &mut mfc)
            .unwrap();
        assert_eq!(mfc.err, None);
        regs[3][0]
    }
}

impl Tests for Theirs<'_> {
    fn plane(&mut self, ls: &mut Ls, kind: u32, shape: u32, plane: u32, stack: u32) -> u32 {
        self.call(ls, ENTRIES + 4 * kind, [shape, plane, FOUND, 8], stack)
    }
    fn pair(&mut self, ls: &mut Ls, kinds: u32, [a, b]: [u32; 2], most: u32, stack: u32) -> u32 {
        self.call(ls, PAIR_ENTRIES + 4 * kinds, [a, b, FOUND, most], stack)
    }
}

/// Where each PUT went and how much it was.
fn sizes(puts: &[(u32, Vec<u8>)]) -> Vec<(u32, usize)> {
    puts.iter().map(|(at, b)| (*at, b.len())).collect()
}

/// The solver in the original's code.
struct Module<'l, 'a> {
    l: &'l mut Lifted,
    mfc: *mut ReplayMfc<'a>,
    solved: usize,
}

impl islands::Solver for Module<'_, '_> {
    fn solve(&mut self, ls: &mut Ls, _: &mut dyn LockMfc, module: u32, args: [u32; 9], stack: u32) {
        let mut regs = [[0; 4]; 128];
        regs[1] = [stack; 4];
        for (r, x) in (3..).zip(args) {
            regs[r] = [x; 4];
        }
        let entry = module + (u32::from(ls.h(module + 26)) << 2);
        self.solved += 1;
        // SAFETY: the pass's own transfers, which it doesn't use meanwhile.
        let mfc = unsafe { &mut *self.mfc };
        self.l
            .call_at(Job::Physics, entry, &mut regs, mfc)
            .unwrap_or_else(|e| {
                let start: Vec<_> = (0..24).map(|i| ls.w(module + 4 * i)).collect();
                panic!("the module at {module:05X} ({start:08X?}): {e}")
            });
    }
}

#[test]
fn passes_leave_the_contacts_the_lifted_ones_do() {
    let mut l = Lifted::new().expect("lifted code is compiled in");
    let Some(rec) = crate::recorded(Job::Physics).filter(|_| l.has(Job::Physics)) else {
        eprintln!("no recorded physics runs");
        return;
    };
    // SAFETY: the context's own local store, which outlives `b`.
    let mut b = unsafe { Bench::over(l.ls()) };
    let (mut wrong, mut found) = ([0; 8], [0; 8]);
    let (mut solved, mut unsolved) = (0, 0);
    with_spu_float_mode(|| {
        for run in &rec.runs {
            let entry = b.prepare(&rec, run);
            let p = b.ls_ptr();
            let brought = || Box::new(|_: u32, _: u32, _: &mut [u8]| {});
            // SAFETY: the bench's local store, on this thread.
            let ls = unsafe { &mut Ls::from_ptr(p) };
            // The job's opening: its heap, the state in it, and what it shares with the rest.
            let stack = entry[1][0].wrapping_sub(208);
            let mut mfc = unsafe { ReplayMfc::open(p, run, brought()) };
            let call = |l: &mut Lifted, mfc: &mut ReplayMfc, at: u32, args: [u32; 4]| {
                let mut regs = entry;
                regs[1] = [stack; 4];
                for (r, x) in (3..).zip(args) {
                    regs[r] = [x; 4];
                }
                l.call_at(Job::Physics, at, &mut regs, mfc)
                    .map(|()| regs[3][0])
            };
            call(&mut l, &mut mfc, 0x11040, [stack + 32, stack + 48, 0, 0]).unwrap();
            let (base, size) = (ls.w(stack + 32), ls.w(stack + 48));
            let used = call(&mut l, &mut mfc, 0x10928, [base, 0, 0, 0]).unwrap();
            let state = (base + used + 127) & !127;
            mfc.dma(ls, state, entry[3][0], STATE, 0, 0x40);
            mfc.dma(ls, 0x1_C390, entry[5][0], 480, 0, 0x40);
            mfc.dma(ls, 0x1_CA00, ls.w(state + 0x18AC), 112, 0, 0x40);
            call(&mut l, &mut mfc, 0xC4A0, [0x1_CA00, 0, 0, 0]).unwrap();
            let heap = stack + 64;
            for (i, x) in (0..).zip([state + STATE, size - STATE, 0]) {
                ls.set_w(heap + 4 * i, x);
            }
            ls.set_w(0x1_C380, 0);
            ls.set_w(0x1_C384, 329);
            let contacts = Heap(heap).take(ls, CONTACTS);

            let args = [state, heap, 0x1_CA00, contacts];
            for (i, (name, at)) in PASSES.into_iter().enumerate() {
                // A frame too short for a step never loads a solver.
                let solvers = [0x60, 0x68].map(|by| ls.w(0x1_CA00 + by));
                let loads = |x: &Xfer| !x.put && solvers.contains(&x.ea);
                if name == "solve" && !run.xfers.iter().any(loads) {
                    unsolved += 1;
                    continue;
                }
                // SAFETY: as above.
                let start = unsafe { *p.cast::<[u8; LS_SIZE]>() };
                let mut mfc = unsafe { ReplayMfc::open(p, run, brought()) };
                if let Err(e) = call(&mut l, &mut mfc, at, args) {
                    eprintln!("run {} {name}: {e}", run.index);
                    wrong[i] += 1;
                    break;
                }
                let puts = mfc.puts().to_vec();
                let after = unsafe { *p.cast::<[u8; LS_SIZE]>() };
                let n = ls.w(contacts + 4);
                found[i] += n;
                // SAFETY: as above.
                unsafe { *p.cast::<[u8; LS_SIZE]>() = start };
                let mut mfc = unsafe { ReplayMfc::open(p, run, brought()) };
                let pass = Pass {
                    state,
                    heap: Heap(heap),
                    contacts,
                    stack,
                };
                let mut tests = Theirs { l: &mut l, run };
                let with = [
                    Pass::planes,
                    Pass::objects,
                    Pass::bodies,
                    Pass::shapes,
                    Pass::marked,
                    Pass::world,
                ];
                let f = Fpu::current();
                match with.get(i) {
                    Some(with) => with(pass, ls, &mut mfc, f, &mut tests),
                    None if name == "solve" => {
                        let m = &raw mut mfc;
                        let mut solver = Module {
                            l: tests.l,
                            mfc: m,
                            solved: 0,
                        };
                        // SAFETY: only one of the two uses the transfers at a time.
                        let mfc = unsafe { &mut *m };
                        let heap = Heap(heap);
                        islands::solve(
                            ls,
                            mfc,
                            f,
                            state,
                            heap,
                            0x1_CA00,
                            contacts,
                            stack,
                            &mut solver,
                        );
                        solved += solver.solved;
                    }
                    None => poses::put_back(ls, &mut mfc, f, state, Heap(heap), stack),
                }
                let ours = mfc.puts().to_vec();
                // The state, the contacts, where the next goes, and the room that's left.
                let same = [
                    state..state + STATE,
                    contacts..contacts + 16 + 112 * n,
                    0x1_C380..0x1_C388,
                    heap..heap + 16,
                ];
                let got = unsafe { *p.cast::<[u8; LS_SIZE]>() };
                let other = same
                    .into_iter()
                    .flatten()
                    .find(|&a| got[a as usize] != after[a as usize]);
                if other.is_some() || puts != ours {
                    wrong[i] += 1;
                    if wrong[i] <= 3 {
                        let place = other.map(|a| a & !15);
                        let q = |s: &[u8; LS_SIZE]| place.map(|a| s[a as usize..][..16].to_vec());
                        eprintln!(
                            "run {} {name}: {n} contacts at {contacts:05X}, puts {:X?}, ours {:X?}; {place:05X?} {:02X?} ours {:02X?}",
                            run.index,
                            sizes(&puts),
                            sizes(&ours),
                            q(&after),
                            q(&got)
                        );
                    }
                }
                unsafe { *p.cast::<[u8; LS_SIZE]>() = after };
            }
        }
    });
    eprintln!("{solved} islands solved, {unsolved} runs without a solver");
    for (i, (name, _)) in PASSES.iter().enumerate() {
        eprintln!(
            "real {name}: {} of {} differ, {} contacts so far",
            wrong[i],
            rec.runs.len(),
            found[i]
        );
    }
    assert_eq!(wrong, [0; 8]);
}

#[test]
fn whole_runs_play_as_the_lifted_ones() {
    let mut l = Lifted::new().expect("lifted code is compiled in");
    let Some(rec) = crate::recorded(Job::Physics).filter(|_| l.has(Job::Physics)) else {
        eprintln!("no recorded physics runs");
        return;
    };
    // SAFETY: the context's own local store, which outlives `b`.
    let mut b = unsafe { Bench::over(l.ls()) };
    let (mut wrong, mut unlike) = (0, 0);
    with_spu_float_mode(|| {
        for run in &rec.runs {
            let mut go = |ours: bool| {
                let mut regs = b.prepare(&rec, run);
                let p = b.ls_ptr();
                let gets = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
                let seen = gets.clone();
                let note = move |ea: u32, lsa: u32, data: &mut [u8]| {
                    seen.borrow_mut().push((ea, lsa, data.len()));
                };
                // SAFETY: the bench's local store, on this thread.
                let mut mfc = unsafe { ReplayMfc::open(p, run, Box::new(note)) };
                let ended = if ours {
                    // SAFETY: as above.
                    let mut ls = unsafe { Ls::from_ptr(p) };
                    native::run(&mut ls, &regs, &mut mfc, Fpu::current(), &mut |_| {});
                    Ok(())
                } else {
                    l.call(Job::Physics, &mut regs, &mut mfc)
                };
                (ended, gets.take(), mfc.puts().to_vec())
            };
            let (ended, gets, puts) = go(false);
            let (_, our_gets, our_puts) = go(true);
            let theirs = run.xfers.iter().filter(|x| x.put && x.data.len() != 128);
            let same = |x: &Xfer, p: &(u32, Vec<u8>)| x.ea == p.0 && x.data[..] == p.1[..];
            let mine = puts.iter().filter(|p| p.1.len() != 128);
            unlike += usize::from(theirs.zip(mine).any(|(x, p)| !same(x, p)));
            if ended.is_ok() && gets == our_gets && puts == our_puts {
                continue;
            }
            wrong += 1;
            let get = (0..gets.len()).find(|&i| gets.get(i) != our_gets.get(i));
            let put = (0..puts.len()).find(|&i| puts.get(i) != our_puts.get(i));
            eprintln!(
                "run {}: {ended:?}; get {get:?} {:X?} ours {:X?}; put {put:?} {:X?} ours {:X?}",
                run.index,
                get.map(|i| gets[i]),
                get.and_then(|i| our_gets.get(i)),
                sizes(&puts),
                sizes(&our_puts)
            );
        }
    });
    eprintln!(
        "whole runs: {wrong} of {} differ, {unlike} went otherwise in the game",
        rec.runs.len()
    );
    assert_eq!(wrong, 0);
}

/// The module the game adds, on contacts made up: no recording has a body that touches anything.
#[test]
fn hits_are_noted_as_by_the_lifted_module() {
    const MODULE: (u32, u32) = (0xB3_8D00, 0x510);
    const ROOM: u32 = 0x2_0000;
    const CALLS: u32 = 0x2_1000;
    const CONTACTS: u32 = 0x2_2000;
    const STACK: u32 = 0x3_E000;
    const LISTS: u32 = 0x4000_0000;
    let mut l = Lifted::new().expect("lifted code is compiled in");
    let Some(rec) = crate::recorded(Job::Physics).filter(|_| l.has(Job::Physics)) else {
        eprintln!("no recorded physics runs");
        return;
    };
    // SAFETY: the context's own local store, which outlives `b`.
    let mut b = unsafe { Bench::over(l.ls()) };
    let Some(run) = rec
        .runs
        .iter()
        .find(|r| r.xfers.iter().any(|x| x.ea == MODULE.0))
    else {
        eprintln!("no run with the module");
        return;
    };
    let mut rng = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng >> 16) as u32
    };
    let (mut noted, mut most) = (0, 0);
    with_spu_float_mode(|| {
        for round in 0..4000 {
            let count = [0, 1, 2, 3, 40][round % 5] + u32::from(round % 7 == 0) * (next() % 200);
            // Few pairs of bodies, so that their contacts come in runs, and speeds round the least
            // and the hardest there are.
            let contacts: Vec<[u32; 28]> = (0..count)
                .map(|_| {
                    let mut c: [u32; 28] = std::array::from_fn(|_| next());
                    c[0] = next() % 3;
                    let speed = (next() % 64) as f32 - 56.0 + (next() % 4) as f32 / 4.0;
                    let odd = [0x8000_0000, 0xC080_0000, 0xC080_0001, 0xFFFF_FFFF];
                    c[23] = if next() % 8 == 0 {
                        odd[next() as usize % 4]
                    } else {
                        speed.to_bits()
                    };
                    c
                })
                .collect();
            let on = [0, 1, 200, 250, 255, 256, 400][next() as usize % 7];
            let list = next() % 2;
            let mut go = |ours: bool| {
                b.prepare(&rec, run);
                let p = b.ls_ptr();
                let given = Box::new(move |ea: u32, _: u32, data: &mut [u8]| {
                    if ea >= LISTS {
                        data.fill(0x5A);
                        data[..4].copy_from_slice(&u32::to_be_bytes(on));
                        data[4..8].copy_from_slice(&0x4100_0000_u32.to_be_bytes());
                    }
                });
                // SAFETY: the bench's local store, on this thread.
                let mut mfc = unsafe { ReplayMfc::open(p, run, given) };
                // SAFETY: as above.
                let mut ls = unsafe { Ls::from_ptr(p) };
                let at = 0x1_CD20;
                mfc.dma(&ls, at, MODULE.0, MODULE.1, 0, 0x40);
                let calls = [
                    0x1_0958, 0x1_0B58, 0x1_0AE8, ROOM, 1, 2, 3, 4, CONTACTS, 512, list,
                ];
                for (i, x) in (0..).zip(calls) {
                    ls.set_w(CALLS + 4 * i, x);
                }
                for (i, x) in (0..).zip([16, count, 0, 0]) {
                    ls.set_w(CONTACTS + 4 * i, x);
                }
                for (i, x) in (0..).zip(contacts.iter().flatten()) {
                    ls.set_w(CONTACTS + 16 + 4 * i, *x);
                }
                if ours {
                    hits::note(&mut ls, &mut mfc, Fpu::current(), CALLS, LISTS);
                } else {
                    let mut regs = [[0; 4]; 128];
                    regs[1] = [STACK; 4];
                    regs[3] = [CALLS; 4];
                    regs[4] = [LISTS; 4];
                    l.call_at(Job::Physics, at + 32, &mut regs, &mut mfc)
                        .unwrap();
                }
                let kept: Vec<u32> = (0..64).map(|i| ls.w(ROOM + 4 * i)).collect();
                (mfc.puts().to_vec(), kept)
            };
            let (theirs, ours) = (go(false), go(true));
            assert!(
                theirs == ours,
                "round {round}, {count} contacts, {on} on the list: {:X?} ours {:X?}",
                sizes(&theirs.0),
                sizes(&ours.0)
            );
            noted += theirs.0.len();
            most = most.max(theirs.0.len());
        }
    });
    eprintln!("hits: {noted} transfers alike, up to {most} a call");
    assert!(noted > 10_000);
}
