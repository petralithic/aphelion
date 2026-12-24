//! The JNI functions behind the launcher's `dev.aphelion.acit.SaveSync` object: save sync
//! (`aphelion-savesync`, docs/save-sync.md) before and after play and on autosaves.
//!
//! Settings come in as the launcher's `KEY=value` text. Nothing throws: each call returns the
//! lines to show (one per slot that changed, or what failed), empty when sync is off or nothing
//! changed. Panics are caught by `with_env` and never cross into the JVM.

use std::path::Path;

use aphelion_savesync::host;
use jni::objects::{JClass, JString};
use jni::sys::jboolean;
use jni::{Env, EnvUnowned};

type Jni<T> = jni::errors::Result<T>;

fn text<'l>(env: &mut Env<'l>, s: &str) -> Jni<JString<'l>> {
    env.new_string(s)
}

/// The network half of a pull ([`host::fetch`]): `off`, `ok`, `missed N` or `error: ...`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_fetch<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    settings: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let cfg = settings.to_string();
            text(env, &host::fetch(&cfg))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Brings in what the last fetch got, with no network ([`host::apply`]).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_apply<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    savedata: JString<'c>,
    backups: JString<'c>,
    settings: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let (s, b, cfg) = (
                savedata.to_string(),
                backups.to_string(),
                settings.to_string(),
            );
            text(env, &host::apply(Path::new(&s), Path::new(&b), &cfg))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// A game is about to start: ends this process's network waits ([`host::hurry`]).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_hurry<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    on: jboolean,
) {
    unowned
        .with_env(|_| -> Jni<()> {
            host::hurry(on);
            Ok(())
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_push<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    savedata: JString<'c>,
    settings: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let (s, cfg) = (savedata.to_string(), settings.to_string());
            text(env, &host::push(Path::new(&s), &cfg))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_watchStart<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    savedata: JString<'c>,
    settings: JString<'c>,
) -> jboolean {
    unowned
        .with_env(|_| -> Jni<jboolean> {
            let (s, cfg) = (savedata.to_string(), settings.to_string());
            Ok(host::watch_start(Path::new(&s), &cfg))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_watchPoll<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> { text(env, &host::watch_poll()) })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_watchStop<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
) {
    unowned
        .with_env(|_| -> Jni<()> {
            host::watch_stop();
            Ok(())
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

/// Starts pairing: the one-time ticket to show, or `error: ...`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_pairStart<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    settings: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let cfg = settings.to_string();
            text(env, &host::pair_start(&cfg))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Waits up to `ms` for the ticket to be used: `paired`, `waiting` (ask again) or `error: ...`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_pairPoll<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    ms: jni::sys::jint,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let wait = std::time::Duration::from_millis(u64::try_from(ms).unwrap_or(0));
            text(env, &host::pair_poll(wait))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Gives up the ticket.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_pairCancel<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
) {
    unowned
        .with_env(|_| -> Jni<()> {
            host::pair_cancel();
            Ok(())
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

/// Pairs with the device that showed `ticket`: `paired` or the error.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_pairWith<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    settings: JString<'c>,
    ticket: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let (cfg, t) = (settings.to_string(), ticket.to_string());
            text(env, &host::pair_with(&cfg, &t))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Whether this device is paired with another.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_paired<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    settings: JString<'c>,
) -> jboolean {
    unowned
        .with_env(|_| -> Jni<jboolean> { Ok(host::paired(&settings.to_string())) })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// The app context handed to `ndk-context`, kept for the life of the process.
#[cfg(target_os = "android")]
static CONTEXT: std::sync::OnceLock<jni::refs::Global<jni::objects::JObject<'static>>> =
    std::sync::OnceLock::new();

/// Hands the app context to the Android crates iroh uses (its DNS resolver reads the system
/// settings through it). Called once before any other sync call.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_attachContext<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    context: jni::objects::JObject<'c>,
) {
    unowned
        .with_env(|env| -> Jni<()> {
            #[cfg(target_os = "android")]
            if CONTEXT.get().is_none() {
                let vm = env.get_java_vm()?;
                let global = env.new_global_ref(context)?;
                // SAFETY: the VM lives as long as the process, and the context's global
                // reference is kept in CONTEXT for as long, so both pointers stay valid.
                unsafe {
                    ndk_context::initialize_android_context(
                        vm.get_raw().cast(),
                        global.as_raw().cast(),
                    );
                }
                let _ = CONTEXT.set(global);
            }
            #[cfg(not(target_os = "android"))]
            let _ = (env, context);
            Ok(())
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

/// `const rsx_sync_api* aph_savesync_menu_api(void)`: the in-game menu's Saves page table
/// (`host::menu`). The game (aphelion-engine `savesync_menu.rs`) finds it here, in the same
/// `:game` process, and registers it with Perihelion, so the page syncs and pairs through the
/// watcher this library runs there.
#[unsafe(no_mangle)]
pub extern "C" fn aph_savesync_menu_api() -> *const std::ffi::c_void {
    std::ptr::from_ref(host::menu::c_api()).cast()
}
