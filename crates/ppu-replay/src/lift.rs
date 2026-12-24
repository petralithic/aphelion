//! An index of a game build's lifted PPU sources (`out/<profile>/recomp/ppu_recomp_*.cpp`):
//! where each `func_XXXXXXXX` is defined, which lifted functions it names and which runtime
//! services it calls. build.rs uses it to compile only the functions a recording can reach,
//! and `ppu-closure` to pick functions worth recording. Shared by both through `#[path]`, so
//! it depends on std alone.
//!
//! The lifter writes each file as a preamble (includes, helpers, extern declarations) followed
//! by nothing but function definitions, each opening with `void func_XXXXXXXX(ppu_context* ctx) {`
//! at the start of a line and closing with a `}` alone on a line.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// What a function's own body calls besides lifted functions and guest memory.
pub mod feat {
    /// `ps3_indirect_call`: a call through CTR (vtables, callbacks).
    pub const INDIRECT: u32 = 1;
    /// `lv2_syscall`.
    pub const SYSCALL: u32 = 2;
    /// `ps3_hle_call`: a firmware import.
    pub const HLE: u32 = 4;
    /// `ppu_timebase_now` (mftb): reads the host clock.
    pub const TIME: u32 = 8;
    /// A game hook (`acit_*`, `acit_*`, `aph_*`).
    pub const HOOK: u32 = 16;
    /// `stwcx.`/`stdcx.`: a store-conditional (locks, counters shared between threads).
    pub const RESV: u32 = 32;
    /// `or 31,31,31` (the PPU's low-priority hint): a spin-wait on another thread.
    pub const SPIN: u32 = 64;

    pub const NAMES: [(u32, &str); 7] = [
        (INDIRECT, "indirect"),
        (SYSCALL, "syscall"),
        (HLE, "hle"),
        (TIME, "timebase"),
        (HOOK, "hook"),
        (RESV, "stwcx"),
        (SPIN, "spin"),
    ];

    pub fn names(f: u32) -> String {
        let v: Vec<&str> = NAMES
            .iter()
            .filter(|(b, _)| f & b != 0)
            .map(|(_, n)| *n)
            .collect();
        if v.is_empty() {
            "pure".into()
        } else {
            v.join(",")
        }
    }
}

/// One lifted function.
#[derive(Clone, Debug)]
pub struct Func {
    /// Index into [`Lift::files`].
    pub file: usize,
    /// Byte range of its definition, from `void` to the closing `}` and its newline.
    pub start: usize,
    pub end: usize,
    /// The lifted functions it names (calls, trampolines), itself excluded.
    pub refs: Vec<u32>,
    /// [`feat`] bits of its own body.
    pub feat: u32,
}

pub struct Lift {
    pub dir: PathBuf,
    pub files: Vec<PathBuf>,
    /// Where each file's preamble ends (its first function definition).
    pub preamble: Vec<usize>,
    pub funcs: HashMap<u32, Func>,
}

const HEAD: &[u8] = b"void func_";
/// How a definition's parameter list reads: plain, or with the lifter's `PPU_NOALIAS`.
const SIGS: [&[u8]; 2] = [b"(ppu_context* ctx) {", b"(ppu_context* PPU_NOALIAS ctx) {"];
/// The end of every signature in [`SIGS`].
const SIG_END: &[u8] = b" ctx) {";

fn hex8(b: &[u8]) -> Option<u32> {
    if b.len() < 8 || !b[..8].iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    // An address is followed by a non-identifier byte (`(`, `;`, `,`, `)`).
    if b.get(8)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
    {
        return None;
    }
    u32::from_str_radix(std::str::from_utf8(&b[..8]).ok()?, 16).ok()
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() {
        return None;
    }
    memchr::memmem::find(&hay[from..], needle).map(|p| p + from)
}

/// The function definitions in one file: (address, start, end).
fn defs(text: &[u8]) -> Vec<(u32, usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(p) = find(text, HEAD, i) {
        i = p + HEAD.len();
        if p != 0 && text[p - 1] != b'\n' {
            continue;
        }
        let Some(addr) = hex8(&text[i..]) else {
            continue;
        };
        if !SIGS.iter().any(|s| text[i + 8..].starts_with(s)) {
            continue;
        }
        // The body ends at the first "\n}\n".
        let end = find(text, b"\n}\n", i).map_or(text.len(), |e| e + 3);
        out.push((addr, p, end));
        i = end;
    }
    out
}

/// Identifier prefixes that set a [`feat`] bit when a body names them.
const MARKS: [(&[u8], u32); 8] = [
    (b"ps3_indirect_call", feat::INDIRECT),
    (b"lv2_syscall(", feat::SYSCALL),
    (b"ps3_hle_call(", feat::HLE),
    (b"ppu_timebase_now(", feat::TIME),
    (b"acit_", feat::HOOK),
    (b"aph_", feat::HOOK),
    (b"ppu_stwcx32(", feat::RESV),
    (b"ppu_stdcx64(", feat::RESV),
];
const SPIN_LINE: &[u8] = b"ctx->gpr[31] = ctx->gpr[31] | ctx->gpr[31];";

/// One pass over a body: the functions it names and its [`feat`] bits. Only identifiers are
/// looked at (a match must start after a non-identifier byte).
fn scan_body(addr: u32, b: &[u8]) -> (Vec<u32>, u32) {
    let mut refs = BTreeSet::new();
    let mut f = 0;
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut i = find(b, SIG_END, 0).unwrap_or(0);
    while i < b.len() {
        let c = b[i];
        if !matches!(c, b'f' | b'p' | b'l' | b'r' | b'a' | b'c') || (i > 0 && ident(b[i - 1])) {
            i += 1;
            continue;
        }
        let rest = &b[i..];
        if c == b'f' && rest.starts_with(b"func_") {
            if let Some(a) = hex8(&rest[5..])
                && a != addr
            {
                refs.insert(a);
            }
            i += 13;
            continue;
        }
        if c == b'c' && rest.starts_with(SPIN_LINE) {
            f |= feat::SPIN;
        }
        for (m, bit) in MARKS {
            if rest.starts_with(m) {
                f |= bit;
            }
        }
        i += 1;
    }
    (refs.into_iter().collect(), f)
}

impl Lift {
    /// Indexes every `ppu_recomp_*.cpp` in `dir`.
    pub fn index(dir: &Path) -> std::io::Result<Lift> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("ppu_recomp_") && n.ends_with(".cpp"))
            })
            .collect();
        files.sort();
        let mut funcs = HashMap::new();
        let mut preamble = Vec::new();
        for (fi, path) in files.iter().enumerate() {
            let text = std::fs::read(path)?;
            let d = defs(&text);
            preamble.push(d.first().map_or(text.len(), |x| x.1));
            for (addr, start, end) in d {
                let (refs, feat) = scan_body(addr, &text[start..end]);
                funcs.insert(
                    addr,
                    Func {
                        file: fi,
                        start,
                        end,
                        refs,
                        feat,
                    },
                );
            }
        }
        Ok(Lift {
            dir: dir.to_path_buf(),
            files,
            preamble,
            funcs,
        })
    }

    /// Every lifted function `roots` can reach by name, roots included, in address order.
    /// Names the index doesn't define (an address that isn't a function) are left out.
    pub fn closure(&self, roots: impl IntoIterator<Item = u32>) -> BTreeSet<u32> {
        let mut seen = BTreeSet::new();
        let mut todo: Vec<u32> = roots.into_iter().collect();
        while let Some(a) = todo.pop() {
            let Some(f) = self.funcs.get(&a) else {
                continue;
            };
            if seen.insert(a) {
                todo.extend(f.refs.iter().copied());
            }
        }
        seen
    }

    /// The closure's functions grouped by source file: file index to (start, end) ranges.
    pub fn by_file(&self, set: &BTreeSet<u32>) -> BTreeMap<usize, Vec<(u32, usize, usize)>> {
        let mut m: BTreeMap<usize, Vec<(u32, usize, usize)>> = BTreeMap::new();
        for a in set {
            let f = &self.funcs[a];
            m.entry(f.file).or_default().push((*a, f.start, f.end));
        }
        for v in m.values_mut() {
            v.sort_by_key(|x| x.1);
        }
        m
    }
}
