//! Height from a tangent-space normal map: what the artist's map says stands proud or sinks in.
//!
//! The broad slopes of a baked map make up for the coarse model it was baked onto, so they are
//! taken out first; what's left (rivets, slots, holes, panel lines) is integrated within the
//! model's own texture islands.

pub struct Height {
    pub w: usize,
    pub h: usize,
    pub v: Vec<f32>,
}

impl Height {
    /// Texel heights, bilinear, wrapped.
    pub fn at(&self, u: f64, v: f64) -> f64 {
        let (x, y) = (u * self.w as f64 - 0.5, v * self.h as f64 - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let g = |x: f64, y: f64| {
            f64::from(
                self.v[(y as i64).rem_euclid(self.h as i64) as usize * self.w
                    + (x as i64).rem_euclid(self.w as i64) as usize],
            )
        };
        (g(x0, y0) * (1.0 - fx) + g(x0 + 1.0, y0) * fx) * (1.0 - fy)
            + (g(x0, y0 + 1.0) * (1.0 - fx) + g(x0 + 1.0, y0 + 1.0) * fx) * fy
    }
}

/// Every texel whose middle is in the triangle, with its barycentrics.
pub fn fill(q: &[[f64; 2]; 3], w: usize, h: usize, mut f: impl FnMut(usize, [f64; 3])) {
    let e = |a: [f64; 2], b: [f64; 2], p: [f64; 2]| {
        (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
    };
    let ar = e(q[0], q[1], q[2]);
    let range = |k: usize| {
        (
            q.iter().map(|p| p[k]).fold(f64::MAX, f64::min).floor() as i64,
            q.iter().map(|p| p[k]).fold(f64::MIN, f64::max).ceil() as i64,
        )
    };
    let ((x0, x1), (y0, y1)) = (range(0), range(1));
    for y in y0..=y1 {
        for x in x0..=x1 {
            let p = [x as f64 + 0.5, y as f64 + 0.5];
            let b = [
                e(q[1], q[2], p) / ar,
                e(q[2], q[0], p) / ar,
                e(q[0], q[1], p) / ar,
            ];
            if b.iter().all(|&b| b >= -1e-9) {
                f(
                    y.rem_euclid(h as i64) as usize * w + x.rem_euclid(w as i64) as usize,
                    b,
                );
            }
        }
    }
}

/// A normal map's two channels, 0 to 255, and how broad a slope still counts as detail (texels).
pub struct Map {
    pub x: Vec<u8>,
    pub y: Vec<u8>,
    pub w: usize,
    pub h: usize,
    pub sigma: f64,
    /// Texels from a kept edge or a seam where relief starts and is full.
    pub margin: [f64; 2],
}

impl Map {
    /// How steep the map is at a texel.
    pub fn slope(&self, x: f64, y: f64) -> f64 {
        let k = (y.floor() as i64).rem_euclid(self.h as i64) as usize * self.w
            + (x.floor() as i64).rem_euclid(self.w as i64) as usize;
        (f64::from(self.x[k]) / 127.5 - 1.0).hypot(f64::from(self.y[k]) / 127.5 - 1.0)
    }

    pub fn height(&self, mask: &[bool], base: &[[f64; 3]]) -> Height {
        height(&self.x, &self.y, self.w, self.h, mask, base, self.sigma)
    }
}

/// `mask`: texels the model uses; `base`: the slopes the surface has without relief, and how much
/// of the map's to take there (0 on a bevel's edge).
fn height(
    nx: &[u8],
    ny: &[u8],
    w: usize,
    h: usize,
    mask: &[bool],
    base: &[[f64; 3]],
    sigma: f64,
) -> Height {
    let slope = |k: usize| {
        let (x, y) = (
            f64::from(nx[k]) / 127.5 - 1.0,
            f64::from(ny[k]) / 127.5 - 1.0,
        );
        let z = (1.0 - x * x - y * y).max(0.16).sqrt();
        [-x / z, -y / z]
    };
    let mut g: Vec<[f64; 2]> = (0..w * h)
        .map(|k| if mask[k] { slope(k) } else { [0.0; 2] })
        .collect();
    // Which way the second channel runs: a height field's slopes have no curl.
    let mut curl = 0.0;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let k = y * w + x;
            if mask[k] && mask[k - 1] && mask[k + 1] && mask[k - w] && mask[k + w] {
                curl += (g[k + w][0] - g[k - w][0]) * (g[k + 1][1] - g[k - 1][1]);
            }
        }
    }
    let sy = if curl < 0.0 { -1.0 } else { 1.0 };
    for s in &mut g {
        s[1] *= sy;
    }
    for (k, s) in g.iter_mut().enumerate() {
        if mask[k] {
            for c in 0..2 {
                s[c] = (s[c] - base[k][c]).clamp(-1.5, 1.5) * base[k][2].clamp(0.0, 1.0);
            }
        }
    }
    // The broad part, out: a masked blur (three box passes a side).
    let r = sigma.round() as i64;
    let mut b: Vec<[f64; 3]> = g
        .iter()
        .zip(mask)
        .map(|(g, &m)| [g[0], g[1], f64::from(u8::from(m))])
        .collect();
    for pass in 0..6 {
        let (stride, n, lines, step) = if pass % 2 == 0 {
            (1, w, h, w)
        } else {
            (w, h, w, 1)
        };
        for l in 0..lines {
            let at = |i: i64| l * step + i as usize * stride;
            let src: Vec<[f64; 3]> = (0..n as i64).map(|i| b[at(i)]).collect();
            for i in 0..n as i64 {
                let mut s = [0.0; 3];
                for j in (i - r).max(0)..=(i + r).min(n as i64 - 1) {
                    for k in 0..3 {
                        s[k] += src[j as usize][k];
                    }
                }
                b[at(i)] = s.map(|x| x / (2 * r + 1) as f64);
            }
        }
    }
    for (g, b) in g.iter_mut().zip(&b) {
        if b[2] > 1e-6 {
            *g = [g[0] - b[0] / b[2], g[1] - b[1] / b[2]];
        }
    }
    // Screened Poisson, over the mask.
    let lam = 1.0 / (sigma * sigma);
    let mut v = vec![0.0f64; w * h];
    for it in 0..400 {
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                if (x + y + it) % 2 == 0 {
                    continue;
                }
                let k = y * w + x;
                if !mask[k] {
                    continue;
                }
                let (mut a, mut c) = (lam, 0.0);
                for (n, d) in [
                    (k + 1, (g[k][0] + g[k + 1][0]) / 2.0),
                    (k - 1, -(g[k][0] + g[k - 1][0]) / 2.0),
                    (k + w, (g[k][1] + g[k + w][1]) / 2.0),
                    (k - w, -(g[k][1] + g[k - w][1]) / 2.0),
                ] {
                    if mask[n] {
                        a += 1.0;
                        c += v[n] - d;
                    }
                }
                v[k] += 1.5 * (c / a - v[k]);
            }
        }
    }
    // Texels just outside an island take their neighbour's height, for the bilinear read.
    let mut m = mask.to_vec();
    for _ in 0..2 {
        let old = m.clone();
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let k = y * w + x;
                if !old[k] {
                    let ns: Vec<usize> = [k - 1, k + 1, k - w, k + w]
                        .into_iter()
                        .filter(|&n| old[n])
                        .collect();
                    if !ns.is_empty() {
                        v[k] = ns.iter().map(|&n| v[n]).sum::<f64>() / ns.len() as f64;
                        m[k] = true;
                    }
                }
            }
        }
    }
    Height {
        w,
        h,
        v: v.iter().map(|&x| x as f32).collect(),
    }
}

/// Scales each texel's third value by how far it is from the nearest of `lines`.
pub fn fade(base: &mut [[f64; 3]], w: usize, h: usize, lines: &[[[f64; 2]; 2]], margin: [f64; 2]) {
    let mut d = vec![f64::MAX; w * h];
    let r = margin[1].ceil() + 1.0;
    for [a, b] in lines {
        let (x0, x1) = (
            (a[0].min(b[0]) - r).floor() as i64,
            (a[0].max(b[0]) + r).ceil() as i64,
        );
        let (y0, y1) = (
            (a[1].min(b[1]) - r).floor() as i64,
            (a[1].max(b[1]) + r).ceil() as i64,
        );
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l = (dx * dx + dy * dy).max(1e-12);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let t = (((px - a[0]) * dx + (py - a[1]) * dy) / l).clamp(0.0, 1.0);
                let k = y.rem_euclid(h as i64) as usize * w + x.rem_euclid(w as i64) as usize;
                d[k] = d[k].min((px - a[0] - dx * t).hypot(py - a[1] - dy * t));
            }
        }
    }
    for (b, d) in base.iter_mut().zip(d) {
        b[2] *= ((d - margin[0]) / (margin[1] - margin[0])).clamp(0.0, 1.0);
    }
}
