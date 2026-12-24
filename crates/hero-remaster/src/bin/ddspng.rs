//! ddspng OUT.png IN.dds.zst [WIDEST]: one BC7 pack texture as a PNG.
fn main() {
    let av: Vec<String> = std::env::args().collect();
    let most = av.get(3).map_or(1 << 20, |v| v.parse().expect("width"));
    let t = hero_remaster::load_dds(&av[2], most, false).expect("a BC7 pack texture");
    let im = image::RgbaImage::from_fn(t.w as u32, t.h as u32, |x, y| {
        image::Rgba(
            t.at(i64::from(x), i64::from(y))
                .map(|c| (c * 255.0).round() as u8),
        )
    });
    im.save(&av[1]).expect("png");
}
