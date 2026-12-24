use super::*;

unsafe extern "C" {
    fn rsx_host_ui_capturing() -> i32;
}

unsafe extern "C" {
    /// The refresh rate of the display the window is on (rsx_host_ui.c), 0 when not known.
    fn rsx_host_ui_display_hz() -> i32;
}

/// Copies `s` into the C buffer `out` of `n` bytes, cut to fit, NUL-terminated.
///
/// # Safety
/// `out` is null or points to `n` writable bytes.
unsafe fn write_c(s: &str, out: *mut std::ffi::c_char, n: usize) {
    if out.is_null() || n == 0 {
        return;
    }
    let mut len = s.len().min(n - 1);
    while !s.is_char_boundary(len) {
        len -= 1;
    }
    // SAFETY: the caller's contract; `len < n`.
    unsafe {
        std::ptr::copy_nonoverlapping(s.as_ptr(), out.cast::<u8>(), len);
        *out.add(len) = 0;
    }
}

/// A frame-rate cap from its settings.txt text ([`crate::fps_cap::parse`]); null is unset.
///
/// # Safety
/// `text` is null or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_fps_cap_parse(text: *const std::ffi::c_char) -> i32 {
    if text.is_null() {
        return 0;
    }
    // SAFETY: the caller's contract.
    crate::fps_cap::parse(&unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy())
}

/// How settings.txt spells `cap`, into `out` (`n` bytes).
///
/// # Safety
/// `out` is null or points to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_fps_cap_setting(cap: i32, out: *mut std::ffi::c_char, n: usize) {
    // SAFETY: the caller's contract.
    unsafe { write_c(&crate::fps_cap::setting(cap), out, n) }
}

/// The menu's next cap ([`crate::fps_cap::next`]).
#[unsafe(no_mangle)]
pub extern "C" fn aph_fps_cap_next(cap: i32, dir: i32, kept: i32) -> i32 {
    crate::fps_cap::next(cap, dir, kept)
}

/// The menu's text for `cap` ([`crate::fps_cap::label`]), into `out` (`n` bytes).
///
/// # Safety
/// `out` is null or points to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_fps_cap_label(
    cap: i32,
    display_hz: i32,
    present_limit: i32,
    out: *mut std::ffi::c_char,
    n: usize,
) {
    // SAFETY: the caller's contract.
    unsafe {
        write_c(
            &crate::fps_cap::label(cap, display_hz, present_limit),
            out,
            n,
        )
    }
}

/// The cap this run started with: `APH_FPS_CAP` as the game read it at start (a change in
/// the menu takes effect at the next start). Unset is Automatic (cooler) on Android and on
/// Macs without a fan ([`crate::thermal::auto_by_default`]).
pub fn start_cap() -> i32 {
    static CAP: OnceLock<i32> = OnceLock::new();
    *CAP.get_or_init(|| {
        match crate::fps_cap::parse(&std::env::var("APH_FPS_CAP").unwrap_or_default()) {
            0 if crate::thermal::auto_by_default() => crate::fps_cap::AUTO,
            c => c,
        }
    })
}

/// The frame rate the game paces itself to (crates/engine/src/acit: the game clock and the
/// frame limiter): 60 unset, the cap, the display's rate for Display refresh, and
/// [`crate::fps_cap::UNLOCKED_FPS`] for no cap; under Variable refresh, at most a few frames
/// under the display's rate ([`crate::fps_cap::with_present_limit`]).
pub fn aph_fps_cap_game() -> i32 {
    static DISPLAY_HZ: AtomicI32 = AtomicI32::new(0);
    let cap = start_cap();
    // SAFETY: a plain read of an atomic in the host menu.
    let live = unsafe { rsx_host_ui_display_hz() };
    if cap == crate::fps_cap::AUTO {
        // Automatic's step, and at most 30 away from play (the game's menus, loads and
        // cutscenes) or while the host menu is up.
        let fps = crate::thermal::live_fps();
        // SAFETY: a plain read of the host menu's state.
        return if crate::thermal::away_now() || unsafe { rsx_host_ui_capturing() } != 0 {
            fps.min(30)
        } else {
            fps
        } as i32;
    }
    let fps = if cap == crate::fps_cap::DISPLAY {
        crate::fps_cap::game_fps(cap, crate::fps_cap::pinned_display_hz(&DISPLAY_HZ, live))
    } else {
        crate::fps_cap::game_fps(cap, 0)
    };
    // Variable refresh follows the display the window is on now (a fullscreen mode switch or a
    // move to another display changes it); its cap is over 60, so the pace never crosses 60.
    crate::fps_cap::with_present_limit(
        fps,
        live,
        perihelion_runtime::rsx::present_mode::current_limit(),
    ) as i32
}

/// The console's vblank period in microseconds ([`crate::boot::frame_clock`] reads it every pass
/// of its loop): `APH_VBLANK_HZ` when set (10 to 1000), else [`crate::fps_cap::vblank_hz`]
/// of the pacing rate. Logs the rates when they change.
#[unsafe(no_mangle)]
pub extern "C" fn aph_vblank_us() -> u64 {
    static SET: OnceLock<Option<f64>> = OnceLock::new();
    static LAST: AtomicU64 = AtomicU64::new(0);
    let set = *SET.get_or_init(|| {
        std::env::var("APH_VBLANK_HZ")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|hz| (10.0..=1000.0).contains(hz))
    });
    let fps = aph_fps_cap_game() as u32;
    let hz = set.unwrap_or(f64::from(crate::fps_cap::vblank_hz(fps)));
    let us = (1e6 / hz + 0.5) as u64;
    if LAST.swap(us, Ordering::Relaxed) != us {
        let cap = crate::fps_cap::setting(start_cap());
        let cap = if cap.is_empty() {
            "unset"
        } else {
            cap.as_str()
        };
        let pace = if fps == crate::fps_cap::UNLOCKED_FPS {
            "no cap".to_string()
        } else {
            format!("{fps} fps")
        };
        let _ = writeln!(
            std::io::stderr(),
            "[fps] frame-rate cap {cap}: frames paced at {pace}, vblank {hz:.2} Hz{}",
            if set.is_some() {
                " (APH_VBLANK_HZ)"
            } else {
                ""
            }
        );
    }
    us
}

/// A capture owed for when play resumes ([`crate::mouse::decide`]). Only the host's event
/// thread asks, so relaxed ordering is enough.
static MOUSE_PENDING: AtomicBool = AtomicBool::new(false);
/// The next mouse motion after a capture is dropped: the cursor's jump into relative mode
/// would turn the camera.
static MOUSE_DROP_NEXT: AtomicBool = AtomicBool::new(false);

/// Whether the window takes or lets go of the mouse (rsx_host_ui.c): `why` is
/// [`crate::mouse::Why`] as a number, the rest the host's state as 0 or 1. Returns 1 to
/// capture, -1 to release, 0 to leave it.
#[unsafe(no_mangle)]
pub extern "C" fn aph_mouse_focus(
    why: i32,
    focused: i32,
    kbm: i32,
    host_menu: i32,
    in_play: i32,
    captured: i32,
) -> i32 {
    use crate::mouse::{Action, State, Why, decide};
    let s = State {
        focused: focused != 0,
        kbm: kbm != 0,
        host_menu: host_menu != 0,
        in_play: in_play != 0,
        captured: captured != 0,
    };
    let (action, pending) = decide(Why::from_c(why), s, MOUSE_PENDING.load(Ordering::Relaxed));
    MOUSE_PENDING.store(pending, Ordering::Relaxed);
    match action {
        Action::Capture => 1,
        Action::Release => -1,
        Action::Nothing => 0,
    }
}

/// The mouse was just captured: drop the next motion.
#[unsafe(no_mangle)]
pub extern "C" fn aph_mouse_captured() {
    MOUSE_DROP_NEXT.store(true, Ordering::Relaxed);
}

/// 1 to use this mouse motion for the camera, 0 for the one dropped after a capture.
#[unsafe(no_mangle)]
pub extern "C" fn aph_mouse_keep_motion() -> i32 {
    i32::from(!MOUSE_DROP_NEXT.swap(false, Ordering::Relaxed))
}

/// C representation of a connected display passed from SDL (`rsx_vulkan_backend.c` / `rsx_host_ui.c`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AphDisplayInfo {
    pub name: *const std::ffi::c_char,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub refresh_hz: i32,
}

/// C representation of a display mode (dimensions and refresh rate in milli-Hz).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AphDisplayMode {
    pub width: i32,
    pub height: i32,
    pub refresh_millihz: i32,
}

/// Converts a C array of [`AphDisplayInfo`] into owned [`crate::display::DisplayInfo`] values.
///
/// # Safety
/// When `count > 0`, `displays` must point to `count` valid [`AphDisplayInfo`] entries and each
/// non-null `name` must be a NUL-terminated string.
unsafe fn read_displays(
    displays: *const AphDisplayInfo,
    count: usize,
) -> Vec<crate::display::DisplayInfo> {
    if displays.is_null() || count == 0 {
        return Vec::new();
    }
    // SAFETY: caller's contract.
    let slice = unsafe { std::slice::from_raw_parts(displays, count) };
    slice
        .iter()
        .map(|d| {
            let name = if d.name.is_null() {
                String::new()
            } else {
                // SAFETY: caller guarantees non-null `name` is NUL-terminated.
                unsafe { std::ffi::CStr::from_ptr(d.name) }
                    .to_string_lossy()
                    .into_owned()
            };
            crate::display::DisplayInfo {
                name,
                bounds: crate::display::DisplayRect {
                    x: d.x,
                    y: d.y,
                    width: u32::try_from(d.width).unwrap_or(0),
                    height: u32::try_from(d.height).unwrap_or(0),
                },
                refresh_hz: u32::try_from(d.refresh_hz).unwrap_or(0),
            }
        })
        .collect()
}

/// Resolves `APH_MONITOR` (`saved`, or the `APH_MONITOR` environment variable when null) against
/// SDL's display list, returning the zero-based display index (falling back to `0` if missing).
///
/// # Safety
/// `saved` is null or a NUL-terminated string; when `count > 0`, `displays` points to `count`
/// valid entries; `out_fell_back` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_display_resolve(
    saved: *const std::ffi::c_char,
    displays: *const AphDisplayInfo,
    count: usize,
    out_fell_back: *mut i32,
) -> i32 {
    let text = if saved.is_null() {
        std::env::var("APH_MONITOR").unwrap_or_default()
    } else {
        // SAFETY: caller's contract.
        unsafe { std::ffi::CStr::from_ptr(saved) }
            .to_string_lossy()
            .into_owned()
    };
    // SAFETY: caller's contract.
    let list = unsafe { read_displays(displays, count) };
    let choice = crate::display::parse_monitor(&text);
    let res = crate::display::resolve_monitor(&choice, &list);
    if !out_fell_back.is_null() {
        // SAFETY: caller's contract.
        unsafe { *out_fell_back = i32::from(res.fell_back) };
    }
    i32::try_from(res.index).unwrap_or(0)
}

/// Formats the in-game menu label for `APH_MONITOR` into `out` (`out_len` bytes).
///
/// # Safety
/// `saved` is null or a NUL-terminated string; when `count > 0`, `displays` points to `count`
/// valid entries; `out` is null or points to `out_len` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_display_monitor_label(
    saved: *const std::ffi::c_char,
    displays: *const AphDisplayInfo,
    count: usize,
    out: *mut std::ffi::c_char,
    out_len: usize,
) {
    let text = if saved.is_null() {
        String::new()
    } else {
        // SAFETY: caller's contract.
        unsafe { std::ffi::CStr::from_ptr(saved) }
            .to_string_lossy()
            .into_owned()
    };
    // SAFETY: caller's contract.
    let list = unsafe { read_displays(displays, count) };
    let label = crate::display::monitor_label(&text, &list);
    // SAFETY: caller's contract.
    unsafe { write_c(&label, out, out_len) };
}

/// Steps the in-game `Monitor` choice by `dir` (`-1` or `+1`), writing the new `APH_MONITOR`
/// setting value into `out` (`out_len` bytes).
///
/// # Safety
/// `current` is null or a NUL-terminated string; when `count > 0`, `displays` points to `count`
/// valid entries; `out` is null or points to `out_len` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_display_monitor_next(
    current: *const std::ffi::c_char,
    dir: i32,
    displays: *const AphDisplayInfo,
    count: usize,
    out: *mut std::ffi::c_char,
    out_len: usize,
) {
    let text = if current.is_null() {
        String::new()
    } else {
        // SAFETY: caller's contract.
        unsafe { std::ffi::CStr::from_ptr(current) }
            .to_string_lossy()
            .into_owned()
    };
    // SAFETY: caller's contract.
    let list = unsafe { read_displays(displays, count) };
    let next = crate::display::next_monitor(&text, dir, &list);
    // SAFETY: caller's contract.
    unsafe { write_c(&next, out, out_len) };
}

/// Computes target window coordinates for `display` given `APH_DISPLAY_MODE` and `APH_WINDOW_SIZE`
/// (reading the environment variables when null).
///
/// # Safety
/// Non-null string pointers are NUL-terminated; `display` is null or points to a valid entry;
/// non-null output pointers are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_display_window_rect(
    display_mode: *const std::ffi::c_char,
    window_size: *const std::ffi::c_char,
    display: *const AphDisplayInfo,
    out_x: *mut i32,
    out_y: *mut i32,
    out_w: *mut i32,
    out_h: *mut i32,
) {
    let mode_text = if display_mode.is_null() {
        std::env::var("APH_DISPLAY_MODE").unwrap_or_default()
    } else {
        // SAFETY: caller's contract.
        unsafe { std::ffi::CStr::from_ptr(display_mode) }
            .to_string_lossy()
            .into_owned()
    };
    let size_text = if window_size.is_null() {
        std::env::var("APH_WINDOW_SIZE").unwrap_or_default()
    } else {
        // SAFETY: caller's contract.
        unsafe { std::ffi::CStr::from_ptr(window_size) }
            .to_string_lossy()
            .into_owned()
    };
    // SAFETY: caller's contract.
    let info = unsafe { read_displays(display, usize::from(!display.is_null())) }
        .into_iter()
        .next()
        .unwrap_or(crate::display::DisplayInfo {
            name: String::new(),
            bounds: crate::display::DisplayRect {
                x: 0,
                y: 0,
                width: crate::display::DEFAULT_WINDOW_SIZE.0,
                height: crate::display::DEFAULT_WINDOW_SIZE.1,
            },
            refresh_hz: 60,
        });
    let rect = crate::display::window_geometry(
        crate::display::parse_display_mode(&mode_text),
        &info,
        crate::display::parse_window_size(&size_text),
    );
    // SAFETY: caller's contract for each non-null output pointer.
    unsafe {
        if !out_x.is_null() {
            *out_x = rect.x;
        }
        if !out_y.is_null() {
            *out_y = rect.y;
        }
        if !out_w.is_null() {
            *out_w = i32::try_from(rect.width).unwrap_or(i32::MAX);
        }
        if !out_h.is_null() {
            *out_h = i32::try_from(rect.height).unwrap_or(i32::MAX);
        }
    }
}

/// Returns `1` when `APH_BEST_MODE` is enabled (`text`, or the environment variable when null).
///
/// # Safety
/// `text` is null or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_display_best_mode_enabled(text: *const std::ffi::c_char) -> i32 {
    let raw = if text.is_null() {
        std::env::var("APH_BEST_MODE").unwrap_or_default()
    } else {
        // SAFETY: caller's contract.
        unsafe { std::ffi::CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    };
    i32::from(crate::display::parse_best_mode(&raw))
}

/// Picks the best mode (highest refresh rate at native resolution) from `modes[0..count]`.
///
/// Returns `1` and writes `*out_best` when a mode better than `current` (if provided) exists;
/// `0` otherwise.
///
/// # Safety
/// When `count > 0`, `modes` points to `count` valid entries; `current` is null or valid;
/// `out_best` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_display_pick_best_mode(
    modes: *const AphDisplayMode,
    count: usize,
    current: *const AphDisplayMode,
    out_best: *mut AphDisplayMode,
) -> i32 {
    if modes.is_null() || count == 0 {
        return 0;
    }
    // SAFETY: caller's contract.
    let raw_modes = unsafe { std::slice::from_raw_parts(modes, count) };
    let converted: Vec<crate::display::DisplayMode> = raw_modes
        .iter()
        .map(|m| crate::display::DisplayMode {
            width: u32::try_from(m.width).unwrap_or(0),
            height: u32::try_from(m.height).unwrap_or(0),
            refresh_millihz: u32::try_from(m.refresh_millihz).unwrap_or(0),
        })
        .collect();
    let cur = if current.is_null() {
        None
    } else {
        // SAFETY: caller's contract.
        let m = unsafe { *current };
        Some(crate::display::DisplayMode {
            width: u32::try_from(m.width).unwrap_or(0),
            height: u32::try_from(m.height).unwrap_or(0),
            refresh_millihz: u32::try_from(m.refresh_millihz).unwrap_or(0),
        })
    };
    let Some(best) = crate::display::pick_best_mode(&converted, cur) else {
        return 0;
    };
    if !out_best.is_null() {
        // SAFETY: caller's contract.
        unsafe {
            *out_best = AphDisplayMode {
                width: i32::try_from(best.width).unwrap_or(i32::MAX),
                height: i32::try_from(best.height).unwrap_or(i32::MAX),
                refresh_millihz: i32::try_from(best.refresh_millihz).unwrap_or(i32::MAX),
            };
        }
    }
    1
}

/// Applies the platform-native best display mode for the display at `(x, y, width, height)` (or
/// `display_index`), remembering the previous mode so [`aph_display_restore_mode`] restores it on
/// exit.
///
/// Returns `1` if switched, `0` if already at the best mode, `-1` if unavailable or failed.
#[unsafe(no_mangle)]
pub extern "C" fn aph_display_apply_best_mode(
    display_index: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> i32 {
    let idx = usize::try_from(display_index).unwrap_or(0);
    let bounds = crate::display::DisplayRect {
        x,
        y,
        width: u32::try_from(width).unwrap_or(0),
        height: u32::try_from(height).unwrap_or(0),
    };
    let res = std::panic::catch_unwind(|| crate::display::apply_best_mode(idx, bounds));
    match res {
        Ok(crate::display::BestModeApply::Switched) => 1,
        Ok(crate::display::BestModeApply::AlreadyBest) => 0,
        Ok(crate::display::BestModeApply::Unavailable) | Err(_) => -1,
    }
}

/// Restores the display mode saved by [`aph_display_apply_best_mode`], if any. Idempotent.
#[unsafe(no_mangle)]
pub extern "C" fn aph_display_restore_mode() {
    let _ = std::panic::catch_unwind(crate::display::restore_display_mode);
}
/// Aim assist setting from `settings.txt` ([`crate::aim::menu_parse`]): -1 Auto, 0 Off, 100..=300.
///
/// # Safety
/// `text` is null or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_aim_assist_parse(text: *const std::ffi::c_char) -> i32 {
    if text.is_null() {
        return crate::aim::AUTO;
    }
    // SAFETY: the caller's contract.
    crate::aim::menu_parse(&unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy())
}

/// How `settings.txt` spells an Aim assist value (`""` for Auto, `"0"` for Off, else percent).
///
/// # Safety
/// `out` is null or points to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_aim_assist_setting(val: i32, out: *mut std::ffi::c_char, n: usize) {
    // SAFETY: the caller's contract.
    unsafe { write_c(&crate::aim::menu_setting(val), out, n) }
}

/// Next Aim assist choice in the in-game Settings menu.
#[unsafe(no_mangle)]
pub extern "C" fn aph_aim_assist_next(val: i32, dir: i32) -> i32 {
    crate::aim::menu_next(val, dir)
}

/// Display text for an Aim assist value in the in-game Settings menu.
///
/// # Safety
/// `out` is null or points to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_aim_assist_label(val: i32, out: *mut std::ffi::c_char, n: usize) {
    // SAFETY: the caller's contract.
    unsafe { write_c(&crate::aim::menu_label(val), out, n) }
}

/// Current live Aim assist value (`AUTO`, `0`, or `100..=300`).
#[unsafe(no_mangle)]
pub extern "C" fn aph_aim_assist_get() -> i32 {
    crate::aim::live_get()
}

/// Updates the live Aim assist setting immediately (applied to weapon slots on the next frame).
#[unsafe(no_mangle)]
pub extern "C" fn aph_aim_assist_set(val: i32) {
    crate::aim::live_set(val);
}

/// Long-range shots setting from `settings.txt` (1 = On by default, 0 = Off).
///
/// # Safety
/// `text` is null or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_long_range_shots_parse(text: *const std::ffi::c_char) -> i32 {
    if text.is_null() {
        return 1;
    }
    // SAFETY: the caller's contract.
    let s = unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy();
    i32::from(crate::weapon_range::enabled_from(Some(&s)))
}

/// Display text for Long-range shots in the in-game Settings menu.
///
/// # Safety
/// `out` is null or points to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_long_range_shots_label(on: i32, out: *mut std::ffi::c_char, n: usize) {
    // SAFETY: the caller's contract.
    unsafe { write_c(if on != 0 { "On" } else { "Off" }, out, n) }
}
