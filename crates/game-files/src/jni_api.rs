//! The JNI functions behind the launcher's `dev.aphelion.acit.GameFiles` object.
//!
//! Errors reach Kotlin as `java.io.IOException` with the player-facing message, or as
//! `GameFiles.KeyRequired` when an ISO needs its disc key. Rust never reads a Java exception:
//! progress comes back through one `Progress.update(path, done, total): Boolean` call, and the
//! ISO import is split (stage, then the launcher validates, then commit) so Kotlin's checks run
//! between native calls. Panics are caught by `with_env` and never cross into the JVM.
//!
//! An open ISO is a boxed `IsoImage<File>` whose address Kotlin keeps as a `Long` until it calls
//! `isoClose`. Kotlin's `IsoImage` wrapper uses a handle from one thread at a time and never after
//! closing it; that is the contract the `unsafe` blocks below rely on.

use std::fs::File;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::Path;

use jni::objects::{JClass, JFloatArray, JIntArray, JObject, JString, JValue};
use jni::sys::{jint, jlong};
use jni::{Env, EnvUnowned, jni_sig, jni_str};

use crate::iso::IsoImage;
use crate::zip::{GameZip, Layout};
use crate::{Error, Progress, eboot, font, game_import, level_check, level_map, update};

type Jni<T> = jni::errors::Result<T>;
type Iso = IsoImage<File>;
type Zip = GameZip<File>;

/// Runs `f`; a crate error is thrown as the matching Java exception and the default returned.
fn run<'l, T: Default>(
    env: &mut Env<'l>,
    f: impl FnOnce(&mut Env<'l>) -> crate::Result<T>,
) -> Jni<T> {
    match f(env) {
        Ok(v) => Ok(v),
        Err(Error::KeyRequired) => {
            env.throw_new(
                jni_str!("dev/aphelion/acit/GameFiles$KeyRequired"),
                jni::strings::JNIString::from(Error::KeyRequired.to_string()),
            )?;
            Ok(T::default())
        }
        Err(e) => {
            env.throw_new(
                jni_str!("java/io/IOException"),
                jni::strings::JNIString::from(e.to_string()),
            )?;
            Ok(T::default())
        }
    }
}

/// Android hands over an open file, not a path, so an import can't be told apart from another
/// one and always starts from the beginning.
fn stage_options(free_bytes: jlong) -> game_import::StageOptions<'static> {
    game_import::StageOptions {
        free_bytes: u64::try_from(free_bytes).unwrap_or(0),
        ..Default::default()
    }
}

/// The game an app's call names (`GamesTable`'s `id`).
fn game_by_id(id: &str) -> crate::Result<&'static aphelion_games::Game> {
    aphelion_games::by_id(id)
        .ok_or_else(|| Error::Invalid(format!("This app doesn't know the game \"{id}\".")))
}

fn jerr(e: &jni::errors::Error) -> Error {
    Error::Invalid(format!("JNI: {e}"))
}

/// Takes ownership of a detached file descriptor (ParcelFileDescriptor.detachFd).
fn file_from_fd(fd: jint) -> crate::Result<File> {
    if fd < 0 {
        return Err(Error::Invalid("Could not open the selected file.".into()));
    }
    // SAFETY: Kotlin detached this descriptor and hands its ownership to us; nothing else closes it.
    Ok(File::from(unsafe { OwnedFd::from_raw_fd(fd) }))
}

/// # Safety
/// `handle` came from `isoOpen` and has not been passed to `isoClose`.
unsafe fn iso<'a>(handle: jlong) -> crate::Result<&'a mut Iso> {
    // SAFETY: the caller's contract (module docs).
    unsafe { (handle as *mut Iso).as_mut() }
        .ok_or_else(|| Error::Invalid("The ISO is closed.".into()))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_isoOpen<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    fd: jint,
) -> jlong {
    unowned
        .with_env(|env| -> Jni<jlong> {
            run(env, |_| {
                let image = IsoImage::open(file_from_fd(fd)?)?;
                Ok(Box::into_raw(Box::new(image)) as jlong)
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_isoClose<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    handle: jlong,
) {
    unowned
        .with_env(|_| -> Jni<()> {
            if handle != 0 {
                // SAFETY: from isoOpen, closed once (module docs). Dropping clears the key.
                drop(unsafe { Box::from_raw(handle as *mut Iso) });
            }
            Ok(())
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_isoSetDiscKey<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    handle: jlong,
    key: JString<'c>,
) {
    unowned
        .with_env(|env| -> Jni<()> {
            let text = key.to_string();
            // SAFETY: module docs.
            run(env, |_| unsafe { iso(handle) }?.set_disc_key(&text))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

/// Runs `f` with a [`Progress`] that calls the Kotlin `GameFiles.Progress`
/// (`update(String, long, long): boolean`, false to cancel). A Java exception from the callback is
/// cleared (JNI allows no other call while one is pending) and returned as the error.
fn with_progress<T>(
    env: &mut Env<'_>,
    progress: &JObject<'_>,
    f: impl FnOnce(&mut dyn Progress) -> crate::Result<T>,
) -> crate::Result<T> {
    let mut failed: Option<Error> = None;
    let mut update = |path: &str, done: u64, total: u64| -> bool {
        let call = (|| -> Jni<bool> {
            let p = env.new_string(path)?;
            env.call_method(
                progress,
                jni_str!("update"),
                jni_sig!("(Ljava/lang/String;JJ)Z"),
                &[
                    JValue::Object(&p),
                    JValue::Long(done as jlong),
                    JValue::Long(total as jlong),
                ],
            )?
            .z()
        })();
        call.unwrap_or_else(|e| {
            env.exception_clear();
            failed = Some(jerr(&e));
            false
        })
    };
    let result = f(&mut update);
    failed.map_or(result, Err)
}

/// Copies the image's game into a staging folder in `base`; returns its path. `progress` is a
/// `GameFiles.Progress`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_isoStage<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    handle: jlong,
    game: JString<'c>,
    base: JString<'c>,
    free_bytes: jlong,
    progress: JObject<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let (game, base) = (game.to_string(), base.to_string());
            run(env, |env| {
                let game = game_by_id(&game)?;
                // SAFETY: module docs.
                let image = unsafe { iso(handle) }?;
                let (stage, _) = with_progress(env, &progress, |p| {
                    game_import::stage(image, game, Path::new(&base), &stage_options(free_bytes), p)
                })?;
                env.new_string(stage.to_string_lossy())
                    .map_err(|e| jerr(&e))
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// The image's game version (`APP_VER`), readable before its disc key is set; "" when unknown.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_isoAppVersion<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    handle: jlong,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            run(env, |env| {
                // SAFETY: module docs.
                let version = game_import::app_version(unsafe { iso(handle) }?).unwrap_or_default();
                env.new_string(version).map_err(|e| jerr(&e))
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// # Safety
/// `handle` came from `zipOpen` and has not been passed to `zipClose`.
unsafe fn zip<'a>(handle: jlong) -> crate::Result<&'a mut Zip> {
    // SAFETY: the caller's contract (module docs, as for an ISO).
    unsafe { (handle as *mut Zip).as_mut() }
        .ok_or_else(|| Error::Invalid("The zip is closed.".into()))
}

/// Reads a zip's directory and finds the game or update in it; takes ownership of `fd`, which
/// must be seekable. A handle for the other zip calls.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_zipOpen<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    fd: jint,
) -> jlong {
    unowned
        .with_env(|env| -> Jni<jlong> {
            run(env, |_| {
                let zip = GameZip::open(file_from_fd(fd)?)?;
                Ok(Box::into_raw(Box::new(zip)) as jlong)
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_zipClose<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    handle: jlong,
) {
    unowned
        .with_env(|_| -> Jni<()> {
            if handle != 0 {
                // SAFETY: from zipOpen, closed once (module docs).
                drop(unsafe { Box::from_raw(handle as *mut Zip) });
            }
            Ok(())
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

/// 0: the zip holds the disc's game; 1: update 1.20.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_zipIsUpdate<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    handle: jlong,
) -> jni::sys::jboolean {
    unowned
        .with_env(|env| -> Jni<bool> {
            // SAFETY: module docs.
            run(env, |_| {
                Ok(unsafe { zip(handle) }?.layout() == Layout::Update)
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Checks a disc zip and copies its game into a staging folder in `base`; returns its path,
/// committed with `isoCommit` like an ISO's.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_zipStage<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    handle: jlong,
    game: JString<'c>,
    base: JString<'c>,
    free_bytes: jlong,
    progress: JObject<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let (game, base) = (game.to_string(), base.to_string());
            run(env, |env| {
                let game = game_by_id(&game)?;
                // SAFETY: module docs.
                let archive = unsafe { zip(handle) }?;
                let (stage, _) = with_progress(env, &progress, |p| {
                    crate::zip::stage(
                        archive,
                        game,
                        Path::new(&base),
                        &stage_options(free_bytes),
                        p,
                    )
                })?;
                env.new_string(stage.to_string_lossy())
                    .map_err(|e| jerr(&e))
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Checks an update zip and extracts it into `incoming` (validated); returns the bytes written.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_zipStageUpdate<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    handle: jlong,
    incoming: JString<'c>,
    free_bytes: jlong,
    progress: JObject<'c>,
) -> jlong {
    unowned
        .with_env(|env| -> Jni<jlong> {
            let incoming = incoming.to_string();
            run(env, |env| {
                // SAFETY: module docs.
                let archive = unsafe { zip(handle) }?;
                let n = with_progress(env, &progress, |p| {
                    crate::zip::stage_update(
                        archive,
                        Path::new(&incoming),
                        free_bytes.max(0) as u64,
                        p,
                    )
                })?;
                Ok(n as jlong)
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_isoCommit<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    base: JString<'c>,
    stage: JString<'c>,
) {
    unowned
        .with_env(|env| -> Jni<()> {
            let (base, stage) = (base.to_string(), stage.to_string());
            run(env, |_| {
                game_import::commit(Path::new(&base), Path::new(&stage))
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_recoverIsoImport<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    base: JString<'c>,
) {
    unowned
        .with_env(|env| -> Jni<()> {
            let base = base.to_string();
            run(env, |_| game_import::recover(Path::new(&base)))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_ebootValidate<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    path: JString<'c>,
) {
    unowned
        .with_env(|env| -> Jni<()> {
            let path = path.to_string();
            run(env, |_| eboot::validate(Path::new(&path)))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

/// Checks an update 1.20 folder (PARAM.SFO and USRDIR); throws what is wrong.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_updateValidate<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    path: JString<'c>,
) {
    unowned
        .with_env(|env| -> Jni<()> {
            let path = path.to_string();
            run(env, |_| update::validate(Path::new(&path)))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

/// Builds the update 1.20 VFS in `out` from the disc in `game_root` and the update in `hdd0`,
/// after checking every level archive's index (Android keeps no image to rebuild one from, so a
/// damaged one stops the launch with a message to import the game again).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_updateVfs<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    game_root: JString<'c>,
    hdd0: JString<'c>,
    out: JString<'c>,
) {
    unowned
        .with_env(|env| -> Jni<()> {
            let (g, h, o) = (game_root.to_string(), hdd0.to_string(), out.to_string());
            run(env, |_| {
                update::build_vfs(Path::new(&g), Path::new(&h), Path::new(&o))?;
                level_check::check_indexes(Path::new(&g), &level_check::DISC_LEVELS)
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

/// Reads the level archives `record` has no stamp for (`verify_levels`); returns a line for each
/// that isn't the disc's. `progress` is a `GameFiles.Progress`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_levelsVerify<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    game_root: JString<'c>,
    record: JString<'c>,
    progress: JObject<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let (g, r) = (game_root.to_string(), record.to_string());
            run(env, |env| {
                let odd = with_progress(env, &progress, |p| {
                    level_check::verify_levels(
                        Path::new(&g),
                        &level_check::DISC_LEVELS,
                        Path::new(&r),
                        p,
                    )
                })?;
                env.new_string(odd.join("\n")).map_err(|e| jerr(&e))
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// The SHA-256 (lowercase hex) of the program the game's builds are made from.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_programSha256<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    game: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let game = game.to_string();
            run(env, |env| {
                env.new_string(game_by_id(&game)?.program_sha256)
                    .map_err(|e| jerr(&e))
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Copies the program from `fd` into `directory`; returns "path\nsha256".
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_ebootStage<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    fd: jint,
    directory: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let directory = directory.to_string();
            run(env, |env| {
                let mut file = file_from_fd(fd)?;
                let (path, hash) = eboot::stage(&mut file, Path::new(&directory))?;
                env.new_string(format!("{}\n{hash}", path.to_string_lossy()))
                    .map_err(|e| jerr(&e))
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

fn int_array<'l>(env: &mut Env<'l>, values: &[i32]) -> crate::Result<JIntArray<'l>> {
    let array = env.new_int_array(values.len()).map_err(|e| jerr(&e))?;
    array.set_region(env, 0, values).map_err(|e| jerr(&e))?;
    Ok(array)
}

/// Appends w, h and the pixels (0xAARRGGBB as Java ints).
fn push_image(out: &mut Vec<i32>, im: &font::Image) {
    out.extend([im.w as i32, im.h as i32]);
    out.extend(im.argb.iter().map(|&c| c as i32));
}

/// The button glyphs: [count, then per glyph code point, w, h, pixels...].
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_fontGlyphs<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    root: JString<'c>,
) -> JIntArray<'c> {
    unowned
        .with_env(|env| -> Jni<JIntArray<'c>> {
            let root = root.to_string();
            run(env, |env| {
                let glyphs = font::extract(Path::new(&root))?;
                let mut out = vec![glyphs.len() as i32];
                for (cp, im) in &glyphs {
                    out.push(*cp as i32);
                    push_image(&mut out, im);
                }
                int_array(env, &out)
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// The weapon icons for the given texture rows: per row w, h, pixels (0, 0 when absent).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_weaponIcons<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    root: JString<'c>,
    pack: JString<'c>,
    rows: JIntArray<'c>,
) -> JIntArray<'c> {
    unowned
        .with_env(|env| -> Jni<JIntArray<'c>> {
            let (root, pack) = (root.to_string(), pack.to_string());
            let n = rows.len(env)?;
            let mut wanted = vec![0i32; n];
            rows.get_region(env, 0, &mut wanted)?;
            run(env, |env| {
                let rows: Vec<usize> = wanted.iter().map(|&r| r.max(0) as usize).collect();
                let mut out = Vec::new();
                for icon in font::weapon_icons(Path::new(&root), &pack, &rows)? {
                    match icon {
                        Some(im) => push_image(&mut out, &im),
                        None => out.extend([0, 0]),
                    }
                }
                int_array(env, &out)
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// A level map: [x0, z0, scale, width, height, then per circle x, y, radius, colour bits].
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GameFiles_levelMap<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    root: JString<'c>,
    folder: JString<'c>,
) -> JFloatArray<'c> {
    unowned
        .with_env(|env| -> Jni<JFloatArray<'c>> {
            let (root, folder) = (root.to_string(), folder.to_string());
            run(env, |env| {
                let m = level_map::load(Path::new(&root), &folder)?;
                let mut out = vec![m.x0, m.z0, m.scale, m.width as f32, m.height as f32];
                for (x, y, r, c) in &m.circles {
                    out.extend([*x, *y, *r, f32::from_bits(*c)]);
                }
                let array = env.new_float_array(out.len()).map_err(|e| jerr(&e))?;
                array.set_region(env, 0, &out).map_err(|e| jerr(&e))?;
                Ok(array)
            })
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}
