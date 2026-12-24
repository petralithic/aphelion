//! Field of view and camera distance (Settings > General > Camera; APH_FOV and APH_CAM_DIST in
//! settings.txt, percent of the game's own, 100 as shipped).
//!
//! Field of view: the follow camera's angle (+0x90, degrees) eases toward a target (+0x1D4) in
//! func_0003E874, where [`aph_follow_fov`] (patch-lift #18) used to scale the target. That ease
//! never ran in Zolar Forest play (2026-12-16: three routes, not one call), so the setting scales
//! the 3D projection instead: the frame clock hands [`aph_fov_percent`] to the engine at each present
//! and `aspect::aph_aspect_projection` widens the angle. The two fov hooks pass the angle
//! through.
//!
//! The follow camera eases its distance (+0x1CC) toward a target (+0x1D0) every frame
//! (func_00042558, func_0003E9F0): [`aph_follow_dist`] scales the target, so a change glides in
//! and the camera's own collision still pulls it in at walls. get_follow_cam_dist (the scripts'
//! read of +0x1CC) gets it back unscaled, since the scripts blend from it to their own
//! distances, which are then scaled.

use std::sync::Mutex;

use super::{host_options, log};

/// The two settings, out-of-range values as 100.
fn opts() -> (i32, i32) {
    let o = host_options();
    let fov = if (75..=150).contains(&o.fov) {
        o.fov
    } else {
        100
    };
    let dist = if (50..=200).contains(&o.cam_dist) {
        o.cam_dist
    } else {
        100
    };
    (fov, dist)
}

/// The field of view setting in percent (75 to 150), for the projection hook.
#[unsafe(no_mangle)]
pub extern "C" fn aph_fov_percent() -> i32 {
    opts().0
}

#[unsafe(no_mangle)]
pub extern "C" fn aph_follow_fov(a: f64) -> f64 {
    struct Log {
        pct: i32,
        a: f64,
        calls: u32,
        logs: u32,
    }
    static LOG: Mutex<Log> = Mutex::new(Log {
        pct: -1,
        a: -1.0,
        calls: 0,
        logs: 0,
    });
    let f = opts().0;
    let mut l = LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // The game's angle passes through; the log shows when the ease does run.
    if (f != l.pct || a < l.a - 0.01 || a > l.a + 0.01 || (f != 100 && l.calls.is_multiple_of(600)))
        && l.logs < 2000
    {
        l.logs += 1;
        l.pct = f;
        l.a = a;
        log!(
            "[camera] fov={a:.2} degrees (game {a:.2} x {f}%, call {})",
            l.calls
        );
    }
    l.calls = l.calls.wrapping_add(1);
    a
}

#[unsafe(no_mangle)]
pub extern "C" fn acit_follow_fov_unscale(a: f64) -> f64 {
    a
}

/// The follow distance scaled by `pct` percent.
pub fn scale_dist(d: f64, pct: i32) -> f64 {
    if pct == 100 {
        d
    } else {
        d * (f64::from(pct) / 100.0)
    }
}

/// And back.
pub fn unscale_dist(d: f64, pct: i32) -> f64 {
    if pct == 100 {
        d
    } else {
        d * (100.0 / f64::from(pct))
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn aph_follow_dist(d: f64) -> f64 {
    struct Log {
        pct: i32,
        d: f64,
        n: u32,
    }
    static LOG: Mutex<Log> = Mutex::new(Log {
        pct: 100,
        d: -1.0,
        n: 0,
    });
    let k = opts().1;
    let mut l = LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if (k != l.pct || (k != 100 && (d < l.d - 0.5 || d > l.d + 0.5))) && l.n < 64 {
        l.n += 1;
        l.pct = k;
        l.d = d;
        log!("[camera] follow camera distance {d:.2} x {k}%");
    }
    scale_dist(d, k)
}

#[unsafe(no_mangle)]
pub extern "C" fn acit_follow_dist_unscale(d: f64) -> f64 {
    unscale_dist(d, opts().1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_scales_and_unscales() {
        assert!((scale_dist(10.0, 150) - 15.0).abs() < 1e-12);
        assert!((unscale_dist(15.0, 150) - 10.0).abs() < 1e-12);
        assert_eq!(scale_dist(7.25, 100).to_bits(), 7.25f64.to_bits());
    }
}
