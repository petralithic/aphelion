//! Straight-line PPU functions, run from their own instructions.
//!
//! The lifter emits a function with no branch but its calls and the final `blr`, made only of
//! the instructions [`step`] knows, as one call to `ppu_straight_run` when it is long enough
//! (`PS3RECOMP_STRAIGHT_MIN`, ps3recomp's `ppu_lifter.py`). In A Crack in Time those are the
//! generated Lua binding tables (tolua package opens): func_00051CE4 is 28,121 instructions
//! and 5,499 calls, about 28,000 lines of C that took six minutes to compile, and it runs once
//! per Lua state. Here it is read back from guest memory and run instruction by instruction,
//! its calls going to the lifted functions through the function table, its loads and stores
//! through the runtime's own accessors (so stores break reservations and notify the SPUs as
//! lifted stores do).
//!
//! The instruction set is the lifter's `_straight_ok` list, and the two must stay in step: an
//! instruction outside it stops the run with an error rather than guessing.

/// What a run needs from the guest: its registers, memory and the lifted functions.
pub trait Guest {
    fn gpr(&self, r: usize) -> u64;
    fn set_gpr(&mut self, r: usize, v: u64);
    fn fpr(&self, r: usize) -> u64;
    fn set_fpr(&mut self, r: usize, bits: u64);
    fn lr(&self) -> u64;
    fn set_lr(&mut self, v: u64);
    /// A big-endian load of `size` bytes (1, 2, 4 or 8), zero-extended.
    fn load(&mut self, ea: u32, size: u32) -> u64;
    /// A big-endian store of the low `size` bytes of `v`.
    fn store(&mut self, ea: u32, size: u32, v: u64);
    /// Calls the lifted function at `target`; false when there is none.
    fn call(&mut self, target: u32) -> bool;
}

/// Why a run stopped early.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    /// An instruction [`step`] doesn't know, at this address.
    Unknown { addr: u32, word: u32 },
    /// A call to an address with no lifted function.
    NoFunction { addr: u32, target: u32 },
    /// Past `end` without reaching the `blr`.
    NoReturn { end: u32 },
}

const BLR: u32 = 0x4E80_0020;

fn simm(w: u32) -> u64 {
    (w as u16 as i16) as i64 as u64
}

fn ds(w: u32) -> u64 {
    ((w & 0xFFFC) as u16 as i16) as i64 as u64
}

/// Runs the function at `[start, end)` to its `blr`.
pub fn run(g: &mut impl Guest, start: u32, end: u32) -> Result<(), Stop> {
    let mut pc = start;
    while pc < end {
        let w = g.load(pc, 4) as u32;
        if w == BLR {
            return Ok(());
        }
        step(g, pc, w)?;
        pc += 4;
    }
    Err(Stop::NoReturn { end })
}

/// One instruction other than the final `blr`.
pub fn step<G: Guest>(g: &mut G, pc: u32, w: u32) -> Result<(), Stop> {
    let d = ((w >> 21) & 31) as usize;
    let a = ((w >> 16) & 31) as usize;
    let b = ((w >> 11) & 31) as usize;
    // rA, or 0 for r0, as D-form addressing and addi read it.
    let base = |g: &G| if a == 0 { 0 } else { g.gpr(a) };
    let ea = |g: &G, off: u64| base(g).wrapping_add(off) as u32;
    let unknown = Err(Stop::Unknown { addr: pc, word: w });
    match w >> 26 {
        14 => g.set_gpr(d, base(g).wrapping_add(simm(w))), // addi (li)
        15 => g.set_gpr(d, base(g).wrapping_add(simm(w) << 16)), // addis (lis)
        24 => g.set_gpr(a, g.gpr(d) | u64::from(w & 0xFFFF)), // ori (nop)
        25 => g.set_gpr(a, g.gpr(d) | (u64::from(w & 0xFFFF) << 16)), // oris
        32 => {
            let v = g.load(ea(g, simm(w)), 4);
            g.set_gpr(d, v) // lwz
        }
        34 => {
            let v = g.load(ea(g, simm(w)), 1);
            g.set_gpr(d, v) // lbz
        }
        40 => {
            let v = g.load(ea(g, simm(w)), 2);
            g.set_gpr(d, v) // lhz
        }
        36 => g.store(ea(g, simm(w)), 4, g.gpr(d)), // stw
        38 => g.store(ea(g, simm(w)), 1, g.gpr(d)), // stb
        44 => g.store(ea(g, simm(w)), 2, g.gpr(d)), // sth
        48 => {
            // lfs: the single is widened to the register's double
            let bits = g.load(ea(g, simm(w)), 4) as u32;
            g.set_fpr(d, f64::from(f32::from_bits(bits)).to_bits())
        }
        50 => {
            let v = g.load(ea(g, simm(w)), 8);
            g.set_fpr(d, v) // lfd
        }
        52 => {
            // stfs: the double rounded to a single
            let s = f64::from_bits(g.fpr(d)) as f32;
            g.store(ea(g, simm(w)), 4, u64::from(s.to_bits()))
        }
        54 => g.store(ea(g, simm(w)), 8, g.fpr(d)), // stfd
        58 if w & 3 == 0 => {
            let v = g.load(ea(g, ds(w)), 8);
            g.set_gpr(d, v) // ld
        }
        62 if w & 3 == 0 => g.store(ea(g, ds(w)), 8, g.gpr(d)), // std
        62 if w & 3 == 1 && a != 0 => {
            // stdu: store, then rA takes the address
            let at = g.gpr(a).wrapping_add(ds(w));
            g.store(at as u32, 8, g.gpr(d));
            g.set_gpr(a, at)
        }
        30 if (w >> 2) & 7 == 0 && w & 1 == 0 => {
            // rldicl rA, rS, sh, mb
            let sh = ((w >> 11) & 31) | (((w >> 1) & 1) << 5);
            let mbf = (w >> 5) & 0x3F;
            let mb = ((mbf & 1) << 5) | (mbf >> 1);
            g.set_gpr(a, g.gpr(d).rotate_left(sh) & (u64::MAX >> mb))
        }
        31 if w & 1 == 0 => {
            let spr = ((w >> 16) & 31) | (((w >> 11) & 31) << 5);
            match (w >> 1) & 0x3FF {
                444 => g.set_gpr(a, g.gpr(d) | g.gpr(b)), // or (mr)
                339 if spr == 8 => {
                    let v = g.lr();
                    g.set_gpr(d, v) // mflr
                }
                467 if spr == 8 => g.set_lr(g.gpr(d)), // mtlr
                _ => return unknown,
            }
        }
        63 if (w >> 1) & 0x3FF == 72 && w & 1 == 0 => {
            let v = g.fpr(b);
            g.set_fpr(d, v) // fmr
        }
        18 if w & 3 == 1 => {
            // bl: LR is the next instruction, as the lifted call sets it
            let li = ((w & 0x03FF_FFFC) << 6) as i32 >> 6;
            let target = pc.wrapping_add(li as u32);
            g.set_lr(u64::from(pc + 4));
            if !g.call(target) {
                return Err(Stop::NoFunction { addr: pc, target });
            }
        }
        _ => return unknown,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Fake {
        gpr: [u64; 32],
        fpr: [u64; 32],
        lr: u64,
        mem: HashMap<u32, u8>,
        calls: Vec<(u32, u64, u64)>, // target, r3, lr at the call
    }

    impl Fake {
        fn code(&mut self, at: u32, words: &[u32]) {
            for (i, w) in words.iter().enumerate() {
                self.store(at + 4 * i as u32, 4, u64::from(*w));
            }
        }
    }

    impl Guest for Fake {
        fn gpr(&self, r: usize) -> u64 {
            self.gpr[r]
        }
        fn set_gpr(&mut self, r: usize, v: u64) {
            self.gpr[r] = v
        }
        fn fpr(&self, r: usize) -> u64 {
            self.fpr[r]
        }
        fn set_fpr(&mut self, r: usize, bits: u64) {
            self.fpr[r] = bits
        }
        fn lr(&self) -> u64 {
            self.lr
        }
        fn set_lr(&mut self, v: u64) {
            self.lr = v
        }
        fn load(&mut self, ea: u32, size: u32) -> u64 {
            (0..size).fold(0, |v, i| {
                (v << 8) | u64::from(*self.mem.get(&(ea + i)).unwrap_or(&0))
            })
        }
        fn store(&mut self, ea: u32, size: u32, v: u64) {
            for i in 0..size {
                self.mem.insert(ea + i, (v >> (8 * (size - 1 - i))) as u8);
            }
        }
        fn call(&mut self, target: u32) -> bool {
            self.calls.push((target, self.gpr[3], self.lr));
            target != 0xDEAD0
        }
    }

    // The opening and a call of func_00051CE4 (1.00), then a register restore and the blr.
    const PROLOGUE: [u32; 6] = [
        0xF821_FD31, // stdu r1,-0x2D0(r1)
        0x7CA8_02A6, // mflr r5
        0x7863_0020, // rldicl r3,r3,0,32 (clrldi)
        0xF8A1_02E0, // std r5,0x2E0(r1)
        0x7C6E_1B78, // mr r14,r3
        0x809E_8000, // lwz r4,-0x8000(r30)
    ];

    #[test]
    fn prologue_call_and_return() {
        let mut g = Fake::default();
        g.gpr[1] = 0x1000_0000;
        g.gpr[3] = 0xFFFF_FFFF_0001_2340;
        g.gpr[30] = 0x0080_8000;
        g.lr = 0x4444;
        g.store(0x0080_0000, 4, 0xABCD_0123);
        let mut code = PROLOGUE.to_vec();
        code.push(0x4BFF_FFE9); // bl -0x18: to 0x100 + 4*6 - 0x18
        code.push(0x6000_0000); // nop
        code.push(0xE8A1_02E0); // ld r5,0x2E0(r1)
        code.push(0x7CA8_03A6); // mtlr r5
        code.push(BLR);
        g.code(0x100, &code);
        assert_eq!(run(&mut g, 0x100, 0x100 + 4 * code.len() as u32), Ok(()));
        assert_eq!(g.gpr[1], 0x1000_0000 - 0x2D0, "stdu moved r1 down");
        assert_eq!(
            g.load(0x1000_0000 - 0x2D0, 8),
            0x1000_0000,
            "and stored the old r1"
        );
        assert_eq!(g.gpr[14], 0x0001_2340, "clrldi kept the low word");
        assert_eq!(g.gpr[4], 0xABCD_0123);
        assert_eq!(g.calls, vec![(0x100, 0x0001_2340, 0x100 + 4 * 7)]);
        assert_eq!(g.lr, 0x4444, "the saved LR comes back");
    }

    #[test]
    fn floats() {
        let mut g = Fake::default();
        g.gpr[30] = 0x2000;
        g.store(0x2010, 4, u64::from(1.5f32.to_bits()));
        // lfs f28,0x10(r30); fmr f1,f28; stfd f1,0x20(r30); stfs f1,0x28(r30)
        g.code(
            0x100,
            &[0xC39E_0010, 0xFC20_E090, 0xD83E_0020, 0xD03E_0028, BLR],
        );
        assert_eq!(run(&mut g, 0x100, 0x114), Ok(()));
        assert_eq!(f64::from_bits(g.fpr[1]), 1.5);
        assert_eq!(g.load(0x2020, 8), 1.5f64.to_bits());
        assert_eq!(g.load(0x2028, 4), u64::from(1.5f32.to_bits()));
    }

    #[test]
    fn stops_on_what_it_does_not_know() {
        let mut g = Fake::default();
        g.code(0x100, &[0x4182_0008, BLR]); // beq +8
        assert_eq!(
            run(&mut g, 0x100, 0x108),
            Err(Stop::Unknown {
                addr: 0x100,
                word: 0x4182_0008
            })
        );
        g.code(0x300, &[0x4800_0001, BLR]);
        assert_eq!(run(&mut g, 0x300, 0x308), Ok(()));
        g.code(0xDEAC0, &[0x4800_0011, BLR]); // bl +0x10 = 0xDEAD0, which has no function
        assert_eq!(
            run(&mut g, 0xDEAC0, 0xDEAC8),
            Err(Stop::NoFunction {
                addr: 0xDEAC0,
                target: 0xDEAD0
            })
        );
        g.code(0x400, &[0x6000_0000]);
        assert_eq!(
            run(&mut g, 0x400, 0x404),
            Err(Stop::NoReturn { end: 0x404 })
        );
    }
}
