//! The contact tests against shapes of simple parts, in Rust and lifted, on made-up parts: the
//! recorded commands never meet some kinds.

use super::Lifted;
use super::stub::overlay_at;
use aphelion_engine::jobs::narrow_shape::Query;
use aphelion_engine::jobs::simd::in_spu_mode;
use aphelion_engine::jobs::spu_ops::W;
use aphelion_engine::jobs::{narrow_near, narrow_shape};
use aphelion_engine::replay::{Job, Regs, ReplayMfc, default_dir, load_job};
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::ls::{LS_SIZE, Ls};

const DATA: u32 = 0x2_0000;
const RESULT: u32 = 0x2_4000;
const STACK: u32 = 0x3_8000;
const BOX: u32 = 4;
const SPHERE: u32 = 5;
const CAPSULE: u32 = 6;
const CYLINDER: u32 = 8;

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 24) as u32 % n
    }
    /// Within `m` of 0.
    fn f(&mut self, m: f32) -> f32 {
        (self.below(1 << 20) as f32 / (1 << 19) as f32 - 1.0) * m
    }
    fn v(&mut self, m: f32) -> [f32; 3] {
        [0; 3].map(|_| self.f(m))
    }
}

fn plus(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|k| a[k] + b[k])
}

fn word(v: [f32; 3], w: f32) -> W {
    [v[0], v[1], v[2], w].map(f32::to_bits)
}

/// A turned box's axes.
fn axes(g: &mut Rng) -> [[f32; 3]; 3] {
    let len = |v: [f32; 3]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
    let cross = |a: [f32; 3], b: [f32; 3]| {
        [(1, 2), (2, 0), (0, 1)].map(|(i, j)| a[i].mul_add(b[j], -(a[j] * b[i])))
    };
    let x = g.v(1.0);
    let z = cross(x, g.v(1.0));
    if g.below(4) == 0 || len(x) < 0.1 || len(z) < 0.1 {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    let (x, z) = (x.map(|k| k / len(x)), z.map(|k| k / len(z)));
    [x, cross(z, x), z]
}

/// Writes a shape of one to three parts, `some` of them of no length, and gives a path near them.
fn scene(ls: &mut Ls, g: &mut Rng, kind: u32, some: bool) -> [[f32; 3]; 2] {
    let n = 1 + g.below(3);
    ls.set_w(DATA + 128, 16 << 16 | n);
    let mut path = [g.v(3.0), g.v(3.0)];
    for i in 0..n {
        let part = DATA + 144 + 80 * i;
        ls.set_q(part, Q([kind << 24 | (i + 1) << 16, 0, 0x0100, 0]));
        let a = g.v(1.5);
        let half = [0; 3].map(|_| g.f(1.0).abs() + 0.05);
        if kind == BOX {
            for (k, axis) in axes(g).into_iter().enumerate() {
                ls.set_q(part + 16 * (k as u32 + 1), Q(word(axis, half[k])));
            }
            ls.set_q(part + 0x40, Q(word(a, 0.0)));
        } else {
            // Now and then thinner than the least radius, or with no length.
            let r = if g.below(8) == 0 { 0.0 } else { half[0] };
            let b = if some && g.below(8) == 0 {
                a
            } else {
                plus(a, g.v(2.0))
            };
            ls.set_q(part + 0x10, Q(word(a, r)));
            ls.set_q(part + 0x20, Q(word(b, r)));
            let on = |t: f32| [0, 1, 2].map(|k| (b[k] - a[k]).mul_add(t, a[k]));
            match g.below(12) {
                // Along the axis, on it or beside it, or from it.
                0 => path = [on(-2.0), on(3.0)],
                1 => {
                    let by = g.v(0.5);
                    path = [plus(on(-2.0), by), plus(on(3.0), by)];
                }
                2 => path[0] = on(0.5),
                3 => path[0] = a,
                _ => {}
            }
        }
        match g.below(12) {
            0 => path[1] = path[0],
            1 => path[0] = a,
            _ => {}
        }
    }
    path
}

/// One of the four tests.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Test {
    Segment,
    Sweep,
    Rest,
    Pass,
}

/// Each test on each kind gives the lifted code's result, word for word. Needs a recording, for
/// the job's lifted code to run on.
#[test]
fn a_shape_is_touched_as_the_lifted_code_does() {
    let (Some(rec), Some(mut lifted)) = (load_job(&default_dir(), Job::NpCmd), Lifted::new())
    else {
        eprintln!("no np-cmd recording or lifted code: skipped");
        return;
    };
    let p = lifted.ls();
    let mut bad = Vec::new();
    let tests = [
        (Test::Segment, 0x1_1080, 0x1_10B0),
        (Test::Sweep, 0x1_1F00, 0x1_1F30),
        (Test::Rest, 0x1_1280, 0x1_12B0),
        (Test::Pass, 0x1_1580, 0x1_15B0),
    ];
    for (test, base, entry) in tests {
        for kind in [BOX, SPHERE, CAPSULE, CYLINDER] {
            let mut g = Rng(0x9E37_79B9_7F4A_7C15 ^ u64::from(entry * 16 + kind));
            let (mut touched, mut stopped) = (0, 0);
            for k in 0..20_000 {
                // SAFETY: the context's own local store, which only this thread uses.
                let mut ls = unsafe {
                    p.write_bytes(0, LS_SIZE);
                    let overlay = overlay_at(base).expect("compiled in");
                    p.add(base as usize)
                        .copy_from_nonoverlapping(overlay.as_ptr(), overlay.len());
                    Ls::from_ptr(p)
                };
                // A segment on a cylinder of no length is hit wherever the lifted code's stack says.
                let [from, to] = scene(
                    &mut ls,
                    &mut g,
                    kind,
                    (test, kind) != (Test::Segment, CYLINDER),
                )
                .map(|v| word(v, 1.0));
                let radius = if g.below(16) == 0 {
                    0.0
                } else {
                    g.f(1.0).abs()
                };
                let far = [1.0, 0.7, 10.0][g.below(3) as usize];
                let q = Query {
                    from,
                    to,
                    radius: f32::to_bits(radius),
                    flags: 0,
                    groups: 0xFF,
                    mask: 1,
                    best: f32::to_bits(far),
                    result: RESULT,
                    data: DATA,
                    object: 0x1234,
                };
                for at in (RESULT..RESULT + 0x80).step_by(16) {
                    ls.set_q(at, Q([0x4040_0000; 4]));
                }
                ls.set_w(RESULT + 0x58, f32::to_bits(far));
                let own = ls.w(RESULT + 0x50);

                let start = lifted_store(p);
                let [r, flags, groups, mask, best] =
                    [q.radius, q.flags, q.groups, q.mask, q.best].map(|x| [x; 4]);
                let [result, data, object] = [q.result, q.data, q.object].map(|x| [x; 4]);
                let args = match test {
                    Test::Segment => {
                        vec![from, to, flags, groups, mask, best, result, data, object]
                    }
                    Test::Sweep => {
                        vec![from, to, r, flags, groups, mask, best, result, data, object]
                    }
                    Test::Rest => vec![from, r, flags, groups, mask, result, data, object],
                    Test::Pass => vec![from, to, r, flags, groups, mask, result, data, object],
                };
                let mut regs: Regs = [[0; 4]; 128];
                regs[1] = [STACK, 0, 0, 0];
                regs[3..3 + args.len()].copy_from_slice(&args);
                // SAFETY: as above.
                let mut mfc = unsafe { ReplayMfc::new(p, &rec.runs[0]) };
                let mut end = Ok(());
                in_spu_mode(|| end = lifted.call_at(Job::NpCmd, entry, &mut regs, &mut mfc));
                if let Err(e) = end {
                    stopped += 1;
                    assert!(stopped < 20, "{test:?} {kind} {k}: {e}");
                    continue;
                }
                let read =
                    |ls: &Ls| -> [W; 8] { std::array::from_fn(|i| ls.q(RESULT + 16 * i as u32).0) };
                let want = read(&ls);
                touched += u32::from(ls.w(RESULT + 0x50) != own);

                // SAFETY: as above.
                unsafe { p.copy_from_nonoverlapping(start.as_ptr(), LS_SIZE) };
                in_spu_mode(|| match test {
                    Test::Segment => narrow_shape::segment(&mut ls, entry, &q),
                    Test::Sweep => narrow_shape::sweep(&mut ls, entry, STACK, &q).expect("in Rust"),
                    Test::Rest => narrow_near::rest(&mut ls, entry, &q),
                    Test::Pass => narrow_near::pass(&mut ls, entry, STACK, &q).expect("in Rust"),
                });
                let got = read(&ls);
                if got != want {
                    bad.push((test, kind, k, got, want));
                }
            }
            let wrong = bad.iter().filter(|b| (b.0, b.1) == (test, kind)).count();
            eprintln!("{test:?} {kind}: {touched} touched, {stopped} stopped, {wrong} differ");
            assert!(touched > 1000, "{test:?} {kind} hardly touches anything");
        }
    }
    for (test, kind, k, got, want) in bad.iter().take(4) {
        eprintln!("{test:?} {kind} {k}:");
        for (i, (g, w)) in got
            .iter()
            .zip(want)
            .enumerate()
            .filter(|(_, (g, w))| g != w)
        {
            eprintln!("  {:02X}: {g:08X?}\n      {w:08X?}", 16 * i);
        }
    }
    assert!(bad.is_empty(), "{} differ", bad.len());
}

/// A copy of the store as it is.
fn lifted_store(p: *mut u8) -> Box<[u8; LS_SIZE]> {
    // SAFETY: the context's own local store, which nothing writes now.
    Box::new(unsafe { *p.cast() })
}
