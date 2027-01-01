//! The collision job's vertex transform (0x120) by itself against the lifted one: on every call in
//! the recorded narrow commands, and on made-up matrices, boxes and meshes.
//!
//! A run compares the whole local store and the registers a caller keeps (r0, r1, r3 and r80 to
//! r127).

use super::particles::Rng;
use super::stub::{Call, TRANSFORMS};
use super::{Lifted, recorded};
use aphelion_engine::jobs::narrow_mesh::transform;
use aphelion_engine::replay::{
    Bench, Job, Recording, Regs, ReplayMfc, Run, regs_bytes, with_spu_float_mode,
};
use perihelion_runtime::spu::ls::LS_SIZE;
use std::time::{Duration, Instant};

const AT: u32 = 0x120;
const SHUFFLES: usize = 0x10B00;
const MESH: u32 = 0x3_0000;
const MATRIX: u32 = 0x3_8000;
const OUT: u32 = 0x2_27A0;

/// A run that transfers nothing.
fn alone() -> Run {
    let regs = regs_bytes(&[[0; 4]; 128]);
    Run {
        index: 0,
        game_ns: 0,
        entry_regs: regs.clone(),
        entry: Vec::new(),
        xfers: Vec::new(),
        chans: Vec::new(),
        exit_regs: regs,
        exit: Vec::new(),
    }
}

/// The lifted function on the store at `p`, its Rust version switched off.
fn lifted(l: &mut Lifted, run: &Run, regs: &mut Regs) {
    // SAFETY: the context's own local store, on this thread.
    let mut mfc = unsafe { ReplayMfc::new(l.ls(), run) };
    l.call_at(Job::NpCmd, AT, regs, &mut mfc).unwrap();
}

/// Where the two versions first differ on `call`.
fn differ(l: &mut Lifted, run: &Run, (ls, regs): &Call) -> Option<String> {
    let p = l.ls();
    let store = |ls: &[u8]| {
        // SAFETY: the context's own local store, which nothing else uses now.
        unsafe { std::slice::from_raw_parts_mut(p, LS_SIZE) }.copy_from_slice(ls);
    };
    store(ls);
    let mut want = *regs;
    TRANSFORMS.set(Some(Vec::new()));
    lifted(l, run, &mut want);
    TRANSFORMS.set(None);
    let (mut got, mut have) = (ls.clone(), *regs);
    if !transform(got.as_mut_ptr(), &mut have) {
        return Some("not in Rust".into());
    }
    let kept = [0, 1, 3].into_iter().chain(80..128);
    if let Some(k) = kept.into_iter().find(|&k| have[k] != want[k]) {
        return Some(format!("r{k} {:08X?}, lifted {:08X?}", have[k], want[k]));
    }
    // SAFETY: as above.
    let want = unsafe { std::slice::from_raw_parts(p, LS_SIZE) };
    let at = (0..LS_SIZE).find(|&i| got[i] != want[i])? & !15;
    let (got, want) = (&got[at..at + 16], &want[at..at + 16]);
    Some(format!("{at:05X} {got:02X?}, lifted {want:02X?}"))
}

/// With `APH_TRANSFORM_TIME` (seconds): how long a call of each version takes on `calls`, in turns.
/// Needs `APH_NATIVE_NARROW=0` too, or the lifted function hands its work to the Rust one.
fn time(l: &mut Lifted, run: &Run, name: &str, calls: &[Call]) {
    const REPS: u32 = 40;
    let Ok(s) = std::env::var("APH_TRANSFORM_TIME") else {
        return;
    };
    let end = Instant::now() + Duration::from_secs_f32(s.parse().unwrap());
    let mut rounds: [Vec<f64>; 2] = Default::default();
    while Instant::now() < end || rounds[0].len() < 8 {
        let mut spent = [Duration::ZERO; 2];
        for (ls, regs) in calls {
            let first = rounds[0].len() % 2;
            for which in [first, 1 - first] {
                let p = l.ls();
                // SAFETY: the context's own local store, on this thread.
                unsafe { std::slice::from_raw_parts_mut(p, LS_SIZE) }.copy_from_slice(ls);
                let start = Instant::now();
                for _ in 0..REPS {
                    let mut regs = *regs;
                    if which == 0 {
                        lifted(l, run, &mut regs);
                    } else {
                        transform(p, &mut regs);
                    }
                    std::hint::black_box(&regs);
                }
                spent[which] += start.elapsed();
            }
        }
        for (all, t) in rounds.iter_mut().zip(spent) {
            all.push(t.as_nanos() as f64 / f64::from(REPS) / calls.len() as f64);
        }
    }
    let [a, b] = rounds.map(|mut r| {
        r.sort_by(f64::total_cmp);
        r[r.len() / 2]
    });
    println!(
        "time {name}: lifted {a:.0} ns, Rust {b:.0} ns, {:.2} times",
        a / b
    );
}

fn seeds() -> u64 {
    std::env::var("APH_CHANGED_SEEDS").map_or(500, |s| s.parse().unwrap())
}

fn recording() -> Option<(Recording, Lifted)> {
    let rec = recorded(Job::NpCmd)?;
    let lifted = Lifted::new();
    if lifted.is_none() {
        eprintln!("no lifted code: skipped");
    }
    Some((rec, lifted?))
}

#[test]
fn the_recorded_calls_match_the_lifted_ones() {
    let Some((rec, mut l)) = recording() else {
        return;
    };
    let none = alone();
    let (mut calls, mut vertices, mut bad, mut some) = (0, 0, Vec::new(), Vec::new());
    with_spu_float_mode(|| {
        for (i, run) in rec.runs.iter().enumerate() {
            let p = l.ls();
            // SAFETY: the context's own local store, on this thread.
            let (mut regs, mut mfc) =
                unsafe { (Bench::over(p).prepare(&rec, run), ReplayMfc::new(p, run)) };
            TRANSFORMS.set(Some(Vec::new()));
            // One that stops early (narrow.rs) has made its calls up to there.
            let _ = l.call(Job::NpCmd, &mut regs, &mut mfc);
            for call in TRANSFORMS.take().unwrap() {
                bad.extend(differ(&mut l, &none, &call).map(|why| format!("command {i}: {why}")));
                calls += 1;
                vertices += call.1[5][0];
                if calls % 37 == 1 && some.len() < 256 {
                    some.push(call);
                }
            }
        }
        time(&mut l, &none, "recorded", &some);
    });
    let n = rec.runs.len();
    eprintln!(
        "{n} commands, {calls} calls, {vertices} vertices, {} differ",
        bad.len()
    );
    assert!(bad.is_empty(), "{:?}", &bad[..bad.len().min(4)]);
    assert!(calls > 0);
}

/// What matrices and boxes are made of.
#[derive(Clone, Copy, Debug)]
enum Numbers {
    /// [`Rng::float`]'s: one in 60 is any word at all.
    Any,
    /// Never out of the host's range, as a mesh's.
    Ordinary,
    /// Whole numbers, zeros of both signs among them: places on the box's faces.
    Whole,
    /// Down to where products leave the normal numbers.
    Small,
    /// Up to where products leave the host's range.
    Large,
}

impl Numbers {
    fn one(self, g: &mut Rng, size: f32) -> u32 {
        let by = (g.next() % 100) as i32;
        let v = match self {
            Self::Any => return g.float(size),
            Self::Whole => {
                let v = (g.next() % (size as u32 + 1)) as f32;
                if by < 50 { v } else { -v }
            }
            _ => ((g.next() % 20001) as f32 / 10000.0 - 1.0) * size,
        };
        let by = match self {
            Self::Small => -by,
            Self::Large => by,
            _ => 0,
        };
        (v * 2f32.powi(by)).to_bits()
    }
}

/// Needs a recording, for the job's constants.
#[test]
fn made_up_meshes_match_the_lifted_ones() {
    let Some((rec, mut l)) = recording() else {
        return;
    };
    let shuffles = {
        let mut own = Bench::default();
        own.prepare(&rec, &rec.runs[0]);
        // SAFETY: the bench's own store, which nothing writes now.
        unsafe { std::slice::from_raw_parts(own.ls_ptr().add(SHUFFLES), 0x50) }.to_vec()
    };
    let none = alone();
    let mut wrong = 0;
    with_spu_float_mode(|| {
        use Numbers::{Any, Large, Ordinary, Small, Whole};
        for numbers in [Any, Ordinary, Whole, Small, Large] {
            let (mut bad, mut some) = (0, Vec::new());
            for seed in 0..seeds() {
                let mut g = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                let mut ls = vec![0; LS_SIZE];
                ls[SHUFFLES..SHUFFLES + 0x50].copy_from_slice(&shuffles);
                let mut put = |a: u32, x: u32| {
                    ls[a as usize..a as usize + 4].copy_from_slice(&x.to_be_bytes());
                };
                let size = [1.0, 20.0, 700.0][(g.next() % 3) as usize];
                let places = match numbers {
                    Whole => [0x0C00_0C00, 0x0C00_0000, 0x0C00][(g.next() % 3) as usize],
                    _ => !0,
                };
                for a in (MESH..MESH + 0x5000).step_by(4) {
                    put(a, g.next() & places);
                }
                for a in (MATRIX..MATRIX + 0x40).step_by(4) {
                    put(a, numbers.one(&mut g, size));
                }
                let mut regs: Regs = std::array::from_fn(|_| [0; 4].map(|_| g.next()));
                // Where the call returns to: no code's place, or the lifted run would end there.
                regs[0][0] = 0x3_FFF0;
                regs[1] = [0x3_F000, 0x1000, 0, 0];
                (regs[3][0], regs[4][0]) = (OUT, MESH + 0x10 * (g.next() % 9));
                (regs[5][0], regs[6][0]) = (1 + g.next() % 400, MATRIX);
                for k in [7, 8] {
                    regs[k] = [0; 4].map(|_| numbers.one(&mut g, size));
                }
                let call = (ls, regs);
                if let Some(why) = differ(&mut l, &none, &call) {
                    bad += 1;
                    if bad < 4 {
                        eprintln!("{numbers:?} seed {seed}: {why}");
                    }
                }
                if some.len() < 32 {
                    some.push(call);
                }
            }
            eprintln!("{numbers:?}: {bad} of {} differ", seeds());
            wrong += bad;
            time(&mut l, &none, &format!("{numbers:?}"), &some);
        }
    });
    assert_eq!(wrong, 0);
}
