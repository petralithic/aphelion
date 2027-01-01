//! SPU modules without a header, which only the game's own code can say where they are: the
//! `[[spu.module]]` tables of its game.toml. Each is checked against the executable before it
//! is lifted, since a wrong address or size would lift data without a word.

use super::*;
use acit_lift::game::ListedModule;
use perihelion_compiler::tools::spu_disasm::{Insn, Mnemonic as M, decode};

/// Their image ids, after those of the relocatable job modules (from 500, at most 200).
pub(super) const IMAGE_ID_BASE: usize = 700;

type Segs = [(u64, u64, u64)];

/// One of them, ready to lift: its block, and where in it the 16 bytes are that tell it.
pub(super) struct Listed {
    pub block: Block,
    pub anchor: usize,
    pub movable: bool,
}

fn name(m: &ListedModule) -> String {
    format!("mod_{:06X}", m.address)
}

/// Where a relative or absolute branch goes, from its 16-bit word offset.
fn target(i: &Insn) -> u32 {
    let words = (i.raw >> 7) & 0xFFFF;
    let from = if matches!(i.mn, M::Bra | M::Brasl) {
        0
    } else {
        i.addr
    };
    // The offset is signed: 14 of its bits are local store's 256 KB, so its sign wraps away.
    from.wrapping_add(words << 2) & 0x3_FFFC
}

/// Follows the code from every entry: each word reached must be an instruction, no path may
/// run off the module's end, and one that can move may not branch out of itself.
fn check_code(raw: &[u8], base: u32, entries: &[u64], movable: bool) -> Result<()> {
    let words = spu::be_words(raw);
    let end = base + 4 * words.len() as u32;
    let mut seen = vec![false; words.len()];
    let mut todo: Vec<u32> = entries.iter().map(|&e| base + e as u32).collect();
    while let Some(at) = todo.pop() {
        if !(base..end).contains(&at) {
            return Err(format!("its code runs off its end at LS {at:#X}"));
        }
        let n = ((at - base) / 4) as usize;
        if std::mem::replace(&mut seen[n], true) {
            continue;
        }
        let i = decode(words[n], at);
        // A word of 0 is `stop 0`: what lies between modules, not what code runs into.
        if i.mn == M::Word || i.raw == 0 {
            return Err(format!("no code at LS {at:#X} ({:08X})", i.raw));
        }
        let absolute = matches!(i.mn, M::Bra | M::Brasl);
        let conditional = matches!(i.mn, M::Brz | M::Brnz | M::Brhz | M::Brhnz);
        if absolute || conditional || matches!(i.mn, M::Br | M::Brsl) {
            let to = target(&i);
            if (base..end).contains(&to) {
                todo.push(to);
            } else if movable && !absolute {
                return Err(format!("a branch out of it at LS {at:#X}, and it can move"));
            }
        }
        if !matches!(i.mn, M::Br | M::Bra | M::Bi | M::Iret | M::Stop) {
            todo.push(at + 4);
        }
    }
    Ok(())
}

/// The first 16 bytes of `raw` that `d` holds nowhere else.
///
/// The runtime tells a module by these and the function it enters (spu_channels.c). Modules
/// start alike more often than not, and local store keeps what was in it, so they must fit no
/// other module, no job and nothing else the game could load.
fn anchor(d: &[u8], raw: &[u8]) -> Option<usize> {
    let once = |w: &[u8]| {
        let first = acit_lift::find(d, w);
        first.is_some_and(|a| acit_lift::find_from(d, w, a + 1).is_none())
    };
    (0..raw.len().saturating_sub(15))
        .step_by(16)
        .find(|&a| once(&raw[a..a + 16]))
}

/// The modules of `list`, checked against the executable `d`.
pub(super) fn listed(d: &[u8], sg: &Segs, list: &[ListedModule]) -> Result<Vec<Listed>> {
    list.iter()
        .map(|m| {
            let name = name(m);
            let at = |e: String| format!("spu.module {:#X}: {e}", m.address);
            let raw = spu::read(d, sg, m.address, m.size)
                .ok_or_else(|| at("not in a loaded segment".into()))?;
            let base = m.base.unwrap_or(game::RELOC_BASE);
            let mut entries = m.entries.clone();
            entries.push(0);
            check_code(raw, base as u32, &entries, m.base.is_none()).map_err(at)?;
            let anchor =
                anchor(d, raw).ok_or_else(|| at("the executable has all of it twice".into()))?;
            let mut args = Vec::new();
            if m.base.is_none() {
                args.push("--reloc".to_string());
            }
            args.extend(game::extra_funcs(
                &entries.iter().map(|e| base + e).collect(),
            ));
            Ok(Listed {
                block: Block {
                    name,
                    raw: raw.to_vec(),
                    base,
                    entry: base,
                    args,
                },
                anchor,
                movable: m.base.is_none(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const VA: u64 = 0x0100_0000;
    const IL: u32 = 0x4080_0001; // il r1, 0
    const BI: u32 = 0x3500_0000; // bi r0

    const fn br(words: u32) -> u32 {
        0x3200_0000 | (words & 0xFFFF) << 7
    }

    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_be_bytes()).collect()
    }

    fn module(address: u64, size: u64, base: Option<u64>) -> ListedModule {
        ListedModule {
            address: VA + address,
            size,
            base,
            entries: Vec::new(),
        }
    }

    #[test]
    fn only_code_is_taken() {
        let check = |w: &[u32], movable| check_code(&bytes(w), 0x1000, &[0], movable);
        // What lies past the return is not looked at.
        check(&[IL, BI, 0xFFFF_FFFF], true).unwrap();
        check(&[br(2), 0, IL, BI], true).unwrap();
        // Backwards, to itself.
        check(&[IL, br(0xFFFF)], true).unwrap();
        assert!(check(&[IL, 0], true).unwrap_err().contains("no code"));
        assert!(check(&[br(2), 0, 0xFFFF_FFFF], true).is_err());
        assert!(check(&[IL, IL], true).unwrap_err().contains("off its end"));
        // Out of the module: only from one that stays where it is.
        assert!(check(&[br(8)], true).unwrap_err().contains("it can move"));
        check(&[br(8)], false).unwrap();
        // A second entry is code too.
        assert!(check_code(&bytes(&[BI, 0]), 0, &[0, 4], true).is_err());
    }

    #[test]
    fn modules_that_start_alike_are_told_apart() {
        let same = [IL, IL, IL, IL];
        let (a, b) = ([same, [IL, IL, IL, BI]], [same, [IL, IL, br(1), BI]]);
        let mut d = bytes(a.as_flattened());
        d.extend(bytes(b.as_flattened()));
        let sg = [(VA, 0, d.len() as u64)];
        let list = [module(0, 0x20, Some(0x1000)), module(0x20, 0x20, None)];
        let l = listed(&d, &sg, &list).unwrap();
        assert_eq!((l[0].anchor, l[1].anchor), (0x10, 0x10));
        assert_eq!(l[0].block.args, ["--extra-funcs", "0x1000"]);
        assert_eq!(l[1].block.args, ["--reloc", "--extra-funcs", "0x10000"]);
        assert_eq!(
            (l[1].block.name.as_str(), l[1].movable),
            ("mod_1000020", true)
        );
        // The same module twice can't be told apart.
        let twice = [&d[..0x20], &d[..0x20]].concat();
        assert!(listed(&twice, &sg, &list).is_err_and(|e| e.contains("twice")));
        // Past the segment's end.
        assert!(listed(&d, &sg, &[module(0x30, 0x20, None)]).is_err_and(|e| e.contains("segment")));
    }
}
