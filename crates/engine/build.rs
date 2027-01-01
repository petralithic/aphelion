//! Compiles the x86-64 game's start-up processor check (`src/cpu_check.rs`) by itself, for any x86-64, into the
//! engine's library. The rest is built for the processors the check asks for, and a function of a crate can't be
//! built for fewer: the check would itself run into an instruction that the processor doesn't have.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(aph_start)");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/cpu_check.rs");
    println!("cargo::rerun-if-changed=start/cpu_check.rs");
    let var = |name: &str| env::var(name).unwrap_or_default();
    let has = |feature: &str| env::var_os(feature).is_some();
    let os = var("CARGO_CFG_TARGET_OS");
    if !has("CARGO_FEATURE_GAME_ENTRY")
        || var("CARGO_CFG_TARGET_ARCH") != "x86_64"
        || !matches!(os.as_str(), "windows" | "linux")
    {
        return;
    }
    let object = PathBuf::from(var("OUT_DIR")).join("aph_cpu_check.o");
    // Not Cargo, which would give it the engine's flags.
    let mut rustc = Command::new(var("RUSTC"));
    rustc
        .args([
            "--edition=2024",
            "--crate-type=lib",
            "--crate-name=aph_cpu_check",
        ])
        .args([
            "-Copt-level=2",
            "-Cpanic=abort",
            "-Ccodegen-units=1",
            "-Ctarget-cpu=x86-64",
        ])
        .args(["--cfg=aph_start", "-Aunexpected_cfgs"])
        .arg(format!("--target={}", var("TARGET")))
        .arg(format!(
            "--remap-path-prefix={}=.",
            var("CARGO_MANIFEST_DIR")
        ))
        .arg(format!("--emit=obj={}", object.display()))
        .arg("start/cpu_check.rs");
    if has("CARGO_FEATURE_CPU_COMPAT") {
        rustc.arg("--cfg=feature=\"cpu-compat\"");
    }
    let done = rustc.status();
    assert!(
        done.as_ref().is_ok_and(std::process::ExitStatus::success),
        "the start-up processor check doesn't compile: {done:?}"
    );
    cc::Build::new().object(&object).compile("aph_cpu_check");
}
