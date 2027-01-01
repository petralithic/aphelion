//! `[half_step]` for Into the Nexus, whose jump keeps the pull's share and its own speed apart
//! (crates/engine/src/boot/half_step_apart.rs says how, and has the sum).
//!
//! The move loads the pull's share twice: for the way, and where he slides off something. Both
//! loads' results go through the engine. Two jump states add what the held button gains to the
//! jump's own speed, by the same code; the engine is told of the gain there, and the sum stays
//! the game's. Each address in game.toml is proven from the words around it.

use crate::game::{ApartStep, FrameCount};
use crate::half_step::{LFS, STFS, called, float, scales};
use crate::{Result, contains, insert_after_include};

/// Offsets in a movement object.
const PULL: u32 = 0x4D4;
const FASTEST_FALL: u32 = 0x4D8;
const SHARE: u32 = 0x608;
/// A jump state's player, and the player's movement object.
const PLAYER: u32 = 0x18;
const MOVEMENT: u32 = 0x1BD4;
/// The step in the game clock.
const STEP: u32 = 0xA4;

const LWZ: u32 = 32;
const STW: u32 = 36;

/// A place in the lifted code.
#[derive(Debug)]
pub(crate) struct Place {
    /// Its name in game.toml, and its address.
    pub(crate) what: &'static str,
    pub(crate) at: u32,
    /// The call after the load, or before the sum.
    call: String,
    /// The load, for one whose result goes through the engine.
    load: Option<String>,
    /// What goes in: after the load, or without one after the call.
    line: String,
}

/// The call back to `back`, as the lift has it.
fn call(back: u32, function: u32) -> String {
    format!("ctx->lr = 0x{back:08X}; func_{function:08X}(ctx);")
}

/// Finds the places in the executable (`word` reads it) and proves the table right. `starts` are
/// the lifted functions' addresses in order.
pub(crate) fn find(
    table: &ApartStep,
    clock: &FrameCount,
    starts: &[u32],
    word: impl Fn(u32) -> Option<u32>,
) -> Result<Vec<Place>> {
    // The words of the function that `a` is in.
    let function = |a: u32| -> Vec<(u32, u32)> {
        let next = starts.partition_point(|&s| s <= a);
        let (Some(&start), Some(&end)) = (
            next.checked_sub(1).and_then(|i| starts.get(i)),
            starts.get(next),
        ) else {
            return Vec::new();
        };
        let words = (start..end).step_by(4).filter_map(|a| Some((a, word(a)?)));
        words.collect()
    };
    let mut places = Vec::new();
    let mut loads = Vec::new();
    for (what, at) in [("load", table.load), ("contact", table.contact)] {
        let bad = |e: &str| Err(format!("half_step {what}: {e}: check game.toml"));
        let w = word(at).unwrap_or(0);
        let (operation, base, offset) = float(w);
        if (operation, offset, w >> 21 & 31) != (LFS, SHARE, 1) {
            return bad("no load of the pull's share into f1 there");
        }
        let next = (1..14).find_map(|i| {
            let a = at + 4 * i;
            Some((a, called(a, word(a)?)?))
        });
        let Some((from, target)) = next else {
            return bad("no call after it");
        };
        // fmuls f1, f1, fX, with the step in fX
        let by = (at + 4..from)
            .step_by(4)
            .filter_map(&word)
            .find_map(|w| (w & 0xFFFF_F83F == 0xEC21_0032).then_some(w >> 6 & 31));
        let step = |f: u32| {
            let loads_it = |&(_, w): &(u32, u32)| {
                let (operation, _, offset) = float(w);
                (operation, offset, w >> 21 & 31) == (LFS, STEP, f)
            };
            function(at).iter().any(loads_it)
        };
        let Some(by) = by.filter(|&f| step(f)) else {
            return bad("the share isn't multiplied by the step after it");
        };
        // fneg f1, f1: a slide takes the fall back
        if (word(from - 4) == Some(0xFC20_0850)) != (what == "contact") {
            return bad("the other one of the two loads");
        }
        loads.push((starts.partition_point(|&s| s <= at), base, by));
        places.push(Place {
            what,
            at,
            call: call(from + 4, target),
            load: Some(format!(
                "{{ uint32_t tmp = vm_read32(ctx->gpr[{base}] + 0x{SHARE:X}); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[1] = ftmp; }}"
            )),
            line: format!(
                "ctx->fpr[1] = aph_half_step_apart((uint32_t)ctx->gpr[{base}], ctx->fpr[1], 0x{:08X}, {});",
                clock.clock, clock.hz
            ),
        });
    }
    if loads[0] != loads[1] {
        return Err("half_step contact: not in load's function: check game.toml".into());
    }
    let pull: Vec<_> = function(table.pull)
        .iter()
        .map(|&(_, w)| float(w))
        .collect();
    let wanted = [
        (LFS, PULL),
        (LFS, FASTEST_FALL),
        (LFS, SHARE),
        (STFS, SHARE),
    ];
    if !(starts.binary_search(&table.pull).is_ok()
        && (0..32).any(|r| wanted.iter().all(|&(op, at)| pull.contains(&(op, r, at)))))
    {
        return Err("half_step pull: not the function that pulls: check game.toml".into());
    }
    for &at in &table.gains {
        let bad = |e: &str| Err(format!("half_step gains: {at:#X}: {e}: check game.toml"));
        // fmadds fS, f1, fX, fS: the gain, times its part of the frame, onto the speed
        let w = word(at).unwrap_or(0);
        if w & 0xFC1F_003F != 0xEC01_003A || w >> 21 & 31 != w >> 11 & 31 {
            return bad("no sum of the gain and the speed there");
        }
        let part = w >> 6 & 31;
        let from = at - 4;
        let scale = word(from).and_then(|w| called(from, w));
        let Some(scale) = scale.filter(|&f| scales(f, &word)) else {
            return bad("the call before it doesn't multiply by the step");
        };
        let words = function(at);
        let has = |op: u32, base: Option<u32>, offset: u32| {
            words.iter().any(|&(_, w)| {
                let (o, b, f) = float(w);
                (o, f) == (op, offset) && base.is_none_or(|base| base == b)
            })
        };
        // The state is the function's first argument, kept in the register the gain comes from.
        let state = words.iter().rev().find_map(|&(a, w)| {
            let (operation, base, _) = float(w);
            let near = a < from && a + 32 >= from && operation == LFS && w >> 21 & 31 == 1;
            near.then_some(base)
        });
        let kept = |&s: &u32| words.iter().any(|&(_, w)| w == 0x6060_0000 | s << 16);
        let Some(state) = state.filter(kept) else {
            return bad("the gain isn't loaded from the jump's state");
        };
        if !(has(LWZ, Some(state), PLAYER) && has(LWZ, None, MOVEMENT) && has(STW, None, SHARE)) {
            return bad("not in a function that starts a jump");
        }
        places.push(Place {
            what: "gains",
            at,
            call: call(at, scale),
            load: None,
            line: format!(
                "aph_half_step_gain((uint32_t)ctx->gpr[{state}], ctx->fpr[1] * ctx->fpr[{part}], 0x{:08X});",
                clock.clock
            ),
        });
    }
    Ok(places)
}

/// The places in one lifted file, in each function whose text has them: how many of each. The
/// lift has a function twice when it also starts one at the zeros before it.
pub(crate) fn patch(src: &mut Vec<u8>, places: &[Place]) -> Result<Vec<usize>> {
    let mut found = vec![0; places.len()];
    if !places.iter().any(|p| contains(src, p.call.as_bytes())) {
        return Ok(found);
    }
    let text = std::str::from_utf8(src).map_err(|e| e.to_string())?;
    let lines: Vec<&str> = text.lines().collect();
    let mut after = std::collections::BTreeMap::new();
    for (i, line) in lines.iter().enumerate() {
        for (place, found) in places.iter().zip(&mut found) {
            if !line.contains(&place.call) {
                continue;
            }
            let bad = |e: &str| Err(format!("half_step {}: {e}", place.what));
            let n = match &place.load {
                None => i,
                Some(load) => {
                    let near = lines[..i].iter().enumerate().rev().take(16);
                    let Some((n, _)) = near
                        .take_while(|(_, l)| !l.ends_with(':'))
                        .find(|(_, l)| l.trim() == load)
                    else {
                        return bad("the load isn't before its call in the lift");
                    };
                    n
                }
            };
            *found += 1;
            match lines.get(n + 1).map_or("", |l| l.trim()) {
                done if done == place.line => {}
                other if other.contains("aph_half_step") => {
                    return bad("patched from another table: lift it again");
                }
                _ => {
                    after.insert(n, &place.line);
                }
            }
        }
    }
    if after.is_empty() {
        return Ok(found);
    }
    let mut out = String::with_capacity(text.len() + 1024);
    for (i, line) in lines.iter().enumerate() {
        out += line;
        out.push('\n');
        if let Some(line) = after.get(&i) {
            out += &format!("        {line}\n");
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
extern \"C\" double aph_half_step_apart(uint32_t object, double share, uint32_t clock, uint32_t hz);
extern \"C\" void aph_half_step_gain(uint32_t state, double gained, uint32_t clock);
";

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const STARTS: [u32; 7] = [0x100, 0x200, 0x300, 0x400, 0x500, 0x600, 0x700];

    fn table() -> ApartStep {
        ApartStep {
            load: 0x108,
            contact: 0x140,
            pull: 0x200,
            gains: vec![0x334, 0x434],
        }
    }

    fn clock(clock: u32) -> FrameCount {
        FrameCount {
            clock,
            tick: 0x700,
            hz: 30,
            readers: Vec::new(),
        }
    }

    const fn call_to(from: u32, to: u32) -> u32 {
        0x4800_0001 | (to.wrapping_sub(from) & 0x03FF_FFFC)
    }

    /// The game's own words, at other addresses.
    fn program() -> BTreeMap<u32, u32> {
        BTreeMap::from([
            // lfs f30, 0xA4(r31)
            (0x100, 0xC3DF_00A4),
            (0x108, 0xC03D_0608),
            (0x10C, 0x309D_04B0),
            (0x114, 0xEC21_07B2),
            (0x124, call_to(0x124, 0x600)),
            (0x140, 0xC03D_0608),
            (0x144, 0x3863_B390),
            (0x160, 0xEC21_07B2),
            (0x164, 0xFC20_0850),
            (0x168, call_to(0x168, 0x600)),
            (0x200, 0xC03F_0608),
            (0x204, 0xC05F_04D4),
            (0x20C, 0xC05F_04D8),
            (0x220, 0xD03F_0608),
            (0x300, 0x607F_0000),
            (0x304, 0x807F_0018),
            (0x308, 0x8084_1BD4),
            (0x30C, 0x9064_0608),
            (0x320, 0xC03F_006C),
            (0x330, call_to(0x330, 0x500)),
            (0x334, 0xEFE1_FFBA),
            (0x400, 0x607F_0000),
            (0x404, 0x83DF_0018),
            (0x408, 0x83DE_1BD4),
            (0x40C, 0x907E_0608),
            (0x420, 0xC03F_007C),
            (0x430, call_to(0x430, 0x500)),
            (0x434, 0xEFC1_F7FA),
            (0x500, 0xC063_0004),
            (0x504, 0xEC43_00B2),
            (0x508, 0xEC22_0072),
            (0x50C, 0x4E80_0020),
        ])
    }

    fn found(program: &BTreeMap<u32, u32>, table: &ApartStep) -> Result<Vec<Place>> {
        find(table, &clock(0x9000), &STARTS, |a| program.get(&a).copied())
    }

    /// Each function as the lift has it, the first one twice.
    fn lift() -> String {
        let share = "        { uint32_t tmp = vm_read32(ctx->gpr[29] + 0x608); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[1] = ftmp; }\n";
        let moves = |name: &str| {
            format!(
                "void func_{name}(ppu_context* PPU_NOALIAS ctx) {{\nloc_00000104:\n{share}        ctx->fpr[1] = ppu_fp_single(ppu_fmul(ctx->fpr[1], ctx->fpr[30]));\n        ctx->lr = 0x00000128; func_00000600(ctx); DRAIN_TRAMPOLINE(ctx);\n{share}        ctx->fpr[1] = -ctx->fpr[1];\n        ctx->lr = 0x0000016C; func_00000600(ctx); DRAIN_TRAMPOLINE(ctx);\n        return;\n}}\n"
            )
        };
        format!(
            "#include \"ppu_recomp.h\"\n\n{}{}void func_00000300(ppu_context* PPU_NOALIAS ctx) {{\n        ctx->lr = 0x00000334; func_00000500(ctx); DRAIN_TRAMPOLINE(ctx);\n        ctx->fpr[31] = sum;\n}}\nvoid func_00000400(ppu_context* PPU_NOALIAS ctx) {{\n        ctx->lr = 0x00000434; func_00000500(ctx); DRAIN_TRAMPOLINE(ctx);\n        ctx->fpr[30] = sum;\n}}\n",
            moves("000000FC"),
            moves("00000100")
        )
    }

    #[test]
    fn every_copy_of_every_place_is_patched_once() {
        let places = found(&program(), &table()).unwrap();
        let mut src = lift().into_bytes();
        assert_eq!(patch(&mut src, &places).unwrap(), [2, 2, 1, 1]);
        let text = String::from_utf8(src.clone()).unwrap();
        let share = "ctx->fpr[1] = ftmp; }\n        ctx->fpr[1] = aph_half_step_apart((uint32_t)ctx->gpr[29], ctx->fpr[1], 0x00009000, 30);\n";
        assert_eq!(text.matches(share).count(), 4);
        for (back, part, sum) in [("334", 30, 31), ("434", 31, 30)] {
            let gain = format!(
                "0x00000{back}; func_00000500(ctx); DRAIN_TRAMPOLINE(ctx);\n        aph_half_step_gain((uint32_t)ctx->gpr[31], ctx->fpr[1] * ctx->fpr[{part}], 0x00009000);\n        ctx->fpr[{sum}] = sum;\n"
            );
            assert_eq!(text.matches(&gain).count(), 1, "{back}");
        }
        assert_eq!(text.matches("extern \"C\"").count(), 2);
        assert_eq!(patch(&mut src, &places).unwrap(), [2, 2, 1, 1]);
        assert!(src == text.into_bytes(), "a second time changes nothing");
        let word = |a: u32| program().get(&a).copied();
        let others = find(&table(), &clock(0x9100), &STARTS, word).unwrap();
        assert!(patch(&mut src, &others).is_err(), "another table");
        let mut other = b"#include \"ppu_recomp.h\"\n".to_vec();
        assert_eq!(patch(&mut other, &places).unwrap(), [0; 4]);
    }

    #[test]
    fn a_lift_without_the_load_is_refused() {
        let places = found(&program(), &table()).unwrap();
        for wrong in [
            lift().replace("+ 0x608", "+ 0x60C"),
            lift().replace("gpr[29]", "gpr[28]"),
            lift().replace(
                "        ctx->fpr[1] = -",
                "loc_00000144:\n        ctx->fpr[1] = -",
            ),
        ] {
            assert!(patch(&mut wrong.into_bytes(), &places).is_err());
        }
    }

    #[test]
    fn every_word_of_the_proof_is_needed() {
        assert!(found(&program(), &table()).is_ok());
        for a in program()
            .into_keys()
            .filter(|a| ![0x10C, 0x144].contains(a))
        {
            let mut p = program();
            p.insert(a, 0x6000_0000);
            assert!(found(&p, &table()).is_err(), "{a:#X}");
        }
    }

    #[test]
    fn a_wrong_table_is_refused() {
        let wrong = |change: fn(&mut ApartStep)| {
            let mut t = table();
            change(&mut t);
            found(&program(), &t).is_err()
        };
        assert!(!wrong(|_| ()));
        assert!(wrong(|t| (t.load, t.contact) = (t.contact, t.load)));
        assert!(wrong(|t| t.contact = t.load));
        assert!(wrong(|t| t.pull = 0x204));
        assert!(wrong(|t| t.pull = 0x300));
        assert!(wrong(|t| t.gains[1] = 0x430));
    }
}
