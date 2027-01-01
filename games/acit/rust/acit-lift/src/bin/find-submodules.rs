//! find-submodules <dump dir> [EBOOT.ELF] [--root DIR]: which job modules sit where in local
//! store?
//!
//! igPm loads a job at LS 0x100, and a job may load further job modules above itself at a base
//! of its own choosing (39 of them live in the EBOOT's data segment, 0xDB4180..0xDDD380, outside
//! lift-spu-jobs' main scan). Those ran in the SPU interpreter: one second per frame in the
//! Great Clock.
//!
//! Reads the local-store snapshots the runtime writes with `SPU_DUMP_JOBS=<dir>` (one per parent
//! job the first time it reaches unlifted code), finds every job module from the EBOOT at an
//! address other than 0x100, and merges the (module EA, LS base, parent GUID) rows into
//! scripts/spu_submodules.txt, which `lift-spu-jobs --sub` lifts as content-matched overlays at
//! those bases. Run the game again afterwards: a parent that loads several modules only dumps
//! at its first miss, so repeat until `SPU_INTERP_STATS=10` counts no more
//! interpreted instructions.
//!
//! A module is recognised by its code, not its header: once a module is in place its first
//! 0x30 bytes are rewritten (the GUID reads DEADDEAD... or zero).
//!
//! Replaces scripts/find_submodules.py.

use acit_lift::spu::{read, segments};
use acit_lift::{Result, default_root};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Where a loaded module still matches the EBOOT.
const ANCHOR: u64 = 0x30;
/// Bytes that must match from the anchor.
const SPAN: u64 = 0x100;
const TABLE: &str = "scripts/spu_submodules.txt";

type Segs = [(u64, u64, u64)];

/// EA of every 16-byte job header (four `ila $r2, imm`) in the image.
fn all_headers(d: &[u8], sg: &Segs) -> Vec<u64> {
    let mut hs = Vec::new();
    for &(va, off, fs) in sg {
        let mut a = (va + 15) & !15;
        while a + 16 < va + fs {
            let at = usize::try_from(off + a - va).unwrap_or(usize::MAX);
            if let Some(b) = d.get(at..at + 16)
                && b.as_chunks::<4>().0.iter().all(|w| {
                    let w = u32::from_be_bytes(*w);
                    (w >> 25) == 0x21 && (w & 0x7F) == 2
                })
            {
                hs.push(a);
            }
            a += 16;
        }
    }
    hs.sort_unstable();
    hs
}

/// `(module EA, LS base, parent GUID hex)` rows of the table.
fn read_table(path: &Path) -> BTreeSet<(u64, u64, String)> {
    let mut rows = BTreeSet::new();
    for line in fs::read_to_string(path).unwrap_or_default().lines() {
        let p: Vec<&str> = line
            .split('#')
            .next()
            .unwrap_or("")
            .split_whitespace()
            .collect();
        if let [ea, base, parent, ..] = p.as_slice()
            && let (Ok(ea), Ok(base)) = (u64::from_str_radix(ea, 16), u64::from_str_radix(base, 16))
        {
            rows.insert((ea, base, (*parent).to_owned()));
        }
    }
    rows
}

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

fn find(root: &Path, dump_dir: &Path, elf: &Path) -> Result<()> {
    let d = acit_lift::read(elf)?;
    let sg = segments(&d);
    let heads = all_headers(&d, &sg);
    let mut by_code: HashMap<&[u8], Vec<u64>> = HashMap::new();
    for &h in &heads {
        if let Some(c) = read(&d, &sg, h + ANCHOR, 16)
            && c.iter().filter(|&&b| b == 0).count() < 12
        {
            by_code.entry(c).or_default().push(h);
        }
    }

    // Matching 16-byte blocks over the module's length (to the next header).
    let score = |ls: &[u8], base: u64, ea: u64| -> usize {
        let nxt = heads
            .iter()
            .copied()
            .find(|&h| h > ea)
            .unwrap_or(ea + 0x30000);
        let size = (nxt - ea).min(0x30000).min(ls.len() as u64 - base);
        let Some(raw) = read(&d, &sg, ea, size) else {
            return 0;
        };
        (ANCHOR..size.saturating_sub(15))
            .step_by(16)
            .filter(|&o| {
                let (b, o) = ((base + o) as usize, o as usize);
                ls.get(b..b + 16) == raw.get(o..o + 16)
            })
            .count()
    };

    let table = root.join(TABLE);
    let mut rows = read_table(&table);
    let before = rows.len();
    let mut dumps: Vec<PathBuf> = fs::read_dir(dump_dir)
        .map_err(|e| format!("{}: {e}", dump_dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "ls"))
        .collect();
    dumps.sort();
    for path in dumps {
        let ls = acit_lift::read(&path)?;
        let Some(parent) = ls.get(0x100..0x110).map(hex) else {
            continue;
        };
        let len = ls.len() as u64;
        let mut base = 0;
        while base + ANCHOR + SPAN < len {
            let here = base;
            base += 16;
            if here == 0x100 {
                continue; // the parent itself (lifted by the main scan)
            }
            let (a, s) = ((here + ANCHOR) as usize, SPAN as usize);
            let Some(cands) = by_code.get(&ls[a..a + 16]) else {
                continue;
            };
            let cands: Vec<u64> = cands
                .iter()
                .copied()
                .filter(|&ea| read(&d, &sg, ea + ANCHOR, SPAN) == Some(&ls[a..a + s]))
                .collect();
            // Modules can share their opening code: keep the one that matches furthest (the
            // first of equals, as max() over the candidates in header order).
            let Some(ea) = cands
                .iter()
                .copied()
                .rev()
                .max_by_key(|&e| score(&ls, here, e))
            else {
                continue;
            };
            if rows.insert((ea, here, parent.clone())) {
                println!("{}: module {ea:06X} at LS {here:05X}", &parent[..8]);
            }
        }
    }
    let mut out = String::from(
        "# Job modules a parent job loads above itself:\n\
         #   <module EBOOT EA> <LS base> <parent job GUID (LS 0x100)>   (hex)\n\
         # Generated and merged by find-submodules (rust/acit-lift) from SPU_DUMP_JOBS snapshots;\n\
         # lifted by lift-spu-jobs --sub as content-matched overlays at these bases.\n",
    );
    for (ea, base, parent) in &rows {
        let _ = writeln!(out, "{ea:06X} {base:05X} {parent}");
    }
    acit_lift::write(&table, out.as_bytes())?;
    println!(
        "{} row(s) in {TABLE} ({} new)",
        rows.len(),
        rows.len() - before
    );
    Ok(())
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut root = default_root();
    let mut pos = Vec::new();
    while let Some(a) = args.next() {
        if a == "--root" {
            root = args.next().map_or(root, PathBuf::from);
        } else {
            pos.push(PathBuf::from(a));
        }
    }
    let Some(dump) = pos.first() else {
        eprintln!("usage: find-submodules <dump dir> [EBOOT.ELF] [--root DIR]");
        return ExitCode::from(2);
    };
    let elf = pos
        .get(1)
        .cloned()
        .unwrap_or_else(|| root.join("input/EBOOT.ELF"));
    match find(&root, dump, &elf) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("find-submodules: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_keeps_table_rows() {
        let dir = std::env::temp_dir().join(format!("find-sub-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let t = dir.join("t.txt");
        fs::write(&t, "# head\nDB4180 10680 abcd  # note\nbad\n").unwrap();
        let rows = read_table(&t);
        assert_eq!(
            rows.into_iter().collect::<Vec<_>>(),
            vec![(0xDB4180, 0x10680, "abcd".to_string())]
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
