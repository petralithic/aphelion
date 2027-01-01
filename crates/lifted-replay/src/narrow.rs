//! The narrow-phase command in Rust on the recorded commands, whole and left to the lifted code at
//! every step it can be. Needs the recording (`APH_REPLAY_DIR`).

use super::Lifted;
use aphelion_engine::jobs::narrow_cmd::{self, Ran};
use aphelion_engine::jobs::simd::in_spu_mode;
use aphelion_engine::replay::{Bench, Job, ReplayMfc};
use perihelion_runtime::spu::ls::{LS_SIZE, Ls};

/// Where the job keeps the address of the data of the item it tests.
pub const DATA: u32 = 0x14F14;

/// A bench that puts back the whole store at its first run: one that went wrong may have changed
/// more than its recording says.
fn whole(ls: *mut u8) -> Bench {
    // SAFETY: the context's own local store, which outlives the bench.
    unsafe { Bench::over(ls) }
}

/// Every recorded command through the Rust loop and the lifted one: the same transfers, as
/// recorded, and the same state of the job's own after them. One whose mesh is in main memory is
/// left to the lifted code at that test, and ends the same too.
#[test]
fn a_command_does_what_the_recorded_one_did() {
    let (Some(rec), Some(mut lifted)) = (crate::recorded(Job::NpCmd), Lifted::new()) else {
        eprintln!("no np-cmd recording or lifted code: skipped");
        return;
    };
    let p = lifted.ls();
    let (mut ran, mut handed, mut stopped, mut bad) = (0, [0; 3], 0, Vec::new());
    let mut far = 0;
    for (i, run) in rec.runs.iter().enumerate() {
        // A contact test can branch into the middle of its overlay, where no lifted function
        // starts: the game's runtime interprets from there, and the replay can't.
        let no_replay = |e: &str| e.contains("no lifted function");
        let mut regs = whole(p).prepare(&rec, run);
        // SAFETY: as above, on this thread.
        let mut mfc = unsafe { ReplayMfc::new(p, run) };
        let replayed = match lifted.call(Job::NpCmd, &mut regs, &mut mfc) {
            Ok(()) => {
                assert_eq!((&mfc.err, mfc.unused()), (&None, 0), "command {i}, lifted");
                true
            }
            Err(e) => {
                assert!(no_replay(&e), "command {i}, lifted: {e}");
                stopped += 1;
                false
            }
        };
        // SAFETY: as above; nothing writes it now.
        let want = Box::new(unsafe { *p.cast::<[u8; LS_SIZE]>() });
        // Whole in Rust, then left after no test, after one, and so on, until it is whole again.
        for most in [u32::MAX].into_iter().chain(0..) {
            let mut regs = whole(p).prepare(&rec, run);
            let called = regs;
            // SAFETY: as above, on this thread.
            let (mut mfc, mut ls) = unsafe { (ReplayMfc::new(p, run), Ls::from_ptr(p)) };
            let mut end = Ran::Not;
            // As the job's thread runs, which the tests' mesh kernels need.
            in_spu_mode(|| {
                end = narrow_cmd::run_up_to(&mut ls, &mut mfc, regs[1][0], regs[3][0], most);
            });
            let mut declined = false;
            let done = match end {
                Ran::Done => true,
                Ran::Not => panic!("command {i} isn't in Rust"),
                Ran::Partly(left) => {
                    if most == u32::MAX {
                        // Its mesh's address in main memory, 0 for one that came with the item.
                        let mesh = ls.w(ls.w(DATA) + 0x2C);
                        assert_ne!(mesh, 0, "command {i} was left at {:05X}", left.at);
                        declined = true;
                        far += 1;
                    }
                    left.enter(&mut ls, &mut regs);
                    let mut went = Ok(());
                    in_spu_mode(|| {
                        went = lifted.call_at(Job::NpCmd, left.at, &mut regs, &mut mfc);
                    });
                    match went {
                        Err(e) if no_replay(&e) && declined => {
                            stopped += 1;
                            break;
                        }
                        Err(e) if no_replay(&e) => continue,
                        Err(e) => bad.push((i, most, format!("{:05X}: {e}", left.at))),
                        Ok(()) => {
                            let step = [0xFB30, 0xFDF4, 0xFC90].iter().position(|&a| a == left.at);
                            handed[step.expect("one of its steps")] += 1;
                        }
                    }
                    let kept = |k: usize| regs[k] == called[k];
                    if let Some(k) = [0, 1].into_iter().chain(80..128).find(|&k| !kept(k)) {
                        bad.push((i, most, format!("r{k} isn't put back")));
                    }
                    false
                }
            };
            let mut why = mfc.err.clone();
            if why.is_none() && mfc.unused() != 0 {
                why = Some(format!("{} transfers or reads not made", mfc.unused()));
            }
            // SAFETY: as above; nothing writes it now.
            let got = Box::new(unsafe { *p.cast::<[u8; LS_SIZE]>() });
            why = why.or_else(|| {
                let result = ls.w(0x14F1C) as usize;
                let mut kept = (0x14F00..0x15080).chain(result..result + 0x80);
                let at = kept.find(|&i| replayed && got[i] != want[i])?;
                Some(format!(
                    "{at:05X}: {:02x}, lifted {:02x}",
                    got[at], want[at]
                ))
            });
            bad.extend(why.map(|w| (i, most, w)));
            if declined || (done && most != u32::MAX) {
                break;
            }
        }
        ran += 1;
    }
    eprintln!("{ran} commands in Rust, {stopped} the replay can't run lifted");
    eprintln!("{far} left to the lifted code for a mesh in main memory");
    eprintln!("left at a test, at the last of several, after them: {handed:?} runs");
    assert!(
        bad.is_empty(),
        "{} differ: {:?}",
        bad.len(),
        &bad[..bad.len().min(6)]
    );
    assert!(ran > 9 * stopped, "most can't be replayed");
    assert!(handed.iter().all(|&n| n > 0), "a step was never tried");
}
