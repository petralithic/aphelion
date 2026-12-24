//! The x86-64 game's start-up CPU check.
//!
//! The lifted code, the runtime and the C++ host are built for AVX2, FMA and BMI2, or with the
//! `cpu-compat` feature (`APH_CPU_COMPAT`, ACIT_compat.exe) for x86-64-v2: SSE3, SSSE3, SSE4.1,
//! SSE4.2 and POPCNT (games/acit/game/CMakeLists.txt). On an older processor the first such
//! instruction kills the game, possibly inside a global constructor before `main`, so the check
//! runs ahead of every constructor and refuses with a plain message instead: from
//! `.preinit_array` on Linux, from the process entry (`aph_entry`, [`crate::boot::entry`]) on
//! Windows. The launcher refuses to start the game on such a processor first (launcher-gui
//! launch.rs).
//!
//! The Linux game links this object with `-Wl,-u,APH_CPU_PREINIT` (game/CMakeLists.txt): nothing
//! else references it, so a static library member would otherwise be left out.

use core::arch::x86_64::{__cpuid, __cpuid_count};

/// What the Linux game prints when the processor lacks the features.
#[cfg(not(feature = "cpu-compat"))]
pub const MESSAGE: &str = "This build needs a CPU with AVX2, FMA and BMI2 (Intel Haswell from \
2013 or newer, AMD Ryzen or newer). This computer's processor does not have them, so the game \
cannot run on it.\n";
#[cfg(feature = "cpu-compat")]
pub const MESSAGE: &str = "This build needs a CPU with SSE4.2 (Intel Core i from 2008 or newer, \
AMD FX or newer). This computer's processor does not have it, so the game cannot run on it.\n";

/// The environment variable that takes the refusal path on any CPU, to test it.
pub const TEST_REFUSAL: &[u8] = if cfg!(feature = "cpu-compat") {
    b"APH_TEST_NO_SSE42\0"
} else {
    b"APH_TEST_NO_AVX2\0"
};

/// Whether the processor runs what this build was compiled for. Plain `cpuid`/`xgetbv`, so this
/// function itself runs on any x86-64.
#[must_use]
pub fn supported() -> bool {
    if cfg!(feature = "cpu-compat") {
        // SSE3, SSSE3, SSE4.1, SSE4.2, POPCNT.
        let want = 1 | (1 << 9) | (1 << 19) | (1 << 20) | (1 << 23);
        return __cpuid(1).ecx & want == want;
    }
    avx2_fma_bmi2()
}

/// AVX2, FMA and BMI2 present and YMM state saved by the OS.
fn avx2_fma_bmi2() -> bool {
    let l1 = __cpuid(1);
    if l1.ecx & FMA_OSXSAVE_AVX != FMA_OSXSAVE_AVX {
        return false;
    }
    let xcr0_lo: u32;
    // SAFETY: OSXSAVE is set (checked above), so xgetbv with ecx = 0 is allowed.
    unsafe {
        core::arch::asm!("xgetbv", in("ecx") 0, out("eax") xcr0_lo, out("edx") _, options(nomem, nostack));
    }
    // Leaf 7 exists on every processor with AVX.
    has_features(l1.ecx, xcr0_lo, __cpuid_count(7, 0).ebx)
}

/// Leaf 1 ECX: FMA, OSXSAVE and AVX.
const FMA_OSXSAVE_AVX: u32 = (1 << 12) | (1 << 27) | (1 << 28);
/// XCR0: the OS saves XMM and YMM state.
const XMM_YMM: u32 = 6;
/// Leaf 7 EBX: AVX2 and BMI2.
const AVX2_BMI2: u32 = (1 << 5) | (1 << 8);

/// The feature test on the raw register values.
const fn has_features(leaf1_ecx: u32, xcr0_lo: u32, leaf7_ebx: u32) -> bool {
    leaf1_ecx & FMA_OSXSAVE_AVX == FMA_OSXSAVE_AVX
        && xcr0_lo & XMM_YMM == XMM_YMM
        && leaf7_ebx & AVX2_BMI2 == AVX2_BMI2
}

/// Whether the game starts: `forced` (`APH_TEST_NO_AVX2`) refuses on any processor, `skip`
/// (`APH_SKIP_CPU_CHECK`) starts on one without the features.
pub const fn starts(forced: bool, skip: bool, supported: bool) -> bool {
    !forced && (skip || supported)
}

/// True if `envp` (the NUL-terminated environment the loader passes to `.preinit_array`
/// functions) has `name` set to a non-empty value. `getenv` can't be used this early: libc
/// may not have set up `environ` yet when the dynamic loader runs this.
///
/// # Safety
/// `envp` is null or a NULL-terminated array of NUL-terminated strings.
#[cfg(target_os = "linux")]
unsafe fn env_set(envp: *const *const u8, name: &[u8]) -> bool {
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
        let bytes = unsafe { core::ffi::CStr::from_ptr(entry.cast()) }.to_bytes();
        if let Some(value) = bytes.strip_prefix(name).and_then(|r| r.strip_prefix(b"=")) {
            return !value.is_empty();
        }
        i += 1;
    }
}

#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code, reason = "registered only outside tests"))]
extern "C" fn preinit(_argc: i32, _argv: *const *const u8, envp: *const *const u8) {
    // TEST_REFUSAL: take the refusal path on any CPU, to test it (as on Windows).
    // APH_SKIP_CPU_CHECK: start anyway, for translators that run AVX2 without reporting it
    // (Rosetta in Linux VMs on Apple Silicon reports FMA but not AVX, AVX2 or BMI2).
    // SAFETY: the loader passes the process environment in this form.
    let (forced, skip) = unsafe {
        (
            env_set(envp, &TEST_REFUSAL[..TEST_REFUSAL.len() - 1]),
            env_set(envp, b"APH_SKIP_CPU_CHECK"),
        )
    };
    if starts(forced, skip, supported()) {
        return;
    }
    // SAFETY: write to stderr from a static buffer, then leave without running anything else
    // (no constructors or atexit handlers have run, and none should).
    unsafe {
        libc::write(2, MESSAGE.as_ptr().cast(), MESSAGE.len());
        libc::_exit(1);
    }
}

/// The `.preinit_array` entry; exported so the link can name it. Not in test binaries: they
/// run on build machines (and translators) the check would refuse.
#[cfg(all(target_os = "linux", not(test)))]
#[unsafe(no_mangle)]
#[used]
#[unsafe(link_section = ".preinit_array")]
pub static APH_CPU_PREINIT: extern "C" fn(i32, *const *const u8, *const *const u8) = preinit;

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{AVX2_BMI2, FMA_OSXSAVE_AVX, XMM_YMM, env_set, has_features, starts};

    #[test]
    fn needs_every_feature_and_saved_ymm_state() {
        assert!(has_features(FMA_OSXSAVE_AVX, XMM_YMM, AVX2_BMI2));
        assert!(has_features(u32::MAX, u32::MAX, u32::MAX));
        for bit in [12, 27, 28] {
            let ecx = FMA_OSXSAVE_AVX & !(1 << bit);
            assert!(!has_features(ecx, XMM_YMM, AVX2_BMI2), "leaf 1 bit {bit}");
        }
        assert!(!has_features(FMA_OSXSAVE_AVX, 2, AVX2_BMI2), "no YMM state");
        assert!(!has_features(FMA_OSXSAVE_AVX, XMM_YMM, 1 << 8), "no AVX2");
        assert!(!has_features(FMA_OSXSAVE_AVX, XMM_YMM, 1 << 5), "no BMI2");
        assert!(
            !has_features(1 << 12, 0, 0),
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
            assert!(env_set(envp, b"APH_SKIP_CPU_CHECK"));
            assert!(!env_set(envp, b"APH_TEST_NO_AVX2"), "set but empty");
            assert!(!env_set(envp, b"APH_SKIP_CPU"), "a prefix of a name");
            assert!(!env_set(core::ptr::null(), b"PATH"));
        }
    }
}
