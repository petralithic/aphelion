//! `light-bake USRDIR FOLDER CAPTURE OUT [SAMPLES] [COUNT] [CLIP]`: bakes a level's lightmaps and
//! puts them in place of the game's own in a copy of a GPU frame capture, so the game's real
//! frame can be replayed with them. `COUNT` bakes only that many objects, the nearest to the
//! camera of `CLIP` (16 numbers, world to clip by rows); 0 is all of them. With 0 `SAMPLES` the
//! maps are flat red, which shows what in a frame they light.
//!
//! `--looks LIST`, last, bakes only the maps `LIST` names (a pack's names, one to a line), lit in
//! ways of our own instead of the artists', each into a pack `OUT/NAME`. `all` is every map.
//! With 0 `SAMPLES` it only says how bright the level would be.
//!
//! `--fit`, last, bakes nothing: it says what sun, sky, ground and air explain the level's own maps.
//!
//! `--touch`, last, keeps the artists' light, for a level lit by lamps or with no clear sun: what
//! stands near a surface darkens and tints it, and what glows lights it. The pack is `OUT/touch`.
//!
//! `OUT/pack` is the maps as a texture pack, which the game loads as it is.

use aphelion_light_bake::bake::{Job, Sample, ease, settled, skylike};
use aphelion_light_bake::corners::{Corners, settle};
use aphelion_light_bake::guide::{Guide, Point};
use aphelion_light_bake::{SCENERY, World, luma, pack, plain};
use aphelion_scene::level::{Files, read};
use aphelion_scene::scene::{Camera, Scene, Texture};
use glam::Vec3;
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

/// How much brighter than its colour a surface at full glow is.
const GLOW: f32 = 3.0;

/// The game's maps over the new ones, in pairs of rows, to compare by eye.
fn pairs(scene: &Scene, maps: &[(u32, Texture)], out: &Path) -> Result<(), String> {
    const SIDE: usize = 128;
    const ACROSS: usize = 12;
    const DOWN: usize = 4;
    let mut px = vec![0u8; SIDE * ACROSS * SIDE * DOWN * 2 * 3];
    let big = maps.iter().filter(|(_, t)| t.width >= 64);
    for (n, (id, new)) in big.take(ACROSS * DOWN).enumerate() {
        for (half, t) in [&scene.textures[*id as usize], new].into_iter().enumerate() {
            let Some(c) = plain(t) else { continue };
            let (w, h) = (t.width as usize, t.height as usize);
            let (left, top) = (n % ACROSS * SIDE, (n / ACROSS * 2 + half) * SIDE);
            for y in 0..SIDE {
                for x in 0..SIDE {
                    let v = c[y * h / SIDE * w + x * w / SIDE] * 255.0;
                    let at = ((top + y) * SIDE * ACROSS + left + x) * 3;
                    px[at..at + 3].copy_from_slice(&v.to_array().map(|v| v as u8));
                }
            }
        }
    }
    let file = std::fs::File::create(out).map_err(|e| e.to_string())?;
    let size = ((SIDE * ACROSS) as u32, (SIDE * DOWN * 2) as u32);
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
    e.set_color(png::ColorType::Rgb);
    e.write_header()
        .and_then(|mut p| p.write_image_data(&px))
        .map_err(|e| e.to_string())
}

/// Sets the sun, the sky, the ground and the air to the colours that explain the game's own maps
/// best: light adds up, so its maps are a weighted sum of the level lit by each alone.
fn fit(world: &mut World, jobs: &[Job]) {
    let own = (world.light, world.air);
    let alone: Vec<Vec<Sample>> = (0..4)
        .map(|k| {
            let of = |n: usize| if n == k { [1.0; 3] } else { [0.0; 3] };
            world.light.sun = of(0);
            world.light.ambient_sky = of(1);
            world.light.ambient_ground = of(2);
            world.air = of(3).into();
            world.compare(jobs, 40_000, 32)
        })
        .collect();
    let n = alone[0].len();
    let mut found = [[0.0f32; 3]; 4];
    // The sun is measured where both have it and the rest where neither does: a shadow a little out
    // of place would otherwise pass for a weaker sun.
    let warm = |t: usize| alone[0][t].old.x - alone[0][t].old.z * 0.7;
    let sunny = |t: usize| warm(t) > 1.0 && alone[0][t].new.x > 0.5;
    let shady = |t: usize| warm(t) < 0.4 && alone[0][t].new.x < 0.1;
    if !(0..n).any(shady) {
        // With no shade to measure the sky by, the level keeps the light its files name.
        println!("no shade in {n} texels: the light stays as the level has it");
        (world.light, world.air) = own;
        return;
    }
    for c in 0..3 {
        // By relative error, so the shade counts as much as the sun.
        let old = |t: usize| alone[0][t].old[c];
        let row =
            |t: usize| -> [f32; 4] { std::array::from_fn(|k| alone[k][t].new[c] / (old(t) + 0.5)) };
        let mut s = [1.0f32; 4];
        // One colour at a time, none below 0, until they settle. Texels far off (lamps, rooms)
        // count for less each round.
        for _ in 0..60 {
            let trust: Vec<f32> = (0..n)
                .map(|t| {
                    if !shady(t) {
                        return 0.0;
                    }
                    let x = row(t);
                    let new: f32 = (0..4).map(|k| x[k] * s[k]).sum();
                    1.0 / ((new - old(t) / (old(t) + 0.5)).abs() + 0.1)
                })
                .collect();
            for k in 1..4 {
                let (mut up, mut down) = (0.0, 1e-3);
                for (t, trust) in trust.iter().enumerate() {
                    let x = row(t);
                    let rest: f32 = (0..4).filter(|&o| o != k).map(|o| x[o] * s[o]).sum();
                    up += trust * x[k] * (old(t) / (old(t) + 0.5) - rest);
                    down += trust * x[k] * x[k];
                }
                s[k] = (up / down).max(0.0);
            }
        }
        // Weighed by relative error, dark texels pull the fit down: the middle of the shade is put
        // back where the maps have it.
        let middle = |of: &dyn Fn(usize) -> f32| {
            let mut v: Vec<f32> = (0..n).filter(|&t| shady(t)).map(of).collect();
            v.sort_by(f32::total_cmp);
            v.get(v.len() / 2).copied().unwrap_or(1.0).max(1e-3)
        };
        let more = middle(&old) / middle(&|t| (1..4).map(|k| alone[k][t].new[c] * s[k]).sum());
        s[1..].iter_mut().for_each(|s| *s *= more);
        let mut suns: Vec<f32> = (0..n)
            .filter(|&t| sunny(t))
            .map(|t| {
                let rest: f32 = (1..4).map(|k| alone[k][t].new[c] * s[k]).sum();
                (old(t) - rest) / alone[0][t].new[c]
            })
            .collect();
        suns.sort_by(f32::total_cmp);
        s[0] = suns.get(suns.len() / 2).map_or(1.0, |s| s.max(0.0));
        let wrong: f32 = (0..n)
            .map(|t| {
                let x = row(t);
                let new: f32 = (0..4).map(|k| x[k] * s[k]).sum();
                (new - old(t) / (old(t) + 0.5)).abs()
            })
            .sum();
        println!(
            "channel {c}: sun, sky, ground, air {s:.2?}; mean error {:.2}; {} sunny, {} shady of {n}",
            wrong / n as f32,
            suns.len(),
            (0..n).filter(|&t| shady(t)).count()
        );
        for k in 0..4 {
            found[k][c] = s[k];
        }
    }
    let air;
    [
        world.light.sun,
        world.light.ambient_sky,
        world.light.ambient_ground,
        air,
    ] = found;
    world.air = air.into();
}

/// Puts the new light over the old wherever the capture's memory `mem` holds it.
fn swap(scene: &Scene, new: &[(u32, Texture)], corners: &[Corners], mem: &mut [u8]) {
    let mut swaps: Vec<(&[u8], &[u8])> = Vec::new();
    for (id, new) in new {
        let old = &scene.textures[*id as usize].data;
        if old.len() == new.data.len() {
            swaps.push((old, &new.data));
        }
    }
    let maps = swaps.len();
    // Short or even runs of bytes could be anything's.
    let telling = |c: &&Corners| {
        let mut seen = [false; 256];
        c.old.iter().for_each(|&b| seen[usize::from(b)] = true);
        c.old.len() >= 16 && seen.iter().filter(|&&s| s).count() >= 4
    };
    swaps.extend(
        corners
            .iter()
            .filter(telling)
            .map(|c| (&c.old[..], &c.new[..])),
    );
    // Each by its first 16 bytes; the rest is compared where those are found.
    let mut by_start: HashMap<u128, Vec<usize>> = HashMap::new();
    for (k, (old, _)) in swaps.iter().enumerate() {
        if let Some(start) = old.first_chunk::<16>() {
            by_start
                .entry(u128::from_le_bytes(*start))
                .or_default()
                .push(k);
        }
    }
    let mut found = vec![false; swaps.len()];
    let mut at = 0;
    while let Some(start) = mem.get(at..).and_then(|m| m.first_chunk::<16>()) {
        let mut step = 1;
        for &k in by_start
            .get(&u128::from_le_bytes(*start))
            .map_or(&[][..], Vec::as_slice)
        {
            let (old, new) = swaps[k];
            // Flat maps look alike: each place goes to the first map still without one.
            if !found[k] && mem[at..].starts_with(old) {
                mem[at..at + old.len()].copy_from_slice(new);
                found[k] = true;
                step = old.len();
                break;
            }
        }
        at += step;
    }
    for (what, found) in [
        ("maps", &found[..maps]),
        ("props and plants", &found[maps..]),
    ] {
        let placed = found.iter().filter(|&&f| f).count();
        println!(
            "{placed} of {} {what} found in the capture and replaced",
            found.len()
        );
    }
}

/// A way to light a level that isn't the artists', in shares of the light the old maps hold: the
/// sun, the sky overhead and the light from the horizon down (both of all that isn't the sun: the
/// fit often gives the air all of it) and the air; and how much of a surface's colour its bounced
/// light takes.
struct Look {
    name: &'static str,
    sun: [f32; 3],
    sky: [f32; 3],
    ground: [f32; 3],
    air: f32,
    bounce: f32,
}

const LOOKS: [Look; 1] = [Look {
    name: "bold",
    sun: [1.3, 1.25, 1.1],
    // Bluer overhead and warmer from below than the level's own mix. In Zolar Forest these are a sky
    // of [2.7, 4.1, 6.1] and a ground of [2.8, 2.6, 2.0].
    sky: [0.59, 0.66, 0.92],
    ground: [0.61, 0.42, 0.3],
    air: 0.5,
    bounce: 1.4,
}];

/// How bright a level is in a look of our own, over its old maps: Zolar Forest's in the bold look.
const KEEP: f32 = 0.7;

/// Raises the light that isn't the sun's until the level keeps [`KEEP`] of its old brightness, and
/// holds pale surfaces in the sun to about the level's old highlights ([`World::shoulder`]).
///
/// The lamps the old maps hold aren't traced, so a level with many comes out too dark.
fn balance(world: &mut World, jobs: &[Job]) {
    // Light adds up: the sun's and the rest, each alone, at the same texels.
    let (sun, glow) = (world.light.sun, world.glow);
    world.light.sun = [0.0; 3];
    let rest = world.compare(jobs, 40_000, 12);
    world.light.sun = sun;
    let light = (
        world.light.ambient_sky,
        world.light.ambient_ground,
        world.air,
    );
    (world.light.ambient_sky, world.light.ambient_ground) = ([0.0; 3], [0.0; 3]);
    (world.air, world.glow) = (Vec3::ZERO, 0.0);
    let direct = world.compare(jobs, 40_000, 12);
    (
        world.light.ambient_sky,
        world.light.ambient_ground,
        world.air,
    ) = light;
    world.glow = glow;
    let mean =
        |of: &dyn Fn(usize) -> f32| (0..rest.len()).map(of).sum::<f32>() / rest.len().max(1) as f32;
    // How bright surfaces look, not how much light they get: at some hundredths of the texels.
    let looks = |of: &dyn Fn(usize) -> Vec3| {
        let mut v: Vec<f32> = (0..rest.len())
            .map(|t| luma(rest[t].colour * of(t)))
            .collect();
        v.sort_by(f32::total_cmp);
        [50, 75, 90, 95, 98].map(|k| v.get(v.len() * k / 100).copied().unwrap_or(0.0))
    };
    let old = looks(&|t| rest[t].old);
    // The knee is where the old maps' brightest twentieth starts.
    let shoulder = (old[3], old[4] * 1.3);
    let new = |t: usize, more: f32, held: bool| {
        let l = direct[t].new + rest[t].new * more;
        let s = &rest[t];
        if held {
            settled(l, s.old, s.share, s.pale, shoulder)
        } else {
            l
        }
    };
    let was = mean(&|t| luma(rest[t].old));
    let more = (0..=50)
        .map(|k| 1.0 + k as f32 * 0.02)
        .find(|&more| mean(&|t| luma(new(t, more, true))) >= KEEP * was)
        .unwrap_or(2.0);
    println!("brightness at 50, 75, 90, 95, 98 of 100: old {old:.2?}");
    println!("  new {:.2?}", looks(&|t| new(t, 1.0, false)));
    println!(
        "  held to {shoulder:.2?} {:.2?}; the rest times {more:.2}; mean light {:.3} was {was:.3}",
        looks(&|t| new(t, more, true)),
        mean(&|t| luma(new(t, more, true)))
    );
    // The surfaces that lose the most light, to check by eye.
    let mut by: HashMap<u32, (f32, f32, usize)> = HashMap::new();
    for (t, s) in rest.iter().enumerate() {
        let m = by.entry(s.material).or_default();
        *m = (m.0 + luma(s.old), m.1 + luma(new(t, more, true)), m.2 + 1);
    }
    let mut by: Vec<_> = by.into_iter().collect();
    by.sort_by(|a, b| (b.1.0 - b.1.1).total_cmp(&(a.1.0 - a.1.1)));
    for (m, (old, new, n)) in by.iter().take(12) {
        let (old, new) = (old / *n as f32, new / *n as f32);
        let name = world.name(*m);
        println!("  {name}: {n} texels, light {new:.2} was {old:.2}");
    }
    for (m, _) in by.iter().take(5) {
        let (away, clear, way) = world.in_the_way(jobs, 200_000, *m);
        println!(
            "  {}: {away} away, {clear} in the sun; in the way:",
            world.name(*m)
        );
        for (m, n, far) in way.iter().take(4) {
            println!("    {n} by {}, {far:.1} off", world.name(*m));
        }
    }
    let light = &mut world.light;
    for c in light
        .ambient_sky
        .iter_mut()
        .chain(&mut light.ambient_ground)
    {
        *c *= more;
    }
    world.air *= more;
    world.glow *= more;
    world.shoulder = Some(shoulder);
    let found = world.compare(jobs, 600_000, 12);
    let points: Vec<_> = found
        .iter()
        .map(|s| Point {
            at: s.at,
            normal: s.normal,
            old: s.old,
            new: s.new * ease(luma(s.new) * s.pale, shoulder),
        })
        .collect();
    let guide = Guide::new(&points);
    // How often a surface with some light ends much dimmer or brighter than it was, to check by.
    let lit: Vec<_> = found.iter().filter(|s| luma(s.old) > 0.5).collect();
    let ends = |s: &Sample| {
        let led = s.new * guide.at(s.at, s.normal);
        luma(settled(led, s.old, s.share, s.pale, shoulder)) / luma(s.old)
    };
    let part = |of: &dyn Fn(f32) -> bool| {
        100 * lit.iter().filter(|s| of(ends(s))).count() / lit.len().max(1)
    };
    println!(
        "  in the end {}% of the lit surface is much dimmer than it was, {}% much brighter",
        part(&|r| r < 0.7),
        part(&|r| r > 1.4)
    );
    world.guide = Some(guide);
}

/// Bakes the maps a file names (a pack's names, one to a line) once in every look, each into a pack
/// of its own.
fn looks(
    world: &mut World,
    scene: &Scene,
    all: Vec<Job>,
    only: &str,
    samples: u32,
    out: &Path,
) -> Result<(), String> {
    // No samples a texel: only say what the light would be.
    let measure = samples == 0;
    let names = if only == "all" {
        String::new()
    } else {
        std::fs::read_to_string(only).map_err(|e| format!("{only}: {e}"))?
    };
    let names: std::collections::HashSet<&str> = names.split_whitespace().collect();
    let jobs: Vec<Job> = all
        .into_iter()
        .filter(|j| {
            only == "all"
                || names.contains(pack::key(&scene.textures[j.colour as usize]).as_str())
                || scene
                    .textures
                    .get(j.way as usize)
                    .is_some_and(|t| names.contains(pack::key(t).as_str()))
        })
        .collect();
    let (sun, air, glow) = (world.light.sun, world.air, world.glow);
    let (sky, ground) = (world.light.ambient_sky, world.light.ambient_ground);
    for look in &LOOKS {
        world.light.sun = std::array::from_fn(|k| sun[k] * look.sun[k]);
        let shade = |k: usize| sky[k] + ground[k] + air[k];
        world.light.ambient_sky = skylike(std::array::from_fn(|k| shade(k) * look.sky[k]));
        world.light.ambient_ground = std::array::from_fn(|k| shade(k) * look.ground[k]);
        println!(
            "{}: sun {:.2?}, sky {:.2?}, ground {:.2?}",
            look.name, world.light.sun, world.light.ambient_sky, world.light.ambient_ground
        );
        (world.air, world.glow) = (air * look.air, glow);
        world.bounce = look.bounce;
        balance(world, &jobs);
        if measure {
            continue;
        }
        let baked = world.bake(&jobs, samples, 4);
        let to = out.join(look.name);
        let (made, _) =
            pack::write(scene, &baked.maps, &to).map_err(|e| format!("{}: {e}", to.display()))?;
        println!(
            "{}: {made} maps, mean light {:.3} was {:.3}",
            look.name, baked.after, baked.before
        );
    }
    Ok(())
}

/// How far what stands near a surface counts, in the game's units (about a metre).
const NEAR: f32 = 8.0;

/// Bakes the artists' own light with what is near each surface traced over it, into a pack.
fn touch(
    world: &mut World,
    scene: &Scene,
    jobs: &[Job],
    samples: u32,
    to: &Path,
) -> Result<(), String> {
    world.light.sun = [0.0; 3];
    world.light.ambient_sky = [1.0; 3];
    world.light.ambient_ground = [1.0; 3];
    world.air = Vec3::ZERO;
    world.glow = GLOW;
    world.bounce = 1.4;
    world.reach = NEAR;
    let mut open: Vec<f32> = world
        .compare(jobs, 40_000, 32)
        .iter()
        .map(|s| luma(s.new))
        .collect();
    open.sort_by(f32::total_cmp);
    let at = |k: usize| open.get(open.len() * k / 100).copied().unwrap_or(1.0);
    println!(
        "open at 5, 25, 50, 75, 95 of 100: {:.2?}; {} materials glow",
        [5, 25, 50, 75, 95].map(at),
        world.glowing()
    );
    // Not the middle: many texels lie hidden inside or behind something, and nobody sees those.
    world.usual = Some(at(75));
    if samples == 0 {
        return Ok(());
    }
    let baked = world.bake(jobs, samples, 2);
    let (made, _) =
        pack::write(scene, &baked.maps, to).map_err(|e| format!("{}: {e}", to.display()))?;
    println!(
        "touch: {made} maps, mean light {:.3} was {:.3}",
        baked.after, baked.before
    );
    Ok(())
}

/// Where the camera of the file `clip` stands: 16 numbers, world to clip by rows.
fn eye(clip: &str) -> Result<Vec3, String> {
    let text = std::fs::read_to_string(clip).map_err(|e| format!("{clip}: {e}"))?;
    let m: Vec<f32> = text
        .split_whitespace()
        .filter_map(|x| x.parse().ok())
        .collect();
    let rows = m.as_chunks::<4>().0.try_into();
    let camera = Camera::from_clip(rows.map_err(|_| format!("{clip}: not 16 numbers"))?);
    Ok(camera.position.into())
}

fn main() -> Result<(), String> {
    let mut a: Vec<String> = std::env::args().skip(1).collect();
    let only = a
        .iter()
        .position(|x| x == "--looks" || x == "--fit" || x == "--touch")
        .map(|k| a.split_off(k));
    let [usrdir, folder, capture, out, rest @ ..] = a.as_slice() else {
        return Err("usage: light-bake USRDIR FOLDER CAPTURE OUT [SAMPLES] [COUNT] [CLIP]".into());
    };
    let number = |k: usize, or: u32| {
        rest.get(k).map_or(Ok(or), |x| {
            x.parse::<u32>().map_err(|e| format!("{x}: {e}"))
        })
    };
    let (samples, count) = (number(0, 64)?, number(1, 0)? as usize);
    let eye = rest.get(2).map_or(Ok(Vec3::ZERO), |clip| eye(clip))?;
    let (scene, _) = read(&Files::open(usrdir.as_ref(), folder)?)?;
    let mut world = World::new(&scene, &SCENERY);
    let (mut all, texels) = world.lightmaps(eye);
    println!("{} lightmaps, {texels} texels", all.len());
    if count > 0 {
        all.truncate(count);
    }
    let t = Instant::now();
    if only.as_ref().is_some_and(|o| o[0] == "--touch") {
        return touch(
            &mut world,
            &scene,
            &all,
            samples,
            &Path::new(out).join("touch"),
        );
    }
    if samples > 0 || only.is_some() {
        let said = Vec3::from(world.light.sun_direction).normalize();
        let (sun, close) = world.find_sun(&all, 40_000);
        println!(
            "sun at {sun:.3} (follows the old maps {close:.2}), {:.1} degrees from the level's {said:.3}",
            sun.dot(said).clamp(-1.0, 1.0).acos().to_degrees()
        );
        world.light.sun_direction = sun.into();
        fit(&mut world, &all);
    }
    // As the renderer draws them (light.wgsl). Not part of the fit: they are too few to find in it.
    world.glow = GLOW;
    println!("{} materials glow", world.glowing());
    if let Some(only) = only {
        if only[0] == "--fit" {
            println!("measured in {:.1} s", t.elapsed().as_secs_f32());
            return Ok(());
        }
        let only = only.get(1).ok_or("--looks LIST")?;
        return looks(&mut world, &scene, all, only, samples, Path::new(out));
    }
    let baked = world.bake(&all, samples, 4);
    println!(
        "baked {} maps, {} texels in {:.1} s; mean light {:.3} was {:.3}",
        all.len(),
        baked.texels,
        t.elapsed().as_secs_f32(),
        baked.after,
        baked.before
    );
    let mut corners = world.corners(samples.div_ceil(4), 4);
    println!("props and plants times {:.2?}", settle(&mut corners));
    for (what, plant) in [("props", false), ("plants", true)] {
        let of = || corners.iter().filter(|c| c.plant == plant);
        let mean = |f: fn(&Corners) -> f32| of().map(f).sum::<f32>() / of().count().max(1) as f32;
        println!(
            "{} {what}: mean brightness {:.3} was {:.3}",
            of().count(),
            mean(|c| c.after),
            mean(|c| c.before)
        );
        let mut more: Vec<f32> = of().map(|c| c.after / c.before.max(1e-3)).collect();
        more.sort_by(f32::total_cmp);
        let at = |k: usize| more.get(more.len() * k / 100).copied().unwrap_or(1.0);
        println!(
            "  new over old, by tenths: {:.2?}",
            [10, 25, 50, 75, 90].map(at)
        );
    }
    // Whole, as a link is followed from its own folder.
    let from = std::fs::canonicalize(capture).map_err(|e| format!("{capture}: {e}"))?;
    let to = Path::new(out);
    std::fs::create_dir_all(to).map_err(|e| format!("{out}: {e}"))?;
    pairs(&scene, &baked.maps, &to.join("pairs.png"))?;
    let (made, mixed) =
        pack::write(&scene, &baked.maps, &to.join("pack")).map_err(|e| format!("{out}: {e}"))?;
    println!(
        "{made} maps in the pack; {mixed} left out, as one of the game's stands in for several"
    );
    let mut mem = std::fs::read(from.join("base.bin")).map_err(|e| format!("{capture}: {e}"))?;
    swap(&scene, &baked.maps, &corners, &mut mem);
    std::fs::write(to.join("base.bin"), mem).map_err(|e| format!("{out}: {e}"))?;
    for f in ["events.bin", "frames.txt", "meta.txt"] {
        let link = to.join(f);
        if !link.exists() {
            link_file(&from.join(f), &link).map_err(|e| format!("{f}: {e}"))?;
        }
    }
    Ok(())
}

/// `link` leads to the file `to`.
#[cfg(unix)]
fn link_file(to: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(to, link)
}

/// `link` leads to the file `to`. Windows lets only developer mode or an administrator make a
/// symbolic link; anyone can make a hard link on the same drive, and between drives it is a copy.
#[cfg(windows)]
fn link_file(to: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(to, link)
        .or_else(|_| std::fs::hard_link(to, link))
        .or_else(|_| std::fs::copy(to, link).map(|_| ()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linked_file_reads_as_the_one_it_leads_to() {
        let d = std::env::temp_dir().join(format!("aph-light-bake-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("out")).unwrap();
        std::fs::write(d.join("events.bin"), b"events").unwrap();
        // As the tool names it: whole, which on Windows starts with \\?\.
        let from = std::fs::canonicalize(&d).unwrap();
        let link = d.join("out/events.bin");
        link_file(&from.join("events.bin"), &link).unwrap();
        assert_eq!(std::fs::read(&link).unwrap(), b"events");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
