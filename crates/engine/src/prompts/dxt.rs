//! The DXT1 and DXT5 blocks of the game's fonts and HUD pictures: decoded to 16 RGBA pixels
//! (row by row) and, for DXT5, encoded again from them.

pub type Px = [[u8; 4]; 16];

/// RGB565 to 8-bit channels, and the two colours between.
fn colours(c0: i32, c1: i32) -> [[i32; 3]; 4] {
    let rgb = |c: i32| {
        [
            (c >> 11) * 255 / 31,
            ((c >> 5) & 63) * 255 / 63,
            (c & 31) * 255 / 31,
        ]
    };
    let (a, b) = (rgb(c0), rgb(c1));
    let mut cl = [a, b, [0; 3], [0; 3]];
    for k in 0..3 {
        cl[2][k] = (2 * a[k] + b[k]) / 3;
        cl[3][k] = (a[k] + 2 * b[k]) / 3;
    }
    cl
}

fn le16(b: &[u8], at: usize) -> i32 {
    i32::from(b[at]) | i32::from(b[at + 1]) << 8
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// A DXT5 block (16 bytes) as pixels.
#[must_use]
pub fn decode5(b: &[u8]) -> Px {
    let (a0, a1) = (i32::from(b[0]), i32::from(b[1]));
    let mut al = [a0, a1, 0, 0, 0, 0, 0, 0];
    if a0 > a1 {
        for i in 1..7 {
            al[i + 1] = ((7 - i as i32) * a0 + i as i32 * a1) / 7;
        }
    } else {
        for i in 1..5 {
            al[i + 1] = ((5 - i as i32) * a0 + i as i32 * a1) / 5;
        }
        al[6] = 0;
        al[7] = 255;
    }
    let ab = (0..6).fold(0u64, |ab, i| ab | u64::from(b[2 + i]) << (8 * i));
    let cl = colours(le16(b, 8), le16(b, 10));
    let ci = le32(b, 12);
    let mut px = [[0u8; 4]; 16];
    for (i, p) in px.iter_mut().enumerate() {
        let c = cl[(ci >> (2 * i) & 3) as usize];
        *p = [
            c[0] as u8,
            c[1] as u8,
            c[2] as u8,
            al[(ab >> (3 * i) & 7) as usize] as u8,
        ];
    }
    px
}

/// A DXT1 block (8 bytes) as pixels; the fourth colour of a 3-colour block is clear.
#[must_use]
pub fn decode1(b: &[u8]) -> Px {
    let (c0, c1) = (le16(b, 0), le16(b, 2));
    let mut cl = colours(c0, c1);
    if c0 <= c1 {
        for k in 0..3 {
            cl[2][k] = (cl[0][k] + cl[1][k]) / 2;
            cl[3][k] = 0;
        }
    }
    let alpha = [255, 255, 255, if c0 > c1 { 255 } else { 0 }];
    let ci = le32(b, 4);
    let mut px = [[0u8; 4]; 16];
    for (i, p) in px.iter_mut().enumerate() {
        let k = (ci >> (2 * i) & 3) as usize;
        *p = [cl[k][0] as u8, cl[k][1] as u8, cl[k][2] as u8, alpha[k]];
    }
    px
}

fn dist(a: [i32; 3], p: [u8; 4]) -> i32 {
    (0..3).map(|k| (a[k] - i32::from(p[k])).pow(2)).sum()
}

/// Pixels as a DXT5 block: endpoints from the block's extremes (the pictures are black and
/// white with grey edges), the nearest palette entry per pixel.
#[must_use]
pub fn encode5(px: &Px) -> [u8; 16] {
    let mut b = [0u8; 16];
    let amin = px.iter().map(|p| i32::from(p[3])).min().unwrap_or(0);
    let amax = px.iter().map(|p| i32::from(p[3])).max().unwrap_or(0);
    b[0] = amax as u8;
    b[1] = amin as u8;
    let mut al = [amax, amin, 0, 0, 0, 0, 0, 0];
    for i in 1..7 {
        al[i + 1] = ((7 - i as i32) * amax + i as i32 * amin) / 7;
    }
    let mut ab = 0u64;
    for (i, p) in px.iter().enumerate() {
        let a = i32::from(p[3]);
        let mut best = 0;
        if amax > amin {
            for k in 1..8 {
                if (al[k] - a).abs() < (al[best] - a).abs() {
                    best = k;
                }
            }
        }
        ab |= (best as u64) << (3 * i);
    }
    b[2..8].copy_from_slice(&ab.to_le_bytes()[..6]);
    // Colour: the two most distant visible pixels (any pixel if none is).
    let (mut lo, mut hi, mut dmax) = (usize::MAX, usize::MAX, -1);
    for i in 0..16 {
        for j in i..16 {
            if (px[i][3] == 0 || px[j][3] == 0) && amax > 0 {
                continue;
            }
            let d = dist([0, 1, 2].map(|k| i32::from(px[i][k])), px[j]);
            if d > dmax {
                dmax = d;
                lo = i;
                hi = j;
            }
        }
    }
    if lo == usize::MAX {
        (lo, hi) = (0, 0);
    }
    let c565 =
        |p: [u8; 4]| i32::from(p[0] >> 3) << 11 | i32::from(p[1] >> 2) << 5 | i32::from(p[2] >> 3);
    let (c0, c1) = (c565(px[hi]), c565(px[lo]));
    b[8..10].copy_from_slice(&(c0 as u16).to_le_bytes());
    b[10..12].copy_from_slice(&(c1 as u16).to_le_bytes());
    let cl = colours(c0, c1);
    let mut ci = 0u32;
    for (i, p) in px.iter().enumerate() {
        let (mut best, mut bd) = (0, 1 << 30);
        for (k, c) in cl.iter().enumerate() {
            let d = dist(*c, *p);
            if d < bd {
                bd = d;
                best = k;
            }
        }
        ci |= (best as u32) << (2 * i);
    }
    b[12..16].copy_from_slice(&ci.to_le_bytes());
    b
}

/// Pixel (x, y) of a DXT5 picture `pitch` bytes per block row.
#[must_use]
pub fn pixel5(tex: &[u8], pitch: u32, x: i32, y: i32) -> [u8; 4] {
    let at = (y / 4) as usize * pitch as usize + (x / 4) as usize * 16;
    decode5(&tex[at..at + 16])[((y & 3) * 4 + (x & 3)) as usize]
}

/// A DXT5 picture `cols` x `rows` blocks as RGBA (`cols * 4` pixels wide).
pub fn to_rgba(tex: &[u8], pitch: u32, cols: usize, rows: usize, rgba: &mut [u8]) {
    let w = cols * 4;
    for r in 0..rows {
        for c in 0..cols {
            let at = r * pitch as usize + c * 16;
            for (i, p) in decode5(&tex[at..at + 16]).iter().enumerate() {
                let o = 4 * ((r * 4 + i / 4) * w + c * 4 + i % 4);
                rgba[o..o + 4].copy_from_slice(p);
            }
        }
    }
}

/// The blocks of an RGBA picture (`cols * 4` wide) whose columns fall in `c0..c1`, encoded;
/// the others copied from `keep`.
#[allow(
    clippy::too_many_arguments,
    reason = "the C helper's shape: a picture, its block grid and the columns to encode"
)]
pub fn from_rgba(
    rgba: &[u8],
    cols: usize,
    rows: usize,
    pitch: u32,
    c0: usize,
    c1: usize,
    keep: &[u8],
    out: &mut [u8],
) {
    let w = cols * 4;
    for r in 0..rows {
        for c in 0..cols {
            let at = r * pitch as usize + c * 16;
            if c < c0 || c >= c1 {
                out[at..at + 16].copy_from_slice(&keep[at..at + 16]);
                continue;
            }
            let mut px = [[0u8; 4]; 16];
            for (i, p) in px.iter_mut().enumerate() {
                let o = 4 * ((r * 4 + i / 4) * w + c * 4 + i % 4);
                p.copy_from_slice(&rgba[o..o + 4]);
            }
            out[at..at + 16].copy_from_slice(&encode5(&px));
        }
    }
}
