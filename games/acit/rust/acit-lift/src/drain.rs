//! Drain elision: the lifter follows every direct call with `DRAIN_TRAMPOLINE(ctx);`, which
//! runs the cross-fragment transfers the callee left in `ctx->tramp`. A callee that can never
//! return with `ctx->tramp` set does not need it. This pass drops the drain after direct calls
//! to such callees and leaves a marker in its place, so the next run (patch-lift runs twice
//! per lift, with other edits in between) can put every drain back before it patches and
//! decide again on the final text.
//!
//! A lifted function can return with `ctx->tramp` set when its body
//! - sets it to anything but 0 (a tail branch to another fragment), or
//! - passes `ctx` itself to a call that no drain follows, unless that call is a direct call
//!   to a lifted function that cannot return with it set.
//!
//! Everything else that can touch `ctx->tramp` gets `ctx`: runtime callbacks into lifted
//! code run on their own context and drain it before they return.

use crate::{Result, is_func_head, lifted_sources, parallel_map, read, replace_all, write};
use regex::bytes::Regex;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

const DRAIN: &[u8] = b"DRAIN_TRAMPOLINE(ctx);";

/// Calls that take `ctx` but never leave `ctx->tramp` set: the header's inline helpers
/// (`PPU_SO` is a macro reading XER, `ppu_resv_publish` stores the reservation, the FPSCR
/// moves), and the game's and engine's hooks, which run no lifted code (the poll pause,
/// the igPm push, the wait markers, the Lua trace, the native ports in crates/engine). Each
/// of these made its caller, and every caller above it, keep the drains after its calls:
/// 82k drains were kept on 1.20 (2026-12-07), 10.8k when the pass came in.
const NO_TRAMP: &str = "PPU_SO ppu_resv_publish ppu_mtfsf ppu_mcrfs aph_poll_pause acit_igpm_push \
                        aph_wait_begin aph_wait_end acit_luac_trace";

/// Whether CALLEE is known never to leave `ctx->tramp` set (NO_TRAMP or a native port).
fn no_tramp(callee: &[u8]) -> bool {
    NO_TRAMP.split_whitespace().any(|n| n.as_bytes() == callee) || callee.starts_with(b"aph_ppu_")
}
/// What stands where an elided drain was.
pub const ELIDED: &[u8] = b"/* drain elided */";

static CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b([A-Za-z_][A-Za-z0-9_]*)\(").unwrap());
static SET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:\bg_trampoline_fn|\bctx->tramp) = ([^;=]*);").unwrap());

/// One lifted function: whether it sets the trampoline or makes a call that may leave it set
/// (other than to a lifted function), the lifted functions it calls with no drain after,
/// and where its drained direct calls are (offset of the drain in the file, callee).
#[derive(Default)]
struct Func {
    leaves: bool,
    undrained: Vec<[u8; 8]>,
    drained: Vec<(usize, [u8; 8])>,
}

/// Whether ARGS passes the context pointer itself (`ctx` not followed by `->`).
fn passes_ctx(args: &[u8]) -> bool {
    memchr::memmem::find_iter(args, b"ctx").any(|i| {
        let before = i.checked_sub(1).map(|j| args[j]);
        let after = &args[i + 3..];
        !before.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !after
                .first()
                .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
            && !after.starts_with(b"->")
    })
}

/// The end of the argument list that starts after the `(` at OPEN (index of its `)`).
fn close_paren(s: &[u8], open: usize) -> Option<usize> {
    let mut depth = 1usize;
    for (i, &b) in s.iter().enumerate().skip(open + 1) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn lifted_name(name: &[u8]) -> Option<[u8; 8]> {
    let hex = name.strip_prefix(b"func_")?;
    (hex.len() == 8).then(|| hex.try_into().unwrap())
}

/// The lifted functions of one source file, by name.
fn scan(src: &[u8]) -> Vec<([u8; 8], Func)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < src.len() {
        let end = memchr::memchr(b'\n', &src[at..]).map_or(src.len(), |n| at + n);
        let line = &src[at..end];
        at = end + 1;
        if !is_func_head(line) {
            continue;
        }
        let name: [u8; 8] = line[10..18].try_into().unwrap();
        let body_end =
            memchr::memmem::find(&src[at.min(src.len())..], b"\n}\n").map_or(src.len(), |n| at + n);
        let body = &src[at.min(body_end)..body_end];
        let mut f = Func {
            leaves: SET.captures_iter(body).any(|c| c[1].trim_ascii() != b"0"),
            ..Func::default()
        };
        for c in CALL.captures_iter(body) {
            let name_m = c.get(1).unwrap();
            let open = c.get(0).unwrap().end() - 1;
            let Some(close) = close_paren(body, open) else {
                f.leaves = true;
                continue;
            };
            let callee = name_m.as_bytes();
            if callee == b"DRAIN_TRAMPOLINE"
                || no_tramp(callee)
                || !passes_ctx(&body[open + 1..close])
            {
                continue;
            }
            let rest = &body[close + 1..];
            let drained = rest
                .strip_prefix(b"; ")
                .is_some_and(|r| r.starts_with(DRAIN));
            match (lifted_name(callee), drained) {
                (Some(n), true) => f.drained.push((at + close + 3, n)),
                (Some(n), false) => f.undrained.push(n),
                (None, true) => {}
                (None, false) => f.leaves = true,
            }
        }
        out.push((name, f));
        at = body_end;
    }
    out
}

/// The lifted functions that can return with `ctx->tramp` set: those that set it or make a
/// call that may leave it, and those that call one of them (or a function this lift does
/// not define) with no drain after.
fn leavers(funcs: &HashMap<[u8; 8], &Func>) -> HashSet<[u8; 8]> {
    let mut callers: HashMap<[u8; 8], Vec<[u8; 8]>> = HashMap::new();
    let mut work: Vec<[u8; 8]> = Vec::new();
    let mut out = HashSet::new();
    for (&name, f) in funcs {
        for &c in &f.undrained {
            callers.entry(c).or_default().push(name);
            if !funcs.contains_key(&c) && out.insert(c) {
                work.push(c);
            }
        }
        if f.leaves && out.insert(name) {
            work.push(name);
        }
    }
    while let Some(n) = work.pop() {
        for &caller in callers.get(&n).into_iter().flatten() {
            if out.insert(caller) {
                work.push(caller);
            }
        }
    }
    out
}

/// Put back every drain an earlier run elided.
pub fn restore(recomp: &Path) -> Result<()> {
    for path in lifted_sources(recomp) {
        let src = read(&path)?;
        if memchr::memmem::find(&src, ELIDED).is_some() {
            write(&path, &replace_all(&src, ELIDED, DRAIN))?;
        }
    }
    Ok(())
}

/// Drop the drains no callee needs. Returns (dropped, kept).
pub fn elide(recomp: &Path) -> Result<(usize, usize)> {
    let paths = lifted_sources(recomp);
    let srcs = parallel_map(&paths, 0, |p| read(p));
    let srcs: Vec<Vec<u8>> = srcs.into_iter().collect::<Result<_>>()?;
    let scans = parallel_map(&srcs, 0, |s| scan(s));
    let funcs: HashMap<[u8; 8], &Func> = scans.iter().flatten().map(|(n, f)| (*n, f)).collect();
    let leave = leavers(&funcs);
    let (mut dropped, mut kept) = (0, 0);
    for ((path, src), scan) in paths.iter().zip(&srcs).zip(&scans) {
        let mut cut: Vec<usize> = scan
            .iter()
            .flat_map(|(_, f)| &f.drained)
            .filter(|(_, callee)| funcs.contains_key(callee) && !leave.contains(callee))
            .map(|&(at, _)| at)
            .collect();
        kept += scan.iter().map(|(_, f)| f.drained.len()).sum::<usize>() - cut.len();
        if cut.is_empty() {
            continue;
        }
        cut.sort_unstable();
        dropped += cut.len();
        let mut out = Vec::with_capacity(src.len());
        let mut from = 0;
        for at in cut {
            out.extend_from_slice(&src[from..at]);
            out.extend_from_slice(ELIDED);
            from = at + DRAIN.len();
        }
        out.extend_from_slice(&src[from..]);
        write(path, &out)?;
    }
    Ok((dropped, kept))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIFT: &str = "\
void func_00000100(ppu_context* PPU_NOALIAS ctx) {
        ctx->gpr[3] = vm_read32((uint32_t)ctx->gpr[4]);
        ctx->lr = 0x00000108; func_00000200(ctx); DRAIN_TRAMPOLINE(ctx);
        ctx->lr = 0x0000010C; func_00000300(ctx); DRAIN_TRAMPOLINE(ctx);
        ctx->lr = 0x00000110; func_00000400(ctx); DRAIN_TRAMPOLINE(ctx);
        ctx->lr = 0x00000114; func_00000500(ctx); DRAIN_TRAMPOLINE(ctx);
        ctx->lr = 0x00000118; func_00000600(ctx); DRAIN_TRAMPOLINE(ctx);
        ctx->lr = 0x0000011C; func_00000900(ctx); DRAIN_TRAMPOLINE(ctx);
        ctx->ctr = (uint32_t)ctx->lr; ps3_indirect_call(ctx); DRAIN_TRAMPOLINE(ctx);
        return;
}
void func_00000200(ppu_context* PPU_NOALIAS ctx) {
        ctx->gpr[3] = 1;
        return;
}
void func_00000300(ppu_context* PPU_NOALIAS ctx) {
        if (ctx->gpr[3]) { g_trampoline_fn = (void(*)(void*))func_00000200; return; }
        return;
}
void func_00000400(ppu_context* PPU_NOALIAS ctx) {
        func_00000300(ctx); return;
}
void func_00000500(ppu_context* PPU_NOALIAS ctx) {
        lv2_syscall(ctx);
        return;
}
void func_00000600(ppu_context* PPU_NOALIAS ctx) {
        ctx->lr = 0x00000604; func_00000300(ctx); DRAIN_TRAMPOLINE(ctx);
        g_trampoline_fn = 0;
        ctx->lr = 0x00000608; func_00000200(ctx); DRAIN_TRAMPOLINE(ctx);
        return;
}
";

    #[test]
    fn drops_only_drains_after_callees_that_leave_nothing() {
        let dir = std::env::temp_dir().join(format!("drain-elide-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ppu_recomp_000.cpp");
        std::fs::write(&path, LIFT).unwrap();
        // 200 and 600 leave nothing; 300 tail-branches, 400 tail-calls 300, 500 hands ctx to
        // the runtime, 900 is not in this lift.
        assert_eq!(elide(&dir).unwrap(), (3, 5));
        let out = std::fs::read_to_string(&path).unwrap();
        assert!(out.contains("func_00000200(ctx); /* drain elided */"));
        assert!(out.contains("func_00000600(ctx); /* drain elided */"));
        assert!(
            out.contains(
                "func_00000300(ctx); DRAIN_TRAMPOLINE(ctx);\n        g_trampoline_fn = 0;"
            )
        );
        for keep in ["300", "400", "500", "900"] {
            assert!(out.contains(&format!("func_00000{keep}(ctx); DRAIN_TRAMPOLINE(ctx);")));
        }
        // A second run decides the same; restoring gives the lift back.
        assert_eq!(elide(&dir).unwrap(), (0, 5));
        restore(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LIFT);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod no_tramp_tests {
    use super::*;

    #[test]
    fn helpers_and_hooks_leave_nothing() {
        let lift = "\
void func_00000100(ppu_context* PPU_NOALIAS ctx) {
        ctx->lr = 0x00000108; func_00000200(ctx); DRAIN_TRAMPOLINE(ctx);
        ctx->lr = 0x0000010C; func_00000300(ctx); DRAIN_TRAMPOLINE(ctx);
        return;
}
void func_00000200(ppu_context* PPU_NOALIAS ctx) {
        if (aph_ppu_mat4_mul(ctx, 0x00000200u, (void (*)(void*))func_00000200)) return;
        { int64_t a = (int32_t)ctx->gpr[3]; uint32_t cr_val = ((a < 0) ? 8 : 2) | PPU_SO(ctx); ctx->cr = cr_val; }
        ppu_resv_publish(ctx, (uint32_t)ctx->gpr[4]);
        return;
}
void func_00000300(ppu_context* PPU_NOALIAS ctx) {
        lv2_syscall(ctx);
        return;
}
";
        let dir = std::env::temp_dir().join(format!("drain-notramp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ppu_recomp_000.cpp");
        std::fs::write(&path, lift).unwrap();
        assert_eq!(elide(&dir).unwrap(), (1, 1));
        let out = std::fs::read_to_string(&path).unwrap();
        assert!(out.contains("func_00000200(ctx); /* drain elided */"));
        assert!(out.contains("func_00000300(ctx); DRAIN_TRAMPOLINE(ctx);"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
