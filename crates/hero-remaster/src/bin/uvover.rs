//! uvover OUT.png PICTURE.png MESH.glb...: each mesh's UV outline over a texture, side by side.
use hero_remaster::{load_glb, load_tex};
fn main() {
    let av: Vec<String> = std::env::args().collect();
    let t = load_tex(&av[2]);
    const N: u32 = 420;
    let mut im = image::RgbImage::new(N * (av.len() as u32 - 3), N);
    for (k, f) in av[3..].iter().enumerate() {
        let x0 = k as u32 * N;
        for y in 0..N {
            for x in 0..N {
                let c = t.sample(glam::vec2(x as f32 + 0.5, y as f32 + 0.5) / N as f32);
                let c: [u8; 3] = std::array::from_fn(|i| (c[i].powf(0.4545) * 255.0) as u8);
                im.put_pixel(x0 + x, y, image::Rgb(c));
            }
        }
        let m = load_glb(f);
        for q in &m.tri {
            for e in 0..3 {
                let (a, b) = (m.uv[q[e] as usize], m.uv[q[(e + 1) % 3] as usize]);
                let base = a.floor();
                for s in 0..=200 {
                    let p =
                        (a.lerp(b, s as f32 / 200.0) - base).rem_euclid(glam::Vec2::ONE) * N as f32;
                    im.put_pixel(
                        x0 + (p.x as u32).min(N - 1),
                        (p.y as u32).min(N - 1),
                        image::Rgb([0, 255, 120]),
                    );
                }
            }
        }
    }
    im.save(&av[1]).expect("png");
}
