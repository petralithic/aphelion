//! Shared pieces of the Aphelion lift tools: the checkout root, the lifted sources, byte-string
//! editing that behaves like the Python str methods the tools were first written with, and
//! the game profiles (versions/profiles.json).

pub mod boots_steer;
pub mod code_number;
pub mod ctxpass;
pub mod drain;
mod frame_count;
pub mod game;
pub mod game_ppu;
mod half_step;
mod half_step_apart;
pub mod host;
pub mod package;
pub mod profile;
pub mod reg_locals;
pub mod release;
pub mod spu;
pub mod symbols;
pub mod toc_stubs;
pub mod update120;
pub mod vmx;
mod wind_up;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub type Result<T> = std::result::Result<T, String>;

/// The Aphelion checkout: the first ancestor of this executable that has versions/profiles.json,
/// else the one this crate was built in.
pub fn default_root() -> PathBuf {
    if let Ok(exe) = env::current_exe() {
        for dir in exe.ancestors().skip(1) {
            if dir.join("versions/profiles.json").is_file() {
                return dir.to_path_buf();
            }
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// RECOMP/ppu_recomp_*.cpp, sorted by name.
pub fn lifted_sources(recomp: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(recomp)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("ppu_recomp_") && n.ends_with(".cpp"))
        })
        .collect();
    v.sort();
    v
}

pub fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn write(path: &Path, data: &[u8]) -> Result<()> {
    fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()))
}

/// The extensions of the text files the lifters write (sources, headers, lists, JSON). The
/// binary ones they write too (`*_image.bin`, `bodies`, ELF copies) are never rewritten.
pub const TEXT_OUTPUT: &[&str] = &[
    "c", "cc", "cpp", "h", "hpp", "inc", "s", "ld", "def", "txt", "json", "csv", "cmake", "md",
    "map", "list", "log", "toml", "yaml", "yml", "py", "rs",
];

/// Whether `path` is one of the lifters' text outputs (`TEXT_OUTPUT`, any case).
pub fn is_text_output(path: &Path) -> bool {
    path.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| TEXT_OUTPUT.iter().any(|t| x.eq_ignore_ascii_case(t)))
}

/// Rewrites each text file (`is_text_output`) under `dir` that holds a "\r\n" to "\n" and
/// returns how many changed. ps3recomp's Python tools write in text mode, which on Windows
/// ends lines with "\r\n"; the passes over their output match "\n". Binary files are left as is.
pub fn lf_tree(dir: &Path) -> Result<usize> {
    let mut changed = 0;
    for e in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = e.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        if path.is_dir() {
            changed += lf_tree(&path)?;
            continue;
        }
        if !is_text_output(&path) {
            continue;
        }
        let bytes = read(&path)?;
        if !bytes.windows(2).any(|w| w == b"\r\n") {
            continue;
        }
        let mut out = Vec::with_capacity(bytes.len());
        for (i, &b) in bytes.iter().enumerate() {
            if !(b == b'\r' && bytes.get(i + 1) == Some(&b'\n')) {
                out.push(b);
            }
        }
        write(&path, &out)?;
        changed += 1;
    }
    Ok(changed)
}

/// The file name, for messages.
pub fn base(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

// ---- byte strings, as Python's str methods ----------------------------------------------

pub fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    memchr::memmem::find(hay, needle)
}

pub fn find_from(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > hay.len() {
        return None;
    }
    memchr::memmem::find(&hay[from..], needle).map(|i| i + from)
}

pub fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    memchr::memmem::rfind(hay, needle)
}

pub fn contains(hay: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(hay, needle).is_some()
}

/// Non-overlapping occurrences, as str.count.
pub fn count(hay: &[u8], needle: &[u8]) -> usize {
    memchr::memmem::find_iter(hay, needle).count()
}

/// s.replace(old, new, 1)
pub fn replace_first(s: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
    match find(s, old) {
        Some(i) => [&s[..i], new, &s[i + old.len()..]].concat(),
        None => s.to_vec(),
    }
}

/// s.replace(old, new)
pub fn replace_all(s: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut last = 0;
    for i in memchr::memmem::find_iter(s, old) {
        out.extend_from_slice(&s[last..i]);
        out.extend_from_slice(new);
        last = i + old.len();
    }
    out.extend_from_slice(&s[last..]);
    out
}

/// s[:a] + mid + s[b:]
pub fn splice(s: &[u8], a: usize, b: usize, mid: &[u8]) -> Vec<u8> {
    [&s[..a], mid, &s[b..]].concat()
}

/// Just past the line of the first #include: where the tools put their declarations.
pub fn after_first_include(src: &[u8]) -> Result<usize> {
    let inc = find(src, b"#include").ok_or("substring not found: no #include in the source")?;
    let nl = find_from(src, b"\n", inc).ok_or("substring not found: no line end after #include")?;
    Ok(nl + 1)
}

/// src with text inserted after the first #include line.
pub fn insert_after_include(src: &[u8], text: &[u8]) -> Result<Vec<u8>> {
    let i = after_first_include(src)?;
    Ok(splice(src, i, i, text))
}

/// str.splitlines(keepends=True): every line boundary Python knows, the UTF-8 ones included.
pub fn splitlines_keepends(s: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < s.len() {
        let len = match s[i] {
            b'\r' if s.get(i + 1) == Some(&b'\n') => 2,
            b'\n' | b'\r' | 0x0b | 0x0c | 0x1c | 0x1d | 0x1e => 1,
            0xc2 if s.get(i + 1) == Some(&0x85) => 2,
            0xe2 if s.get(i + 1) == Some(&0x80) && matches!(s.get(i + 2), Some(0xa8 | 0xa9)) => 3,
            _ => 0,
        };
        if len > 0 {
            out.push(&s[start..i + len]);
            i += len;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// f over items on up to `workers` threads (0: one per core), results in item order.
pub fn parallel_map<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let workers = if workers == 0 { cores } else { workers }.min(items.len().max(1));
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    let r = f(item);
                    out.lock().unwrap()[i] = Some(r);
                }
            });
        }
    });
    out.into_inner()
        .unwrap()
        .into_iter()
        .map(|r| r.unwrap())
        .collect()
}

/// Write `contents` unless the file holds them already (through a .tmp beside it, as the
/// Python scripts' write_registry did).
pub fn write_if_changed(path: &Path, contents: &[u8]) -> Result<()> {
    if fs::read(path).is_ok_and(|old| old == contents) {
        return Ok(());
    }
    let tmp = path.with_extension("tmp");
    write(&tmp, contents)?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// versions/NAME as csv.DictReader(delimiter='\t') reads it: one map per row, keyed by the
/// header line's columns.
pub fn tsv_rows(root: &Path, name: &str) -> Result<Vec<std::collections::HashMap<String, String>>> {
    let path = root.join("versions").join(name);
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut lines = text.lines();
    let header: Vec<String> = lines
        .next()
        .unwrap_or("")
        .split('\t')
        .map(str::to_string)
        .collect();
    Ok(lines
        .filter(|l| !l.is_empty())
        .map(|l| {
            let mut cells = l.split('\t');
            header
                .iter()
                .map(|h| (h.clone(), cells.next().unwrap_or("").to_string()))
                .collect()
        })
        .collect())
}

// ---- lifted function heads ---------------------------------------------------------------

/// How a lifted function's parameter list reads: the lifter writes `ctx` as
/// `ppu_context* PPU_NOALIAS ctx`; lifts from before PPU_NOALIAS, and the tests' small
/// lifts, have plain `ppu_context* ctx`.
pub const LIFTED_PARAMS: [&str; 2] = ["(ppu_context* PPU_NOALIAS ctx)", "(ppu_context* ctx)"];

/// What a lifted file needs to protect a guest setjmp (patch-lift step 1, game_ppu.rs).
pub const SETJMP_DECLS: &str = "
/* acit: guest setjmp/longjmp support (scripts/patch_lift.py) */
#include \"ps3_setjmp.h\"   /* non-unwinding on Windows (tools/ps3recomp/runtime/platform) */
typedef struct RacJbFrame { jmp_buf env; uint32_t guest_buf; struct RacJbFrame* prev; } RacJbFrame;
extern \"C\" void acit_jb_push(RacJbFrame* f, uint32_t guest_buf);
extern \"C\" void acit_jb_pop(RacJbFrame* f);
extern \"C\" void acit_longjmp(uint32_t guest_buf);
";

/// The menus' keycap hook (crates/engine menu_keycaps.rs), declared in the lifted files that
/// call it (patch-lift step 23, the 1.20 recipe). Spelt with PPU_NOESC already, so the
/// noescape pass leaves it as it is and a second run finds it.
pub const MENU_KEYCAPS_DECL: &str = "extern \"C\" void acit_publish_menu_keyboard(ppu_context* PPU_NOESC ctx, uint32_t movie_offset = 4);";

/// Lifts patched before the hook was Rust include its old header, which is gone: the
/// include line goes (the caller declares [`MENU_KEYCAPS_DECL`] instead).
pub fn drop_menu_keycaps_include(src: &[u8]) -> Option<Vec<u8>> {
    let old = b"#include \"menu_keycaps.h\"\n";
    find(src, old).map(|at| splice(src, at, at + old.len(), b""))
}

/// The head line of lifted function NAME as SRC spells it ("void NAME(...) {\n"), or as the
/// lifter spells it when SRC has neither.
pub fn func_head(src: &[u8], name: &str) -> String {
    LIFTED_PARAMS
        .iter()
        .map(|p| format!("void {name}{p} {{\n"))
        .find(|h| contains(src, h.as_bytes()))
        .unwrap_or_else(|| format!("void {name}{} {{\n", LIFTED_PARAMS[0]))
}

/// Whether LINE (no newline) is a lifted function's head, `void func_XXXXXXXX(...) {` with
/// eight upper-case hex digits and either parameter spelling.
pub fn is_func_head(line: &[u8]) -> bool {
    const HEAD: &[u8] = b"void func_";
    let Some(rest) = line.strip_prefix(HEAD) else {
        return false;
    };
    rest.len() > 8
        && rest[..8]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(b))
        && LIFTED_PARAMS
            .iter()
            .any(|p| rest[8..].strip_prefix(p.as_bytes()) == Some(b" {"))
}

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(data);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

// ---- the update recipes' spelling -------------------------------------------------------

/// lwarx/ldarx as the lifter writes them (Perihelion#20: ppu_resv_publish, then the load) and as
/// the update recipes (versions/*-hooks.json), fingerprinted before, spell them (the load, then
/// the reservation address).
static LWARX_NOW: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
    regex::bytes::Regex::new(
        r"ppu_resv_publish\(ctx, \(uint32_t\)ea\); (ctx->gpr\[\d+\] = vm_read(?:32|64)\(ea\); )",
    )
    .unwrap()
});
static LWARX_OLD: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
    regex::bytes::Regex::new(
        r"(ctx->gpr\[\d+\] = vm_read(?:32|64)\(ea\); )ctx->reserve_addr = \(uint32_t\)ea; ",
    )
    .unwrap()
});

/// XER[SO] as the lifter reads it (PPU_SO(ctx), ppu_recomp.h) and as the recipes spell it.
/// Longest first.
const SO_SPELLINGS: [(&str, &str); 2] = [
    ("(PPU_SO(ctx) << 28)", "((ctx->xer >> 31) << 28)"),
    ("PPU_SO(ctx)", "((ctx->xer >> 31) & 1u)"),
];

/// Lifted code as the update recipes spell it.
pub fn to_recipe_spelling(s: &[u8]) -> Vec<u8> {
    let s = SO_SPELLINGS.iter().fold(s.to_vec(), |t, (now, old)| {
        replace_all(&t, now.as_bytes(), old.as_bytes())
    });
    LWARX_NOW
        .replace_all(&s, &b"${1}ctx->reserve_addr = (uint32_t)ea; "[..])
        .into_owned()
}

/// The inverse of to_recipe_spelling, for code a recipe edited.
pub fn from_recipe_spelling(s: &[u8]) -> Vec<u8> {
    let s = SO_SPELLINGS.iter().fold(s.to_vec(), |t, (now, old)| {
        replace_all(&t, old.as_bytes(), now.as_bytes())
    });
    LWARX_OLD
        .replace_all(&s, &b"ppu_resv_publish(ctx, (uint32_t)ea); ${1}"[..])
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lf_tree_turns_crlf_into_lf_and_leaves_lone_cr() {
        let d = std::env::temp_dir().join(format!("acit-lf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("job")).unwrap();
        fs::write(d.join("job/spu_recomp.c"), "a\r\nb\rc\r\n").unwrap();
        fs::write(d.join("ok.h"), "x\n").unwrap();
        fs::write(d.join("job/m_image.bin"), b"\x00\r\n\xff").unwrap();
        assert_eq!(lf_tree(&d).unwrap(), 1);
        assert_eq!(
            fs::read(d.join("job/m_image.bin")).unwrap(),
            b"\x00\r\n\xff"
        );
        assert_eq!(fs::read(d.join("job/spu_recomp.c")).unwrap(), b"a\nb\rc\n");
        assert_eq!(lf_tree(&d).unwrap(), 0);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn recipe_spelling_round_trip() {
        let now = b"_c |= (uint32_t)PPU_SO(ctx); x | (PPU_SO(ctx) << 28);";
        let old = to_recipe_spelling(now);
        assert_eq!(
            old,
            b"_c |= (uint32_t)((ctx->xer >> 31) & 1u); x | ((ctx->xer >> 31) << 28);"
        );
        assert_eq!(from_recipe_spelling(&old), now);
        let now: &[u8] = b"{ uint64_t ea = ctx->gpr[3]; ppu_resv_publish(ctx, (uint32_t)ea); ctx->gpr[9] = vm_read32(ea); ctx->reserve_value = ctx->gpr[9]; }";
        let old = to_recipe_spelling(now);
        assert_eq!(
            old,
            b"{ uint64_t ea = ctx->gpr[3]; ctx->gpr[9] = vm_read32(ea); ctx->reserve_addr = (uint32_t)ea; ctx->reserve_value = ctx->gpr[9]; }"
        );
        assert_eq!(from_recipe_spelling(&old), now);
    }

    #[test]
    fn func_heads() {
        assert!(is_func_head(
            b"void func_0056FF78(ppu_context* PPU_NOALIAS ctx) {"
        ));
        assert!(is_func_head(b"void func_0056FF78(ppu_context* ctx) {"));
        assert!(!is_func_head(b"void func_0056ff78(ppu_context* ctx) {"));
        assert!(!is_func_head(b"void func_0056FF78(ppu_context* ctx);"));
        let old = b"x\nvoid func_00010000(ppu_context* ctx) {\n";
        assert_eq!(
            func_head(old, "func_00010000"),
            "void func_00010000(ppu_context* ctx) {\n"
        );
        assert_eq!(
            func_head(b"", "func_00010000"),
            "void func_00010000(ppu_context* PPU_NOALIAS ctx) {\n"
        );
    }

    #[test]
    fn str_methods() {
        assert_eq!(count(b"aaaa", b"aa"), 2);
        assert_eq!(replace_first(b"abab", b"b", b"X"), b"aXab");
        assert_eq!(replace_all(b"abab", b"b", b""), b"aa");
        assert_eq!(
            splitlines_keepends(b"a\nb\r\nc\rd"),
            vec![&b"a\n"[..], b"b\r\n", b"c\r", b"d"]
        );
        assert_eq!(splitlines_keepends(b"a\n"), vec![&b"a\n"[..]]);
        assert_eq!(
            insert_after_include(b"x\n#include \"a\"\ny\n", b"Z\n").unwrap(),
            b"x\n#include \"a\"\nZ\ny\n"
        );
    }
}
