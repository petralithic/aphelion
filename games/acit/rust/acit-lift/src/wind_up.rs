//! `[half_step]`'s `push`: a jump's push grows as long as on the console
//! (crates/engine/src/boot/wind_up.rs says why it doesn't by itself, and has the sum).
//!
//! The function that lets the push grow loads the jump's time and the limit it grows to. The
//! limit goes through the engine first. game.toml names that function and the one that ends the
//! wind-up, which shows that the state is the one the engine knows.

use crate::game::{FrameCount, HalfStep};
use crate::half_step::{LFS, STFS, float};
use crate::{Result, contains, insert_after_include};

/// Offsets in a jump's state.
const TIME: u32 = 0xC;
const FIRST_PUSH: u32 = 0x20;
const RATE: u32 = 0x28;
const LIMIT: u32 = 0x2C;
const OVER: u32 = 0x48;
/// The game clock's time, which the end of the wind-up stores.
const NOW: u32 = 0xB4;

/// The limit's load as the lifted code has it.
#[derive(Debug)]
pub(crate) struct Limit {
    /// The function, and the load's registers: the state's address and the result.
    function: u32,
    base: u32,
    to: u32,
}

/// Finds the load in the executable (`word` reads it) and proves the table right. `starts` are
/// the lifted functions' addresses in order.
pub(crate) fn find(
    table: &HalfStep,
    starts: &[u32],
    word: impl Fn(u32) -> Option<u32>,
) -> Result<Limit> {
    let words = |start: u32| -> Option<Vec<u32>> {
        let i = starts.binary_search(&start).ok()?;
        Some(
            (start..*starts.get(i + 1)?)
                .step_by(4)
                .filter_map(&word)
                .collect(),
        )
    };
    let bad = |e: &str| Err(format!("half_step {e}: check game.toml"));
    let push = words(table.push).unwrap_or_default();
    let limits: Vec<_> = push
        .iter()
        .map(|&w| (float(w), w >> 21 & 31))
        .filter(|((operation, _, at), _)| (*operation, *at) == (LFS, LIMIT))
        .collect();
    let [((_, base, _), to)] = limits[..] else {
        return bad("push: not one load of the limit there");
    };
    let loads = |at: u32| push.iter().any(|&w| float(w) == (LFS, base, at));
    if ![TIME, FIRST_PUSH, RATE].into_iter().all(loads) {
        return bad("push: not the function that lets the push grow");
    }
    let wind_up = words(table.wind_up).unwrap_or_default();
    let has = |operation: u32, at: Option<u32>| {
        wind_up
            .iter()
            .map(|&w| float(w))
            .any(|(o, _, a)| o == operation && at.is_none_or(|x| x == a))
    };
    if !(has(LFS, Some(OVER)) && has(LFS, Some(NOW)) && has(STFS, None)) {
        return bad("wind_up: not the function that ends the wind-up");
    }
    Ok(Limit {
        function: table.push,
        base,
        to,
    })
}

/// The load in one lifted file, if the function is there: how many.
pub(crate) fn patch(src: &mut Vec<u8>, clock: &FrameCount, at: &Limit) -> Result<usize> {
    let head = format!(
        "void func_{:08X}(ppu_context* PPU_NOALIAS ctx) {{",
        at.function
    );
    if !contains(src, head.as_bytes()) {
        return Ok(0);
    }
    let text = std::str::from_utf8(src).map_err(|e| e.to_string())?;
    let load = format!(
        "{{ uint32_t tmp = vm_read32(ctx->gpr[{}] + 0x{LIMIT:X}); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[{}] = ftmp; }}",
        at.base, at.to
    );
    let later = format!(
        "ctx->fpr[{0}] = aph_push_limit((uint32_t)ctx->gpr[{1}], ctx->fpr[{0}], 0x{2:08X}, {3});",
        at.to, at.base, clock.clock, clock.hz
    );
    let mut out = String::with_capacity(text.len() + 256);
    let (mut inside, mut found, mut done) = (false, 0, false);
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        inside = line == head || inside && line != "}";
        out += line;
        out.push('\n');
        if !(inside && line.trim() == load) {
            continue;
        }
        found += 1;
        match lines.peek().map_or("", |l| l.trim()) {
            next if next == later => done = true,
            next if next.contains("aph_push_limit(") => {
                return Err("half_step: patched from another table: lift it again".into());
            }
            _ => out += &format!("        {later}\n"),
        }
    }
    if found != 1 {
        return Err(format!(
            "half_step push: {found} loads of the limit in the lift"
        ));
    }
    if !done {
        *src = out.into_bytes();
        if !contains(src, DECL.as_bytes()) {
            *src = insert_after_include(src, DECL.as_bytes())?;
        }
    }
    Ok(found)
}

const DECL: &str = "
/* aphelion: a jump's push grows as long as on the console */
extern \"C\" double aph_push_limit(uint32_t state, double limit, uint32_t clock, uint32_t hz);
";

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const TABLE: HalfStep = HalfStep {
        load: 0,
        pull: 0,
        measure: 0,
        steepest: 40,
        push: 0x100,
        wind_up: 0x200,
    };
    const STARTS: [u32; 3] = [0x100, 0x200, 0x300];

    /// lfs or stfs f`f`, `at`(r`base`)
    const fn memory(operation: u32, f: u32, base: u32, at: u32) -> u32 {
        operation << 26 | f << 21 | base << 16 | at
    }

    /// The words both games have, without the ones between.
    fn program() -> BTreeMap<u32, u32> {
        BTreeMap::from([
            (0x100, memory(LFS, 12, 31, TIME)),
            (0x104, memory(LFS, 13, 31, LIMIT)),
            (0x108, memory(LFS, 1, 31, RATE)),
            (0x10C, memory(LFS, 31, 31, FIRST_PUSH)),
            (0x200, memory(LFS, 0, 31, OVER)),
            (0x204, memory(LFS, 1, 9, NOW)),
            (0x208, memory(STFS, 1, 29, 4)),
        ])
    }

    fn found(program: &BTreeMap<u32, u32>) -> Result<Limit> {
        find(&TABLE, &STARTS, |a| program.get(&a).copied())
    }

    const LIFT: &str = "#include \"ppu_recomp.h\"

void func_00000100(ppu_context* PPU_NOALIAS ctx) {
        { uint32_t tmp = vm_read32(ctx->gpr[31] + 0x2C); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[13] = ftmp; }
        return;
}

void func_00000200(ppu_context* PPU_NOALIAS ctx) {
        { uint32_t tmp = vm_read32(ctx->gpr[31] + 0x2C); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[13] = ftmp; }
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
    fn the_limit_goes_through_the_engine_once() {
        let at = found(&program()).unwrap();
        let mut src = LIFT.as_bytes().to_vec();
        let mut run = |c: u32| patch(&mut src, &clock(c), &at).map(|n| (n, src.clone()));
        let (n, first) = run(0x9000).unwrap();
        assert_eq!(n, 1);
        let text = String::from_utf8(first.clone()).unwrap();
        let line = "ctx->fpr[13] = ftmp; }\n        ctx->fpr[13] = aph_push_limit((uint32_t)ctx->gpr[31], ctx->fpr[13], 0x00009000, 60);\n        return;";
        assert_eq!(text.matches(line).count(), 1);
        assert_eq!(
            text.matches("aph_push_limit(").count(),
            2,
            "and its declaration"
        );
        assert_eq!(run(0x9000).unwrap(), (1, first), "a second time");
        assert!(run(0x9100).is_err(), "another table");
        let mut other = b"#include \"ppu_recomp.h\"\n".to_vec();
        assert_eq!(patch(&mut other, &clock(0x9000), &at), Ok(0));
        let mut wrong = LIFT.replace("gpr[31]", "gpr[30]").into_bytes();
        assert!(patch(&mut wrong, &clock(0x9000), &at).is_err());
    }

    #[test]
    fn every_word_of_the_proof_is_needed() {
        assert!(found(&program()).is_ok());
        for a in program().into_keys() {
            let mut p = program();
            p.insert(a, 0x6000_0000);
            assert!(found(&p).is_err(), "{a:#X}");
        }
        // A second load of the limit, and one from another object.
        for (a, w) in [
            (0x110, memory(LFS, 2, 31, LIMIT)),
            (0x104, memory(LFS, 13, 30, LIMIT)),
        ] {
            let mut p = program();
            p.insert(a, w);
            assert!(found(&p).is_err());
        }
    }
}
