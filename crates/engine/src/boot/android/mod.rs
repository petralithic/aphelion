//! The Android launch (was main.cpp's `android_setup` and its helpers).
//!
//! Everything lives in the app's external files directory, which needs no storage permission and
//! is reachable over adb or USB file transfer:
//!
//! ```text
//! <files>/PS3_GAME/PARAM.SFO
//! <files>/PS3_GAME/USRDIR/EBOOT.elf      (the decrypted EBOOT.ELF)
//! <files>/PS3_GAME/USRDIR/packed/...     (and built/..., as on the disc)
//! <files>/dev_hdd0/                      (created by the game's install step)
//! <files>/env.txt                        optional KEY=VALUE overrides
//! <files>/log.txt                        written only if <files>/debug exists
//! ```

pub mod plan;

#[cfg(target_os = "android")]
pub mod log;
#[cfg(target_os = "android")]
pub mod threads;

#[cfg(target_os = "android")]
pub use imp::*;

#[cfg(target_os = "android")]
mod imp {
    use super::{log, plan, threads};
    use crate::boot::sys::elog;
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};

    unsafe extern "C" {
        fn SDL_SetHint(name: *const c_char, value: *const c_char) -> c_int;
        fn SDL_Init(flags: u32) -> c_int;
        fn SDL_GetError() -> *const c_char;
        fn SDL_AndroidGetExternalStoragePath() -> *const c_char;
        fn SDL_AndroidGetInternalStoragePath() -> *const c_char;
        fn SDL_ShowSimpleMessageBox(
            flags: u32,
            title: *const c_char,
            message: *const c_char,
            window: *mut c_void,
        ) -> c_int;
        fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }
    const SDL_INIT_AUDIO: u32 = 0x10;
    const SDL_INIT_VIDEO: u32 = 0x20;
    const SDL_INIT_GAMECONTROLLER: u32 = 0x2000;
    const SDL_INIT_EVENTS: u32 = 0x4000;
    const SDL_MESSAGEBOX_ERROR: u32 = 0x10;
    const ANDROID_LOG_ERROR: c_int = 6;

    fn fatal(text: &str) -> ! {
        let text = CString::new(text).unwrap_or_default();
        // SAFETY: NUL-terminated tag and text.
        unsafe { __android_log_write(ANDROID_LOG_ERROR, c"Aphelion".as_ptr(), text.as_ptr()) };
        std::process::exit(1);
    }

    fn message_box(title: &CStr, text: &str) {
        let text = CString::new(text).unwrap_or_default();
        // SAFETY: NUL-terminated strings; a blocking box with no parent window.
        unsafe {
            SDL_ShowSimpleMessageBox(
                SDL_MESSAGEBOX_ERROR,
                title.as_ptr(),
                text.as_ptr(),
                std::ptr::null_mut(),
            )
        };
    }

    fn sdl_path(p: *const c_char) -> Option<PathBuf> {
        // SAFETY: SDL returns null or a NUL-terminated path it keeps.
        let s =
            (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())?;
        (!s.is_empty()).then(|| PathBuf::from(s))
    }

    /// `setenv(k, v, 0)`: a default the real environment or a settings file overrides.
    fn default_env(k: &str, v: impl AsRef<std::ffi::OsStr>) {
        if std::env::var_os(k).is_none() {
            // SAFETY: the launch runs before the game's threads; the log pump reads no variables.
            unsafe { std::env::set_var(k, v) };
        }
    }

    /// The heat state for the `[perf]` line: Android's thermal status (0 none .. 6 shutdown, API
    /// 30) and headroom (1.0 = throttling starts, API 31), through libandroid when it has them.
    extern "C" fn perf_extra() -> *const c_char {
        type Acquire = unsafe extern "C" fn() -> *mut c_void;
        type Status = unsafe extern "C" fn(*mut c_void) -> c_int;
        type Headroom = unsafe extern "C" fn(*mut c_void, c_int) -> f32;
        struct Thermal {
            mgr: usize,
            status: Status,
            headroom: Option<Headroom>,
        }
        static THERMAL: OnceLock<Option<Thermal>> = OnceLock::new();
        static TEXT: Mutex<Option<CString>> = Mutex::new(None);
        let t = THERMAL.get_or_init(|| {
            // SAFETY: dlopen and dlsym by name; each found symbol has the NDK's signature.
            unsafe {
                let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
                if lib.is_null() {
                    return None;
                }
                let sym = |n: &CStr| libc::dlsym(lib, n.as_ptr());
                let acquire = sym(c"AThermal_acquireManager");
                let status = sym(c"AThermal_getCurrentThermalStatus");
                let headroom = sym(c"AThermal_getThermalHeadroom");
                if acquire.is_null() || status.is_null() {
                    return None;
                }
                let mgr = std::mem::transmute::<*mut c_void, Acquire>(acquire)();
                (!mgr.is_null()).then(|| Thermal {
                    mgr: mgr as usize,
                    status: std::mem::transmute::<*mut c_void, Status>(status),
                    headroom: (!headroom.is_null())
                        .then(|| std::mem::transmute::<*mut c_void, Headroom>(headroom)),
                })
            }
        });
        let mut text = TEXT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let s = t.as_ref().map_or_else(String::new, |t| {
            let mgr = t.mgr as *mut c_void;
            // SAFETY: the manager from AThermal_acquireManager, kept for the process.
            let (st, h) = unsafe { ((t.status)(mgr), t.headroom.map_or(-1.0, |f| f(mgr, 0))) };
            if h >= 0.0 {
                format!(" thermal_status={st} thermal_headroom={h:.2}")
            } else {
                format!(" thermal_status={st}")
            }
        });
        // The text stays until the next call, which is the next [perf] line.
        text.insert(CString::new(s).unwrap_or_default()).as_ptr()
    }

    /// The `[perf]` line's heat state, for the frame clock to register.
    pub fn perf_extra_fn() -> unsafe extern "C" fn() -> *const c_char {
        perf_extra
    }

    /// Profile-guided build, first stage (`APH_ANDROID_PGO=gen`): the counters to a file every
    /// 20 s, since Android kills the process rather than letting it exit.
    #[cfg(feature = "android-pgo-gen")]
    fn pgo_start(base: &std::path::Path) {
        unsafe extern "C" {
            fn __llvm_profile_write_file() -> c_int;
            fn __llvm_profile_set_filename(name: *const c_char);
            fn __llvm_profile_reset_counters();
        }
        static PATH: OnceLock<CString> = OnceLock::new();
        let path = PATH.get_or_init(|| {
            CString::new(format!("{}/pgo_%m.profraw", base.display())).unwrap_or_default()
        });
        // SAFETY: the path lives for the process.
        unsafe { __llvm_profile_set_filename(path.as_ptr()) };
        let _ = std::thread::Builder::new().spawn(|| {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(20));
                // SAFETY: compiler-rt's profile calls, from one thread.
                let r = unsafe { __llvm_profile_write_file() };
                unsafe { __llvm_profile_reset_counters() };
                log::direct(&format!("[pgo] counters written: {r}"));
            }
        });
    }

    /// The launch: SDL, the files folder, the logs, the settings, the cores, and the game's
    /// program path, which it returns.
    pub fn setup() -> PathBuf {
        // Timer slack: Linux lets every timed sleep or wait run late by the thread's slack, 50 us
        // for a foreground app. An idle SPU worker sleeps 20-160 us and the main thread meets the
        // SPUs many times a frame, so each hand-off from a resting worker cost the slack again.
        // Set before any game thread exists: a new thread takes its creator's value.
        // SAFETY: a prctl on this thread.
        unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, 1u64, 0, 0, 0) };
        // SDL up on this thread; the frame clock's window and the pad and audio backends then
        // only add references. Phones: no accelerometer as joystick 0 (cellPad maps the joystick
        // index to the port, so a Bluetooth controller became port 1, which the game never
        // reads), and the back gesture trapped (an edge swipe on the touch controls closed the
        // game). DualSense and DualShock 4 through SDL's HID driver, so rumble, the light bar,
        // the player LEDs, motion and the adaptive triggers work over USB and Bluetooth alike.
        let hints = [
            (c"SDL_IOS_ORIENTATIONS", c"LandscapeLeft LandscapeRight"),
            (c"SDL_ACCELEROMETER_AS_JOYSTICK", c"0"),
            (c"SDL_ANDROID_TRAP_BACK_BUTTON", c"1"),
            (c"SDL_JOYSTICK_HIDAPI_PS5_RUMBLE", c"1"),
            (c"SDL_JOYSTICK_HIDAPI_PS4_RUMBLE", c"1"),
            (c"SDL_JOYSTICK_HIDAPI_PS5_PLAYER_LED", c"1"),
        ];
        // SAFETY: SDL's hint and init calls with NUL-terminated strings, on SDL_main's thread.
        unsafe {
            for (k, v) in hints {
                SDL_SetHint(k.as_ptr(), v.as_ptr());
            }
            if SDL_Init(SDL_INIT_VIDEO | SDL_INIT_AUDIO | SDL_INIT_GAMECONTROLLER | SDL_INIT_EVENTS)
                != 0
            {
                fatal(&format!(
                    "SDL initialization failed: {}",
                    CStr::from_ptr(SDL_GetError()).to_string_lossy()
                ));
            }
        }
        // SAFETY: SDL's storage path queries.
        let base = unsafe {
            sdl_path(SDL_AndroidGetExternalStoragePath())
                .or_else(|| sdl_path(SDL_AndroidGetInternalStoragePath()))
        };
        let Some(base) = base else {
            fatal("App storage is unavailable")
        };
        // Relative paths resolve in the files folder, as beside the exe on Windows. An app starts
        // in "/", read-only: cellGame's free-space query then read 0 KB free and a fresh install
        // stopped on "Insufficient hard disk space".
        if std::env::set_current_dir(&base).is_err() {
            fatal(&format!("Cannot enter app storage: {}", base.display()));
        }

        // Logging: a file only on request (the runtime is chatty, and a log on flash costs frame
        // time); otherwise logcat. The run log always.
        log::open_run_log(&base);
        let log_txt = base.join("debug").exists().then(|| base.join("log.txt"));
        log::redirect(log_txt.as_deref());

        // Defaults for this title; env.txt or the real environment win.
        let hdd0 = base.join("dev_hdd0");
        let _ = std::fs::create_dir(&hdd0);
        default_env("PS3_HDD0_ROOT", &hdd0);
        // The in-game Settings menu saves into the launcher's file, so a change made in either
        // place is there in the other.
        let _ = std::fs::create_dir(base.join("settings"));
        default_env("APH_SETTINGS_FILE", base.join("settings/settings.txt"));
        default_env("APH_HLE_SPURS", "1");
        default_env("PS3RECOMP_VK_GUEST_PROGRAMS", "1");
        default_env("PS3RECOMP_VK_WINDOW", "1");
        default_env("PS3RECOMP_VK_FULLSCREEN", "1");
        default_env("PS3_TITLE", "Ratchet & Clank: A Crack in Time");
        // Translated shaders and driver pipelines kept across runs (the first sight of new
        // scenery otherwise stalls the render thread for seconds), and what each pipeline's
        // shader text came from, so the launcher's Prepare shaders can regenerate it.
        default_env("RSX_SHADER_CACHE", base.join("shadercache.bin"));
        default_env("RSX_PIPELINE_CACHE", base.join("pipelinecache.bin"));
        default_env("RSX_PIPELINE_LIST", base.join("pipelinelist.bin"));
        default_env("RSX_PROGRAM_LIST", base.join("programlist.bin"));

        // KEY=VALUE files, later ones winning: env.txt (old builds), the launcher's
        // settings/settings.txt (the player's settings, the Windows settings.txt's names) and
        // launch.env (what the launcher sets up for this run: mods, a game folder used in place).
        for name in ["env.txt", "settings/settings.txt", "launch.env"] {
            let Ok(text) = std::fs::read(base.join(name)) else {
                continue;
            };
            for line in String::from_utf8_lossy(&text).lines() {
                let Some((k, v)) = plan::setting(line) else {
                    continue;
                };
                if k.is_empty() || k.contains('\0') || v.contains('\0') {
                    continue;
                }
                // SAFETY: as in default_env.
                unsafe { std::env::set_var(k, v) };
                let mut shown = v.len().min(200);
                while !v.is_char_boundary(shown) {
                    shown -= 1;
                }
                elog!("[settings] {name}: {k}={}", &v[..shown]);
            }
        }

        threads::cpu_policy();
        threads::sched_setup();
        #[cfg(feature = "android-pgo-gen")]
        pgo_start(&base);
        // The built-in sampling profiler, when the launcher turned it on (APH_PROFILE=1).
        if let Ok(b) = CString::new(base.to_string_lossy().as_bytes()) {
            // SAFETY: a NUL-terminated path.
            unsafe { crate::profiler::acit_profiler_start(b.as_ptr()) };
        }

        // The game: GAME=<folder holding PS3_GAME> (used in place), else imported into
        // <files>/PS3_GAME; APH_EBOOT, a separately imported program.
        let root = std::env::var_os("GAME")
            .filter(|g| !g.is_empty())
            .map_or_else(|| base.clone(), PathBuf::from);
        let eboot = if let Some(p) = std::env::var_os("APH_EBOOT").filter(|p| !p.is_empty()) {
            // SAFETY: as in default_env.
            unsafe { std::env::set_var("PS3_VFS_ROOT", &root) };
            PathBuf::from(p)
        } else {
            let lower = root.join("PS3_GAME/USRDIR/EBOOT.elf");
            if lower.exists() {
                lower
            } else {
                root.join("PS3_GAME/USRDIR/EBOOT.ELF")
            }
        };
        println!(
            "[android] files dir: {}\n[android] EBOOT: {}",
            base.display(),
            eboot.display()
        );
        if std::fs::File::open(&eboot).is_err() {
            message_box(
                c"Ratchet & Clank recomp",
                &format!(
                    "Game data not found.\n\nCopy your decrypted dump so that this file exists:\n{}\n\n\
                     (PS3_GAME/PARAM.SFO and PS3_GAME/USRDIR/packed, built must be there too.)",
                    eboot.display()
                ),
            );
        }
        eboot
    }

    /// [`setup`] as a C string for the loader; a path with a NUL in it ends the game with a
    /// message.
    pub fn program() -> CString {
        CString::new(setup().into_os_string().into_encoded_bytes()).unwrap_or_else(|_| {
            message_box(
                c"Aphelion game path",
                "The selected game program path is not valid.",
            );
            std::process::exit(1)
        })
    }
}
