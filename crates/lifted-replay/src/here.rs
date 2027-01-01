//! The contact tests as the broad lane runs them itself, on the recorded narrow commands: each
//! from the store it was recorded with, and all of them one after another on one copy, as in the
//! game. Needs the recording (`APH_REPLAY_DIR`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use aphelion_engine::jobs::broad_cmd::Lane;
use aphelion_engine::jobs::contact_here::{Guest, Here, Store, Work};
use aphelion_engine::jobs::fields::LockMfc;
use aphelion_engine::jobs::narrow_cmd::{self, Ran};
use aphelion_engine::jobs::simd::in_spu_mode;
use aphelion_engine::replay::{Bench, Job, Recording, ReplayMfc, Run};
use perihelion_runtime::spu::ls::{LS_SIZE, Ls, Mfc, cmd};

/// The control line's address and the two item buffers' in the job's store, and its tests.
const LINE: u32 = 0x14F00;
const TESTS: u32 = 0x10C00;
/// Where the broad lane keeps the work items.
const ITEMS: u32 = 0x7700;

/// Main memory as a recorded run read it.
#[derive(Default)]
pub struct Reads {
    bytes: HashMap<u32, u8>,
    missing: Cell<Option<u32>>,
    /// What was read, and how much.
    made: RefCell<Vec<(u32, usize)>>,
}

impl Reads {
    fn of(run: &Run) -> Self {
        let mut bytes = HashMap::new();
        for x in run.xfers.iter().filter(|x| !x.put) {
            for (a, &b) in (x.ea..).zip(x.data.iter()) {
                bytes.entry(a).or_insert(b);
            }
        }
        Self {
            bytes,
            ..Self::default()
        }
    }
}

impl Guest for &Reads {
    fn read(&self, ea: u32, to: &mut [u8]) {
        self.made.borrow_mut().push((ea, to.len()));
        for (a, b) in (ea..).zip(to) {
            *b = self.bytes.get(&a).copied().unwrap_or_else(|| {
                self.missing.set(self.missing.get().or(Some(a)));
                0
            });
        }
    }
}

impl Guest for Reads {
    fn read(&self, ea: u32, to: &mut [u8]) {
        (&self).read(ea, to);
    }
}

/// What the broad lane writes to main memory.
#[derive(Default)]
struct Writes(Vec<(u32, Vec<u8>)>);

impl Mfc for Writes {
    fn dma(&mut self, ls: &Ls, lsa: u32, ea: u32, size: u32, _tag: u32, c: u32) {
        assert_eq!(c, cmd::PUT);
        self.0.push((ea, ls.bytes_at(lsa, size as usize)));
    }
    fn wait_all(&mut self, _: u32) {}
}

impl LockMfc for Writes {
    fn atomic_stat(&mut self) -> u32 {
        unreachable!("the control line stays out of it")
    }
    fn clock(&mut self) -> u32 {
        unreachable!("the job has no use for the clock")
    }
}

impl Lane for Writes {
    fn wait_for_line(&mut self) {
        unreachable!("the control line stays out of it")
    }
}

/// Where the reads a command made leave those it was recorded with, those from `window` left out: that
/// lane's store holds them. And what it was recorded reading twice, with other bytes the second time.
fn first_other_read(run: &Run, window: u32, made: &[(u32, usize)]) -> String {
    let far = |ea: u32| ea.wrapping_sub(window) as usize >= LS_SIZE;
    let gets = || run.xfers.iter().filter(|x| !x.put && x.data.len() != 128);
    let all: Vec<_> = gets().map(|x| (x.ea, x.data.len())).collect();
    let recorded: Vec<_> = all.iter().copied().filter(|x| far(x.0)).collect();
    let made: Vec<_> = made.iter().copied().filter(|x| x.1 != 128).collect();
    let n = recorded
        .iter()
        .zip(&made)
        .take_while(|(a, b)| a == b)
        .count();
    let near = |v: &[(u32, usize)]| {
        let from = n.saturating_sub(2).min(v.len());
        v[from..(n + 3).min(v.len())].to_vec()
    };
    let mut seen = HashMap::new();
    let changed: Vec<_> = gets()
        .filter(|x| {
            seen.insert(x.ea, x.data.to_vec())
                .is_some_and(|was| was != x.data.to_vec())
        })
        .map(|x| (x.ea, x.data.len()))
        .collect();
    let inside: Vec<_> = all.into_iter().filter(|x| !far(x.0)).collect();
    format!(
        "after {n} of {} reads: made {:X?}, recorded {:X?}; from the other lane's store at {window:X}: {inside:X?}; \
         changed: {changed:X?}",
        recorded.len(),
        near(&made),
        near(&recorded)
    )
}

/// The mesh in main memory that a command stops at in Rust, 0 for one that came with its item.
fn far_mesh(rec: &Recording, run: &Run) -> Option<u32> {
    // Its own: a command that stops half way leaves more changed than its recording says.
    let mut b = Bench::default();
    let regs = b.prepare(rec, run);
    let p = b.ls_ptr();
    // SAFETY: the bench's own local store, on this thread.
    let (mut mfc, mut ls) = unsafe { (ReplayMfc::new(p, run), Ls::from_ptr(p)) };
    let mut end = Ran::Not;
    in_spu_mode(|| {
        end = narrow_cmd::run_up_to(&mut ls, &mut mfc, regs[1][0], regs[3][0], u32::MAX);
    });
    matches!(end, Ran::Partly(_)).then(|| ls.w(ls.w(crate::narrow::DATA) + 0x2C))
}

/// One with a mesh in main memory goes to the lifted code, with nothing written; those after it go
/// on from the same copy.
#[test]
fn one_copy_runs_every_command_as_recorded() {
    let Some(rec) = crate::recorded(Job::NpCmd) else {
        eprintln!("no np-cmd recording: skipped");
        return;
    };
    let mut b = Bench::default();
    let mut store: Option<Store> = None;
    let mut tables = Vec::new();
    let (mut ran, mut far, mut several, mut bad) = (0, 0, 0, Vec::new());
    let mut told = 0;
    for (i, run) in rec.runs.iter().enumerate() {
        let regs = b.prepare(&rec, run);
        // SAFETY: the bench's own local store, on this thread.
        let now = unsafe { Ls::from_ptr(b.ls_ptr()) };
        let (r1, item, q) = (regs[1][0], regs[3][0], now.w(LINE));
        let table: Vec<u32> = (0..64).map(|k| now.w(TESTS + 4 * k)).collect();
        if !tables.contains(&table) {
            tables.push(table);
        }
        let buffers = [now.w(LINE + 0x0C), now.w(LINE + 0x10)];
        let own = Store {
            ls: now.snapshot(),
            r1,
        };
        let carried = store.take().unwrap_or_else(|| own.clone());
        assert_eq!(carried.r1, r1, "command {i}: another stack");

        // Its work items, back in the broad lane's store.
        let window = item.wrapping_sub(ITEMS);
        let mut outer = vec![0u8; LS_SIZE].into_boxed_slice();
        let mut items = Vec::new();
        for x in run
            .xfers
            .iter()
            .filter(|x| !x.put && x.data.len() == 16 && buffers.contains(&x.lsa) && x.ea >= item)
        {
            if !items.contains(&x.ea) {
                items.push(x.ea);
            }
        }
        // Whatever else it read there too, each as it first was.
        for x in run.xfers.iter().filter(|x| !x.put).rev() {
            let at = x.ea.wrapping_sub(window) as usize;
            if let Some(to) = outer.get_mut(at..at.saturating_add(x.data.len())) {
                to.copy_from_slice(&x.data);
            }
        }
        for (k, &ea) in (0..).zip(&items) {
            assert_eq!(ea, item + 16 * k, "command {i}: items out of order");
        }
        let line = run.xfers.iter().find(|x| !x.put && x.ea == q);
        let command = run
            .xfers
            .iter()
            .find(|x| !x.put && x.data.len() == 160)
            .expect("reads its command")
            .ea;
        assert!(line.is_some(), "command {i}: never read its line");

        let outer: Box<[u8; LS_SIZE]> = outer.try_into().expect("its size");
        let work = Work {
            command,
            window,
            items: item,
            count: items.len() as u32,
        };
        let want: Vec<_> = run
            .xfers
            .iter()
            .filter(|x| x.put && x.ea != q)
            .map(|x| (x.ea, x.data.to_vec()))
            .collect();
        let [alone, carried] = [own, carried].map(|mine| {
            let reads = Reads::of(run);
            let mut writes = Writes::default();
            let mut here = Here::new(Arc::new(mine), &reads);
            assert!(here.is_of(q, 0), "command {i}: another control line");
            let mut outer = outer.clone();
            let done = in_spu_mode(|| here.run(&mut Ls::new(&mut outer), &mut writes, work));
            store = Some(here.into_store());
            if !done {
                assert!(writes.0.is_empty(), "command {i} was given up too late");
                return None;
            }
            if let Some(a) = reads.missing.get() {
                if told < 6 {
                    let made = reads.made.borrow();
                    eprintln!(
                        "command {i}, test {}, {} items: {}",
                        now.w(0x14F78) >> 16,
                        items.len(),
                        first_other_read(run, window, &made)
                    );
                    told += 1;
                }
                bad.push((i, format!("reads {a:08X}, which the recorded one didn't")));
            }
            Some(writes.0)
        });
        let (Some(alone), Some(carried)) = (&alone, &carried) else {
            assert_eq!(alone, carried, "command {i}: only one of them ran");
            let mesh = far_mesh(&rec, run);
            assert!(
                mesh.is_some_and(|m| m != 0),
                "command {i} isn't in Rust: {mesh:X?}"
            );
            far += 1;
            continue;
        };
        several += u32::from(items.len() > 1);
        if *alone != want {
            bad.push((i, "differs from the recorded one".into()));
        }
        if *carried != want {
            bad.push((
                i,
                "something carries over from the commands before it".into(),
            ));
        }
        ran += 1;
    }
    eprintln!("{ran} commands on one copy, {several} with several items");
    eprintln!("{far} left to the lifted code for a mesh in main memory");
    let mut which: Vec<usize> = bad.iter().map(|b| b.0).collect();
    which.dedup();
    assert!(
        bad.is_empty(),
        "{} differ, {which:?}: {:?}",
        which.len(),
        &bad[..bad.len().min(6)]
    );
    assert!(several > 0, "no command had several items");
    assert_eq!(tables.len(), 1, "the job's tables change");
}
