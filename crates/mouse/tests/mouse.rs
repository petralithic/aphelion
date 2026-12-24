//! The mouse through its C functions, as the runtime and the camera hooks call them (was
//! games/acit/tests/desktop_mouse_test.cpp, check for check). One test: the state is global.

use aphelion_mouse::*;
use std::sync::atomic::{AtomicBool, Ordering};

const MS: u64 = 1_000_000;

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}
fn take(a: &mut [f64; 2], t: u64) -> i32 {
    unsafe { acit_camera_take(a.as_mut_ptr(), t) }
}
fn turn(a: &mut [f64; 2], t: u64) -> i32 {
    unsafe { acit_camera_turn(c"test".as_ptr(), a.as_mut_ptr(), t) }
}
fn feed(t: u64, dx: i32, dy: i32, cap: i32, sens: f32, inv: i32) {
    acit_camera_feed(t, dx, dy, cap, sens, inv)
}
#[allow(clippy::too_many_arguments)]
fn mfeed(t: u64, dx: i32, dy: i32, cap: i32, sens: f32, inv: i32, to_stick: i32, p: &mut [f32; 2]) {
    unsafe { aph_mouse_feed(t, dx, dy, cap, sens, inv, to_stick, p.as_mut_ptr()) }
}

#[test]
fn mouse() {
    let mut a = [0.0f64; 2];
    let mut t = 1000 * MS;
    // Outside gameplay (no camera has updated yet): motion is dropped.
    assert_eq!(aph_camera_active(t), 0);
    feed(t, 100, 50, 1, 100.0, 0);
    assert!(take(&mut a, t) == 0 && a == [0.0, 0.0]);
    // A camera updates every frame: motion goes to it, in radians (0.003 per count at 100%).
    t += 16 * MS;
    assert_eq!(aph_camera_active(t), 1);
    feed(t, 100, -50, 1, 100.0, 0);
    t += 16 * MS;
    assert_eq!(take(&mut a, t), 1);
    assert!(near(a[0], 0.3) && near(a[1], -0.15));
    // Used once: the next frame gets nothing.
    t += 16 * MS;
    assert!(take(&mut a, t) == 0 && a == [0.0, 0.0]);
    // Motion between two frames adds up, and is still used once.
    feed(t, 10, 0, 1, 100.0, 0);
    feed(t, 10, 4, 1, 100.0, 0);
    t += 16 * MS;
    assert!(turn(&mut a, t) == 1 && near(a[0], 0.06) && near(a[1], 0.012));
    t += 16 * MS;
    assert_eq!(turn(&mut a, t), 0);
    // The hand-back camera sees that the mouse moved without using the motion: the camera it
    // hands to gets all of it.
    t += 16 * MS;
    assert_eq!(acit_camera_peek(t), 0);
    feed(t, 7, 0, 1, 100.0, 0);
    t += 16 * MS;
    assert!(acit_camera_peek(t) == 1 && acit_camera_peek(t) == 1);
    t += 16 * MS;
    assert!(take(&mut a, t) == 1 && near(a[0], 0.021));
    t += 16 * MS;
    assert_eq!(acit_camera_peek(t), 0);
    // Sensitivity scales linearly: 50% is half, 250% two and a half times.
    feed(t, 100, 100, 1, 50.0, 0);
    t += 16 * MS;
    take(&mut a, t);
    assert!(near(a[0], 0.15) && near(a[1], 0.15));
    feed(t, 100, 100, 1, 250.0, 0);
    t += 16 * MS;
    take(&mut a, t);
    assert!(near(a[0], 0.75) && near(a[1], 0.75));
    // Invert mouse Y flips pitch only.
    feed(t, 100, 100, 1, 100.0, 1);
    t += 16 * MS;
    take(&mut a, t);
    assert!(near(a[0], 0.3) && near(a[1], -0.3));
    // The mouse released (not captured): nothing, and what was pending is dropped.
    feed(t, 100, 100, 1, 100.0, 0);
    feed(t, 100, 100, 0, 100.0, 0);
    t += 16 * MS;
    assert_eq!(take(&mut a, t), 0);
    // A menu or cutscene: no camera for 250 ms. Motion made then is dropped and does not turn
    // the camera when play resumes.
    t += 300 * MS;
    assert_eq!(aph_camera_active(t), 0);
    feed(t, 500, 500, 1, 100.0, 0);
    t += 16 * MS;
    assert!(take(&mut a, t) == 0 && a == [0.0, 0.0]);
    // ...and play goes on normally afterwards.
    feed(t, 1, 0, 1, 100.0, 0);
    t += 16 * MS;
    assert!(take(&mut a, t) == 1 && near(a[0], 0.003));
    // Motion fed just before the cameras pause (no camera and no feed for 300 ms) is dropped,
    // not used when a camera next updates; peek doesn't see it either.
    t += 16 * MS;
    take(&mut a, t);
    feed(t, 40, 40, 1, 100.0, 0);
    t += 300 * MS;
    assert_eq!(acit_camera_peek(t), 0);
    feed(t, 30, 30, 1, 100.0, 0); // the first move after it still counts
    assert!(take(&mut a, t) == 1 && near(a[0], 0.09));
    feed(t, 40, 40, 1, 100.0, 0);
    t += 300 * MS;
    assert!(take(&mut a, t) == 0 && a == [0.0, 0.0]);
    // A pause, then play resumes with a move fed right as the first camera updates: the old
    // motion stays dropped, only the new move counts.
    t += 16 * MS;
    take(&mut a, t);
    feed(t, 50, 50, 1, 100.0, 0);
    t += 400 * MS;
    feed(t, 50, 50, 1, 100.0, 0); // not active yet: nothing
    assert_eq!(take(&mut a, t), 0);
    feed(t, 10, 0, 1, 100.0, 0); // the resume move
    t += 16 * MS;
    assert!(take(&mut a, t) == 1 && near(a[0], 0.03) && near(a[1], 0.0));
    // 1.0.0's runtime patch calls these: they link and do nothing harmful.
    let mut old = AcitMouseState {
        epoch_ns: 5,
        dx: 6,
        dy: 7,
        x: 0.5,
        y: 0.5,
    };
    unsafe { acit_mouse_step(&mut old, t, 10, 10, 1, 100.0, 0) };
    assert!(old.x == 0.0 && old.y == 0.0 && old.dx == 0);
    assert_eq!(acit_camera_follow_active(t), aph_camera_active(t));

    // The right stick: the mouse pushes it only where no hooked camera is active (the map,
    // the puzzles), never while one is. A poll comes every 4 ms here.
    let mut p = [9.0f32; 2];
    let poll = 4 * MS;
    // A camera active: the motion is the camera's, the stick gets nothing, poll after poll.
    t += 16 * MS;
    take(&mut a, t);
    let mut stick_while_active = false;
    for i in 0..10 {
        t += poll;
        mfeed(t, 40, 40, 1, 100.0, 0, 1, &mut p);
        stick_while_active |= p != [0.0, 0.0];
        if i % 4 == 3 {
            take(&mut a, t);
        }
    }
    assert!(!stick_while_active);
    t += poll;
    assert_eq!(take(&mut a, t), 1); // ...and the camera had it
    // The camera goes idle (the map opens). Within the 250 ms window the mouse is still the
    // camera's; past it, the stick's. The motion the camera never took doesn't push it.
    mfeed(t, 500, 500, 1, 100.0, 0, 1, &mut p);
    t += 100 * MS;
    mfeed(t, 30, 0, 1, 100.0, 0, 1, &mut p);
    assert_eq!(p, [0.0, 0.0]);
    t += 200 * MS;
    assert_eq!(aph_camera_active(t), 0);
    mfeed(t, 0, 0, 1, 100.0, 0, 1, &mut p); // the first poll past it starts the stick's window
    assert_eq!(p, [0.0, 0.0]);
    // A slow move right and down: past the dead zone, the same way, less than full.
    t += 2 * poll;
    mfeed(t, 2, 1, 1, 100.0, 0, 1, &mut p);
    assert!(p[0] > 0.2 && p[0] < 1.0 && p[1] > 0.2 && p[1] < p[0]);
    let slow = p[0];
    // Between windows the push holds; with no motion in the next window it is let go.
    t += poll;
    mfeed(t, 0, 0, 1, 100.0, 0, 1, &mut p);
    assert!(near(p[0].into(), slow.into()));
    t += poll;
    mfeed(t, 0, 0, 1, 100.0, 0, 1, &mut p);
    assert_eq!(p, [0.0, 0.0]);
    // Fast is full, left and up negative; and the camera got none of it.
    t += 2 * poll;
    mfeed(t, -400, -400, 1, 100.0, 0, 1, &mut p);
    assert!(near(p[0].into(), -1.0) && near(p[1].into(), -1.0));
    // Sensitivity: the same slow move pushes harder at 250%.
    t += 2 * poll;
    mfeed(t, 2, 0, 1, 250.0, 0, 1, &mut p);
    assert!(p[0] > slow);
    // Invert mouse Y flips the stick's vertical only.
    t += 2 * poll;
    mfeed(t, 2, 2, 1, 100.0, 1, 1, &mut p);
    assert!(p[0] > 0.0 && p[1] < 0.0 && near(p[0].into(), (-p[1]).into()));
    // The quick select ring (mouse_to_stick 0) and a released mouse push nothing, and what
    // was summed before is gone afterwards.
    t += poll;
    mfeed(t, 50, 50, 1, 100.0, 0, 1, &mut p);
    t += poll;
    mfeed(t, 0, 0, 1, 100.0, 0, 0, &mut p);
    assert_eq!(p, [0.0, 0.0]);
    t += 2 * poll;
    mfeed(t, 0, 0, 1, 100.0, 0, 1, &mut p);
    assert_eq!(p, [0.0, 0.0]);
    t += poll;
    mfeed(t, 50, 50, 1, 100.0, 0, 1, &mut p);
    t += poll;
    mfeed(t, 0, 0, 0, 100.0, 0, 1, &mut p);
    assert_eq!(p, [0.0, 0.0]);
    t += 2 * poll;
    mfeed(t, 0, 0, 1, 100.0, 0, 1, &mut p);
    assert_eq!(p, [0.0, 0.0]);
    // A gap in the polls (a hitch, a load): motion summed before it doesn't push after.
    t += poll;
    mfeed(t, 50, 50, 1, 100.0, 0, 1, &mut p);
    t += 300 * MS;
    mfeed(t, 0, 0, 1, 100.0, 0, 1, &mut p);
    assert_eq!(p, [0.0, 0.0]);
    t += 2 * poll;
    mfeed(t, 0, 0, 1, 100.0, 0, 1, &mut p);
    assert_eq!(p, [0.0, 0.0]);
    // Mid-push, a camera comes back (play resumes): the stick lets go at once, the camera gets
    // only the motion made after it, none from the stick's time.
    t += 2 * poll;
    mfeed(t, 6, 0, 1, 100.0, 0, 1, &mut p);
    assert!(p[0] > 0.0);
    t += poll;
    mfeed(t, 6, 0, 1, 100.0, 0, 1, &mut p); // half a window summed
    assert_eq!(take(&mut a, t), 0);
    t += poll;
    mfeed(t, 0, 0, 1, 100.0, 0, 1, &mut p);
    assert_eq!(p, [0.0, 0.0]);
    mfeed(t, 10, 0, 1, 100.0, 0, 1, &mut p);
    assert_eq!(p[0], 0.0);
    t += 16 * MS;
    assert!(take(&mut a, t) == 1 && near(a[0], 0.03));
    // The old entry point (the cameras only) never makes a push.
    t += 300 * MS;
    feed(t, 0, 0, 1, 100.0, 0);
    t += 2 * poll;
    feed(t, 400, 400, 1, 100.0, 0);
    mfeed(t, 0, 0, 1, 100.0, 0, 1, &mut p);
    assert_eq!(p, [0.0, 0.0]);
    take(&mut a, t);

    // Keys and mouse add up, inside the stick's range: keys alone as before (0.8), the mouse
    // alone, both one way (full, not past it), both against each other.
    assert_eq!(aph_stick_byte(1.0, 0.0), (128.0f32 + 127.0 * 0.8) as i32);
    assert_eq!(aph_stick_byte(-1.0, 0.0), (128.0f32 - 127.0 * 0.8) as i32);
    assert_eq!(aph_stick_byte(0.0, 0.0), 128);
    assert_eq!(aph_stick_byte(0.0, 1.0), 255);
    assert_eq!(aph_stick_byte(0.0, -1.0), 1);
    assert_eq!(aph_stick_byte(1.0, 1.0), 255);
    assert_eq!(aph_stick_byte(-1.0, -1.0), 1);
    assert_eq!(aph_stick_byte(1.0, -0.8), 128);
    assert_eq!(aph_stick_byte(1.0, 0.1), (128.0f32 + 127.0 * 0.9) as i32);

    // The pad poll and a camera on two threads: each take gets whole moves (x and y of a
    // diagonal together), and every move is taken exactly once.
    let moves = 200_000;
    t += 16 * MS;
    take(&mut a, t);
    let fed = AtomicBool::new(false);
    let (mut sum_x, mut sum_y, mut split) = (0.0, 0.0, 0);
    std::thread::scope(|s| {
        s.spawn(|| {
            for _ in 0..moves {
                feed(t, 1, 1, 1, 100.0, 0);
            }
            fed.store(true, Ordering::SeqCst);
        });
        loop {
            let last = fed.load(Ordering::SeqCst);
            if take(&mut a, t) != 0 {
                sum_x += a[0];
                sum_y += a[1];
                split += (a[0] != a[1]) as i32;
            }
            if last {
                break;
            }
        }
    });
    if take(&mut a, t) != 0 {
        sum_x += a[0];
        sum_y += a[1];
        split += (a[0] != a[1]) as i32;
    }
    assert_eq!(split, 0);
    assert!(
        (sum_x - moves as f64 * 0.003).abs() < 1e-6 && (sum_y - moves as f64 * 0.003).abs() < 1e-6
    );
}
