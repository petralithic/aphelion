//! Guest addresses per game version.
//!
//! Every source in the repository names guest addresses as the USA disc (BCUS98124 1.00) has
//! them. Another disc has the same game at other addresses: [`Map`] moves a USA address to that
//! disc's, from its checked-in table (`games/acit/versions/<TITLE>/addr_map.tsv`) and the rules
//! measured on its executable ([`Rules`]). An address not in the table takes the offset of the
//! nearest lower one in code, or its range's offset in data.
//!
//! Setup code and tools call [`Map::addr`]. Code that runs every frame resolves the addresses
//! it uses once into a struct of plain `u32`s (a `OnceLock` per module) and reads fields.
//!
//! [`check`] proves a conversion: the instructions at the USA address and at the converted one
//! must match (branch targets and address immediates masked).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// Where each kind of address sits on another disc, measured on its executable.
pub struct Rules {
    /// The title id, e.g. `BCES00511`.
    pub title: &'static str,
    /// Code addresses are below this; nearest-lower table entries move them.
    pub code_end: u32,
    /// `(lo, hi, delta)`: every address in `lo..hi` moves by `delta`.
    pub ranges: &'static [(u32, u32, u32)],
    /// Single data words that move by their own delta.
    pub pool: &'static [(u32, u32)],
    /// Functions whose code differs on this disc (checked by hand): [`check`] skips them.
    pub changed: &'static [(u32, &'static str)],
    /// The USA -> this disc table (`usa eu` hex per line, `#` comments).
    table: &'static str,
}

/// The European disc 1.00.
pub const BCES00511: Rules = Rules {
    title: "BCES00511",
    code_end: 0xA5_0000,
    ranges: &[
        (0xAD_0000, 0xC2_0000, 0x800), // SPU code, end of the first segment
        (0xDB_0000, 0xFD_0000, 0x100), // end of the data, bss
    ],
    pool: &[(0xD2_FAA4, 0xC0), (0xD2_F988, 0xC0)], // pointer pool
    changed: &[
        (
            0x0004_E7B8,
            "movie queue: a language lookup is added at its start",
        ),
        (0x0005_1CE4, "a Lua binding table: larger stack frame"),
        (
            0x004C_4C68,
            "hero part masks (func_004C46FC) compiled differently; patch-lift #24 is USA-only",
        ),
    ],
    table: include_str!("../../../games/acit/versions/BCES00511/addr_map.tsv"),
};

/// Every disc [`Map`] knows besides the USA one.
pub const DISCS: &[&Rules] = &[&BCES00511];

/// USA disc addresses to one other disc's.
pub struct Map {
    pub rules: &'static Rules,
    table: BTreeMap<u32, u32>,
    code: Vec<u32>,
}

impl Map {
    /// The map for a title id (`BCES00511`), parsed once.
    #[must_use]
    pub fn for_title(title: &str) -> Option<&'static Self> {
        static EU: OnceLock<Map> = OnceLock::new();
        (title == BCES00511.title).then(|| EU.get_or_init(|| Self::new(&BCES00511)))
    }

    /// The map for a profile id (`BCES00511-1.00`); `None` for the USA disc and update 1.20,
    /// whose sources hold their own addresses.
    #[must_use]
    pub fn for_profile(profile: &str) -> Option<&'static Self> {
        profile.strip_suffix("-1.00").and_then(Self::for_title)
    }

    fn new(rules: &'static Rules) -> Self {
        let table: BTreeMap<u32, u32> = rules
            .table
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .map(|l| {
                let mut w = l.split_whitespace().map(|h| u32::from_str_radix(h, 16));
                match (w.next(), w.next()) {
                    (Some(Ok(a)), Some(Ok(b))) => (a, b),
                    _ => panic!("{}/addr_map.tsv: bad line {l:?}", rules.title),
                }
            })
            .collect();
        let code = table
            .keys()
            .copied()
            .filter(|&a| a < rules.code_end)
            .collect();
        Self { rules, table, code }
    }

    /// The number of addresses in the table.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.table.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// Whether `a` is moved by its nearest lower neighbour (a code address not in the table).
    #[must_use]
    pub fn guessed(&self, a: u32) -> bool {
        !self.table.contains_key(&a)
            && !self.rules.pool.iter().any(|p| p.0 == a)
            && (0x10000..self.rules.code_end).contains(&a)
            && self.code.first().is_some_and(|&c| c <= a)
    }

    /// This disc's address for a USA one; `None` when `a` is not a guest address this disc
    /// moves (a size, a mask, an address outside every rule).
    #[must_use]
    pub fn convert(&self, a: u32) -> Option<u32> {
        if let Some(&b) = self.table.get(&a) {
            return Some(b);
        }
        if let Some(&(_, d)) = self.rules.pool.iter().find(|p| p.0 == a) {
            return Some(a.wrapping_add(d));
        }
        if (0x10000..self.rules.code_end).contains(&a) {
            let i = self.code.partition_point(|&c| c <= a);
            return Some(i.checked_sub(1).map_or(a, |i| {
                let c = self.code[i];
                a.wrapping_add(self.table[&c]).wrapping_sub(c)
            }));
        }
        self.rules
            .ranges
            .iter()
            .find(|r| (r.0..r.1).contains(&a))
            .map(|r| a.wrapping_add(r.2))
    }

    /// This disc's address for a USA one, or the address itself when no rule moves it.
    #[must_use]
    pub fn addr(&self, a: u32) -> u32 {
        self.convert(a).unwrap_or(a)
    }
}

/// A PowerPC executable's loaded segments: `(vaddr, filesz, memsz, offset, flags)`.
pub struct Elf<'a> {
    bytes: &'a [u8],
    pub segs: Vec<(u64, u64, u64, u64, u32)>,
}

impl<'a> Elf<'a> {
    /// Parses a big-endian ELF64's program headers.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        let u16_at = |o: usize| {
            bytes
                .get(o..o + 2)
                .map(|b| u16::from_be_bytes([b[0], b[1]]))
        };
        let u32_at = |o: usize| {
            bytes
                .get(o..o + 4)
                .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        };
        let u64_at = |o: usize| {
            bytes
                .get(o..o + 8)
                .map(|b| u64::from_be_bytes(b.try_into().unwrap_or_default()))
        };
        let bad = || "not a big-endian ELF64".to_string();
        let phoff = usize::try_from(u64_at(0x20).ok_or_else(bad)?).map_err(|_| bad())?;
        let (size, num) = (
            usize::from(u16_at(0x36).ok_or_else(bad)?),
            usize::from(u16_at(0x38).ok_or_else(bad)?),
        );
        let mut segs = Vec::new();
        for i in 0..num {
            let p = phoff + i * size;
            let (Some(t), Some(fl), Some(off), Some(va), Some(fsz), Some(msz)) = (
                u32_at(p),
                u32_at(p + 4),
                u64_at(p + 8),
                u64_at(p + 16),
                u64_at(p + 32),
                u64_at(p + 40),
            ) else {
                return Err(bad());
            };
            if t == 1 && msz != 0 {
                segs.push((va, fsz, msz, off, fl));
            }
        }
        Ok(Self { bytes, segs })
    }

    /// `n` big-endian words of executable code at `va`, if a code segment holds them.
    #[must_use]
    pub fn words(&self, va: u32, n: usize) -> Option<Vec<u32>> {
        let va = u64::from(va);
        let len = 4 * n as u64;
        self.segs.iter().find_map(|&(sva, fsz, _, off, fl)| {
            if fl & 1 == 0 || va < sva || va + len > sva + fsz {
                return None;
            }
            let at = usize::try_from(off + va - sva).ok()?;
            let b = self.bytes.get(at..at + 4 * n)?;
            Some(
                b.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|w| u32::from_be_bytes(*w))
                    .collect(),
            )
        })
    }
}

/// An instruction with what moves between discs masked out: branch targets and the immediates
/// of D-form instructions (addresses and TOC offsets).
const fn mask(w: u32) -> u32 {
    match w >> 26 {
        18 => w & 0xFC00_0003,
        14 | 15 | 24 | 25 | 32..=55 | 58 | 62 => w & 0xFFFF_0000,
        _ => w,
    }
}

/// Checks converted code addresses against both executables.
///
/// At least 14 of the 16 masked instructions at the USA address must match the converted one.
/// Also checks the data range
/// rule (the data segment grew by exactly its delta). Returns how many addresses it checked.
pub fn check(
    map: &Map,
    usa: &Elf,
    target: &Elf,
    converted: impl IntoIterator<Item = (u32, u32)>,
) -> Result<usize, String> {
    let mut bad = Vec::new();
    let mut checked = 0;
    for (a, b) in converted {
        if a >= map.rules.code_end || map.rules.changed.iter().any(|c| c.0 == a) {
            continue;
        }
        let Some(x) = usa.words(a, 16) else {
            continue; // not code in the USA image (a size or an offset)
        };
        checked += 1;
        let same = target.words(b, 16).map_or(0, |y| {
            x.iter()
                .zip(&y)
                .filter(|(p, q)| mask(**p) == mask(**q))
                .count()
        });
        if same < 14 {
            bad.push((a, b));
        }
    }
    let delta = u64::from(map.rules.ranges.last().map_or(0, |r| r.2));
    let (Some(du), Some(dt)) = (usa.segs.get(1), target.segs.get(1)) else {
        return Err("an executable without a data segment".into());
    };
    if dt.1.wrapping_sub(du.1) != delta || dt.2.wrapping_sub(du.2) != delta {
        return Err(format!(
            "The {} data segment did not grow by 0x{delta:X}: the data range rule in guest-addr is wrong.",
            map.rules.title
        ));
    }
    if !bad.is_empty() {
        let list: Vec<String> = bad
            .iter()
            .map(|(a, b)| format!("  0x{a:08X} -> 0x{b:08X}"))
            .collect();
        return Err(format!(
            "{} converted address(es) do not land on the same code in {}:\n{}\nAdd the right ones to versions/{}/addr_map.tsv.",
            bad.len(),
            map.rules.title,
            list.join("\n"),
            map.rules.title
        ));
    }
    Ok(checked)
}

/// The set of addresses a conversion touched, for [`check`] and the report.
#[derive(Default)]
pub struct Converted {
    pub pairs: BTreeMap<u32, u32>,
    pub guessed: BTreeSet<u32>,
}

impl Converted {
    /// Converts through `map`, remembering the pair (and whether it was guessed).
    pub fn convert(&mut self, map: &Map, a: u32) -> Option<u32> {
        let b = map.convert(a)?;
        self.pairs.insert(a, b);
        if map.guessed(a) {
            self.guessed.insert(a);
        }
        Some(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_eu_table_loads_and_moves_addresses() {
        let m = Map::for_profile("BCES00511-1.00").unwrap();
        assert!(m.len() > 2000);
        assert!(Map::for_profile("BCUS98124-1.00").is_none());
        assert!(Map::for_profile("BCUS98124-1.20").is_none());
        // The level word (data range, +0x100) and the igPm pointer (pool, +0xC0).
        assert_eq!(m.addr(0x00EF_7C90), 0x00EF_7D90);
        assert_eq!(m.addr(0x00D2_FAA4), 0x00D2_FB64);
        // SPU code range.
        assert_eq!(m.addr(0x00B6_3680), 0x00B6_3E80);
        // Sizes and other numbers stay.
        assert_eq!(m.convert(0x388), None);
        assert_eq!(m.addr(0x388), 0x388);
    }

    #[test]
    fn code_moves_with_its_nearest_lower_entry() {
        let m = Map::for_title("BCES00511").unwrap();
        let (&c, &e) = m.table.range(0x20_0000..).next().unwrap();
        assert_eq!(m.convert(c), Some(e));
        if !m.table.contains_key(&(c + 8)) {
            assert_eq!(m.convert(c + 8), Some(e + 8));
            assert!(m.guessed(c + 8));
        }
        assert!(!m.guessed(c));
    }

    #[test]
    fn the_mask_keeps_opcodes_and_registers() {
        // bl with another target, addi with another immediate: same after the mask.
        assert_eq!(mask(0x4800_1235), mask(0x4BFF_0001));
        assert_eq!(mask(0x3863_1234), mask(0x3863_5678));
        assert_ne!(mask(0x3863_1234), mask(0x3864_1234));
        // An X-form instruction keeps everything.
        assert_ne!(mask(0x7C63_2214), mask(0x7C63_2215));
    }
}

/// Update 1.20's addresses for the disc ones host code names (games/acit/versions).
const UPDATE_BINDINGS: &str =
    include_str!("../../../games/acit/versions/BCUS98124-1.20-host-bindings.tsv");

/// A game version the engine runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Version {
    /// BCUS98124 disc 1.00: the addresses every source names.
    Usa100,
    /// BCUS98124 update 1.20.
    Usa120,
    /// BCES00511 disc 1.00.
    Eu100,
}

/// `hero_get_health\0`, the Lua binding name whose place tells 1.00 from 1.20.
const SIGNATURE: [u32; 4] = [0x6865_726F, 0x5F67_6574, 0x5F68_6561, 0x6C74_6800];

impl Version {
    #[must_use]
    pub const fn profile(self) -> &'static str {
        match self {
            Self::Usa100 => "BCUS98124-1.00",
            Self::Usa120 => "BCUS98124-1.20",
            Self::Eu100 => "BCES00511-1.00",
        }
    }

    /// The version of the game in guest memory (`read32` reads a big-endian guest word), or
    /// `None` before it is loaded: where `hero_get_health`'s name sits tells USA 1.00 from 1.20.
    /// Another disc is known from the build (`APH_GAME_PROFILE` when the engine was compiled, as
    /// the pipeline exports it), its name at its own address.
    pub fn detect(read32: impl Fn(u32) -> u32) -> Option<Self> {
        let at = |base: u32| (0..4).all(|k| read32(base + 4 * k) == SIGNATURE[k as usize]);
        if option_env!("APH_GAME_PROFILE") == Some("BCES00511-1.00") {
            return at(Self::Eu100.addr(0x00AB_6960)).then_some(Self::Eu100);
        }
        if at(0x00AB_6960) {
            Some(Self::Usa100)
        } else if at(0x00AB_65E8) {
            Some(Self::Usa120)
        } else {
            None
        }
    }

    /// This version's address for a USA 1.00 one. Update 1.20 maps the addresses its table
    /// (`BCUS98124-1.20-host-bindings.tsv`) has and keeps the rest; another disc moves them
    /// through its [`Map`].
    #[must_use]
    pub fn addr(self, usa: u32) -> u32 {
        match self {
            Self::Usa100 => usa,
            Self::Eu100 => Map::for_title(BCES00511.title).map_or(usa, |m| m.addr(usa)),
            Self::Usa120 => update_bindings().get(&usa).copied().unwrap_or(usa),
        }
    }
}

fn update_bindings() -> &'static BTreeMap<u32, u32> {
    static T: OnceLock<BTreeMap<u32, u32>> = OnceLock::new();
    T.get_or_init(|| {
        let mut lines = UPDATE_BINDINGS.lines();
        let head: Vec<&str> = lines.next().unwrap_or("").split('\t').collect();
        let col = |n: &str| head.iter().position(|h| *h == n);
        let (Some(d), Some(u)) = (col("disc_address"), col("update120_address")) else {
            return BTreeMap::new();
        };
        lines
            .filter_map(|l| {
                let r: Vec<&str> = l.split('\t').collect();
                let hex = |i: usize| r.get(i).and_then(|h| u32::from_str_radix(h, 16).ok());
                Some((hex(d)?, hex(u)?))
            })
            .collect()
    })
}

/// The running game's version, detected once guest memory holds it and then remembered.
pub fn running(read32: impl Fn(u32) -> u32) -> Option<Version> {
    static V: OnceLock<Version> = OnceLock::new();
    if let Some(&v) = V.get() {
        return Some(v);
    }
    let v = Version::detect(read32)?;
    Some(*V.get_or_init(|| v))
}

#[cfg(test)]
mod version_tests {
    use super::*;

    #[test]
    fn versions_map_their_addresses() {
        assert_eq!(Version::Usa100.addr(0x00E2_4E78), 0x00E2_4E78);
        assert_eq!(Version::Usa120.addr(0x00E2_4E78), 0x00E2_4FF8);
        assert_eq!(Version::Usa120.addr(0x00EF_7C90), 0x00EF_7E90);
        assert_eq!(Version::Usa120.addr(0x00AB_0000), 0x00AB_0000); // not in its table: kept
        assert_eq!(Version::Eu100.addr(0x00EF_7C90), 0x00EF_7D90);
    }

    #[test]
    fn the_name_tells_the_versions_apart() {
        let mem = |base: u32| {
            move |a: u32| {
                a.checked_sub(base)
                    .and_then(|o| SIGNATURE.get(o as usize / 4).copied())
                    .unwrap_or(0)
            }
        };
        assert_eq!(Version::detect(mem(0x00AB_6960)), Some(Version::Usa100));
        assert_eq!(Version::detect(mem(0x00AB_65E8)), Some(Version::Usa120));
        assert_eq!(Version::detect(|_| 0), None);
    }
}
