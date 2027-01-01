//! The whole job in Rust: the modules it loads as it runs are the ones here.

use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::islands::Solver;
use super::load::{ENTRIES, FOUND, Heap, PAIR_ENTRIES, Tests};
use super::solver::Island;
use super::{hits, places, solver, touch, whole};
use crate::jobs::fields::LockMfc;
use crate::jobs::spu_ops::{Regs, W};

/// What a plane test, a pair test, a solver and a module of the game start with. The job knows
/// them only by where the game's settings say they are, so each is looked at before it's played.
const PLANES: [W; 3] = [
    [0x40FE_8019, 0x3400_C216, 0x4080_0011, 0x3400_8218],
    [0x4119_EB1C, 0x24FF_80D1, 0x24FE_80D5, 0x3400_4251],
    [0x40FE_B80B, 0x3400_820D, 0x4281_0195, 0x24FF_40D2],
];
const BOX_BOX: W = [0x4080_002C, 0x24FE_C0D4, 0x40FE_9854, 0x3400_8227];
const BALL_BOX: W = [0x4080_0016, 0x3400_4214, 0x4080_000D, 0x3400_8221];
const CAPSULE_BOX: W = [0x4080_0014, 0x3400_421F, 0x4080_000D, 0x3400_8221];
const BALL_BALL: W = [0x4281_018E, 0x3400_420C, 0x0400_0289, 0x3400_418D];
const BALL_CAPSULE: W = [0x4281_018E, 0x3400_420A, 0x411F_C011, 0x3400_820D];
const CAPSULE_CAPSULE: W = [0x411F_8031, 0x3400_8195, 0x411F_C02F, 0x3400_8212];
const SPEEDS: W = [0x408C_5A1D, 0x2400_4080, 0x4080_0C1E, 0x24FE_40D6];
const PLACES: W = [0x408C_5A17, 0x2400_4080, 0x4080_0C15, 0x24FE_C0D4];
const HITS: W = [0x0400_0209, 0x24FF_00D3, 0x0400_01D3, 0x24FE_80D5];

/// How many points a shape's test against a plane may leave.
const MOST: u32 = 8;

/// The modules update 1.20 has, and what is told how many contacts each step found.
struct Native<'a> {
    f: Fpu,
    touching: &'a mut dyn FnMut(u32),
}

fn expect(ls: &Ls, at: u32, start: W, what: &str) {
    let found = [0, 4, 8, 12].map(|by| ls.w(at.wrapping_add(by)));
    assert!(
        found == start,
        "the physics job's {what} at {at:05X} starts with {found:08X?}"
    );
}

fn entry(ls: &Ls, module: u32) -> u32 {
    module.wrapping_add(u32::from(ls.h(module.wrapping_add(26))) << 2)
}

impl Tests for Native<'_> {
    fn plane(&mut self, ls: &mut Ls, kind: u32, shape: u32, plane: u32, _: u32) -> u32 {
        let f = self.f;
        let at = ls.w(ENTRIES + 4 * kind);
        expect(ls, at, PLANES[kind as usize], "plane test");
        match kind {
            0 => touch::box_triangle(ls, shape, plane, FOUND, MOST, f),
            1 => touch::ball_triangle(ls, shape, plane, FOUND, f),
            _ => touch::capsule_triangle(ls, shape, plane, FOUND, f),
        }
    }

    fn pair(&mut self, ls: &mut Ls, kinds: u32, [a, b]: [u32; 2], most: u32, _: u32) -> u32 {
        let f = self.f;
        let at = ls.w(PAIR_ENTRIES + 4 * kinds);
        let is = |ls: &Ls, start| expect(ls, at, start, "pair test");
        // Four times one shape's kind and the other's: a ball is 0, a capsule 1 and a box 2. Either
        // way round it's the same test, and the shape of the lower kind is always `a`.
        match kinds {
            0 => {
                is(ls, BALL_BALL);
                touch::ball_ball(ls, a, b, FOUND, f)
            }
            1 | 4 => {
                is(ls, BALL_CAPSULE);
                touch::ball_capsule(ls, a, b, FOUND, f)
            }
            5 => {
                is(ls, CAPSULE_CAPSULE);
                touch::capsule_capsule(ls, a, b, FOUND, most, f)
            }
            2 | 8 => {
                is(ls, BALL_BOX);
                touch::ball_box(ls, a, b, FOUND, f)
            }
            6 | 9 => {
                is(ls, CAPSULE_BOX);
                touch::capsule_box(ls, a, b, FOUND, f)
            }
            10 => {
                is(ls, BOX_BOX);
                touch::box_box(ls, a, b, FOUND, most, f)
            }
            _ => panic!("no test of two shapes of kinds {kinds}"),
        }
    }
}

impl Solver for Native<'_> {
    fn solve(
        &mut self,
        ls: &mut Ls,
        mfc: &mut dyn LockMfc,
        module: u32,
        args: [u32; 9],
        stack: u32,
    ) {
        let [island, state, rows, modules, sizes, heap, calls, ..] = args;
        let it = Island {
            island,
            state,
            rows,
            modules,
            sizes,
            heap: Heap(heap),
            calls,
        };
        let at = entry(ls, module);
        if whole::mode(ls, state) == 1 {
            expect(ls, at, PLACES, "solver");
            places::solve(ls, mfc, self.f, it, stack);
        } else {
            expect(ls, at, SPEEDS, "solver");
            solver::solve(ls, mfc, self.f, it, stack);
        }
    }
}

impl whole::Modules for Native<'_> {
    fn touching(&mut self, contacts: u32) {
        (self.touching)(contacts);
    }

    fn added(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc, calls: u32, arg: u32, _: u32) {
        let module = ls.w(whole::ADDED);
        let at = entry(ls, module);
        expect(ls, at, HITS, "added module");
        hits::note(ls, mfc, self.f, calls, arg);
    }
}

/// The part of local store the job leaves different from the original's: what it works in, and its
/// stack. Nothing reads it once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    0x1_C380..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is where the frames fit.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= 0x3_F000 && r1 < 0x3_FFE0
}

/// The job as it is called (0xB288). `touching` is told how many contacts each step found.
pub fn run(ls: &mut Ls, gpr: &Regs, mfc: &mut dyn LockMfc, f: Fpu, touching: &mut dyn FnMut(u32)) {
    let from = [gpr[3][0], gpr[5][0]];
    whole::play(ls, mfc, f, gpr[1][0], from, &mut Native { f, touching });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::physics::load::pair_table;

    /// Each pair of kinds goes to the test the job's own table has for it, and no other start is
    /// taken there.
    #[test]
    fn every_pair_of_shapes_has_its_own_test() {
        let starts = [
            BALL_BALL,
            BALL_CAPSULE,
            BALL_BOX,
            CAPSULE_CAPSULE,
            CAPSULE_BOX,
            BOX_BOX,
        ];
        let mut mem = vec![0u8; 0x4_0000];
        // SAFETY: the store is as large as an SPU's and outlives `ls`.
        let ls = &mut unsafe { Ls::from_ptr(mem.as_mut_ptr()) };
        let at = std::array::from_fn(|i| 0x2_0000 + 0x100 * i as u32);
        for (to, start) in at.into_iter().zip(starts) {
            ls.set_q(to, perihelion_runtime::spu::Q(start));
        }
        pair_table(ls, at);
        for second in 0..3 {
            for first in 0..3 {
                let shapes = [0x3_0000, 0x3_0100];
                let mut native = Native {
                    f: Fpu::current(),
                    touching: &mut |_| {},
                };
                native.pair(ls, 4 * second + first, shapes, 8, 0);
            }
        }
    }
}
