//! android-build: the Android APK from a lifted game, on macOS, Linux or Windows.
//!
//! `android-build setup [--root DIR] [--reset]` fetches the pinned sources the Android build
//! needs into tools/: the runtime as tools/perihelion-android (Perihelion at perihelion.rev, the
//! desktop runtime's pin, with patches/ps3recomp-android.patch on its ps3recomp/, so
//! tools/perihelion stays the desktop runtime),
//! SDL3 with patches/sdl3-android.patch, sdl2-compat (the SDL2 API the runtime calls, on SDL3)
//! with patches/sdl2-compat-android.patch, Vulkan-Headers, glslang and zlib. Safe to run again: a
//! changed patch is put in afresh. Edits of your own in those two checkouts stop it; --reset
//! throws them away.
//!
//! `android-build patch [--root DIR]` writes patches/ps3recomp-android.patch again from
//! tools/perihelion-android/ps3recomp: everything there that differs from the pin.
//! Then setup knows the new patch as its own.
//!
//! `android-build check [--root DIR] [--rev REV]` says whether perihelion.rev holds a commit,
//! the perihelion-runtime revs in crates/engine and crates/lifted-replay equal it, and
//! patches/ps3recomp-android.patch still applies to it, without the NDK, a checkout or a build: a pin bump that
//! moves code the patch touches fails here instead of an hour into an Android build. It reads
//! the pinned tree from any Perihelion clone under tools/, else fetches that one commit into
//! tools/perihelion-check. With --rev the three files are read from that commit, not the
//! disk. The pre-push hook runs it on the pushed commit when a push changes any of them.
//!
//! `android-build configure [options]` runs only the native CMake configure (no hook check, a
//! tree of its own under --state), so a toolchain, SDL or CMake problem shows in seconds
//! instead of after the lift. Run it before acit-lift's pipeline.
//!
//! `android-build build [options]` builds libmain.so with CMake and the NDK, packages the APK
//! with Gradle, signs it, and checks it (aapt2, apksigner, zipalign, ELF segment alignment).
//! The APK and its debug symbols land in build-android/artifacts.
//!
//! Options:
//!   --root DIR        the Aphelion checkout (default: the current directory)
//!   --lift DIR        a checkout whose out/BCUS98124-1.20 holds the update 1.20 lift (recomp,
//!                     spu, prx, host; default: --root). acit-lift's pipeline with the update's
//!                     decrypted EBOOT.ELF makes it.
//!   --lifted DIR      the update 1.20 lift itself (recomp, spu, prx, host under it), as
//!                     `aphelion build` keeps it; overrides --lift
//!   --update DIR      the player's update 1.20 (PARAM.SFO and EBOOT.ELF): both go into the APK,
//!                     so the phone needs no import of it. Such an APK is for its owner only and
//!                     says so in its name. An APK to upload or share is made without this.
//!   --files-lib FILE  a prebuilt libaphelion_files.so (a release kit's) instead of cargo, with
//!                     libaphelion_update.so beside it when the kit has one
//!   --sdk DIR         Android SDK (default: ANDROID_HOME, else the usual per-OS place)
//!   --ndk DIR         Android NDK (default: ANDROID_NDK_HOME, else the newest under SDK/ndk)
//!   --state DIR       native objects and Gradle state (default: ROOT/build-android)
//!   --jobs N          compile jobs (default: CMake's)
//!   --app-id ID       application id (default: app/build.gradle.kts's). A different id installs
//!                     beside another copy instead of over it.
//!   --app-name NAME   the name under the launcher icon (default: Aphelion), so a copy beside
//!                     another can be told apart.
//!   --keystore FILE   signing key (default: android/acit-independent.keystore, made on the
//!                     first build, never committed). An APK installs over another only when
//!                     both carry the same key.
//!   --game-file       make the player's game file (libmain.so and, with --update, the update) for
//!                     the public app instead of an APK: needs the NDK alone. It holds the game's
//!                     program, so it is for its owner only and says so in its name.
//!   --public-app      the public app: everything but the game's program, which it takes from a
//!                     game file. Nothing of the game is in it, so it may be shared.
//!   --native-only     stop after libmain.so;  --package-only: skip the native build
//!   -D NAME=VALUE     passed to CMake as is
//!
//! Exit codes: 0 done, 1 a step failed (for `check`: a file disagrees), 2 bad arguments,
//! 3 `check` could not find out (no Git, no network, a file it could not read).

use acit_lift::host::{pin_text, runtime_pin};
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

type Result<T> = std::result::Result<T, String>;

const RUNTIME_REPO: &str = "petralithic/perihelion";
/// The launcher's own libraries in the APK.
const FILES_LIB: &str = "libaphelion_files.so";
const UPDATE_LIB: &str = "libaphelion_update.so";
/// The runtime's folder in the Perihelion checkout; the Android patch's paths are relative to it.
const RUNTIME_SUBDIR: &str = "ps3recomp";
const ANDROID_PATCH: &str = "patches/ps3recomp-android.patch";
/// The update 1.20 lift's tree under games/acit (the only version Aphelion plays).
const PROFILE_DIR: &str = "out/BCUS98124-1.20";
/// Each pinned checkout's own patch.
const PIN_PATCHES: &[(&str, &str)] = &[
    ("SDL3-src", "patches/sdl3-android.patch"),
    ("sdl2-compat-src", "patches/sdl2-compat-android.patch"),
];
const PINS: &[(&str, &str, &str)] = &[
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
        "4efb4a0d95e8187a77f2574d197e6843e483c5bf", // release-3.4.22
    ),
    (
        "sdl2-compat-src",
        "libsdl-org/sdl2-compat",
        "e4df8a55f20da762290a78c2bbe8f8d89d01486a", // release-2.32.74
    ),
];
/// Marks a checkout whose changes are only the listed patches, with their hash.
const STAMP: &str = ".acit-patches";

fn run(cmd: &mut Command) -> Result<()> {
    let shown = format!("{cmd:?}");
    let status = cmd.status().map_err(|e| format!("{shown}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{shown} failed ({status})"))
    }
}

fn output(cmd: &mut Command) -> Result<String> {
    let shown = format!("{cmd:?}");
    let out = cmd.output().map_err(|e| format!("{shown}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{shown} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Git in `dir`'s own repository. Run from a Git hook (the pre-push check), the hook's GIT_DIR
/// and friends would point every call at the Aphelion repository instead, so they are dropped.
fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    for v in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_PREFIX",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        c.env_remove(v);
    }
    c.arg("-C")
        .arg(dir)
        .args(["-c", "core.autocrlf=false", "-c", "core.eol=lf"]);
    c
}

/// The `rev` of the `perihelion-runtime` dependency in a Cargo.toml's text.
fn cargo_runtime_rev(toml: &str) -> Option<&str> {
    let line = toml
        .lines()
        .find(|l| l.trim_start().starts_with("perihelion-runtime"))?;
    let rest = &line[line.find("rev")? + 3..];
    let rest = rest
        .trim_start()
        .strip_prefix('=')?
        .trim_start()
        .strip_prefix('"')?;
    rest.split('"').next()
}

/// The crates that link perihelion-runtime from Git, relative to games/acit. Their `rev` must be
/// perihelion.rev, or the C runtime and the Rust functions it calls come from two commits.
const CARGO_PINS: &[&str] = &[
    "../../crates/engine/Cargo.toml",
    "../../crates/lifted-replay/Cargo.toml",
];

/// A scratch file in `repo`'s Git directory (worktrees included), one per process.
fn git_scratch(repo: &Path, name: &str) -> Result<PathBuf> {
    let p = output(git(repo).args([
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        &format!("{name}-{}", std::process::id()),
    ]))?;
    Ok(PathBuf::from(p.trim()))
}

/// How `check` failed: the files disagree (exit 1), or it couldn't find out (exit 3).
enum CheckFail {
    Mismatch(String),
    Env(String),
}

fn pin(root: &Path, dir: &str, repo: &str, commit: &str, reset: bool) -> Result<PathBuf> {
    let path = root.join("tools").join(dir);
    if !path.join(".git").exists() {
        fs::create_dir_all(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if fs::read_dir(&path)
            .map(|mut d| d.next().is_some())
            .unwrap_or(false)
        {
            return Err(format!(
                "{} is not a Git checkout. Use an empty directory or the pinned checkout.",
                path.display()
            ));
        }
        run(git(&path).args(["init", "-q"]))?;
        run(git(&path).args([
            "remote",
            "add",
            "origin",
            &format!("https://github.com/{repo}"),
        ]))?;
    }
    let head = output(git(&path).args(["rev-parse", "--verify", "-q", "HEAD"])).unwrap_or_default();
    if head.trim() != commit {
        if !head.trim().is_empty() && !reset {
            return Err(format!(
                "{} is at {}, this tree needs {commit}. Run again with --reset to move it (throws away changes there).",
                path.display(),
                &head.trim()[..head.trim().len().min(12)]
            ));
        }
        run(git(&path).args(["fetch", "-q", "--depth", "1", "origin", commit]))?;
        run(git(&path).args(["checkout", "-q", "-f", "--detach", "FETCH_HEAD"]))?;
        let _ = fs::remove_file(path.join(STAMP));
    }
    println!("tools/{dir}: {repo} at {commit}");
    Ok(path)
}

/// Puts `patches` (in order) on the pinned checkout `dir` (into its folder `sub` when given),
/// unless they are on it already.
fn patch(root: &Path, dir: &Path, sub: Option<&str>, patches: &[&str], reset: bool) -> Result<()> {
    let mut h = Sha256::new();
    for p in patches {
        h.update(fs::read(root.join(p)).map_err(|e| format!("{p}: {e}"))?);
    }
    let want = hex(&h.finalize());
    let stamp = dir.join(STAMP);
    let have = fs::read_to_string(&stamp).unwrap_or_default();
    if have.trim() == want {
        println!("{}: patches already in", dir.display());
        return Ok(());
    }
    let dirty = !output(git(dir).args(["status", "--porcelain", "--untracked-files=no"]))?
        .trim()
        .is_empty();
    if dirty && have.is_empty() && !reset {
        return Err(format!(
            "{} has changes of its own. Run again with --reset to throw them away.",
            dir.display()
        ));
    }
    // Ours (an older patch) or --reset: back to the pin, then the patches afresh.
    run(git(dir).args(["checkout", "-q", "-f", "HEAD", "--", "."]))?;
    run(git(dir).args(["clean", "-q", "-fd"]))?;
    for p in patches {
        let mut c = git(dir);
        c.arg("apply").arg("--whitespace=nowarn");
        if let Some(sub) = sub {
            c.arg(format!("--directory={sub}"));
        }
        run(c.arg(root.join(p)))?;
        println!("{}: {p} applied", dir.display());
    }
    fs::write(&stamp, format!("{want}\n")).map_err(|e| format!("{}: {e}", stamp.display()))?;
    Ok(())
}

/// patches/ps3recomp-android.patch from tools/perihelion-android: its ps3recomp/ against the pin
/// (which already holds the desktop runtime), through a scratch index so the checkout is left
/// alone. Paths are relative to ps3recomp/, as setup applies them.
fn write_patch(root: &Path) -> Result<()> {
    let dir = root.join("tools/perihelion-android");
    let index = git_scratch(&dir, "acit-android-index")?;
    let with_index = |args: &[&str]| -> Command {
        let mut c = git(&dir);
        c.env("GIT_INDEX_FILE", &index).args(args);
        c
    };
    let _ = fs::remove_file(&index);
    run(&mut with_index(&["read-tree", "HEAD"]))?;
    // New files of the overlay, so the diff shows them (the stamp is setup's, not the runtime's).
    run(&mut with_index(&["add", "-A", "-N", "--", RUNTIME_SUBDIR]))?;
    let relative = format!("--relative={RUNTIME_SUBDIR}");
    let diff = output(&mut with_index(&[
        "diff",
        "--binary",
        &relative,
        "--",
        RUNTIME_SUBDIR,
    ]));
    let _ = fs::remove_file(&index);
    let diff = diff?;
    let out = root.join(ANDROID_PATCH);
    // An empty diff over a non-empty patch means the checkout lost the Android changes
    // (a setup whose patch did not apply leaves the plain pin): writing it would throw the
    // whole patch away.
    if diff.trim().is_empty() && fs::metadata(&out).is_ok_and(|m| m.len() > 0) {
        return Err(format!(
            "tools/perihelion-android has no Android changes, so {ANDROID_PATCH} would be emptied: \
             fix the checkout (setup --reset, then the edits) first"
        ));
    }
    fs::write(&out, &diff).map_err(|e| format!("{}: {e}", out.display()))?;
    // The checkout now matches the new patch: record it, so setup leaves it as it is.
    let mut h = Sha256::new();
    h.update(fs::read(root.join(ANDROID_PATCH)).map_err(|e| format!("{ANDROID_PATCH}: {e}"))?);
    fs::write(dir.join(STAMP), format!("{}\n", hex(&h.finalize())))
        .map_err(|e| format!("stamp: {e}"))?;
    println!("{}: {} lines", out.display(), diff.lines().count());
    Ok(())
}

/// A file of the Aphelion tree, relative to games/acit: at commit `rev` when given (the
/// commit being pushed), else on disk.
fn tree_file(root: &Path, rev: Option<&str>, rel: &str) -> Result<Vec<u8>> {
    match rev {
        Some(rev) => {
            let out = git(root)
                .args(["cat-file", "blob", &format!("{rev}:./{rel}")])
                .output()
                .map_err(|e| format!("git cat-file: {e}"))?;
            if out.status.success() {
                Ok(out.stdout)
            } else {
                Err(format!(
                    "{rel} at {rev}: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ))
            }
        }
        None => fs::read(root.join(rel)).map_err(|e| format!("{rel}: {e}")),
    }
}

/// `check`: perihelion.rev holds a commit, the crates' perihelion-runtime revs equal it, and the
/// Android patch applies to it. With `rev`, all three are read from that commit, not the disk.
fn check(root: &Path, rev: Option<&str>) -> std::result::Result<(), CheckFail> {
    let text = tree_file(root, rev, "perihelion.rev").map_err(CheckFail::Mismatch)?;
    let commit = pin_text(&String::from_utf8_lossy(&text)).map_err(CheckFail::Mismatch)?;
    for toml in CARGO_PINS {
        let text = tree_file(root, rev, toml).map_err(CheckFail::Env)?;
        let text = String::from_utf8_lossy(&text);
        match cargo_runtime_rev(&text) {
            Some(r) if r == commit => {}
            r => {
                return Err(CheckFail::Mismatch(format!(
                    "{toml} pins perihelion-runtime at {}, perihelion.rev at {commit}: \
                     bump both together",
                    r.unwrap_or("nothing")
                )));
            }
        }
    }
    let patch = tree_file(root, rev, ANDROID_PATCH).map_err(CheckFail::Env)?;
    check_patch(root, &commit, &patch)
}

/// The Android patch against the pin, applied to a scratch index of the pinned runtime tree
/// (`git apply --cached --check`), so no working tree is touched.
fn check_patch(root: &Path, commit: &str, patch: &[u8]) -> std::result::Result<(), CheckFail> {
    let commit = commit.to_string();
    let has = |dir: &Path| {
        git(dir)
            .args(["cat-file", "-e", &format!("{commit}^{{commit}}")])
            .output()
            .is_ok_and(|o| o.status.success())
    };
    let clones = ["perihelion", "perihelion-android", "perihelion-check"]
        .map(|d| root.join("tools").join(d));
    let find_repo = || -> Result<PathBuf> {
        if let Some(d) = clones.iter().find(|d| d.join(".git").exists() && has(d)) {
            return Ok(d.clone());
        }
        // A bare clone of its own, holding only the pinned commits it was asked for.
        let dir = root.join("tools/perihelion-check");
        if !dir.join(".git").exists() {
            fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            run(git(&dir).args(["init", "-q"]))?;
            run(git(&dir).args([
                "remote",
                "add",
                "origin",
                &format!("https://github.com/{RUNTIME_REPO}"),
            ]))?;
        }
        run(git(&dir).args(["fetch", "-q", "--depth", "1", "origin", &commit]))?;
        Ok(dir)
    };
    let repo = find_repo().map_err(CheckFail::Env)?;
    let index = git_scratch(&repo, "acit-check-index").map_err(CheckFail::Env)?;
    let patch_file = git_scratch(&repo, "acit-check-patch").map_err(CheckFail::Env)?;
    let with_index = |args: &[&str]| -> Command {
        let mut c = git(&repo);
        c.env("GIT_INDEX_FILE", &index).args(args);
        c
    };
    let _ = fs::remove_file(&index);
    let tree = format!("{commit}:{RUNTIME_SUBDIR}");
    let r = run(&mut with_index(&["read-tree", &tree]))
        .and_then(|()| {
            fs::write(&patch_file, patch).map_err(|e| format!("{}: {e}", patch_file.display()))
        })
        .map_err(CheckFail::Env)
        .and_then(|()| {
            let p = patch_file
                .to_str()
                .ok_or(CheckFail::Env("scratch path is not UTF-8".into()))?;
            output(&mut with_index(&[
                "apply",
                "--cached",
                "--check",
                "--whitespace=nowarn",
                p,
            ]))
            .map(drop)
            .map_err(|e| {
                CheckFail::Mismatch(format!(
                    "{ANDROID_PATCH} does not apply to Perihelion {}: {e}\n\
                         Move it with `android-build setup --reset`, fix tools/perihelion-android, \
                         then `android-build patch`.",
                    &commit[..12]
                ))
            })
        });
    let _ = fs::remove_file(&index);
    let _ = fs::remove_file(&patch_file);
    r?;
    println!("{ANDROID_PATCH} applies to Perihelion {}", &commit[..12]);
    Ok(())
}

fn setup(root: &Path, reset: bool) -> Result<()> {
    let runtime = pin(
        root,
        "perihelion-android",
        RUNTIME_REPO,
        &runtime_pin(root)?,
        reset,
    )?;
    patch(
        root,
        &runtime,
        Some(RUNTIME_SUBDIR),
        &[ANDROID_PATCH],
        reset,
    )?;
    for (dir, repo, commit) in PINS {
        let path = pin(root, dir, repo, commit, reset)?;
        if let Some((_, p)) = PIN_PATCHES.iter().find(|(d, _)| d == dir) {
            patch(root, &path, None, &[*p], reset)?;
        }
    }
    println!("Ready: lift with acit-lift's pipeline, then android-build build.");
    Ok(())
}

struct Opts {
    root: PathBuf,
    lift: Option<PathBuf>,
    lifted: Option<PathBuf>,
    files_lib: Option<PathBuf>,
    update: Option<PathBuf>,
    sdk: Option<PathBuf>,
    ndk: Option<PathBuf>,
    state: Option<PathBuf>,
    jobs: Option<String>,
    app_id: Option<String>,
    app_name: Option<String>,
    keystore: Option<PathBuf>,
    native_only: bool,
    package_only: bool,
    game_file: bool,
    public_app: bool,
    reset: bool,
    defines: Vec<String>,
    rev: Option<String>,
    /// `configure`: only the native CMake configure, in a tree of its own, without the lift.
    configure_only: bool,
}

fn host_tag() -> &'static str {
    // The NDK's prebuilt folder: x86-64 names, also on Apple Silicon (universal binaries).
    if cfg!(target_os = "macos") {
        "darwin-x86_64"
    } else if cfg!(windows) {
        "windows-x86_64"
    } else {
        "linux-x86_64"
    }
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn default_sdk() -> Option<PathBuf> {
    for v in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(p) = env::var_os(v) {
            return Some(PathBuf::from(p));
        }
    }
    let home = env::var_os(if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "HOME"
    })
    .map(PathBuf::from)?;
    // Android Studio's place: ~/Library/Android/sdk on macOS, Android/Sdk under the home
    // folder on Linux and under %LOCALAPPDATA% on Windows.
    let p = if cfg!(target_os = "macos") {
        home.join("Library/Android/sdk")
    } else {
        home.join("Android/Sdk")
    };
    p.exists().then_some(p)
}

/// The newest NDK under SDK/ndk, by version number.
fn newest_ndk(sdk: &Path) -> Option<PathBuf> {
    let mut best: Option<(Vec<u64>, PathBuf)> = None;
    for e in fs::read_dir(sdk.join("ndk")).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(v) = name
            .split('.')
            .map(str::parse::<u64>)
            .collect::<std::result::Result<Vec<_>, _>>()
        else {
            continue;
        };
        if !e
            .path()
            .join("build/cmake/android.toolchain.cmake")
            .exists()
        {
            continue;
        }
        if best.as_ref().is_none_or(|(b, _)| v > *b) {
            best = Some((v, e.path()));
        }
    }
    best.map(|(_, p)| p)
}

/// The source folder a CMake cache was configured from (`CMAKE_HOME_DIRECTORY`), if any.
fn cache_source(cache: &str) -> Option<&str> {
    cache
        .lines()
        .find_map(|l| l.strip_prefix("CMAKE_HOME_DIRECTORY:INTERNAL="))
}

/// A `--state` folder reused from another checkout keeps that checkout's CMake cache, and CMake
/// then refuses to configure ("does not match the source ... used to generate cache"). Its
/// objects are keyed by the old paths anyway, so the cache and CMakeFiles go and the build
/// configures afresh.
fn drop_foreign_cache(native: &Path, src: &Path) -> Result<()> {
    let cache = native.join("CMakeCache.txt");
    let Ok(text) = fs::read_to_string(&cache) else {
        return Ok(());
    };
    let Some(old) = cache_source(&text) else {
        return Ok(());
    };
    let same = match (fs::canonicalize(old), fs::canonicalize(src)) {
        (Ok(a), Ok(b)) => a == b,
        _ => Path::new(old) == src,
    };
    if same {
        return Ok(());
    }
    println!(
        "{}: configured from {old}, not this checkout; configuring afresh",
        native.display()
    );
    fs::remove_file(&cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let files = native.join("CMakeFiles");
    if files.is_dir() {
        fs::remove_dir_all(&files).map_err(|e| format!("{}: {e}", files.display()))?;
    }
    Ok(())
}

/// The number of the build of the checkout holding `root`; None outside git. The hours from the
/// start of 2026 to HEAD's commit: unlike a count of commits, that never goes back when a branch
/// is squashed into another, which Android would refuse to install over.
fn build_number(root: &Path) -> Option<u32> {
    let out = git(root)
        .args(["log", "-1", "--format=%ct", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    hours_of_2026(String::from_utf8_lossy(&out.stdout).trim().parse().ok()?)
}

/// Whole hours from the start of 2026 (UTC) to `at`, in seconds since 1970.
fn hours_of_2026(at: u64) -> Option<u32> {
    const START: u64 = 1_767_225_600;
    u32::try_from(at.checked_sub(START)? / 3600).ok()
}

/// `appVersionCode` plus the build's number, and `appVersionName-b<number>`.
fn build_version(code: &str, name: &str, count: u32) -> Result<(String, String)> {
    let base: u32 = code
        .parse()
        .map_err(|e| format!("appVersionCode {code}: {e}"))?;
    Ok(((base + count).to_string(), format!("{name}-b{count}")))
}

/// A `val NAME = VALUE` line of app/build.gradle.kts, quotes removed.
fn gradle_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let rest = l
            .trim()
            .strip_prefix("val ")?
            .strip_prefix(key)?
            .trim_start();
        let rest = rest.strip_prefix('=')?.trim();
        Some(rest.trim_matches('"').to_string())
    })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha256_file(p: &Path) -> Result<String> {
    let bytes = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(hex(&Sha256::digest(&bytes)))
}

fn newest_build_tools(sdk: &Path) -> Result<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(sdk.join("build-tools"))
        .map_err(|e| format!("{}/build-tools: {e}", sdk.display()))?
        .flatten()
        .map(|e| e.path())
        .collect();
    v.sort_by_key(|p| {
        p.file_name().map(|n| {
            n.to_string_lossy()
                .split('.')
                .map(|x| x.parse::<u64>().unwrap_or(0))
                .collect::<Vec<_>>()
        })
    });
    v.pop()
        .ok_or_else(|| "no SDK build-tools installed".to_string())
}

/// Where the app looks for the player's update 1.20, under its `src/main`. Never committed, and
/// release-artifacts refuses it.
const UPDATE_ASSETS: &str = "assets/update";
/// In the name of an APK that holds them, so it is not mistaken for one to upload.
const PERSONAL: &str = "-personal-do-not-share";
/// The two files of the update the phone needs: from `--update`'s folder, to the update's own
/// layout in the assets, and the SHA-256 of BCUS98124's update 1.20.
const UPDATE_FILES: [(&str, &str, &str); 2] = [
    (
        "PARAM.SFO",
        "PARAM.SFO",
        "3965b6de3618ccba4d5b638d6019b85d03cbbf02c2b3a3f5aace2b6f8c98e99b",
    ),
    (
        "EBOOT.ELF",
        "USRDIR/EBOOT.elf",
        "dd304912f85cb9afc344f4a0d4e071d05a08b2af8de216d458b26060417549ad",
    ),
];

/// Makes `assets` hold the update in `from`, or nothing: without one, or when a file isn't
/// update 1.20's (the phone then asks for it, as before). True when it holds the update.
fn stage_update(from: Option<&Path>, assets: &Path) -> Result<bool> {
    let failed = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    if assets.exists() {
        fs::remove_dir_all(assets).map_err(|e| failed(assets, e))?;
    }
    let Some(from) = from else { return Ok(false) };
    for (name, _, want) in UPDATE_FILES {
        let file = from.join(name);
        if sha256_file(&file).ok().as_deref() != Some(want) {
            println!(
                "{} is missing or not update 1.20's: the app will ask for the update on the phone.",
                file.display()
            );
            return Ok(false);
        }
    }
    for (name, to, _) in UPDATE_FILES {
        let to = assets.join(to);
        let dir = to.parent().unwrap_or(assets);
        fs::create_dir_all(dir).map_err(|e| failed(dir, e))?;
        fs::copy(from.join(name), &to).map_err(|e| failed(&to, e))?;
    }
    Ok(true)
}

/// The game file's list of what is in it, its first entry.
const GAME_FILE_LIST: &str = "aphelion-game.txt";
/// The format of a game file; the app refuses another.
const GAME_FILE_FORMAT: u32 = 1;
/// The public app's asset that says it has no game program of its own, and which game files fit.
const PUBLIC_APP_ASSET: &str = "assets/game-file.txt";
/// Counted up by hand when the app and libmain.so stop fitting each other in a way the files
/// [`fit`] reads don't show: a Kotlin function the engine calls, or a changed meaning.
const FIT_EXTRA: u32 = 1;

/// Which app a libmain.so fits, as a short hash: the functions the app calls in it, and the SDL
/// both were built with. An app takes only a game file with its own.
fn fit(root: &Path) -> Result<String> {
    let read = |p: PathBuf| fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()));
    let bridge = read(root.join("android/app/src/main/kotlin/dev/aphelion/acit/NativeBridge.kt"))?;
    let mut h = Sha256::new();
    h.update(FIT_EXTRA.to_string());
    for l in bridge.lines().filter(|l| l.contains("external fun")) {
        h.update(l.trim());
    }
    for (name, _, rev) in PINS
        .iter()
        .filter(|p| p.0.starts_with("SDL3") || p.0.starts_with("sdl2"))
    {
        h.update(name);
        h.update(rev);
    }
    for (_, patch) in PIN_PATCHES {
        h.update(read(root.join(patch))?.replace('\r', ""));
    }
    Ok(hex(&h.finalize())[..16].to_string())
}

/// Writes the player's game file: the list, libmain.so and the update when there is one.
fn write_game_file(
    to: &Path,
    version: &str,
    fit: &str,
    lib: &Path,
    update: Option<&Path>,
) -> Result<()> {
    let mut parts = vec![("libmain.so", lib.to_path_buf())];
    if let Some(u) = update {
        for (name, at, want) in UPDATE_FILES {
            let file = u.join(name);
            if sha256_file(&file)? != want {
                return Err(format!("{} is not update 1.20's", file.display()));
            }
            parts.push((at, file));
        }
    }
    let mut list = format!("format={GAME_FILE_FORMAT}\nversion={version}\nfit={fit}\n");
    for (name, file) in &parts {
        list.push_str(&format!("{name}={}\n", sha256_file(file)?));
    }
    let failed = |e: &dyn std::fmt::Display| format!("{}: {e}", to.display());
    let part = to.with_extension("part");
    let mut z = zip::ZipWriter::new(fs::File::create(&part).map_err(|e| failed(&e))?);
    let o = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    z.start_file(GAME_FILE_LIST, o).map_err(|e| failed(&e))?;
    std::io::Write::write_all(&mut z, list.as_bytes()).map_err(|e| failed(&e))?;
    for (name, file) in &parts {
        z.start_file(*name, o).map_err(|e| failed(&e))?;
        let mut f = fs::File::open(file).map_err(|e| format!("{}: {e}", file.display()))?;
        std::io::copy(&mut f, &mut z).map_err(|e| failed(&e))?;
    }
    z.finish().map_err(|e| failed(&e))?;
    fs::rename(&part, to).map_err(|e| failed(&e))
}

/// Fails unless every LOAD segment of `lib` is aligned for 16 KB pages.
fn check_pages(lib: &Path, llvm: &Path) -> Result<()> {
    let ph = output(
        Command::new(llvm.join("bin").join(exe("llvm-readelf")))
            .args(["-W", "-l"])
            .arg(lib),
    )?;
    for l in ph.lines().filter(|l| l.trim_start().starts_with("LOAD")) {
        let align = l.split_whitespace().last().unwrap_or("0");
        let a = u64::from_str_radix(align.trim_start_matches("0x"), 16).unwrap_or(0);
        if a < 0x4000 {
            return Err(format!(
                "{}: LOAD segment aligned to {align}, needs 0x4000 (16 KB pages)",
                lib.display()
            ));
        }
    }
    Ok(())
}

/// What an installed copy is checked against: package, version, ABI, signature, zip and ELF
/// alignment. Packaging only; it says nothing about gameplay.
fn check_apk(
    apk: &Path,
    jni: &Path,
    sdk: &Path,
    llvm: &Path,
    app_id: &str,
    version_code: &str,
) -> Result<()> {
    let bt = newest_build_tools(sdk)?;
    let badging = output(
        Command::new(bt.join(exe("aapt2")))
            .args(["dump", "badging"])
            .arg(apk),
    )?;
    let first = badging.lines().next().unwrap_or("");
    let want = format!("package: name='{app_id}' versionCode='{version_code}'");
    if !first.starts_with(&want) {
        return Err(format!("APK identity is \"{first}\"; expected {want}"));
    }
    if !badging
        .lines()
        .any(|l| l.trim() == "native-code: 'arm64-v8a'")
    {
        return Err("APK must hold the arm64-v8a native code and nothing else".into());
    }
    let signer = bt.join(if cfg!(windows) {
        "apksigner.bat"
    } else {
        "apksigner"
    });
    run(Command::new(signer)
        .args(["verify", "--print-certs"])
        .arg(apk)
        .stdout(std::process::Stdio::null()))?;
    run(Command::new(bt.join(exe("zipalign")))
        .args(["-c", "-P", "16", "4"])
        .arg(apk))?;
    // Every LOAD segment of every packaged library aligned for 16 KB pages.
    let libs: Vec<PathBuf> = fs::read_dir(jni)
        .map_err(|e| format!("{}: {e}", jni.display()))?
        .flatten()
        .map(|e| e.path())
        .collect();
    for lib in &libs {
        check_pages(lib, llvm)?;
    }
    println!(
        "APK checks passed: {app_id} {version_code}, arm64-v8a, signed, 16 KB aligned ({} libraries)",
        libs.len()
    );
    Ok(())
}

/// One lifted PPU file through the compiler with every flag and force-included header the
/// build gives it (`-fsyntax-only`), after `configure`: a lift whose declarations clash with
/// the Android headers fails here in seconds instead of in the release build (#288 broke
/// every lifted file through the hot list's header). Skipped when the tree has no lift.
fn compile_one_lifted(native: &Path) -> Result<()> {
    let out = Command::new("ninja")
        .arg("-C")
        .arg(native)
        .args(["-t", "commands", "acit"])
        .output()
        .map_err(|e| format!("ninja: {e}"))?;
    // A tree ninja can't read (not Ninja, wrong folder, no `acit` target) is an error, not
    // "no lift": the check exists for misconfigured trees.
    if !out.status.success() {
        return Err(format!(
            "ninja -C {} -t commands acit: {}",
            native.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(cmd) = lifted_compile(&text) else {
        println!("No lifted file in this tree: the lifted compile check is skipped.");
        return Ok(());
    };
    let started = std::time::Instant::now();
    run(Command::new("sh")
        .arg("-c")
        .arg(format!("{cmd} -fsyntax-only -w"))
        .current_dir(native))?;
    println!(
        "A lifted file compiles with the Android flags ({:.1} s).",
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

/// Every runtime C/C++ file the Android patch touches, through the compiler with the build's
/// flags (`-fsyntax-only`), after `configure`: the patch can apply and still not compile against
/// a new pin (Perihelion 7ebe0e7b's backend slot asserts against the patch's `set_half_rate`),
/// which `check` can't see and the release build finds 20 minutes in.
fn compile_patched_runtime(native: &Path, patch: &Path) -> Result<()> {
    let patch = fs::read_to_string(patch).map_err(|e| format!("{}: {e}", patch.display()))?;
    let out = Command::new("ninja")
        .arg("-C")
        .arg(native)
        .args(["-t", "commands", "acit"])
        .output()
        .map_err(|e| format!("ninja: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "ninja -C {} -t commands acit: {}",
            native.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let commands = String::from_utf8_lossy(&out.stdout);
    let started = std::time::Instant::now();
    let mut n = 0;
    for file in patched_sources(&patch) {
        // Not every patched file is built on Android (a Windows-only one, say).
        let Some(cmd) = compile_of(&commands, file) else {
            continue;
        };
        run(Command::new("sh")
            .arg("-c")
            .arg(format!("{cmd} -fsyntax-only -w"))
            .current_dir(native))
        .map_err(|e| format!("{file}, as patched, does not compile for Android: {e}"))?;
        n += 1;
    }
    println!(
        "The {n} runtime files the Android patch touches compile ({:.1} s).",
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

/// The C and C++ files a patch touches (`diff --git a/<path> b/<path>`).
fn patched_sources(patch: &str) -> Vec<&str> {
    patch
        .lines()
        .filter_map(|l| l.strip_prefix("diff --git a/"))
        .filter_map(|l| l.split(' ').next())
        .filter(|p| p.ends_with(".c") || p.ends_with(".cpp"))
        .collect()
}

/// The compile command for the runtime file `file` (relative to the runtime folder) in
/// `ninja -t commands` output.
fn compile_of<'a>(commands: &'a str, file: &str) -> Option<&'a str> {
    let tail = format!("/{RUNTIME_SUBDIR}/{file}");
    commands
        .lines()
        .find(|l| l.contains(" -c ") && l.split_whitespace().any(|w| w.ends_with(&tail)))
}

/// The compile command of the first lifted PPU file in `ninja -t commands` output.
fn lifted_compile(commands: &str) -> Option<&str> {
    commands
        .lines()
        .find(|l| l.contains(" -c ") && l.contains("ppu_recomp_") && l.contains(".cpp"))
}

fn build(o: &Opts) -> Result<()> {
    let root = &o.root;
    let android = root.join("android");
    let sdk = o
        .sdk
        .clone()
        .or_else(default_sdk)
        .ok_or("No Android SDK: pass --sdk or set ANDROID_HOME")?;
    let ndk = o
        .ndk
        .clone()
        .or_else(|| env::var_os("ANDROID_NDK_HOME").map(PathBuf::from))
        .or_else(|| newest_ndk(&sdk))
        .ok_or("No NDK: install one with sdkmanager, or pass --ndk")?;
    let toolchain = ndk.join("build/cmake/android.toolchain.cmake");
    if !toolchain.exists() {
        return Err(format!("{} is not an NDK", ndk.display()));
    }
    let llvm = ndk.join("toolchains/llvm/prebuilt").join(host_tag());
    let state = o
        .state
        .clone()
        .unwrap_or_else(|| root.join("build-android"));
    let native = state.join("native");
    let artifacts = state.join("artifacts");
    let jni = android.join("app/src/main/jniLibs/arm64-v8a");
    for d in [&native, &artifacts, &jni] {
        fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let gradle_file = fs::read_to_string(android.join("app/build.gradle.kts"))
        .map_err(|e| format!("app/build.gradle.kts: {e}"))?;
    let version_code = gradle_value(&gradle_file, "appVersionCode")
        .ok_or("no appVersionCode in app/build.gradle.kts")?;
    let version_name = gradle_value(&gradle_file, "appVersionName")
        .ok_or("no appVersionName in app/build.gradle.kts")?;
    // Each build numbered by its commit's date, so a newer checkout always installs as an update;
    // the name carries the same number.
    let (version_code, version_name) = match build_number(root) {
        Some(n) => build_version(&version_code, &version_name, n)?,
        None => (version_code, version_name),
    };
    let default_id = gradle_value(&gradle_file, "defaultAppId")
        .ok_or("no defaultAppId in app/build.gradle.kts")?;
    let app_id = o.app_id.clone().unwrap_or(default_id);
    println!(
        "NDK {} | SDK {} | {app_id} {version_name} ({version_code})",
        ndk.display(),
        sdk.display()
    );

    if !o.package_only {
        let lift = o.lift.clone().unwrap_or_else(|| root.clone());
        // `configure` checks the native configure (toolchain, SDL, Vulkan, the runtime's
        // CMake) before the lift: a tree of its own, and no hook check, which needs the lift.
        let native = if o.configure_only {
            state.join("configure-check")
        } else if o.public_app {
            state.join("native-public")
        } else {
            native.clone()
        };
        drop_foreign_cache(&native, &android.join("app/src/main/cpp"))?;
        let mut cfg = Command::new("cmake");
        cfg.arg("-S")
            .arg(android.join("app/src/main/cpp"))
            .arg("-B")
            .arg(&native)
            .args(["-G", "Ninja"]);
        cfg.arg(format!("-DCMAKE_TOOLCHAIN_FILE={}", toolchain.display()));
        cfg.args([
            "-DANDROID_ABI=arm64-v8a",
            "-DANDROID_PLATFORM=android-29",
            "-DANDROID_STL=c++_shared",
            "-DANDROID_SUPPORT_FLEXIBLE_PAGE_SIZES=ON",
            "-DCMAKE_BUILD_TYPE=Release",
        ]);
        // Update 1.20 is the only version Aphelion plays: its lift has a tree of its own.
        let lifted = o.lifted.clone().unwrap_or_else(|| lift.join(PROFILE_DIR));
        cfg.arg(format!("-DRECOMP_DIR={}", lifted.join("recomp").display()));
        cfg.arg(format!("-DSPU_DIR={}", lifted.join("spu").display()));
        cfg.arg(format!("-DPRX_DIR={}", lifted.join("prx").display()));
        cfg.arg(format!("-DHOST_DIR={}", lifted.join("host").display()));
        cfg.arg("-DAPH_GAME_PROFILE=BCUS98124-1.20");
        // The game never decodes ATRAC3plus itself, so the app goes without the LGPL decoder.
        cfg.arg("-DPS3RECOMP_ATRAC_LGPL=OFF");
        if o.public_app {
            cfg.arg("-DAPH_PUBLIC_APP=ON");
        }
        if cfg!(windows) {
            cfg.arg("-DCMAKE_OBJECT_PATH_MAX=240");
        }
        for d in &o.defines {
            cfg.arg(format!("-D{d}"));
        }
        for (lang, launcher) in compiler_launchers(&o.defines) {
            cfg.arg(format!("-DCMAKE_{lang}_COMPILER_LAUNCHER={launcher}"));
        }
        if o.configure_only {
            cfg.arg("-DAPH_CHECK_HOOKS=OFF");
            run(&mut cfg)?;
            compile_one_lifted(&native)?;
            compile_patched_runtime(&native, &root.join(ANDROID_PATCH))?;
            println!(
                "Native configure works ({}); lift, then android-build build.",
                native.display()
            );
            return Ok(());
        }
        run(&mut cfg)?;
        let mut b = Command::new("cmake");
        b.arg("--build").arg(&native);
        if let Some(j) = &o.jobs {
            b.args(["--parallel", j]);
        }
        b.args(["--target", "SDL3-shared", "SDL2"]);
        if !o.public_app {
            b.arg("acit");
        }
        run(&mut b)?;
        let strip = llvm.join("bin").join(exe("llvm-strip"));
        let made: &[(&str, &str)] = &[
            ("game/libmain.so", "libmain.so"),
            ("SDL3/libSDL3.so", "libSDL3.so"),
            ("SDL2/libSDL2.so", "libSDL2.so"),
        ];
        // The public app has no game program: an earlier build's must not stay either.
        let made = &made[usize::from(o.public_app)..];
        if o.public_app {
            let _ = fs::remove_file(jni.join("libmain.so"));
        }
        for &(from, to) in made {
            run(Command::new(&strip)
                .arg("--strip-unneeded")
                .arg(native.join(from))
                .arg("-o")
                .arg(jni.join(to)))?;
        }
        if o.game_file {
            check_pages(&jni.join("libmain.so"), &llvm)?;
            let file = artifacts.join(format!("Aphelion-{version_name}-game{PERSONAL}.aphgame"));
            write_game_file(
                &file,
                &version_name,
                &fit(root)?,
                &jni.join("libmain.so"),
                o.update.as_deref(),
            )?;
            println!(
                "The game's program is inside: only for your own phone, never to be shared or uploaded.\n\
                 GAME FILE: {}",
                file.display()
            );
            return Ok(());
        }
        let cxx = llvm.join("sysroot/usr/lib/aarch64-linux-android/libc++_shared.so");
        fs::copy(&cxx, jni.join("libc++_shared.so"))
            .map_err(|e| format!("{}: {e}", cxx.display()))?;
        // The launcher's own libraries, over JNI: the game-file formats (crates/game-files) and
        // the download of update 1.20 (crates/get-update). Linked by the NDK's clang for API 29,
        // with 16 KB pages like the rest of the APK.
        let repo = root.join("../..");
        let clang = llvm.join("bin").join(if cfg!(windows) {
            "aarch64-linux-android29-clang.cmd"
        } else {
            "aarch64-linux-android29-clang"
        });
        let libs = if let Some(f) = &o.files_lib {
            // A kit made before the second one has no such file: the app then asks for the
            // update's files, as it did.
            vec![f.clone(), f.with_file_name(UPDATE_LIB)]
        } else {
            let mut made = Vec::new();
            for (package, lib) in [
                ("aphelion-game-files", FILES_LIB),
                ("aphelion-get-update", UPDATE_LIB),
            ] {
                run(Command::new("cargo")
                    .current_dir(&repo)
                    .args(["build", "--release", "-p", package])
                    .args(["--features", "android-jni"])
                    .args(["--target", "aarch64-linux-android"])
                    .env("CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER", &clang)
                    // Both have TLS through ring, which compiles C for the target.
                    .env("CC_aarch64_linux_android", &clang)
                    .env("AR_aarch64_linux_android", llvm.join("bin").join("llvm-ar"))
                    .env(
                        "CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS",
                        "-C link-arg=-Wl,-z,max-page-size=16384",
                    ))?;
                made.push(
                    env::var_os("CARGO_TARGET_DIR")
                        .map_or_else(|| repo.join("target"), PathBuf::from)
                        .join("aarch64-linux-android/release")
                        .join(lib),
                );
            }
            made
        };
        for (from, to) in libs.iter().zip([FILES_LIB, UPDATE_LIB]) {
            let to_apk = jni.join(to);
            if to == UPDATE_LIB && !from.is_file() {
                println!("No {UPDATE_LIB}: this app asks for update 1.20's files.");
                let _ = fs::remove_file(&to_apk);
                continue;
            }
            run(Command::new(&strip)
                .arg("--strip-unneeded")
                .arg(from)
                .arg("-o")
                .arg(&to_apk))?;
        }
        // Debug symbols kept beside the APK, for crash addresses and profiles from a device.
        let symbols = artifacts.join("symbols").join(&version_name);
        fs::create_dir_all(&symbols).map_err(|e| format!("{}: {e}", symbols.display()))?;
        for &(from, to) in made {
            run(Command::new(llvm.join("bin").join(exe("llvm-objcopy")))
                .args(["--only-keep-debug", "--compress-debug-sections=zlib"])
                .arg(native.join(from))
                .arg(symbols.join(format!("{to}.debug"))))?;
        }
        if o.native_only {
            println!("Native build done: {}", jni.display());
            return Ok(());
        }
    }

    let keystore = o
        .keystore
        .clone()
        .unwrap_or_else(|| android.join("acit-independent.keystore"));
    if !keystore.exists() {
        let keytool = env::var_os("JAVA_HOME")
            .map(|j| PathBuf::from(j).join("bin").join(exe("keytool")))
            .unwrap_or_else(|| "keytool".into());
        run(Command::new(keytool)
            .args(["-genkeypair", "-keystore"])
            .arg(&keystore)
            .args([
                "-storepass",
                "android",
                "-keypass",
                "android",
                "-alias",
                "aphelion",
                "-keyalg",
                "RSA",
                "-keysize",
                "3072",
                "-validity",
                "10000",
                "-dname",
                "CN=Aphelion",
            ]))?;
    }
    let sdk_dir = sdk.display().to_string().replace('\\', "/");
    fs::write(
        android.join("local.properties"),
        format!("sdk.dir={sdk_dir}\n"),
    )
    .map_err(|e| format!("local.properties: {e}"))?;
    let gradlew = android.join(if cfg!(windows) {
        "gradlew.bat"
    } else {
        "gradlew"
    });
    // Only for the packaging: the next APK, made without --update, must not find it here.
    let assets = android.join("app/src/main").join(UPDATE_ASSETS);
    let holds_update = stage_update(o.update.as_deref(), &assets)?;
    let marker = android.join("app/src/main").join(PUBLIC_APP_ASSET);
    if o.public_app {
        fs::write(&marker, format!("{}\n", fit(root)?))
            .map_err(|e| format!("{}: {e}", marker.display()))?;
    } else if marker.exists() {
        fs::remove_file(&marker).map_err(|e| format!("{}: {e}", marker.display()))?;
    }
    let packaged = run(Command::new(&gradlew)
        .current_dir(&android)
        .args(["--no-daemon", "--console=plain", "assembleRelease"])
        .arg(format!("-PacitVersionCode={version_code}"))
        .arg(format!("-PacitVersionName={version_name}"))
        .arg(format!("-PacitAppId={app_id}"))
        .arg(format!("-PacitKeystore={}", keystore.display()))
        .args(o.app_name.as_ref().map(|n| format!("-PacitAppName={n}"))));
    stage_update(None, &assets)?;
    let _ = fs::remove_file(&marker);
    packaged?;
    println!(
        "APK kind: {}",
        if o.public_app {
            "public. Nothing of the game is inside; it takes the player's own game file."
        } else if holds_update {
            "personal. Your own update 1.20 files are inside: only for your phone, never to be shared or uploaded."
        } else {
            "without update files. The app asks for update 1.20 on the phone."
        }
    );
    let built = android.join("app/build/outputs/apk/release/app-release.apk");
    let apk = artifacts.join(format!(
        "Aphelion-{version_name}-{}.apk",
        if o.public_app {
            "android".to_string()
        } else {
            // Every other APK has the game's program in it.
            format!("arm64{PERSONAL}")
        }
    ));
    fs::copy(&built, &apk).map_err(|e| format!("{}: {e}", built.display()))?;
    let hash = sha256_file(&apk)?;
    let name = apk.file_name().unwrap().to_string_lossy().into_owned();
    fs::write(
        artifacts.join(format!("{name}.sha256")),
        format!("{hash}  {name}\n"),
    )
    .map_err(|e| format!("sha256: {e}"))?;
    check_apk(&apk, &jni, &sdk, &llvm, &app_id, &version_code)?;
    println!("APK: {}\nSHA-256: {hash}", apk.display());
    Ok(())
}

/// The whole path of a folder that must exist. Not `canonicalize`: on Windows that gives a
/// `\\?\C:\...` path, which compilers don't take with the forward slashes CMake adds to it.
fn full(p: &Path) -> Result<PathBuf> {
    if !p.is_dir() {
        return Err(format!("{} is not a folder", p.display()));
    }
    std::path::absolute(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn parse(args: &[String]) -> std::result::Result<(String, Opts), String> {
    let mut o = Opts {
        root: PathBuf::from("."),
        lift: None,
        lifted: None,
        files_lib: None,
        update: None,
        sdk: None,
        ndk: None,
        state: None,
        jobs: None,
        app_id: None,
        app_name: None,
        keystore: None,
        native_only: false,
        package_only: false,
        game_file: false,
        public_app: false,
        reset: false,
        defines: vec![],
        rev: None,
        configure_only: false,
    };
    let mut it = args.iter();
    let cmd = it
        .next()
        .cloned()
        .ok_or("usage: android-build setup|patch|check|configure|build [options]")?;
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--root" => o.root = val()?.into(),
            "--lift" => o.lift = Some(val()?.into()),
            "--lifted" => o.lifted = Some(val()?.into()),
            "--update" => o.update = Some(val()?.into()),
            "--files-lib" => o.files_lib = Some(val()?.into()),
            "--sdk" => o.sdk = Some(val()?.into()),
            "--ndk" => o.ndk = Some(val()?.into()),
            "--state" => o.state = Some(val()?.into()),
            "--jobs" => o.jobs = Some(val()?),
            "--app-id" => o.app_id = Some(val()?),
            "--app-name" => o.app_name = Some(val()?),
            "--keystore" => o.keystore = Some(val()?.into()),
            "-D" => o.defines.push(val()?),
            "--native-only" => o.native_only = true,
            "--package-only" => o.package_only = true,
            "--game-file" => o.game_file = true,
            "--public-app" => o.public_app = true,
            "--reset" => o.reset = true,
            "--rev" => o.rev = Some(val()?),
            d if d.starts_with("-D") && d.len() > 2 => o.defines.push(d[2..].to_string()),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    if o.public_app && (o.game_file || o.update.is_some()) {
        return Err(
            "--public-app holds nothing of the game: no --game-file or --update with it".into(),
        );
    }
    o.root = full(&o.root)?;
    if let Some(l) = &o.lift {
        o.lift = Some(full(l)?);
    }
    Ok((cmd, o))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let (cmd, o) = match parse(&args) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("android-build: {e}");
            return ExitCode::from(2);
        }
    };
    let r = match cmd.as_str() {
        "setup" => setup(&o.root, o.reset),
        "patch" => write_patch(&o.root),
        "check" => {
            return match check(&o.root, o.rev.as_deref()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(CheckFail::Mismatch(e)) => {
                    eprintln!("android-build: {e}");
                    ExitCode::from(1)
                }
                Err(CheckFail::Env(e)) => {
                    eprintln!("android-build: could not check: {e}");
                    ExitCode::from(3)
                }
            };
        }
        "build" => build(&o),
        "configure" => build(&Opts {
            configure_only: true,
            ..o
        }),
        _ => {
            eprintln!("android-build: unknown command {cmd} (setup, patch, check or build)");
            return ExitCode::from(2);
        }
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("android-build: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn patched_sources_are_the_c_and_cpp_files() {
        let patch = "diff --git a/CMakeLists.txt b/CMakeLists.txt\n--- a/x\n\
                     diff --git a/libs/video/rsx_draw_engine.c b/libs/video/rsx_draw_engine.c\n\
                     diff --git a/libs/video/rsx_draw_engine.h b/libs/video/rsx_draw_engine.h\n\
                     diff --git a/runtime/ppu/ppu_fs.cpp b/runtime/ppu/ppu_fs.cpp\n";
        assert_eq!(
            super::patched_sources(patch),
            ["libs/video/rsx_draw_engine.c", "runtime/ppu/ppu_fs.cpp"]
        );
    }

    #[test]
    fn compile_of_finds_the_runtime_file_only() {
        let commands = "clang -o a.o -c /w/tools/perihelion-android/ps3recomp/libs/video/rsx_draw_engine.c\n\
                        clang -o b.o -c /w/game/rsx_draw_engine.c\n";
        assert_eq!(
            super::compile_of(commands, "libs/video/rsx_draw_engine.c"),
            Some(
                "clang -o a.o -c /w/tools/perihelion-android/ps3recomp/libs/video/rsx_draw_engine.c"
            )
        );
        assert_eq!(
            super::compile_of(commands, "libs/video/rsx_vulkan_backend.c"),
            None
        );
    }

    use super::*;

    const C: &str = "f5d878f44c7dcfe932995ccc585daaadbe93b517";

    #[test]
    fn a_cache_from_another_checkout_goes() {
        let t = std::env::temp_dir().join(format!("android-build-cache-{}", std::process::id()));
        let (native, src, other) = (t.join("native"), t.join("src"), t.join("other"));
        for d in [&native.join("CMakeFiles"), &src, &other] {
            fs::create_dir_all(d).unwrap();
        }
        let cache = native.join("CMakeCache.txt");
        // the same checkout: kept
        fs::write(
            &cache,
            format!(
                "X:STRING=1\nCMAKE_HOME_DIRECTORY:INTERNAL={}\n",
                src.display()
            ),
        )
        .unwrap();
        drop_foreign_cache(&native, &src).unwrap();
        assert!(cache.exists() && native.join("CMakeFiles").exists());
        // another checkout (a deleted one, as in the 2026-12-05 release build): cache and CMakeFiles go
        fs::write(
            &cache,
            format!(
                "CMAKE_HOME_DIRECTORY:INTERNAL={}\n",
                other.join("gone").display()
            ),
        )
        .unwrap();
        drop_foreign_cache(&native, &src).unwrap();
        assert!(!cache.exists() && !native.join("CMakeFiles").exists());
        // no cache yet: nothing to do
        drop_foreign_cache(&native, &src).unwrap();
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn the_check_compiles_a_lifted_file() {
        let c = "cc -c a.c -o a.o\n/ndk/clang++ -DX -include h.h -o r.o -c /l/ppu_recomp_013.cpp\nld x\n";
        assert_eq!(
            lifted_compile(c),
            Some("/ndk/clang++ -DX -include h.h -o r.o -c /l/ppu_recomp_013.cpp")
        );
        assert_eq!(lifted_compile("cc -c a.c\n"), None);
    }

    #[test]
    fn a_tree_ninja_cannot_read_fails_the_check() {
        let t = std::env::temp_dir().join(format!("android-build-noninja-{}", std::process::id()));
        fs::create_dir_all(&t).unwrap();
        assert!(compile_one_lifted(&t).is_err());
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn another_update_stays_out_of_the_apk() {
        let d = std::env::temp_dir().join(format!("android-build-update-{}", std::process::id()));
        let (from, assets) = (d.join("update"), d.join("main").join(UPDATE_ASSETS));
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&assets).unwrap();
        // Left by an interrupted build.
        fs::write(assets.join("PARAM.SFO"), b"old").unwrap();
        for name in ["PARAM.SFO", "EBOOT.ELF"] {
            fs::write(from.join(name), b"another version").unwrap();
        }
        assert!(!stage_update(Some(&from), &assets).unwrap());
        assert!(!assets.exists());
        assert!(!stage_update(None, &assets).unwrap());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn each_build_gets_its_own_version() {
        assert_eq!(
            build_version("12302", "0.2.0.2", 964).unwrap(),
            ("13266".to_string(), "0.2.0.2-b964".to_string())
        );
        assert!(build_version("x", "0.2.0.2", 1).is_err());
        // Later commits have higher numbers, and all of them are over the 14,860 that counting
        // commits had reached.
        assert_eq!(hours_of_2026(1_767_225_600 + 7200), Some(2));
        assert!(13_000 + hours_of_2026(1_797_980_000).unwrap() > 14_860);
        assert_eq!(hours_of_2026(0), None);
    }

    /// The app reads the list first and checks every part by it (GameProgram.kt).
    #[test]
    fn a_game_file_starts_with_its_list() {
        let d = env::temp_dir().join(format!("game-file-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let lib = d.join("libmain.so");
        fs::write(&lib, "code").unwrap();
        let to = d.join("g.aphgame");
        write_game_file(&to, "1.0.2", "abc", &lib, None).unwrap();
        let mut z = zip::ZipArchive::new(fs::File::open(&to).unwrap()).unwrap();
        assert_eq!(z.len(), 2);
        let mut list = String::new();
        std::io::Read::read_to_string(&mut z.by_index(0).unwrap(), &mut list).unwrap();
        let sum = sha256_file(&lib).unwrap();
        assert_eq!(
            list,
            format!("format=1\nversion=1.0.2\nfit=abc\nlibmain.so={sum}\n")
        );
        // An update that isn't 1.20's is refused, not left out.
        fs::write(d.join("PARAM.SFO"), "x").unwrap();
        assert!(write_game_file(&to, "1.0.2", "abc", &lib, Some(&d)).is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    /// The fit changes with what the app calls, so it must be readable from the tree.
    #[test]
    fn the_tree_has_a_fit() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert_eq!(fit(&root).unwrap().len(), 16);
    }

    #[test]
    fn pin_is_one_trimmed_line_of_hex() {
        assert_eq!(pin_text(&format!("{C}\n")).unwrap(), C);
        assert_eq!(pin_text(&format!("  {C} \r\n")).unwrap(), C);
        // Whitespace inside, a second line or a short id are not a commit (the hook once let
        // "20 hex + space + 20 hex" through).
        assert!(pin_text(&format!("{} {}", &C[..20], &C[20..])).is_err());
        assert!(pin_text(&format!("{}\n{}", &C[..20], &C[20..])).is_err());
        assert!(pin_text(&C[..39]).is_err());
        assert!(pin_text(&C.to_uppercase()).is_err());
        assert!(pin_text("").is_err());
    }

    #[test]
    fn reads_the_runtime_rev_from_cargo_toml() {
        let toml = format!(
            "[dependencies]\nserde = \"1\"\nperihelion-runtime = {{ git = \"https://github.com/petralithic/perihelion\", rev = \"{C}\" }}\n"
        );
        assert_eq!(cargo_runtime_rev(&toml), Some(C));
        assert_eq!(cargo_runtime_rev("[dependencies]\nserde = \"1\"\n"), None);
    }

    #[test]
    fn the_tree_pins_agree() {
        // games/acit, from rust/acit-lift: the checked-in pins match each other.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pin = runtime_pin(&root).unwrap();
        for toml in CARGO_PINS {
            let text = fs::read_to_string(root.join(toml)).unwrap();
            assert_eq!(cargo_runtime_rev(&text), Some(pin.as_str()), "{toml}");
        }
    }
}

/// The C and C++ compiler launchers for the native configure: each one's
/// `CMAKE_<LANG>_COMPILER_LAUNCHER` from the environment, else sccache when
/// it is on PATH, so every Android build goes through the compiler cache. Passed on every
/// configure, so a build dir configured before without one picks it up too. A launcher given with
/// `--define` wins.
fn compiler_launchers(defines: &[String]) -> Vec<(&'static str, String)> {
    let sccache = env::var_os("PATH")
        .into_iter()
        .flat_map(|p| env::split_paths(&p).collect::<Vec<_>>())
        .map(|d| {
            d.join(if cfg!(windows) {
                "sccache.exe"
            } else {
                "sccache"
            })
        })
        .find(|p| p.is_file())
        .map(|p| p.display().to_string());
    pick_launchers(defines, |k| env::var(k).ok(), sccache.as_deref())
}

fn pick_launchers(
    defines: &[String],
    var: impl Fn(&str) -> Option<String>,
    sccache: Option<&str>,
) -> Vec<(&'static str, String)> {
    ["C", "CXX"]
        .into_iter()
        .filter_map(|lang| {
            let key = format!("CMAKE_{lang}_COMPILER_LAUNCHER");
            if defines.iter().any(|d| d.starts_with(&format!("{key}="))) {
                return None;
            }
            var(&key)
                .filter(|v| !v.is_empty())
                .or_else(|| sccache.map(str::to_owned))
                .map(|l| (lang, l))
        })
        .collect()
}

#[cfg(test)]
mod launcher_tests {
    use super::pick_launchers;

    #[test]
    fn env_then_sccache_and_defines_win() {
        let none = |_: &str| None;
        assert_eq!(
            pick_launchers(&[], none, Some("/bin/sccache")),
            [("C", "/bin/sccache".into()), ("CXX", "/bin/sccache".into())]
        );
        assert!(pick_launchers(&[], none, None).is_empty());
        let env = |k: &str| (k == "CMAKE_C_COMPILER_LAUNCHER").then(|| "ccache".to_owned());
        let d = ["CMAKE_CXX_COMPILER_LAUNCHER=x".to_owned()];
        assert_eq!(pick_launchers(&d, env, Some("s")), [("C", "ccache".into())]);
    }
}
