//! The linker's stubs that switch the TOC (r2) on a call between two parts of a large program:
//!
//! ```text
//! std r2,40(r1); addis r2,r2,X; addi r2,r2,Y; b TARGET
//! std r2,40(r1); addis r2,r2,X; addi r2,r2,Y; lis r11,..; addi r11,r11,..; mtctr r11; bctr
//! ```
//!
//! No descriptor names one, so the loader leaves a run of them (over 2,000 in Quest for Booty)
//! inside the function before it. The lifter then makes a function of each that is called, from
//! there to the end of the run: 912 MB of C for that game. Here each is a function of its own.
//!
//! The longer form and the idea are from HighDrexler/RACiT's qfb/tools/qfb_split_stubs.py (MIT).

use crate::{Result, read, spu, write};
use serde_json::{Value, json};
use std::path::Path;

/// The size of the stub `w` starts with.
fn stub(w: &[u32]) -> Option<u64> {
    let &[save, high, low, next, ..] = w else {
        return None;
    };
    if save != 0xF841_0028 || high >> 16 != 0x3C42 || low >> 16 != 0x3842 {
        return None;
    }
    if next & 0xFC00_0003 == 0x4800_0000 {
        return Some(16);
    }
    let &[add, mtctr, bctr] = w.get(4..7)? else {
        return None;
    };
    (next >> 16 == 0x3D60 && add >> 16 == 0x396B && mtctr == 0x7D69_03A6 && bctr == 0x4E80_0420)
        .then_some(28)
}

/// The stubs of an executable, (start, end) in order.
fn find(elf: &[u8]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for (va, off, size) in spu::segments(elf) {
        let Some(d) = elf.get(off as usize..(off + size) as usize) else {
            continue;
        };
        let words: Vec<u32> = d
            .as_chunks::<4>()
            .0
            .iter()
            .map(|w| u32::from_be_bytes(*w))
            .collect();
        for i in 0..words.len() {
            if let Some(n) = stub(&words[i..]) {
                let a = va + i as u64 * 4;
                out.push((a, a + n));
            }
        }
    }
    out.sort_unstable();
    out
}

/// `functions` with every stub a function of its own, and what is left of the ranges that held
/// them. `code(a)`: whether there is an instruction at `a` (not padding).
fn cut(
    functions: &[Value],
    stubs: &[(u64, u64)],
    code: impl Fn(u64) -> bool,
) -> Result<Vec<Value>> {
    let at = |e: &Value, k: &str| {
        e[k].as_str()
            .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
            .ok_or_else(|| format!("a function without its {k}: {e}"))
    };
    let mut out = Vec::new();
    let mut listed = Vec::new();
    for e in functions {
        let (start, end) = (at(e, "start")?, at(e, "end")?);
        listed.push(start);
        let first = stubs.partition_point(|s| s.0 < start);
        let inside = &stubs[first..first + stubs[first..].partition_point(|s| s.0 < end)];
        let mut from = start;
        for &(a, b) in inside {
            if from < a && (from == start || code(from)) {
                out.push(piece(e, start, from, a));
            }
            if a == start {
                out.push(piece(e, start, a, b));
            }
            from = b;
        }
        if inside.is_empty() {
            out.push(e.clone());
        } else if from < end && code(from) {
            out.push(piece(e, start, from, end));
        }
    }
    listed.sort_unstable();
    for &(a, b) in stubs {
        if listed.binary_search(&a).is_err() {
            out.push(json!({"start": format!("{a:#x}"), "end": format!("{b:#x}")}));
        }
    }
    let mut out = out
        .into_iter()
        .map(|e| Ok((at(&e, "start")?, e)))
        .collect::<Result<Vec<_>>>()?;
    out.sort_by_key(|e| e.0);
    out.dedup_by_key(|e| e.0);
    Ok(out.into_iter().map(|e| e.1).collect())
}

/// `from..to` of the function `e`; only its first piece keeps what else is known of it.
fn piece(e: &Value, start: u64, from: u64, to: u64) -> Value {
    let mut p = if from == start { e.clone() } else { json!({}) };
    p["start"] = json!(format!("{from:#x}"));
    p["end"] = json!(format!("{to:#x}"));
    p
}

/// Writes `functions` (the loader's list) to `out` with the stubs of `elf` cut out. Returns how
/// many there are; with none, nothing is written.
pub fn split(elf: &[u8], functions: &Path, out: &Path) -> Result<usize> {
    let stubs = find(elf);
    if stubs.is_empty() {
        return Ok(0);
    }
    let list: Vec<Value> = serde_json::from_slice(&read(functions)?)
        .map_err(|e| format!("{}: {e}", functions.display()))?;
    let segments = spu::segments(elf);
    let code =
        |a| spu::read(elf, &segments, a, 4).is_some_and(|w| w != [0; 4] && w != [0x60, 0, 0, 0]);
    let list = cut(&list, &stubs, code)?;
    let text = serde_json::to_vec_pretty(&list).map_err(|e| e.to_string())?;
    write(out, &text)?;
    Ok(stubs.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: [u32; 4] = [0xF841_0028, 0x3C42_FFFE, 0x3842_00DC, 0x4828_83D4];
    const LONG: [u32; 7] = [
        0xF841_0028,
        0x3C42_0001,
        0x3842_1234,
        0x3D60_0012,
        0x396B_0040,
        0x7D69_03A6,
        0x4E80_0420,
    ];

    #[test]
    fn both_forms_are_stubs_and_a_call_is_not() {
        assert_eq!(stub(&SHORT), Some(16));
        assert_eq!(stub(&LONG), Some(28));
        let mut call = SHORT;
        call[3] |= 1; // bl: code that goes on after it
        assert_eq!(stub(&call), None);
        assert_eq!(stub(&LONG[..6]), None);
        assert_eq!(stub(&SHORT[..3]), None);
    }

    #[test]
    fn each_stub_is_a_function_and_the_code_around_them_is_kept() {
        let f = |s: u64, e: u64| json!({"start": format!("{s:#x}"), "end": format!("{e:#x}")});
        let mut named = f(0x100, 0x180);
        named["toc"] = json!("0x9000");
        let stubs = [
            (0x120, 0x130),
            (0x130, 0x14C),
            (0x160, 0x170),
            (0x200, 0x210),
        ];
        // 0x14C..0x160 is code, 0x170..0x180 padding; one stub is a listed function's start.
        let got = cut(
            &[named.clone(), f(0x180, 0x1A0), f(0x200, 0x210)],
            &stubs,
            |a| a != 0x170,
        );
        named["end"] = json!("0x120");
        assert_eq!(
            got.unwrap(),
            [
                named,
                f(0x120, 0x130),
                f(0x130, 0x14C),
                f(0x14C, 0x160),
                f(0x160, 0x170),
                f(0x180, 0x1A0),
                f(0x200, 0x210),
            ]
        );
    }
}
