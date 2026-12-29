//! The contact tests as the broad lane runs them itself, on the recorded narrow commands: each
//! from the store it was recorded with, and all of them one after another on one copy, as in the
//! game. Needs the recording (`APH_REPLAY_DIR`).

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;

use aphelion_engine::jobs::broad_cmd::Lane;
use aphelion_engine::jobs::contact_here::{Guest, Here, Store, Work};
use aphelion_engine::jobs::simd::in_spu_mode;
use aphelion_engine::replay::{Bench, Job, Run, default_dir, load_job};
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
            missing: Cell::new(None),
        }
    }
}

impl Guest for &Reads {
    fn read(&self, ea: u32, to: &mut [u8]) {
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

impl Lane for Writes {
    fn atomic_status(&mut self) -> u32 {
        unreachable!("the control line stays out of it")
    }
    fn wait_for_line(&mut self) {
        unreachable!("the control line stays out of it")
    }
}

#[test]
fn one_copy_runs_every_command_as_recorded() {
    let Some(rec) = load_job(&default_dir(), Job::NpCmd) else {
        eprintln!("no np-cmd recording: skipped");
        return;
    };
    let mut b = Bench::default();
    let mut store: Option<Store> = None;
    let mut tables = Vec::new();
    let (mut ran, mut several, mut bad) = (0, 0, Vec::new());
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
                let at = x.ea.wrapping_sub(window) as usize;
                outer[at..at + 16].copy_from_slice(&x.data);
            }
        }
        for (k, &ea) in (0..).zip(&items) {
            assert_eq!(ea, item + 16 * k, "command {i}: items out of order");
        }
        several += u32::from(items.len() > 1);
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
            assert!(done, "command {i} went to the lifted code");
            store = Some(here.into_store());
            if let Some(a) = reads.missing.get() {
                bad.push((i, format!("reads {a:08X}, which the recorded one didn't")));
            }
            writes.0
        });
        if alone != want {
            bad.push((i, "differs from the recorded one".into()));
        }
        if carried != want {
            bad.push((
                i,
                "something carries over from the commands before it".into(),
            ));
        }
        ran += 1;
    }
    eprintln!("{ran} commands on one copy, {several} with several items");
    assert!(
        bad.is_empty(),
        "{} differ: {:?}",
        bad.len(),
        &bad[..bad.len().min(6)]
    );
    assert!(several > 0, "no command had several items");
    assert_eq!(tables.len(), 1, "the job's tables change");
}
