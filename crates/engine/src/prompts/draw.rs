//! What the prompts draw: keycaps in a small bitmap alphabet of their own and the controllers'
//! pictures ([`super::icons`]), as RGBA or into a glyph's DXT5 blocks. No game textures are
//! distributed; the game's own blocks are kept to put back.
//!
//! The arithmetic is single-precision and in the order the C++ prompts did it, so the pictures
//! come out the same, pixel for pixel (the tests compare them).

use super::dxt;
use super::icons::ICONS;
use std::sync::OnceLock;

/// How a drawn button looks: the label's colour, and round (a face button) or a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub ink: [u8; 3],
    pub round: bool,
}

pub const KEY: Style = Style {
    ink: [255, 255, 255],
    round: false,
};

/// A label as the C did it: at most 7 bytes.
#[must_use]
pub fn label(s: &str) -> String {
    let mut n = s.len().min(7);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s[..n].to_string()
}

/// Five-bit rows of the alphabet every label uses.
#[must_use]
pub fn letter(ch: u8, row: usize) -> u8 {
    const FONT: [(u8, [u8; 7]); 49] = [
        (b'A', [14, 17, 17, 31, 17, 17, 17]),
        (b'B', [30, 17, 17, 30, 17, 17, 30]),
        (b'C', [14, 17, 16, 16, 16, 17, 14]),
        (b'D', [30, 17, 17, 17, 17, 17, 30]),
        (b'E', [31, 16, 16, 30, 16, 16, 31]),
        (b'F', [31, 16, 16, 30, 16, 16, 16]),
        (b'G', [14, 17, 16, 23, 17, 17, 15]),
        (b'H', [17, 17, 17, 31, 17, 17, 17]),
        (b'I', [31, 4, 4, 4, 4, 4, 31]),
        (b'J', [7, 2, 2, 2, 18, 18, 12]),
        (b'K', [17, 18, 20, 24, 20, 18, 17]),
        (b'L', [16, 16, 16, 16, 16, 16, 31]),
        (b'M', [17, 27, 21, 21, 17, 17, 17]),
        (b'N', [17, 25, 25, 21, 19, 19, 17]),
        (b'O', [14, 17, 17, 17, 17, 17, 14]),
        (b'P', [30, 17, 17, 30, 16, 16, 16]),
        (b'Q', [14, 17, 17, 17, 21, 18, 13]),
        (b'R', [30, 17, 17, 30, 20, 18, 17]),
        (b'S', [15, 16, 16, 14, 1, 1, 30]),
        (b'T', [31, 4, 4, 4, 4, 4, 4]),
        (b'U', [17, 17, 17, 17, 17, 17, 14]),
        (b'V', [17, 17, 17, 17, 17, 10, 4]),
        (b'W', [17, 17, 17, 21, 21, 21, 10]),
        (b'X', [17, 17, 10, 4, 10, 17, 17]),
        (b'Z', [31, 1, 2, 4, 8, 16, 31]),
        (b'Y', [17, 17, 10, 4, 4, 4, 4]),
        (b'1', [4, 12, 4, 4, 4, 4, 14]),
        (b'2', [14, 17, 1, 2, 4, 8, 31]),
        (b'3', [30, 1, 1, 14, 1, 1, 30]),
        (b'4', [2, 6, 10, 18, 31, 2, 2]),
        (b'0', [14, 17, 19, 21, 25, 17, 14]),
        (b'5', [31, 16, 16, 30, 1, 1, 30]),
        (b'6', [14, 16, 16, 30, 17, 17, 14]),
        (b'7', [31, 1, 2, 4, 8, 8, 8]),
        (b'8', [14, 17, 17, 14, 17, 17, 14]),
        (b'9', [14, 17, 17, 15, 1, 1, 14]),
        // The punctuation keys (SDL names them by the character).
        (b'[', [14, 8, 8, 8, 8, 8, 14]),
        (b']', [14, 2, 2, 2, 2, 2, 14]),
        (b';', [0, 4, 4, 0, 4, 4, 8]),
        (b'\'', [4, 4, 8, 0, 0, 0, 0]),
        (b',', [0, 0, 0, 0, 4, 4, 8]),
        (b'.', [0, 0, 0, 0, 0, 12, 12]),
        (b'/', [1, 1, 2, 4, 8, 16, 16]),
        (b'\\', [16, 16, 8, 4, 2, 1, 1]),
        (b'-', [0, 0, 0, 31, 0, 0, 0]),
        (b'=', [0, 0, 31, 0, 31, 0, 0]),
        (b'`', [8, 4, 2, 0, 0, 0, 0]),
        (b'+', [0, 4, 4, 31, 4, 4, 0]),
        (b'*', [0, 21, 14, 31, 14, 21, 0]),
    ];
    const UNKNOWN: [u8; 7] = [14, 17, 1, 2, 4, 0, 4];
    FONT.iter()
        .find(|(c, _)| *c == ch)
        .map_or(UNKNOWN[row], |(_, rows)| rows[row])
}

#[must_use]
pub const fn has_letter(ch: u8) -> bool {
    ch.is_ascii_uppercase()
        || ch.is_ascii_digit()
        || matches!(
            ch,
            b'[' | b']'
                | b';'
                | b'\''
                | b','
                | b'.'
                | b'/'
                | b'\\'
                | b'-'
                | b'='
                | b'`'
                | b'+'
                | b'*'
        )
}

/// Whether label `s` has ink at text texel (tx, ty) (6 texels a letter, 7 rows).
fn ink_at(s: &[u8], tx: i32, ty: i32) -> bool {
    ty < 7
        && ((tx / 6) as usize) < s.len()
        && tx % 6 < 5
        && letter(s[(tx / 6) as usize], ty as usize) & (16 >> (tx % 6)) != 0
}

/// A label that is a picture: "\x01" then 1 + its index, so comparing labels notices a picture
/// changing like a name changing.
#[must_use]
pub fn icon_label(id: usize) -> String {
    let id = u8::try_from(1 + id).unwrap_or(0);
    String::from_utf8(vec![1, id]).unwrap_or_default()
}

#[must_use]
pub fn label_icon(label: &str) -> Option<usize> {
    match label.as_bytes() {
        [1, id, ..] => Some(usize::from(*id) - 1),
        _ => None,
    }
}

/// For the logs: the label, or "picture N".
#[must_use]
pub fn label_text(label: &str) -> String {
    label_icon(label).map_or_else(|| label.to_string(), |id| format!("picture {id}"))
}

/// Picture `id` decoded to RGBA, once.
#[must_use]
pub fn icon_pixels(id: usize) -> &'static [u8] {
    static CACHE: [OnceLock<Vec<u8>>; ICONS.len()] = [const { OnceLock::new() }; ICONS.len()];
    CACHE[id].get_or_init(|| {
        let ic = &ICONS[id];
        let n = usize::from(ic.w) * usize::from(ic.h);
        let mut p = Vec::with_capacity(n * 4);
        for run in ic.runs.as_chunks::<2>().0 {
            let c = &ic.palette[usize::from(run[1]) * 4..][..4];
            for _ in 0..run[0] {
                if p.len() < n * 4 {
                    p.extend_from_slice(c);
                }
            }
        }
        p.resize(n * 4, 0);
        p
    })
}

/// Picture `id` as a `w` x `h` RGBA picture: as large as fits, centred, each pixel the average
/// of the picture over it (alpha-weighted); clear around.
pub fn icon_rgba(id: usize, w: i32, h: i32, rgba: &mut [u8]) {
    rgba[..(w * h * 4) as usize].fill(0);
    let src = icon_pixels(id);
    let ic = &ICONS[id];
    let (iw, ih) = (i32::from(ic.w), i32::from(ic.h));
    let side = w.min(h) as f32 * 0.96f32;
    let s = f32::from(ic.w) / side;
    let (ox, oy) = ((w as f32 - side) / 2.0, (h as f32 - side) / 2.0);
    let area = s * s;
    for y in 0..h {
        for x in 0..w {
            let (u0, v0) = ((x as f32 - ox) * s, (y as f32 - oy) * s);
            let (u1, v1) = (u0 + s, v0 + s);
            let mut acc = [0f32; 4];
            for v in 0.max(v0.floor() as i32)..ih.min(v1.ceil() as i32) {
                for u in 0.max(u0.floor() as i32)..iw.min(u1.ceil() as i32) {
                    let cw = u1.min(u as f32 + 1.0) - u0.max(u as f32);
                    let ch = v1.min(v as f32 + 1.0) - v0.max(v as f32);
                    if cw <= 0.0 || ch <= 0.0 {
                        continue;
                    }
                    let q = &src[((v * iw + u) * 4) as usize..][..4];
                    let a = cw * ch * f32::from(q[3]) / 255.0;
                    for k in 0..3 {
                        acc[k] += f32::from(q[k]) * a;
                    }
                    acc[3] += a;
                }
            }
            if acc[3] <= 0.0 {
                continue;
            }
            let p = &mut rgba[((y * w + x) * 4) as usize..][..4];
            for k in 0..3 {
                p[k] = 255f32.min(acc[k] / acc[3] + 0.5) as u8;
            }
            p[3] = 255f32.min(acc[3] / area * 255.0 + 0.5) as u8;
        }
    }
}

/// A key drawn into a `w` x `h` RGBA picture: a rounded dark key with a light rim, the label
/// in the alphabet above, centred and as large as fits; 4x4 samples per pixel for smooth edges;
/// clear outside the key. A picture label draws the picture.
pub fn keycap_rgba(w: i32, h: i32, label: &str, rgba: &mut [u8], st: Style) {
    if let Some(id) = label_icon(label) {
        icon_rgba(id, w, h, rgba);
        return;
    }
    let s = label.as_bytes();
    let len = s.len() as i32;
    let letters_w = if len > 0 { len * 6 - 1 } else { 1 };
    let m = 1f32.max(w.min(h) as f32 * 0.04);
    let (x0, y0, x1, y1) = (m, m, w as f32 - m, h as f32 - m);
    let r = if st.round {
        (x1 - x0).min(y1 - y0) * 0.5
    } else {
        (x1 - x0).min(y1 - y0) * 0.22
    };
    let rim = 1f32.max(w.min(h) as f32 * 0.06);
    let mut tw = (x1 - x0) - 2.0 * rim - 2.0 * 1f32.max(w as f32 * 0.06);
    let mut th = (y1 - y0) - 2.0 * rim - 2.0 * 1f32.max(h as f32 * 0.12);
    if st.round {
        tw *= 0.7;
        th *= 0.7;
    }
    let scale = 0.5f32.max((tw / letters_w as f32).min(th / 7.0));
    let lx = (w as f32 - letters_w as f32 * scale) / 2.0;
    let ly = (h as f32 - 7.0 * scale) / 2.0;
    let inside = |x: f32, y: f32, inset: f32| {
        let (ax, ay, bx, by) = (x0 + inset, y0 + inset, x1 - inset, y1 - inset);
        let rr = 0f32.max(r - inset);
        if x < ax || y < ay || x > bx || y > by {
            return false;
        }
        let cx = if x < ax + rr {
            ax + rr
        } else if x > bx - rr {
            bx - rr
        } else {
            x
        };
        let cy = if y < ay + rr {
            ay + rr
        } else if y > by - rr {
            by - rr
        } else {
            y
        };
        (x - cx) * (x - cx) + (y - cy) * (y - cy) <= rr * rr
    };
    let lit = st.ink.map(|c| f32::from(c.min(245)));
    for y in 0..h {
        for x in 0..w {
            let (mut a, mut lum) = (0f32, [0f32; 3]);
            for sm in 0..16 {
                let sx = x as f32 + ((sm % 4) as f32 + 0.5) / 4.0;
                let sy = y as f32 + ((sm / 4) as f32 + 0.5) / 4.0;
                if !inside(sx, sy, 0.0) {
                    continue;
                }
                a += 1.0;
                let mut ink = !inside(sx, sy, rim);
                if !ink && sx >= lx && sy >= ly {
                    ink = ink_at(s, ((sx - lx) / scale) as i32, ((sy - ly) / scale) as i32);
                }
                for k in 0..3 {
                    lum[k] += if ink { lit[k] } else { 28.0 };
                }
            }
            let p = &mut rgba[(4 * (y * w + x)) as usize..][..4];
            for k in 0..3 {
                p[k] = if a != 0.0 { (lum[k] / a) as u8 } else { 0 };
            }
            p[3] = (a * 255.0 / 16.0) as u8;
        }
    }
}

/// Where a glyph sits in its page: its texels and the DXT blocks that hold them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub bx: i32,
    pub by: i32,
    pub cols: i32,
    pub rows: i32,
}

impl Rect {
    #[must_use]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        let (bx, by) = (x / 4, y / 4);
        Self {
            x,
            y,
            w,
            h,
            bx,
            by,
            cols: (x + w + 3) / 4 - bx,
            rows: (y + h + 3) / 4 - by,
        }
    }

    #[must_use]
    pub const fn bytes(&self) -> usize {
        (self.cols * self.rows * 16) as usize
    }
}

/// Glyph `g`'s blocks (`blocks`, the game's picture going in) with `label` drawn over the
/// glyph's texels: a picture (clear around it), or a key (a round face button's label inside
/// its circle).
pub fn make(g: &Rect, blocks: &mut [u8], label: &str, st: Style) {
    let each = |blocks: &mut [u8], f: &mut dyn FnMut(i32, i32, &mut [u8; 4])| {
        for row in 0..g.rows {
            for col in 0..g.cols {
                let at = ((row * g.cols + col) * 16) as usize;
                let mut px = dxt::decode5(&blocks[at..at + 16]);
                for (i, p) in px.iter_mut().enumerate() {
                    let i = i as i32;
                    let x = (g.bx + col) * 4 + i % 4 - g.x;
                    let y = (g.by + row) * 4 + i / 4 - g.y;
                    if x < 0 || x >= g.w || y < 0 || y >= g.h {
                        continue;
                    }
                    f(x, y, p);
                }
                blocks[at..at + 16].copy_from_slice(&dxt::encode5(&px));
            }
        }
    };
    if let Some(id) = label_icon(label) {
        if g.w > 256 || g.h > 256 {
            return;
        }
        let mut pic = vec![0u8; (g.w * g.h * 4) as usize];
        icon_rgba(id, g.w, g.h, &mut pic);
        each(blocks, &mut |x, y, p| {
            p.copy_from_slice(&pic[((y * g.w + x) * 4) as usize..][..4])
        });
        return;
    }
    let s = label.as_bytes();
    let len = s.len() as i32;
    let letters_w = if len > 0 { len * 6 - 1 } else { 1 };
    let bx = if st.round { 0.62f32 } else { 1.0 };
    let scale = ((g.w as f32 * bx - 8.0) / letters_w as f32).min((g.h as f32 * bx - 8.0) / 7.0);
    let left = (g.w as f32 - letters_w as f32 * scale) / 2.0;
    let top = (g.h as f32 - 7.0 * scale) / 2.0;
    let (cx, cy) = (g.w as f32 / 2.0, g.h as f32 / 2.0);
    let rad = g.w.min(g.h) as f32 / 2.0 - 0.5;
    each(blocks, &mut |x, y, p| {
        let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
        let d = (dx * dx + dy * dy).sqrt();
        if st.round && d > rad {
            *p = [0; 4];
            return;
        }
        let edge = if st.round {
            d > rad - 2.0
        } else {
            x < 2 || y < 2 || x >= g.w - 2 || y >= g.h - 2
        };
        let fx = x as f32;
        let fy = y as f32;
        // A glyph too small for letters has none.
        let ink = scale > 0.0
            && fx >= left
            && fy >= top
            && ink_at(s, ((fx - left) / scale) as i32, ((fy - top) / scale) as i32);
        for k in 0..3 {
            p[k] = if ink {
                st.ink[k]
            } else if edge {
                if st.round { st.ink[k] } else { 255 }
            } else {
                20
            };
        }
        p[3] = 255;
    });
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// FNV-1a, as the C++ goldens hashed their outputs.
    pub fn fnv(h: u64, b: &[u8]) -> u64 {
        b.iter().fold(h, |h, &x| {
            (h ^ u64::from(x)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    }
    pub const FNV0: u64 = 0xcbf2_9ce4_8422_2325;

    /// Every picture decoded, as the C++ decoded controller_icons.h.
    #[test]
    fn pictures_decode_as_the_cpp_did() {
        let h = (0..ICONS.len()).fold(FNV0, |h, id| fnv(h, icon_pixels(id)));
        assert_eq!(h, 0xc6c3_f8bd_e2d9_80ee);
    }

    #[test]
    fn pictures_scale_as_the_cpp_did() {
        let mut img = vec![0u8; 256 * 256 * 4];
        let mut h = FNV0;
        for id in 0..ICONS.len() {
            for s in [52, 40, 23] {
                let ph = s * 3 / 4 + 7;
                icon_rgba(id, s, ph, &mut img);
                h = fnv(h, &img[..(s * ph * 4) as usize]);
            }
        }
        assert_eq!(h, 0xc8ff_c1c8_b246_fdac);
    }

    /// A glyph of a few texels made the letters' size negative, and the first one's row -1.
    #[test]
    fn a_glyph_too_small_for_letters_is_a_blank_key() {
        for style in [KEY, Style { round: true, ..KEY }] {
            for size in 1..=16 {
                let g = Rect::new(0, 0, size, size);
                let mut blocks = vec![0u8; (g.rows * g.cols * 16) as usize];
                make(&g, &mut blocks, "E", style);
            }
        }
    }

    #[test]
    fn keycaps_draw_as_the_cpp_did() {
        let labels = [
            "", "E", "SPC", "SHIFT", "WASD", "RSHFT", "KPENT", ",", "[];'", "-=`+*", "LB", "ZR",
            "\x01\x05", "\x01\x31", "a?",
        ];
        let styles = [
            KEY,
            Style {
                ink: [200, 40, 60],
                round: true,
            },
            Style {
                ink: [250, 250, 250],
                round: true,
            },
        ];
        let mut img = vec![0u8; 256 * 256 * 4];
        let mut h = FNV0;
        for l in labels {
            for st in styles {
                for (w, ht) in [(52, 52), (87, 52), (48, 44), (30, 17)] {
                    keycap_rgba(w, ht, l, &mut img, st);
                    h = fnv(h, &img[..(w * ht * 4) as usize]);
                }
            }
        }
        assert_eq!(h, 0x3377_3ae2_489d_19e9);
    }
}
