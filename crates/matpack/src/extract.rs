//! `aph-materials extract`: a level's textures (or the global archive's: menus,
//! HUD icons, the galactic map and title screens) from the player's own game files, written as a texture dump would write
//! them (`<key>.png`, texpack.rs), with no game run. `build` then makes a material pack from
//! the folder as from a dump.
//!
//! Where the textures are, in the 1.20 data (`USRDIR/packed`):
//! - a level's `assetlookup.dat` (an IGHW file) lists its textures: section 0x1D140 four bytes
//!   each (format, mip levels, log2 width, log2 height), 0x1D180 the low mips in `textures.dat`
//!   (id, offset, size) and 0x1D1C0 the top level in `highmips.dat` (the uncached archive). In
//!   memory the top level sits right before the low mips, so the texture's bytes are the two
//!   joined; before the top level streams in, the game draws the low mips alone at half size.
//!   Both are keyed.
//! - `vfx_system_header.dat` holds the effects' RSX texture headers (section 0x5200, 32 bytes:
//!   offset, format word, address, control0, control1, filter, size, control3) into
//!   `vfx_system_texel.dat`'s section 0x5300.
//! - the global archive's `/built/tuids/<id>/header.dat` and `texel.dat`: the same pair for
//!   the global assets' textures, which are the user interface (Scaleform menus and HUD icons,
//!   galactic map pieces, title screens), not models: the heroes, their weapons and gadgets
//!   come with each level's `assetlookup.dat` like the rest of its textures.
//!
//! Not read: `lighting.dat`, the baked lightmaps (the dump's small DXT1 "stone" textures), which
//! are lighting, not surfaces. The keys are this host's content hash (game-files' rsxhash.rs: the Mac's).

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::Path;

use aphelion_engine::{texdecode, texpack};
use aphelion_files::psarc::Psarc;

use aphelion_files::rsxhash;

/// Entries this reads whole: `highmips.dat` reaches about 400 MiB on the largest levels.
const MAX_ENTRY: u64 = 1 << 30;

const fn be32(d: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

/// An IGHW file's section by id: its bytes, `count * size` for an array section (count's
/// `0x1000_0000` bit), else `size`.
fn section(d: &[u8], id: u32) -> Option<&[u8]> {
    if d.len() < 0x20 || &d[..4] != b"IGHW" {
        return None;
    }
    let n = be32(d, 8) as usize;
    (0..n)
        .map(|i| 0x20 + i * 16)
        .take_while(|&e| e + 16 <= d.len())
        .find(|&e| be32(d, e) == id)
        .and_then(|e| {
            let (o, c, sz) = (
                be32(d, e + 4) as usize,
                be32(d, e + 8),
                be32(d, e + 12) as usize,
            );
            let len = if c & 0x1000_0000 != 0 {
                (c & 0xFF_FFFF) as usize * sz
            } else {
                sz
            };
            d.get(o..o.checked_add(len)?)
        })
}

/// The guest bytes of a mip chain (`levels` levels from w x h), as the draw engine spans them.
fn chain(fmt: u32, w: u32, h: u32, levels: u32) -> Option<usize> {
    let (mut w, mut h, mut t) = (w, h, 0usize);
    for _ in 0..levels.max(1) {
        t += texdecode::top_level_bytes(fmt, w, h, 0)?;
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    Some(t)
}

/// One texture: its format byte, size, crossbar and guest bytes (the whole chain).
struct Tex<'a> {
    fmt: u32,
    w: u32,
    h: u32,
    remap: u32,
    bytes: &'a [u8],
}

/// What a run wrote.
#[derive(Default)]
pub struct Report {
    pub written: usize,
    pub duplicate: usize,
    pub skipped: usize,
    pub sources: String,
}

impl Report {
    fn put(&mut self, out: &Path, seen: &mut HashSet<String>, t: &Tex, origin: &str) {
        let key = texpack::key(rsxhash::content(t.bytes), t.fmt, t.w, t.h);
        if !seen.insert(key.clone()) {
            self.duplicate += 1;
            return;
        }
        let r = texdecode::decode(t.fmt, t.w, t.h, 0, t.remap, t.bytes)
            .and_then(|rgba| texpack::write_png(&out.join(format!("{key}.png")), t.w, t.h, &rgba));
        match r {
            Ok(()) => {
                self.written += 1;
                let _ = writeln!(self.sources, "{key}\t{origin}");
            }
            Err(e) => {
                self.skipped += 1;
                eprintln!("aph-materials: {key} ({origin}): {e}");
            }
        }
    }

    /// The textures an RSX header array (section 0x5200) places in a texel section (0x5300).
    fn headers(
        &mut self,
        out: &Path,
        seen: &mut HashSet<String>,
        hdr: &[u8],
        texel: &[u8],
        origin: &str,
    ) {
        for e in hdr.as_chunks::<32>().0 {
            let word = be32(e, 4);
            let (fmt, levels) = ((word >> 8) & 0xFF, (word >> 16) & 0xFF);
            let (w, h) = (be32(e, 24) >> 16, be32(e, 24) & 0xFFFF);
            let off = be32(e, 0) as usize;
            // 2D only (dimension 2, no cube bit): what the dump keys too.
            let flat = (word >> 4) & 0xF == 2 && word & 4 == 0;
            let bytes = chain(fmt, w, h, levels)
                .filter(|_| flat && w > 0 && h > 0)
                .and_then(|n| texel.get(off..off.checked_add(n)?));
            match bytes {
                Some(bytes) => {
                    let t = Tex {
                        fmt,
                        w,
                        h,
                        remap: be32(e, 16),
                        bytes,
                    };
                    self.put(out, seen, &t, origin);
                }
                None => self.skipped += 1,
            }
        }
    }
}

fn open(path: &Path) -> Result<Psarc, String> {
    Psarc::open(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn entry(p: &Psarc, name: &str) -> Result<Vec<u8>, String> {
    p.read_named_up_to(name, MAX_ENTRY)
        .map_err(|e| format!("{name}: {e}"))?
        .ok_or_else(|| format!("{name}: not in the archive"))
}

/// A level's textures (`level` as its folder is named, e.g. `great_clock_a`) into `out`.
///
/// # Errors
/// When the archives can't be read or a table is missing.
pub fn level(
    usrdir: &Path,
    level: &str,
    out: &Path,
    seen: &mut HashSet<String>,
) -> Result<Report, String> {
    let dir = usrdir.join("packed/levels").join(level);
    let cached = open(&dir.join("level_cached.psarc"))?;
    let uncached = open(&dir.join("level_uncached.psarc"))?;
    let built = |f: &str| format!("/built/levels/{level}/{f}");
    let lookup = entry(&cached, &built("assetlookup.dat"))?;
    let low = entry(&cached, &built("textures.dat"))?;
    let high = entry(&uncached, &built("highmips.dat"))?;
    let table =
        |id| section(&lookup, id).ok_or_else(|| format!("assetlookup.dat: no section {id:x}"));
    let (dims, lo, hi) = (table(0x1D140)?, table(0x1D180)?, table(0x1D1C0)?);
    let n = dims.len() / 4;
    if lo.len() < n * 16 || hi.len() < n * 16 {
        return Err("assetlookup.dat: texture tables of different lengths".into());
    }
    let mut r = Report::default();
    for i in 0..n {
        let d = &dims[i * 4..i * 4 + 4];
        let fmt = 0x80 | u32::from(d[0]);
        let (w, h) = (1u32 << d[2].min(13), 1u32 << d[3].min(13));
        let span = |t: &[u8], at: usize| -> Option<std::ops::Range<usize>> {
            let (o, s) = (be32(t, at + 8) as usize, be32(t, at + 12) as usize);
            Some(o..o.checked_add(s)?)
        };
        let (Some(lr), Some(hr)) = (span(lo, i * 16), span(hi, i * 16)) else {
            r.skipped += 1;
            continue;
        };
        let (Some(lb), Some(hb)) = (low.get(lr), high.get(hr)) else {
            r.skipped += 1;
            continue;
        };
        let origin = format!("{level}\t{i}");
        if hb.is_empty() {
            r.put(
                out,
                seen,
                &Tex {
                    fmt,
                    w,
                    h,
                    remap: 0,
                    bytes: lb,
                },
                &origin,
            );
            continue;
        }
        let mut full = Vec::with_capacity(hb.len() + lb.len());
        full.extend_from_slice(hb);
        full.extend_from_slice(lb);
        r.put(
            out,
            seen,
            &Tex {
                fmt,
                w,
                h,
                remap: 0,
                bytes: &full,
            },
            &origin,
        );
        if w > 1 && h > 1 && !lb.is_empty() {
            let t = Tex {
                fmt,
                w: w / 2,
                h: h / 2,
                remap: 0,
                bytes: lb,
            };
            r.put(out, seen, &t, &format!("{origin}\tlow"));
        }
    }
    // The level's effects.
    if let (Ok(hd), Ok(tx)) = (
        entry(&cached, &built("vfx_system_header.dat")),
        entry(&cached, &built("vfx_system_texel.dat")),
    ) && let (Some(hs), Some(ts)) = (section(&hd, 0x5200), section(&tx, 0x5300))
    {
        r.headers(out, seen, hs, ts, &format!("{level}\tvfx"));
    }
    Ok(r)
}

/// Every global asset's textures (the user interface's: menus, HUD icons, the galactic map) into `out`.
///
/// # Errors
/// When the global archive can't be read.
pub fn global(usrdir: &Path, out: &Path, seen: &mut HashSet<String>) -> Result<Report, String> {
    let g = open(&usrdir.join("packed/game/global_cached.psarc"))?;
    let mut r = Report::default();
    let heads: Vec<String> = g
        .names
        .iter()
        .filter(|n| n.starts_with("/built/tuids/") && n.ends_with("/header.dat"))
        .cloned()
        .collect();
    for name in heads {
        let hd = entry(&g, &name)?;
        let Some(hs) = section(&hd, 0x5200) else {
            continue;
        };
        let tx = entry(&g, &name.replace("/header.dat", "/texel.dat"))?;
        let Some(ts) = section(&tx, 0x5300) else {
            continue;
        };
        let id = name
            .trim_end_matches("/header.dat")
            .rsplit('/')
            .next()
            .unwrap_or_default();
        r.headers(out, seen, hs, ts, &format!("global\t{id}"));
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ighw(sections: &[(u32, u32, &[u8], u32)]) -> Vec<u8> {
        let mut d = b"IGHW".to_vec();
        d.extend_from_slice(&[0, 1, 0, 1]);
        d.extend_from_slice(&(sections.len() as u32).to_be_bytes());
        d.resize(0x20 + sections.len() * 16, 0);
        for (i, (id, count, body, size)) in sections.iter().enumerate() {
            let at = d.len() as u32;
            let e = 0x20 + i * 16;
            d[e..e + 4].copy_from_slice(&id.to_be_bytes());
            d[e + 4..e + 8].copy_from_slice(&at.to_be_bytes());
            d[e + 8..e + 12].copy_from_slice(&count.to_be_bytes());
            d[e + 12..e + 16].copy_from_slice(&size.to_be_bytes());
            d.extend_from_slice(body);
        }
        d
    }

    #[test]
    fn sections_are_read_whole_or_as_arrays() {
        let d = ighw(&[
            (0x5200, 0x1000_0002, &[1; 64], 32),
            (0x5300, 1, &[2; 10], 10),
        ]);
        assert_eq!(section(&d, 0x5200).map(<[u8]>::len), Some(64));
        assert_eq!(section(&d, 0x5300), Some(&[2u8; 10][..]));
        assert_eq!(section(&d, 0x1D140), None);
        assert_eq!(section(b"nope", 0x5200), None);
    }

    #[test]
    fn a_chain_spans_every_level_down_to_one_block() {
        // DXT5 512x512 with 8 levels: the top level (262144) and the 87376 bytes of low mips
        // Zolar Forest's tables give its first textures.
        assert_eq!(chain(0x88, 512, 512, 8), Some(262_144 + 87_376));
        // DXT1 128x128 with 6 levels: 8192 on top, 2728 below.
        assert_eq!(chain(0x86, 128, 128, 6), Some(8192 + 2728));
        assert_eq!(chain(0x85, 4, 4, 3), Some(64 + 16 + 4));
        assert_eq!(chain(0xFF, 4, 4, 1), None);
    }

    #[test]
    fn a_header_array_writes_each_flat_texture_once() {
        let dir = std::env::temp_dir().join(format!("aph-extract-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Two 4x4 ARGB8 textures with one level each, the second a copy of the first, and a
        // cube map that is left out.
        let mut hdr = Vec::new();
        for (off, cube) in [(0u32, 0u32), (64, 0), (0, 4)] {
            let mut e = [0u8; 32];
            e[0..4].copy_from_slice(&off.to_be_bytes());
            e[4..8].copy_from_slice(&(0x0001_8521 | cube).to_be_bytes());
            e[24..28].copy_from_slice(&(4u32 << 16 | 4).to_be_bytes());
            hdr.extend_from_slice(&e);
        }
        let texel: Vec<u8> = (0..128u32).map(|i| (i % 64) as u8).collect();
        let mut seen = HashSet::new();
        let mut r = Report::default();
        r.headers(&dir, &mut seen, &hdr, &texel, "test");
        assert_eq!((r.written, r.duplicate, r.skipped), (1, 1, 1));
        let key = r.sources.split('\t').next().unwrap().to_owned();
        assert!(texpack::parse_key(&key).is_some_and(|k| (k.w, k.h, k.fmt) == (4, 4, 0x85)));
        assert!(dir.join(format!("{key}.png")).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
