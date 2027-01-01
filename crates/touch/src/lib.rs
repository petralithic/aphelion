// Ported from touch_controls.c in RACiT's ps3recomp runtime patch.
// Copyright (c) 2026 HighDrexler and the RACiT contributors, MIT License.
// Changes for Aphelion are GPL-3.0-or-later. See CREDITS.md.

//! On-screen touch controls for phones and tablets without a controller.
//!
//! A fixed DualShock-style layout in normalised frame coordinates (x and y in
//! 0..1 of the presented frame, radii in frame heights):
//!
//! - left third, lower two thirds: a floating left stick that anchors where
//!   the thumb lands
//! - the rest of the right side: the camera, turned by swiping as a mouse does
//! - bottom right: cross, circle, square and triangle, with the right stick to their left and a
//!   fire button (R1, and a camera swipe while held) above it
//! - left of centre at the bottom: the d-pad
//! - top corners: L1 and L2, R1 and R2, with L3 and R3 below
//! - top centre: SELECT and START, whose pause menu has the settings
//!
//! A finger keeps the part it landed on until it lifts, so a stick or camera
//! drag never presses a button it crosses (dragging the camera over triangle
//! used to open the quick select ring).
//!
//! Nothing here but [`sdl`] touches a window system or a thread. [`Contacts`] turns finger
//! events into [`Touch`]es, [`TouchControls::apply`] turns those into pad
//! state, and the caller feeds the result to the pad, the camera, the overlay
//! and the vibrator.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub mod screen;
pub mod sdl;
#[cfg(any(test, all(feature = "sdl", target_os = "ios", target_abi = "sim")))]
mod sim_test;

/// Pad button bits, in the PS3 pad's digital button order.
pub mod pad {
    pub const SELECT: u16 = 1 << 0;
    pub const L3: u16 = 1 << 1;
    pub const R3: u16 = 1 << 2;
    pub const START: u16 = 1 << 3;
    pub const UP: u16 = 1 << 4;
    pub const RIGHT: u16 = 1 << 5;
    pub const DOWN: u16 = 1 << 6;
    pub const LEFT: u16 = 1 << 7;
    pub const L2: u16 = 1 << 8;
    pub const R2: u16 = 1 << 9;
    pub const L1: u16 = 1 << 10;
    pub const R1: u16 = 1 << 11;
    pub const TRIANGLE: u16 = 1 << 12;
    pub const CIRCLE: u16 = 1 << 13;
    pub const CROSS: u16 = 1 << 14;
    pub const SQUARE: u16 = 1 << 15;
}

/// How a layout entry is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Cross,
    Circle,
    Square,
    Triangle,
    Up,
    Down,
    Left,
    Right,
    Pill,
    /// The left stick's base.
    Stick,
    /// Fire and look, by the right thumb.
    Fire,
    /// The right stick.
    RightStick,
}

/// One part of the layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Button {
    /// Centre, as fractions of the frame's width and height.
    pub x: f32,
    pub y: f32,
    /// Radius as a fraction of the frame height.
    pub r: f32,
    pub shape: Shape,
    /// The pad bit it presses (0 for the sticks).
    pub mask: u16,
}

const fn b(x: f32, y: f32, r: f32, shape: Shape, mask: u16) -> Button {
    Button {
        x,
        y,
        r,
        shape,
        mask,
    }
}

/// The default layout. x positions are fractions of the width, so a wide
/// phone spreads the clusters apart instead of stretching the buttons.
pub const LAYOUT: [Button; PARTS] = [
    // face buttons, bottom right
    b(0.885, 0.83, 0.065, Shape::Cross, pad::CROSS),
    b(0.950, 0.69, 0.065, Shape::Circle, pad::CIRCLE),
    b(0.820, 0.69, 0.065, Shape::Square, pad::SQUARE),
    b(0.885, 0.55, 0.065, Shape::Triangle, pad::TRIANGLE),
    // d-pad, right of the left stick zone
    b(0.330, 0.73, 0.050, Shape::Up, pad::UP),
    b(0.330, 0.91, 0.050, Shape::Down, pad::DOWN),
    b(0.285, 0.82, 0.050, Shape::Left, pad::LEFT),
    b(0.375, 0.82, 0.050, Shape::Right, pad::RIGHT),
    // shoulders
    b(0.060, 0.10, 0.055, Shape::Pill, pad::L1),
    b(0.060, 0.26, 0.055, Shape::Pill, pad::L2),
    b(0.940, 0.10, 0.055, Shape::Pill, pad::R1),
    b(0.940, 0.26, 0.055, Shape::Pill, pad::R2),
    // select and start
    b(0.400, 0.06, 0.035, Shape::Pill, pad::SELECT),
    b(0.600, 0.06, 0.035, Shape::Pill, pad::START),
    // stick clicks, under the triggers
    b(0.060, 0.42, 0.045, Shape::Pill, pad::L3),
    b(0.940, 0.42, 0.045, Shape::Pill, pad::R3),
    // left stick base (drawn; its zone is the whole lower left)
    b(0.130, 0.72, 0.140, Shape::Stick, 0),
    // fire and look, by the right thumb: held, R1 (fire); dragged, the camera
    // turns as a camera swipe does, so aiming while shooting takes one thumb
    b(0.715, 0.52, 0.080, Shape::Fire, pad::R1),
    // the right stick, close by the face buttons, where the right thumb already is: a thumb
    // landing on it anchors there and its offset is the right stick (the
    // game's own camera)
    b(0.715, 0.80, 0.100, Shape::RightStick, 0),
];

/// How many parts the layout has.
pub const PARTS: usize = 19;

/// The layout index of the left stick's base.
pub const LEFT_STICK: usize = 16;
/// The layout index of the fire button.
pub const FIRE: usize = 17;
/// The layout index of the right stick.
pub const RIGHT_STICK: usize = 18;

/// The layout indices of the buttons a finger presses, and among them the d-pad's.
const BUTTONS: std::ops::Range<usize> = 0..LEFT_STICK;
const DPAD_UP_DOWN: [usize; 2] = [4, 5];
const DPAD_ACROSS: [usize; 2] = [6, 7];

/// The parts a right thumb goes between: they move together, so the gaps stay.
const RIGHT_THUMB: [usize; 6] = [0, 1, 2, 3, FIRE, RIGHT_STICK];

/// Space left between a camera cutout and a control moved clear of it, in frame heights.
const CUTOUT_GAP: f32 = 0.01;

/// The camera cutout at one side of the screen, or of the frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cutout {
    /// How far it reaches in from that side, as a fraction of the width. 0 for none.
    pub depth: f32,
    /// Its top and bottom, as fractions of the height.
    pub top: f32,
    pub bottom: f32,
}

/// The cutouts at the left and the right side.
pub type Cutouts = [Cutout; 2];

/// The left stick's zone: left of the first, a fraction of the width, and below the second, of the height.
const STICK_ZONE: (f32, f32) = (0.40, 0.33);

/// Thumb travel for full stick deflection, in frame heights.
const STICK_RANGE: f32 = 0.12;

/// How far a thumb drags off a part of the left side to hold the left stick after all, in frame
/// heights: more than a tap wanders, and enough of [`STICK_RANGE`] to set off at once.
const LATE_STICK: f32 = 0.08;

/// How far a camera swipe turns, in mouse counts per frame height. Swipes go
/// through the mouse camera path (0.003 rad a count at 100% speed), so a swipe
/// up the whole screen turns about 120 degrees and the mouse speed and invert
/// settings apply to it too.
const LOOK_COUNTS: f32 = 700.0;

/// The most fingers followed at once.
pub const MAX_FINGERS: usize = 10;

/// How far the left stick is pushed, of its full travel, for the hoverboots to boost, and how far
/// it comes back before they stop: short of the first they cruise at the stick's own speed. The
/// two are far apart because a thumb slips as the other one jumps, and the boots stop within a
/// second of letting go: a boost lost at a ramp's edge misses the jump.
const BOOST: (f32, f32) = (0.85, 0.4);

/// Maximum duration of the first tap and gap to the second touch (in ms) for
/// double-tap-and-hold sprint on the left stick.
pub const STICK_DOUBLE_TAP_MS: u64 = 320;

/// The PlayStation button pictures drawn over the buttons. The d-pad, the
/// sticks keep their vector shapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Cross,
    Circle,
    Square,
    Triangle,
    L1,
    L2,
    R1,
    R2,
    L3,
    R3,
    Start,
    Select,
}

impl Icon {
    pub const COUNT: usize = 12;

    /// The picture for a layout entry, if it has one.
    pub fn for_button(k: &Button) -> Option<Icon> {
        match k.shape {
            Shape::Cross => Some(Icon::Cross),
            Shape::Circle => Some(Icon::Circle),
            Shape::Square => Some(Icon::Square),
            Shape::Triangle => Some(Icon::Triangle),
            Shape::Pill => match k.mask {
                pad::L1 => Some(Icon::L1),
                pad::L2 => Some(Icon::L2),
                pad::R1 => Some(Icon::R1),
                pad::R2 => Some(Icon::R2),
                pad::L3 => Some(Icon::L3),
                pad::R3 => Some(Icon::R3),
                pad::START => Some(Icon::Start),
                pad::SELECT => Some(Icon::Select),
                _ => None,
            },
            _ => None,
        }
    }
}

/// How camera swipes reach the game.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CameraMode {
    /// Swipes turn the camera directly, as a mouse does.
    #[default]
    Direct,
    /// Swipes move the right stick by their speed, as the first touch
    /// controls did. One finger steers at a time.
    Stick,
}

/// How the left stick answers the thumb.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StickResponse {
    #[default]
    Linear,
    /// Small moves move slowly (squared), for walking a ledge or lining up a
    /// puzzle. Full travel is still full speed.
    Fine,
}

/// The groups of parts the player can hide (the launcher's Controls page).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    pub dpad: bool,
    /// L1, L2, R1 and R2.
    pub shoulders: bool,
    /// L3 and R3.
    pub clicks: bool,
    /// SELECT and START.
    pub menu: bool,
    pub fire: bool,
    /// The left stick's base. Hidden, the lower left still takes a thumb as a floating stick.
    pub left_stick: bool,
    /// Hidden, its spot is the camera like the rest of the right side.
    pub right_stick: bool,
}

impl Default for Shown {
    fn default() -> Self {
        Shown {
            dpad: true,
            shoulders: true,
            clicks: true,
            menu: true,
            fire: false,
            left_stick: true,
            right_stick: true,
        }
    }
}

impl Shown {
    /// Whether the part at a layout index is shown.
    fn part(&self, i: usize) -> bool {
        match i {
            4..=7 => self.dpad,
            8..=11 => self.shoulders,
            12 | 13 => self.menu,
            14 | 15 => self.clicks,
            FIRE => self.fire,
            LEFT_STICK => self.left_stick,
            RIGHT_STICK => self.right_stick,
            _ => true,
        }
    }
}

/// The player's touch settings, already clamped to their ranges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Button size, 0.6 to 1.6 of the default. Positions stay, the buttons and
    /// their hit areas grow.
    pub size: f32,
    /// Overlay opacity, 0.05 to 1. Faint by default, so the game shows through.
    pub opacity: f32,
    /// Which groups of parts are shown. A hidden part is neither drawn nor hit.
    pub shown: Shown,
    /// Moves the side clusters toward the middle, 0 to 0.15 of the width.
    pub inset: f32,
    /// Lifts the lower clusters, 0 to 0.2 of the height.
    pub raise: f32,
    /// L2 and R2 at the top corners with L1 and R1 under them. Off puts L1
    /// and R1 on top, as the pad's shoulders sit.
    pub triggers_top: bool,
    /// How far a camera swipe turns, 0.25 to 4 of the default.
    pub camera_speed: f32,
    /// A short buzz on each button press.
    pub haptics: bool,
    pub camera: CameraMode,
    /// Thumb travel for full speed, 0.5 to 1.5 of the default. More and a
    /// thumb landing near the edge couldn't reach full speed.
    pub stick_travel: f32,
    /// The share of the travel that does nothing, 0 to 0.4.
    pub deadzone: f32,
    pub response: StickResponse,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            size: 1.0,
            opacity: 0.35,
            shown: Shown::default(),
            inset: 0.0,
            raise: 0.0,
            triggers_top: true,
            camera_speed: 1.0,
            // On by default where the phone's own vibrator is known to work.
            haptics: cfg!(target_os = "android"),
            camera: CameraMode::Direct,
            stick_travel: 1.0,
            deadzone: 0.0,
            response: StickResponse::Linear,
        }
    }
}

/// The leading number of a setting's text, as C's atof reads it ("80%" is 80,
/// text that isn't a number is 0).
fn leading_number(s: &str) -> f32 {
    let s = s.trim_start();
    let mut best = 0.0;
    for end in 1..=s.len() {
        if !s.is_char_boundary(end) {
            continue;
        }
        if let Ok(v) = s[..end].parse::<f32>() {
            best = v;
        }
    }
    best
}

/// A percentage setting as a fraction clamped to lo..=hi (NaN and text that
/// isn't a number end up at lo). None when unset or empty.
fn percent(v: Option<String>, lo: f32, hi: f32) -> Option<f32> {
    let v = v.filter(|s| !s.is_empty())?;
    let k = leading_number(&v) / 100.0;
    Some(if k.is_nan() || k < lo { lo } else { k.min(hi) })
}

impl Settings {
    /// Reads the settings through `get`, which returns a setting's text by its
    /// name: TOUCH_SIZE, TOUCH_OPACITY, TOUCH_STICK_TRAVEL and TOUCH_DEADZONE
    /// in percent, TOUCH_HAPTICS (0 or 1), TOUCH_CAMERA (stick or direct) and
    /// TOUCH_STICK_RESPONSE (fine or linear). TOUCH_INSET, TOUCH_RAISE and
    /// TOUCH_CAM_SENS are percent too. TOUCH_DPAD, TOUCH_SHOULDERS,
    /// TOUCH_CLICKS, TOUCH_MENU, TOUCH_LSTICK, TOUCH_RSTICK and TOUCH_TRIGGERS_TOP are on
    /// unless they start with 0. TOUCH_FIRE is off unless it starts with 1 (circle
    /// fires in this game, so the crosshair button only took screen space). Unset ones keep
    /// their defaults.
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Self {
        let d = Settings::default();
        let first = |name: &str| get(name).and_then(|s| s.chars().next());
        let on = |name: &str| first(name) != Some('0');
        Settings {
            size: percent(get("TOUCH_SIZE"), 0.6, 1.6).unwrap_or(d.size),
            opacity: percent(get("TOUCH_OPACITY"), 0.05, 1.0).unwrap_or(d.opacity),
            shown: Shown {
                dpad: on("TOUCH_DPAD"),
                shoulders: on("TOUCH_SHOULDERS"),
                clicks: on("TOUCH_CLICKS"),
                menu: on("TOUCH_MENU"),
                fire: first("TOUCH_FIRE") == Some('1'),
                left_stick: on("TOUCH_LSTICK"),
                right_stick: on("TOUCH_RSTICK"),
            },
            inset: percent(get("TOUCH_INSET"), 0.0, 0.15).unwrap_or(d.inset),
            raise: percent(get("TOUCH_RAISE"), 0.0, 0.2).unwrap_or(d.raise),
            triggers_top: on("TOUCH_TRIGGERS_TOP"),
            camera_speed: percent(get("TOUCH_CAM_SENS"), 0.25, 4.0).unwrap_or(d.camera_speed),
            haptics: match first("TOUCH_HAPTICS") {
                Some('0') => false,
                Some('1') => true,
                _ => d.haptics,
            },
            camera: if get("TOUCH_CAMERA").as_deref() == Some("stick") {
                CameraMode::Stick
            } else {
                CameraMode::Direct
            },
            stick_travel: percent(get("TOUCH_STICK_TRAVEL"), 0.5, 1.5).unwrap_or(d.stick_travel),
            deadzone: percent(get("TOUCH_DEADZONE"), 0.0, 0.4).unwrap_or(d.deadzone),
            response: if get("TOUCH_STICK_RESPONSE").as_deref() == Some("fine") {
                StickResponse::Fine
            } else {
                StickResponse::Linear
            },
        }
    }

    /// Whether the touch controls are on when the player hasn't said: on
    /// phones and tablets, off on computers.
    pub fn enabled_by_default() -> bool {
        cfg!(any(target_os = "android", target_os = "ios"))
    }
}

/// One finger on the screen, in frame coordinates (0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Touch {
    /// Unique for each touch: a finger lifted and put down again is a new id.
    pub id: i64,
    pub x: f32,
    pub y: f32,
    /// Where it touched down, when known. Its part is chosen there, even when
    /// the first poll sees it already moved; otherwise at (x, y).
    pub landed: Option<(f32, f32)>,
}

/// The left stick as the overlay draws it: the anchor where the thumb landed
/// and the knob, in frame coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StickShown {
    pub ax: f32,
    pub ay: f32,
    pub tx: f32,
    pub ty: f32,
}

/// What one [`TouchControls::apply`] gives back.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Output {
    /// Pad buttons held ([`pad`] bits).
    pub buttons: u16,
    /// Buttons the left stick holds while it is pushed ([`pad::R2`], the boost): down for as long,
    /// so a button set to toggle must not count them as presses.
    pub held: u16,
    /// The left stick bytes (128 is centre) while a finger holds the stick.
    /// None leaves the stick to the other pad sources.
    pub left_stick: Option<(u8, u8)>,
    /// Layout indices pressed, one bit each.
    pub pressed: u32,
    /// The stick for the overlay, while a finger holds it.
    pub stick: Option<StickShown>,
    /// The right stick bytes while a thumb holds the right stick. They win
    /// over [`TouchControls::camera_stick`]'s.
    pub right_stick: Option<(u8, u8)>,
    /// The right stick for the overlay, while a thumb holds it.
    pub right_stick_shown: Option<StickShown>,
    /// A button was newly pressed (a slide onto the next button counts) and
    /// haptics are on: buzz the vibrator.
    pub buzz: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Button,
    Stick,
    Look,
    /// Landed on the fire button: R1 for as long as it's down, wherever it
    /// slides, and its movement turns the camera as a camera swipe does.
    Fire,
    /// Landed on the right stick: anchored there, its offset is the right
    /// stick.
    RightStick,
    /// Landed where nothing takes it (the upper left, the stick zone while the
    /// stick has a finger, or a second camera finger in stick mode): does
    /// nothing until it lifts, or drags onto the free left stick.
    Idle,
}

#[derive(Clone, Copy, Debug)]
struct Finger {
    id: i64,
    role: Role,
    // the camera finger's last position, and where any other landed
    lx: f32,
    ly: f32,
}

/// The right stick from camera swipes, in [`CameraMode::Stick`].
#[derive(Clone, Copy, Debug)]
struct CameraStick {
    acc_x: f32,
    acc_y: f32,
    t0: Option<u64>,
    moved: Option<u64>,
    rx: u8,
    ry: u8,
}

impl Default for CameraStick {
    fn default() -> Self {
        CameraStick {
            acc_x: 0.0,
            acc_y: 0.0,
            t0: None,
            moved: None,
            rx: 128,
            ry: 128,
        }
    }
}

/// The touch controls' state. One thread owns it (the pad poll); the caller
/// publishes [`Output`] to the overlay however it shares state.
#[derive(Clone, Debug)]
pub struct TouchControls {
    settings: Settings,
    /// The layout at the player's settings.
    base: [Button; PARTS],
    /// The same, clear of the cutouts.
    layout: [Button; PARTS],
    fingers: Vec<Finger>,
    anchor: (f32, f32),
    right_anchor: (f32, f32),
    look_x: f32,
    look_y: f32,
    held: u32,
    cam: CameraStick,
    stick_down_ms: Option<u64>,
    last_stick_tap_ms: Option<u64>,
    stick_sprinting: bool,
    /// Ratchet is on the hoverboots, and the left stick boosts them.
    hoverboots: bool,
    boosting: bool,
    rstick_down_ms: Option<u64>,
    last_rstick_tap_ms: Option<u64>,
    rstick_clicking: bool,
}

/// The pull on the boosting stick, from the game's thread: the bearing's bits over the strength's,
/// 0 with none.
static PULL: AtomicU64 = AtomicU64::new(0);
/// The left stick is held on the hoverboots, for the game's thread.
static RIDES: AtomicBool = AtomicBool::new(false);

/// Whether the touch stick steers the hoverboots now.
pub fn rides() -> bool {
    RIDES.load(Ordering::Relaxed)
}

/// How much of the way to a pad's bearing the stick leans at full strength, the most it leans,
/// and how far off the pad the player pushes before it lets go (radians).
const LEAN: f32 = 0.6;
const LEAN_MOST: f32 = 0.35;
const LEAN_OFF: f32 = 0.6;

/// While Ratchet boosts at a ramp or a pad: which way it lies from the camera, in radians
/// (positive to the right), and how strongly it draws, 0 to 1. None when none does.
pub fn set_pull(pull: Option<(f32, f32)>) {
    let bits = pull.map_or(0, |(b, s)| {
        u64::from(b.to_bits()) << 32 | u64::from(s.to_bits())
    });
    PULL.store(bits, Ordering::Relaxed);
}

/// The direction (right, down) of the stick, leaned toward the pull.
fn lean((dx, dy): (f32, f32), bits: u64) -> (f32, f32) {
    use std::f32::consts::{PI, TAU};
    let strength = f32::from_bits(bits as u32);
    if strength <= 0.0 {
        return (dx, dy);
    }
    let pushed = dx.atan2(-dy);
    let off = (f32::from_bits((bits >> 32) as u32) - pushed + PI).rem_euclid(TAU) - PI;
    if off.abs() > LEAN_OFF {
        return (dx, dy);
    }
    let (sin, cos) = (off * LEAN * strength)
        .clamp(-LEAN_MOST, LEAN_MOST)
        .sin_cos();
    (dx * cos - dy * sin, dx * sin + dy * cos)
}

fn axis(d: f32) -> u8 {
    let v = (d / STICK_RANGE).clamp(-1.0, 1.0);
    (128.0 + v * 127.0).round().clamp(0.0, 255.0) as u8
}

/// How far a part has to move in from a side to be clear of its cutout, as a fraction of the
/// width. `x` is the part's centre from that side.
fn under(x: f32, k: &Button, cutout: &Cutout, aspect: f32) -> f32 {
    let beside = k.y + k.r > cutout.top && k.y - k.r < cutout.bottom;
    if k.r <= 0.0 || cutout.depth <= 0.0 || !beside {
        return 0.0;
    }
    (cutout.depth + (k.r + CUTOUT_GAP) / aspect - x).max(0.0)
}

impl TouchControls {
    pub fn new(settings: Settings) -> Self {
        let mut layout = LAYOUT;
        for (i, k) in layout.iter_mut().enumerate() {
            if settings.triggers_top && (8..=11).contains(&i) {
                // 8 and 9 (L1, L2), 10 and 11 (R1, R2) trade heights
                k.y = LAYOUT[i ^ 1].y;
            }
            k.r = if settings.shown.part(i) {
                k.r * settings.size
            } else {
                0.0
            };
            // the side clusters, not SELECT and START
            if !(12..=13).contains(&i) {
                k.x += if k.x < 0.5 {
                    settings.inset
                } else {
                    -settings.inset
                };
            }
            // face buttons, d-pad, both sticks, fire
            if k.y > 0.5 {
                k.y -= settings.raise;
            }
        }
        TouchControls {
            settings,
            base: layout,
            layout,
            fingers: Vec::with_capacity(MAX_FINGERS),
            anchor: (0.0, 0.0),
            right_anchor: (0.0, 0.0),
            look_x: 0.0,
            look_y: 0.0,
            held: 0,
            cam: CameraStick::default(),
            stick_down_ms: None,
            last_stick_tap_ms: None,
            stick_sprinting: false,
            hoverboots: false,
            boosting: false,
            rstick_down_ms: None,
            last_rstick_tap_ms: None,
            rstick_clicking: false,
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The layout at the player's settings, clear of the cutouts.
    pub fn layout(&self) -> &[Button; PARTS] {
        &self.layout
    }

    /// Moves the parts that would sit under a camera cutout toward the middle, just clear of it,
    /// on top of the player's own inset. The rest stay where they are. The cutouts are in frame
    /// coordinates; `aspect` is the frame's width over its height.
    pub fn clear_of(&mut self, cutouts: &Cutouts, aspect: f32) {
        self.layout = self.base;
        let [left, right] = cutouts;
        for i in 0..PARTS {
            let k = &self.base[i];
            self.layout[i].x += under(k.x, k, left, aspect) - under(1.0 - k.x, k, right, aspect);
        }
        let moved = RIGHT_THUMB
            .map(|i| self.layout[i].x - self.base[i].x)
            .into_iter()
            .fold(0.0, f32::min);
        for i in RIGHT_THUMB {
            self.layout[i].x = self.base[i].x + moved;
        }
    }

    /// Forgets every finger, the held buttons and any camera motion not yet
    /// taken. Call it while the controls are hidden (Settings open, a
    /// controller connected), so a finger held across that starts over
    /// instead of jumping, and the first press after it buzzes.
    pub fn reset(&mut self) {
        self.fingers.clear();
        self.look_x = 0.0;
        self.look_y = 0.0;
        self.held = 0;
        self.cam = CameraStick::default();
        self.stick_down_ms = None;
        self.last_stick_tap_ms = None;
        self.stick_sprinting = false;
        self.boosting = false;
        RIDES.store(false, Ordering::Relaxed);
        self.rstick_down_ms = None;
        self.last_rstick_tap_ms = None;
        self.rstick_clicking = false;
    }

    /// Ratchet is on the hoverboots: the game accelerates them with R2 held, which on a screen
    /// takes the thumb that looks and jumps. The left stick pushed all the way holds it instead
    /// (owner, 2026-12-22). The button works as before.
    pub fn set_hoverboots(&mut self, on: bool) {
        self.hoverboots = on;
    }

    /// The left stick the hoverboots get when it boosts them, None when it doesn't: pushed all the
    /// way in its direction, leaned toward a pad he rides at, as the game drops the boost of a stick that isn't pushed far enough.
    fn boost(&mut self, (x, y): (u8, u8)) -> Option<(u8, u8)> {
        let far = |v: u8| (f32::from(v) - 128.0) / 127.0;
        let (dx, dy) = (far(x), far(y));
        let push = dx.hypot(dy);
        let past = if self.boosting { BOOST.1 } else { BOOST.0 };
        self.boosting = self.hoverboots && push >= past;
        let full = STICK_RANGE / push.min(1.0);
        self.boosting.then(|| {
            let (dx, dy) = lean((dx, dy), PULL.load(Ordering::Relaxed));
            (axis(dx * full), axis(dy * full))
        })
    }

    /// How far a point is from part `i`, in its radii, within its generous hit area.
    fn reach(&self, i: usize, x: f32, y: f32, aspect: f32) -> Option<f32> {
        let k = &self.layout[i];
        let far = ((x - k.x) * aspect).hypot(y - k.y);
        (k.r > 0.0 && far <= k.r * 1.25).then_some(far / k.r)
    }

    /// The nearest of `parts` a point is on. Big buttons overlap, and one tap presses one.
    fn nearest(
        &self,
        parts: impl IntoIterator<Item = usize>,
        x: f32,
        y: f32,
        aspect: f32,
    ) -> Option<usize> {
        parts
            .into_iter()
            .filter_map(|i| Some((i, self.reach(i, x, y, aspect)?)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// The button under a point: its pad bit and layout index, or None when it's on none. Between
    /// two sides of the d-pad it is both, a diagonal.
    fn hit(&self, x: f32, y: f32, aspect: f32) -> Option<(u16, u32)> {
        let first = self.nearest(BUTTONS, x, y, aspect)?;
        let across = match self.layout[first].shape {
            Shape::Up | Shape::Down => self.nearest(DPAD_ACROSS, x, y, aspect),
            Shape::Left | Shape::Right => self.nearest(DPAD_UP_DOWN, x, y, aspect),
            _ => None,
        };
        let on =
            |(bits, pressed): (u16, u32), i: usize| (bits | self.layout[i].mask, pressed | 1 << i);
        Some(across.into_iter().fold(on((0, 0), first), on))
    }

    fn role_taken(&self, role: Role) -> bool {
        // Every finger in the table is still down (lifted ones leave first),
        // so one held from earlier polls counts even when this poll lists it
        // after the new finger.
        self.fingers.iter().any(|f| f.role == role)
    }

    /// Whether finger `i`, now at (x, y), missed the left stick and moves as if it held it. The d-pad and
    /// L3 lie inside the stick's zone, and a thumb that lands on one, or above the zone, should still
    /// steer when it drags. A tap stays a tap, and a slide onto the next button presses that.
    fn late_stick(&self, i: usize, x: f32, y: f32, aspect: f32) -> bool {
        let f = self.fingers[i];
        let missed = match f.role {
            // Not L1 and L2, above the zone: a held one that slips doesn't walk.
            Role::Button => f.ly > STICK_ZONE.1,
            Role::Idle => true,
            _ => false,
        };
        missed
            && f.lx < STICK_ZONE.0
            && ((x - f.lx) * aspect).hypot(y - f.ly) >= LATE_STICK
            && !self.role_taken(Role::Stick)
            && self.hit(x, y, aspect).is_none()
    }

    /// The left stick from the thumb's offset (frame heights). The dead zone
    /// and response act on the distance, so the direction is kept, and a
    /// tuned stick saturates along it. With the default settings each axis is
    /// clamped on its own, as the first touch controls did. Returns the bytes
    /// and, when tuned, the deflection (-1..1 a side) for the knob.
    fn stick(&self, dx: f32, dy: f32) -> ((u8, u8), Option<(f32, f32)>) {
        let s = &self.settings;
        if s.deadzone <= 0.0 && s.response == StickResponse::Linear && s.stick_travel == 1.0 {
            return ((axis(dx), axis(dy)), None);
        }
        let r = STICK_RANGE * s.stick_travel;
        let m = (dx * dx + dy * dy).sqrt() / r;
        if m <= s.deadzone {
            return ((128, 128), Some((0.0, 0.0)));
        }
        let mut v = ((m - s.deadzone) / (1.0 - s.deadzone)).min(1.0);
        if s.response == StickResponse::Fine {
            v *= v;
        }
        let (fx, fy) = (dx / r * (v / m), dy / r * (v / m));
        (
            (axis(fx * STICK_RANGE), axis(fy * STICK_RANGE)),
            Some((fx, fy)),
        )
    }

    /// Takes the fingers down now. Each keeps the part it landed on (a
    /// button, the left stick or the camera) until it's no longer listed.
    /// `aspect` is the frame's width over its height.
    pub fn apply(&mut self, touches: &[Touch], aspect: f32) -> Output {
        self.apply_at(touches, aspect, None)
    }

    /// Like [`TouchControls::apply`], with a monotonic millisecond timestamp so
    /// a double-tap-and-hold on the left stick holds [`pad::L3`] (sprint) until
    /// that thumb lifts.
    pub fn apply_at(&mut self, touches: &[Touch], aspect: f32, now_ms: Option<u64>) -> Output {
        let mut out = Output::default();
        let stick_lifted = self
            .fingers
            .iter()
            .any(|f| f.role == Role::Stick && !touches.iter().any(|t| t.id == f.id));
        if stick_lifted {
            self.stick_sprinting = false;
            self.boosting = false;
            if let (Some(now), Some(down)) = (now_ms, self.stick_down_ms) {
                self.last_stick_tap_ms =
                    (now.saturating_sub(down) <= STICK_DOUBLE_TAP_MS).then_some(now);
            }
            self.stick_down_ms = None;
        }
        let rstick_lifted = self
            .fingers
            .iter()
            .any(|f| f.role == Role::RightStick && !touches.iter().any(|t| t.id == f.id));
        if rstick_lifted {
            self.rstick_clicking = false;
            if let (Some(now), Some(down)) = (now_ms, self.rstick_down_ms) {
                self.last_rstick_tap_ms =
                    (now.saturating_sub(down) <= STICK_DOUBLE_TAP_MS).then_some(now);
            }
            self.rstick_down_ms = None;
        }
        let mut sprint_engaged = false;
        // Lifted fingers let go of their part first, so a finger that lands
        // in the same poll as the stick's finger lifts can take the stick.
        self.fingers
            .retain(|f| touches.iter().any(|t| t.id == f.id));
        for t in touches {
            let i = match self.fingers.iter().position(|f| f.id == t.id) {
                Some(i) => i,
                None if self.fingers.len() < MAX_FINGERS => {
                    let (px, py) = t.landed.unwrap_or((t.x, t.y));
                    let free = [(FIRE, Role::Fire), (RIGHT_STICK, Role::RightStick)]
                        .into_iter()
                        .filter(|&(_, role)| !self.role_taken(role))
                        .map(|(i, _)| i);
                    let on = self.nearest(BUTTONS.chain(free), px, py, aspect);
                    let role = if on == Some(FIRE) {
                        Role::Fire
                    } else if on == Some(RIGHT_STICK) {
                        self.right_anchor = (px, py);
                        self.rstick_down_ms = now_ms;
                        self.rstick_clicking = match (now_ms, self.last_rstick_tap_ms) {
                            (Some(now), Some(prev))
                                if now.saturating_sub(prev) <= STICK_DOUBLE_TAP_MS =>
                            {
                                self.last_rstick_tap_ms = None;
                                sprint_engaged = true;
                                true
                            }
                            _ => false,
                        };
                        Role::RightStick
                    } else if on.is_some() {
                        Role::Button
                    } else if px < STICK_ZONE.0
                        && py > STICK_ZONE.1
                        && !self.role_taken(Role::Stick)
                    {
                        self.anchor = (px, py);
                        self.stick_down_ms = now_ms;
                        self.stick_sprinting = match (now_ms, self.last_stick_tap_ms) {
                            (Some(now), Some(prev))
                                if now.saturating_sub(prev) <= STICK_DOUBLE_TAP_MS =>
                            {
                                self.last_stick_tap_ms = None;
                                sprint_engaged = true;
                                true
                            }
                            _ => false,
                        };
                        Role::Stick
                    } else if px >= STICK_ZONE.0
                        && !(self.settings.camera == CameraMode::Stick
                            && self.role_taken(Role::Look))
                    {
                        Role::Look
                    } else {
                        Role::Idle
                    };
                    self.fingers.push(Finger {
                        id: t.id,
                        role,
                        lx: px,
                        ly: py,
                    });
                    self.fingers.len() - 1
                }
                None => continue,
            };
            let (x, y) = (t.x, t.y);
            if self.late_stick(i, x, y, aspect) {
                let f = &mut self.fingers[i];
                f.role = Role::Stick;
                self.anchor = (f.lx, f.ly);
            }
            match self.fingers[i].role {
                Role::Button => {
                    if let Some((bits, pressed)) = self.hit(x, y, aspect) {
                        out.buttons |= bits;
                        out.pressed |= pressed;
                    }
                }
                Role::Stick => {
                    let (ax, ay) = self.anchor;
                    let (bytes, tuned) = self.stick((x - ax) * aspect, y - ay);
                    let boost = self.boost(bytes);
                    out.left_stick = Some(boost.unwrap_or(bytes));
                    // The boots have no sprint: L3 is for running.
                    if self.stick_sprinting && !self.hoverboots {
                        out.buttons |= pad::L3;
                    }
                    if boost.is_some() {
                        out.held |= pad::R2;
                    }
                    // A tuned knob shows the stick the game gets (within 0.85
                    // of the base's radius): still in the dead zone, at the
                    // edge at full speed.
                    let (tx, ty) = match tuned {
                        Some((fx, fy)) => {
                            // The base's size even while it is hidden (its radius is 0 then).
                            let kr = 0.85 * LAYOUT[LEFT_STICK].r * self.settings.size;
                            (ax + fx * kr / aspect, ay + fy * kr)
                        }
                        None => (x, y),
                    };
                    out.stick = Some(StickShown { ax, ay, tx, ty });
                }
                Role::RightStick => {
                    // As the left stick: the same travel, dead zone and
                    // response, the knob held to what the game gets.
                    let (ax, ay) = self.right_anchor;
                    let (bytes, tuned) = self.stick((x - ax) * aspect, y - ay);
                    out.right_stick = Some(bytes);
                    if self.rstick_clicking {
                        out.buttons |= pad::R3;
                    }
                    let (tx, ty) = match tuned {
                        Some((fx, fy)) => {
                            let kr = 0.85 * self.layout[RIGHT_STICK].r;
                            (ax + fx * kr / aspect, ay + fy * kr)
                        }
                        None => (x, y),
                    };
                    out.right_stick_shown = Some(StickShown { ax, ay, tx, ty });
                }
                role @ (Role::Look | Role::Fire) => {
                    if role == Role::Fire {
                        out.buttons |= self.layout[FIRE].mask;
                        out.pressed |= 1 << FIRE;
                    }
                    let speed = LOOK_COUNTS * self.settings.camera_speed;
                    let f = &mut self.fingers[i];
                    self.look_x += (x - f.lx) * aspect * speed;
                    self.look_y += (y - f.ly) * speed;
                    f.lx = x;
                    f.ly = y;
                }
                Role::Idle => {}
            }
        }
        let stick = self.hoverboots && self.role_taken(Role::Stick);
        RIDES.store(stick, Ordering::Relaxed);
        out.buzz = self.settings.haptics && (out.pressed & !self.held != 0 || sprint_engaged);
        self.held = out.pressed;
        if self.boosting {
            // Its button lights up, without the buzz of a press.
            let r2 = self.layout.iter().position(|k| k.mask == pad::R2);
            out.pressed |= r2.map_or(0, |i| 1 << i);
        }
        out
    }

    /// Camera motion since the last call, in mouse counts, for the mouse
    /// camera path. Whole counts only; the rest waits for the next call. None
    /// in [`CameraMode::Stick`], where [`TouchControls::camera_stick`] has it.
    pub fn take_look(&mut self) -> Option<(i32, i32)> {
        if self.settings.camera == CameraMode::Stick {
            return None;
        }
        let (dx, dy) = (self.look_x as i32, self.look_y as i32);
        self.look_x -= dx as f32;
        self.look_y -= dy as f32;
        Some((dx, dy))
    }

    /// In [`CameraMode::Stick`], the right stick bytes from the swipe's speed,
    /// once per pad poll after [`TouchControls::apply`]. `now_ms` is a
    /// monotonic clock. The speed is measured over 16 ms or more, so it
    /// doesn't change with how often the pad is polled, and held until the
    /// next measure, so a poll the game doesn't read can't lose it. The scale
    /// is the first touch controls' at 60 polls a second: 360 counts a second
    /// per unit of deflection. 50 ms without motion lets it back to centre.
    pub fn camera_stick(&mut self, now_ms: u64) -> Option<(u8, u8)> {
        if self.settings.camera != CameraMode::Stick {
            return None;
        }
        let c = &mut self.cam;
        c.acc_x += self.look_x;
        c.acc_y += self.look_y;
        if self.look_x != 0.0 || self.look_y != 0.0 {
            c.moved = Some(now_ms);
        }
        self.look_x = 0.0;
        self.look_y = 0.0;
        let t0 = *c.t0.get_or_insert(now_ms);
        if now_ms - t0 >= 16 {
            let secs = (now_ms - t0) as f32 / 1000.0;
            c.rx = axis(c.acc_x / secs / 360.0 * STICK_RANGE);
            c.ry = axis(c.acc_y / secs / 360.0 * STICK_RANGE);
            c.acc_x = 0.0;
            c.acc_y = 0.0;
            c.t0 = Some(now_ms);
        }
        if c.moved.is_none_or(|m| now_ms - m > 50) {
            c.rx = 128;
            c.ry = 128;
        }
        Some((c.rx, c.ry))
    }
}

/// Where the frame sits on the screen (normalised x0, y0 to x1, y1) and its
/// shape there (width over height in pixels). Touches are mapped into it, as
/// the overlay is drawn in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub aspect: f32,
}

impl FrameRect {
    /// None unless the rectangle has an area and a shape.
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32, aspect: f32) -> Option<Self> {
        (x1 > x0 && y1 > y0 && aspect > 0.0).then_some(FrameRect {
            x0,
            y0,
            x1,
            y1,
            aspect,
        })
    }

    /// A screen point in frame coordinates.
    pub fn map(&self, x: f32, y: f32) -> (f32, f32) {
        (
            (x - self.x0) / (self.x1 - self.x0),
            (y - self.y0) / (self.y1 - self.y0),
        )
    }
}

impl FrameRect {
    /// The screen's cutouts in frame coordinates. Bars beside the frame take up their share.
    fn cutouts(&self, screen: &Cutouts) -> Cutouts {
        let (w, h) = (self.x1 - self.x0, self.y1 - self.y0);
        let bars = [self.x0, 1.0 - self.x1];
        [0, 1].map(|i| Cutout {
            depth: ((screen[i].depth - bars[i]) / w).max(0.0),
            top: (screen[i].top - self.y0) / h,
            bottom: (screen[i].bottom - self.y0) / h,
        })
    }
}

/// Taps kept for the next poll at most.
const MAX_PENDING_TAPS: usize = 4;

#[derive(Clone, Copy, Debug)]
struct Contact {
    device: i64,
    finger: i64,
    // down while the controls were hidden: left out until it lifts, so it
    // doesn't replay a drag or resume a stick
    held_over: bool,
    // handed to a poll at least once
    seen: bool,
    // lifted before any poll saw it: kept for one poll, so a quick tap
    // between two pad reads still presses its button once
    lifted: bool,
    touch: Touch,
}

/// The fingers down, kept from the window system's touch events (on whatever
/// thread delivers them) in screen coordinates. Each touch gets its own id,
/// so a finger id the system reuses after a lift starts a new touch.
#[derive(Clone, Debug, Default)]
pub struct Contacts {
    list: Vec<Contact>,
    serial: i64,
}

impl Contacts {
    /// A finger down, or moved. A finger id is only unique on its own touch
    /// device. Motion for a finger never seen down starts a touch there.
    pub fn down_or_move(&mut self, device: i64, finger: i64, x: f32, y: f32, down: bool) {
        let i = self
            .list
            .iter()
            .position(|c| c.device == device && c.finger == finger && !c.lifted);
        match i {
            Some(i) if !down => {
                self.list[i].touch.x = x;
                self.list[i].touch.y = y;
            }
            _ => {
                if i.is_none() && self.list.len() == MAX_FINGERS {
                    return;
                }
                self.serial += 1;
                let c = Contact {
                    device,
                    finger,
                    held_over: false,
                    seen: false,
                    lifted: false,
                    touch: Touch {
                        id: self.serial,
                        x,
                        y,
                        landed: Some((x, y)),
                    },
                };
                match i {
                    Some(i) => self.list[i] = c,
                    None => self.list.push(c),
                }
            }
        }
    }

    /// A finger lifted. One no poll has seen yet stays for the next poll, so
    /// a tap shorter than the time between two pad reads isn't lost.
    pub fn up(&mut self, device: i64, finger: i64) {
        if let Some(c) = self.list.iter_mut().find(|c| {
            c.device == device && c.finger == finger && !c.seen && !c.lifted && !c.held_over
        }) {
            c.lifted = true;
        }
        self.list
            .retain(|c| c.lifted || !(c.device == device && c.finger == finger));
        // While no poll runs (controls hidden, a menu) taps would pile up and all press at
        // the next poll: keep only the newest few.
        let lifted = self.list.iter().filter(|c| c.lifted).count();
        if lifted > MAX_PENDING_TAPS {
            let mut drop = lifted - MAX_PENDING_TAPS;
            self.list.retain(|c| {
                let gone = drop > 0 && c.lifted;
                drop -= usize::from(gone);
                !gone
            });
        }
    }

    /// Marks every finger down now as held over, to be ignored until it lifts.
    /// Call it with [`TouchControls::reset`].
    pub fn hold_over(&mut self) {
        // Taps that lifted before this are from before the reset: never pressed after it.
        self.list.retain(|c| !c.lifted);
        for c in &mut self.list {
            c.held_over = true;
        }
    }

    /// The fingers to hand to [`TouchControls::apply`], in frame coordinates:
    /// one pad poll. Taps that lifted before it are in it once, then gone.
    pub fn touches(&mut self, frame: &FrameRect) -> Vec<Touch> {
        let out = self
            .list
            .iter()
            .filter(|c| !c.held_over)
            .map(|c| {
                let (x, y) = frame.map(c.touch.x, c.touch.y);
                Touch {
                    id: c.touch.id,
                    x,
                    y,
                    landed: c.touch.landed.map(|(x0, y0)| frame.map(x0, y0)),
                }
            })
            .collect();
        self.list.retain(|c| !c.lifted);
        for c in &mut self.list {
            c.seen = true;
        }
        out
    }
}
