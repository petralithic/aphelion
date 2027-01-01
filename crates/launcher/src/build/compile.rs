//! The compile: CMake and Ninja over `games/acit/game` with the lift, then the game binary
//! with the libraries it loads put beside it, and one run to see that it starts.

use super::exec;
use super::kit::Kit;
use super::lift::Lifted;
use super::progress::Progress;
use super::toolchain::Toolchain;
use super::{Error, Result};
use aphelion_games::{ACIT, Game};
use std::collections::{BTreeSet, VecDeque};
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Memory allowed per compile process, and what the rest of the machine keeps, this build's own
/// half a GiB included. The largest lifted files peak at 1.6 GiB for x86-64 with zig and at
/// 0.6 GiB on the Mac: an 8 GiB machine (7.8 GiB as the system counts it) compiles three
/// files at a time and 16 GiB eight.
const GIB: u64 = 1 << 30;
const PER_JOB: u64 = 3 * GIB / 2;
const RESERVED: u64 = 3 * GIB;

/// One compile process per core, as Ninja would run, but no more than memory holds: Ninja's
/// own default is cores + 2, whatever the memory.
/// Unknown memory keeps the core count.
fn default_jobs(cores: usize, memory: Option<u64>) -> usize {
    let by_memory = memory.map_or(usize::MAX, |m| {
        usize::try_from(m.saturating_sub(RESERVED) / PER_JOB).unwrap_or(usize::MAX)
    });
    cores.min(by_memory).max(1)
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, std::num::NonZero::get)
}

/// Physical memory in bytes.
#[cfg(target_os = "macos")]
fn memory_bytes() -> Option<u64> {
    let mut v: u64 = 0;
    let mut len = size_of::<u64>();
    // SAFETY: a NUL-terminated name and an out-buffer of `len` bytes.
    let r = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut v).cast(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (r == 0 && v > 0).then_some(v)
}

/// Physical memory in bytes.
#[cfg(all(unix, not(target_os = "macos")))]
fn memory_bytes() -> Option<u64> {
    // SAFETY: plain queries.
    let (pages, size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    let (pages, size) = (u64::try_from(pages).ok()?, u64::try_from(size).ok()?);
    pages.checked_mul(size).filter(|&m| m > 0)
}

/// Physical memory in bytes.
#[cfg(windows)]
fn memory_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: a zeroed plain-data struct with its length set, as the call wants.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = u32::try_from(size_of::<MEMORYSTATUSEX>()).unwrap_or(0);
    // SAFETY: as above.
    (unsafe { GlobalMemoryStatusEx(&raw mut m) } != 0 && m.ullTotalPhys > 0)
        .then_some(m.ullTotalPhys)
}

/// Libraries copied into the bundle and still to relink: (the copy, where it came from).
type Queue = VecDeque<(PathBuf, PathBuf)>;

/// zig as the C and C++ compiler (Linux and Windows): a toolchain file and `ar`/`ranlib`
/// wrappers in the build tree.
fn zig_toolchain(zig: &Path, build: &Path) -> Result<PathBuf> {
    fs::create_dir_all(build).map_err(|e| Error::io(build, &e))?;
    let z = zig.display().to_string().replace('\\', "/");
    let mut wrappers = String::new();
    for tool in ["ar", "ranlib"] {
        let (name, body) = if cfg!(windows) {
            (format!("zig-{tool}.cmd"), format!("@\"{z}\" {tool} %*\r\n"))
        } else {
            (
                format!("zig-{tool}"),
                format!("#!/bin/sh\nexec \"{z}\" {tool} \"$@\"\n"),
            )
        };
        let path = build.join(&name);
        fs::write(&path, body).map_err(|e| Error::io(&path, &e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
        wrappers.push_str(&format!(
            "set(CMAKE_{} \"{}\")\n",
            tool.to_uppercase(),
            path.display().to_string().replace('\\', "/")
        ));
    }
    let file = build.join("zig-toolchain.cmake");
    fs::write(
        &file,
        format!(
            "# Written by aphelion build: zig's clang as the compiler.\n\
             set(CMAKE_C_COMPILER \"{z}\" cc)\nset(CMAKE_CXX_COMPILER \"{z}\" c++)\n{wrappers}"
        ),
    )
    .map_err(|e| Error::io(&file, &e))?;
    Ok(file)
}

/// The CMake project to configure. Windows: windows/ (sdl2-compat and SDL3 from tools/, their
/// DLLs copied beside the exe), with its zig toolchain file. Linux: linux/ when the kit carries
/// glslang's and the Vulkan headers' sources (a release kit), else game/ with them installed.
/// macOS: game/, with the kit's SDK.
fn project(source: &Path) -> PathBuf {
    if cfg!(windows) {
        source.join("windows")
    } else if cfg!(target_os = "linux")
        && source.join("linux/CMakeLists.txt").is_file()
        && source.join("tools/glslang-src/CMakeLists.txt").is_file()
    {
        source.join("linux")
    } else {
        source.join("game")
    }
}

/// Whether this computer's processor needs the build for x86-64 without AVX2, FMA, BMI2 and what came with
/// them (the engine's cpu_check.rs asks for the same). `APH_CPU_COMPAT=1` makes that build anyway.
pub fn needs_compat() -> bool {
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    {
        env::var_os("APH_CPU_COMPAT").is_some_and(|v| v == "1")
            || !(std::is_x86_feature_detected!("avx2")
                && std::is_x86_feature_detected!("fma")
                && std::is_x86_feature_detected!("bmi2")
                && std::is_x86_feature_detected!("bmi1")
                && std::is_x86_feature_detected!("lzcnt")
                && std::is_x86_feature_detected!("movbe")
                && std::is_x86_feature_detected!("f16c"))
    }
    #[cfg(not(all(target_arch = "x86_64", any(windows, target_os = "linux"))))]
    false
}

/// The engine library to link and CMake's switch for it. The prebuilt engine checks the
/// processor as the game starts, so the game's older-CPU build needs the engine built for it.
fn engine_args(kit: &Kit, game: &Game, compat: bool) -> Result<Vec<String>> {
    let mut args = vec![format!(
        "-DAPH_CPU_COMPAT={}",
        if compat { "ON" } else { "OFF" }
    )];
    // A checkout has none: CMake builds the engine itself.
    if let Some(lib) = kit.engine_for(game, compat)? {
        args.push(format!("-DAPH_ENGINE_LIB={}", lib.display()));
    }
    Ok(args)
}

/// `[12/3456] ...`: Ninja's step count.
pub fn ninja_step(line: &str) -> Option<(u64, u64)> {
    let rest = line.strip_prefix('[')?;
    let (count, _) = rest.split_once(']')?;
    let (n, m) = count.split_once('/')?;
    Some((n.trim().parse().ok()?, m.trim().parse().ok()?))
}

/// The link's part of the compile stage, in percent. The Mac's makes the machine code of the
/// whole game (ThinLTO): 90 s on an M1 Pro after 44 s of compiling. The others only put the
/// files together.
const LINK: f64 = if cfg!(target_os = "macos") { 65.0 } else { 5.0 };

/// How far the compile stage is, from Ninja's step count. The link is among the last steps and
/// says nothing while it runs, so it is shown moving at the speed the files went.
struct Compiled {
    start: Instant,
    /// The last step's count, total and time.
    last: (u64, u64, Instant),
    /// The furthest it was said to be, of this total: a small step after the link isn't a step
    /// back.
    shown: f64,
}

impl Compiled {
    const CONFIGURED: f64 = 2.0;
    const FILES: f64 = 100.0 - Self::CONFIGURED - LINK;
    /// With this many steps left, a silence is the link.
    const LAST_STEPS: u64 = 4;
    /// Ninja's own steps (looking for new files, configuring again) count to two.
    const FEW: u64 = 20;

    const fn new(start: Instant) -> Self {
        Self {
            start,
            last: (0, 0, start),
            shown: 0.0,
        }
    }

    /// Step `n` of `m` is done.
    fn step(&mut self, n: u64, m: u64, now: Instant) -> f64 {
        if m != self.last.1 {
            self.shown = 0.0;
        }
        self.last = (n, m, now);
        if n >= m {
            return 100.0;
        }
        // The link isn't one of the files.
        self.shown = self
            .shown
            .max(Self::CONFIGURED + Self::FILES * n as f64 / (m - 1) as f64);
        self.shown
    }

    /// Nothing was said for a while: how far the link should be, if it runs.
    fn quiet(&mut self, now: Instant) -> Option<f64> {
        let (n, m, since) = self.last;
        if m < Self::FEW || n >= m || m - n > Self::LAST_STEPS {
            return None;
        }
        let files = since.duration_since(self.start).as_secs_f64();
        let takes = (files * LINK / Self::FILES).max(1.0);
        let done = now.duration_since(since).as_secs_f64() / takes;
        self.shown = self.shown.max(100.0 - LINK + LINK * done.min(0.95));
        Some(self.shown)
    }
}

/// Empties the build folder when Aphelion's folder was moved or renamed since the last build:
/// CMake refuses a cache made elsewhere, and its rules name the old place.
fn forget_if_moved(build: &Path, project: &Path) -> Result<bool> {
    let Ok(cache) = fs::read(build.join("CMakeCache.txt")) else {
        return Ok(false);
    };
    let cache = String::from_utf8_lossy(&cache);
    let same = |name: &str, now: &Path| {
        let was = cache
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(":INTERNAL="));
        // Gone, or another folder: a copy, whose first one is still there.
        was.is_none_or(|was| {
            matches!((fs::canonicalize(was), fs::canonicalize(now)), (Ok(a), Ok(b)) if a == b)
        })
    };
    if same("CMAKE_CACHEFILE_DIR", build) && same("CMAKE_HOME_DIRECTORY", project) {
        return Ok(false);
    }
    fs::remove_dir_all(build).map_err(|e| Error::io(build, &e))?;
    Ok(true)
}

/// Configures and builds; returns the game binary.
pub fn run(
    kit: &Kit,
    game: &Game,
    tools: &Toolchain,
    l: &Lifted,
    jobs: Option<usize>,
    progress: &mut Progress,
) -> Result<PathBuf> {
    let source = kit.source();
    let build = l.out.join("build");
    let project = project(&source);
    if forget_if_moved(&build, &project)? {
        progress
            .log("Aphelion's folder was moved since the last build: compiling everything again");
    }
    let mut c = Command::new(&tools.cmake);
    c.arg("-S")
        .arg(&project)
        .arg("-B")
        .arg(&build)
        .args(["-G", "Ninja", "-DCMAKE_BUILD_TYPE=Release"])
        .arg(format!("-DCMAKE_MAKE_PROGRAM={}", tools.ninja.display()))
        .arg(format!(
            "-DPS3RECOMP_DIR={}",
            source.join("tools/perihelion/ps3recomp").display()
        ))
        .arg(format!("-DRECOMP_DIR={}", l.recomp.display()))
        .arg(format!("-DSPU_DIR={}", l.spu.display()))
        .arg(format!("-DPRX_DIR={}", l.prx.display()))
        .arg(format!("-DHOST_DIR={}", l.host.display()))
        .arg("-DPS3RECOMP_RSX_VULKAN=ON")
        .arg(format!("-DAPH_GAME_PROFILE={}", l.profile))
        .arg(format!("-DAPH_ELF={}", l.elf.display()))
        .arg("-DAPH_PGO=")
        .arg(format!("-DAPH_PGO_DIR={}", l.out.join("pgo").display()))
        .arg(format!("-DAPH_LIFT_TOOLS={}", kit.tools.display()));
    if game.id != ACIT.id {
        c.arg(format!("-DAPH_GAME={}", game.id));
    }
    let compat = needs_compat();
    if compat {
        progress.log("this processor has no AVX2: making the game's build for older processors");
    }
    c.args(engine_args(kit, game, compat)?);
    if let Some(table) = &kit.hle_nids {
        c.arg(format!("-DAPH_HLE_NID_TABLE={}", table.display()));
    }
    match &kit.sdk {
        Some(sdk) => {
            c.arg(format!("-DCMAKE_PREFIX_PATH={}", sdk.display()))
                .arg(format!(
                    "-DPS3RECOMP_VULKAN_INCLUDE_DIR={}",
                    sdk.join("include").display()
                ));
        }
        None => {
            // A checkout: what the pipeline passed.
            let headers = source.join("tools/Vulkan-Headers/include");
            if let Some(dir) = env::var_os("PS3RECOMP_VULKAN_INCLUDE_DIR") {
                c.arg(format!(
                    "-DPS3RECOMP_VULKAN_INCLUDE_DIR={}",
                    dir.to_string_lossy()
                ));
            } else if headers.is_dir() {
                c.arg(format!(
                    "-DPS3RECOMP_VULKAN_INCLUDE_DIR={}",
                    headers.display()
                ));
            }
            if let Some(p) = env::var_os("CMAKE_PREFIX_PATH") {
                c.arg(format!("-DCMAKE_PREFIX_PATH={}", p.to_string_lossy()));
            } else if source.join("tools/sdl2").is_dir() {
                c.arg(format!(
                    "-DCMAKE_PREFIX_PATH={}",
                    source.join("tools/sdl2").display()
                ));
            }
            // sccache, when the developer has it (APH_SCCACHE=0: off).
            if env::var_os("APH_SCCACHE").is_none_or(|v| v != "0")
                && Command::new("sccache").arg("--version").output().is_ok()
            {
                c.args([
                    "-DCMAKE_C_COMPILER_LAUNCHER=sccache",
                    "-DCMAKE_CXX_COMPILER_LAUNCHER=sccache",
                ]);
            }
        }
    }
    if let Some(zig) = &tools.zig {
        if cfg!(windows) {
            c.env("ZIG_EXE", zig).arg(format!(
                "-DCMAKE_TOOLCHAIN_FILE={}",
                source.join("windows/toolchain/zig-windows.cmake").display()
            ));
        } else {
            let file = zig_toolchain(zig, &build)?;
            c.arg(format!("-DCMAKE_TOOLCHAIN_FILE={}", file.display()));
        }
    }
    progress.log("configuring");
    exec::logged("CMake configure", &mut c, progress)?;
    progress.percent(2.0);

    let mut b = Command::new(&tools.cmake);
    b.arg("--build").arg(&build);
    if let Some(zig) = &tools.zig {
        b.env("ZIG_EXE", zig);
    }
    let n = jobs.unwrap_or_else(|| {
        let n = default_jobs(cores(), memory_bytes());
        progress.log(&format!(
            "compiling with {n} processes (--jobs N to change)"
        ));
        n
    });
    b.args(["--parallel", &n.to_string()]);
    let mut done = Compiled::new(Instant::now());
    exec::run_watched("the compile", &mut b, progress, |line, p| {
        let now = Instant::now();
        match line.map(|l| (l, ninja_step(l))) {
            Some((_, Some((n, m)))) if m > 0 => p.percent(done.step(n, m, now)),
            Some((_, Some(_))) => {}
            Some((l, None)) => p.log(l),
            None => {
                if let Some(percent) = done.quiet(now) {
                    p.percent(percent);
                }
            }
        }
    })?;
    let exe = game.exe;
    let names = if cfg!(windows) && compat {
        vec![format!("game/{exe}_compat.exe")]
    } else if cfg!(windows) {
        vec![format!("game/{exe}.exe")]
    } else {
        // The game target's OUTPUT_NAME is in capitals; Linux file names are case sensitive.
        let small = exe.to_lowercase();
        let game = |n: &str| [format!("game/{n}"), n.to_owned()];
        [game(exe), game(&small)].concat()
    };
    let Some(binary) = names.iter().map(|n| build.join(n)).find(|b| b.is_file()) else {
        return Err(Error::msg(format!(
            "the compile finished without {}",
            build.join(&names[0]).display()
        )));
    };
    progress.percent(100.0);
    Ok(binary)
}

/// The name of the game's program in its bundle, without `.exe`: A Crack in Time's has always been
/// `acit`.
pub fn program(game: &Game) -> &'static str {
    if game.id == ACIT.id { "acit" } else { game.exe }
}

/// The program as [`program`] names it in a folder of its own, with the DLLs the build put
/// beside it (Windows: SDL2 and SDL3). Linux builds load SDL2 and Vulkan from the system.
fn bundle_plain(
    name: &str,
    binary: &Path,
    bundle: &Path,
    progress: &mut Progress,
) -> Result<PathBuf> {
    if bundle.exists() {
        fs::remove_dir_all(bundle).map_err(|e| Error::io(bundle, &e))?;
    }
    fs::create_dir_all(bundle).map_err(|e| Error::io(bundle, &e))?;
    let exe = bundle.join(format!("{name}{}", env::consts::EXE_SUFFIX));
    fs::copy(binary, &exe).map_err(|e| Error::io(&exe, &e))?;
    let mut n = 0;
    if let Some(dir) = binary.parent() {
        for e in fs::read_dir(dir).map_err(|e| Error::io(dir, &e))?.flatten() {
            let p = e.path();
            if crate::builds::GAME_DLLS.iter().any(|d| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case(d))
            }) {
                let to = bundle.join(e.file_name());
                fs::copy(&p, &to).map_err(|e| Error::io(&to, &e))?;
                n += 1;
            }
        }
    }
    progress.log(&format!("{n} libraries bundled"));
    Ok(bundle.to_path_buf())
}

fn is_system(dep: &str) -> bool {
    dep.starts_with("/usr/lib/") || dep.starts_with("/System/")
}

fn tool_output(program: &str, args: &[&str], file: &Path) -> Result<String> {
    let out = Command::new(program)
        .args(args)
        .arg(file)
        .output()
        .map_err(|e| Error::msg(format!("couldn't run {program}: {e}")))?;
    if !out.status.success() {
        return Err(Error::msg(format!(
            "{program} {} {} failed: {}",
            args.join(" "),
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The libraries `file` loads (`otool -L`), without its own id.
fn deps(file: &Path) -> Result<Vec<String>> {
    let id = tool_output("otool", &["-D"], file)?;
    let id = id.lines().nth(1).map(str::trim).unwrap_or("");
    Ok(tool_output("otool", &["-L"], file)?
        .lines()
        .skip(1)
        .filter_map(|l| l.trim().split(" (compatibility").next())
        .map(str::trim)
        .filter(|d| !d.is_empty() && *d != id)
        .map(String::from)
        .collect())
}

/// `file`'s LC_RPATH entries.
fn rpaths(file: &Path) -> Result<Vec<String>> {
    let text = tool_output("otool", &["-l"], file)?;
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

fn install_name_tool(args: &[&str], file: &Path) -> Result<()> {
    tool_output("install_name_tool", args, file).map(drop)
}

/// The macOS build in `bundle/`: `acit` and every non-system library it loads (and what they
/// load, and what it dlopen()s: the Vulkan loader, MoltenVK with its ICD file, SDL3 under
/// sdl2-compat) in `bundle/lib`, each named `@rpath/<file>`. Ported from
/// games/acit/mac/macos_dylibs.sh's bundle_dylibs.
pub fn bundle(
    kit: &Kit,
    name: &str,
    binary: &Path,
    bundle: &Path,
    progress: &mut Progress,
) -> Result<PathBuf> {
    if !cfg!(target_os = "macos") {
        return bundle_plain(name, binary, bundle, progress);
    }
    if bundle.exists() {
        fs::remove_dir_all(bundle).map_err(|e| Error::io(bundle, &e))?;
    }
    let lib = bundle.join("lib");
    fs::create_dir_all(&lib).map_err(|e| Error::io(&lib, &e))?;
    let exe = bundle.join(name);
    fs::copy(binary, &exe).map_err(|e| Error::io(&exe, &e))?;
    // Where libraries are looked for: the kit's SDK, else Homebrew's.
    let prefixes: Vec<PathBuf> = kit
        .sdk
        .iter()
        .cloned()
        .chain([PathBuf::from("/opt/homebrew"), PathBuf::from("/usr/local")])
        .collect();
    let find = |name: &str, from: &Path, from_rpaths: &[String]| -> Option<PathBuf> {
        let dir = from.parent()?;
        from_rpaths
            .iter()
            .map(|r| PathBuf::from(r.replace("@loader_path", &dir.to_string_lossy())))
            .chain(std::iter::once(dir.to_path_buf()))
            .chain(prefixes.iter().map(|p| p.join("lib")))
            .map(|d| d.join(name))
            .find(|p| p.is_file())
            .and_then(|p| p.canonicalize().ok())
    };
    // (copy in the bundle, where it came from)
    let mut queue = Queue::new();
    let mut taken = BTreeSet::new();
    let mut take = |name: &str, real: &Path, queue: &mut Queue| -> Result<()> {
        if taken.insert(name.to_string()) {
            let dest = lib.join(name);
            fs::copy(real, &dest).map_err(|e| Error::io(&dest, &e))?;
            let mut perm = fs::metadata(&dest)?.permissions();
            #[allow(
                clippy::permissions_set_readonly_false,
                reason = "install_name_tool rewrites it"
            )]
            perm.set_readonly(false);
            fs::set_permissions(&dest, perm)?;
            queue.push_back((dest, real.to_path_buf()));
        }
        Ok(())
    };
    for (name, as_name) in [
        ("libvulkan.1.dylib", "libvulkan.1.dylib"),
        ("libMoltenVK.dylib", "libMoltenVK.dylib"),
        ("libSDL3.0.dylib", "libSDL3.dylib"),
    ] {
        let real = prefixes
            .iter()
            .map(|p| p.join("lib").join(name))
            .find(|p| p.is_file())
            .ok_or_else(|| {
                Error::msg(format!(
                    "{name} isn't in the SDK (it is loaded at run time)"
                ))
            })?
            .canonicalize()?;
        take(as_name, &real, &mut queue)?;
    }
    let relink = |file: &Path,
                  origin: &Path,
                  queue: &mut Queue,
                  take: &mut dyn FnMut(&str, &Path, &mut Queue) -> Result<()>|
     -> Result<()> {
        let origin_rpaths = rpaths(origin)?;
        for dep in deps(file)? {
            if is_system(&dep) {
                continue;
            }
            let name = dep.rsplit('/').next().unwrap_or(&dep).to_string();
            if !lib.join(&name).is_file() {
                let real = if dep.starts_with('@') {
                    find(&name, origin, &origin_rpaths)
                } else {
                    Path::new(&dep).canonicalize().ok()
                }
                .ok_or_else(|| {
                    Error::msg(format!(
                        "can't find {dep}, which {} loads",
                        origin.display()
                    ))
                })?;
                take(&name, &real, queue)?;
            }
            let wanted = format!("@rpath/{name}");
            if dep != wanted {
                install_name_tool(&["-change", &dep, &wanted], file)?;
            }
        }
        Ok(())
    };
    relink(&exe, binary, &mut queue, &mut take)?;
    while let Some((file, origin)) = queue.pop_front() {
        let name = file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        install_name_tool(&["-id", &format!("@rpath/{name}")], &file)?;
        relink(&file, &origin, &mut queue, &mut take)?;
        for r in rpaths(&file)? {
            install_name_tool(&["-delete_rpath", &r], &file)?;
        }
        install_name_tool(&["-add_rpath", "@loader_path"], &file)?;
    }
    for r in rpaths(&exe)? {
        install_name_tool(&["-delete_rpath", &r], &exe)?;
    }
    install_name_tool(&["-add_rpath", "@executable_path/lib"], &exe)?;

    // MoltenVK's ICD file, pointing at the copy beside it.
    let icd = prefixes
        .iter()
        .map(|p| p.join("etc/vulkan/icd.d/MoltenVK_icd.json"))
        .find(|p| p.is_file())
        .ok_or_else(|| Error::msg("MoltenVK_icd.json isn't in the SDK"))?;
    let text = fs::read_to_string(&icd)?;
    let api = text
        .split("\"api_version\"")
        .nth(1)
        .and_then(|s| s.split('"').nth(1))
        .unwrap_or("1.2.0");
    fs::write(
        lib.join("MoltenVK_icd.json"),
        format!(
            "{{\n    \"file_format_version\": \"1.0.0\",\n    \"ICD\": {{\n        \"library_path\": \"./libMoltenVK.dylib\",\n        \"api_version\": \"{api}\",\n        \"is_portability_driver\": true\n    }}\n}}\n"
        ),
    )?;
    // Ad hoc signatures: install_name_tool invalidated the copies' own.
    let mut dylibs: Vec<PathBuf> = fs::read_dir(&lib)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "dylib"))
        .collect();
    dylibs.sort();
    dylibs.push(exe.clone());
    for f in &dylibs {
        tool_output("codesign", &["--force", "-s", "-"], f)?;
    }
    progress.log(&format!("{} libraries bundled", dylibs.len() - 1));
    Ok(bundle.to_path_buf())
}

/// Runs the game with no arguments: it loads every library, runs its static constructors,
/// prints its usage and exits 2 without opening a window. On Windows see [`smoke_windows`].
pub fn smoke(binary: &Path, progress: &mut Progress) -> Result<()> {
    if cfg!(windows) {
        return smoke_windows(binary, progress);
    }
    let mut child = Command::new(binary)
        .env("PS3RECOMP_VK_WINDOW", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| Error::msg(format!("{} doesn't start: {e}", binary.display())))?;
    // Read as it is written: a pipe holds only so much, and a child that says more than that
    // (loader or driver messages) would wait for a reader and never exit.
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::msg(format!(
                "{} ran for a minute without arguments instead of printing its usage",
                binary.display()
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let stdout = out.join().unwrap_or_default();
    if status.code() == Some(2) && stdout.contains("usage:") {
        progress.log(&format!("{} starts and links", binary.display()));
        Ok(())
    } else {
        Err(Error::msg(format!(
            "{} didn't start cleanly ({}): {}{}",
            binary.display(),
            status,
            stdout,
            err.join().unwrap_or_default()
        )))
    }
}

/// The Windows game without arguments looks for the game beside itself and, not finding it,
/// shows a "Could not find the game" box and waits for a click; its output goes to a log file,
/// not stdout. So the Windows smoke starts its shader prepare instead (`APH_PREPARE=1`: no
/// window, no game), with an empty pipeline list and its settings, log, HDD and caches in a
/// folder of its own: `[prepare]` in the log means it loaded every DLL, ran its static
/// constructors and passed its CPU check ("Vulkan init failed" counts: no GPU is needed to
/// build).
fn smoke_windows(binary: &Path, progress: &mut Progress) -> Result<()> {
    let dir = env::temp_dir().join(format!("aphelion-smoke-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, &e))?;
    let log = dir.join("log.txt");
    let mut cmd = Command::new(binary);
    cmd.env("APH_PREPARE", "1")
        .env("PS3RECOMP_VK_WINDOW", "0")
        .env("APH_LOG_FILE", &log)
        .env("APH_SETTINGS_FILE", dir.join("settings.txt"))
        .env("PS3_HDD0_ROOT", dir.join("dev_hdd0"))
        .env("RSX_SHADER_CACHE", dir.join("shadercache.bin"))
        .env("RSX_PIPELINE_CACHE", dir.join("pipelinecache.bin"))
        .env("RSX_PIPELINE_LIST", dir.join("pipelinelist.bin"))
        .env("RSX_PROGRAM_LIST", dir.join("programlist.bin"))
        .env_remove("APH_CONSOLE")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let result = (|| {
        let mut child = cmd
            .spawn()
            .map_err(|e| Error::msg(format!("{} doesn't start: {e}", binary.display())))?;
        let start = Instant::now();
        let status = loop {
            if let Some(s) = child.try_wait()? {
                break s;
            }
            if start.elapsed() > Duration::from_secs(120) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::msg(format!(
                    "{} ran for two minutes in its shader prepare without finishing (a message \
                     box waiting, such as the CPU check's?)",
                    binary.display()
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.contains("[prepare]") {
            progress.log(&format!("{} starts and links", binary.display()));
            Ok(())
        } else {
            let tail: String = text
                .lines()
                .rev()
                .take(20)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            Err(Error::msg(format!(
                "{} didn't start cleanly ({status}): {tail}",
                binary.display()
            )))
        }
    })();
    let _ = fs::remove_dir_all(&dir);
    result
}

/// Reads a child's pipe to its end on a thread of its own.
fn drain(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut all = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut all);
        }
        String::from_utf8_lossy(&all).into_owned()
    })
}

#[cfg(test)]
mod tests {
    /// A player who renamed Aphelion's folder could never build again.
    #[test]
    fn a_moved_folder_builds_from_the_start() {
        use super::forget_if_moved;
        let d = std::env::temp_dir().join(format!("aph-moved-été-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let (old, new) = (d.join("1.0"), d.join("1.1"));
        fs::create_dir_all(old.join("build")).unwrap();
        fs::create_dir_all(old.join("source")).unwrap();
        let moved = |at: &Path| forget_if_moved(&at.join("build"), &at.join("source")).unwrap();
        assert!(!moved(&old), "nothing built yet");
        let slashes = |p: PathBuf| p.display().to_string().replace('\\', "/");
        let cache = format!(
            "# made by CMake\nCMAKE_CACHEFILE_DIR:INTERNAL={}\nCMAKE_HOME_DIRECTORY:INTERNAL={}\n",
            slashes(old.join("build")),
            slashes(old.join("source"))
        );
        fs::write(old.join("build/CMakeCache.txt"), cache).unwrap();
        assert!(!moved(&old), "where it was");
        fs::rename(&old, &new).unwrap();
        fs::create_dir_all(old.join("build")).unwrap();
        fs::create_dir_all(old.join("source")).unwrap();
        assert!(moved(&new), "a copy");
        assert!(!new.join("build").exists() && new.join("source").is_dir());
        fs::remove_dir_all(&d).unwrap();
    }

    /// The older-CPU game linked with the standard engine refused the very processors it was
    /// built for.
    #[test]
    fn the_older_cpu_build_gets_its_own_engine() {
        use super::{Kit, engine_args};
        let mut kit = Kit::with_sdk("sdk".into());
        assert_eq!(
            engine_args(&kit, &ACIT, true).unwrap(),
            ["-DAPH_CPU_COMPAT=ON"]
        );
        kit.engine_lib = Some("lib/e.a".into());
        assert_eq!(
            engine_args(&kit, &ACIT, false).unwrap(),
            ["-DAPH_CPU_COMPAT=OFF", "-DAPH_ENGINE_LIB=lib/e.a"]
        );
        assert!(engine_args(&kit, &ACIT, true).is_err(), "an older release");
        kit.compat_lib = Some("lib/compat/e.a".into());
        assert_eq!(
            engine_args(&kit, &ACIT, true).unwrap(),
            ["-DAPH_CPU_COMPAT=ON", "-DAPH_ENGINE_LIB=lib/compat/e.a"]
        );
    }

    #[test]
    fn jobs_follow_cores_and_memory() {
        use super::{GIB, default_jobs};
        assert_eq!(default_jobs(8, Some(8 * GIB)), 3);
        assert_eq!(default_jobs(9, Some(8_392_671_232)), 3);
        assert_eq!(default_jobs(10, Some(16 * GIB)), 8);
        assert_eq!(default_jobs(32, Some(32 * GIB)), 19);
        assert_eq!(default_jobs(4, Some(64 * GIB)), 4);
        assert_eq!(default_jobs(16, Some(2 * GIB)), 1);
        assert_eq!(default_jobs(6, None), 6);
        assert!(super::memory_bytes().is_some_and(|m| m >= GIB));
    }

    use super::*;

    #[test]
    fn reads_ninja_steps() {
        assert_eq!(
            ninja_step("[12/3456] Building C object x.o"),
            Some((12, 3456))
        );
        assert_eq!(ninja_step("-- Configuring done"), None);
    }

    /// The link was the last hundredth, so a Mac's build sat at 99% for a minute and a half.
    #[test]
    fn the_link_has_its_own_part_of_the_bar() {
        use super::{Compiled, LINK};
        let start = Instant::now();
        let at = |s: u64| start + std::time::Duration::from_secs(s);
        let mut c = Compiled::new(start);
        assert!((c.step(0, 101, at(1)) - 2.0).abs() < 1e-9);
        assert!(c.quiet(at(5)).is_none(), "files are still compiling");
        c.step(60, 101, at(20));
        assert!(c.quiet(at(25)).is_none(), "one slow file");
        // Something small can come after the link, and is no step back.
        let mut early = Compiled::new(start);
        early.step(99, 101, at(40));
        let link = early.quiet(at(60)).unwrap();
        assert!((early.step(100, 101, at(61)) - link).abs() < 1e-9);
        assert!(early.step(1, 300, at(62)) < link, "a new count");
        let files = c.step(100, 101, at(40));
        assert!((files - (100.0 - LINK)).abs() < 1e-9, "{files}");
        let (a, b) = (c.quiet(at(41)).unwrap(), c.quiet(at(42)).unwrap());
        assert!(files < a && a < b && b < 100.0, "{files} {a} {b}");
        assert!(c.quiet(at(4000)).unwrap() < 100.0);
        assert!((c.step(101, 101, at(130)) - 100.0).abs() < 1e-9);
        assert!(c.quiet(at(135)).is_none(), "done");
        // Nothing but the link left to do, and Ninja configuring again.
        let mut c = Compiled::new(start);
        assert!((c.step(1, 1, at(1)) - 100.0).abs() < 1e-9);
        c.step(1, 2, at(1));
        assert!(c.quiet(at(9)).is_none());
    }

    /// More output than a pipe holds must not stall the check.
    #[cfg(unix)]
    #[test]
    fn a_talkative_program_still_starts() {
        use std::os::unix::fs::PermissionsExt;
        let p = std::env::temp_dir().join(format!("aph-smoke-{}.sh", std::process::id()));
        fs::write(
            &p,
            "#!/bin/sh\nhead -c 300000 /dev/zero | tr '\\0' x >&2\necho usage: acit\nexit 2\n",
        )
        .unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        let start = Instant::now();
        smoke(&p, &mut Progress::new(false)).unwrap();
        assert!(start.elapsed() < Duration::from_secs(30));
        fs::remove_file(&p).unwrap();
    }

    /// Libraries from an SDK whose path has spaces in it (any folder, like "~/Aphelion libs",
    /// naming each other by absolute path) are bundled, nothing points outside the bundle
    /// afterwards, and the program still runs with the SDK gone. Ported from
    /// games/acit/tests/test_macos_dylibs.py, which checked macos_dylibs.sh the same way.
    #[cfg(target_os = "macos")]
    #[test]
    fn bundles_from_an_sdk_with_spaces() {
        let run = |args: &[&str]| {
            let o = Command::new(args[0]).args(&args[1..]).output().unwrap();
            assert!(o.status.success(), "{args:?}: {o:?}");
        };
        let d = std::env::temp_dir().join(format!("aph-bundle-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let sdk = d.join("my libs/prefix with space");
        let lib = sdk.join("lib");
        fs::create_dir_all(&lib).unwrap();
        let s = |p: &Path| p.to_str().unwrap().to_owned();
        let src = |name: &str, text: &str| {
            let p = d.join(name);
            fs::write(&p, text).unwrap();
            s(&p)
        };
        let dylib = |name: &str, source: &str, extra: &[String]| {
            let out = s(&lib.join(name));
            let mut a = vec![
                "clang",
                "-dynamiclib",
                "-o",
                &out,
                "-install_name",
                &out,
                source,
            ];
            a.extend(extra.iter().map(String::as_str));
            run(&a);
        };
        let foo = src("foo.c", "int foo(void) { return 40; }\n");
        let bar = src(
            "bar.c",
            "int foo(void);\nint bar(void) { return foo() + 2; }\n",
        );
        let empty = src("empty.c", "int empty(void) { return 0; }\n");
        dylib("libfoo.dylib", &foo, &[]);
        dylib("libbar.dylib", &bar, &[s(&lib.join("libfoo.dylib"))]);
        // What bundle always takes: the Vulkan loader, MoltenVK with its ICD file, SDL3.
        for name in ["libvulkan.1.dylib", "libMoltenVK.dylib", "libSDL3.0.dylib"] {
            dylib(name, &empty, &[]);
        }
        let icd = sdk.join("etc/vulkan/icd.d");
        fs::create_dir_all(&icd).unwrap();
        fs::write(
            icd.join("MoltenVK_icd.json"),
            "{\"api_version\" : \"1.4.0\"}",
        )
        .unwrap();
        let main = src(
            "main.c",
            "#include <stdio.h>\nint bar(void);\nint main(void) { printf(\"%d\\n\", bar()); return 0; }\n",
        );
        let app = d.join("app dir");
        fs::create_dir_all(&app).unwrap();
        let exe = s(&app.join("main"));
        run(&[
            "clang",
            "-o",
            &exe,
            &main,
            &s(&lib.join("libbar.dylib")),
            "-Wl,-headerpad_max_install_names",
        ]);
        let kit = Kit::with_sdk(sdk.clone());
        let out = bundle(
            &kit,
            "acit",
            Path::new(&exe),
            &app.join("bundle"),
            &mut Progress::new(true),
        )
        .unwrap();
        let lib_dir = out.join("lib");
        assert!(lib_dir.join("libfoo.dylib").is_file() && lib_dir.join("libbar.dylib").is_file());
        let mut files = vec![out.join("acit")];
        files.extend(
            fs::read_dir(&lib_dir)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "dylib")),
        );
        for f in &files {
            for dep in deps(f).unwrap() {
                assert!(
                    is_system(&dep) || dep.starts_with("@rpath/"),
                    "{} still points outside the bundle: {dep}",
                    f.display()
                );
            }
        }
        fs::remove_dir_all(d.join("my libs")).unwrap(); // only the bundle is left
        let o = Command::new(out.join("acit")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "42", "{o:?}");
        fs::remove_dir_all(&d).unwrap();
    }
}
