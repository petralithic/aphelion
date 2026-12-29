//! The JNI functions behind the launcher's `dev.aphelion.acit.GetUpdate` object. `run` runs on the
//! caller's worker thread until the end; progress and the player's Stop go through one
//! `GameFiles.Progress.update(line, thousandths, 1000): Boolean`, as an import's do. Panics are
//! caught by `with_env` and never cross into the JVM.

use crate::{End, Real, run};
use game_prep::words;
use jni::objects::{JClass, JObject, JString, JValue};
use jni::sys::{jint, jlong};
use jni::{EnvUnowned, jni_sig, jni_str};
use std::fs::File;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::Path;

/// Takes the package the player chose into `work` ([`crate::give`]): empty, or what is wrong with it.
/// `fd` is a detached descriptor, closed here.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GetUpdate_give<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    fd: jint,
    name: JString<'c>,
    work: JString<'c>,
) -> JString<'c> {
    // SAFETY: Kotlin detached this descriptor and hands its ownership over; nothing else closes it.
    let file = (fd >= 0).then(|| File::from(unsafe { OwnedFd::from_raw_fd(fd) }));
    unowned
        .with_env(|env| -> jni::errors::Result<JString<'c>> {
            let (name, work) = (name.to_string(), work.to_string());
            let given = file
                .ok_or_else(|| format!("{name} couldn't be opened."))
                .and_then(|mut f| crate::give(&mut f, &name, Path::new(&work)));
            env.new_string(given.err().unwrap_or_default())
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// "done", 0 and the folder with the update's files, or how it ended ([`End::told`]), a line each.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_GetUpdate_run<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    work: JString<'c>,
    installed: JString<'c>,
    free_bytes: jlong,
    progress: JObject<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> jni::errors::Result<JString<'c>> {
            let (work, installed) = (work.to_string(), installed.to_string());
            let mut broken = false;
            let mut say = |line: &str, at: f64| {
                let told = env.with_local_frame(4, |env| -> jni::errors::Result<bool> {
                    let line = env.new_string(line)?;
                    // 0 to 1000.
                    #[allow(clippy::cast_possible_truncation)]
                    let at = (at * 1000.0) as jlong;
                    env.call_method(
                        &progress,
                        jni_str!("update"),
                        jni_sig!("(Ljava/lang/String;JJ)Z"),
                        &[JValue::Object(&line), JValue::Long(at), JValue::Long(1000)],
                    )?
                    .z()
                });
                told.unwrap_or_else(|_| {
                    // JNI allows no other call while an exception is pending.
                    env.exception_clear();
                    broken = true;
                    false
                })
            };
            let free = u64::try_from(free_bytes).unwrap_or(0);
            let end = run(
                Path::new(&work),
                Path::new(&installed),
                free,
                &Real,
                &mut say,
            );
            let told = match end {
                Ok(ready) => format!("done\n0\n{}", ready.display()),
                Err(_) if broken => End::Again(words::CANT_PREPARE.into()).told(),
                Err(end) => end.told(),
            };
            env.new_string(told)
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}
