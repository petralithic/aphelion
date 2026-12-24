//! What the post-processing replacements know about the frame beyond the game's own
//! constants: the sun's direction, the camera's turn since the last frame, whether a cutscene
//! is playing and whether the hero was just hit. They reach the shaders through Perihelion's
//! `rsx::fx_params` as `float4 rsx_fx_params[8]`, after a replacement's `fp_texp` (declared
//! in crates/engine/shaders/post_head.hlsl and scene_fog_head.hlsl).
//!
//! The sun and the camera come from the game's own draws (the draw observer,
//! [`crate::sunprobe`]): the light pre-pass's sun program carries the sun in view space (its
//! c13, w = 2), and the scene fog pass the world's up direction in view space (its c2). The
//! two directions fix the camera's rotation, so the up and sun directions of the last frame
//! against this frame's give its turn. The sun pass's vertex constants also carry the view
//! matrix and the camera position ([`VIEW_TO_WORLD`], [`PREV_CAM`]). The observer runs on the RSX
//! thread before each draw's constants are built: the sun pass draws before the fog pass, so
//! the fog pass sees this frame's sun; the fog pass's own up is kept and becomes "last frame"
//! at the next frame's fog pass, so the fog draw compares this frame against the last.
//!
//! Nothing here runs unless an effect that reads it is on ([`wanted`]).

use perihelion_runtime::rsx::camera;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The float4s the shaders get (Perihelion's `RSX_FX_PARAMS`).
pub const N: usize = PLACED_END;
/// The sun, towards it, in view space; w 1 once seen.
pub const SUN: usize = 0;
/// x: hit (1 on a hit, fading), y: cutscene (0 in play, 1 in a cutscene, eased), z: seconds,
/// w: the guest size of the target the particles draw into ([`pack_target`], set before each
/// particle draw by [`observe_target`]).
pub const STATE: usize = 1;
/// Last frame's sun and up in view space (w 1 once seen): this frame's against them is the
/// camera's turn.
pub const PREV_SUN: usize = 2;
pub const PREV_UP: usize = 3;
/// The view to world transform, one row per world axis: world = dot(row.xyz, view) + row.w,
/// so the w of the three rows is the camera position. 0 until the sun pass drew.
pub const VIEW_TO_WORLD: usize = 4;
/// Last frame's camera position in world space (w 1 once seen): camera translation for
/// motion blur.
pub const PREV_CAM: usize = 7;
/// Where each pixel was last frame, for TAA: three rows (x, y, w) of the map from this frame's
/// normalised device coordinates and depth (x, y, z, 1) to last frame's clip position (exact for
/// still geometry under any camera turn, move or zoom; moving things the TAA's neighbourhood
/// clamp catches). Last frame's world to clip transform times the inverse of this frame's
/// (`camera::reprojection`). Slot [`REPROJ_OK`]'s x is 1 while it holds, 0 when it isn't known and
/// [`CUT`] on a cut, when nothing of the last frame belongs in this one.
pub const REPROJ: usize = 8;
pub const REPROJ_OK: usize = 11;
/// [`REPROJ_OK`]'s x on a cut.
pub const CUT: f32 = -1.0;
/// Frames without the scene's fog pass after which the reprojection is dropped: the main thread
/// counts them, up to two ahead of the draws.
const STALE_FRAMES: u8 = 4;
/// [`REPROJ_OK`]'s slot, y: how much wider (above 1) or taller (below 1) than 16:9 the picture is
/// (`aspect::frame_factor`), for the final pass's cutscene frame (`CUTSCENE_FRAME`); 1 at 16:9.
/// z: 1 while a pre-rendered movie plays (`aspect::movie`: no cutscene bars, the present frames
/// it), w: 1 with cutscene edge lighting (`aspect::edge_light`: the bars glow).
pub const FRAME: usize = 11;
/// The clip to world transform (four rows: world x, y, z and w from a clip position x, y, z, 1),
/// the inverse of the scene's world to clip, for passes that rebuild a pixel's world position
/// from its depth (the placed lights, in the lit materials). Slot 12 is weapon fire's.
pub const INV_CLIP: usize = 13;
/// The placed lights ([`crate::placed_lights`]): two float4s each, position and radius, colour
/// and the share of it the baked light holds; up to [`crate::placed_lights::MAX`]. Their shapes
/// follow the count ([`PLACED_SHAPE`]).
pub const PLACED: usize = 17;
/// x: how many placed lights are in [`PLACED`].
pub const PLACED_COUNT: usize = PLACED + 2 * crate::placed_lights::MAX;
/// Each placed light's shape, one float4 a slot (`placed_lights::Placed::shape4`: a spot's
/// direction and cone, an area light's size).
pub const PLACED_SHAPE: usize = PLACED_COUNT + 1;
/// The slots this engine sets. Needs a Perihelion with that many (`RSX_FX_PARAMS`, 48 from
/// fx/params-48): an older one takes its first 12 and the placed lights stay dark.
pub const PLACED_END: usize = PLACED + crate::placed_lights::SPAN;
/// x: the hero's weapon in hand, its id (the game's WPN_* order, [`crate::ds_weapons`]) plus 1, 0
/// with none; y, z, w spare. Needs a Perihelion with 13 or more (`RSX_FX_PARAMS`): an older one
/// takes the first 12, and the fog pass reads this slot only with weapon fire on.
pub const WEAPON: usize = 12;

/// The vertex constants every world draw gets (found with the replay's `RSX_DRAW_LOG_VC`,
/// 2026-12-15): c7 is the camera position (w 1) and c25..c27 the world to view rows (3x4,
/// translation in w), c8..c11 their product with the projection in c12..c15.
/// Per-draw object to world rows are in c32..c34 for the programs that read them (Perihelion
/// `rsx::camera` keeps the latest camera for other consumers, such as ray-traced shadows).
const CAMERA: camera::Layout = camera::Layout { cam: 7, view: 25 };
/// The world to clip rows (x, y, z, w) in the same draws' vertex constants.
const CLIP: usize = 8;

/// The light pre-pass's sun program and the scene fog pass (crates/engine/src/shaders.rs).
const SUN_PASS: u64 = 0x5a3c_7cc7_56b6_7295;
const FOG_PASS: u64 = 0x3af4_5089_0a80_22da;

#[derive(Clone, Copy)]
struct Params {
    p: [[f32; 4]; N],
    /// This frame's up, sun and camera position, from the fog pass: the next frame's "last
    /// frame" (this frame's fog draw is built after the observer, so it must not see them).
    next: [[f32; 4]; 3],
    /// This frame's camera position (from the sun pass, or the fog pass without one).
    cam: [f32; 4],
    /// This frame's and last frame's world to clip transforms (the fog pass rolls them once a
    /// frame).
    clip: Option<Mat4>,
    last_clip: Option<Mat4>,
    /// Frames since the fog pass last drew ([`STALE_FRAMES`]).
    fog_age: u8,
}

type Mat4 = camera::Mat4;

impl Params {
    const ZERO: Self = Self {
        p: [[0.0; 4]; N],
        next: [[0.0; 4]; 3],
        cam: [0.0; 4],
        clip: None,
        last_clip: None,
        fog_age: 0,
    };
}

impl Default for Params {
    fn default() -> Self {
        Self::ZERO
    }
}

static PARAMS: Mutex<Params> = Mutex::new(Params::ZERO);
static WANTED: AtomicBool = AtomicBool::new(false);

/// Whether an effect that reads the parameters is on (set each frame by the shaders).
pub fn set_wanted(on: bool) {
    WANTED.store(on, Ordering::Relaxed);
    if on {
        crate::sunprobe::ensure_installed();
    }
}

#[must_use]
pub fn wanted() -> bool {
    WANTED.load(Ordering::Relaxed)
}

fn unit(v: [f32; 4]) -> Option<[f32; 4]> {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (l.is_finite() && l > 1e-3).then(|| [v[0] / l, v[1] / l, v[2] / l, 1.0])
}

fn push(p: &Params) {
    perihelion_runtime::rsx::fx_params::set(&p.p);
}

/// Once a frame (main thread): the weapon in hand ([`WEAPON`]), `u32::MAX` for none.
pub fn set_weapon(id: u32) {
    if !wanted() {
        return;
    }
    let v = weapon_value(id);
    let Ok(mut p) = PARAMS.lock() else { return };
    if p.p[WEAPON][0].to_bits() != v.to_bits() {
        p.p[WEAPON][0] = v;
        push(&p);
    }
}

/// [`WEAPON`]'s x for weapon `id`: the id plus 1, 0 for none (or past 254).
#[must_use]
pub fn weapon_value(id: u32) -> f32 {
    // Under 256: exact.
    u8::try_from(id.saturating_add(1)).map_or(0.0, f32::from)
}

/// The particle programs (crates/engine/src/shaders.rs's particle replacements), whose flash
/// lights need their own target's size to find their place on screen.
const PARTICLES: [u64; 4] = [
    0x263b_7eee_0538_4f11,
    0x0b87_7d3b_262a_f485,
    0xe5ba_6618_f609_80f8,
    0x6c01_820b_26b4_c6bc,
];

/// A guest target size as one float, width * 4096 + height (exact: under 2^24); 0 for none.
#[must_use]
pub fn pack_target(w: u32, h: u32) -> f32 {
    if w == 0 || h == 0 || w >= 4096 || h >= 4096 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)] // under 2^24: exact
    let v = (w * 4096 + h) as f32;
    v
}

/// Before a draw (RSX thread): a particle draw's target size, in [`STATE`]'s w for its flash
/// lights. The effects pass (480x352 or 512x352 guest pixels against a 1280x720 screen) is
/// smaller than the screen, so its pixels over the screen's size put every blast in the
/// screen's top-left corner. The draw's constants are built after the observer, so each
/// particle draw gets its own target's size.
pub fn observe_target(fp_hash: u64, rt_w: u32, rt_h: u32) {
    if !wanted() || !PARTICLES.contains(&fp_hash) {
        return;
    }
    let v = pack_target(rt_w, rt_h);
    let Ok(mut p) = PARAMS.try_lock() else {
        return;
    };
    if p.p[STATE][3].to_bits() != v.to_bits() {
        p.p[STATE][3] = v;
        push(&p);
    }
}

/// The sun pass's and the fog pass's constants, from the draw observer (RSX thread).
pub fn observe(fp_hash: u64, fc: &[[f32; 4]], vc: &[[f32; 4]]) {
    if !wanted() || (fp_hash != SUN_PASS && fp_hash != FOG_PASS) {
        return;
    }
    let Ok(mut p) = PARAMS.try_lock() else {
        return;
    };
    update(&mut p, fp_hash, fc, vc);
    push(&p);
}

/// [`observe`]'s state change, apart from the lock and the push.
fn update(p: &mut Params, fp_hash: u64, fc: &[[f32; 4]], vc: &[[f32; 4]]) {
    if fp_hash == SUN_PASS {
        if let Some(c) = fc.get(13).filter(|c| c[3] == 2.0).and_then(|c| unit(*c)) {
            p.p[SUN] = c;
        }
        take_camera(p, vc);
    } else if let Some(up) = fc.get(2).and_then(|c| unit(*c)) {
        // The fog pass draws next, against last frame's up, sun and camera (kept at the last
        // fog pass); this frame's become the next frame's last.
        [p.p[PREV_UP], p.p[PREV_SUN], p.p[PREV_CAM]] = p.next;
        p.next = [up, p.p[SUN], p.cam];
        // Levels without the sun pass (Axiom City at night): the fog pass carries the same
        // camera, a frame late for its own draw.
        take_camera(p, vc);
        // Once a frame: where this frame's screen was last frame. A cut (the camera more
        // than 3 units from last frame's place) has none.
        let d: f32 = (0..3).map(|i| (p.cam[i] - p.p[PREV_CAM][i]).powi(2)).sum();
        let known = p.p[PREV_CAM][3] > 0.0;
        let h = match (p.last_clip, p.clip) {
            (Some(last), Some(now)) if known && d <= 9.0 => camera::reprojection(&last, &now),
            _ => None,
        };
        for (i, row) in h
            .unwrap_or([
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ])
            .iter()
            .enumerate()
        {
            p.p[REPROJ + i] = *row;
        }
        p.p[REPROJ_OK][0] = match h {
            Some(_) => 1.0,
            None if known && d > 9.0 => CUT,
            None => 0.0,
        };
        p.fog_age = 0;
        p.last_clip = p.clip;
        // Once a frame, with this frame's camera: the moving spheres for the water's wakes.
        crate::water_wakes::publish(p.clip.as_ref());
    }
}

/// The inverse of `m` (Gauss-Jordan with partial pivoting), `None` when it is singular.
fn invert(m: &Mat4) -> Option<Mat4> {
    let mut a = *m;
    let mut r: Mat4 = [[0.0; 4]; 4];
    for (i, row) in r.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for c in 0..4 {
        let p = (c..4).max_by(|&x, &y| a[x][c].abs().total_cmp(&a[y][c].abs()))?;
        if a[p][c].abs() < 1e-12 {
            return None;
        }
        a.swap(c, p);
        r.swap(c, p);
        let d = a[c][c];
        for k in 0..4 {
            a[c][k] /= d;
            r[c][k] /= d;
        }
        for i in (0..4).filter(|&i| i != c) {
            let f = a[i][c];
            for k in 0..4 {
                a[i][k] -= f * a[c][k];
                r[i][k] -= f * r[c][k];
            }
        }
    }
    Some(r)
}

fn take_camera(p: &mut Params, vc: &[[f32; 4]]) {
    if let Some(m) = camera::clip_rows(vc, CLIP) {
        p.clip = Some(m);
        if let Some(inv) = invert(&m) {
            for (dst, row) in p.p[INV_CLIP..INV_CLIP + 4].iter_mut().zip(inv) {
                #[allow(clippy::cast_possible_truncation)] // shader floats
                {
                    *dst = row.map(|v| v as f32);
                }
            }
        }
    }
    if let Some(c) = camera::from_constants(vc, CAMERA) {
        p.p[VIEW_TO_WORLD..VIEW_TO_WORLD + 3].copy_from_slice(&c.view_to_world);
        p.cam = c.position;
        camera::publish(c);
    }
    crate::placed_lights::fill(&mut p.p[PLACED..PLACED_END], p.cam);
}

/// Once a frame on the main thread: the clock, and play against cutscene from whether the
/// game's own camera ran in the last quarter second (`aphelion_mouse::camera_takes`), and a
/// hit from the hero's health falling ([`crate::hero_health`]).
pub fn tick() {
    struct Clock {
        start: std::time::Instant,
        last: std::time::Instant,
        takes: u64,
        took_at: std::time::Instant,
    }
    static CLOCK: Mutex<Option<Clock>> = Mutex::new(None);
    if !wanted() {
        return;
    }
    let now = std::time::Instant::now();
    let takes = aphelion_mouse::camera_takes();
    let Ok(mut c) = CLOCK.lock() else { return };
    let c = c.get_or_insert(Clock {
        start: now,
        last: now,
        takes,
        took_at: now,
    });
    let dt = now.duration_since(c.last).as_secs_f32().min(0.1);
    c.last = now;
    if takes != c.takes {
        c.takes = takes;
        c.took_at = now;
    }
    let cutscene = now.duration_since(c.took_at).as_millis() > 250;
    set_frame(crate::aspect::frame_factor(crate::aspect::view()));
    frame_end(
        now.duration_since(c.start).as_secs_f32(),
        dt,
        cutscene,
        crate::hero_health::hit_this_frame(),
    );
}

/// The picture's shape against 16:9 ([`FRAME`]), kept for the shaders.
pub fn set_frame(k: f64) {
    let Ok(mut p) = PARAMS.lock() else { return };
    p.p[FRAME][1] = k as f32;
    p.p[FRAME][2] = f32::from(u8::from(crate::aspect::movie()));
    p.p[FRAME][3] = f32::from(u8::from(crate::aspect::edge_light()));
}

/// The cutscene state as the shaders have it: 0 in play, 1 in a cutscene, eased.
pub fn cutscene() -> f32 {
    PARAMS.lock().map_or(0.0, |p| p.p[STATE][1])
}

/// The hit and cutscene state, eased, and the clock.
pub fn frame_end(seconds: f32, dt: f32, cutscene: bool, hit: bool) {
    if !wanted() {
        return;
    }
    let Ok(mut p) = PARAMS.lock() else { return };
    p.p[STATE] = ease(p.p[STATE], seconds, dt, cutscene, hit);
    age(&mut p);
    push(&p);
}

/// A frame passed: with no fog pass for [`STALE_FRAMES`] of them (a menu, a loading screen) the
/// last camera's reprojection says nothing about what is on screen, so it goes.
fn age(p: &mut Params) {
    p.fog_age = p.fog_age.saturating_add(1);
    if p.fog_age >= STALE_FRAMES {
        p.p[REPROJ_OK][0] = 0.0;
        p.last_clip = None;
    }
}

/// The state slot a frame later: a hit fades over 0.6 s, a cutscene eases in and out over
/// about 0.4 s.
fn ease(mut s: [f32; 4], seconds: f32, dt: f32, cutscene: bool, hit: bool) -> [f32; 4] {
    s[0] = if hit { 1.0 } else { (s[0] - dt / 0.6).max(0.0) };
    let target = if cutscene { 1.0 } else { 0.0 };
    s[1] += (target - s[1]) * (dt / 0.4).min(1.0);
    s[2] = seconds;
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clip_to_world_rows_undo_the_world_to_clip() {
        let m: Mat4 = [
            [1.2, 0.0, 0.3, -4.0],
            [0.0, 1.7, 0.2, 2.0],
            [0.1, 0.0, -1.0, -0.2],
            [0.0, 0.0, -1.0, 0.0],
        ];
        let inv = invert(&m).unwrap();
        for (i, row) in inv.iter().enumerate() {
            for j in 0..4 {
                let v: f64 = row.iter().zip(&m).map(|(a, mk)| a * mk[j]).sum();
                assert!(
                    (v - f64::from(u8::from(i == j))).abs() < 1e-9,
                    "{i} {j} {v}"
                );
            }
        }
        assert!(invert(&[[0.0; 4]; 4]).is_none());
    }

    /// The placed lights' world position from a pixel (shaders.rs `PLACED_HLSL`), done here in
    /// f64 the way the shader does it: a world point drawn by a known camera comes back from its
    /// pixel and depth through [`INV_CLIP`]'s rows.
    #[test]
    fn a_pixel_and_its_depth_come_back_to_the_world_point_through_the_clip_to_world_rows() {
        let hlsl = crate::shaders::PLACED_HLSL;
        for line in [
            "float4 c = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, pos.z, 1.0);",
            "float4 w4 = float4(dot(rsx_fx_params[13], c), dot(rsx_fx_params[14], c), dot(rsx_fx_params[15], c), dot(rsx_fx_params[16], c));",
            "float3 w = w4.xyz / w4.w;",
        ] {
            assert!(hlsl.contains(line), "the shader no longer does: {line}");
        }
        // A camera at (10, 5, -20) looking down +z, yawed 30 degrees, 60 degree vertical field,
        // 16:9, depth 0 at the near plane (0.5) and 1 at the far (1000), as the RSX's clip space.
        let (s, c) = 30f64.to_radians().sin_cos();
        let eye = [10.0, 5.0, -20.0];
        let view: Mat4 = [
            [c, 0.0, -s, -(c * eye[0] - s * eye[2])],
            [0.0, 1.0, 0.0, -eye[1]],
            [s, 0.0, c, -(s * eye[0] + c * eye[2])],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let (n, f) = (0.5, 1000.0);
        let fy = 1.0 / 30f64.to_radians().tan();
        let proj: Mat4 = [
            [fy * 9.0 / 16.0, 0.0, 0.0, 0.0],
            [0.0, fy, 0.0, 0.0],
            [0.0, 0.0, f / (f - n), -n * f / (f - n)],
            [0.0, 0.0, 1.0, 0.0],
        ];
        let m: Mat4 = std::array::from_fn(|i| {
            std::array::from_fn(|j| (0..4).map(|k| proj[i][k] * view[k][j]).sum())
        });
        let inv = invert(&m).unwrap();
        let (w, h) = (1920.0, 1080.0);
        for p in [[12.0, 6.0, 0.0], [-3.0, 2.0, 40.0], [30.0, -4.0, 300.0]] {
            let clip: [f64; 4] =
                std::array::from_fn(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2] + m[i][3]);
            let ndc = [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]];
            assert!(
                ndc.iter().all(|v| v.abs() <= 1.0) && ndc[2] >= 0.0,
                "on screen: {ndc:?}"
            );
            // The pixel (SV_Position: x right, y down) and its depth, as the shader gets them.
            let pos = [(ndc[0] + 1.0) * 0.5 * w, (1.0 - ndc[1]) * 0.5 * h, ndc[2]];
            let uv = [pos[0] / w, pos[1] / h];
            let cc = [uv[0] * 2.0 - 1.0, 1.0 - uv[1] * 2.0, pos[2], 1.0];
            let w4: [f64; 4] = std::array::from_fn(|i| (0..4).map(|k| inv[i][k] * cc[k]).sum());
            for k in 0..3 {
                assert!((w4[k] / w4[3] - p[k]).abs() < 1e-6, "{p:?}: {w4:?}");
            }
        }
    }

    #[test]
    fn the_weapon_in_hand_is_its_id_plus_one() {
        assert_eq!(weapon_value(0), 1.0);
        assert_eq!(weapon_value(16), 17.0);
        assert_eq!(weapon_value(u32::MAX), 0.0);
    }

    #[test]
    fn a_target_size_packs_exactly_into_one_float() {
        for (w, h) in [(480, 352), (512, 352), (1280, 720), (4095, 4095)] {
            let v = pack_target(w, h);
            // The shaders' unpacking: floor(v / 4096) and fmod(v, 4096).
            assert_eq!(((v / 4096.0).floor(), v % 4096.0), (w as f32, h as f32));
        }
        assert_eq!(pack_target(0, 720), 0.0);
        assert_eq!(pack_target(4096, 720), 0.0);
    }

    #[test]
    fn the_hit_and_cutscene_easing_leaves_the_particle_target_alone() {
        let s = ease(
            [0.0, 0.0, 0.0, pack_target(512, 352)],
            1.0,
            0.016,
            true,
            true,
        );
        assert_eq!(s[3], pack_target(512, 352));
    }

    #[test]
    fn the_sun_comes_from_c13_of_the_sun_pass_and_the_turn_from_the_fog_pass() {
        let mut p = Params::default();
        let mut fc = [[0.0f32; 4]; 16];
        fc[13] = [0.0, 2.0, 0.0, 2.0];
        update(&mut p, SUN_PASS, &fc, &[]);
        assert_eq!(p.p[SUN], [0.0, 1.0, 0.0, 1.0]);
        fc[13][3] = 0.0; // not the sun's w: ignored
        fc[13][0] = 5.0;
        update(&mut p, SUN_PASS, &fc, &[]);
        assert_eq!(p.p[SUN], [0.0, 1.0, 0.0, 1.0]);
        fc[2] = [0.0, 0.0, 3.0, 0.0];
        update(&mut p, FOG_PASS, &fc, &[]);
        // The first frame's fog draw has no last frame.
        assert_eq!(p.p[PREV_UP], [0.0; 4]);
        // The next frame's fog draw gets the first frame's up and sun, not its own.
        fc[2] = [0.0, 3.0, 0.0, 0.0];
        update(&mut p, FOG_PASS, &fc, &[]);
        assert_eq!(p.p[PREV_UP], [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(p.p[PREV_SUN], [0.0, 1.0, 0.0, 1.0]);
        update(&mut p, FOG_PASS, &fc, &[]);
        assert_eq!(p.p[PREV_UP], [0.0, 1.0, 0.0, 1.0]);
    }

    #[test]
    fn the_view_to_world_rows_take_the_camera_back_to_its_place() {
        // The sun pass's vertex constants in the Great Clock capture (grcap2).
        let mut vc = [[0.0f32; 4]; 32];
        vc[7] = [-258.1069, 75.75676, -31.401907, 1.0];
        vc[25] = [-0.999965, -0.000_004_2, 0.008_361_816, -257.835];
        vc[26] = [-0.000_004_5, 1.0, -0.000_033_3, -75.758_965];
        vc[27] = [-0.008_360_979, -0.000_033_3, -0.999_965_1, -33.556_316];
        let mut p = Params::default();
        update(&mut p, SUN_PASS, &[], &vc);
        // A world point taken to view space by c25..c27 comes back through the rows.
        let x = [10.0f32, -3.0, 40.0];
        let view: Vec<f32> = (0..3)
            .map(|j| (0..3).map(|k| vc[25 + j][k] * x[k]).sum::<f32>() + vc[25 + j][3])
            .collect();
        for (i, xi) in x.iter().enumerate() {
            let w = p.p[VIEW_TO_WORLD + i];
            assert_eq!(w[3], vc[7][i]);
            let back: f32 = (0..3).map(|j| w[j] * view[j]).sum::<f32>() + w[3];
            assert!((back - xi).abs() < 0.05, "axis {i}: {back} for {xi}");
        }
        let mut fc = [[0.0f32; 4]; 4];
        fc[2] = [0.0, 1.0, 0.0, 0.0];
        update(&mut p, FOG_PASS, &fc, &[]);
        update(&mut p, FOG_PASS, &fc, &[]);
        assert_eq!(p.p[PREV_CAM], vc[7]);
        vc[25][0] = 3.0; // not a rotation: kept as it was
        update(&mut p, SUN_PASS, &[], &vc);
        assert_eq!(p.p[VIEW_TO_WORLD][0], -0.999965);
    }

    #[test]
    fn the_fog_pass_rolls_the_reprojection_once_a_frame_and_a_cut_drops_it() {
        // A camera looking down +z (w = z) with focal lengths 2 and 3, turned about y between
        // the frames, depth z/w = 1 - 0.1/w.
        let clip = |yaw: f32| -> [[f32; 4]; 4] {
            let (s, c) = yaw.sin_cos();
            // view = R(yaw) * world; clip x = 2 * view.x, y = 3 * view.y, w = view.z.
            [
                [2.0 * c, 0.0, -2.0 * s, 0.0],
                [0.0, 3.0, 0.0, 0.0],
                [s, 0.0, c, -0.1],
                [s, 0.0, c, 0.0],
            ]
        };
        let (last, now) = (clip(0.0), clip(0.1));
        let rows = |m: &[[f32; 4]; 4]| camera::clip_rows(m, 0).unwrap();
        let h = camera::reprojection(&rows(&last), &rows(&now)).unwrap();

        // Through the passes: the sun pass carries the clip rows (c8..c11), the fog pass rolls
        // them; the first frame and a cut have no reprojection.
        let mut vc = [[0.0f32; 4]; 32];
        let put = |vc: &mut [[f32; 4]; 32], m: [[f32; 4]; 4], cam: [f32; 3]| {
            vc[CLIP..CLIP + 4].copy_from_slice(&m);
            vc[7] = [cam[0], cam[1], cam[2], 1.0];
            vc[25] = [1.0, 0.0, 0.0, -cam[0]];
            vc[26] = [0.0, 1.0, 0.0, -cam[1]];
            vc[27] = [0.0, 0.0, 1.0, -cam[2]];
        };
        let mut fc = [[0.0f32; 4]; 4];
        fc[2] = [0.0, 1.0, 0.0, 0.0];
        let mut p = Params::default();
        // The picture's shape shares the slot and outlives every roll.
        p.p[FRAME][1] = 2.0;
        put(&mut vc, last, [0.0; 3]);
        update(&mut p, SUN_PASS, &[], &vc);
        update(&mut p, FOG_PASS, &fc, &vc);
        assert_eq!(p.p[REPROJ_OK][0], 0.0);
        put(&mut vc, now, [0.5, 0.0, 0.0]);
        update(&mut p, SUN_PASS, &[], &vc);
        update(&mut p, FOG_PASS, &fc, &vc);
        assert_eq!(p.p[REPROJ_OK][0], 1.0);
        assert!(
            (p.p[REPROJ][0] - h[0][0]).abs() < 1e-5 && (p.p[REPROJ + 2][3] - h[2][3]).abs() < 1e-5
        );
        put(&mut vc, now, [9.0, 0.0, 0.0]); // a cut
        update(&mut p, SUN_PASS, &[], &vc);
        update(&mut p, FOG_PASS, &fc, &vc);
        assert_eq!(p.p[REPROJ_OK][0], CUT);
        assert_eq!(p.p[REPROJ][0], 1.0);
        assert_eq!(p.p[FRAME][1], 2.0);
        // The next frame at the new place holds again, until the fog pass stops drawing.
        update(&mut p, SUN_PASS, &[], &vc);
        update(&mut p, FOG_PASS, &fc, &vc);
        assert_eq!(p.p[REPROJ_OK][0], 1.0);
        for _ in 1..STALE_FRAMES {
            age(&mut p);
        }
        assert_eq!(p.p[REPROJ_OK][0], 1.0);
        age(&mut p);
        assert_eq!((p.p[REPROJ_OK][0], p.last_clip.is_none()), (0.0, true));
    }

    #[test]
    fn a_hit_fades_and_a_cutscene_eases_in() {
        let s = ease([0.0; 4], 1.0, 0.1, true, true);
        assert_eq!(s[0], 1.0);
        assert!(s[1] > 0.2 && s[1] < 0.3);
        let s = ease(s, 1.1, 0.3, true, false);
        assert!((s[0] - 0.5).abs() < 1e-5);
        assert!(s[1] > 0.8);
        let s = ease(s, 1.2, 1.0, false, false);
        assert_eq!((s[0], s[1], s[2]), (0.0, 0.0, 1.2));
    }
}
