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
            let _wifi = hear();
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

/// The saves a sync replaced ([`host::replaced`]).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_replaced<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    backups: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let b = backups.to_string();
            text(env, &host::replaced(Path::new(&b)))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// The saves there are ([`host::saves`]).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_saves<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    savedata: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let s = savedata.to_string();
            let ids = aphelion_games::ACIT.save_ids;
            text(env, &host::saves(Path::new(&s), ids))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Deletes some of them ([`host::delete`]).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_delete<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    savedata: JString<'c>,
    backups: JString<'c>,
    chosen: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let (s, b, c) = (
                savedata.to_string(),
                backups.to_string(),
                chosen.to_string(),
            );
            text(env, &host::delete(Path::new(&s), Path::new(&b), &c))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// The player imported these slots ([`host::came_back`]).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_cameBack<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    savedata: JString<'c>,
    names: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let (s, n) = (savedata.to_string(), names.to_string());
            text(env, &host::came_back(Path::new(&s), &n))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Puts one of them back ([`host::restore`]).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_restore<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    savedata: JString<'c>,
    backups: JString<'c>,
    from: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let (s, b, f) = (savedata.to_string(), backups.to_string(), from.to_string());
            text(
                env,
                &host::restore(Path::new(&s), Path::new(&b), Path::new(&f)),
            )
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
            // Long enough to meet the devices that are on; one that comes later hears this one.
            std::thread::spawn(|| {
                let _wifi = hear();
                std::thread::sleep(std::time::Duration::from_secs(60));
            });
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

/// The device a [`host::fetch`] asked about is the player's, or not. The error, or nothing.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_answerDevice<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    settings: JString<'c>,
    id: JString<'c>,
    yes: jboolean,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let (cfg, id) = (settings.to_string(), id.to_string());
            text(env, &host::answer_device(&cfg, &id, yes))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// The paired devices, a line each: id, a tab, the name.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_devices<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    settings: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let list: Vec<String> = host::devices(&settings.to_string())
                .into_iter()
                .map(|(id, name)| format!("{id}\t{name}"))
                .collect();
            text(env, &list.join("\n"))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Unpairs a device for good. The error, or nothing.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_removeDevice<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    settings: JString<'c>,
    id: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let (cfg, id) = (settings.to_string(), id.to_string());
            text(env, &host::remove_device(&cfg, &id))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Whether devices on one network pair by themselves.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_auto<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    settings: JString<'c>,
) -> jboolean {
    unowned
        .with_env(|_| -> Jni<jboolean> { Ok(host::auto(&settings.to_string())) })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Turns that on or off. The error, or nothing.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_setAuto<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    settings: JString<'c>,
    on: jboolean,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let cfg = settings.to_string();
            text(env, &host::set_auto(&cfg, on))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// The file the cloud copy is kept in, or nothing.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_cloud<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    settings: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> { text(env, &host::cloud(&settings.to_string())) })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Keeps a cloud copy in `file`, or none when it is empty. The error, or nothing.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_SaveSync_setCloud<'c>(
    mut unowned: EnvUnowned<'c>,
    _class: JClass<'c>,
    settings: JString<'c>,
    file: JString<'c>,
) -> JString<'c> {
    unowned
        .with_env(|env| -> Jni<JString<'c>> {
            let (cfg, file) = (settings.to_string(), file.to_string());
            text(env, &host::set_cloud(&cfg, &file))
        })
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
pub const extern "C" fn aph_savesync_menu_api() -> *const std::ffi::c_void {
    std::ptr::from_ref(host::menu::c_api()).cast()
}

/// `const rsx_nearby_api* aph_savesync_nearby_api(void)`: pairing on the same network
/// ([`host::menu::nearby_api`]) for the same page. While it looks for devices it holds a Wi-Fi
/// multicast lock: Android drops the network's announcements without one.
#[unsafe(no_mangle)]
pub const extern "C" fn aph_savesync_nearby_api() -> *const std::ffi::c_void {
    #[cfg(target_os = "android")]
    let api = multicast::api();
    #[cfg(not(target_os = "android"))]
    let api = host::menu::nearby_api();
    std::ptr::from_ref(api).cast()
}

/// `const rsx_devices_api* aph_savesync_devices_api(void)`: the paired devices
/// ([`host::menu::devices_api`]) for the same page.
#[unsafe(no_mangle)]
pub const extern "C" fn aph_savesync_devices_api() -> *const std::ffi::c_void {
    std::ptr::from_ref(host::menu::devices_api()).cast()
}

/// Hears the network's announcements until it is dropped.
#[cfg(target_os = "android")]
fn hear() -> multicast::Held {
    multicast::Held::new()
}

#[cfg(not(target_os = "android"))]
const fn hear() {}

#[cfg(target_os = "android")]
mod multicast {
    use std::ffi::{c_char, c_int};
    use std::sync::Mutex;

    use aphelion_savesync::host::menu::{CNearby, nearby_api};
    use jni::objects::{JObject, JValue};
    use jni::refs::Global;
    use jni::{Env, JavaVM, jni_sig, jni_str};

    /// The `WifiManager.MulticastLock` held while something here looks for devices, and how many do.
    static LOCK: Mutex<(usize, Option<Global<JObject<'static>>>)> = Mutex::new((0, None));

    /// One of those looking.
    pub struct Held;

    impl Held {
        pub fn new() -> Self {
            hold(true);
            Self
        }
    }

    impl Drop for Held {
        fn drop(&mut self) {
            hold(false);
        }
    }

    /// The page's, from its start to its stop.
    static PAGE: Mutex<Option<Held>> = Mutex::new(None);

    fn page(on: bool) {
        let held = on.then(Held::new);
        // The old one is dropped after the new one is up.
        let _old = std::mem::replace(
            &mut *PAGE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            held,
        );
    }

    fn acquire(env: &mut Env) -> jni::errors::Result<Option<Global<JObject<'static>>>> {
        let Some(context) = super::CONTEXT.get() else {
            return Ok(None);
        };
        let service = env.new_string("wifi")?;
        let wifi = env
            .call_method(
                context,
                jni_str!("getSystemService"),
                jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                &[JValue::Object(&service)],
            )?
            .l()?;
        if wifi.is_null() {
            return Ok(None);
        }
        let tag = env.new_string("aphelion-pair")?;
        let lock = env
            .call_method(
                &wifi,
                jni_str!("createMulticastLock"),
                jni_sig!("(Ljava/lang/String;)Landroid/net/wifi/WifiManager$MulticastLock;"),
                &[JValue::Object(&tag)],
            )?
            .l()?;
        env.call_method(&lock, jni_str!("acquire"), jni_sig!("()V"), &[])?;
        Ok(Some(env.new_global_ref(lock)?))
    }

    /// Without the lock (no Wi-Fi, or refused) the other device can still pick this one.
    #[allow(clippy::significant_drop_tightening)] // the lock is held to the end
    fn hold(on: bool) {
        let Ok(vm) = JavaVM::singleton() else { return };
        // Held to the end: a start and a stop at once must not cross.
        let mut lock = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (looking, held) = &mut *lock;
        *looking = if on {
            *looking + 1
        } else {
            looking.saturating_sub(1)
        };
        let on = *looking > 0;
        let r = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
            if on && held.is_none() {
                *held = acquire(env)?;
            } else if !on && let Some(lock) = held.take() {
                env.call_method(&lock, jni_str!("release"), jni_sig!("()V"), &[])?;
            }
            Ok(())
        });
        if let Err(e) = r {
            eprintln!("[savesync] multicast lock: {e}");
        }
    }

    unsafe extern "C" fn start(out: *mut c_char, n: c_int) -> c_int {
        page(true);
        // SAFETY: the caller's buffer, passed on as it came.
        let ok = unsafe { (nearby_api().start)(out, n) };
        if ok == 0 {
            page(false);
        }
        ok
    }

    unsafe extern "C" fn stop() {
        // SAFETY: it takes nothing.
        unsafe { (nearby_api().stop)() };
        page(false);
    }

    pub const fn api() -> &'static CNearby {
        static API: CNearby = CNearby {
            start,
            look: nearby_api().look,
            pick: nearby_api().pick,
            answer: nearby_api().answer,
            stop,
        };
        &API
    }
}
