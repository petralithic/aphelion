//! Patch 36, the hoverboots' steering (crates/engine/src/boots_steer.rs says why). One function turns
//! the stick's angle into his heading: it loads the two factors side by side (`+0x4C` boosting,
//! `+0x50` cruising) and, a few lines on, the limits that go with them. The factors and the
//! boost's limit go through the engine. It is found by that shape, in every version.

use crate::{Result, insert_after_include, lifted_sources, read, write};
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

const DECLS: &str = "extern \"C\" float aph_boots_turn(float game);\nextern \"C\" float aph_boots_limit(float game);\n";
const BOOSTING: &str = "0x4C";
const CRUISING: &str = "0x50";
/// How far below the factors the limits are, in lines.
const NEAR: usize = 40;

/// A float load: as first lifted, and with the registers in locals.
static LOAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\s*\{ uint32_t tmp = vm_read32(?:_at)?\((ctx->gpr\[\d+\]|g\d+_)(?: \+|,) (-?0x[0-9A-F]+)\); float ftmp; memcpy\(&ftmp, &tmp, 4\); (ctx->fpr\[\d+\]|f\d+_) = ftmp; \}",
    )
    .expect("a valid pattern")
});

/// A load's base, offset and result.
fn load(line: &str) -> Option<(&str, &str, &str)> {
    let c = LOAD.captures(line)?;
    let at = |i| c.get(i).map(|m| m.as_str());
    Some((at(1)?, at(2)?, at(3)?))
}

/// The lines to add, each after a line of `lines`, if the steering is there.
fn find(lines: &[&str]) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some((base, BOOSTING, boosting)) = load(line) else {
            continue;
        };
        let next = lines.iter().enumerate().skip(i + 1).take(3);
        let Some((j, cruising)) = next
            .filter_map(|(j, l)| Some((j, load(l)?)))
            .find_map(|(j, (b, at, to))| (b == base && at == CRUISING).then_some((j, to)))
        else {
            continue;
        };
        // The limits: two loads in a row from one table, then the choice between them.
        let limit = (j + 1..(j + NEAR).min(lines.len().saturating_sub(2))).find_map(|k| {
            let (a, _, boost) = load(lines[k])?;
            let (b, _, cruise) = load(lines[k + 1])?;
            let choice = format!("? {cruise} : {boost};");
            (a == b && lines[k + 2].trim_end().ends_with(&choice)).then_some((k + 1, boost))
        });
        if let Some((k, boost)) = limit {
            out.push((
                j,
                format!(
                    "        {boosting} = aph_boots_turn((float){boosting}); {cruising} = aph_boots_turn((float){cruising});   /* aphelion: boots steering */"
                ),
            ));
            out.push((
                k,
                format!("        {boost} = aph_boots_limit((float){boost});   /* aphelion: boots steering */"),
            ));
        }
    }
    out
}

/// Hooks the steering, once. An error when it isn't there exactly once.
pub fn apply(recomp: &Path) -> Result<()> {
    let mut found = Vec::new();
    for path in lifted_sources(recomp) {
        let src = read(&path)?;
        let text = std::str::from_utf8(&src).map_err(|e| e.to_string())?;
        if text.contains(" = aph_boots_limit(") {
            return Ok(());
        }
        let lines: Vec<&str> = text.lines().collect();
        let add = find(&lines);
        if !add.is_empty() {
            found.push((
                path,
                lines.iter().map(ToString::to_string).collect::<Vec<_>>(),
                add,
            ));
        }
    }
    let [(path, lines, add)] = &mut found[..] else {
        return Err(format!(
            "patch_lift #36: the hoverboots' steering is in {} files, not one",
            found.len()
        ));
    };
    if add.len() != 2 {
        return Err("patch_lift #36: the hoverboots' steering is there more than once".into());
    }
    for (at, line) in add.drain(..).rev() {
        lines.insert(at + 1, line);
    }
    let src = insert_after_include((lines.join("\n") + "\n").as_bytes(), DECLS.as_bytes())?;
    write(path, &src)?;
    println!("patch_lift #36: the hoverboots steer by the camera");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lifted(raw: bool, pool: &str) -> String {
        let l = |base: u32, at: &str, to: u32| {
            if raw {
                format!(
                    "        {{ uint32_t tmp = vm_read32(ctx->gpr[{base}] + {at}); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[{to}] = ftmp; }}\n"
                )
            } else {
                format!(
                    "        {{ uint32_t tmp = vm_read32_at(g{base}_, {at}); float ftmp; memcpy(&ftmp, &tmp, 4); f{to}_ = ftmp; }}\n"
                )
            }
        };
        let choice = if raw {
            "        ctx->fpr[31] = (ctx->fpr[31] >= 0.0) ? ctx->fpr[2] : ctx->fpr[13];\n"
        } else {
            "        f31_ = (f31_ >= 0.0) ? f2_ : f13_;\n"
        };
        [
            "#include \"ppu_recomp.h\"\nvoid func_0018DDE8(ppu_context* PPU_NOALIAS ctx) {\n",
            &l(21, BOOSTING, 4),
            "        x;\n",
            &l(21, CRUISING, 5),
            "        y;\n",
            &l(30, pool, 13),
            &l(30, "-0x7EA8", 2),
            choice,
            "}\n",
        ]
        .concat()
    }

    #[test]
    fn the_steering_goes_through_the_engine_once() {
        for (raw, pool, limit) in [
            (
                true,
                "-0x7EBC",
                "ctx->fpr[13] = aph_boots_limit((float)ctx->fpr[13]);",
            ),
            (false, "-0x7A10", "f13_ = aph_boots_limit((float)f13_);"),
        ] {
            let dir =
                std::env::temp_dir().join(format!("boots-steer-{raw}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let p = dir.join("ppu_recomp_001.cpp");
            std::fs::write(&p, lifted(raw, pool)).unwrap();
            apply(&dir).unwrap();
            let once = std::fs::read_to_string(&p).unwrap();
            apply(&dir).unwrap();
            assert_eq!(once, std::fs::read_to_string(&p).unwrap());
            assert_eq!(once.matches(limit).count(), 1, "{once}");
            assert_eq!(once.matches("= aph_boots_turn(").count(), 2);
            assert_eq!(once.matches(DECLS).count(), 1);
            // After the loads, before the choice.
            assert!(once.find("-0x7EA8") < once.find(limit) && once.find(limit) < once.find("? "));
            std::fs::write(&p, "#include \"ppu_recomp.h\"\n").unwrap();
            assert!(apply(&dir).is_err(), "not there");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// `BOOTS_LIFT=DIR`: a copy of a whole lift has the steering in exactly one place.
    #[test]
    #[ignore = "needs a copy of a lift (BOOTS_LIFT)"]
    fn a_real_lift_has_it_once() {
        apply(Path::new(&std::env::var("BOOTS_LIFT").unwrap())).unwrap();
    }
}
