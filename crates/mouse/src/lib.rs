//! The desktop mouse (was games/acit/game/desktop_mouse.cpp), behind the same C functions.
//!
//! The mouse turns every camera the right stick turns, directly. Each camera's update carries
//! a hook (patch-lift (rust/acit-lift), MOUSE_CAMERAS) that takes the mouse motion since the
//! last camera update, in radians, and adds it once to that camera's own yaw and pitch step.
//! The right stick keeps working alongside it: the hooks add to the stick's turn.
//!
//! Motion only counts for the cameras while some hooked camera is updating: in menus,
//! cutscenes and loading screens no camera takes it, and it is dropped instead of turning the
//! camera when play resumes.
//!
//! Screens with no hooked camera that the right stick drives (the map, the rotate-object
//! puzzles) get the mouse as a right-stick push instead ([`aph_mouse_feed`]), as the camera
//! keys are. Only then: while any hooked camera is active the mouse never reaches the stick,
//! so a camera never feels like a thumbstick and never gets the move twice.
//!
//! The pad poll (the runtime's cellPad.c) feeds and the camera hooks take on other threads.
//! X and Y (and whether the mouse is captured) change together under one lock, so a take
//! never gets half of a diagonal move and leaves the rest to the next frame or camera.

use std::ffi::{CStr, c_char, c_int};
use std::io::Write as _;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};

/// Motion older than this when a camera asks for it is dropped: it was made before a pause
/// (a menu, a cutscene) that no camera took it through.
const STALE: u64 = 250_000_000;
/// A hooked camera updated in the last 250 ms (public PR #66) is active: longer than a slow
/// frame, short enough that motion made in a menu or a cutscene is dropped.
const ACTIVE: u64 = 250_000_000;
/// Radians per count, x 1e9, at 100% (public PR #66): 0.003 rad, ~0.17 degree.
const GAIN: f64 = 3_000_000.0;
const NANO: f64 = 1_000_000_000.0;
/// The stick push sums counts over this window, then pushes for that window's speed.
const STICK_WINDOW: u64 = 8_000_000;

/// The stick push the mouse makes while no camera is active, as 1.0.0's stick emulation.
#[derive(Clone, Copy, Default)]
struct Stick {
    epoch: u64,
    poll: u64,
    dx: i64,
    dy: i64,
    x: f32,
    y: f32,
}

struct Motion {
    captured: bool,
    camera_x: i64,
    camera_y: i64,
    /// The last motion fed.
    feed_time: u64,
    stick: Stick,
}

impl Motion {
    /// Forget motion fed more than [`STALE`] before now.
    fn drop_stale(&mut self, now: u64) {
        if now > self.feed_time && now - self.feed_time >= STALE {
            self.camera_x = 0;
            self.camera_y = 0;
            self.feed_time = now;
        }
    }
}

static MOTION: Mutex<Motion> = Mutex::new(Motion {
    captured: false,
    camera_x: 0,
    camera_y: 0,
    feed_time: 0,
    stick: Stick {
        epoch: 0,
        poll: 0,
        dx: 0,
        dy: 0,
        x: 0.0,
        y: 0.0,
    },
});
/// When a camera last took (or peeked at) the motion. Set under the lock, read without it.
static TAKE_TIME: AtomicU64 = AtomicU64::new(0);
/// How many times a camera took (or peeked at) the motion: a count that moves while the game's
/// own camera runs (play), and stands still in cutscenes, menus and loads.
static TAKES: AtomicU64 = AtomicU64::new(0);

/// [`TAKES`]: compare two frames' counts to tell play from a cutscene without the clock the
/// game passes in.
#[must_use]
pub fn camera_takes() -> u64 {
    TAKES.load(Ordering::Relaxed)
}

/// The game's own turn for the next camera update, in radians, positive to the right: f32 bits.
static NUDGE: AtomicU32 = AtomicU32::new(0);
/// When the player last turned a camera with the mouse or a finger, on the hooks' clock.
static TURNED: AtomicU64 = AtomicU64::new(0);

/// Turns the running camera by `yaw` radians (positive to the right) at its next update. The next
/// call replaces a turn no camera took, so nothing builds up through a pause.
pub fn nudge(yaw: f32) {
    NUDGE.store(yaw.to_bits(), Ordering::Relaxed);
}

/// Whether the mouse or a finger turned a camera within `ns` of its last update.
#[must_use]
pub fn turned_within(ns: u64) -> bool {
    let t = TURNED.load(Ordering::Relaxed);
    t != 0 && TAKE_TIME.load(Ordering::SeqCst).saturating_sub(t) < ns
}

fn motion() -> MutexGuard<'static, Motion> {
    MOTION.lock().unwrap_or_else(|e| e.into_inner())
}

fn tracing() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        std::env::var_os("APH_MOUSE_TRACE")
            .is_some_and(|v| v.as_encoded_bytes().first() == Some(&b'1'))
    });
    *ON
}

/// Speed to push: 0.11 of full per count/ms at 100%, at least 0.22 (past the game's dead zone
/// for any move), at most full.
fn stick_push(counts: i64, elapsed: u64, sensitivity: f32) -> f32 {
    if counts == 0 {
        return 0.0;
    }
    let speed =
        (counts as f32).abs() / (elapsed as f32 / 1_000_000.0) * (0.11 * sensitivity / 100.0);
    // Fused, as clang compiled the C++ for arm64 (Mac, Android): the same push to the bit.
    let v = 0.78f32.mul_add(speed.min(1.0), 0.22);
    if counts < 0 { -v } else { v }
}

/// Whether a hooked camera updated in the last 250 ms.
#[unsafe(no_mangle)]
pub extern "C" fn aph_camera_active(now: u64) -> c_int {
    let last = TAKE_TIME.load(Ordering::SeqCst);
    (last > 0 && (now < last || now - last < ACTIVE)) as c_int
}

/// The runtime's pad poll: the captured mouse's motion since the last poll, the Settings >
/// Controls mouse speed (percent) and Invert mouse Y. The motion goes to the cameras while one
/// is active; otherwise it is a right-stick push, written to `push[0]` (right positive) and
/// `push[1]` (down positive), each -1..1 (0 0 while a camera is active). `mouse_to_stick` 0
/// keeps the stick out of it (the quick select ring has the mouse then).
///
/// # Safety
/// `push` is null or points to two writable floats.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn aph_mouse_feed(
    now: u64,
    dx: c_int,
    dy: c_int,
    capture: c_int,
    sensitivity: f32,
    invert: c_int,
    mouse_to_stick: c_int,
    push: *mut f32,
) {
    // Whether a camera is active is read under the lock too: the takes set the take time
    // under it, so a poll can't decide "no camera" from a time a take has just moved on from
    // and then clear motion fed after that take.
    let mut m = motion();
    let active = capture != 0 && aph_camera_active(now) != 0;
    // The stick: only with no camera active, from motion made since then. A camera, the mouse
    // let go or a gap in the polls (a hitch, a load) starts it over, so no older move, and
    // none a camera had, ever pushes the stick.
    let s = &mut m.stick;
    let gap = s.poll != 0 && now > s.poll && now - s.poll >= STALE;
    s.poll = now;
    if capture == 0 || active || mouse_to_stick == 0 || gap {
        *s = Stick {
            poll: now,
            ..Stick::default()
        };
    } else {
        if s.epoch == 0 {
            s.epoch = now;
        }
        s.dx += i64::from(dx);
        s.dy += i64::from(dy);
        let elapsed = now.wrapping_sub(s.epoch);
        if elapsed >= STICK_WINDOW {
            s.x = stick_push(s.dx, elapsed, sensitivity);
            s.y = stick_push(s.dy, elapsed, sensitivity) * if invert != 0 { -1.0 } else { 1.0 };
            s.dx = 0;
            s.dy = 0;
            s.epoch = now;
        }
    }
    if !push.is_null() {
        // SAFETY: the caller passes two floats or null.
        unsafe {
            *push = s.x;
            *push.add(1) = s.y;
        }
    }
    if !active {
        m.camera_x = 0;
        m.camera_y = 0;
        m.captured = capture != 0;
        return;
    }
    let gain = GAIN * f64::from(sensitivity) / 100.0;
    let x = (f64::from(dx) * gain) as i64;
    let y = (f64::from(dy) * gain * if invert != 0 { -1.0 } else { 1.0 }) as i64;
    m.drop_stale(now); // a new move never joins motion that expired in a pause
    m.camera_x += x;
    m.camera_y += y;
    if x != 0 || y != 0 {
        m.feed_time = now;
    }
    m.captured = true;
}

/// The cameras only (1.0.1's first runtime patch called this): no stick push.
#[unsafe(no_mangle)]
pub extern "C" fn acit_camera_feed(
    now: u64,
    dx: c_int,
    dy: c_int,
    capture: c_int,
    sensitivity: f32,
    invert: c_int,
) {
    // SAFETY: no push to write.
    unsafe {
        aph_mouse_feed(
            now,
            dx,
            dy,
            capture,
            sensitivity,
            invert,
            0,
            std::ptr::null_mut(),
        )
    }
}

/// A right-stick axis from the camera keys (-1, 0 or 1, at 0.8 as before) and the mouse's
/// push, added and kept inside the stick's range, as the pad byte (128 is centre, 1..255).
#[unsafe(no_mangle)]
pub extern "C" fn aph_stick_byte(keys: f32, mouse: f32) -> c_int {
    let v = (keys * 0.8 + mouse).clamp(-1.0, 1.0);
    (128.0 + 127.0 * v) as c_int // truncated, as the keys' push always was
}

/// A camera hook: the motion since the last take, yaw (right positive) and pitch (down
/// positive) in radians, each used once. Returns 0 when there is none, so the hook leaves the
/// game's own (stick) turn alone.
///
/// # Safety
/// `angles` points to two writable doubles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_camera_take(angles: *mut f64, now: u64) -> c_int {
    // SAFETY: the caller passes two doubles.
    let angles = unsafe { &mut *angles.cast::<[f64; 2]>() };
    *angles = [0.0; 2];
    let (x, y) = {
        // Expired motion goes first, then the camera says it's active again, both under the
        // lock: a move the poll feeds right as play resumes can't revive motion from before
        // the pause.
        let mut m = motion();
        m.drop_stale(now);
        TAKE_TIME.store(now, Ordering::SeqCst);
        TAKES.fetch_add(1, Ordering::Relaxed);
        let xy = if m.captured {
            (m.camera_x, m.camera_y)
        } else {
            (0, 0)
        };
        m.camera_x = 0;
        m.camera_y = 0;
        xy
    };
    if x != 0 || y != 0 {
        TURNED.store(now, Ordering::Relaxed);
    }
    let own = f32::from_bits(NUDGE.swap(0, Ordering::Relaxed));
    *angles = [x as f64 / NANO + f64::from(own), y as f64 / NANO];
    (angles[0] != 0.0 || angles[1] != 0.0) as c_int
}

/// The camera that hands back to the default one when the stick moves: whether the mouse
/// moved, without using the motion (the camera it hands to takes it).
#[unsafe(no_mangle)]
pub extern "C" fn acit_camera_peek(now: u64) -> c_int {
    let mut m = motion();
    m.drop_stale(now);
    TAKE_TIME.store(now, Ordering::SeqCst);
    TAKES.fetch_add(1, Ordering::Relaxed);
    (m.captured && (m.camera_x != 0 || m.camera_y != 0)) as c_int
}

fn name(camera: *const c_char) -> String {
    if camera.is_null() {
        return "(null)".into();
    }
    // SAFETY: the hooks pass a NUL-terminated literal.
    unsafe { CStr::from_ptr(camera) }
        .to_string_lossy()
        .into_owned()
}

/// The hooks call this one: [`acit_camera_take`], plus a line per turn with
/// APH_MOUSE_TRACE=1 (`aph-route mousecheck` reads them).
///
/// # Safety
/// `camera` is null or a C string, `angles` points to two writable doubles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_camera_turn(
    camera: *const c_char,
    angles: *mut f64,
    now: u64,
) -> c_int {
    // SAFETY: passed through from the caller.
    let r = unsafe { acit_camera_take(angles, now) };
    if r != 0 && tracing() {
        // SAFETY: acit_camera_take filled both.
        let (y, p) = unsafe { (*angles, *angles.add(1)) };
        let _ = writeln!(
            std::io::stderr(),
            "[mouse] {} turn {y:.5} {p:.5}",
            name(camera)
        );
    }
    r
}

/// A hook's view of the result: what its camera angle became (APH_MOUSE_TRACE=1).
///
/// # Safety
/// `camera` is null or a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_camera_trace_angle(camera: *const c_char, before: f64, after: f64) {
    if tracing() {
        let _ = writeln!(
            std::io::stderr(),
            "[mouse] {} angle {before:.5} -> {after:.5}",
            name(camera)
        );
    }
}

/// 1.0.0's runtime patch (cellPad.c) called these two. A Perihelion still patched with it
/// links against them and works: the stick emulation does nothing (the camera hooks take the
/// mouse now), and the follow camera check is the camera check.
#[repr(C)]
pub struct AcitMouseState {
    pub epoch_ns: u64,
    pub dx: i64,
    pub dy: i64,
    pub x: f32,
    pub y: f32,
}

/// # Safety
/// `state` is null or points to a writable [`AcitMouseState`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_mouse_step(
    state: *mut AcitMouseState,
    _now: u64,
    _dx: c_int,
    _dy: c_int,
    _capture: c_int,
    _sensitivity: f32,
    _invert: c_int,
) {
    if !state.is_null() {
        // SAFETY: the caller passes a state or null.
        unsafe {
            state.write(AcitMouseState {
                epoch_ns: 0,
                dx: 0,
                dy: 0,
                x: 0.0,
                y: 0.0,
            })
        };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn acit_camera_follow_active(now: u64) -> c_int {
    aph_camera_active(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nudge_turns_one_camera_update() {
        let mut a = [9.0f64; 2];
        nudge(0.5);
        nudge(0.25);
        // SAFETY: two doubles.
        assert_eq!(unsafe { acit_camera_take(a.as_mut_ptr(), 1) }, 1);
        assert_eq!(a, [0.25, 0.0], "the last one, with no mouse");
        assert!(!turned_within(u64::MAX), "that wasn't the player");
        // SAFETY: as above.
        assert_eq!(unsafe { acit_camera_take(a.as_mut_ptr(), 2) }, 0);
    }

    #[test]
    fn push_speed_curve() {
        assert_eq!(stick_push(0, 8_000_000, 100.0), 0.0);
        let slow = stick_push(2, 8_000_000, 100.0);
        assert!(slow > 0.22 && slow < 1.0);
        assert_eq!(stick_push(-400, 8_000_000, 100.0), -1.0);
        assert!(stick_push(2, 8_000_000, 250.0) > slow);
    }
}
