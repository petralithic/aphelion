//! The touch controls as the runtime takes them (`perihelion_runtime::touch`), on SDL2 (feature
//! `sdl`): finger events in, the phone's vibrator, the menu button's F1 and whether the settings
//! menu has the touches.
//!
//! The `SDL_Event` layouts used here are SDL2's: a finger event is `SDL_TouchFingerEvent` and the
//! pushed key events `SDL_KeyboardEvent`, both inside the 56-byte `SDL_Event` union. The byte work
//! lives in [`event`] so it's tested without SDL.

/// Reading and writing the parts of an SDL2 `SDL_Event` this module uses.
pub mod event {
    use crate::screen::Kind;

    /// `sizeof(SDL_Event)` in SDL2.
    pub const SIZE: usize = 56;
    pub const KEYDOWN: u32 = 0x300;
    pub const FINGERDOWN: u32 = 0x700;
    pub const FINGERUP: u32 = 0x701;
    pub const FINGERMOTION: u32 = 0x702;

    /// An `SDL_Event`'s bytes, aligned as the union is (it holds 64-bit ids).
    #[repr(C, align(8))]
    #[derive(Clone, Copy)]
    pub struct Raw(pub [u8; SIZE]);

    fn u32_at(b: &[u8; SIZE], at: usize) -> u32 {
        u32::from_ne_bytes(b[at..at + 4].try_into().unwrap())
    }
    fn i64_at(b: &[u8; SIZE], at: usize) -> i64 {
        i64::from_ne_bytes(b[at..at + 8].try_into().unwrap())
    }
    fn f32_at(b: &[u8; SIZE], at: usize) -> f32 {
        f32::from_ne_bytes(b[at..at + 4].try_into().unwrap())
    }

    /// A finger event: what it did, touch device,
    /// finger, x and y (0 to 1 across the window). None for any other event.
    pub fn finger(e: &Raw) -> Option<(Kind, i64, i64, f32, f32)> {
        let kind = match u32_at(&e.0, 0) {
            FINGERDOWN => Kind::Down,
            FINGERMOTION => Kind::Move,
            FINGERUP => Kind::Up,
            _ => return None,
        };
        // SDL_TouchFingerEvent: type, timestamp, touchId, fingerId, x, y, ...
        Some((
            kind,
            i64_at(&e.0, 8),
            i64_at(&e.0, 16),
            f32_at(&e.0, 24),
            f32_at(&e.0, 28),
        ))
    }
}

#[cfg(feature = "sdl")]
pub use controls::{aph_touch_cutouts, install};

/// Whether the controls are the way to play now: on, and in auto mode with no gamepad. Still true
/// while the settings menu is open.
#[must_use]
pub fn visible() -> bool {
    #[cfg(feature = "sdl")]
    return controls::visible();
    #[cfg(not(feature = "sdl"))]
    false
}

/// Whether a finger at `x`, `y` (0 to 1 on the screen) is on one of the controls shown.
#[must_use]
#[allow(unused_variables, reason = "without SDL there are none")]
pub fn on_control(x: f32, y: f32) -> bool {
    #[cfg(feature = "sdl")]
    return controls::on_control(x, y);
    #[cfg(not(feature = "sdl"))]
    false
}

#[cfg(feature = "sdl")]
mod controls {
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::ptr;
    use std::sync::{LazyLock, Mutex, PoisonError};

    use perihelion_runtime::host_ui;
    use perihelion_runtime::libs::input::pad;
    use perihelion_runtime::touch::{Button, Controls, Held, Input, Stick};

    use super::event::{self, Raw};
    #[cfg(target_os = "android")]
    use crate::StickShown;
    use crate::screen::Screen;
    use crate::{Cutout, Cutouts, Icon, Settings};

    const SDL_INIT_HAPTIC: u32 = 0x1000;

    unsafe extern "C" {
        fn SDL_InitSubSystem(flags: u32) -> c_int;
        fn SDL_NumHaptics() -> c_int;
        fn SDL_HapticName(index: c_int) -> *const c_char;
        fn SDL_HapticOpen(index: c_int) -> *mut c_void;
        fn SDL_HapticRumbleInit(h: *mut c_void) -> c_int;
        fn SDL_HapticRumblePlay(h: *mut c_void, strength: f32, length_ms: u32) -> c_int;
        fn SDL_HapticClose(h: *mut c_void);
        fn SDL_GetTicks64() -> u64;
    }

    /// The screen, and its layout as the runtime wants it.
    struct Sdl {
        screen: Screen,
        /// Every layout so far, the current one last. The runtime borrows them, so none is freed:
        /// there is one for each way up the phone is held and each window size.
        layouts: Mutex<Vec<&'static [Button]>>,
    }

    impl Sdl {
        /// The screen's layout, as the runtime's.
        fn relay(&self) {
            let now = self.screen.layout().map(|k| Button {
                x: k.x,
                y: k.y,
                r: k.r,
                shape: k.shape as c_int,
                mask: k.mask,
            });
            let mut all = self.layouts.lock().unwrap_or_else(PoisonError::into_inner);
            let known = all.iter().position(|l| **l == now);
            let layout = match known {
                Some(i) => all.remove(i),
                None => Box::leak(Box::new(now)),
            };
            all.push(layout);
        }
    }

    /// The screen's camera cutouts, as the app last told. Apart from [`SDL`], which reads the
    /// settings when it is first used: the app can tell before they are there.
    static CUTOUTS: Mutex<Cutouts> = Mutex::new(
        [Cutout {
            depth: 0.0,
            top: 0.0,
            bottom: 0.0,
        }; 2],
    );

    /// `void aph_touch_cutouts(float left, float left_top, float left_bottom, float right, float
    /// right_top, float right_bottom)`: how far the camera cutout at each side reaches in (0 for
    /// none), its top and its bottom, as fractions of the screen. The app calls it at the start
    /// and whenever they change, from any thread; the next frame drawn has the controls clear.
    #[unsafe(no_mangle)]
    pub extern "C" fn aph_touch_cutouts(
        left: f32,
        left_top: f32,
        left_bottom: f32,
        right: f32,
        right_top: f32,
        right_bottom: f32,
    ) {
        // No cutout reaches further than a quarter of the way in.
        let side = |depth: f32, top, bottom| Cutout {
            depth: depth.clamp(0.0, 0.25),
            top,
            bottom,
        };
        *CUTOUTS.lock().unwrap_or_else(PoisonError::into_inner) = [
            side(left, left_top, left_bottom),
            side(right, right_top, right_bottom),
        ];
    }

    static SDL: LazyLock<Sdl> = LazyLock::new(|| {
        let settings = Settings::from_vars(|k| std::env::var(format!("APH_{k}")).ok());
        let screen = Screen::new(settings, std::env::var("APH_TOUCH").ok().as_deref());
        let sdl = Sdl {
            screen,
            layouts: Mutex::default(),
        };
        sdl.relay();
        sdl
    });

    /// See [`super::visible`].
    pub fn visible() -> bool {
        SDL.screen.visible()
    }

    /// See [`super::on_control`].
    pub fn on_control(x: f32, y: f32) -> bool {
        SDL.screen.on_control(x, y)
    }

    /// Gives the runtime these controls. At boot, once the settings are in the environment and
    /// before the window and the pad start.
    pub fn install() {
        perihelion_runtime::touch::install(&*SDL);
        #[cfg(all(target_os = "ios", target_abi = "sim"))]
        crate::sim_test::start();
    }

    /// The vibrator, opened on the first press. Only the pad poll thread uses it.
    struct Haptic {
        dev: *mut c_void,
        tried: bool,
    }
    // SAFETY: the handle is only used under the lock.
    unsafe impl Send for Haptic {}
    static HAPTIC: Mutex<Haptic> = Mutex::new(Haptic {
        dev: ptr::null_mut(),
        tried: false,
    });

    /// One short buzz on the phone's own vibrator. SDL lists it on Android as
    /// "VIBRATOR_SERVICE" among the haptic devices, and a controller's rumble is never used
    /// for this (the controls hide while one is connected). Elsewhere, the first haptic device.
    fn buzz() {
        let mut h = HAPTIC.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: SDL calls on handles SDL gave out, one thread at a time.
        unsafe {
            if !h.tried {
                h.tried = true;
                if SDL_InitSubSystem(SDL_INIT_HAPTIC) != 0 {
                    return;
                }
                for i in 0..SDL_NumHaptics() {
                    if cfg!(target_os = "android") {
                        let name = SDL_HapticName(i);
                        if name.is_null() || CStr::from_ptr(name) != c"VIBRATOR_SERVICE" {
                            continue;
                        }
                    }
                    let d = SDL_HapticOpen(i);
                    if d.is_null() {
                        continue;
                    }
                    if SDL_HapticRumbleInit(d) == 0 {
                        h.dev = d;
                        break;
                    }
                    SDL_HapticClose(d);
                }
            }
            if !h.dev.is_null() && SDL_HapticRumblePlay(h.dev, 0.9, 20) != 0 {
                // Gone (unplugged): look again on a later press.
                SDL_HapticClose(h.dev);
                h.dev = ptr::null_mut();
                h.tried = false;
            }
        }
    }

    /// The right stick while a thumb holds it.
    #[cfg(target_os = "android")]
    pub fn right_stick() -> Option<StickShown> {
        SDL.screen.right_stick()
    }

    impl Controls for Sdl {
        fn active(&self) -> bool {
            self.screen.visible() && !host_ui::capturing()
        }
        fn set_mode(&self, mode: i32) {
            self.screen.set_mode(mode);
        }
        fn set_gamepad(&self, connected: bool) {
            self.screen.set_gamepad(connected);
        }
        fn set_frame(&self, frame: [f32; 4], aspect: f32) {
            let cutouts = *CUTOUTS.lock().unwrap_or_else(PoisonError::into_inner);
            // The renderer calls this and then draws the layout, on the one thread.
            if self.screen.set_frame(frame, aspect, cutouts) {
                self.relay();
            }
        }
        fn frame(&self) -> [f32; 4] {
            self.screen.frame()
        }
        fn layout(&self) -> &[Button] {
            let all = self.layouts.lock().unwrap_or_else(PoisonError::into_inner);
            all.last().copied().unwrap_or_default()
        }
        fn icon(&self, i: usize) -> Option<usize> {
            Icon::for_button(self.screen.layout().get(i)?).map(|k| k as usize)
        }
        fn opacity(&self) -> f32 {
            self.screen.opacity()
        }
        fn held(&self) -> Held {
            let (buttons, stick) = self.screen.held();
            Held {
                buttons,
                stick: stick.map(|k| Stick {
                    anchor: [k.ax, k.ay],
                    thumb: [k.tx, k.ty],
                }),
            }
        }

        fn poll(&self, aspect: f32) -> Input {
            // SAFETY: a plain query.
            let now = unsafe { SDL_GetTicks64() };
            let p = self.screen.poll(aspect, now, pad::hoverboots());
            if p.buzz {
                buzz();
            }
            let (lx, ly) = p.left.unwrap_or((128, 128));
            let (rx, ry) = p.right.unwrap_or((128, 128));
            Input {
                buttons: p.buttons,
                sticks: [lx, ly, rx, ry],
                finger: p.finger,
            }
        }

        fn look(&self) -> Option<(i32, i32)> {
            self.screen.look(self.active())
        }
        fn reset(&self) {
            self.screen.reset();
        }

        unsafe fn event(&self, e: *const c_void) {
            // SAFETY: the caller's promise: a whole SDL_Event, which is aligned as Raw is.
            if let Some((kind, dev, finger, x, y)) = event::finger(unsafe { &*e.cast::<Raw>() }) {
                self.screen.finger(kind, dev, finger, x, y);
            }
        }
    }
}

/// The right stick, for Android's overlay (patches/ps3recomp-android.patch): the runtime's trait
/// has the left one only.
#[cfg(all(feature = "sdl", target_os = "android"))]
mod android {
    use std::ffi::c_int;

    /// `void touch_controls_rstick(int* active, float* ax, float* ay, float* tx, float* ty)`:
    /// where the thumb landed and where it is, 0 to 1 across the frame, while `*active`.
    ///
    /// # Safety
    /// Each pointer is null or valid for a write of its type.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn touch_controls_rstick(
        active: *mut c_int,
        ax: *mut f32,
        ay: *mut f32,
        tx: *mut f32,
        ty: *mut f32,
    ) {
        let stick = super::controls::right_stick();
        let s = stick.unwrap_or_default();
        // SAFETY: the caller's promise.
        unsafe {
            if let Some(a) = active.as_mut() {
                *a = c_int::from(stick.is_some());
            }
            for (to, v) in [(ax, s.ax), (ay, s.ay), (tx, s.tx), (ty, s.ty)] {
                if let Some(to) = to.as_mut() {
                    *to = v;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::event::{self, Raw, SIZE};
    use crate::screen::Kind;

    fn finger_event(kind: u32, dev: i64, finger: i64, x: f32, y: f32) -> Raw {
        let mut b = [0u8; SIZE];
        b[0..4].copy_from_slice(&kind.to_ne_bytes());
        b[4..8].copy_from_slice(&1234u32.to_ne_bytes());
        b[8..16].copy_from_slice(&dev.to_ne_bytes());
        b[16..24].copy_from_slice(&finger.to_ne_bytes());
        b[24..28].copy_from_slice(&x.to_ne_bytes());
        b[28..32].copy_from_slice(&y.to_ne_bytes());
        Raw(b)
    }

    #[test]
    fn finger_events_decode() {
        assert_eq!((size_of::<Raw>(), align_of::<Raw>()), (56, 8));
        let e = finger_event(event::FINGERDOWN, -7, 3, 0.25, 0.75);
        assert_eq!(event::finger(&e), Some((Kind::Down, -7, 3, 0.25, 0.75)));
        let e = finger_event(event::FINGERMOTION, 1, 2, 0.5, 0.5);
        assert_eq!(event::finger(&e).unwrap().0, Kind::Move);
        let e = finger_event(event::FINGERUP, 1, 2, 0.5, 0.5);
        assert_eq!(event::finger(&e).unwrap().0, Kind::Up);
        let e = finger_event(event::KEYDOWN, 1, 2, 0.5, 0.5);
        assert_eq!(event::finger(&e), None);
    }
}
