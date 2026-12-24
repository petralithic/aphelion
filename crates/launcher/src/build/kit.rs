//! The build kit: everything `aphelion build` compiles from besides the player's game data.
//!
//! A release ships it as `kit/` beside `aphelion` (acit-lift `package-macos`):
//!
//! - `source/`: the repository's files the build reads, laid out as in the repository
//!   (`games/acit` with Perihelion's runtime at `games/acit/tools/perihelion`, and the
//!   engine's C headers under `crates/`). No game files: those come from the player.
//! - `bin/`: the acit-lift tools (patch-lift, lift-spu-jobs, lift-stamp, prepare-game-host,
//!   check-lift-hooks, lift-libsre), built for the host.
//! - `lib/libaphelion_engine.a`: the engine (crates/engine), so no Rust is needed; on Windows and
//!   Linux `lib/compat/` has the one for processors without AVX2.
//! - `sdk/`: headers, CMake packages and libraries of what the game links (SDL2, the Vulkan
//!   loader and headers, MoltenVK, glslang, SPIRV-Tools).
//! - `hle/ppu_hle_nids.cpp`: the firmware import table, generated from Perihelion.
//! - `android/` (optional): the engine and libaphelion_files.so built for Android, for
//!   `aphelion build --android`, whose pinned sources sit under `source/games/acit/tools`.
//!
//! In a checkout of the repository the checkout is the kit: the tools are built with cargo
//! (as the pipeline did), CMake builds the engine, and the libraries come from the system.

use super::{Error, Result};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Kit {
    /// Repository-shaped root: `games/acit` and `crates/` under it.
    pub root: PathBuf,
    pub tools: PathBuf,
    pub engine_lib: Option<PathBuf>,
    /// The engine for x86-64 processors without AVX2 (a Windows or Linux release kit's).
    pub compat_lib: Option<PathBuf>,
    pub sdk: Option<PathBuf>,
    pub hle_nids: Option<PathBuf>,
    /// A release kit's prebuilt Android libraries (`android/`), if it has them.
    android: Option<PathBuf>,
}

fn exe_name(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

const TOOLS: [&str; 6] = [
    "patch-lift",
    "lift-spu-jobs",
    "lift-stamp",
    "prepare-game-host",
    "check-lift-hooks",
    "lift-libsre",
];

impl Kit {
    /// A kit whose libraries come from `sdk` alone, for tests of the bundling.
    #[cfg(test)]
    #[cfg_attr(
        not(target_os = "macos"),
        allow(dead_code, reason = "the Mac bundle's tests")
    )]
    pub fn with_sdk(sdk: PathBuf) -> Self {
        Self {
            root: PathBuf::new(),
            tools: PathBuf::new(),
            engine_lib: None,
            compat_lib: None,
            sdk: Some(sdk),
            hle_nids: None,
            android: None,
        }
    }

    pub fn source(&self) -> PathBuf {
        self.root.join("games/acit")
    }

    /// The prebuilt Android engine and libaphelion_files.so (a release kit's); a checkout
    /// builds them with cargo.
    pub fn android_libs(&self) -> Option<&Path> {
        self.android.as_deref()
    }

    pub fn tool(&self, name: &str) -> PathBuf {
        self.tools.join(exe_name(name))
    }

    /// The engine library built for another target (`aphelion build --ios`): a release kit
    /// keeps one per Rust target in `lib/<target>/`; a checkout builds it with cargo (`None`).
    pub fn engine_lib_for(&self, triple: &str) -> Result<Option<PathBuf>> {
        let Some(host) = &self.engine_lib else {
            return Ok(None);
        };
        let lib = host
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(triple)
            .join("libaphelion_engine.a");
        if lib.is_file() {
            Ok(Some(lib))
        } else {
            Err(Error::msg(format!(
                "this build kit has no engine library for {triple} ({} is missing): use a \
                 release that includes iOS, or build from a checkout of the repository",
                lib.display()
            )))
        }
    }

    pub fn describe(&self) -> String {
        format!(
            "{} ({})",
            self.root.display(),
            if self.engine_lib.is_some() {
                "release kit"
            } else {
                "repository checkout"
            }
        )
    }

    /// A release kit at `dir` (`dir/source`, `dir/bin`...).
    fn release(dir: &Path) -> Result<Self> {
        let k = Self {
            root: dir.join("source"),
            tools: dir.join("bin"),
            // Windows builds with zig (Rust's *-windows-gnullvm): a .a there too.
            engine_lib: Some(dir.join("lib/libaphelion_engine.a")),
            compat_lib: Some(dir.join("lib/compat/libaphelion_engine.a")).filter(|l| l.is_file()),
            sdk: Some(dir.join("sdk")),
            hle_nids: Some(dir.join("hle/ppu_hle_nids.cpp")),
            android: Some(dir.join("android")).filter(|a| a.join("libaphelion_engine.a").is_file()),
        };
        let mut need: Vec<PathBuf> = TOOLS.iter().map(|t| k.tool(t)).collect();
        need.push(k.source().join("game/CMakeLists.txt"));
        need.extend(k.engine_lib.clone());
        need.extend(k.hle_nids.clone());
        if let Some(missing) = need.iter().find(|p| !p.exists()) {
            return Err(Error::msg(format!(
                "the build kit at {} is incomplete ({} is missing): unpack the release again",
                dir.display(),
                missing.display()
            )));
        }
        Ok(k)
    }

    /// The checkout at `root`, building its acit-lift tools with cargo.
    fn checkout(root: &Path) -> Result<Self> {
        let source = root.join("games/acit");
        let runtime = source.join("tools/perihelion/ps3recomp");
        if !runtime.is_dir() {
            return Err(Error::msg(format!(
                "no Perihelion checkout at {}: run acit-lift's `setup` (macOS, Windows), or check out Perihelion at perihelion.rev there",
                runtime.parent().unwrap_or(&runtime).display()
            )));
        }
        let manifest = source.join("rust/acit-lift/Cargo.toml");
        let target = env::var_os("APH_LIFT_TARGET")
            .map_or_else(|| source.join("rust/acit-lift/target"), PathBuf::from);
        let status = Command::new("cargo")
            .args(["build", "--release", "--quiet", "--manifest-path"])
            .arg(&manifest)
            .arg("--target-dir")
            .arg(&target)
            .status()
            .map_err(|e| {
                Error::msg(format!(
                    "building the acit-lift tools in a checkout needs cargo ({e}); a release \
                     ships them in kit/bin"
                ))
            })?;
        if !status.success() {
            return Err(Error::msg(format!(
                "building {} failed ({status})",
                manifest.display()
            )));
        }
        Ok(Self {
            root: root.to_path_buf(),
            tools: target.join("release"),
            engine_lib: None,
            compat_lib: None,
            sdk: None,
            hle_nids: None,
            android: None,
        })
    }

    /// `--kit DIR`, `APHELION_KIT`, `kit/` beside (or one up from) the running `aphelion`,
    /// else the repository checkout it runs from.
    pub fn find(explicit: Option<&Path>) -> Result<Self> {
        let is_checkout = |d: &Path| d.join("games/acit/BUILDING.md").is_file();
        let pick = |d: &Path| {
            if is_checkout(d) {
                Self::checkout(d)
            } else {
                Self::release(d)
            }
        };
        if let Some(d) = explicit {
            return pick(d);
        }
        if let Some(d) = env::var_os("APHELION_KIT").filter(|d| !d.is_empty()) {
            return pick(Path::new(&d));
        }
        let exe = env::current_exe()?;
        let dir = exe.parent().unwrap_or(Path::new("."));
        for d in [dir.join("kit"), dir.join("../kit")] {
            if d.join("bin").is_dir() {
                return Self::release(&d);
            }
        }
        if let Some(root) = dir.ancestors().find(|d| is_checkout(d)) {
            return Self::checkout(root);
        }
        let cwd = env::current_dir()?;
        if let Some(root) = cwd.ancestors().find(|d| is_checkout(d)) {
            return Self::checkout(root);
        }
        Err(Error::msg(
            "no build kit found: run the `aphelion` from an unpacked release (it has kit/ \
             beside it), or pass --kit DIR",
        ))
    }
}
