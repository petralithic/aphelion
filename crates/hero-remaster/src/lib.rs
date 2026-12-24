//! Shared readers: the game's dumped block-compressed textures and mesh-pack .glb files.
use glam::{Vec2, Vec3};

pub struct Tex {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[f32; 4]>,
}
impl Tex {
    pub fn at(&self, x: i64, y: i64) -> [f32; 4] {
        self.px
            [y.rem_euclid(self.h as i64) as usize * self.w + x.rem_euclid(self.w as i64) as usize]
    }
    pub fn sample(&self, uv: Vec2) -> [f32; 4] {
        let (x, y) = (uv.x * self.w as f32 - 0.5, uv.y * self.h as f32 - 0.5);
        let (i, j) = (x.floor(), y.floor());
        let (f, g) = (x - i, y - j);
        let (i, j) = (i as i64, j as i64);
        let (a, b, c, d) = (
            self.at(i, j),
            self.at(i + 1, j),
            self.at(i, j + 1),
            self.at(i + 1, j + 1),
        );
        std::array::from_fn(|k| {
            (a[k] * (1.0 - f) + b[k] * f) * (1.0 - g) + (c[k] * (1.0 - f) + d[k] * f) * g
        })
    }
}
pub fn linear(x: f32) -> f32 {
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}
/// A walk along open edges: each point with its edge's value, and whether it closes.
pub struct Ring<K, E> {
    pub points: Vec<(K, E)>,
    pub closed: bool,
}

/// Joins directed open edges (from, to, value) into rings. Rings that touch at a point come out
/// apart, and edges that never close come out as an open walk.
pub fn rings<K: Ord + Copy, E>(edges: impl IntoIterator<Item = (K, K, E)>) -> Vec<Ring<K, E>> {
    let mut next = std::collections::BTreeMap::<K, Vec<(K, E)>>::new();
    for (a, b, e) in edges {
        next.entry(a).or_default().push((b, e));
    }
    let starts: Vec<K> = next.keys().copied().collect();
    let mut out = vec![];
    for start in starts {
        while next.get(&start).is_some_and(|v| !v.is_empty()) {
            let (mut at, mut points) = (start, Vec::<(K, E)>::new());
            while let Some((to, e)) = next.get_mut(&at).and_then(Vec::pop) {
                points.push((at, e));
                at = to;
                if let Some(i) = points.iter().position(|p| p.0 == at) {
                    out.push(Ring {
                        points: points.split_off(i),
                        closed: true,
                    });
                }
            }
            if !points.is_empty() {
                out.push(Ring {
                    points,
                    closed: false,
                });
            }
        }
    }
    out
}

/// First mip of a BC1 (`bc3` false) or BC3 texture, sRGB bytes.
pub fn decode(d: &[u8], w: usize, h: usize, bc3: bool) -> image::RgbaImage {
    let mut out = image::RgbaImage::new(w as u32, h as u32);
    let bs = if bc3 { 16 } else { 8 };
    let across = w.div_ceil(4);
    for by in 0..h.div_ceil(4) {
        for bx in 0..across {
            let o = (by * across + bx) * bs;
            if o + bs > d.len() {
                return out;
            }
            let (ab, cb) = if bc3 {
                (Some(&d[o..o + 8]), &d[o + 8..o + 16])
            } else {
                (None, &d[o..o + 8])
            };
            let (c0, c1) = (
                u16::from_le_bytes([cb[0], cb[1]]),
                u16::from_le_bytes([cb[2], cb[3]]),
            );
            let e = |c: u16| {
                [
                    ((c >> 11) as i32 * 255 + 15) / 31,
                    ((c >> 5 & 63) as i32 * 255 + 31) / 63,
                    ((c & 31) as i32 * 255 + 15) / 31,
                ]
            };
            let (p, q) = (e(c0), e(c1));
            let m = |a: i32, b: i32, s: i32| -> [i32; 3] {
                std::array::from_fn(|k| (p[k] * a + q[k] * b) / s)
            };
            let pal = if bc3 || c0 > c1 {
                [p, q, m(2, 1, 3), m(1, 2, 3)]
            } else {
                [p, q, m(1, 1, 2), [0; 3]]
            };
            let bits = u32::from_le_bytes([cb[4], cb[5], cb[6], cb[7]]);
            for i in 0..16 {
                let a = ab.map_or(255, |a| {
                    let v = u64::from_le_bytes([a[2], a[3], a[4], a[5], a[6], a[7], 0, 0])
                        >> (3 * i)
                        & 7;
                    let (x, y, v) = (i32::from(a[0]), i32::from(a[1]), v as i32);
                    (match v {
                        0 => x,
                        1 => y,
                        _ if x > y => ((8 - v) * x + (v - 1) * y) / 7,
                        6 => 0,
                        7 => 255,
                        _ => ((6 - v) * x + (v - 1) * y) / 5,
                    }) as u8
                });
                let pick = (bits >> (2 * i) & 3) as usize;
                let c = pal[pick];
                let clear = !bc3 && c0 <= c1 && pick == 3;
                let (x, y) = (bx * 4 + i % 4, by * 4 + i / 4);
                if x < w && y < h {
                    let a = if clear { 0 } else { a };
                    out.put_pixel(
                        x as u32,
                        y as u32,
                        image::Rgba([c[0] as u8, c[1] as u8, c[2] as u8, a]),
                    );
                }
            }
        }
    }
    out
}
pub fn load_tex(path: &str) -> Tex {
    let im = image::open(path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .to_rgba8();
    Tex {
        w: im.width() as usize,
        h: im.height() as usize,
        px: im
            .pixels()
            .map(|p| {
                [
                    linear(f32::from(p[0]) / 255.0),
                    linear(f32::from(p[1]) / 255.0),
                    linear(f32::from(p[2]) / 255.0),
                    f32::from(p[3]) / 255.0,
                ]
            })
            .collect(),
    }
}

#[derive(Default, Clone)]
pub struct Mesh {
    pub pos: Vec<Vec3>,
    pub nor: Vec<Vec3>,
    pub uv: Vec<Vec2>,
    pub tri: Vec<[u32; 3]>,
}
pub fn load_glb(path: &str) -> Mesh {
    let d = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let l = u32::from_le_bytes(d[12..16].try_into().unwrap()) as usize;
    let j: serde_json::Value = serde_json::from_slice(&d[20..20 + l]).expect("glb json");
    let bin = &d[28 + l..];
    let prim = &j["meshes"][0]["primitives"][0];
    let floats = |id: &serde_json::Value, n: usize| -> Vec<f32> {
        let Some(i) = id.as_u64() else { return vec![] };
        let a = &j["accessors"][i as usize];
        let v = &j["bufferViews"][a["bufferView"].as_u64().unwrap() as usize];
        let o = (v["byteOffset"].as_u64().unwrap_or(0) + a["byteOffset"].as_u64().unwrap_or(0))
            as usize;
        let st = v["byteStride"].as_u64().unwrap_or(4 * n as u64) as usize;
        assert_eq!(a["componentType"], 5126);
        (0..a["count"].as_u64().unwrap() as usize)
            .flat_map(|k| (0..n).map(move |c| o + k * st + c * 4))
            .map(|p| f32::from_le_bytes(bin[p..p + 4].try_into().unwrap()))
            .collect()
    };
    let at = &prim["attributes"];
    let v3 = |v: Vec<f32>| {
        v.as_chunks::<3>()
            .0
            .iter()
            .map(|c| Vec3::new(c[0], c[1], c[2]))
            .collect::<Vec<_>>()
    };
    let ia = &j["accessors"][prim["indices"].as_u64().unwrap() as usize];
    let iv = &j["bufferViews"][ia["bufferView"].as_u64().unwrap() as usize];
    let io =
        (iv["byteOffset"].as_u64().unwrap_or(0) + ia["byteOffset"].as_u64().unwrap_or(0)) as usize;
    let wide = ia["componentType"] == 5125;
    let idx: Vec<u32> = (0..ia["count"].as_u64().unwrap() as usize)
        .map(|k| {
            if wide {
                u32::from_le_bytes(bin[io + 4 * k..io + 4 * k + 4].try_into().unwrap())
            } else {
                u32::from(u16::from_le_bytes(
                    bin[io + 2 * k..io + 2 * k + 2].try_into().unwrap(),
                ))
            }
        })
        .collect();
    Mesh {
        pos: v3(floats(&at["POSITION"], 3)),
        nor: v3(floats(&at["NORMAL"], 3)),
        uv: floats(&at["TEXCOORD_0"], 2)
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| Vec2::new(c[0], c[1]))
            .collect(),
        tri: idx
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| [c[0], c[1], c[2]])
            .collect(),
    }
}
pub mod rt;

/// Reads a BC7 `.dds.zst` from a texture pack at its first mip no wider than `most`.
pub fn load_dds(path: &str, most: usize, srgb: bool) -> Option<Tex> {
    let d = zstd::stream::decode_all(std::fs::File::open(path).ok()?).ok()?;
    let word = |i: usize| u32::from_le_bytes(d[i..i + 4].try_into().unwrap()) as usize;
    if d.len() < 148 || &d[84..88] != b"DX10" || !(98..=99).contains(&word(128)) {
        return None;
    }
    let (mut h, mut w, mut at) = (word(12), word(16), 148);
    let size = |w: usize, h: usize| w.div_ceil(4) * h.div_ceil(4) * 16;
    while w > most {
        at += size(w, h);
        (w, h) = (w / 2, (h / 2).max(1));
    }
    if d.len() < at + size(w, h) {
        return None;
    }
    let mut px = vec![[0.0; 4]; w * h];
    for (i, b) in d[at..at + size(w, h)]
        .as_chunks::<16>()
        .0
        .iter()
        .enumerate()
    {
        let (bx, by) = (i % w.div_ceil(4) * 4, i / w.div_ceil(4) * 4);
        let mut out = [0u8; 64];
        bcdec_rs::bc7(b, &mut out, 16);
        for (j, c) in out.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (bx + j % 4, by + j / 4);
            if x < w && y < h {
                px[y * w + x] = std::array::from_fn(|k| {
                    let v = f32::from(c[k]) / 255.0;
                    if srgb && k < 3 { linear(v) } else { v }
                });
            }
        }
    }
    Some(Tex { w, h, px })
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec3;

    #[test]
    fn rings_that_touch_come_out_apart() {
        let edges = [(1, 2), (2, 0), (0, 1), (0, 3), (3, 4), (4, 0), (7, 8)];
        let r = rings(edges.map(|(a, b)| (a, b, ())));
        let mut size: Vec<_> = r.iter().map(|r| (r.closed, r.points.len())).collect();
        size.sort_unstable();
        assert_eq!(size, [(false, 1), (true, 3), (true, 3)]);
    }

    #[test]
    fn bc1_decodes_partial_blocks_and_clear_pixels() {
        // Two blocks across for 5 texels; the second is index 3 throughout, c0 == c1: clear.
        let mut d = vec![0xff, 0xff, 0, 0, 0, 0, 0, 0];
        d.extend([0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
        let im = decode(&d, 5, 2, false);
        assert_eq!(im.get_pixel(0, 1).0, [255; 4]);
        assert_eq!(im.get_pixel(4, 1).0, [0; 4]);
    }

    #[test]
    fn a_thin_strand_is_hit_from_the_camera() {
        // Rays from 4.6 units away across a strand of the fur's radius: hit inside it, miss outside.
        let r = 4e-4;
        let p = rt::Prim {
            a: vec3(0.3, -0.01, 0.2),
            b: vec3(0.3, 0.01, 0.2),
            c: vec3(r, 0.0, 0.0),
            id: 0,
            hair: true,
        };
        let o = vec3(1.0, 0.5, 4.6);
        for k in -30..=30 {
            let off = r * k as f32 / 10.0;
            let to = p.a.midpoint(p.b);
            let side = (to - o).cross(p.b - p.a).normalize();
            let hit = rt::hair(&p, o, (to + side * off - o).normalize()).is_some();
            if off.abs() < 0.9 * r || off.abs() > 1.1 * r {
                assert_eq!(hit, off.abs() < r, "offset {off}");
            }
        }
    }
}
