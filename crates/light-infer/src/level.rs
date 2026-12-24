//! A level's baked lightmaps, read statically from its game files
//! (`PS3_GAME/USRDIR/packed/levels/<folder>/level_cached.psarc`).
//!
//! The files are Insomniac's IGHW containers: a header, then a table of sections (id, offset,
//! a flag and count word, item size). `zones.dat` is IGHWs one after another, one a zone.
//! In each zone (layouts found 2026-12-18 on Zolar Forest, BCUS98124):
//!
//! - section `0x7240`: the tie instances, 128 bytes each. Bytes 0..64 the object to world
//!   matrix (four rows, translation in the last), 0x40..0x50 the bounding sphere (centre, radius),
//!   0x50 its class (an index into section `0x7200`, 8 bytes a class id), 0x54 the offset of its
//!   per-vertex colours in the chunk (`0xffffffff` none; four bytes a vertex, so every instance
//!   of a class has the same size), 0x58 a u32 lightmap index (`0xffff` none).
//! - section `0x7540`: the foliage (shrub) instances, 64 bytes each, their colours' offset at
//!   0x2c (`0xffffffff` none); `0x7500` lists the zone's shrub classes.
//! - sections `0x5400` and `0x5410`: the instances' two lightmaps (the debug views' "Lightmap
//!   1" and "Lightmap 2"), 32 bytes each, a texture header: 0x00 the offset in `lighting.dat`,
//!   0x05 the mip count, 0x06 the RSX format (`0x86`, DXT1), 0x18 width and 0x1a height (u16).
//!
//! All big-endian. `lighting.dat` is one chunk a zone, in zone order, each starting at a 128-byte
//! boundary; the lightmap offsets are from the zone's chunk. A chunk holds the tie colours, then
//! the foliage colours, then the first lightmaps, then the second; the texels are DXT1 blocks in
//! order (not swizzled), with every mip after mip 0. A chunk's length is known exactly unless
//! the zone has no lightmaps and ends in a colour block of unknown size; [`chunk_starts`] places
//! those from the file's end. Checked on all 21 levels (2026-12-18): 19 add up to the file
//! exactly; Molonoth has one unsized zone and Space Sector 3 two (it skips the two zones between
//! them); the museum has no lightmaps.
//!
//! [`probes`] makes one sample per lit instance: its sphere's centre, and its first lightmap's
//! average colour (mip 0) as the baked light there. Probes are coarse (one a tie instance), so
//! a pool of light is found from a few of them.

use std::path::Path;

use crate::Vert;

fn be32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(o..o + 4)?.try_into().ok()?))
}

fn be16(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(o..o + 2)?.try_into().ok()?))
}

fn bef(d: &[u8], o: usize) -> Option<f32> {
    be32(d, o).map(f32::from_bits)
}

/// An IGHW file's section `id`: its bytes (count times item size for an array).
#[must_use]
pub fn section(d: &[u8], id: u32) -> Option<&[u8]> {
    if d.get(0..4)? != b"IGHW" {
        return None;
    }
    let n = be32(d, 8)? as usize;
    (0..n).find_map(|i| {
        let o = 0x20 + i * 16;
        if be32(d, o)? != id {
            return None;
        }
        let at = be32(d, o + 4)? as usize;
        let c = be32(d, o + 8)?;
        let size = be32(d, o + 12)? as usize;
        let len = if c >> 28 == 1 {
            (c & 0x0fff_ffff) as usize * size
        } else {
            size
        };
        d.get(at..at + len)
    })
}

/// The IGHW files in `d`, one after another (each starts at a 16-byte boundary).
#[must_use]
pub fn split(d: &[u8]) -> Vec<&[u8]> {
    let mut at: Vec<usize> = (0..d.len().saturating_sub(3))
        .step_by(16)
        .filter(|&i| &d[i..i + 4] == b"IGHW")
        .collect();
    at.push(d.len());
    at.windows(2).map(|w| &d[w[0]..w[1]]).collect()
}

/// A lightmap's texture header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lightmap {
    pub offset: u32,
    pub mips: u8,
    pub format: u8,
    pub width: u16,
    pub height: u16,
}

impl Lightmap {
    /// Its bytes with every mip (DXT1: 8 bytes a 4 by 4 block).
    #[must_use]
    pub fn bytes(&self) -> usize {
        (0..u32::from(self.mips.max(1)))
            .map(|m| {
                let w = (usize::from(self.width) >> m).max(4);
                let h = (usize::from(self.height) >> m).max(4);
                w.div_ceil(4) * h.div_ceil(4) * 8
            })
            .sum()
    }

    #[must_use]
    pub fn parse(r: &[u8]) -> Option<Self> {
        Some(Self {
            offset: be32(r, 0)?,
            mips: *r.get(5)?,
            format: *r.get(6)?,
            width: be16(r, 0x18)?,
            height: be16(r, 0x1a)?,
        })
    }
}

/// RSX's DXT1 format byte.
pub const DXT1: u8 = 0x86;

fn rgb565(c: u16) -> [f32; 3] {
    [
        f32::from(c >> 11) / 31.0,
        f32::from((c >> 5) & 63) / 63.0,
        f32::from(c & 31) / 31.0,
    ]
}

/// One DXT1 block's 16 texels (linear 0..1 as stored, row by row; transparent ones black).
#[must_use]
pub fn dxt1_block(b: [u8; 8]) -> [[f32; 3]; 16] {
    // The PS3's blocks are little-endian, as on every other GPU.
    let c0 = u16::from_le_bytes([b[0], b[1]]);
    let c1 = u16::from_le_bytes([b[2], b[3]]);
    let (a, z) = (rgb565(c0), rgb565(c1));
    let mix = |t: f32| [0, 1, 2].map(|k| a[k] + (z[k] - a[k]) * t);
    let pal = if c0 > c1 {
        [a, z, mix(1.0 / 3.0), mix(2.0 / 3.0)]
    } else {
        [a, z, mix(0.5), [0.0; 3]]
    };
    let idx = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    std::array::from_fn(|i| pal[((idx >> (2 * i)) & 3) as usize])
}

/// A DXT1 image's average colour (mip 0 at `at` in `data`, `w` by `h` texels).
#[must_use]
pub fn dxt1_mean(data: &[u8], at: usize, w: u16, h: u16) -> Option<[f32; 3]> {
    let blocks = usize::from(w.div_ceil(4)) * usize::from(h.div_ceil(4));
    let bytes = data.get(at..at + blocks * 8)?;
    let mut sum = [0.0f32; 3];
    for b in bytes.as_chunks::<8>().0 {
        for t in dxt1_block(*b) {
            for k in 0..3 {
                sum[k] += t[k];
            }
        }
    }
    let n = (blocks * 16) as f32;
    (blocks > 0).then(|| sum.map(|v| v / n))
}

/// One lit tie instance: the centre of its bounding sphere, its radius and its lightmap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Instance {
    pub centre: [f32; 3],
    pub radius: f32,
    pub lightmap: Lightmap,
}

/// Where a zone's lightmaps end, from its chunk's start (both tables, every mip).
#[must_use]
pub fn extent(zone: &[u8]) -> usize {
    [0x5400, 0x5410]
        .into_iter()
        .filter_map(|id| section(zone, id))
        .flat_map(|t| t.as_chunks::<32>().0)
        .filter_map(|r| Lightmap::parse(r))
        .map(|m| m.offset as usize + m.bytes())
        .max()
        .unwrap_or(0)
}

/// None, in the per-instance colour offsets.
const NONE: u32 = u32::MAX;

/// A zone's tie instances' per-vertex colour blocks: (offset in the chunk, tie class id). The
/// class id is the 8 bytes of the zone's class table (`0x7200`) entry the instance names.
fn tie_colours(zone: &[u8]) -> Vec<(usize, u64)> {
    let (Some(inst), Some(classes)) = (section(zone, 0x7240), section(zone, 0x7200)) else {
        return Vec::new();
    };
    let mut v: Vec<(usize, u64)> = inst
        .as_chunks::<128>()
        .0
        .iter()
        .filter_map(|r| {
            let off = be32(r, 0x54)?;
            let c = be32(r, 0x50)? as usize * 8;
            let id = (u64::from(be32(classes, c)?) << 32) | u64::from(be32(classes, c + 4)?);
            (off != NONE).then_some((off as usize, id))
        })
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Each tie class's colour block size, from the gaps between one zone's blocks (every block of
/// a class is the same size: four bytes a vertex). Classes only ever last in a zone stay unknown.
fn class_sizes(zones: &[&[u8]]) -> std::collections::HashMap<u64, usize> {
    let mut m = std::collections::HashMap::new();
    for z in zones {
        for w in tie_colours(z).windows(2) {
            if w[1].0 > w[0].0 {
                m.entry(w[0].1).or_insert(w[1].0 - w[0].0);
            }
        }
    }
    m
}

/// Where a zone's foliage (shrub) colours end: section `0x7540`, 64 bytes an instance, the
/// offset at 0x2c. The last block is taken to be the zone's usual gap long, which is exact when
/// the zone has one shrub class (`0x7500`); the bool says so.
fn shrub_end(zone: &[u8]) -> Option<(usize, bool)> {
    let mut v: Vec<usize> = section(zone, 0x7540)?
        .as_chunks::<64>()
        .0
        .iter()
        .filter_map(|r| be32(r, 0x2c))
        .filter(|&o| o != NONE)
        .map(|o| o as usize)
        .collect();
    v.sort_unstable();
    v.dedup();
    let mut gaps = std::collections::HashMap::new();
    for w in v.windows(2) {
        *gaps.entry(w[1] - w[0]).or_insert(0usize) += 1;
    }
    let step = gaps
        .into_iter()
        .max_by_key(|&(g, n)| (n, g))
        .map(|(g, _)| g);
    let one_class = section(zone, 0x7500).is_some_and(|c| c.len() == 8);
    Some((v.last()? + step.unwrap_or(4), step.is_some() && one_class))
}

/// A zone's chunk in `lighting.dat`: its length from the chunk's start, and whether that length
/// is exact. A chunk holds the tie colours, then the foliage colours, then the lightmaps, so a
/// zone with lightmaps ends exactly where they do; one without ends after its last colour block,
/// which is exact when that block's size is known.
fn chunk(zone: &[u8], sizes: &std::collections::HashMap<u64, usize>) -> (usize, bool) {
    let lm = extent(zone);
    let tie = tie_colours(zone)
        .last()
        .map(|&(o, c)| sizes.get(&c).map_or((o + 4, false), |s| (o + s, true)));
    let mut end = (lm, true);
    for part in [tie, shrub_end(zone)].into_iter().flatten() {
        if part.0 > end.0 {
            end = part;
        }
    }
    (end.0.next_multiple_of(128), end.1)
}

/// Each zone's chunk start in `lighting.dat`, or `None` for zones it can't place.
///
/// Chunks are placed from the file's start up to the first zone whose length isn't exact, and
/// back from the file's end down to the last such zone, so one unsized zone costs nothing (the
/// leftover is its length) and zones between two of them are skipped.
///
/// # Errors
/// The exact lengths don't fit the file, or (all exact) don't fill it.
pub fn chunk_starts(zs: &[&[u8]], len: usize) -> Result<Vec<Option<usize>>, String> {
    let sizes = class_sizes(zs);
    let ch: Vec<(usize, bool)> = zs.iter().map(|z| chunk(z, &sizes)).collect();
    let len = len.next_multiple_of(128);
    let Some(first) = ch.iter().position(|c| !c.1) else {
        let total: usize = ch.iter().map(|c| c.0).sum();
        if total != len {
            return Err(format!(
                "the zones' chunks end at {total:#x}, lighting.dat is {len:#x} bytes"
            ));
        }
        return Ok(ch
            .iter()
            .scan(0, |b, c| {
                let at = *b;
                *b += c.0;
                Some(Some(at))
            })
            .collect());
    };
    let last = ch.iter().rposition(|c| !c.1).unwrap_or(first);
    let head: usize = ch[..first].iter().map(|c| c.0).sum();
    let tail: usize = ch[last + 1..].iter().map(|c| c.0).sum();
    // Every chunk between holds at least its known part.
    let mid: usize = ch[first..=last].iter().map(|c| c.0).sum();
    if head + mid + tail > len {
        return Err(format!(
            "the zones' chunks need at least {:#x} bytes, lighting.dat is {len:#x}",
            head + mid + tail
        ));
    }
    let mut out = vec![None; ch.len()];
    let mut b = 0;
    for (k, c) in ch[..=first].iter().enumerate() {
        out[k] = Some(b);
        b += c.0;
    }
    let mut e = len;
    for k in (last + 1..ch.len()).rev() {
        e -= ch[k].0;
        out[k] = Some(e);
    }
    Ok(out)
}

/// A zone's lit tie instances.
#[must_use]
pub fn instances(zone: &[u8]) -> Vec<Instance> {
    let (Some(inst), Some(maps)) = (section(zone, 0x7240), section(zone, 0x5400)) else {
        return Vec::new();
    };
    inst.as_chunks::<128>()
        .0
        .iter()
        .filter_map(|r| {
            let li = be32(r, 0x58)? as usize;
            let lightmap = Lightmap::parse(maps.get(li * 32..li * 32 + 32)?)?;
            Some(Instance {
                centre: [bef(r, 0x40)?, bef(r, 0x44)?, bef(r, 0x48)?],
                radius: bef(r, 0x4c)?,
                lightmap,
            })
        })
        .filter(|i| i.centre.iter().all(|v| v.is_finite()) && i.radius.is_finite())
        .collect()
}

/// Baked light probes from a level's `zones.dat` and `lighting.dat`: one per lit tie instance.
///
/// # Errors
/// The zones' chunks don't fit `lighting.dat` (a layout this doesn't know).
pub fn probes(zones: &[u8], lighting: &[u8]) -> Result<Vec<Vert>, String> {
    let mut out = Vec::new();
    // Every IGHW is a zone (one with nothing baked has an empty chunk).
    let zs: Vec<&[u8]> = split(zones);
    if zs.iter().all(|z| extent(z) == 0) {
        // No lightmaps anywhere (the museum): nothing to read, whatever lighting.dat holds.
        return Ok(out);
    }
    let starts = chunk_starts(&zs, lighting.len())?;
    for (zone, base) in zs.into_iter().zip(starts) {
        let Some(base) = base else { continue };
        for i in instances(zone) {
            let m = i.lightmap;
            if m.format != DXT1 {
                continue;
            }
            if let Some(c) = dxt1_mean(lighting, base + m.offset as usize, m.width, m.height) {
                out.push(Vert {
                    p: i.centre,
                    n: [0.0, 1.0, 0.0],
                    c,
                    oriented: false,
                });
            }
        }
    }
    Ok(out)
}

/// A spot's aim: the direction it points (unit), and the two cone values as stored (outer
/// first; their unit isn't confirmed).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub dir: [f32; 3],
    pub cone: [f32; 2],
}

/// One of the game's own placed lights, as authored.
#[derive(Clone, Debug, PartialEq)]
pub struct GameLight {
    pub name: String,
    pub pos: [f32; 3],
    /// How far it reaches.
    pub radius: f32,
    /// Its colour times its intensity (above 1 for bright lights).
    pub colour: [f32; 3],
    pub spot: Option<Spot>,
}

/// The spot flag in a light record's first word.
const SPOT: u32 = 0x0100_0000;

/// One light record (128 bytes, section `0x7800`; layout found 2026-12-18 across the 21 levels):
/// 0x00 a u32 whose `0x0100_0000` bit marks a spot, 0x20 its reach, 0x28 and 0x2c a spot's two
/// cone values, 0x40 its position, 0x50 a spot's direction times its reach, 0x60 its colour.
/// `name` is the matching 32-byte entry of section `0x7820`.
#[must_use]
pub fn game_light(r: &[u8], name: &[u8]) -> Option<GameLight> {
    let v3 = |o| Some([bef(r, o)?, bef(r, o + 4)?, bef(r, o + 8)?]);
    let radius = bef(r, 0x20)?;
    let spot = (be32(r, 0)? & SPOT != 0).then(|| {
        let d = v3(0x50)?;
        let l = d.iter().map(|v| v * v).sum::<f32>().sqrt();
        let cone = [bef(r, 0x28)?, bef(r, 0x2c)?];
        (l > 1e-6).then(|| Spot {
            dir: d.map(|v| v / l),
            cone,
        })
    });
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    Some(GameLight {
        name: String::from_utf8_lossy(&name[..end]).into_owned(),
        pos: v3(0x40)?,
        radius,
        colour: v3(0x60)?,
        spot: spot.flatten(),
    })
    .filter(|l| l.radius > 0.0 && l.pos.iter().chain(&l.colour).all(|v| v.is_finite()))
}

/// Every zone's game lights (sections `0x7800` and `0x7820`), each once (a light in two zones'
/// lists is the same light).
#[must_use]
pub fn game_lights(zones: &[u8]) -> Vec<GameLight> {
    let mut out: Vec<GameLight> = Vec::new();
    for z in split(zones) {
        let (Some(recs), Some(names)) = (section(z, 0x7800), section(z, 0x7820)) else {
            continue;
        };
        for (r, n) in recs
            .as_chunks::<128>()
            .0
            .iter()
            .zip(names.as_chunks::<32>().0)
        {
            if let Some(l) = game_light(r, n)
                && !out
                    .iter()
                    .any(|o| o.name == l.name && o.pos.map(f32::to_bits) == l.pos.map(f32::to_bits))
            {
                out.push(l);
            }
        }
    }
    out
}

/// A level's `zones.dat` and `lighting.dat` from the game at `root` (the folder with
/// `PS3_GAME`).
///
/// # Errors
/// The archive or either file is missing or unreadable.
pub fn read(root: &Path, folder: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let path = root.join(format!(
        "PS3_GAME/USRDIR/packed/levels/{folder}/level_cached.psarc"
    ));
    let p = aphelion_files::psarc::Psarc::open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let get = |n: &str| {
        let name = format!("/built/levels/{folder}/{n}");
        p.read_named(&name)
            .map_err(|e| format!("{name}: {e}"))?
            .ok_or_else(|| format!("{name}: not in {}", path.display()))
    };
    Ok((get("zones.dat")?, get("lighting.dat")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dxt1_block_decodes_its_four_colours() {
        // White and black endpoints (c0 > c1: four colours), texels 0, 1, 2, 3 then all 2.
        let b = [0xff, 0xff, 0x00, 0x00, 0b1110_0100, 0b1010_1010, 0xaa, 0xaa];
        let t = dxt1_block(b);
        assert_eq!(t[0], [1.0; 3]);
        assert_eq!(t[1], [0.0; 3]);
        assert!((t[2][0] - 2.0 / 3.0).abs() < 1e-6);
        assert!((t[3][1] - 1.0 / 3.0).abs() < 1e-6);
        assert!((t[15][2] - 2.0 / 3.0).abs() < 1e-6);
        // c0 <= c1: three colours and black.
        let red = 0xf800u16.to_le_bytes();
        let t = dxt1_block([0, 0, red[0], red[1], 0b1110_0100, 0, 0, 0]);
        assert_eq!(t[1], [1.0, 0.0, 0.0]);
        assert_eq!(t[2], [0.5, 0.0, 0.0]);
        assert_eq!(t[3], [0.0; 3]);
        assert_eq!(t[0], [0.0; 3]);
    }

    /// An IGHW with the given array sections (id, item size, items).
    fn ighw(sections: &[(u32, usize, Vec<u8>)]) -> Vec<u8> {
        let head = (0x20 + 16 * sections.len()).next_multiple_of(16);
        let mut d = vec![0u8; head];
        d[0..4].copy_from_slice(b"IGHW");
        d[8..12].copy_from_slice(&(sections.len() as u32).to_be_bytes());
        for (i, (id, size, items)) in sections.iter().enumerate() {
            let o = 0x20 + 16 * i;
            let n = (items.len() / size) as u32;
            d[o..o + 4].copy_from_slice(&id.to_be_bytes());
            let at = d.len() as u32;
            d[o + 4..o + 8].copy_from_slice(&at.to_be_bytes());
            d[o + 8..o + 12].copy_from_slice(&(0x1000_0000 | n).to_be_bytes());
            d[o + 12..o + 16].copy_from_slice(&(*size as u32).to_be_bytes());
            d.extend(items);
            d.resize(d.len().next_multiple_of(16), 0);
        }
        d
    }

    /// Tie instances of the given (class index, colour offset).
    fn ties(v: &[(u32, u32)]) -> Vec<u8> {
        v.iter()
            .flat_map(|&(c, o)| {
                let mut r = vec![0u8; 128];
                r[0x50..0x54].copy_from_slice(&c.to_be_bytes());
                r[0x54..0x58].copy_from_slice(&o.to_be_bytes());
                r[0x58..0x5c].copy_from_slice(&0xffffu32.to_be_bytes());
                r
            })
            .collect()
    }

    /// Zone 0: two blocks of class A (so A is 0x300 bytes) then one of class B, size unknown.
    /// Zone 1: two blocks of class A, so it's exact (0x600). Zone 2: B alone, unknown. Zone 3: a 4x4
    /// lightmap at 0x80. The file is 0x100 longer than the known parts: zones 0 and 2 can't both
    /// be sized, so zone 1 (between them) is skipped and zone 3 is placed from the end.
    #[test]
    fn colour_blocks_size_the_chunks_and_unsized_ones_are_placed_from_the_end() {
        let classes = [0xaau8; 8].into_iter().chain([0xbb; 8]).collect::<Vec<_>>();
        let z0 = ighw(&[
            (0x7200, 8, classes.clone()),
            (0x7240, 128, ties(&[(0, 0), (0, 0x300), (1, 0x600)])),
        ]);
        let z1 = ighw(&[
            (0x7200, 8, classes.clone()),
            (0x7240, 128, ties(&[(0, 0), (0, 0x300)])),
        ]);
        let z2 = ighw(&[(0x7200, 8, classes), (0x7240, 128, ties(&[(1, 0)]))]);
        let mut lm = vec![0u8; 32];
        lm[0..4].copy_from_slice(&0x80u32.to_be_bytes());
        lm[5] = 1;
        lm[6] = DXT1;
        lm[0x18..0x1a].copy_from_slice(&4u16.to_be_bytes());
        lm[0x1a..0x1c].copy_from_slice(&4u16.to_be_bytes());
        let z3 = ighw(&[(0x5400, 32, lm)]);
        let zs = [&z0[..], &z1, &z2, &z3];
        // Known: zone 0 at least 0x680, zone 1 0x600, zone 2 at least 0x80, zone 3 0x100.
        let len = 0x680 + 0x600 + 0x80 + 0x100 + 0x100;
        let s = chunk_starts(&zs, len).unwrap();
        assert_eq!(s, vec![Some(0), None, None, Some(len - 0x100)]);
        // All exact but short of the file: refused.
        assert!(chunk_starts(&[&z1[..], &z3], 0x780).is_err());
        assert_eq!(
            chunk_starts(&[&z1[..], &z3], 0x700).unwrap(),
            vec![Some(0), Some(0x600)]
        );
        // Too long for the file: refused.
        assert!(chunk_starts(&zs, 0x680).is_err());
    }

    /// A light record from words: `Ok` a raw u32, `Err` a float.
    fn record(words: &[Result<u32, f32>]) -> [u8; 128] {
        let mut r = [0u8; 128];
        for (k, w) in words.iter().enumerate() {
            let u = w.map_or_else(f32::to_bits, |u| u);
            r[k * 4..k * 4 + 4].copy_from_slice(&u.to_be_bytes());
        }
        r
    }

    /// Two records as the files hold them (to three decimals): the main menu's `spotLight1` and
    /// Great Clock C's `pointLight3`.
    #[test]
    fn the_games_light_records_decode_to_spots_and_points() {
        let z = Ok(0);
        let f = Err;
        let spot = record(&[
            Ok(0x0100_0000),
            Ok(0x0134_0000),
            z,
            z,
            z,
            f(70.0),
            z,
            z,
            f(9.0),
            f(9.0),
            f(0.271),
            f(0.262),
            z,
            z,
            z,
            Ok(0x6064_0000),
            f(-2.331),
            f(3.353),
            f(0.976),
            z,
            f(6.185),
            f(-5.855),
            f(-2.910),
            z,
            f(3.0),
            f(2.614),
            f(1.656),
            z,
        ]);
        let mut name = [0u8; 32];
        name[..10].copy_from_slice(b"spotLight1");
        let l = game_light(&spot, &name).unwrap();
        assert_eq!(l.name, "spotLight1");
        assert_eq!(l.pos, [-2.331, 3.353, 0.976]);
        assert_eq!(l.radius, 9.0);
        assert_eq!(l.colour, [3.0, 2.614, 1.656]);
        let s = l.spot.unwrap();
        assert_eq!(s.cone, [0.271, 0.262]);
        // Its direction times its reach: unit once divided.
        let len = s.dir.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((len - 1.0).abs() < 1e-5);
        assert!((s.dir[0] - 6.185 / 9.0).abs() < 1e-3);

        let point = record(&[
            z,
            Ok(0x0104_0000),
            z,
            z,
            z,
            f(70.0),
            z,
            z,
            f(7.2),
            f(4.0),
            z,
            z,
            z,
            z,
            z,
            z,
            f(-94.118),
            f(3.082),
            f(202.202),
            z,
            z,
            z,
            z,
            z,
            f(0.0),
            f(0.322),
            f(0.8),
            z,
        ]);
        name.fill(0);
        name[..11].copy_from_slice(b"pointLight3");
        let l = game_light(&point, &name).unwrap();
        assert_eq!(l.spot, None);
        assert_eq!(l.radius, 7.2);
        assert_eq!(l.pos, [-94.118, 3.082, 202.202]);
        assert_eq!(l.colour, [0.0, 0.322, 0.8]);

        // A zone listing both, and a second zone listing the point again: three in, two out.
        let names: Vec<u8> = [&b"spotLight1"[..], b"pointLight3"]
            .iter()
            .flat_map(|n| {
                let mut e = [0u8; 32];
                e[..n.len()].copy_from_slice(n);
                e
            })
            .collect();
        let z1 = ighw(&[
            (0x7800, 128, [spot, point].concat()),
            (0x7820, 32, names.clone()),
        ]);
        let z2 = ighw(&[
            (0x7800, 128, point.to_vec()),
            (0x7820, 32, names[32..].to_vec()),
        ]);
        let all = game_lights(&[z1, z2].concat());
        assert_eq!(all.len(), 2);
        assert!(all[0].spot.is_some() && all[1].spot.is_none());
    }

    /// Foliage colours: offsets 0, 0x4c, 0x98 (one class) end at 0xe4, exactly.
    #[test]
    fn foliage_colours_end_one_usual_gap_after_the_last() {
        let shrubs: Vec<u8> = [0u32, 0x4c, 0x98, NONE]
            .iter()
            .flat_map(|o| {
                let mut r = vec![0u8; 64];
                r[0x2c..0x30].copy_from_slice(&o.to_be_bytes());
                r
            })
            .collect();
        let z = ighw(&[(0x7500, 8, vec![1; 8]), (0x7540, 64, shrubs.clone())]);
        assert_eq!(shrub_end(&z), Some((0xe4, true)));
        let two = ighw(&[(0x7500, 8, vec![1; 16]), (0x7540, 64, shrubs)]);
        assert_eq!(shrub_end(&two), Some((0xe4, false)));
    }

    /// A zone in the files' layout: one instance with lightmap 1, two lightmap headers, and a
    /// `lighting.dat` of one 4x4 DXT1 image per lightmap.
    #[test]
    fn a_zones_lit_instances_become_probes() {
        let mut inst = vec![0u8; 128];
        for (k, v) in [10.0f32, 20.0, 30.0, 4.0].iter().enumerate() {
            inst[0x40 + 4 * k..0x44 + 4 * k].copy_from_slice(&v.to_be_bytes());
        }
        inst[0x58..0x5c].copy_from_slice(&1u32.to_be_bytes());
        let mut maps = vec![0u8; 64];
        for (i, off) in [0u32, 8].iter().enumerate() {
            let r = &mut maps[i * 32..i * 32 + 32];
            r[0..4].copy_from_slice(&off.to_be_bytes());
            r[5] = 1;
            r[6] = DXT1;
            r[0x18..0x1a].copy_from_slice(&4u16.to_be_bytes());
            r[0x1a..0x1c].copy_from_slice(&4u16.to_be_bytes());
        }
        let mut zone = vec![0u8; 0x100];
        zone[0..4].copy_from_slice(b"IGHW");
        zone[8..12].copy_from_slice(&2u32.to_be_bytes());
        for (i, (id, at, n, size)) in [(0x7240u32, 0x100u32, 1u32, 128u32), (0x5400, 0x180, 2, 32)]
            .into_iter()
            .enumerate()
        {
            let o = 0x20 + 16 * i;
            zone[o..o + 4].copy_from_slice(&id.to_be_bytes());
            zone[o + 4..o + 8].copy_from_slice(&at.to_be_bytes());
            zone[o + 8..o + 12].copy_from_slice(&(0x1000_0000 | n).to_be_bytes());
            zone[o + 12..o + 16].copy_from_slice(&size.to_be_bytes());
        }
        zone.extend(&inst);
        zone.extend(&maps);
        // A level header with no lightmaps first (as Zolar Forest has).
        let mut level = vec![0u8; 16];
        level[0..4].copy_from_slice(b"IGHW");
        level.extend(&zone);
        // Lightmap 0 black, lightmap 1 all its first colour, pure green.
        let green = 0x07e0u16.to_le_bytes();
        let lighting = [
            0u8, 0, 0, 0, 0, 0, 0, 0, green[0], green[1], 0, 0, 0, 0, 0, 0,
        ];
        let p = probes(&level, &lighting).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].p, [10.0, 20.0, 30.0]);
        assert_eq!(p[0].c, [0.0, 1.0, 0.0]);
    }
}
