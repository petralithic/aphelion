//! package-macos: the macOS (Apple Silicon) release folder and its zip. Ported from
//! mac/package_macos.sh. A release carries no game build: the player builds the game from
//! their own game data with `aphelion build`, from the kit this packs.
//!
//! ```text
//! Aphelion-<launcher version>-macos/
//!   Aphelion.app   the launcher (crates/launcher-gui bundle-launcher)
//!   README.txt          launcher/README.txt
//!   mods/               the built-in mods (launcher/mods)
//!   aphelion            the aphelion command (crates/launcher): build, play, setup...
//!   kit/                what `aphelion build` compiles from (crates/launcher/src/build/kit.rs):
//!     source/           the repository's build inputs (games/acit with Perihelion's runtime,
//!                       the engine's C headers), no game files
//!     bin/              the acit-lift tools aphelion build runs
//!     lib/              libaphelion_engine.a (crates/engine), so players need no Rust, and
//!                       lib/aarch64-apple-ios{,-sim}/ for `aphelion build --ios`
//!     sdk/              headers, CMake packages (and the tools they name), libraries the game links: SDL2
//!                       (sdl2-compat) and SDL3, the Vulkan loader and headers, MoltenVK,
//!                       glslang, SPIRV-Tools; every library named @rpath/<file>
//!     hle/              ppu_hle_nids.cpp, the firmware import table
//!     android/          with --android-ndk: libaphelion_engine.a and libaphelion_files.so for
//!                       Android (arm64), for `aphelion build --android`, whose pinned sources
//!                       (SDL3, sdl2-compat, glslang, Vulkan-Headers, zlib, the Android
//!                       runtime) go under source/games/acit/tools
//! ```
//!
//! `package-macos --root GAMES_ACIT [--out DIR] [--no-zip] [--android-ndk NDK] [--reset-tools]`. MACOS_LIB_PREFIX: take the SDK
//! from that prefix (`setup macos-libs`, built for MACOS_MIN) instead of Homebrew.
//! MACOS_MIN (default 14.0): the oldest macOS the release runs on. Everything is signed ad
//! hoc (codesign -s -). --reset-tools: move Android's pinned sources to this tree's pins, throwing
//! away changes there (a release's own folder).

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use acit_lift::Result;
use acit_lift::package::{
    KIT_TOOLS, RUNTIME_DOCS, checkout_files, copy, hide_home, hle_table, kit_source,
    launcher_version, output, refuse_game_files, run,
};

/// `ditto`: copies a tree (merging into `to`), without resource forks or extended attributes.
fn ditto(from: &Path, to: &Path) -> Result<()> {
    run(Command::new("ditto")
        .args(["--norsrc", "--noextattr"])
        .arg(from)
        .arg(to))
}

fn otool_deps(file: &Path) -> Result<Vec<String>> {
    Ok(output(Command::new("otool").arg("-L").arg(file))?
        .lines()
        .skip(1)
        .filter_map(|l| l.trim().split(" (compatibility").next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect())
}

fn rpaths(file: &Path) -> Result<Vec<String>> {
    let text = output(Command::new("otool").arg("-l").arg(file))?;
    let mut out = Vec::new();
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        if l.trim() == "cmd LC_RPATH" {
            let _ = lines.next();
            if let Some(p) = lines.next() {
                let p = p.trim().trim_start_matches("path ");
                out.push(p.split(" (offset").next().unwrap_or(p).to_string());
            }
        }
    }
    Ok(out)
}

/// The SDK: `prefix`'s headers, CMake packages and libraries of what the game links, each
/// library renamed `@rpath/<file>` and loading the others the same way, with `@loader_path`
/// as its only rpath, so the game links them wherever the kit is unpacked.
fn sdk(prefix: &Path, homebrew: bool, dest: &Path) -> Result<()> {
    // Homebrew keeps each formula in its own prefix; a MACOS_LIB_PREFIX is one prefix.
    let roots: Vec<PathBuf> = if homebrew {
        [
            "sdl2-compat",
            "sdl3",
            "vulkan-headers",
            "vulkan-loader",
            "molten-vk",
            "glslang",
            "spirv-tools",
            "spirv-headers",
        ]
        .iter()
        .map(|f| prefix.join("opt").join(f))
        .collect()
    } else {
        vec![prefix.to_path_buf()]
    };
    for r in &roots {
        if !r.is_dir() {
            return Err(format!("{} is missing (brew install it)", r.display()));
        }
        // bin/: glslang's and SPIRV-Tools' CMake packages check their tools exist. Only theirs:
        // the others' bin/ holds build-machine scripts (sdl2-config) the kit has no use for.
        let tools = homebrew
            && r.file_name()
                .is_some_and(|f| f == "glslang" || f == "spirv-tools");
        for sub in ["bin", "include", "lib", "share/vulkan", "etc/vulkan"] {
            if sub == "bin" && homebrew && !tools {
                continue;
            }
            let from = r.join(sub);
            if from.is_dir() {
                ditto(&from, &dest.join(sub))?;
            }
        }
    }
    // MoltenVK's ICD file may sit under the formula's share/ or etc/: aphelion build reads
    // etc/vulkan/icd.d.
    let icd = dest.join("etc/vulkan/icd.d/MoltenVK_icd.json");
    if !icd.is_file() {
        let from = dest.join("share/vulkan/icd.d/MoltenVK_icd.json");
        copy(&from, &icd)?;
    }
    let lib = dest.join("lib");
    let mut dylibs = Vec::new();
    for e in fs::read_dir(&lib).map_err(|e| format!("{}: {e}", lib.display()))? {
        let p = e.map_err(|e| e.to_string())?.path();
        if p.extension().is_some_and(|x| x == "dylib")
            && !fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink())
        {
            dylibs.push(p);
        }
    }
    dylibs.sort();
    let names: BTreeSet<String> = fs::read_dir(&lib)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    for d in &dylibs {
        let mut perm = fs::metadata(d).map_err(|e| e.to_string())?.permissions();
        #[allow(
            clippy::permissions_set_readonly_false,
            reason = "install_name_tool rewrites it"
        )]
        perm.set_readonly(false);
        fs::set_permissions(d, perm).map_err(|e| e.to_string())?;
        let name = d
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        run(Command::new("install_name_tool")
            .args(["-id", &format!("@rpath/{name}")])
            .arg(d))?;
        for dep in otool_deps(d)? {
            let base = dep.rsplit('/').next().unwrap_or(&dep).to_string();
            if dep.starts_with("/usr/lib/") || dep.starts_with("/System/") || base == name {
                continue;
            }
            if !names.contains(&base) {
                return Err(format!(
                    "{} loads {dep}, which isn't in the SDK",
                    d.display()
                ));
            }
            if dep != format!("@rpath/{base}") {
                run(Command::new("install_name_tool")
                    .args(["-change", &dep, &format!("@rpath/{base}")])
                    .arg(d))?;
            }
        }
        for r in rpaths(d)? {
            run(Command::new("install_name_tool")
                .args(["-delete_rpath", &r])
                .arg(d))?;
        }
        run(Command::new("install_name_tool")
            .args(["-add_rpath", "@loader_path"])
            .arg(d))?;
        run(Command::new("codesign").args(["--force", "-s", "-"]).arg(d))?;
    }
    relink_tools(&dest.join("bin"), &names)
}

/// Whether `p` is a Mach-O file (thin or universal), not a script or a symlink.
fn is_macho(p: &Path) -> bool {
    use std::io::Read;
    if fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
        return false;
    }
    let mut magic = [0u8; 4];
    fs::File::open(p)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok()
        && matches!(
            magic,
            [0xcf, 0xfa, 0xed, 0xfe] | [0xfe, 0xed, 0xfa, 0xcf] | [0xca, 0xfe, 0xba, 0xbe]
        )
}

/// The kit's bin/ tools (glslang, SPIRV-Tools) come from Homebrew linked to its prefix: point
/// them at the kit's lib/ instead, so they run on a Mac without Homebrew.
fn relink_tools(bin: &Path, names: &BTreeSet<String>) -> Result<()> {
    let Ok(dir) = fs::read_dir(bin) else {
        return Ok(());
    };
    let mut tools: Vec<PathBuf> = dir
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_macho(p))
        .collect();
    tools.sort();
    for t in &tools {
        let mut perm = fs::metadata(t).map_err(|e| e.to_string())?.permissions();
        #[allow(
            clippy::permissions_set_readonly_false,
            reason = "install_name_tool rewrites it"
        )]
        perm.set_readonly(false);
        fs::set_permissions(t, perm).map_err(|e| e.to_string())?;
        for dep in otool_deps(t)? {
            let base = dep.rsplit('/').next().unwrap_or(&dep).to_string();
            if dep.starts_with("/usr/lib/") || dep.starts_with("/System/") {
                continue;
            }
            if !names.contains(&base) {
                return Err(format!(
                    "{} loads {dep}, which isn't in the SDK",
                    t.display()
                ));
            }
            if dep != format!("@rpath/{base}") {
                run(Command::new("install_name_tool")
                    .args(["-change", &dep, &format!("@rpath/{base}")])
                    .arg(t))?;
            }
        }
        for r in rpaths(t)? {
            run(Command::new("install_name_tool")
                .args(["-delete_rpath", &r])
                .arg(t))?;
        }
        run(Command::new("install_name_tool")
            .args(["-add_rpath", "@executable_path/../lib"])
            .arg(t))?;
        run(Command::new("codesign").args(["--force", "-s", "-"]).arg(t))?;
    }
    Ok(())
}

fn cargo_release(manifest: &Path, args: &[&str], min: &str) -> Result<()> {
    run(Command::new("cargo")
        .args([
            "build",
            "--release",
            "--locked",
            "--quiet",
            "--manifest-path",
        ])
        .arg(manifest)
        .args(args)
        .env("MACOSX_DEPLOYMENT_TARGET", min))
}

/// The engine for each of `targets` at once, as games/acit/ios and the Android build make it. It is
/// one big crate compiled on one core, so one cargo for all of them takes the time of one.
fn phone_engines(repo: &Path, targets: &[&str], ndk: Option<&Path>) -> Result<()> {
    let mut c = Command::new("cargo");
    c.args([
        "build",
        "--release",
        "--locked",
        "--quiet",
        "--manifest-path",
    ])
    .arg(repo.join("Cargo.toml"))
    .args(["-p", "aphelion-engine", "--lib", "--features", FEATURES])
    .env("IPHONEOS_DEPLOYMENT_TARGET", "17.0");
    for t in targets {
        c.args(["--target", t]);
    }
    if let Some(ndk) = ndk {
        ndk_tools(&mut c, ndk)?;
    }
    run(&mut c)
}

/// The engine's features in every kit.
const FEATURES: &str = "touch-sdl,game-entry,glslang";

/// Cargo told to build Android's parts with the NDK's clang.
fn ndk_tools(c: &mut Command, ndk: &Path) -> Result<()> {
    let llvm = ndk.join("toolchains/llvm/prebuilt/darwin-x86_64/bin");
    let clang = llvm.join("aarch64-linux-android29-clang");
    if !clang.is_file() {
        return Err(format!(
            "{} is not an NDK (no {})",
            ndk.display(),
            clang.display()
        ));
    }
    c.env("CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER", &clang)
        .env("CC_aarch64_linux_android", &clang)
        .env(
            "CXX_aarch64_linux_android",
            llvm.join("aarch64-linux-android29-clang++"),
        )
        .env("AR_aarch64_linux_android", llvm.join("llvm-ar"))
        .env(
            "CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS",
            "-C link-arg=-Wl,-z,max-page-size=16384",
        );
    Ok(())
}

/// The Android parts of the kit: the pinned sources (android-build setup puts them in
/// tools/), and libaphelion_files.so and libaphelion_update.so built for arm64 beside the engine
/// [`phone_engines`] made.
fn android_kit(
    root: &Path,
    repo: &Path,
    kit: &Path,
    ndk: &Path,
    android_build: &Path,
    reset: bool,
) -> Result<()> {
    run(Command::new(android_build)
        .arg("setup")
        .arg("--root")
        .arg(root)
        .args(reset.then_some("--reset")))?;
    let tools = kit.join("source/games/acit/tools");
    let mut n = 0;
    for (d, sub) in [
        ("SDL3-src", ""),
        ("sdl2-compat-src", ""),
        ("glslang-src", ""),
        ("Vulkan-Headers", ""),
        ("zlib", ""),
        ("perihelion-android", "ps3recomp"),
    ] {
        n += checkout_files(&root.join("tools").join(d), sub, &tools.join(d))?;
    }
    let docs = tools.join("perihelion-android").join(RUNTIME_DOCS);
    fs::remove_dir_all(&docs).map_err(|e| format!("{}: {e}", docs.display()))?;
    println!("kit/source/games/acit/tools: {n} Android source files");
    for (pkg, extra) in [
        (
            "aphelion-game-files",
            ["--lib", "--features", "android-jni"],
        ),
        (
            "aphelion-get-update",
            ["--lib", "--features", "android-jni"],
        ),
    ] {
        let mut c = Command::new("cargo");
        c.args([
            "build",
            "--release",
            "--locked",
            "--quiet",
            "--manifest-path",
        ])
        .arg(repo.join("Cargo.toml"))
        .args(["-p", pkg])
        .args(extra)
        .args(["--target", "aarch64-linux-android"]);
        ndk_tools(&mut c, ndk)?;
        run(&mut c)?;
    }
    let target = env::var_os("CARGO_TARGET_DIR").map_or_else(|| repo.join("target"), PathBuf::from);
    for f in [
        "libaphelion_engine.a",
        "libaphelion_files.so",
        "libaphelion_update.so",
    ] {
        copy(
            &target.join("aarch64-linux-android/release").join(f),
            &kit.join("android").join(f),
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_lines, reason = "the release, step by step")]
fn package(
    root: &Path,
    out: &Path,
    zip: bool,
    android_ndk: Option<&Path>,
    reset_tools: bool,
) -> Result<PathBuf> {
    let repo = root.join("../..");
    let min = env::var("MACOS_MIN").unwrap_or_else(|_| "14.0".into());
    let brew = env::var_os("HOMEBREW_PREFIX")
        .map_or_else(|| PathBuf::from("/opt/homebrew"), PathBuf::from);
    let lib_prefix = env::var_os("MACOS_LIB_PREFIX").map(PathBuf::from);
    let perihelion = acit_lift::package::perihelion(root, "run acit-lift's setup")?;

    run(Command::new("cargo")
        .args(["run", "--release", "--locked", "--quiet", "--manifest-path"])
        .arg(repo.join("Cargo.toml"))
        .args([
            "-p",
            "aphelion-launcher-gui",
            "--bin",
            "bundle-launcher",
            "--",
            "macos",
        ])
        .env("MACOSX_DEPLOYMENT_TARGET", &min))?;
    let version = launcher_version(&repo)?;
    let name = format!("Aphelion-{version}-macos");
    let rel = out.join(&name);
    if rel.exists() {
        fs::remove_dir_all(&rel).map_err(|e| format!("{}: {e}", rel.display()))?;
    }
    fs::create_dir_all(&rel).map_err(|e| e.to_string())?;
    ditto(
        &root.join("launcher/build/Aphelion.app"),
        &rel.join("Aphelion.app"),
    )?;
    copy(&root.join("launcher/README.txt"), &rel.join("README.txt"))?;
    ditto(&root.join("launcher/mods"), &rel.join("mods"))?;

    // The aphelion command.
    cargo_release(&repo.join("Cargo.toml"), &["-p", "aphelion-launcher"], &min)?;
    let target = env::var_os("CARGO_TARGET_DIR").map_or_else(|| repo.join("target"), PathBuf::from);
    copy(&target.join("release/aphelion"), &rel.join("aphelion"))?;

    // The kit.
    let kit = rel.join("kit");
    kit_source(&repo, &perihelion, &kit)?;
    let lift = root.join("rust/acit-lift");
    let lift_target = lift.join("target");
    run(Command::new("cargo")
        .args(["build", "--release", "--quiet", "--manifest-path"])
        .arg(lift.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&lift_target)
        .env("MACOSX_DEPLOYMENT_TARGET", &min))?;
    for t in KIT_TOOLS {
        copy(
            &lift_target.join("release").join(t),
            &kit.join("bin").join(t),
        )?;
    }
    let mut phones = vec!["aarch64-apple-ios", "aarch64-apple-ios-sim"];
    if android_ndk.is_some() {
        phones.push("aarch64-linux-android");
    }
    phone_engines(&repo, &phones, android_ndk)?;
    if let Some(ndk) = android_ndk {
        android_kit(
            root,
            &repo,
            &kit,
            ndk,
            &lift_target.join("release/android-build"),
            reset_tools,
        )?;
    }
    // The engine as game/CMakeLists.txt builds it for a native macOS build, and the one for every
    // game but A Crack in Time, side by side: each in a target folder of its own, as cargo locks it.
    let manifest = repo.join("Cargo.toml");
    let engine = ["-p", "aphelion-engine", "--lib", "--features", FEATURES];
    let games = target.join("games");
    let games_dir = games.to_string_lossy();
    let mut games_args = engine.to_vec();
    games_args.extend(["--no-default-features", "--target-dir", &games_dir]);
    std::thread::scope(|s| {
        let other = s.spawn(|| cargo_release(&manifest, &games_args, &min));
        let mine = cargo_release(&manifest, &engine, &min);
        mine.and(other.join().map_err(|_| "the build's thread stopped")?)
    })?;
    copy(
        &target.join("release/libaphelion_engine.a"),
        &kit.join("lib/libaphelion_engine.a"),
    )?;
    copy(
        &games.join("release/libaphelion_engine.a"),
        &kit.join("lib/games/libaphelion_engine.a"),
    )?;
    // The engine for `aphelion build --ios` and `--ios-simulator` (Kit::engine_lib_for): one per
    // Rust target, as games/acit/ios builds it.
    for triple in ["aarch64-apple-ios", "aarch64-apple-ios-sim"] {
        copy(
            &target.join(triple).join("release/libaphelion_engine.a"),
            &kit.join("lib").join(triple).join("libaphelion_engine.a"),
        )?;
    }
    hle_table(&perihelion, &kit)?;
    match &lib_prefix {
        Some(p) => sdk(p, false, &kit.join("sdk"))?,
        None => sdk(&brew, true, &kit.join("sdk"))?,
    }

    // The SDK's programs and libraries are signed already.
    let sdk = kit.join("sdk");
    let mut signed: Vec<PathBuf> = hide_home(&rel)?
        .into_iter()
        .filter(|f| f.starts_with(&sdk))
        .filter(|f| f.starts_with(sdk.join("bin")) || f.extension().is_some_and(|e| e == "dylib"))
        .collect();
    signed.push(rel.join("aphelion"));
    for t in fs::read_dir(kit.join("bin"))
        .map_err(|e| e.to_string())?
        .flatten()
    {
        signed.push(t.path());
    }
    let frameworks = rel.join("Aphelion.app/Contents/Frameworks");
    if let Ok(rd) = fs::read_dir(&frameworks) {
        signed.extend(rd.flatten().map(|e| e.path()));
    }
    signed.push(rel.join("Aphelion.app"));
    for f in &signed {
        run(Command::new("codesign").args(["--force", "-s", "-"]).arg(f))?;
    }
    run(Command::new("codesign")
        .args(["--verify", "--strict"])
        .arg(rel.join("Aphelion.app")))?;

    refuse_game_files(&rel)?;

    if zip {
        let archive = out.join(format!("{name}.zip"));
        let _ = fs::remove_file(&archive);
        run(Command::new("ditto")
            .args([
                "-c",
                "-k",
                "--norsrc",
                "--noextattr",
                "--noqtn",
                "--keepParent",
            ])
            .arg(&rel)
            .arg(&archive))?;
        println!("{}", archive.display());
    }
    Ok(rel)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut root = None;
    let mut out = None;
    let mut zip = true;
    let mut android_ndk = None;
    let mut reset_tools = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--root" => root = it.next().map(PathBuf::from),
            "--out" => out = it.next().map(PathBuf::from),
            "--no-zip" => zip = false,
            "--reset-tools" => reset_tools = true,
            "--android-ndk" => android_ndk = it.next().map(PathBuf::from),
            _ => {
                eprintln!(
                    "usage: package-macos --root GAMES_ACIT [--out DIR] [--no-zip] [--android-ndk NDK] [--reset-tools]"
                );
                return ExitCode::from(2);
            }
        }
    }
    let Some(root) = root.and_then(|r| r.canonicalize().ok()) else {
        eprintln!(
            "usage: package-macos --root GAMES_ACIT [--out DIR] [--no-zip] [--android-ndk NDK] [--reset-tools]"
        );
        return ExitCode::from(2);
    };
    let out = out.unwrap_or_else(|| root.join("out/macos"));
    match package(&root, &out, zip, android_ndk.as_deref(), reset_tools) {
        Ok(rel) => {
            println!("{}", rel.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("package-macos: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs Homebrew's SDL, Vulkan, glslang and SPIRV-Tools: `cargo test -- --ignored`.
    #[test]
    #[ignore = "copies Homebrew's SDK kegs"]
    fn kit_tools_load_only_the_kit_s_libraries() {
        let dest = std::env::temp_dir().join(format!("aph-sdk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dest);
        sdk(Path::new("/opt/homebrew"), true, &dest).unwrap();
        let bin = dest.join("bin");
        assert!(!bin.join("sdl2-config").exists());
        let tools: Vec<PathBuf> = fs::read_dir(&bin)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| is_macho(p))
            .collect();
        assert!(tools.iter().any(|t| t.ends_with("spirv-opt")));
        for t in &tools {
            for dep in otool_deps(t).unwrap() {
                assert!(
                    dep.starts_with("@rpath/")
                        || dep.starts_with("/usr/lib/")
                        || dep.starts_with("/System/"),
                    "{}: {dep}",
                    t.display()
                );
            }
            assert!(
                Command::new(t)
                    .arg("--version")
                    .output()
                    .is_ok_and(|o| o.status.success()),
                "{} doesn't run",
                t.display()
            );
        }
        fs::remove_dir_all(&dest).unwrap();
    }
}
