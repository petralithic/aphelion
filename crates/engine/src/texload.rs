//! A texture pack image as the draw engine takes it (Perihelion's
//! `rsx_draw_engine_set_texture_replace2`): a backend format, its size and every mip level back
//! to back, from a pack's PNG (one RGBA8 level) or DDS (BC1, BC3, BC5, BC7 or ASTC 4x4 with its
//! mips, as `aph-materials` writes them).
//!
//! The engine says which formats the GPU takes. A DDS in one of them goes up as it is. A BC
//! image on a GPU without BC (most phones, where packs should be ASTC) is decoded to RGBA8 from
//! its second level down, so it costs a quarter of the memory a full-size RGBA8 copy would;
//! an ASTC image on a GPU without ASTC is left out (the game's own texture is drawn).
//!
//! A DDS may be stored zstd-compressed (`<name>.dds.zst`, [`ZST`]): it is decompressed where it
//! is read, on the thread that asks (the draw engine's), and each decode's time is logged.

use std::path::Path;

use ddsfile::{Dds, DxgiFormat};

/// `rsx_be_format` values (Perihelion `rsx_draw_engine.h`).
pub const FMT_RGBA8: u32 = 3;
pub const FMT_BC1: u32 = 4;
pub const FMT_BC3: u32 = 6;
pub const FMT_BC5: u32 = 13;
pub const FMT_BC7: u32 = 14;
pub const FMT_ASTC_4X4: u32 = 15;
/// One channel (Perihelion 16, its `RSX_BE_FMT_BC4`); only made here, from a BC5 map
/// ([`red_only`]).
pub const FMT_BC4: u32 = 16;

/// The extension a zstd-compressed DDS adds after `.dds`.
pub const ZST: &str = "zst";

/// Whether `path` is a zstd-compressed DDS (`*.dds.zst`).
#[must_use]
pub fn is_zst(path: &Path) -> bool {
    path.extension()
        .is_some_and(|x| x.eq_ignore_ascii_case(ZST))
}

/// A pack file's stem and extension with a `.zst` after `.dds` taken as part of the extension:
/// `k.n.dds.zst` is (`k.n`, `dds`), like `k.n.dds`. Lowercase.
#[must_use]
pub fn stem_ext(path: &Path) -> Option<(String, String)> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let name = name
        .strip_suffix(".zst")
        .filter(|n| n.ends_with(".dds"))
        .unwrap_or(&name);
    let (stem, ext) = name.rsplit_once('.')?;
    Some((stem.to_owned(), ext.to_owned()))
}

/// One replacement, ready to hand over.
#[derive(Debug)]
pub struct Texture {
    pub fmt: u32,
    pub w: u32,
    pub h: u32,
    pub levels: u32,
    pub data: Box<[u8]>,
}

const fn block_bytes(fmt: u32) -> Option<usize> {
    match fmt {
        FMT_BC1 | FMT_BC4 => Some(8),
        FMT_BC3 | FMT_BC5 | FMT_BC7 | FMT_ASTC_4X4 => Some(16),
        _ => None,
    }
}

/// Level `l`'s side for a top-level side `v` (1 past the end of the chain, never a shift of 32
/// or more).
#[must_use]
pub const fn level_dim(v: u32, l: u32) -> u32 {
    match v.checked_shr(l) {
        Some(d) if d > 0 => d,
        _ => 1,
    }
}

/// A `w` x `h` image's levels, checked: at least 1, at most its full chain down to 1x1.
///
/// # Errors
/// For a zero side or more levels than the chain has (a bad header).
pub fn check_levels(w: u32, h: u32, levels: u32) -> Result<(), String> {
    if w == 0 || h == 0 {
        return Err(format!("a {w}x{h} image"));
    }
    let full = w.max(h).ilog2() + 1;
    if levels == 0 || levels > full {
        return Err(format!("{levels} levels for {w}x{h} (at most {full})"));
    }
    Ok(())
}

/// Bytes of one level of a `w` x `h` image in `fmt`.
#[must_use]
pub fn level_bytes(fmt: u32, w: u32, h: u32) -> usize {
    match block_bytes(fmt) {
        Some(b) => w.div_ceil(4) as usize * h.div_ceil(4) as usize * b,
        None => w as usize * h as usize * 4,
    }
}

/// A PNG as one RGBA8 level.
///
/// # Errors
/// When it can't be read or decoded.
pub fn from_png(path: &Path) -> Result<Texture, String> {
    let img = crate::texpack::decode_png(path)?;
    Ok(Texture {
        fmt: FMT_RGBA8,
        w: img.w,
        h: img.h,
        levels: 1,
        data: img.rgba,
    })
}

/// A BC4 block's 16 values, texel by texel.
fn bc4_values(b: &[u8; 8]) -> [u8; 16] {
    let (e0, e1) = (u32::from(b[0]), u32::from(b[1]));
    let pal: [u32; 8] = if e0 > e1 {
        std::array::from_fn(|i| match i {
            0 => e0,
            1 => e1,
            _ => ((8 - i as u32) * e0 + (i as u32 - 1) * e1 + 3) / 7,
        })
    } else {
        std::array::from_fn(|i| match i {
            0 => e0,
            1 => e1,
            6 => 0,
            7 => 255,
            _ => ((6 - i as u32) * e0 + (i as u32 - 1) * e1 + 2) / 5,
        })
    };
    let bits = b[2..]
        .iter()
        .rev()
        .fold(0u64, |a, &x| (a << 8) | u64::from(x));
    #[allow(clippy::cast_possible_truncation)]
    std::array::from_fn(|t| pal[((bits >> (3 * t)) & 7) as usize] as u8)
}

/// 16 values as a BC4 block in eight-value mode (the largest and smallest as endpoints, each
/// texel at its nearest palette entry); one value throughout when they're all the same.
fn bc4_eight(v: &[u8; 16]) -> [u8; 8] {
    let (hi, lo) = (*v.iter().max().unwrap_or(&0), *v.iter().min().unwrap_or(&0));
    let mut out = [hi, lo, 0, 0, 0, 0, 0, 0];
    if hi == lo {
        return out;
    }
    let (e0, e1) = (u32::from(hi), u32::from(lo));
    let pal: [u32; 8] = std::array::from_fn(|i| match i {
        0 => e0,
        1 => e1,
        _ => ((8 - i as u32) * e0 + (i as u32 - 1) * e1 + 3) / 7,
    });
    let mut bits = 0u64;
    for (t, &x) in v.iter().enumerate() {
        let x = u32::from(x);
        let i = (0..8).min_by_key(|&i| pal[i].abs_diff(x)).unwrap_or(0);
        bits |= (i as u64) << (3 * t);
    }
    out[2..].copy_from_slice(&bits.to_le_bytes()[..6]);
    out
}

/// A tangent-space normal map with its X and Y scaled by `s` toward flat (Z is rebuilt from
/// them in the shader). BC5 is scaled in each block's two endpoints, which scales every
/// value between them; a block whose endpoints meet takes its first one throughout (its
/// mode would otherwise change). RGBA8 is scaled per texel; other formats come back as they
/// are.
#[must_use]
pub fn flatten_normal(t: &Texture, s: f32) -> Texture {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let f = |v: u8| {
        (f32::from(v) - 127.5)
            .mul_add(s, 127.5)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    let mut data = t.data.clone();
    match t.fmt {
        FMT_BC5 => {
            for b in data.as_chunks_mut::<8>().0 {
                if b[0] <= b[1] {
                    // Six-value mode: indices 6 and 7 are the literals 0 and 255, which no
                    // endpoint scaling moves. Decode, flatten each texel, encode in eight-value mode.
                    *b = bc4_eight(&bc4_values(b).map(f));
                    continue;
                }
                let (a, c) = (f(b[0]), f(b[1]));
                if a == c {
                    b[2..].fill(0);
                }
                b[0] = a;
                b[1] = c;
            }
        }
        FMT_RGBA8 => {
            for px in data.as_chunks_mut::<4>().0 {
                px[0] = f(px[0]);
                px[1] = f(px[1]);
            }
        }
        _ => {}
    }
    Texture { data, ..*t }
}

/// A BC5 map whose second channel is 0 at every texel of every level, as BC4: each block's
/// first half (its red, bit for bit). BC4 reads green as 0 and alpha as 1, as that BC5 did, so
/// a sample is the same and the map takes half the memory and bandwidth. `None` for any other
/// map (another format, or a texel of green above 0).
#[must_use]
pub fn red_only(t: &Texture) -> Option<Texture> {
    if t.fmt != FMT_BC5 {
        return None;
    }
    let blocks = t.data.as_chunks::<16>().0;
    if blocks.len() * 16 != t.data.len()
        || !blocks.iter().all(|b| {
            b.last_chunk::<8>()
                .is_some_and(|g| bc4_values(g) == [0; 16])
        })
    {
        return None;
    }
    let data: Box<[u8]> = blocks.iter().flat_map(|b| b[..8].iter().copied()).collect();
    Some(Texture {
        fmt: FMT_BC4,
        data,
        ..*t
    })
}

/// The most bytes a `.dds.zst` may decompress to: an 8192x8192 RGBA8 image with its mip chain
/// fits. A downloaded pack whose frames claim more is refused, not decoded until memory runs out.
const MAX_DDS_BYTES: u64 = 512 << 20;

/// Decompresses a zstd stream of at most `limit` bytes.
fn unzstd(packed: &[u8], limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let dec = ruzstd::decoding::StreamingDecoder::new(packed).map_err(|e| format!("zstd: {e}"))?;
    std::io::Read::read_to_end(&mut std::io::Read::take(dec, limit + 1), &mut bytes)
        .map_err(|e| format!("zstd: {e}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("zstd: decompresses past {limit} bytes"));
    }
    Ok(bytes)
}

/// Reads a DDS, then fits it to `formats` (a bit per `rsx_be_format` the GPU takes).
/// `Ok(None)` when the GPU can't take it and it can't be decoded (ASTC without ASTC).
/// Uncompressed RGBA8 only with `vector` (a `.decal` image): a stray RGBA8 file for a plain
/// key stays refused, as it always was, so it can't change what the switches draw.
///
/// # Errors
/// When the file can't be read, isn't a format a pack uses, or is shorter than its levels.
pub fn from_dds(path: &Path, formats: u32, vector: bool) -> Result<Option<Texture>, String> {
    let dds = if is_zst(path) {
        let packed = std::fs::read(path).map_err(|e| e.to_string())?;
        let t = std::time::Instant::now();
        let bytes = unzstd(&packed, MAX_DDS_BYTES)?;
        let ms = t.elapsed().as_secs_f64() * 1e3;
        eprintln!(
            "[texpack] zstd {} {ms:.2} ms ({} to {} bytes)",
            path.file_name().unwrap_or_default().to_string_lossy(),
            packed.len(),
            bytes.len()
        );
        Dds::read(bytes.as_slice()).map_err(|e| e.to_string())?
    } else {
        let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
        Dds::read(std::io::BufReader::new(f)).map_err(|e| e.to_string())?
    };
    let fmt = match dds.get_dxgi_format() {
        Some(DxgiFormat::BC1_UNorm) => FMT_BC1,
        Some(DxgiFormat::BC3_UNorm) => FMT_BC3,
        Some(DxgiFormat::BC5_UNorm) => FMT_BC5,
        Some(DxgiFormat::BC7_UNorm) => FMT_BC7,
        Some(DxgiFormat::ASTC_4x4_UNorm) => FMT_ASTC_4X4,
        // A vector decal (`hud-msdf decal`): distance fields and colours, never compressed.
        Some(DxgiFormat::R8G8B8A8_UNorm) if vector => FMT_RGBA8,
        other => return Err(format!("format {other:?} isn't one a pack uses")),
    };
    let (w, h) = (dds.get_width(), dds.get_height());
    let levels = dds.get_num_mipmap_levels().max(1);
    check_levels(w, h, levels)?;
    let total: usize = (0..levels)
        .map(|l| level_bytes(fmt, level_dim(w, l), level_dim(h, l)))
        .sum();
    if dds.data.len() < total {
        return Err(format!(
            "{} bytes for {total} in {levels} levels",
            dds.data.len()
        ));
    }
    let tex = Texture {
        fmt,
        w,
        h,
        levels,
        data: dds.data[..total].into(),
    };
    Ok(fit(tex, formats))
}

/// `tex` as the GPU can take it (see the module notes).
#[must_use]
pub fn fit(tex: Texture, formats: u32) -> Option<Texture> {
    if formats & (1 << tex.fmt) != 0 {
        return Some(tex);
    }
    if tex.fmt == FMT_ASTC_4X4 {
        return None;
    }
    // Drop the top level when there's another: half the size, a quarter of the memory.
    let first = u32::from(tex.levels > 1);
    let mut offset = (0..first)
        .map(|l| level_bytes(tex.fmt, level_dim(tex.w, l), level_dim(tex.h, l)))
        .sum::<usize>();
    let mut data = Vec::new();
    for l in first..tex.levels {
        let (lw, lh) = (level_dim(tex.w, l), level_dim(tex.h, l));
        let n = level_bytes(tex.fmt, lw, lh);
        data.extend_from_slice(&decode_bc(tex.fmt, lw, lh, &tex.data[offset..offset + n]));
        offset += n;
    }
    Some(Texture {
        fmt: FMT_RGBA8,
        w: level_dim(tex.w, first),
        h: level_dim(tex.h, first),
        levels: tex.levels - first,
        data: data.into(),
    })
}

/// One BC level to RGBA8 rows (BC5's two channels as R and G, blue 0, alpha 255).
#[must_use]
pub fn decode_bc(fmt: u32, w: u32, h: u32, src: &[u8]) -> Vec<u8> {
    let (bw, bh) = (w.div_ceil(4) as usize, h.div_ceil(4) as usize);
    let bb = block_bytes(fmt).unwrap_or(16);
    let mut block = [0u8; 64];
    let mut rg = [0u8; 32];
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0u8; w * h * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let b = &src[(by * bw + bx) * bb..][..bb];
            match fmt {
                FMT_BC1 => bcdec_rs::bc1(b, &mut block, 16),
                FMT_BC3 => bcdec_rs::bc3(b, &mut block, 16),
                FMT_BC7 => bcdec_rs::bc7(b, &mut block, 16),
                FMT_BC5 => {
                    bcdec_rs::bc5(b, &mut rg, 8, false);
                    for (i, p) in rg.as_chunks::<2>().0.iter().enumerate() {
                        block[i * 4..i * 4 + 4].copy_from_slice(&[p[0], p[1], 0, 255]);
                    }
                }
                _ => block.fill(0),
            }
            for y in 0..4 {
                let oy = by * 4 + y;
                if oy >= h {
                    break;
                }
                for x in 0..4 {
                    let ox = bx * 4 + x;
                    if ox < w {
                        out[(oy * w + ox) * 4..][..4]
                            .copy_from_slice(&block[(y * 4 + x) * 4..][..4]);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A BC1 block of one colour: both endpoints that colour, every index 0.
    fn bc1_solid(rgb565: u16) -> [u8; 8] {
        let [lo, hi] = rgb565.to_le_bytes();
        [lo, hi, lo, hi, 0, 0, 0, 0]
    }

    #[test]
    fn a_zstd_dds_past_the_limit_is_refused() {
        let raw = vec![7u8; 4096];
        let packed = ruzstd::encoding::compress_to_vec(
            raw.as_slice(),
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        assert_eq!(unzstd(&packed, 4096).unwrap(), raw);
        assert!(unzstd(&packed, 4095).is_err());
    }

    #[test]
    fn a_roughness_map_without_metal_goes_up_as_bc4_with_its_red_bit_for_bit() {
        // Red: endpoints 200 and 20 with mixed indices; green: all 0 (both endpoints 0, every
        // index 0) in the first block, and in the second as six-value mode's literal 0 (index 6).
        let red = [200u8, 20, 0x49, 0x92, 0x24, 0x49, 0x92, 0x24];
        let zero = [0u8; 8];
        let mut lit0 = [9u8, 30, 0, 0, 0, 0, 0, 0];
        let six: u64 = (0..16).fold(0, |a, i| a | (6u64 << (3 * i)));
        lit0[2..].copy_from_slice(&six.to_le_bytes()[..6]);
        let t = Texture {
            fmt: FMT_BC5,
            w: 8,
            h: 4,
            levels: 1,
            data: [red, zero, red, lit0].concat().into(),
        };
        let one = red_only(&t).unwrap();
        assert_eq!((one.fmt, one.w, one.h, one.levels), (FMT_BC4, 8, 4, 1));
        assert_eq!(&*one.data, &[red, red].concat()[..]);
        assert_eq!(one.data.len(), level_bytes(FMT_BC4, 8, 4));
        // One texel of metal keeps the map as it is.
        let mut metal = [0u8, 1, 0, 0, 0, 0, 0, 0];
        metal[2] = 1;
        let t2 = Texture {
            data: [red, metal].concat().into(),
            w: 4,
            ..t
        };
        assert!(red_only(&t2).is_none());
        // Index 7 in six-value mode is 255, not 0.
        let mut lit255 = lit0;
        lit255[2] |= 1;
        let t3 = Texture {
            data: [red, lit255].concat().into(),
            ..t2
        };
        assert!(red_only(&t3).is_none());
    }

    #[test]
    fn a_six_value_bc5_block_flattens_its_literals_too() {
        // Endpoints 100 and 200 in six-value mode; texel 0 the literal 0 (index 6), texel 1
        // the literal 255 (index 7), the rest endpoint 0.
        let mut b = [100u8, 200, 0, 0, 0, 0, 0, 0];
        b[2] = 6 | (7 << 3);
        let t = Texture {
            fmt: FMT_BC5,
            w: 4,
            h: 4,
            levels: 1,
            data: [b, b].concat().into(),
        };
        let f = flatten_normal(&t, 0.5);
        let half: [u8; 8] = f.data[..8].try_into().unwrap();
        assert!(half[0] > half[1], "eight-value mode");
        let v = bc4_values(&half);
        assert!(v[0].abs_diff(64) <= 10 && v[1].abs_diff(191) <= 10, "{v:?}");
        assert!(v[2].abs_diff(114) <= 10, "{v:?}");
    }

    #[test]
    fn flattened_normals_move_halfway_to_flat() {
        let bc5 = Texture {
            fmt: FMT_BC5,
            w: 4,
            h: 4,
            levels: 1,
            data: [
                255, 0, 0x49, 0x92, 0x24, 0x49, 0x92, 0x24, 129, 128, 1, 2, 3, 4, 5, 6,
            ]
            .into(),
        };
        let f = flatten_normal(&bc5, 0.5);
        assert_eq!(&f.data[..8], &[191, 64, 0x49, 0x92, 0x24, 0x49, 0x92, 0x24]);
        assert_eq!(
            &f.data[8..],
            &[128, 128, 0, 0, 0, 0, 0, 0],
            "endpoints met: one value"
        );
        let rgba = Texture {
            fmt: FMT_RGBA8,
            w: 1,
            h: 1,
            levels: 1,
            data: [255, 0, 200, 255].into(),
        };
        assert_eq!(&*flatten_normal(&rgba, 0.0).data, &[128, 128, 200, 255]);
    }

    #[test]
    fn a_header_with_more_levels_than_the_chain_is_refused() {
        assert!(check_levels(2048, 1024, 12).is_ok());
        assert!(check_levels(2048, 1024, 13).is_err());
        assert!(check_levels(1, 1, 1).is_ok());
        assert!(
            check_levels(4, 4, 40).is_err(),
            "33+ levels would shift by 32"
        );
        assert!(check_levels(0, 4, 1).is_err());
        assert!(check_levels(4, 4, 0).is_err());
        assert_eq!(level_dim(4, 40), 1);
        assert_eq!(level_dim(u32::MAX, 31), 1);
        assert_eq!(level_dim(512, 2), 128);
    }

    #[test]
    fn an_rgba8_dds_reads_with_its_mips() {
        let dir = std::env::temp_dir().join(format!("aph-texload-rgba8-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("d.dds");
        let mut dds = Dds::new_dxgi(ddsfile::NewDxgiParams {
            height: 5,
            width: 8,
            depth: None,
            format: DxgiFormat::R8G8B8A8_UNorm,
            mipmap_levels: Some(2),
            array_layers: None,
            caps2: None,
            is_cubemap: false,
            resource_dimension: ddsfile::D3D10ResourceDimension::Texture2D,
            alpha_mode: ddsfile::AlphaMode::Straight,
        })
        .unwrap();
        dds.data = vec![7; (8 * 5 + 4 * 2) * 4];
        dds.write(&mut std::fs::File::create(&path).unwrap())
            .unwrap();
        assert!(from_dds(&path, 1 << FMT_RGBA8, false).is_err(), "plain key");
        let t = from_dds(&path, 1 << FMT_RGBA8, true).unwrap().unwrap();
        assert_eq!(
            (t.fmt, t.w, t.h, t.levels, t.data.len()),
            (FMT_RGBA8, 8, 5, 2, 192)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_supported_format_goes_up_as_it_is() {
        let t = Texture {
            fmt: FMT_BC7,
            w: 8,
            h: 8,
            levels: 4,
            data: vec![0; 64 + 16 + 16 + 16].into(),
        };
        let t = fit(t, 1 << FMT_BC7).unwrap();
        assert_eq!((t.fmt, t.levels), (FMT_BC7, 4));
    }

    #[test]
    fn bc_without_bc_is_decoded_from_the_second_level() {
        // 8x8 BC1 in white, then 4x4 in red, 2x2 and 1x1 in red.
        let white = bc1_solid(0xFFFF);
        let red = bc1_solid(0xF800);
        let mut data = Vec::new();
        for _ in 0..4 {
            data.extend_from_slice(&white);
        }
        for _ in 0..3 {
            data.extend_from_slice(&red);
        }
        let t = Texture {
            fmt: FMT_BC1,
            w: 8,
            h: 8,
            levels: 4,
            data: data.into(),
        };
        let t = fit(t, 1 << FMT_RGBA8).unwrap();
        assert_eq!((t.fmt, t.w, t.h, t.levels), (FMT_RGBA8, 4, 4, 3));
        assert_eq!(t.data.len(), (16 + 4 + 1) * 4);
        assert_eq!(&t.data[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn astc_without_astc_is_left_out() {
        let t = Texture {
            fmt: FMT_ASTC_4X4,
            w: 4,
            h: 4,
            levels: 1,
            data: vec![0; 16].into(),
        };
        assert!(fit(t, 1 << FMT_RGBA8 | 1 << FMT_BC7).is_none());
    }

    #[test]
    fn odd_sizes_decode_to_their_own_size() {
        let out = decode_bc(
            FMT_BC1,
            3,
            5,
            &[bc1_solid(0x001F), bc1_solid(0x001F)].concat(),
        );
        assert_eq!(out.len(), 3 * 5 * 4);
        assert!(
            out.as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [0, 0, 255, 255])
        );
    }
}
