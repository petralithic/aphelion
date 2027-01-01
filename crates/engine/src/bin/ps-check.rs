//! `ps-check [-D NAME]... [--glow | --placed | --maps | --replacements] [FILE.hlsl...]`: compiles pixel shaders for Metal in seconds
//! and without a game build: glslang (HLSL to SPIR-V, the options Perihelion's rsx/glslang.rs uses),
//! spirv-cross (SPIR-V to MSL) and the Metal device's own compiler (macOS only; elsewhere the
//! first two), with spirv-val on the SPIR-V. For the replacement shaders and the draw engine's dumps (`APH_PS_DUMP`). The
//! command-line tools stand in for the libraries the game links, so the game build stays the
//! final word. `--glow` checks each dump as the lit-program rewrite makes it with glow, emissive lights, metal, surface detail and the character shading (shaders::with_lit),
//! skipping the programs it leaves alone, with the emissive lights' writer. `--replacements`
//! checks every replacement shader with all its effects on. `--maps` checks each dump as the
//! normal and roughness maps rewrite it (shaders::with_maps). `--placed` checks each dump as the
//! placed lights rewrite it with their traced shadows (shaders::with_lit with `LIT_PLACED` and
//! `LIT_PLACED_RT`).
//! normal and roughness maps rewrite it, with the characters' detail (shaders::with_maps_char).

use std::path::Path;
use std::process::{Command, ExitCode};

fn run(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

/// Whether spirv-val is installed (asked once; without it validation is skipped, with a notice).
fn spirv_val() -> bool {
    static HAVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HAVE.get_or_init(|| {
        let ok = Command::new("spirv-val")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !ok {
            eprintln!("ps-check: spirv-val not found, SPIR-V validation skipped");
        }
        ok
    })
}

fn check(hlsl: &Path, defines: &[String], tmp: &Path) -> Result<(), String> {
    let spv = tmp.join("ps.spv");
    let msl = tmp.join("ps.metal");
    run(Command::new("glslangValidator")
        .args([
            "-D",
            "-V",
            "-S",
            "frag",
            "-e",
            "main",
            "--target-env",
            "vulkan1.1",
        ])
        .args(["--amb", "--aml", "-DRSX_FRAGCOORD_W_IS_RCP=1"])
        .args(defines.iter().map(|d| format!("-D{d}=1")))
        .arg("-o")
        .arg(&spv)
        .arg(hlsl))?;
    // glslang's vulkan1.1 target emits SPIR-V 1.3, which spirv-val's vulkan1.1 environment takes.
    if spirv_val() {
        run(Command::new("spirv-val")
            .args(["--target-env", "vulkan1.1"])
            .arg(&spv))?;
    }
    // The binding numbers are the Metal backend's; set 1 (ray-traced shadows, a Vulkan
    // backend layout that MoltenVK numbers itself) would collide with set 0's, so programs
    // with it take spirv-cross's own numbering.
    let rt = defines.iter().any(|d| d == "RT_SHADOWS")
        || std::fs::read_to_string(hlsl)
            .is_ok_and(|t| t.lines().any(|l| l.trim() == "#define RT_SHADOWS 1"));
    // The effects' light buffer (rsx_fx_lights, binding 79) and the velocity buffer
    // (rsx_velocity, 73) are also Vulkan backend bindings that MoltenVK renumbers; Metal's own
    // numbering stops at 30.
    let own = rt
        || std::fs::read_to_string(hlsl)
            .is_ok_and(|t| t.contains("rsx_fx_lights") || t.contains("rsx_velocity"));
    run(Command::new("spirv-cross")
        .arg(&spv)
        .args(["--msl", "--msl-version", "20100"])
        .args((!own).then_some("--msl-decoration-binding"))
        .arg("--output")
        .arg(&msl))?;
    let text = std::fs::read_to_string(&msl).map_err(|e| e.to_string())?;
    // Ray-traced shadows take their push constants and set 1 as the Vulkan backend lays them
    // out (Perihelion's rsx/rt/hlsl.rs): a push-constant block, not a uniform one in set 0.
    // A program that only reads GI (the scene fog pass) binds set 1 through ph_rt_gi. The
    // point light traces only with RT_POINT too (rt_point_shadows), and names no set 1 without.
    let point_off = !defines.iter().any(|d| d == "RT_POINT")
        && std::fs::read_to_string(hlsl).is_ok_and(|t| t.contains("RT_SHADOWS && RT_POINT"));
    if rt && !point_off && !text.contains("ph_rt_req") && !text.contains("ph_rt_gi") {
        return Err("RT_SHADOWS: no ray requests in the program".into());
    }
    if text.contains("_Global") {
        return Err("a global uniform block (set 0) the backend's layout lacks".into());
    }
    metal(&text)?;
    Ok(())
}

/// Compiles MSL source on this Mac's GPU, as the Metal backend does at run time.
#[cfg(target_os = "macos")]
fn metal(src: &str) -> Result<(), String> {
    use objc2_foundation::NSString;
    use objc2_metal::{MTLCreateSystemDefaultDevice, MTLDevice as _};
    let dev = MTLCreateSystemDefaultDevice().ok_or("no Metal device")?;
    dev.newLibraryWithSource_options_error(&NSString::from_str(src), None)
        .map(|_| ())
        .map_err(|e| e.localizedDescription().to_string())
}

#[cfg(not(target_os = "macos"))]
fn metal(_: &str) -> Result<(), String> {
    Ok(())
}

fn main() -> ExitCode {
    let mut defines = Vec::new();
    let mut files = Vec::new();
    let mut glow = false;
    let mut replacements = false;
    let mut maps = false;
    let mut placed = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "-D" {
            defines.extend(args.next());
        } else if a == "--glow" {
            glow = true;
        } else if a == "--placed" {
            placed = true;
        } else if a == "--maps" {
            maps = true;
        } else if a == "--replacements" {
            replacements = true;
        } else {
            files.push(a);
        }
    }
    let tmp = std::env::temp_dir().join(format!("ps-check-{}", std::process::id()));
    if let Err(e) = std::fs::create_dir_all(&tmp) {
        eprintln!("{}: {e}", tmp.display());
        return ExitCode::from(2);
    }
    if replacements {
        // Every replacement as the game builds it with all its effects on.
        for r in aphelion_engine::shaders::REPLACEMENTS {
            let p = tmp.join(format!("{:016x}.hlsl", r.hash));
            if let Err(e) =
                std::fs::write(&p, aphelion_engine::shaders::compiled(r.source, r.effects))
            {
                eprintln!("{}: {e}", p.display());
                return ExitCode::from(2);
            }
            files.push(p.to_string_lossy().into_owned());
        }
        let p = tmp.join("motion.hlsl");
        if let Err(e) = std::fs::write(&p, aphelion_engine::shaders::motion_program()) {
            eprintln!("{}: {e}", p.display());
            return ExitCode::from(2);
        }
        files.push(p.to_string_lossy().into_owned());
    }
    if files.is_empty() {
        eprintln!(
            "usage: ps-check [-D NAME]... [--glow | --placed | --maps | --replacements] [FILE.hlsl...]"
        );
        return ExitCode::from(2);
    }
    let mut bad = 0;
    let mut skipped = 0;
    for f in &files {
        let path = if glow || maps || placed {
            // A dump taken with the rewrite already in (it declares the maps) is left alone.
            let Some(g) = std::fs::read_to_string(f)
                .ok()
                .filter(|t| !t.contains("rsx_mat_"))
                .and_then(|t| {
                    if placed {
                        aphelion_engine::shaders::with_lit(
                            &t,
                            aphelion_engine::shaders::LIT_PLACED
                                | aphelion_engine::shaders::LIT_PLACED_RT,
                        )
                    } else if glow {
                        aphelion_engine::shaders::with_lit(
                            &t,
                            aphelion_engine::shaders::LIT_GLOW
                                | aphelion_engine::shaders::LIT_LIGHTS
                                | aphelion_engine::shaders::LIT_METAL
                                | aphelion_engine::shaders::LIT_DETAIL
                                | aphelion_engine::shaders::LIT_SSS
                                | aphelion_engine::shaders::LIT_EYES
                                | aphelion_engine::shaders::LIT_SHEEN
                                | aphelion_engine::shaders::LIT_WEAR,
                        )
                    } else {
                        aphelion_engine::shaders::with_maps_char(&t, true, true, true)
                    }
                })
            else {
                skipped += 1;
                continue;
            };
            let p = tmp.join("glow.hlsl");
            if let Err(e) = std::fs::write(&p, g) {
                eprintln!("{}: {e}", p.display());
                return ExitCode::from(2);
            }
            p
        } else {
            Path::new(f).to_path_buf()
        };
        match check(&path, &defines, &tmp) {
            Ok(()) => println!("ok   {f}"),
            Err(e) => {
                bad += 1;
                println!("FAIL {f}\n{}", e.trim_end());
            }
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    let tried = files.len() - skipped;
    println!("{} of {tried} compiled ({skipped} left alone)", tried - bad);
    if bad == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
