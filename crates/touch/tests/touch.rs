// The checks from RACiT's tests/test_touch_controls.c and test_touch_stick.c
// (MIT, Copyright (c) 2026 HighDrexler and the RACiT contributors), plus the
// camera stick, haptics, icons and contacts.

use aphelion_touch::*;

const ASPECT: f32 = 16.0 / 9.0;

fn t(id: i64, x: f32, y: f32) -> Touch {
    Touch {
        id,
        x,
        y,
        landed: None,
    }
}

/// Buttons and the left stick bytes (128 when no finger holds the stick).
fn step(c: &mut TouchControls, touches: &[Touch]) -> (u16, u8, u8) {
    let o = c.apply(touches, ASPECT);
    let (lx, ly) = o.left_stick.unwrap_or((128, 128));
    (o.buttons, lx, ly)
}

fn look(c: &mut TouchControls) -> (i32, i32) {
    c.take_look().unwrap()
}

#[test]
fn each_finger_keeps_its_part() {
    let mut c = TouchControls::new(Settings::default());

    // A camera drag from open space onto triangle.
    let mut cam = t(1, 0.70, 0.30);
    assert_eq!(
        step(&mut c, &[cam]).0,
        0,
        "a camera finger in open space presses nothing"
    );
    look(&mut c);
    (cam.x, cam.y) = (0.885, 0.55);
    let (b, _, _) = step(&mut c, &[cam]);
    assert_eq!(
        b & pad::TRIANGLE,
        0,
        "a camera drag over triangle does not press it"
    );
    let (dx, dy) = look(&mut c);
    assert!(dx > 0 && dy > 0, "the drag turns the camera right and down");
    assert!(
        (dy - 175).abs() <= 1,
        "a quarter-height drag is 175 counts, got {dy}"
    );
    step(&mut c, &[]);

    // A left stick drag onto the d-pad's right arrow.
    let mut stick = t(2, 0.15, 0.70);
    let (b, lx, _) = step(&mut c, &[stick]);
    assert!(b == 0 && lx == 128, "the stick lands centred");
    (stick.x, stick.y) = (0.375, 0.82);
    let (b, lx, _) = step(&mut c, &[stick]);
    assert_eq!(
        b & pad::RIGHT,
        0,
        "a stick drag over the d-pad does not press it"
    );
    assert!(lx > 200, "the stick is pushed right");
    assert_eq!(look(&mut c), (0, 0), "the stick does not turn the camera");

    // A button press slides to the next button, and the stick works beside it.
    let mut two = [t(3, 0.885, 0.83), t(2, 0.375, 0.82)];
    let (b, lx, _) = step(&mut c, &two);
    assert!(
        b & pad::CROSS != 0 && b & pad::RIGHT == 0,
        "cross with the stick held over the d-pad"
    );
    assert!(lx > 200, "the stick keeps its finger");
    (two[0].x, two[0].y) = (0.950, 0.69);
    let (b, _, _) = step(&mut c, &two);
    assert!(
        b & pad::CIRCLE != 0 && b & pad::CROSS == 0,
        "a press slides from cross to circle"
    );

    // A finger that started on a button never becomes the stick or the camera.
    (two[0].x, two[0].y) = (0.60, 0.40);
    let (b, _, _) = step(&mut c, &two);
    assert!(
        b == 0 && look(&mut c) == (0, 0),
        "a press slid off its buttons does nothing"
    );

    // A second finger in the stick zone, listed before the stick's own finger,
    // does not take the stick from it.
    step(&mut c, &[]);
    step(&mut c, &[t(5, 0.15, 0.70)]);
    let (_, lx, ly) = step(&mut c, &[t(6, 0.10, 0.60), t(5, 0.15, 0.70)]);
    assert!(
        lx == 128 && ly == 128,
        "the held stick finger keeps the stick and its anchor"
    );

    // The stick's finger lifts in the same poll another lands: the new one
    // takes the stick where it landed.
    step(&mut c, &[]);
    step(&mut c, &[t(8, 0.15, 0.70)]);
    let mut next = t(9, 0.20, 0.70);
    step(&mut c, &[next]);
    next.x = 0.30;
    let (_, lx, _) = step(&mut c, &[next]);
    assert!(
        lx > 200,
        "a finger landing as the stick's lifts takes the stick from where it landed"
    );

    // A second finger landing in the stick zone while the stick is held does
    // nothing, even when it slides onto the d-pad.
    step(&mut c, &[]);
    let mut duo = [t(10, 0.15, 0.70), t(11, 0.10, 0.60)];
    step(&mut c, &duo);
    (duo[1].x, duo[1].y) = (0.375, 0.82);
    let (b, _, _) = step(&mut c, &duo);
    assert_eq!(
        b & pad::RIGHT,
        0,
        "a spare finger slid onto the d-pad presses nothing"
    );

    // A finger that landed on the stick and moved onto the d-pad before the
    // first poll still steers the stick from where it landed.
    step(&mut c, &[]);
    let moved = Touch {
        id: 12,
        x: 0.375,
        y: 0.82,
        landed: Some((0.15, 0.70)),
    };
    let (b, lx, _) = step(&mut c, &[moved]);
    assert!(
        b & pad::RIGHT == 0 && lx > 200,
        "a stick swipe seen first mid-swipe is still the stick"
    );

    // After a reset (Settings open), a held camera finger starts over.
    step(&mut c, &[]);
    let mut held = t(7, 0.70, 0.30);
    step(&mut c, &[held]);
    look(&mut c);
    c.reset();
    held.y = 0.80;
    step(&mut c, &[held]);
    assert_eq!(
        look(&mut c),
        (0, 0),
        "a finger held through a reset does not jump the camera"
    );

    // Everything lifted: a new touch on triangle presses it.
    step(&mut c, &[]);
    let (b, _, _) = step(&mut c, &[t(4, 0.885, 0.55)]);
    assert!(b & pad::TRIANGLE != 0, "a tap on triangle presses it");
}

/// A fresh finger landing at (0.15, 0.70), moved by (dx, dy) in height
/// units, then lifted; the moved finger's bytes.
fn push(c: &mut TouchControls, id: &mut i64, dx: f32, dy: f32) -> (u8, u8) {
    *id += 1;
    let mut f = t(*id, 0.15, 0.70);
    c.apply(&[f], ASPECT);
    f.x += dx / ASPECT;
    f.y += dy;
    let o = c.apply(&[f], ASPECT);
    c.apply(&[], ASPECT);
    o.left_stick.unwrap()
}

#[test]
fn tuned_stick() {
    let s = Settings::from_vars(|k| {
        match k {
            "TOUCH_DEADZONE" => Some("20"),
            "TOUCH_STICK_RESPONSE" => Some("fine"),
            "TOUCH_STICK_TRAVEL" => Some("100"),
            _ => None,
        }
        .map(String::from)
    });
    let mut c = TouchControls::new(s);
    let id = &mut 0;
    // Default travel 0.12 of the height: a 20% dead zone is 0.024.
    assert_eq!(
        push(&mut c, id, 0.02, 0.0),
        (128, 128),
        "a move inside the dead zone does nothing"
    );
    assert_eq!(
        push(&mut c, id, 0.12, 0.0),
        (255, 128),
        "full travel is full deflection"
    );
    let (lx, _) = push(&mut c, id, 0.072, 0.0); // half way between the dead zone and full travel
    assert!(
        lx > 128 + 25 && lx < 128 + 40,
        "half way is about a quarter speed with the fine response"
    );
    let (lx, ly) = push(&mut c, id, -0.06, -0.06);
    assert!(
        lx < 128 && ly < 128 && (128 - lx as i32 - (128 - ly as i32)).abs() <= 1,
        "a diagonal keeps its direction"
    );
    let (lx, ly) = push(&mut c, id, 0.18, 0.12); // past full travel, off the axes
    let (x, y) = (lx as i32 - 128, ly as i32 - 128);
    assert!(
        x > 0 && y > 0 && (x * 2 - y * 3).abs() <= 3,
        "past full travel the stick stays on the drag's line"
    );
}

#[test]
fn default_stick_clamps_each_axis() {
    let mut c = TouchControls::new(Settings::default());
    let id = &mut 0;
    assert_eq!(push(&mut c, id, 0.06, 0.0), (192, 128));
    assert_eq!(push(&mut c, id, 0.5, 0.5), (255, 255));
}

#[test]
fn settings_parse_and_clamp() {
    let s = |v: &'static str| {
        Settings::from_vars(move |k| {
            matches!(k, "TOUCH_SIZE" | "TOUCH_OPACITY" | "TOUCH_STICK_TRAVEL")
                .then(|| v.to_string())
        })
    };
    let lo = s("5");
    assert_eq!((lo.size, lo.opacity, lo.stick_travel), (0.6, 0.05, 0.5));
    let hi = s("900%");
    assert_eq!((hi.size, hi.opacity, hi.stick_travel), (1.6, 1.0, 1.5));
    let junk = s("big");
    assert_eq!(
        (junk.size, junk.opacity),
        (0.6, 0.05),
        "text that isn't a number is the minimum"
    );
    let unset = Settings::from_vars(|_| None);
    assert_eq!(unset, Settings::default());
    let off = Settings::from_vars(|k| (k == "TOUCH_HAPTICS").then(|| "0".into()));
    assert!(!off.haptics);
    let on = Settings::from_vars(|k| (k == "TOUCH_HAPTICS").then(|| "1".into()));
    assert!(on.haptics);
}

#[test]
fn size_scales_buttons_not_positions() {
    let c = TouchControls::new(Settings {
        size: 1.5,
        ..Settings::default()
    });
    assert_eq!(c.layout()[0].x, LAYOUT[0].x);
    assert!((c.layout()[0].r - LAYOUT[0].r * 1.5).abs() < 1e-6);
}

fn stick_camera() -> TouchControls {
    TouchControls::new(Settings {
        camera: CameraMode::Stick,
        ..Settings::default()
    })
}

#[test]
fn camera_stick_follows_swipe_speed() {
    let mut c = stick_camera();
    let mut f = t(1, 0.70, 0.50);
    c.apply(&[f], ASPECT);
    assert_eq!(
        c.take_look(),
        None,
        "stick mode leaves the mouse camera alone"
    );
    assert_eq!(c.camera_stick(0), Some((128, 128)));
    // 0.02 of the height a poll at 60 polls a second: 14 counts a poll.
    for i in 1..=4u64 {
        f.y += 0.02;
        c.apply(&[f], ASPECT);
        let (rx, ry) = c.camera_stick(i * 16).unwrap();
        assert_eq!(rx, 128, "a vertical swipe leaves x centred");
        assert!(
            ry > 128 + 100,
            "a fast swipe down is near full deflection, got {ry}"
        );
    }
    // Held still: back to centre after 50 ms.
    c.apply(&[f], ASPECT);
    assert!(
        c.camera_stick(64 + 10).unwrap().1 > 128,
        "still held until the next measure"
    );
    c.apply(&[f], ASPECT);
    assert_eq!(c.camera_stick(64 + 60), Some((128, 128)));
}

#[test]
fn camera_stick_takes_one_finger() {
    let mut c = stick_camera();
    let first = t(1, 0.70, 0.50);
    let mut second = t(2, 0.60, 0.30);
    c.apply(&[first, second], ASPECT);
    c.camera_stick(0);
    second.y += 0.2;
    c.apply(&[first, second], ASPECT);
    assert_eq!(
        c.camera_stick(20),
        Some((128, 128)),
        "a second swipe does nothing"
    );
    let mut d = TouchControls::new(Settings::default());
    d.apply(&[first, t(2, 0.60, 0.30)], ASPECT);
    d.take_look();
    d.apply(&[first, second], ASPECT);
    assert!(
        d.take_look().unwrap().1 > 0,
        "direct mode takes both fingers"
    );
}

#[test]
fn haptics_buzz_on_new_presses() {
    let mut c = TouchControls::new(Settings {
        haptics: true,
        ..Settings::default()
    });
    let mut f = t(1, 0.885, 0.83);
    assert!(c.apply(&[f], ASPECT).buzz, "a press buzzes");
    assert!(!c.apply(&[f], ASPECT).buzz, "holding it doesn't");
    (f.x, f.y) = (0.950, 0.69);
    assert!(c.apply(&[f], ASPECT).buzz, "a slide onto circle buzzes");
    c.reset();
    assert!(
        c.apply(&[t(2, 0.950, 0.69)], ASPECT).buzz,
        "the first press after a reset buzzes"
    );
    let mut quiet = TouchControls::new(Settings {
        haptics: false,
        ..Settings::default()
    });
    assert!(!quiet.apply(&[t(1, 0.885, 0.83)], ASPECT).buzz);
}

/// The right stick is by the right thumb: nearer the face buttons than the screen's middle, and
/// over none of them, on a 16:9 screen and a phone's.
#[test]
fn the_right_stick_is_by_the_face_buttons() {
    let rs = LAYOUT[RIGHT_STICK];
    assert!(LAYOUT[2].x - rs.x < rs.x - 0.5, "{}", rs.x);
    for aspect in [ASPECT, 20.0 / 9.0] {
        for other in LAYOUT[..4].iter().chain([&LAYOUT[FIRE]]) {
            let far = ((other.x - rs.x) * aspect).hypot(other.y - rs.y);
            assert!(far > other.r + rs.r, "{:?} at {aspect}", other.shape);
        }
    }
}

#[test]
fn icons() {
    let icons: Vec<_> = LAYOUT.iter().filter_map(Icon::for_button).collect();
    assert_eq!(icons.len(), Icon::COUNT, "every icon is on one button");
    assert_eq!(
        Icon::for_button(&LAYOUT[4]),
        None,
        "the d-pad keeps its arrows"
    );
    assert_eq!(Icon::for_button(&LAYOUT[LEFT_STICK]), None);
    assert_eq!(Icon::for_button(&LAYOUT[9]), Some(Icon::L2));
}

#[test]
fn contacts() {
    let frame = FrameRect::new(0.1, 0.0, 0.9, 1.0, ASPECT).unwrap();
    assert!(FrameRect::new(0.5, 0.0, 0.5, 1.0, 1.0).is_none());
    let mut k = Contacts::default();
    k.down_or_move(1, 7, 0.5, 0.5, true);
    k.down_or_move(1, 7, 0.9, 0.5, false);
    let ts = k.touches(&frame);
    assert_eq!(ts.len(), 1);
    let (x0, y0) = ts[0].landed.unwrap();
    assert!((ts[0].x - 1.0).abs() < 1e-6 && (x0 - 0.5).abs() < 1e-6 && (y0 - 0.5).abs() < 1e-6);
    // The same finger id on another device is another finger.
    k.down_or_move(2, 7, 0.3, 0.3, true);
    assert_eq!(k.touches(&frame).len(), 2);
    // A reused id after a lift is a new touch.
    let old = k.touches(&frame)[0].id;
    k.up(1, 7);
    k.down_or_move(1, 7, 0.5, 0.5, true);
    assert!(k.touches(&frame).iter().all(|t| t.id != old));
    // Held over fingers are left out until they lift.
    k.hold_over();
    assert!(k.touches(&frame).is_empty());
    k.up(1, 7);
    k.down_or_move(1, 7, 0.5, 0.5, false); // motion without a down starts a touch
    assert_eq!(k.touches(&frame).len(), 1);
    for f in 0..20 {
        k.down_or_move(3, f, 0.5, 0.5, true);
    }
    assert!(
        k.touches(&frame).len() < MAX_FINGERS,
        "the held over finger still takes a slot"
    );
}

#[test]
fn a_tap_between_two_polls_is_seen_once() {
    // A slow frame (a loading screen, the emulator) can poll the pad less
    // often than a quick tap lasts: down and up before any poll.
    let frame = FrameRect::new(0.0, 0.0, 1.0, 1.0, ASPECT).unwrap();
    let mut k = Contacts::default();
    k.down_or_move(1, 7, 0.9, 0.8, true);
    k.up(1, 7);
    let ts = k.touches(&frame);
    assert_eq!(ts.len(), 1, "the tap is in the next poll");
    assert!((ts[0].x - 0.9).abs() < 1e-6);
    assert!(k.touches(&frame).is_empty(), "and only that one");
    // A finger a poll has seen goes as soon as it lifts.
    k.down_or_move(1, 7, 0.5, 0.5, true);
    assert_eq!(k.touches(&frame).len(), 1);
    k.up(1, 7);
    assert!(k.touches(&frame).is_empty());
    // The same id down again before the poll is a second touch, the tap kept.
    k.down_or_move(1, 7, 0.2, 0.2, true);
    k.up(1, 7);
    k.down_or_move(1, 7, 0.3, 0.3, true);
    assert_eq!(k.touches(&frame).len(), 2);
    assert_eq!(k.touches(&frame).len(), 1);
    // Held over fingers aren't replayed when they lift.
    k.hold_over();
    k.up(1, 7);
    assert!(k.touches(&frame).is_empty());
}

#[test]
fn a_quick_tap_presses_cross() {
    let frame = FrameRect::new(0.0, 0.0, 1.0, 1.0, ASPECT).unwrap();
    let mut k = Contacts::default();
    let mut c = TouchControls::new(Settings::default());
    let cross = LAYOUT[0];
    k.down_or_move(1, 1, cross.x, cross.y, true);
    k.up(1, 1);
    let o = c.apply(&k.touches(&frame), ASPECT);
    assert_eq!(o.buttons & pad::CROSS, pad::CROSS, "pressed for one poll");
    let o = c.apply(&k.touches(&frame), ASPECT);
    assert_eq!(o.buttons & pad::CROSS, 0, "then released");
}

#[test]
fn right_stick_is_its_own_stick() {
    // From RACiT's test_touch_controls.c: a thumb on the right stick anchors
    // there and its drag is the stick, not a camera swipe and not the fire
    // button next to it.
    let mut c = TouchControls::new(Settings::default());
    let mut rs = t(20, 0.715, 0.80);
    c.apply(&[rs], ASPECT);
    rs.x = 0.775;
    let o = c.apply(&[rs], ASPECT);
    let shown = o.right_stick_shown.expect("the right stick is shown");
    let (rx, ry) = o.right_stick.unwrap();
    assert!(shown.tx > shown.ax && rx > 200 && ry == 128);
    assert_eq!(o.buttons & pad::R1, 0, "not fire");
    assert_eq!(look(&mut c), (0, 0), "not the camera");
    assert_eq!(o.left_stick, None);
    let o = c.apply(&[], ASPECT);
    assert_eq!(
        (o.right_stick, o.right_stick_shown),
        (None, None),
        "lets go when the thumb lifts"
    );
}

#[test]
fn fire_holds_r1_and_turns_the_camera() {
    let mut c = TouchControls::new(Settings::from_vars(|k| {
        (k == "TOUCH_FIRE").then(|| "1".into())
    }));
    let mut f = t(30, 0.715, 0.52);
    let o = c.apply(&[f], ASPECT);
    assert_eq!(o.buttons, pad::R1);
    assert_ne!(o.pressed & (1 << FIRE), 0);
    // slid off the button it's still fire, and its drag is a camera swipe
    f.x = 0.80;
    f.y = 0.40;
    let o = c.apply(&[f], ASPECT);
    assert_eq!(o.buttons & pad::R1, pad::R1);
    let (dx, dy) = look(&mut c);
    assert!(dx > 0 && dy < 0, "{dx} {dy}");
    // a second finger on it is a camera swipe, not a second fire
    let o = c.apply(&[f, t(31, 0.715, 0.52)], ASPECT);
    assert_eq!(o.pressed & (1 << FIRE), 1 << FIRE);
}

#[test]
fn camera_speed_scales_swipes() {
    let swipe = |speed: f32| {
        let mut c = TouchControls::new(Settings {
            camera_speed: speed,
            ..Settings::default()
        });
        c.apply(&[t(1, 0.60, 0.25)], ASPECT);
        c.apply(&[t(1, 0.60, 0.75)], ASPECT);
        look(&mut c).1
    };
    assert_eq!(swipe(1.0), 350);
    assert_eq!(swipe(2.0), 700);
}

#[test]
fn triggers_on_top_by_default() {
    let top = TouchControls::new(Settings::default());
    assert!(top.layout()[9].y < top.layout()[8].y, "L2 over L1");
    assert!(top.layout()[11].y < top.layout()[10].y, "R2 over R1");
    let pad_order = TouchControls::new(Settings {
        triggers_top: false,
        ..Settings::default()
    });
    assert_eq!(pad_order.layout()[8], LAYOUT[8]);
    assert_eq!(pad_order.layout()[11], LAYOUT[11]);
    let o = TouchControls::new(Settings::default()).apply(&[t(1, 0.06, 0.10)], ASPECT);
    assert_eq!(o.buttons, pad::L2, "the top left corner is L2");
}

#[test]
fn hidden_parts_are_neither_drawn_nor_hit() {
    let s = Settings::from_vars(|k| matches!(k, "TOUCH_DPAD" | "TOUCH_RSTICK").then(|| "0".into()));
    assert!(!s.shown.dpad && !s.shown.right_stick && !s.shown.fire);
    let mut c = TouchControls::new(s);
    assert_eq!(c.layout()[4].r, 0.0);
    assert_eq!(c.layout()[RIGHT_STICK].r, 0.0);
    assert_eq!(step(&mut c, &[t(1, 0.375, 0.82)]).0, 0, "no d-pad right");
    c.apply(&[], ASPECT);
    let o = c.apply(&[t(2, 0.715, 0.80)], ASPECT);
    assert_eq!(o.right_stick, None, "the right stick's spot is the camera");
}

#[test]
fn inset_and_raise_move_the_clusters() {
    let c = TouchControls::new(Settings {
        inset: 0.1,
        raise: 0.1,
        ..Settings::default()
    });
    let l = c.layout();
    assert!(
        (l[0].x - (LAYOUT[0].x - 0.1)).abs() < 1e-6,
        "face buttons in from the right"
    );
    assert!((l[0].y - (LAYOUT[0].y - 0.1)).abs() < 1e-6, "and up");
    assert!(
        (l[LEFT_STICK].x - (LAYOUT[LEFT_STICK].x + 0.1)).abs() < 1e-6,
        "stick in from the left"
    );
    assert_eq!(l[13], LAYOUT[13], "SELECT and START stay");
    assert_eq!(l[8].y, LAYOUT[9].y, "shoulders aren't raised");
}

#[test]
fn fire_button_is_hidden_by_default() {
    // Circle fires in this game, so the crosshair button is off unless asked for.
    let c = TouchControls::new(Settings::default());
    assert_eq!(c.layout()[FIRE].r, 0.0);
    let mut c = TouchControls::new(Settings::default());
    assert_eq!(c.apply(&[t(1, 0.715, 0.52)], ASPECT).buttons & pad::R1, 0);
}

#[test]
fn a_hidden_left_stick_still_moves_from_the_lower_left() {
    let s = Settings::from_vars(|k| (k == "TOUCH_LSTICK").then(|| "0".into()));
    assert!(!s.shown.left_stick && s.shown.right_stick);
    let mut c = TouchControls::new(s);
    assert_eq!(c.layout()[LEFT_STICK].r, 0.0, "the base is not drawn");
    c.apply(&[t(1, 0.20, 0.70)], ASPECT);
    let (_, lx, ly) = step(&mut c, &[t(1, 0.30, 0.70)]);
    assert!(
        lx > 200 && ly == 128,
        "pushing right moves right: {lx} {ly}"
    );
    // Shown by default.
    assert!(Settings::from_vars(|_| None).shown.left_stick);
}

#[test]
fn double_tap_and_hold_left_stick_holds_l3_for_sprint() {
    let mut c = TouchControls::new(Settings {
        haptics: true,
        ..Settings::default()
    });
    // Quick first tap on the left stick zone, then lift.
    let o = c.apply_at(&[t(1, 0.15, 0.72)], ASPECT, Some(100));
    assert_eq!(o.buttons & pad::L3, 0, "first touch does not sprint");
    let o = c.apply_at(&[], ASPECT, Some(180));
    assert_eq!(o.buttons & pad::L3, 0);

    // Second touch within the double-tap window engages L3 and keeps it while dragged.
    let mut hold = t(2, 0.15, 0.72);
    let o = c.apply_at(&[hold], ASPECT, Some(300));
    assert_eq!(o.buttons & pad::L3, pad::L3, "double-tap holds L3");
    assert!(o.buzz, "engaging sprint buzzes when haptics are on");
    hold.y = 0.60;
    let o = c.apply_at(&[hold], ASPECT, Some(600));
    assert_eq!(o.buttons & pad::L3, pad::L3, "stays held while moving");
    assert!(!o.buzz, "holding sprint does not keep buzzing");
    assert!(o.left_stick.unwrap().1 < 64, "stick still steers forward");

    // Lifting releases L3, and a subsequent touch after a long hold does not re-engage sprint.
    let o = c.apply_at(&[], ASPECT, Some(900));
    assert_eq!(o.buttons & pad::L3, 0);
    let o = c.apply_at(&[t(3, 0.15, 0.72)], ASPECT, Some(1000));
    assert_eq!(
        o.buttons & pad::L3,
        0,
        "a quick touch after a long stick hold does not trigger sprint"
    );

    // Waiting past the double-tap window does not trigger sprint either.
    c.apply_at(&[], ASPECT, Some(1080));
    let o = c.apply_at(&[t(4, 0.15, 0.72)], ASPECT, Some(1600));
    assert_eq!(o.buttons & pad::L3, 0);

    // Reset clears pending tap / sprint state.
    c.apply_at(&[], ASPECT, Some(1650));
    c.reset();
    let o = c.apply_at(&[t(5, 0.15, 0.72)], ASPECT, Some(1700));
    assert_eq!(o.buttons & pad::L3, 0);
}

#[test]
fn the_left_stick_pushed_all_the_way_boosts_the_hoverboots() {
    let mut c = TouchControls::new(Settings {
        haptics: true,
        ..Settings::default()
    });
    let mut thumb = t(1, 0.15, 0.72);
    let mut push = |c: &mut TouchControls, far: f32| {
        thumb.y = 0.72 - far * 0.12;
        c.apply(&[thumb], ASPECT)
    };
    push(&mut c, 0.0);
    assert_eq!(push(&mut c, 1.0).held, 0, "on foot it only runs");
    c.set_hoverboots(true);
    assert_eq!(push(&mut c, 0.6).held, 0, "part of the way cruises");
    let o = push(&mut c, 1.0);
    assert_eq!((o.buttons, o.held), (0, pad::R2));
    assert!(!o.buzz && o.pressed != 0, "the button lights up, no buzz");
    // The thumb slips as the other one jumps: still boosting, with the stick all the way.
    let full = push(&mut c, 1.0).left_stick;
    let slipped = push(&mut c, 0.5);
    assert_eq!(slipped.held, pad::R2, "a slip keeps the boost");
    assert_eq!(slipped.left_stick, full, "and the stick the game wants");
    let back = push(&mut c, 0.3);
    assert_eq!(back.held, 0, "pulled back, it stops");
    assert_ne!(back.left_stick, full);
    push(&mut c, 1.0);
    c.set_hoverboots(false);
    assert_eq!(push(&mut c, 1.0).held, 0, "off the boots it stops");
    c.set_hoverboots(true);
    push(&mut c, 1.0);
    let o = c.apply(&[], ASPECT);
    assert_eq!((o.held, o.pressed), (0, 0), "and with the thumb up");
}

/// A player's thumb landed on the d-pad, on L3 or above the stick's zone, and Ratchet stood still.
#[test]
fn a_drag_from_beside_the_stick_moves() {
    let at = |x, y| {
        [Touch {
            id: 1,
            x,
            y,
            landed: None,
        }]
    };
    // The d-pad's down button, L3, and the upper left.
    for ((x, y), taps) in [
        ((0.33, 0.91), pad::DOWN),
        ((0.06, 0.42), pad::L3),
        ((0.2, 0.25), 0),
    ] {
        let mut c = TouchControls::new(Settings::default());
        let out = c.apply(&at(x, y), 2.0);
        assert_eq!((out.buttons, out.left_stick), (taps, None), "a tap there");
        let out = c.apply(&at(x + 0.01, y), 2.0);
        assert_eq!(
            (out.buttons, out.left_stick),
            (taps, None),
            "a tap that wanders"
        );
        let out = c.apply(&at(x - 0.045, y), 2.0);
        assert_eq!(out.buttons, 0);
        let steered = out.left_stick.expect("it steers");
        assert!(steered.0 < 60 && steered.1 == 128, "{steered:?}");
        let out = c.apply(&at(x, y), 2.0);
        assert_eq!(
            (out.buttons, out.left_stick),
            (0, Some((128, 128))),
            "and keeps the stick"
        );
    }
}

#[test]
fn a_slipping_trigger_or_a_second_thumb_does_not_steer() {
    let t = |id, x, y| Touch {
        id,
        x,
        y,
        landed: None,
    };
    let mut c = TouchControls::new(Settings::default());
    c.apply(&[t(1, 0.06, 0.26)], 2.0);
    assert_eq!(
        c.apply(&[t(1, 0.13, 0.31)], 2.0).left_stick,
        None,
        "off a trigger"
    );
    let mut c = TouchControls::new(Settings::default());
    c.apply(&[t(1, 0.13, 0.7), t(2, 0.33, 0.91)], 2.0);
    let out = c.apply(&[t(1, 0.13, 0.7), t(2, 0.375, 0.62)], 2.0);
    assert_eq!(
        out.left_stick,
        Some((128, 128)),
        "the first thumb has the stick"
    );
}

#[test]
fn a_boosting_stick_leans_toward_a_pad_he_rides_at() {
    let mut c = TouchControls::new(Settings::default());
    let mut push = |pull, x: f32| {
        aphelion_touch::set_pull(pull);
        c.set_hoverboots(true);
        c.reset();
        c.apply(&[t(1, 0.2, 0.7)], ASPECT);
        c.apply(&[t(1, 0.2 + x / ASPECT, 0.7 - 0.12)], ASPECT)
            .left_stick
            .unwrap()
    };
    let ahead = push(None, 0.0);
    assert_eq!(ahead.0, 128);
    let right = push(Some((0.4, 1.0)), 0.0);
    assert!(right.0 > 150, "toward a pad to the right: {right:?}");
    assert!(push(Some((0.4, 0.3)), 0.0).0 < right.0, "a weak pull less");
    assert!(push(Some((-0.4, 1.0)), 0.0).0 < 106);
    assert_eq!(
        push(Some((1.5, 1.0)), 0.0),
        ahead,
        "never one off to the side"
    );
    let away = push(None, -0.12);
    assert_eq!(
        push(Some((0.4, 1.0)), -0.12),
        away,
        "pushed away, it lets go"
    );
    aphelion_touch::set_pull(None);
}

/// A quick second push on the boots is a boost like any other, not a sprint.
#[test]
fn a_quick_second_push_on_the_hoverboots_boosts_without_sprinting() {
    let push = |boots: bool| {
        let mut c = TouchControls::new(Settings::default());
        c.set_hoverboots(boots);
        c.apply_at(&[t(1, 0.15, 0.72)], ASPECT, Some(1000));
        c.apply_at(&[], ASPECT, Some(1100));
        c.apply_at(&[t(2, 0.15, 0.72)], ASPECT, Some(1200));
        let o = c.apply_at(&[t(2, 0.15, 0.60)], ASPECT, Some(1250));
        (o.buttons, o.held)
    };
    assert_eq!(push(false), (pad::L3, 0), "on foot it sprints");
    assert_eq!(push(true), (0, pad::R2));
}

/// Big buttons overlap: a tap presses the one it is nearest to, alone. Only the d-pad gives two,
/// one each way, as a diagonal.
#[test]
fn one_tap_presses_one_button_at_every_size_and_screen() {
    const DPAD: u16 = pad::UP | pad::DOWN | pad::LEFT | pad::RIGHT;
    for size in [0.6, 0.85, 1.0, 1.15, 1.3, 1.45, 1.6] {
        for aspect in [4.0 / 3.0, 1.6, ASPECT, 2.0, 20.0 / 9.0, 21.0 / 9.0] {
            let c = TouchControls::new(Settings {
                size,
                ..Settings::default()
            });
            let tap = |x: f32, y: f32| c.clone().apply(&[t(1, x, y)], aspect).buttons;
            for yi in 0..=120 {
                for xi in 0..=200 {
                    let (x, y) = (xi as f32 / 200.0, yi as f32 / 120.0);
                    let b = tap(x, y);
                    let one = b.count_ones() <= 1;
                    let diagonal = b & !DPAD == 0
                        && (b & (pad::UP | pad::DOWN)).count_ones() == 1
                        && (b & (pad::LEFT | pad::RIGHT)).count_ones() == 1;
                    assert!(one || diagonal, "{b:#06x} at {x} {y}, {size}, {aspect}");
                }
            }
            // On its centre each part is itself.
            for k in c.layout().iter().filter(|k| k.mask != 0 && k.r > 0.0) {
                assert_eq!(tap(k.x, k.y), k.mask, "{:?} {size} {aspect}", k.shape);
            }
        }
    }
    // The middle of up and right is still both.
    let mut c = TouchControls::new(Settings::default());
    let o = c.apply(&[t(1, 0.3525, 0.775)], 1.5);
    assert_eq!(o.buttons, pad::UP | pad::RIGHT);
}
