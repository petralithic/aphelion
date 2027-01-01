//! The compiler tools `aphelion build` fetches on first use: CMake and Ninja on every host,
//! and zig (clang with every target's C library) as the C and C++ compiler on Linux and
//! Windows; for `--web`, Emscripten and Node.js ([`prepare_web`]) and the standalone CPython
//! (astral-sh/python-build-standalone) that runs Emscripten's scripts. Each is a release
//! archive at a pinned version, checked against its SHA-256, kept in
//! `<data home>/toolchain/NAME-VERSION` and fetched once.
//!
//! macOS compiles with the Command Line Tools' clang instead: the game links Apple's
//! frameworks (Metal, AppKit, CoreText), whose SDK only the Command Line Tools may install,
//! and its Release link uses ld64's ThinLTO cache options, which zig's linker doesn't take.
//!
//! Downloads and unpacking are Rust ([`fetch`]), needing no system curl or tar: an
//! interrupted download resumes from its `.part` file.

use super::fetch;
use super::progress::Progress;
use super::{Code, Error, Result};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

/// One release archive.
#[derive(Debug)]
pub struct Archive {
    pub name: &'static str,
    pub version: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
    /// The tool inside the unpacked archive.
    pub exe: &'static str,
}

const ZIG: &str = "0.17.1";
const CMAKE: &str = "4.5.2";
const NINJA: &str = "1.13.2";
const PYTHON: &str = "3.15.3";

/// The archives for this host, `None` where a tool has no build for it.
#[allow(clippy::too_many_lines, reason = "one table of pinned releases")]
pub fn archives(os: &str, arch: &str) -> Vec<Option<Archive>> {
    let zig = match (os, arch) {
        ("linux", "x86_64") => Some(Archive {
            name: "zig",
            version: ZIG,
            url: "https://ziglang.org/download/0.17.1/zig-x86_64-linux-0.17.1.tar.xz",
            sha256: "3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a",
            bytes: 57_411_036,
            exe: "zig-x86_64-linux-0.17.1/zig",
        }),
        ("linux", "aarch64") => Some(Archive {
            name: "zig",
            version: ZIG,
            url: "https://ziglang.org/download/0.17.1/zig-aarch64-linux-0.17.1.tar.xz",
            sha256: "a1546d5646eb184437918d6635ca6b762a0e889eac09cef720ee7a1ed3fe7795",
            bytes: 52_977_364,
            exe: "zig-aarch64-linux-0.17.1/zig",
        }),
        ("windows", "x86_64") => Some(Archive {
            name: "zig",
            version: ZIG,
            url: "https://ziglang.org/download/0.17.1/zig-x86_64-windows-0.17.1.zip",
            sha256: "b03f477a1943673e02aca0f570e8030dffd536ce1f45cbc4d3326ec31159562e",
            bytes: 100_343_666,
            exe: "zig-x86_64-windows-0.17.1/zig.exe",
        }),
        ("windows", "aarch64") => Some(Archive {
            name: "zig",
            version: ZIG,
            url: "https://ziglang.org/download/0.17.1/zig-aarch64-windows-0.17.1.zip",
            sha256: "4789895bdb1e312a2ea73b2a7c0a0cc8d2ab62ba6976e834a7c54cf443377c15",
            bytes: 96_063_469,
            exe: "zig-aarch64-windows-0.17.1/zig.exe",
        }),
        // macOS: the Command Line Tools' clang (see the module notes).
        _ => None,
    };
    let cmake = match (os, arch) {
        ("macos", _) => Some(Archive {
            name: "cmake",
            version: CMAKE,
            url: "https://github.com/Kitware/CMake/releases/download/v4.5.2/cmake-4.5.2-macos-universal.tar.gz",
            sha256: "55d0cc30ab949dfa074a84cce5b90b45554ed035e032cd6470bc8dae09e86778",
            bytes: 92_800_526,
            exe: "cmake-4.5.2-macos-universal/CMake.app/Contents/bin/cmake",
        }),
        ("linux", "x86_64") => Some(Archive {
            name: "cmake",
            version: CMAKE,
            url: "https://github.com/Kitware/CMake/releases/download/v4.5.2/cmake-4.5.2-linux-x86_64.tar.gz",
            sha256: "0a00a79ae6bf9f829d9b88a9b1a770db7a5d6fc188cc18cdec698916ec9c257a",
            bytes: 66_999_551,
            exe: "cmake-4.5.2-linux-x86_64/bin/cmake",
        }),
        ("linux", "aarch64") => Some(Archive {
            name: "cmake",
            version: CMAKE,
            url: "https://github.com/Kitware/CMake/releases/download/v4.5.2/cmake-4.5.2-linux-aarch64.tar.gz",
            sha256: "293b43e1be5c99147cdbe5eac3b217991df9da70657f45f04bf017d809faf553",
            bytes: 53_727_815,
            exe: "cmake-4.5.2-linux-aarch64/bin/cmake",
        }),
        ("windows", "x86_64") => Some(Archive {
            name: "cmake",
            version: CMAKE,
            url: "https://github.com/Kitware/CMake/releases/download/v4.5.2/cmake-4.5.2-windows-x86_64.zip",
            sha256: "146cb18047db605762c0ac1297fc52236d6d03ac0b866a40bbd680534d96d01d",
            bytes: 56_586_402,
            exe: "cmake-4.5.2-windows-x86_64/bin/cmake.exe",
        }),
        ("windows", "aarch64") => Some(Archive {
            name: "cmake",
            version: CMAKE,
            url: "https://github.com/Kitware/CMake/releases/download/v4.5.2/cmake-4.5.2-windows-arm64.zip",
            sha256: "696fd67ef8458fa2884e2f04062045d042be4cd6eff7340bb1103dda5cdeca81",
            bytes: 54_265_917,
            exe: "cmake-4.5.2-windows-arm64/bin/cmake.exe",
        }),
        _ => None,
    };
    let ninja = match (os, arch) {
        ("macos", _) => Some(Archive {
            name: "ninja",
            version: NINJA,
            url: "https://github.com/ninja-build/ninja/releases/download/v1.13.2/ninja-mac.zip",
            sha256: "c99048673aa765960a99cf10c6ddb9f1fad506099ff0a0e137ad8960a88f321b",
            bytes: 314_051,
            exe: "ninja",
        }),
        ("linux", "x86_64") => Some(Archive {
            name: "ninja",
            version: NINJA,
            url: "https://github.com/ninja-build/ninja/releases/download/v1.13.2/ninja-linux.zip",
            sha256: "5749cbc4e668273514150a80e387a957f933c6ed3f5f11e03fb30955e2bbead6",
            bytes: 134_040,
            exe: "ninja",
        }),
        ("linux", "aarch64") => Some(Archive {
            name: "ninja",
            version: NINJA,
            url: "https://github.com/ninja-build/ninja/releases/download/v1.13.2/ninja-linux-aarch64.zip",
            sha256: "fd2cacc8050a7f12a16a2e48f9e06fca5c14fc4c2bee2babb67b58be17a607fc",
            bytes: 126_256,
            exe: "ninja",
        }),
        ("windows", "x86_64") => Some(Archive {
            name: "ninja",
            version: NINJA,
            url: "https://github.com/ninja-build/ninja/releases/download/v1.13.2/ninja-win.zip",
            sha256: "07fc8261b42b20e71d1720b39068c2e14ffcee6396b76fb7a795fb460b78dc65",
            bytes: 291_570,
            exe: "ninja.exe",
        }),
        ("windows", "aarch64") => Some(Archive {
            name: "ninja",
            version: NINJA,
            url: "https://github.com/ninja-build/ninja/releases/download/v1.13.2/ninja-winarm64.zip",
            sha256: "e52f0bdef9dfb1003229dbd6508a508c4073fd017247002adc66e5e806cb0391",
            bytes: 270_354,
            exe: "ninja.exe",
        }),
        _ => None,
    };
    let python = match (os, arch) {
        ("macos", "aarch64") => Some(Archive {
            name: "python",
            version: PYTHON,
            url: "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/cpython-3.15.3%2B20261215-aarch64-apple-darwin-install_only_stripped.tar.gz",
            sha256: "84b278fa787bc1df60ca98b94e717170ac663718e63e0babaa5777d152578646",
            bytes: 25_304_445,
            exe: "python/bin/python3",
        }),
        ("macos", "x86_64") => Some(Archive {
            name: "python",
            version: PYTHON,
            url: "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/cpython-3.15.3%2B20261215-x86_64-apple-darwin-install_only_stripped.tar.gz",
            sha256: "db6b7cd50c3ef04829f2d188d1ca78c4c3a5779f3dc9818229d83d08686ad198",
            bytes: 25_098_297,
            exe: "python/bin/python3",
        }),
        ("linux", "x86_64") => Some(Archive {
            name: "python",
            version: PYTHON,
            url: "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/cpython-3.15.3%2B20261215-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz",
            sha256: "8b24d2ebd7326059c68fabc9101526523421fc54b3a56e89e77b113111677da5",
            bytes: 34_205_682,
            exe: "python/bin/python3",
        }),
        ("linux", "aarch64") => Some(Archive {
            name: "python",
            version: PYTHON,
            url: "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/cpython-3.15.3%2B20261215-aarch64-unknown-linux-gnu-install_only_stripped.tar.gz",
            sha256: "f3cc37a6c2bc9e6e7b1dbae6c4b831a9c40721e06030b8421d0dc1669057e46d",
            bytes: 29_513_947,
            exe: "python/bin/python3",
        }),
        ("windows", "x86_64") => Some(Archive {
            name: "python",
            version: PYTHON,
            url: "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/cpython-3.15.3%2B20261215-x86_64-pc-windows-msvc-install_only_stripped.tar.gz",
            sha256: "54093039080d089b12c3f769ce81cbe7f5b1508de1b228acd9f336d5d41d01ae",
            bytes: 24_898_044,
            exe: "python/python.exe",
        }),
        ("windows", "aarch64") => Some(Archive {
            name: "python",
            version: PYTHON,
            url: "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/cpython-3.15.3%2B20261215-aarch64-pc-windows-msvc-install_only_stripped.tar.gz",
            sha256: "a42d463c7183f29fcdcacae8ffec343afd54d2479e0e756e60dae9b54e223254",
            bytes: 23_642_987,
            exe: "python/python.exe",
        }),
        _ => None,
    };
    vec![zig, cmake, ninja, python]
}

/// The tools a build runs.
pub struct Toolchain {
    pub cmake: PathBuf,
    pub ninja: PathBuf,
    /// zig, where it is the compiler (not on macOS).
    pub zig: Option<PathBuf>,
    /// The pinned CPython, for the web build's Emscripten.
    pub python: Option<PathBuf>,
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).map_err(|e| Error::io(path, &e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).map_err(|e| Error::io(path, &e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Fetches `a` into `dir/downloads` (resuming a `.part`), checks it and unpacks it into
/// `dir/NAME-VERSION`. Returns the tool's path. Done once: `.complete` marks a good unpack.
pub(super) fn ensure(dir: &Path, a: &Archive, progress: &Progress) -> Result<PathBuf> {
    ensure_in(
        &dir.join(format!("{}-{}", a.name, a.version)),
        &dir.join("downloads"),
        a,
        None,
        progress,
    )
}

/// [`ensure`] into `home` itself, with `downloads` for the archive; `top` names the archive's
/// one top folder, whose contents become `home` (an SDK's `build-tools/36.0.0` from a zip
/// holding `android-16/`).
pub fn ensure_in(
    home: &Path,
    downloads: &Path,
    a: &Archive,
    top: Option<&str>,
    progress: &Progress,
) -> Result<PathBuf> {
    let exe = home.join(a.exe);
    let marker = home.join(".complete");
    if fs::read_to_string(&marker).is_ok_and(|s| s.trim() == a.sha256) && exe.is_file() {
        return Ok(exe);
    }
    let home = home.to_path_buf();
    let downloads = downloads.to_path_buf();
    fs::create_dir_all(&downloads).map_err(|e| Error::io(&downloads, &e))?;
    let file = a.url.rsplit('/').next().unwrap_or(a.name);
    let done = downloads.join(file);
    let part = downloads.join(format!("{file}.part"));
    if !done.is_file() || sha256_file(&done)? != a.sha256 {
        progress.log(&format!(
            "downloading {} {} ({:.1} MB) from {}",
            a.name,
            a.version,
            a.bytes as f64 / 1e6,
            a.url
        ));
        // A .part longer than the file can't be resumed: start it again.
        if fs::metadata(&part).is_ok_and(|m| m.len() > a.bytes) {
            let _ = fs::remove_file(&part);
        }
        let mut tries = 0;
        loop {
            tries += 1;
            match fetch::download(a.url, &part) {
                Ok(()) => break,
                Err(e) if tries == 3 => {
                    return Err(Error::coded(
                        Code::Download,
                        format!(
                            "downloading {} failed ({e}); check the connection and run `aphelion build` again, it resumes",
                            a.url
                        ),
                    ));
                }
                Err(e) => progress.log(&format!(
                    "the download of {} stopped ({e}); resuming",
                    a.name
                )),
            }
        }
        let got = sha256_file(&part)?;
        if got != a.sha256 {
            let _ = fs::remove_file(&part);
            return Err(Error::coded(
                Code::Download,
                format!(
                    "{file} has SHA-256 {got}, not the pinned {}: the download was damaged or replaced; it was removed, so run `aphelion build` again",
                    a.sha256
                ),
            ));
        }
        fs::rename(&part, &done).map_err(|e| Error::io(&done, &e))?;
    }
    let unpack = PathBuf::from(format!("{}.unpack", home.display()));
    for d in [&home, &unpack] {
        if d.exists() {
            fs::remove_dir_all(d).map_err(|e| Error::io(d, &e))?;
        }
    }
    fs::create_dir_all(&unpack).map_err(|e| Error::io(&unpack, &e))?;
    let unpacked = fetch::unpack(&done, &unpack);
    if unpacked.is_ok() {
        let from = top.map_or_else(|| unpack.clone(), |t| unpack.join(t));
        fs::rename(&from, &home).map_err(|e| Error::io(&from, &e))?;
        let _ = fs::remove_dir_all(&unpack);
    }
    if let Err(e) = unpacked {
        let _ = fs::remove_dir_all(&unpack);
        return Err(Error::msg(format!(
            "unpacking {file} into {} failed ({e})",
            home.display()
        )));
    }
    if !exe.is_file() {
        return Err(Error::msg(format!(
            "unpacking {file} into {} left no {}",
            home.display(),
            a.exe
        )));
    }
    fs::write(&marker, a.sha256).map_err(|e| Error::io(&marker, &e))?;
    let _ = fs::remove_file(&done);
    Ok(exe)
}

pub const fn host() -> (&'static str, &'static str) {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    };
    (os, arch)
}

/// The macOS SDK from the Command Line Tools, or how to get it.
fn mac_sdk() -> Result<PathBuf> {
    let missing = || {
        Error::coded(
            Code::AppleTools,
            "the Command Line Tools for Xcode aren't installed: run `xcode-select --install`, \
             accept Apple's prompt, then run `aphelion build` again (macOS builds need Apple's SDK)",
        )
    };
    let out = Command::new("xcrun")
        .args(["--sdk", "macosx", "--show-sdk-path"])
        .output()
        .map_err(|_| missing())?;
    let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if !out.status.success() || !path.is_dir() {
        return Err(missing());
    }
    Ok(path)
}

/// The host's toolchain, fetched into `dir` where missing.
pub fn prepare(dir: &Path, want_python: bool, progress: &mut Progress) -> Result<Toolchain> {
    let (os, arch) = host();
    if os == "macos" {
        mac_sdk()?;
    }
    let mut wanted = archives(os, arch);
    if !want_python {
        wanted[3] = None;
    }
    let total = wanted.iter().flatten().count().max(1);
    let mut paths = Vec::new();
    for (i, a) in wanted.iter().enumerate() {
        paths.push(match a {
            Some(a) => Some(ensure(dir, a, progress)?),
            None => None,
        });
        progress.percent((i + 1) as f64 * 100.0 / total as f64);
    }
    let [zig, cmake, ninja, python]: [Option<PathBuf>; 4] = paths
        .try_into()
        .map_err(|_| Error::msg("toolchain table"))?;
    let need = |p: Option<PathBuf>, name: &str| {
        p.ok_or_else(|| Error::msg(format!("no pinned {name} release for {os} on {arch}")))
    };
    let zig = if os == "macos" {
        None
    } else {
        Some(need(zig, "zig")?)
    };
    Ok(Toolchain {
        cmake: need(cmake, "CMake")?,
        ninja: need(ninja, "Ninja")?,
        zig,
        python: if want_python {
            Some(need(python, "Python")?)
        } else {
            None
        },
    })
}

const EMSCRIPTEN: &str = "7.0.5";
/// Emscripten 7.0.5's build in Google's emscripten-releases bucket (emsdk's
/// `emscripten-releases-tags.json`); the URLs below spell it out (`concat!` takes literals).
#[cfg(test)]
const EMSCRIPTEN_BUILD: &str = "0c579737e35d4ae5609d3984dbda51ac113f7dff";
const NODE: &str = "24.19.0";

/// The web build's archives for this host: Emscripten (its clang, wasm-ld, binaryen and the
/// emcc scripts, which the pinned Python runs) and Node.js, which emcc runs its JavaScript
/// steps in. Windows on Arm takes the x86-64 builds (Emscripten makes no other).
#[allow(clippy::too_many_lines, reason = "one table of pinned releases")]
pub fn web_archives(os: &str, arch: &str) -> [Option<Archive>; 2] {
    macro_rules! em {
        ($dir:literal, $file:literal, $sha:literal, $bytes:literal) => {
            Some(Archive {
                name: "emscripten",
                version: EMSCRIPTEN,
                url: concat!(
                    "https://storage.googleapis.com/webassembly/emscripten-releases-builds/",
                    $dir,
                    "/0c579737e35d4ae5609d3984dbda51ac113f7dff/",
                    $file
                ),
                sha256: $sha,
                bytes: $bytes,
                exe: "install/emscripten/emcc.py",
            })
        };
    }
    macro_rules! node {
        ($plat:literal, $ext:literal, $exe:literal, $sha:literal, $bytes:literal) => {
            Some(Archive {
                name: "node",
                version: NODE,
                url: concat!(
                    "https://nodejs.org/dist/v24.19.0/node-v24.19.0-",
                    $plat,
                    $ext
                ),
                sha256: $sha,
                bytes: $bytes,
                exe: concat!("node-v24.19.0-", $plat, $exe),
            })
        };
    }
    match (os, arch) {
        ("macos", "aarch64") => [
            em!(
                "mac",
                "wasm-binaries-arm64.tar.xz",
                "a62346f3b926c82133d6ffea9c82b79532e6ba26de3c3a99bc61dbeb74e3dbbc",
                264_217_516
            ),
            node!(
                "darwin-arm64",
                ".tar.xz",
                "/bin/node",
                "3f1cf157479c1480352083105e13faf9d008ede98e7e157746b6df940d197b94",
                27_162_556
            ),
        ],
        ("macos", "x86_64") => [
            em!(
                "mac",
                "wasm-binaries.tar.xz",
                "86b334291f557dfea7ad8f41cb58d9d8250e71f51c16159328721cf1a59b5e23",
                275_082_128
            ),
            node!(
                "darwin-x64",
                ".tar.xz",
                "/bin/node",
                "d35e95230f46f6f0751df497c56622c6735e05d5e1fb1630996a005b9d328fe4",
                28_797_364
            ),
        ],
        ("linux", "x86_64") => [
            em!(
                "linux",
                "wasm-binaries.tar.xz",
                "7f9040402eddaa48a673ba1d4268a83b3271222fe6534d7d579f8607e715ebd0",
                307_786_972
            ),
            node!(
                "linux-x64",
                ".tar.xz",
                "/bin/node",
                "14b342e71204f811bde6153be8e04b62aef63c236fef92b55f9c83154b409647",
                31_633_904
            ),
        ],
        ("linux", "aarch64") => [
            em!(
                "linux",
                "wasm-binaries-arm64.tar.xz",
                "d19f4fec77700404906aa4a09a423e4f703c50832ef11761afb3b55cf78758ad",
                288_918_544
            ),
            node!(
                "linux-arm64",
                ".tar.xz",
                "/bin/node",
                "01443c1e1a29e531ccad5a46fefa6df490d2189c49f7955904aecdbb0fe86fdc",
                30_553_480
            ),
        ],
        ("windows", _) => [
            em!(
                "win",
                "wasm-binaries.zip",
                "cbd45c9ab1c1aed470d654d9c339c3e57f5e6190773f1a151c301225b6affe73",
                708_707_816
            ),
            node!(
                "win-x64",
                ".zip",
                "/node.exe",
                "57f71ab3652e797d84acddc79c81cc9ff1c6ddb2a1974cdb83f00fee9bff4c73",
                37_304_352
            ),
        ],
        _ => [None, None],
    }
}

/// The web build's compilers: `emcc`/`em++` run as `python emcc.py` (Emscripten's own
/// launchers are shell and batch scripts that look for a Python on the PATH), with
/// [`WebToolchain::env`] telling Emscripten where its parts are, so no emsdk or
/// `.emscripten` file is involved.
pub struct WebToolchain {
    pub emcc_py: PathBuf,
    pub node: PathBuf,
}

impl WebToolchain {
    /// Emscripten's root (`install/`): `bin/` holds clang and wasm-ld, `emscripten/` the
    /// scripts, `bin/` also binaryen's tools.
    fn root(&self) -> &Path {
        // emcc_py is install/emscripten/emcc.py.
        self.emcc_py
            .parent()
            .and_then(Path::parent)
            .unwrap_or(&self.emcc_py)
    }

    /// The environment Emscripten reads its settings from (`EM_<SETTING>` overrides the
    /// config file, and with every setting given none is needed).
    pub fn env(&self) -> Vec<(&'static str, PathBuf)> {
        let root = self.root();
        vec![
            ("EM_LLVM_ROOT", root.join("bin")),
            ("EM_BINARYEN_ROOT", root.to_path_buf()),
            ("EM_NODE_JS", self.node.clone()),
            ("EM_CACHE", root.join("emscripten").join("cache")),
        ]
    }

    /// `emcc --version`'s first line, run with `python`: proof the toolchain works.
    pub fn version(&self, python: &Path) -> Result<String> {
        let out = Command::new(python)
            .arg(&self.emcc_py)
            .arg("--version")
            .envs(self.env())
            .output()
            .map_err(|e| {
                Error::msg(format!(
                    "couldn't run Emscripten with {}: {e}",
                    python.display()
                ))
            })?;
        let text = String::from_utf8_lossy(&out.stdout);
        match text.lines().next() {
            Some(line) if out.status.success() => Ok(line.to_owned()),
            _ => Err(Error::msg(format!(
                "Emscripten didn't run ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ))),
        }
    }
}

/// The web toolchain, fetched into `dir` where missing.
pub fn prepare_web(dir: &Path, progress: &mut Progress) -> Result<WebToolchain> {
    let (os, arch) = host();
    let [em, node] = web_archives(os, arch);
    let (Some(em), Some(node)) = (em, node) else {
        return Err(Error::msg(format!(
            "no pinned Emscripten for {os} on {arch}"
        )));
    };
    let emcc_py = ensure(dir, &em, progress)?;
    progress.percent(50.0);
    let node = ensure(dir, &node, progress)?;
    progress.percent(100.0);
    Ok(WebToolchain { emcc_py, node })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_host_has_emscripten_and_node() {
        for (os, arch) in [
            ("macos", "aarch64"),
            ("macos", "x86_64"),
            ("linux", "x86_64"),
            ("linux", "aarch64"),
            ("windows", "x86_64"),
            ("windows", "aarch64"),
        ] {
            for a in web_archives(os, arch) {
                let a = a.unwrap_or_else(|| panic!("{os} {arch}"));
                assert_eq!(a.sha256.len(), 64, "{os} {arch} {}", a.name);
                assert!(a.bytes > 0);
                let pin = if a.name == "node" {
                    a.version
                } else {
                    EMSCRIPTEN_BUILD
                };
                assert!(a.url.contains(pin), "{}", a.url);
            }
        }
    }

    #[test]
    fn every_host_has_cmake_ninja_and_python() {
        for (os, arch) in [
            ("macos", "aarch64"),
            ("macos", "x86_64"),
            ("linux", "x86_64"),
            ("linux", "aarch64"),
            ("windows", "x86_64"),
            ("windows", "aarch64"),
        ] {
            let a = archives(os, arch);
            assert!(
                a[1].is_some() && a[2].is_some() && a[3].is_some(),
                "{os} {arch}"
            );
            assert_eq!(a[0].is_some(), os != "macos", "{os} {arch}");
            for x in a.iter().flatten() {
                assert_eq!(x.sha256.len(), 64);
                assert!(x.url.contains(x.version));
            }
        }
    }
}
