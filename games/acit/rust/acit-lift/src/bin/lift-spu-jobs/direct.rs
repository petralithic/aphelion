//! Known-target exits as direct tail calls, for the collision jobs.
//!
//! The lifter ends a region or function at a branch to another function with `{ ctx->pc = PC;
//! SPU_TRAMP_OF(ctx) = FN; return; }`: the host returns to the enclosing drain loop, which
//! calls FN. Perihelion's runtime has the direct form (`SPU_DIRECT`, spu_context.h): when
//! nothing the drain does per step applies (the target isn't LS 0, this isn't the run's first
//! step, the target isn't a registered stack-reset entry, no interrupt is pending with
//! interrupts enabled, and `g_spu_direct` is on, which the step-watching diagnostics turn
//! off), tail-call the target with clang's `musttail` (a jump: no host stack growth), else
//! take the trampoline as before. This pass rewrites those exits to that form:
//!
//! - in a lifted function (`void P_spu_func_X(ctx)`), as `return FN(ctx)`;
//! - in a region (`static void P_spu_region_R(ctx, entry)`), as `return REGION(ctx, ENTRY)`,
//!   the region and entry FN's wrapper calls (musttail needs the same signature), with every
//!   region declared up front.
//!
//! The interrupt-deferral exits (`if (ctx->int_enable && ...) { ... }`) stay as they are. The
//! narrow phase's command (np-cmd replay) crosses about one exit per item and module call;
//! the 2026-12-10 fast bench: 17.92/17.68 µs to 17.00/16.71 µs.

use super::*;
use regex::{Captures, Regex};
use std::collections::HashMap;

const MACROS: &str = "#define APH_DIRECT_OK(ctx, d) (__builtin_expect(g_spu_direct > 0, 1) && ((d) & SPU_LS_MASK) && (ctx)->steps && !g_spu_stack_reset_hint[((d) >> 2) & 1023u] && !((ctx)->int_enable && ((ctx)->event_status & (ctx)->event_mask)))\n\
#define APH_DIRECT2(ctx, PC, R, E, FN) do { const uint32_t _dpc = (uint32_t)(PC); (ctx)->pc = _dpc; if (APH_DIRECT_OK(ctx, _dpc)) __attribute__((musttail)) return R(ctx, E); SPU_TRAMP_OF(ctx) = FN; return; } while (0)\n\
#define APH_DIRECT1(ctx, PC, FN) do { const uint32_t _dpc = (uint32_t)(PC); (ctx)->pc = _dpc; if (APH_DIRECT_OK(ctx, _dpc)) __attribute__((musttail)) return FN(ctx); SPU_TRAMP_OF(ctx) = FN; return; } while (0)\n";

/// Whether the pass applies to this lifted image: the collision jobs and their modules.
fn wanted(name: &str) -> bool {
    matches!(name, "job_B8A980" | "job_B9B580")
        || name.starts_with("sub_DB")
        || name.starts_with("update_sub_DB")
}

/// Rewrites `path`'s known-target exits, for a [`wanted`] image `name`; returns how many.
pub(super) fn patch_direct_exits(path: &Path, name: &str) -> Result<usize> {
    if !wanted(name) {
        return Ok(0);
    }
    let raw = acit_lift::read(path)?;
    if raw.contains(&b'\r') {
        return Err(format!("{}: CRLF lift: review direct.rs", path.display()));
    }
    let t = String::from_utf8(raw).map_err(|e| format!("{}: {e}", path.display()))?;
    let (out, n) = rewrite(&t)?;
    acit_lift::write(path, out.as_bytes())?;
    Ok(n)
}

fn rewrite(t: &str) -> Result<(String, usize)> {
    let re = |s: &str| Regex::new(s).map_err(|e| e.to_string());
    let wrap = re(
        r"(?m)^void (\w+_spu_func_[0-9A-F]{8})\(spu_context\* SPU_RESTRICT ctx\) \{\n    (\w+_spu_region_[0-9A-F]{8})\(ctx, (0x[0-9A-F]+u)\);\n\}",
    )?;
    // Group 1: an interrupt-deferral exit's condition (left as it is).
    let exit = re(
        r"(if \((?:__builtin_expect\()?ctx->int_enable && \(ctx->event_status & ctx->event_mask\)(?:, 0\))?\) )?\{ ctx->pc = ([^;]+); SPU_TRAMP_OF\(ctx\) = (\w+_spu_func_[0-9A-F]{8}); return; \}",
    )?;
    let head = re(
        r"(?m)^(?:(static void \w+_spu_region_[0-9A-F]{8}\(spu_context\* SPU_RESTRICT ctx, uint32_t entry\))|void \w+_spu_func_[0-9A-F]{8}\(spu_context\* SPU_RESTRICT ctx\)) \{",
    )?;
    let map: HashMap<&str, (&str, &str)> = wrap
        .captures_iter(t)
        .map(|c| c.extract().1)
        .map(|[f, r, e]| (f, (r, e)))
        .collect();
    // (start, is a region) of every function and region; the regions declared up front.
    let (mut heads, mut decls) = (Vec::new(), String::new());
    for c in head.captures_iter(t) {
        heads.push((c.get(0).map_or(0, |m| m.start()), c.get(1).is_some()));
        if let Some(d) = c.get(1) {
            decls.push_str(&format!("{};\n", d.as_str()));
        }
    }
    let Some(&(first, _)) = heads.first() else {
        return Ok((t.to_string(), 0));
    };
    let mut n = 0;
    let body = exit.replace_all(&t[first..], |x: &Captures| {
        let at = first + x.get(0).map_or(0, |m| m.start());
        let (pc, f) = (&x[2], &x[3]);
        let d = if x.get(1).is_some() {
            None
        } else if heads[heads.partition_point(|h| h.0 <= at) - 1].1 {
            map.get(f)
                .map(|(r, e)| format!("{{ APH_DIRECT2(ctx, {pc}, {r}, {e}, {f}); }}"))
        } else {
            Some(format!("{{ APH_DIRECT1(ctx, {pc}, {f}); }}"))
        };
        n += usize::from(d.is_some());
        d.unwrap_or_else(|| x[0].to_string())
    });
    Ok((format!("{}{MACROS}{decls}{body}", &t[..first]), n))
}

#[cfg(test)]
mod tests {
    #[test]
    fn exits_become_direct_calls_and_interrupt_exits_stay() {
        let t = "\
static void job_X_spu_region_00000100(spu_context* SPU_RESTRICT ctx, uint32_t entry) {
        if (ctx->int_enable && (ctx->event_status & ctx->event_mask)) { ctx->pc = 0x104; SPU_TRAMP_OF(ctx) = job_X_spu_func_00000104; return; }
        if (a) { ctx->pc = 0x200; SPU_TRAMP_OF(ctx) = job_X_spu_func_00000200; return; }
        { ctx->pc = 0x300; SPU_TRAMP_OF(ctx) = job_X_spu_func_00000300; return; }
}
void job_X_spu_func_00000104(spu_context* SPU_RESTRICT ctx) {
    job_X_spu_region_00000100(ctx, 0x104u);
}
void job_X_spu_func_00000200(spu_context* SPU_RESTRICT ctx) {
    job_X_spu_region_00000100(ctx, 0x200u);
}
void job_X_spu_func_00000300(spu_context* SPU_RESTRICT ctx) {
        x = 1;
        { ctx->pc = 0x200; SPU_TRAMP_OF(ctx) = job_X_spu_func_00000200; return; }
}
";
        let (out, n) = super::rewrite(t).unwrap();
        assert_eq!(n, 2, "{out}");
        assert!(
            out.contains("ctx->pc = 0x104; SPU_TRAMP_OF(ctx) = job_X_spu_func_00000104; return; }")
        );
        assert!(out.contains(
            "if (a) { APH_DIRECT2(ctx, 0x200, job_X_spu_region_00000100, 0x200u, job_X_spu_func_00000200); }"
        ));
        // No wrapper (0x300 has its own body): its exit stays in the region.
        assert!(
            out.contains(
                "{ ctx->pc = 0x300; SPU_TRAMP_OF(ctx) = job_X_spu_func_00000300; return; }"
            )
        );
        assert!(out.contains("{ APH_DIRECT1(ctx, 0x200, job_X_spu_func_00000200); }"));
        assert!(out.contains(
            "static void job_X_spu_region_00000100(spu_context* SPU_RESTRICT ctx, uint32_t entry);\nstatic void job_X_spu_region_00000100(spu_context* SPU_RESTRICT ctx, uint32_t entry) {"
        ));
    }

    /// `APH_DIRECT_LIFT=<spu dir>`: patches every wanted image's `spu_recomp.c` there, in place.
    #[test]
    fn direct_exits_apply_to_the_lift() {
        let Ok(dir) = std::env::var("APH_DIRECT_LIFT") else {
            return;
        };
        for e in std::fs::read_dir(&dir).unwrap().map(Result::unwrap) {
            let name = e.file_name().to_string_lossy().to_string();
            let n = super::patch_direct_exits(&e.path().join("spu_recomp.c"), &name).unwrap();
            assert!(n > 0 || !super::wanted(&name), "{name}");
        }
    }
}
