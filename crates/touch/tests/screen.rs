//! The controls as the game's threads use them, end to end.

use aphelion_touch::screen::{Kind, Polled, Screen};
use aphelion_touch::{Icon, Settings, Shape, pad};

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
    s.set_frame([0.0, 0.25, 1.0, 0.75], 16.0 / 9.0);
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
    s.set_frame([1.0, 0.0, 0.0, 1.0], 1.0);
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
