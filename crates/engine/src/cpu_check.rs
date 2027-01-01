//! The x86-64 game's start-up CPU check.
//!
//! The Rust code is built for x86-64-v3 (AVX2, FMA, BMI2 and what came with them) and the lifted code
//! and the C++ host for AVX2, FMA and BMI2, or with the `cpu-compat` feature (`APH_CPU_COMPAT`,
//! ACIT_compat.exe) both for x86-64-v2: SSE3, SSSE3, SSE4.1, SSE4.2 and POPCNT
//! (games/acit/game/CMakeLists.txt). On an older processor the first such instruction kills the
//! game, possibly inside a global constructor before `main`, and LZCNT and TZCNT run as others with
//! other results. So the check runs ahead of every constructor and refuses with a plain message
//! instead: from `.preinit_array` on Linux, from the process entry (`aph_entry`) on Windows.
//!
//! For the game this file is compiled by itself, for any x86-64 (`build.rs`, `aph_start`), with
//! nothing but `core`. The launcher refuses to start the game on such a processor first (launcher-gui
//! launch.rs).
//!
//! The Linux game links this object with `-Wl,-u,APH_CPU_PREINIT` (game/CMakeLists.txt): nothing
//! else references it, so a static library member would otherwise be left out.

use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::ffi::CStr;

/// The environment variable that takes the refusal path on any CPU, to test it.
pub const TEST_REFUSAL: &CStr = if cfg!(feature = "cpu-compat") {
    c"APH_TEST_NO_SSE42"
} else {
    c"APH_TEST_NO_AVX2"
};
/// Starts anyway: for translators that run AVX2 without reporting it (Rosetta in Linux VMs on Apple
/// Silicon reports FMA but not AVX, AVX2 or BMI2).
pub const SKIP: &CStr = c"APH_SKIP_CPU_CHECK";

/// Whether the processor runs what this build was compiled for. Plain `cpuid`/`xgetbv`, so this
/// function itself runs on any x86-64.
#[must_use]
pub fn supported() -> bool {
    if cfg!(feature = "cpu-compat") {
        // SSE3, SSSE3, SSE4.1, SSE4.2, POPCNT.
        let want = 1 | (1 << 9) | (1 << 19) | (1 << 20) | (1 << 23);
        return __cpuid(1).ecx & want == want;
    }
    v3()
}

/// All of x86-64-v3 present and YMM state saved by the OS.
fn v3() -> bool {
    let l1 = __cpuid(1);
    if l1.ecx & LEAF_1 != LEAF_1 {
        return false;
    }
    let xcr0_lo: u32;
    // SAFETY: OSXSAVE is set (checked above), so xgetbv with ecx = 0 is allowed.
    unsafe {
        core::arch::asm!("xgetbv", in("ecx") 0, out("eax") xcr0_lo, out("edx") _, options(nomem, nostack));
    }
    // Leaf 7 and the first extended one exist on every processor with AVX.
    let (l7, extended) = (__cpuid_count(7, 0), __cpuid(0x8000_0001));
    has_features(l1.ecx, xcr0_lo, l7.ebx, extended.ecx)
}

/// Leaf 1 ECX: FMA, MOVBE, OSXSAVE, AVX and F16C.
const LEAF_1: u32 = (1 << 12) | (1 << 22) | (1 << 27) | (1 << 28) | (1 << 29);
/// XCR0: the OS saves XMM and YMM state.
const XMM_YMM: u32 = 6;
/// Leaf 7 EBX: BMI1, AVX2 and BMI2.
const LEAF_7: u32 = (1 << 3) | (1 << 5) | (1 << 8);
/// Leaf 0x80000001 ECX: LZCNT.
const LZCNT: u32 = 1 << 5;

/// The feature test on the raw register values.
const fn has_features(leaf1_ecx: u32, xcr0_lo: u32, leaf7_ebx: u32, extended_ecx: u32) -> bool {
    leaf1_ecx & LEAF_1 == LEAF_1
        && xcr0_lo & XMM_YMM == XMM_YMM
        && leaf7_ebx & LEAF_7 == LEAF_7
        && extended_ecx & LZCNT == LZCNT
}

/// Whether the game starts: `forced` (`APH_TEST_NO_AVX2`) refuses on any processor, `skip`
/// (`APH_SKIP_CPU_CHECK`) starts on one without the features.
pub const fn starts(forced: bool, skip: bool, supported: bool) -> bool {
    !forced && (skip || supported)
}

/// Whether `envp` (the NUL-terminated environment the loader passes to `.preinit_array`
/// functions) has `name` set to a non-empty value. `getenv` can't be used this early: libc
/// may not have set up `environ` yet when the dynamic loader runs this.
///
/// # Safety
/// `envp` is null or a NULL-terminated array of NUL-terminated strings.
#[cfg(target_os = "linux")]
unsafe fn env_set(envp: *const *const u8, name: &CStr) -> bool {
    if envp.is_null() {
        return false;
    }
    let mut i = 0;
    loop {
        // SAFETY: the array is NULL-terminated (caller's contract).
        let entry = unsafe { *envp.add(i) };
        if entry.is_null() {
            return false;
        }
        // SAFETY: each entry is a NUL-terminated string (caller's contract).
        let bytes = unsafe { CStr::from_ptr(entry.cast()) }.to_bytes();
        if let Some(value) = bytes
            .strip_prefix(name.to_bytes())
            .and_then(|r| r.strip_prefix(b"="))
        {
            return !value.is_empty();
        }
        i += 1;
    }
}

/// Linux: ahead of every constructor.
#[cfg(all(aph_start, target_os = "linux"))]
mod start {
    use super::{SKIP, TEST_REFUSAL, env_set, starts, supported};
    use core::ffi::{c_int, c_void};

    /// What the Linux game prints when the processor lacks the features.
    #[cfg(not(feature = "cpu-compat"))]
    const MESSAGE: &str = "This build needs a CPU with AVX2, FMA and BMI2 (Intel Haswell from \
2013 or newer, AMD Ryzen or newer). This computer's processor does not have them, so the game \
cannot run on it.\n";
    #[cfg(feature = "cpu-compat")]
    const MESSAGE: &str = "This build needs a CPU with SSE4.2 (Intel Core i from 2008 or newer, \
AMD FX or newer). This computer's processor does not have it, so the game cannot run on it.\n";

    unsafe extern "C" {
        fn write(fd: c_int, from: *const c_void, n: usize) -> isize;
        fn _exit(code: c_int) -> !;
    }

    /// The `.preinit_array` entry; exported so the link can name it.
    #[unsafe(no_mangle)]
    #[used]
    #[unsafe(link_section = ".preinit_array")]
    pub static APH_CPU_PREINIT: extern "C" fn(i32, *const *const u8, *const *const u8) = preinit;

    extern "C" fn preinit(_argc: i32, _argv: *const *const u8, envp: *const *const u8) {
        // SAFETY: the loader passes the process environment in this form.
        let (forced, skip) = unsafe { (env_set(envp, TEST_REFUSAL), env_set(envp, SKIP)) };
        if starts(forced, skip, supported()) {
            return;
        }
        // SAFETY: write to stderr from a static buffer, then leave without running anything else
        // (no constructors or atexit handlers have run, and none should).
        unsafe {
            write(2, MESSAGE.as_ptr().cast(), MESSAGE.len());
            _exit(1);
        }
    }
}

/// Windows: the process entry (the linker's `-e aph_entry`).
#[cfg(all(aph_start, windows))]
mod start {
    use super::{SKIP, TEST_REFUSAL, starts, supported};
    use core::ffi::{CStr, c_char, c_void};

    unsafe extern "system" {
        fn GetEnvironmentVariableA(name: *const c_char, to: *mut c_char, room: u32) -> u32;
        fn MessageBoxA(
            of: *mut c_void,
            text: *const c_char,
            title: *const c_char,
            kind: u32,
        ) -> i32;
        fn ExitProcess(code: u32) -> !;
    }

    unsafe extern "C" {
        /// The C runtime's start-up: initialises the CRT, runs the constructors, calls `main`.
        fn mainCRTStartup() -> i32;
    }

    /// `MB_ICONERROR`, with `MB_OK`.
    const ERROR: u32 = 0x10;

    #[cfg(not(feature = "cpu-compat"))]
    const REFUSAL: &CStr = c"This build needs a CPU with AVX2, FMA and BMI2 (Intel Haswell from 2013 or newer, AMD Ryzen or newer). This computer's processor does not have them.\n\nBuild the game again on this computer.";
    #[cfg(feature = "cpu-compat")]
    const REFUSAL: &CStr = c"This build needs a CPU with SSE4.2 (Intel Core i from 2008 or newer, AMD FX or newer). This computer's processor does not have it, so the game cannot run on it.";

    /// The exit code of a refusal, which can't be logged this early: the launcher tells the player
    /// by it to build the game again (2401), or that the processor is too old for any build (2402).
    const REFUSED: u32 = if cfg!(feature = "cpu-compat") {
        2402
    } else {
        2401
    };

    /// The processor checked ahead of the C runtime. Only plain Win32 calls here, nothing that needs
    /// the CRT or std's runtime.
    #[unsafe(no_mangle)]
    pub extern "C" fn aph_entry() -> i32 {
        // Set to a non-empty value, as on Linux: the length query counts the NUL.
        // SAFETY: a length query of a NUL-terminated name.
        let set = |name: &CStr| unsafe {
            GetEnvironmentVariableA(name.as_ptr(), core::ptr::null_mut(), 0) > 1
        };
        if !starts(set(TEST_REFUSAL), set(SKIP), supported()) {
            // SAFETY: a blocking message box with NUL-terminated strings, then the exit.
            unsafe {
                MessageBoxA(
                    core::ptr::null_mut(),
                    REFUSAL.as_ptr(),
                    c"Ratchet & Clank: A Crack in Time".as_ptr(),
                    ERROR,
                );
                ExitProcess(REFUSED);
            }
        }
        // SAFETY: the C runtime's own entry, called once as the process entry.
        unsafe { mainCRTStartup() }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{LEAF_1, LEAF_7, LZCNT, XMM_YMM, env_set, has_features, starts};

    #[test]
    fn needs_every_feature_and_saved_ymm_state() {
        assert!(has_features(LEAF_1, XMM_YMM, LEAF_7, LZCNT));
        assert!(has_features(u32::MAX, u32::MAX, u32::MAX, u32::MAX));
        for bit in [12, 22, 27, 28, 29] {
            let ecx = u32::MAX & !(1 << bit);
            assert!(
                !has_features(ecx, XMM_YMM, LEAF_7, LZCNT),
                "leaf 1 bit {bit}"
            );
        }
        for bit in [3, 5, 8] {
            let ebx = u32::MAX & !(1 << bit);
            assert!(
                !has_features(LEAF_1, XMM_YMM, ebx, LZCNT),
                "leaf 7 bit {bit}"
            );
        }
        assert!(!has_features(LEAF_1, 2, LEAF_7, LZCNT), "no YMM state");
        assert!(!has_features(LEAF_1, XMM_YMM, LEAF_7, !LZCNT), "no LZCNT");
        assert!(
            !has_features(1 << 12, 0, 0, 0),
            "Rosetta in a Linux VM: FMA only"
        );
    }

    #[test]
    fn starts_with_avx2_or_the_skip_and_never_when_forced_off() {
        assert!(starts(false, false, true), "AVX2 present");
        assert!(!starts(false, false, false), "AVX2 absent");
        assert!(starts(false, true, false), "absent, check skipped");
        assert!(!starts(true, false, true), "refusal forced");
        assert!(!starts(true, true, true), "forced wins over the skip");
    }

    #[test]
    fn env_set_reads_the_loaders_environment_array() {
        let entries = [
            c"PATH=/usr/bin".as_ptr(),
            c"APH_SKIP_CPU_CHECK=1".as_ptr(),
            c"APH_TEST_NO_AVX2=".as_ptr(),
            core::ptr::null(),
        ];
        let envp = entries.as_ptr().cast::<*const u8>();
        // SAFETY: a NULL-terminated array of NUL-terminated strings.
        unsafe {
            assert!(env_set(envp, c"APH_SKIP_CPU_CHECK"));
            assert!(!env_set(envp, c"APH_TEST_NO_AVX2"), "set but empty");
            assert!(!env_set(envp, c"APH_SKIP_CPU"), "a prefix of a name");
            assert!(!env_set(core::ptr::null(), c"PATH"));
        }
    }
}
