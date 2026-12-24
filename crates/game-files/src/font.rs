//! The game's button icons (the font's private-use glyphs U+E001-E01F) and the weapon icons,
//! decoded from DXT1/DXT3/DXT5 texture pages in `global_cached.psarc`. Ported from the launcher's
//! GlyphCore.java.

use std::collections::BTreeMap;
use std::path::Path;

use crate::psarc::Psarc;
use crate::{Result, be16, be32, invalid};

pub const FONT: &str = "/built/tuids/947/947468b6d1bfbc96/";
pub const ARCHIVE: &str = "PS3_GAME/USRDIR/packed/game/global_cached.psarc";

/// A decoded picture, 0xAARRGGBB per pixel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub argb: Vec<u32>,
}

/// A section of an Insomniac asset file by its id: (offset, stride or size, count).
#[must_use]
pub fn section(d: &[u8], id: u32) -> Option<(usize, usize, usize)> {
    if d.len() < 12 {
        return None;
    }
    let n = be32(d, 8) as usize;
    (0..n)
        .map(|i| 0x20 + i * 16)
        .take_while(|&o| o + 16 <= d.len())
        .find_map(|o| {
            (be32(d, o) == id).then(|| {
                (
                    be32(d, o + 4) as usize,
                    be32(d, o + 12) as usize,
                    (be32(d, o + 8) & 0xFF_FFFF) as usize,
                )
            })
        })
}

fn read(p: &Psarc, name: &str) -> Result<Vec<u8>> {
    p.read_named(name)?
        .ok_or_else(|| invalid("the game's font was not found in global_cached.psarc"))
}

/// Every button glyph in the game's font, by code point.
pub fn extract(game_root: &Path) -> Result<BTreeMap<u32, Image>> {
    let p = Psarc::open(&game_root.join(ARCHIVE))?;
    let font = read(&p, &format!("{FONT}font.dat"))?;
    let header = read(&p, &format!("{FONT}font_header.dat"))?;
    let texel = read(&p, &format!("{FONT}font_texel.dat"))?;
    let (Some(g), Some(t)) = (section(&font, 0x29400), section(&header, 0x5200)) else {
        return Err(invalid("unexpected font layout"));
    };
    let tex_base = section(&texel, 0x5300).map_or(0, |s| s.0);
    let mut pages: BTreeMap<usize, Image> = BTreeMap::new();
    let mut out = BTreeMap::new();
    for i in 0..g.1 / 16 {
        let r = g.0 + i * 16;
        if r + 16 > font.len() {
            break;
        }
        let cp = be16(&font, r);
        if !(0xE001..=0xE01F).contains(&cp) {
            continue;
        }
        let (x, y, page) = (
            be16(&font, r + 2) as usize,
            be16(&font, r + 4) as usize,
            be16(&font, r + 6) as usize,
        );
        let (w, h) = (usize::from(font[r + 10]), usize::from(font[r + 11]));
        if w == 0 || h == 0 || page >= t.2 {
            continue;
        }
        let pg = match pages.entry(page) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(decode_page(&header, t.0 + page * 0x20, &texel, tex_base)?)
            }
        };
        let mut im = Image {
            w,
            h,
            argb: vec![0; w * h],
        };
        for yy in 0..h {
            for xx in 0..w {
                let (sx, sy) = (x + xx, y + yy);
                if sx < pg.w && sy < pg.h {
                    im.argb[yy * w + xx] = pg.argb[sy * pg.w + sx];
                }
            }
        }
        out.insert(cp, im);
    }
    if out.is_empty() {
        return Err(invalid("no button glyphs in the font"));
    }
    Ok(out)
}

/// The weapon icons: one picture per row of the icon pack's texture table, None past its end.
pub fn weapon_icons(game_root: &Path, pack: &str, rows: &[usize]) -> Result<Vec<Option<Image>>> {
    let p = Psarc::open(&game_root.join(ARCHIVE))?;
    let header = p.read_named(&format!("{pack}header.dat"))?;
    let texel = p.read_named(&format!("{pack}texel.dat"))?;
    let (Some(header), Some(texel)) = (header, texel) else {
        return Err(invalid("the game's icons were not found in global_cached"));
    };
    let (Some(table), Some(pages)) = (section(&header, 0x5200), section(&texel, 0x5300)) else {
        return Err(invalid("unexpected icon layout"));
    };
    rows.iter()
        .map(|&row| {
            if row >= table.2 {
                Ok(None)
            } else {
                decode_page(&header, table.0 + row * 0x20, &texel, pages.0).map(Some)
            }
        })
        .collect()
}

/// One texture page (a 0x20-byte row of the header) from the texel data: DXT1 (0x86), DXT3
/// (0x87) or DXT5 (0x88).
pub fn decode_page(hdr: &[u8], row: usize, texel: &[u8], tex_base: usize) -> Result<Image> {
    if row + 0x20 > hdr.len() {
        return Err(invalid("font page outside its file"));
    }
    let off = tex_base + be32(hdr, row) as usize;
    let fmt = hdr[row + 6] & 0x9F;
    let (w, h) = (
        be16(hdr, row + 0x18) as usize,
        be16(hdr, row + 0x1A) as usize,
    );
    let bs = if fmt == 0x86 { 8 } else { 16 };
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return Err(invalid("bad font page size"));
    }
    if off + w.div_ceil(4) * h.div_ceil(4) * bs > texel.len() {
        return Err(invalid("font page outside its file"));
    }
    let mut im = Image {
        w,
        h,
        argb: vec![0; w * h],
    };
    let mut p = off;
    let mut col = [0u32; 4];
    let mut al = [0u32; 8];
    for by in 0..h.div_ceil(4) {
        for bx in 0..w.div_ceil(4) {
            let cb = if bs == 16 { p + 8 } else { p };
            let mut alpha_bits = 0u64;
            if fmt == 0x88 {
                // DXT5: interpolated alpha.
                let (a0, a1) = (u32::from(texel[p]), u32::from(texel[p + 1]));
                for k in 0..6 {
                    alpha_bits |= u64::from(texel[p + 2 + k]) << (8 * k);
                }
                al[0] = a0;
                al[1] = a1;
                if a0 > a1 {
                    for k in 1..7 {
                        al[k + 1] = (a0 * (7 - k as u32) + a1 * k as u32) / 7;
                    }
                } else {
                    for k in 1..5 {
                        al[k + 1] = (a0 * (5 - k as u32) + a1 * k as u32) / 5;
                    }
                    al[6] = 0;
                    al[7] = 255;
                }
            }
            let c0 = u32::from(u16::from_le_bytes([texel[cb], texel[cb + 1]]));
            let c1 = u32::from(u16::from_le_bytes([texel[cb + 2], texel[cb + 3]]));
            let bits =
                u32::from_le_bytes([texel[cb + 4], texel[cb + 5], texel[cb + 6], texel[cb + 7]]);
            col[0] = rgb565(c0);
            col[1] = rgb565(c1);
            if bs == 16 || c0 > c1 {
                col[2] = mix(col[0], col[1], 2, 1, 3);
                col[3] = mix(col[0], col[1], 1, 2, 3);
            } else {
                col[2] = mix(col[0], col[1], 1, 1, 2);
                col[3] = 0;
            }
            for k in 0..16 {
                let (x, y) = (bx * 4 + (k & 3), by * 4 + (k >> 2));
                if x >= w || y >= h {
                    continue;
                }
                let ci = (bits >> (2 * k) & 3) as usize;
                let a = match fmt {
                    0x88 => al[(alpha_bits >> (3 * k) & 7) as usize],
                    0x87 => u32::from(texel[p + k / 2] >> (4 * (k & 1)) & 15) * 17,
                    _ if bs == 8 && c0 <= c1 && ci == 3 => 0,
                    _ => 255,
                };
                im.argb[y * w + x] = a << 24 | (col[ci] & 0xFF_FFFF);
            }
            p += bs;
        }
    }
    Ok(im)
}

const fn rgb565(c: u32) -> u32 {
    let r = (c >> 11 & 31) * 255 / 31;
    let g = (c >> 5 & 63) * 255 / 63;
    let b = (c & 31) * 255 / 31;
    0xFF00_0000 | r << 16 | g << 8 | b
}

const fn mix(a: u32, b: u32, wa: u32, wb: u32, d: u32) -> u32 {
    let r = ((a >> 16 & 255) * wa + (b >> 16 & 255) * wb) / d;
    let g = ((a >> 8 & 255) * wa + (b >> 8 & 255) * wb) / d;
    let bl = ((a & 255) * wa + (b & 255) * wb) / d;
    0xFF00_0000 | r << 16 | g << 8 | bl
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_a_dxt1_block() {
        // One 4x4 DXT1 page: color0 white, color1 black, every pixel index 1 (black).
        let mut hdr = vec![0u8; 0x20];
        hdr[6] = 0x86;
        hdr[0x18..0x1A].copy_from_slice(&4u16.to_be_bytes());
        hdr[0x1A..0x1C].copy_from_slice(&4u16.to_be_bytes());
        let texel = [0xFF, 0xFF, 0x00, 0x00, 0x55, 0x55, 0x55, 0x55];
        let im = decode_page(&hdr, 0, &texel, 0).unwrap();
        assert_eq!((im.w, im.h), (4, 4));
        assert!(im.argb.iter().all(|&c| c == 0xFF00_0000));
        assert!(decode_page(&hdr, 0, &texel[..4], 0).is_err());
    }

    #[test]
    fn finds_a_section() {
        let mut d = vec![0u8; 0x30];
        d[8..12].copy_from_slice(&1u32.to_be_bytes());
        d[0x20..0x24].copy_from_slice(&0x5200u32.to_be_bytes());
        d[0x24..0x28].copy_from_slice(&0x40u32.to_be_bytes());
        d[0x28..0x2C].copy_from_slice(&0x0300_0005u32.to_be_bytes());
        d[0x2C..0x30].copy_from_slice(&0x20u32.to_be_bytes());
        assert_eq!(section(&d, 0x5200), Some((0x40, 0x20, 5)));
        assert_eq!(section(&d, 0x5300), None);
    }
}
