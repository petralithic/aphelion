//! The game's process entry on each platform (was main.cpp's `main`, Android's big-stack
//! wrapper and Windows' `aph_entry`), all calling [`super::start::run`]. Built only with the
//! `game-entry` feature, which the game's CMake turns on: anything else that links this crate
//! keeps its own `main`.
//!
//! - macOS and Linux: `main`.
//! - Windows: `main`, reached through `aph_entry` (the linker's `-e aph_entry`), which checks
//!   the processor before the C runtime's start-up runs any global constructor: those are AVX2
//!   and BMI2 code too, and with the check only in `main` an i7-3770 (Ivy Bridge: AVX, no AVX2)
//!   died at start with 0xC000001D and never saw the message (user report, v95).
//! - Android: `SDL_main`, which SDLActivity calls on a Java thread with a ~1 MB stack. The
//!   primary guest thread runs on whatever thread calls `ppu_run`, and lifted code recurses as
//!   deep as the title does, so the game runs on a thread with the 256 MB every other guest
//!   thread gets. SDL attaches the new thread to the JVM on first use and detaches it on exit.
//! - iOS: `aph_game_main`, which the app's Swift shell (games/acit/ios) calls once it has laid
//!   out the player's game data.

use std::ffi::{c_char, c_int};

/// The arguments as C strings (`argv` holds `argc` of them).
///
/// # Safety
/// `argv` is null or holds `argc` NUL-terminated strings.
#[cfg(not(target_os = "android"))]
unsafe fn args<'a>(argc: c_int, argv: *const *const c_char) -> Vec<&'a std::ffi::CStr> {
    if argv.is_null() {
        return Vec::new();
    }
    (0..usize::try_from(argc).unwrap_or(0))
        // SAFETY: the caller's contract.
        .map(|i| unsafe { *argv.add(i) })
        .take_while(|p| !p.is_null())
        // SAFETY: as above.
        .map(|p| unsafe { std::ffi::CStr::from_ptr(p) })
        .collect()
}

/// The C runtime's (or the shell's) `main`.
///
/// # Safety
/// `argv` holds `argc` NUL-terminated strings, as the C runtime passes them.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn main(argc: c_int, argv: *const *const c_char) -> c_int {
    // SAFETY: the caller's contract.
    super::start::run(&unsafe { args(argc, argv) })
}

/// iOS: the Swift shell's call into the game.
///
/// # Safety
/// As [`main`].
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_game_main(argc: c_int, argv: *const *const c_char) -> c_int {
    // SAFETY: the caller's contract.
    super::start::run(&unsafe { args(argc, argv) })
}

/// Android: SDL's entry. The launch replaces the arguments (the program comes from the files
/// folder), so they are not passed on.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "C" fn SDL_main(_argc: c_int, _argv: *const *const c_char) -> c_int {
    let argv0 = c"acit";
    let big = std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || super::start::run(&[argv0]));
    match big {
        Ok(t) => t.join().unwrap_or(1),
        Err(_) => super::start::run(&[argv0]),
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows_entry {
    use crate::cpu_check::{TEST_REFUSAL, starts, supported};
    use windows_sys::Win32::System::Environment::GetEnvironmentVariableA;
    use windows_sys::Win32::System::Threading::ExitProcess;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxA};

    unsafe extern "C" {
        /// The C runtime's start-up: initialises the CRT, runs the constructors, calls `main`.
        fn mainCRTStartup() -> i32;
    }

    #[cfg(not(feature = "cpu-compat"))]
    const REFUSAL: &CStr = c"This build needs a CPU with AVX2, FMA and BMI2 (Intel Haswell from 2013 or newer, AMD Ryzen or newer). This computer's processor does not have them.\n\nBuild the game again on this computer.";
    #[cfg(feature = "cpu-compat")]
    const REFUSAL: &CStr = c"This build needs a CPU with SSE4.2 (Intel Core i from 2008 or newer, AMD FX or newer). This computer's processor does not have it, so the game cannot run on it.";
    use std::ffi::CStr;

    /// The exit code of a refusal, which can't be logged this early: the launcher tells the player
    /// by it to build the game again (2401), or that the processor is too old for any build (2402).
    const REFUSED: u32 = if cfg!(feature = "cpu-compat") {
        2402
    } else {
        2401
    };

    /// The process entry: the processor checked ahead of the C runtime. Only plain Win32 calls
    /// here, nothing that needs the CRT or std's runtime.
    #[unsafe(no_mangle)]
    pub extern "C" fn aph_entry() -> i32 {
        // Set to a non-empty value, as on Linux: the length query counts the NUL.
        // SAFETY: a length query of a NUL-terminated name.
        let set = |name: &[u8]| unsafe {
            GetEnvironmentVariableA(name.as_ptr(), std::ptr::null_mut(), 0) > 1
        };
        // APH_SKIP_CPU_CHECK starts anyway (translators that run AVX2 without reporting it).
        if !starts(set(TEST_REFUSAL), set(b"APH_SKIP_CPU_CHECK\0"), supported()) {
            // SAFETY: a blocking message box with NUL-terminated strings, then the exit.
            unsafe {
                MessageBoxA(
                    std::ptr::null_mut(),
                    REFUSAL.as_ptr().cast(),
                    c"Ratchet & Clank: A Crack in Time".as_ptr().cast(),
                    MB_OK | MB_ICONERROR,
                );
                ExitProcess(REFUSED);
            }
        }
        // SAFETY: the C runtime's own entry, called once as the process entry.
        unsafe { mainCRTStartup() }
    }
}
