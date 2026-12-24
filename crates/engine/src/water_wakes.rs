//! Water wakes: the things moving through the scene this frame, for the water's pixel programs
//! to ring and splash round where they meet the water (`water_wakes`, water_touch.hlsl).
//!
//! The moby bounds job ([`crate::jobs::moby_bounds`], in Rust by default) fits every moby's
//! world sphere each frame and lists those that moved more than 0.05 since the last; each listed
//! one comes here ([`note`]). Once a frame, at the scene fog pass (the draw observer, RSX
//! thread, [`crate::fx_params`]), the spheres are projected with that frame's world to clip
//! transform and the nearest [`perihelion_runtime::rsx::frame_fx::CONTACTS_MAX`] on screen go to
//! Perihelion's contacts ([`publish`]), which the flash-light turn uploads into the shaders'
//! buffer. Which moby a sphere is doesn't matter: any moving sphere at the water's depth makes a
//! wake there. Nothing here runs unless the switch is on ([`set_wanted`]).

use perihelion_runtime::rsx::camera::Mat4;
use perihelion_runtime::rsx::frame_fx::{CONTACTS_MAX, set_contacts};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Spheres kept between publishes: a frame's moving mobies, more than are drawn.
const PENDING_MAX: usize = 128;

static WANTED: AtomicBool = AtomicBool::new(false);
/// This frame's moved spheres: world centre, radius, how far they moved.
static PENDING: Mutex<Vec<[f32; 5]>> = Mutex::new(Vec::new());

/// Whether the wakes are on (set each frame by the shaders).
pub fn set_wanted(on: bool) {
    // Off: what was noted goes (it would be stale when they come back on).
    if !WANTED.swap(on, Ordering::Relaxed) || on {
        return;
    }
    if let Ok(mut p) = PENDING.lock() {
        p.clear();
    }
}

#[must_use]
pub fn wanted() -> bool {
    WANTED.load(Ordering::Relaxed)
}

/// A moby's world sphere (`bound`, as the job's float bits: centre and radius) moved `moved`
/// (float bits) since the last frame. Any thread.
pub fn note(bound: [u32; 4], moved: u32) {
    if !wanted() {
        return;
    }
    let s = [
        f32::from_bits(bound[0]),
        f32::from_bits(bound[1]),
        f32::from_bits(bound[2]),
        f32::from_bits(bound[3]),
        f32::from_bits(moved),
    ];
    if !s.iter().all(|v| v.is_finite()) || s[3] <= 0.0 {
        return;
    }
    let Ok(mut p) = PENDING.lock() else { return };
    if p.len() < PENDING_MAX {
        p.push(s);
    }
}

/// How far a wake runs, in the body's radii (water_touch.hlsl's `WAKE_REACH`).
pub const WAKE_REACH: f64 = 6.0;

/// One contact record: screen position (0..1, y down, as `pos / size` in a pixel shader), the
/// clip w (the view distance the pixel programs see), the world radius, the radius in screen
/// heights, how far it moved, and two spare floats. `None` behind the camera, or so far off
/// screen that its wake can't reach it.
#[must_use]
pub fn project(clip: &Mat4, s: [f32; 5]) -> Option<[f32; 8]> {
    let p = [f64::from(s[0]), f64::from(s[1]), f64::from(s[2])];
    let row = |i: usize| clip[i][0] * p[0] + clip[i][1] * p[1] + clip[i][2] * p[2] + clip[i][3];
    let (x, y, w) = (row(0), row(1), row(3));
    if w <= 1e-3 {
        return None;
    }
    let r = f64::from(s[3]);
    // The y row's scale over a unit distance: the projection's vertical focal length (the
    // view's rotation keeps lengths).
    let fy = (clip[1][0].powi(2) + clip[1][1].powi(2) + clip[1][2].powi(2)).sqrt();
    let rs = r * fy / w * 0.5;
    let fx = (clip[0][0].powi(2) + clip[0][1].powi(2) + clip[0][2].powi(2)).sqrt();
    // Kept while its wake (out to WAKE_REACH radii) can reach the screen: in screen widths
    // across, heights down.
    let (mu, mv) = (WAKE_REACH * r * fx / w * 0.5, WAKE_REACH * rs);
    let (u, v) = (x / w * 0.5 + 0.5, 0.5 - y / w * 0.5);
    if u < -mu || u > 1.0 + mu || v < -mv || v > 1.0 + mv {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)] // screen fractions and view distances
    Some([
        u as f32, v as f32, w as f32, s[3], rs as f32, s[4], 0.0, 0.0,
    ])
}

/// Once a frame (the fog pass): this frame's spheres, nearest first, to the contacts; the list
/// starts over for the next frame.
pub fn publish(clip: Option<&Mat4>) {
    if !wanted() {
        return;
    }
    let spheres = PENDING
        .lock()
        .map(|mut p| std::mem::take(&mut *p))
        .unwrap_or_default();
    // No camera this frame: this frame's spheres go unseen rather than wait for the next.
    let Some(clip) = clip else {
        set_contacts([0.0; 3], &[]);
        return;
    };
    let mut recs: Vec<[f32; 8]> = spheres
        .into_iter()
        .filter_map(|s| project(clip, s))
        .collect();
    recs.sort_by(|a, b| a[2].total_cmp(&b[2]));
    recs.truncate(CONTACTS_MAX);
    set_contacts([0.0; 3], &recs);
}

#[cfg(test)]
mod tests {
    use super::*;

    // A camera at the origin looking down -z, 90 degrees vertical, square: clip w = -z.
    const CLIP: Mat4 = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, -1.0, -0.2],
        [0.0, 0.0, -1.0, 0.0],
    ];

    #[test]
    fn spheres_project_to_the_pixel_programs_screen() {
        let r = project(&CLIP, [0.0, 0.0, -10.0, 1.0, 0.3]).unwrap();
        assert_eq!(&r[..3], &[0.5, 0.5, 10.0]);
        assert!((r[4] - 0.05).abs() < 1e-6);
        assert_eq!(r[5], 0.3);
        // Up in the world is up on screen: v falls.
        assert!(project(&CLIP, [0.0, 5.0, -10.0, 1.0, 0.3]).unwrap()[1] < 0.5);
        assert!(project(&CLIP, [0.0, 0.0, 10.0, 1.0, 0.3]).is_none());
        assert!(project(&CLIP, [50.0, 0.0, -10.0, 1.0, 0.3]).is_none());
        // Just off the right edge, its wake still on screen: kept; past the wake's reach: not.
        let ru = |x: f32| project(&CLIP, [x, 0.0, -10.0, 1.0, 0.3]).map(|r| r[0]);
        let edge = (1..2000)
            .map(|i| i as f32 * 0.01)
            .find(|&x| ru(x).is_some_and(|u| u > 1.0))
            .unwrap();
        assert!(ru(edge + 1.0).is_some(), "a radius past the edge");
        assert!(ru(edge + 8.0).is_none(), "eight radii past it");
    }

    #[test]
    fn nothing_is_kept_while_off() {
        // Noted while on, then turned off: dropped, not published when they come back.
        set_wanted(true);
        note([0, 0, 0, 1.0f32.to_bits()], 1.0f32.to_bits());
        assert!(!PENDING.lock().unwrap().is_empty());
        set_wanted(false);
        assert!(PENDING.lock().unwrap().is_empty());
        note([0, 0, 0, 1.0f32.to_bits()], 1.0f32.to_bits());
        assert!(PENDING.lock().unwrap().is_empty());
    }
}
