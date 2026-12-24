//! `aph-texup`: the neural upscaler for texture packs (`aph-materials --upscaler-serve`).
//!
//! Runs a SPAN network (Wan et al. 2024, "Swift Parameter-free Attention Network") from a
//! `PyTorch` checkpoint, such as Kim2091's CC0 `4x-PBRify_UpscalerSPANV4`, trained on game
//! textures. Metal through candle on a Mac, the CPU elsewhere.
//!
//! ```text
//! aph-texup MODEL.pth IN.png OUT.png [wrap|clamp]   one image
//! aph-texup MODEL.pth --serve                        lines `IN OUT wrap|clamp` on stdin,
//!                                                    `ok` or `err MESSAGE` on stdout
//! aph-texup MODEL.pth --keys                         the checkpoint's tensors
//! ```
//!
//! The image goes through in tiles with a margin wider than the network's reach (21 pixels), so
//! the result is the same as one pass over the whole image at bounded memory. The margin wraps
//! for tiling textures (`wrap`) and repeats the edge otherwise. RGB goes through the network;
//! alpha is resized with Lanczos.

use std::io::{BufRead, Write};
use std::path::Path;
use std::process::ExitCode;

use candle_core::{D, DType, Device, Tensor};

/// Pixels of margin around each tile: more than the network's 21-pixel reach.
const MARGIN: usize = 24;
/// Each tile's own pixels (before the margin), on a side.
const TILE: usize = 192;

type Res<T> = Result<T, String>;

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let run = || -> Res<()> {
        let [model, rest @ ..] = args.as_slice() else {
            return Err(
                "aph-texup MODEL.pth IN.png OUT.png [wrap|clamp] | --serve | --keys".into(),
            );
        };
        if rest.first().map(String::as_str) == Some("--pickle") {
            candle_core::pickle::read_pth_tensor_info(model, true, None).map_err(err)?;
            return Ok(());
        }
        if rest.first().map(String::as_str) == Some("--keys") {
            for (k, t) in load(Path::new(model))? {
                println!("{k} {:?}", t.dims());
            }
            return Ok(());
        }
        let device = device();
        let net = Span::load(Path::new(model), &device)?;
        eprintln!(
            "[texup] {model}: SPAN {}x, {} features, on {}",
            net.scale,
            net.features,
            if device.is_metal() {
                "Metal"
            } else {
                "the CPU"
            }
        );
        match rest {
            [s] if s == "--serve" => serve(&net),
            [i, o] => upscale_file(&net, Path::new(i), Path::new(o), false),
            [i, o, m] => upscale_file(&net, Path::new(i), Path::new(o), m == "wrap"),
            _ => Err("aph-texup MODEL.pth IN.png OUT.png [wrap|clamp] | --serve | --keys".into()),
        }
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("aph-texup: {e}");
            ExitCode::FAILURE
        }
    }
}

fn device() -> Device {
    #[cfg(target_os = "macos")]
    if let Ok(d) = Device::new_metal(0) {
        return d;
    }
    Device::Cpu
}

/// One request a line until stdin closes; a failed image is reported, not fatal.
fn serve(net: &Span) -> Res<()> {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.map_err(err)?;
        let parts: Vec<&str> = line.split('\t').collect();
        let reply = match parts.as_slice() {
            [i, o, m] => upscale_file(net, Path::new(i), Path::new(o), *m == "wrap")
                .map_or_else(|e| format!("err {e}"), |()| "ok".into()),
            _ => format!("err bad request {line:?} (IN<tab>OUT<tab>wrap|clamp)"),
        };
        writeln!(out, "{reply}").map_err(err)?;
        out.flush().map_err(err)?;
    }
    Ok(())
}

fn upscale_file(net: &Span, input: &Path, output: &Path, wrap: bool) -> Res<()> {
    let img = image::open(input)
        .map_err(|e| format!("{}: {e}", input.display()))?
        .to_rgba8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let rgb: Vec<f32> = img
        .pixels()
        .flat_map(|p| [p[0], p[1], p[2]])
        .map(|v| f32::from(v) / 255.0)
        .collect();
    let up = net.upscale(&rgb, w, h, wrap)?;
    let (ow, oh) = (w * net.scale, h * net.scale);
    let alpha = image::imageops::resize(
        &image::GrayImage::from_fn(w as u32, h as u32, |x, y| {
            image::Luma([img.get_pixel(x, y)[3]])
        }),
        ow as u32,
        oh as u32,
        image::imageops::FilterType::Lanczos3,
    );
    let out = image::RgbaImage::from_fn(ow as u32, oh as u32, |x, y| {
        let i = (y as usize * ow + x as usize) * 3;
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        image::Rgba([
            c(up[i]),
            c(up[i + 1]),
            c(up[i + 2]),
            alpha.get_pixel(x, y)[0],
        ])
    });
    out.save(output)
        .map_err(|e| format!("{}: {e}", output.display()))
}

/// The checkpoint's float tensors: the state dict at the top or under a training wrapper's key
/// (`params_ema`, `params`, ...), with a `module.` prefix dropped. Read here rather than with
/// candle's loader, which refuses strided (channels-last) tensors such as these checkpoints'.
fn load(path: &Path) -> Res<Vec<(String, Tensor)>> {
    use std::io::Read;
    let mut infos = Vec::new();
    for key in [
        None,
        Some("params_ema"),
        Some("params"),
        Some("state_dict"),
        Some("model"),
    ] {
        if let Ok(i) = candle_core::pickle::read_pth_tensor_info(path, false, key)
            && !i.is_empty()
        {
            infos = i;
            break;
        }
    }
    if infos.is_empty() {
        return Err(format!("{}: no tensors found", path.display()));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(err)?;
    let mut out = Vec::new();
    for ti in infos {
        if ti.dtype != DType::F32 {
            // A flag buffer (`no_norm`): only its presence counts.
            out.push((
                ti.name.clone(),
                Tensor::zeros(1, DType::F32, &Device::Cpu).map_err(err)?,
            ));
            continue;
        }
        let mut bytes = Vec::new();
        zip.by_name(&ti.path)
            .map_err(err)?
            .read_to_end(&mut bytes)
            .map_err(err)?;
        let storage: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        let dims = ti.layout.shape().dims().to_vec();
        let strides = ti.layout.stride().to_vec();
        let n: usize = dims.iter().product();
        let mut v = Vec::with_capacity(n);
        let mut idx = vec![0usize; dims.len()];
        for _ in 0..n {
            let off = ti.layout.start_offset()
                + idx.iter().zip(&strides).map(|(i, s)| i * s).sum::<usize>();
            v.push(
                *storage
                    .get(off)
                    .ok_or_else(|| format!("{}: storage too short", ti.name))?,
            );
            for d in (0..dims.len()).rev() {
                idx[d] += 1;
                if idx[d] < dims[d] {
                    break;
                }
                idx[d] = 0;
            }
        }
        let t = Tensor::from_vec(v, dims, &Device::Cpu).map_err(err)?;
        let k = ti
            .name
            .strip_prefix("module.")
            .unwrap_or(&ti.name)
            .to_owned();
        out.push((k, t));
    }
    Ok(out)
}

/// A 3x3 convolution (padding 1) with its bias.
struct Conv {
    w: Tensor,
    b: Tensor,
    pad: usize,
}

impl Conv {
    fn forward(&self, x: &Tensor) -> Res<Tensor> {
        x.conv2d(&self.w, self.pad, 1, 1, 1)
            .and_then(|y| y.broadcast_add(&self.b.reshape((1, (), 1, 1))?))
            .map_err(err)
    }
}

struct Weights {
    map: std::collections::HashMap<String, Tensor>,
    device: Device,
}

impl Weights {
    fn get(&self, k: &str) -> Res<Tensor> {
        self.map
            .get(k)
            .ok_or_else(|| format!("the checkpoint has no {k}"))?
            .to_dtype(DType::F32)
            .and_then(|t| t.to_device(&self.device))
            .map_err(err)
    }

    fn conv(&self, name: &str) -> Res<Conv> {
        let w = self.get(&format!("{name}.weight"))?;
        let pad = w.dim(3).map_err(err)? / 2;
        Ok(Conv {
            w,
            b: self.get(&format!("{name}.bias"))?,
            pad,
        })
    }

    /// SPAN's `Conv3XC` as it runs at inference: one 3x3 convolution folded from its training form
    /// (1x1, 3x3, 1x1 in a row plus a 1x1 skip), as its `update_params` does before each eval
    /// forward. The stored `eval_conv` can be stale (saved mid-training), so it is used only when
    /// the training form is missing.
    fn conv3xc(&self, name: &str) -> Res<Conv> {
        if !self.map.contains_key(&format!("{name}.sk.weight")) {
            return self.conv(&format!("{name}.eval_conv"));
        }
        let g = |k: &str| self.get(&format!("{name}.{k}"));
        let (w1, b1) = (g("conv.0.weight")?, g("conv.0.bias")?);
        let (w2, b2) = (g("conv.1.weight")?, g("conv.1.bias")?);
        let (w3, b3) = (g("conv.2.weight")?, g("conv.2.bias")?);
        let (sk, skb) = (g("sk.weight")?, g("sk.bias")?);
        let fold = || -> candle_core::Result<Conv> {
            let (mid, cin) = (w1.dim(0)?, w1.dim(1)?);
            let (mid2, cout) = (w2.dim(0)?, w3.dim(0)?);
            let w1m = w1.reshape((mid, cin))?;
            let w3m = w3.reshape((cout, mid2))?;
            // [mid2, mid, 9] -> [9, mid2, mid]: one matrix per tap.
            let w2t = w2
                .reshape((mid2, mid, 9))?
                .permute((2, 0, 1))?
                .contiguous()?;
            let taps = w3m
                .unsqueeze(0)?
                .broadcast_matmul(&w2t)?
                .broadcast_matmul(&w1m.unsqueeze(0)?)?; // [9, cout, cin]
            let mut w = taps
                .permute((1, 2, 0))?
                .contiguous()?
                .reshape((cout, cin, 3, 3))?;
            // The skip at the centre tap.
            let centre = sk
                .reshape((cout, cin, 1))?
                .pad_with_zeros(D::Minus1, 4, 4)?;
            w = (w + centre.reshape((cout, cin, 3, 3))?)?;
            let mid_b = (w2.sum((2, 3))?.matmul(&b1.unsqueeze(1)?)?.squeeze(1)? + b2)?;
            let b = ((w3m.matmul(&mid_b.unsqueeze(1)?)?.squeeze(1)? + b3)? + skb)?;
            Ok(Conv { w, b, pad: 1 })
        };
        fold().map_err(err)
    }
}

/// One SPAN attention block.
struct Block {
    c1: Conv,
    c2: Conv,
    c3: Conv,
}

/// The network (spandrel's SPAN layout).
struct Span {
    norm: Option<Tensor>,
    conv_1: Conv,
    blocks: Vec<Block>,
    conv_2: Conv,
    conv_cat: Conv,
    up: Conv,
    scale: usize,
    features: usize,
    device: Device,
}

impl Span {
    fn load(path: &Path, device: &Device) -> Res<Self> {
        let w = Weights {
            map: load(path)?.into_iter().collect(),
            device: device.clone(),
        };
        let conv_1 = w.conv3xc("conv_1")?;
        let features = conv_1.w.dim(0).map_err(err)?;
        let mut blocks = Vec::new();
        for i in 1.. {
            if !w.map.keys().any(|k| k.starts_with(&format!("block_{i}."))) {
                break;
            }
            blocks.push(Block {
                c1: w.conv3xc(&format!("block_{i}.c1_r"))?,
                c2: w.conv3xc(&format!("block_{i}.c2_r"))?,
                c3: w.conv3xc(&format!("block_{i}.c3_r"))?,
            });
        }
        if blocks.len() < 2 {
            return Err(format!("{}: not a SPAN checkpoint", path.display()));
        }
        let up = w.conv("upsampler.0")?;
        let out_ch = up.w.dim(0).map_err(err)?;
        let scale = (1..=8).find(|s| s * s * 3 == out_ch).ok_or_else(|| {
            format!("upsampler gives {out_ch} channels: not RGB at a whole scale")
        })?;
        // Inputs are normalised like the training data unless the checkpoint says otherwise.
        let norm = if w.map.contains_key("no_norm") {
            None
        } else {
            Some(
                Tensor::new(&[0.4488f32, 0.4371, 0.4040], device)
                    .and_then(|m| m.reshape((1, 3, 1, 1)))
                    .map_err(err)?,
            )
        };
        Ok(Self {
            norm,
            conv_1,
            blocks,
            conv_2: w.conv3xc("conv_2")?,
            conv_cat: w.conv("conv_cat")?,
            up,
            scale,
            features,
            device: device.clone(),
        })
    }

    /// `x`: [1, 3, H, W] in 0 to 1. Returns [1, 3, H * scale, W * scale].
    fn forward(&self, x: &Tensor) -> Res<Tensor> {
        let x = match &self.norm {
            Some(m) => x.broadcast_sub(m).and_then(|v| v * 255.0).map_err(err)?,
            None => x.clone(),
        };
        let silu = |t: &Tensor| candle_nn::ops::silu(t).map_err(err);
        let feat = self.conv_1.forward(&x)?;
        let mut h = feat.clone();
        let mut first = None;
        let mut last_mid = None;
        for (i, b) in self.blocks.iter().enumerate() {
            let o1 = b.c1.forward(&h)?;
            let o2 = b.c2.forward(&silu(&o1)?)?;
            let o3 = b.c3.forward(&silu(&o2)?)?;
            let att = (candle_nn::ops::sigmoid(&o3).map_err(err)? - 0.5).map_err(err)?;
            h = ((o3 + &h).map_err(err)? * att).map_err(err)?;
            if i == 0 {
                first = Some(h.clone());
            }
            if i + 1 == self.blocks.len() {
                last_mid = Some(o1);
            }
        }
        let h = self.conv_2.forward(&h)?;
        let cat = Tensor::cat(
            &[
                &feat,
                &h,
                first.as_ref().ok_or("no blocks")?,
                last_mid.as_ref().ok_or("no blocks")?,
            ],
            1,
        )
        .map_err(err)?;
        let out = self.up.forward(&self.conv_cat.forward(&cat)?)?;
        pixel_shuffle(&out, self.scale).map_err(err)
    }

    /// Upscales interleaved RGB (`w` x `h`, 0 to 1) tile by tile.
    fn upscale(&self, rgb: &[f32], w: usize, h: usize, wrap: bool) -> Res<Vec<f32>> {
        let s = self.scale;
        let (ow, oh) = (w * s, h * s);
        let mut out = vec![0f32; ow * oh * 3];
        let at = |x: isize, y: isize| -> usize {
            let (x, y) = if wrap {
                (
                    x.rem_euclid(w as isize) as usize,
                    y.rem_euclid(h as isize) as usize,
                )
            } else {
                (
                    x.clamp(0, w as isize - 1) as usize,
                    y.clamp(0, h as isize - 1) as usize,
                )
            };
            (y * w + x) * 3
        };
        // APH_TEXUP_TILE: another tile size (a check that tiles join exactly).
        let tile = std::env::var("APH_TEXUP_TILE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(TILE);
        for ty in (0..h).step_by(tile) {
            for tx in (0..w).step_by(tile) {
                let (cw, ch) = (tile.min(w - tx), tile.min(h - ty));
                let (pw, ph) = (cw + 2 * MARGIN, ch + 2 * MARGIN);
                // Planar [3, ph, pw] with the margin from the image around the tile.
                let mut planar = vec![0f32; 3 * pw * ph];
                for y in 0..ph {
                    for x in 0..pw {
                        let i = at(
                            (tx + x) as isize - MARGIN as isize,
                            (ty + y) as isize - MARGIN as isize,
                        );
                        for c in 0..3 {
                            planar[(c * ph + y) * pw + x] = rgb[i + c];
                        }
                    }
                }
                let t = Tensor::from_vec(planar, (1, 3, ph, pw), &self.device).map_err(err)?;
                let r = self
                    .forward(&t)?
                    .squeeze(0)
                    .and_then(|r| r.to_device(&Device::Cpu))
                    .and_then(|r| r.flatten_all())
                    .and_then(|r| r.to_vec1::<f32>())
                    .map_err(err)?;
                let (rw, rh) = (pw * s, ph * s);
                for y in 0..ch * s {
                    for x in 0..cw * s {
                        let o = ((ty * s + y) * ow + tx * s + x) * 3;
                        for c in 0..3 {
                            out[o + c] = r[(c * rh + MARGIN * s + y) * rw + MARGIN * s + x];
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

/// `PyTorch`'s `PixelShuffle(r)`: `[1, C * r * r, H, W]` to `[1, C, H * r, W * r]`.
fn pixel_shuffle(x: &Tensor, r: usize) -> candle_core::Result<Tensor> {
    let (_, c, h, w) = x.dims4()?;
    let c = c / (r * r);
    x.reshape((c, r, r, h, w))?
        .permute((0, 3, 1, 4, 2))?
        .contiguous()?
        .reshape((1, c, h * r, w * r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_shuffle_matches_pytorch() {
        // out[c, h * r + i, w * r + j] = in[c * r * r + i * r + j, h, w]
        let (r, c, h, w) = (2, 3, 2, 3);
        let n = c * r * r * h * w;
        let x = Tensor::arange(0f32, n as f32, &Device::Cpu)
            .unwrap()
            .reshape((1, c * r * r, h, w))
            .unwrap();
        let y = pixel_shuffle(&x, r).unwrap().squeeze(0).unwrap();
        let v = y.to_vec3::<f32>().unwrap();
        for (ci, plane) in v.iter().enumerate() {
            for (hh, row) in plane.iter().enumerate() {
                for (ww, px) in row.iter().enumerate() {
                    let (i, j) = (hh % r, ww % r);
                    let src = ((ci * r * r + i * r + j) * h + hh / r) * w + ww / r;
                    assert_eq!(*px, src as f32);
                }
            }
        }
    }

    #[test]
    fn folded_conv3xc_equals_its_training_form() {
        // Training form on an interior pixel: conv(1x1) -> conv(3x3) -> conv(1x1), plus a 1x1
        // skip; the fold must give the same value there.
        let d = Device::Cpu;
        let (cin, mid, cout) = (2, 4, 3);
        let t = |dims: &[usize], seed: f32| {
            let n: usize = dims.iter().product();
            let v: Vec<f32> = (0..n).map(|i| ((i as f32 + seed) * 0.37).sin()).collect();
            Tensor::from_vec(v, dims, &d).unwrap()
        };
        let mut map = std::collections::HashMap::new();
        map.insert("c.conv.0.weight".into(), t(&[mid, cin, 1, 1], 1.0));
        map.insert("c.conv.0.bias".into(), t(&[mid], 2.0));
        map.insert("c.conv.1.weight".into(), t(&[mid, mid, 3, 3], 3.0));
        map.insert("c.conv.1.bias".into(), t(&[mid], 4.0));
        map.insert("c.conv.2.weight".into(), t(&[cout, mid, 1, 1], 5.0));
        map.insert("c.conv.2.bias".into(), t(&[cout], 6.0));
        map.insert("c.sk.weight".into(), t(&[cout, cin, 1, 1], 7.0));
        map.insert("c.sk.bias".into(), t(&[cout], 8.0));
        let w = Weights {
            map: map.clone(),
            device: d.clone(),
        };
        let folded = w.conv3xc("c").unwrap();
        let x = t(&[1, cin, 7, 7], 9.0);
        let get = |k: &str| map[k].clone();
        let c = |x: &Tensor, k: &str, p: usize| {
            x.conv2d(&get(&format!("c.{k}.weight")), p, 1, 1, 1)
                .unwrap()
                .broadcast_add(&get(&format!("c.{k}.bias")).reshape((1, (), 1, 1)).unwrap())
                .unwrap()
        };
        let train =
            (c(&c(&c(&x, "conv.0", 0), "conv.1", 1), "conv.2", 0) + c(&x, "sk", 0)).unwrap();
        let eval = folded.forward(&x).unwrap();
        // Away from the border (zero padding differs there by the bias terms).
        let a = train.narrow(2, 2, 3).unwrap().narrow(3, 2, 3).unwrap();
        let b = eval.narrow(2, 2, 3).unwrap().narrow(3, 2, 3).unwrap();
        let diff = (a - b)
            .unwrap()
            .abs()
            .unwrap()
            .max_all()
            .unwrap()
            .to_scalar::<f32>()
            .unwrap();
        assert!(diff < 1e-3, "fold differs by {diff}");
    }
}
