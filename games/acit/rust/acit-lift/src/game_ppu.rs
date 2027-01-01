//! The patches another game's lifted PPU code gets: the ones that hold for any game, at the
//! addresses its game.toml gives, and none of A Crack in Time's hooks (patch-lift).
//!
//! 1. The guest's setjmp and longjmp (Lua's errors): the caller of setjmp does a host setjmp in
//!    its own C frame, and the lifted longjmp jumps there once it has restored the guest's
//!    registers. patch-lift's step 1 has the full account.
//! 2. `[[constant]]`: a 32-bit constant that one function loads, exchanged.
//!    `[[store_byte]]`: the byte that one function stores, exchanged for a fixed one.
//! 3. `[frame_count]`: a steady count for the loads that read the frame counter as time
//!    (frame_count.rs), and `[half_step]`: jumps as high as at the console's rate (half_step.rs
//!    and half_step_apart.rs; wind_up.rs has the time a jump pushes).
//! 4. The passes over the whole lift: vector instructions whose destination is a source
//!    (vmx.rs), `noescape` (ctxpass.rs), and drain elision (drain.rs).
//!
//! A second run finds everything done and changes nothing.

use crate::game::{Constant, FrameCount, Game, HalfStep, HalfSteps, Lua, StoreByte};
use crate::{
    Result, SETJMP_DECLS, base, contains, count, ctxpass, drain, find, find_from, frame_count,
    func_head, half_step, half_step_apart, insert_after_include, lifted_sources, parallel_map,
    read, replace_first, rfind, splice, vmx, wind_up, write,
};
use regex::bytes::Regex;
use std::path::Path;

const RETURN: &[u8] = b"        return;\n";

fn name(addr: u32) -> String {
    format!("func_{addr:08X}")
}

/// A lifted function's text, from its head to its closing brace.
fn function(src: &[u8], name: &str) -> Option<(usize, usize)> {
    let start = find(src, func_head(src, name).as_bytes())?;
    Some((start, find_from(src, b"\n}\n", start)? + 1))
}

/// The function around offset `at`: its span and name.
fn enclosing(src: &[u8], at: usize) -> Option<(usize, usize, String)> {
    let start = rfind(&src[..at], b"\nvoid func_")? + 1;
    let name = String::from_utf8_lossy(src.get(start + 5..start + 18)?).into_owned();
    let (s, e) = function(src, &name)?;
    (s == start && at < e).then_some((s, e, name))
}

/// The host setjmp around `fun`'s one call of the guest's; None when the call or a return has a
/// form this doesn't know.
fn protect(fun: &[u8], fname: &str, setjmp: &str) -> Option<Vec<u8>> {
    let call = format!("{setjmp}(ctx); DRAIN_TRAMPOLINE(ctx);");
    let line = Regex::new(&format!(
        r"ctx->lr = 0x[0-9A-Fa-f]+; {setjmp}\(ctx\); DRAIN_TRAMPOLINE\(ctx\);"
    ))
    .ok()?;
    if count(fun, call.as_bytes()) != 1
        || count(fun, RETURN) == 0
        || count(fun, b"return;") != count(fun, RETURN)
    {
        return None;
    }
    let m = line.find(fun)?;
    let text = String::from_utf8_lossy(m.as_bytes()).into_owned();
    let (lr, _) = text.split_once("; ")?;
    let protected = format!(
        "{lr};\n        acit_jb_push(&_jbf, (uint32_t)ctx->gpr[3]);\n        if (setjmp(_jbf.env) == 0) {{ {call} }}\n        else {{ g_trampoline_fn = 0; PPU_CTX_CHANGED(ctx); /* longjmp landed: guest regs restored, r3 = val */ }}"
    );
    let fun = splice(fun, m.start(), m.end(), protected.as_bytes());
    let head = func_head(&fun, fname);
    let fun = replace_first(
        &fun,
        head.as_bytes(),
        format!("{head}        RacJbFrame _jbf;\n").as_bytes(),
    );
    Some(crate::replace_all(
        &fun,
        RETURN,
        &[b"        acit_jb_pop(&_jbf);\n", RETURN].concat(),
    ))
}

/// Step 1 in one file: how many longjmps and setjmp callers it has patched.
fn lua(src: &mut Vec<u8>, lua: &Lua) -> Result<(usize, usize)> {
    let (setjmp, longjmp) = (name(lua.setjmp), name(lua.longjmp));
    let (mut jumps, mut callers) = (0, 0);
    if let Some((s, e)) = function(src, &longjmp) {
        let fun = src[s..e].to_vec();
        if !contains(&fun, b"acit_longjmp(") {
            let at = find(&fun, b"        return;")
                .ok_or_else(|| format!("{longjmp}: no return: is it longjmp?"))?;
            let fun = splice(&fun, at, at, b"        acit_longjmp(_jb);\n");
            let head = func_head(&fun, &longjmp);
            let with = format!("{head}        uint32_t _jb = (uint32_t)ctx->gpr[3];\n");
            *src = splice(
                src,
                s,
                e,
                &replace_first(&fun, head.as_bytes(), with.as_bytes()),
            );
        }
        jumps = 1;
    }
    let call = format!("{setjmp}(ctx); DRAIN_TRAMPOLINE(ctx);");
    let mut from = 0;
    while let Some(at) = find_from(src, call.as_bytes(), from) {
        let (s, e, fname) = enclosing(src, at).ok_or("a setjmp call outside a function")?;
        from = e;
        if contains(&src[s..e], b"acit_jb_push(") {
            callers += 1;
        } else if let Some(fun) = protect(&src[s..e], &fname, &setjmp) {
            *src = splice(src, s, e, &fun);
            from = s + fun.len();
            callers += 1;
        } else {
            println!("   {fname} calls setjmp in a form this doesn't know: left as lifted");
        }
    }
    if (jumps > 0 || callers > 0) && !contains(src, b"guest setjmp/longjmp support") {
        *src = insert_after_include(src, SETJMP_DECLS.as_bytes())?;
    }
    Ok((jumps, callers))
}

/// Step 2 in one file: whether it has the function. The constant is `lis` then `ori`, as
/// `(uint32_t)0xHI << 16` and `| 0xLO` (the lifter writes small numbers in decimal).
fn constant(src: &mut Vec<u8>, c: &Constant) -> Result<bool> {
    let fname = name(c.function);
    let Some((s, e)) = function(src, &fname) else {
        return Ok(false);
    };
    let spelt = |v: u32| {
        if v < 10 {
            format!("{v}")
        } else {
            format!("0x{v:X}")
        }
    };
    let halves = |v: u32| {
        (
            format!("(uint32_t){} << 16", spelt(v >> 16)),
            format!("| {};", spelt(v & 0xFFFF)),
        )
    };
    let (from, to) = (halves(c.from), halves(c.to));
    let fun = &src[s..e];
    let has = |(hi, lo): &(String, String)| {
        (count(fun, hi.as_bytes()), count(fun, lo.as_bytes())) == (1, 1)
    };
    if has(&from) {
        let fun = replace_first(fun, from.0.as_bytes(), to.0.as_bytes());
        let fun = replace_first(&fun, from.1.as_bytes(), to.1.as_bytes());
        *src = splice(src, s, e, &fun);
    } else if !has(&to) {
        return Err(format!(
            "{fname} does not load 0x{:08X} once: check game.toml's [[constant]]",
            c.from
        ));
    }
    Ok(true)
}

/// Step 2's byte in one file: whether it has the function, which must store at the offset once.
fn store_byte(src: &mut Vec<u8>, c: &StoreByte) -> Result<bool> {
    let fname = name(c.function);
    let Some((s, e)) = function(src, &fname) else {
        return Ok(false);
    };
    let store = Regex::new(&format!(
        r"vm_write8\(ctx->gpr\[\d+\] \+ 0x{:X}, ([^;]+)\);",
        c.offset
    ))
    .map_err(|e| e.to_string())?;
    let mut stores = store.captures_iter(&src[s..e]);
    let (Some(one), None) = (stores.next().and_then(|m| m.get(1)), stores.next()) else {
        return Err(format!(
            "{fname} does not store a byte at 0x{:X} once: check game.toml's [[store_byte]]",
            c.offset
        ));
    };
    let (from, to) = (s + one.start(), s + one.end());
    *src = splice(src, from, to, c.value.to_string().as_bytes());
    Ok(true)
}

/// Every patch, on the lift of `elf` in `recomp`.
pub fn patch(recomp: &Path, game: &Game, elf: &Path) -> Result<()> {
    drain::restore(recomp)?;
    let word = if game.frame_count.is_some() {
        let elf = read(elf)?;
        let segments = crate::spu::segments(&elf);
        Some(move |a: u32| {
            let w = crate::spu::read(&elf, &segments, a.into(), 4)?;
            Some(u32::from_be_bytes(w.try_into().ok()?))
        })
    } else {
        None
    };
    patch_functions(recomp, game, |a| word.as_ref()?(a))?;
    vmx::run(recomp, false)?;
    // No fault census yet, so guest loads keep their range test.
    ctxpass::apply(recomp, None)?;
    let (dropped, kept) = drain::elide(recomp)?;
    println!("drains elided after {dropped} direct calls, {kept} kept");
    Ok(())
}

/// The addresses of the lifted functions in `sources`, in order.
fn starts(sources: &[std::path::PathBuf]) -> Result<Vec<u32>> {
    let head = Regex::new(r"(?m)^void func_([0-9A-F]{8})\(").map_err(|e| e.to_string())?;
    let found = parallel_map(sources, 0, |p| -> Result<Vec<u32>> {
        let address = |c: regex::bytes::Captures<'_>| {
            u32::from_str_radix(std::str::from_utf8(&c[1]).ok()?, 16).ok()
        };
        Ok(head.captures_iter(&read(p)?).filter_map(address).collect())
    });
    let mut all: Vec<u32> = found.into_iter().collect::<Result<Vec<_>>>()?.concat();
    all.sort_unstable();
    all.dedup();
    Ok(all)
}

/// The functions of the host (`aph_`, `acit_`: what these patches write) that `src` calls without a
/// declaration before the call, in the file or in the lift's `header`. The compiler would say so
/// too, but only minutes into the build. A lifted function's lines are indented, a declaration isn't.
fn undeclared(src: &[u8], header: &[u8]) -> Result<Vec<String>> {
    let call = Regex::new(r"\b(?:aph|acit)_\w+\(").map_err(|e| e.to_string())?;
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for m in call.find_iter(src) {
        if !seen.insert(m.as_bytes()) {
            continue;
        }
        let line = rfind(&src[..m.start()], b"\n").map_or(0, |i| i + 1);
        if src[line].is_ascii_whitespace() && !contains(header, m.as_bytes()) {
            let name = &m.as_bytes()[..m.len() - 1];
            out.push(String::from_utf8_lossy(name).into_owned());
        }
    }
    Ok(out)
}

/// `[half_step]`'s places in the lift.
enum Moves<'a> {
    Measured(
        &'a HalfStep,
        &'a FrameCount,
        half_step::Move,
        wind_up::Limit,
    ),
    Apart(Vec<half_step_apart::Place>),
}

impl<'a> Moves<'a> {
    fn find(
        table: &'a HalfSteps,
        clock: &'a FrameCount,
        starts: &[u32],
        word: impl Fn(u32) -> Option<u32>,
    ) -> Result<Self> {
        Ok(match table {
            HalfSteps::Measured(t) => Self::Measured(
                t,
                clock,
                half_step::find(t, starts, &word)?,
                wind_up::find(t, starts, word)?,
            ),
            HalfSteps::Apart(t) => Self::Apart(half_step_apart::find(t, clock, starts, word)?),
        })
    }

    /// How many of each place are in one lifted file, now patched.
    fn patch(&self, src: &mut Vec<u8>) -> Result<Vec<usize>> {
        match self {
            Self::Measured(table, clock, load, limit) => Ok(vec![
                half_step::patch(src, table, clock, load)?,
                wind_up::patch(src, clock, limit)?,
            ]),
            Self::Apart(places) => half_step_apart::patch(src, places),
        }
    }

    /// Their names in game.toml, and their addresses.
    fn names(&self) -> Vec<(&'static str, u32)> {
        match self {
            Self::Measured(table, ..) => vec![("load", table.load), ("push", table.push)],
            Self::Apart(places) => places.iter().map(|p| (p.what, p.at)).collect(),
        }
    }
}

/// Steps 1 to 3; `word` reads the executable.
fn patch_functions(recomp: &Path, game: &Game, word: impl Fn(u32) -> Option<u32>) -> Result<()> {
    let sources = lifted_sources(recomp);
    let header = std::fs::read(recomp.join("ppu_recomp.h")).unwrap_or_default();
    let mut moved = None;
    let counted = match &game.frame_count {
        Some(t) => {
            let starts = starts(&sources)?;
            if let Some(h) = &game.half_step {
                moved = Some(Moves::find(h, t, &starts, &word)?);
            }
            Some((t, frame_count::functions(t, &starts, &word)?))
        }
        None => None,
    };
    let done = parallel_map(&sources, 0, |p| -> Result<_> {
        let old = read(p)?;
        let mut src = old.clone();
        let at = |e: String| format!("{}: {e}", base(p));
        let found = game
            .lua
            .as_ref()
            .map_or(Ok((0, 0)), |l| lua(&mut src, l))
            .map_err(at)?;
        let mut constants = 0;
        for c in &game.constants {
            constants += usize::from(constant(&mut src, c).map_err(at)?);
        }
        let mut bytes = 0;
        for c in &game.store_bytes {
            bytes += usize::from(store_byte(&mut src, c).map_err(at)?);
        }
        let mut readers = 0;
        if let Some((table, functions)) = &counted {
            readers = frame_count::patch(&mut src, table, functions, function).map_err(at)?;
        }
        let missing = undeclared(&src, &header).map_err(at)?;
        if !missing.is_empty() {
            return Err(at(format!(
                "calls {} without a declaration: a fault in the lift's patches",
                missing.join(", ")
            )));
        }
        let mut moves = Vec::new();
        if let Some(places) = &moved {
            moves = places.patch(&mut src).map_err(at)?;
        }
        if src != old {
            write(p, &src)?;
        }
        Ok((found, constants, bytes, readers, moves))
    });
    let (mut jumps, mut callers, mut constants, mut bytes, mut readers) = (0, 0, 0, 0, 0);
    let mut moves: Vec<usize> = Vec::new();
    for d in done {
        let ((j, c), n, b, f, m) = d?;
        (jumps, callers) = (jumps + j, callers + c);
        (constants, bytes, readers) = (constants + n, bytes + b, readers + f);
        moves.resize(m.len(), 0);
        moves.iter_mut().zip(m).for_each(|(all, m)| *all += m);
    }
    if let Some(l) = &game.lua
        && (jumps != 1 || callers == 0)
    {
        return Err(format!(
            "{} and {}: {jumps} longjmp and {callers} setjmp callers found in the lift: check \
             game.toml's [lua]",
            name(l.setjmp),
            name(l.longjmp)
        ));
    }
    if constants != game.constants.len() {
        return Err("a [[constant]]'s function is not in the lift: check game.toml".into());
    }
    if bytes != game.store_bytes.len() {
        return Err("a [[store_byte]]'s function is not in the lift: check game.toml".into());
    }
    println!("{callers} setjmp callers, {constants} constants and {bytes} stored bytes patched");
    if let Some((table, functions)) = &counted {
        let named = functions.iter().filter(|f| !f.may_cover()).count();
        if readers != named + 1 {
            return Err("[frame_count]'s tick is not in the lift: check game.toml".into());
        }
        println!(
            "{} loads in {} functions read a frame count of {} a second",
            table.readers.len(),
            named,
            table.hz
        );
    }
    if let Some(places) = &moved {
        moves.resize(places.names().len(), 0);
        for ((what, at), n) in places.names().into_iter().zip(&moves) {
            if *n == 0 {
                return Err(format!(
                    "[half_step]'s {what} {at:#X} is not in the lift: check game.toml"
                ));
            }
            println!("jumps above the console's rate: {what} {at:#X}, in {n} places");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIFT: &str = "#include \"ppu_recomp.h\"

void func_00000100(ppu_context* PPU_NOALIAS ctx) {
        ctx->gpr[3] = ctx->gpr[1];
        ctx->lr = 0x00000110; func_00000200(ctx); DRAIN_TRAMPOLINE(ctx);
        if (ctx->gpr[3] == 0) goto loc_00000120;
        return;
loc_00000120:
        ctx->gpr[3] = 1;
        return;
}

void func_00000200(ppu_context* PPU_NOALIAS ctx) {
        ctx->gpr[3] = 0;
        return;
}

void func_00000300(ppu_context* PPU_NOALIAS ctx) {
        ctx->gpr[1] = vm_read64(ctx->gpr[3] + 0x8);
        return;
}

void func_00000400(ppu_context* PPU_NOALIAS ctx) {
        ctx->gpr[0] = (int64_t)(int32_t)((uint32_t)0xBE4 << 16);
        ctx->gpr[0] = ctx->gpr[0] | 0x20E0;
        return;
}

void func_00000480(ppu_context* PPU_NOALIAS ctx) {
        ctx->gpr[9] = (int64_t)(int32_t)(1);
        vm_write8(ctx->gpr[3] + 0x2B, ctx->gpr[9]);
        vm_write8(ctx->gpr[3] + 0x2C, ctx->gpr[9]);
        return;
}

void func_00000500(ppu_context* PPU_NOALIAS ctx) {
        ctx->gpr[0] = (int64_t)(int32_t)((uint32_t)0xBE4 << 16);
        ctx->gpr[0] = ctx->gpr[0] | 0x20E0;
        return;
}
";

    fn game(more: &str) -> Game {
        Game::parse(&format!(
            "title = \"T\"\ntitle_id = \"T\"\nversion = \"1\"\nelf_sha256 = \"{}\"\n{more}",
            "0".repeat(64)
        ))
        .unwrap()
    }

    fn patched(tag: &str, game: &Game) -> Result<String> {
        lifted(tag, LIFT, game)
    }

    fn lifted(tag: &str, lift: &str, game: &Game) -> Result<String> {
        let dir = std::env::temp_dir().join(format!("aph-game-ppu-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ppu_recomp_000.cpp");
        std::fs::write(&file, lift).unwrap();
        // The executable's loads at +0xD0, as the lift has them: 0x604, 0x608, ...
        let load = Regex::new(r"= vm_read32\(ctx->gpr\[(\d+)\] \+ 0xD0\);").unwrap();
        let to = Regex::new(r"ctx->gpr\[(\d+)\] $").unwrap();
        let mut words = Vec::new();
        let lift = &lift[lift.find("void func_00000600(").unwrap_or(0)..];
        for m in load.captures_iter(lift.as_bytes()) {
            let number = |b: &[u8]| std::str::from_utf8(b).unwrap().parse::<u32>().unwrap();
            let before = &lift.as_bytes()[..m.get(0).unwrap().start()];
            if let Some(d) = to.captures(before) {
                words.push(32 << 26 | number(&d[1]) << 21 | number(&m[1]) << 16 | 0xD0);
            }
        }
        let word = |a: u32| words.get(a.checked_sub(0x604)? as usize / 4).copied();
        let first =
            patch_functions(&dir, game, word).map(|()| std::fs::read_to_string(&file).unwrap());
        if let Ok(first) = &first {
            patch_functions(&dir, game, word).unwrap();
            assert_eq!(&std::fs::read_to_string(&file).unwrap(), first);
        }
        std::fs::remove_dir_all(&dir).unwrap();
        first
    }

    #[test]
    fn the_callers_of_setjmp_are_protected_on_every_way_out() {
        let t = patched("lua", &game("[lua]\nsetjmp = 0x200\nlongjmp = 0x300\n")).unwrap();
        assert!(t.contains("ctx) {\n        RacJbFrame _jbf;\n        ctx->gpr[3] = ctx->gpr[1];"));
        assert!(t.contains("if (setjmp(_jbf.env) == 0) { func_00000200(ctx);"));
        assert_eq!(t.matches("acit_jb_pop(&_jbf);\n        return;").count(), 2);
        assert!(t.contains(
            "uint32_t _jb = (uint32_t)ctx->gpr[3];\n        ctx->gpr[1] = vm_read64(ctx->gpr[3] + 0x8);\n        acit_longjmp(_jb);\n        return;"
        ));
        assert_eq!(t.matches("guest setjmp/longjmp support").count(), 1);
    }

    #[test]
    fn a_constant_changes_in_its_own_function_only() {
        let c = "[[constant]]\nfunction = 0x400\nfrom = 0x0BE420E0\nto = 0x5F2EDC00\n";
        let t = patched("constant", &game(c)).unwrap();
        assert_eq!(t.matches("(uint32_t)0x5F2E << 16").count(), 1);
        assert_eq!(t.matches("| 0xDC00;").count(), 1);
        assert_eq!(t.matches("| 0x20E0;").count(), 1);
        assert!(t.find("0x5F2E").unwrap() < t.find("void func_00000500").unwrap());
    }

    #[test]
    fn one_stored_byte_changes() {
        let c = "[[store_byte]]\nfunction = 0x480\noffset = 0x2B\nvalue = 0\n";
        let t = patched("store-byte", &game(c)).unwrap();
        assert!(t.contains("vm_write8(ctx->gpr[3] + 0x2B, 0);"));
        assert!(t.contains("vm_write8(ctx->gpr[3] + 0x2C, ctx->gpr[9]);"));
    }

    #[test]
    fn a_wrong_address_stops_the_lift() {
        for (i, wrong) in [
            "[lua]\nsetjmp = 0x204\nlongjmp = 0x300\n",
            "[lua]\nsetjmp = 0x200\nlongjmp = 0x304\n",
            "[[constant]]\nfunction = 0x404\nfrom = 1\nto = 2\n",
            "[[store_byte]]\nfunction = 0x484\noffset = 0x2B\nvalue = 0\n",
            "[[store_byte]]\nfunction = 0x480\noffset = 0x2D\nvalue = 0\n",
            "[[constant]]\nfunction = 0x400\nfrom = 1\nto = 2\n",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(patched(&format!("wrong{i}"), &game(wrong)).is_err());
        }
    }

    /// Function 0x600 of a lift: these lines, then a turn's work at loc_00000640.
    fn reader(lines: &str) -> String {
        let lines: String = lines.lines().map(|l| format!("        {l}\n")).collect();
        format!(
            "#include \"ppu_recomp.h\"

void func_00000600(ppu_context* PPU_NOALIAS ctx) {{
{lines}        return;
loc_00000640:
        ctx->gpr[3] = 1;
        return;
}}

void func_00000700(ppu_context* PPU_NOALIAS ctx) {{
        vm_write32(ctx->gpr[3] + 0xD0, ctx->gpr[4]);
        return;
}}
"
        )
    }

    /// The compare of r`a` with `b` into field 7, and a branch on one of its bits.
    fn compare(a: u32, b: &str, bit: u32) -> String {
        format!(
            "{{ int64_t a = (int32_t)ctx->gpr[{a}]; int64_t b = {b}; uint32_t cr_val = ((a < b) ? 8 : (a > b) ? 4 : 2) | PPU_SO(ctx); ctx->cr = (ctx->cr & ~(0xFu << 28)) | (cr_val << 28); }}
if (((ctx->cr >> {bit}) & 1)) goto loc_00000640;
"
        )
    }

    /// Every 8th count, by a mask.
    fn mask(remainder: &str) -> String {
        "ctx->gpr[6] = vm_read32(ctx->gpr[11] + 0xD0);
ctx->gpr[9] = vm_read32(ctx->gpr[10] + 0x64);
ctx->gpr[5] = ctx->gpr[6] + ctx->gpr[9];
ctx->gpr[3] = ppc_rlw64(ctx->gpr[5], 0, 29, 31, 0, 0);
"
        .to_owned()
            + &compare(3, remainder, 29)
    }

    /// Every 6th count (or, with another multiplier, not), by a division.
    fn division(low: &str) -> String {
        format!(
            "ctx->gpr[10] = (int64_t)(int32_t)((uint32_t)0xAAAA << 16);
{}ctx->gpr[10] = ctx->gpr[10] | {low};
ctx->gpr[11] = vm_read32(ctx->gpr[8] + 0xD0);
ctx->gpr[7] = (uint32_t)(((uint64_t)(uint32_t)ctx->gpr[11] * (uint64_t)(uint32_t)ctx->gpr[10]) >> 32);
ctx->gpr[6] = ppc_rlw64(ctx->gpr[7], 30, 2, 31, 0, 0);
ctx->gpr[4] = ppc_rlw64(ctx->gpr[6], 3, 0, 28, 0, 0);
ctx->gpr[5] = ppc_rlw64(ctx->gpr[6], 1, 0, 30, 0, 0);
ctx->gpr[9] = ctx->gpr[4] - ctx->gpr[5];
",
            // Another compare in between, as the compiler likes to put one.
            compare(0, "(int64_t)2", 29)
        ) + &compare(11, "(int32_t)ctx->gpr[9]", 29)
    }

    fn table(entry: &str) -> Game {
        game(&format!(
            "[frame_count]\nclock = 0x9000\ntick = 0x700\nhz = 30\n[[frame_count.reader]]\nload = 0x604\n{entry}\n"
        ))
    }

    #[test]
    fn a_plain_reader_gets_the_count_and_the_tick_its_hook() {
        let elapsed = "ctx->gpr[9] = vm_read32(ctx->gpr[29] + 0xD0);\n{ uint32_t tmp = vm_read32(ctx->gpr[9] + 0xD0); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[1] = ftmp; }";
        let t = lifted("plain", &reader(elapsed), &table("kind = \"plain\"")).unwrap();
        assert!(t.contains("ctx->gpr[9] = aph_frame_count((uint32_t)ctx->gpr[29]);\n"));
        assert!(t.contains("uint32_t tmp = vm_read32(ctx->gpr[9] + 0xD0);"));
        assert!(t.contains("ctx) {\n        aph_frame_tick((uint32_t)ctx->gpr[3], 0x00009000, 30);\n        vm_write32("));
        assert_eq!(t.matches("extern \"C\" void aph_frame_tick(").count(), 1);
    }

    #[test]
    fn a_file_with_only_the_earlier_start_gets_the_declarations_too() {
        // The function at 0x500 runs into the reader at 0x600, whose own text is in another file.
        let g = table("kind = \"plain\"");
        let t = g.frame_count.as_ref().unwrap();
        let f = frame_count::functions(t, &[0x500, 0x600, 0x700], |a| {
            (a == 0x604).then_some(32 << 26 | 9 << 21 | 11 << 16 | 0xD0)
        })
        .unwrap();
        let all = reader("ctx->gpr[9] = vm_read32(ctx->gpr[11] + 0xD0);");
        let earlier = all.replace("func_00000600", "func_00000500");
        let end = earlier.find("void func_00000700").unwrap();
        let mut src = earlier.as_bytes()[..end].to_vec();
        assert_eq!(frame_count::patch(&mut src, t, &f, function).unwrap(), 0);
        let first = String::from_utf8(src.clone()).unwrap();
        assert!(first.contains("ctx->gpr[9] = aph_frame_count((uint32_t)ctx->gpr[11]);"));
        assert_eq!(
            first
                .matches("extern \"C\" uint32_t aph_frame_count(")
                .count(),
            1
        );
        frame_count::patch(&mut src, t, &f, function).unwrap();
        assert_eq!(String::from_utf8(src).unwrap(), first);
    }

    #[test]
    fn a_call_without_a_declaration_is_found() {
        let found =
            |src: &str, header: &str| undeclared(src.as_bytes(), header.as_bytes()).unwrap();
        let call = "void func_00000100(ppu_context* ctx) {\n        ctx->gpr[3] = aph_frame_count(1);\n        aph_frame_count(2);\n}\n";
        let decl = "extern \"C\" uint32_t aph_frame_count(uint32_t clk);\n";
        assert_eq!(found(call, ""), ["aph_frame_count"]);
        assert!(found(&format!("{decl}{call}"), "").is_empty());
        assert!(found(call, decl).is_empty());
        // Declared only after the call, or another name.
        assert_eq!(found(&format!("{call}{decl}"), "").len(), 1);
        assert_eq!(
            found(&call.replace("count(1", "gate(1"), decl),
            ["aph_frame_gate"]
        );
    }

    #[test]
    fn a_gate_is_found_by_mask_and_by_division() {
        let entry = "kind = \"gate\"\n";
        for (tag, code) in [("mask", mask("(int64_t)0")), ("div", division("0xAAAB"))] {
            let t = lifted(tag, &reader(&code), &table(entry)).unwrap();
            assert!(t.contains("ctx) {\n        uint32_t _fc0 = 0;\n"), "{t}");
            assert!(t.contains(
                "cr_val = (aph_frame_gate(_fc0, (uint32_t)a, (uint32_t)b, 0) ? 2 : (a < b) ? 8 : 4) |"
            ));
            assert_eq!(t.matches("aph_frame_count(_fc0);").count(), 1);
        }
        // The multiplier may be loaded after the count.
        let code = division("0xAAAB");
        let load = "ctx->gpr[11] = vm_read32(ctx->gpr[8] + 0xD0);\n";
        let late = load.to_owned() + &code.replacen(load, "", 1);
        assert!(lifted("late", &reader(&late), &table(entry)).is_ok());
        // The right N may be given, a wrong one not.
        let with = |n: u32| table(&format!("{entry}every = {n}"));
        assert!(lifted("n6", &reader(&division("0xAAAB")), &with(6)).is_ok());
        assert!(lifted("n7", &reader(&division("0xAAAB")), &with(7)).is_err());
        assert!(lifted("n4", &reader(&mask("(int64_t)0")), &with(4)).is_err());
    }

    #[test]
    fn another_remainder_needs_every() {
        let entry = "kind = \"gate\"\n";
        let code = reader(&mask("(int64_t)3"));
        let e = lifted("r3", &code, &table(entry)).unwrap_err();
        assert!(e.contains("needs every = 8"), "{e}");
        let t = lifted("r3e", &code, &table(&format!("{entry}every = 8"))).unwrap();
        assert!(t.contains("(uint32_t)a, (uint32_t)b, 8) ? 2"));
        assert!(lifted("r3w", &code, &table(&format!("{entry}every = 16"))).is_err());
    }

    #[test]
    fn a_gate_that_is_not_one_stops_the_lift() {
        let gate = "kind = \"gate\"";
        let load = "ctx->gpr[6] = vm_read32(ctx->gpr[11] + 0xD0);\n";
        let turn = mask("(int64_t)0");
        for (i, (code, entry)) in [
            // A threshold, a stamp, a multiplier that divides by nothing whole.
            (load.to_owned() + &compare(6, "(int64_t)60", 29), gate),
            (
                load.to_owned() + &compare(6, "(int32_t)ctx->gpr[7]", 29),
                gate,
            ),
            (division("0x1234"), gate),
            // "Less" asked of a turn's compare; a jump into the middle; a call that may change it.
            (turn.replace(">> 29)", ">> 31)"), gate),
            (
                turn.replace("ctx->gpr[5] =", "loc_00000610:\nctx->gpr[5] ="),
                gate,
            ),
            (
                turn.replace(
                    "ctx->gpr[3] =",
                    "func_00000700(ctx); DRAIN_TRAMPOLINE(ctx);\nctx->gpr[3] =",
                ),
                gate,
            ),
            // A load the executable doesn't have.
            (String::new(), "kind = \"plain\""),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                lifted(&format!("no{i}"), &reader(&code), &table(entry)).is_err(),
                "{i}"
            );
        }
        // A lift without the tick.
        let lift = reader(&turn).replace("func_00000700(ppu", "func_00000704(ppu");
        assert!(lifted("gone", &lift, &table(gate)).is_err());
    }

    #[test]
    fn a_later_compare_ends_a_gates_result() {
        let gate = table("kind = \"gate\"");
        let turn = mask("(int64_t)0");
        let after = |more: &str| {
            let on = turn.replace(
                "if (((ctx->cr >> 29) & 1))",
                "if ((!((ctx->cr >> 29) & 1)))",
            );
            reader(&(on + more))
        };
        let greater = "if (((ctx->cr >> 30) & 1)) goto loc_00000640;\n";
        let floats = "{ double a = ctx->fpr[1]; double b = ctx->fpr[2]; uint32_t cr_val = (a != a || b != b) ? 1 : (a < b) ? 8 : (a > b) ? 4 : 2; ctx->cr = (ctx->cr & ~(0xFu << 28)) | (cr_val << 28); }\n";
        assert!(lifted("own", &after(&(floats.to_owned() + greater)), &gate).is_ok());
        assert!(lifted("gt", &after(greater), &gate).is_err());
        let other = floats.replace("<< 28", "<< 24") + greater;
        assert!(lifted("field", &after(&other), &gate).is_err());
        // "Greater" joined with "equal" (bits counted from the top), and the whole register kept.
        let joined = |a: u32| {
            format!(
                "{{ uint32_t a = (ctx->cr >> (31 - {a})) & 1; uint32_t b = (ctx->cr >> (31 - 6)) & 1; ctx->cr = (ctx->cr & ~(1u << (31 - 6))) | ((a | b) << (31 - 6)); }}\n"
            )
        };
        assert!(lifted("joined", &after(&joined(1)), &gate).is_err());
        assert!(lifted("equal", &after(&joined(2)), &gate).is_ok());
        assert!(lifted("whole", &after("ctx->gpr[12] = ctx->cr;\n"), &gate).is_err());
    }

    /// A count kept on the stack and tested in two places, every 8th and `second`.
    fn kept(second: &str) -> String {
        let reload = "ctx->gpr[6] = vm_read32(ctx->gpr[1] + 0xEC);\n";
        let load = "ctx->gpr[6] = vm_read32(ctx->gpr[11] + 0xD0);\n";
        let test = mask("(int64_t)0").replacen(load, reload, 1);
        format!(
            "{load}vm_write32(ctx->gpr[1] + 0xEC, ctx->gpr[6]);
loc_00000610:
{test}if (((ctx->cr >> 1) & 1)) goto loc_00000620;
goto loc_00000610;
loc_00000620:
{}",
            test.replace("29, 31, 0, 0", second)
        )
    }

    #[test]
    fn one_load_can_have_several_tests() {
        let gate = table("kind = \"gate\"");
        let t = lifted("two", &reader(&kept("28, 31, 0, 0")), &gate).unwrap();
        assert_eq!(t.matches("= aph_frame_count(_fc0);").count(), 1);
        assert_eq!(t.matches("(aph_frame_gate(_fc0, ").count(), 2);
        for (i, bad) in [
            // The second is no turn, has another remainder, or isn't there.
            kept("0, 31, 0, 0"),
            kept("28, 31, 0, 0) - (int64_t)(-3"),
            kept("28, 31, 0, 0").replacen(
                "ctx->gpr[3] = ppc_rlw64(ctx->gpr[5], 0, 28",
                "ctx->gpr[7] = ppc_rlw64(ctx->gpr[5], 0, 28",
                1,
            ),
            // The saved count is changed, or read as something else.
            kept("28, 31, 0, 0") + "vm_write32(ctx->gpr[1] + 0xEC, ctx->gpr[7]);\n",
            kept("28, 31, 0, 0") + "ctx->gpr[7] = vm_read16(ctx->gpr[1] + 0xEE);\n",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                lifted(&format!("bad{i}"), &reader(&bad), &gate).is_err(),
                "{i}"
            );
        }
        // Another test behind a jump, and a count that is also stored.
        let turn = mask("(int64_t)0");
        for (i, more) in [
            format!("loc_00000630:\n{}", compare(5, "(int64_t)7", 29)),
            "vm_write32(ctx->gpr[20] + 0x10, ctx->gpr[6]);\n".to_owned(),
        ]
        .into_iter()
        .enumerate()
        {
            let code = reader(&(turn.clone() + &more));
            assert!(lifted(&format!("more{i}"), &code, &gate).is_err(), "{i}");
        }
    }

    #[test]
    fn a_function_with_two_starts_changes_in_both_texts() {
        // 0x5F4 runs into 0x600 and has its text too; 0x5E0 ends before it.
        let one = reader(&mask("(int64_t)0"));
        let body = one.find("void func_00000600").unwrap()..one.find("void func_00000700").unwrap();
        let again = one[body].replace("func_00000600", "func_000005F4");
        let short = "void func_000005E0(ppu_context* PPU_NOALIAS ctx) {\n        return;\n}\n\n";
        let at = one.find("void func_00000600").unwrap();
        let lift = format!("{}{short}{again}{}", &one[..at], &one[at..]);
        let t = lifted("starts", &lift, &table("kind = \"gate\"")).unwrap();
        assert_eq!(t.matches("(aph_frame_gate(_fc0, ").count(), 2);
        assert!(t.contains(short));
    }

    #[test]
    fn a_turn_leaves_the_remainder_the_game_expects() {
        // The compiler goes on with the tested register as the 0 it was compared with.
        let gate = table("kind = \"gate\"");
        let set = "\n        if (((ctx->cr >> 29) & 1)) ctx->gpr[3] = 0u;\n";
        let turn = mask("(int64_t)0");
        let store = "vm_write8(ctx->gpr[29] + 0x8, ctx->gpr[3]);\n";
        let skip = turn.replace(
            "if (((ctx->cr >> 29) & 1))",
            "if ((!((ctx->cr >> 29) & 1)))",
        );
        let t = lifted("zero", &reader(&(skip.clone() + store)), &gate).unwrap();
        assert!(t.contains(set), "{t}");
        // Off a turn it is not 0, and then it must not be used.
        assert!(lifted("off", &reader(&(turn + store)), &gate).is_err());
        // And no longer once the register is written.
        let other = skip.replace("if ((!", "ctx->gpr[3] = ctx->gpr[6] | 0x0;\nif ((!");
        assert!(lifted("other", &reader(&(other + store)), &gate).is_err());
    }

    #[test]
    fn a_gate_with_carries_is_found_too() {
        // Every 5th, by the remainder, as Into the Nexus's compiler writes it.
        let sum = |to: u32, a: u32, b: u32| {
            format!(
                "{{ uint64_t result = ctx->gpr[{a}] + ctx->gpr[{b}]; ctx->xer = (ctx->xer & ~(1u << 29)) | ((result < ctx->gpr[{a}]) ? (1u << 29) : 0); ctx->gpr[{to}] = result; }}\n"
            )
        };
        let code = "ctx->gpr[4] = (int64_t)(int32_t)((uint32_t)0xCCCC << 16);
ctx->gpr[4] = ctx->gpr[4] | 0xCCCD;
ctx->gpr[3] = vm_read32(ctx->gpr[3] + 0xD0);
ctx->gpr[5] = vm_read32(ctx->gpr[5] + 0x44);
"
        .to_owned()
            + &sum(3, 3, 5)
            + "ctx->gpr[4] = (uint32_t)(((uint64_t)(uint32_t)ctx->gpr[4] * (uint64_t)(uint32_t)ctx->gpr[3]) >> 32);
ctx->gpr[4] = ppc_rlw64(ctx->gpr[4], 30, 2, 31, 0, 0);
ctx->gpr[5] = ppc_rldicr(ctx->gpr[4], 2, 61);
" + &sum(4, 4, 5)
            + "{ uint64_t result = ~ctx->gpr[4] + ctx->gpr[3] + 1; ctx->xer = (ctx->xer & ~(1u << 29)) | ((ctx->gpr[3] >= ctx->gpr[4]) ? (1u << 29) : 0); ctx->gpr[3] = result; }\n"
            + &compare(3, "(int64_t)0", 29);
        let entry = "kind = \"gate\"\nevery = ";
        assert!(lifted("carry", &reader(&code), &table(&format!("{entry}5"))).is_ok());
        assert!(lifted("carry6", &reader(&code), &table(&format!("{entry}6"))).is_err());
        // A changed multiplier: the register is written in a line that ends the proof.
        let wrong = code.replace(
            "ppc_rldicr(ctx->gpr[4], 2, 61)",
            "ppc_rldicr(ctx->gpr[4], 1, 62)",
        );
        assert!(lifted("carry3", &reader(&wrong), &table("kind = \"gate\"")).is_err());
    }

    #[test]
    fn a_function_can_hold_several_kinds() {
        // A gate, a load left alone and an elapsed time.
        let code = mask("(int64_t)0")
            + "ctx->gpr[7] = vm_read32(ctx->gpr[12] + 0xD0);\nctx->gpr[8] = vm_read32(ctx->gpr[11] + 0xD0);\n";
        let more = "kind = \"gate\"\n[[frame_count.reader]]\nload = 0x60C\nkind = \"plain\"";
        let t = lifted("kinds", &reader(&code), &table(more)).unwrap();
        assert!(t.contains("ctx->gpr[6] = aph_frame_count(_fc0);"));
        assert!(t.contains("ctx->gpr[7] = vm_read32(ctx->gpr[12] + 0xD0);"));
        assert!(t.contains("ctx->gpr[8] = aph_frame_count((uint32_t)ctx->gpr[11]);"));
        // Another load than the executable's: the lift is of something else.
        let g = table("kind = \"plain\"");
        let f = frame_count::functions(g.frame_count.as_ref().unwrap(), &[0x600, 0x700], |a| {
            (a == 0x604).then_some(32 << 26 | 9 << 21 | 11 << 16 | 0xD0)
        })
        .unwrap();
        let mut src = reader(&mask("(int64_t)0")).into_bytes();
        let e = frame_count::patch(&mut src, g.frame_count.as_ref().unwrap(), &f, function);
        assert!(e.unwrap_err().contains("not the executable's loads"));
    }
}
