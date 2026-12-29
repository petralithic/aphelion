//! release-artifacts: every 1.0 release file from one commit, with its checksums and the
//! release-file checks.
//!
//! `release-artifacts COMMIT [options]`, run from anywhere in the Aphelion repository:
//!
//! 1. A detached worktree at COMMIT, `.worktrees/release-<short>` (reused when it is already
//!    there at that commit). Its `games/acit/tools/` gets Perihelion at `perihelion.rev`
//!    (fetched, depth 1) and the Windows build's pinned sources and prebuilt SDL DLLs, cloned
//!    (APFS `cp -c`) from a tools/ that acit-lift's `setup` (Windows) already filled.
//! 2. `package-macos --android-ndk NDK`: the macOS app and kit, with the iOS engine and the
//!    Android kit. `aphelion build --android --without-update` from --game-data, once per phone
//!    type: the Android apps, with the game's program built in and none of the disc's or the
//!    update's files. `package-pc --target windows`, cross-built here. `package-pc --target linux`
//!    in the OrbStack x86_64 Linux machine (the Linux launcher links the system's libudev). Both
//!    take the Android kit from the macOS release in --out. Each
//!    build is an agentq job where agentq is installed. Rust paths are remapped (`--remap-path-prefix`), so binaries name
//!    `~` instead of the build machine's home folder.
//! 3. `SHA256SUMS` over the archives, then the checks on each archive, unpacked: no PS3 file
//!    types by extension, no SCE or big-endian (PowerPC) ELF headers except the menu keycaps
//!    texture, no disc key from the keys file (as hex text or raw bytes; never printed), and no
//!    personal detail: the home folder, the user name and every regex in the patterns file.
//! 4. Prints the output folder.
//!
//! Options:
//!   --out DIR          output folder (default games/acit/out/release-<short> in the main checkout)
//!   --only LIST        some of macos,android,windows,linux (default all)
//!   --tools-from DIR   a games/acit/tools with sdl3-win and sdl2-win (default: the first
//!                      worktree or checkout that has them)
//!   --ndk DIR          Android NDK (default ANDROID_NDK_HOME, else the newest under
//!                      ~/Library/Android/sdk/ndk)
//!   --vm NAME          OrbStack machine for Linux (default aph-linux-x64)
//!   --linux-root DIR   the Ubuntu 22.04 system folder in that machine which Linux is built in
//!                      (default ~/aph/lp/jammy there): a build needs its builder's glibc or newer
//!   --keys FILE        disc keys to look for (default ~/.config/ps3-disc-keys/keys.txt)
//!   --patterns FILE    personal-detail regexes, one per line (default APH_RELEASE_PATTERNS)
//!   --android-keystore FILE  the key the Android app is signed with (default the release key
//!                      under ~/Library/Application Support/Aphelion/android)
//!   --game-data DIR    the disc's files and update 1.20, as the launcher's set-up takes them: the
//!                      Android apps' program is made from it
//!   --no-queue         run the builds directly (when already inside an agentq job)
//!   --check-only       skip steps 1-2: checksums and checks on the archives already in --out
//!   --dry-run          print the steps without running them

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use acit_lift::Result;
use acit_lift::package::{launcher_version, output, players_own, run, walk};
use regex::bytes::{Regex, RegexBuilder};
use sha2::{Digest, Sha256};

const USAGE: &str = "usage: release-artifacts COMMIT [--out DIR] [--only macos,android,windows,linux] \
[--tools-from DIR] [--ndk DIR] [--vm NAME] [--linux-root DIR] [--keys FILE] [--patterns FILE] [--android-keystore FILE] [--game-data DIR] [--no-queue] \
[--check-only] [--dry-run]";

/// PS3 binaries, packages, keys, disc images and the game's media, by extension.
const PS3_EXTENSIONS: &[&str] = &[
    "elf", "self", "sprx", "prx", "psarc", "pkg", "dkey", "rap", "edat", "sdat", "iso", "at3",
    "bik", "pam", "sfo",
];

/// The pinned sources the Windows and Linux builds compile, cloned from `--tools-from`.
const PC_SOURCES: &[&str] = &["SDL3-src", "Vulkan-Headers", "glslang-src", "zlib"];

/// The Windows build's prebuilt SDL DLLs, also cloned from `--tools-from`.
const WINDOWS_PREBUILT: &[&str] = &["sdl3-win", "sdl2-win"];

/// The tools/ entries to clone for `only`.
fn tools_for(only: &[Platform]) -> Vec<&'static str> {
    let mut d = Vec::new();
    if only.iter().any(|p| *p != Platform::Macos) {
        d.extend(PC_SOURCES);
    }
    if only.contains(&Platform::Windows) {
        d.extend(WINDOWS_PREBUILT);
    }
    d
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Platform {
    Macos,
    Android,
    Windows,
    Linux,
}

impl Platform {
    const fn name(self) -> &'static str {
        match self {
            Self::Macos => "macos",
            Self::Android => "android",
            Self::Windows => "windows",
            Self::Linux => "linux",
        }
    }
}

struct Opts {
    commit: String,
    out: Option<PathBuf>,
    only: Vec<Platform>,
    tools_from: Option<PathBuf>,
    ndk: Option<PathBuf>,
    vm: String,
    linux_root: String,
    keys: Option<PathBuf>,
    patterns: Option<PathBuf>,
    keystore: Option<PathBuf>,
    game_data: Option<PathBuf>,
    queue: bool,
    check_only: bool,
    dry: bool,
}

fn parse() -> Result<Opts> {
    let mut o = Opts {
        commit: String::new(),
        out: None,
        only: vec![
            Platform::Macos,
            Platform::Android,
            Platform::Windows,
            Platform::Linux,
        ],
        tools_from: None,
        ndk: None,
        vm: "aph-linux-x64".into(),
        linux_root: "$HOME/aph/lp/jammy".into(),
        keys: None,
        patterns: env::var_os("APH_RELEASE_PATTERNS").map(PathBuf::from),
        keystore: None,
        game_data: None,
        queue: true,
        check_only: false,
        dry: false,
    };
    let mut it = env::args().skip(1);
    while let Some(a) = it.next() {
        let mut val = || {
            it.next()
                .ok_or_else(|| format!("{a} needs a value\n{USAGE}"))
        };
        match a.as_str() {
            "--out" => o.out = Some(val()?.into()),
            "--tools-from" => o.tools_from = Some(val()?.into()),
            "--ndk" => o.ndk = Some(val()?.into()),
            "--vm" => o.vm = val()?,
            "--linux-root" => o.linux_root = val()?,
            "--keys" => o.keys = Some(val()?.into()),
            "--patterns" => o.patterns = Some(val()?.into()),
            "--android-keystore" => o.keystore = Some(val()?.into()),
            "--game-data" => o.game_data = Some(val()?.into()),
            "--only" => {
                o.only = val()?
                    .split(',')
                    .map(|p| match p.trim() {
                        "macos" => Ok(Platform::Macos),
                        "android" => Ok(Platform::Android),
                        "windows" => Ok(Platform::Windows),
                        "linux" => Ok(Platform::Linux),
                        x => Err(format!("--only: unknown platform {x}")),
                    })
                    .collect::<Result<_>>()?;
            }
            "--no-queue" => o.queue = false,
            "--check-only" => o.check_only = true,
            "--dry-run" => o.dry = true,
            _ if a.starts_with('-') || !o.commit.is_empty() => return Err(USAGE.into()),
            _ => o.commit = a,
        }
    }
    if o.commit.is_empty() {
        return Err(USAGE.into());
    }
    Ok(o)
}

fn home() -> Result<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set".into())
}

/// Runs `c`, or only prints it on a dry run.
fn step(dry: bool, what: &str, c: &mut Command) -> Result<()> {
    println!("== {what}\n   {c:?}");
    if dry { Ok(()) } else { run(c) }
}

/// The main checkout: the first entry of `git worktree list`.
fn main_checkout() -> Result<PathBuf> {
    let list = output(Command::new("git").args(["worktree", "list", "--porcelain"]))?;
    list.lines()
        .find_map(|l| l.strip_prefix("worktree "))
        .map(PathBuf::from)
        .ok_or_else(|| "not inside the Aphelion repository".into())
}

/// The newest NDK under the Android SDK, by version number.
fn default_ndk() -> Option<PathBuf> {
    if let Some(n) = env::var_os("ANDROID_NDK_HOME") {
        return Some(n.into());
    }
    let dir = home().ok()?.join("Library/Android/sdk/ndk");
    let key = |p: &PathBuf| -> Vec<u64> {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .split('.')
            .map(|x| x.parse().unwrap_or(0))
            .collect()
    };
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .max_by_key(key)
}

/// A tools/ the Windows setup filled: the given one, else the first worktree's or checkout's.
fn windows_tools(repo: &Path, given: Option<&Path>) -> Option<PathBuf> {
    let ready = |t: &Path| {
        t.join("sdl3-win/bin/SDL3.dll").is_file() && t.join("sdl2-win/lib/x64/SDL2.dll").is_file()
    };
    if let Some(g) = given {
        return ready(g).then(|| g.to_path_buf());
    }
    let mut cands = vec![repo.join("games/acit/tools")];
    if let Ok(d) = fs::read_dir(repo.join(".worktrees")) {
        let mut w: Vec<PathBuf> = d
            .flatten()
            .map(|e| e.path().join("games/acit/tools"))
            .collect();
        w.sort();
        cands.extend(w);
    }
    cands.into_iter().find(|t| ready(t))
}

/// The worktree at `commit`, made or reused, with Perihelion at its pin and, for Windows and
/// Linux, the tools they need cloned from `from`.
fn prepare(o: &Opts, repo: &Path, wt: &Path, commit: &str, from: Option<&Path>) -> Result<()> {
    if wt.exists() {
        let head = output(
            Command::new("git")
                .arg("-C")
                .arg(wt)
                .args(["rev-parse", "HEAD"]),
        )?;
        if head.trim() != commit {
            return Err(format!(
                "{} is at {}, not {commit}: remove it first (git worktree remove)",
                wt.display(),
                head.trim()
            ));
        }
        println!("== reusing {}", wt.display());
    } else {
        step(
            o.dry,
            "worktree",
            Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(["worktree", "add", "--detach"])
                .arg(wt)
                .arg(commit),
        )?;
    }
    let tools = wt.join("games/acit/tools");
    if let Some(from) = from {
        for d in tools_for(&o.only) {
            if !tools.join(d).exists() {
                if !o.dry {
                    fs::create_dir_all(&tools).map_err(|e| format!("{}: {e}", tools.display()))?;
                }
                step(
                    o.dry,
                    &format!("tools/{d}"),
                    Command::new("cp")
                        .args(["-c", "-R"])
                        .arg(from.join(d))
                        .arg(tools.join(d)),
                )?;
            }
        }
    }
    let p = tools.join("perihelion");
    let rev = if o.dry && !wt.exists() {
        output(
            Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(["show", &format!("{commit}:games/acit/perihelion.rev")]),
        )?
    } else {
        fs::read_to_string(wt.join("games/acit/perihelion.rev")).map_err(|e| e.to_string())?
    };
    let rev = rev.trim();
    if p.join(".git").exists()
        && output(
            Command::new("git")
                .arg("-C")
                .arg(&p)
                .args(["rev-parse", "HEAD"]),
        )?
        .trim()
            == rev
    {
        return Ok(());
    }
    if !p.join(".git").exists() {
        step(
            o.dry,
            "perihelion: init",
            Command::new("git").args(["init", "-q"]).arg(&p),
        )?;
        step(
            o.dry,
            "perihelion: remote",
            Command::new("git").arg("-C").arg(&p).args([
                "remote",
                "add",
                "origin",
                "https://github.com/petralithic/perihelion",
            ]),
        )?;
    }
    let git = |args: &[&str]| {
        let mut c = Command::new("git");
        c.arg("-C")
            .arg(&p)
            .args(["-c", "core.autocrlf=false", "-c", "core.eol=lf"])
            .args(args);
        c
    };
    step(
        o.dry,
        &format!("perihelion: fetch {rev}"),
        &mut git(&["fetch", "-q", "--depth", "1", "origin", rev]),
    )?;
    step(
        o.dry,
        "perihelion: checkout",
        &mut git(&["checkout", "-q", "-f", "--detach", "FETCH_HEAD"]),
    )
}

/// Whether agentq, a job queue some machines run heavy builds through, is on PATH.
fn has_agentq() -> bool {
    env::var_os("PATH").is_some_and(|p| env::split_paths(&p).any(|d| d.join("agentq").is_file()))
}

/// A build: an agentq job where there is one, unless `--no-queue`.
fn build(o: &Opts, label: &str, repo: &Path, argv: &[String]) -> Result<()> {
    let mut c = if o.queue && has_agentq() {
        let mut c = Command::new("agentq");
        c.args(["run", "--label", label, "--no-retry", "--project"])
            .arg(repo)
            .arg("--")
            .args(argv);
        c
    } else {
        let mut c = Command::new(&argv[0]);
        c.args(&argv[1..]);
        c
    };
    step(o.dry, label, &mut c)
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// The packaging steps for each platform in `--only`.
/// The Android apps: one for every phone and two for newer chips, by the `APH_MARCH` each is
/// compiled for. An app for a chip the phone doesn't have closes at once.
const ANDROID_APPS: &[(&str, Option<&str>)] = &[
    ("generic", None),
    ("snapdragon", Some("armv8.6-a+fp16")),
    ("mali-armv9", Some("armv9-a+fp16+i8mm+bf16")),
];

/// The launcher makes each app from `data` in a home of its own, without the update: the program
/// is built in, and the player's own disc and update 1.20 are asked for on the phone.
#[allow(clippy::too_many_arguments)]
fn android(
    o: &Opts,
    label: &str,
    repo: &Path,
    wt: &Path,
    out: &Path,
    version: &str,
    home: &str,
    key: &Path,
    data: &Path,
) -> Result<()> {
    let state = wt.join("target/android-home");
    let apks = state.join("android");
    if !o.dry {
        fs::create_dir_all(&apks).map_err(|e| format!("{}: {e}", apks.display()))?;
        // A link, so the key isn't copied into a build folder.
        let link = apks.join("aphelion.keystore");
        if fs::symlink_metadata(&link).is_ok() {
            fs::remove_file(&link).map_err(|e| format!("{}: {e}", link.display()))?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(key, &link).map_err(|e| format!("{}: {e}", link.display()))?;
        #[cfg(not(unix))]
        fs::copy(key, &link).map_err(|e| format!("{}: {e}", link.display()))?;
    }
    let launcher = |march: Option<&str>, args: &[&str]| -> Vec<String> {
        let mut a: Vec<String> = ["env", "-u", "APH_MARCH"].map(String::from).to_vec();
        a.push(format!("RUSTFLAGS=--remap-path-prefix={home}=~"));
        a.push(format!("CFLAGS=-ffile-prefix-map={home}=~"));
        a.push(format!("CXXFLAGS=-ffile-prefix-map={home}=~"));
        a.push(format!("CARGO_TARGET_DIR={}", s(&wt.join("target"))));
        a.push(format!("APHELION_HOME={}", s(&state)));
        a.extend(march.map(|m| format!("APH_MARCH={m}")));
        a.extend(["cargo", "run", "--release", "--manifest-path"].map(String::from));
        a.push(s(&wt.join("Cargo.toml")));
        a.extend(["-p", "aphelion-launcher", "--bin", "aphelion", "--"].map(String::from));
        a.extend(args.iter().map(ToString::to_string));
        a
    };
    build(
        o,
        label,
        repo,
        &launcher(None, &["setup", "--game-data", &s(data)]),
    )?;
    for &(name, march) in ANDROID_APPS {
        // CMake reads APH_MARCH only when it configures, and the last app is not this one.
        let native = state.join("work/BCUS98124-1.20/android");
        if !o.dry {
            if native.exists() {
                fs::remove_dir_all(&native).map_err(|e| format!("{}: {e}", native.display()))?;
            }
            for old in apks_in(&apks)? {
                fs::remove_file(&old).map_err(|e| format!("{}: {e}", old.display()))?;
            }
        }
        build(
            o,
            &format!("{label}-{name}"),
            repo,
            &launcher(
                march,
                &[
                    "build",
                    "--android",
                    "--without-update",
                    "--accept-android-sdk-license",
                    "--kit",
                    &s(wt),
                ],
            ),
        )?;
        if !o.dry {
            let made = apks_in(&apks)?
                .pop()
                .ok_or_else(|| format!("the {name} build left no APK in {}", apks.display()))?;
            let to = out.join(format!("Aphelion-{version}-android-{name}.apk"));
            fs::copy(&made, &to).map_err(|e| format!("{}: {e}", to.display()))?;
        }
    }
    Ok(())
}

fn apks_in(dir: &Path) -> Result<Vec<PathBuf>> {
    Ok(fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "apk"))
        .collect())
}

fn package(o: &Opts, repo: &Path, wt: &Path, out: &Path) -> Result<()> {
    let home = s(&home()?);
    let acit = wt.join("games/acit");
    let manifest = s(&acit.join("rust/acit-lift/Cargo.toml"));
    let remap = format!("RUSTFLAGS=--remap-path-prefix={home}=~");
    let cargo_run = |bin: &str| -> Vec<String> {
        [
            "cargo",
            "run",
            "--release",
            "--manifest-path",
            &manifest,
            "--bin",
            bin,
            "--",
        ]
        .map(String::from)
        .to_vec()
    };
    if !o.dry {
        fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    }
    let version = if o.dry {
        "VERSION".into()
    } else {
        launcher_version(wt)?
    };
    let mac_kit = out.join(format!("Aphelion-{version}-macos/kit"));
    if !o.dry
        && !o.only.contains(&Platform::Macos)
        && o.only
            .iter()
            .any(|p| matches!(p, Platform::Windows | Platform::Linux))
        && !mac_kit.is_dir()
    {
        return Err(format!(
            "{} is missing: the Windows and Linux releases take their Android parts from it; build macos too",
            mac_kit.display()
        ));
    }
    for &p in &o.only {
        let label = format!("rel-art-{}", p.name());
        match p {
            Platform::Macos => {
                let ndk = o.ndk.clone().or_else(default_ndk).ok_or(
                    "no Android NDK: pass --ndk or set ANDROID_NDK_HOME (the kit carries Android)",
                )?;
                let mut a = vec![
                    "env".into(),
                    remap.clone(),
                    format!("CARGO_TARGET_DIR={}", s(&wt.join("target"))),
                ];
                a.extend(cargo_run("package-macos"));
                a.extend(["--root".into(), s(&acit), "--out".into(), s(out)]);
                a.extend(["--android-ndk".into(), s(&ndk)]);
                build(o, &label, repo, &a)?;
            }
            Platform::Android => {
                let key = o.keystore.clone().unwrap_or_else(|| {
                    PathBuf::from(&home).join(
                        "Library/Application Support/Aphelion/android/aphelion-release.keystore",
                    )
                });
                // The launcher would make a missing key, and the app's next version could then not
                // install over this one.
                if !o.dry && !key.is_file() {
                    return Err(format!("no signing key at {}", key.display()));
                }
                let data = o.game_data.as_deref().ok_or(
                    "the Android app has the game's program built in: pass --game-data with the disc's files and update 1.20",
                )?;
                android(o, &label, repo, wt, out, &version, &home, &key, data)?;
            }
            Platform::Windows => {
                // zig's cargo-zigbuild and the compiler cache don't mix (win-kit runs).
                let mut a = vec![
                    "env".into(),
                    remap.clone(),
                    "RUSTC_WRAPPER=".into(),
                    "CARGO_BUILD_RUSTC_WRAPPER=".into(),
                    format!("CARGO_TARGET_DIR={}", s(&wt.join("target-windows"))),
                ];
                a.extend(cargo_run("package-pc"));
                a.extend([
                    "--root".into(),
                    s(&acit),
                    "--target".into(),
                    "windows".into(),
                ]);
                a.extend(["--out".into(), s(out)]);
                a.extend(["--android-kit".into(), s(&mac_kit)]);
                build(o, &label, repo, &a)?;
            }
            Platform::Linux => {
                let sh = linux_script(
                    &o.linux_root,
                    &home,
                    &s(&acit),
                    &manifest,
                    &s(out),
                    &s(&mac_kit),
                );
                let was_running = output(Command::new("orb").arg("list"))
                    .is_ok_and(|l| machine_running(&l, &o.vm));
                let built = build(
                    o,
                    &label,
                    repo,
                    &[
                        "orb".into(),
                        "-m".into(),
                        o.vm.clone(),
                        "bash".into(),
                        "-c".into(),
                        sh,
                    ],
                );
                // Stopped after a failed build too, if this run started it.
                if !was_running {
                    step(
                        o.dry,
                        "stop the Linux machine",
                        Command::new("orb").arg("stop").arg(&o.vm),
                    )?;
                }
                built?;
            }
        }
    }
    Ok(())
}

/// Builds Linux in an old Ubuntu inside the machine, so players' older systems can start it. Its
/// own target folder and cargo (the Mac's compiler-cache wrapper is a Mac binary), both home
/// folders remapped.
fn linux_script(
    root: &str,
    home: &str,
    acit: &str,
    manifest: &str,
    out: &str,
    mac_kit: &str,
) -> String {
    format!(
        r#"set -eu
J="{root}"
[ -x "$J/usr/bin/cc" ] || {{ echo "no Ubuntu with a compiler in $J: pass --linux-root" >&2; exit 3; }}
M="proc sys dev dev/pts tmp home/$USER Users"
unmount() {{ for m in Users "home/$USER" tmp dev/pts dev sys proc; do
  if mountpoint -q "$J/$m"; then sudo umount "$J/$m"; fi; done; }}
unmount; trap unmount EXIT
for m in $M; do sudo mkdir -p "$J/$m"; sudo mount --bind "/$m" "$J/$m"; done
sudo chroot --userspec="$(id -u):$(id -g)" "$J" env -i HOME="$HOME" USER="$USER" LANG=C.UTF-8 \
  PATH="$HOME/.cargo/bin:/usr/bin:/bin" RUSTC_WRAPPER= CARGO_BUILD_RUSTC_WRAPPER= \
  CARGO_TARGET_DIR="$HOME/aph/release-target-old-glibc" \
  RUSTFLAGS="--remap-path-prefix={home}=~ --remap-path-prefix=$HOME=~" \
  bash -c 'cd "$1" && exec cargo run --release --manifest-path "$2" --bin package-pc -- \
    --root "$1" --target linux --out "$3" --android-kit "$4"' _ '{acit}' '{manifest}' '{out}' '{mac_kit}'
"#
    )
}

/// Whether `orb list` shows the machine named exactly `vm` running.
fn machine_running(list: &str, vm: &str) -> bool {
    list.lines().any(|l| {
        let mut w = l.split_whitespace();
        w.next() == Some(vm) && w.any(|x| x == "running")
    })
}

/// The release archives at the top of `out`.
fn archives(out: &Path) -> Result<Vec<PathBuf>> {
    let mut a: Vec<PathBuf> = fs::read_dir(out)
        .map_err(|e| format!("{}: {e}", out.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            p.is_file() && (n.ends_with(".zip") || n.ends_with(".tar.gz") || n.ends_with(".apk"))
        })
        .collect();
    a.sort();
    Ok(a)
}

fn sha256(p: &Path) -> Result<String> {
    let mut f = fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    }))
}

/// What the release checks look for.
struct Checks {
    keys: Vec<Vec<u8>>,
    personal: Vec<Regex>,
}

impl Checks {
    fn load(keys: &Path, patterns: Option<&Path>) -> Result<Self> {
        let mut k = Vec::new();
        if let Ok(text) = fs::read_to_string(keys) {
            // Whole bytes only: an odd run has no raw form.
            let hex = Regex::new("(?:[0-9A-Fa-f]{2}){16,32}").map_err(|e| e.to_string())?;
            for m in hex.find_iter(text.as_bytes()) {
                let h = String::from_utf8_lossy(m.as_bytes()).into_owned();
                let raw: Option<Vec<u8>> = (0..h.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok())
                    .collect();
                k.push(h.to_ascii_lowercase().into_bytes());
                k.push(h.to_ascii_uppercase().into_bytes());
                k.extend(raw);
            }
        }
        if k.is_empty() {
            return Err(format!("no disc keys read from {}", keys.display()));
        }
        let mut pats = vec![regex::escape(&s(&home()?))];
        if let Ok(u) = env::var("USER").or_else(|_| env::var("USERNAME"))
            && u.len() > 2
        {
            pats.push(regex::escape(&u));
        }
        match patterns {
            Some(p) => {
                let text = fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
                pats.extend(
                    text.lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty() && !l.starts_with('#'))
                        .map(String::from),
                );
            }
            None => eprintln!(
                "release-artifacts: no --patterns or APH_RELEASE_PATTERNS: personal check covers \
                 only the home folder and user name"
            ),
        }
        let personal = pats
            .iter()
            .map(|p| {
                RegexBuilder::new(p)
                    .case_insensitive(true)
                    .build()
                    .map_err(|e| format!("pattern {p}: {e}"))
            })
            .collect::<Result<_>>()?;
        Ok(Self { keys: k, personal })
    }

    /// The problems with one file of a release; `rel` is its path inside the archive.
    fn file(&self, rel: &str, data: &[u8]) -> Vec<String> {
        let mut bad = Vec::new();
        let lower = rel.to_ascii_lowercase();
        let ext = lower
            .rsplit('/')
            .next()
            .unwrap_or("")
            .rsplit_once('.')
            .map(|(_, e)| e);
        if ext.is_some_and(|e| PS3_EXTENSIONS.contains(&e)) {
            bad.push(format!("{rel}: a PS3 file type"));
        }
        if players_own(Path::new(rel), data) {
            bad.push(format!(
                "{rel}: a file of update 1.20, or a player's own iPhone app"
            ));
        }
        // A player's APK holds their game, and theirs only.
        if ext == Some("apk") || format!("/{lower}").contains("/assets/update/") {
            bad.push(format!("{rel}: a player's own Android build"));
        }
        if !lower.contains("menu_keycaps") && console_binary(data) {
            bad.push(format!("{rel}: a PS3 (SCE or big-endian ELF) binary"));
        }
        if let Some(n) = newest_glibc(data).filter(|&n| n > GLIBC_MINOR) {
            bad.push(format!(
                "{rel}: needs glibc 2.{n}, and INSTALL.md promises 2.{GLIBC_MINOR}"
            ));
        }
        if self
            .keys
            .iter()
            .any(|k| memchr::memmem::find(data, k).is_some())
        {
            bad.push(format!("{rel}: holds a disc key"));
        }
        for r in &self.personal {
            if r.is_match(rel.as_bytes()) || r.is_match(data) {
                bad.push(format!("{rel}: matches personal pattern {}", r.as_str()));
            }
        }
        bad
    }
}

/// The newest glibc a Linux player needs, Ubuntu 22.04's: 2.this.
const GLIBC_MINOR: u32 = 35;

/// The newest glibc symbol version an ELF file names (`GLIBC_2.35` is 35).
fn newest_glibc(data: &[u8]) -> Option<u32> {
    if !data.starts_with(b"\x7fELF") {
        return None;
    }
    memchr::memmem::find_iter(data, b"GLIBC_2.")
        .filter_map(|at| {
            let digits = &data[at + 8..];
            let n = digits.iter().take_while(|c| c.is_ascii_digit()).count();
            std::str::from_utf8(&digits[..n]).ok()?.parse().ok()
        })
        .max()
}

/// An SCE container, or an ELF for a big-endian machine (the PS3's PowerPC and SPU code): the
/// release's own ELF binaries (Linux, Android) are little-endian.
fn console_binary(data: &[u8]) -> bool {
    data.starts_with(b"SCE\0") || (data.starts_with(b"\x7fELF") && data.get(5) == Some(&2))
}

/// Unpacks `archive` into `dir` and checks every file in it.
fn check_archive(c: &Checks, archive: &Path, dir: &Path) -> Result<Vec<String>> {
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let apk = archive.extension().is_some_and(|e| e == "apk");
    if apk {
        // ditto can't read an app's signature block.
        run(Command::new("unzip")
            .arg("-q")
            .arg(archive)
            .arg("-d")
            .arg(dir))?;
    } else if archive.extension().is_some_and(|e| e == "zip") {
        run(Command::new("ditto")
            .args(["-x", "-k"])
            .arg(archive)
            .arg(dir))?;
    } else {
        run(Command::new("tar")
            .arg("-xzf")
            .arg(archive)
            .arg("-C")
            .arg(dir))?;
    }
    let mut bad = check_tree(c, dir)?;
    if apk {
        bad.extend(android_app_problems(dir));
    }
    fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
    Ok(bad)
}

/// What is wrong with an unpacked Android app: it has the game's program built in, and nothing of
/// the update or the disc, which are the player's own (AGENTS.md, owner, 2026-12-26).
fn android_app_problems(dir: &Path) -> Vec<String> {
    let mut bad = Vec::new();
    if !dir.join("lib/arm64-v8a/libmain.so").is_file() {
        bad.push("lib/arm64-v8a/libmain.so is missing: the game's program isn't built in".into());
    }
    if dir.join("assets/update").exists() {
        bad.push("assets/update: the update's own files, which never ship".into());
    }
    if !dir.join("assets/LICENSE-MIT.txt").is_file() {
        bad.push("assets/LICENSE-MIT.txt is missing: the MIT notices go with the app".into());
    }
    bad
}

/// The problems with every file and link under `dir`.
fn check_tree(c: &Checks, dir: &Path) -> Result<Vec<String>> {
    let mut bad = Vec::new();
    for f in walk(dir)? {
        let kind = fs::symlink_metadata(&f)
            .map_err(|e| format!("{}: {e}", f.display()))?
            .file_type();
        if kind.is_dir() {
            continue;
        }
        let rel = f
            .strip_prefix(dir)
            .unwrap_or(&f)
            .to_string_lossy()
            .replace('\\', "/");
        // A link ships its target's path as text, which can name the build machine's folders.
        let data = if kind.is_symlink() {
            fs::read_link(&f).map(|t| t.into_os_string().into_encoded_bytes())
        } else {
            fs::read(&f)
        }
        .map_err(|e| format!("{}: {e}", f.display()))?;
        bad.extend(c.file(&rel, &data));
    }
    Ok(bad)
}

/// SHA256SUMS and the checks; true when every archive is clean.
fn verify(o: &Opts, out: &Path) -> Result<bool> {
    println!(
        "== SHA256SUMS and release-file checks on the archives in {}",
        out.display()
    );
    if o.dry {
        return Ok(true);
    }
    let list = archives(out)?;
    if list.is_empty() {
        return Err(format!("no .zip, .tar.gz or .apk in {}", out.display()));
    }
    let mut sums = String::new();
    for a in &list {
        let _ = writeln!(
            sums,
            "{}  {}",
            sha256(a)?,
            a.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    fs::write(out.join("SHA256SUMS"), &sums).map_err(|e| e.to_string())?;
    print!("{sums}");
    let keys = o.keys.clone().map_or_else(
        || home().map(|h| h.join(".config/ps3-disc-keys/keys.txt")),
        Ok,
    )?;
    let c = Checks::load(&keys, o.patterns.as_deref())?;
    let mut clean = true;
    for a in &list {
        let name = a
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let bad = check_archive(&c, a, &out.join(".check").join(&name))?;
        if bad.is_empty() {
            println!("{name}: clean");
        } else {
            clean = false;
            println!("{name}: {} problems", bad.len());
            for b in bad.iter().take(50) {
                println!("  {b}");
            }
        }
    }
    let _ = fs::remove_dir(out.join(".check"));
    Ok(clean)
}

fn go(o: &Opts) -> Result<bool> {
    let repo = main_checkout()?;
    let commit = output(Command::new("git").arg("-C").arg(&repo).args([
        "rev-parse",
        "--verify",
        &format!("{}^{{commit}}", o.commit),
    ]))?
    .trim()
    .to_string();
    let short = &commit[..12.min(commit.len())];
    let out = o
        .out
        .clone()
        .unwrap_or_else(|| repo.join("games/acit/out").join(format!("release-{short}")));
    let out = if out.is_absolute() {
        out
    } else {
        env::current_dir().map_err(|e| e.to_string())?.join(out)
    };
    if !o.check_only {
        let wt = repo.join(".worktrees").join(format!("release-{short}"));
        let from = if tools_for(&o.only).is_empty() {
            None
        } else {
            Some(windows_tools(&repo, o.tools_from.as_deref()).ok_or(
                "no tools/ with sdl3-win and sdl2-win: run acit-lift's setup once (on Windows), or \
                 pass --tools-from",
            )?)
        };
        prepare(o, &repo, &wt, &commit, from.as_deref())?;
        package(o, &repo, &wt, &out)?;
    }
    let clean = verify(o, &out)?;
    println!("{}", out.display());
    Ok(clean)
}

fn main() -> ExitCode {
    match parse().and_then(|o| go(&o)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("release-artifacts: the release has problems (above)");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("release-artifacts: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_alone_still_gets_its_sources() {
        assert_eq!(tools_for(&[Platform::Linux]), PC_SOURCES);
        assert!(tools_for(&[Platform::Macos]).is_empty());
        assert_eq!(tools_for(&[Platform::Windows]).len(), 6);
    }

    fn checks() -> Checks {
        Checks {
            keys: vec![
                b"00112233445566778899aabbccddeeff".to_vec(),
                vec![0x00, 0x11, 0x22, 0x33],
            ],
            personal: vec![
                RegexBuilder::new("alice")
                    .case_insensitive(true)
                    .build()
                    .unwrap(),
            ],
        }
    }

    #[test]
    fn host_binaries_pass_and_console_files_fail() {
        let c = checks();
        let le_elf = b"\x7fELF\x02\x01\x01\0rest";
        let be_elf = b"\x7fELF\x02\x02\x01\0rest";
        assert!(c.file("kit/bin/patch-lift", le_elf).is_empty());
        assert_eq!(c.file("x/game.bin", be_elf).len(), 1);
        assert_eq!(c.file("x/a.bin", b"SCE\0....").len(), 1);
        assert!(c.file("kit/source/menu_keycaps.bin", be_elf).is_empty());
        assert_eq!(c.file("x/libsre.PRX", b"text").len(), 1);
        // By its type and as the update's.
        assert_eq!(c.file("x/EBOOT.elf", le_elf).len(), 2);
        assert_eq!(c.file("x/ICON0.PNG", b"x").len(), 1);
        assert_eq!(c.file("Aphelion.ipa", b"PK").len(), 1);
        assert_eq!(c.file("Aphelion-1.0-arm64.apk", b"PK").len(), 1);
        assert_eq!(c.file("kit/assets/update/other.bin", b"x").len(), 1);
    }

    #[test]
    fn keys_and_personal_details_are_found_without_printing_them() {
        let c = checks();
        let bad = c.file("a.txt", b"key 00112233445566778899AABBCCDDEEFF here");
        assert!(
            bad.is_empty(),
            "upper case is a separate entry in a loaded key list"
        );
        let bad = c.file("a.txt", b"key 00112233445566778899aabbccddeeff here");
        assert_eq!(bad, vec!["a.txt: holds a disc key".to_string()]);
        assert_eq!(c.file("b.bin", &[9, 0x00, 0x11, 0x22, 0x33, 9]).len(), 1);
        assert_eq!(c.file("c.txt", b"/home/ALICE/x").len(), 1);
        assert!(c.file("d.txt", b"nothing here").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_links_target_and_name_are_checked() {
        use std::os::unix::fs::symlink;
        let d = env::temp_dir().join(format!("rel-art-links-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("lib")).unwrap();
        symlink("libx.1.dylib", d.join("lib/libx.dylib")).unwrap();
        assert!(check_tree(&checks(), &d).unwrap().is_empty());
        symlink("/home/alice/build", d.join("tools")).unwrap();
        symlink("elsewhere", d.join("x.sprx")).unwrap();
        assert_eq!(check_tree(&checks(), &d).unwrap().len(), 2);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn an_android_app_has_the_program_and_not_the_update() {
        let d = env::temp_dir().join(format!("android-app-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("assets")).unwrap();
        assert_eq!(android_app_problems(&d).len(), 2, "no program, no notices");
        fs::create_dir_all(d.join("lib/arm64-v8a")).unwrap();
        fs::write(d.join("lib/arm64-v8a/libmain.so"), "x").unwrap();
        fs::write(d.join("assets/LICENSE-MIT.txt"), "x").unwrap();
        assert!(android_app_problems(&d).is_empty());
        fs::create_dir_all(d.join("assets/update")).unwrap();
        assert_eq!(android_app_problems(&d).len(), 1);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_machine_is_running_by_its_whole_name() {
        let list = "aph-linux-x64-old  running  ubuntu\naph-linux-x64  stopped  ubuntu\n";
        assert!(!machine_running(list, "aph-linux-x64"));
        assert!(machine_running(list, "aph-linux-x64-old"));
    }

    #[test]
    fn an_odd_digit_after_a_key_keeps_its_raw_form() {
        let d = env::temp_dir().join(format!("rel-art-odd-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let k = d.join("keys.txt");
        fs::write(&k, "00112233445566778899AABBCCDDEEFF0\n").unwrap();
        let raw: Vec<u8> = (0..16u8).map(|i| i * 0x11).collect();
        let c = Checks::load(&k, None).unwrap();
        assert_eq!(c.file("a", &raw).len(), 1);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn loaded_keys_match_either_case_and_raw_bytes() {
        let d = env::temp_dir().join(format!("rel-art-keys-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let k = d.join("keys.txt");
        fs::write(&k, "GAME 00112233445566778899AABBCCDDEEFF\n").unwrap();
        let c = Checks::load(&k, None).unwrap();
        assert_eq!(c.file("a", b"00112233445566778899aabbccddeeff").len(), 1);
        assert_eq!(c.file("a", b"00112233445566778899AABBCCDDEEFF").len(), 1);
        let raw: Vec<u8> = (0..16u8).map(|i| i * 0x11).collect();
        assert_eq!(c.file("a", &raw).len(), 1);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_linux_program_for_a_newer_system_is_refused() {
        let c = checks();
        let old = b"\x7fELF\x02\x01 GLIBC_2.2.5\0GLIBC_2.35\0";
        let new = b"\x7fELF\x02\x01 GLIBC_2.35\0GLIBC_2.43\0GLIBC_2.4\0";
        assert_eq!(c.file("aphelion-launcher", old), Vec::<String>::new());
        assert_eq!(c.file("aphelion-launcher", new).len(), 1);
        assert_eq!(c.file("notes.txt", b"GLIBC_2.43"), Vec::<String>::new());
    }
}
