//! The whole particle job on runs recorded in the game (`APH_REPLAY_DIR`, docs/replay-benchmarks.md).

use super::*;
use aphelion_engine::jobs::particles::whole;
use aphelion_engine::replay::{Bench, default_dir, load_job};

/// Each run in the original's code and then in Rust, on the same recorded input: they send the
/// same bytes to main memory, in the same order.
#[test]
fn real_runs_play_as_the_lifted_ones() {
    let mut l = Lifted::new().expect("lifted code is compiled in");
    let Some(rec) = load_job(&default_dir(), Job::Particles).filter(|_| l.has(Job::Particles))
    else {
        eprintln!("no recorded particle runs");
        return;
    };
    // SAFETY: the context's own local store, which outlives `b`.
    let mut b = unsafe { Bench::over(l.ls()) };
    let (mut wrong, mut early, mut unlike) = (0, 0, 0);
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
                    whole::run(&mut ls, &regs, &mut mfc, Fpu::current());
                    Ok(())
                } else {
                    l.call(Job::Particles, &mut regs, &mut mfc)
                };
                let puts = mfc.puts().to_vec();
                // SAFETY: as above.
                let store = unsafe { std::slice::from_raw_parts(p, LS_SIZE) }.to_vec();
                (ended, gets.take(), puts, store, mfc.own_reads().to_vec())
            };
            let (ended, gets, puts, store, own) = go(false);
            let (_, our_gets, our_puts, our_store, our_own) = go(true);
            if own != our_own {
                early += 1;
                if early <= 3 {
                    let first = own.iter().zip(&our_own).position(|(a, b)| a != b);
                    let i = first.unwrap_or(own.len().min(our_own.len()));
                    eprintln!(
                        "run {}: {} reads of its own writes, ours {}: {:X?} ours {:X?}",
                        run.index,
                        own.len(),
                        our_own.len(),
                        own.get(i),
                        our_own.get(i)
                    );
                }
            }
            // What the lifted job wrote in the game itself, lock lines and effects' lines aside.
            let theirs = run.xfers.iter().filter(|x| x.put);
            unlike += usize::from(
                theirs
                    .zip(&puts)
                    .any(|(x, p)| x.data.len() != 128 && (x.ea != p.0 || x.data[..] != p.1[..])),
            );
            let dead = whole::dead(run.entry_regs()[1][0]);
            let other =
                (0..LS_SIZE).find(|&a| store[a] != our_store[a] && !dead.contains(&(a as u32)));
            let same_puts = puts.len() == our_puts.len()
                && puts.iter().zip(&our_puts).all(|(a, b)| {
                    // The time a run took is in an effect's line.
                    let timed = |i: usize| a.1.len() == 128 && (0x28..0x2C).contains(&i);
                    a.0 == b.0
                        && a.1.len() == b.1.len()
                        && (0..a.1.len()).all(|i| a.1[i] == b.1[i] || timed(i))
                });
            if same_puts && other.is_none() && ended.is_ok() {
                continue;
            }
            wrong += 1;
            if wrong > 4 {
                continue;
            }
            eprintln!(
                "run {}: {ended:?}, {} gets, ours {}; {} puts, ours {}",
                run.index,
                gets.len(),
                our_gets.len(),
                puts.len(),
                our_puts.len()
            );
            if let Some(a) = other {
                eprintln!(
                    "  {a:05X}: {:02X?} ours {:02X?}",
                    &store[a..a + 8],
                    &our_store[a..a + 8]
                );
            }
            let first = (0..gets.len().max(our_gets.len()))
                .find(|&i| gets.get(i) != our_gets.get(i))
                .unwrap_or(gets.len());
            for i in first.saturating_sub(3)..first + 3 {
                eprintln!("  get {i}: {:X?} ours {:X?}", gets.get(i), our_gets.get(i));
            }
            let first = (0..puts.len().max(our_puts.len()))
                .find(|&i| puts.get(i) != our_puts.get(i))
                .unwrap_or(puts.len());
            if let (Some(a), Some(b)) = (puts.get(first), our_puts.get(first)) {
                let words = |v: &[u8]| -> Vec<u32> {
                    let v = v.as_chunks::<4>().0;
                    v.iter().map(|w| u32::from_be_bytes(*w)).collect()
                };
                let both = words(&a.1).into_iter().zip(words(&b.1));
                for (i, (x, y)) in (0..).zip(both).filter(|(_, (x, y))| x != y).take(12) {
                    eprintln!("    +{:03X}: {x:08X} ours {y:08X}", 4 * i);
                }
            }
            let short = |p: Option<&(u32, Vec<u8>)>| p.map(|p| (p.0, p.1.len()));
            for i in first..first + 3 {
                eprintln!(
                    "  put {i}: {:X?} ours {:X?}",
                    short(puts.get(i)),
                    short(our_puts.get(i))
                );
            }
        }
    });
    eprintln!(
        "real runs: {wrong} of {} differ, {early} read their own writes at other times; {unlike} \
         went otherwise in the game",
        rec.runs.len()
    );
    assert_eq!((wrong, early), (0, 0));
}
