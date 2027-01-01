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
//!
//! The WWS job modules of a game that asks for it (`direct_exits`, game.toml) get it too
//! ([`patch_game_module`]), and there also for the interrupt switches: around every transfer they
//! turn interrupts off and on again with `ila $rN, next; bid $rN` (or `bie`), a branch to the very
//! next instruction that otherwise searches for its target at run time ([`switches`]).

use super::*;
use regex::{Captures, Regex};
use std::collections::HashMap;

/// An interrupt switch, `int_enable` already set. The search is left for all it is there for: an
/// interrupt that waits or returns, another target, code replaced since the function began
/// (`dcache_residency` counts that), the diagnostics.
const SWITCH: &str = "#define APH_DIRECT_IE(ctx, R, PC, FN) do { const uint32_t _t = (R); if (!(ctx)->irq_saved && _res == (ctx)->dcache_residency && ((_t ^ (uint32_t)(PC)) & SPU_LS_MASK) == 0 && APH_DIRECT_OK(ctx, _t)) { (ctx)->pc = _t; __attribute__((musttail)) return FN(ctx); } (ctx)->pc = _t; SPU_TRAMP_OF(ctx) = spu_indirect_branch; return; } while (0)\n";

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
    patch(path, rewrite)
}

/// Rewrites a job module at `path`, exits and interrupt switches; returns how many.
pub(super) fn patch_game_module(path: &Path) -> Result<usize> {
    patch(path, |t| {
        let (t, switches) = switches(t)?;
        let (t, exits) = rewrite(&t)?;
        Ok((t, switches + exits))
    })
}

fn patch(path: &Path, by: impl Fn(&str) -> Result<(String, usize)>) -> Result<usize> {
    let raw = acit_lift::read(path)?;
    if raw.contains(&b'\r') {
        return Err(format!("{}: CRLF lift: review direct.rs", path.display()));
    }
    let t = String::from_utf8(raw).map_err(|e| format!("{}: {e}", path.display()))?;
    let (out, n) = by(&t)?;
    acit_lift::write(path, out.as_bytes())?;
    Ok(n)
}

/// The interrupt switches that end a function and go on in the next one, as `APH_DIRECT_IE`. A
/// module that is moved in local store keeps the search: its addresses aren't those of its text.
fn switches(t: &str) -> Result<(String, usize)> {
    if t.contains("reloc_delta") {
        return Ok((t.to_string(), 0));
    }
    let re = |s: &str| Regex::new(s).map_err(|e| e.to_string());
    let head = re(r"(?m)^void (\w+_spu_func_([0-9A-F]{8}))\(spu_context\* SPU_RESTRICT ctx\) \{")?;
    let end = re(
        r"ctx->pc = (ctx->gpr\[\d+\])\._u32\[0\]; SPU_TRAMP_OF\(ctx\) = spu_indirect_branch; return;\s*\}\s*$",
    )?;
    let heads: Vec<_> = head.captures_iter(t).collect();
    let start = |i: usize| heads[i].get(0).map_or(0, |m| m.start());
    let Some(first) = (!heads.is_empty()).then(|| start(0)) else {
        return Ok((t.to_string(), 0));
    };
    let (mut out, mut n) = (format!("{}{SWITCH}", &t[..first]), 0);
    for i in 0..heads.len() {
        let Some(next) = heads.get(i + 1) else {
            out.push_str(&t[start(i)..]);
            break;
        };
        let body = &t[start(i)..start(i + 1)];
        let to = u32::from_str_radix(&next[2], 16).map_err(|e| e.to_string())?;
        let known = end.captures(body).filter(|c| {
            let before = &body[..c.get(0).map_or(0, |m| m.start())];
            let set = format!("{} = ", &c[1]);
            before.lines().last().is_some_and(|l| {
                matches!(l.trim(), "ctx->int_enable = 0;" | "ctx->int_enable = 1;")
            }) && before.rfind(&set).is_some_and(|k| {
                before[k + set.len()..].starts_with(&format!("spu_ila(0x{to:X});"))
            })
        });
        let Some(c) = known else {
            out.push_str(body);
            continue;
        };
        n += 1;
        let open = heads[i].get(0).map_or(0, |m| m.len());
        out.push_str(&body[..open]);
        out.push_str("\n        const uint32_t _res = ctx->dcache_residency;");
        out.push_str(&body[open..c.get(0).map_or(0, |m| m.start())]);
        out.push_str(&format!(
            "APH_DIRECT_IE(ctx, {}._u32[0], 0x{to:X}, {});\n}}\n\n",
            &c[1], &next[1]
        ));
    }
    Ok((out, n))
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

    #[test]
    fn a_switch_of_interrupts_goes_straight_on() {
        let f = |at: &str, body: &str| {
            format!("void m_spu_func_{at}(spu_context* SPU_RESTRICT ctx) {{\n{body}}}\n\n")
        };
        let to = |at: &str, on: u32| {
            format!(
                "        ctx->gpr[2] = spu_ila({at});\n        ctx->int_enable = {on}; ctx->pc = ctx->gpr[2]._u32[0]; SPU_TRAMP_OF(ctx) = spu_indirect_branch; return;\n"
            )
        };
        let t = [
            "#include \"x.h\"\n".to_string(),
            f("00000100", &to("0x110", 0)),
            // Not the next instruction, then a register set again.
            f("00000110", &to("0x100", 1)),
            f(
                "00000120",
                &to("0x130", 1)
                    .replace("(0x130);\n", "(0x130);\n        ctx->gpr[2] = spu_il(4);\n"),
            ),
            f("00000130", &to("0x140", 1)),
            // A plain branch, no switch.
            f(
                "00000140",
                &to("0x150", 1).replace("ctx->int_enable = 1; ", ""),
            ),
            f("00000150", &to("0x160", 1)),
        ]
        .concat();
        let (out, n) = super::switches(&t).unwrap();
        assert_eq!(n, 2, "{out}");
        assert!(out.contains(
            "ctx->int_enable = 0; APH_DIRECT_IE(ctx, ctx->gpr[2]._u32[0], 0x110, m_spu_func_00000110);\n}\n"
        ));
        assert!(out.contains(
            "ctx->int_enable = 1; APH_DIRECT_IE(ctx, ctx->gpr[2]._u32[0], 0x140, m_spu_func_00000140);\n}\n"
        ));
        assert_eq!(out.matches("= spu_indirect_branch; return;\n").count(), 4);
        assert_eq!(out.matches("_res = ctx->dcache_residency;").count(), 2);
        // The rest of the pass still finds every function after it.
        assert!(
            super::rewrite(&out)
                .unwrap()
                .0
                .contains("#define APH_DIRECT_OK")
        );
    }

    /// Every other way interrupts are switched keeps its text: its target isn't certain.
    #[test]
    fn a_switch_without_a_certain_target_keeps_the_search() {
        let go = "SPU_TRAMP_OF(ctx) = spu_indirect_branch; return;";
        let next = "ctx->gpr[2] = spu_ila(0x110);";
        for body in [
            // An address that is loaded, calculated or passed in.
            format!(
                "ctx->gpr[2] = spu_ls_read128(ctx, 0x40); ctx->int_enable = 1; ctx->pc = ctx->gpr[2]._u32[0]; {go}"
            ),
            format!(
                "{next}\n        ctx->gpr[2] = spu_ai(ctx->gpr[2], 4);\n        ctx->int_enable = 1; ctx->pc = ctx->gpr[2]._u32[0]; {go}"
            ),
            format!("ctx->int_enable = 0; ctx->pc = ctx->gpr[2]._u32[0]; {go}"),
            // Another register, another place in the module.
            format!("{next}\n        ctx->int_enable = 1; ctx->pc = ctx->gpr[3]._u32[0]; {go}"),
            format!(
                "ctx->gpr[2] = spu_ila(0x120);\n        ctx->int_enable = 1; ctx->pc = ctx->gpr[2]._u32[0]; {go}"
            ),
            // Under a condition, with more after it.
            format!(
                "{next}\n        if (ctx->gpr[4]._u32[0] == 0) {{ ctx->int_enable = 1; ctx->pc = ctx->gpr[2]._u32[0]; {go} }}"
            ),
            format!(
                "{next}\n        ctx->int_enable = 1; ctx->pc = ctx->gpr[2]._u32[0]; {go}\n        ctx->gpr[5] = spu_il(0);"
            ),
            // The return from an interrupt, a return, a call.
            format!("ctx->int_enable = 1; ctx->pc = ctx->srr0; {go}"),
            "ctx->int_enable = 1; SPU_RET(ctx);".into(),
            format!(
                "{next}\n        {{ uint32_t _tg = ctx->gpr[2]._u32[0]; ctx->int_enable = 1; ctx->pc = _tg; spu_call_indirect(ctx); }}"
            ),
            // A module that is moved in local store.
            format!(
                "ctx->gpr[9] = spu_il(0); /* ctx->reloc_delta */\n        {next}\n        ctx->int_enable = 1; ctx->pc = ctx->gpr[2]._u32[0]; {go}"
            ),
        ] {
            let t = format!(
                "void m_spu_func_00000100(spu_context* SPU_RESTRICT ctx) {{\n        {body}\n}}\n\nvoid m_spu_func_00000110(spu_context* SPU_RESTRICT ctx) {{\n        SPU_RET(ctx);\n}}\n"
            );
            let (out, n) = super::switches(&t).unwrap();
            assert_eq!(n, 0, "{out}");
            assert!(out.ends_with(&t), "{out}");
        }
    }

    /// What can change while the game runs is asked every time, before the jump.
    #[test]
    fn a_switch_asks_for_replaced_code_and_interrupts() {
        for ask in [
            "!(ctx)->irq_saved",
            "_res == (ctx)->dcache_residency",
            "((_t ^ (uint32_t)(PC)) & SPU_LS_MASK) == 0",
            "APH_DIRECT_OK(ctx, _t)",
        ] {
            let at = super::SWITCH.find(ask).unwrap();
            assert!(at < super::SWITCH.find("musttail").unwrap(), "{ask}");
        }
        assert!(super::MACROS.contains("((ctx)->event_status & (ctx)->event_mask)"));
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
