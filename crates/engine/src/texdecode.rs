//! RSX texture bytes to RGBA8, as the game shows them: the top mip level of a 2D texture,
//! deswizzled when it is stored in Morton order, decoded per format and passed through the
//! sampler's channel crossbar (TEXTURE_CONTROL1, Perihelion's `component_remap`). Used by the
//! texture dump (texpack.rs, `APH_TEXTURE_DUMP_DIR`) to write images a pack can replace.
//!
//! It follows the draw engine's reading (Perihelion `rsx_texture_layout.c`): the format byte's
//! 0x20 bit (LN) marks a linear image and 0x40 (UN) normalisation, a power-of-two image without
//! LN is swizzled, a linear one's rows are `pitch` apart when that is wider than its texels,
//! and the DXT formats are linear rows of 4x4 blocks in the BC layout, never swizzled. Guest
//! texels are big-endian.

use perihelion_runtime::rsx::texture::{REMAP_ONE, REMAP_ZERO, component_remap};

/// The format byte without its LN and UN flags.
#[must_use]
pub const fn base_format(fmt: u32) -> u32 {
    fmt & 0x9F
}

/// Bytes per texel of an uncompressed format, or bytes per 4x4 block of a DXT one.
enum Layout {
    Texel(u32),
    Block(u32),
}

const fn layout(fmt: u32) -> Option<Layout> {
    Some(match base_format(fmt) {
        0x81 => Layout::Texel(1),
        0x82 | 0x83 | 0x84 | 0x8B | 0x8F | 0x97 | 0x9D => Layout::Texel(2),
        0x85 | 0x9E => Layout::Texel(4),
        0x86 => Layout::Block(8),
        0x87 | 0x88 => Layout::Block(16),
        _ => return None,
    })
}

/// Whether [`decode`] handles this format byte.
#[must_use]
pub const fn supported(fmt: u32) -> bool {
    layout(fmt).is_some()
}

/// The guest bytes the top level spans.
#[must_use]
pub fn top_level_bytes(fmt: u32, w: u32, h: u32, pitch: u32) -> Option<usize> {
    let (w, h) = (w as usize, h as usize);
    Some(match layout(fmt)? {
        Layout::Block(b) => w.div_ceil(4) * h.div_ceil(4) * b as usize,
        Layout::Texel(bpp) => row_bytes(fmt, w, bpp, pitch) * h,
    })
}

fn row_bytes(fmt: u32, w: usize, bpp: u32, pitch: u32) -> usize {
    let row = w * bpp as usize;
    if fmt & 0x20 != 0 && pitch as usize > row {
        pitch as usize
    } else {
        row
    }
}

/// Morton offset (Perihelion `rsx_swizzle_offset`): the low bits of x and y interleaved while
/// both sides have bits, then the rest of the longer side.
const fn swizzle_offset(mut x: u32, mut y: u32, mut log2w: u32, mut log2h: u32) -> u32 {
    let (mut off, mut shift) = (0, 0);
    while log2w > 0 && log2h > 0 {
        off |= (x & 1) << shift;
        x >>= 1;
        shift += 1;
        off |= (y & 1) << shift;
        y >>= 1;
        shift += 1;
        log2w -= 1;
        log2h -= 1;
    }
    off | ((x | y) << shift)
}

const fn expand5(v: u16) -> u8 {
    let v = (v & 0x1F) as u8;
    (v << 3) | (v >> 2)
}

const fn expand6(v: u16) -> u8 {
    let v = (v & 0x3F) as u8;
    (v << 2) | (v >> 4)
}

const fn expand4(v: u16) -> u8 {
    let v = (v & 0xF) as u8;
    (v << 4) | v
}

/// One guest texel as the sampler's resource components (indexes 0..3 of `component_remap`).
fn texel(base: u32, s: &[u8]) -> [u8; 4] {
    let h = || u16::from_be_bytes([s[0], s[1]]);
    match base {
        0x81 => [s[0], 0, 0, 0],
        0x8B => [s[0], s[1], 0, 0],
        0x82 | 0x9D => {
            let v = h();
            let a = if base == 0x9D || v & 0x8000 != 0 {
                255
            } else {
                0
            };
            [expand5(v >> 10), expand5(v >> 5), expand5(v), a]
        }
        0x83 => {
            let v = h();
            [
                expand4(v >> 8),
                expand4(v >> 4),
                expand4(v),
                expand4(v >> 12),
            ]
        }
        0x84 => {
            let v = h();
            [expand5(v >> 11), expand6(v >> 5), expand5(v), 255]
        }
        0x8F => {
            let v = h();
            [expand6(v >> 10), expand5(v >> 5), expand5(v), 255]
        }
        0x97 => {
            let v = h();
            let a = if v & 1 != 0 { 255 } else { 0 };
            [expand5(v >> 11), expand5(v >> 6), expand5(v >> 1), a]
        }
        0x9E => [s[1], s[2], s[3], 255],
        // 0x85 A8R8G8B8: A, R, G, B in memory.
        _ => [s[1], s[2], s[3], s[0]],
    }
}

/// A DXT colour pair's palette, with DXT1's punch-through black when `c0 <= c1`.
fn palette(b: &[u8], dxt1: bool) -> [[u8; 4]; 4] {
    let c0 = u16::from_le_bytes([b[0], b[1]]);
    let c1 = u16::from_le_bytes([b[2], b[3]]);
    let rgb = |c: u16| [expand5(c >> 11), expand6(c >> 5), expand5(c), 255u8];
    let (p0, p1) = (rgb(c0), rgb(c1));
    let mix = |a: u8, b: u8, wa: u16, wb: u16| {
        ((u16::from(a) * wa + u16::from(b) * wb) / (wa + wb)) as u8
    };
    let lerp = |wa, wb| -> [u8; 4] {
        [
            mix(p0[0], p1[0], wa, wb),
            mix(p0[1], p1[1], wa, wb),
            mix(p0[2], p1[2], wa, wb),
            255,
        ]
    };
    if !dxt1 || c0 > c1 {
        [p0, p1, lerp(2, 1), lerp(1, 2)]
    } else {
        [p0, p1, lerp(1, 1), [0, 0, 0, 0]]
    }
}

/// One 4x4 block to 16 RGBA texels (row-major). `block_bytes` is 8 (DXT1) or 16.
fn block(base: u32, b: &[u8]) -> [[u8; 4]; 16] {
    let (alpha, colour) = if base == 0x86 {
        (None, b)
    } else {
        (Some(&b[..8]), &b[8..16])
    };
    let pal = palette(colour, base == 0x86);
    let idx = u32::from_le_bytes([colour[4], colour[5], colour[6], colour[7]]);
    let mut out = [[0u8; 4]; 16];
    for (i, px) in out.iter_mut().enumerate() {
        *px = pal[((idx >> (2 * i)) & 3) as usize];
    }
    match (base, alpha) {
        (0x87, Some(a)) => {
            let bits = u64::from_le_bytes(a.try_into().unwrap_or([0; 8]));
            for (i, px) in out.iter_mut().enumerate() {
                px[3] = expand4(((bits >> (4 * i)) & 0xF) as u16);
            }
        }
        (0x88, Some(a)) => {
            let (a0, a1) = (u16::from(a[0]), u16::from(a[1]));
            let mut ap = [0u8; 8];
            ap[0] = a[0];
            ap[1] = a[1];
            if a0 > a1 {
                for k in 1..7u16 {
                    ap[usize::from(k) + 1] = (((7 - k) * a0 + k * a1) / 7) as u8;
                }
            } else {
                for k in 1..5u16 {
                    ap[usize::from(k) + 1] = (((5 - k) * a0 + k * a1) / 5) as u8;
                }
                ap[6] = 0;
                ap[7] = 255;
            }
            let mut bits = [0u8; 8];
            bits[..6].copy_from_slice(&a[2..8]);
            let bits = u64::from_le_bytes(bits);
            for (i, px) in out.iter_mut().enumerate() {
                px[3] = ap[((bits >> (3 * i)) & 7) as usize];
            }
        }
        _ => {}
    }
    out
}

/// Decodes a texture's top level to tightly packed RGBA8 rows as the game samples it.
///
/// `pitch` is the TEXTURE_CONTROL3 pitch (0 when unset) and `control1` the TEXTURE_CONTROL1
/// crossbar (0 for identity).
///
/// # Errors
/// When the format isn't one this decodes or `src` is shorter than the level.
pub fn decode(
    fmt: u32,
    w: u32,
    h: u32,
    pitch: u32,
    control1: u32,
    src: &[u8],
) -> Result<Vec<u8>, String> {
    let base = base_format(fmt);
    let lay = layout(fmt).ok_or_else(|| format!("format {:02x} not decoded", fmt & 0xFF))?;
    let need = top_level_bytes(fmt, w, h, pitch).unwrap_or(usize::MAX);
    if src.len() < need {
        return Err(format!("{} bytes, the level needs {need}", src.len()));
    }
    let (wu, hu) = (w as usize, h as usize);
    let mut res = vec![[0u8; 4]; wu * hu];
    match lay {
        Layout::Block(bb) => {
            let bb = bb as usize;
            let bw = wu.div_ceil(4);
            for by in 0..hu.div_ceil(4) {
                for bx in 0..bw {
                    let o = (by * bw + bx) * bb;
                    let px = block(base, &src[o..o + bb]);
                    for (i, p) in px.iter().enumerate() {
                        let (x, y) = (bx * 4 + i % 4, by * 4 + i / 4);
                        if x < wu && y < hu {
                            res[y * wu + x] = *p;
                        }
                    }
                }
            }
        }
        Layout::Texel(bpp) => {
            let swizzled = fmt & 0x20 == 0 && w.is_power_of_two() && h.is_power_of_two();
            let (l2w, l2h) = (w.trailing_zeros(), h.trailing_zeros());
            let row = row_bytes(fmt, wu, bpp, pitch);
            let bpp = bpp as usize;
            for y in 0..hu {
                for x in 0..wu {
                    let o = if swizzled {
                        swizzle_offset(x as u32, y as u32, l2w, l2h) as usize * bpp
                    } else {
                        y * row + x * bpp
                    };
                    res[y * wu + x] = texel(base, &src[o..o + bpp]);
                }
            }
        }
    }
    // The crossbar, A R G B, picks each output from the resource components.
    let map = component_remap(control1, fmt, false);
    let pick = |p: &[u8; 4], s: u8| match s {
        REMAP_ZERO => 0,
        REMAP_ONE => 255,
        s => p[usize::from(s & 3)],
    };
    Ok(res
        .iter()
        .flat_map(|p| {
            [
                pick(p, map[1]),
                pick(p, map[2]),
                pick(p, map[3]),
                pick(p, map[0]),
            ]
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a8r8g8b8_linear_and_swizzled() {
        // 2x2, A R G B per texel.
        let px = [
            [0xFF, 0x10, 0x20, 0x30],
            [0x80, 0x40, 0x50, 0x60],
            [0x00, 0x70, 0x80, 0x90],
            [0x7F, 0xA0, 0xB0, 0xC0],
        ];
        let src: Vec<u8> = px.iter().flatten().copied().collect();
        let want_linear = [
            0x10, 0x20, 0x30, 0xFF, 0x40, 0x50, 0x60, 0x80, 0x70, 0x80, 0x90, 0x00, 0xA0, 0xB0,
            0xC0, 0x7F,
        ];
        assert_eq!(decode(0xA5, 2, 2, 0, 0, &src).unwrap(), want_linear);
        // Swizzled 2x2: memory order (0,0) (1,0) (0,1) (1,1), the same as linear here; a 4x1
        // has no y bits, so also row order. Check a 2x4 where Morton order differs.
        let src: Vec<u8> = (0..8u8).flat_map(|i| [0xFF, i, 0, 0]).collect();
        let out = decode(0x85, 2, 4, 0, 0, &src).unwrap();
        let reds: Vec<u8> = out.chunks(4).map(|p| p[0]).collect();
        // Morton: (x,y) -> x0 | y0<<1 | y1<<2.
        assert_eq!(reds, [0, 1, 2, 3, 4, 5, 6, 7]);
        let src: Vec<u8> = (0..16u8).flat_map(|i| [0xFF, i, 0, 0]).collect();
        let out = decode(0x85, 4, 4, 0, 0, &src).unwrap();
        let reds: Vec<u8> = out.chunks(4).map(|p| p[0]).collect();
        assert_eq!(&reds[..8], &[0, 1, 4, 5, 2, 3, 6, 7]);
    }

    #[test]
    fn dxt1_block() {
        // c0 = pure red (0xF800), c1 = pure blue (0x001F); c0 > c1, so 4-colour mode.
        // Indices: texel i takes i % 4.
        let idx: u32 = (0..16).map(|i| (i % 4) << (2 * i)).sum();
        let mut b = vec![0x00, 0xF8, 0x1F, 0x00];
        b.extend_from_slice(&idx.to_le_bytes());
        let out = decode(0x86, 4, 4, 0, 0, &b).unwrap();
        assert_eq!(&out[0..4], &[255, 0, 0, 255]);
        assert_eq!(&out[4..8], &[0, 0, 255, 255]);
        assert_eq!(&out[8..12], &[170, 0, 85, 255]);
        assert_eq!(&out[12..16], &[85, 0, 170, 255]);
        // c0 <= c1: index 3 is transparent black.
        let mut b = vec![0x1F, 0x00, 0x00, 0xF8];
        b.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        let out = decode(0x86, 4, 4, 0, 0, &b).unwrap();
        assert_eq!(&out[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn dxt5_block() {
        // Alpha endpoints 255 and 0 (8-step), indices: texel 0 -> 0, texel 1 -> 1, texel 2 -> 2.
        let abits: u64 = 1 << 3 | 2 << 6;
        let mut b = vec![255, 0];
        b.extend_from_slice(&abits.to_le_bytes()[..6]);
        // Colour: both endpoints white, index 0.
        b.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]);
        let out = decode(0x88, 4, 4, 0, 0, &b).unwrap();
        assert_eq!(&out[0..4], &[255, 255, 255, 255]);
        assert_eq!(out[7], 0);
        assert_eq!(out[11], (6 * 255 / 7) as u8);
    }

    #[test]
    fn sixteen_bit_and_remap() {
        // R5G6B5 white-ish red: 0xF800 big-endian.
        assert_eq!(
            decode(0xA4, 1, 1, 0, 0, &[0xF8, 0x00]).unwrap(),
            [255, 0, 0, 255]
        );
        // B8 shows its value in R, G and B with alpha one.
        assert_eq!(
            decode(0xA1, 1, 1, 0, 0, &[0x42]).unwrap(),
            [0x42, 0x42, 0x42, 255]
        );
        assert!(decode(0x9A, 1, 1, 0, 0, &[0; 8]).is_err());
        assert!(decode(0x85, 2, 2, 0, 0, &[0; 15]).is_err());
    }
}
