//! Restart Game on Android. An Android app can't start itself again, so the game asks its
//! activity (`RecompActivity.requestRestart`, in the `:game` process) to start the launcher
//! with this process's pid; the launcher, in the app's main process, starts the game again once
//! this process has exited. The game then exits as for Quit Game.

use jni::objects::JObject;
use jni::{EnvUnowned, jni_sig, jni_str};
use std::ffi::{c_char, c_void};

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// `RTLD_DEFAULT` on Android (bionic): search every loaded library.
const RTLD_DEFAULT: *mut c_void = std::ptr::null_mut();

type GetPtr = unsafe extern "C" fn() -> *mut c_void;

/// SDL's accessor by its SDL2 name (the game links SDL2 on Android), else its SDL3 name.
fn sdl(sdl2: &std::ffi::CStr, sdl3: &std::ffi::CStr) -> Option<GetPtr> {
    // SAFETY: lookups of symbols by name; null when the library doesn't have them.
    let p = [sdl2, sdl3]
        .into_iter()
        .map(|name| unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) })
        .find(|p| !p.is_null())?;
    // SAFETY: both accessors take nothing and return a pointer.
    Some(unsafe { std::mem::transmute::<*mut c_void, GetPtr>(p) })
}

/// SDL's JNI environment and activity accessors.
fn sdl_env_activity() -> Option<(GetPtr, GetPtr)> {
    Some((
        sdl(c"SDL_AndroidGetJNIEnv", c"SDL_GetAndroidJNIEnv")?,
        sdl(c"SDL_AndroidGetActivity", c"SDL_GetAndroidActivity")?,
    ))
}

/// Asks the launcher to start the game again once this process is gone; false when the request
/// didn't go out (the caller quits either way).
pub fn request() -> bool {
    let Some((get_env, get_activity)) = sdl_env_activity() else {
        return false;
    };
    // SAFETY: SDL's own accessors, called on a thread SDL attached (the game's main loop).
    let (env, activity) = unsafe { (get_env(), get_activity()) };
    if env.is_null() || activity.is_null() {
        return false;
    }
    // SAFETY: SDL returns this thread's attached JNIEnv; the activity is a local reference.
    let mut unowned = unsafe { EnvUnowned::from_raw(env.cast()) };
    unowned
        .with_env(|env| -> jni::errors::Result<bool> {
            // SAFETY: SDL's activity accessor returns a local reference, valid on this thread.
            let act = unsafe { JObject::from_raw(env, activity.cast()) };
            let ok = env
                .call_method(&act, jni_str!("requestRestart"), jni_sig!("()Z"), &[])?
                .z()?;
            env.delete_local_ref(act);
            Ok(ok)
        })
        .resolve::<jni::errors::LogErrorAndDefault>()
}

pub mod ffi {
    /// `int aph_android_request_restart(void)`: 1 when the launcher will start the game again.
    #[unsafe(no_mangle)]
    pub extern "C" fn aph_android_request_restart() -> std::ffi::c_int {
        std::ffi::c_int::from(super::request())
    }
}

/// Asks the screen for a refresh rate that shows `cap` evenly (`RecompActivity.fitScreen`; a cap as
/// [`crate::fps_cap`] has it) and gives the rate it runs at now, in Hz.
pub fn fit_screen(cap: i32) -> Option<i32> {
    let (get_env, get_activity) = sdl_env_activity()?;
    // SAFETY: SDL's own accessors, called on a thread SDL attached (the game's main loop).
    let (env, activity) = unsafe { (get_env(), get_activity()) };
    if env.is_null() || activity.is_null() {
        return None;
    }
    // SAFETY: SDL returns this thread's attached JNIEnv; the activity is a local reference.
    let mut unowned = unsafe { EnvUnowned::from_raw(env.cast()) };
    unowned
        .with_env(|env| -> jni::errors::Result<Option<i32>> {
            // SAFETY: SDL's activity accessor returns a local reference, valid on this thread.
            let act = unsafe { JObject::from_raw(env, activity.cast()) };
            let hz = env
                .call_method(&act, jni_str!("fitScreen"), jni_sig!("(I)I"), &[cap.into()])?
                .i()?;
            env.delete_local_ref(act);
            Ok((hz > 0).then_some(hz))
        })
        .resolve::<jni::errors::LogErrorAndDefault>()
}

/// `PowerManager.getCurrentThermalStatus()` (Android 10 and later; 0 none to 6 shutdown), for
/// Automatic (cooler) ([`crate::thermal`]). None where it can't be read.
pub fn thermal_status() -> Option<i32> {
    let (get_env, get_activity) = sdl_env_activity()?;
    // SAFETY: SDL's own accessors, called on a thread SDL attached (the game's main loop).
    let (env, activity) = unsafe { (get_env(), get_activity()) };
    if env.is_null() || activity.is_null() {
        return None;
    }
    // SAFETY: SDL returns this thread's attached JNIEnv; the activity is a local reference.
    let mut unowned = unsafe { EnvUnowned::from_raw(env.cast()) };
    unowned
        .with_env(|env| -> jni::errors::Result<Option<i32>> {
            // SAFETY: SDL's activity accessor returns a local reference, valid on this thread.
            let act = unsafe { JObject::from_raw(env, activity.cast()) };
            let name = env.new_string("power")?;
            let pm = env
                .call_method(
                    &act,
                    jni_str!("getSystemService"),
                    jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                    &[(&name).into()],
                )?
                .l()?;
            let status = if pm.is_null() {
                None
            } else {
                Some(
                    env.call_method(
                        &pm,
                        jni_str!("getCurrentThermalStatus"),
                        jni_sig!("()I"),
                        &[],
                    )?
                    .i()?,
                )
            };
            env.delete_local_ref(pm);
            env.delete_local_ref(name);
            env.delete_local_ref(act);
            Ok(status)
        })
        .resolve::<jni::errors::LogErrorAndDefault>()
}

/// The battery as Android gives it (`RecompActivity.powerNow`), for the log's `[heat]` line
/// ([`crate::boot::android::power`]). Any thread: SDL attaches it.
pub fn power_now() -> Option<String> {
    let (get_env, get_activity) = sdl_env_activity()?;
    // SAFETY: SDL's own accessors; the first attaches a thread of ours.
    let (env, activity) = unsafe { (get_env(), get_activity()) };
    if env.is_null() || activity.is_null() {
        return None;
    }
    // SAFETY: SDL returns this thread's attached JNIEnv; the activity is a local reference.
    let mut unowned = unsafe { EnvUnowned::from_raw(env.cast()) };
    unowned
        .with_env(|env| -> jni::errors::Result<Option<String>> {
            // SAFETY: SDL's activity accessor returns a local reference, valid on this thread.
            let act = unsafe { JObject::from_raw(env, activity.cast()) };
            let text = env
                .call_method(
                    &act,
                    jni_str!("powerNow"),
                    jni_sig!("()Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            let text = env.cast_local::<jni::objects::JString>(text)?;
            let s = text.try_to_string(env)?;
            env.delete_local_ref(text);
            env.delete_local_ref(act);
            Ok(Some(s))
        })
        .resolve::<jni::errors::LogErrorAndDefault>()
}
