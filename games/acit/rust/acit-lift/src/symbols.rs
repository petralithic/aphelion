//! Names the game's Rust and the runtime's C ask each other for that nobody defines, per target.
//!
//! A linker finds these, but only at the end of a whole game build for that target, and Clippy
//! never links: on 2026-12-22 an hour's Android build ended on `aph_diag_switch`, a C function
//! that is `static inline` in a header while Rust declared it `extern "C"`. This reads the
//! sources instead, in about a second: the `extern "C"` items and `no_mangle` definitions of the
//! Rust crates, and the functions and variables of the C and C++ files, each under its `cfg` or
//! `#if` for the target. What it can't decide (a feature, an unknown macro) counts as there, so
//! it can miss a break but its reports are real.

use crate::Result;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// A target the check reads the sources as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Android,
    Linux,
    Windows,
}

pub const TARGETS: [Target; 3] = [Target::Android, Target::Linux, Target::Windows];

/// Defined by C written during the build, which no repository has: from the player's own game,
/// another game's boot file, and the firmware import table (Perihelion's `hle_nids`).
const GENERATED: [&str; 5] = [
    "acit_register_elf_overlays",
    "acit_register_extra_overlays",
    "aph_game_boot",
    "ppu_hle_register_all",
    "ppu_recomp_register",
];

/// Names that belong to the runtime or the game. Anything else (SDL, the C library, the system)
/// is some library's, which this doesn't know.
const OURS: [&str; 13] = [
    "acit_", "aph_", "cell", "g_", "phl_", "ppu_", "prx_", "ps3_", "rsx_", "spu_", "sys_",
    "touch_", "vm_",
];

impl Target {
    /// Whether the C macro `name` is defined, where that depends on the target alone.
    fn macro_defined(self, name: &str) -> Option<bool> {
        Some(match name {
            "_WIN32" | "_WIN64" | "WIN32" => self == Self::Windows,
            "__ANDROID__" => self == Self::Android,
            "__linux__" | "__unix__" => self != Self::Windows,
            "PS3RECOMP_RSX_VULKAN" => true,
            "__APPLE__" | "__EMSCRIPTEN__" | "_MSC_VER" | "__wasm__" => false,
            "__aarch64__" => self == Self::Android,
            "__x86_64__" => self != Self::Android,
            _ => return None,
        })
    }

    /// One predicate of a Rust `cfg`.
    fn cfg(self, key: &str, value: Option<&str>) -> Option<bool> {
        let os = match self {
            Self::Android => "android",
            Self::Linux => "linux",
            Self::Windows => "windows",
        };
        Some(match (key, value) {
            ("test" | "miri" | "doc", None) => false,
            ("windows", None) => self == Self::Windows,
            ("unix", None) => self != Self::Windows,
            ("target_os", Some(v)) => v == os,
            ("target_family", Some(v)) => {
                v == if self == Self::Windows {
                    "windows"
                } else {
                    "unix"
                }
            }
            ("target_vendor", Some("apple")) => false,
            ("target_arch", Some(v)) => {
                v == if self == Self::Android {
                    "aarch64"
                } else {
                    "x86_64"
                }
            }
            _ => return None,
        })
    }
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c| !is_word(c)).filter(|w| !w.is_empty())
}

fn both(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn either(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    both(a.map(|v| !v), b.map(|v| !v)).map(|v| !v)
}

/// The source without comments, and with the braces, semicolons and `#` inside its strings and
/// character literals blanked, so that brackets can be counted.
fn plain(src: &str, rust: bool) -> String {
    let s: Vec<char> = src.chars().collect();
    let at = |i: usize| s.get(i).copied().unwrap_or('\0');
    let mut out = String::with_capacity(src.len());
    let quoted = |c: char| if "{};#()".contains(c) { ' ' } else { c };
    let mut i = 0;
    while i < s.len() {
        match (s[i], at(i + 1)) {
            ('/', '/') => {
                while i < s.len() && s[i] != '\n' {
                    i += 1;
                }
            }
            ('/', '*') => {
                i += 2;
                while i < s.len() && (s[i], at(i + 1)) != ('*', '/') {
                    if s[i] == '\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
                i += 2;
                out.push(' ');
            }
            ('r', '"' | '#') if rust && (i == 0 || !is_word(s[i - 1]) || s[i - 1] == 'b') => {
                let hashes = s[i + 1..].iter().take_while(|c| **c == '#').count();
                if at(i + 1 + hashes) != '"' {
                    out.push('r');
                    i += 1;
                    continue;
                }
                i += hashes + 2;
                out.push('"');
                while i < s.len() && !(s[i] == '"' && (0..hashes).all(|k| at(i + 1 + k) == '#')) {
                    out.push(quoted(s[i]));
                    i += 1;
                }
                out.push('"');
                i += hashes + 1;
            }
            ('"', _) => {
                out.push('"');
                i += 1;
                while i < s.len() && s[i] != '"' {
                    if s[i] == '\\' {
                        i += 1;
                    }
                    out.push(quoted(at(i)));
                    i += 1;
                }
                out.push('"');
                i += 1;
            }
            // A character, not a lifetime: 'x' or an escape.
            ('\'', n) if n == '\\' || at(i + 2) == '\'' => {
                i += if n == '\\' { 3 } else { 2 };
                while i < s.len() && s[i] != '\'' {
                    i += 1;
                }
                i += 1;
                out.push('0');
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// A `#if` condition: `defined`, `!`, `&&`, `||` and brackets; None for anything else.
fn c_condition(s: &str, t: Target) -> Option<bool> {
    let s = s.trim();
    let split = |op: &str| {
        let (mut depth, b) = (0, s.as_bytes());
        (0..s.len().saturating_sub(1)).find(|&i| {
            depth += i32::from(b[i] == b'(') - i32::from(b[i] == b')');
            depth == 0 && s.as_bytes()[i..].starts_with(op.as_bytes())
        })
    };
    if let Some(i) = split("||") {
        return either(c_condition(&s[..i], t), c_condition(&s[i + 2..], t));
    }
    if let Some(i) = split("&&") {
        return both(c_condition(&s[..i], t), c_condition(&s[i + 2..], t));
    }
    if let Some(rest) = s.strip_prefix('!') {
        return c_condition(rest, t).map(|v| !v);
    }
    if let Some(rest) = s.strip_prefix("defined") {
        return t.macro_defined(rest.trim_matches(|c: char| !is_word(c)));
    }
    if let Some(inner) = s.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
        return c_condition(inner, t);
    }
    match s {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

/// The lines of a C file that `t` compiles, without the preprocessor's own. A condition on a macro
/// this doesn't know keeps both sides with `unknown`, else it reads as not defined.
fn preprocess(src: &str, t: Target, unknown: bool) -> String {
    let src = plain(src, false)
        .replace("\\\r\n", " ")
        .replace("\\\n", " ");
    let mut out = String::new();
    // For each open #if: whether this branch counts, and whether an earlier one surely did.
    let mut open: Vec<(bool, bool)> = Vec::new();
    for line in src.lines() {
        let Some(d) = line.trim_start().strip_prefix('#') else {
            if open.iter().all(|o| o.0) {
                out.push_str(line);
                out.push('\n');
            }
            continue;
        };
        let d = d.trim_start();
        let (word, rest) = d.split_at(d.find(|c: char| !is_word(c)).unwrap_or(d.len()));
        let macro_name = words(rest).next().unwrap_or("");
        let cond = match word {
            "ifdef" => t.macro_defined(macro_name),
            "ifndef" => t.macro_defined(macro_name).map(|v| !v),
            "if" | "elif" => c_condition(rest, t),
            _ => None,
        };
        let cond = match cond {
            None if !unknown && matches!(word, "if" | "ifdef" | "elif") => Some(false),
            None if !unknown => Some(true),
            c => c,
        };
        match word {
            "if" | "ifdef" | "ifndef" => open.push((cond != Some(false), cond == Some(true))),
            "elif" | "else" => {
                if let Some(o) = open.last_mut() {
                    *o = (!o.1 && cond != Some(false), o.1 || cond == Some(true));
                }
            }
            "endif" => {
                open.pop();
            }
            _ => {}
        }
    }
    out
}

/// What a file gives and asks for.
#[derive(Default)]
struct Names {
    defined: HashSet<String>,
    /// Name to the file that asks.
    needed: BTreeMap<String, String>,
}

/// The variable of `void (*hook)(int)`.
fn c_pointer(head: &str) -> Option<&str> {
    let inside = head[head.find('(')? + 1..].trim_start().strip_prefix('*')?;
    words(inside).next()
}

/// A C function's name: the word before its first bracket that isn't an attribute's.
fn c_function(head: &str) -> Option<&str> {
    if c_pointer(head).is_some() {
        return None;
    }
    let mut from = 0;
    while let Some(i) = head[from..].find('(').map(|i| i + from) {
        let name = words(&head[..i]).last()?;
        if !matches!(
            name,
            "__attribute__" | "__declspec" | "alignas" | "_Alignas"
        ) {
            return head[..i].trim_end().ends_with(name).then_some(name);
        }
        let mut depth = 0;
        from = head[i..]
            .find(|c| {
                depth += i32::from(c == '(') - i32::from(c == ')');
                depth == 0
            })
            .map_or(head.len(), |e| i + e + 1);
    }
    None
}

fn scan_c(text: &str, file: &str, names: &mut Names) {
    let mut head = String::new();
    let mut depth = 0_u32; // inside a body
    let mut outer = 0_u32; // inside extern "C" { or a namespace, which count as outside
    let mut protos = BTreeSet::new();
    let mut called = HashSet::new();
    let mut body = String::new();
    for c in text.chars() {
        if depth > 0 {
            body.push(c);
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                for (i, _) in body.match_indices('(') {
                    if let Some(w) = words(
                        &body[..i][body[..i]
                            .rfind([';', '{', '}', ',', '=', '(', '\n'])
                            .map_or(0, |p| p + 1)..],
                    )
                    .last()
                    {
                        called.insert(w.to_owned());
                    }
                }
                body.clear();
            }
            continue;
        }
        match c {
            '{' | ';' => {
                let h = head.replace("extern \"C\"", " ");
                let own = head.contains("extern \"C\"");
                let is = |w: &str| words(&h).any(|x| x == w);
                let hidden = is("static") || is("inline") || is("typedef");
                let before_eq = h.split('=').next().unwrap_or("");
                if c == '{' {
                    depth = 1;
                    if h.trim().is_empty() && own || is("namespace") {
                        depth = 0;
                        outer += 1;
                    } else if !hidden {
                        let name = if h.contains('=') {
                            words(before_eq.split('[').next().unwrap_or("")).last()
                        } else {
                            c_function(&h)
                        };
                        names.defined.extend(name.map(str::to_owned));
                    }
                } else if hidden {
                } else if let Some(f) = c_function(before_eq) {
                    protos.insert(f.to_owned());
                } else if !is("extern") && c_pointer(before_eq).is_some() {
                    names
                        .defined
                        .extend(c_pointer(before_eq).map(str::to_owned));
                } else if !is("extern") {
                    for part in h.split(',') {
                        let v = part.split(['=', '[']).next().unwrap_or("");
                        names.defined.extend(words(v).last().map(str::to_owned));
                    }
                }
                head.clear();
            }
            '}' => {
                outer = outer.saturating_sub(1);
                head.clear();
            }
            _ => head.push(c),
        }
    }
    let _ = outer;
    for p in protos {
        if called.contains(&p) {
            names.needed.entry(p).or_insert_with(|| file.to_owned());
        }
    }
}

/// A `cfg(...)`'s inside.
fn rust_cfg(s: &str, t: Target) -> Option<bool> {
    let s = s.trim().trim_end_matches(',').trim();
    if let Some((op, rest)) = s.split_once('(') {
        let inner = rest.strip_suffix(')')?;
        let (mut depth, mut start, mut parts) = (0, 0, Vec::new());
        for (i, c) in inner.char_indices() {
            depth += i32::from(c == '(') - i32::from(c == ')');
            if c == ',' && depth == 0 {
                parts.push(&inner[start..i]);
                start = i + 1;
            }
        }
        parts.push(&inner[start..]);
        let mut parts = parts
            .into_iter()
            .filter(|p| !p.trim().is_empty())
            .map(|p| rust_cfg(p, t));
        return match op.trim() {
            "not" => parts.next()?.map(|v| !v),
            "all" => parts.fold(Some(true), both),
            "any" => parts.fold(Some(false), either),
            _ => None,
        };
    }
    match s.split_once('=') {
        Some((k, v)) => t.cfg(k.trim(), Some(v.trim().trim_matches('"'))),
        None => t.cfg(s, None),
    }
}

/// Whether the `#[cfg(...)]`s in an item's attributes let `t` have it.
fn allowed(head: &str, t: Target) -> bool {
    head.match_indices("[cfg(").all(|(i, _)| {
        let from = &head[i + 5..];
        let mut depth = 1;
        let end = from
            .find(|c| {
                depth += i32::from(c == '(') - i32::from(c == ')');
                depth == 0
            })
            .unwrap_or(from.len());
        rust_cfg(&from[..end], t) != Some(false)
    })
}

/// The symbol an item stands for: its `link_name` or `export_name`, else its own name.
fn rust_symbol(head: &str) -> Option<&str> {
    for key in ["link_name", "export_name"] {
        if let Some(i) = head.find(key) {
            return head[i..].split('"').nth(1);
        }
    }
    let mut w = words(head).skip_while(|w| !matches!(*w, "fn" | "static"));
    w.next()?;
    w.find(|w| *w != "mut")
}

/// Every word given to a macro of this file that defines `no_mangle` functions by a name it is
/// given counts as defined.
fn scan_rust(src: &str, file: &str, t: Target, names: &mut Names) {
    let text = plain(src, true);
    let mut head = String::new();
    // For each open brace: whether `t` has what is inside, and whether it is an extern block.
    let mut open: Vec<(bool, bool)> = Vec::new();
    let mut whole_file = true;
    let mut square = 0;
    // The macro being defined, those that define functions, and the call of one being read, each
    // with the number of braces around it.
    let mut defining: Option<(usize, String)> = None;
    let mut makers = HashSet::new();
    let mut call: Option<(usize, String)> = None;
    for c in text.chars() {
        if let Some((_, given)) = &mut call {
            given.push(c);
        }
        square += i32::from(c == '[') - i32::from(c == ']');
        let here = whole_file && open.iter().all(|o| o.0);
        let in_extern = open.last().is_some_and(|o| o.1);
        match c {
            '{' | ';' if c == '{' || square <= 0 => {
                let ok = here && allowed(&head, t);
                if head.contains("#![cfg(") {
                    whole_file &= allowed(&head.replace("#![", "#["), t);
                }
                let is_extern_block =
                    c == '{' && head.contains("extern \"") && !words(&head).any(|w| w == "fn");
                if ok && in_extern {
                    if let Some(s) = rust_symbol(&head) {
                        names.needed.entry(s.into()).or_insert_with(|| file.into());
                    }
                } else if ok && (head.contains("no_mangle") || head.contains("export_name")) {
                    names.defined.extend(rust_symbol(&head).map(str::to_owned));
                }
                if let Some((_, name)) = &defining
                    && head.contains("no_mangle")
                    && head.contains("fn $")
                {
                    makers.insert(name.clone());
                }
                if c == '{' {
                    if let Some((name, given)) = head.trim_end().rsplit_once('!') {
                        let name = words(name).last().unwrap_or("");
                        if name == "macro_rules" {
                            defining = Some((open.len(), given.trim().to_owned()));
                        } else if ok && makers.contains(name) {
                            call = Some((open.len(), String::new()));
                        }
                    }
                    open.push((ok, is_extern_block));
                }
                head.clear();
            }
            '}' => {
                open.pop();
                defining = defining.filter(|(at, _)| open.len() > *at);
                if let Some((_, given)) = call.take_if(|(at, _)| open.len() <= *at) {
                    names.defined.extend(words(&given).map(str::to_owned));
                }
                head.clear();
            }
            _ => head.push(c),
        }
    }
}

fn files(dir: &Path, wanted: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let (p, name) = (e.path(), e.file_name());
        let name = name.to_string_lossy();
        if p.is_dir() {
            if !matches!(&*name, "target" | "tests" | "benches" | "examples" | "bin") {
                files(&p, wanted, out);
            }
        } else if p
            .extension()
            .is_some_and(|x| wanted.iter().any(|w| x == *w))
        {
            out.push(p);
        }
    }
}

/// Whether a file belongs to one platform by its name, as `boot/windows.rs` and `boot/android/`,
/// with either system's separators.
fn file_allowed(p: &str, t: Target) -> bool {
    let p = p.replace('\\', "/");
    [("android", Target::Android), ("windows", Target::Windows)]
        .iter()
        .all(|(n, only)| {
            *only == t || !(p.contains(&format!("/{n}/")) || p.ends_with(&format!("/{n}.rs")))
        })
}

/// The symbols asked for on `t` that nothing defines there, as `name (file that asks)`.
///
/// `rust` are directories of crates that go into the game, `c` of C and C++ that do.
///
/// # Errors
/// A source file that can't be read.
pub fn missing(rust: &[PathBuf], c: &[PathBuf], t: Target) -> Result<Vec<String>> {
    let mut names = Names::default();
    let mut list = Vec::new();
    rust.iter().for_each(|d| files(d, &["rs"], &mut list));
    let n = list.len();
    c.iter()
        .for_each(|d| files(d, &["c", "cpp", "h"], &mut list));
    for (i, p) in list.iter().enumerate() {
        let src = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let (src, file) = (String::from_utf8_lossy(&src), p.to_string_lossy());
        if i >= n {
            let mut maybe = Names::default();
            scan_c(&preprocess(&src, t, true), &file, &mut maybe);
            names.defined.extend(maybe.defined);
            let mut sure = Names::default();
            scan_c(&preprocess(&src, t, false), &file, &mut sure);
            for (n, f) in sure.needed {
                names.needed.entry(n).or_insert(f);
            }
        } else if file_allowed(&file, t) {
            scan_rust(&src, &file, t, &mut names);
        }
    }
    let Names { defined, needed } = names;
    Ok(needed
        .into_iter()
        .filter(|(n, _)| {
            OURS.iter().any(|p| n.starts_with(p))
                && !defined.contains(n)
                && !GENERATED.contains(&n.as_str())
        })
        .map(|(n, f)| format!("{n} ({f})"))
        .collect())
}

/// Every target's [`missing`] names for the game: the engine and its crates against the runtime
/// in `perihelion`.
///
/// # Errors
/// A source file that can't be read.
pub fn game_problems(root: &Path, perihelion: &Path) -> Result<Vec<String>> {
    let crates = root.join("../../crates");
    let mut rust: Vec<PathBuf> = ["companion", "engine", "mouse", "profiler", "touch"]
        .iter()
        .map(|c| crates.join(c).join("src"))
        .collect();
    rust.push(perihelion.join("crates/runtime/src"));
    let runtime = perihelion.join("ps3recomp");
    let mut c = ["include", "libs", "runtime"]
        .map(|d| runtime.join(d))
        .to_vec();
    c.push(root.join("game"));
    let mut problems = Vec::new();
    for t in TARGETS {
        problems.extend(
            missing(&rust, &c, t)?
                .into_iter()
                .map(|n| format!("{t:?}: nothing defines {n}: that build would fail at its link")),
        );
    }
    Ok(problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `rust` and `c` lack on `t`.
    fn lacks(rust: &str, c: &str, t: Target) -> Vec<String> {
        let mut n = Names::default();
        scan_rust(rust, "a.rs", t, &mut n);
        let mut sure = Names::default();
        scan_c(&preprocess(c, t, false), "b.c", &mut sure);
        scan_c(&preprocess(c, t, true), "b.c", &mut n);
        sure.needed.extend(
            std::mem::take(&mut n.needed)
                .into_iter()
                .filter(|(_, f)| f == "a.rs"),
        );
        sure.needed
            .into_keys()
            .filter(|k| !n.defined.contains(k))
            .collect()
    }

    #[test]
    fn an_inline_c_function_is_no_symbol() {
        let rust = "unsafe extern \"C\" {\n    #[cfg(target_os = \"android\")]\n    fn aph_diag_switch(name: *const c_char) -> c_int;\n    fn aph_real(a: [u8; 4]);\n}";
        let c = "static inline int aph_diag_switch(const char* n) { return n[0] == '{'; }\nvoid aph_real(uint8_t* a) {}";
        assert_eq!(lacks(rust, c, Target::Android), ["aph_diag_switch"]);
        assert!(lacks(rust, c, Target::Windows).is_empty());
    }

    #[test]
    fn a_file_named_for_a_platform_counts_only_there() {
        for p in ["src/android.rs", r"src\android.rs", r"src\android\jni.rs"] {
            assert!(file_allowed(p, Target::Android), "{p}");
            assert!(!file_allowed(p, Target::Windows), "{p}");
        }
        assert!(file_allowed(r"src\boot.rs", Target::Windows));
    }

    #[test]
    fn c_asks_rust_too() {
        let c = "extern void touch_stick(int* a);\nvoid aph_draw(void) {\n#ifdef __ANDROID__\n  touch_stick(0);\n#endif\n}\n";
        let rust = "#[cfg(windows)]\nmod w {\n    #[unsafe(no_mangle)]\n    pub extern \"C\" fn touch_stick(a: *mut i32) {}\n}";
        assert_eq!(lacks("", c, Target::Android), ["touch_stick"]);
        assert_eq!(lacks(rust, c, Target::Android), ["touch_stick"]);
        assert!(lacks("", c, Target::Linux).is_empty());
        assert!(
            lacks(
                &rust.replace("cfg(windows)", "cfg(unix)"),
                c,
                Target::Android
            )
            .is_empty()
        );
    }

    #[test]
    fn definitions_count_only_where_they_compile() {
        let rust = "extern \"C\" { fn sys_a(); static g_hook: u32; static g_x: u32;\n #[link_name = \"_Z5aph_bv\"] fn b(); }";
        let c = "#if defined(_WIN32) && !defined(X)\nvoid sys_a(void) {}\n#elif defined(__linux__)\nint other;\n#endif\nvoid (*g_hook)(int) = 0;\nextern int g_x;\n";
        assert_eq!(lacks(rust, c, Target::Windows), ["_Z5aph_bv", "g_x"]);
        assert_eq!(lacks(rust, c, Target::Linux), ["_Z5aph_bv", "g_x", "sys_a"]);
    }

    #[test]
    fn a_macro_defines_the_functions_it_is_given() {
        let need = "extern \"C\" { fn vm_a(); fn vm_b(); }\n";
        let make = "macro_rules! make {\n ($($n:ident)*) => {$(\n #[unsafe(no_mangle)]\n pub extern \"C\" fn $n() {}\n )*};\n}\n";
        let all = format!("{need}{make}make! {{ vm_a vm_b }}");
        assert!(lacks(&all, "", Target::Linux).is_empty());
        let one = format!("{need}{make}make! {{ vm_a }}");
        assert_eq!(lacks(&one, "", Target::Linux), ["vm_b"]);
        let hidden = all.replace("#[unsafe(no_mangle)]", "");
        assert_eq!(lacks(&hidden, "", Target::Linux), ["vm_a", "vm_b"]);
        let elsewhere = all.replace("make! {", "#[cfg(windows)]\nmake! {");
        assert_eq!(lacks(&elsewhere, "", Target::Linux), ["vm_a", "vm_b"]);
    }

    #[test]
    fn a_callback_parameter_is_still_a_function() {
        let c = "extern \"C\" {\nint spu_run(void (*f)(void*), int n)\n{ return n; }\n}\nnamespace x { int g_y = {1}; }";
        assert!(
            lacks(
                "extern \"C\" { fn spu_run(); static g_y: i32; }",
                c,
                Target::Linux
            )
            .is_empty()
        );
    }
}
