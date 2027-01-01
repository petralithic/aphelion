//! The game's boot (was games/acit/game/main.cpp's `main`): the platform launch, the guest
//! address space, the program loaded and registered with the runtime, the frame clock started,
//! and the guest's entry run on the calling thread. [`super::entry`] has the process entry
//! symbols that call [`run`].
//!
//! Changes from main.cpp, each with a test below where it is not platform glue:
//! - The Android `LANG` from the device's locale is no longer cut to 31 bytes (a long language
//!   or country tag lost its `.UTF-8`): [`lang_tag`].
//! - The PARAM.SFO path is no longer cut to 1099 bytes on a deep game folder: [`param_sfo`].
//! - No arguments at all (argc 0) prints the usage instead of reading a null `argv[0]`.
//! - `APH_PREPARE` is read once, the same way on Windows and Android: [`prepare_only`].
//! - The Windows CPU check runs once, at the process entry; main.cpp ran it again in `main`.
//! - The Vulkan-only paths are no longer behind a compile switch: every build links Vulkan
//!   (the frame clock already called it unconditionally).

use super::sys::elog;
use std::ffi::{CStr, CString, c_char, c_int};
use std::path::{Path, PathBuf};

/// The main thread's guest stack top, below the 0x10000000 segment.
const STACK_TOP: u32 = 0x0FF0_0000;

/// The guest-callback hook's type: cellSysutil events and the GCM vblank/flip handlers call
/// back into lifted code through it.
type GuestCaller = unsafe extern "C" fn(u32, u64, u64, u64, u64, u64, u64, u64, u64);

unsafe extern "C" {
    // The runtime's boot (Perihelion crates/runtime/src/ppu, the generated lift).
    fn ppu_load_elf(path: *const c_char) -> u32;
    fn ppu_recomp_register();
    fn ppu_hle_init();
    fn ppu_sysprx_register();
    fn ppu_fs_register();
    fn lv2_init_syscalls();
    fn ppu_run(entry_opd: u32, stack_top: u32) -> c_int;
    fn ppu_guest_call(
        opd: u32,
        a0: u64,
        a1: u64,
        a2: u64,
        a3: u64,
        a4: u64,
        a5: u64,
        a6: u64,
        a7: u64,
    ) -> u64;
    /// cellGame.c: the title id and the rest from PARAM.SFO.
    fn cellGame_init_from_paramsfo(sfo_path: *const c_char);
    /// game/spu (generated): SPU job ELFs the WWS job manager stages at LS 0x4000.
    fn acit_register_elf_overlays();
    fn acit_register_extra_overlays();

    static mut g_ps3_guest_caller: Option<GuestCaller>;
    /// sysPrxForUser.c: the status the guest handed to sys_process_exit.
    static g_sys_process_exit_called: c_int;
    static g_sys_process_exit_code: i32;
    /// cellGcmSys.c: the runtime's GCM window.
    static mut ppu_hle_inject_base: u32;
    /// Perihelion ppu/memory.rs: the inline memory window ends below the GCM page.
    static mut ppu_inl_clip_hole: c_int;
    /// sys_memory.c: where sys_mmapper regions start.
    static mut sys_mapper_base: u32;

    /// The Vulkan backend's shader prepare (Windows and Android).
    #[cfg(any(windows, target_os = "android"))]
    fn rsx_vulkan_prepare_shaders() -> c_int;
}

#[cfg(windows)]
unsafe extern "C" {
    /// sys_timer.c: core classes and chiplets, the wait style, and on a hybrid CPU the game kept
    /// on its fast cores. Before any game thread.
    fn aph_cpu_setup(allow_placement: c_int);
}

#[cfg(target_os = "android")]
unsafe extern "C" {
    /// rsx_writewatch.c: fixes the write-watch mode.
    fn rsx_ww_on() -> c_int;
    fn SDL_GetPreferredLocales() -> *mut SdlLocale;
    fn SDL_free(p: *mut std::ffi::c_void);
    fn SDL_Delay(ms: u32);
}

#[cfg(target_os = "android")]
#[repr(C)]
struct SdlLocale {
    language: *const c_char,
    country: *const c_char,
}

/// `ppu_guest_call` with its result dropped, as the hook's type wants.
#[allow(
    clippy::too_many_arguments,
    reason = "the guest call's eight registers"
)]
unsafe extern "C" fn guest_caller(
    opd: u32,
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
    a7: u64,
) {
    // SAFETY: the runtime calls this with a guest function descriptor and its arguments.
    unsafe { ppu_guest_call(opd, a0, a1, a2, a3, a4, a5, a6, a7) };
}

/// What the guest's exit status says once `ppu_run` has returned `rc`: the status the guest
/// published through sys_process_exit, if it did, else `fallback`.
fn exit_status(fallback: c_int) -> c_int {
    // SAFETY: plain reads of the runtime's exit record; the guest has stopped running.
    unsafe {
        if g_sys_process_exit_called != 0 {
            g_sys_process_exit_code
        } else {
            fallback
        }
    }
}

/// Writes to C's stdout descriptor, where the runtime's own lines go (on Windows the CRT's fd 1,
/// which the launch points at log.txt).
fn out(text: &str) {
    #[cfg(windows)]
    {
        unsafe extern "C" {
            fn _write(fd: c_int, buf: *const std::ffi::c_void, count: std::ffi::c_uint) -> c_int;
        }
        // SAFETY: a plain write of a live buffer, far below u32::MAX.
        unsafe { _write(1, text.as_ptr().cast(), text.len() as std::ffi::c_uint) };
    }
    #[cfg(not(windows))]
    {
        use std::io::Write;
        let mut o = std::io::stdout().lock();
        let _ = o.write_all(text.as_bytes());
        let _ = o.flush();
    }
}

/// The launcher's "Prepare shaders" (`APH_PREPARE=1`): build the pipeline cache, no game.
fn prepare_only(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.starts_with('1'))
}

/// `LANG` from the device's first preferred locale: `pt_BR.UTF-8`, `fr.UTF-8`.
pub fn lang_tag(language: &str, country: Option<&str>) -> String {
    match country {
        Some(c) => format!("{language}_{c}.UTF-8"),
        None => format!("{language}.UTF-8"),
    }
}

/// The PARAM.SFO the game's title id comes from: the update's (`PS3_UPDATE_PARAM_SFO`), else the
/// disc's under the VFS root.
pub fn param_sfo(update: Option<&str>, root: &Path) -> PathBuf {
    match update.filter(|u| !u.is_empty()) {
        Some(u) => PathBuf::from(u),
        None => root.join("PS3_GAME/PARAM.SFO"),
    }
}

/// The Windows `[acit]` processor line from the CPUID brand string's 48 bytes.
pub fn cpu_line(brand: &[u8; 48], cpus: u32) -> String {
    let end = brand.iter().position(|&b| b == 0).unwrap_or(48);
    let b = String::from_utf8_lossy(&brand[..end]);
    let b = b.trim_matches(' ');
    let build = if cfg!(feature = "cpu-compat") {
        "older-CPU build (ACIT_compat.exe, no AVX2)"
    } else {
        "standard build (ACIT.exe, AVX2)"
    };
    let b = if b.is_empty() { "unknown" } else { b };
    format!("[acit] {build}; CPU: {b}, {cpus} logical processors\n")
}

/// The Windows `[acit]` version line.
pub fn windows_line(major: u32, minor: u32, build: u32) -> String {
    let eleven = if major == 10 && build >= 22000 {
        " (Windows 11)"
    } else {
        ""
    };
    format!("[acit] Windows {major}.{minor} build {build}{eleven}\n")
}

/// Android: the game's language. cellSysutil reads `LC_ALL`, `LC_MESSAGES`, then `LANG`, and an
/// Android app gets none of them, so the game stayed English whatever the phone's language.
#[cfg(target_os = "android")]
fn android_lang() {
    use std::env::var_os;
    if var_os("LC_ALL").is_some() || var_os("LC_MESSAGES").is_some() || var_os("LANG").is_some() {
        return;
    }
    // SAFETY: SDL's list ends with a null language; read the first entry, then free the list.
    unsafe {
        let list = SDL_GetPreferredLocales();
        if list.is_null() {
            return;
        }
        let l = &*list;
        if !l.language.is_null() {
            let language = CStr::from_ptr(l.language).to_string_lossy();
            let country =
                (!l.country.is_null()).then(|| CStr::from_ptr(l.country).to_string_lossy());
            let lang = lang_tag(&language, country.as_deref());
            super::sys::put_env("LANG", &lang);
            elog!("[locale] LANG={lang} from the device");
        }
        SDL_free(list.cast());
    }
}

/// Defaults that apply unless the environment or settings.txt already set them.
#[cfg(any(target_vendor = "apple", target_os = "linux"))]
fn default_env(k: &str, v: &str) {
    if std::env::var_os(k).is_none() {
        super::sys::put_env(k, v);
    }
}

/// The shader prepare (Windows and Android): Vulkan only, no game. Every pipeline the list
/// holds is built into the cache on all cores, then the process leaves.
#[cfg(any(windows, target_os = "android"))]
fn prepare_shaders() -> ! {
    let title = std::env::var("PS3_TITLE")
        .ok()
        .and_then(|t| CString::new(t).ok())
        .unwrap_or_else(|| c"Aphelion".into());
    super::game::view_start();
    // SAFETY: the renderer's init with a live title; then its prepare.
    if unsafe { super::sys::rsx_vulkan_backend_init(1280, 720, title.as_ptr()) } != 0 {
        elog!("[prepare] Vulkan init failed");
        #[cfg(target_os = "android")]
        super::android::log::drain();
        super::sys::exit_now(2);
    }
    // SAFETY: the backend is up.
    let r = unsafe { rsx_vulkan_prepare_shaders() };
    elog!("[prepare] finished ({r})");
    #[cfg(target_os = "android")]
    {
        super::sys::flush_all();
        // SAFETY: a plain sleep: the bar shows "done" before the activity closes.
        unsafe { SDL_Delay(2500) };
        super::sys::exit_now(0);
    }
    #[cfg(windows)]
    super::sys::exit_now(if r == 0 { 0 } else { 1 });
}

/// Battery saver's preset over the player's own settings, once every platform has read them: here
/// and not in the launchers, so that it holds after Restart Game too.
fn battery_saver() {
    let get = |k| std::env::var(k).ok();
    if aphelion_settings::battery_saver_on(get("APH_BATTERY_SAVER").as_deref()) {
        let cap = get("APH_FPS_CAP").unwrap_or_default();
        let sets = std::iter::once(("APH_FPS_CAP", aphelion_settings::saver_cap(&cap)))
            .chain(aphelion_settings::BATTERY_SAVER.iter().copied());
        let mut changed = Vec::new();
        for (k, v) in sets {
            // Never more to draw than the player has now: Minimum and Low are under the PS3's size.
            let size = |v: &str| v.trim().parse::<f32>().ok();
            if k == "APH_RES_SCALE"
                && get(k)
                    .and_then(|have| size(&have))
                    .is_some_and(|have| Some(have) < size(v))
            {
                continue;
            }
            changed.push((k, get(k), v.to_owned()));
            super::sys::put_env(k, v);
        }
        elog!("{}", crate::logs::about::preset(&changed));
        elog!(
            "[settings] Battery saver sets: {:?}",
            aphelion_settings::BATTERY_SAVER
        );
    }
}

/// The game, from the process entry: `args` are the program's arguments (the first its name).
/// Returns the process's exit status; never returns on Apple when windowed.
pub fn run(args: &[&CStr]) -> c_int {
    super::restart::remember(); // before anything below changes the environment
    super::game::first(); // before any guest thread runs
    #[cfg(not(target_os = "android"))]
    super::signals::install(); // before SDL starts, so its handlers stay out
    #[cfg(target_os = "android")]
    android_lang();
    #[cfg(target_os = "linux")]
    super::linux_settings::load();
    #[cfg(target_vendor = "apple")]
    {
        super::load_stats::stat(format_args!("main() entered"));
        // IEEE shader guards before SDL or the Vulkan loader starts; pending asynchronous
        // pipelines currently skip draws in this backend.
        default_env("MVK_CONFIG_FAST_MATH_ENABLED", "0");
        default_env("APH_ASYNC_PIPELINES", "0");
    }
    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    {
        // Desktop defaults for a direct launch. The guest's own shader programs and the title
        // the renderer's per-game paths key on: without them it takes the vtable path and
        // never uploads a texture, so the window stays black (#72).
        default_env("APH_HLE_SPURS", "1");
        default_env("APH_KBM", "1");
        default_env("PS3RECOMP_VK_WINDOW", "1");
        default_env("PS3_TITLE", super::game::BOOT.title);
    }

    // Android's launch reads the launcher's files, APH_PREPARE among them: before the question.
    #[cfg(target_os = "android")]
    let program = Some(super::android::program());
    let prepare = cfg!(any(windows, target_os = "android"))
        && prepare_only(std::env::var("APH_PREPARE").ok().as_deref());
    #[cfg(windows)]
    if prepare {
        // No window: the launcher draws the progress from shaders.progress.
        super::sys::put_env("PS3RECOMP_VK_WINDOW", "0");
    }

    // Windows' program: from settings.txt when not given.
    #[cfg(windows)]
    let program = match super::windows::setup(args.len() >= 2) {
        Some(p) => CString::new(p.to_string_lossy().as_bytes()).ok(),
        None => args.get(1).map(|a| (*a).to_owned()),
    };
    #[cfg(not(any(windows, target_os = "android")))]
    let program = args.get(1).map(|a| (*a).to_owned());
    super::suits::first_start();
    battery_saver();

    if program.is_none() && !prepare {
        let name = args
            .first()
            .map_or("aphelion".into(), |a| a.to_string_lossy());
        out(&format!("usage: {name} <PPU ELF>\n"));
        return 2;
    }

    #[cfg(windows)]
    {
        // 1 ms timer resolution: the default 15.6 ms inflates every shorter wait the title
        // makes and throttles the whole thing. POSIX timers are already fine-grained.
        // SAFETY: a process-wide setting with no preconditions.
        unsafe { windows_sys::Win32::Media::timeBeginPeriod(1) };
        super::windows::unbuffered_stdout();
    }

    out("=== ps3recomp game runner ===\n");
    crate::benchmark::setup(); // APH_BENCHMARK=1: after every platform read its settings
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        out(&super::windows::system_lines());
        // SAFETY: the runtime's CPU setup, before any game thread.
        unsafe { aph_cpu_setup(c_int::from(!prepare)) };
    }

    if !super::guest_vm::alloc() {
        elog!("ERROR: could not allocate the guest address space");
        return 1;
    }
    // SAFETY: the runtime's memory-map settings, written before any guest thread.
    unsafe {
        if let Some(ea) = super::game::BOOT.gcm_window {
            ppu_hle_inject_base = ea;
        }
        // The lift is built with PPU_INL_NO_HOLE: ppu_run ends its window below that page.
        ppu_inl_clip_hole = 1;
        if let Some(ea) = super::game::BOOT.mapper_base {
            sys_mapper_base = ea;
        }
    }

    #[cfg(any(windows, target_os = "android"))]
    if prepare {
        prepare_shaders();
    }
    let Some(program) = program else { return 2 };

    if !super::game::before_load() {
        return 1;
    }
    // SAFETY: a NUL-terminated path; the guest space is allocated.
    let entry = unsafe { ppu_load_elf(program.as_ptr()) };
    if entry == 0 {
        elog!("ERROR: could not load {}", program.to_string_lossy());
        return 1;
    }
    // Before the game checks its game data (GitHub #169).
    let root = super::vfs::setup(Path::new(&*program.to_string_lossy()));

    // The real title id (BCUS98124): without it cellGame, saves and trophies all fall back to
    // the BLES00000 placeholder.
    let sfo = param_sfo(
        std::env::var("PS3_UPDATE_PARAM_SFO").ok().as_deref(),
        Path::new(&*root.to_string_lossy()),
    );
    if let Ok(sfo) = CString::new(sfo.into_os_string().into_encoded_bytes()) {
        // SAFETY: a NUL-terminated path.
        unsafe { cellGame_init_from_paramsfo(sfo.as_ptr()) };
    }

    #[cfg(target_os = "android")]
    sound_threads_first();

    // SAFETY: the runtime's registration calls, in the order they depend on each other, before
    // the guest runs.
    unsafe {
        ppu_recomp_register(); // lifted function table -> address map
        acit_register_elf_overlays(); // SCREAM synth, reverb: sealed from the loaded EBOOT
        acit_register_extra_overlays();
    }
    super::game::before_firmware();
    crate::prx::load(); // this game's lifted system PRX
    // SAFETY: as above.
    unsafe { ppu_hle_init() }; // firmware import NID -> HLE handlers
    super::game::after_firmware();
    // SAFETY: as above.
    unsafe {
        ppu_sysprx_register(); // boot-critical CRT
        ppu_fs_register(); // cellFs over the game directory
        lv2_init_syscalls();
        // Android: the write-watch mode fixed before renderer or guest threads begin (kernel
        // write brackets must never straddle lazy initialisation of protection).
        #[cfg(target_os = "android")]
        rsx_ww_on();
    }
    #[cfg(feature = "touch-sdl")]
    aphelion_touch::sdl::install(); // the settings are read; no window or pad yet
    super::game::before_run(); // the image is in memory and nothing has run yet
    // SAFETY: the hook is set before the frame clock or any guest thread starts.
    unsafe { g_ps3_guest_caller = Some(guest_caller) };

    #[cfg(target_vendor = "apple")]
    if std::env::var("PS3RECOMP_VK_WINDOW").is_ok_and(|w| w == "1") {
        // Cocoa creates and pumps windows on the process main thread: the guest gets its own.
        let guest = std::thread::Builder::new()
            .stack_size(16 << 20)
            .spawn(move || {
                // SAFETY: the boot is done; the guest's entry on its own thread.
                let r = unsafe { ppu_run(entry, STACK_TOP) };
                elog!("[boot] windowed guest returned {r}");
                super::sys::exit_now(exit_status(r));
            });
        if guest.is_err() {
            return 1;
        }
        super::frame_clock::run();
    }
    super::frame_clock::start();
    super::peek::start();
    out(&format!(
        "\n[boot] dispatching entry OPD 0x{entry:08X} (stack top 0x{STACK_TOP:08X})\n\n"
    ));
    #[cfg(target_os = "android")]
    {
        // This thread runs the guest's main thread: named for the log pump, the profiler, the
        // companion's Status page and the performance hint session. Not pinned to the top core:
        // threads inherit their creator's affinity, and the cellAudio mixer then ran there too
        // and the game's sound ran at 62% speed.
        // SAFETY: PR_SET_NAME with a NUL-terminated name.
        unsafe { libc::prctl(libc::PR_SET_NAME, c"PPU main thread".as_ptr(), 0, 0, 0) };
        elog!("[hosttid] {} PPU main thread", super::sys::host_tid());
    }
    // SAFETY: the boot is done; the guest's entry on this thread.
    let rc = unsafe { ppu_run(entry, STACK_TOP) };
    out(&format!(
        "\n[boot] ppu_run returned {rc} (entry function unwound)\n"
    ));
    // A title that called sys_process_exit never gets here (that path ends in the host exit):
    // the entry function returned, so hand back the status the guest published if it did,
    // else ppu_run's: a hardcoded 0 reported success for a run that never got anywhere.
    exit_status(rc)
}

/// Android: the game's sound feeders ahead of everything but the audio output: the synth clock,
/// the music and voice streamers and Bink's audio. They sleep most of the time, and at the -5
/// their guest priority gives them they queued behind the collision lanes (-10) on a phone's busy
/// middle cores, so dialogue slurred whenever frames dropped. Every other thread runs at the usual
/// level: at -5 the fios threads, which inflate the archives in long bursts, went ahead of the
/// sound's own jobs on a phone with no small cores to put them on. `APH_SOUND_NICE` sets another
/// value for the feeders, 0 the usual one.
#[cfg(target_os = "android")]
fn sound_threads_first() {
    let nice = std::env::var("APH_SOUND_NICE").map_or(-12, |v| v.trim().parse().unwrap_or(0));
    for (name, nice) in [
        ("syn_tick_timer", nice),
        ("snd_stream", nice),
        ("Bink Audio", nice),
        ("", 0),
    ] {
        perihelion_runtime::lv2::ppu_thread::nice_by_name(name, nice);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_keeps_every_byte() {
        assert_eq!(lang_tag("pt", Some("BR")), "pt_BR.UTF-8");
        assert_eq!(lang_tag("fr", None), "fr.UTF-8");
        // main.cpp's 32-byte buffer cut this to "zh-Hans-hk_HK-variant-and-mor".
        let long = lang_tag("zh-Hans-hk", Some("HK-variant-and-more"));
        assert_eq!(long, "zh-Hans-hk_HK-variant-and-more.UTF-8");
        assert!(long.len() > 31);
    }

    #[test]
    fn param_sfo_from_update_or_root() {
        let root = Path::new("/g");
        assert_eq!(param_sfo(None, root), Path::new("/g/PS3_GAME/PARAM.SFO"));
        assert_eq!(
            param_sfo(Some(""), root),
            Path::new("/g/PS3_GAME/PARAM.SFO")
        );
        assert_eq!(
            param_sfo(Some("/u/PARAM.SFO"), root),
            Path::new("/u/PARAM.SFO")
        );
        // main.cpp's 1100-byte buffer cut a deep root's path short.
        let deep = PathBuf::from(format!("/{}", "d".repeat(1200)));
        assert!(param_sfo(None, &deep).ends_with("PS3_GAME/PARAM.SFO"));
    }

    #[test]
    fn prepare_reads_like_main_cpp() {
        assert!(prepare_only(Some("1")));
        assert!(prepare_only(Some("1x")));
        assert!(!prepare_only(Some("0")));
        assert!(!prepare_only(Some("")));
        assert!(!prepare_only(None));
    }

    #[test]
    fn windows_lines() {
        let mut brand = [0u8; 48];
        brand[..34].copy_from_slice(b"  Intel(R) Core(TM) i7-3770 CPU   ");
        let build = if cfg!(feature = "cpu-compat") {
            "older-CPU build (ACIT_compat.exe, no AVX2)"
        } else {
            "standard build (ACIT.exe, AVX2)"
        };
        assert_eq!(
            cpu_line(&brand, 8),
            format!("[acit] {build}; CPU: Intel(R) Core(TM) i7-3770 CPU, 8 logical processors\n")
        );
        assert!(cpu_line(&[b' '; 48], 4).contains("CPU: unknown, 4"));
        assert_eq!(
            windows_line(10, 0, 22631),
            "[acit] Windows 10.0 build 22631 (Windows 11)\n"
        );
        assert_eq!(
            windows_line(10, 0, 19045),
            "[acit] Windows 10.0 build 19045\n"
        );
    }
}
