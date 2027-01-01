//! package-pc: the Windows and Linux (x86_64) release folders and their archives. Like
//! package-macos, a release carries no game build: the player builds the game from their own
//! game data with `aphelion build`, from the kit this packs.
//!
//! ```text
//! Aphelion-<launcher version>-windows/      Aphelion-<launcher version>-linux/
//!   Aphelion Launcher.exe                         aphelion-launcher
//!   aphelion.exe                              aphelion
//!   README.txt, mods/                         README.txt, mods/
//!   kit/
//!     source/   the repository's build inputs and Perihelion's runtime, plus the pinned
//!               sources the build compiles (tools/glslang-src, Vulkan-Headers, zlib) and, on
//!               Windows, SDL3 and sdl2-compat prebuilt (tools/sdl3-win, tools/sdl2-win:
//!               windows/CMakeLists.txt puts their DLLs beside the game)
//!     bin/      the acit-lift tools
//!     lib/      libaphelion_engine.a (crates/engine): Windows for x86_64-pc-windows-gnullvm,
//!               the target zig's MinGW links; Linux with touch-sdl, as game/CMakeLists.txt
//!               builds it; lib/compat/ has it for processors without AVX2
//!     hle/      ppu_hle_nids.cpp, the firmware import table
//! ```
//!
//! `package-pc --root GAMES_ACIT --target windows|linux [--out DIR] [--no-archive]`.
//!
//! Windows cross-builds from macOS or Linux with zig and cargo-zigbuild (the windows/
//! toolchain's wrappers, written by running zig-windows.cmake as a CMake script), after
//! acit-lift's setup (Windows). Linux builds natively on an x86_64 Linux machine (the launcher
//! links the system's libudev), so package it on the oldest distribution it supports: its
//! glibc is the floor. The Linux sources come from `android-build setup` or a checkout's
//! tools/.

use acit_lift::Result;
use acit_lift::package::{
    KIT_TOOLS, checkout_files, copy, copy_tree, hide_home, hle_table, kit_source, launcher_version,
    refuse_game_files, run,
};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pc {
    Windows,
    Linux,
}

impl Pc {
    const fn name(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
        }
    }

    const fn exe(self) -> &'static str {
        match self {
            Self::Windows => ".exe",
            Self::Linux => "",
        }
    }

    /// The Rust target the tools, the aphelion command and the launcher build for; `None`
    /// builds natively.
    const fn triple(self) -> Option<&'static str> {
        match self {
            Self::Windows => Some("x86_64-pc-windows-gnu"),
            Self::Linux => None,
        }
    }
}

/// cargo, started in the repository root: cargo reads .cargo/config.toml from the working
/// directory, not the manifest's, and its git-fetch-with-cli is what lets a fresh machine
/// fetch Perihelion (game/CMakeLists.txt runs the engine's cargo there for the same reason).
fn cargo_cmd(repo: &Path) -> Command {
    let mut c = Command::new("cargo");
    c.current_dir(repo);
    c
}

/// `cargo build --release` for `pc`: cargo-zigbuild for Windows, plain cargo on Linux.
/// Returns the folder the binaries land in.
fn cargo(
    pc: Pc,
    repo: &Path,
    manifest: &Path,
    target_dir: &Path,
    args: &[&str],
) -> Result<PathBuf> {
    let mut c = cargo_cmd(repo);
    match pc.triple() {
        Some(t) => c.args(["zigbuild", "--target", t]),
        None => c.arg("build"),
    };
    run(c
        .args(["--release", "--locked", "--quiet", "--manifest-path"])
        .arg(manifest)
        .arg("--target-dir")
        .arg(target_dir)
        .args(args))?;
    Ok(pc.triple().map_or_else(
        || target_dir.join("release"),
        |t| target_dir.join(t).join("release"),
    ))
}

/// `RUSTFLAGS` for an engine with these cargo arguments, as game/CMakeLists.txt sets them: the flags
/// there are (a release's hide its paths) and the x86-64 level the engine's start-up check asks for.
fn engine_flags(args: &[&str]) -> String {
    let older = args.iter().any(|a| a.split(',').any(|f| f == "cpu-compat"));
    let level = if older { "x86-64-v2" } else { "x86-64-v3" };
    let flags = env::var("RUSTFLAGS").unwrap_or_default();
    format!("{flags} -Ctarget-cpu={level}").trim().to_string()
}

/// The engine for Linux. Its target is named so the flags don't go to build scripts.
fn linux_engine(repo: &Path, target_dir: &Path, features: &[&str]) -> Result<PathBuf> {
    const T: &str = "x86_64-unknown-linux-gnu";
    run(cargo_cmd(repo)
        .args([
            "build",
            "--release",
            "--locked",
            "--quiet",
            "--manifest-path",
        ])
        .arg(repo.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(target_dir)
        .args(["-p", "aphelion-engine", "--lib", "--target", T])
        .args(features)
        .env("RUSTFLAGS", engine_flags(features)))?;
    Ok(target_dir.join(T).join("release/libaphelion_engine.a"))
}

/// The engine for Windows: Rust's x86_64-pc-windows-gnullvm, with zig's clang for the crates
/// with C inside and the windows/ toolchain's linker shim, as game/CMakeLists.txt sets them.
fn windows_engine(
    root: &Path,
    repo: &Path,
    target_dir: &Path,
    scratch: &Path,
    features: &[&str],
) -> Result<PathBuf> {
    const T: &str = "x86_64-pc-windows-gnullvm";
    // zig-windows.cmake as a script writes its wrappers into the current directory.
    fs::create_dir_all(scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
    run(Command::new("cmake")
        .arg("-P")
        .arg(root.join("windows/toolchain/zig-windows.cmake"))
        .current_dir(scratch))?;
    let w = |n: &str| scratch.join(n).display().to_string();
    let env_t = T.replace('-', "_");
    run(cargo_cmd(repo)
        .args([
            "build",
            "--release",
            "--locked",
            "--quiet",
            "--manifest-path",
        ])
        .arg(repo.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(target_dir)
        .args(["-p", "aphelion-engine", "--lib", "--target", T])
        .args(features)
        .env(format!("CC_{env_t}"), w("zig-cc"))
        .env(format!("CXX_{env_t}"), w("zig-c++"))
        .env(format!("AR_{env_t}"), w("zig-ar"))
        .env("RUSTFLAGS", engine_flags(features))
        .env("CRATE_CC_NO_DEFAULTS", "1")
        .env(format!("CFLAGS_{env_t}"), "-O2")
        .env(format!("CXXFLAGS_{env_t}"), "-O2")
        .env(
            format!("CARGO_TARGET_{}_LINKER", env_t.to_uppercase()),
            w("zig-link"),
        ))?;
    Ok(target_dir.join(T).join("release/libaphelion_engine.a"))
}

/// The pinned sources the game's CMake compiles, from games/acit/tools.
fn kit_tools_sources(pc: Pc, root: &Path, kit: &Path) -> Result<()> {
    let tools = root.join("tools");
    let dest = kit.join("source/games/acit/tools");
    let setup = match pc {
        Pc::Windows => "run acit-lift's setup",
        Pc::Linux => "android-build setup",
    };
    for t in ["glslang-src", "Vulkan-Headers", "zlib"] {
        let dir = tools.join(t);
        if !dir.join(".git").exists() {
            return Err(format!("{} is missing ({setup})", dir.display()));
        }
        let n = checkout_files(&dir, "", &dest.join(t))?;
        println!("kit/source/games/acit/tools/{t}: {n} files");
        // glslang's own test shaders are most of it, and the build turns its tests off.
        if t == "glslang-src" {
            let tests = dest.join(t).join("Test");
            fs::remove_dir_all(&tests).map_err(|e| format!("{}: {e}", tests.display()))?;
        }
    }
    if pc == Pc::Windows {
        for (t, need) in [
            ("sdl2-win", "lib/x64/SDL2.dll"),
            ("sdl3-win", "bin/SDL3.dll"),
        ] {
            let dir = tools.join(t);
            if !dir.join(need).is_file() {
                return Err(format!("{} is missing ({setup})", dir.join(need).display()));
            }
            copy_tree(&dir, &dest.join(t))?;
            // Nothing in the kit reads it, and SDL's names the folder it was built for, which is
            // the packager's home.
            let pc = dest.join(t).join("lib/pkgconfig");
            if pc.exists() {
                fs::remove_dir_all(&pc).map_err(|e| format!("{}: {e}", pc.display()))?;
            }
        }
    }
    Ok(())
}

/// The players' launcher, built by bundle-launcher.
fn launcher(pc: Pc, root: &Path, repo: &Path, rel: &Path) -> Result<()> {
    run(cargo_cmd(repo)
        .args(["run", "--release", "--locked", "--quiet", "--manifest-path"])
        .arg(repo.join("Cargo.toml"))
        .args([
            "-p",
            "aphelion-launcher-gui",
            "--bin",
            "bundle-launcher",
            "--",
        ])
        .arg(pc.name()))?;
    let name = match pc {
        Pc::Windows => "Aphelion Launcher.exe",
        Pc::Linux => "aphelion-launcher",
    };
    copy(&root.join("launcher/build").join(name), &rel.join(name))
}

fn archive(pc: Pc, out: &Path, name: &str) -> Result<PathBuf> {
    let (file, mut c) = match pc {
        Pc::Windows => {
            let file = out.join(format!("{name}.zip"));
            let mut c = Command::new("zip");
            c.args(["-q", "-r", "-y", "-X"]).arg(&file).arg(name);
            (file, c)
        }
        Pc::Linux => {
            // tar keeps the programs' execute bits.
            let file = out.join(format!("{name}.tar.gz"));
            let mut c = Command::new("tar");
            c.arg("-czf").arg(&file).arg(name);
            (file, c)
        }
    };
    let _ = fs::remove_file(&file);
    run(c.current_dir(out))?;
    Ok(file)
}

/// The Android parts of the Mac release's kit in `from`: the engine and the launcher's two
/// libraries for arm64 phones, and the sources they compile with. The same on every computer.
fn android_kit(from: &Path, kit: &Path) -> Result<()> {
    let tools = "source/games/acit/tools";
    for d in fs::read_dir(from.join(tools))
        .map_err(|e| format!("{}: {e}", from.join(tools).display()))?
        .flatten()
    {
        let to = kit.join(tools).join(d.file_name());
        // The computer's own build has some of them already.
        if d.path().is_dir() && !to.exists() {
            copy_tree(&d.path(), &to)?;
        }
    }
    for lib in [
        "libaphelion_engine.a",
        "libaphelion_files.so",
        "libaphelion_update.so",
    ] {
        copy(
            &from.join("android").join(lib),
            &kit.join("android").join(lib),
        )?;
    }
    if !kit.join(tools).join("SDL3-src/CMakeLists.txt").is_file() {
        return Err(format!("{} has no Android sources", from.display()));
    }
    Ok(())
}

fn package(
    root: &Path,
    out: &Path,
    pc: Pc,
    archive_it: bool,
    android: Option<&Path>,
) -> Result<PathBuf> {
    let repo = root.join("../..");
    if pc == Pc::Linux && !(cfg!(target_os = "linux") && cfg!(target_arch = "x86_64")) {
        return Err(
            "the Linux release builds on an x86_64 Linux machine (an OrbStack or other VM \
             works): its launcher links the system's libudev"
                .into(),
        );
    }
    let perihelion = acit_lift::package::perihelion(
        root,
        match pc {
            Pc::Windows => "run acit-lift's setup",
            Pc::Linux => "android-build setup",
        },
    )?;
    let name = format!("Aphelion-{}-{}", launcher_version(&repo)?, pc.name());
    let rel = out.join(&name);
    if rel.exists() {
        fs::remove_dir_all(&rel).map_err(|e| format!("{}: {e}", rel.display()))?;
    }
    fs::create_dir_all(&rel).map_err(|e| e.to_string())?;
    launcher(pc, root, &repo, &rel)?;
    copy(&root.join("launcher/README.txt"), &rel.join("README.txt"))?;
    copy_tree(&root.join("launcher/mods"), &rel.join("mods"))?;

    // Each target gets its own target folder, so a cross build never reuses host objects.
    let target_dir = env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| repo.join("target"), PathBuf::from)
        .join(format!("package-{}", pc.name()));
    let exe = |n: &str| format!("{n}{}", pc.exe());

    // The aphelion command.
    let bin = cargo(
        pc,
        &repo,
        &repo.join("Cargo.toml"),
        &target_dir,
        &["-p", "aphelion-launcher"],
    )?;
    copy(&bin.join(exe("aphelion")), &rel.join(exe("aphelion")))?;

    // The kit.
    let kit = rel.join("kit");
    kit_source(&repo, &perihelion, &kit)?;
    kit_tools_sources(pc, root, &kit)?;
    let lift = root.join("rust/acit-lift");
    let bin = cargo(
        pc,
        &repo,
        &lift.join("Cargo.toml"),
        &lift.join("target"),
        &[],
    )?;
    for t in KIT_TOOLS {
        copy(&bin.join(exe(t)), &kit.join("bin").join(exe(t)))?;
    }
    // The engine checks the processor before the game starts, so the build for older ones needs
    // an engine of its own (`aphelion build` picks by the computer's processor).
    // Each has a second one, without A Crack in Time's own part, for every other game.
    for (to, windows, linux, acit) in [
        (
            "lib",
            "game-entry,avx2,glslang",
            "touch-sdl,game-entry,avx2,glslang",
            true,
        ),
        (
            "lib/games",
            "game-entry,avx2,glslang",
            "touch-sdl,game-entry,avx2,glslang",
            false,
        ),
        (
            "lib/compat",
            "game-entry,cpu-compat,glslang",
            "touch-sdl,game-entry,cpu-compat,glslang",
            true,
        ),
        (
            "lib/compat/games",
            "game-entry,cpu-compat,glslang",
            "touch-sdl,game-entry,cpu-compat,glslang",
            false,
        ),
    ] {
        let mut args = vec![
            "--features",
            if pc == Pc::Windows { windows } else { linux },
        ];
        if !acit {
            args.push("--no-default-features");
        }
        let engine = match pc {
            Pc::Windows => windows_engine(
                root,
                &repo,
                &target_dir,
                &target_dir.join("zig-wrappers"),
                &args,
            )?,
            Pc::Linux => linux_engine(&repo, &target_dir, &args)?,
        };
        copy(&engine, &kit.join(to).join("libaphelion_engine.a"))?;
    }
    hle_table(&perihelion, &kit)?;
    if let Some(from) = android {
        android_kit(from, &kit)?;
    }

    hide_home(&rel)?;
    refuse_game_files(&rel)?;
    if archive_it {
        println!("{}", archive(pc, out, &name)?.display());
    }
    Ok(rel)
}

const USAGE: &str = "usage: package-pc --root GAMES_ACIT --target windows|linux [--out DIR] [--no-archive] \
     [--android-kit MAC_RELEASE_KIT]";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut root = None;
    let mut out = None;
    let mut pc = None;
    let mut archive_it = true;
    let mut android = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--root" => root = it.next().map(PathBuf::from),
            "--out" => out = it.next().map(PathBuf::from),
            "--no-archive" => archive_it = false,
            "--android-kit" => android = it.next().map(PathBuf::from),
            "--target" => {
                pc = match it.next().map(String::as_str) {
                    Some("windows") => Some(Pc::Windows),
                    Some("linux") => Some(Pc::Linux),
                    _ => None,
                };
            }
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let (Some(root), Some(pc)) = (root.and_then(|r| r.canonicalize().ok()), pc) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let out = out.unwrap_or_else(|| root.join("out").join(pc.name()));
    // Absolute: cargo runs from the repository root and the archive from inside `out`, so a
    // relative --out would resolve somewhere else.
    // Not `canonicalize`: on Windows that gives a `\\?\` path, which tar and cargo's tools
    // don't take.
    let out = match fs::create_dir_all(&out).and_then(|()| std::path::absolute(&out)) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("package-pc: {}: {e}", out.display());
            return ExitCode::FAILURE;
        }
    };
    match package(&root, &out, pc, archive_it, android.as_deref()) {
        Ok(rel) => {
            println!("{}", rel.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("package-pc: {e}");
            ExitCode::FAILURE
        }
    }
}
