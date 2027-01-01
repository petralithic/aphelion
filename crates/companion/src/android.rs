//! Android only: the game's links to the Android side (was games/acit/game/android_companion.cpp).
//!
//! - the dual-screen companion: the Kotlin side (NativeBridge.kt) queues presses; cellPad.c
//!   (`aph_companion_step`) merges them into port 0 using bounded, cancellable guest-frame
//!   transactions ([`crate::bridge`])
//! - the host UI's font, drawn by Android's text engine (HostFont.kt)
//! - each frame's tick for the performance hints (crates/profiler)
//! - the build label in `APH_BUILD_LABEL` (build.rs), which the Android launch logs and the perf overlay
//!   shows, and the level each level archive opened names (the runtime's hook)
//!
//! The JNI entry points and the label's initializer are found by name or by the loader only, so
//! the game links them with `-u` (games/acit/game/CMakeLists.txt) to keep them in the library.

use crate::bridge::{self, Guest, Poll, Sample};
use jni::objects::{JClass, JObject, JValue};
use jni::refs::{Global, LoaderContext};
use jni::sys::{jboolean, jfloat, jint, jlong};
use jni::{EnvUnowned, jni_sig, jni_str};
use std::ffi::{CStr, c_char, c_int, c_long, c_short, c_void};
use std::sync::OnceLock;

unsafe extern "C" {
    static vm_base: *mut u8;
    fn cellGcm_flip_request_count() -> u32;
    fn ppu_boot_frames_presented() -> u32;
    /// crates/engine/src/acit: level loads so far, Bink frames played.
    static g_acit_level_changes: u32;
    static g_acit_movie_frames: u32;
    /// the engine's acit hooks `acit_wait_poll`: the PPU main thread's time in its SPU job waits (ticks).
    static g_acit_main_wait_ticks: u64;
    /// The engine's Android launch (boot/android/threads.rs): the core swap A/B.
    static g_acit_ab: [c_long; 6];
    /// crates/profiler: the performance hint session, told each frame by the pad poll, and the
    /// PPU main thread's id that the Android log pump announced.
    fn acit_hint_tick();
    fn acit_main_tid() -> c_int;
    fn rsx_vulkan_prepare_progress(out: *mut c_int);
    fn rsx_host_ui_set_safe_inset(x: f32, y: f32);
    /// crates/touch (sdl.rs).
    fn aph_touch_cutouts(l: f32, l_top: f32, l_bottom: f32, r: f32, r_top: f32, r_bottom: f32);
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    /// Perihelion's `crates/runtime/src/ppu/fs`: set once, a second call is ignored.
    fn ppu_fs_on_level_open(hook: Option<unsafe extern "C" fn(*const c_char)>);
}

fn volatile<T: Copy>(p: *const T) -> T {
    // SAFETY: game globals that exist for the whole run; other threads write them, so a read
    // may be stale but is never torn beyond a word.
    unsafe { std::ptr::read_volatile(p) }
}

fn now_us() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: CLOCK_MONOTONIC with a valid out pointer.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut ts) };
    u64::try_from(ts.tv_sec).unwrap_or(0) * 1_000_000
        + u64::try_from(ts.tv_nsec).unwrap_or(0) / 1000
}

/// Guest memory from the pad thread, after guest presentation began.
struct Vm(*const u8);

impl Guest for Vm {
    fn word(&self, addr: u32) -> u32 {
        // SAFETY: the fixed game globals read here are mapped from boot.
        let b = unsafe { std::ptr::read_volatile(self.0.add(addr as usize).cast::<[u8; 4]>()) };
        u32::from_be_bytes(b)
    }

    /// The kernel copies, and says EFAULT instead of a signal for memory that isn't there.
    fn read(&self, addr: u32, out: &mut [u8]) -> bool {
        let local = libc::iovec {
            iov_base: out.as_mut_ptr().cast(),
            iov_len: out.len(),
        };
        let remote = libc::iovec {
            // SAFETY: an address inside the 4 GiB guest reservation; not dereferenced here.
            iov_base: unsafe { self.0.add(addr as usize) }.cast_mut().cast(),
            iov_len: out.len(),
        };
        // SAFETY: both iovecs describe `out.len()` bytes; the remote side may be unmapped.
        let n = unsafe {
            libc::process_vm_readv(libc::getpid(), &raw const local, 1, &raw const remote, 1, 0)
        };
        usize::try_from(n).is_ok_and(|n| n == out.len())
    }
}

/// The pad poll, once per call (cellPad.c): what the second screen adds to port 0. Returns
/// nonzero when it adds anything.
///
/// # Safety
/// `mask`, `sticks` and `ax` (4 bytes) are writable, `physical_ax` 4 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_companion_step(
    mask: *mut u32,
    sticks: *mut c_int,
    ax: *mut u8,
    physical_mask: u32,
    physical_ax: *const u8,
    modal: c_int,
) -> c_int {
    // SAFETY: the profiler's tick takes nothing.
    unsafe { acit_hint_tick() };
    // SAFETY: runtime counters with no preconditions.
    let presented = unsafe { ppu_boot_frames_presented() };
    let base = volatile(&raw const vm_base);
    let sample = if !base.is_null() && presented > 0 {
        bridge::sample(
            &Vm(base),
            bridge::FILE_LEVEL.load(std::sync::atomic::Ordering::Relaxed),
        )
    } else {
        Sample::default()
    };
    let mut pax = [128u8; 4];
    if !physical_ax.is_null() {
        // SAFETY: the caller's four axis bytes.
        pax.copy_from_slice(unsafe { std::slice::from_raw_parts(physical_ax, 4) });
    }
    let poll = Poll {
        // SAFETY: as above.
        frame: unsafe { cellGcm_flip_request_count() },
        level_epoch: volatile(&raw const g_acit_level_changes),
        presented,
        movie_frames: volatile(&raw const g_acit_movie_frames),
        modal: modal != 0,
        physical_mask,
        physical_ax: pax,
    };
    let (out, line) = {
        let mut b = bridge::lock();
        b.step(&sample, &poll, now_us())
    };
    if let Some(line) = line {
        eprintln!("{line}");
    }
    // SAFETY: the caller's outs.
    unsafe {
        if let Some(m) = mask.as_mut() {
            *m = out.mask;
        }
        if let Some(s) = sticks.as_mut() {
            *s = out.sticks;
        }
        if !ax.is_null() {
            std::ptr::copy_nonoverlapping(out.ax.as_ptr(), ax, 4);
        }
    }
    c_int::from(out.mask != 0 || out.sticks != 0)
}

/// the engine's acit hooks, on a Lua thread: the weapon to equip now, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn acit_companion_take_equip() -> c_int {
    bridge::take_equip(now_us)
}

/// The runtime's level-archive hook (Perihelion `ppu_fs_on_level_open`, set at load by
/// [`APH_COMPANION_INIT`]): a level's `level_uncached.psarc` was opened, and its folder names
/// the level. The game opens the next level's `level_cached.psarc` ahead of time, but not that one.
///
/// # Safety
/// `path` is null or a NUL-terminated string.
unsafe extern "C" fn level_file_opened(path: *const c_char) {
    if path.is_null() {
        return;
    }
    // SAFETY: the caller's string.
    let path = unsafe { CStr::from_ptr(path) }.to_string_lossy();
    if let Some(id) = bridge::level_of_path(&path) {
        bridge::FILE_LEVEL.store(id, std::sync::atomic::Ordering::Relaxed);
    }
}

// ---- SDL, found by name: SDL2 today (`SDL_AndroidGetJNIEnv`), SDL3's names as a fallback ----

type GetPtr = unsafe extern "C" fn() -> *mut c_void;

fn sym(name: &CStr) -> *mut c_void {
    // SAFETY: a lookup by name in every loaded library (RTLD_DEFAULT is null on bionic).
    unsafe { dlsym(std::ptr::null_mut(), name.as_ptr()) }
}

fn sdl_get(sdl2: &CStr, sdl3: &CStr) -> *mut c_void {
    let p = [sdl2, sdl3].into_iter().map(sym).find(|p| !p.is_null());
    // SAFETY: both accessors take nothing and return a pointer.
    p.map_or(std::ptr::null_mut(), |p| unsafe {
        std::mem::transmute::<*mut c_void, GetPtr>(p)()
    })
}

fn sdl_env() -> *mut c_void {
    sdl_get(c"SDL_AndroidGetJNIEnv", c"SDL_GetAndroidJNIEnv")
}

/// F1 down and up, as the keyboard sends it: the in-game Settings menu opens or closes.
fn push_f1() {
    const SCANCODE_F1: i32 = 58;
    const KEY_F1: i32 = 0x4000_003A;
    let push = sym(c"SDL_PushEvent");
    if push.is_null() {
        return;
    }
    // SAFETY: SDL_PushEvent(SDL_Event*) -> int (SDL2) / bool (SDL3); the result is unused.
    let push = unsafe {
        std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut u64) -> c_int>(push)
    };
    let sdl2 = !sym(c"SDL_AndroidGetJNIEnv").is_null();
    for (ty, down) in [(0x300u32, true), (0x301u32, false)] {
        // SDL_Event: 56 bytes in SDL2, 128 in SDL3, 8-byte aligned.
        let mut e = [0u64; 16];
        let b: &mut [u8; 128] = bytemuck_bytes(&mut e);
        b[0..4].copy_from_slice(&ty.to_ne_bytes());
        if sdl2 {
            // SDL_KeyboardEvent: type, timestamp, windowID, state, repeat, pad, keysym
            // {scancode, sym, mod, unused}.
            b[12] = u8::from(down);
            b[16..20].copy_from_slice(&SCANCODE_F1.to_ne_bytes());
            b[20..24].copy_from_slice(&KEY_F1.to_ne_bytes());
        } else {
            // SDL3: type, reserved, timestamp (u64), windowID, which, scancode, key, mod, raw,
            // down, repeat.
            b[24..28].copy_from_slice(&SCANCODE_F1.to_ne_bytes());
            b[28..32].copy_from_slice(&KEY_F1.to_ne_bytes());
            b[36] = u8::from(down);
        }
        // SAFETY: a whole, initialised event SDL copies.
        unsafe { push(e.as_mut_ptr()) };
    }
}

fn bytemuck_bytes(e: &mut [u64; 16]) -> &mut [u8; 128] {
    // SAFETY: same size, u8 has no alignment or validity requirements.
    unsafe { &mut *e.as_mut_ptr().cast::<[u8; 128]>() }
}

// ---- the host UI's font -------------------------------------------------------------------

/// HostFont, loaded through the activity's class loader. Only a loaded class is kept: before
/// the activity is up there is none yet, and the next call tries again.
static HOST_FONT: OnceLock<Global<JClass<'static>>> = OnceLock::new();

/// rsx_host_ui (perihelion host_font.rs) asks for the 95 printable ASCII glyphs at `px`:
/// HostFont.build draws them into an alpha atlas and fills meta with the atlas size, line
/// height, ascent and each glyph's x, y, w, h, xoff, advance. `pixels` is malloc'd (the caller
/// frees it). 0 on success, -1 otherwise.
///
/// # Safety
/// Every out pointer is writable; `glyph` holds 95 entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_android_font(
    px: c_int,
    aw: *mut c_int,
    ah: *mut c_int,
    line_h: *mut c_int,
    ascent: *mut c_int,
    glyph: *mut [c_short; 6],
    pixels: *mut *mut u8,
) -> c_int {
    let env = sdl_env();
    if env.is_null() {
        return -1;
    }
    // SAFETY: SDL's JNIEnv for this (attached) thread.
    let mut unowned = unsafe { EnvUnowned::from_raw(env.cast()) };
    let built = unowned
        .with_env(|env| -> jni::errors::Result<Option<(Vec<i32>, Vec<u8>)>> {
            if HOST_FONT.get().is_none() {
                let act = sdl_get(c"SDL_AndroidGetActivity", c"SDL_GetAndroidActivity");
                if act.is_null() {
                    return Ok(None);
                }
                // SAFETY: SDL's local reference to the activity, on this thread.
                let act = unsafe { JObject::from_raw(env, act.cast()) };
                let cls = LoaderContext::FromObject(&act)
                    .load_class(env, jni_str!("dev.aphelion.acit.HostFont"), false)
                    .ok()
                    .and_then(|c| env.new_global_ref(c).ok());
                env.delete_local_ref(act);
                if let Some(cls) = cls {
                    // Another thread may have been first: its class is the same one.
                    let _ = HOST_FONT.set(cls);
                }
            }
            let Some(class) = HOST_FONT.get() else {
                return Ok(None);
            };
            let meta = env.new_int_array(4 + 95 * 6)?;
            let atlas = env
                .call_static_method(
                    class,
                    jni_str!("build"),
                    jni_sig!("(I[I)[B"),
                    &[JValue::Int(px), JValue::Object(&meta)],
                )?
                .l()?;
            if atlas.is_null() {
                return Ok(None);
            }
            let atlas = env.cast_local::<jni::objects::JByteArray>(atlas)?;
            let mut m = vec![0i32; 4 + 95 * 6];
            meta.get_region(env, 0, &mut m)?;
            let mut bytes = vec![0i8; atlas.len(env)?];
            atlas.get_region(env, 0, &mut bytes)?;
            Ok(Some((
                m,
                bytes.into_iter().map(i8::cast_unsigned).collect(),
            )))
        })
        .resolve::<jni::errors::LogErrorAndDefault>();
    let Some((m, bytes)) = built else { return -1 };
    let (w, h) = (m[0], m[1]);
    if w <= 0 || h <= 0 || usize::try_from(w * h).ok() != Some(bytes.len()) {
        return -1;
    }
    // SAFETY: malloc'd for the caller, which frees it with free().
    let p = unsafe { libc::malloc(bytes.len()) }.cast::<u8>();
    if p.is_null() {
        return -1;
    }
    // SAFETY: `p` holds bytes.len() bytes; the outs are the caller's.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        *pixels = p;
        *aw = w;
        *ah = h;
        *line_h = m[2];
        *ascent = m[3];
        for c in 0..95 {
            for k in 0..6 {
                (*glyph.add(c))[k] = c_short::try_from(m[4 + c * 6 + k]).unwrap_or(0);
            }
        }
    }
    0
}

// ---- NativeBridge -------------------------------------------------------------------------

type Env = *mut c_void;

/// The screen's safe area for the FPS counter (RecompActivity, on each insets change).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_setSafeInset(
    _: Env,
    _: Env,
    x: jfloat,
    y: jfloat,
) {
    // SAFETY: a plain setter in the runtime.
    unsafe { rsx_host_ui_set_safe_inset(x, y) };
}

/// The camera cutouts at the screen's sides, for the touch controls (RecompActivity, with the
/// safe area): how far in, top and bottom of the left one, then of the right one.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_setCutouts(
    _: Env,
    _: Env,
    left: jfloat,
    left_top: jfloat,
    left_bottom: jfloat,
    right: jfloat,
    right_top: jfloat,
    right_bottom: jfloat,
) {
    // SAFETY: a plain setter in the touch crate.
    unsafe { aph_touch_cutouts(left, left_top, left_bottom, right, right_top, right_bottom) };
}

/// The shader prepare's progress (APH_PREPARE): state (0 starting, 1 reading, 2 building, 3
/// done, 4 failed), handled, total, failed, without programs.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_prepareProgress<'a>(
    mut env: EnvUnowned<'a>,
    _: JClass<'a>,
) -> jni::objects::JIntArray<'a> {
    let mut v = [0 as c_int; 5];
    // SAFETY: five ints out.
    unsafe { rsx_vulkan_prepare_progress(v.as_mut_ptr()) };
    env.with_env(|env| -> jni::errors::Result<_> {
        let a = env.new_int_array(5)?;
        a.set_region(env, 0, &v)?;
        Ok(a)
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_press(
    _: Env,
    _: Env,
    mask: jint,
    frames: jint,
) -> jint {
    let mut b = bridge::lock();
    b.input
        .press(mask.cast_unsigned(), frames.cast_unsigned(), now_us())
}

/// A gameplay button (d-pad, R2) down or up, held with the controller.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_hold(
    _: Env,
    _: Env,
    mask: jint,
    down: jboolean,
) -> jint {
    let mut b = bridge::lock();
    b.input.hold(mask.cast_unsigned(), down, now_us())
}

/// Quick select slot 0-7, clockwise from the top: TRIANGLE opens the ring, the left stick
/// points at the slot, letting go equips it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_quickSelect(
    _: Env,
    _: Env,
    slot: jint,
) -> jint {
    let mut b = bridge::lock();
    b.input.select(slot, now_us())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_beginQuickSelect(
    _: Env,
    _: Env,
) -> jint {
    let mut b = bridge::lock();
    b.input.begin(now_us())
}

/// Points the ring where a stick at (x, y) points, x right and y down in -1..1.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_updateQuickSelect(
    _: Env,
    _: Env,
    x: jfloat,
    y: jfloat,
) -> jint {
    let mut b = bridge::lock();
    let now = now_us();
    crate::sector(x, y).map_or(crate::INVALID, |s| b.input.update_direction(s, now))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_endQuickSelect(
    _: Env,
    _: Env,
    commit: jboolean,
) -> jint {
    let mut b = bridge::lock();
    b.input.end(commit, now_us())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_pageQuickSelect(
    _: Env,
    _: Env,
    direction: jint,
) -> jint {
    let mut b = bridge::lock();
    b.input.change_page(direction, now_us())
}

/// Equips a weapon that is on the quick select ([`bridge::Bridge::equip`]).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_equip(
    _: Env,
    _: Env,
    weapon: jint,
) -> jint {
    let mut b = bridge::lock();
    let now = now_us();
    b.equip(weapon, now)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_cancel(_: Env, _: Env) {
    let mut b = bridge::lock();
    b.input.cancel(now_us());
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_setActive(
    _: Env,
    _: Env,
    active: jboolean,
) {
    bridge::lock().input.set_active(active);
}

/// Opens or closes the in-game Settings menu (rsx_host_ui), as F1 does.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_openMenu(_: Env, _: Env) {
    bridge::lock().input.finish(crate::CANCELLED);
    push_f1();
}

/// The second screen's stats snapshot ([`bridge::Bridge::stats`]; the contract is in
/// NativeBridge.kt). Unknown inventory stays unknown.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_aphelion_acit_NativeBridge_stats<'a>(
    mut env: EnvUnowned<'a>,
    _: JClass<'a>,
) -> jni::objects::JLongArray<'a> {
    let ab = volatile(&raw const g_acit_ab).map(i64::from);
    let wait = volatile(&raw const g_acit_main_wait_ticks);
    // SAFETY: the profiler's getter takes nothing.
    let tid = unsafe { acit_main_tid() };
    let v: [jlong; bridge::STATS] = {
        let b = bridge::lock();
        b.stats(now_us(), wait, tid, ab)
    };
    env.with_env(|env| -> jni::errors::Result<_> {
        let a = env.new_long_array(v.len())?;
        a.set_region(env, 0, &v)?;
        Ok(a)
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

// ---- load-time setup ------------------------------------------------------------------------

/// At load, before SDL_main and so before the game opens any file: the build label, and the
/// runtime's level-archive hook.
extern "C" fn init() {
    // SAFETY: the hook only stores the pointer; `level_file_opened` lives as long as the game.
    unsafe { ppu_fs_on_level_open(Some(level_file_opened)) };
    if let Some(label) = option_env!("APH_BUILD_LABEL") {
        let label = std::ffi::CString::new(label).unwrap_or_default();
        // SAFETY: at load, before any thread reads the environment; not overwriting a value
        // the launcher set.
        unsafe { libc::setenv(c"APH_BUILD_LABEL".as_ptr(), label.as_ptr(), 0) };
    }
}

/// Runs [`init`] when the library loads (the Android launch logs the label once stderr goes to the log;
/// before that it went nowhere).
#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".init_array")]
pub static APH_COMPANION_INIT: extern "C" fn() = init;
