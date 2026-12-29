//! `light-look USRDIR FOLDER CLIP OUT.png [WxH] [SAMPLES] [light]`: a level seen by its traced
//! light alone, the look a bake aims for. `CLIP` is the game's world to clip matrix by rows (16
//! numbers). `light` leaves out the surfaces' own colours. Leaf cards that turn to the camera,
//! grass, water and see-through surfaces aren't in it.

use aphelion_light_bake::{Random, SCENERY, World};
use aphelion_scene::level::{Files, read};
use aphelion_scene::scene::Camera;
use glam::{Mat4, Vec3, Vec4};
use rayon::prelude::*;

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [usrdir, folder, clip, out, rest @ ..] = a.as_slice() else {
        return Err("usage: light-look USRDIR FOLDER CLIP OUT.png [WxH] [SAMPLES] [light]".into());
    };
    let number = |x: &str| x.parse::<u32>().map_err(|e| format!("{x}: {e}"));
    let (w, h) = match rest.first().and_then(|s| s.split_once('x')) {
        Some((w, h)) => (number(w)?, number(h)?),
        None => (960, 540),
    };
    let samples = rest.get(1).map_or(Ok(64), |s| number(s))?.max(1);
    let bare = rest.get(2).is_some_and(|s| s == "light");
    let text = std::fs::read_to_string(clip).map_err(|e| format!("{clip}: {e}"))?;
    let m: Vec<f32> = text
        .split_whitespace()
        .filter_map(|x| x.parse().ok())
        .collect();
    let rows: [[f32; 4]; 4] = m
        .as_chunks::<4>()
        .0
        .try_into()
        .map_err(|_| format!("{clip}: not 16 numbers"))?;
    let camera = Camera::from_clip(rows);
    let eye = Vec3::from(camera.position);
    // Through a pixel: the point there one unit of w away.
    let across = Mat4::from_cols_array_2d(&[rows[0], rows[1], rows[3], [0.0, 0.0, 0.0, 1.0]])
        .transpose()
        .inverse();
    let t = std::time::Instant::now();
    let (scene, _) = read(&Files::open(usrdir.as_ref(), folder)?)?;
    let world = World::new(&scene, &SCENERY);
    println!(
        "{} triangles ready in {:.1} s; eye {eye:.1}",
        world.triangles(),
        t.elapsed().as_secs_f32()
    );
    let t = std::time::Instant::now();
    let light: Vec<Vec3> = (0..w * h)
        .into_par_iter()
        .map(|i| {
            let mut r = Random::new(u64::from(i));
            // Four places in the pixel, for smooth edges.
            let mut sum = Vec3::ZERO;
            for k in 0..4 {
                let x = ((i % w) as f32 + 0.25 + 0.5 * (k % 2) as f32) / w as f32 * 2.0 - 1.0;
                let y = 1.0 - ((i / w) as f32 + 0.25 + 0.5 * (k / 2) as f32) / h as f32 * 2.0;
                let p = across * Vec4::new(x, y, 1.0, 1.0);
                let way = (p.truncate() - eye).normalize();
                let n = samples.div_ceil(4);
                sum += if bare {
                    world.trace(eye, way, 1e5, false).map_or(Vec3::ZERO, |h| {
                        (0..n).map(|_| world.gather(h, 4, &mut r)).sum::<Vec3>() / n as f32 * 0.4
                    })
                } else {
                    world.look(eye, way, n, 4, &mut r)
                };
            }
            sum / 4.0
        })
        .collect();
    println!("traced in {:.1} s", t.elapsed().as_secs_f32());
    let bytes: Vec<u8> = light
        .iter()
        .flat_map(|c| {
            // A filmic curve (Narkowicz), then the screen's own.
            let x = *c * 0.8;
            let y = (x * (x * 2.51 + 0.03)) / (x * (x * 2.43 + 0.59) + 0.14);
            y.clamp(Vec3::ZERO, Vec3::ONE)
                .powf(1.0 / 2.2)
                .to_array()
                .map(|v| (v * 255.0 + 0.5) as u8)
        })
        .collect();
    let file = std::fs::File::create(out).map_err(|e| format!("{out}: {e}"))?;
    let mut file = std::io::BufWriter::new(file);
    let mut e = png::Encoder::new(&mut file, w, h);
    e.set_color(png::ColorType::Rgb);
    e.write_header()
        .and_then(|mut p| p.write_image_data(&bytes).and_then(|()| p.finish()))
        .map_err(|e| format!("{out}: {e}"))?;
    std::io::Write::flush(&mut file).map_err(|e| format!("{out}: {e}"))
}
