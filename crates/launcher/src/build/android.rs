//! `aphelion build --android`: the player's APK, built on their desktop from the same lift as
//! the desktop build, then saved to share or installed over USB.
//!
//! What the APK build needs comes pinned and SHA-256 checked, fetched on first use into
//! `<data home>/toolchain` like CMake and Ninja: Eclipse Temurin's JDK 21 (Gradle), and from
//! Google's SDK repository the NDK r30, build-tools 36.0.0, the android-36 platform and
//! platform-tools (adb), laid out as an Android SDK at `toolchain/android-sdk`. Google ships
//! those under the Android SDK License, which the player accepts by passing
//! `--accept-android-sdk-license` once; aphelion records it in the SDK's `licenses/`, as
//! sdkmanager does.
//!
//! The build itself is acit-lift `android-build` (games/acit/android): the NDK compiles the
//! lift into libmain.so, Gradle packages, signs and checks the APK. In a checkout,
//! `android-build setup` first fetches the pinned SDL3, sdl2-compat, glslang and runtime
//! sources with git. The signing key is the player's own (`<data home>/android/aphelion.keystore`,
//! made on the first build), so later builds install over earlier ones.

use super::compile::ninja_step;
use super::exec;
use super::lift::Lifted;
use super::progress::Progress;
use super::toolchain::{self, Archive, Toolchain};
use super::{Error, Kit, Result};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const NDK: &str = "30.0.16248370";
const BUILD_TOOLS: &str = "36.0.0";
const PLATFORM: &str = "android-36";
const PLATFORM_TOOLS: &str = "37.0.4";
const JDK: &str = "21.0.13.1+2";
/// sdkmanager's record that the Android SDK License was accepted (its text's hash).
const SDK_LICENSE: &str = "24333f8a63b6825ea9c5514f83c2829b004d1fee";
const LICENSE_URL: &str = "https://developer.android.com/studio/terms";

/// One pinned SDK piece: the archive, its top folder, and where it goes in the SDK.
struct Piece {
    archive: Archive,
    top: &'static str,
    at: &'static str,
}

#[allow(clippy::too_many_lines, reason = "one table of pinned releases")]
fn pieces(os: &str, arch: &str) -> Option<(Archive, &'static str, Vec<Piece>)> {
    let jdk = match (os, arch) {
        ("macos", "aarch64") => Archive {
            name: "jdk",
            version: JDK,
            url: "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.13.1%2B2/OpenJDK21U-jdk_aarch64_mac_hotspot_21.0.13.1_2.tar.gz",
            sha256: "48067f2b7c958ed104a9d8a5749be7d25220b0a356b4d2d1bcfaab3e16ad0b14",
            bytes: 199_772_678,
            exe: "Contents/Home/bin/java",
        },
        ("macos", "x86_64") => Archive {
            name: "jdk",
            version: JDK,
            url: "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.13.1%2B2/OpenJDK21U-jdk_x64_mac_hotspot_21.0.13.1_2.tar.gz",
            sha256: "1b5eff1741bb83d32e2e19aade71452bb42e40f047c01d3e178d438304c9a26d",
            bytes: 193_986_883,
            exe: "Contents/Home/bin/java",
        },
        ("linux", "x86_64") => Archive {
            name: "jdk",
            version: JDK,
            url: "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.13.1%2B2/OpenJDK21U-jdk_x64_linux_hotspot_21.0.13.1_2.tar.gz",
            sha256: "bb8a93f9ae6e7a693b2b721e85dbeff26ae1a77447985a8d7afcdd9c7cf6222e",
            bytes: 207_869_899,
            exe: "bin/java",
        },
        ("linux", "aarch64") => Archive {
            name: "jdk",
            version: JDK,
            url: "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.13.1%2B2/OpenJDK21U-jdk_aarch64_linux_hotspot_21.0.13.1_2.tar.gz",
            sha256: "8c72816a6b308842d5ed1f13e5826b69c567da4784f7238d7e800efa71fe54b1",
            bytes: 206_031_041,
            exe: "bin/java",
        },
        ("windows", "x86_64") => Archive {
            name: "jdk",
            version: JDK,
            url: "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.13.1%2B2/OpenJDK21U-jdk_x64_windows_hotspot_21.0.13.1_2.zip",
            sha256: "bbebea1469996b276683c9299c227b294f85c847039c82633218186a4ad4fbf2",
            bytes: 205_447_663,
            exe: "bin/java.exe",
        },
        _ => return None,
    };
    let jdk_top = "jdk-21.0.13.1+2";
    // Google's archives: one per OS (the macOS ones are universal), SHA-256 taken from the
    // download whose SHA-1 matched Google's repository2-3.xml.
    let (ndk, ndk_sha, ndk_bytes, bt, bt_sha, bt_bytes, pt, pt_sha, pt_bytes) = match os {
        "macos" => (
            "https://dl.google.com/android/repository/android-ndk-r30-darwin.zip",
            "d125634de97b26deb1e1bb1a562f9d839aa5803d1784a1e414485f5ccbe6739f",
            974_984_488,
            "https://dl.google.com/android/repository/build-tools_r36_macosx.zip",
            "04e7f3a72044de4926fa038fa0e251a37bba1e1c3fb8beab6f8401bfd9eb4bf3",
            79_121_749,
            "https://dl.google.com/android/repository/platform-tools_r37.0.4-darwin.zip",
            "afc79bd65189cd57bbd55ee86cecbf5ceac7df986eb44c089fe20b2797112045",
            16_602_139,
        ),
        "linux" => (
            "https://dl.google.com/android/repository/android-ndk-r30-linux.zip",
            "753611f410d002cfcd3f3dc2ef49aad532089d3180b436c060a90bf0fcb64df2",
            738_633_529,
            "https://dl.google.com/android/repository/build-tools_r36_linux.zip",
            "5d9ac77fb6ff43d9da518a337b4fcf8f9097113df531d99ccefe80ef7ce8250b",
            63_737_259,
            "https://dl.google.com/android/repository/platform-tools_r37.0.4-linux.zip",
            "dc3b78d8707b2163a510bc6a4715315e7735df71282d5112544fceeb96ad9ec8",
            9_562_182,
        ),
        "windows" => (
            "https://dl.google.com/android/repository/android-ndk-r30-windows.zip",
            "b830098aaf18b67a42eb831c404e15e5f2990a474f054ac145b0bc957ac6d729",
            727_980_788,
            "https://dl.google.com/android/repository/build-tools_r36_windows.zip",
            "aa1095cb14d83e483818a748a2c06faaeb8e601561b06a356a119a1b2ca280d3",
            58_699_878,
            "https://dl.google.com/android/repository/platform-tools_r37.0.4-win.zip",
            "03970b47fa3fa4115287c1ed1a47226bbee4d7af467abf42b31ddcdbac02722a",
            8_186_951,
        ),
        _ => return None,
    };
    let pieces = vec![
        Piece {
            archive: Archive {
                name: "android-ndk",
                version: NDK,
                url: ndk,
                sha256: ndk_sha,
                bytes: ndk_bytes,
                exe: "build/cmake/android.toolchain.cmake",
            },
            top: "android-ndk-r30",
            at: "ndk/30.0.16248370",
        },
        Piece {
            archive: Archive {
                name: "android-build-tools",
                version: BUILD_TOOLS,
                url: bt,
                sha256: bt_sha,
                bytes: bt_bytes,
                exe: if os == "windows" {
                    "aapt2.exe"
                } else {
                    "aapt2"
                },
            },
            top: "android-16",
            at: "build-tools/36.0.0",
        },
        Piece {
            archive: Archive {
                name: "android-platform",
                version: PLATFORM,
                url: "https://dl.google.com/android/repository/platform-36_r02.zip",
                sha256: "37607369a28c5b640b3a7998868d45898ebcb777565a0e85f9acf36f29631d2e",
                bytes: 65_878_410,
                exe: "android.jar",
            },
            top: "android-36",
            at: "platforms/android-36",
        },
        Piece {
            archive: Archive {
                name: "android-platform-tools",
                version: PLATFORM_TOOLS,
                url: pt,
                sha256: pt_sha,
                bytes: pt_bytes,
                exe: if os == "windows" { "adb.exe" } else { "adb" },
            },
            top: "platform-tools",
            at: "platform-tools",
        },
    ];
    Some((jdk, jdk_top, pieces))
}

/// The fetched Android tools.
pub struct Sdk {
    pub root: PathBuf,
    pub ndk: PathBuf,
    /// What packaging an APK needs besides; not fetched for a game file.
    app: Option<AppTools>,
}

pub struct AppTools {
    java_home: PathBuf,
    pub adb: PathBuf,
}

impl Sdk {
    pub fn app(&self) -> Result<&AppTools> {
        self.app
            .as_ref()
            .ok_or_else(|| Error::msg("the tools for an APK weren't fetched"))
    }
}

/// Fetches the NDK into `dir` (the toolchain folder) where missing, and unless only a game file
/// is made, the JDK and the other SDK pieces.
pub fn prepare(
    dir: &Path,
    accepted: bool,
    game_file: bool,
    progress: &mut Progress,
) -> Result<Sdk> {
    let (os, arch) = toolchain::host();
    let (jdk, jdk_top, mut pieces) = pieces(os, arch)
        .ok_or_else(|| Error::msg(format!("no pinned Android SDK or JDK for {os} on {arch}")))?;
    let root = dir.join("android-sdk");
    let license = root.join("licenses/android-sdk-license");
    if !fs::read_to_string(&license).is_ok_and(|s| s.contains(SDK_LICENSE)) {
        if !accepted {
            return Err(Error::msg(format!(
                "the Android build downloads Google's NDK, build-tools and platform, which come \
                 under the Android SDK License ({LICENSE_URL}). Read it, then run the build \
                 again with --accept-android-sdk-license to accept it."
            )));
        }
        let parent = license.parent().unwrap_or(&root);
        fs::create_dir_all(parent).map_err(|e| Error::io(parent, &e))?;
        fs::write(&license, format!("\n{SDK_LICENSE}")).map_err(|e| Error::io(&license, &e))?;
        progress.log("Android SDK License accepted (recorded in the SDK's licenses/)");
    }
    let ndk = root.join("ndk").join(NDK);
    if game_file {
        pieces.truncate(1); // the NDK comes first
    }
    let downloads = dir.join("downloads");
    let total = (pieces.len() + 1) as f64;
    let java = if game_file {
        None
    } else {
        Some(toolchain::ensure_in(
            &dir.join(format!("jdk-{JDK}")),
            &downloads,
            &jdk,
            Some(jdk_top),
            progress,
        )?)
    };
    progress.percent(100.0 / total);
    let mut found = Vec::new();
    for (i, p) in pieces.iter().enumerate() {
        found.push(toolchain::ensure_in(
            &root.join(p.at),
            &downloads,
            &p.archive,
            Some(p.top),
            progress,
        )?);
        progress.percent((i + 2) as f64 * 100.0 / total);
    }
    let app = match java {
        None => None,
        Some(java) => Some(AppTools {
            java_home: java
                .parent()
                .and_then(Path::parent)
                .ok_or_else(|| Error::msg("JDK layout"))?
                .to_path_buf(),
            adb: found[3].clone(),
        }),
    };
    Ok(Sdk { root, ndk, app })
}

/// PATH with the toolchain's CMake and Ninja and the JDK in front.
fn path_with(tools: &Toolchain, sdk: &Sdk) -> Result<OsString> {
    let mut dirs: Vec<PathBuf> = [&tools.cmake, &tools.ninja]
        .iter()
        .filter_map(|p| p.parent().map(Path::to_path_buf))
        .collect();
    if let Some(app) = &sdk.app {
        dirs.push(app.java_home.join("bin"));
    }
    if let Some(p) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&p));
    }
    env::join_paths(dirs).map_err(|e| Error::msg(format!("PATH: {e}")))
}

pub struct Inputs<'a> {
    pub kit: &'a Kit,
    pub tools: &'a Toolchain,
    pub sdk: &'a Sdk,
    pub lifted: &'a Lifted,
    pub state: &'a Path,
    pub keystore: &'a Path,
    /// The game data's update 1.20, for the APK.
    /// `None` leaves it out (`--without-update`).
    pub update: Option<&'a Path>,
    pub jobs: Option<usize>,
    /// The game file for the public app instead of an APK.
    pub game_file: bool,
}

/// Builds the APK or the game file; returns its path.
pub fn run(i: &Inputs<'_>, progress: &mut Progress) -> Result<PathBuf> {
    let source = i.kit.source();
    let path = path_with(i.tools, i.sdk)?;
    let tool = |args: &[&str]| {
        let mut c = Command::new(i.kit.tool("android-build"));
        c.args(args)
            .arg("--root")
            .arg(&source)
            .env("PATH", &path)
            .env("ANDROID_HOME", &i.sdk.root)
            .env_remove("ANDROID_SDK_ROOT")
            .env_remove("ANDROID_NDK_HOME");
        if let Some(app) = &i.sdk.app {
            c.env("JAVA_HOME", &app.java_home);
        }
        c
    };
    let sources = source.join("tools/SDL3-src/CMakeLists.txt");
    if !sources.is_file() {
        if i.kit.engine_lib.is_some() {
            return Err(Error::msg(
                "this build kit has no Android sources (tools/SDL3-src): use a release with the \
                 Android kit, or a checkout",
            ));
        }
        progress.log("fetching the Android build's pinned sources (android-build setup)");
        exec::logged("android-build setup", &mut tool(&["setup"]), progress)?;
    }
    let lifted = i
        .lifted
        .recomp
        .parent()
        .ok_or_else(|| Error::msg("lift layout"))?;
    let mut c = tool(&["build"]);
    c.arg("--lifted")
        .arg(lifted)
        .arg("--sdk")
        .arg(&i.sdk.root)
        .arg("--ndk")
        .arg(&i.sdk.ndk)
        .arg("--state")
        .arg(i.state)
        .arg("--keystore")
        .arg(i.keystore);
    if let Some(update) = i.update {
        c.arg("--update").arg(update);
    }
    if i.game_file {
        c.arg("--game-file");
    }
    if let Some(n) = i.jobs {
        c.args(["--jobs", &n.to_string()]);
    }
    c.arg("-D")
        .arg(format!("APH_LIFT_TOOLS={}", i.kit.tools.display()))
        // The hook check re-patches the lift from the executable.
        .arg("-D")
        .arg(format!("APH_ELF={}", i.lifted.elf.display()));
    if let Some(hle) = &i.kit.hle_nids {
        c.arg("-D")
            .arg(format!("APH_HLE_NID_TABLE={}", hle.display()));
    }
    if let Some(android) = i.kit.android_libs() {
        c.arg("-D")
            .arg(format!(
                "APH_ENGINE_LIB={}",
                android.join("libaphelion_engine.a").display()
            ))
            .arg("--files-lib")
            .arg(android.join("libaphelion_files.so"));
    }
    if let Some(parent) = i.keystore.parent() {
        fs::create_dir_all(parent).map_err(|e| Error::io(parent, &e))?;
    }
    let mut apk = None;
    exec::run("android-build", &mut c, progress, |line, p| {
        // The native compile is most of the time; Gradle's packaging the rest.
        if let Some((n, m)) = ninja_step(line) {
            p.percent(n as f64 * 90.0 / m.max(1) as f64);
        } else if line.starts_with("> Task ") {
            p.percent(92.0);
        }
        if let Some(a) = line
            .strip_prefix("APK: ")
            .or_else(|| line.strip_prefix("GAME FILE: "))
        {
            apk = Some(PathBuf::from(a.trim()));
        }
        p.log(line);
    })?;
    let apk = apk.ok_or_else(|| Error::msg("android-build named no file"))?;
    progress.percent(100.0);
    Ok(apk)
}

/// Copies the APK (and its .sha256) into `dest`; returns the copy.
pub fn save(apk: &Path, dest: &Path) -> Result<PathBuf> {
    fs::create_dir_all(dest).map_err(|e| Error::io(dest, &e))?;
    let name = apk.file_name().ok_or_else(|| Error::msg("APK name"))?;
    let to = dest.join(name);
    fs::copy(apk, &to).map_err(|e| Error::io(&to, &e))?;
    let sum = PathBuf::from(format!("{}.sha256", apk.display()));
    if sum.is_file() {
        let sum_to = PathBuf::from(format!("{}.sha256", to.display()));
        fs::copy(&sum, &sum_to).map_err(|e| Error::io(&sum_to, &e))?;
    }
    Ok(to)
}

/// `adb install -r` onto the one phone connected over USB.
pub fn install_usb(adb: &Path, apk: &Path, progress: &mut Progress) -> Result<()> {
    let out = Command::new(adb)
        .arg("devices")
        .output()
        .map_err(|e| Error::msg(format!("couldn't run adb: {e}")))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let devices: Vec<&str> = text
        .lines()
        .skip(1)
        .filter_map(|l| l.strip_suffix("\tdevice"))
        .collect();
    match devices.len() {
        0 => {
            let unauthorized = text.contains("unauthorized");
            return Err(Error::msg(if unauthorized {
                "the phone hasn't allowed this computer yet: unlock it, accept the USB \
                 debugging prompt, then run the build again (it only installs, nothing is rebuilt)"
            } else {
                "no phone found over USB: turn on USB debugging (Settings > Developer options), \
                 connect it, and run the build again; the APK is saved either way"
            }));
        }
        1 => {}
        n => {
            return Err(Error::msg(format!(
                "{n} Android devices are connected: leave only the one to install on"
            )));
        }
    }
    progress.log(&format!("installing on {} over USB", devices[0]));
    exec::logged(
        "adb install",
        Command::new(adb).arg("install").arg("-r").arg(apk),
        progress,
    )
}
