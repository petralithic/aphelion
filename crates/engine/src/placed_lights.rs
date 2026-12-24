//! Lights placed where a level's baked lighting came from (the `placed_lights` switch,
//! Remastered only). The game bakes much of its light into vertex colours and lightmaps: lamps,
//! glowing plants, the sky's fill and light bounced off the ground. Under the remaster's
//! lighting that baked light is flat (it does not turn with the surface, cast a shadow or shine),
//! so each level's light file stands real lights in its place: points for lamps and glowing
//! things, spots for the game's own aimed lights, and area lights for broad pools of bounced
//! light, each with the share of its light the bake already holds. The lit material programs
//! (`with_lit` in shaders.rs, `LIT_PLACED`) add each light by the surface's direction to it and
//! take back the baked share, so where a placed light reaches, the surface's light averages the
//! bake's (the palette stays) while its shading turns to face the light. Where no light reaches,
//! the bake is untouched. The game's own lights are untouched.
//!
//! The files are made from the game's own data on the player's machine (`light-infer level`,
//! crates/light-infer), so they live in a pack folder, never in the repo: `APH_LIGHT_PACK`, else
//! the texture pack's `lights` folder (`APH_TEXTURE_PACK/lights`). Level N's file is
//! `level-NN.lights` ([`parse`] has the format), read once when the level starts. Each frame the
//! [`MAX`] lights nearest the camera (by distance less radius) go to `rsx_fx_params`
//! ([`crate::fx_params::PLACED`]).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// Lights a frame (three float4s each in `rsx_fx_params`).
pub const MAX: usize = 8;

/// How a placed light spreads its light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// Every way from its position (a lamp, a glowing plant).
    Point,
    /// Down `dir` (unit), fading out at the cone whose cosine is `cos_outer`.
    Spot { dir: [f32; 3], cos_outer: f32 },
    /// A glowing ball of radius `size`: its light wraps round the surface's edge (broad bounced
    /// light, a big glowing surface).
    Area { size: f32 },
}

/// One placed light, in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub pos: [f32; 3],
    /// Where its light ends (world units).
    pub radius: f32,
    /// Linear colour times strength at the light.
    pub colour: [f32; 3],
    /// The share of its unshadowed light the level's bake holds, taken back where it reaches:
    /// the average of its light over the surfaces it reaches (`light-infer` works it out from
    /// the baked samples), 0 for a light the bake never had.
    pub baked: f32,
    pub shape: Shape,
}

impl Placed {
    /// The shape's float4 for the shaders: a point all zero, a spot its direction and the cone's
    /// cosine (w above 0), an area light minus its size in w.
    #[must_use]
    pub fn shape4(&self) -> [f32; 4] {
        match self.shape {
            Shape::Point => [0.0; 4],
            Shape::Spot { dir, cos_outer } => {
                [dir[0], dir[1], dir[2], cos_outer.clamp(1e-3, 0.999)]
            }
            Shape::Area { size } => [0.0, 0.0, 0.0, -size.max(1e-3)],
        }
    }
}

/// A light file's text as lights. One light a line, numbers separated by spaces; `#` starts a
/// comment and blank lines are skipped:
///
/// ```text
/// point X Y Z RADIUS R G B BAKED
/// spot  X Y Z RADIUS R G B BAKED DX DY DZ COS_OUTER
/// area  X Y Z RADIUS R G B BAKED SIZE
/// ```
///
/// # Errors
/// A line of another kind, the wrong count of numbers, a number that doesn't parse or isn't
/// finite, a radius at or below 0 or a baked share outside 0 to 1 (with its line number).
pub fn parse(text: &str) -> Result<Vec<Placed>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let bad = |why: &str| format!("line {}: {why}: {line}", n + 1);
        let mut words = line.split_whitespace();
        let kind = words.next().unwrap_or("");
        let v: Vec<f32> = words
            .map(str::parse::<f32>)
            .collect::<Result<_, _>>()
            .map_err(|e| bad(&e.to_string()))?;
        if !v.iter().all(|x| x.is_finite()) {
            return Err(bad("not finite"));
        }
        let (want, shape) = match kind {
            "point" => (8, Shape::Point),
            "spot" if v.len() == 12 => {
                let d = [v[8], v[9], v[10]];
                let l = d.iter().map(|x| x * x).sum::<f32>().sqrt();
                if l < 1e-6 {
                    return Err(bad("a spot needs a direction"));
                }
                (
                    12,
                    Shape::Spot {
                        dir: d.map(|x| x / l),
                        cos_outer: v[11],
                    },
                )
            }
            "spot" => (12, Shape::Point),
            "area" if v.len() == 9 => (9, Shape::Area { size: v[8] }),
            "area" => (9, Shape::Point),
            _ => return Err(bad("a light is point, spot or area")),
        };
        if v.len() != want {
            return Err(bad(&format!("{kind} takes {want} numbers")));
        }
        if v[3] <= 0.0 || !(0.0..=1.0).contains(&v[7]) {
            return Err(bad("radius above 0 and baked 0 to 1"));
        }
        out.push(Placed {
            pos: [v[0], v[1], v[2]],
            radius: v[3],
            colour: [v[4], v[5], v[6]],
            baked: v[7],
            shape,
        });
    }
    Ok(out)
}

/// The folders light files are looked for in, in order: `APH_LIGHT_PACK`, then the texture
/// pack's `lights`.
fn pack_dirs() -> Vec<PathBuf> {
    let env = |k| {
        std::env::var_os(k)
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
    };
    [
        env("APH_LIGHT_PACK"),
        env("APH_TEXTURE_PACK").map(|d| d.join("lights")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Level `level`'s file name in the pack folder.
#[must_use]
pub fn file_name(level: u32) -> String {
    format!("level-{level:02}.lights")
}

/// Level `level`'s lights from the first pack folder that has its file: none without one, or
/// (logged) a file that doesn't parse.
fn load(level: u32) -> Arc<[Placed]> {
    let Some((path, text)) = pack_dirs().into_iter().find_map(|d| {
        let p = d.join(file_name(level));
        std::fs::read_to_string(&p).ok().map(|t| (p, t))
    }) else {
        return Arc::from([]);
    };
    match parse(&text) {
        Ok(l) => {
            eprintln!("[placed-lights] {} lights from {}", l.len(), path.display());
            l.into()
        }
        Err(e) => {
            eprintln!("[placed-lights] {}: {e}", path.display());
            Arc::from([])
        }
    }
}

/// The current level, from the game's frame loop ([`aph_placed_lights_level`]); `u32::MAX`
/// before the first frame.
static LEVEL: AtomicU32 = AtomicU32::new(u32::MAX);
/// Whether the current level's table has lights. Advisory (the shader rewrite reads it to skip
/// the placed-light code on levels without a file), so relaxed.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The level the table was read for, and its lights.
static TABLE: Mutex<Option<(u32, Arc<[Placed]>)>> = Mutex::new(None);

/// `void aph_placed_lights_level(uint32_t level)`: the level being played, once a frame. A new
/// level reads its light file here (once).
#[unsafe(no_mangle)]
pub extern "C" fn aph_placed_lights_level(level: u32) {
    if LEVEL.swap(level, Ordering::Relaxed) != level {
        let _ = table(level);
    }
}

/// Level `level`'s lights (empty for a level without a file). Read from the pack the first time
/// a level is asked for after another.
#[must_use]
pub fn table(level: u32) -> Arc<[Placed]> {
    let mut t = TABLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match &*t {
        Some((l, lights)) if *l == level => lights.clone(),
        _ => {
            let lights = load(level);
            ACTIVE.store(!lights.is_empty(), Ordering::Relaxed);
            *t = Some((level, lights.clone()));
            lights
        }
    }
}

/// Whether the level being played has placed lights.
#[must_use]
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Which light (its index in the level's table) each slot held last frame, and the level.
static SLOTS: Mutex<(u32, [Option<usize>; MAX])> = Mutex::new((u32::MAX, [None; MAX]));

/// The float4s [`fill`] writes: the lights (two each), their count, then their shapes.
pub const SPAN: usize = 3 * MAX + 1;

/// The lights for this frame into `dst` ([`SPAN`] float4s: the lights' position and radius,
/// colour and baked share, two each; the count in the next one's x; then each slot's
/// [`Placed::shape4`]): the [`MAX`] that reach nearest the camera at `cam`. A light keeps its
/// slot while it stays among them, since its slot is also its traced-shadow slot (the fog pass
/// files its rays one frame and the lit programs read them the next, by slot).
pub fn fill(dst: &mut [[f32; 4]], cam: [f32; 4]) {
    let level = LEVEL.load(Ordering::Relaxed);
    let lights = if active() {
        table(level)
    } else {
        Arc::from([])
    };
    let mut s = SLOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if s.0 != level {
        *s = (level, [None; MAX]);
    }
    fill_from(&lights, dst, cam, &mut s.1);
}

fn fill_from(
    lights: &[Placed],
    dst: &mut [[f32; 4]],
    cam: [f32; 4],
    slots: &mut [Option<usize>; MAX],
) {
    if dst.len() < SPAN {
        return;
    }
    let gap = |l: &Placed| {
        let d: f32 = (0..3).map(|i| (l.pos[i] - cam[i]).powi(2)).sum();
        d.sqrt() - l.radius
    };
    let mut near: Vec<usize> = (0..lights.len()).collect();
    near.sort_by(|&a, &b| gap(&lights[a]).total_cmp(&gap(&lights[b])));
    near.truncate(MAX);
    // Keep the slots of lights still chosen, then fill the free ones in order of nearness.
    for s in slots.iter_mut() {
        if s.is_some_and(|i| !near.contains(&i)) {
            *s = None;
        }
    }
    for &i in &near {
        if !slots.contains(&Some(i))
            && let Some(free) = slots.iter_mut().find(|s| s.is_none())
        {
            *free = Some(i);
        }
    }
    // The count reaches the last slot in use; a free slot below it is a light of no colour.
    let n = slots.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
    for (k, s) in slots.iter().enumerate() {
        let (a, b, c) = s.map_or(([0.0, 0.0, 0.0, 1.0], [0.0; 4], [0.0; 4]), |i| {
            let l = &lights[i];
            (
                [l.pos[0], l.pos[1], l.pos[2], l.radius],
                [l.colour[0], l.colour[1], l.colour[2], l.baked],
                l.shape4(),
            )
        });
        if k < n {
            dst[2 * k] = a;
            dst[2 * k + 1] = b;
        }
        dst[2 * MAX + 1 + k] = c;
    }
    #[allow(clippy::cast_precision_loss)] // at most MAX
    let n = n as f32;
    dst[2 * MAX] = [n, 0.0, 0.0, 0.0];
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, radius: f32) -> Placed {
        Placed {
            pos: [x, 0.0, 0.0],
            radius,
            colour: [1.0, 0.5, 0.25],
            baked: 0.5,
            shape: Shape::Point,
        }
    }

    #[test]
    fn the_lights_that_reach_nearest_the_camera_go_first() {
        let lights: Vec<Placed> = (0..12u8).map(|i| at(f32::from(i) * 10.0, 5.0)).collect();
        let mut dst = [[0.0; 4]; SPAN];
        fill_from(&lights, &mut dst, [52.0, 0.0, 0.0, 1.0], &mut [None; MAX]);
        assert_eq!(dst[2 * MAX][0], 8.0);
        assert_eq!(dst[0], [50.0, 0.0, 0.0, 5.0]);
        assert_eq!(dst[1], [1.0, 0.5, 0.25, 0.5]);
        // A big light further off reaches nearer than a small close one.
        let mut dst = [[0.0; 4]; SPAN];
        fill_from(
            &[at(10.0, 1.0), at(40.0, 39.0)],
            &mut dst,
            [0.0; 4],
            &mut [None; MAX],
        );
        assert_eq!(dst[0][0], 40.0);
        assert_eq!(dst[2 * MAX][0], 2.0);
    }

    #[test]
    fn a_light_keeps_its_slot_while_it_stays_chosen() {
        let lights: Vec<Placed> = (0..12u8).map(|i| at(f32::from(i) * 10.0, 5.0)).collect();
        let mut slots = [None; MAX];
        let mut dst = [[0.0; 4]; SPAN];
        fill_from(&lights, &mut dst, [0.0; 4], &mut slots);
        let first = slots;
        assert_eq!(first, [0, 1, 2, 3, 4, 5, 6, 7].map(Some));
        // Moving along: lights 0 and 1 fall out, 8 and 9 come in (nearest first) to the slots
        // they left; the others stay put.
        fill_from(&lights, &mut dst, [55.0, 0.0, 0.0, 1.0], &mut slots);
        assert_eq!(slots, [8, 9, 2, 3, 4, 5, 6, 7].map(Some));
        assert_eq!(dst[0][0], 80.0);
        assert_eq!(dst[4][0], 20.0);
        // Fewer lights: a freed slot below the last in use is a light of no colour.
        let mut slots = [Some(5), Some(1), None, None, None, None, None, None];
        let two = [at(0.0, 5.0), at(10.0, 5.0)];
        fill_from(&two, &mut dst, [0.0; 4], &mut slots);
        assert_eq!(slots[1], Some(1));
        assert_eq!(slots[0], Some(0));
        assert_eq!(dst[2 * MAX][0], 2.0);
        let mut slots = [None, None, Some(1), None, None, None, None, None];
        fill_from(&two, &mut dst, [0.0; 4], &mut slots);
        assert_eq!(slots[..3], [Some(0), None, Some(1)]);
        assert_eq!(dst[2 * MAX][0], 3.0);
        assert_eq!(dst[2], [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(dst[3], [0.0; 4]);
        assert_eq!(dst[4][0], 10.0);
    }

    #[test]
    fn each_slot_carries_its_lights_shape_after_the_count() {
        let spot = Placed {
            shape: Shape::Spot {
                dir: [0.0, -1.0, 0.0],
                cos_outer: 0.8,
            },
            ..at(0.0, 5.0)
        };
        let area = Placed {
            shape: Shape::Area { size: 3.0 },
            ..at(10.0, 5.0)
        };
        let mut dst = [[9.0; 4]; SPAN];
        fill_from(&[spot, area], &mut dst, [0.0; 4], &mut [None; MAX]);
        assert_eq!(dst[2 * MAX + 1], [0.0, -1.0, 0.0, 0.8]);
        assert_eq!(dst[2 * MAX + 2], [0.0, 0.0, 0.0, -3.0]);
        // Empty slots' shapes are cleared, so a stale spot never narrows a later point.
        assert!(dst[2 * MAX + 3..].iter().all(|s| *s == [0.0; 4]));
    }

    #[test]
    fn a_light_file_reads_every_kind_and_refuses_bad_lines() {
        let text = "# Krell Canyon\npoint 1 2 3 10 0.5 0.4 0.3 0.25\n\nspot 0 5 0 20 1 1 1 0 0 -2 0 0.7  # aimed down\narea -4 6 8 40 0.2 0.3 0.4 0.6 12\n";
        let l = parse(text).unwrap();
        assert_eq!(l.len(), 3);
        assert_eq!(l[0].shape, Shape::Point);
        assert_eq!(l[0].baked, 0.25);
        assert_eq!(
            l[1].shape,
            Shape::Spot {
                dir: [0.0, -1.0, 0.0],
                cos_outer: 0.7
            }
        );
        assert_eq!(l[2].shape, Shape::Area { size: 12.0 });
        assert_eq!(l[2].radius, 40.0);
        for bad in [
            "lamp 1 2 3 4 5 6 7 0.5",
            "point 1 2 3 4 5 6 7",
            "point 1 2 3 0 5 6 7 0.5",
            "point 1 2 3 4 5 6 7 1.5",
            "point 1 2 3 4 5 6 x 0.5",
            "point 1 2 3 4 5 6 inf 0.5",
            "spot 0 5 0 20 1 1 1 0 0 0 0 0.7",
            "area 1 2 3 4 5 6 7 0.5",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(file_name(2), "level-02.lights");
        assert_eq!(file_name(11), "level-11.lights");
    }

    #[test]
    fn no_pack_means_no_lights() {
        // Level 9999 has no file in any pack.
        assert!(table(9999).is_empty());
    }
}
