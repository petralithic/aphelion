//! `aphelion build --ios` and `--ios-simulator`: the game for iPhone and iPad, built on the
//! player's Mac from their own game data, as an app they sign and install themselves.
//!
//! Nothing can compile the game on the phone and the App Store can't carry it, so this follows
//! the Android model: the same lift as the desktop build, compiled for
//! iOS with Xcode's SDK (games/acit/ios: SDL3 and sdl2-compat from source, MoltenVK as the
//! Vulkan driver, the Swift shell `games/acit/ios/shell/main.swift`), and put in
//! `Aphelion.app` with an `Aphelion.ipa` beside it.
//!
//! Signing: a Simulator build is signed ad hoc and runs as is. A device build is signed with
//! `--sign IDENTITY` and `--profile FILE` (an Apple Development certificate and a provisioning
//! profile for the app's ID, for example from Xcode with a free Apple ID), or left for
//! SideStore or AltStore, which sign the `.ipa` with the player's Apple ID when they install it.

use super::exec;
use super::lift::Lifted;
use super::progress::Progress;
use super::toolchain::{self, Archive, Toolchain};
use super::{Error, Kit, Result};
use game_prep::expected;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The oldest iOS the app runs on.
pub const DEPLOYMENT: &str = "17.0";
/// The app's bundle ID (a signing step may need its own: `--bundle-id`).
pub const BUNDLE_ID: &str = "dev.aphelion.acit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Device,
    Simulator,
}

impl Target {
    const fn sdk(self) -> &'static str {
        match self {
            Self::Device => "iphoneos",
            Self::Simulator => "iphonesimulator",
        }
    }

    /// MoltenVK's xcframework slice.
    const fn moltenvk_slice(self) -> &'static str {
        match self {
            Self::Device => "ios-arm64",
            Self::Simulator => "ios-arm64_x86_64-simulator",
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Device => "ios",
            Self::Simulator => "ios-simulator",
        }
    }
}

/// How the device build is signed.
#[derive(Debug, Default)]
pub struct Signing {
    pub identity: Option<String>,
    pub profile: Option<PathBuf>,
    pub bundle_id: Option<String>,
}

const SDL3: Archive = Archive {
    name: "SDL3",
    version: "3.4.22",
    url: "https://github.com/libsdl-org/SDL/releases/download/release-3.4.22/SDL3-3.4.22.tar.gz",
    sha256: "60311d7eb782ba4db8dcf29c01c25e04071973a464a31dd96016dcdbe3ec9427",
    bytes: 15_668_511,
    exe: "SDL3-3.4.22/CMakeLists.txt",
};
const SDL2_COMPAT: Archive = Archive {
    name: "sdl2-compat",
    version: "2.32.76",
    url: "https://github.com/libsdl-org/sdl2-compat/releases/download/release-2.32.76/sdl2-compat-2.32.76.tar.gz",
    sha256: "36494b2094f0db24abdc8881c00ac584dc2e2b610d32cb2ffcd6aeac61eea936",
    bytes: 2_843_093,
    exe: "sdl2-compat-2.32.76/CMakeLists.txt",
};
/// The Khronos Vulkan loader, between the runtime and MoltenVK as on the Mac: the runtime asks
/// for the loader's portability enumeration on every Apple platform, which MoltenVK alone
/// doesn't offer.
const VULKAN_LOADER: Archive = Archive {
    name: "Vulkan-Loader",
    version: "1.4.370.0",
    url: "https://github.com/KhronosGroup/Vulkan-Loader/archive/refs/tags/vulkan-sdk-1.4.370.0.tar.gz",
    sha256: "9cee8f35624609197e5d9893867bd49b6be2c527099925bf782c916883abaff3",
    bytes: 1_864_861,
    exe: "Vulkan-Loader-vulkan-sdk-1.4.370.0/CMakeLists.txt",
};
/// The headers the loader builds against, at its version.
const VULKAN_HEADERS: Archive = Archive {
    name: "Vulkan-Headers",
    version: "1.4.370.0",
    url: "https://github.com/KhronosGroup/Vulkan-Headers/archive/refs/tags/vulkan-sdk-1.4.370.0.tar.gz",
    sha256: "e5c30210ffe513138552c12f5e3cc98224c9982df6ed93a4b7c76e7a8524ac1e",
    bytes: 3_463_206,
    exe: "Vulkan-Headers-vulkan-sdk-1.4.370.0/CMakeLists.txt",
};
/// MoltenVK for iPhone and iPad only.
const MOLTENVK_IOS: Archive = Archive {
    name: "MoltenVK-ios",
    version: "1.4.2",
    url: "https://github.com/KhronosGroup/MoltenVK/releases/download/v1.4.2/MoltenVK-ios.tar",
    sha256: "b5d947b1660e6e9fed40b9cd2387e160aaab9e80b775c0cef7e14059405178c1",
    bytes: 34_535_424,
    exe: "MoltenVK/MoltenVK/dynamic/MoltenVK.xcframework/Info.plist",
};
/// Every platform's MoltenVK: the only release archive with the Simulator's.
const MOLTENVK_ALL: Archive = Archive {
    name: "MoltenVK-all",
    version: "1.4.2",
    url: "https://github.com/KhronosGroup/MoltenVK/releases/download/v1.4.2/MoltenVK-all.tar",
    sha256: "562a15a29bc358446a56a4091c5f7e08f604184187c1d34f712148b61ef17276",
    bytes: 180_474_368,
    exe: "MoltenVK/MoltenVK/dynamic/MoltenVK.xcframework/Info.plist",
};

/// The libraries the app carries in `Frameworks/`, as the build tree names them.
const DYLIBS: [&str; 3] = [
    "SDL3/libSDL3.0.dylib",
    "SDL2/libSDL2-2.0.0.dylib",
    "vulkan-loader/loader/libvulkan.1.dylib",
];
/// Where the loader finds MoltenVK: the app's resources (the bundle's top level on iOS), as the
/// Vulkan SDK's macOS apps do; the path is relative to this file.
const ICD: &str = "vulkan/icd.d/MoltenVK_icd.json";

/// Where the app carries the player's update 1.20 (games/acit/ios/shell/main.swift reads it).
const UPDATE: &str = "update";

/// MoltenVK's driver manifest for the loader, pointing into the app's Frameworks.
fn icd_json() -> String {
    "{\n    \"file_format_version\": \"1.0.0\",\n    \"ICD\": {\n        \"library_path\": \"../../Frameworks/MoltenVK.framework/MoltenVK\",\n        \"api_version\": \"1.4.0\",\n        \"is_portability_driver\": true\n    }\n}\n".to_string()
}

fn xcode_sdk(target: Target) -> Result<PathBuf> {
    let out = Command::new("xcrun")
        .args(["--sdk", target.sdk(), "--show-sdk-path"])
        .output()
        .map_err(|e| Error::msg(format!("couldn't run xcrun: {e}")))?;
    let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if !out.status.success() || !path.is_dir() {
        return Err(Error::msg(format!(
            "Xcode's {} SDK isn't installed: iOS builds need Xcode itself (the Command Line \
             Tools alone have no iOS SDK). Install Xcode from the App Store, open it once, then \
             run `aphelion build --{}` again",
            target.sdk(),
            target.name()
        )));
    }
    Ok(path)
}

/// What to build and where.
pub struct Request<'a> {
    pub target: Target,
    pub signing: &'a Signing,
    pub jobs: Option<usize>,
    /// Where the app and the .ipa go.
    pub out: &'a Path,
    /// The game data's update 1.20, for the app. `None` leaves it out (`--without-update`).
    pub update: Option<&'a Path>,
}

/// Compiles the lift for the request's target and puts the app in its `out`. Returns the
/// app's path.
pub fn run(
    kit: &Kit,
    tools: &Toolchain,
    l: &Lifted,
    r: &Request,
    progress: &mut Progress,
) -> Result<PathBuf> {
    let (target, out) = (r.target, r.out);
    if !cfg!(target_os = "macos") {
        return Err(Error::msg(
            "iOS builds need a Mac with Xcode: Apple's iOS SDK and signing tools only run on macOS",
        ));
    }
    let sdk = xcode_sdk(target)?;
    progress.log(&format!("iOS SDK: {}", sdk.display()));
    let dir = tools
        .cmake
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "toolchain"))
        .map_or_else(|| out.join("toolchain"), Path::to_path_buf);
    let sdl3 = toolchain::ensure(&dir, &SDL3, progress)?;
    let sdl2 = toolchain::ensure(&dir, &SDL2_COMPAT, progress)?;
    let loader = toolchain::ensure(&dir, &VULKAN_LOADER, progress)?;
    let headers = toolchain::ensure(&dir, &VULKAN_HEADERS, progress)?;
    let mvk = toolchain::ensure(
        &dir,
        match target {
            Target::Device => &MOLTENVK_IOS,
            Target::Simulator => &MOLTENVK_ALL,
        },
        progress,
    )?;
    let mvk_root = mvk
        .ancestors()
        .nth(3)
        .ok_or_else(|| Error::msg("MoltenVK's layout"))?
        .to_path_buf();
    let framework = mvk_root
        .join("dynamic/MoltenVK.xcframework")
        .join(target.moltenvk_slice())
        .join("MoltenVK.framework");
    progress.percent(5.0);

    let source = kit.source();
    let build = l.out.join(format!("build-{}", target.name()));
    let mut c = Command::new(&tools.cmake);
    c.arg("-S")
        .arg(source.join("ios"))
        .arg("-B")
        .arg(&build)
        .args(["-G", "Ninja", "-DCMAKE_BUILD_TYPE=Release"])
        .arg(format!("-DCMAKE_MAKE_PROGRAM={}", tools.ninja.display()))
        .arg("-DCMAKE_SYSTEM_NAME=iOS")
        .arg(format!("-DCMAKE_OSX_SYSROOT={}", target.sdk()))
        .arg("-DCMAKE_OSX_ARCHITECTURES=arm64")
        .arg(format!("-DCMAKE_OSX_DEPLOYMENT_TARGET={DEPLOYMENT}"))
        .arg(format!(
            "-DAPH_IOS_SDL3={}",
            sdl3.parent().unwrap_or(&sdl3).display()
        ))
        .arg(format!(
            "-DAPH_IOS_SDL2COMPAT={}",
            sdl2.parent().unwrap_or(&sdl2).display()
        ))
        .arg(format!(
            "-DAPH_IOS_VULKAN_LOADER={}",
            loader.parent().unwrap_or(&loader).display()
        ))
        .arg(format!(
            "-DAPH_IOS_VULKAN_HEADERS={}",
            headers.parent().unwrap_or(&headers).display()
        ))
        .arg(format!(
            "-DAPH_IOS_MOLTENVK_INCLUDE={}",
            mvk_root.join("include").display()
        ))
        .arg(format!(
            "-DAPH_LIFT={}",
            l.recomp.parent().unwrap_or(&l.out).display()
        ))
        .arg(format!("-DRECOMP_DIR={}", l.recomp.display()))
        .arg(format!("-DSPU_DIR={}", l.spu.display()))
        .arg(format!("-DPRX_DIR={}", l.prx.display()))
        .arg(format!("-DHOST_DIR={}", l.host.display()))
        .arg(format!(
            "-DPS3RECOMP_DIR={}",
            source.join("tools/perihelion/ps3recomp").display()
        ))
        .arg(format!("-DAPH_GAME_PROFILE={}", l.profile))
        .arg(format!("-DAPH_ELF={}", l.elf.display()))
        .arg(format!("-DAPH_LIFT_TOOLS={}", kit.tools.display()));
    if let Some(lib) = kit.engine_lib_for(rust_triple(target))? {
        c.arg(format!("-DAPH_ENGINE_LIB={}", lib.display()));
    }
    if let Some(table) = &kit.hle_nids {
        c.arg(format!("-DAPH_HLE_NID_TABLE={}", table.display()));
    }
    progress.log("configuring for iOS");
    exec::logged("CMake configure (iOS)", &mut c, progress)?;
    progress.percent(8.0);

    let mut b = Command::new(&tools.cmake);
    b.arg("--build")
        .arg(&build)
        .args(["--target", "acit", "SDL3-shared", "SDL2", "vulkan"]);
    if let Some(n) = r.jobs {
        b.args(["--parallel", &n.to_string()]);
    }
    exec::run(
        "the iOS compile",
        &mut b,
        progress,
        |line, p| match super::compile::ninja_step(line) {
            Some((n, m)) if m > 0 => p.percent(8.0 + 87.0 * n as f64 / m as f64),
            Some(_) => {}
            None => p.log(line),
        },
    )?;

    let app = bundle(&build, &framework, r, progress)?;
    progress.percent(100.0);
    Ok(app)
}

const fn rust_triple(target: Target) -> &'static str {
    match target {
        Target::Device => "aarch64-apple-ios",
        Target::Simulator => "aarch64-apple-ios-sim",
    }
}

/// The app's Info.plist: a full-screen landscape game, its Documents shared with the Files app.
pub fn info_plist(bundle_id: &str, version: &str, simulator: bool) -> String {
    let platform = if simulator {
        "iPhoneSimulator"
    } else {
        "iPhoneOS"
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key><string>en</string>
	<key>CFBundleDisplayName</key><string>Aphelion</string>
	<key>CFBundleExecutable</key><string>Aphelion</string>
	<key>CFBundleIdentifier</key><string>{bundle_id}</string>
	<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
	<key>CFBundleName</key><string>Aphelion</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>{version}</string>
	<key>CFBundleVersion</key><string>{version}</string>
	<key>CFBundleSupportedPlatforms</key><array><string>{platform}</string></array>
	<key>LSRequiresIPhoneOS</key><true/>
	<key>MinimumOSVersion</key><string>{DEPLOYMENT}</string>
	<key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>
	<key>UIRequiredDeviceCapabilities</key><array><string>arm64</string><string>metal</string></array>
	<key>UIRequiresFullScreen</key><true/>
	<key>UIStatusBarHidden</key><true/>
	<key>UILaunchScreen</key><dict/>
	<key>UISupportedInterfaceOrientations</key><array><string>UIInterfaceOrientationLandscapeLeft</string><string>UIInterfaceOrientationLandscapeRight</string></array>
	<key>UISupportedInterfaceOrientations~ipad</key><array><string>UIInterfaceOrientationLandscapeLeft</string><string>UIInterfaceOrientationLandscapeRight</string></array>
	<key>UIFileSharingEnabled</key><true/>
	<key>LSSupportsOpeningDocumentsInPlace</key><true/>
	<key>UIApplicationSupportsIndirectInputEvents</key><true/>
	<key>GCSupportsControllerUserInteraction</key><true/>
	<key>GCSupportedGameControllers</key><array><dict><key>ProfileName</key><string>ExtendedGamepad</string></dict></array>
	<key>UIApplicationSceneManifest</key><dict><key>UIApplicationSupportsMultipleScenes</key><false/></dict>
</dict>
</plist>
"#
    )
}

/// What a signed device build asks for. The game reserves a 4 GB window for the console's
/// memory (Perihelion's runtime/memory/vm.h), past what an app gets by default, and uses more
/// memory than the default limit on most devices.
pub const ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>com.apple.developer.kernel.extended-virtual-addressing</key><true/>
	<key>com.apple.developer.kernel.increased-memory-limit</key><true/>
</dict>
</plist>
"#;

fn copy(from: &Path, to: &Path) -> Result<()> {
    // `cp -c`: a clone on APFS, a copy elsewhere; -R keeps framework symlinks.
    let ok = Command::new("cp")
        .arg("-cR")
        .arg(from)
        .arg(to)
        .status()
        .map_err(|e| Error::msg(format!("couldn't run cp: {e}")))?
        .success();
    if ok {
        Ok(())
    } else {
        Err(Error::msg(format!(
            "copying {} to {} failed",
            from.display(),
            to.display()
        )))
    }
}

fn tool(what: &str, cmd: &mut Command) -> Result<()> {
    let out = cmd
        .output()
        .map_err(|e| Error::msg(format!("couldn't run {what}: {e}")))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(Error::msg(format!(
            "{what} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

fn codesign(path: &Path, identity: &str, entitlements: Option<&Path>) -> Result<()> {
    let mut c = Command::new("codesign");
    c.args(["--force", "--timestamp=none", "--sign", identity]);
    if let Some(e) = entitlements {
        c.arg("--entitlements").arg(e);
    }
    tool(&format!("codesign {}", path.display()), c.arg(path))
}

/// Puts the player's update 1.20 in `app/update`, laid out as the console installs it. The app puts
/// it in place at its start (crates/get-update `place`), and gets it itself when it isn't in here:
/// then this names the file that isn't the update's. `program` and `files` are SHA-256 hashes.
fn put_update(
    app: &Path,
    from: &Path,
    program: &str,
    files: &[(&str, &str)],
) -> Result<Option<PathBuf>> {
    // The game data has the program beside PARAM.SFO.
    let mut take = vec![(from.join("EBOOT.ELF"), "USRDIR/EBOOT.ELF")];
    if !game_prep::is(&take[0].0, program) {
        return Ok(take.pop().map(|(path, _)| path));
    }
    for (name, sha256) in files {
        let path = from.join(name);
        if game_prep::is(&path, sha256) {
            take.push((path, name));
        } else if *name == "PARAM.SFO" {
            return Ok(Some(path));
        }
        // The game doesn't read the others, and a player's own copy can lack them.
    }
    for (path, name) in take {
        let to = app.join(UPDATE).join(name);
        let dir = to.parent().unwrap_or(app);
        fs::create_dir_all(dir).map_err(|e| Error::io(dir, &e))?;
        fs::copy(&path, &to).map_err(|e| Error::io(&to, &e))?;
    }
    Ok(None)
}

/// Puts the build in `out/Aphelion.app` and `out/Aphelion.ipa`, signed as the request says.
fn bundle(build: &Path, framework: &Path, r: &Request, progress: &mut Progress) -> Result<PathBuf> {
    let (target, signing, out) = (r.target, r.signing, r.out);
    fs::create_dir_all(out).map_err(|e| Error::io(out, &e))?;
    let app = out.join("Aphelion.app");
    if app.exists() {
        fs::remove_dir_all(&app).map_err(|e| Error::io(&app, &e))?;
    }
    let frameworks = app.join("Frameworks");
    fs::create_dir_all(&frameworks).map_err(|e| Error::io(&frameworks, &e))?;
    copy(&build.join("game/acit"), &app.join("Aphelion"))?;
    for lib in DYLIBS {
        // The file itself, not the build tree's versioned symlink to it.
        let from = build.join(lib);
        let from = fs::canonicalize(&from).unwrap_or(from);
        // SDL looks for each other by their short names (libSDL3.dylib beside libSDL2).
        let name = Path::new(lib)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(lib);
        copy(&from, &frameworks.join(name))?;
        let short = if name.starts_with("libSDL3") {
            "libSDL3.dylib"
        } else {
            name
        };
        if short != name {
            copy(&from, &frameworks.join(short))?;
        }
    }
    copy(framework, &frameworks.join("MoltenVK.framework"))?;
    let icd = app.join(ICD);
    fs::create_dir_all(icd.parent().unwrap_or(&app)).map_err(|e| Error::io(&icd, &e))?;
    fs::write(&icd, icd_json()).map_err(|e| Error::io(&icd, &e))?;
    match r.update {
        None => {
            progress.log("without update 1.20 in the app: Get the update in the app downloads it from Sony's server")
        }
        Some(from) => match put_update(&app, from, expected::PROGRAM, &expected::UPDATE_FILES)? {
            None => progress.log(
                "the app holds your update 1.20, so it is only for your own devices; \
                 --without-update leaves it out",
            ),
            Some(wrong) => progress.log(&format!(
                "{} isn't the one in Sony's update 1.20: the app goes without the update and gets \
                 it itself, or you add it",
                wrong.display()
            )),
        },
    }
    let bundle_id = signing.bundle_id.as_deref().unwrap_or(BUNDLE_ID);
    let plist = app.join("Info.plist");
    fs::write(
        &plist,
        info_plist(
            bundle_id,
            env!("CARGO_PKG_VERSION"),
            target == Target::Simulator,
        ),
    )
    .map_err(|e| Error::io(&plist, &e))?;
    fs::write(app.join("PkgInfo"), "APPL????").map_err(|e| Error::io(&app, &e))?;
    let entitlements = out.join("Aphelion.entitlements");
    fs::write(&entitlements, ENTITLEMENTS).map_err(|e| Error::io(&entitlements, &e))?;

    // Sign inside out: the libraries, the framework, then the app.
    let identity = match (target, &signing.identity) {
        (Target::Simulator, _) => Some("-"),
        (Target::Device, Some(id)) => Some(id.as_str()),
        (Target::Device, None) => None,
    };
    if let Some(profile) = &signing.profile {
        copy(profile, &app.join("embedded.mobileprovision"))?;
    }
    if let Some(id) = identity {
        for e in fs::read_dir(&frameworks).map_err(|e| Error::io(&frameworks, &e))? {
            codesign(&e?.path(), id, None)?;
        }
        let ents = (target == Target::Device).then_some(entitlements.as_path());
        codesign(&app, id, ents)?;
        progress.log(&format!("signed with {id}"));
    }

    // The .ipa: Payload/Aphelion.app, zipped, what SideStore, AltStore and Xcode install.
    let payload = out.join("Payload");
    if payload.exists() {
        fs::remove_dir_all(&payload).map_err(|e| Error::io(&payload, &e))?;
    }
    fs::create_dir_all(&payload).map_err(|e| Error::io(&payload, &e))?;
    copy(&app, &payload.join("Aphelion.app"))?;
    let ipa = out.join("Aphelion.ipa");
    let _ = fs::remove_file(&ipa);
    tool(
        "ditto",
        Command::new("ditto")
            .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
            .arg(&payload)
            .arg(&ipa),
    )?;
    fs::remove_dir_all(&payload).map_err(|e| Error::io(&payload, &e))?;
    match (target, identity) {
        (Target::Simulator, _) => progress.log(&format!(
            "install in a booted Simulator: xcrun simctl install booted {}",
            app.display()
        )),
        (Target::Device, Some(_)) => progress.log(&format!(
            "install on a connected iPhone or iPad: xcrun devicectl device install app --device DEVICE {}",
            app.display()
        )),
        (Target::Device, None) => progress.log(&format!(
            "unsigned: install {} with SideStore or AltStore (they sign it with your Apple ID), \
             or build again with --sign \"Apple Development: ...\" --profile FILE.mobileprovision",
            ipa.display()
        )),
    }
    Ok(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_names_the_executable_and_files_sharing() {
        let p = info_plist("dev.example", "1.0.0", false);
        assert!(p.contains("<string>Aphelion</string>"));
        assert!(p.contains("UIFileSharingEnabled"));
        assert!(p.contains("<string>iPhoneOS</string>"));
        assert!(info_plist("x", "1", true).contains("iPhoneSimulator"));
    }

    #[test]
    fn the_update_goes_in_checked_and_nothing_else_does() {
        let hash = |b: &[u8]| {
            let f = std::env::temp_dir().join(format!("aph-ios-hash-{}", std::process::id()));
            fs::write(&f, b).unwrap();
            crate::tree::sha256(&f).unwrap()
        };
        let (program, sfo, icon) = (hash(b"program"), hash(b"sfo"), hash(b"icon"));
        let files = [("PARAM.SFO", &*sfo), ("ICON0.PNG", &*icon)];
        let d = std::env::temp_dir().join(format!("aph-ios-update-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let (from, app) = (d.join("game-data/update"), d.join("Aphelion.app"));
        fs::create_dir_all(from.join("USRDIR")).unwrap();
        for (name, bytes) in [
            ("EBOOT.ELF", "program"),
            ("PARAM.SFO", "another version"),
            ("ICON0.PNG", "drawn over"),
            ("notes.txt", "the player's own"),
        ] {
            fs::write(from.join(name), bytes).unwrap();
        }
        let put = || put_update(&app, &from, &program, &files).unwrap();
        assert_eq!(put(), Some(from.join("PARAM.SFO")));
        assert!(!app.join(UPDATE).exists());
        fs::write(from.join("PARAM.SFO"), "sfo").unwrap();
        assert_eq!(put(), None);
        let there = |name: &str| app.join(UPDATE).join(name).is_file();
        assert!(there("USRDIR/EBOOT.ELF") && there("PARAM.SFO"));
        assert!(!there("ICON0.PNG") && !there("notes.txt") && !there("EBOOT.ELF"));
        fs::write(from.join("EBOOT.ELF"), "another").unwrap();
        assert_eq!(put(), Some(from.join("EBOOT.ELF")));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn moltenvk_archives_carry_their_slices() {
        assert_eq!(Target::Device.moltenvk_slice(), "ios-arm64");
        const { assert!(MOLTENVK_ALL.bytes > MOLTENVK_IOS.bytes) };
        assert_eq!(rust_triple(Target::Simulator), "aarch64-apple-ios-sim");
    }
}
