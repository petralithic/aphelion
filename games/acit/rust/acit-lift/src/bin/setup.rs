//! setup: the pinned sources a desktop build needs, into tools/.
//!
//! `setup [--root DIR] [--reset]` checks out the runtime, Perihelion at perihelion.rev, as
//! tools/perihelion (its ps3recomp/ is ps3recomp with this port's fixes). A clean checkout
//! follows the pin; one with edits of yours stops, and --reset moves it anyway (throwing the
//! edits away). APH_PERIHELION_REFERENCE names a local Perihelion clone to fetch the pin from
//! first, so a fresh worktree needs no network. On Windows it also fills tools/ with everything
//! the Windows build needs at the versions the releases use: a Python venv with zig, CMake and
//! Ninja (PYTHON picks the interpreter, default `py -3.12`), Vulkan-Headers, glslang, zlib, SDL3
//! built as SDL3.dll, and sdl2-compat's SDL2.dll. Safe to run again. The other dependencies
//! (Vulkan SDK or packages) are in BUILDING.md.
//!
//! `setup macos-libs PREFIX` builds the libraries a macOS release bundles from source for an
//! older macOS than Homebrew's bottles (MACOS_MIN, default 14.0), for
//! `MACOS_LIB_PREFIX=PREFIX package-macos`: the same versions as Homebrew's formulae, each
//! tarball checked against the formula's sha256. MoltenVK is copied from Homebrew (its dylib
//! already targets macOS 12 and checks Metal features at run time); the Vulkan and SPIR-V headers
//! come from Homebrew too (vulkan-headers, spirv-headers).
//!
//! Replaces mac/setup_macos.sh, scripts/setup_windows.sh and mac/build_macos_libs.sh.

use acit_lift::host::{download, git, git_line, git_ok, runtime_pin};
use acit_lift::package::{output, run};
use acit_lift::{Result, default_root};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const RUNTIME_REPO: &str = "petralithic/perihelion";

/// The Windows build's pinned sources: (folder under tools/, GitHub repository, commit).
const WINDOWS_PINS: &[(&str, &str, &str)] = &[
    (
        "Vulkan-Headers",
        "KhronosGroup/Vulkan-Headers",
        "c46850864f4661461b0f6cb9922c058ffea4915e",
    ),
    (
        "glslang-src",
        "KhronosGroup/glslang",
        "2fbed5e1fb43a1c480fe020e3bb686a31010989a",
    ),
    (
        "zlib",
        "madler/zlib",
        "767c4c947852e143f582c85f14cf573411df1b35",
    ),
    (
        "SDL3-src",
        "libsdl-org/SDL",
        "4efb4a0d95e8187a77f2574d197e6843e483c5bf", // 3.4.22
    ),
];

/// The Windows build's Python tools, at the releases' versions.
const WINDOWS_PIP: &[&str] = &[
    "ziglang==0.16.0",
    "cmake==4.4.4",
    "ninja==1.13.2",
    "capstone==5.0.9",
    "construct==2.10.70",
    "pycryptodome==3.24.1",
    "tabulate==0.10.0",
    "tqdm==4.70.1",
];

/// sdl2-compat's Visual C release package (SDL2.dll and an import library lld links): its MinGW
/// build wants a GCC or LLVM-MinGW runtime that zig doesn't provide.
const SDL2_COMPAT: (&str, &str, &str) = (
    "sdl2-compat-2.32.74",
    "https://github.com/libsdl-org/sdl2-compat/releases/download/release-2.32.74/sdl2-compat-devel-2.32.74-VC.zip",
    "00a1abb242713585a3f600dd809464da25921c742eea12302bdbaa1772b73bc6",
);

/// The macOS release's libraries: (source folder, tarball, sha256), built in this order.
const MACOS_SOURCES: &[(&str, &str, &str)] = &[
    (
        "SPIRV-Tools-vulkan-sdk-1.4.363.0",
        "https://github.com/KhronosGroup/SPIRV-Tools/archive/refs/tags/vulkan-sdk-1.4.363.0.tar.gz",
        "e6c83a215538fbfd265ccf398d3877985055df1273dbed73912bd05307664688",
    ),
    (
        "glslang-16.6.0",
        "https://github.com/KhronosGroup/glslang/archive/refs/tags/16.6.0.tar.gz",
        "9c09b901149c729df745057dafa815278aaa101b84d2b6e14f16a42de52f97f2",
    ),
    (
        "Vulkan-Loader-vulkan-sdk-1.4.363.0",
        "https://github.com/KhronosGroup/Vulkan-Loader/archive/refs/tags/vulkan-sdk-1.4.363.0.tar.gz",
        "941eff558fc74f248745fb7df367640cf89a8457f216dae498a74ae14b6ba6f7",
    ),
    (
        "SDL3-3.4.20",
        "https://github.com/libsdl-org/SDL/releases/download/release-3.4.20/SDL3-3.4.20.tar.gz",
        "f3bb06f55bed9557227a700af2ea62e49497ebdf58037732a731a5fb3ef8581f",
    ),
    (
        "sdl2-compat-2.32.74",
        "https://github.com/libsdl-org/sdl2-compat/releases/download/release-2.32.74/sdl2-compat-2.32.74.tar.gz",
        "ec68abde77e2e459c8abc4f9587b8976b5d2a657b2bfda2fb3a079b0f8924588",
    ),
];

fn mkdir(p: &Path) -> Result<()> {
    fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn remove_dir(p: &Path) -> Result<()> {
    match fs::remove_dir_all(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", p.display())),
        _ => Ok(()),
    }
}

/// Whether setup may move the checkout at `dir`: nothing changed or added in it, and still at the
/// commit setup left it at ([`SET_UP`]; a checkout from before that file is taken as such).
fn untouched(dir: &Path) -> bool {
    let clean = output(git(dir).args(["status", "--porcelain"])).is_ok_and(|s| s.trim().is_empty());
    let left_at = fs::read_to_string(dir.join(SET_UP)).unwrap_or_default();
    let head = git_line(dir, &["rev-parse", "HEAD"]).unwrap_or_default();
    clean && (left_at.is_empty() || left_at.trim() == head)
}

/// The commit setup last checked out in tools/perihelion.
const SET_UP: &str = ".git/aphelion-setup-commit";

/// tools/perihelion at perihelion.rev: a clean checkout follows the pin, one with edits or
/// commits of its own stops unless `reset`.
fn runtime(root: &Path, reset: bool) -> Result<()> {
    let dir = root.join("tools/perihelion");
    let commit = runtime_pin(root)?;
    if !dir.join(".git").exists() {
        mkdir(&dir)?;
        if fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some()) {
            return Err(format!(
                "{} is not a Git checkout. Use an empty directory or a Perihelion checkout.",
                dir.display()
            ));
        }
        run(git(&dir).args(["init", "-q"]))?;
        run(git(&dir).args([
            "remote",
            "add",
            "origin",
            &format!("https://github.com/{RUNTIME_REPO}"),
        ]))?;
    }
    let head = || git_line(&dir, &["rev-parse", "HEAD"]).unwrap_or_default();
    if head() != commit {
        let unborn = !git_ok(&dir, &["rev-parse", "--verify", "HEAD"]);
        if unborn || reset || untouched(&dir) {
            let from_reference = env::var("APH_PERIHELION_REFERENCE")
                .ok()
                .filter(|r| !r.is_empty())
                .is_some_and(|r| {
                    git_ok(
                        &dir,
                        &[
                            "fetch", "-q", "--depth", "1",
                            // As a plain path: `file://C:\\...` is no URL on Windows.
                            &r, &commit,
                        ],
                    )
                });
            if !from_reference {
                run(git(&dir).args(["fetch", "-q", "--depth", "1", "origin", &commit]))?;
            }
            run(git(&dir).args(["checkout", "-q", "-f", "--detach", "FETCH_HEAD"]))?;
        }
    }
    let now = head();
    if now != commit {
        return Err(format!(
            "{} is at {} with your edits, this tree needs {commit} (perihelion.rev).\n\
             Run this setup again with --reset to move it (throws away those edits), or use a separate checkout.",
            dir.display(),
            &now[..now.len().min(12)]
        ));
    }
    fs::write(dir.join(SET_UP), &commit).map_err(|e| format!("{}: {e}", dir.display()))?;
    println!("tools/perihelion: {RUNTIME_REPO} at {commit}");
    // Before Perihelion, the runtime was tools/ps3recomp plus a patch file. Nothing reads it now.
    if root.join("tools/ps3recomp").is_dir() {
        println!(
            "Note: tools/ps3recomp is no longer used (the runtime is tools/perihelion/ps3recomp); delete it when you like."
        );
    }
    Ok(())
}

/// A checkout of `url` under tools/ at `commit`, fetched when it isn't there yet: a fetch that
/// failed the last time, or another commit since.
fn pin(root: &Path, name: &str, url: &str, commit: &str) -> Result<()> {
    let dir = root.join("tools").join(name);
    if !dir.join(".git").is_dir() {
        run(git(root).args(["init", "-q"]).arg(&dir))?;
    } else if git_line(&dir, &["rev-parse", "HEAD"]).is_some_and(|h| h == commit) {
        return Ok(());
    }
    run(git(&dir).args(["fetch", "-q", "--depth", "1", url, commit]))?;
    run(git(&dir).args(["checkout", "-q", "--detach", "FETCH_HEAD"]))?;
    println!("tools/{name}: {url} at {commit}");
    Ok(())
}

/// `cmd`'s output into `log` (under tools/), for a long build that is only read when it fails.
fn run_logged(cmd: &mut Command, log: &Path) -> Result<()> {
    let f = fs::File::create(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let e = f.try_clone().map_err(|e| e.to_string())?;
    run(cmd.stdout(Stdio::from(f)).stderr(Stdio::from(e)))
        .map_err(|e| format!("{e} (see {})", log.display()))
}

/// The system's bsdtar: on Windows by its full path.
fn system_tar() -> PathBuf {
    env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32").join("tar.exe"))
        .filter(|t| t.is_file())
        .unwrap_or_else(|| "tar".into())
}

/// `PYTHON`: a program's path, spaces and all, or a command with arguments (`py -3.12`).
fn python(py: &str) -> Option<(&str, Vec<&str>)> {
    if Path::new(py).is_file() {
        return Some((py, Vec::new()));
    }
    let mut words = py.split_whitespace();
    Some((words.next()?, words.collect()))
}

fn windows_tools(root: &Path) -> Result<()> {
    let tools = root.join("tools");
    println!("== Python tools");
    let venv = tools.join("venv/Scripts");
    if !venv.join("python.exe").is_file() {
        let py = env::var("PYTHON").unwrap_or_else(|_| "py -3.12".into());
        let (program, args) = python(&py).ok_or("PYTHON is empty")?;
        run(Command::new(program)
            .args(args)
            .args(["-m", "venv"])
            .arg(tools.join("venv")))?;
    }
    run(Command::new(venv.join("python.exe"))
        .args(["-m", "pip", "install", "-q", "--disable-pip-version-check"])
        .args(WINDOWS_PIP))?;

    println!("== Sources");
    for (name, repo, commit) in WINDOWS_PINS {
        pin(root, name, &format!("https://github.com/{repo}"), commit)?;
    }

    // SDL3 as SDL3.dll, and SDL2's API from sdl2-compat (SDL2.dll), which loads SDL3.dll: the C
    // side calls SDL2 and the runtime's Rust (audio, pads) finds the same SDL3.dll itself, as on
    // macOS, Linux and Android. Both DLLs go next to the exe (windows/CMakeLists.txt copies them).
    println!("== SDL3 + sdl2-compat");
    let path = env::join_paths(
        std::iter::once(venv.clone())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .map_err(|e| e.to_string())?;
    if !tools.join("sdl3-win/bin/SDL3.dll").is_file() {
        let build = tools.join("sdl3-win-build");
        run_logged(
            Command::new("cmake")
                .env("PATH", &path)
                .arg("-S")
                .arg(tools.join("SDL3-src"))
                .arg("-B")
                .arg(&build)
                .args(["-G", "Ninja", "-DCMAKE_BUILD_TYPE=Release"])
                .arg(format!(
                    "-DCMAKE_TOOLCHAIN_FILE={}",
                    root.join("windows/toolchain/zig-windows.cmake").display()
                ))
                .arg(format!(
                    "-DCMAKE_INSTALL_PREFIX={}",
                    tools.join("sdl3-win").display()
                ))
                .args([
                    "-DSDL_SHARED=ON",
                    "-DSDL_STATIC=OFF",
                    "-DSDL_TEST_LIBRARY=OFF",
                    "-DSDL_TESTS=OFF",
                    "-DSDL_EXAMPLES=OFF",
                ]),
            &tools.join("sdl3-win-config.log"),
        )?;
        run_logged(
            Command::new("cmake")
                .env("PATH", &path)
                .arg("--build")
                .arg(&build)
                .args(["--target", "install"]),
            &tools.join("sdl3-win-build.log"),
        )?;
    }
    let sdl2 = tools.join("sdl2-win");
    if !sdl2.join("lib/x64/SDL2.dll").is_file() {
        let (folder, url, sha) = SDL2_COMPAT;
        let zip = tools.join(url.rsplit('/').next().unwrap_or("sdl2-compat.zip"));
        download(url, &zip, sha)?;
        let unpack = tools.join("sdl2-win-unpack");
        remove_dir(&sdl2)?;
        remove_dir(&unpack)?;
        mkdir(&unpack)?;
        // Windows' own tar (bsdtar) reads zip archives; the one first on PATH in Git Bash is GNU
        // tar, which doesn't, and takes `C:` for a remote host.
        run(Command::new(system_tar())
            .arg("-xf")
            .arg(&zip)
            .arg("-C")
            .arg(&unpack))?;
        // ps3recomp includes <SDL2/SDL.h>.
        let include = unpack.join(folder).join("include");
        mkdir(&include.join("SDL2"))?;
        for e in fs::read_dir(&include).map_err(|e| e.to_string())?.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "h") {
                fs::copy(&p, include.join("SDL2").join(e.file_name()))
                    .map_err(|e| format!("{}: {e}", p.display()))?;
            }
        }
        // Whole now, so whoever finds it there needs nothing more.
        fs::rename(unpack.join(folder), &sdl2).map_err(|e| format!("{}: {e}", sdl2.display()))?;
        remove_dir(&unpack)?;
    }
    Ok(())
}

fn macos_libs(prefix: &Path) -> Result<()> {
    mkdir(prefix)?;
    let p = prefix
        .canonicalize()
        .map_err(|e| format!("{}: {e}", prefix.display()))?;
    let brew = env::var("HOMEBREW_PREFIX")
        .ok()
        .filter(|b| !b.is_empty())
        .or_else(|| {
            output(Command::new("brew").arg("--prefix"))
                .ok()
                .map(|s| s.trim().to_owned())
        })
        .unwrap_or_else(|| "/opt/homebrew".into());
    let min = env::var("MACOS_MIN").unwrap_or_else(|_| "14.0".into());
    let w = p.join(".work");
    for d in ["dl", "src", "build"] {
        mkdir(&w.join(d))?;
    }
    for (name, url, sha) in MACOS_SOURCES {
        let tarball = w.join("dl").join(format!("{name}.tar.gz"));
        download(url, &tarball, sha)?;
        remove_dir(&w.join("src").join(name))?;
        run(Command::new("tar")
            .arg("xzf")
            .arg(&tarball)
            .arg("-C")
            .arg(w.join("src")))?;
    }
    let common = [
        "-G".to_owned(),
        "Ninja".into(),
        "-DCMAKE_BUILD_TYPE=Release".into(),
        "-DCMAKE_OSX_ARCHITECTURES=arm64".into(),
        format!("-DCMAKE_OSX_DEPLOYMENT_TARGET={min}"),
        format!("-DCMAKE_INSTALL_PREFIX={}", p.display()),
        format!("-DCMAKE_INSTALL_NAME_DIR={}", p.join("lib").display()),
        "-DCMAKE_FIND_FRAMEWORK=LAST".into(),
        format!(
            "-DCMAKE_PREFIX_PATH={};{brew}/opt/vulkan-headers;{brew}/opt/spirv-headers",
            p.display()
        ),
    ];
    let build = |name: &str, extra: &[String]| -> Result<()> {
        let b = w.join("build").join(name);
        remove_dir(&b)?;
        let cmake = || {
            let mut c = Command::new("cmake");
            c.env("MACOSX_DEPLOYMENT_TARGET", &min);
            c
        };
        run(cmake()
            .arg("-S")
            .arg(w.join("src").join(name))
            .arg("-B")
            .arg(&b)
            .args(&common)
            .args(extra))?;
        run(cmake().arg("--build").arg(&b))?;
        run(cmake().arg("--install").arg(&b))
    };
    let s = |v: &[&str]| -> Vec<String> { v.iter().map(|&x| x.to_owned()).collect() };
    build(
        MACOS_SOURCES[0].0,
        &[
            s(&[
                "-DBUILD_SHARED_LIBS=ON",
                "-DSPIRV_TOOLS_BUILD_STATIC=OFF",
                "-DSPIRV_SKIP_TESTS=ON",
                "-DSPIRV_SKIP_EXECUTABLES=ON",
                "-DSPIRV_WERROR=OFF",
            ]),
            vec![format!(
                "-DSPIRV-Headers_SOURCE_DIR={brew}/opt/spirv-headers"
            )],
        ]
        .concat(),
    )?;
    build(
        MACOS_SOURCES[1].0,
        &s(&[
            "-DBUILD_SHARED_LIBS=ON",
            "-DGLSLANG_TESTS=OFF",
            "-DENABLE_OPT=ON",
            "-DALLOW_EXTERNAL_SPIRV_TOOLS=ON",
            "-DBUILD_EXTERNAL=OFF",
            "-DENABLE_GLSLANG_BINARIES=OFF",
        ]),
    )?;
    // The loader's config search paths are the usual system ones, not this prefix.
    build(
        MACOS_SOURCES[2].0,
        &[
            vec![format!(
                "-DVulkanHeaders_DIR={brew}/opt/vulkan-headers/share/cmake/VulkanHeaders"
            )],
            s(&[
                "-DBUILD_TESTS=OFF",
                "-DSYSCONFDIR=/usr/local/etc",
                "-DFALLBACK_CONFIG_DIRS=/etc/xdg",
                "-DFALLBACK_DATA_DIRS=/usr/local/share:/usr/share",
            ]),
        ]
        .concat(),
    )?;
    build(
        MACOS_SOURCES[3].0,
        &s(&[
            "-DSDL_SHARED=ON",
            "-DSDL_STATIC=OFF",
            "-DSDL_TESTS=OFF",
            "-DSDL_EXAMPLES=OFF",
            "-DSDL_X11=OFF",
        ]),
    )?;
    build(
        MACOS_SOURCES[4].0,
        &s(&["-DSDL2COMPAT_TESTS=OFF", "-DSDL2COMPAT_STATIC=OFF"]),
    )?;
    let copy = |from: PathBuf, to: PathBuf| {
        // Homebrew's are read-only, and so is the copy an earlier run made.
        let _ = fs::remove_file(&to);
        fs::copy(&from, &to)
            .map(drop)
            .map_err(|e| format!("{}: {e}", from.display()))
    };
    copy(
        Path::new(&brew).join("opt/molten-vk/lib/libMoltenVK.dylib"),
        p.join("lib/libMoltenVK.dylib"),
    )?;
    mkdir(&p.join("etc/vulkan/icd.d"))?;
    copy(
        Path::new(&brew).join("etc/vulkan/icd.d/MoltenVK_icd.json"),
        p.join("etc/vulkan/icd.d/MoltenVK_icd.json"),
    )?;
    remove_dir(&w.join("build"))?;
    remove_dir(&w.join("src"))?;
    // The macOS each library needs (its minos), to check against MACOS_MIN.
    let mut libs: Vec<PathBuf> = fs::read_dir(p.join("lib"))
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|f| f.extension().is_some_and(|x| x == "dylib") && !f.is_symlink())
        .collect();
    libs.sort();
    for f in libs {
        let shown = output(Command::new("vtool").arg("-show-build").arg(&f))?;
        let minos = shown
            .lines()
            .find_map(|l| l.trim().strip_prefix("minos"))
            .map_or("?", str::trim);
        println!(
            "  {:<48} minos {minos}",
            f.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut root = default_root();
    let mut reset = false;
    let mut rest = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--root" => match args.next() {
                // Whole: CMake and git run from folders of their own.
                Some(r) => root = std::path::absolute(&r).unwrap_or_else(|_| r.into()),
                None => {
                    eprintln!("setup: --root needs a folder");
                    return ExitCode::from(2);
                }
            },
            "--reset" => reset = true,
            "-h" | "--help" => {
                println!(
                    "usage: setup [--root DIR] [--reset]\n       setup macos-libs PREFIX   (MACOS_MIN, default 14.0)"
                );
                return ExitCode::SUCCESS;
            }
            _ => rest.push(a),
        }
    }
    let r = match rest.as_slice() {
        [] => (|| {
            for d in ["tools", "input"] {
                mkdir(&root.join(d))?;
            }
            runtime(&root, reset)?;
            if cfg!(windows) {
                windows_tools(&root)?;
            }
            println!(
                "Ready for `pipeline` (cargo run --release --manifest-path rust/acit-lift/Cargo.toml --bin pipeline). Dependency and input requirements are in BUILDING.md."
            );
            Ok(())
        })(),
        [cmd, prefix] if cmd == "macos-libs" => macos_libs(Path::new(prefix)),
        _ => {
            eprintln!("usage: setup [--root DIR] [--reset] | setup macos-libs PREFIX");
            return ExitCode::from(2);
        }
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("setup: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = env::temp_dir().join(format!("acit-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// Commits `text` to a repository at `dir`; the commit.
    fn commit(dir: &Path, text: &str) -> String {
        fs::write(dir.join("f"), text).unwrap();
        run(git(dir).args(["add", "f"])).unwrap();
        run(git(dir).args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-q",
            "-m",
            text,
        ]))
        .unwrap();
        git_line(dir, &["rev-parse", "HEAD"]).unwrap()
    }

    #[test]
    fn a_pin_is_fetched_again_until_it_is_there() {
        let d = folder("pin");
        let source = d.join("source");
        run(git(&d).args(["init", "-q"]).arg(&source)).unwrap();
        run(git(&source).args(["config", "uploadpack.allowAnySHA1InWant", "true"])).unwrap();
        let (one, two) = (commit(&source, "one"), commit(&source, "two"));
        let url = source.to_str().unwrap();
        let there = || fs::read_to_string(d.join("tools/x/f")).ok();
        // The network drops after `git init`.
        fs::create_dir_all(d.join("tools")).unwrap();
        assert!(pin(&d, "x", d.join("none").to_str().unwrap(), &one).is_err());
        pin(&d, "x", url, &one).unwrap();
        assert_eq!(there().as_deref(), Some("one"));
        pin(&d, "x", url, &two).unwrap();
        assert_eq!(there().as_deref(), Some("two"));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_checkout_with_work_in_it_stays() {
        let d = folder("untouched");
        run(git(&d).args(["init", "-q"])).unwrap();
        let first = commit(&d, "one");
        assert!(untouched(&d));
        fs::write(d.join(SET_UP), &first).unwrap();
        assert!(untouched(&d));
        fs::write(d.join("new"), "").unwrap();
        assert!(!untouched(&d), "a file of the player's own");
        fs::remove_file(d.join("new")).unwrap();
        commit(&d, "a fix");
        assert!(!untouched(&d), "a commit only the reflog would keep");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn python_may_be_in_a_folder_with_spaces() {
        let d = folder("py thon");
        let exe = d.join("python.exe");
        fs::write(&exe, "").unwrap();
        let exe = exe.to_str().unwrap();
        assert_eq!(python(exe), Some((exe, vec![])));
        assert_eq!(python("py -3.12"), Some(("py", vec!["-3.12"])));
        assert_eq!(python(" "), None);
        fs::remove_dir_all(&d).unwrap();
    }
}
