//! pipeline: lift A Crack in Time's executable, or another game's, to C and build the game from it.
//!
//! `pipeline [--root DIR] [ELF]` (default input/EBOOT.ELF, your own decrypted dump). Stages:
//!   1. ppu_loader        -> the function table, imports and image (out/ or out/<profile>/)
//!   2. Ghidra (optional) -> names, only if analysis/ghidra/functions.json exists
//!   3. PPU lift          -> the lifted PPU code (Perihelion's lifter), patched by patch-lift
//!   4. SPU extract+lift  -> the SPU images and job modules
//!   5. desktop build     -> CMake and Ninja
//!
//! `pipeline --game DIR [ELF]` does the same for the game DIR/game.toml describes (acit_lift::game;
//! games/nexus is one): its executable is DIR/input/EBOOT.ELF, its tree DIR/out/<profile>. The steps
//! made for A Crack in Time's own code (hooks, kernels, native ports, register locals) are left out.
//!
//! `pipeline --game DIR --tools TOOLS --out OUT ELF` is what `aphelion build` runs on a player's
//! computer, from the build kit: stages 1 to 4 into OUT, with the lift tools as they are in TOOLS.
//! It needs neither Cargo nor Git, and the game goes without libsre.
//!
//! A disc (1.00: the USA one, or the European copy) builds in the repository's own layout
//! (game/src/recomp, game/spu, game/prx, game/build); any other version (update 1.20) in a tree
//! of its own under out/<profile>, so it never overwrites the disc's.
//!
//! Environment, as the shell pipeline it replaces read it:
//! - JOBS or CMAKE_BUILD_PARALLEL_LEVEL: one explicit count for both lifters and the compiler.
//! - APH_GAME_PROFILE (default auto), LIBSRE (default input/libsre.prx; a --game goes without one
//!   when it is missing), BUILD_DIR.
//! - APH_PGO: off (default), auto (the profile when it was trained on this lift), generate or
//!   use (each in a build tree of its own).
//! - APH_RELIFT=1 lifts even when lift-stamp says nothing changed; APH_LIFT_CACHE is a folder of
//!   recent lifts by input hash (default the Git directory's aph-lift-cache; empty turns it off).
//! - SKIP_DESKTOP=1 stops after the lift.
//! - APH_LIFT_TARGET: where the lift tools are built (default rust/acit-lift/target).
//! - APH_LTO_CACHE, PS3RECOMP_VULKAN_INCLUDE_DIR, CMAKE_PREFIX_PATH, CMAKE_GENERATOR, and
//!   APH_SCCACHE=0 (sccache off) for the desktop build.
//!
//! Replaces scripts/pipeline.sh.

use acit_lift::game::{self, Game};
use acit_lift::game_ppu;
use acit_lift::package::{output, run};
use acit_lift::{Result, default_root};
use perihelion_compiler::ppu::{find_functions, ghidra_names, lift as ppu_lift};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn var(name: &str) -> Option<String> {
    env::var(name).ok()
}

/// A variable, or `default` when it is unset or empty.
fn var_or(name: &str, default: &str) -> String {
    or_default(var(name), default)
}

fn or_default(v: Option<String>, default: &str) -> String {
    v.filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_owned())
}

fn absolute(p: PathBuf) -> PathBuf {
    std::path::absolute(&p).unwrap_or(p)
}

fn mkdir(p: &Path) -> Result<()> {
    fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", env::consts::EXE_SUFFIX))
}

/// The jobs count: empty, or a positive integer.
fn jobs() -> Result<Option<String>> {
    let j = var("JOBS")
        .filter(|j| !j.is_empty())
        .or_else(|| var("CMAKE_BUILD_PARALLEL_LEVEL"))
        .unwrap_or_default();
    if j.is_empty() {
        return Ok(None);
    }
    if j.bytes().all(|b| b.is_ascii_digit()) && j.bytes().any(|b| b != b'0') {
        Ok(Some(j))
    } else {
        Err("CMAKE_BUILD_PARALLEL_LEVEL must be a positive integer or empty.".into())
    }
}

/// Another game than A Crack in Time: its folder and what its game.toml says.
type Other = (PathBuf, Game);

/// `--tools` and `--out`: a build kit's lift tools, and the folder to lift into.
type FromKit = (PathBuf, PathBuf);

/// The lift's folders for a profile.
struct Layout {
    out: PathBuf,
    recomp: PathBuf,
    spu: PathBuf,
    prx: PathBuf,
    host: PathBuf,
    build: PathBuf,
}

/// `own_tree`: under out/<profile> whatever the version, as every other game's lift is.
fn layout(root: &Path, profile: &str, own_tree: bool) -> Layout {
    let build_dir = var("BUILD_DIR")
        .filter(|b| !b.is_empty())
        .map(|b| absolute(b.into()));
    if profile.ends_with("-1.00") && !own_tree {
        // A disc: the layout windows/CMakeLists.txt and the releases build from.
        Layout {
            out: root.join("out"),
            recomp: root.join("game/src/recomp"),
            spu: root.join("game/spu"),
            prx: root.join("game/prx"),
            host: root.join("game"),
            build: build_dir.unwrap_or_else(|| root.join("game/build")),
        }
    } else {
        let l = tree(root.join("out").join(profile));
        Layout {
            build: build_dir.unwrap_or_else(|| l.build.clone()),
            ..l
        }
    }
}

/// A tree of its own.
fn tree(out: PathBuf) -> Layout {
    Layout {
        recomp: out.join("recomp"),
        spu: out.join("spu"),
        prx: out.join("prx"),
        host: out.join("host"),
        build: out.join("build"),
        out,
    }
}

/// Whether the loader's function table lists any function: `{"functions": [...]}`, or the
/// list (or object) itself.
fn has_functions(path: &Path) -> bool {
    let Ok(text) = fs::read(path) else {
        return false;
    };
    let Ok(d) = serde_json::from_slice::<serde_json::Value>(&text) else {
        return false;
    };
    let f = d.get("functions").unwrap_or(&d);
    match f {
        serde_json::Value::Array(a) => !a.is_empty(),
        serde_json::Value::Object(o) => !o.is_empty(),
        serde_json::Value::Null | serde_json::Value::Bool(false) => false,
        serde_json::Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Moves every staged file that differs from its published copy into place, leaving files CMake
/// can reuse untouched.
fn publish(staged: &Path, destination: &Path) -> Result<()> {
    mkdir(destination)?;
    let failed = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    for e in fs::read_dir(staged).map_err(|e| failed(staged, e))? {
        let e = e.map_err(|e| failed(staged, e))?;
        let source = e.path();
        let target = destination.join(e.file_name());
        if source.is_dir() {
            publish(&source, &target)?;
            continue;
        }
        let new = fs::read(&source).map_err(|e| failed(&source, e))?;
        // One that is missing, or can't be read, is replaced.
        if fs::read(&target).ok().as_ref() != Some(&new) {
            fs::rename(&source, &target).map_err(|e| format!("{}: {e}", target.display()))?;
        }
    }
    Ok(())
}

/// Removes published compiler inputs the new lift no longer has: each file `published`
/// holds that `keep` selects (by its path under `published`) and `staged` lacks.
fn prune(published: &Path, staged: &Path, keep: impl Fn(&Path) -> bool) -> Result<()> {
    let mut stack = vec![published.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let Ok(rel) = p.strip_prefix(published) else {
                continue;
            };
            if keep(rel) && !staged.join(rel).is_file() {
                fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            }
        }
    }
    Ok(())
}

fn name_of(p: &Path) -> &str {
    p.file_name().and_then(|n| n.to_str()).unwrap_or_default()
}

/// Removes the staging folder however the lift ends.
struct Stage(PathBuf);

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A fresh staging folder under `out` (`.lift.<pid>`).
fn stage(out: &Path) -> Result<Stage> {
    let p = out.join(format!(".lift.{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    mkdir(&p)?;
    Ok(Stage(p))
}

#[allow(clippy::too_many_lines, reason = "the pipeline's stages, in order")]
fn pipeline(
    root: &Path,
    other: Option<&Other>,
    kit: Option<&FromKit>,
    elf_arg: Option<PathBuf>,
) -> Result<()> {
    // The game's own folder: its input/ and out/.
    let home = other.map_or(root, |(dir, _)| dir);
    let ps3r = root.join("tools/perihelion/ps3recomp");
    if !ps3r.is_dir() {
        return Err("No Perihelion checkout at tools/perihelion: run `setup` first (cargo run --release --manifest-path rust/acit-lift/Cargo.toml --bin setup), or on Linux check out Perihelion at perihelion.rev there.".into());
    }
    let elf = elf_arg.map_or_else(|| home.join("input/EBOOT.ELF"), absolute);
    let jobs = jobs()?;
    if !elf.is_file() {
        return Err(format!(
            "No ELF at {}: put your decrypted EBOOT.ELF in {}",
            elf.display(),
            home.join("input").display()
        ));
    }
    // The lift tools (rust/acit-lift), built where the build's CMake finds them too.
    let lift_target = var("APH_LIFT_TARGET")
        .filter(|t| !t.is_empty())
        .map_or_else(
            || root.join("rust/acit-lift/target"),
            |t| absolute(t.into()),
        );
    if kit.is_none() {
        run(Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["build", "--release", "--quiet", "--manifest-path"])
        .arg(root.join("rust/acit-lift/Cargo.toml"))
        .arg("--target-dir")
        .arg(&lift_target))
    .map_err(|e| format!("{e}\nThe build tools under rust/ need Rust: install it from https://rustup.rs (or Homebrew on macOS)."))?;
    }
    let bin = kit.map_or_else(|| lift_target.join("release"), |(tools, _)| tools.clone());
    let tool = |name: &str| {
        let mut c = Command::new(exe(&bin, name));
        c.arg("--root").arg(root);
        c
    };
    // Repository rules (runtime patch line endings, no game data tracked).
    if kit.is_none() {
        run(&mut tool("check-repo"))?;
    }
    let profile_arg = var_or("APH_GAME_PROFILE", "auto");
    // Profiles identify both the disc region and the executable update.
    if other.is_none() {
        run(tool("patch-lift")
            .arg("--check-profile")
            .arg(&elf)
            .arg(&profile_arg))?;
    }
    let libsre_arg = var("LIBSRE").filter(|l| !l.is_empty());
    // A path given by hand has to be there, for any game.
    let libsre_needed = other.is_none() || libsre_arg.is_some();
    let libsre = libsre_arg.map_or_else(|| home.join("input/libsre.prx"), |l| absolute(l.into()));
    if !libsre.is_file() && libsre_needed {
        return Err(format!(
            "No libsre.prx at {}: decrypt dev_flash/sys/external/libsre.sprx with RPCS3",
            libsre.display()
        ));
    }
    let libsre = Some(libsre).filter(|l| kit.is_none() && l.is_file());
    let profile = if let Some((_, g)) = other {
        g.check_digest(&acit_lift::profile::sha256_file(&elf)?)?;
        if !g.boot.patches.is_empty() {
            let data = std::fs::read(&elf).map_err(|e| format!("{}: {e}", elf.display()))?;
            g.check_patches(&data)?;
        }
        println!("{} ({})", g.title, g.profile());
        if libsre.is_none() {
            println!("   No libsre.prx: the game will use the runtime's own SPURS");
        }
        g.profile()
    } else {
        output(
            tool("patch-lift")
                .arg("--identify-profile")
                .arg(&elf)
                .arg(&profile_arg),
        )?
        .trim()
        .to_owned()
    };
    let mut l = match kit {
        Some((_, out)) => tree(out.clone()),
        None => layout(home, &profile, other.is_some()),
    };
    let pgo = var_or("APH_PGO", "off");
    if var("BUILD_DIR").is_none_or(|b| b.is_empty()) {
        match pgo.as_str() {
            "generate" => l.build = PathBuf::from(format!("{}-pgo-gen", l.build.display())),
            "use" => l.build = PathBuf::from(format!("{}-pgo", l.build.display())),
            _ => {}
        }
    }
    if !matches!(pgo.as_str(), "off" | "auto" | "generate" | "use") {
        return Err("APH_PGO must be auto, generate, use or off.".into());
    }
    // What the lift tools (and, below, the build) read from the environment, exported as the
    // shell pipeline did.
    let set = |k: &str, v: &dyn AsRef<std::ffi::OsStr>| {
        // SAFETY: single-threaded here; nothing else reads the environment concurrently.
        unsafe { env::set_var(k, v) };
    };
    set("APH_GAME_PROFILE", &profile);
    set("APH_OUT", &l.out);
    set("APH_SPU_DIR", &l.spu);
    set("APH_PRX_DIR", &l.prx);
    set("APH_ELF", &elf);
    for d in [&l.out, &l.recomp, &l.spu, &l.prx, &l.host] {
        mkdir(d)?;
    }
    // The lift's game_version.h (its profile, for the hook check); the disc's build reads none.
    if let Some((_, g)) = other {
        acit_lift::write_if_changed(&l.host.join(game::BOOT_FILE), g.boot_c().as_bytes())?;
    } else if l.host != root.join("game") {
        run(tool("prepare-game-host")
            .arg(&elf)
            .arg(&l.host)
            .arg("--profile")
            .arg(&profile))?;
    }

    // The lift (stages 1 to 4) is skipped when nothing it reads changed and its published
    // output is as the last lift left it (lift-stamp). APH_RELIFT=1 lifts anyway.
    let stamp = l.out.join(".lift-stamp");
    let mut stamp_args: Vec<OsString> = vec![
        "--root".into(),
        root.into(),
        "--elf".into(),
        elf.clone().into(),
        "--profile".into(),
        profile.clone().into(),
        l.recomp.clone().into(),
        l.spu.clone().into(),
    ];
    if let Some(p) = &libsre {
        stamp_args.extend(["--libsre".into(), p.into(), l.prx.clone().into()]);
    } else {
        // Nothing is lifted there, and an earlier lift's would be built in.
        fs::remove_dir_all(&l.prx).map_err(|e| format!("{}: {e}", l.prx.display()))?;
        mkdir(&l.prx)?;
    }
    if let Some((dir, _)) = other {
        stamp_args.extend(["--game".into(), dir.into()]);
    }
    let lift_stamp = |cmd: &str, at: &Path| {
        let mut c = Command::new(exe(&bin, "lift-stamp"));
        c.arg(cmd).arg(at).args(&stamp_args);
        c
    };
    let cache = match env::var("APH_LIFT_CACHE") {
        Ok(c) => (!c.is_empty()).then(|| PathBuf::from(c)),
        Err(_) if kit.is_some() => None,
        Err(_) => output(Command::new("git").arg("-C").arg(root).args([
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ]))
        .ok()
        .map(|d| d.trim().to_owned())
        .filter(|d| !d.is_empty())
        .map(|d| Path::new(&d).join("aph-lift-cache")),
    };
    let ok = |mut c: Command| c.status().is_ok_and(|s| s.success());
    if ok(lift_stamp("check", &stamp)) {
        println!("== 1-4/5 Lift unchanged since the last run: skipped (APH_RELIFT=1 lifts anyway)");
    } else if let Some(cache) = cache.as_deref().filter(|c| ok(lift_stamp("restore", c))) {
        run(&mut lift_stamp("write", &stamp))?;
        println!(
            "== 1-4/5 Lift restored from {} (APH_RELIFT=1 lifts anyway)",
            cache.display()
        );
    } else {
        let _ = fs::remove_file(&stamp);
        lift(
            root,
            jobs.as_deref(),
            &elf,
            libsre.as_deref(),
            other,
            &profile,
            &l,
            &bin,
            &tool,
        )?;
        set("APH_SPU_DIR", &l.spu);
        set("APH_PRX_DIR", &l.prx);
        run(&mut lift_stamp("write", &stamp))?;
        if let Some(cache) = &cache {
            run(&mut lift_stamp("save", cache))?;
        }
    }

    if kit.is_some() || var("SKIP_DESKTOP").as_deref() == Some("1") {
        println!("Lifted: {} and {}", l.recomp.display(), l.spu.display());
        return Ok(());
    }

    // Which PGO profile, if any: only one trained on this lift.
    let pgo_select = || -> Result<String> {
        Ok(output(
            Command::new(exe(&bin, "pgo-profile"))
                .arg("select")
                .arg(&l.out),
        )?
        .trim()
        .to_owned())
    };
    let pgo = match pgo.as_str() {
        "off" => String::new(),
        "auto" => pgo_select()?,
        "use" => {
            if pgo_select()? != "use" {
                return Err(
                    "APH_PGO=use needs a profile trained on this lift (BUILDING.md).".into(),
                );
            }
            pgo
        }
        _ => pgo,
    };

    println!("== 5/5 Desktop build");
    let d = |k: &str, v: &dyn std::fmt::Display| format!("-D{k}={v}");
    let mut cmake_args = vec![
        d("PS3RECOMP_DIR", &ps3r.display()),
        d("RECOMP_DIR", &l.recomp.display()),
        d("SPU_DIR", &l.spu.display()),
        d("PRX_DIR", &l.prx.display()),
        d("HOST_DIR", &l.host.display()),
        "-DPS3RECOMP_RSX_VULKAN=ON".to_owned(),
        d("APH_GAME_PROFILE", &profile),
        d("APH_ELF", &elf.display()),
        d("APH_PGO", &pgo),
        d("APH_PGO_DIR", &l.out.join("pgo").display()),
        d("APH_LIFT_TARGET", &lift_target.display()),
    ];
    if let Some(name) = other.and_then(|(dir, _)| dir.file_name()) {
        cmake_args.push(d("APH_GAME", &name.display()));
    }
    // APH_LTO_CACHE: a ThinLTO cache directory shared between build trees (game/CMakeLists.txt).
    if let Some(c) = var("APH_LTO_CACHE").filter(|c| !c.is_empty()) {
        cmake_args.push(d("APH_LTO_CACHE", &c));
    }
    if let Some(v) = var("PS3RECOMP_VULKAN_INCLUDE_DIR").filter(|v| !v.is_empty()) {
        cmake_args.push(d("PS3RECOMP_VULKAN_INCLUDE_DIR", &v));
    } else if root.join("tools/Vulkan-Headers/include").is_dir() {
        cmake_args.push(d(
            "PS3RECOMP_VULKAN_INCLUDE_DIR",
            &root.join("tools/Vulkan-Headers/include").display(),
        ));
    }
    if let Some(p) = var("CMAKE_PREFIX_PATH").filter(|p| !p.is_empty()) {
        cmake_args.push(d("CMAKE_PREFIX_PATH", &p));
    } else if root.join("tools/sdl2").is_dir() {
        cmake_args.push(d("CMAKE_PREFIX_PATH", &root.join("tools/sdl2").display()));
    }
    // sccache, when installed, caches every C/C++ compile and the engine's Rust crates
    // (APH_SCCACHE=0: off). A caller's own launcher or wrapper (from the environment, or an explicit -D)
    // wins. Hits across worktrees need the worktrees in SCCACHE_BASEDIRS when the sccache server
    // starts; keep cross-path hits to build trees that are thrown away.
    let mut cmake = Command::new("cmake");
    let has_sccache = Command::new("sccache")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if var("APH_SCCACHE").as_deref() != Some("0") && has_sccache {
        for lang in ["C", "CXX"] {
            let k = format!("CMAKE_{lang}_COMPILER_LAUNCHER");
            if var(&k).is_none_or(|v| v.is_empty()) {
                cmake_args.push(format!("-D{k}=sccache"));
            }
        }
        // Cargo's own rustc-wrapper setting, when there is one, wins too.
        let cargo_home = var("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| env::home_dir().map(|h| h.join(".cargo")))
            .unwrap_or_default();
        let config = fs::read_to_string(cargo_home.join("config.toml")).unwrap_or_default();
        if !config.contains("rustc-wrapper") && var("RUSTC_WRAPPER").is_none() {
            set("RUSTC_WRAPPER", &"sccache");
        }
    }
    let generator = var_or("CMAKE_GENERATOR", "Ninja");
    run(cmake
        .arg("-S")
        .arg(root.join("game"))
        .arg("-B")
        .arg(&l.build)
        .args(["-G", &generator, "-DCMAKE_BUILD_TYPE=Release"])
        .args(&cmake_args))?;
    let mut b = Command::new("cmake");
    b.arg("--build").arg(&l.build);
    if let Some(j) = &jobs {
        b.args(["--parallel", j]);
    }
    run(&mut b)?;
    println!("Done: {}", l.build.display());
    Ok(())
}

/// Stages 1 to 4: lift into a staging folder, patch, and publish what changed.
#[allow(
    clippy::too_many_arguments,
    reason = "the pipeline's state, passed down once"
)]
fn lift(
    root: &Path,
    jobs: Option<&str>,
    elf: &Path,
    libsre: Option<&Path>,
    other: Option<&Other>,
    profile: &str,
    l: &Layout,
    bin: &Path,
    tool: &dyn Fn(&str) -> Command,
) -> Result<()> {
    let set = |k: &str, v: &dyn AsRef<std::ffi::OsStr>| {
        // SAFETY: single-threaded here; nothing else reads the environment concurrently.
        unsafe { env::set_var(k, v) };
    };
    println!("== 1/5 Loader");
    let loaded = perihelion_compiler::tools::ppu_loader::run(elf, &l.out)?;
    println!(
        "   {} functions, {} firmware imports, {} KB of data after the code left out",
        loaded.functions,
        loaded.imports,
        loaded.data_after_code / 1024
    );
    let base = elf
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    set("APH_ELF_STEM", &base);
    let mut funcs = l.out.join(format!("{base}.functions.json"));
    if !has_functions(&funcs) {
        println!("   Loader found no OPD functions: falling back to the function finder");
        funcs = l.out.join(format!("{base}.found_functions.json"));
        let (code, said) = find_functions::main(&find_functions::Args {
            input: elf.to_string_lossy().into_owned(),
            min_size: 8,
            output: Some(funcs.to_string_lossy().into_owned()),
            ..find_functions::Args::default()
        })?;
        print!("{said}");
        if code != 0 {
            return Err(format!("find_functions failed ({code})"));
        }
    }

    if other.is_some() {
        let split = l.out.join(format!("{base}.split_functions.json"));
        let n = acit_lift::toc_stubs::split(&acit_lift::read(elf)?, &funcs, &split)?;
        if n != 0 {
            println!("   {n} linker stubs are functions of their own");
            funcs = split;
        }
    }

    println!("== 2/5 Ghidra names (optional)");
    if profile == "BCUS98124-1.00" && root.join("analysis/ghidra/functions.json").is_file() {
        match ghidra_names::main(
            &root.join("analysis/ghidra"),
            Some(&l.out.join("ghidra_names.json")),
        ) {
            Ok(said) => print!("{said}"),
            Err(e) => println!("   ghidra_names failed ({e}); continuing with func_ADDR names"),
        }
        if run(&mut tool("name-pass")).is_err() {
            println!("   name-pass failed; continuing with string-derived names only");
        }
    } else {
        println!(
            "   No analysis/ghidra/functions.json yet: skipping (run Ghidra on your PC, copy results in)"
        );
    }

    println!("== 3/5 PPU lift");
    // names.json (name-pass) only adds comments above lifted functions.
    let stage = stage(&l.out)?;
    let ppu = stage.0.join("recomp");
    let (spu, prx) = (stage.0.join("spu"), stage.0.join("prx"));
    set("APH_SPU_DIR", &spu);
    set("APH_PRX_DIR", &prx);
    for d in [&ppu, &spu, &prx] {
        mkdir(d)?;
    }
    // PS3RECOMP_STRAIGHT_MIN: functions of that many instructions or more with no branch but
    // their calls (the Lua binding tables) run in the engine from their own instructions
    // instead of being lifted (crates/engine/src/ppu.rs): minutes less to compile. 0 lifts them
    // as C, which a build without the engine (APHELION_ENGINE=OFF) needs. The lifter reads it
    // from the environment; lift-libsre, run below, clears it for libsre.
    set(
        "PS3RECOMP_STRAIGHT_MIN",
        &var_or("PS3RECOMP_STRAIGHT_MIN", "4000"),
    );
    let path = |p: &Path| p.to_string_lossy().into_owned();
    let names = l.out.join("names.json");
    let mut args = ppu_lift::Args {
        input: path(elf),
        output: path(&ppu),
        functions: Some(path(&funcs)),
        hle_stubs: Some(path(&l.out.join(format!("{base}.imports.json")))),
        names: names.is_file().then(|| path(&names)),
        chunk_lines: var_or("PS3RECOMP_CHUNK_LINES", "100000")
            .trim()
            .parse()
            .map_err(|e| format!("PS3RECOMP_CHUNK_LINES: {e}"))?,
        code_end: other.and_then(|(_, g)| g.code_end),
        // Byte for byte what ppu_lifter.py wrote: the 1.20 hook recipes hash it.
        compat: true,
        ..ppu_lift::Args::default()
    };
    if let Some(n) = jobs.and_then(|j| j.trim().parse().ok()) {
        args.jobs = n;
    }
    ppu_lift::run(&args).map_err(|e| format!("PPU lift: {e}"))?;
    let patch = || {
        if let Some((_, g)) = other {
            return game_ppu::patch(&ppu, g, elf);
        }
        let mut c = tool("patch-lift");
        c.arg(&ppu)
            .arg("--elf")
            .arg(elf)
            .arg("--profile")
            .arg(profile);
        run(&mut c)
    };
    patch()?;

    println!("== 4/5 SPU images");
    match perihelion_compiler::tools::spu_image::extract(elf, &l.out.join("spu_images"))? {
        0 => println!("   No embedded SPU images extracted"),
        n => println!("   {n} embedded SPU images"),
    }
    // The SPU ELF images are lifted by lift-libsre (through build_spu_workloads: one symbol
    // prefix and image id per image, game + libsre in one registry). Lifting them bare gives
    // every image the same spu_func_* names and the link fails on duplicates.
    run(tool("lift-libsre").args(libsre))?;
    // Raw SPURS policy modules and igPm job binaries (content-matched overlays), the post-lift
    // fixups, and the job modules of scripts/spu_submodules.txt (game/spu/spu_sub.c).
    for mode in [Some("--policy"), None, Some("--extra"), Some("--sub")] {
        let mut c = Command::new(exe(bin, "lift-spu-jobs"));
        match other {
            Some((dir, _)) => c.arg("--game").arg(dir),
            None => c.arg("--root").arg(root),
        };
        if let Some(j) = jobs {
            c.args(["--jobs", j]);
        }
        c.arg(elf);
        if let Some(m) = mode {
            c.arg(m);
        }
        run(&mut c)?;
    }
    patch()?;
    // Last: the hook recipes match the lifter's own text.
    if other.is_none() {
        run(tool("patch-lift").arg("--locals").arg(&ppu).arg(profile))?;
    }

    // Prune obsolete compiler inputs, then publish the patched sources without touching files
    // CMake can reuse. Each published folder against its own staging folder.
    prune(&l.recomp, &ppu, |rel| {
        let n = name_of(rel);
        rel.parent() == Some(Path::new(""))
            && (n == "ppu_recomp.c"
                || (n.starts_with("ppu_recomp_") && (n.ends_with(".c") || n.ends_with(".cpp"))))
    })?;
    prune(&l.spu, &spu, |rel| {
        rel.components().count() == 2 && name_of(rel) == "spu_recomp.c"
    })?;
    prune(&l.prx, &prx, |rel| {
        rel.parent() == Some(Path::new("libsre")) && rel.extension().is_some_and(|e| e == "cpp")
    })?;
    publish(&ppu, &l.recomp)?;
    publish(&spu, &l.spu)?;
    publish(&prx, &l.prx)?;
    Ok(())
}

/// The game in DIR: None for A Crack in Time's own folder, which is then the root.
fn other_game(dir: PathBuf, root: &mut PathBuf) -> Result<Option<Other>> {
    if !dir.join(game::FILE).is_file() && dir.join("versions/profiles.json").is_file() {
        *root = dir;
        return Ok(None);
    }
    let g = Game::load(&dir)?;
    Ok(Some((dir, g)))
}

fn main() -> ExitCode {
    let mut root = default_root();
    let mut game = None;
    let (mut tools, mut out) = (None, None);
    let mut elf = None;
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--root" => match args.next() {
                // Whole, as every path below: the tools run here, CMake in folders of its own.
                Some(r) => root = absolute(PathBuf::from(r)),
                None => {
                    eprintln!("pipeline: --root needs a folder");
                    return ExitCode::from(2);
                }
            },
            "--game" => match args.next() {
                Some(g) => game = Some(absolute(PathBuf::from(g))),
                None => {
                    eprintln!("pipeline: --game needs a folder");
                    return ExitCode::from(2);
                }
            },
            "--tools" | "--out" => {
                let Some(dir) = args.next() else {
                    eprintln!("pipeline: {a} needs a folder");
                    return ExitCode::from(2);
                };
                let to = if a == "--out" { &mut out } else { &mut tools };
                *to = Some(absolute(PathBuf::from(dir)));
            }
            "-h" | "--help" => {
                println!(
                    "usage: pipeline [--root DIR] [--game DIR [--tools DIR --out DIR]] [ELF]   (environment: see the source's header)"
                );
                return ExitCode::SUCCESS;
            }
            _ if elf.is_none() => elf = Some(PathBuf::from(a)),
            _ => {
                eprintln!(
                    "usage: pipeline [--root DIR] [--game DIR [--tools DIR --out DIR]] [ELF]"
                );
                return ExitCode::from(2);
            }
        }
    }
    let kit = match (tools, out) {
        (None, None) => None,
        (Some(tools), Some(out)) if game.is_some() => Some((tools, out)),
        _ => {
            eprintln!("pipeline: --tools and --out go together, with --game");
            return ExitCode::from(2);
        }
    };
    let other = match game.map(|dir| other_game(dir, &mut root)) {
        None => Ok(None),
        Some(r) => r,
    };
    let lifted = other.and_then(|o| {
        if kit.is_some() && o.is_none() {
            return Err("--tools and --out lift another game than A Crack in Time".into());
        }
        pipeline(&root, o.as_ref(), kit.as_ref(), elf)
    });
    match lifted {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("pipeline: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_moves_only_changed_files_and_prune_drops_stale_ones() {
        let d = env::temp_dir().join(format!("acit-pipeline-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let (staged, published) = (d.join("staged"), d.join("published"));
        for (p, t) in [
            ("ppu_recomp_000.cpp", "new"),
            ("ppu_recomp_001.cpp", "same"),
            ("sub/x.c", "x"),
        ] {
            let f = staged.join(p);
            mkdir(f.parent().unwrap()).unwrap();
            fs::write(f, t).unwrap();
        }
        mkdir(&published).unwrap();
        for (p, t) in [
            ("ppu_recomp_000.cpp", "old"),
            ("ppu_recomp_001.cpp", "same"),
            ("ppu_recomp_002.cpp", "gone"),
            ("keep.h", "kept"),
        ] {
            fs::write(published.join(p), t).unwrap();
        }
        prune(&published, &staged, |rel| {
            name_of(rel).starts_with("ppu_recomp_") && rel.parent() == Some(Path::new(""))
        })
        .unwrap();
        publish(&staged, &published).unwrap();
        let read = |p: &str| fs::read_to_string(published.join(p)).ok();
        assert_eq!(read("ppu_recomp_000.cpp").as_deref(), Some("new"));
        assert_eq!(read("ppu_recomp_001.cpp").as_deref(), Some("same"));
        assert_eq!(read("ppu_recomp_002.cpp"), None);
        assert_eq!(read("keep.h").as_deref(), Some("kept"));
        assert_eq!(read("sub/x.c").as_deref(), Some("x"));
        // An unchanged file stays staged (it was not moved).
        assert!(staged.join("ppu_recomp_001.cpp").exists());
        assert!(!staged.join("ppu_recomp_000.cpp").exists());
        // A stage that can't be read is no finished lift.
        assert!(publish(&d.join("none"), &published).is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn only_a_crack_in_times_discs_build_in_the_repository() {
        let r = Path::new("r");
        assert_eq!(layout(r, "X-1.00", false).recomp, r.join("game/src/recomp"));
        assert_eq!(
            layout(r, "X-1.20", false).recomp,
            r.join("out/X-1.20/recomp")
        );
        assert_eq!(
            layout(r, "X-1.00", true).recomp,
            r.join("out/X-1.00/recomp")
        );
    }

    #[test]
    fn a_game_is_the_folder_with_a_game_toml() {
        let acit = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut root = PathBuf::new();
        assert!(other_game(acit.clone(), &mut root).unwrap().is_none());
        assert_eq!(root, acit);
        let d = std::env::temp_dir().join(format!("acit-lift-game-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let hash = "0".repeat(64);
        let text = format!(
            "title = \"T\"\ntitle_id = \"BCUS00000\"\nversion = \"1.00\"\nelf_sha256 = \"{hash}\"\n"
        );
        fs::write(d.join(game::FILE), text).unwrap();
        let (dir, g) = other_game(d.clone(), &mut root).unwrap().unwrap();
        assert_eq!((g.title_id.as_str(), &dir, &root), ("BCUS00000", &d, &acit));
        fs::remove_dir_all(&d).unwrap();
        assert!(other_game(acit.join("game"), &mut PathBuf::new()).is_err());
    }

    #[test]
    fn an_empty_variable_is_an_unset_one() {
        assert_eq!(or_default(None, "a"), "a");
        assert_eq!(or_default(Some(" ".into()), "a"), "a");
        assert_eq!(or_default(Some("b c".into()), "a"), "b c");
    }

    #[test]
    fn functions_table_check() {
        let d = env::temp_dir().join(format!("acit-pipeline-fn-{}", std::process::id()));
        mkdir(&d).unwrap();
        let f = d.join("f.json");
        for (text, want) in [
            (r#"{"functions": [1]}"#, true),
            (r#"{"functions": []}"#, false),
            ("[]", false),
            ("[{}]", true),
            ("{}", false),
            ("not json", false),
        ] {
            fs::write(&f, text).unwrap();
            assert_eq!(has_functions(&f), want, "{text}");
        }
        fs::remove_dir_all(&d).unwrap();
    }
}
