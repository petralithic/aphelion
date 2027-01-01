//! `ps-export DIR [EFFECT_KEY]...`: writes each replacement pixel shader, as the game compiles
//! it with those effects on (its defines, its `@if` blocks), to `DIR/<hash>.hlsl`, for
//! `rsx-gpu-replay --ps-dir DIR` and `ps-check`. Replacements that carry none of the effects
//! are left out (the game's program runs). Keys are the remaster switches' (`soft_particles`).
//! With the depth of field on, its half-resolution passes go to `DIR/fx_half_0.hlsl` and
//! `DIR/fx_half_1.hlsl` (`rsx-gpu-replay --fx-half DIR`).
//!
//! `--rewrite DUMPS` also writes the game's own programs in DUMPS as the material and character
//! effects rewrite them in the game (`shaders::rewritten`), keyed by program: `<hash>.hlsl` files
//! (`APH_PS_DUMP`) or a capture's pipeline dump (`pipeN.ps.hlsl` beside `pipeN.fp.txt`, whose
//! `fp <hash>` line names it). So a replay shows the texture pack's maps as the game does.

use aphelion_engine::shaders::{
    Effects, REPLACEMENTS, all_effects, compiled, dof_half_programs, motion_program, replacement,
    rewritten,
};
use std::collections::HashSet;
use std::path::Path;
use std::process::ExitCode;

/// The program hash of the dump file `name`: `<hash>.hlsl`, or `pipeN.ps.hlsl` named by the
/// `fp <hash>` line of its `pipeN.fp.txt` (read through `fp_txt`). The pipeline form is checked
/// first: a `pipeN.ps` stem can be 16 characters long and would pass for a hash.
fn dump_hash(name: &str, fp_txt: impl FnOnce(&str) -> Option<String>) -> Option<u64> {
    if let Some(stem) = name.strip_suffix(".ps.hlsl") {
        fp_txt(&format!("{stem}.fp.txt")).and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix("fp "))
                .and_then(|h| u64::from_str_radix(h.trim(), 16).ok())
        })
    } else {
        name.strip_suffix(".hlsl")
            .filter(|h| h.len() == 16)
            .and_then(|h| u64::from_str_radix(h, 16).ok())
    }
}

/// The game's programs in `dumps`, by hash (see the module docs).
fn dumped(dumps: &Path) -> Vec<(u64, String)> {
    let Ok(rd) = std::fs::read_dir(dumps) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        let hash = dump_hash(&name, |f| std::fs::read_to_string(dumps.join(f)).ok());
        if let (Some(h), Ok(t)) = (hash, std::fs::read_to_string(&path)) {
            out.push((h, t));
        }
    }
    out.sort_by_key(|d| d.0);
    out.dedup_by_key(|d| d.0);
    out
}

/// Writes the replacements, DOF passes and rewritten dumps for `effects` into `dir`.
fn export(dir: &Path, dumps: Option<&Path>, effects: Effects) -> Result<(usize, usize), String> {
    if let Err(e) = std::fs::create_dir_all(dir) {
        return Err(format!("{}: {e}", dir.display()));
    }
    let mut n = 0;
    // Programs written as replacements this run; a rewrite never overwrites them. A file left
    // by an earlier run is not one of them, so it is rewritten with this run's effects.
    let mut replaced = HashSet::new();
    for r in REPLACEMENTS {
        let Some((src, used)) = replacement(r.hash, effects) else {
            continue;
        };
        let path = dir.join(format!("{:016x}.hlsl", r.hash));
        if let Err(e) = std::fs::write(&path, compiled(src, used)) {
            return Err(format!("{}: {e}", path.display()));
        }
        replaced.insert(r.hash);
        n += 1;
    }
    // The depth of field's half-resolution passes, for `rsx-gpu-replay --fx-half DIR`.
    for (i, text) in dof_half_programs(effects).into_iter().flatten().enumerate() {
        let path = dir.join(format!("fx_half_{i}.hlsl"));
        if let Err(e) = std::fs::write(&path, text) {
            return Err(format!("{}: {e}", path.display()));
        }
    }
    // The motion image's, for the replacements that read it.
    let path = dir.join("motion.hlsl");
    std::fs::write(&path, motion_program()).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut m = 0;
    for (hash, text) in dumps.map_or_else(Vec::new, dumped) {
        let path = dir.join(format!("{hash:016x}.hlsl"));
        if replaced.contains(&hash) {
            continue;
        }
        let Some(t) = rewritten(&text, effects, false) else {
            continue;
        };
        if let Err(e) = std::fs::write(&path, t) {
            return Err(format!("{}: {e}", path.display()));
        }
        m += 1;
    }
    Ok((n, m))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((dir, mut keys)) = args.split_first() else {
        eprintln!("ps-export DIR [--rewrite DUMPS] [EFFECT_KEY]...");
        return ExitCode::FAILURE;
    };
    let mut dumps = None;
    if let [flag, d, rest @ ..] = keys
        && flag == "--rewrite"
    {
        dumps = Some(Path::new(d));
        keys = rest;
    }
    let mut effects: Effects = 0;
    for k in keys {
        let Some((bit, _, _)) = all_effects().find(|e| e.1.key == k) else {
            let known: Vec<_> = all_effects().map(|e| e.1.key).collect();
            eprintln!("unknown effect {k}; known: {}", known.join(" "));
            return ExitCode::FAILURE;
        };
        effects |= bit;
    }
    match export(Path::new(dir), dumps, effects) {
        Ok((n, m)) => {
            println!("{n} replacements and {m} rewritten programs in {dir}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{REPLACEMENTS, all_effects, compiled, dump_hash, export, replacement, rewritten};

    #[test]
    fn pipeline_dump_is_named_by_its_fp_line() {
        // `pipe123456789.ps` is 16 characters: checked as `<hash>.hlsl` first, it was dropped.
        let fp =
            |f: &str| (f == "pipe123456789.fp.txt").then(|| "fp 00000000deadbeef\n".to_owned());
        assert_eq!(dump_hash("pipe123456789.ps.hlsl", fp), Some(0xdead_beef));
        let fp = |f: &str| (f == "pipe3.fp.txt").then(|| "vp 1\nfp 00000000cafef00d\n".to_owned());
        assert_eq!(dump_hash("pipe3.ps.hlsl", fp), Some(0xcafe_f00d));
    }

    #[test]
    fn hash_dump_is_named_by_its_file() {
        assert_eq!(
            dump_hash("00000000deadbeef.hlsl", |_| None),
            Some(0xdead_beef)
        );
        assert_eq!(dump_hash("deadbeef.hlsl", |_| None), None);
        assert_eq!(dump_hash("00000000deadbeef.txt", |_| None), None);
    }

    #[test]
    fn rerun_overwrites_stale_rewrites_but_keeps_replacements() {
        let tmp = std::env::temp_dir().join(format!("ps-export-rerun-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let out = tmp.join("out");
        let dumps = tmp.join("dumps");
        std::fs::create_dir_all(&dumps).unwrap();

        let lit = concat!(
            "float4 _rsx_srgb_dec_hi(float4 c) { return c; }\n",
            "float4 main(PSInput input) : SV_TARGET {\n",
            "    float4 h0 = (float4)0;\n",
            "    { float4 _v = rsx_tex[5].Sample(rsx_samp[5], input.position.xy); h0.x = _v.x; }\n",
            "    { float4 _v = rsx_tex[0].Sample(rsx_samp[0], ((input.tc0).xyzw).xy * fp_texp[0].xy); h0.yzw = _v.yzw; }\n",
            "    { float4 _v = rsx_tex[6].Sample(rsx_samp[6], input.position.xy); h0.y = _v.y; }\n",
            "    float4 _o = rsx_srgb_enc(h0);\n",
            "    return (_o == _o) ? _o : (float4)0;\n",
            "}\n",
        );

        let bit = |k| all_effects().find(|e| e.1.key == k).unwrap().0;
        let effects = bit("soft_shadows") | bit("materials_emissive");
        let rep = REPLACEMENTS
            .iter()
            .find(|r| replacement(r.hash, effects).is_some())
            .unwrap();
        let hash: u64 = 0xdead_beef;

        std::fs::write(dumps.join(format!("{hash:016x}.hlsl")), lit).unwrap();
        std::fs::write(dumps.join(format!("{:016x}.hlsl", rep.hash)), lit).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let stale = out.join(format!("{hash:016x}.hlsl"));
        std::fs::write(&stale, "// stale\n").unwrap();

        let (n, m) = export(&out, Some(&dumps), effects).unwrap();
        assert!(n >= 1);
        assert_eq!(m, 1);
        let expected = rewritten(lit, effects, false).unwrap();
        assert_eq!(std::fs::read_to_string(&stale).unwrap(), expected);
        let (src, used) = replacement(rep.hash, effects).unwrap();
        let rep_file = out.join(format!("{:016x}.hlsl", rep.hash));
        assert_eq!(
            std::fs::read_to_string(&rep_file).unwrap(),
            compiled(src, used)
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
