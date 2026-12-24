//! `hud-msdf decal SRC.png OUT [--scale N] [--range R] [--max-colours K] [--tol T] [--base]`: a
//! world sign, decal or logo as vector colour layers with its wear kept as a residual.
//!
//! 1. Palette: the texture's own colours, found by k-means on a 3x3 median of the texels
//!    (premultiplied RGBA), with as few colours as reach a mean error of `T` (of 255), at most
//!    `K`. Each texel gets its nearest colour, cleaned by two passes of a 3x3 majority.
//! 2. Layers: colours by area, largest first. Layer `i` covers its own colour and every later
//!    layer's, so later layers paint over it and two layers never leave a seam between them. A
//!    texel's share of a layer is where its colour lies between the nearest colour in the layer
//!    and the nearest outside it; the shares are traced along the bilinear filter's half
//!    contour ([`crate::contour`]) and baked into a multi-channel signed distance field with the
//!    true distance in A ([`crate::bake`]), each layer's edges moved to keep its area.
//! 3. Residual: the source over the vector colours, per channel (0 to 2, stored halved), where
//!    the layers cover it. Wear, grime and shading stay; along the edges, where the source's
//!    blur would come back as a halo, it takes the mean of the solid texels next to it.
//!
//! The image (`OUT.png`, and `OUT.dds` with its mip chain) is `(B + K) W` by `H + 1` for a source
//! `W / N` by `H / N`: an optional base (`--base`, or when the source has transparent texels:
//! what shows outside every layer), the residual, then one block per layer (MSDF in RGB, true
//! distance in A, 0.5 on the edge, `R` output texels across the 0..1 range). The bottom row
//! holds the layers' colours (straight RGBA) in texels 0..K and, in the last texel, the meta
//! word: `K`, the base flag, `R` and the marker [`MARKER`] in R, G, B and A. Perihelion's layered
//! texture helper reads the marker and draws it as [`render`] does.
//!
//! The bake checks itself against the source at its own size (`DRIFT` when it strays):
//! the vector colours alone against the source's palette labels (shape), and the vector colours
//! times the residual against the source (colour). `OUT.preview.png` is the source bilinear at
//! 4x beside the vector colours alone and beside the final image.

use std::path::Path;

use crate::{Image, Rgba32, bake, read_png, sample, with_suffix, write_png};

/// The meta texel's A: this image is a decal, not a HUD layered image (whose last bottom-row
/// texel is 0).
pub const MARKER: u8 = 0xD5;
/// Mean error (of 255, largest channel) a palette must reach.
const TOL: f32 = 10.0;
/// Shape drift: labels that change outside the edge band, as a share of the texels.
const DRIFT_SHAPE: f64 = 0.01;
/// Colour drift: mean difference (of 255) of the final image at the source's size.
const DRIFT_COLOUR: f64 = 4.0;
/// A boundary texel pair steps less than this share of its colours' difference: soft.
const SOFT_STEP: f32 = 0.35;
/// False edges: soft boundary pairs, as a share of all boundary pairs between layers.
const DRIFT_FALSE_EDGES: f64 = 0.2;
/// Shapes with a box smaller than this (square source texels) are grime, left to the residual.
const MIN_SHAPE: f64 = 3.0;
/// Texels of edge replication around the source before tracing, so a layer that reaches the
/// border has its edge outside the image.
const PAD: u32 = 3;

type Px = [f32; 4];

fn px(src: &Image, x: i64, y: i64) -> Px {
    let cx = x.clamp(0, i64::from(src.w) - 1) as usize;
    let cy = y.clamp(0, i64::from(src.h) - 1) as usize;
    let p = &src.rgba[(cy * src.w as usize + cx) * 4..][..4];
    let a = f32::from(p[3]) / 255.0;
    [
        f32::from(p[0]) * a,
        f32::from(p[1]) * a,
        f32::from(p[2]) * a,
        f32::from(p[3]),
    ]
}

fn linf(a: Px, b: Px) -> f32 {
    (0..4).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max)
}

fn d2(a: Px, b: Px) -> f32 {
    (0..4).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum()
}

/// Premultiplied 0..255 to straight 0..1.
fn straight(p: Px) -> Px {
    let a = p[3] / 255.0;
    if a > 0.0 {
        [p[0] / 255.0 / a, p[1] / 255.0 / a, p[2] / 255.0 / a, a]
    } else {
        [0.0; 4]
    }
}

/// The 3x3 median of each channel (premultiplied): grime specks and dither go, edges stay.
#[must_use]
pub fn denoise(src: &Image) -> Vec<Px> {
    let (w, h) = (i64::from(src.w), i64::from(src.h));
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut ch = [[0f32; 9]; 4];
            let mut n = 0;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let p = px(src, x + dx, y + dy);
                    for c in 0..4 {
                        ch[c][n] = p[c];
                    }
                    n += 1;
                }
            }
            out.push(std::array::from_fn(|c| {
                ch[c].sort_by(f32::total_cmp);
                ch[c][4]
            }));
        }
    }
    out
}

fn nearest(cs: &[Px], p: Px) -> usize {
    (0..cs.len())
        .min_by(|&a, &b| d2(cs[a], p).total_cmp(&d2(cs[b], p)))
        .unwrap_or(0)
}

/// k-means with `k` centres, seeded farthest-first from the texel nearest the mean (no
/// randomness, so a bake is repeatable).
#[must_use]
pub fn kmeans(data: &[Px], k: usize) -> Vec<Px> {
    if data.is_empty() || k == 0 {
        return Vec::new();
    }
    let n = data.len() as f32;
    let mean: Px = std::array::from_fn(|c| data.iter().map(|p| p[c]).sum::<f32>() / n);
    let mut cs = vec![data[nearest(data, mean)]];
    while cs.len() < k {
        let far = data
            .iter()
            .copied()
            .max_by(|a, b| {
                let da = cs.iter().map(|c| d2(*c, *a)).fold(f32::MAX, f32::min);
                let db = cs.iter().map(|c| d2(*c, *b)).fold(f32::MAX, f32::min);
                da.total_cmp(&db)
            })
            .unwrap_or(mean);
        if cs.iter().any(|c| d2(*c, far) < 1.0) {
            break;
        }
        cs.push(far);
    }
    for _ in 0..16 {
        let mut sum = vec![[0f64; 4]; cs.len()];
        let mut cnt = vec![0u32; cs.len()];
        for p in data {
            let i = nearest(&cs, *p);
            cnt[i] += 1;
            for c in 0..4 {
                sum[i][c] += f64::from(p[c]);
            }
        }
        let mut moved = 0f32;
        for (i, c) in cs.iter_mut().enumerate() {
            if cnt[i] > 0 {
                let nc: Px = std::array::from_fn(|j| (sum[i][j] / f64::from(cnt[i])) as f32);
                moved = moved.max(linf(*c, nc));
                *c = nc;
            }
        }
        if moved < 0.25 {
            break;
        }
    }
    cs
}

fn mean_err(data: &[Px], cs: &[Px]) -> f32 {
    data.iter()
        .map(|p| linf(cs[nearest(cs, *p)], *p))
        .sum::<f32>()
        / data.len().max(1) as f32
}

/// The fewest colours (1 to `kmax`) whose mean error is within `tol`, with colours that come out
/// within a few levels of each other merged.
#[must_use]
pub fn palette(data: &[Px], kmax: usize, tol: f32) -> (Vec<Px>, f32) {
    // A sample keeps k-means quick on large textures; the colours are the same.
    let step = (data.len() / 16384).max(1);
    let sample: Vec<Px> = data.iter().step_by(step).copied().collect();
    let mut best = (Vec::new(), f32::MAX);
    for k in 1..=kmax.max(1) {
        let cs = kmeans(&sample, k);
        let e = mean_err(&sample, &cs);
        let done = e <= tol;
        best = (cs, e);
        if done {
            break;
        }
    }
    let mut merged: Vec<Px> = Vec::new();
    for c in best.0 {
        if !merged.iter().any(|m| linf(*m, c) <= 6.0) {
            merged.push(c);
        }
    }
    let e = mean_err(&sample, &merged);
    (merged, e)
}

/// Each texel's nearest colour, then a 3x3 majority (seven of nine) that clears specks but
/// keeps one-texel lines.
#[must_use]
pub fn labels(data: &[Px], w: u32, h: u32, cs: &[Px]) -> Vec<u8> {
    let mut l: Vec<u8> = data.iter().map(|p| nearest(cs, *p) as u8).collect();
    let (w, h) = (i64::from(w), i64::from(h));
    {
        let prev = l.clone();
        for y in 0..h {
            for x in 0..w {
                let mut votes = [0u8; 256];
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let (nx, ny) = ((x + dx).clamp(0, w - 1), (y + dy).clamp(0, h - 1));
                        votes[prev[(ny * w + nx) as usize] as usize] += 1;
                    }
                }
                let own = prev[(y * w + x) as usize];
                let (top, n) = votes
                    .iter()
                    .enumerate()
                    .max_by_key(|&(_, &n)| n)
                    .map_or((own as usize, 0), |(i, &n)| (i, n));
                if n >= 7 && n > votes[own as usize] {
                    l[(y * w + x) as usize] = top as u8;
                }
            }
        }
    }
    l
}

/// The share of the colour difference that two colours step across their boundary, over
/// three texels: near 1 for a hard edge, small for a gradient the palette cut in two.
const HARD: f32 = 0.6;

/// Colours that meet only along soft boundaries (a vignette, a shading ramp) merged into one,
/// so a gradient never becomes a vector edge: the residual keeps it. Repeated until every
/// remaining boundary is hard.
#[must_use]
pub fn merge_soft(
    data: &[Px],
    w: u32,
    h: u32,
    mut cs: Vec<Px>,
    mut l: Vec<u8>,
) -> (Vec<Px>, Vec<u8>) {
    loop {
        let k = cs.len();
        if k < 2 {
            return (cs, l);
        }
        let (mut step, mut n) = (vec![0f32; k * k], vec![0u32; k * k]);
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize;
                // Across the boundary over three texels (one each side of the pair), so an
                // edge anti-aliased over two texels still counts as hard.
                let (ws, hs) = (w as usize, h as usize);
                let (xs, ys) = (x as usize, y as usize);
                for (j, before, after) in [
                    (x + 1 < w).then(|| {
                        (
                            i + 1,
                            i - usize::from(xs > 0),
                            (i + 1) + usize::from(xs + 2 < ws),
                        )
                    }),
                    (y + 1 < h).then(|| {
                        (
                            i + ws,
                            i - if ys > 0 { ws } else { 0 },
                            i + ws + if ys + 2 < hs { ws } else { 0 },
                        )
                    }),
                ]
                .into_iter()
                .flatten()
                {
                    let (a, b) = (l[i] as usize, l[j] as usize);
                    if a != b {
                        let (a, b) = (a.min(b), a.max(b));
                        step[a * k + b] += linf(data[before], data[after]);
                        n[a * k + b] += 1;
                    }
                }
            }
        }
        let soft = (0..k)
            .flat_map(|a| ((a + 1)..k).map(move |b| (a, b)))
            .filter(|&(a, b)| n[a * k + b] >= 4)
            .map(|(a, b)| {
                let r = step[a * k + b] / n[a * k + b] as f32 / linf(cs[a], cs[b]).max(1.0);
                (r, a, b)
            })
            .filter(|&(r, _, _)| r < HARD)
            .min_by(|x, y| x.0.total_cmp(&y.0));
        let Some((_, a, b)) = soft else {
            return (cs, l);
        };
        let (na, nb) = (
            l.iter().filter(|&&v| v as usize == a).count() as f32,
            l.iter().filter(|&&v| v as usize == b).count() as f32,
        );
        cs[a] = std::array::from_fn(|c| (cs[a][c] * na + cs[b][c] * nb) / (na + nb).max(1.0));
        cs.remove(b);
        for v in &mut l {
            let u = *v as usize;
            if u == b {
                *v = a as u8;
            } else if u > b {
                *v -= 1;
            }
        }
    }
}

/// For each pair of opaque colours that share a boundary (16 texel pairs or more), the share of
/// its pairs where the source's step over three texels is under [`SOFT_STEP`] of the colours'
/// difference; the worst pair's. One colour pair cut through shading is enough to show.
fn false_edges(data: &[Px], w: u32, h: u32, cs: &[Px], l: &[u8], clear: &[bool]) -> f64 {
    let (ws, hs) = (w as usize, h as usize);
    let k = cs.len();
    let (mut soft, mut all) = (vec![0usize; k * k], vec![0usize; k * k]);
    for y in 0..hs {
        for x in 0..ws {
            let i = y * ws + x;
            for (j, before, after) in [
                (x + 1 < ws).then(|| {
                    (
                        i + 1,
                        i - usize::from(x > 0),
                        i + 1 + usize::from(x + 2 < ws),
                    )
                }),
                (y + 1 < hs).then(|| {
                    (
                        i + ws,
                        i - if y > 0 { ws } else { 0 },
                        i + ws + if y + 2 < hs { ws } else { 0 },
                    )
                }),
            ]
            .into_iter()
            .flatten()
            {
                let (a, b) = (l[i] as usize, l[j] as usize);
                if a == b || clear[a] || clear[b] {
                    continue;
                }
                let pair = a.min(b) * k + a.max(b);
                all[pair] += 1;
                if linf(data[before], data[after]) < SOFT_STEP * linf(cs[a], cs[b]).max(1.0) {
                    soft[pair] += 1;
                }
            }
        }
    }
    soft.iter()
        .zip(&all)
        .filter(|&(_, &n)| n >= 16)
        .map(|(&s, &n)| s as f64 / n as f64)
        .fold(0.0, f64::max)
}

/// Texels whose 3x3 holds more than one label: where the source's edges blur.
fn edge_band(l: &[u8], w: u32, h: u32) -> Vec<bool> {
    let (w, h) = (i64::from(w), i64::from(h));
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let own = l[(y * w + x) as usize];
            (-1..=1).any(|dy| {
                (-1..=1).any(|dx| {
                    let (nx, ny) = ((x + dx).clamp(0, w - 1), (y + dy).clamp(0, h - 1));
                    l[(ny * w + nx) as usize] != own
                })
            })
        })
        .collect()
}

/// Each texel's share of the layer made of colours `set`: 1 or 0 inside a region, and on the
/// edge band where its own colour (not the median's) lies between the nearest colour in the set and the nearest
/// outside it.
fn shares(raw: &[Px], l: &[u8], band: &[bool], cs: &[Px], set: &[bool]) -> Vec<f32> {
    if set.iter().all(|&s| s) {
        return vec![1.0; raw.len()];
    }
    raw.iter()
        .enumerate()
        .map(|(i, &c)| {
            let inside = set[l[i] as usize];
            if !band[i] {
                return if inside { 1.0 } else { 0.0 };
            }
            let pick = |want: bool| {
                (0..cs.len())
                    .filter(|&j| set[j] == want)
                    .min_by(|&a, &b| d2(cs[a], c).total_cmp(&d2(cs[b], c)))
            };
            let (Some(a), Some(b)) = (pick(true), pick(false)) else {
                return if inside { 1.0 } else { 0.0 };
            };
            let d: Px = std::array::from_fn(|k| cs[a][k] - cs[b][k]);
            let dd: f32 = d.iter().map(|v| v * v).sum();
            if dd < 1.0 {
                return if inside { 1.0 } else { 0.0 };
            }
            ((0..4).map(|k| (c[k] - cs[b][k]) * d[k]).sum::<f32>() / dd).clamp(0.0, 1.0)
        })
        .collect()
}

/// The shares traced and baked: an MTSDF `scale` times the source's size.
fn layer_field(s: &[f32], band: &[bool], w: u32, h: u32, scale: u32, range: f64) -> Rgba32 {
    // One-bit edges (DXT1 alpha, unfiltered art): no texel on the band sits between the
    // colours, so the outline is drawn through the stair steps rather than along them.
    let (mut soft, mut n) = (0usize, 0usize);
    for (v, b) in s.iter().zip(band) {
        if *b {
            n += 1;
            if (0.15..=0.85).contains(v) {
                soft += 1;
            }
        }
    }
    let tol = if n > 0 && soft * 5 < n { 0.55 } else { 0.15 };
    // Pad by replicating the border, so a layer that reaches it has its edge outside.
    let (pw, ph) = (w + 2 * PAD, h + 2 * PAD);
    let mut rgba = Vec::with_capacity((pw * ph * 4) as usize);
    for y in 0..ph {
        for x in 0..pw {
            let sx = (i64::from(x) - i64::from(PAD)).clamp(0, i64::from(w) - 1) as u32;
            let sy = (i64::from(y) - i64::from(PAD)).clamp(0, i64::from(h) - 1) as u32;
            let v = (s[(sy * w + sx) as usize] * 255.0).round() as u8;
            rgba.extend_from_slice(&[255, 255, 255, v]);
        }
    }
    let padded = Image { w: pw, h: ph, rgba };
    // Baked on the padded canvas, so every edge lies inside it, then cropped back.
    let shapes: Vec<_> = crate::contour::trace_within(&padded, tol)
        .into_iter()
        .filter(|t| (t.max.0 - t.min.0) * (t.max.1 - t.min.1) >= MIN_SHAPE)
        .collect();
    let full = bake(shapes, pw * scale, ph * scale, f64::from(scale), range);
    let o = PAD * scale;
    Rgba32::from_fn(w * scale, h * scale, |x, y| *full.get_pixel(x + o, y + o))
}

/// The edge shift (field units) that gives the layer the area its shares cover.
fn area_shift(s: &[f32], field: &Rgba32, w: u32, h: u32, scale: u32, range: f64) -> f32 {
    let want: f64 = s.iter().map(|&v| f64::from(v)).sum::<f64>() * f64::from(scale * scale);
    let fw = 1.0 / range as f32;
    let area = |t: f32| -> f64 {
        field
            .pixels()
            .map(|p| f64::from(((p.0[3] - 0.5 - t) / fw + 0.5).clamp(0.0, 1.0)))
            .sum()
    };
    let lim = 0.5 * scale as f32 / range as f32;
    let (mut t0, mut t1) = (0.0f32, 0.25 * scale as f32 / range as f32);
    let (mut e0, mut e1) = (area(t0) - want, area(t1) - want);
    for _ in 0..4 {
        if (e1 - e0).abs() < 1e-6 {
            break;
        }
        let t2 = (t1 - (e1 * f64::from(t1 - t0) / (e1 - e0)) as f32).clamp(-lim, lim);
        (t0, e0) = (t1, e1);
        t1 = t2;
        e1 = area(t1) - want;
    }
    let _ = (w, h);
    if e1.abs() < e0.abs() { t1 } else { t0 }
}

/// A decal image's parts, as the shader reads them.
pub struct Decal {
    /// Block size in texels.
    pub bw: u32,
    pub bh: u32,
    pub base: Option<Rgba32>,
    /// Residual, halved (0.5 is no change), straight RGBA 0..1.
    pub residual: Rgba32,
    /// One MTSDF a layer, 0..1.
    pub fields: Vec<Rgba32>,
    /// Layer colours, straight RGBA 0..1.
    pub colours: Vec<Px>,
    pub range: f32,
}

/// The decal at block texel (u, v) (0..1 over the block), `tpp` field texels per screen pixel,
/// straight RGBA 0..1: base (or clear), the layers in order each with an edge
/// one pixel wide (the true distance once a pixel spans more than a texel, so mips stay clean),
/// then the residual where the layers cover. Layers mix in premultiplied colour, so an edge over
/// clear takes the layer's own colour, never the colour hidden under the clear texels.
/// `with_residual` false gives the vector colours.
#[must_use]
pub fn render(d: &Decal, u: f64, v: f64, tpp: f32, with_residual: bool) -> Px {
    let (bw, bh) = (f64::from(d.bw), f64::from(d.bh));
    let m = f64::from(tpp.max(1.0)) * 0.5;
    let (x, y) = ((u * bw).clamp(m, bw - m), (v * bh).clamp(m, bh - m));
    let b = d.base.as_ref().map_or([0.0; 4], |b| sample(b, x, y));
    let mut c = [b[0] * b[3], b[1] * b[3], b[2] * b[3], b[3]];
    let mut keep = 1.0f32;
    let mix = (tpp - 1.0).clamp(0.0, 1.0);
    for (f, col) in d.fields.iter().zip(&d.colours) {
        let s = sample(f, x, y);
        let med = s[0].min(s[1]).max(s[0].max(s[1]).min(s[2]));
        let dist = (med + (s[3] - med) * mix - 0.5) * d.range;
        let a = (dist / tpp.max(1e-3) + 0.5).clamp(0.0, 1.0);
        let pc = [col[0] * col[3], col[1] * col[3], col[2] * col[3], col[3]];
        c = std::array::from_fn(|k| c[k] + (pc[k] - c[k]) * a);
        keep *= 1.0 - a;
    }
    let al = c[3].max(1e-5);
    let mut c = [c[0] / al, c[1] / al, c[2] / al, c[3]];
    if with_residual {
        let r = sample(&d.residual, x, y);
        let cov = 1.0 - keep;
        for k in 0..3 {
            c[k] = (c[k] * (1.0 + (2.0 * r[k] - 1.0) * cov)).clamp(0.0, 1.0);
        }
    }
    c
}

/// What the check found at the source's size.
pub struct Fit {
    pub colours: usize,
    pub palette_err: f32,
    /// Labels that changed outside the edge band, as a share of the texels.
    pub shape_drift: f64,
    /// Mean difference (of 255, over mid grey) of the final image off the edge band (the
    /// edges are meant to change: they are what the vectors sharpen).
    pub colour_err: f64,
    /// The same for the vector colours alone.
    pub vector_err: f64,
    /// The worst colour pair's share of boundary where the source steps less than
    /// [`SOFT_STEP`] of the colour difference over three texels: an edge the vectors draw
    /// hard where the source shades (a palette split through a gradient).
    pub false_edges: f64,
}

impl Fit {
    #[must_use]
    pub fn drifts(&self) -> bool {
        self.shape_drift > DRIFT_SHAPE
            || self.colour_err > DRIFT_COLOUR
            || self.false_edges > DRIFT_FALSE_EDGES
    }
}

fn over_grey(c: Px) -> [f64; 3] {
    std::array::from_fn(|k| f64::from((c[k] * c[3] + 0.5 * (1.0 - c[3])) * 255.0))
}

/// Builds the decal from `src`.
///
/// # Errors
/// When the image is too small for its colours' row.
pub fn build(
    src: &Image,
    scale: u32,
    range: f64,
    kmax: usize,
    tol: f32,
    want_base: bool,
) -> Result<(Decal, Fit), String> {
    let (w, h) = (src.w, src.h);
    let data = denoise(src);
    let raw: Vec<Px> = (0..i64::from(h))
        .flat_map(|y| (0..i64::from(w)).map(move |x| (x, y)))
        .map(|(x, y)| px(src, x, y))
        .collect();
    let (cs, perr) = palette(&data, kmax, tol);
    let l = labels(&data, w, h, &cs);
    let (cs, l) = merge_soft(&data, w, h, cs, l);
    let band = edge_band(&l, w, h);
    // Clear colours are what shows outside the layers, never a layer.
    let mut count = vec![0usize; cs.len()];
    for &v in &l {
        count[v as usize] += 1;
    }
    let clear = |i: usize| cs[i][3] < 26.0;
    let mut order: Vec<usize> = (0..cs.len()).filter(|&i| !clear(i)).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(count[i]));
    let has_clear = (0..cs.len()).any(|i| clear(i) && count[i] > 0);
    let clear_set: Vec<bool> = (0..cs.len()).map(clear).collect();
    let (bw, bh) = (w * scale, h * scale);
    if bw * (order.len() as u32 + 2) < order.len() as u32 + 1 {
        return Err("too small for its colours".into());
    }
    let mut fields = Vec::new();
    let mut colours = Vec::new();
    for (n, &i) in order.iter().enumerate() {
        let mut set = vec![false; cs.len()];
        for &j in &order[n..] {
            set[j] = true;
        }
        let s = shares(&raw, &l, &band, &cs, &set);
        let f = layer_field(&s, &band, w, h, scale, range);
        let t = area_shift(&s, &f, w, h, scale, range);
        let q: Vec<f32> = f
            .pixels()
            .flat_map(|p| p.0.map(|v| (v - t).clamp(0.0, 1.0)))
            .collect();
        fields.push(Rgba32::from_raw(bw, bh, q).expect("size"));
        colours.push(straight(cs[i]));
    }
    let _ = has_clear;
    let base = want_base.then(|| {
        Rgba32::from_fn(bw, bh, |x, y| {
            let (u, v) = (
                (f64::from(x) + 0.5) / f64::from(scale),
                (f64::from(y) + 0.5) / f64::from(scale),
            );
            let p = bilinear_premul(src, u, v);
            let s = straight(p);
            image::Rgba(s)
        })
    });
    let mut d = Decal {
        bw,
        bh,
        base,
        residual: Rgba32::from_pixel(bw, bh, image::Rgba([0.5; 4])),
        fields,
        colours,
        range: range as f32,
    };
    // The residual at the source's size: source over vector colours where the layers cover.
    let tpp = scale as f32;
    let at = |x: u32, y: u32| {
        (
            (f64::from(x) + 0.5) / f64::from(w),
            (f64::from(y) + 0.5) / f64::from(h),
        )
    };
    let mut res = vec![[0.5f32; 4]; (w * h) as usize];
    let mut solid = vec![false; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) as usize;
            let (u, v) = at(x, y);
            let vc = render(&d, u, v, tpp, false);
            let sc = straight(px(src, x.into(), y.into()));
            if band[i] || vc[3] < 0.02 || clear(l[i] as usize) {
                continue;
            }
            res[i] = std::array::from_fn(|k| {
                if vc[k] < 1.0 / 255.0 {
                    0.5
                } else {
                    (sc[k] / vc[k] * 0.5).clamp(0.0, 1.0)
                }
            });
            solid[i] = true;
        }
    }
    // Edge texels: the mean of the solid ones around them with the same label.
    let prev = res.clone();
    for y in 0..i64::from(h) {
        for x in 0..i64::from(w) {
            let i = (y * i64::from(w) + x) as usize;
            if solid[i] {
                continue;
            }
            'r: for r in 1..=4i64 {
                let (mut s, mut n) = ([0f32; 4], 0f32);
                for dy in -r..=r {
                    for dx in -r..=r {
                        let (nx, ny) = (x + dx, y + dy);
                        if nx < 0 || ny < 0 || nx >= i64::from(w) || ny >= i64::from(h) {
                            continue;
                        }
                        let j = (ny * i64::from(w) + nx) as usize;
                        if solid[j] && l[j] == l[i] {
                            for k in 0..4 {
                                s[k] += prev[j][k];
                            }
                            n += 1.0;
                        }
                    }
                }
                if n > 0.0 {
                    res[i] = s.map(|v| v / n);
                    break 'r;
                }
            }
        }
    }
    let rsrc = Rgba32::from_fn(w, h, |x, y| image::Rgba(res[(y * w + x) as usize]));
    d.residual = Rgba32::from_fn(bw, bh, |x, y| {
        image::Rgba(sample(
            &rsrc,
            (f64::from(x) + 0.5) / f64::from(scale),
            (f64::from(y) + 0.5) / f64::from(scale),
        ))
    });
    // The check, at the source's size.
    let (mut shape_bad, mut cerr, mut verr, mut n) = (0usize, 0f64, 0f64, 0usize);
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) as usize;
            let (u, v) = at(x, y);
            let vc = render(&d, u, v, tpp, false);
            let fc = render(&d, u, v, tpp, true);
            let sc = straight(px(src, x.into(), y.into()));
            if !band[i] {
                let pre: Px = [
                    vc[0] * vc[3] * 255.0,
                    vc[1] * vc[3] * 255.0,
                    vc[2] * vc[3] * 255.0,
                    vc[3] * 255.0,
                ];
                if nearest(&cs, pre) != l[i] as usize {
                    shape_bad += 1;
                }
            }
            if !band[i] && (sc[3] > 0.02 || fc[3] > 0.02) {
                let (s, f, vv) = (over_grey(sc), over_grey(fc), over_grey(vc));
                cerr += (0..3).map(|k| (s[k] - f[k]).abs()).sum::<f64>() / 3.0;
                verr += (0..3).map(|k| (s[k] - vv[k]).abs()).sum::<f64>() / 3.0;
                n += 1;
            }
        }
    }
    let fit = Fit {
        colours: d.colours.len(),
        palette_err: perr,
        shape_drift: shape_bad as f64 / f64::from(w * h),
        colour_err: cerr / n.max(1) as f64,
        vector_err: verr / n.max(1) as f64,
        false_edges: false_edges(&data, w, h, &cs, &l, &clear_set),
    };
    Ok((d, fit))
}

fn bilinear_premul(src: &Image, u: f64, v: f64) -> Px {
    let (x, y) = (u - 0.5, v - 0.5);
    let (fx, fy) = (x.floor(), y.floor());
    let (tx, ty) = ((x - fx) as f32, (y - fy) as f32);
    let p = |ix: f64, iy: f64| px(src, ix as i64, iy as i64);
    let (a, b, c, e) = (
        p(fx, fy),
        p(fx + 1.0, fy),
        p(fx, fy + 1.0),
        p(fx + 1.0, fy + 1.0),
    );
    std::array::from_fn(|k| {
        let t = a[k] + (b[k] - a[k]) * tx;
        let bo = c[k] + (e[k] - c[k]) * tx;
        t + (bo - t) * ty
    })
}

/// Blocks in order: base (if any), residual, the layers.
fn blocks(d: &Decal) -> Vec<&Rgba32> {
    d.base
        .iter()
        .chain(std::iter::once(&d.residual))
        .chain(&d.fields)
        .collect()
}

/// The image's top level as RGBA8: the blocks side by side, then the colours row.
#[must_use]
pub fn pack(d: &Decal) -> (u32, u32, Vec<u8>) {
    let bl = blocks(d);
    let (ow, oh) = (d.bw * bl.len() as u32, d.bh + 1);
    let mut out = vec![0u8; (ow * oh * 4) as usize];
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    for (b, img) in bl.iter().enumerate() {
        for (x, y, p) in img.enumerate_pixels() {
            let o = ((y * ow + b as u32 * d.bw + x) * 4) as usize;
            out[o..o + 4].copy_from_slice(&p.0.map(q));
        }
    }
    let row = (d.bh * ow * 4) as usize;
    for (i, c) in d.colours.iter().enumerate() {
        out[row + i * 4..][..4].copy_from_slice(&c.map(q));
    }
    let meta = [
        d.colours.len() as u8,
        u8::from(d.base.is_some()),
        d.range.round().clamp(1.0, 255.0) as u8,
        MARKER,
    ];
    out[row + ((ow - 1) * 4) as usize..][..4].copy_from_slice(&meta);
    (ow, oh, out)
}

/// The mip chain under the top level: each level's texel is the area mean of the top level over
/// its footprint, kept inside its block and above the colours row, so blocks never bleed into
/// each other and every level lines up with the top one in the 0..1 coordinates the GPU uses.
/// Levels stop when a block would be under 4 texels, or its width no longer halves evenly
/// (blocks would stop covering whole texels and a field's edge bleed into the next block).
#[must_use]
pub fn mips(d: &Decal, top: &[u8], ow: u32, oh: u32) -> Vec<(u32, u32, Vec<u8>)> {
    let nb = ow / d.bw;
    let mut out = Vec::new();
    let mut l = 1u32;
    loop {
        let (lw, lh) = ((ow >> l).max(1), (oh >> l).max(1));
        if (d.bw >> l) < 4 || (d.bh >> l) < 4 || !d.bw.is_multiple_of(1 << l) {
            break;
        }
        let mut img = vec![0u8; (lw * lh * 4) as usize];
        let rows = f64::from(d.bh); // the colours row is never averaged in
        for y in 0..lh {
            for x in 0..lw {
                let (x0, x1) = (
                    f64::from(x) / f64::from(lw) * f64::from(ow),
                    f64::from(x + 1) / f64::from(lw) * f64::from(ow),
                );
                let b = (f64::midpoint(x0, x1) / f64::from(d.bw))
                    .floor()
                    .min(f64::from(nb - 1));
                let (bx0, bx1) = (b * f64::from(d.bw), (b + 1.0) * f64::from(d.bw));
                let (x0, x1) = (x0.max(bx0), x1.min(bx1));
                let (y0, y1) = (
                    (f64::from(y) / f64::from(lh) * f64::from(oh)).min(rows - 1.0),
                    (f64::from(y + 1) / f64::from(lh) * f64::from(oh)).min(rows),
                );
                let (mut s, mut wsum) = ([0f64; 4], 0f64);
                for iy in (y0.floor() as u32)..(y1.ceil() as u32) {
                    let ty = f64::from(iy);
                    let wy = (ty + 1.0).min(y1) - ty.max(y0);
                    for ix in (x0.floor() as u32)..(x1.ceil() as u32) {
                        let tx = f64::from(ix);
                        let wgt = ((tx + 1.0).min(x1) - tx.max(x0)) * wy;
                        if wgt > 0.0 {
                            let o = ((iy * ow + ix) * 4) as usize;
                            for k in 0..4 {
                                s[k] += f64::from(top[o + k]) * wgt;
                            }
                            wsum += wgt;
                        }
                    }
                }
                let o = ((y * lw + x) * 4) as usize;
                for k in 0..4 {
                    img[o + k] = (s[k] / wsum.max(1e-9)).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        out.push((lw, lh, img));
        l += 1;
    }
    out
}

/// Writes `levels` (largest first) as an uncompressed RGBA8 DDS.
///
/// # Errors
/// When the file can't be written.
pub fn write_dds(p: &Path, levels: &[(u32, u32, Vec<u8>)]) -> Result<(), String> {
    let (w, h, _) = &levels[0];
    let mut dds = ddsfile::Dds::new_dxgi(ddsfile::NewDxgiParams {
        height: *h,
        width: *w,
        depth: None,
        format: ddsfile::DxgiFormat::R8G8B8A8_UNorm,
        mipmap_levels: Some(levels.len() as u32),
        array_layers: None,
        caps2: None,
        is_cubemap: false,
        resource_dimension: ddsfile::D3D10ResourceDimension::Texture2D,
        alpha_mode: ddsfile::AlphaMode::Straight,
    })
    .map_err(|e| e.to_string())?;
    dds.data = levels.iter().flat_map(|l| l.2.iter().copied()).collect();
    let f = std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()))?;
    dds.write(&mut std::io::BufWriter::new(f))
        .map_err(|e| e.to_string())
}

/// `OUT.preview.png`: the source bilinear at 4x, the vector colours, the final image.
fn preview(src: &Image, d: &Decal, out: &Path) -> Result<(), String> {
    let z = 4u32;
    let (pw, ph) = (src.w * z, src.h * z);
    let tpp = d.bw as f32 / pw as f32;
    let mut img = vec![0u8; (pw * 3 * ph * 4) as usize];
    for y in 0..ph {
        for x in 0..pw {
            let (u, v) = (
                (f64::from(x) + 0.5) / f64::from(pw),
                (f64::from(y) + 0.5) / f64::from(ph),
            );
            let s = straight(bilinear_premul(
                src,
                u * f64::from(src.w),
                v * f64::from(src.h),
            ));
            for (k, c) in [s, render(d, u, v, tpp, false), render(d, u, v, tpp, true)]
                .into_iter()
                .enumerate()
            {
                let g = over_grey(c);
                let o = ((y * pw * 3 + k as u32 * pw + x) * 4) as usize;
                img[o..o + 4].copy_from_slice(&[g[0] as u8, g[1] as u8, g[2] as u8, 255]);
            }
        }
    }
    write_png(&with_suffix(out, "preview"), pw * 3, ph, &img)
}

/// The `decal` command.
///
/// # Errors
/// Bad arguments, an unreadable source or an unwritable output.
pub fn run(args: &[String]) -> Result<(), String> {
    const USE: &str =
        "hud-msdf decal SRC.png OUT [--scale N] [--range R] [--max-colours K] [--tol T] [--base]";
    let [s, o, rest @ ..] = args else {
        return Err(USE.into());
    };
    let (mut scale, mut range, mut k, mut tol, mut want_base) = (2u32, 4.0f64, 6usize, TOL, false);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        if a == "--base" {
            want_base = true;
            continue;
        }
        let v = it.next().ok_or(USE)?;
        match a.as_str() {
            "--scale" => scale = v.parse().map_err(|_| "--scale: a whole number")?,
            "--range" => range = v.parse().map_err(|_| "--range: a number")?,
            "--max-colours" => k = v.parse().map_err(|_| "--max-colours: a whole number")?,
            "--tol" => tol = v.parse().map_err(|_| "--tol: a number")?,
            _ => return Err(USE.into()),
        }
    }
    if scale == 0 {
        return Err("--scale: at least 1".into());
    }
    if !(1.0..=255.0).contains(&range) {
        return Err("--range: 1 to 255 texels (the image stores it as a byte)".into());
    }
    let src = read_png(Path::new(s))?;
    let (d, fit) = build(&src, scale, range, k.clamp(1, 8), tol, want_base)?;
    let (ow, oh, top) = pack(&d);
    write_png(Path::new(&format!("{o}.png")), ow, oh, &top)?;
    let mut levels = vec![(ow, oh, top.clone())];
    levels.extend(mips(&d, &top, ow, oh));
    write_dds(Path::new(&format!("{o}.dds")), &levels)?;
    preview(&src, &d, Path::new(&format!("{o}.png")))?;
    println!(
        "{s}: {}x{} -> {ow}x{oh} {} levels, {} colours (palette error {:.1}), base {}; shape drift {:.2}%, false edges {:.0}%, colour {:.1}, vector only {:.1}{}",
        src.w,
        src.h,
        levels.len(),
        fit.colours,
        fit.palette_err,
        d.base.is_some(),
        fit.shape_drift * 100.0,
        fit.false_edges * 100.0,
        fit.colour_err,
        fit.vector_err,
        if fit.drifts() { "  DRIFT" } else { "" }
    );
    Ok(())
}

/// The graphic rule: hard-edged flat graphics (emblems, panels, grates, signs, text, logos)
/// go vector; organic or painted art (leaves, veined surfaces, gradients, shading) stays on the
/// upscale. Edges at least [`GRAPHIC_HARDNESS`], shading at most [`GRAPHIC_SHADING`], and fine
/// linework (busier than [`GRAPHIC_BUSY`]) only with edges at least [`GRAPHIC_CRISP`].
///
/// Set on Zolar (2026-12-17) from 12 textures judged by eye. Vector: circuit panels,
/// hex grate, pinwheel emblem, gadget panels (hardness 0.81 to 0.94, shading 3.5 to 6.62).
/// Raster: leaf (hardness 0.73), hazard crate (0.77, shading 7.1), eye gauge (shading 23),
/// red emblem (0.62), veined disc (0.82 but busy 0.34). The margins are thin; recheck them
/// on the next planet's picks.
pub const GRAPHIC_HARDNESS: f32 = 0.80;
pub const GRAPHIC_SHADING: f32 = 6.7;
pub const GRAPHIC_BUSY: f32 = 0.3;
pub const GRAPHIC_CRISP: f32 = 0.9;
/// Edges softer than this need fills flatter than [`GRAPHIC_SOFT_SHADING`] (sky atlases and
/// cloud tiles sit at hardness 0.80 to 0.835 with shading 5.6 to 6.5; the pinwheel emblem is
/// 0.847).
pub const GRAPHIC_FIRM: f32 = 0.845;
pub const GRAPHIC_SOFT_SHADING: f32 = 5.0;
/// Busier than this is texture noise (normal detail, leaf patterns), even when crisp.
pub const GRAPHIC_NOISE: f32 = 0.65;
/// Smaller textures are too coarse to tell a shape from a blur (cloud and sky tiles).
pub const GRAPHIC_MIN_SIDE: u32 = 64;
/// Contrast between the two most different colours (of 255) a graphic needs at least.
pub const GRAPHIC_CONTRAST: f32 = 60.0;

/// A tangent-space normal map: mean red and green near the middle, blue high (raw RGB: its
/// alpha holds other data).
fn is_normal_map(src: &Image) -> bool {
    let n = (src.rgba.len() / 4).max(1) as f32;
    let m: [f32; 3] = std::array::from_fn(|c| {
        src.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| f32::from(p[c]))
            .sum::<f32>()
            / n
    });
    (100.0..156.0).contains(&m[0]) && (100.0..156.0).contains(&m[1]) && m[2] > 190.0
}

/// How a texture measures against the graphic rule.
pub struct Graphic {
    pub colours: usize,
    /// Mean step across colour boundaries over three texels, as a share of the colours'
    /// difference (1 a crisp edge).
    pub hardness: f32,
    /// Distance of the texels off the edges from their colour after a 5x5 blur within the
    /// colour (of 255): the worse of the mean over all opaque colours and the worst colour's.
    pub shading: f32,
    /// Boundary texel pairs between opaque colours per opaque texel: high for fine, busy
    /// linework (veins, foliage), low for bold shapes.
    pub busy: f32,
}

impl Graphic {
    /// Whether it should be vector: two opaque colours or more, hard edges, little shading.
    #[must_use]
    pub fn is_vector(&self) -> bool {
        self.colours >= 2
            && self.hardness >= GRAPHIC_HARDNESS
            && self.shading
                <= if self.hardness >= GRAPHIC_FIRM {
                    GRAPHIC_SHADING
                } else {
                    GRAPHIC_SOFT_SHADING
                }
            && (self.busy <= GRAPHIC_BUSY || self.hardness >= GRAPHIC_CRISP)
            && self.busy <= GRAPHIC_NOISE
    }
}

/// The graphic rule's measures for `src`.
#[must_use]
pub fn graphic(src: &Image) -> Graphic {
    let (w, h) = (src.w, src.h);
    let data = denoise(src);
    let (cs, _) = palette(&data, 6, TOL);
    let l = labels(&data, w, h, &cs);
    let (cs, l) = merge_soft(&data, w, h, cs, l);
    let band = edge_band(&l, w, h);
    // Clear colours are cutout, not art: a hard edge against them says nothing.
    let opaque: Vec<bool> = cs.iter().map(|c| c[3] >= 26.0).collect();
    let (ws, hs) = (w as usize, h as usize);
    let (mut step, mut n) = (0f32, 0usize);
    for y in 0..hs {
        for x in 0..ws {
            let i = y * ws + x;
            for (j, before, after) in [
                (x + 1 < ws).then(|| {
                    (
                        i + 1,
                        i - usize::from(x > 0),
                        i + 1 + usize::from(x + 2 < ws),
                    )
                }),
                (y + 1 < hs).then(|| {
                    (
                        i + ws,
                        i - if y > 0 { ws } else { 0 },
                        i + ws + if y + 2 < hs { ws } else { 0 },
                    )
                }),
            ]
            .into_iter()
            .flatten()
            {
                let (a, b) = (l[i] as usize, l[j] as usize);
                if a != b && opaque[a] && opaque[b] {
                    step +=
                        (linf(data[before], data[after]) / linf(cs[a], cs[b]).max(1.0)).min(1.0);
                    n += 1;
                }
            }
        }
    }
    // Shading per opaque colour off the edges, after a 5x5 blur over the same colour's
    // texels: grime and noise average out (the residual keeps them), painted shading and
    // gradients stay. The worst colour covering 3% of the texels or more, so one shaded
    // region (a sphere, a leaf) in flat surroundings still shows.
    let k = cs.len();
    let (mut sh, mut m) = (vec![0f32; k], vec![0usize; k]);
    for y in 0..hs {
        for x in 0..ws {
            let i = y * ws + x;
            let c = l[i] as usize;
            if band[i] || !opaque[c] {
                continue;
            }
            let (mut sum, mut cnt) = ([0f32; 4], 0f32);
            for v in y.saturating_sub(2)..(y + 3).min(hs) {
                for u in x.saturating_sub(2)..(x + 3).min(ws) {
                    let j = v * ws + u;
                    if l[j] as usize == c {
                        for q in 0..4 {
                            sum[q] += data[j][q];
                        }
                        cnt += 1.0;
                    }
                }
            }
            sh[c] += linf(cs[c], sum.map(|v| v / cnt));
            m[c] += 1;
        }
    }
    let least = data.len() * 3 / 100;
    Graphic {
        colours: opaque.iter().filter(|&&o| o).count(),
        hardness: if n == 0 { 0.0 } else { step / n as f32 },
        shading: sh
            .iter()
            .zip(&m)
            .filter(|&(_, &m)| m > 0 && m >= least)
            .map(|(&s, &m)| s / m as f32)
            .fold(
                sh.iter().sum::<f32>() / m.iter().sum::<usize>().max(1) as f32,
                f32::max,
            ),
        busy: n as f32 / l.iter().filter(|&&c| opaque[c as usize]).count().max(1) as f32,
    }
}

/// `hud-msdf scan PNG...`: one line a texture, tab-separated: path, size, opaque colours, edge
/// hardness, shading, busy, contrast between its two most different colours, and `vector` or
/// `raster` by the graphic rule ([`Graphic::is_vector`]). Run it over a level's dump to pick
/// the textures to bake.
pub fn scan(paths: &[String]) {
    for p in paths {
        let Ok(src) = read_png(Path::new(p)) else {
            continue;
        };
        if src.w < 8 || src.h < 8 {
            continue;
        }
        let g = graphic(&src);
        let data = denoise(&src);
        let (cs, _) = palette(&data, 6, TOL);
        let contrast = cs
            .iter()
            .flat_map(|a| cs.iter().map(move |b| linf(*a, *b)))
            .fold(0.0, f32::max);
        println!(
            "{p}\t{}x{}\t{}\t{:.3}\t{:.2}\t{:.3}\t{contrast:.0}\t{}",
            src.w,
            src.h,
            g.colours,
            g.hardness,
            g.shading,
            g.busy,
            if g.is_vector()
                && contrast >= GRAPHIC_CONTRAST
                && src.w.min(src.h) >= GRAPHIC_MIN_SIDE
                && !is_normal_map(&src)
            {
                "vector"
            } else {
                "raster"
            }
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 32x32 sign: a red plate, a white bar across it and a transparent border, with grime.
    fn sign() -> Image {
        let (w, h) = (32u32, 32u32);
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let grime = ((x * 7 + y * 13) % 5) as u8 * 3;
                let p = if !(2..30).contains(&x) || !(2..30).contains(&y) {
                    [0, 0, 0, 0]
                } else if (12..20).contains(&y) && (6..26).contains(&x) {
                    [240 - grime, 240 - grime, 240 - grime, 255]
                } else {
                    [200 - grime, 30, 30, 255]
                };
                rgba.extend_from_slice(&p);
            }
        }
        Image { w, h, rgba }
    }

    #[test]
    fn palette_finds_the_signs_colours() {
        let data = denoise(&sign());
        let (cs, err) = palette(&data, 6, TOL);
        assert_eq!(cs.len(), 3, "{cs:?}");
        assert!(err <= TOL);
    }

    #[test]
    fn a_sign_comes_out_with_its_shapes_and_grime() {
        let src = sign();
        let (d, fit) = build(&src, 2, 4.0, 6, TOL, false).unwrap();
        assert_eq!(d.colours.len(), 2, "red plate and white bar are layers");
        assert!(
            d.base.is_none(),
            "a clear border needs no base: the layers' edges are the outline"
        );
        assert!(
            !fit.drifts(),
            "shape {} colour {}",
            fit.shape_drift,
            fit.colour_err
        );
        // The grime comes back through the residual: the final image is closer than the
        // vector colours alone.
        assert!(fit.colour_err < fit.vector_err);
        // The middle of the bar is white, the plate red, the border clear.
        let at = |x: f64, y: f64| render(&d, x / 32.0, y / 32.0, 0.5, true);
        assert!(at(16.0, 16.0)[1] > 0.85);
        assert!(at(4.0, 6.0)[0] > 0.6 && at(4.0, 6.0)[1] < 0.3);
        assert!(at(0.5, 0.5)[3] < 0.1);
    }

    #[test]
    fn the_edge_stays_one_pixel_wide_when_magnified() {
        let (d, _) = build(&sign(), 2, 4.0, 6, TOL, false).unwrap();
        // Across the bar's top edge (y = 12) at 16x: from plate to bar within a texel or two.
        let g = |y: f64| render(&d, 16.0 / 32.0, y / 32.0, 1.0 / 8.0, false)[1];
        assert!(g(11.8) < 0.3 && g(12.2) > 0.7, "{} {}", g(11.8), g(12.2));
    }

    #[test]
    fn the_image_carries_its_marker_and_mips_line_up() {
        let (d, _) = build(&sign(), 2, 4.0, 6, TOL, false).unwrap();
        let (ow, oh, top) = pack(&d);
        assert_eq!((ow, oh), (64 * 3, 65), "residual and two layers");
        let meta = &top[((oh - 1) * ow + ow - 1) as usize * 4..][..4];
        assert_eq!(meta, &[2, 0, 4, MARKER]);
        let m = mips(&d, &top, ow, oh);
        assert_eq!(m.len(), 4, "64 down to 8 texel blocks");
        assert_eq!((m[0].0, m[0].1), (96, 32));
        // Level 1's residual block (the first) is still the residual (about 0.5), not
        // the neighbouring field.
        let o = ((16 * 96 + 16) * 4) as usize;
        assert!((i32::from(m[0].2[o]) - 128).abs() < 40, "{}", m[0].2[o]);
    }

    #[test]
    fn a_layer_that_reaches_the_border_is_solid_to_it() {
        let (w, h) = (16u32, 16u32);
        let mut rgba = Vec::new();
        for _y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&if x < 6 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 0, 255]
                });
            }
        }
        let (d, fit) = build(&Image { w, h, rgba }, 2, 4.0, 6, TOL, false).unwrap();
        assert!(d.base.is_none());
        assert!(
            !fit.drifts(),
            "shape {} colour {}",
            fit.shape_drift,
            fit.colour_err
        );
        for (u, v) in [(0.01, 0.01), (0.01, 0.99), (0.99, 0.5)] {
            assert!(
                (render(&d, u, v, 0.5, true)[3] - 1.0).abs() < 1e-3,
                "{u} {v}"
            );
        }
        assert!(render(&d, 0.1, 0.5, 0.5, true)[0] > 0.9);
        assert!(render(&d, 0.9, 0.5, 0.5, true)[0] < 0.1);
    }

    #[test]
    fn a_gradient_is_one_colour_and_a_hard_edge_two() {
        // Left half a ramp from 100 to 160, right half a hard step to 20.
        let (w, h) = (32u32, 8u32);
        let data: Vec<Px> = (0..h)
            .flat_map(|_| {
                (0..w).map(|x| {
                    let v = if x < 16 { 100.0 + x as f32 * 4.0 } else { 20.0 };
                    [v, v, v, 255.0]
                })
            })
            .collect();
        let cs = vec![
            [110.0, 110.0, 110.0, 255.0],
            [150.0, 150.0, 150.0, 255.0],
            [20.0, 20.0, 20.0, 255.0],
        ];
        let l: Vec<u8> = data.iter().map(|p| nearest(&cs, *p) as u8).collect();
        let (cs, l) = merge_soft(&data, w, h, cs, l);
        assert_eq!(cs.len(), 2, "{cs:?}");
        assert_ne!(l[0], l[31]);
        assert_eq!(l[0], l[15]);
    }

    #[test]
    fn an_edge_over_clear_keeps_the_layers_colour() {
        let (d, _) = build(&sign(), 2, 4.0, 6, TOL, false).unwrap();
        // Half way across the plate's outer edge (x = 2): half alpha, still red.
        let mut seen = 0;
        for i in 0..40 {
            let x = 1.0 + f64::from(i) * 0.05;
            let c = render(&d, x / 32.0, 6.0 / 32.0, 1.0, false);
            if c[3] > 0.1 && c[3] < 0.9 {
                seen += 1;
                assert!(c[0] > 0.7 && c[1] < 0.2, "{x}: {c:?}");
            }
        }
        assert!(seen > 0, "no partial texel on the edge");
    }

    #[test]
    fn a_palette_split_through_shading_counts_as_false_edges() {
        // A smooth ramp cut in two by the palette: every boundary pair is soft.
        let (w, h) = (32u32, 32u32);
        let data: Vec<Px> = (0..h)
            .flat_map(|_| {
                (0..w).map(|x| {
                    let v = 60.0 + x as f32 * 4.0;
                    [v, v, v, 255.0]
                })
            })
            .collect();
        let cs = vec![[90.0, 90.0, 90.0, 255.0], [150.0, 150.0, 150.0, 255.0]];
        let l: Vec<u8> = data.iter().map(|p| nearest(&cs, *p) as u8).collect();
        assert!(false_edges(&data, w, h, &cs, &l, &[false, false]) > 0.9);
        // A hard step between the same colours: none.
        let hard: Vec<Px> = (0..h)
            .flat_map(|_| (0..w).map(|x| if x < 16 { cs[0] } else { cs[1] }))
            .collect();
        let l: Vec<u8> = hard.iter().map(|p| nearest(&cs, *p) as u8).collect();
        assert!(false_edges(&hard, w, h, &cs, &l, &[false, false]) < 0.01);
    }

    #[test]
    fn the_graphic_rule_keeps_shaded_art_raster() {
        let g = |colours, hardness, shading, busy| Graphic {
            colours,
            hardness,
            shading,
            busy,
        };
        assert!(g(5, 0.82, 4.1, 0.24).is_vector(), "circuit panel");
        assert!(
            g(4, 0.94, 4.8, 0.56).is_vector(),
            "hex grate: busy but crisp"
        );
        assert!(g(2, 0.85, 5.8, 0.21).is_vector(), "pinwheel");
        assert!(!g(4, 0.73, 6.8, 0.22).is_vector(), "leaf");
        assert!(!g(4, 0.77, 7.1, 0.11).is_vector(), "hazard crate");
        assert!(!g(5, 0.91, 23.4, 0.13).is_vector(), "eye gauge");
        assert!(!g(4, 0.82, 4.6, 0.34).is_vector(), "veined disc");
        assert!(!g(1, 1.0, 0.0, 0.1).is_vector(), "one colour is no graphic");
        assert!(!g(5, 0.81, 6.1, 0.24).is_vector(), "sky atlas");
        assert!(!g(6, 0.96, 5.8, 0.86).is_vector(), "leaf pattern");
        // The synthetic sign: flat fills, hard edges.
        assert!(graphic(&sign()).is_vector());
    }

    #[test]
    fn a_zero_scale_or_range_is_refused() {
        let a = |x: &[&str]| run(&x.iter().map(|s| (*s).to_string()).collect::<Vec<_>>());
        assert!(
            a(&["missing.png", "out", "--scale", "0"])
                .unwrap_err()
                .contains("--scale")
        );
        assert!(
            a(&["missing.png", "out", "--range", "0"])
                .unwrap_err()
                .contains("--range")
        );
        assert!(
            a(&["missing.png", "out", "--range", "-2"])
                .unwrap_err()
                .contains("--range")
        );
    }

    #[test]
    fn mips_stop_where_the_blocks_stop_halving() {
        // 18 texels at scale 2: blocks 36 wide, which halves twice (18, 9) and not a third time.
        let d = Decal {
            bw: 36,
            bh: 64,
            base: None,
            residual: Rgba32::from_pixel(36, 64, image::Rgba([0.5; 4])),
            fields: vec![Rgba32::from_pixel(36, 64, image::Rgba([0.5; 4]))],
            colours: vec![[1.0; 4]],
            range: 4.0,
        };
        let (ow, oh, top) = pack(&d);
        let m = mips(&d, &top, ow, oh);
        assert_eq!(
            m.len(),
            2,
            "{:?}",
            m.iter().map(|l| (l.0, l.1)).collect::<Vec<_>>()
        );
        for (l, (lw, _, _)) in m.iter().enumerate() {
            assert!(
                lw.is_multiple_of(d.bw >> (l + 1)),
                "level {} cuts a block",
                l + 1
            );
        }
    }

    #[test]
    fn dark_grime_darkens_the_colour_and_keeps_the_alpha() {
        let (mut d, _) = build(&sign(), 2, 4.0, 6, TOL, false).unwrap();
        let (u, v) = (0.5, 0.5);
        let clean = render(&d, u, v, 1.0, false);
        d.residual = Rgba32::from_pixel(d.bw, d.bh, image::Rgba([0.2; 4]));
        let worn = render(&d, u, v, 1.0, true);
        assert!(
            worn[0] < clean[0] || clean[0] == 0.0,
            "{worn:?} vs {clean:?}"
        );
        assert!(
            (worn[3] - clean[3]).abs() < 1e-6,
            "alpha {worn:?} vs {clean:?}"
        );
    }
}
