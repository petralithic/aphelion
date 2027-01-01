//! Save sync in the game process, and the in-game menu's Saves page (Perihelion
//! `saves_page.rs`): status, Sync now, and pairing, on one network or by a one-time code, without leaving the game.
//!
//! The game calls [`aph_savesync_register`] once at start (the frame clock). The process that runs the
//! game owns sync while it runs, so the menu and the autosave pushes share one store:
//!
//! - Desktop: the launcher passes the profile's sync settings (`APH_SAVESYNC_*`, with the
//!   savedata folder in `APH_SAVESYNC_SAVEDATA`); this module starts the watcher (each save the
//!   game finishes is pushed once quiet, docs/save-sync.md) and registers the page's table.
//! - Android: the launcher's `SaveSync` runs the watcher in this `:game` process through
//!   `libaphelion_files.so`; this module finds that library's table and registers it, so both
//!   use the library's one store.
//! - Web: no save sync (iroh needs sockets a browser doesn't give); the Saves page shows none.

#![cfg_attr(target_family = "wasm", allow(dead_code))]

use std::ffi::c_void;

/// `rsx_sync_api` as Perihelion takes it.
type Api = perihelion_runtime::saves_page::ffi::CApi;

/// Registers `api` (an `rsx_sync_api` with every function set) with the Saves page.
fn register(api: *const c_void) {
    // SAFETY: `api` is aphelion-savesync's `host::menu::CApi`, laid out as `rsx_sync_api`
    // (non-null function pointers, the same order), static for the life of the process.
    unsafe { perihelion_runtime::saves_page::ffi::rsx_host_ui_set_sync(api.cast::<Api>()) };
}

/// Registers `api` (an `rsx_nearby_api` with every function set): pairing on the same network.
fn register_nearby(api: *const c_void) {
    type Nearby = perihelion_runtime::saves_page::ffi::CNearby;
    // SAFETY: `api` is aphelion-savesync's `host::menu::CNearby`, laid out as `rsx_nearby_api`
    // (non-null function pointers, the same order), static for the life of the process.
    unsafe { perihelion_runtime::saves_page::ffi::rsx_host_ui_set_nearby(api.cast::<Nearby>()) };
}

/// Registers `api` (an `rsx_devices_api` with every function set): the paired devices, and pairing
/// by itself.
fn register_devices(api: *const c_void) {
    type Devices = perihelion_runtime::saves_page::ffi::CDevices;
    // SAFETY: `api` is aphelion-savesync's `host::menu::CDevices`, laid out as `rsx_devices_api`
    // (non-null function pointers, the same order), static for the life of the process.
    unsafe { perihelion_runtime::saves_page::ffi::rsx_host_ui_set_devices(api.cast::<Devices>()) };
}

#[cfg(not(any(target_os = "android", target_family = "wasm")))]
mod desktop {
    use aphelion_savesync::host;
    use std::path::PathBuf;
    use std::time::Duration;

    /// The settings the launcher passes, as `KEY=value` lines.
    const KEYS: [&str; 6] = [
        "APH_SAVESYNC_AUTO",
        "APH_SAVESYNC_HOME",
        "APH_SAVESYNC_DEVICE",
        "APH_SAVESYNC_RELAYS",
        "APH_SAVESYNC_DIR",
        "APH_SAVESYNC_BACKUPS",
    ];

    pub fn start() {
        let Some(savedata) = std::env::var_os("APH_SAVESYNC_SAVEDATA").map(PathBuf::from) else {
            return; // a launcher that doesn't sync (or a test run)
        };
        let settings: String = KEYS
            .iter()
            .filter_map(|k| std::env::var(k).ok().map(|v| format!("{k}={v}\n")))
            .collect();
        let on = host::watch_start(&savedata, &settings);
        eprintln!(
            "[savesync] {}; the Saves page in the menu (F1) syncs and pairs",
            if on { "sync is on" } else { "not paired yet" }
        );
        let polling = std::thread::Builder::new()
            .name("savesync".to_owned())
            .spawn(|| {
                loop {
                    std::thread::sleep(Duration::from_secs(2));
                    for line in host::watch_poll().lines() {
                        eprintln!("[savesync] {line}");
                    }
                }
            });
        if let Err(e) = polling {
            eprintln!("[savesync] no watcher thread: {e}");
        }
        super::register(std::ptr::from_ref(host::menu::c_api()).cast());
        super::register_nearby(std::ptr::from_ref(host::menu::nearby_api()).cast());
        super::register_devices(std::ptr::from_ref(host::menu::devices_api()).cast());
    }
}

#[cfg(target_os = "android")]
mod android {
    use std::ffi::{CStr, c_char, c_int, c_void};

    unsafe extern "C" {
        fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    /// `RTLD_NOW` on bionic.
    const RTLD_NOW: c_int = 2;

    pub fn start() {
        // SAFETY: the app's own library by name; the launcher's SaveSync has loaded it in this
        // process already, so this returns that copy (and its running watcher).
        let lib = unsafe { dlopen(c"libaphelion_files.so".as_ptr(), RTLD_NOW) };
        if lib.is_null() {
            eprintln!("[savesync] no libaphelion_files.so: the Saves page has no sync");
            return;
        }
        let table = |name: &CStr| -> Option<*const c_void> {
            // SAFETY: a lookup by name in that library.
            let f = unsafe { dlsym(lib, name.as_ptr()) };
            if f.is_null() {
                return None;
            }
            // SAFETY: `const T* name(void)` for the names below (game-files savesync_jni.rs).
            let get =
                unsafe { std::mem::transmute::<*mut c_void, extern "C" fn() -> *const c_void>(f) };
            Some(get()).filter(|api| !api.is_null())
        };
        if let Some(api) = table(c"aph_savesync_menu_api") {
            super::register(api);
        }
        // Absent from an older launcher's library: codes only.
        if let Some(api) = table(c"aph_savesync_nearby_api") {
            super::register_nearby(api);
        }
        if let Some(api) = table(c"aph_savesync_devices_api") {
            super::register_devices(api);
        }
    }
}

/// `void aph_savesync_register(void)`: save sync for this game and the menu's Saves page.
#[unsafe(no_mangle)]
pub extern "C" fn aph_savesync_register() {
    let started = std::panic::catch_unwind(|| {
        #[cfg(not(any(target_os = "android", target_family = "wasm")))]
        desktop::start();
        #[cfg(target_os = "android")]
        android::start();
    });
    if started.is_err() {
        eprintln!("[savesync] could not start; saves stay on this device this run");
    }
}

#[cfg(all(test, not(any(target_os = "android", target_family = "wasm"))))]
mod tests {
    //! Two scratch profiles pair from the menu over iroh on this machine (relays off): one
    //! shows a code on its Saves page, the other enters it on its own, and each then trusts the
    //! other. The first profile is this process's game (the table the menu registers); the
    //! second stands in for the other device's page.

    use aphelion_savesync::host;
    use perihelion_runtime::msg_dialog::{Event, Font, Op};
    use perihelion_runtime::saves_page::{Page, SyncHost, USED, Wait};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// The other device: its own sync home, through the same host functions.
    struct Other(String);

    impl SyncHost for Other {
        fn status(&self) -> String {
            String::new()
        }
        fn sync_now(&self) -> String {
            String::new()
        }
        fn pair_start(&self) -> Result<String, String> {
            Err("not used".to_owned())
        }
        fn pair_wait(&self, _: Duration) -> Wait {
            Wait::Failed("not used".to_owned())
        }
        fn pair_cancel(&self) {}
        fn pair_with(&self, code: &str) -> Result<(), String> {
            match host::pair_with(&self.0, code) {
                r if r == "paired" => Ok(()),
                e => Err(e),
            }
        }
    }

    fn scratch() -> PathBuf {
        let base = std::env::temp_dir().join("aphelion-sysmenu");
        let d = base.join(format!("menu-pair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn key(k: i32) -> Event {
        Event {
            kind: 0x300,
            key: k,
            ..Event::default()
        }
    }
    const DOWN: i32 = (1 << 30) | 0x51;
    const UP: i32 = (1 << 30) | 0x52;
    const ENTER: i32 = 13;

    fn texts(p: &Page) -> Vec<String> {
        let adv = [8.0f32; 95];
        let f = Font {
            adv: &adv,
            px: 16.0,
            line_h: 20.0,
        };
        p.layout(&f, 0.0, 4000.0, 0.0, 2000.0)
            .into_iter()
            .filter_map(|o| match o {
                Op::Text { text, .. } => Some(text),
                Op::Rect { .. } => None,
            })
            .collect()
    }

    fn wait_for(p: &Page, what: &str) -> Vec<String> {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let t = texts(p);
            if t.iter().any(|l| l.contains(what)) || Instant::now() > end {
                return t;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn settings(home: &Path, device: &str) -> String {
        format!(
            "APH_SAVESYNC_HOME={}\nAPH_SAVESYNC_DEVICE={device}\nAPH_SAVESYNC_RELAYS=off\nAPH_SAVESYNC_ALONE=1\n",
            home.display()
        )
    }

    #[test]
    fn two_profiles_pair_from_the_saves_page() {
        let root = scratch();
        let (mac, phone) = (root.join("mac"), root.join("phone"));
        let savedata = mac.join("savedata");
        std::fs::create_dir_all(&savedata).unwrap();
        let mac_settings = settings(&mac.join("sync"), "mac");
        assert!(
            !host::watch_start(&savedata, &mac_settings),
            "not paired yet"
        );

        // This game's page: the table the menu registers, as the C side calls it.
        let shows = Page::new();
        let api: *const perihelion_runtime::saves_page::ffi::CApi =
            std::ptr::from_ref(host::menu::c_api()).cast();
        // SAFETY: the same table and layout aph_savesync_register registers.
        let api = unsafe { *api };
        shows.set_host(Some(perihelion_runtime::saves_page::ffi::host_from(api)));
        assert!(
            wait_for(&shows, "Not paired")
                .iter()
                .any(|l| l.contains("Not paired"))
        );
        assert_eq!(shows.event(&key(DOWN)), USED); // Pair a device: show a code
        assert_eq!(shows.event(&key(ENTER)), USED);
        let code = loop {
            if let Some(c) = shows.take_copy() {
                break c;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(code.starts_with("meld1"), "{code}");
        assert!(
            texts(&shows)
                .iter()
                .any(|l| l.contains("Waiting for the other device"))
        );

        // The other device's page: Enter a code, paste it (wrapped, as a copy from a page
        // might be), Pair.
        let enters = Page::new();
        enters.set_host(Some(Arc::new(Other(settings(
            &phone.join("sync"),
            "phone",
        )))));
        enters.event(&key(UP));
        enters.event(&key(ENTER));
        assert!(enters.typing());
        let (a, b) = code.split_at(code.len() / 2);
        enters.text(&format!("{a}\n{b}"));
        enters.event(&key(DOWN)); // Pair
        enters.event(&key(ENTER));
        let other = wait_for(&enters, "Paired.");
        assert!(other.iter().any(|l| l.starts_with("Paired.")), "{other:?}");
        let mine = wait_for(&shows, "Paired.");
        assert!(mine.iter().any(|l| l.starts_with("Paired.")), "{mine:?}");

        assert!(host::paired(&mac_settings));
        assert!(host::paired(&settings(&phone.join("sync"), "phone")));
        // Paired, so the game's watcher now has a store and the page says sync is on.
        assert!(
            wait_for(&shows, "Sync is on")
                .iter()
                .any(|l| l.contains("Sync is on"))
        );
        host::watch_stop();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The menu's table for this network, as the page calls it: it reports nothing before it is
    /// started, takes a pick of a device that isn't there, and stops.
    #[test]
    fn the_nearby_table_fits_the_page() {
        use perihelion_runtime::saves_page::ffi::CNearby;
        let api: *const CNearby = std::ptr::from_ref(host::menu::nearby_api()).cast();
        assert_eq!(
            size_of::<CNearby>(),
            size_of::<host::menu::CNearby>(),
            "one layout"
        );
        // SAFETY: the same table and layout aph_savesync_register registers.
        let api = unsafe { *api };
        let mut buf = [1 as std::ffi::c_char; 64];
        // SAFETY: a writable buffer of the size given, and a NUL-terminated id.
        unsafe {
            assert_eq!(api.look.unwrap()(buf.as_mut_ptr(), 64), 1);
            api.pick.unwrap()(c"00".as_ptr());
            api.answer.unwrap()(1, c"acorn river tiger".as_ptr());
            api.stop.unwrap()();
        }
        assert_eq!(buf[0], 0, "nothing to show");
    }
}
