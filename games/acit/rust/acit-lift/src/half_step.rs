//! `[half_step]`: above the console's frame rate, jumps are as high as at that rate
//! (crates/engine/src/boot/half_step.rs says why they aren't by themselves, and has the sum).
//!
//! The game loads gravity's share of an object's speed, multiplies it by the frame's step in a
//! small function and adds that to the object's way. The load's result goes through the engine
//! first. game.toml names the load and the two functions that show it is the right one: the one
//! that lets gravity change the share, and the one that measures the speed after the move.

use crate::game::{FrameCount, HalfStep};
use crate::{Result, contains, insert_after_include};

/// Offsets in an object's movement data, the same in every game that has it.
const PUSH: u32 = 0x24;
const GRAVITY: u32 = 0x4C;
const FASTEST_FALL: u32 = 0x50;
const MEASURED_PUSH: u32 = 0x120;
const SHARE: u32 = 0x128;

pub(crate) const LFS: u32 = 48;
pub(crate) const STFS: u32 = 52;

/// The load as the lifted code has it.
#[derive(Debug)]
pub(crate) struct Move {
    /// The register with the movement data's address.
    base: u32,
    /// The call that multiplies the share by the step.
    call: String,
}

/// A float's load or store: its operation, base register and offset.
pub(crate) const fn float(w: u32) -> (u32, u32, u32) {
    (w >> 26, w >> 16 & 31, w & 0xFFFF)
}

/// Where the `bl` at `a` goes.
pub(crate) fn called(a: u32, w: u32) -> Option<u32> {
    let far = ((w & 0x03FF_FFFC) << 6).cast_signed() >> 6;
    (w & 0xFC00_0003 == 0x4800_0001).then(|| a.wrapping_add_signed(far))
}

/// Whether the function at `at` multiplies by the step it is given: lfs fX, 4(r3), two products,
/// return.
pub(crate) fn scales(at: u32, word: impl Fn(u32) -> Option<u32>) -> bool {
    let is = |i: u32, mask: u32, want: u32| word(at + 4 * i).is_some_and(|w| w & mask == want);
    is(0, 0xFC1F_FFFF, 0xC003_0004)
        && is(1, 0xFC00_F83F, 0xEC00_0032)
        && is(2, 0xFC00_F83F, 0xEC00_0032)
        && is(3, !0, 0x4E80_0020)
}

/// Finds the load in the executable (`word` reads it) and proves the table right. `starts` are
/// the lifted functions' addresses in order.
pub(crate) fn find(
    table: &HalfStep,
    starts: &[u32],
    word: impl Fn(u32) -> Option<u32>,
) -> Result<Move> {
    let bad = |e: &str| Err(format!("half_step {e}: check game.toml"));
    let load = word(table.load).unwrap_or(0);
    let (operation, base, offset) = float(load);
    if (operation, offset, load >> 21 & 31) != (LFS, SHARE, 1) {
        return bad("load: no load of gravity's share into f1 there");
    }
    // The call comes right after it, with at most a few register moves between.
    let call = (1..4).find_map(|i| {
        let a = table.load + 4 * i;
        Some((a + 4, called(a, word(a)?)?))
    });
    let Some((back, scale)) = call else {
        return bad("load: no call right after it");
    };
    if !scales(scale, &word) {
        return bad("load: the call after it doesn't multiply by the step");
    }
    // Whether a function has all of these on one base register.
    let has = |start: u32, wanted: &[(u32, u32)]| {
        let next = starts.partition_point(|&s| s <= start);
        let known = next > 0 && starts[next - 1] == start;
        let Some(&end) = starts.get(next).filter(|_| known) else {
            return false;
        };
        let words: Vec<_> = (start..end)
            .step_by(4)
            .filter_map(&word)
            .map(float)
            .collect();
        (0..32).any(|r| wanted.iter().all(|&(op, at)| words.contains(&(op, r, at))))
    };
    if !has(
        table.pull,
        &[
            (LFS, GRAVITY),
            (LFS, FASTEST_FALL),
            (LFS, SHARE),
            (STFS, SHARE),
        ],
    ) {
        return bad("pull: not the function that lets gravity change the share");
    }
    if !has(
        table.measure,
        &[(LFS, PUSH), (LFS, SHARE), (STFS, MEASURED_PUSH)],
    ) {
        return bad("measure: not the function that measures the push");
    }
    Ok(Move {
        base,
        call: format!("ctx->lr = 0x{back:08X}; func_{scale:08X}(ctx);"),
    })
}

/// The load in one lifted file, in each function whose text has it: how many.
pub(crate) fn patch(
    src: &mut Vec<u8>,
    table: &HalfStep,
    clock: &FrameCount,
    at: &Move,
) -> Result<usize> {
    if !contains(src, at.call.as_bytes()) {
        return Ok(0);
    }
    let text = std::str::from_utf8(src).map_err(|e| e.to_string())?;
    let load = format!(
        "{{ uint32_t tmp = vm_read32(ctx->gpr[{}] + 0x{SHARE:X}); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[1] = ftmp; }}",
        at.base
    );
    let lift = format!(
        "ctx->fpr[1] = aph_half_step((uint32_t)ctx->gpr[{}], ctx->fpr[1], 0x{:08X}, {}, {}.0f);",
        at.base, clock.clock, clock.hz, table.steepest
    );
    let lines: Vec<&str> = text.lines().collect();
    let mut after = Vec::new();
    let mut found = 0;
    for (i, _) in lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.contains(&at.call))
    {
        let near = lines[..i].iter().enumerate().rev().take(5);
        let Some((n, _)) = near
            .take_while(|(_, l)| !l.ends_with(':'))
            .find(|(_, l)| l.trim() == load)
        else {
            return Err("half_step: the load isn't before its call in the lift".into());
        };
        found += 1;
        match lines[n + 1].trim() {
            done if done == lift => {}
            other if other.contains("aph_half_step(") => {
                return Err("half_step: patched from another table: lift it again".into());
            }
            _ => after.push(n),
        }
    }
    if after.is_empty() {
        return Ok(found);
    }
    let mut out = String::with_capacity(text.len() + 256);
    for (i, line) in lines.iter().enumerate() {
        out += line;
        out.push('\n');
        if after.contains(&i) {
            out += &format!("        {lift}\n");
        }
    }
    *src = out.into_bytes();
    if !contains(src, DECL.as_bytes()) {
        *src = insert_after_include(src, DECL.as_bytes())?;
    }
    Ok(found)
}

const DECL: &str = "
/* aphelion: jumps as high as at the console's frame rate */
extern \"C\" double aph_half_step(uint32_t object, double share, uint32_t clock, uint32_t hz, float steepest);
";

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const TABLE: HalfStep = HalfStep {
        load: 0x104,
        pull: 0x200,
        measure: 0x300,
        steepest: 40,
        push: 0x100,
        wind_up: 0x200,
    };
    const STARTS: [u32; 5] = [0x100, 0x200, 0x300, 0x400, 0x500];

    /// lfs or stfs f1, `at`(r`base`)
    const fn memory(operation: u32, base: u32, at: u32) -> u32 {
        operation << 26 | 1 << 21 | base << 16 | at
    }

    fn program() -> BTreeMap<u32, u32> {
        BTreeMap::from([
            (0x104, memory(LFS, 30, SHARE)),
            (0x108, 0x6000_0000),
            (0x10C, 0x4800_0001 | (0x400 - 0x10C)),
            (0x200, memory(LFS, 31, GRAVITY)),
            (0x204, memory(LFS, 31, FASTEST_FALL)),
            (0x208, memory(LFS, 31, SHARE)),
            (0x20C, memory(STFS, 31, SHARE)),
            (0x300, memory(LFS, 30, PUSH)),
            (0x304, memory(LFS, 30, SHARE)),
            (0x308, memory(STFS, 30, MEASURED_PUSH)),
            // The words both games have.
            (0x400, 0xC003_0004),
            (0x404, 0xEC42_0032),
            (0x408, 0xEC22_0072),
            (0x40C, 0x4E80_0020),
        ])
    }

    fn found(program: &BTreeMap<u32, u32>) -> Result<Move> {
        find(&TABLE, &STARTS, |a| program.get(&a).copied())
    }

    const LIFT: &str = "#include \"ppu_recomp.h\"

void func_00000100(ppu_context* PPU_NOALIAS ctx) {
        { uint32_t tmp = vm_read32(ctx->gpr[30] + 0x128); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[1] = ftmp; }
        /* nop */;
        ctx->lr = 0x00000110; func_00000400(ctx); DRAIN_TRAMPOLINE(ctx);
        return;
}
";

    fn clock(clock: u32) -> FrameCount {
        FrameCount {
            clock,
            tick: 0x700,
            hz: 60,
            readers: Vec::new(),
        }
    }

    #[test]
    fn the_load_goes_through_the_engine_once() {
        let at = found(&program()).unwrap();
        let mut src = LIFT.as_bytes().to_vec();
        let mut run = |c: u32| patch(&mut src, &TABLE, &clock(c), &at).map(|n| (n, src.clone()));
        let (n, first) = run(0x9000).unwrap();
        assert_eq!(n, 1);
        let text = String::from_utf8(first.clone()).unwrap();
        let line = "ctx->fpr[1] = ftmp; }\n        ctx->fpr[1] = aph_half_step((uint32_t)ctx->gpr[30], ctx->fpr[1], 0x00009000, 60, 40.0f);\n        /* nop */;";
        assert_eq!(text.matches(line).count(), 1);
        assert_eq!(text.matches("extern \"C\"").count(), 1);
        assert_eq!(run(0x9000).unwrap(), (1, first), "a second time");
        assert!(run(0x9100).is_err(), "another table");
        let mut other = b"#include \"ppu_recomp.h\"\n".to_vec();
        assert_eq!(patch(&mut other, &TABLE, &clock(0x9000), &at), Ok(0));
    }

    #[test]
    fn a_lift_without_the_load_is_refused() {
        let at = found(&program()).unwrap();
        for wrong in [
            LIFT.replace("+ 0x128", "+ 0x12C"),
            LIFT.replace("gpr[30]", "gpr[29]"),
            LIFT.replace("        /* nop */;", "loc_00000108:"),
        ] {
            let mut src = wrong.into_bytes();
            assert!(patch(&mut src, &TABLE, &clock(0x9000), &at).is_err());
        }
    }

    #[test]
    fn every_word_of_the_proof_is_needed() {
        assert!(found(&program()).is_ok());
        for a in program().into_keys().filter(|a| *a != 0x108) {
            let mut p = program();
            p.insert(a, 0x6000_0000);
            assert!(found(&p).is_err(), "{a:#X}");
        }
        // The share kept in another object's data.
        let mut p = program();
        p.insert(0x20C, memory(STFS, 29, SHARE));
        assert!(found(&p).is_err());
    }
}
