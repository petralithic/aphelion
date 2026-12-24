//! `hud-msdf`: turns a HUD font or icon texture into an MSDF texture with the same UV layout.
//!
//! ```text
//! hud-msdf bake SRC.png OUT.png [--scale N] [--range R] [--inset T] [--crop X,Y,W,H]
//! hud-msdf sweep SRC.png [--scale N] [--range R]
//! hud-msdf stats SRC.png...
//! hud-msdf decal SRC.png OUT [--scale N] [--range R] [--max-colours K] [--tol T] [--base]
//! hud-msdf scan SRC.png...
//! hud-msdf pack DUMP OUT [--recipe FILE] [--jobs N] [--force]
//! ```
//!
//! `pack` bakes the game's whole vector UI pack from a texture dump ([`recipe`]).
//!
//! `decal` and `scan` are for world signs, decals and logos ([`decal`]).
//!
//! `stats` says which textures suit: an MSDF holds one shape, so the source's alpha should be
//! all but two-valued (a hard-edged glyph). A glow or grey levels inside are lost.
//!
//! The source's alpha is traced into outlines where the GPU's bilinear filter crosses one half
//! (`contour`: straight segments, corners where the source puts them). Each traced shape gets a multi-channel signed distance
//! field (fdsm, a Rust msdfgen) over its own box, and the boxes go into one image `N` times the
//! source's size where the shape nearest the texel wins. RGB is the MSDF, A the true distance; a
//! texel holds `0.5 + d / R` with `d` in output texels, inside positive.
//!
//! The bake checks itself: the MSDF, sampled at every source texel's centre, must say inside
//! exactly where the source's alpha is at least one half. It prints how many texels differ and
//! writes `OUT.diff.png` (red: the source has it and the outline lost it; blue: the reverse).
//! `--crop` also writes `OUT.crop.png`: that part of the source at four times its size, the
//! source sampled bilinearly on the left and the MSDF on the right, as the HUD pass draws them.
//!
//! Stroke weight is matched glyph by glyph: each glyph's edges move in or out until its
//! anti-aliased ink at 4x zoom equals the source's bilinear alpha over the same area (the bake
//! prints how close every glyph came). `--inset T` instead moves every edge in by `T` source
//! texels; `sweep` prints the check and the ink for insets from -0.4 to 0.5.

use std::path::{Path, PathBuf};

use fdsm::bezier::scanline::FillRule;
use fdsm::correct_error::{ErrorCorrectionConfig, correct_error_mtsdf};
use fdsm::generate::generate_mtsdf;
use fdsm::render::correct_sign_mtsdf;
use fdsm::shape::{Contour, Shape};
use image::{ImageBuffer, Rgba};

mod contour;
mod decal;
mod layers;
mod recipe;

const USAGE: &str = "hud-msdf bake SRC.png OUT.png [--scale N] [--range R] [--inset T] [--crop X,Y,W,H]\nhud-msdf sweep SRC.png [--scale N] [--range R]\nhud-msdf stats SRC.png...\nhud-msdf layers SRC.png OUT.png [--scale N] [--range R] [--max-layers K]\nhud-msdf decal SRC.png OUT [--scale N] [--range R] [--max-colours K] [--tol T] [--base]\nhud-msdf scan SRC.png...\nhud-msdf pack DUMP OUT [--recipe FILE] [--jobs N] [--force]";

/// Edge colouring: a turn sharper than about 3 degrees splits channels (msdfgen's default).
const SIN_ALPHA: f64 = 0.05;
type Rgba32 = ImageBuffer<Rgba<f32>, Vec<f32>>;

/// An RGBA8 image, straight alpha, rows top down.
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

fn read_png(p: &Path) -> Result<Image, String> {
    let f = std::fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut d = png::Decoder::new(std::io::BufReader::new(f));
    // Eight bits a channel whatever the file holds: a 16-bit PNG's samples are two bytes.
    d.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = d.read_info().map_err(|e| format!("{}: {e}", p.display()))?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("PNG too large")?];
    let info = r
        .next_frame(&mut buf)
        .map_err(|e| format!("{}: {e}", p.display()))?;
    let n = (info.width * info.height) as usize;
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..n * 4].to_vec(),
        png::ColorType::Rgb => buf[..n * 3]
            .chunks(3)
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf[..n * 2]
            .chunks(2)
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        png::ColorType::Grayscale => buf[..n].iter().flat_map(|&g| [255, 255, 255, g]).collect(),
        png::ColorType::Indexed => {
            return Err(format!("{}: palette left after EXPAND", p.display()));
        }
    };
    Ok(Image {
        w: info.width,
        h: info.height,
        rgba,
    })
}

fn write_png(p: &Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    let f = std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut e = png::Encoder::new(std::io::BufWriter::new(f), w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let mut wr = e.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(rgba).map_err(|e| e.to_string())
}

/// The source's alpha at one half: what the game's alpha test and blend treat as the glyph.
fn threshold(src: &Image) -> Vec<bool> {
    src.rgba.chunks(4).map(|p| p[3] >= 128).collect()
}

/// One traced shape (a connected piece of the thresholded alpha, holes included), in source
/// texel units with (0, 0) the atlas's top left corner, and its box.
struct Traced {
    shape: Shape<Contour>,
    min: (f64, f64),
    max: (f64, f64),
}

/// The MTSDF of every traced shape, `scale` times the source's size, `range` output texels.
fn bake(traced: Vec<Traced>, w: u32, h: u32, scale: f64, range: f64) -> Rgba32 {
    let mut atlas = Rgba32::from_pixel(w, h, Rgba([0.0; 4]));
    // Which shape each texel's field came from (0: none).
    let mut owner = vec![0u32; (w * h) as usize];
    let margin = (range / 2.0).ceil() + 1.0;
    for (i, t) in traced.into_iter().enumerate() {
        let x0 = (t.min.0 * scale - margin).floor().max(0.0);
        let y0 = (t.min.1 * scale - margin).floor().max(0.0);
        let x1 = (t.max.0 * scale + margin).ceil().min(f64::from(w));
        let y1 = (t.max.1 * scale + margin).ceil().min(f64::from(h));
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let mut shape = t.shape;
        let to_box = nalgebra::Affine2::from_matrix_unchecked(nalgebra::Matrix3::new(
            scale, 0.0, -x0, 0.0, scale, -y0, 0.0, 0.0, 1.0,
        ));
        fdsm::transform::Transform::transform(&mut shape, &to_box);
        let colored = Shape::edge_coloring_simple(shape, SIN_ALPHA, 0x5eed_0000 + i as u64);
        let prepared = colored.prepare();
        let mut sub = Rgba32::new((x1 - x0) as u32, (y1 - y0) as u32);
        generate_mtsdf(&prepared, range, &mut sub);
        correct_error_mtsdf(
            &mut sub,
            &colored,
            &prepared,
            range,
            &ErrorCorrectionConfig::default(),
        );
        correct_sign_mtsdf(&mut sub, &prepared, FillRule::Nonzero);
        // Union of shapes: the larger signed distance (nearer the inside) wins the texel.
        for (sx, sy, p) in sub.enumerate_pixels() {
            let (ax, ay) = (sx + x0 as u32, sy + y0 as u32);
            if p.0[3] > atlas.get_pixel(ax, ay).0[3] {
                atlas.put_pixel(ax, ay, *p);
                owner[(ay * w + ax) as usize] = i as u32 + 1;
            }
        }
    }
    // Where two shapes' fields meet, filtering mixes channels that belong to different edges,
    // which can put a false edge between them: those texels keep the true distance alone.
    let at = |x: u32, y: u32| owner[(y * w + x) as usize];
    for y in 0..h {
        for x in 0..w {
            let o = at(x, y);
            let edge = (x > 0 && at(x - 1, y) != o)
                || (x + 1 < w && at(x + 1, y) != o)
                || (y > 0 && at(x, y - 1) != o)
                || (y + 1 < h && at(x, y + 1) != o);
            if edge {
                let p = atlas.get_pixel_mut(x, y);
                p.0 = [p.0[3]; 4];
            }
        }
    }
    atlas
}

const fn median(p: [f32; 4]) -> f32 {
    p[0].min(p[1]).max(p[0].max(p[1]).min(p[2]))
}

/// The atlas sampled bilinearly at (u, v) in its texels, as a GPU's linear filter does.
fn sample(a: &Rgba32, u: f64, v: f64) -> [f32; 4] {
    let (x, y) = (u - 0.5, v - 0.5);
    let (fx, fy) = (x.floor(), y.floor());
    let (tx, ty) = ((x - fx) as f32, (y - fy) as f32);
    let at = |ix: f64, iy: f64| {
        let cx = ix.clamp(0.0, f64::from(a.width() - 1)) as u32;
        let cy = iy.clamp(0.0, f64::from(a.height() - 1)) as u32;
        a.get_pixel(cx, cy).0
    };
    let (p00, p10, p01, p11) = (
        at(fx, fy),
        at(fx + 1.0, fy),
        at(fx, fy + 1.0),
        at(fx + 1.0, fy + 1.0),
    );
    std::array::from_fn(|c| {
        let top = p00[c] + (p10[c] - p00[c]) * tx;
        let bot = p01[c] + (p11[c] - p01[c]) * tx;
        top + (bot - top) * ty
    })
}

/// 8 bits a channel, every edge moved in by `shift` (in the field's units: texels over range).
fn quantize(a: &Rgba32, shift: f32) -> Vec<u8> {
    quantize_by(a, |_, _| shift)
}

/// [`quantize`] with each texel's edges moved in by `shift(x, y)`.
fn quantize_by(a: &Rgba32, shift: impl Fn(u32, u32) -> f32) -> Vec<u8> {
    a.enumerate_pixels()
        .flat_map(|(x, y, p)| {
            let t = shift(x, y);
            p.0.map(|v| ((v - t).clamp(0.0, 1.0) * 255.0).round() as u8)
        })
        .collect()
}

fn dequantize(w: u32, h: u32, q: &[u8]) -> Rgba32 {
    Rgba32::from_raw(w, h, q.iter().map(|&v| f32::from(v) / 255.0).collect()).expect("size")
}

struct Check {
    lost: usize,
    extra: usize,
    inside: usize,
    diff: Vec<u8>,
}

/// The source's thresholded alpha against the 8-bit MSDF sampled at each source texel's centre.
fn check(src: &Image, bin: &[bool], msdf: &Rgba32, scale: f64) -> Check {
    let mut c = Check {
        lost: 0,
        extra: 0,
        inside: 0,
        diff: vec![0; (src.w * src.h * 4) as usize],
    };
    for y in 0..src.h as usize {
        for x in 0..src.w as usize {
            let want = bin[y * src.w as usize + x];
            let got = median(sample(
                msdf,
                (x as f64 + 0.5) * scale,
                (y as f64 + 0.5) * scale,
            )) > 0.5;
            let i = (y * src.w as usize + x) * 4;
            let px: [u8; 4] = match (want, got) {
                (true, true) => [255, 255, 255, 255],
                (true, false) => [255, 0, 0, 255],
                (false, true) => [0, 96, 255, 255],
                (false, false) => [0, 0, 0, 255],
            };
            c.diff[i..i + 4].copy_from_slice(&px);
            c.inside += usize::from(want);
            c.lost += usize::from(want && !got);
            c.extra += usize::from(!want && got);
        }
    }
    c
}

/// A crop of the source at 4x: bilinear source alpha on the left, the MSDF with the HUD pass's
/// screen-space anti-aliasing on the right, white on dark grey.
fn crop(src: &Image, msdf: &Rgba32, scale: f64, range: f64, r: [u32; 4]) -> (u32, u32, Vec<u8>) {
    const Z: u32 = 4;
    let [cx, cy, cw, ch] = r;
    let (ow, oh) = (cw * Z * 2 + 8, ch * Z);
    let mut out = vec![0u8; (ow * oh * 4) as usize];
    let alpha = Rgba32::from_fn(src.w, src.h, |x, y| {
        Rgba([
            0.0,
            0.0,
            0.0,
            f32::from(src.rgba[((y * src.w + x) * 4 + 3) as usize]) / 255.0,
        ])
    });
    // Screen pixels per MSDF texel at this zoom, and the distance range in screen pixels.
    let px_range = (range * f64::from(Z) / scale).max(1.0) as f32;
    for oy in 0..oh {
        for ox in 0..ow {
            let i = ((oy * ow + ox) * 4) as usize;
            let a = if ox < cw * Z {
                let (u, v) = (
                    f64::from(cx) + (f64::from(ox) + 0.5) / f64::from(Z),
                    f64::from(cy) + (f64::from(oy) + 0.5) / f64::from(Z),
                );
                sample(&alpha, u, v)[3]
            } else if ox >= cw * Z + 8 {
                let lx = ox - cw * Z - 8;
                let (u, v) = (
                    f64::from(cx) + (f64::from(lx) + 0.5) / f64::from(Z),
                    f64::from(cy) + (f64::from(oy) + 0.5) / f64::from(Z),
                );
                let d = median(sample(msdf, u * scale, v * scale)) - 0.5;
                (d * px_range + 0.5).clamp(0.0, 1.0)
            } else {
                out[i..i + 4].copy_from_slice(&[200, 40, 40, 255]);
                continue;
            };
            let g = (40.0 + a * 215.0) as u8;
            out[i..i + 4].copy_from_slice(&[g, g, g, 255]);
        }
    }
    (ow, oh, out)
}

/// Ink per glyph: each 8-connected group of source texels with any alpha (a glyph, or one part
/// of it), the MSDF's anti-aliased coverage at 4x zoom (as `crop` draws it) summed over the
/// group's box, divided by the source's bilinear alpha summed over the same samples. 1 is the
/// same stroke weight; below 1 the vector strokes are thinner or lighter.
fn coverage(src: &Image, msdf: &Rgba32, scale: f64, range: f64) -> Vec<Part> {
    const Z: usize = 4;
    let (w, h) = (src.w as usize, src.h as usize);
    let a = |x: usize, y: usize| src.rgba[(y * w + x) * 4 + 3];
    let alpha = Rgba32::from_fn(src.w, src.h, |x, y| {
        Rgba([0.0, 0.0, 0.0, f32::from(a(x as usize, y as usize)) / 255.0])
    });
    let px_range = (range * Z as f64 / scale).max(1.0) as f32;
    let mut seen = vec![false; w * h];
    let mut out = Vec::new();
    for sy in 0..h {
        for sx in 0..w {
            if seen[sy * w + sx] || a(sx, sy) == 0 {
                continue;
            }
            let (mut x0, mut y0, mut x1, mut y1, mut n) = (sx, sy, sx, sy, 0usize);
            let mut stack = vec![(sx, sy)];
            seen[sy * w + sx] = true;
            while let Some((x, y)) = stack.pop() {
                n += 1;
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                for (dx, dy) in [
                    (-1i64, -1i64),
                    (0, -1),
                    (1, -1),
                    (-1, 0),
                    (1, 0),
                    (-1, 1),
                    (0, 1),
                    (1, 1),
                ] {
                    let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                    if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                        continue;
                    }
                    let (nx, ny) = (nx as usize, ny as usize);
                    if !seen[ny * w + nx] && a(nx, ny) != 0 {
                        seen[ny * w + nx] = true;
                        stack.push((nx, ny));
                    }
                }
            }
            if n < 6 {
                continue;
            }
            let (bx0, by0) = (x0.saturating_sub(1), y0.saturating_sub(1));
            let (bx1, by1) = ((x1 + 2).min(w), (y1 + 2).min(h));
            let (mut want, mut got) = (0.0f64, 0.0f64);
            for oy in by0 * Z..by1 * Z {
                for ox in bx0 * Z..bx1 * Z {
                    let (u, v) = ((ox as f64 + 0.5) / Z as f64, (oy as f64 + 0.5) / Z as f64);
                    want += f64::from(sample(&alpha, u, v)[3]);
                    let d = median(sample(msdf, u * scale, v * scale)) - 0.5;
                    got += f64::from((d * px_range + 0.5).clamp(0.0, 1.0));
                }
            }
            if want > 0.0 {
                out.push(Part {
                    bx: [bx0, by0, bx1, by1],
                    ink: got / want,
                });
            }
        }
    }
    out
}

/// A glyph part (see [`coverage`]): its box in source texels (end exclusive) and its ink as a
/// share of the source's.
struct Part {
    bx: [usize; 4],
    ink: f64,
}

/// Mean ink ratio, mean and worst distance from 1, and the share within 2%.
fn coverage_line(parts: &[Part]) -> String {
    let r: Vec<f64> = parts.iter().map(|p| p.ink).collect();
    let r = &r[..];
    let n = r.len().max(1) as f64;
    let mean = r.iter().sum::<f64>() / n;
    let dev = r.iter().map(|v| (v - 1.0).abs()).sum::<f64>() / n;
    let worst = r.iter().map(|v| (v - 1.0).abs()).fold(0.0, f64::max);
    let ok = r.iter().filter(|v| (*v - 1.0).abs() <= 0.02).count();
    format!(
        "ink {mean:.3} of the source over {} glyph parts, off by {:.1}% on average, {:.1}% at worst, {:.0}% within 2%",
        r.len(),
        dev * 100.0,
        worst * 100.0,
        100.0 * ok as f64 / n
    )
}

/// Each glyph part's inset (source texels) that gives it the source's ink: two secant steps from
/// insets 0.05 and 0.15 (ink falls almost linearly as the edge moves in), clamped to -0.3..0.45.
/// Returns the field and the parts' final ink.
fn fit(src: &Image, atlas: &Rgba32, scale: u32, range: f64) -> (Vec<u8>, Vec<Part>) {
    let (sw, sh) = (src.w as usize, src.h as usize);
    let k = |t: f64| (t * f64::from(scale) / range) as f32;
    let field = |owner: &[u32], ts: &[f64], other: f64| {
        quantize_by(atlas, |x, y| {
            let (sx, sy) = ((x / scale) as usize, (y / scale) as usize);
            let o = owner[sy * sw + sx];
            k(if o == u32::MAX { other } else { ts[o as usize] })
        })
    };
    let m = |q: &[u8]| dequantize(atlas.width(), atlas.height(), q);
    let a = coverage(src, &m(&quantize(atlas, k(0.05))), f64::from(scale), range);
    let mut owner = vec![u32::MAX; sw * sh];
    for (i, p) in a.iter().enumerate() {
        for y in p.bx[1]..p.bx[3] {
            for x in p.bx[0]..p.bx[2] {
                owner[y * sw + x] = i as u32;
            }
        }
    }
    let mut prev: Vec<(f64, f64)> = a.iter().map(|p| (0.05, p.ink)).collect();
    let mut cur: Vec<(f64, f64)> =
        coverage(src, &m(&quantize(atlas, k(0.15))), f64::from(scale), range)
            .iter()
            .map(|p| (0.15, p.ink))
            .collect();
    let mut q = Vec::new();
    let mut parts = Vec::new();
    for _ in 0..2 {
        let ts: Vec<f64> = prev
            .iter()
            .zip(&cur)
            .map(|(&(t0, r0), &(t1, r1))| {
                let slope = if (r1 - r0).abs() > 1e-6 {
                    (r1 - r0) / (t1 - t0)
                } else {
                    -0.5
                };
                (t1 + (1.0 - r1) / slope).clamp(-0.3, 0.45)
            })
            .collect();
        q = field(&owner, &ts, 0.05);
        parts = coverage(src, &m(&q), f64::from(scale), range);
        prev = cur;
        cur = ts.iter().zip(&parts).map(|(&t, p)| (t, p.ink)).collect();
    }
    (q, parts)
}

fn with_suffix(p: &Path, s: &str) -> PathBuf {
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("out");
    p.with_file_name(format!("{stem}.{s}.png"))
}

/// The share of a texture's texels whose alpha is neither 0 nor 255, and of those inside.
fn stats(paths: &[String]) -> Result<(), String> {
    for p in paths {
        let src = read_png(Path::new(p))?;
        let a: Vec<u8> = src.rgba.chunks(4).map(|c| c[3]).collect();
        let part = a.iter().filter(|&&v| v != 0 && v != 255).count();
        let inside = a.iter().filter(|&&v| v >= 128).count();
        let white = src
            .rgba
            .chunks(4)
            .filter(|c| c[3] >= 128 && c[0].min(c[1]).min(c[2]) >= 240)
            .count();
        println!(
            "{p}: {}x{}, {:.1}% partial alpha, {:.1}% inside, {:.1}% of the inside white",
            src.w,
            src.h,
            100.0 * part as f64 / a.len() as f64,
            100.0 * inside as f64 / a.len() as f64,
            100.0 * white as f64 / inside.max(1) as f64
        );
    }
    Ok(())
}

fn layers_cmd(s: &str, o: &str, rest: &[String]) -> Result<(), String> {
    let (mut scale, mut range, mut k) = (4u32, 4.0f64, 4usize);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let v = it.next().ok_or(USAGE)?;
        match a.as_str() {
            "--scale" => scale = v.parse().map_err(|_| "--scale: a whole number")?,
            "--range" => range = v.parse().map_err(|_| "--range: a number")?,
            "--max-layers" => k = v.parse().map_err(|_| "--max-layers: a whole number")?,
            _ => return Err(USAGE.into()),
        }
    }
    layers::run(s, o, scale, range, k)
}

/// The command line, without the program name (`main.rs`).
///
/// # Errors
/// A usage line or the failed step.
pub fn run(args: &[String]) -> Result<(), String> {
    if let [c, paths @ ..] = args
        && c == "stats"
    {
        return stats(paths);
    }
    if let [c, rest @ ..] = args
        && c == "decal"
    {
        return decal::run(rest);
    }
    if let [c, rest @ ..] = args
        && c == "pack"
    {
        return recipe::run(rest);
    }
    if let [c, paths @ ..] = args
        && c == "scan"
    {
        decal::scan(paths);
        return Ok(());
    }
    if let [c, s, o, rest @ ..] = args
        && c == "layers"
    {
        return layers_cmd(s, o, rest);
    }
    let (cmd, src_path, out_path, rest) = match args {
        [c, s, rest @ ..] if c == "sweep" => (c, s, None, rest),
        [c, s, o, rest @ ..] if c == "bake" => (c, s, Some(o), rest),
        _ => return Err(USAGE.into()),
    };
    let (mut scale, mut range, mut inset, mut crop_rect) = (2u32, 4.0f64, None, None);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let v = it.next().ok_or(USAGE)?;
        match a.as_str() {
            "--scale" => scale = v.parse().map_err(|_| "--scale: a whole number")?,
            "--range" => range = v.parse().map_err(|_| "--range: a number")?,
            "--inset" => inset = Some(v.parse().map_err(|_| "--inset: a number")?),
            "--crop" => {
                let n: Vec<u32> = v.split(',').filter_map(|s| s.parse().ok()).collect();
                let [x, y, w, h] = n[..] else {
                    return Err("--crop X,Y,W,H".into());
                };
                crop_rect = Some([x, y, w, h]);
            }
            _ => return Err(USAGE.into()),
        }
    }
    let mut src = read_png(Path::new(src_path))?;
    if is_glyph_cache_page(Path::new(src_path), &src) {
        let noise = clear_unused(&mut src);
        if noise > 0 {
            println!("{src_path}: {noise} 8x8 blocks of unfilled cache cleared");
        }
    }
    let bin = threshold(&src);
    let t0 = std::time::Instant::now();
    let traced = contour::trace(&src);
    let (shapes, segments) = (
        traced.len(),
        traced
            .iter()
            .flat_map(|t| &t.shape.contours)
            .map(|c| c.segments.len())
            .sum::<usize>(),
    );
    let (w, h) = (src.w * scale, src.h * scale);
    let atlas = bake(traced, w, h, f64::from(scale), range);
    let shift = |t: f64| (t * f64::from(scale) / range) as f32;
    if cmd == "sweep" {
        for i in -8..=10 {
            let t = f64::from(i) * 0.05;
            let m = dequantize(w, h, &quantize(&atlas, shift(t)));
            let c = check(&src, &bin, &m, f64::from(scale));
            println!(
                "inset {t:+.2}: {} lost, {} extra of {}; {}",
                c.lost,
                c.extra,
                c.inside,
                coverage_line(&coverage(&src, &m, f64::from(scale), range))
            );
        }
        return Ok(());
    }
    let q = inset.map_or_else(
        || fit(&src, &atlas, scale, range).0,
        |t| quantize(&atlas, shift(t)),
    );
    let out = Path::new(out_path.ok_or(USAGE)?);
    write_png(out, w, h, &q)?;
    let msdf = dequantize(w, h, &q);
    let c = check(&src, &bin, &msdf, f64::from(scale));
    write_png(&with_suffix(out, "diff"), src.w, src.h, &c.diff)?;
    println!(
        "{}: {}x{} -> {}x{} range {range} inset {}: {shapes} shapes, {segments} cubic segments, {:.1} s",
        src_path,
        src.w,
        src.h,
        w,
        h,
        inset.map_or_else(|| "fitted per glyph".to_string(), |t| format!("{t}")),
        t0.elapsed().as_secs_f64()
    );
    println!(
        "check: {} source texels inside; {} lost, {} extra ({:.3}% of the inside)",
        c.inside,
        c.lost,
        c.extra,
        100.0 * (c.lost + c.extra) as f64 / c.inside.max(1) as f64
    );
    println!(
        "{}",
        coverage_line(&coverage(&src, &msdf, f64::from(scale), range))
    );
    if let Some(r) = crop_rect {
        let (cw, chh, px) = crop(&src, &msdf, f64::from(scale), range, r);
        write_png(&with_suffix(out, "crop"), cw, chh, &px)?;
    }
    Ok(())
}

/// Whether an image looks like a font page: some glyphs (texels at least half covered) on a
/// clear ground, hard-edged (few part-covered texels for the inside), not a mask or gradient.
#[must_use]
pub fn looks_like_glyphs(src: &Image) -> bool {
    let n = src.rgba.len() / 4;
    let (mut inside, mut part) = (0usize, 0usize);
    for p in src.rgba.as_chunks::<4>().0 {
        inside += usize::from(p[3] >= 128);
        part += usize::from(p[3] != 0 && p[3] != 255);
    }
    // At least 64 texels of ink, at most half the page, and a fringe no wider than the
    // strokes (small anti-aliased glyphs have about as many edge texels as inside ones).
    inside >= 64 && inside * 2 <= n && part <= inside * 2
}

/// A font page as the game uses it, baked: its MSDF (twice the source's size, range 4, each
/// glyph's weight fitted) and how many source texels the outline gets wrong.
pub struct Page {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    /// Source texels inside, and those the MSDF puts on the wrong side of the edge.
    pub inside: usize,
    pub wrong: usize,
}

/// Whether `src_path` is a Scaleform glyph-cache page (one-channel B8, square 256 to 1024 texels a
/// side, matching `texpack::glyph_page_shape`).
fn is_glyph_cache_page(src_path: &Path, src: &Image) -> bool {
    src_path
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .and_then(recipe::parse_key)
        .is_some_and(|(w, h, fmt)| {
            fmt & 0x9F == 0x81
                && w == src.w
                && h == src.h
                && w == h
                && matches!(w, 256 | 512 | 1024)
        })
}

/// The side of the blocks [`clear_unused`] judges.
const BLOCK: u32 = 8;

/// Clears the parts of a glyph cache the game hasn't filled yet.
///
/// Scaleform leaves them as they were in memory, a noise of part-covered texels that would trace into thousands of
/// shapes (a pause page took six minutes to bake with them, a tenth of a second without). An
/// 8x8 block where over three quarters of the texels are neither clear nor solid is noise; a
/// glyph's anti-aliased fringe never covers that much of a block. Returns the blocks cleared.
pub fn clear_unused(src: &mut Image) -> usize {
    let mut cleared = 0;
    for by in (0..src.h).step_by(BLOCK as usize) {
        for bx in (0..src.w).step_by(BLOCK as usize) {
            let (x1, y1) = ((bx + BLOCK).min(src.w), (by + BLOCK).min(src.h));
            let at = |x: u32, y: u32| ((y * src.w + x) * 4 + 3) as usize;
            let (mut n, mut part) = (0u32, 0u32);
            for y in by..y1 {
                for x in bx..x1 {
                    let a = src.rgba[at(x, y)];
                    n += 1;
                    part += u32::from(a != 0 && a != 255);
                }
            }
            if part * 4 > n * 3 {
                for y in by..y1 {
                    for x in bx..x1 {
                        src.rgba[at(x, y)] = 0;
                    }
                }
                cleared += 1;
            }
        }
    }
    cleared
}

/// Bakes a font page ([`looks_like_glyphs`]) the way `bake` does with its defaults; clear its
/// unused parts first ([`clear_unused`]).
#[must_use]
pub fn bake_page(src: &Image) -> Page {
    let (scale, range) = (2u32, 4.0f64);
    let bin = threshold(src);
    let atlas = bake(
        contour::trace(src),
        src.w * scale,
        src.h * scale,
        f64::from(scale),
        range,
    );
    let (w, h) = (src.w * scale, src.h * scale);
    let q = fit(src, &atlas, scale, range).0;
    let c = check(src, &bin, &dequantize(w, h, &q), f64::from(scale));
    Page {
        w,
        h,
        rgba: q,
        inside: c.inside,
        wrong: c.lost + c.extra,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hud-msdf-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    /// A 64x64 page: two 8x12 solid "glyphs" on clear, or `fill` everywhere.
    fn page(fill: Option<u8>) -> Image {
        let rgba = (0..64 * 64)
            .flat_map(|i| {
                let (x, y) = (i % 64, i / 64);
                let ink = (8..20).contains(&y) && ((4..12).contains(&x) || (20..28).contains(&x));
                [255, 255, 255, fill.unwrap_or(if ink { 255 } else { 0 })]
            })
            .collect();
        Image { w: 64, h: 64, rgba }
    }

    #[test]
    fn glyphs_on_clear_bake_and_masks_do_not_count_as_glyphs() {
        let g = page(None);
        assert!(looks_like_glyphs(&g));
        assert!(!looks_like_glyphs(&page(Some(0))), "empty");
        assert!(!looks_like_glyphs(&page(Some(255))), "solid");
        assert!(!looks_like_glyphs(&page(Some(140))), "a soft mask");
        let mut noisy = page(None);
        // Noise in the lower half, as an unfilled cache holds: alternate texels part covered.
        for (i, px) in noisy.rgba.chunks_mut(4).enumerate().skip(64 * 32) {
            px[3] = if i % 2 == 0 { 90 } else { 170 };
        }
        assert_eq!(clear_unused(&mut noisy), 32);
        assert!(noisy.rgba.chunks(4).skip(64 * 32).all(|p| p[3] == 0));
        assert!(looks_like_glyphs(&noisy));
        let p = bake_page(&g);
        assert_eq!((p.w, p.h, p.rgba.len()), (128, 128, 128 * 128 * 4));
        assert_eq!(p.inside, 2 * 8 * 12);
        assert!(p.wrong * 20 < p.inside, "{} of {} wrong", p.wrong, p.inside);
    }

    #[test]
    fn a_16_bit_png_reads_as_its_8_bit_values() {
        let p = tmp("sixteen.png");
        {
            let f = std::fs::File::create(&p).unwrap();
            let mut e = png::Encoder::new(std::io::BufWriter::new(f), 2, 1);
            e.set_color(png::ColorType::Rgba);
            e.set_depth(png::BitDepth::Sixteen);
            let mut w = e.write_header().unwrap();
            // Two texels, big-endian 16-bit: (0x1234, 0x5678, 0x9ABC, 0xFFFF), then all 0x8000.
            let mut data = vec![0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xFF, 0xFF];
            data.extend([0x80, 0x00].repeat(4));
            w.write_image_data(&data).unwrap();
        }
        let img = read_png(&p).unwrap();
        assert_eq!((img.w, img.h), (2, 1));
        assert_eq!(img.rgba, [0x12, 0x56, 0x9A, 0xFF, 0x80, 0x80, 0x80, 0x80]);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn layers_refuses_an_image_too_narrow_for_its_colour_row() {
        let (src, out) = (tmp("narrow.png"), tmp("narrow.layers.png"));
        // One texel wide, four 16-texel colour bands down (each big enough to count as a
        // layer): at scale 1 the colour row has two texels.
        let bands = [
            [255u8, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ];
        let rgba: Vec<[u8; 4]> = bands.iter().flat_map(|c| [*c; 16]).collect();
        write_png(&src, 1, 64, rgba.as_flattened()).unwrap();
        let r = layers::run(src.to_str().unwrap(), out.to_str().unwrap(), 1, 4.0, 4);
        assert!(r.is_err(), "{r:?}");
        let _ = std::fs::remove_file(src);
    }

    #[test]
    fn bake_only_clears_unused_cache_on_scaleform_glyph_pages() {
        let img = |w, h| Image {
            w,
            h,
            rgba: Vec::new(),
        };
        for (name, w, h, want) in [
            ("dc3af34f59df6001-512x512-a1.png", 512, 512, true),
            ("0000000000000001-256x256-81.png", 256, 256, true),
            ("89948c43af99055e-1024x512-86.png", 1024, 512, false),
            ("0000000000000001-512x512-88.png", 512, 512, false),
            ("0000000000000001-512x512-a1.png", 256, 256, false),
            ("soft-icon.png", 512, 512, false),
        ] {
            assert_eq!(
                is_glyph_cache_page(Path::new(name), &img(w, h)),
                want,
                "{name}"
            );
        }

        // A non-glyph-cache texture with a translucent shape (alpha 180 over an aligned 8x8
        // block) keeps its shape when baked instead of having clear_unused wipe the block.
        let (src, out) = (
            tmp("0123456789abcdef-24x24-88.png"),
            tmp("soft-keep.out.png"),
        );
        let rgba: Vec<u8> = (0..24 * 24)
            .flat_map(|i| {
                let (x, y) = (i % 24, i / 24);
                let a = if (8..16).contains(&x) && (8..16).contains(&y) {
                    180
                } else {
                    0
                };
                [255, 255, 255, a]
            })
            .collect();
        write_png(&src, 24, 24, &rgba).unwrap();
        let args = [
            "bake",
            src.to_str().unwrap(),
            out.to_str().unwrap(),
            "--scale",
            "1",
            "--inset",
            "0",
        ]
        .map(str::to_string);
        run(&args).unwrap();
        let baked = read_png(&out).unwrap();
        assert!(
            baked.rgba[(12 * 24 + 12) * 4 + 3] > 128,
            "translucent shape on a non-glyph-cache texture was wiped"
        );
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(with_suffix(&out, "diff"));

        // A Scaleform glyph-cache page (256x256 B8) clears its unfilled noise block while
        // keeping its solid glyph.
        let (page_src, page_out) = (
            tmp("0123456789abcdef-256x256-a1.png"),
            tmp("glyph-page.out.png"),
        );
        let page_rgba: Vec<u8> = (0..256 * 256)
            .flat_map(|i| {
                let (x, y) = (i % 256, i / 256);
                let a = if (8..16).contains(&x) && (8..16).contains(&y) {
                    255
                } else if (128..136).contains(&x) && (128..136).contains(&y) {
                    if i % 2 == 0 { 160 } else { 180 }
                } else {
                    0
                };
                [255, 255, 255, a]
            })
            .collect();
        write_png(&page_src, 256, 256, &page_rgba).unwrap();
        let page_args = [
            "bake",
            page_src.to_str().unwrap(),
            page_out.to_str().unwrap(),
            "--scale",
            "1",
            "--inset",
            "0",
        ]
        .map(str::to_string);
        run(&page_args).unwrap();
        let baked_page = read_png(&page_out).unwrap();
        assert!(
            baked_page.rgba[(12 * 256 + 12) * 4 + 3] > 128,
            "solid glyph was lost"
        );
        assert_eq!(
            baked_page.rgba[(132 * 256 + 132) * 4 + 3],
            0,
            "unfilled cache noise was not cleared"
        );
        let _ = std::fs::remove_file(&page_src);
        let _ = std::fs::remove_file(&page_out);
        let _ = std::fs::remove_file(with_suffix(&page_out, "diff"));
    }
}
