//! `aphelion build`: lift and compile A Crack in Time from the player's own game data, on
//! the player's machine, and install the result as the latest play build.
//!
//! Stages ([`progress::Stage`]): check the game data (update 1.20's executable and a
//! decrypted `libsre.prx`), fetch the compiler tools ([`toolchain`]), lift the executable to
//! C ([`lift`], what the shell pipeline, now acit-lift's `pipeline`, did up to its desktop build), compile it
//! ([`compile`]), run the result once, and install it ([`crate::builds`]).
//!
//! Interrupted builds resume: the lift is skipped when its inputs and published output are
//! as the last lift left them (acit-lift `lift-stamp`), CMake and Ninja recompile only what
//! changed, and downloads continue from their `.part` files. The work tree is
//! `<data home>/work/BCUS98124-1.20`.
//!
//! The build kit ([`Kit`]) is what a release ships beside `aphelion`: the game's sources, the
//! acit-lift tools, the prebuilt engine library and the SDK of the libraries the game links.
//! In a checkout of the repository the kit is the checkout itself.
//!
//! The target ([`Target`]) picks what the shared check, toolchain and lift feed: the desktop
//! build, with `--android` the APK ([`android`]), or with `--web` the web toolchain
//! ([`toolchain::prepare_web`]) and the lift, its WebAssembly compile being the next step.

mod android;
mod compile;
mod exec;
mod fetch;
mod ios;
mod kit;
mod lift;
pub mod progress;
mod target;
mod toolchain;

pub use kit::Kit;
pub use target::Target;

use crate::home::Home;
use crate::tree::sha256;
use crate::versions;
use progress::{Progress, Stage};
use std::env;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

const USAGE: &str = "\
aphelion build [--android [--game-file] [--usb] [--without-update] [--accept-android-sdk-license]]
               [--ios [--without-update]] [--progress-json] [--jobs N]
               [--libsre FILE] [--kit DIR] [--relift] [--no-install]
  Lifts and compiles A Crack in Time (update 1.20) from your game data and installs it as the
  latest build. The first build fetches CMake and Ninja (and zig on Linux and Windows) into
  the data home and takes from a few minutes to half an hour; later ones redo only what changed.
  --progress-json   one JSON object per line on stdout (stage, progress, log, done, error)
  --jobs N          compile with N processes (default: one per core, at most one per
                    1.5 GiB of memory past the first 3)
  --libsre FILE     the decrypted libsre.prx from your console's firmware
                    (default: GAME_DATA/libsre.prx)
  --kit DIR         the build kit (default: the one beside aphelion, or this checkout)
  --relift          lift again even when nothing changed
  --no-install      build and check, but leave builds/latest as it is
  --android         build the Android APK instead, saved under DATA_HOME/android (the first
                    one fetches a JDK and Google's NDK, build-tools and platform)
  --game-file       with --android: make the game file for the public Android app instead of
                    an APK of your own. It holds the game's program: only for your own phone
  --usb             with --android: also install it on the phone connected over USB
  --without-update  with --android or --ios: leave your update 1.20 files out of the app.
                    Without this the app holds them, so it is only for your own phone; use it
                    for any APK you upload or give to someone
  --accept-android-sdk-license
                    accept the Android SDK License (developer.android.com/studio/terms),
                    which the Android build's Google downloads come under
  --ios             build the iPhone and iPad app (needs Xcode): Aphelion.app and
                    Aphelion.ipa in DATA_HOME/ios, to sign and install yourself
  --ios-simulator   the same for the iOS Simulator, signed ad hoc
  --sign IDENTITY   with --ios: sign with this certificate (`security find-identity -p codesigning`)
  --profile FILE    with --ios: embed this provisioning profile (.mobileprovision)
  --bundle-id ID    with --ios: the app ID your profile is for (default dev.aphelion.acit)";

/// `--web`'s usage lines, listed only when the release shows the web build.
const WEB_USAGE: &str =
    "  --web             (not yet) build the web version, for `aphelion serve` (fetches the pinned
                    Emscripten and Node.js, then lifts; compiling for the web comes next)";

/// The usage text: `--web` only when the release shows the unfinished web build.
fn usage_text() -> String {
    if aphelion_settings::HIDE_UNFINISHED {
        USAGE.to_owned()
    } else {
        USAGE.replacen("  --ios ", &format!("{WEB_USAGE}\n  --ios "), 1)
    }
}

/// A failed build, with what the player can do about it.
#[derive(Debug)]
pub struct Error(String);

impl Error {
    pub fn msg(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn io(path: &Path, e: &io::Error) -> Self {
        Self(format!("{}: {e}", path.display()))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Default)]
struct Options {
    json: bool,
    jobs: Option<usize>,
    libsre: Option<PathBuf>,
    kit: Option<PathBuf>,
    relift: bool,
    install: bool,
    target: Target,
    usb: bool,
    accept_android_license: bool,
    without_update: bool,
    game_file: bool,
    signing: ios::Signing,
}

fn parse(args: &[OsString]) -> Result<Option<Options>> {
    let mut o = Options {
        install: true,
        ..Options::default()
    };
    let mut it = args.iter();
    let usage = || Error::msg(usage_text());
    while let Some(a) = it.next() {
        match a.to_str().unwrap_or("") {
            "--progress-json" => o.json = true,
            "--jobs" => {
                let n = it.next().and_then(|v| v.to_str()?.parse().ok());
                o.jobs = Some(n.filter(|n| *n > 0).ok_or_else(usage)?);
            }
            "--libsre" => o.libsre = Some(it.next().ok_or_else(usage)?.into()),
            "--kit" => o.kit = Some(it.next().ok_or_else(usage)?.into()),
            "--relift" => o.relift = true,
            "--no-install" => o.install = false,
            "--usb" => o.usb = true,
            "--without-update" => o.without_update = true,
            "--game-file" => o.game_file = true,
            "--accept-android-sdk-license" => o.accept_android_license = true,
            "--sign" => {
                o.signing.identity =
                    Some(it.next().ok_or_else(usage)?.to_string_lossy().into_owned());
            }
            "--profile" => o.signing.profile = Some(it.next().ok_or_else(usage)?.into()),
            "--bundle-id" => {
                o.signing.bundle_id =
                    Some(it.next().ok_or_else(usage)?.to_string_lossy().into_owned());
            }
            "--web" if aphelion_settings::HIDE_UNFINISHED => {
                return Err(Error::msg(crate::WEB_LATER));
            }
            f if Target::from_flag(f).is_some() => {
                let t = Target::from_flag(f).unwrap_or_default();
                if o.target != Target::Desktop && o.target != t {
                    return Err(Error::msg(format!(
                        "one target at a time ({} or {})",
                        o.target.name(),
                        t.name()
                    )));
                }
                o.target = t;
            }
            "--help" | "-h" => {
                println!("{}", usage_text());
                return Ok(None);
            }
            _ => return Err(usage()),
        }
    }
    if o.usb && o.target != Target::Android {
        return Err(Error::msg(
            "--usb installs an Android build: pass it with --android",
        ));
    }
    if o.without_update && matches!(o.target, Target::Desktop | Target::Web) {
        return Err(Error::msg(
            "--without-update is about the phone app: pass it with --android or --ios",
        ));
    }
    if o.game_file && (o.target != Target::Android || o.usb) {
        return Err(Error::msg(
            "--game-file makes the public Android app's game file: pass it with --android, without --usb",
        ));
    }
    if o.usb && !o.install {
        return Err(Error::msg(
            "--usb installs the build on the phone: leave out --no-install",
        ));
    }
    let signs = o.signing.identity.is_some()
        || o.signing.profile.is_some()
        || o.signing.bundle_id.is_some();
    if signs && o.target != Target::Ios {
        return Err(Error::msg(
            "--sign, --profile and --bundle-id sign an iPhone and iPad build: pass them with --ios",
        ));
    }
    Ok(Some(o))
}

/// The game data's checks: update 1.20's executable, byte for byte, and libsre.
fn check(home: &Home, o: &Options) -> Result<(PathBuf, PathBuf)> {
    let g = &home.game_data;
    if !g.join("game/PS3_GAME/PARAM.SFO").is_file() {
        return Err(Error::msg(format!(
            "{} has no game/PS3_GAME: import the disc first (`aphelion import-game`)",
            g.display()
        )));
    }
    let elf = versions::elf(g);
    if !elf.is_file() {
        return Err(Error::msg(format!(
            "no update 1.20 executable at {}: `aphelion update --get` gets it, or put your own \
             update 1.20 with its decrypted EBOOT.ELF in {}",
            elf.display(),
            g.join("update").display()
        )));
    }
    if !versions::is_update_120(g).unwrap_or(false) {
        return Err(Error::msg(format!(
            "{} isn't BCUS98124's update 1.20 (PARAM.SFO): Aphelion builds update 1.20 only",
            g.join("update").display()
        )));
    }
    let hash = sha256(&elf)?;
    if hash != versions::ELF_SHA256 {
        return Err(Error::msg(format!(
            "{} has SHA-256 {hash}, not update 1.20's decrypted executable ({}); an encrypted \
             EBOOT.BIN or another version can't be built",
            elf.display(),
            versions::ELF_SHA256
        )));
    }
    let libsre = o.libsre.clone().unwrap_or_else(|| g.join("libsre.prx"));
    let prx = std::fs::read(&libsre).map_err(|e| {
        Error::msg(format!(
            "no libsre.prx at {} ({e}): `aphelion update --get` makes it from your disc, or put \
             your own decrypted one there, or pass --libsre FILE",
            libsre.display()
        ))
    })?;
    // A decrypted PRX is an ELF64 big-endian PowerPC module; a .sprx still starts with SCE.
    if prx.get(..6) != Some(b"\x7fELF\x02\x02") {
        return Err(Error::msg(format!(
            "{} isn't a decrypted PRX (it should start with an ELF header; a .sprx needs \
             decrypting first)",
            libsre.display()
        )));
    }
    Ok((elf, libsre))
}

/// Holds the work tree for this build until the file is dropped (or the process ends, however
/// it ends): two builds writing one tree would break both.
fn only_build(work: &Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(work).map_err(|e| Error::io(work, &e))?;
    let path = work.join(".lock");
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| Error::io(&path, &e))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(Error::msg(
            "another build is running on these files: wait for it to end, or stop it",
        )),
        // A drive that can't lock (some network ones) builds without the check.
        Err(std::fs::TryLockError::Error(_)) => Ok(file),
    }
}

fn run(o: &Options, progress: &mut Progress) -> Result<()> {
    progress.stage(Stage::Check);
    let home = Home::load()?;
    let _only = only_build(&home.root.join("work"))?;
    let (elf, libsre) = check(&home, o)?;
    let kit = Kit::find(o.kit.as_deref())?;
    progress.log(&format!("build kit: {}", kit.describe()));
    progress.percent(100.0);

    progress.stage(Stage::Toolchain);
    let tools = toolchain::prepare(
        &home.root.join("toolchain"),
        // Emscripten is Python scripts; nothing else here needs one.
        o.target == Target::Web,
        progress,
    )?;
    let web = if let Some(python) = &tools.python {
        let web = toolchain::prepare_web(&home.root.join("toolchain"), progress)?;
        progress.log(&web.version(python)?);
        Some(web)
    } else {
        None
    };
    let android_sdk = match o.target {
        Target::Android => Some(android::prepare(
            &home.root.join("toolchain"),
            o.accept_android_license,
            o.game_file,
            progress,
        )?),
        Target::Desktop | Target::Web | Target::Ios | Target::IosSimulator => None,
    };

    progress.stage(Stage::Lift);
    let work = home.root.join("work/BCUS98124-1.20");
    let lifted = lift::run(
        &lift::Inputs {
            kit: &kit,
            elf: &elf,
            libsre: &libsre,
            work: &work,
            jobs: o.jobs,
            relift: o.relift,
            // Not on x86-64 (16 registers: more stack traffic than it saves) or the web, and
            // iOS has not been checked with them.
            reg_locals: match o.target {
                Target::Desktop => cfg!(target_arch = "aarch64"),
                Target::Android => true,
                Target::Web | Target::Ios | Target::IosSimulator => false,
            },
        },
        progress,
    )?;

    if let Some(sdk) = &android_sdk {
        return build_android(o, &home, &kit, &tools, sdk, &lifted, &work, progress);
    }

    progress.stage(Stage::Compile);
    let ios_target = match o.target {
        Target::Ios => Some(ios::Target::Device),
        Target::IosSimulator => Some(ios::Target::Simulator),
        Target::Desktop | Target::Android | Target::Web => None,
    };
    if let Some(target) = ios_target {
        let update = home.game_data.join("update");
        // The phone can't run the smoke check or be installed to from here: the app goes to
        // DATA_HOME/ios, and the last log line says how to sign and install it.
        let app = ios::run(
            &kit,
            &tools,
            &lifted,
            &ios::Request {
                target,
                signing: &o.signing,
                jobs: o.jobs,
                out: &home.root.join("ios"),
                update: (!o.without_update).then_some(&*update),
            },
            progress,
        )?;
        for stage in [Stage::Verify, Stage::Install] {
            progress.stage(stage);
            progress.skipped("an iOS build is checked and installed on the device");
        }
        progress.built(
            &app.display().to_string(),
            "install it (docs/INSTALL.md, iPhone and iPad), then open Aphelion there: it asks for \
             your copy of the game, gets update 1.20 itself if it isn't in the app, and plays.",
        );
        return Ok(());
    }
    if web.is_some() {
        return Err(Error::msg(
            "--web isn't built yet: the lift is done and the web toolchain fetched, but \
             compiling for the web comes next",
        ));
    }
    let binary = compile::run(&kit, &tools, &lifted, o.jobs, progress)?;

    progress.stage(Stage::Verify);
    let bundle = compile::bundle(&kit, &binary, &work.join("bundle"), progress)?;
    let game = bundle.join(format!("acit{}", std::env::consts::EXE_SUFFIX));
    compile::smoke(&game, progress)?;
    progress.percent(100.0);

    progress.stage(Stage::Install);
    let installed = if !o.install {
        progress.skipped("--no-install");
        game
    } else {
        crate::builds::install_bundle(&bundle, "aphelion build")?;
        home.build("latest")
    };
    progress.percent(100.0);
    progress.done(&installed.display().to_string());
    Ok(())
}

/// The Android target's stages after the lift: the APK, android-build's checks, then saved
/// under `<data home>/android` and, with --usb, installed.
#[allow(clippy::too_many_arguments, reason = "the shared stages' results")]
fn build_android(
    o: &Options,
    home: &Home,
    kit: &Kit,
    tools: &toolchain::Toolchain,
    sdk: &android::Sdk,
    lifted: &lift::Lifted,
    work: &Path,
    progress: &mut Progress,
) -> Result<()> {
    progress.stage(Stage::Compile);
    let update = home.game_data.join("update");
    let apk = android::run(
        &android::Inputs {
            kit,
            tools,
            sdk,
            lifted,
            state: &work.join("android"),
            keystore: &home.root.join("android/aphelion.keystore"),
            update: (!o.without_update).then_some(&*update),
            jobs: o.jobs,
            game_file: o.game_file,
        },
        progress,
    )?;

    progress.stage(Stage::Verify);
    // android-build checked it (aapt2, apksigner, zipalign, 16 KB ELF alignment).
    progress.log(&format!("{} built and checked", apk.display()));
    progress.percent(100.0);

    progress.stage(Stage::Install);
    let saved = if o.install {
        let saved = android::save(&apk, &home.root.join("android"))?;
        progress.log(&format!("saved {} (copy it to a phone)", saved.display()));
        if o.usb {
            android::install_usb(sdk.app()?.adb.as_path(), &saved, progress)?;
        }
        saved
    } else {
        progress.skipped("--no-install");
        apk
    };
    progress.percent(100.0);
    // An APK isn't played with `aphelion play`: say where it went instead.
    progress.built(
        &saved.display().to_string(),
        if o.game_file {
            "copy it to your phone and choose it in Aphelion there, under Set up."
        } else if o.usb {
            "it is installed on the phone: open Aphelion there."
        } else {
            "copy it to your phone and open it there to install it."
        },
    );
    Ok(())
}

pub fn main(args: &[OsString]) -> io::Result<()> {
    let Some(o) = parse(args).map_err(|e| io::Error::other(e.0))? else {
        return Ok(());
    };
    // The PPU lifter (in process) reads PS3RECOMP_STRAIGHT_MIN: functions of that many
    // instructions or more with no branch but their calls run in the engine from their own
    // instructions instead of being lifted (crates/engine/src/ppu.rs). lift-libsre, run from
    // here, clears it for libsre.
    if env::var_os("PS3RECOMP_STRAIGHT_MIN").is_none() {
        // SAFETY: before the build starts any thread; nothing reads the environment meanwhile.
        unsafe { env::set_var("PS3RECOMP_STRAIGHT_MIN", "4000") };
    }
    let mut progress = Progress::new(o.json);
    if o.json {
        progress::end_with_the_launcher(std::time::Duration::from_secs(2));
    }
    run(&o, &mut progress).map_err(|e| {
        progress.error(&e.0);
        io::Error::other(e.0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_build_at_a_time() {
        let work = std::env::temp_dir().join(format!("aph-lock-{}", std::process::id()));
        let first = only_build(&work).unwrap();
        assert!(
            only_build(&work)
                .unwrap_err()
                .to_string()
                .contains("another build")
        );
        drop(first);
        // Other tests start programs meanwhile, and until such a program is running it holds a
        // copy of every open file here, this lock's too: give it a moment to let go.
        let since = std::time::Instant::now();
        while only_build(&work).is_err() {
            assert!(since.elapsed().as_secs() < 5, "the lock outlived its build");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::fs::remove_dir_all(&work).unwrap();
    }

    fn os(a: &[&str]) -> Vec<OsString> {
        a.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_options() {
        let o = parse(&os(&["--progress-json", "--jobs", "6", "--no-install"]))
            .unwrap()
            .unwrap();
        assert!(o.json && !o.install && !o.relift);
        assert_eq!(o.jobs, Some(6));
        // Otherwise the last line said "installed on the phone" with nothing installed.
        assert!(parse(&os(&["--android", "--usb", "--no-install"])).is_err());
        assert!(parse(&os(&["--android", "--usb"])).is_ok());
        let shared = parse(&os(&["--android", "--without-update"]))
            .unwrap()
            .unwrap();
        assert!(shared.without_update);
        assert!(!parse(&os(&["--android"])).unwrap().unwrap().without_update);
        for ios in ["--ios", "--ios-simulator"] {
            let o = parse(&os(&[ios, "--without-update"])).unwrap().unwrap();
            assert!(o.without_update);
        }
        assert!(parse(&os(&["--without-update"])).is_err());
        if aphelion_settings::HIDE_UNFINISHED {
            let e = parse(&os(&["--web"])).unwrap_err();
            assert_eq!(e.0, crate::WEB_LATER);
            assert!(!usage_text().contains("--web "));
        } else {
            assert_eq!(parse(&os(&["--web"])).unwrap().unwrap().target, Target::Web);
            assert!(usage_text().contains("--web "));
        }
        assert!(parse(&os(&["--web", "--android"])).is_err());
        assert!(parse(&os(&["--usb"])).is_err());
        assert!(parse(&os(&["--jobs", "0"])).is_err());
        assert!(parse(&os(&["--what"])).is_err());
        assert!(parse(&os(&["--help"])).unwrap().is_none());
    }
}
