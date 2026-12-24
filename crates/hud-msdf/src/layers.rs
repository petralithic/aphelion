//! `hud-msdf layers SRC.png OUT.png [--scale N] [--range R] [--max-layers K]`: a multi-colour
//! icon as a layered image (Perihelion's `RSX_TEX_REPLACE_LAYERED`): its flat colour regions
//! become distance-field layers with their own colours, and what is left (glows, gradients,
//! soft shading) a smooth base under them, so every hard edge stays sharp at any size and the
//! shading matches.
//!
//! The image is `2 W` by `H + 1` texels for a source `W / N` by `H / N`: the base on the left,
//! the layers' fields in R, G, B and A on the right (0.5 on the edge, inside above, `R` output
//! texels of distance across the 0..1 range), and the layers' colours as texels 0..3 of the
//! bottom row. The draw engine puts layer 0 over the base, then layer 1 and so on.
//!
//! A layer is a colour that fills at least [`MIN_SHARE`] of the icon with texels whose
//! neighbours all hold it (a flat region, not a gradient). Each texel's share of a layer is
//! where its colour falls between the layer's and the nearest other colour around it (the edge
//! the bilinear filter shows is where that share is one half); the shares are traced and
//! baked like a glyph's alpha ([`crate::trace`]). The base keeps the source except under and
//! along the layers, where it takes the colour from outside them, so a layer's edge blends
//! with what is next to it and not with a blurred copy of itself.
//!
//! The bake checks itself: `OUT.preview.png` is the source bilinearly filtered at four times its
//! size beside the layered image drawn as the shader draws it, and it prints the mean colour
//! difference between them over the icon.

use std::path::Path;

use crate::{Image, Rgba32, bake, read_png, sample, with_suffix, write_png};

/// The least share of the icon's opaque texels a flat colour needs to be a layer.
const MIN_SHARE: f64 = 0.02;
/// Two premultiplied colours closer than this (0..255, largest channel) are the same.
const SAME: f32 = 10.0;
/// A texel is flat when its eight neighbours are within this of it.
const FLAT: f32 = 6.0;

fn premul(src: &Image, x: i64, y: i64) -> [f32; 4] {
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

fn dist(a: [f32; 4], b: [f32; 4]) -> f32 {
    (0..4).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max)
}

/// The flat colours, most texels first, at most `k`.
fn layer_colours(src: &Image, k: usize) -> Vec<[f32; 4]> {
    let mut found: Vec<([f32; 4], u32)> = Vec::new();
    let mut opaque = 0u32;
    for y in 0..i64::from(src.h) {
        for x in 0..i64::from(src.w) {
            let c = premul(src, x, y);
            if c[3] < 128.0 {
                continue;
            }
            opaque += 1;
            let flat =
                (-1..=1).all(|dy| (-1..=1).all(|dx| dist(premul(src, x + dx, y + dy), c) <= FLAT));
            if !flat {
                continue;
            }
            if let Some(f) = found.iter_mut().find(|f| dist(f.0, c) <= SAME) {
                // A running mean keeps the colour at the region's middle.
                let n = f.1 as f32;
                f.0 = std::array::from_fn(|i| (f.0[i] * n + c[i]) / (n + 1.0));
                f.1 += 1;
            } else {
                found.push((c, 1));
            }
        }
    }
    let least = (f64::from(opaque) * MIN_SHARE).max(12.0) as u32;
    found.retain(|f| f.1 >= least);
    found.sort_by_key(|f| std::cmp::Reverse(f.1));
    found.truncate(k);
    found.into_iter().map(|f| f.0).collect()
}

/// Each texel's share of layer `i`. A texel is solid in the layer when it holds the layer's
/// colour (or a later layer's, which covers it) and at least four of its neighbours do too. A
/// texel between a solid one of the layer and a solid one of another flat colour (a hard,
/// anti-aliased edge) gets how far its colour lies from that other colour to the layer's. Soft
/// edges (shadows, glows: no solid texel on one side within a texel) stay out of the layer, so
/// the base keeps them soft.
fn shares(src: &Image, cols: &[[f32; 4]], i: usize) -> Vec<f32> {
    let (w, h) = (i64::from(src.w), i64::from(src.h));
    let p = cols[i];
    let is = |c: [f32; 4], j: usize| dist(c, cols[j]) <= SAME;
    let ours = |c: [f32; 4]| (i..cols.len()).any(|j| is(c, j));
    let solid = |x: i64, y: i64| {
        let c = premul(src, x, y);
        ours(c)
            && (-1..=1)
                .flat_map(|dy| (-1..=1).map(move |dx| (dx, dy)))
                .filter(|&(dx, dy)| (dx, dy) != (0, 0) && ours(premul(src, x + dx, y + dy)))
                .count()
                >= 4
    };
    let flat_other = |x: i64, y: i64| {
        let c = premul(src, x, y);
        !ours(c)
            && (-1..=1).all(|dy| {
                (-1..=1).all(|dx| {
                    dist(premul(src, x + dx, y + dy), c) <= FLAT * 2.0
                        || ours(premul(src, x + dx, y + dy))
                })
            })
    };
    let mut s = vec![0f32; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            if solid(x, y) {
                s[(y * w + x) as usize] = 1.0;
                continue;
            }
            let near = |f: &dyn Fn(i64, i64) -> bool| {
                (-1..=1)
                    .flat_map(|dy| (-1..=1).map(move |dx| (dx, dy)))
                    .find(|&(dx, dy)| (dx, dy) != (0, 0) && f(x + dx, y + dy))
            };
            if near(&solid).is_none() {
                continue;
            }
            let Some((qx, qy)) = near(&flat_other) else {
                continue;
            };
            let (c, q) = (premul(src, x, y), premul(src, x + qx, y + qy));
            let d: [f32; 4] = std::array::from_fn(|k| p[k] - q[k]);
            let dd: f32 = d.iter().map(|v| v * v).sum();
            if dd > 1.0 {
                let t: f32 = (0..4).map(|k| (c[k] - q[k]) * d[k]).sum::<f32>() / dd;
                s[(y * w + x) as usize] = t.clamp(0.0, 1.0);
            }
        }
    }
    s
}

/// The base: the source with each layer taken out, top layer first. Where a texel mixes a layer
/// with what is beside it (`c = s P + (1 - s) Q`), it keeps `Q`; where the layer covers it, it
/// takes the mean of the nearest texels the layer doesn't cover (out to 6 texels; transparent
/// past that), so the layer's edge blends with what is next to it.
fn base(src: &Image, cols: &[[f32; 4]], shares: &[Vec<f32>]) -> Image {
    let (w, h) = (i64::from(src.w), i64::from(src.h));
    let mut c: Vec<[f32; 4]> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| premul(src, x, y))
        .collect();
    for (p, s) in cols.iter().zip(shares).rev() {
        let mut inside = vec![false; c.len()];
        for (k, v) in s.iter().enumerate() {
            if *v > 0.5 {
                inside[k] = true;
            } else if *v > 0.0 {
                c[k] =
                    std::array::from_fn(|j| ((c[k][j] - v * p[j]) / (1.0 - v)).clamp(0.0, 255.0));
                // premultiplied: colour no more than alpha
                let a = c[k][3];
                for v in c[k].iter_mut().take(3) {
                    *v = v.min(a);
                }
            }
        }
        let prev = c.clone();
        for y in 0..h {
            for x in 0..w {
                if !inside[(y * w + x) as usize] {
                    continue;
                }
                let mut fill = [0f32; 4];
                'r: for r in 1..=6i64 {
                    let (mut sum, mut n) = ([0f32; 4], 0f32);
                    for dy in -r..=r {
                        for dx in -r..=r {
                            let (nx, ny) = (x + dx, y + dy);
                            if nx < 0
                                || ny < 0
                                || nx >= w
                                || ny >= h
                                || inside[(ny * w + nx) as usize]
                            {
                                continue;
                            }
                            let q = prev[(ny * w + nx) as usize];
                            for j in 0..4 {
                                sum[j] += q[j];
                            }
                            n += 1.0;
                        }
                    }
                    if n > 0.0 {
                        fill = sum.map(|v| v / n);
                        break 'r;
                    }
                }
                c[(y * w + x) as usize] = fill;
            }
        }
    }
    let rgba = c
        .iter()
        .flat_map(|q| {
            let a = q[3];
            let un = |v: f32| {
                if a > 0.0 {
                    (v * 255.0 / a).round().clamp(0.0, 255.0) as u8
                } else {
                    0
                }
            };
            [un(q[0]), un(q[1]), un(q[2]), a.round() as u8]
        })
        .collect();
    Image {
        w: src.w,
        h: src.h,
        rgba,
    }
}

/// `src` scaled `n` times, bilinear in premultiplied colour (the smooth base under the layers).
fn upscale(src: &Image, n: u32) -> Vec<u8> {
    let f = Rgba32::from_fn(src.w, src.h, |x, y| {
        image::Rgba(premul(src, i64::from(x), i64::from(y)).map(|v| v / 255.0))
    });
    let (w, h) = (src.w * n, src.h * n);
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = sample(
                &f,
                (f64::from(x) + 0.5) / f64::from(n),
                (f64::from(y) + 0.5) / f64::from(n),
            );
            let a = c[3];
            let un = |v: f32| {
                if a > 0.0 {
                    (v / a * 255.0).round().clamp(0.0, 255.0) as u8
                } else {
                    0
                }
            };
            out.extend_from_slice(&[un(c[0]), un(c[1]), un(c[2]), (a * 255.0).round() as u8]);
        }
    }
    out
}

/// The layered image as the shader draws it at (u, v) in 0..1, straight RGBA 0..1, with the
/// edge one output pixel wide at `px` field texels per output pixel.
fn draw(img: &Rgba32, cols: &[[f32; 4]], u: f64, v: f64, px: f32, range: f32) -> [f32; 4] {
    let (w2, h1) = (f64::from(img.width()), f64::from(img.height()));
    let (w, h) = (w2 / 2.0, h1 - 1.0);
    let b = sample(
        img,
        (u * w).clamp(0.5, w - 0.5),
        (v * h).clamp(0.5, h - 0.5),
    );
    let d = sample(
        img,
        (u * w).clamp(0.5, w - 0.5) + w,
        (v * h).clamp(0.5, h - 0.5),
    );
    let mut c = b;
    for (i, col) in cols.iter().enumerate() {
        // fwidth of the field over one output pixel: px texels of 1/range each.
        let fw = px / range;
        let a = ((d[i] - 0.5) / fw + 0.5).clamp(0.0, 1.0);
        let p = straight(*col);
        c = std::array::from_fn(|k| c[k] + (p[k] - c[k]) * a);
    }
    c
}

fn straight(p: [f32; 4]) -> [f32; 4] {
    let a = p[3] / 255.0;
    if a > 0.0 {
        [p[0] / 255.0 / a, p[1] / 255.0 / a, p[2] / 255.0 / a, a]
    } else {
        [0.0; 4]
    }
}

pub fn run(src_path: &str, out_path: &str, scale: u32, range: f64, k: usize) -> Result<(), String> {
    let src = read_png(Path::new(src_path))?;
    let cols = layer_colours(&src, k.min(4));
    // The colours go in the bottom row's first texels of the double-width image.
    if (src.w * scale * 2) < cols.len() as u32 {
        return Err(format!(
            "{src_path}: {} colours don't fit a {}-texel row: use a larger --scale",
            cols.len(),
            src.w * scale * 2
        ));
    }
    let (w, h) = (src.w * scale, src.h * scale);
    let n = (w * h) as usize;
    let mut fields = vec![[0u8; 4]; n];
    let mut all_shares = Vec::new();
    for i in 0..cols.len() {
        let s = shares(&src, &cols, i);
        let alpha = Image {
            w: src.w,
            h: src.h,
            rgba: s
                .iter()
                .flat_map(|v| [255, 255, 255, (v * 255.0).round() as u8])
                .collect(),
        };
        if std::env::var_os("LAYERS_DEBUG").is_some() {
            write_png(
                &with_suffix(Path::new(out_path), &format!("share{i}")),
                src.w,
                src.h,
                &alpha
                    .rgba
                    .chunks(4)
                    .flat_map(|p| [p[3], p[3], p[3], 255])
                    .collect::<Vec<u8>>(),
            )?;
        }
        // Specks (under two square texels) are noise from edges three colours meet at.
        let shapes: Vec<_> = crate::contour::trace(&alpha)
            .into_iter()
            .filter(|t| (t.max.0 - t.min.0) * (t.max.1 - t.min.1) >= 2.0)
            .collect();
        let atlas = bake(shapes, w, h, f64::from(scale), range);
        let shift = weight(&src, &s, &atlas, scale, range);
        all_shares.push(s);
        // The true distance (A) for this layer's channel, its edge moved to match the weight.
        for (f, p) in fields.iter_mut().zip(atlas.pixels()) {
            f[i] = ((p.0[3] - shift).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    let base_img = base(&src, &cols, &all_shares);
    let up = upscale(&base_img, scale);
    let (ow, oh) = (w * 2, h + 1);
    let mut out = vec![0u8; (ow * oh * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let o = ((y * ow + x) * 4) as usize;
            out[o..o + 4].copy_from_slice(&up[((y * w + x) * 4) as usize..][..4]);
            out[o + (w * 4) as usize..][..4].copy_from_slice(&fields[(y * w + x) as usize]);
        }
    }
    for (i, c) in cols.iter().enumerate() {
        let p = straight(*c).map(|v| (v * 255.0).round() as u8);
        out[((h * ow + i as u32) * 4) as usize..][..4].copy_from_slice(&p);
    }
    write_png(Path::new(out_path), ow, oh, &out)?;

    let err = preview(&src, &out, ow, oh, &cols, scale, range, out_path)?;
    println!(
        "{src_path}: {}x{} -> {ow}x{oh}, {} layers {:?}; at the source's size it differs by {:.1} of 255 on average over {} texels",
        src.w,
        src.h,
        cols.len(),
        cols.iter()
            .map(|c| straight(*c).map(|v| (v * 255.0).round() as u8))
            .collect::<Vec<_>>(),
        err.0,
        err.1
    );
    Ok(())
}

/// `OUT.preview.png` at 4x (source bilinear beside the layered image as the shader draws it,
/// over mid grey) and the mean colour difference over the icon with the pixels it covers.
#[allow(
    clippy::too_many_arguments,
    reason = "one call site, all the bake's state"
)]
fn preview(
    src: &Image,
    out: &[u8],
    ow: u32,
    oh: u32,
    cols: &[[f32; 4]],
    scale: u32,
    range: f64,
    out_path: &str,
) -> Result<(f64, u32), String> {
    // Preview at 4x: source bilinear | layered, over mid grey.
    let img = Rgba32::from_raw(ow, oh, out.iter().map(|&v| f32::from(v) / 255.0).collect())
        .expect("size");
    let srcf = Rgba32::from_fn(src.w, src.h, |x, y| {
        image::Rgba(straight(premul(src, i64::from(x), i64::from(y))))
    });
    let z = 4u32;
    let (pw, ph) = (src.w * z, src.h * z);
    let mut prev = vec![0u8; (pw * 2 * ph * 4) as usize];
    let mut err = (0f64, 0u32);
    let mut boxed = vec![[0f64; 4]; (src.w * src.h) as usize];
    let px = scale as f32 / z as f32;
    for y in 0..ph {
        for x in 0..pw {
            let (u, v) = (
                (f64::from(x) + 0.5) / f64::from(pw),
                (f64::from(y) + 0.5) / f64::from(ph),
            );
            let a = sample(&srcf, u * f64::from(src.w), v * f64::from(src.h));
            let b = draw(&img, cols, u, v, px, range as f32);
            let over = |c: [f32; 4]| -> [u8; 4] {
                std::array::from_fn(|i| {
                    if i == 3 {
                        255
                    } else {
                        ((c[i] * c[3] + 0.5 * (1.0 - c[3])) * 255.0).round() as u8
                    }
                })
            };
            let (oa, ob) = (over(a), over(b));
            let r = ((y * pw * 2 + x) * 4) as usize;
            prev[r..r + 4].copy_from_slice(&oa);
            prev[r + (pw * 4) as usize..][..4].copy_from_slice(&ob);
            // Faithfulness at the source's own size: the drawn image, box-filtered over each
            // source texel, against the source texel (both over mid grey).
            let cell = ((y / z) * src.w + x / z) as usize;
            for k in 0..3 {
                boxed[cell][k] += f64::from(ob[k]) / f64::from(z * z);
            }
            // The drawn coverage, so ink the layers put where the source has none counts too.
            boxed[cell][3] += f64::from(b[3]) / f64::from(z * z);
        }
    }
    for (cell, bx) in boxed.iter().enumerate() {
        let c = straight(premul(
            src,
            (cell as u32 % src.w).into(),
            (cell as u32 / src.w).into(),
        ));
        if c[3] > 0.02 || bx[3] > 0.0 {
            let o = |v: f32| f64::from((v * c[3] + 0.5 * (1.0 - c[3])) * 255.0);
            err.0 += (0..3).map(|k| (bx[k] - o(c[k])).abs()).sum::<f64>() / 3.0;
            err.1 += 1;
        }
    }
    write_png(
        &with_suffix(Path::new(out_path), "preview"),
        pw * 2,
        ph,
        &prev,
    )?;
    Ok((err.0 / f64::from(err.1.max(1)), err.1))
}

/// The shift (in the field's 0..1 units) that moves layer edges in or out until the layer's
/// anti-aliased area at four times the source's size equals the area its shares cover there,
/// filtered bilinearly as the game draws them: the layer keeps the source's stroke weight.
fn weight(src: &Image, shares: &[f32], atlas: &Rgba32, scale: u32, range: f64) -> f32 {
    let z = 4u32;
    let s = Rgba32::from_fn(src.w, src.h, |x, y| {
        image::Rgba([shares[(y * src.w + x) as usize]; 4])
    });
    let (pw, ph) = (src.w * z, src.h * z);
    let fw = scale as f32 / z as f32 / range as f32;
    let at = |x: u32, y: u32| {
        (
            (f64::from(x) + 0.5) / f64::from(z),
            (f64::from(y) + 0.5) / f64::from(z),
        )
    };
    let mut want = 0f64;
    let mut d = Vec::with_capacity((pw * ph) as usize);
    for y in 0..ph {
        for x in 0..pw {
            let (u, v) = at(x, y);
            want += f64::from(sample(&s, u, v)[0]);
            d.push(sample(atlas, u * f64::from(scale), v * f64::from(scale))[3]);
        }
    }
    let ink = |t: f32| -> f64 {
        d.iter()
            .map(|&v| f64::from(((v - 0.5 - t) / fw + 0.5).clamp(0.0, 1.0)))
            .sum()
    };
    // Secant on the shift, from two starts a quarter texel apart, a few steps, kept within
    // half a source texel either way.
    let lim = 0.5 * scale as f32 / range as f32;
    let (mut t0, mut t1) = (0.0f32, 0.25 * scale as f32 / range as f32);
    let (mut e0, mut e1) = (ink(t0) - want, ink(t1) - want);
    for _ in 0..4 {
        if (e1 - e0).abs() < 1e-6 {
            break;
        }
        let t2 = (t1 - (e1 * f64::from(t1 - t0) / (e1 - e0)) as f32).clamp(-lim, lim);
        (t0, e0) = (t1, e1);
        t1 = t2;
        e1 = ink(t1) - want;
    }
    if e1.abs() < e0.abs() { t1 } else { t0 }
}
