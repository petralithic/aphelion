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
//!   Linux `lib/compat/` has the one for processors without AVX2. `games/` in each folder has the
//!   one without A Crack in Time's own part, which every other game is built with.
//! - `sdk/`: headers, CMake packages and libraries of what the game links (SDL2, the Vulkan
//!   loader and headers, MoltenVK, glslang, SPIRV-Tools).
//! - `hle/ppu_hle_nids.cpp`: the firmware import table, generated from Perihelion.
//! - `android/` (optional): the engine and libaphelion_files.so built for Android, for
//!   `aphelion build --android`, whose pinned sources sit under `source/games/acit/tools`.
//!
//! In a checkout of the repository the checkout is the kit: the tools are built with cargo
//! (as the pipeline did), CMake builds the engine, and the libraries come from the system.

use super::{Code, Error, Result};
use aphelion_games::{ACIT, Game};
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

fn no_compat() -> Error {
    Error::coded(
        Code::Processor,
        "this computer's processor has no AVX2, and this release has no engine for such \
         processors: use a newer release",
    )
}

fn exe_name(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

const TOOLS: [&str; 7] = [
    "patch-lift",
    "lift-spu-jobs",
    "lift-stamp",
    "prepare-game-host",
    "check-lift-hooks",
    "lift-libsre",
    "pipeline",
];

impl Kit {
    /// A kit whose libraries come from `sdk` alone, for tests.
    #[cfg(test)]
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

    /// `game`'s description (`game.toml` and its lists); A Crack in Time's is [`Self::source`].
    pub fn game(&self, game: &Game) -> PathBuf {
        self.root.join("games").join(game.id)
    }

    /// The engine to link `game` with, for processors without AVX2 when `compat`. `None` in a
    /// checkout, whose CMake builds it.
    pub fn engine_for(&self, game: &Game, compat: bool) -> Result<Option<PathBuf>> {
        let Some(standard) = &self.engine_lib else {
            return Ok(None);
        };
        let lib = if compat {
            self.compat_lib.as_ref().ok_or_else(no_compat)?
        } else {
            standard
        };
        Ok(Some(if game.id == ACIT.id {
            lib.clone()
        } else {
            lib.with_file_name("games").join("libaphelion_engine.a")
        }))
    }

    /// Whether this kit can build `game` on this computer's system, for a processor without
    /// AVX2 when `compat`; the error says why not.
    pub fn check(&self, game: &Game, compat: bool) -> Result<()> {
        let missing = || {
            Error::coded(
                Code::NoGame,
                format!("this build kit can't make {}", game.name),
            )
        };
        if game.id != ACIT.id && !self.game(game).join("game.toml").is_file() {
            return Err(missing());
        }
        match self.engine_for(game, compat)? {
            Some(lib) if !lib.is_file() => {
                // The game is in the kit; only its engine for old processors isn't.
                let usual = self.engine_for(game, false)?;
                Err(if compat && usual.is_some_and(|l| l.is_file()) {
                    no_compat()
                } else {
                    missing()
                })
            }
            _ => Ok(()),
        }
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
            return Err(Error::coded(
                Code::Kit,
                format!(
                    "the build kit at {} is incomplete ({} is missing): unpack the release again",
                    dir.display(),
                    missing.display()
                ),
            ));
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
        Err(Error::coded(
            Code::Kit,
            "no build kit found: run the `aphelion` from an unpacked release (it has kit/ \
             beside it), or pass --kit DIR",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aphelion_games::NEXUS;
    use std::fs;

    #[test]
    fn makes_what_it_has_the_engine_for() {
        let dir = env::temp_dir().join(format!("aph-kit-makes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let put = |name: &str| {
            let p = dir.join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"").unwrap();
        };
        let kit = |compat: bool| Kit {
            root: dir.join("source"),
            engine_lib: Some(dir.join("lib/libaphelion_engine.a")),
            compat_lib: compat.then(|| dir.join("lib/compat/libaphelion_engine.a")),
            ..Kit::with_sdk(dir.join("sdk"))
        };
        let why = |k: &Kit, game, compat| k.check(game, compat).err().map(|e| e.code());
        put("lib/libaphelion_engine.a");
        put("lib/compat/libaphelion_engine.a");
        // A Crack in Time alone.
        assert_eq!(why(&kit(true), &ACIT, false), None);
        assert_eq!(why(&kit(true), &ACIT, true), None);
        assert_eq!(why(&kit(false), &ACIT, true), Some(Code::Processor));
        assert_eq!(why(&kit(true), &NEXUS, false), Some(Code::NoGame));
        put("source/games/nexus/game.toml");
        assert_eq!(why(&kit(true), &NEXUS, false), Some(Code::NoGame));
        assert_eq!(why(&kit(true), &NEXUS, true), Some(Code::NoGame));
        // Only the usual engine.
        put("lib/games/libaphelion_engine.a");
        assert_eq!(why(&kit(true), &NEXUS, false), None);
        assert_eq!(why(&kit(true), &NEXUS, true), Some(Code::Processor));
        assert_eq!(why(&kit(false), &NEXUS, true), Some(Code::Processor));
        put("lib/compat/games/libaphelion_engine.a");
        assert_eq!(why(&kit(true), &NEXUS, true), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
