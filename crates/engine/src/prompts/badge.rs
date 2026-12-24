//! The quick select ring's "L1" / "R1" badges with their "1" as a "2": beside the ring sit two
//! HUD pictures (48x44 DXT5). The HUD has no L2/R2 versions; with the layout swapped the ring
//! pages with L2 / R2, so each badge's "1" is redrawn as a "2" taken from the game's own font
//! page (the '2' glyph of the in-game letter font).

use super::{BADGE_BYTES, BADGE_H, BADGE_PITCH, BADGE_W, Two, dxt};

const W: usize = BADGE_W as usize;
const H: usize = BADGE_H as usize;

/// The '2' glyph's coverage at page texel (x, y): alpha times brightness (white letters).
fn glyph_cov(g: &Two, pg: &[u8], x: i32, y: i32) -> f32 {
    if x < g.x || y < g.y || x >= g.x + g.w || y >= g.y + g.h {
        return 0.0;
    }
    let bb = if g.fmt == 0x86 { 8usize } else { 16 };
    let pitch = g.pw as usize / 4 * bb;
    let at = (y / 4) as usize * pitch + (x / 4) as usize * bb;
    let px = if g.fmt == 0x86 {
        dxt::decode1(&pg[at..at + 8])
    } else {
        dxt::decode5(&pg[at..at + 16])
    };
    let q = px[((y & 3) * 4 + (x & 3)) as usize];
    f32::from(q[3]) / 255.0 * f32::from(u16::from(q[0]) + u16::from(q[1]) + u16::from(q[2])) / 765.0
}

/// The badge `tex` with its "1" as the '2' of `pg` (the letter font's page): the new blocks,
/// or None when it doesn't look like a two-character badge; and whether its letter is an "R"
/// (ink in the upper right of its box), once the characters were found.
pub(super) fn redraw(two: &Two, pg: &[u8], tex: &[u8]) -> (Option<Vec<u8>>, Option<bool>) {
    let mut img = [[[0u8; 4]; W]; H];
    for by in 0..H / 4 {
        for bx in 0..W / 4 {
            let at = by * BADGE_PITCH as usize + bx * 16;
            for (i, p) in dxt::decode5(&tex[at..at + 16]).iter().enumerate() {
                img[by * 4 + (i >> 2)][bx * 4 + (i & 3)] = *p;
            }
        }
    }
    // The characters: bright, opaque pixels; the "1" is the rightmost run of columns that hold
    // any, the letter the run before it.
    let ink = |img: &[[[u8; 4]; W]; H], x: i32, y: i32| {
        let q = img[y as usize][x as usize];
        q[3] > 128 && u32::from(q[0]) + u32::from(q[1]) + u32::from(q[2]) > 3 * 170
    };
    let (wi, hi) = (BADGE_W, BADGE_H);
    let mut col = [0i32; W];
    for x in 0..wi {
        for y in 0..hi {
            col[x as usize] += i32::from(ink(&img, x, y));
        }
    }
    let c = |x: i32| col[x as usize];
    let mut x1 = wi - 1;
    while x1 > 0 && c(x1) == 0 {
        x1 -= 1;
    }
    let mut x0 = x1;
    while x0 > 0 && c(x0 - 1) != 0 {
        x0 -= 1;
    }
    let mut lx = x0 - 1;
    while lx > 0 && c(lx) == 0 {
        lx -= 1;
    }
    if x1 - x0 < 1 || lx <= 0 || x0 - lx < 2 {
        return (None, None);
    }
    let right = {
        let mut l0 = lx;
        while l0 > 0 && c(l0 - 1) != 0 {
            l0 -= 1;
        }
        let (mut ly0, mut ly1) = (hi, -1);
        for y in 0..hi {
            for x in l0..=lx {
                if ink(&img, x, y) {
                    ly0 = ly0.min(y);
                    ly1 = ly1.max(y);
                }
            }
        }
        let mut ur = 0;
        for y in ly0..ly0 + (ly1 - ly0) / 3 {
            for x in l0 + (lx - l0 + 1) * 2 / 3..=lx {
                ur += i32::from(ink(&img, x, y));
            }
        }
        ur > 0
    };
    let (mut y0, mut y1) = (hi, -1);
    for y in 0..hi {
        for x in x0..=x1 {
            if ink(&img, x, y) {
                y0 = y0.min(y);
                y1 = y1.max(y);
            }
        }
    }
    if y1 - y0 < 5 {
        return (None, Some(right));
    }
    // The colours: the text's fill (the brightest pixel of the characters), its outline (the
    // darkest opaque pixel round the "1").
    let sum = |q: [u8; 4]| u32::from(q[0]) + u32::from(q[1]) + u32::from(q[2]);
    let (mut fg, mut ol) = ([0u8; 4], [255, 255, 255, 0u8]);
    for y in y0 - 3..=y1 + 3 {
        for x in x0 - 3..=x1 + 3 {
            if y < 0 || y >= hi || x <= lx || x >= wi {
                continue;
            }
            let q = img[y as usize][x as usize];
            if sum(q) > sum(fg) {
                fg = q;
            }
            if q[3] > 128 && sum(q) < sum(ol) {
                ol = q;
            }
        }
    }
    if ol[3] == 0 {
        return (None, Some(right));
    }
    // The badge face, column by column, sampled clear of the characters.
    let ys = if y0 - 5 >= 0 {
        y0 - 5
    } else if y1 + 5 < hi {
        y1 + 5
    } else {
        return (None, Some(right));
    };
    // The glyph's inked box on the page.
    let (mut gx0, mut gx1, mut gy0, mut gy1) = (two.x + two.w, two.x - 1, two.y + two.h, two.y - 1);
    for y in two.y..two.y + two.h {
        for x in two.x..two.x + two.w {
            if glyph_cov(two, pg, x, y) > 0.5 {
                gx0 = gx0.min(x);
                gx1 = gx1.max(x);
                gy0 = gy0.min(y);
                gy1 = gy1.max(y);
            }
        }
    }
    if gx1 <= gx0 || gy1 <= gy0 {
        return (None, Some(right));
    }
    // The "2" starts where the "1" did, so the gap after the letter stays the HUD's own; too
    // wide for the face to its right edge, it is narrowed to fit.
    let sc = (gy1 - gy0 + 1) as f32 / (y1 - y0 + 1) as f32;
    let mut fr = x1; // the face's last opaque column in the digit's rows
    for y in y0..=y1 {
        for x in x1..wi {
            if img[y as usize][x as usize][3] > 128 && x > fr {
                fr = x;
            }
        }
    }
    const OL: i32 = 2; // outline width, as the HUD's own characters
    let left = x0 as f32;
    let room = (fr - 1 - OL) as f32 - left + 1.0;
    let mut w = (gx1 - gx0 + 1) as f32 / sc;
    if w > room && room > 2.0 {
        w = room;
    }
    let scx = (gx1 - gx0 + 1) as f32 / w;
    // Coverage of the "2" over the area it and its outline take.
    let ex0 = if x0 - 3 > lx + OL + 1 {
        x0 - 3
    } else {
        lx + OL + 1
    };
    let ex1 = (wi - 1).min((left + w).ceil() as i32 + OL + 1);
    let mut cov = [[0f32; W]; H];
    for y in y0..=y1 {
        let mut x = left.floor() as i32;
        while x <= (left + w).ceil() as i32 && x < wi {
            let mut cc = 0f32; // 3x3 samples per pixel
            for sy in 0..3 {
                for sx in 0..3 {
                    cc += glyph_cov(
                        two,
                        pg,
                        (gx0 as f32 + (x as f32 - left + (sx as f32 + 0.5) / 3.0) * scx) as i32,
                        (gy0 as f32 + ((y - y0) as f32 + (sy as f32 + 0.5) / 3.0) * sc) as i32,
                    );
                }
            }
            cov[y as usize][x as usize] = cc / 9.0;
            x += 1;
        }
    }
    // Erase the "1" (face colour from the clear row), then outline, then fill.
    for y in y0 - 3..=y1 + 3 {
        for x in ex0..=ex1 {
            if y < 0 || y >= hi {
                continue;
            }
            let mut q = img[ys as usize][x as usize];
            let mut o = 0f32;
            for dy in -OL..=OL {
                for dx in -OL..=OL {
                    let (yy, xx) = (y + dy, x + dx);
                    if yy >= 0 && yy < hi && xx >= 0 && xx < wi && cov[yy as usize][xx as usize] > o
                    {
                        o = cov[yy as usize][xx as usize];
                    }
                }
            }
            o = 1f32.min(o * 1.5);
            for k in 0..4 {
                q[k] =
                    (f32::from(q[k]) + (i32::from(ol[k]) - i32::from(q[k])) as f32 * o + 0.5) as u8;
            }
            let cv = cov[y as usize][x as usize];
            for k in 0..4 {
                q[k] = (f32::from(q[k]) + (i32::from(fg[k]) - i32::from(q[k])) as f32 * cv + 0.5)
                    as u8;
            }
            img[y as usize][x as usize] = q;
        }
    }
    let mut out = vec![0u8; BADGE_BYTES];
    for by in 0..H / 4 {
        for bx in 0..W / 4 {
            let mut px = [[0u8; 4]; 16];
            for (i, p) in px.iter_mut().enumerate() {
                *p = img[by * 4 + (i >> 2)][bx * 4 + (i & 3)];
            }
            out[by * BADGE_PITCH as usize + bx * 16..][..16].copy_from_slice(&dxt::encode5(&px));
        }
    }
    (Some(out), Some(right))
}
