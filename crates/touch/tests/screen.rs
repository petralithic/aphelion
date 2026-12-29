//! The controls as the game's threads use them, end to end.

use aphelion_touch::screen::{Kind, Polled, Screen};
use aphelion_touch::{Cutout, Cutouts, Icon, LAYOUT, Settings, Shape, pad};

const NONE: Cutouts = [Cutout {
    depth: 0.0,
    top: 0.0,
    bottom: 0.0,
}; 2];

fn screen() -> Screen {
    let settings = Settings::from_vars(|k| (k == "TOUCH_HAPTICS").then(|| "1".into()));
    Screen::new(settings, Some("1"))
}

fn poll(s: &Screen) -> Polled {
    s.poll(16.0 / 9.0, 0, false)
}

/// With the frame letterboxed into the middle half of the screen's height.
fn letterboxed() -> Screen {
    let s = screen();
    s.set_frame([0.0, 0.25, 1.0, 0.75], 16.0 / 9.0, NONE);
    s
}

#[test]
fn layout_and_pictures() {
    let s = screen();
    let parts = s.layout();
    assert_eq!(parts.len(), 19);
    assert_eq!((parts[0].shape, parts[0].mask), (Shape::Cross, pad::CROSS));
    // The numbers the renderer's C knows the shapes by (TC_SHAPE_*).
    let shapes = [parts[0], parts[18], parts[16], parts[17]].map(|k| k.shape as i32);
    assert_eq!(shapes, [0, 11, 9, 10]);
    let icon = |i: usize| Icon::for_button(&parts[i]).map(|k| k as usize);
    assert_eq!(icon(0), Some(0));
    assert_eq!(icon(9), Some(5), "L2");
    assert!((s.opacity() - 0.35).abs() < 1e-6);
}

#[test]
fn auto_mode_hides_for_a_gamepad() {
    let s = screen();
    assert!(s.visible());
    s.set_gamepad(true);
    assert!(!s.visible());
    s.set_mode(2);
    assert!(s.visible());
    s.set_mode(-3);
    assert!(!s.visible());
}

#[test]
fn an_empty_frame_is_ignored() {
    let s = letterboxed();
    assert_eq!(s.frame(), [0.0, 0.25, 1.0, 0.75]);
    s.set_frame([1.0, 0.0, 0.0, 1.0], 1.0, NONE);
    assert_eq!(s.frame(), [0.0, 0.25, 1.0, 0.75]);
}

#[test]
fn a_button_buzzes_once() {
    let s = letterboxed();
    // cross at (0.885, 0.83) of the frame is (0.885, 0.665) of the screen
    s.finger(Kind::Down, 1, 7, 0.885, 0.665);
    let held = Polled {
        buttons: pad::CROSS,
        finger: true,
        ..Polled::default()
    };
    assert_eq!(poll(&s), Polled { buzz: true, ..held });
    assert_eq!(poll(&s), held);
    assert_eq!(s.held(), (1, None));
    s.finger(Kind::Up, 1, 7, 0.0, 0.0);
    assert_eq!(poll(&s), Polled::default());
}

/// A thumb on the right stick drives it, and a reset leaves the held thumb out until it lifts.
#[test]
fn the_right_stick_and_a_reset() {
    let s = letterboxed();
    s.finger(Kind::Down, 2, 1, 0.715, 0.25 + 0.80 * 0.5);
    poll(&s);
    s.finger(Kind::Move, 2, 1, 0.775, 0.25 + 0.80 * 0.5);
    let p = poll(&s);
    assert!(p.right.is_some_and(|(x, y)| x > 200 && y == 128));
    assert_eq!((p.buttons, p.left), (0, None));
    let shown = s.right_stick().expect("the overlay draws it");
    assert!((shown.ax - 0.715).abs() < 1e-6 && shown.tx > shown.ax);
    s.reset();
    s.finger(Kind::Move, 2, 1, 0.855, 0.25 + 0.80 * 0.5);
    let p = poll(&s);
    assert_eq!((p.finger, p.right), (false, None));
    assert_eq!(s.right_stick(), None);
}

/// A camera swipe is mouse counts; hidden, it is dropped.
#[test]
fn a_swipe_turns_the_camera() {
    let s = letterboxed();
    let swipe = |kind, y: f32| {
        s.finger(kind, 3, 1, 0.60, 0.25 + y * 0.5);
        poll(&s);
    };
    swipe(Kind::Down, 0.25);
    swipe(Kind::Move, 0.75);
    assert_eq!(s.look(true), Some((0, 350)));
    swipe(Kind::Move, 0.5);
    assert_eq!(s.look(false), None);
    assert_eq!(s.look(true), Some((0, 0)));
}

/// An iPhone 18 Pro Max's screen, and its cutout at one side as the iOS app tells it.
const PHONE: f32 = 956.0 / 440.0;
const ISLAND: Cutout = Cutout {
    depth: 62.0 / 956.0,
    top: 0.341,
    bottom: 0.659,
};
const WHOLE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const L3: usize = 14;
const R3: usize = 15;

/// How far each part is from where it is without a cutout.
fn moved(s: &Screen, set: &str) -> Vec<f32> {
    let plain = Screen::new(inset(set), Some("1")).layout();
    let now = s.layout();
    now.iter().zip(&plain).map(|(a, b)| a.x - b.x).collect()
}

fn inset(percent: &str) -> Settings {
    Settings::from_vars(|k| (k == "TOUCH_INSET").then(|| percent.into()))
}

/// The layout as it is without a cutout, but for the parts under one, which touch nothing of it.
#[test]
fn only_controls_under_the_cutout_move() {
    let s = screen();
    assert!(!s.set_frame(WHOLE, PHONE, NONE));
    assert_eq!(moved(&s, "0"), [0.0; 19]);

    assert!(s.set_frame(WHOLE, PHONE, [ISLAND, Cutout::default()]));
    let left = moved(&s, "0");
    let l3 = s.layout()[L3];
    assert!(l3.x - l3.r / PHONE > ISLAND.depth, "{l3:?}");
    assert!(left[L3] < 0.04, "{left:?}");
    // The left stick's base touches the inset's edge: it gives way by less than a hair.
    assert!((0.0..0.01).contains(&left[16]), "{left:?}");
    let others = (0..19).filter(|i| ![L3, 16].contains(i));
    assert!(others.clone().all(|i| left[i] == 0.0), "{left:?}");

    // Turned the other way up.
    assert!(s.set_frame(WHOLE, PHONE, [Cutout::default(), ISLAND]));
    let right = moved(&s, "0");
    assert!((right[R3] + left[L3]).abs() < 1e-6, "{right:?}");
    assert!([L3, 16].iter().all(|&i| right[i] == 0.0), "{right:?}");
    // The circle's top corner is beside it, and the right thumb's parts keep their places to
    // each other.
    assert!(right[1] < 0.0, "{right:?}");
    assert!(
        [0, 2, 3, 17, 18]
            .iter()
            .all(|&i| (right[i] - right[1]).abs() < 1e-6)
    );

    assert!(s.set_frame(WHOLE, PHONE, NONE));
    assert_eq!(moved(&s, "0"), [0.0; 19]);
}

/// The player's inset stays, and a cutout adds what is missing.
#[test]
fn a_cutout_adds_to_the_inset() {
    let at = |percent| {
        let s = Screen::new(inset(percent), Some("1"));
        s.set_frame(WHOLE, PHONE, [ISLAND, Cutout::default()]);
        (s.layout()[L3].x, moved(&s, percent)[L3])
    };
    let (clear, by) = at("0");
    let (x, more) = at("1");
    assert!((x - clear).abs() < 1e-6 && (by - more - 0.01).abs() < 1e-6);
    assert_eq!(at("10"), (LAYOUT[L3].x + 0.10, 0.0));
}

/// Bars beside the frame take the cutout, and a tap lands on a control where it was moved to.
#[test]
fn cutouts_follow_the_frame() {
    let s = screen();
    let cut = [ISLAND, Cutout::default()];
    s.set_frame([0.1, 0.0, 0.9, 1.0], PHONE * 0.8, cut);
    assert_eq!(moved(&s, "0"), [0.0; 19]);

    s.set_frame(WHOLE, PHONE, cut);
    let k = s.layout()[L3];
    s.finger(Kind::Down, 1, 1, k.x + k.r / PHONE, k.y);
    assert_eq!(s.poll(PHONE, 0, false).buttons, pad::L3);
    assert!(s.on_control(k.x, k.y) && !s.on_control(0.045, k.y));
}
