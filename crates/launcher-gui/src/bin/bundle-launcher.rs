//! Builds the players' launcher for a release, into `games/acit/launcher/build/`:
//!
//! - `bundle-launcher macos`: `Aphelion.app` (Apple Silicon, macOS 14+): the icon from
//!   `assets/emblem.png`, Info.plist, ad-hoc signed, then `--self-test`.
//! - `bundle-launcher windows`: `Aphelion Launcher.exe`, cross-built with cargo-zigbuild for
//!   x86_64-pc-windows-gnu (icon and version resource from build.rs).
//! - `bundle-launcher linux`: `aphelion-launcher`, built natively on Linux (it links the system's
//!   libudev, so the machine's glibc is the release's floor).
//!
//! `--exe FILE` takes an already built launcher instead of running cargo.

use std::path::{Path, PathBuf};
use std::process::Command;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MACOS_MIN: &str = "14.0";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run(c: &mut Command) -> Result<(), String> {
    let st = c.status().map_err(|e| format!("{c:?}: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("{c:?} failed: {st}"))
    }
}

fn cargo_build(target: Option<&str>) -> Result<PathBuf, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut c = Command::new(cargo);
    c.current_dir(repo());
    match target {
        Some(t) => {
            c.args(["zigbuild", "--release", "--target", t]);
        }
        None => {
            c.args(["build", "--release"]);
        }
    }
    c.args(["-p", "aphelion-launcher-gui", "--bin", "aphelion-launcher"]);
    run(&mut c)?;
    let target_dir =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| repo().join("target"), PathBuf::from);
    Ok(target.map_or_else(
        || target_dir.join("release/aphelion-launcher"),
        |t| target_dir.join(t).join("release/aphelion-launcher.exe"),
    ))
}

fn plist() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Aphelion</string>
    <key>CFBundleDisplayName</key><string>Aphelion</string>
    <key>CFBundleExecutable</key><string>Aphelion</string>
    <key>CFBundleIdentifier</key><string>dev.aphelion.launcher</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>{VERSION}</string>
    <key>CFBundleVersion</key><string>{VERSION}</string>
    <key>CFBundleIconFile</key><string>icon</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>LSMinimumSystemVersion</key><string>{MACOS_MIN}</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.games</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSDesktopFolderUsageDescription</key><string>Aphelion puts the shortcut you asked for on your desktop.</string>
    <key>NSLocalNetworkUsageDescription</key><string>Aphelion looks for your other devices on this network to keep your saves the same on them.</string>
    <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
    <key>NSHumanReadableCopyright</key><string>GNU GPL, version 3 or later</string>
</dict>
</plist>
"#
    )
}

fn macos(exe: &Path, out: &Path) -> Result<PathBuf, String> {
    let app = out.join("Aphelion.app");
    let _ = std::fs::remove_dir_all(&app);
    let contents = app.join("Contents");
    let (bin_dir, res) = (contents.join("MacOS"), contents.join("Resources"));
    for d in [&bin_dir, &res] {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let bin = bin_dir.join("Aphelion");
    std::fs::copy(exe, &bin).map_err(|e| format!("{}: {e}", exe.display()))?;
    // The icon: the Aphelion emblem (1024 px) at every size macOS asks for.
    let emblem = repo().join("games/acit/launcher/assets/emblem.png");
    let set = out.join("icon.iconset");
    let _ = std::fs::remove_dir_all(&set);
    std::fs::create_dir_all(&set).map_err(|e| e.to_string())?;
    for z in [16, 32, 128, 256, 512] {
        for (side, name) in [
            (z, format!("icon_{z}x{z}.png")),
            (z * 2, format!("icon_{z}x{z}@2x.png")),
        ] {
            let s = side.to_string();
            run(Command::new("sips")
                .args(["-z", &s, &s])
                .arg(&emblem)
                .arg("--out")
                .arg(set.join(name))
                .stdout(std::process::Stdio::null()))?;
        }
    }
    run(Command::new("iconutil")
        .args(["-c", "icns"])
        .arg(&set)
        .arg("-o")
        .arg(res.join("icon.icns")))?;
    let _ = std::fs::remove_dir_all(&set);
    std::fs::write(contents.join("Info.plist"), plist()).map_err(|e| e.to_string())?;
    std::fs::write(contents.join("PkgInfo"), "APPL????").map_err(|e| e.to_string())?;
    run(Command::new("codesign")
        .args(["--force", "-s", "-"])
        .arg(&app))?;
    // Only macOS's own libraries: nothing to put in Frameworks.
    let libs = Command::new("otool")
        .arg("-L")
        .arg(&bin)
        .output()
        .map_err(|e| e.to_string())?;
    let foreign: Vec<String> = String::from_utf8_lossy(&libs.stdout)
        .lines()
        .skip(1)
        .map(|l| l.trim().split(" (").next().unwrap_or_default().to_string())
        .filter(|l| !l.starts_with("/usr/lib/") && !l.starts_with("/System/"))
        .collect();
    if !foreign.is_empty() {
        return Err(format!(
            "links libraries outside macOS: {}",
            foreign.join(", ")
        ));
    }
    run(Command::new(&bin).arg("--self-test"))?;
    Ok(app)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exe = args
        .iter()
        .position(|a| a == "--exe")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let out = repo().join("games/acit/launcher/build");
    let _ = std::fs::create_dir_all(&out);
    let r = match args.first().map(String::as_str) {
        Some("macos") => exe
            .map_or_else(|| cargo_build(None), Ok)
            .and_then(|e| macos(&e, &out)),
        Some("windows") => exe
            .map_or_else(|| cargo_build(Some("x86_64-pc-windows-gnu")), Ok)
            .and_then(|e| {
                let to = out.join("Aphelion Launcher.exe");
                std::fs::copy(&e, &to)
                    .map(|_| to)
                    .map_err(|x| format!("{}: {x}", e.display()))
            }),
        Some("linux") if cfg!(target_os = "linux") => {
            exe.map_or_else(|| cargo_build(None), Ok).and_then(|e| {
                let to = out.join("aphelion-launcher");
                std::fs::copy(&e, &to)
                    .map(|_| to)
                    .map_err(|x| format!("{}: {x}", e.display()))
            })
        }
        Some("linux") => Err("the Linux launcher builds on Linux".into()),
        _ => Err("usage: bundle-launcher macos|windows|linux [--exe FILE]".into()),
    };
    match r {
        Ok(p) => println!("{} (v{VERSION})", p.display()),
        Err(e) => {
            eprintln!("bundle-launcher: {e}");
            std::process::exit(1);
        }
    }
}
