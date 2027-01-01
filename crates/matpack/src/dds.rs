//! The shipped form of a material pack's maps: block-compressed DDS files with a full mip
//! chain, written beside (and in place of) the tool's PNG intermediates.
//!
//! - Colour (albedo, emissive, the game's own normal maps): BC7, alpha kept, stored as `UNorm`
//!   because the game's shaders apply their own sRGB decode to what they sample (as they do
//!   to the RGBA8 replacements); mips averaged in linear light with alpha premultiplied, so
//!   cut-out edges don't grow dark fringes.
//! - Normal: BC5 (X and Y; the shader rebuilds Z); mips average the vectors and renormalise.
//! - Two channels (roughness in R, metal in G): BC5, mips are plain averages.

use std::path::Path;

use ddsfile::{AlphaMode, D3D10ResourceDimension, Dds, DxgiFormat, NewDxgiParams};
use intel_tex_2::{RgSurface, RgbaSurface, astc, bc5, bc7};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Colour,
    Normal,
    /// One of the game's own normal maps: averaged as a normal, stored as BC7 with all
    /// three channels because the game's shader reads Z.
    GameNormal,
    Rg,
    /// Data kept as is in all four channels (a two-channel normal map with X in red and alpha
    /// and Z fixed at 1): plain averages, BC7.
    Data,
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055f32.mul_add(c.powf(1.0 / 2.4), -0.055)
    }
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// The next mip level down: each texel the mean of (up to) a 2x2 block, as `kind` averages.
#[must_use]
pub fn half(rgba: &[u8], w: usize, h: usize, kind: Kind) -> (Vec<u8>, usize, usize) {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = Vec::with_capacity(nw * nh * 4);
    for y in 0..nh {
        for x in 0..nw {
            let xs = [(2 * x).min(w - 1), (2 * x + 1).min(w - 1)];
            let ys = [(2 * y).min(h - 1), (2 * y + 1).min(h - 1)];
            let mut acc = [0.0f32; 4];
            for &sy in &ys {
                for &sx in &xs {
                    let p = &rgba[(sy * w + sx) * 4..][..4];
                    match kind {
                        Kind::Colour => {
                            let a = f32::from(p[3]) / 255.0;
                            for c in 0..3 {
                                acc[c] += srgb_to_linear(f32::from(p[c]) / 255.0);
                            }
                            acc[3] += a;
                        }
                        Kind::Normal | Kind::GameNormal => {
                            for c in 0..3 {
                                acc[c] += f32::from(p[c]) / 127.5 - 1.0;
                            }
                            acc[3] += f32::from(p[3]) / 255.0;
                        }
                        Kind::Rg | Kind::Data => {
                            for c in 0..4 {
                                acc[c] += f32::from(p[c]) / 255.0;
                            }
                        }
                    }
                }
            }
            let px = match kind {
                Kind::Colour => {
                    // Straight alpha, as the game's own mips: additive sprites keep their
                    // colour where alpha is 0.
                    let rgb = [0, 1, 2].map(|c| to_u8(linear_to_srgb(acc[c] / 4.0)));
                    [rgb[0], rgb[1], rgb[2], to_u8(acc[3] / 4.0)]
                }
                Kind::Normal | Kind::GameNormal => {
                    let len = acc[2]
                        .mul_add(acc[2], acc[0].mul_add(acc[0], acc[1] * acc[1]))
                        .sqrt()
                        .max(1e-6);
                    let n = [0, 1, 2].map(|c| to_u8((acc[c] / len).mul_add(0.5, 0.5)));
                    [n[0], n[1], n[2], to_u8(acc[3] / 4.0)]
                }
                Kind::Rg | Kind::Data => acc.map(|v| to_u8(v / 4.0)),
            };
            out.extend_from_slice(&px);
        }
    }
    (out, nw, nh)
}

/// Pads to whole 4x4 blocks by repeating the last row and column.
fn pad4(rgba: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
    let (pw, ph) = (w.div_ceil(4) * 4, h.div_ceil(4) * 4);
    if (pw, ph) == (w, h) {
        return (rgba.to_vec(), w, h);
    }
    let mut out = Vec::with_capacity(pw * ph * 4);
    for y in 0..ph {
        for x in 0..pw {
            out.extend_from_slice(&rgba[(y.min(h - 1) * w + x.min(w - 1)) * 4..][..4]);
        }
    }
    (out, pw, ph)
}

fn encode(rgba: &[u8], w: usize, h: usize, kind: Kind, astc4: bool) -> Vec<u8> {
    let (p, pw, ph) = pad4(rgba, w, h);
    if astc4 {
        // Every map is RGBA ASTC 4x4: two-channel maps keep R and G, like BC5.
        return astc::compress_blocks(
            &astc::alpha_fast_settings(4, 4),
            &RgbaSurface {
                data: &p,
                width: pw as u32,
                height: ph as u32,
                stride: pw as u32 * 4,
            },
        );
    }
    match kind {
        Kind::Colour | Kind::GameNormal | Kind::Data => bc7::compress_blocks(
            &bc7::alpha_fast_settings(),
            &RgbaSurface {
                data: &p,
                width: pw as u32,
                height: ph as u32,
                stride: pw as u32 * 4,
            },
        ),
        Kind::Normal | Kind::Rg => {
            let rg: Vec<u8> = p
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|q| [q[0], q[1]])
                .collect();
            bc5::compress_blocks(&RgSurface {
                data: &rg,
                width: pw as u32,
                height: ph as u32,
                stride: pw as u32 * 2,
            })
        }
    }
}

/// How a map is stored: the levels left off the top, and zstd.
#[derive(Clone, Copy, Default)]
pub struct Store {
    /// The ASTC 4x4 form for GPUs without BC (phones), else BC7/BC5.
    pub astc4: bool,
    /// Top mip levels left out: each halves the stored size (`--map-scale`, `--sky-scale`).
    pub drop: usize,
    /// A zstd level: the file is written as `<path>.zst` (the engine's texload reads it).
    pub zstd: Option<i32>,
}

/// Writes `rgba` (`w` x `h`, the top level) as a DDS with every mip level down to 1x1, in
/// BC7/BC5 or ASTC 4x4, less `store.drop` levels at the top, zstd-compressed when asked.
///
/// # Errors
/// When the file can't be written.
pub fn write(
    path: &Path,
    rgba: &[u8],
    w: usize,
    h: usize,
    kind: Kind,
    store: Store,
) -> Result<(), String> {
    let astc4 = store.astc4;
    let mut level = rgba.to_vec();
    let (mut w, mut h) = (w, h);
    for _ in 0..store.drop.min(w.max(h).bit_width() as usize - 1) {
        (level, w, h) = half(&level, w, h, kind);
    }
    let levels = w.max(h).bit_width() as usize;
    let format = if astc4 {
        DxgiFormat::ASTC_4x4_UNorm
    } else {
        match kind {
            Kind::Colour | Kind::GameNormal | Kind::Data => DxgiFormat::BC7_UNorm,
            Kind::Normal | Kind::Rg => DxgiFormat::BC5_UNorm,
        }
    };
    let mut dds = Dds::new_dxgi(NewDxgiParams {
        height: h as u32,
        width: w as u32,
        depth: None,
        format,
        mipmap_levels: Some(levels as u32),
        array_layers: None,
        caps2: None,
        is_cubemap: false,
        resource_dimension: D3D10ResourceDimension::Texture2D,
        alpha_mode: AlphaMode::Straight,
    })
    .map_err(|e| e.to_string())?;
    let mut data = Vec::new();
    let (mut lw, mut lh) = (w, h);
    for i in 0..levels {
        data.extend_from_slice(&encode(&level, lw, lh, kind, astc4));
        if i + 1 < levels {
            (level, lw, lh) = half(&level, lw, lh, kind);
        }
    }
    dds.data = data;
    let mut zst = path.as_os_str().to_owned();
    zst.push(".zst");
    let zst = std::path::PathBuf::from(zst);
    let mut raw = Vec::new();
    dds.write(&mut raw).map_err(|e| e.to_string())?;
    let (dest, other, bytes) = match store.zstd {
        Some(z) => {
            let packed = zstd::encode_all(raw.as_slice(), z).map_err(|e| e.to_string())?;
            (zst.as_path(), path, packed)
        }
        None => (path, zst.as_path(), raw),
    };
    // Written beside and renamed over, so a failed write leaves the key's old file in place.
    let mut tmp = dest.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, dest))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("{}: {e}", dest.display())
        })?;
    // One form per key: a `.dds` and a `.dds.zst` both read as `<key>.dds`, and the pack would
    // keep whichever the directory listed last, so the other goes once this one is written.
    if let Err(e) = std::fs::remove_file(other)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(format!("{}: {e}", other.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mips_of_a_flat_colour_stay_that_colour() {
        let px = [200u8, 100, 50, 255];
        let img = px.repeat(16);
        let (m, w, h) = half(&img, 4, 4, Kind::Colour);
        assert_eq!((w, h), (2, 2));
        assert!(m.as_chunks::<4>().0.iter().all(|p| *p == px));
    }

    #[test]
    fn colour_mips_keep_colour_under_zero_alpha() {
        // An additive sprite: white at alpha 0 stays white, the alpha is a plain mean.
        let img = [
            [255u8, 255, 255, 0],
            [255, 255, 255, 0],
            [255, 255, 255, 0],
            [255, 255, 255, 255],
        ]
        .concat();
        let (m, _, _) = half(&img, 2, 2, Kind::Colour);
        assert_eq!(&m[..3], &[255, 255, 255]);
        assert_eq!(m[3], 64);
    }

    #[test]
    fn normal_mips_stay_unit_length() {
        let img = [
            [255u8, 128, 128, 255],
            [0, 128, 128, 255],
            [128, 128, 255, 255],
            [128, 128, 255, 255],
        ]
        .concat();
        let (m, _, _) = half(&img, 2, 2, Kind::Normal);
        let v = [0, 1, 2].map(|c| f32::from(m[c]) / 127.5 - 1.0);
        let len = f32::mul_add(v[2], v[2], f32::mul_add(v[1], v[1], v[0] * v[0])).sqrt();
        assert!((len - 1.0).abs() < 0.02, "{len}");
    }

    #[test]
    fn dds_has_every_level() {
        let d = std::env::temp_dir().join(format!("aph-matpack-dds-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("t.dds");
        write(
            &p,
            &[90u8, 160, 30, 255].repeat(8 * 4),
            8,
            4,
            Kind::Colour,
            Store::default(),
        )
        .unwrap();
        let dds = Dds::read(std::fs::File::open(&p).unwrap()).unwrap();
        assert_eq!(dds.get_num_mipmap_levels(), 4);
        // BC7 is 16 bytes a block: 8x4 is 2 blocks, 4x2, 2x1 and 1x1 one each.
        assert_eq!(dds.data.len(), 16 * 5);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn writing_one_form_removes_the_other() {
        let d = std::env::temp_dir().join(format!("aph-matpack-forms-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (p, z) = (d.join("k.dds"), d.join("k.dds.zst"));
        let px = [90u8, 160, 30, 255].repeat(16);
        let w = |zstd| {
            write(
                &p,
                &px,
                4,
                4,
                Kind::Colour,
                Store {
                    zstd,
                    ..Store::default()
                },
            )
        };
        w(None).unwrap();
        assert!(p.exists() && !z.exists());
        w(Some(3)).unwrap();
        assert!(!p.exists() && z.exists());
        w(None).unwrap();
        assert!(p.exists() && !z.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_dropped_level_and_zstd_read_back_through_the_engine() {
        let d = std::env::temp_dir().join(format!("aph-matpack-zst-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("t.dds");
        let store = Store {
            astc4: false,
            drop: 1,
            zstd: Some(3),
        };
        write(
            &p,
            &[90u8, 160, 30, 255].repeat(8 * 4),
            8,
            4,
            Kind::Colour,
            store,
        )
        .unwrap();
        assert!(!p.exists());
        let z = d.join("t.dds.zst");
        let t = aphelion_engine::texload::from_dds(&z, u32::MAX, false)
            .unwrap()
            .unwrap();
        // Half size: 4x2 with its 3 levels (4x2, 2x1, 1x1), one BC7 block each.
        assert_eq!((t.w, t.h, t.levels, t.data.len()), (4, 2, 3, 16 * 3));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
