//! Display selection (`APH_MONITOR`) and best display mode (`APH_BEST_MODE`) logic.
//!
//! Resolves a saved monitor choice against the host's connected displays (falling back to the main
//! display when disconnected), computes window/borderless/fullscreen placement on that display,
//! selects the highest refresh rate at native resolution for displays that advertise a lower
//! preferred mode (for example a 4K 120 Hz projector that defaults to 1080p60), and handles
//! platform display-mode switching and restoration on exit.

use std::sync::Mutex;

/// Default label shown when the game follows the OS's primary display.
pub const MAIN_DISPLAY_LABEL: &str = "Main display";

/// Default windowed dimensions when `APH_WINDOW_SIZE` is unset or invalid.
pub const DEFAULT_WINDOW_SIZE: (u32, u32) = (1280, 720);

/// Tolerance in milli-Hz below which two refresh rates are treated as equivalent
/// (for example 59.94 Hz vs 60.00 Hz, or 119.88 Hz vs 120.00 Hz).
const REFRESH_TOLERANCE_MILLIHZ: u32 = 500;

/// Position and size of a display or window in display coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// A connected display as reported by SDL or the OS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayInfo {
    pub name: String,
    pub bounds: DisplayRect,
    pub refresh_hz: u32,
}

/// One supported display mode (pixel dimensions and refresh rate in milli-Hz).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    /// Refresh rate in milli-Hz (for example `120_000` for 120 Hz, `59_940` for 59.94 Hz).
    pub refresh_millihz: u32,
}

impl DisplayMode {
    /// Creates a mode from pixel dimensions and an integer refresh rate in Hz.
    #[must_use]
    pub const fn from_hz(width: u32, height: u32, refresh_hz: u32) -> Self {
        Self {
            width,
            height,
            refresh_millihz: refresh_hz.saturating_mul(1000),
        }
    }

    /// Total pixel count of this mode.
    #[must_use]
    pub fn pixels(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// How the game window is presented (`APH_DISPLAY_MODE`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisplayModeKind {
    #[default]
    Windowed,
    Borderless,
    Fullscreen,
}

/// Parsed `APH_MONITOR` setting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MonitorChoice {
    /// Follow the OS's primary display (index 0).
    #[default]
    Main,
    /// Explicit zero-based display index (for hand-edited `APH_MONITOR=1`).
    Index(usize),
    /// Saved display name (with optional `[N]` disambiguation for duplicate monitor models).
    Named(String),
}

/// Result of resolving a [`MonitorChoice`] against the currently connected displays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorResolution {
    /// Zero-based index into the connected display list (`0` when empty or fell back).
    pub index: usize,
    /// `true` when a non-main saved monitor could not be found and fell back to the main display.
    pub fell_back: bool,
}

/// Parses `APH_DISPLAY_MODE` (`windowed`, `borderless`, `fullscreen`).
#[must_use]
pub fn parse_display_mode(text: &str) -> DisplayModeKind {
    let trimmed = text.trim();
    if trimmed.eq_ignore_ascii_case("borderless") {
        DisplayModeKind::Borderless
    } else if trimmed.eq_ignore_ascii_case("fullscreen")
        || trimmed.eq_ignore_ascii_case("exclusive")
    {
        DisplayModeKind::Fullscreen
    } else {
        DisplayModeKind::Windowed
    }
}

/// Parses `APH_WINDOW_SIZE` (for example `"1920x1080"` or `"2560 x 1440"`).
#[must_use]
pub fn parse_window_size(text: &str) -> Option<(u32, u32)> {
    let trimmed = text.trim();
    let (w_str, h_str) = trimmed
        .split_once('x')
        .or_else(|| trimmed.split_once('X'))?;
    let w = w_str.trim().parse::<u32>().ok()?;
    let h = h_str.trim().parse::<u32>().ok()?;
    if (320..=16_384).contains(&w) && (200..=16_384).contains(&h) {
        Some((w, h))
    } else {
        None
    }
}

/// Parses `APH_MONITOR` from `settings.txt` or the environment.
///
/// Empty values and `"main"`, `"main display"`, `"default"`, `"primary"`, or `"0"` select the
/// main display. Positive decimal integers select that zero-based index; any other string matches
/// a display by its saved name.
#[must_use]
pub fn parse_monitor(text: &str) -> MonitorChoice {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("main")
        || trimmed.eq_ignore_ascii_case(MAIN_DISPLAY_LABEL)
        || trimmed.eq_ignore_ascii_case("default")
        || trimmed.eq_ignore_ascii_case("primary")
    {
        return MonitorChoice::Main;
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit())
        && let Ok(index) = trimmed.parse::<usize>()
    {
        return if index == 0 {
            MonitorChoice::Main
        } else {
            MonitorChoice::Index(index)
        };
    }
    MonitorChoice::Named(trimmed.to_owned())
}

/// Parses `APH_BEST_MODE` (`1`, `on`, `true`, `yes` enable; anything else disables).
#[must_use]
pub fn parse_best_mode(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed == "1"
        || trimmed.eq_ignore_ascii_case("on")
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("yes")
}

/// Returns whether best-mode switching applies for the given display mode.
///
/// Best-mode switching is only offered for borderless and exclusive fullscreen.
#[must_use]
pub const fn should_use_best_mode(enabled: bool, display_mode: DisplayModeKind) -> bool {
    enabled
        && matches!(
            display_mode,
            DisplayModeKind::Borderless | DisplayModeKind::Fullscreen
        )
}

/// Normalized base name for display `index`.
fn base_display_name(display: &DisplayInfo, index: usize) -> String {
    let trimmed = display.name.trim();
    if trimmed.is_empty() {
        format!("Display {}", index + 1)
    } else {
        trimmed.to_owned()
    }
}

/// Canonical saved `APH_MONITOR` key for display `index` in `displays`.
///
/// When multiple connected displays share the same name (for example two identical monitors),
/// each gets a `[N]` suffix (`"DELL U2723QE [1]"`, `"DELL U2723QE [2]"`) so neither collides
/// and `settings.txt` comment stripping never truncates the value.
#[must_use]
pub fn saved_key_for_display(index: usize, displays: &[DisplayInfo]) -> String {
    let Some(display) = displays.get(index) else {
        return String::new();
    };
    let name = base_display_name(display, index);
    let total_same = displays
        .iter()
        .enumerate()
        .filter(|(i, d)| base_display_name(d, *i).eq_ignore_ascii_case(&name))
        .count();
    if total_same <= 1 {
        return name;
    }
    let occurrence = displays
        .iter()
        .enumerate()
        .take(index + 1)
        .filter(|(i, d)| base_display_name(d, *i).eq_ignore_ascii_case(&name))
        .count();
    format!("{name} [{occurrence}]")
}

/// Formats a connected display's UI label (`"Name (3840x2160)"`).
#[must_use]
pub fn display_label(index: usize, displays: &[DisplayInfo]) -> String {
    let Some(display) = displays.get(index) else {
        return MAIN_DISPLAY_LABEL.to_owned();
    };
    let key = saved_key_for_display(index, displays);
    if display.bounds.width > 0 && display.bounds.height > 0 {
        format!("{key} ({}x{})", display.bounds.width, display.bounds.height)
    } else {
        key
    }
}

/// Strips a trailing ` (WxH)` resolution suffix if a user pasted a UI label into `settings.txt`.
fn strip_resolution_suffix(name: &str) -> Option<&str> {
    let without_close = name.strip_suffix(')')?;
    let (prefix, dims) = without_close.rsplit_once(" (")?;
    parse_window_size(dims).map(|_| prefix.trim_end())
}

/// Normalizes a `#N` duplicate suffix to `[N]` if written by hand.
fn normalize_hash_suffix(name: &str) -> Option<String> {
    let (prefix, num) = name.rsplit_once(" #")?;
    if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) {
        Some(format!("{} [{num}]", prefix.trim_end()))
    } else {
        None
    }
}

/// Matches a named monitor query against connected displays.
fn find_named_display(query: &str, displays: &[DisplayInfo]) -> Option<usize> {
    let keys: Vec<String> = (0..displays.len())
        .map(|i| saved_key_for_display(i, displays))
        .collect();

    let match_key = |needle: &str| -> Option<usize> {
        keys.iter()
            .position(|k| k == needle)
            .or_else(|| keys.iter().position(|k| k.eq_ignore_ascii_case(needle)))
    };

    if let Some(idx) = match_key(query) {
        return Some(idx);
    }
    if let Some(normalized) = normalize_hash_suffix(query)
        && let Some(idx) = match_key(&normalized)
    {
        return Some(idx);
    }
    if let Some(stripped) = strip_resolution_suffix(query) {
        if let Some(idx) = match_key(stripped) {
            return Some(idx);
        }
        if let Some(normalized) = normalize_hash_suffix(stripped)
            && let Some(idx) = match_key(&normalized)
        {
            return Some(idx);
        }
    }
    // If a display had duplicates previously saved as "Name [1]" and now only one is attached,
    // match its base name cleanly.
    if let Some(base) = query.strip_suffix(" [1]")
        && let Some(idx) = match_key(base)
    {
        return Some(idx);
    }
    None
}

/// Resolves a saved `APH_MONITOR` choice against the connected display list.
///
/// Always falls back to index `0` (Main display) if the saved display is missing or no displays
/// are reported.
#[must_use]
pub fn resolve_monitor(choice: &MonitorChoice, displays: &[DisplayInfo]) -> MonitorResolution {
    if displays.is_empty() {
        return MonitorResolution {
            index: 0,
            fell_back: !matches!(choice, MonitorChoice::Main),
        };
    }
    match choice {
        MonitorChoice::Main => MonitorResolution {
            index: 0,
            fell_back: false,
        },
        MonitorChoice::Index(idx) => {
            if *idx < displays.len() {
                MonitorResolution {
                    index: *idx,
                    fell_back: false,
                }
            } else {
                MonitorResolution {
                    index: 0,
                    fell_back: true,
                }
            }
        }
        MonitorChoice::Named(name) => find_named_display(name, displays).map_or(
            MonitorResolution {
                index: 0,
                fell_back: true,
            },
            |index| MonitorResolution {
                index,
                fell_back: false,
            },
        ),
    }
}

/// Builds the full list of `(setting_value, ui_label)` choices for a Settings menu.
///
/// Always starts with `("", "Main display")`, followed by every connected display with its name
/// and resolution.
#[must_use]
pub fn monitor_choices(displays: &[DisplayInfo]) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(displays.len() + 1);
    out.push((String::new(), MAIN_DISPLAY_LABEL.to_owned()));
    for i in 0..displays.len() {
        out.push((
            saved_key_for_display(i, displays),
            display_label(i, displays),
        ));
    }
    out
}

/// Formats the UI label for the current `APH_MONITOR` value in the in-game menu.
#[must_use]
pub fn monitor_label(saved: &str, displays: &[DisplayInfo]) -> String {
    let choice = parse_monitor(saved);
    match choice {
        MonitorChoice::Main => MAIN_DISPLAY_LABEL.to_owned(),
        MonitorChoice::Index(idx) => {
            if idx < displays.len() {
                display_label(idx, displays)
            } else {
                format!("Display {} (not connected)", idx + 1)
            }
        }
        MonitorChoice::Named(ref name) => find_named_display(name, displays).map_or_else(
            || format!("{name} (not connected)"),
            |idx| display_label(idx, displays),
        ),
    }
}

/// Returns the next `APH_MONITOR` setting value when stepping `dir` (`-1` or `+1`) in a menu.
#[must_use]
pub fn next_monitor(current: &str, dir: i32, displays: &[DisplayInfo]) -> String {
    let choices = monitor_choices(displays);
    if choices.len() <= 1 {
        return String::new();
    }
    let choice = parse_monitor(current);
    let current_pos = match choice {
        MonitorChoice::Main => Some(0),
        MonitorChoice::Index(idx) if idx < displays.len() => Some(idx + 1),
        MonitorChoice::Named(ref name) => find_named_display(name, displays).map(|idx| idx + 1),
        MonitorChoice::Index(_) => None,
    };
    let step = dir.signum();
    let next_pos = match current_pos {
        Some(pos) => {
            let len = choices.len();
            if step < 0 {
                (pos + len - 1) % len
            } else {
                (pos + 1) % len
            }
        }
        None => {
            if step < 0 {
                choices.len() - 1
            } else {
                0
            }
        }
    };
    choices[next_pos].0.clone()
}

/// Computes the target window position and dimensions for `display`.
///
/// Borderless and exclusive fullscreen always use `display.bounds` verbatim. Windowed mode
/// centers `window_size` (or [`DEFAULT_WINDOW_SIZE`]), clamped to `display.bounds`, on `display`.
#[must_use]
pub fn window_geometry(
    mode: DisplayModeKind,
    display: &DisplayInfo,
    window_size: Option<(u32, u32)>,
) -> DisplayRect {
    let b = display.bounds;
    match mode {
        DisplayModeKind::Borderless | DisplayModeKind::Fullscreen => b,
        DisplayModeKind::Windowed => {
            let (req_w, req_h) = window_size.unwrap_or(DEFAULT_WINDOW_SIZE);
            let width = if b.width > 0 {
                req_w.min(b.width)
            } else {
                req_w
            };
            let height = if b.height > 0 {
                req_h.min(b.height)
            } else {
                req_h
            };
            let dx = i32::try_from(b.width.saturating_sub(width) / 2).unwrap_or(0);
            let dy = i32::try_from(b.height.saturating_sub(height) / 2).unwrap_or(0);
            DisplayRect {
                x: b.x.saturating_add(dx),
                y: b.y.saturating_add(dy),
                width,
                height,
            }
        }
    }
}

/// Picks the display's best mode: highest refresh rate at the display's native (largest pixel
/// area) resolution.
///
/// Returns `None` if `modes` contains no valid mode, or if `current` already matches the best
/// resolution and is within 0.5 Hz of the highest refresh rate (or if the candidate's refresh rate
/// is unknown/`0` at the same resolution).
#[must_use]
pub fn pick_best_mode(modes: &[DisplayMode], current: Option<DisplayMode>) -> Option<DisplayMode> {
    let best = modes
        .iter()
        .copied()
        .filter(|m| m.width > 0 && m.height > 0)
        .max_by_key(|m| (m.pixels(), m.width, m.height, m.refresh_millihz))?;

    if let Some(cur) = current
        && cur.width == best.width
        && cur.height == best.height
        && (best.refresh_millihz == 0
            || best.refresh_millihz
                <= cur
                    .refresh_millihz
                    .saturating_add(REFRESH_TOLERANCE_MILLIHZ))
    {
        return None;
    }

    Some(best)
}

/// Converts a floating-point refresh rate in Hz into milli-Hz, returning `0` when invalid.
#[cfg(any(target_os = "macos", test))]
#[must_use]
fn hz_to_millihz(hz: f64) -> u32 {
    if !hz.is_finite() || hz <= 0.0 || hz > 10_000.0 {
        return 0;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (hz * 1000.0).round() as u32
    }
}

/// Outcome of attempting a platform-native best-mode switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BestModeApply {
    /// Switched the display to a better mode and saved the previous mode for restoration.
    Switched,
    /// Display was already at its best mode; no change made.
    AlreadyBest,
    /// Platform-native switching is not handled here (caller may use SDL) or failed.
    Unavailable,
}

static MODE_LOCK: Mutex<Option<platform::SavedMode>> = Mutex::new(None);

/// Switches the display covering `bounds` (or `display_index` as fallback) to its highest
/// refresh rate at native resolution, saving the previous mode so [`restore_display_mode`] can
/// put it back on exit.
///
/// Safe to call repeatedly: if a different display was switched earlier, its mode is restored
/// first.
#[must_use]
pub fn apply_best_mode(display_index: usize, bounds: DisplayRect) -> BestModeApply {
    let Ok(mut guard) = MODE_LOCK.lock() else {
        return BestModeApply::Unavailable;
    };
    if let Some(prev) = guard.take() {
        platform::restore(prev);
    }
    match platform::apply_best(display_index, bounds) {
        platform::ApplyResult::Switched(saved) => {
            *guard = Some(saved);
            BestModeApply::Switched
        }
        platform::ApplyResult::AlreadyBest => BestModeApply::AlreadyBest,
        platform::ApplyResult::Unavailable => BestModeApply::Unavailable,
    }
}

/// Restores the display mode saved by [`apply_best_mode`], if any. Idempotent and safe on exit.
pub fn restore_display_mode() {
    let Ok(mut guard) = MODE_LOCK.lock() else {
        return;
    };
    if let Some(prev) = guard.take() {
        platform::restore(prev);
    }
}

#[cfg(any(target_os = "macos", windows))]
pub use platform::main_mode;

#[cfg(target_os = "macos")]
mod platform {
    use super::{DisplayMode, DisplayRect, hz_to_millihz, pick_best_mode};
    use std::ffi::c_void;

    type CGDirectDisplayID = u32;
    type CGError = i32;
    type CFIndex = isize;
    type CGDisplayModeRef = *mut c_void;
    type CFArrayRef = *const c_void;
    type CFDictionaryRef = *const c_void;

    const K_CG_ERROR_SUCCESS: CGError = 0;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> CGDirectDisplayID;
        fn CGGetActiveDisplayList(
            max_displays: u32,
            active_displays: *mut CGDirectDisplayID,
            display_count: *mut u32,
        ) -> CGError;
        fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
        fn CGDisplayCopyDisplayMode(display: CGDirectDisplayID) -> CGDisplayModeRef;
        fn CGDisplayCopyAllDisplayModes(
            display: CGDirectDisplayID,
            options: CFDictionaryRef,
        ) -> CFArrayRef;
        fn CGDisplaySetDisplayMode(
            display: CGDirectDisplayID,
            mode: CGDisplayModeRef,
            options: CFDictionaryRef,
        ) -> CGError;
        fn CGDisplayModeGetWidth(mode: CGDisplayModeRef) -> usize;
        fn CGDisplayModeGetHeight(mode: CGDisplayModeRef) -> usize;
        fn CGDisplayModeGetPixelWidth(mode: CGDisplayModeRef) -> usize;
        fn CGDisplayModeGetPixelHeight(mode: CGDisplayModeRef) -> usize;
        fn CGDisplayModeGetRefreshRate(mode: CGDisplayModeRef) -> f64;
        fn CGDisplayModeIsUsableForDesktopGUI(mode: CGDisplayModeRef) -> bool;
        fn CGDisplayModeRelease(mode: CGDisplayModeRef);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    pub struct SavedMode {
        display: CGDirectDisplayID,
        mode: CGDisplayModeRef,
    }

    // SAFETY: `CGDisplayModeRef` is an immutable CoreFoundation mode object retained exclusively
    // by `SavedMode` and only passed back to CoreGraphics under `MODE_LOCK`.
    unsafe impl Send for SavedMode {}

    pub enum ApplyResult {
        Switched(SavedMode),
        AlreadyBest,
        Unavailable,
    }

    fn mode_of(mode: CGDisplayModeRef) -> DisplayMode {
        // SAFETY: `mode` is a non-null `CGDisplayModeRef` owned by the caller or its array.
        unsafe {
            let pw = u32::try_from(CGDisplayModeGetPixelWidth(mode)).unwrap_or(0);
            let ph = u32::try_from(CGDisplayModeGetPixelHeight(mode)).unwrap_or(0);
            let lw = u32::try_from(CGDisplayModeGetWidth(mode)).unwrap_or(0);
            let lh = u32::try_from(CGDisplayModeGetHeight(mode)).unwrap_or(0);
            let (width, height) = if pw > 0 && ph > 0 { (pw, ph) } else { (lw, lh) };
            let refresh_millihz = hz_to_millihz(CGDisplayModeGetRefreshRate(mode));
            DisplayMode {
                width,
                height,
                refresh_millihz,
            }
        }
    }

    fn find_cg_display(display_index: usize, bounds: DisplayRect) -> CGDirectDisplayID {
        let mut ids = [0 as CGDirectDisplayID; 32];
        let mut count: u32 = 0;
        // SAFETY: `ids` has capacity 32 matching the `max_displays` argument.
        let ok = unsafe { CGGetActiveDisplayList(32, ids.as_mut_ptr(), &raw mut count) }
            == K_CG_ERROR_SUCCESS;
        let len = if ok {
            usize::try_from(count).unwrap_or(0).min(ids.len())
        } else {
            0
        };
        if bounds.width > 0 && bounds.height > 0 {
            for &id in &ids[..len] {
                // SAFETY: `id` is an active display ID from `CGGetActiveDisplayList`.
                let r = unsafe { CGDisplayBounds(id) };
                #[allow(clippy::cast_possible_truncation)]
                let rx = r.origin.x.round() as i32;
                #[allow(clippy::cast_possible_truncation)]
                let ry = r.origin.y.round() as i32;
                if rx == bounds.x && ry == bounds.y {
                    return id;
                }
            }
        }
        if let Some(&id) = ids[..len].get(display_index) {
            return id;
        }
        // SAFETY: always valid to query the main display ID.
        unsafe { CGMainDisplayID() }
    }

    /// The main screen's height in real pixels and its refresh rate (0: not said).
    pub fn main_mode() -> Option<(u32, u32)> {
        // SAFETY: the main display's mode, a reference of our own that goes again.
        unsafe {
            let mode = CGDisplayCopyDisplayMode(CGMainDisplayID());
            if mode.is_null() {
                return None;
            }
            let height = CGDisplayModeGetPixelHeight(mode);
            let hz = CGDisplayModeGetRefreshRate(mode);
            CGDisplayModeRelease(mode);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let hz = hz.round() as u32;
            Some((u32::try_from(height).ok()?, hz))
        }
    }

    pub fn apply_best(display_index: usize, bounds: DisplayRect) -> ApplyResult {
        let display = find_cg_display(display_index, bounds);
        // SAFETY: `display` is a valid `CGDirectDisplayID`.
        let prev = unsafe { CGDisplayCopyDisplayMode(display) };
        if prev.is_null() {
            return ApplyResult::Unavailable;
        }
        let current = mode_of(prev);

        // SAFETY: passing NULL options enumerates standard modes for `display`.
        let list = unsafe { CGDisplayCopyAllDisplayModes(display, std::ptr::null()) };
        if list.is_null() {
            // SAFETY: `prev` was retained by `CGDisplayCopyDisplayMode`.
            unsafe { CGDisplayModeRelease(prev) };
            return ApplyResult::Unavailable;
        }

        let mut candidates: Vec<(CGDisplayModeRef, DisplayMode, bool, usize)> = Vec::new();
        // SAFETY: `list` is a non-null `CFArrayRef` of `CGDisplayModeRef`.
        let n = unsafe { CFArrayGetCount(list) };
        for i in 0..n {
            // SAFETY: `0 <= i < n`.
            let m = unsafe { CFArrayGetValueAtIndex(list, i) }.cast_mut();
            if m.is_null() {
                continue;
            }
            // SAFETY: `m` is a valid element of `list`.
            let usable = unsafe { CGDisplayModeIsUsableForDesktopGUI(m) };
            // SAFETY: `m` is a valid element of `list`.
            let logical_w = unsafe { CGDisplayModeGetWidth(m) };
            candidates.push((m, mode_of(m), usable, logical_w));
        }

        let any_usable = candidates.iter().any(|c| c.2);
        let filtered: Vec<DisplayMode> = candidates
            .iter()
            .filter(|c| !any_usable || c.2)
            .map(|c| c.1)
            .collect();

        let Some(best) = pick_best_mode(&filtered, Some(current)) else {
            // SAFETY: release both CoreFoundation objects we own.
            unsafe {
                CFRelease(list);
                CGDisplayModeRelease(prev);
            }
            return ApplyResult::AlreadyBest;
        };

        // Pick the matching `CGDisplayModeRef` (prefer desktop-usable and largest logical width).
        let chosen = candidates
            .iter()
            .filter(|c| (!any_usable || c.2) && c.1 == best)
            .max_by_key(|c| (c.2, c.3))
            .map(|c| c.0);

        let result = if let Some(target) = chosen {
            // SAFETY: `target` is valid while `list` is alive.
            let err = unsafe { CGDisplaySetDisplayMode(display, target, std::ptr::null()) };
            if err == K_CG_ERROR_SUCCESS {
                eprintln!(
                    "[display] best mode: switched to {}x{}@{:.2} Hz (was {}x{}@{:.2} Hz)",
                    best.width,
                    best.height,
                    f64::from(best.refresh_millihz) / 1000.0,
                    current.width,
                    current.height,
                    f64::from(current.refresh_millihz) / 1000.0,
                );
                ApplyResult::Switched(SavedMode {
                    display,
                    mode: prev,
                })
            } else {
                eprintln!("[display] best mode: CGDisplaySetDisplayMode failed ({err})");
                // SAFETY: `prev` is no longer kept.
                unsafe { CGDisplayModeRelease(prev) };
                ApplyResult::Unavailable
            }
        } else {
            // SAFETY: `prev` is no longer kept.
            unsafe { CGDisplayModeRelease(prev) };
            ApplyResult::Unavailable
        };

        // SAFETY: `list` is no longer referenced after `CGDisplaySetDisplayMode`.
        unsafe { CFRelease(list) };
        result
    }

    pub fn restore(saved: SavedMode) {
        // SAFETY: `saved.mode` was retained by `CGDisplayCopyDisplayMode`.
        let err = unsafe { CGDisplaySetDisplayMode(saved.display, saved.mode, std::ptr::null()) };
        if err != K_CG_ERROR_SUCCESS {
            eprintln!("[display] best mode: failed to restore display mode ({err})");
        }
        // SAFETY: release our retained copy of the previous mode.
        unsafe { CGDisplayModeRelease(saved.mode) };
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::{DisplayMode, DisplayRect, pick_best_mode};
    use std::ffi::c_void;
    use std::mem::size_of;

    const ENUM_CURRENT_SETTINGS: u32 = u32::MAX;
    const CDS_FULLSCREEN: u32 = 0x0000_0004;
    const DISP_CHANGE_SUCCESSFUL: i32 = 0;
    const DM_BITSPERPEL: u32 = 0x0004_0000;
    const DM_PELSWIDTH: u32 = 0x0008_0000;
    const DM_PELSHEIGHT: u32 = 0x0010_0000;
    const DM_DISPLAYFLAGS: u32 = 0x0020_0000;
    const DM_DISPLAYFREQUENCY: u32 = 0x0040_0000;
    const DM_INTERLACED: u32 = 0x0000_0002;
    const MONITOR_DEFAULTTOPRIMARY: u32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MonitorInfoExW {
        cb_size: u32,
        rc_monitor: Rect,
        rc_work: Rect,
        dw_flags: u32,
        sz_device: [u16; 32],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct DevModeW {
        device_name: [u16; 32],
        spec_version: u16,
        driver_version: u16,
        size: u16,
        driver_extra: u16,
        fields: u32,
        position_x: i32,
        position_y: i32,
        display_orientation: u32,
        display_fixed_output: u32,
        color: i16,
        duplex: i16,
        y_resolution: i16,
        tt_option: i16,
        collate: i16,
        form_name: [u16; 32],
        log_pixels: u16,
        bits_per_pel: u32,
        pels_width: u32,
        pels_height: u32,
        display_flags: u32,
        display_frequency: u32,
        icm_method: u32,
        icm_intent: u32,
        media_type: u32,
        dither_type: u32,
        reserved1: u32,
        reserved2: u32,
        panning_width: u32,
        panning_height: u32,
    }

    const _: () = assert!(size_of::<MonitorInfoExW>() == 104);
    const _: () = assert!(size_of::<DevModeW>() == 220);

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MonitorFromRect(lprc: *const Rect, dw_flags: u32) -> *mut c_void;
        fn GetMonitorInfoW(h_monitor: *mut c_void, lpmi: *mut MonitorInfoExW) -> i32;
        fn EnumDisplaySettingsExW(
            lpsz_device_name: *const u16,
            i_mode_num: u32,
            lp_dev_mode: *mut DevModeW,
            dw_flags: u32,
        ) -> i32;
        fn ChangeDisplaySettingsExW(
            lpsz_device_name: *const u16,
            lp_dev_mode: *mut DevModeW,
            hwnd: *mut c_void,
            dwflags: u32,
            lparam: *mut c_void,
        ) -> i32;
    }

    pub struct SavedMode {
        device: [u16; 32],
        prev: DevModeW,
    }

    #[allow(
        clippy::large_enum_variant,
        reason = "one value per display-mode switch, kept until it is restored"
    )]
    pub enum ApplyResult {
        Switched(SavedMode),
        AlreadyBest,
        Unavailable,
    }

    fn zero_devmode() -> DevModeW {
        // SAFETY: `DevModeW` is a plain-old-data C struct where all-zeroes is valid.
        let mut dm: DevModeW = unsafe { std::mem::zeroed() };
        dm.size = u16::try_from(size_of::<DevModeW>()).unwrap_or(220);
        dm
    }

    fn device_for_bounds(bounds: DisplayRect) -> Option<[u16; 32]> {
        let right = bounds
            .x
            .saturating_add(i32::try_from(bounds.width.max(1)).unwrap_or(1));
        let bottom = bounds
            .y
            .saturating_add(i32::try_from(bounds.height.max(1)).unwrap_or(1));
        let rect = Rect {
            left: bounds.x,
            top: bounds.y,
            right,
            bottom,
        };
        // SAFETY: `rect` is a valid `RECT` on the stack.
        let hmon = unsafe { MonitorFromRect(&raw const rect, MONITOR_DEFAULTTOPRIMARY) };
        if hmon.is_null() {
            return None;
        }
        // SAFETY: `MonitorInfoExW` is POD; `cb_size` is initialized to its exact size.
        let mut info: MonitorInfoExW = unsafe { std::mem::zeroed() };
        info.cb_size = u32::try_from(size_of::<MonitorInfoExW>()).unwrap_or(104);
        // SAFETY: `hmon` is non-null and `info.cb_size` matches `MONITORINFOEXW`.
        if unsafe { GetMonitorInfoW(hmon, &raw mut info) } == 0 {
            return None;
        }
        Some(info.sz_device)
    }

    /// The main screen's height in real pixels and its refresh rate (0: not said).
    pub fn main_mode() -> Option<(u32, u32)> {
        let mut now = zero_devmode();
        // SAFETY: no name is the main screen; the structure's size is set.
        let ok = unsafe {
            EnumDisplaySettingsExW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &raw mut now, 0)
        };
        (ok != 0).then_some((now.pels_height, now.display_frequency))
    }

    pub fn apply_best(_display_index: usize, bounds: DisplayRect) -> ApplyResult {
        let Some(device) = device_for_bounds(bounds) else {
            return ApplyResult::Unavailable;
        };
        let mut prev = zero_devmode();
        // SAFETY: `device` is NUL-terminated UTF-16 from `GetMonitorInfoW`.
        if unsafe {
            EnumDisplaySettingsExW(device.as_ptr(), ENUM_CURRENT_SETTINGS, &raw mut prev, 0)
        } == 0
        {
            return ApplyResult::Unavailable;
        }
        let current =
            DisplayMode::from_hz(prev.pels_width, prev.pels_height, prev.display_frequency);
        let want_bpp = prev.bits_per_pel.max(32);

        let mut modes = Vec::new();
        let mut idx = 0u32;
        loop {
            let mut dm = zero_devmode();
            // SAFETY: enumerates supported modes until `EnumDisplaySettingsExW` returns 0.
            if unsafe { EnumDisplaySettingsExW(device.as_ptr(), idx, &raw mut dm, 0) } == 0 {
                break;
            }
            idx = idx.saturating_add(1);
            if dm.bits_per_pel != want_bpp {
                continue;
            }
            if (dm.fields & DM_DISPLAYFLAGS) != 0 && (dm.display_flags & DM_INTERLACED) != 0 {
                continue;
            }
            modes.push(DisplayMode::from_hz(
                dm.pels_width,
                dm.pels_height,
                dm.display_frequency,
            ));
        }

        let Some(best) = pick_best_mode(&modes, Some(current)) else {
            return ApplyResult::AlreadyBest;
        };

        let mut target = prev;
        target.pels_width = best.width;
        target.pels_height = best.height;
        target.bits_per_pel = want_bpp;
        target.display_frequency = best.refresh_millihz / 1000;
        target.fields = DM_BITSPERPEL | DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;

        // SAFETY: `device` is NUL-terminated and `target.dm_size` is valid.
        let r = unsafe {
            ChangeDisplaySettingsExW(
                device.as_ptr(),
                &raw mut target,
                std::ptr::null_mut(),
                CDS_FULLSCREEN,
                std::ptr::null_mut(),
            )
        };
        if r == DISP_CHANGE_SUCCESSFUL {
            eprintln!(
                "[display] best mode: switched to {}x{}@{} Hz (was {}x{}@{} Hz)",
                best.width,
                best.height,
                best.refresh_millihz / 1000,
                current.width,
                current.height,
                current.refresh_millihz / 1000,
            );
            ApplyResult::Switched(SavedMode { device, prev })
        } else {
            eprintln!("[display] best mode: ChangeDisplaySettingsExW failed ({r})");
            ApplyResult::Unavailable
        }
    }

    pub fn restore(mut saved: SavedMode) {
        // SAFETY: restores the previously saved `DEVMODEW` for the same display device.
        let r = unsafe {
            ChangeDisplaySettingsExW(
                saved.device.as_ptr(),
                &raw mut saved.prev,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
            )
        };
        if r != DISP_CHANGE_SUCCESSFUL {
            eprintln!("[display] best mode: failed to restore display mode ({r})");
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    use super::DisplayRect;

    pub struct SavedMode;

    pub enum ApplyResult {
        #[allow(dead_code)]
        Switched(SavedMode),
        #[allow(dead_code)]
        AlreadyBest,
        Unavailable,
    }

    pub const fn apply_best(_display_index: usize, _bounds: DisplayRect) -> ApplyResult {
        ApplyResult::Unavailable
    }

    pub const fn restore(_saved: SavedMode) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_displays() -> Vec<DisplayInfo> {
        vec![
            DisplayInfo {
                name: "Built-in Retina Display".into(),
                bounds: DisplayRect {
                    x: 0,
                    y: 0,
                    width: 3024,
                    height: 1964,
                },
                refresh_hz: 120,
            },
            DisplayInfo {
                name: "XGIMI HORIZON Ultra".into(),
                bounds: DisplayRect {
                    x: 3024,
                    y: 0,
                    width: 3840,
                    height: 2160,
                },
                refresh_hz: 60,
            },
        ]
    }

    #[test]
    fn parses_monitor_values() {
        for main in ["", "   ", "main", "Main display", "DEFAULT", "primary", "0"] {
            assert_eq!(parse_monitor(main), MonitorChoice::Main, "{main:?}");
        }
        assert_eq!(parse_monitor("1"), MonitorChoice::Index(1));
        assert_eq!(parse_monitor(" 2 "), MonitorChoice::Index(2));
        assert_eq!(
            parse_monitor("XGIMI HORIZON Ultra"),
            MonitorChoice::Named("XGIMI HORIZON Ultra".into())
        );
        assert_eq!(
            parse_monitor("  DELL U2723QE [2]  "),
            MonitorChoice::Named("DELL U2723QE [2]".into())
        );
    }

    #[test]
    fn resolves_connected_and_falls_back_when_missing() {
        let displays = sample_displays();

        assert_eq!(
            resolve_monitor(&MonitorChoice::Main, &displays),
            MonitorResolution {
                index: 0,
                fell_back: false,
            }
        );
        assert_eq!(
            resolve_monitor(&parse_monitor("XGIMI HORIZON Ultra"), &displays),
            MonitorResolution {
                index: 1,
                fell_back: false,
            }
        );
        assert_eq!(
            resolve_monitor(&parse_monitor("xgimi horizon ultra"), &displays),
            MonitorResolution {
                index: 1,
                fell_back: false,
            }
        );
        assert_eq!(
            resolve_monitor(&parse_monitor("XGIMI HORIZON Ultra (3840x2160)"), &displays),
            MonitorResolution {
                index: 1,
                fell_back: false,
            }
        );
        assert_eq!(
            resolve_monitor(&parse_monitor("1"), &displays),
            MonitorResolution {
                index: 1,
                fell_back: false,
            }
        );
        // Missing display falls back to the main display (index 0).
        assert_eq!(
            resolve_monitor(&parse_monitor("LG C3 OLED"), &displays),
            MonitorResolution {
                index: 0,
                fell_back: true,
            }
        );
        assert_eq!(
            resolve_monitor(&parse_monitor("5"), &displays),
            MonitorResolution {
                index: 0,
                fell_back: true,
            }
        );
        assert_eq!(
            resolve_monitor(&parse_monitor("XGIMI HORIZON Ultra"), &[]),
            MonitorResolution {
                index: 0,
                fell_back: true,
            }
        );
    }

    #[test]
    fn disambiguates_identical_monitor_names() {
        let displays = vec![
            DisplayInfo {
                name: "DELL U2723QE".into(),
                bounds: DisplayRect {
                    x: 0,
                    y: 0,
                    width: 3840,
                    height: 2160,
                },
                refresh_hz: 60,
            },
            DisplayInfo {
                name: "DELL U2723QE".into(),
                bounds: DisplayRect {
                    x: 3840,
                    y: 0,
                    width: 3840,
                    height: 2160,
                },
                refresh_hz: 60,
            },
        ];

        assert_eq!(saved_key_for_display(0, &displays), "DELL U2723QE [1]");
        assert_eq!(saved_key_for_display(1, &displays), "DELL U2723QE [2]");
        assert_eq!(display_label(1, &displays), "DELL U2723QE [2] (3840x2160)");
        assert_eq!(
            resolve_monitor(&parse_monitor("DELL U2723QE [2]"), &displays),
            MonitorResolution {
                index: 1,
                fell_back: false,
            }
        );
        assert_eq!(
            resolve_monitor(&parse_monitor("DELL U2723QE #2"), &displays),
            MonitorResolution {
                index: 1,
                fell_back: false,
            }
        );
        // When the second identical display is unplugged, "[1]" still resolves to the remaining one.
        let single = &displays[..1];
        assert_eq!(
            resolve_monitor(&parse_monitor("DELL U2723QE [1]"), single),
            MonitorResolution {
                index: 0,
                fell_back: false,
            }
        );
        assert_eq!(
            resolve_monitor(&parse_monitor("DELL U2723QE [2]"), single),
            MonitorResolution {
                index: 0,
                fell_back: true,
            }
        );
    }

    #[test]
    fn borderless_and_fullscreen_use_chosen_display_size() {
        let displays = sample_displays();
        let projector = &displays[1];

        assert_eq!(
            window_geometry(DisplayModeKind::Borderless, projector, Some((1280, 720))),
            projector.bounds
        );
        assert_eq!(
            window_geometry(DisplayModeKind::Fullscreen, projector, Some((1280, 720))),
            projector.bounds
        );
        // Windowed centers the requested size on the chosen display.
        assert_eq!(
            window_geometry(DisplayModeKind::Windowed, projector, Some((1920, 1080))),
            DisplayRect {
                x: 3024 + (3840 - 1920) / 2,
                y: (2160 - 1080) / 2,
                width: 1920,
                height: 1080,
            }
        );
    }

    #[test]
    fn cycles_monitors_and_labels_disconnected_choice() {
        let displays = sample_displays();
        assert_eq!(monitor_label("", &displays), "Main display");
        assert_eq!(
            monitor_label("XGIMI HORIZON Ultra", &displays),
            "XGIMI HORIZON Ultra (3840x2160)"
        );
        assert_eq!(monitor_label("Old TV", &displays), "Old TV (not connected)");

        let a = next_monitor("", 1, &displays);
        assert_eq!(a, "Built-in Retina Display");
        let b = next_monitor(&a, 1, &displays);
        assert_eq!(b, "XGIMI HORIZON Ultra");
        let c = next_monitor(&b, 1, &displays);
        assert_eq!(c, "");
        assert_eq!(next_monitor("", -1, &displays), "XGIMI HORIZON Ultra");
        // From a disconnected monitor, stepping forward lands on Main display.
        assert_eq!(next_monitor("Old TV", 1, &displays), "");
        assert_eq!(next_monitor("Old TV", -1, &displays), "XGIMI HORIZON Ultra");
    }

    #[test]
    fn picks_highest_refresh_at_native_resolution() {
        // XGIMI projector: advertises 1080p60 as preferred, supports 3840x2160@120.
        let modes = [
            DisplayMode::from_hz(1920, 1080, 60),
            DisplayMode::from_hz(1920, 1080, 240),
            DisplayMode::from_hz(2560, 1440, 120),
            DisplayMode::from_hz(3840, 2160, 60),
            DisplayMode::from_hz(3840, 2160, 120),
        ];
        assert_eq!(
            pick_best_mode(&modes, Some(DisplayMode::from_hz(1920, 1080, 60))),
            Some(DisplayMode::from_hz(3840, 2160, 120))
        );
        assert_eq!(
            pick_best_mode(&modes, Some(DisplayMode::from_hz(3840, 2160, 60))),
            Some(DisplayMode::from_hz(3840, 2160, 120))
        );
        // Already at 3840x2160@119.88 Hz (within 0.5 Hz of 120 Hz): no switch needed.
        assert_eq!(
            pick_best_mode(
                &modes,
                Some(DisplayMode {
                    width: 3840,
                    height: 2160,
                    refresh_millihz: 119_880,
                })
            ),
            None
        );
        assert_eq!(pick_best_mode(&[], None), None);
    }

    #[test]
    fn parses_best_mode_and_gates_on_fullscreen() {
        for on in ["1", "on", "ON", "true", "Yes", " 1 "] {
            assert!(parse_best_mode(on), "{on:?}");
        }
        for off in ["", "0", "off", "false", "no", "2"] {
            assert!(!parse_best_mode(off), "{off:?}");
        }
        assert!(!should_use_best_mode(true, DisplayModeKind::Windowed));
        assert!(should_use_best_mode(true, DisplayModeKind::Borderless));
        assert!(should_use_best_mode(true, DisplayModeKind::Fullscreen));
        assert!(!should_use_best_mode(false, DisplayModeKind::Fullscreen));
        assert_eq!(hz_to_millihz(59.94), 59_940);
        assert_eq!(hz_to_millihz(0.0), 0);
        assert_eq!(hz_to_millihz(f64::NAN), 0);
    }

    #[test]
    fn parses_window_size_and_display_mode() {
        assert_eq!(parse_window_size("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_window_size(" 3840 X 2160 "), Some((3840, 2160)));
        assert_eq!(parse_window_size(""), None);
        assert_eq!(parse_window_size("100x100"), None);
        assert_eq!(parse_display_mode("windowed"), DisplayModeKind::Windowed);
        assert_eq!(
            parse_display_mode("Borderless"),
            DisplayModeKind::Borderless
        );
        assert_eq!(
            parse_display_mode("fullscreen"),
            DisplayModeKind::Fullscreen
        );
    }
}
