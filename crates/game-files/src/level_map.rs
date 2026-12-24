//! The companion's level maps: the navigation polygons of a level's region.dat (centre and
//! radius, from `level_cached.psarc`), fitted to a square up to 1024 px and coloured by height.
//! The launcher draws the circles. Ported from the launcher's LevelMap.java.

use std::path::Path;

use crate::font::section;
use crate::psarc::Psarc;
use crate::{Result, be32, invalid};

const MAX_SIDE: f32 = 1024.0;
const LOW: u32 = 0xFF2A_3F78;
const HIGH: u32 = 0xFF8C_C4EE;
pub const EDGE: u32 = 0xFF10_1A30;

/// A map to draw: `circles` in drawing order (lowest first), in bitmap pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Map {
    pub x0: f32,
    pub z0: f32,
    pub scale: f32,
    pub width: u32,
    pub height: u32,
    /// (x, y, radius, fill colour).
    pub circles: Vec<(f32, f32, f32, u32)>,
}

pub fn load(game_root: &Path, folder: &str) -> Result<Map> {
    let p = Psarc::open(&game_root.join(format!(
        "PS3_GAME/USRDIR/packed/levels/{folder}/level_cached.psarc"
    )))?;
    let d = p
        .read_named(&format!("/built/levels/{folder}/default/region.dat"))?
        .ok_or_else(|| invalid(format!("{folder} has no region.dat")))?;
    from_region(&d).map_err(|e| invalid(format!("{folder}: {e}")))
}

pub fn from_region(d: &[u8]) -> Result<Map> {
    let s = section(d, 0x19500)
        .filter(|s| s.1 >= 48 && s.2 != 0)
        .ok_or_else(|| invalid("no navigation polygons"))?;
    let f = |o: usize| f32::from_bits(be32(d, o));
    // The count is the file's (24 bits): at most what the data holds.
    let mut points = Vec::with_capacity(s.2.min(d.len().saturating_sub(s.0) / s.1));
    let (mut min_x, mut max_x, mut min_z, mut max_z) = (f32::MAX, -f32::MAX, f32::MAX, -f32::MAX);
    for i in 0..s.2 {
        let o = s.0 + i * s.1;
        if o + 48 > d.len() {
            break;
        }
        let (x, y, z, r) = (f(o + 32), f(o + 36), f(o + 40), f(o + 44));
        let r = if x.abs() < 1e5 && z.abs() < 1e5 && r > 0.0 && r < 1e3 {
            r
        } else {
            0.0
        };
        if r > 0.0 {
            min_x = min_x.min(x - r);
            max_x = max_x.max(x + r);
            min_z = min_z.min(z - r);
            max_z = max_z.max(z + r);
        }
        points.push((x, y, z, r));
    }
    if !(max_x > min_x && max_z > min_z) {
        return Err(invalid("empty map"));
    }
    let pad = 4.0;
    let scale = MAX_SIDE / (max_x - min_x + 2.0 * pad).max(max_z - min_z + 2.0 * pad);
    let (x0, z0) = (min_x - pad, min_z - pad);
    let mut order: Vec<usize> = (0..points.len()).collect();
    order.sort_by(|&a, &b| points[a].1.total_cmp(&points[b].1));
    let n = order.len();
    let lo = points[order[(n - 1).min(n / 50)]].1;
    let hi = points[order[(n - 1).saturating_sub(n / 50)]].1;
    let circles = order
        .iter()
        .map(|&k| points[k])
        .filter(|p| p.3 > 0.0)
        .map(|(x, y, z, r)| {
            let t = if hi > lo {
                ((y - lo) / (hi - lo)).clamp(0.0, 1.0)
            } else {
                0.5
            };
            (
                (x - x0) * scale,
                (z - z0) * scale,
                r * scale,
                mix(LOW, HIGH, t),
            )
        })
        .collect();
    Ok(Map {
        x0,
        z0,
        scale,
        width: (((max_x - min_x + 2.0 * pad) * scale).round() as u32).max(1),
        height: (((max_z - min_z + 2.0 * pad) * scale).round() as u32).max(1),
        circles,
    })
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = ((a >> s & 0xFF) as f32, (b >> s & 0xFF) as f32);
        ((x + (y - x) * t).round() as u32) << s
    };
    0xFF00_0000 | ch(16) | ch(8) | ch(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_circles_and_colours_by_height() {
        let n = 3usize;
        let mut d = vec![0u8; 0x40 + n * 48];
        d[8..12].copy_from_slice(&1u32.to_be_bytes());
        d[0x20..0x24].copy_from_slice(&0x19500u32.to_be_bytes());
        d[0x24..0x28].copy_from_slice(&0x40u32.to_be_bytes());
        d[0x28..0x2C].copy_from_slice(&(n as u32).to_be_bytes());
        d[0x2C..0x30].copy_from_slice(&48u32.to_be_bytes());
        for (i, (x, y, z, r)) in [
            (0.0f32, 0.0f32, 0.0f32, 5.0f32),
            (10.0, 5.0, 10.0, 5.0),
            (20.0, 10.0, 0.0, 5.0),
        ]
        .iter()
        .enumerate()
        {
            let o = 0x40 + i * 48;
            for (k, v) in [x, y, z, r].iter().enumerate() {
                d[o + 32 + k * 4..o + 36 + k * 4].copy_from_slice(&v.to_bits().to_be_bytes());
            }
        }
        let m = from_region(&d).unwrap();
        assert_eq!(m.circles.len(), 3);
        assert_eq!(m.width.max(m.height), 1024);
        assert_eq!(m.circles[0].3, LOW);
        assert_eq!(m.circles[2].3, HIGH);
    }
}
