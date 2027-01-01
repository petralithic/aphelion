//! The touch controls as the game's threads share them: settings, layout, the fingers down now
//! and what they hold.
//!
//! The pad poll thread, the window thread, the presenter and the overlay take one lock, held for a
//! few hundred nanoseconds at a time, so each sees a whole update from the others. The mode and
//! the gamepad flag are read without it: a change shows up on the next poll, and nothing else is
//! ordered by them.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::{Button, Contacts, Cutouts, FrameRect, PARTS, Settings, StickShown, TouchControls};

/// What a finger did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Down,
    Move,
    Up,
}

/// One pad poll.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Polled {
    /// The [`crate::pad`] bits held.
    pub buttons: u16,
    /// The bits the left stick holds while it is pushed ([`crate::Output::held`]).
    pub held: u16,
    /// The left stick, while a finger holds it.
    pub left: Option<(u8, u8)>,
    /// The right stick, while a thumb holds it or, in the camera stick mode, a swipe turns it.
    pub right: Option<(u8, u8)>,
    /// A finger is down.
    pub finger: bool,
    /// A button was newly pressed and haptics are on.
    pub buzz: bool,
}

/// The touch controls on the screen.
pub struct Screen {
    settings: Settings,
    mode: AtomicI32,
    gamepad: AtomicBool,
    state: Mutex<State>,
}

struct State {
    controls: TouchControls,
    contacts: Contacts,
    frame: FrameRect,
    cutouts: Cutouts,
    pressed: u32,
    stick: Option<StickShown>,
    right_stick: Option<StickShown>,
}

impl Screen {
    /// `mode` is `APH_TOUCH`: 0, 1 or 2 ([`Screen::set_mode`]), else on for phones and tablets
    /// and off elsewhere.
    pub fn new(settings: Settings, mode: Option<&str>) -> Self {
        let controls = TouchControls::new(settings);
        Self {
            settings,
            mode: AtomicI32::new(match mode.and_then(|m| m.chars().next()) {
                Some('0') => 0,
                Some('1') => 1,
                Some('2') => 2,
                _ => i32::from(Settings::enabled_by_default()),
            }),
            gamepad: AtomicBool::new(false),
            state: Mutex::new(State {
                controls,
                contacts: Contacts::default(),
                frame: FrameRect {
                    x0: 0.0,
                    y0: 0.0,
                    x1: 1.0,
                    y1: 1.0,
                    aspect: 0.0,
                },
                cutouts: Cutouts::default(),
                pressed: 0,
                stick: None,
                right_stick: None,
            }),
        }
    }

    /// The state, as it was left if a thread panicked with it.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The layout at the player's settings, clear of the cutouts.
    pub fn layout(&self) -> [Button; PARTS] {
        *self.state().controls.layout()
    }

    /// The overlay's opacity, 0.05 to 1.
    pub fn opacity(&self) -> f32 {
        self.settings.opacity
    }

    /// 0 off, 1 hidden while a gamepad is connected, 2 always; clamped.
    pub fn set_mode(&self, mode: i32) {
        self.mode.store(mode.clamp(0, 2), Ordering::Relaxed);
    }

    pub fn set_gamepad(&self, connected: bool) {
        self.gamepad.store(connected, Ordering::Relaxed);
    }

    /// Whether the mode shows the controls now. They also hide while the settings menu is open,
    /// which the caller knows.
    pub fn visible(&self) -> bool {
        match self.mode.load(Ordering::Relaxed) {
            0 => false,
            1 => !self.gamepad.load(Ordering::Relaxed),
            _ => true,
        }
    }

    /// Whether a point on the screen (0 to 1) is on a control that shows.
    pub fn on_control(&self, x: f32, y: f32) -> bool {
        if !self.visible() {
            return false;
        }
        let state = self.state();
        let (x, y) = state.frame.map(x, y);
        let near = |b: &Button| ((x - b.x) * state.frame.aspect).hypot(y - b.y) <= b.r;
        state.controls.layout().iter().any(near)
    }

    /// Where the frame is on the screen (x0, y0, x1, y1, normalised) and its shape there, width
    /// over height in pixels. Ignored unless it has an area and a shape. `cutouts` are the
    /// screen's camera cutouts, in screen coordinates. True when the layout changed.
    pub fn set_frame(&self, [x0, y0, x1, y1]: [f32; 4], aspect: f32, cutouts: Cutouts) -> bool {
        let Some(frame) = FrameRect::new(x0, y0, x1, y1, aspect) else {
            return false;
        };
        let mut s = self.state();
        if s.frame == frame && s.cutouts == cutouts {
            return false;
        }
        s.frame = frame;
        s.cutouts = cutouts;
        let before = *s.controls.layout();
        s.controls.clear_of(&frame.cutouts(&cutouts), aspect);
        before != *s.controls.layout()
    }

    /// The frame as last set.
    pub fn frame(&self) -> [f32; 4] {
        let f = &self.state().frame;
        [f.x0, f.y0, f.x1, f.y1]
    }

    /// A finger event, in screen coordinates (0 to 1). A finger id is only unique on its own
    /// touch device.
    pub fn finger(&self, kind: Kind, device: i64, finger: i64, x: f32, y: f32) {
        let contacts = &mut self.state().contacts;
        match kind {
            Kind::Up => contacts.up(device, finger),
            Kind::Down | Kind::Move => {
                contacts.down_or_move(device, finger, x, y, kind == Kind::Down)
            }
        }
    }

    /// One pad poll: the fingers down now become pad state. `aspect` is used until the presenter
    /// has set the frame; `now_ms` is a monotonic clock; `hoverboots` while Ratchet is on them.
    pub fn poll(&self, aspect: f32, now_ms: u64, hoverboots: bool) -> Polled {
        let mut s = self.state();
        let s = &mut *s;
        let aspect = if s.frame.aspect > 0.0 {
            s.frame.aspect
        } else if aspect > 0.0 {
            aspect
        } else {
            16.0 / 9.0
        };
        let touches = s.contacts.touches(&s.frame);
        s.controls.set_hoverboots(hoverboots);
        let out = s.controls.apply_at(&touches, aspect, Some(now_ms));
        let right = out.right_stick.or(s.controls.camera_stick(now_ms));
        s.pressed = out.pressed;
        s.stick = out.stick;
        s.right_stick = out.right_stick_shown;
        Polled {
            buttons: out.buttons,
            held: out.held,
            left: out.left_stick,
            right,
            finger: !touches.is_empty(),
            buzz: out.buzz,
        }
    }

    /// Camera motion since the last call, in mouse counts. None while the controls are not
    /// `shown`, which drops it, and in the camera stick mode.
    pub fn look(&self, shown: bool) -> Option<(i32, i32)> {
        self.state().controls.take_look().filter(|_| shown)
    }

    /// For the overlay: the layout indices pressed, and the left stick while a finger holds it.
    pub fn held(&self) -> (u32, Option<StickShown>) {
        let s = self.state();
        (s.pressed, s.stick)
    }

    /// The right stick while a thumb holds it, for the overlay.
    pub fn right_stick(&self) -> Option<StickShown> {
        self.state().right_stick
    }

    /// Forgets every finger and any camera motion not yet taken, and leaves the fingers down now
    /// out until they lift. Call it while the controls are hidden, so a finger held across that
    /// starts over instead of jumping.
    pub fn reset(&self) {
        let mut s = self.state();
        s.controls.reset();
        s.contacts.hold_over();
        s.pressed = 0;
        s.stick = None;
        s.right_stick = None;
    }
}
