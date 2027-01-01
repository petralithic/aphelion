//! The visual check: a run's still captures against a reference set, with a tolerance.
//!
//! The route takes two captures before any motion (the main menu, and Zolar Forest ten
//! seconds after it is playable), so they show the same scene on every run. Each is compared
//! with the reference capture of the same version and internal resolution, kept in
//! STACK/reference/<u120|d100>-x<scale>/capture-N.png (`aph-route visref` writes it from a run
//! that was looked at and found right).
//!
//! A pixel differs when any channel is more than `pixel` apart; that absorbs the dithering
//! and filtering noise two identical builds show. The capture fails when more than
//! `total` of its pixels differ, or when any 32x32 tile has more than `tile` of its pixels
//! different: a missing texture on a few small objects is far too little of the picture to
//! move the total, but it changes most of the tiles it covers. Tiles that are dark in one image
//! and not the other are counted separately, since "renders black" is the commonest failure.

use std::fs;
use std::path::{Path, PathBuf};

/// The still captures every route takes: 1 the main menu, 2 Zolar Forest before the motion.
pub const STILLS: [u32; 2] = [1, 2];
pub(crate) const TILE: usize = 32;

#[derive(Clone, Copy, Debug)]
pub struct Tolerance {
    /// Largest per-channel difference (0 to 255) that still counts as the same pixel.
    pub pixel: u8,
    /// Largest share of differing pixels in the whole image.
    pub total: f64,
    /// Largest share of differing pixels in one tile.
    pub tile: f64,
}

/// Calibrated on two builds that render the same (br5 against main 2308a46, 1.20, 1x): the
/// in-level still differs in 0.27% of its pixels at a 2% channel tolerance and in no tile by
/// more than a few percent, all of it foliage edges and the fire's particles.
pub const DEFAULT: Tolerance = Tolerance {
    pixel: 24,
    total: 0.01,
    tile: 0.35,
};

pub struct Image {
    pub w: usize,
    pub h: usize,
    pub rgb: Vec<u8>,
}

pub fn read_png(path: &Path) -> Result<Image, String> {
    let file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("image too large")?];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let (w, h) = (info.width as usize, info.height as usize);
    let channels = info.color_type.samples();
    let rgb = match channels {
        3 => buf[..w * h * 3].to_vec(),
        4 => buf[..w * h * 4]
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect(),
        1 => buf[..w * h].iter().flat_map(|&v| [v, v, v]).collect(),
        2 => buf[..w * h * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0]])
            .collect(),
        _ => return Err(format!("{}: {channels} channels", path.display())),
    };
    Ok(Image { w, h, rgb })
}

#[derive(Debug)]
pub struct Diff {
    /// Share of pixels that differ.
    pub total: f64,
    /// The tile with the largest share of differing pixels: (share, x, y) in pixels.
    pub worst_tile: (f64, usize, usize),
    /// Tiles over the tile tolerance.
    pub bad_tiles: usize,
    /// Their indices, row-major (what `bless` records as volatile).
    pub bad_list: Vec<usize>,
    /// Of those, tiles where most differing pixels are near black here and lit in the reference.
    pub went_dark: usize,
    pub pass: bool,
}

fn luma(p: &[u8]) -> u32 {
    (p[0] as u32 * 54 + p[1] as u32 * 183 + p[2] as u32 * 19) >> 8
}

/// Compares `img` against `reference`, which must be the same size.
/// `volatile` lists tiles (by index, row-major) that change between correct runs, such as
/// the lightning and fire in the Zolar still; they are left out of every count.
pub fn compare(
    img: &Image,
    reference: &Image,
    tol: &Tolerance,
    volatile: &[usize],
) -> Result<Diff, String> {
    if (img.w, img.h) != (reference.w, reference.h) {
        return Err(format!(
            "size {}x{} against the reference's {}x{}",
            img.w, img.h, reference.w, reference.h
        ));
    }
    let (w, h) = (img.w, img.h);
    let (tw, th) = (w.div_ceil(TILE), h.div_ceil(TILE));
    let mut tile_diff = vec![0u32; tw * th];
    // Differing pixels that are near black here and lit in the reference.
    let mut tile_dark = vec![0u32; tw * th];
    let mut differing = 0u64;
    let mut counted = 0u64;
    let mut skip = vec![false; tw * th];
    for &t in volatile {
        if t < skip.len() {
            skip[t] = true;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 3;
            let (a, b) = (&img.rgb[i..i + 3], &reference.rgb[i..i + 3]);
            let t = (y / TILE) * tw + x / TILE;
            if skip[t] {
                continue;
            }
            counted += 1;
            if a.iter().zip(b).any(|(p, q)| p.abs_diff(*q) > tol.pixel) {
                differing += 1;
                tile_diff[t] += 1;
                if luma(a) < 24 && luma(b) >= 48 {
                    tile_dark[t] += 1;
                }
            }
        }
    }
    let mut worst = (0.0, 0, 0);
    let (mut bad, mut dark, mut bad_list) = (0, 0, Vec::new());
    for ty in 0..th {
        for tx in 0..tw {
            let t = ty * tw + tx;
            let px = ((w - tx * TILE).min(TILE) * (h - ty * TILE).min(TILE)) as f64;
            let share = tile_diff[t] as f64 / px;
            if share > worst.0 {
                worst = (share, tx * TILE, ty * TILE);
            }
            if share > tol.tile {
                bad += 1;
                bad_list.push(t);
                if tile_dark[t] * 2 > tile_diff[t] {
                    dark += 1;
                }
            }
        }
    }
    let total = differing as f64 / counted.max(1) as f64;
    Ok(Diff {
        total,
        worst_tile: worst,
        bad_tiles: bad,
        bad_list,
        went_dark: dark,
        pass: total <= tol.total && bad == 0,
    })
}

/// The settings that change what a capture shows. The route copies the owner's settings.txt,
/// so a reference belongs to these values, not only to a version and scale.
const VISUAL_KEYS: [&str; 14] = [
    "APH_RES_SCALE",
    "APH_SMOOTH_EDGES",
    "APH_ANISO",
    "APH_TRILINEAR",
    "APH_TEX_QUALITY",
    "APH_UPSCALE",
    "APH_SHARPNESS",
    "APH_BRIGHTNESS",
    "APH_BLOOM",
    "APH_FAR_DETAIL",
    "APH_FOV",
    "APH_CAM_DIST",
    "APH_ASPECT",
    "APH_ARMOR_LOOK",
];

/// The run's visual settings from its settings.txt (the last value of each key wins, as in the
/// game), as `K=V` lines in key order.
pub fn visual_settings(run: &Path) -> String {
    let text = fs::read_to_string(run.join("settings.txt")).unwrap_or_default();
    let mut out = String::new();
    for key in VISUAL_KEYS {
        let value = text
            .lines()
            .filter_map(|l| l.trim().split_once('='))
            .filter(|(k, _)| k.trim() == key)
            .map(|(_, v)| v.trim())
            .next_back()
            // Off is the same picture as before the setting existed, so the same reference.
            .filter(|v| (key, *v) != ("APH_SMOOTH_EDGES", "off"));
        if let Some(v) = value {
            out.push_str(&format!("{key}={v}\n"));
        }
    }
    out
}

/// Where the reference set for a version (`u120` or `d100`) and a run's visual settings lives:
/// STACK/reference/<ver>-<first 8 hex digits of the settings' SHA-256>.
pub fn reference_dir(stack: &Path, ver: &str, settings: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(settings.as_bytes());
    let short: String = hash[..4].iter().map(|b| format!("{b:02x}")).collect();
    stack.join("reference").join(format!("{ver}-{short}"))
}

/// Makes runs' still captures the reference for their version and settings, replacing any
/// earlier one: the first run's captures are the reference, and tiles that differ between it
/// and any other run are recorded as volatile (capture-N.volatile, one tile index a line).
/// Only for runs whose captures were looked at and found right, all with the same settings.
pub fn bless(runs: &[PathBuf], stack: &Path, ver: &str) -> Result<PathBuf, String> {
    let first = runs.first().ok_or("no run")?;
    let settings = visual_settings(first);
    for r in &runs[1..] {
        if visual_settings(r) != settings {
            return Err(format!("{} has other visual settings", r.display()));
        }
    }
    let dir = reference_dir(stack, ver, &settings);
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut notes = Vec::new();
    for n in STILLS {
        let name = format!("capture-{n}.png");
        let src = first.join(&name);
        let base = read_png(&src)?;
        let mut volatile = std::collections::BTreeSet::new();
        for r in &runs[1..] {
            let d = compare(&read_png(&r.join(&name))?, &base, &DEFAULT, &[])?;
            volatile.extend(d.bad_list);
        }
        let volatile = dilate(&volatile, base.w.div_ceil(TILE), base.h.div_ceil(TILE));
        fs::copy(&src, dir.join(&name)).map_err(|e| format!("{}: {e}", src.display()))?;
        let list: String = volatile.iter().map(|t| format!("{t}\n")).collect();
        fs::write(dir.join(format!("capture-{n}.volatile")), list).map_err(|e| e.to_string())?;
        notes.push(format!("capture {n}: {} volatile tiles", volatile.len()));
    }
    fs::write(dir.join("settings.txt"), &settings).map_err(|e| e.to_string())?;
    let sources: String = runs.iter().map(|r| format!("{}\n", r.display())).collect();
    fs::write(dir.join("source.txt"), sources).map_err(|e| e.to_string())?;
    println!("{}", notes.join("; "));
    Ok(dir)
}

/// The volatile tiles and their eight neighbours: what moved in the reference runs (Ratchet's
/// idle, the NPC on the stairs, the lightning) moves a little further in others.
pub(crate) fn dilate(
    tiles: &std::collections::BTreeSet<usize>,
    tw: usize,
    th: usize,
) -> std::collections::BTreeSet<usize> {
    let mut out = std::collections::BTreeSet::new();
    for &t in tiles {
        let (tx, ty) = ((t % tw) as isize, (t / tw) as isize);
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (x, y) = (tx + dx, ty + dy);
                if x >= 0 && y >= 0 && (x as usize) < tw && (y as usize) < th {
                    out.insert(y as usize * tw + x as usize);
                }
            }
        }
    }
    out
}

pub(crate) fn read_volatile(path: &Path) -> Vec<usize> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

/// Compares a run's still captures with the reference set. `None` when there is no reference
/// for this version and scale yet; otherwise one summary line and whether every still passed.
pub fn check_run(run: &Path, reference: &Path, tol: &Tolerance) -> Option<(String, bool)> {
    if !reference.is_dir() {
        return None;
    }
    let mut parts = Vec::new();
    let mut ok = true;
    for n in STILLS {
        let name = format!("capture-{n}.png");
        let (ours, theirs) = (run.join(&name), reference.join(&name));
        if !theirs.exists() {
            continue;
        }
        let volatile = read_volatile(&reference.join(format!("capture-{n}.volatile")));
        let verdict = read_png(&ours)
            .and_then(|a| read_png(&theirs).and_then(|b| compare(&a, &b, tol, &volatile)));
        match verdict {
            Ok(d) => {
                ok &= d.pass;
                parts.push(format!(
                    "{n} {} ({:.2}% of pixels differ, worst tile {:.0}% at {},{}, {} tiles over, {} went dark)",
                    if d.pass { "match" } else { "DIFFERS" },
                    d.total * 100.0,
                    d.worst_tile.0 * 100.0,
                    d.worst_tile.1,
                    d.worst_tile.2,
                    d.bad_tiles,
                    d.went_dark
                ));
            }
            Err(e) => {
                ok = false;
                parts.push(format!("{n} ERROR {e}"));
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some((
        format!(
            "visual: {} against {}: {}",
            if ok { "PASS" } else { "FAIL" },
            reference.display(),
            parts.join("; ")
        ),
        ok,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(w: usize, h: usize, v: u8) -> Image {
        Image {
            w,
            h,
            rgb: vec![v; w * h * 3],
        }
    }

    fn noisy(w: usize, h: usize) -> Image {
        // A textured picture: a deterministic pattern of mid-range values.
        let rgb = (0..w * h * 3)
            .map(|i| (60 + ((i * 2654435761usize) >> 7) % 120) as u8)
            .collect();
        Image { w, h, rgb }
    }

    #[test]
    fn identical_images_pass() {
        let a = noisy(320, 180);
        let d = compare(&a, &a, &DEFAULT, &[]).unwrap();
        assert!(d.pass && d.total == 0.0 && d.bad_tiles == 0);
    }

    #[test]
    fn small_noise_passes() {
        let a = noisy(320, 180);
        let mut b = noisy(320, 180);
        for (i, v) in b.rgb.iter_mut().enumerate() {
            if i % 7 == 0 {
                *v = v.saturating_add(10);
            }
        }
        // A few scattered pixels fully different, as particles and foliage edges are.
        for i in (0..b.rgb.len()).step_by(3 * 997) {
            b.rgb[i] = 255;
        }
        assert!(compare(&b, &a, &DEFAULT, &[]).unwrap().pass);
    }

    #[test]
    fn a_small_black_object_fails() {
        let a = noisy(1280, 720);
        let mut b = noisy(1280, 720);
        // A 40x30 rock gone black: 0.13% of the picture, under the total tolerance.
        for y in 500..530 {
            for x in 1150..1190 {
                let i = (y * 1280 + x) * 3;
                b.rgb[i..i + 3].fill(4);
            }
        }
        let d = compare(&b, &a, &DEFAULT, &[]).unwrap();
        assert!(d.total < DEFAULT.total);
        assert!(!d.pass && d.bad_tiles >= 1 && d.went_dark >= 1, "{d:?}");
    }

    #[test]
    fn size_mismatch_is_an_error() {
        assert!(compare(&flat(10, 10, 0), &flat(20, 10, 0), &DEFAULT, &[]).is_err());
    }

    #[test]
    fn settings_pick_the_reference() {
        let dir = std::env::temp_dir().join(format!("aph-visual-s-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("settings.txt"),
            "APH_KBM=1\nAPH_ANISO=4\nAPH_RES_SCALE=1.5\n# c\nAPH_ANISO=16\n",
        )
        .unwrap();
        let s = visual_settings(&dir);
        assert_eq!(s, "APH_RES_SCALE=1.5\nAPH_ANISO=16\n");
        // Smooth edges has its own reference; off is the picture from before the setting.
        let with = |edges: &str| {
            fs::write(
                dir.join("settings.txt"),
                format!("APH_SMOOTH_EDGES={edges}\n"),
            )
            .unwrap();
            visual_settings(&dir)
        };
        assert_eq!(
            (with("off"), with("taa")),
            (String::new(), "APH_SMOOTH_EDGES=taa\n".into())
        );
        let stack = Path::new("/stack");
        assert_eq!(
            reference_dir(stack, "u120", &s),
            reference_dir(stack, "u120", &s)
        );
        assert_ne!(
            reference_dir(stack, "u120", &s),
            reference_dir(stack, "u120", "APH_ANISO=4\n")
        );
        assert_ne!(
            reference_dir(stack, "u120", &s),
            reference_dir(stack, "d100", &s)
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn png_round_trip() {
        let dir = std::env::temp_dir().join(format!("aph-visual-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.png");
        let img = noisy(33, 17);
        let mut enc = png::Encoder::new(fs::File::create(&p).unwrap(), 33, 17);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(&img.rgb)
            .unwrap();
        let back = read_png(&p).unwrap();
        assert_eq!((back.w, back.h), (33, 17));
        assert_eq!(back.rgb, img.rgb);
        fs::remove_dir_all(&dir).unwrap();
    }
}
