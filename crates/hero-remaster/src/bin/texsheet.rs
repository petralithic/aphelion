//! texsheet OUT_DIR RAW...: decodes dumped NAME-WxH-{86,88}.raw textures to PNG.
//! texsheet --uv OUT.png GLB...: the UV layout of each mesh, one 256 px tile each.
use image::{Rgb, RgbImage};
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a[0] == "--uv" {
        let mut im = RgbImage::new(256 * (a.len() as u32 - 2), 256);
        for (n, g) in a[2..].iter().enumerate() {
            let m = hero_remaster::load_glb(g);
            for t in &m.tri {
                for k in 0..3 {
                    let (p, q) = (m.uv[t[k] as usize], m.uv[t[(k + 1) % 3] as usize]);
                    for s in 0..=40 {
                        let v = p.lerp(q, s as f32 / 40.0);
                        let v = v - v.floor();
                        im.put_pixel(
                            n as u32 * 256 + (v.x * 255.0) as u32,
                            (v.y * 255.0) as u32,
                            Rgb([255, 255, 255]),
                        );
                    }
                }
            }
            let c = |f: fn(f32, f32) -> f32, i: f32| {
                m.uv.iter().fold((i, i), |b, u| (f(b.0, u.x), f(b.1, u.y)))
            };
            println!("{g}: uv {:?} {:?}", c(f32::min, 9.0), c(f32::max, -9.0));
        }
        im.save(&a[1]).unwrap();
        return;
    }
    for f in &a[1..] {
        let stem = std::path::Path::new(f)
            .file_stem()
            .unwrap()
            .to_str()
            .unwrap();
        let p: Vec<&str> = stem.split('-').collect();
        let (w, h) = p[1].split_once('x').unwrap();
        hero_remaster::decode(
            &std::fs::read(f).unwrap(),
            w.parse().unwrap(),
            h.parse().unwrap(),
            p[2] == "88",
        )
        .save(format!("{}/{stem}.png", a[0]))
        .unwrap();
    }
}
