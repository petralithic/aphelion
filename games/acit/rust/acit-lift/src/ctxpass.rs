//! Two passes over the lifted text that let the compiler keep guest registers in host
//! registers (run by patch-lift after every hook, like the drain elision).
//!
//! **noescape.** Lifted functions take `ctx` as `__restrict__` and `noescape`, so the compiler
//! may keep a guest register it has loaded in a host register across a guest store: the store
//! goes through a pointer built from an integer, which can only alias `ctx` if `ctx` was
//! captured. Any call that takes `ctx` through a declaration without `noescape` counts as a
//! capture, and then every guest store forces every guest register it uses to be reloaded from
//! `ctx` (each store in the disassembly was followed by `ldr xN, [ctx, #8]`). The runtime's
//! indirect call, system call and HLE entries, the game's hooks, the native ports' entries and
//! the replay recorder are all declared that way. None of them keeps the pointer for use after
//! it returns (the indirect call sets the thread's `g_active_ctx`, which holds that same pointer
//! from the thread's start, and nothing reads a context through it while lifted code runs), so
//! this pass adds `PPU_NOESC` to the context parameter of every such declaration in the
//! lifted files and the lifter's header. It is `__attribute__((noescape))` in the lifted files
//! only (they define `PPU_LIFTED_TU`): in C++ clang treats `noescape` as part of the
//! parameter's type, so every declaration of a function in one translation unit must agree,
//! and the runtime and game files that define these functions include the same header
//! (the Rust runtime defines lv2_syscall). It doesn't change the mangled name. Game headers the
//! lift declares spell it out already (acit-lift MENU_KEYCAPS_DECL).
//!
//! **Unchecked loads.** With fastmem (the guest view at a fixed address, everything outside
//! ordinary memory `PROT_NONE`, faults emulated by the runtime), a guest load needs no range
//! test: the header's `ea < 0xE0000000` test only keeps the pages polled every frame (RSX
//! labels, GCM control, raw SPU registers) off the ~3 us fault path. This pass appends a block
//! to the header that makes `vm_readN` plain loads and keeps the tested ones as `vm_readN_chk`,
//! and rewrites the loads of the functions on `LD_CHECKED_120` (the ones a fault census found
//! polling those pages) to the tested form. Without fastmem the block changes nothing.

use crate::{Result, lifted_sources, parallel_map, read, write};
use std::path::Path;
use std::sync::LazyLock;

const NOESCAPE: &str = " PPU_NOESC";
const NOESC_MARK: &str = "/* aphelion: PPU_NOESC */";
const NOESC_BLOCK: &str = r"/* aphelion: PPU_NOESC */
/* noescape on the context parameter of the runtime, hook and native entries the lifted code
 * calls (rust/acit-lift ctxpass.rs), in the lifted files only: the files that define those
 * entries declare them without it, and in C++ every declaration in one file must agree. */
#ifndef PPU_NOESC
#  if defined(__clang__) && defined(PPU_LIFTED_TU)
#    define PPU_NOESC __attribute__((noescape))
#  else
#    define PPU_NOESC
#  endif
#endif
";
const LIFTED_TU: &str = "#define PPU_LIFTED_TU 1\n";

/// SRC with WITH in place of the first ANCHOR, unless SRC has MARK already or no ANCHOR.
fn insert_once(src: &str, mark: &str, anchor: &str, with: &str) -> Option<String> {
    (!src.contains(mark) && src.contains(anchor)).then(|| src.replacen(anchor, with, 1))
}

/// A lifted file with PPU_LIFTED_TU defined before it includes the header; None if it has it
/// or includes no header.
fn lifted_tu(src: &str) -> Option<String> {
    const INCLUDE: &str = "#include \"ppu_recomp.h\"";
    insert_once(src, LIFTED_TU, INCLUDE, &format!("{LIFTED_TU}{INCLUDE}"))
}

/// LINE with `noescape` on each context parameter, if it is a declaration of a function that
/// takes one (`extern "C" ...(...ppu_context*...);`, the header's `void lv2_syscall(...)`, or
/// a native port's or the recorder's `(void*, ...)` entry).
fn noescape_line(line: &str) -> Option<String> {
    let t = line.trim_end();
    let decl = t.starts_with("extern \"C\" ") || t.starts_with("void lv2_syscall(");
    if !decl || !t.ends_with(");") || ["{", "noescape", "PPU_NOESC"].iter().any(|x| t.contains(x)) {
        return None;
    }
    let (head, params) = t.split_at(t.find('(')?);
    let mut p = String::with_capacity(params.len() + 2 * NOESCAPE.len());
    // Each top-level ppu_context* parameter: not a ppu_context** (a different type) and not
    // one inside a function-pointer parameter, where it would change that pointer's type.
    let (mut rest, mut depth) = (params, 0usize);
    while let Some(i) = rest.find("ppu_context*") {
        let end = i + "ppu_context*".len();
        depth = depth + rest[..i].matches('(').count() - rest[..i].matches(')').count();
        p.push_str(&rest[..end]);
        if depth == 1 && !rest[end..].starts_with('*') {
            p.push_str(NOESCAPE);
        }
        rest = &rest[end..];
    }
    p.push_str(rest);
    // The native ports' and the recorder's first parameter is the context as void*.
    if head.contains(" aph_ppu_") && p.starts_with("(void*,") {
        p.replace_range(..7, &format!("(void*{NOESCAPE},"));
    }
    (p != params).then(|| format!("{head}{p}"))
}

/// Text with `noescape` added to every context-taking declaration; None when nothing changed.
fn noescape_text(src: &str) -> Option<String> {
    let out: String = src
        .split_inclusive('\n')
        .map(|l| match noescape_line(l) {
            Some(n) if l.ends_with('\n') => n + "\n",
            n => n.unwrap_or_else(|| l.to_string()),
        })
        .collect();
    (out != src).then_some(out)
}

/// The header's vector store hands its source (often `&ctx->vr[n]`) to the runtime on the
/// reserved-line path, which made `ctx` captured in every function with a vector store. The
/// slow path now passes a copy (lvx/stvx and the element and byte-reversed forms store at
/// most 16 bytes).
const VST_SLOW: &str = "{ ppu_slow_vst_coh(ea, src, n); return; }";
const VST_SLOW_COPY: &str = "{ uint8_t _t[16]; memcpy(_t, src, n < 16u ? n : 16u); \
                             ppu_slow_vst_coh(ea, _t, n < 16u ? n : 16u); return; }";

/// The lifted functions whose guest loads keep the range test (a fault census of the 1.20
/// benchmark route: the functions that load from 0xE0000000 and up often enough that the
/// fault path would cost more than the test). 2026-12-08, 2x route with every load unchecked:
/// 3.9 million faults, nearly all at 0xE0100410, and the main thread's samples charged them to
/// 006864EC and 00929DEC, which both inline the job wait loop 0055674C (it polls a halfword at
/// +0x18 with `aph_wait_begin`). 005C594C's spin loops had fault-handler samples on the main
/// thread too.
pub const LD_CHECKED_120: &[u32] = &[0x0055_674C, 0x005C_594C];

const LD_MARK: &str = "/* aphelion: unchecked guest loads */";

/// The header block that makes `vm_readN` a plain load and keeps the tested one as
/// `vm_readN_chk`, under fastmem only.
fn ld_block() -> String {
    let (mut fast, mut plain) = (String::new(), String::new());
    for n in [8, 16, 32, 64] {
        let load = if n == 8 {
            "*PPU_LD_P(uint8_t, a)".to_string()
        } else {
            format!("__builtin_bswap{n}(*PPU_LD_P(ppu_vu{n}, a))")
        };
        fast += &format!(
            "static inline uint{n}_t ppu_ld_read{n}(uint64_t a) {{ return {load}; }}\n\
             #undef vm_read{n}\n#define vm_read{n} ppu_ld_read{n}\n#define vm_read{n}_chk ppu_inl_read{n}\n"
        );
        plain += &format!("#define vm_read{n}_chk vm_read{n}\n");
    }
    format!(
        "\n{LD_MARK}\n/* With fastmem every access outside ordinary memory faults and the runtime emulates it, so\n \
         * a load needs no range test. vm_readN is a plain load; vm_readN_chk keeps the test, for the\n \
         * functions that poll the pages from 0xE0000000 up (rust/acit-lift ctxpass.rs, LD_CHECKED_120). */\n\
         #if defined(PPU_RECOMP_INLINE_VM) && defined(PPU_FASTMEM)\n\
         #define PPU_LD_P(T, a) ((volatile T*)(PPU_INL_BASE + (uint32_t)(a)))\n{fast}#else\n{plain}#endif\n"
    )
}

/// The header's inline accessors end here: the unchecked-load block goes after them.
const LD_AFTER: &str = "#endif /* PPU_RECOMP_INLINE_VM */\n";

/// SRC with the loads of the LD_CHECKED_120 functions it defines in their tested form (None:
/// nothing to change), and how many of them it defines: counted from the definitions this
/// rewrites, so a prototype elsewhere or a definition in another form never counts.
fn ld_checked_text(src: &str, keep: &[u32]) -> (Option<String>, usize) {
    static LOAD: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\bvm_read(8|16|32|64)\(").unwrap());
    let mut out = src.to_string();
    let mut defined = 0;
    for &a in keep {
        let Some(start) = crate::LIFTED_PARAMS
            .iter()
            .find_map(|p| out.find(&format!("void func_{a:08X}{p} {{\n")))
        else {
            continue;
        };
        defined += 1;
        let end = out[start..].find("\n}\n").map_or(out.len(), |e| start + e);
        let body = LOAD
            .replace_all(&out[start..end], "vm_read${1}_chk(")
            .into_owned();
        out.replace_range(start..end, &body);
    }
    ((out != src).then_some(out), defined)
}

/// Both passes over RECOMP: (files changed by noescape, KEEP functions found). With KEEP
/// None the loads keep their range test (a lift without a fault census yet: the discs).
pub fn apply(recomp: &Path, keep: Option<&[u32]>) -> Result<(usize, usize)> {
    let header = recomp.join("ppu_recomp.h");
    let mut h = String::from_utf8(read(&header)?).map_err(|e| format!("ppu_recomp.h: {e}"))?;
    let mut changed = 0;
    if let Some(n) = noescape_text(&h) {
        h = n;
        changed += 1;
    }
    if h.contains(VST_SLOW) {
        h = h.replacen(VST_SLOW, VST_SLOW_COPY, 1);
    } else if !h.contains(VST_SLOW_COPY) {
        // A changed template would hand &ctx->vr to the runtime again and capture ctx.
        return Err("ppu_recomp.h: the vector store's slow path changed; update VST_SLOW".into());
    }
    h = insert_once(
        &h,
        NOESC_MARK,
        "#ifndef PPU_NOALIAS",
        &format!("{NOESC_BLOCK}#ifndef PPU_NOALIAS"),
    )
    .unwrap_or(h);
    if keep.is_some() {
        h = insert_once(&h, LD_MARK, LD_AFTER, &format!("{LD_AFTER}{}", ld_block())).unwrap_or(h);
    }
    if !h.contains(NOESC_MARK) || (keep.is_some() && !h.contains(LD_MARK)) {
        return Err(
            "ctxpass: ppu_recomp.h has no PPU_NOALIAS or PPU_RECOMP_INLINE_VM block".into(),
        );
    }
    write(&header, h.as_bytes())?;
    let keep = keep.unwrap_or_default();
    let results = parallel_map(&lifted_sources(recomp), 0, |p| -> Result<(bool, usize)> {
        let src = String::from_utf8(read(p)?).map_err(|e| format!("{}: {e}", p.display()))?;
        let tu = lifted_tu(&src);
        let esc = noescape_text(tu.as_deref().unwrap_or(&src));
        let cur = esc.as_deref().or(tu.as_deref()).unwrap_or(&src);
        let (checked, found) = ld_checked_text(cur, keep);
        if let Some(t) = checked.as_deref().or(esc.as_deref()).or(tu.as_deref()) {
            write(p, t.as_bytes())?;
        }
        Ok((esc.is_some(), found))
    });
    let (changed, found) = results.into_iter().try_fold((changed, 0), |(c, n), r| {
        r.map(|(e, f)| (c + usize::from(e), n + f))
    })?;
    if found != keep.len() {
        return Err(format!(
            "ctxpass: {found} of {} functions with checked loads in the lift",
            keep.len()
        ));
    }
    Ok((changed, found))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noescape_on_context_parameters() {
        for (from, to) in [
            (
                "void ps3_indirect_call(ppu_context* ctx);",
                "void ps3_indirect_call(ppu_context* PPU_NOESC ctx);",
            ),
            (
                "void ps3_hle_call(unsigned int nid, ppu_context* ctx);",
                "void ps3_hle_call(unsigned int nid, ppu_context* PPU_NOESC ctx);",
            ),
            (
                "void aph_wait_begin(ppu_context*);",
                "void aph_wait_begin(ppu_context* PPU_NOESC);",
            ),
            (
                "int aph_ppu_vec_pow(void*, uint32_t, void (*)(void*));",
                "int aph_ppu_vec_pow(void* PPU_NOESC, uint32_t, void (*)(void*));",
            ),
        ] {
            assert_eq!(
                noescape_line(&format!("extern \"C\" {from}")).unwrap(),
                format!("extern \"C\" {to}")
            );
        }
        assert_eq!(
            noescape_line("void lv2_syscall(ppu_context* ctx);").unwrap(),
            "void lv2_syscall(ppu_context* PPU_NOESC ctx);"
        );
        // Not declarations of context-taking functions, or done already.
        for l in [
            "extern \"C\" void acit_jb_push(RacJbFrame*,uint32_t);",
            "extern \"C\" PPU_THREAD_LOCAL ppu_context* g_active_ctx;",
            "void func_00010200(ppu_context* PPU_NOALIAS ctx);",
            "extern \"C\" void ps3_indirect_call(ppu_context* __attribute__((noescape)) ctx);",
            "extern \"C\" int acit_menu(ppu_context* ctx) { return 0; }",
            "extern \"C\" void ps3_indirect_call(ppu_context* PPU_NOESC ctx);",
            "extern \"C\" void acit_ctxs(ppu_context** out);",
            "extern \"C\" void acit_each(void (*f)(ppu_context*));",
        ] {
            assert!(noescape_line(l).is_none(), "{l}");
        }
        let src = "x\nextern \"C\" void ps3_indirect_call(ppu_context* ctx);\ny";
        let once = noescape_text(src).unwrap();
        assert_eq!(
            once,
            "x\nextern \"C\" void ps3_indirect_call(ppu_context* PPU_NOESC ctx);\ny"
        );
        assert!(noescape_text(&once).is_none());
    }

    #[test]
    fn blocks_go_in_once() {
        let once = lifted_tu("/* x */\n#include \"ppu_recomp.h\"\nvoid f();\n").unwrap();
        assert_eq!(
            once,
            "/* x */\n#define PPU_LIFTED_TU 1\n#include \"ppu_recomp.h\"\nvoid f();\n"
        );
        assert!(lifted_tu(&once).is_none() && lifted_tu("void f();\n").is_none());
        let h = format!("a\n{LD_AFTER}b\n");
        let once =
            insert_once(&h, LD_MARK, LD_AFTER, &format!("{LD_AFTER}{}", ld_block())).unwrap();
        assert!(once.contains("#define vm_read32 ppu_ld_read32") && once.ends_with("#endif\nb\n"));
        assert!(insert_once(&once, LD_MARK, LD_AFTER, "").is_none());
    }

    #[test]
    fn checked_loads_only_in_listed_functions() {
        let src = "void func_00000010(ppu_context* PPU_NOALIAS ctx) {\n    ctx->gpr[3] = vm_read32(ctx->gpr[4] + 0x8); vm_read32_chk(0);\n}\nvoid func_00000020(ppu_context* PPU_NOALIAS ctx) {\n    ctx->gpr[3] = vm_read8(ctx->gpr[4]);\n}\n";
        let (out, n) = ld_checked_text(src, &[0x20]);
        let out = out.unwrap();
        assert_eq!(n, 1);
        assert!(
            out.contains("vm_read32(ctx->gpr[4] + 0x8)")
                && out.contains("vm_read8_chk(ctx->gpr[4])")
        );
        // Already rewritten: nothing to change, still found.
        assert_eq!(ld_checked_text(&out, &[0x20]), (None, 1));
        assert_eq!(ld_checked_text(src, &[0x30]), (None, 0));
        // A prototype is not a definition.
        let proto = "void func_00000030(ppu_context* PPU_NOALIAS ctx);\n";
        assert_eq!(ld_checked_text(proto, &[0x30]), (None, 0));
    }
}

#[cfg(test)]
mod menu_keycaps_tests {
    #[test]
    fn the_menu_hook_declaration_is_left_as_written() {
        assert!(super::noescape_line(crate::MENU_KEYCAPS_DECL).is_none());
        let old = b"#include \"ppu_recomp.h\"\n#include \"menu_keycaps.h\"\nvoid f();\n";
        assert_eq!(
            crate::drop_menu_keycaps_include(old).unwrap(),
            b"#include \"ppu_recomp.h\"\nvoid f();\n"
        );
        assert!(crate::drop_menu_keycaps_include(b"void f();\n").is_none());
    }
}
