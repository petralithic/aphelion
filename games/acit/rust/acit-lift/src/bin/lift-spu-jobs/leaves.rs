//! Calls to leaf functions inlined at their call sites.
//!
//! The SPU code calls small leaf functions thousands of times a run: an empty one (the
//! compiler's stub for a cache hint, `bi $lr` alone) and the DMA guard checks before each
//! transfer (compare an LS range with the guard window at 0x3FEA0, stop 0x3FFF outside it).
//! Lifted, each call is a host call bracketed by the runtime's call protocol: the image id
//! saved, `host_depth` up and down, `SPU_RET` in the callee, the drain's return check (the
//! trampoline slot through the thread's TSD) and `spu_img_restore`. For a leaf that is most
//! of the call's cost. Tie render makes about 2,500 such calls a run, moby prerender 2,700.
//!
//! A leaf here is a function whose body is only register-to-register lines (each `ctx->gpr[N]
//! = spu_op(...)` with no other access to `ctx` than local store reads), ending in `SPU_RET`,
//! or in `if (COND) { SPU_RET(ctx); }` and a stop. Its call sites become the body in place:
//! the same register lines, `ctx->pc` set to the return address as `SPU_RET` sets it, and
//! `spu_img_restore` as the bracket ends. The stop path does what the bracket did around the
//! callee's stop, in the same order. Inside the bracket `host_depth` is never 0, so `SPU_RET`
//! never queues a transfer, and the drain's check passes at once (no transfer is pending at a
//! call site, and the return address is the link the call just set); its depth guard is for
//! runaway host recursion, which an inlined leaf can't add to. With `g_spu_direct` at 0 or
//! unread (the step-watching diagnostics) the original bracket runs, so they see every call.

use super::*;

/// What a leaf does after its register lines.
#[derive(Debug, PartialEq)]
enum End {
    /// `SPU_RET(ctx);`
    Ret,
    /// `if (COND) { SPU_RET(ctx); }` then a stop (the line without its `return;`).
    Guard { cond: String, stop: String },
}

#[derive(Debug, PartialEq)]
struct Leaf {
    lines: Vec<String>,
    end: End,
}

/// A register line a leaf may have: one SPU register computed from registers and local store
/// reads, or a lifter note (`/* nop */;`).
fn pure_line(l: &str) -> bool {
    if l.starts_with("/*") && l.ends_with("*/;") && !l[2..l.len() - 3].contains("*/") {
        return true;
    }
    let Some((n, rhs)) = l
        .strip_prefix("ctx->gpr[")
        .and_then(|r| r.split_once("] = "))
    else {
        return false;
    };
    if !rhs.starts_with("spu_") || !rhs.ends_with(");") || !n.parse::<u8>().is_ok_and(|n| n < 128) {
        return false;
    }
    // No other use of the context than registers and local store reads, and one statement.
    let rest = rhs
        .replace("spu_ls_read128(ctx, ", "")
        .replace("ctx->gpr[", "");
    !rest.contains("ctx") && !rest.contains('{') && rest.matches(';').count() == 1
}

/// The leaf body of a lifted function's lines, or None for any other function.
fn leaf(body: &[&str]) -> Option<Leaf> {
    let make = |lines: &[&str], end| {
        lines.iter().all(|l| pure_line(l)).then(|| Leaf {
            lines: lines.iter().map(|l| l.to_string()).collect(),
            end,
        })
    };
    let (last, rest) = body.split_last()?;
    if *last == "SPU_RET(ctx);" {
        return make(rest, End::Ret);
    }
    let stop = last.strip_suffix(" return;")?;
    let (code, tail) = stop
        .strip_prefix("ctx->stop_code = 0x")?
        .split_once("u; ")?;
    if u32::from_str_radix(code, 16).is_err()
        || tail != "ctx->status = SPU_STATUS_STOPPED_BY_STOP; spu_stop(ctx);"
    {
        return None;
    }
    let (test, rest) = rest.split_last()?;
    let cond = test
        .strip_prefix("if (")?
        .strip_suffix(") { SPU_RET(ctx); }")?;
    let simple = cond
        .strip_prefix("ctx->gpr[")
        .and_then(|c| c.split_once("]._u32[0] "))
        .is_some_and(|(n, op)| {
            n.parse::<u8>().is_ok_and(|n| n < 128) && (op == "!= 0" || op == "== 0")
        });
    let end = End::Guard {
        cond: cond.to_string(),
        stop: stop.to_string(),
    };
    simple.then(|| make(rest, end)).flatten()
}

/// The leaf functions of a lifted image, by name.
fn leaves(text: &str, job: &str) -> BTreeMap<String, Leaf> {
    let head = format!("\nvoid {job}_spu_func_");
    let mut out = BTreeMap::new();
    let mut at = 0;
    while let Some(k) = text[at..].find(&head) {
        let s = at + k + 1;
        at = s;
        let Some(open) = text[s..].find("(spu_context* SPU_RESTRICT ctx) {\n") else {
            break;
        };
        let name = &text[s + "void ".len()..s + open];
        let body_at = s + open + "(spu_context* SPU_RESTRICT ctx) {\n".len();
        let Some(close) = text[body_at..].find("\n}\n") else {
            break;
        };
        let body: Vec<&str> = text[body_at..body_at + close]
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if let Some(l) = leaf(&body) {
            out.insert(name.to_string(), l);
        }
    }
    out
}

/// The inlined call: what replaces the bracket after `ctx->gpr[0] = spu_link(R);`.
fn inlined(name: &str, l: &Leaf, ret: &str, bracket: &str) -> String {
    let mut s = format!(
        "if (__builtin_expect(g_spu_direct > 0, 1)) {{ /* Aphelion: leaf {name} inlined */ int32_t _si = (int32_t)ctx->image_id;"
    );
    for line in &l.lines {
        s.push(' ');
        s.push_str(line);
    }
    match &l.end {
        End::Ret => s.push_str(" ctx->pc = ctx->gpr[0]._u32[0];"),
        End::Guard { cond, stop } => s.push_str(&format!(
            " if ({cond}) ctx->pc = ctx->gpr[0]._u32[0]; else {{ ctx->host_depth++; {stop} spu_drain_call(ctx, {ret}); ctx->host_depth--; }}"
        )),
    }
    s.push_str(&format!(" spu_img_restore(ctx, _si); }} else {bracket}"));
    s
}

/// Inline every call to a leaf function of `job`'s lifted source at `path`. Returns how many
/// call sites changed.
pub(super) fn inline_leaf_calls(path: &Path, job: &str) -> Result<usize> {
    let raw = acit_lift::read(path)?;
    let text = String::from_utf8(raw).map_err(|e| format!("{}: {e}", path.display()))?;
    let leaves = leaves(&text.replace("\r\n", "\n"), job);
    if leaves.is_empty() {
        return Ok(0);
    }
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    let mut n = 0;
    for line in text.split_inclusive('\n') {
        match inline_line(line, &leaves) {
            Some(l) => {
                out.push_str(&l);
                n += 1;
            }
            None => out.push_str(line),
        }
    }
    if n > 0 {
        acit_lift::write(path, out.as_bytes())?;
    }
    Ok(n)
}

/// One lifted line with its call to a leaf inlined, or None when it has none.
fn inline_line(line: &str, leaves: &BTreeMap<String, Leaf>) -> Option<String> {
    const LINK: &str = "ctx->gpr[0] = spu_link(";
    let p = line.find(LINK)?;
    let (ret, rest) = line[p + LINK.len()..].split_once("); ")?;
    let (callee, _) = rest
        .strip_prefix("{ int32_t _si = (int32_t)ctx->image_id; ctx->host_depth++; ")?
        .split_once("(ctx); ")?;
    let l = leaves.get(callee)?;
    let bracket = format!(
        "{{ int32_t _si = (int32_t)ctx->image_id; ctx->host_depth++; {callee}(ctx); spu_drain_call(ctx, {ret}); ctx->host_depth--; spu_img_restore(ctx, _si); }}"
    );
    let rest = rest.strip_prefix(&bracket)?;
    let head = &line[..p + LINK.len() + ret.len() + 3];
    Some(format!("{head}{}{rest}", inlined(callee, l, ret, &bracket)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUARD: &str = "void job_X_spu_func_00003628(spu_context* SPU_RESTRICT ctx) {
        ctx->gpr[8] = spu_ori(ctx->gpr[3], 0);
        ctx->gpr[9] = spu_ls_read128(ctx, 0x3FEA0);
        ctx->gpr[3] = spu_a(ctx->gpr[3], ctx->gpr[4]);
        /* branch hint (ignored) */;
        ctx->gpr[2] = spu_or(ctx->gpr[6], ctx->gpr[5]);
        if (ctx->gpr[2]._u32[0] != 0) { SPU_RET(ctx); }
        ctx->stop_code = 0x3FFFu; ctx->status = SPU_STATUS_STOPPED_BY_STOP; spu_stop(ctx); return;
}
";
    const EMPTY: &str = "void job_X_spu_func_00003620(spu_context* SPU_RESTRICT ctx) {
        SPU_RET(ctx);
}
";
    const NOT_LEAVES: &str = "void job_X_spu_func_00000100(spu_context* SPU_RESTRICT ctx) {
        spu_ls_write128(ctx, 0x100, ctx->gpr[3]);
        SPU_RET(ctx);
}
void job_X_spu_func_00000110(spu_context* SPU_RESTRICT ctx) {
        ctx->gpr[0] = spu_link(0x118); { int32_t _si = (int32_t)ctx->image_id; ctx->host_depth++; job_X_spu_func_00003620(ctx); spu_drain_call(ctx, 0x118); ctx->host_depth--; spu_img_restore(ctx, _si); }
        SPU_RET(ctx);
}
void job_X_spu_func_00000120(spu_context* SPU_RESTRICT ctx) {
        ctx->gpr[3] = spu_rdch(ctx, MFC_RdTagStat);
        SPU_RET(ctx);
}
";

    fn source() -> String {
        format!(
            "/* head */\n{GUARD}\n{EMPTY}\n{NOT_LEAVES}\nstatic void job_X_spu_region_00000818(spu_context* SPU_RESTRICT ctx, uint32_t entry) {{\n        ctx->gpr[0] = spu_link(0x948); {{ int32_t _si = (int32_t)ctx->image_id; ctx->host_depth++; job_X_spu_func_00003620(ctx); spu_drain_call(ctx, 0x948); ctx->host_depth--; spu_img_restore(ctx, _si); }}\n        ctx->gpr[0] = spu_link(0x9B0); {{ int32_t _si = (int32_t)ctx->image_id; ctx->host_depth++; job_X_spu_func_00003628(ctx); spu_drain_call(ctx, 0x9B0); ctx->host_depth--; spu_img_restore(ctx, _si); }}\n        ctx->gpr[0] = spu_link(0x9C0); {{ int32_t _si = (int32_t)ctx->image_id; ctx->host_depth++; job_X_spu_func_00000100(ctx); spu_drain_call(ctx, 0x9C0); ctx->host_depth--; spu_img_restore(ctx, _si); }}\n}}\n"
        )
    }

    #[test]
    fn only_register_leaves_are_found() {
        let l = leaves(&source(), "job_X");
        assert_eq!(
            l.keys().collect::<Vec<_>>(),
            ["job_X_spu_func_00003620", "job_X_spu_func_00003628"]
        );
        assert_eq!(l["job_X_spu_func_00003620"].end, End::Ret);
        let g = &l["job_X_spu_func_00003628"];
        assert_eq!(g.lines.len(), 5);
        assert_eq!(
            g.end,
            End::Guard {
                cond: "ctx->gpr[2]._u32[0] != 0".into(),
                stop: "ctx->stop_code = 0x3FFFu; ctx->status = SPU_STATUS_STOPPED_BY_STOP; spu_stop(ctx);".into()
            }
        );
    }

    #[test]
    fn leaf_calls_are_inlined_and_keep_the_bracket_as_the_fallback() {
        let dir = std::env::temp_dir().join(format!("aph-leaves-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("spu_recomp.c");
        std::fs::write(&p, source()).unwrap();
        // Three leaf call sites: two in the region, one in func_00000110; not the call to
        // func_00000100, which stores to local store.
        assert_eq!(inline_leaf_calls(&p, "job_X").unwrap(), 3);
        let out = std::fs::read_to_string(&p).unwrap();
        assert!(out.contains("ctx->gpr[0] = spu_link(0x948); if (__builtin_expect(g_spu_direct > 0, 1)) { /* Aphelion: leaf job_X_spu_func_00003620 inlined */ int32_t _si = (int32_t)ctx->image_id; ctx->pc = ctx->gpr[0]._u32[0]; spu_img_restore(ctx, _si); } else { int32_t _si = (int32_t)ctx->image_id; ctx->host_depth++; job_X_spu_func_00003620(ctx); spu_drain_call(ctx, 0x948); ctx->host_depth--; spu_img_restore(ctx, _si); }\n"));
        assert!(out.contains("ctx->gpr[8] = spu_ori(ctx->gpr[3], 0); ctx->gpr[9] = spu_ls_read128(ctx, 0x3FEA0); ctx->gpr[3] = spu_a(ctx->gpr[3], ctx->gpr[4]); /* branch hint (ignored) */; ctx->gpr[2] = spu_or(ctx->gpr[6], ctx->gpr[5]); if (ctx->gpr[2]._u32[0] != 0) ctx->pc = ctx->gpr[0]._u32[0]; else { ctx->host_depth++; ctx->stop_code = 0x3FFFu; ctx->status = SPU_STATUS_STOPPED_BY_STOP; spu_stop(ctx); spu_drain_call(ctx, 0x9B0); ctx->host_depth--; } spu_img_restore(ctx, _si); } else { int32_t _si"));
        assert!(out.contains("ctx->gpr[0] = spu_link(0x9C0); { int32_t _si = (int32_t)ctx->image_id; ctx->host_depth++; job_X_spu_func_00000100(ctx);"));
        // The leaves themselves stay (indirect branches and the fallback call them).
        assert!(out.contains(GUARD) && out.contains(EMPTY));
        // A second pass finds nothing left to inline.
        assert_eq!(inline_leaf_calls(&p, "job_X").unwrap(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
