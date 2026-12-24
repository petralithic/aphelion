//! The launcher's drawing: tiny-skia shapes and `ab_glyph` text on a CPU pixmap, in points
//! (y down) scaled to the display's pixels. The same code draws the window on every system
//! and the `--snapshot` PNGs.

use ab_glyph::{Font as _, FontRef, GlyphId, PxScale, ScaleFont as _};
use std::collections::HashMap;
use tiny_skia::{
    Color, FillRule, GradientStop, Paint, PathBuilder, Pixmap, Point, RadialGradient, SpreadMode,
    Stroke, Transform,
};

/// Colours as 0xAARRGGBB.
pub mod col {
    pub const NIGHT: u32 = 0xFF08_1A20;
    pub const TEAL: u32 = 0xFF17_454F;
    pub const SHELF: u32 = 0xFF0F_2E36;
    pub const CREAM: u32 = 0xFFF3_EAD7;
    pub const MIST: u32 = 0xFFA9_BDBB;
    pub const AMBER: u32 = 0xFFF2_A33C;
    pub const CORAL: u32 = 0xFFFF_8F73;
}

/// `c` with its alpha multiplied by `a`.
pub fn with_alpha(c: u32, a: f32) -> u32 {
    let alpha = ((c >> 24) as f32 * a).round().clamp(0.0, 255.0) as u32;
    (alpha << 24) | (c & 0x00FF_FFFF)
}

/// A face and a size in tenths of a point (whole numbers, so a font can key a cache).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Font {
    face: u8,
    tenths: u16,
}

impl Font {
    pub const TITLE: Self = Self::new(1, 400);
    pub const ROW: Self = Self::new(0, 220);
    pub const BODY: Self = Self::new(2, 180);
    pub const NOTE: Self = Self::new(2, 160);

    const fn new(face: u8, tenths: u16) -> Self {
        Self { face, tenths }
    }

    /// The sun's word, at `size` points.
    pub fn sun(size: f32) -> Self {
        Self::new(1, (size * 10.0) as u16)
    }

    fn size(self) -> f32 {
        f32::from(self.tenths) / 10.0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    Left,
    Center,
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Rect {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
}

impl Rect {
    pub const fn new(l: f32, t: f32, r: f32, b: f32) -> Self {
        Self { l, t, r, b }
    }
    pub fn w(&self) -> f32 {
        self.r - self.l
    }
    pub fn h(&self) -> f32 {
        self.b - self.t
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.l && x < self.r && y >= self.t && y < self.b
    }
    const fn intersect(&self, o: &Self) -> Self {
        Self::new(
            self.l.max(o.l),
            self.t.max(o.t),
            self.r.min(o.r),
            self.b.min(o.b),
        )
    }
}

const SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/BarlowCondensed-SemiBold.ttf");
const BOLD: &[u8] = include_bytes!("../assets/fonts/BarlowCondensed-Bold.ttf");
const BODY: &[u8] = include_bytes!("../assets/fonts/Barlow-Regular.ttf");

/// The emblem's ship, nose up, centred on the origin (games/acit/launcher/assets/emblem.svg):
/// the right half from the nose down, as (two control points and) the end; the left mirrors it.
const SHIP_NOSE: (f32, f32) = (0.0, -168.0);
const SHIP_CURVE: [(f32, f32); 3] = [(17.0, -118.0), (30.0, -62.0), (35.0, -8.0)];
const SHIP_SIDE: [(f32, f32); 4] = [(132.0, 84.0), (132.0, 122.0), (50.0, 98.0), (30.0, 134.0)];

struct Glyph {
    w: usize,
    h: usize,
    left: i32,
    top: i32,
    cov: Vec<u8>,
}

/// Lines of laid-out text: each line's text and width in points.
struct Laid {
    lines: Vec<(String, f32)>,
    max_width: f32,
}

pub struct Gfx {
    pub w: f32,
    pub h: f32,
    pub scale: f32,
    pub pix: Pixmap,
    faces: [FontRef<'static>; 3],
    /// Text outside it is cut off ([`Gfx::clip`]).
    clip: Rect,
    /// The glow behind everything, kept between frames, and what it was drawn for.
    back: Option<([u32; 7], Pixmap)>,
    glyphs: HashMap<(usize, u32, u16, u8), Option<Glyph>>,
    laid: HashMap<(Font, bool, u32, String), Laid>,
}

fn color(c: u32) -> Color {
    Color::from_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, (c >> 24) as u8)
}

fn paint(c: u32) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(color(c));
    p.anti_alias = true;
    p
}

impl Gfx {
    pub fn new(w: f32, h: f32, scale: f32) -> Self {
        let face = |b: &'static [u8]| FontRef::try_from_slice(b).expect("bundled font");
        let mut g = Self {
            w,
            h,
            scale,
            pix: Pixmap::new(1, 1).expect("1x1 pixmap"),
            faces: [face(SEMIBOLD), face(BOLD), face(BODY)],
            clip: Rect::new(0.0, 0.0, f32::MAX, f32::MAX),
            back: None,
            glyphs: HashMap::new(),
            laid: HashMap::new(),
        };
        g.resize(w, h, scale);
        g
    }

    /// The window's size in points and its pixels per point.
    pub fn resize(&mut self, w: f32, h: f32, scale: f32) {
        let pw = (w * scale).round().max(1.0) as u32;
        let ph = (h * scale).round().max(1.0) as u32;
        if (scale - self.scale).abs() > f32::EPSILON {
            self.glyphs.clear();
        }
        self.w = w;
        self.h = h;
        self.scale = scale;
        if self.pix.width() != pw || self.pix.height() != ph {
            self.pix = Pixmap::new(pw, ph).expect("window pixmap");
        }
    }

    pub const fn width(&self) -> f32 {
        self.w
    }
    pub const fn height(&self) -> f32 {
        self.h
    }

    fn tf(&self) -> Transform {
        Transform::from_scale(self.scale, self.scale)
    }

    pub fn fill(&mut self, r: &Rect, c: u32) {
        if let Some(rect) = tiny_skia::Rect::from_ltrb(r.l, r.t, r.r, r.b) {
            let tf = self.tf();
            self.pix.fill_rect(rect, &paint(c), tf, None);
        }
    }

    /// Everything: a glow of `inner` around (cx, cy) that fades into `outer` at `radius`. It is
    /// worked out once and copied from then on, until the window or the glow changes.
    pub fn backdrop(&mut self, cx: f32, cy: f32, radius: f32, inner: u32, outer: u32) {
        let (w, h) = (self.pix.width(), self.pix.height());
        let s = self.scale;
        let key = [
            w,
            h,
            (cx * s).to_bits(),
            (cy * s).to_bits(),
            (radius * s).to_bits(),
            inner,
            outer,
        ];
        if self.back.as_ref().is_none_or(|(k, _)| *k != key) {
            let Some(mut back) = Pixmap::new(w, h) else {
                return;
            };
            back.fill(color(outer));
            if let (Some(shader), Some(all)) = (
                RadialGradient::new(
                    Point::from_xy(cx * s, cy * s),
                    0.0,
                    Point::from_xy(cx * s, cy * s),
                    radius * s,
                    vec![
                        GradientStop::new(0.0, color(inner)),
                        GradientStop::new(1.0, color(outer)),
                    ],
                    SpreadMode::Pad,
                    Transform::identity(),
                ),
                tiny_skia::Rect::from_xywh(0.0, 0.0, w as f32, h as f32),
            ) {
                let p = Paint {
                    shader,
                    ..Paint::default()
                };
                back.fill_rect(all, &p, Transform::identity(), None);
            }
            self.back = Some((key, back));
        }
        if let Some((_, back)) = &self.back {
            self.pix.data_mut().copy_from_slice(back.data());
        }
    }

    /// Puts the glow back over everything drawn in `r`: how a scrolled list ends at its edges.
    pub fn uncover(&mut self, r: &Rect) {
        let Some((_, back)) = &self.back else { return };
        let (w, h) = (self.pix.width() as usize, self.pix.height() as usize);
        let px = |v: f32, most: usize| ((v * self.scale).round().max(0.0) as usize).min(most);
        let (l, t, r, b) = (px(r.l, w), px(r.t, h), px(r.r, w), px(r.b, h));
        if l >= r {
            return;
        }
        let data = self.pix.data_mut();
        for y in t..b {
            let row = (y * w + l) * 4..(y * w + r) * 4;
            data[row.clone()].copy_from_slice(&back.data()[row]);
        }
    }

    fn round_path(r: &Rect, radius: f32) -> Option<tiny_skia::Path> {
        let q = radius.min(r.w() / 2.0).min(r.h() / 2.0);
        // A quarter circle as a cubic.
        let k = q * 0.447_715;
        let mut pb = PathBuilder::new();
        pb.move_to(r.l + q, r.t);
        pb.line_to(r.r - q, r.t);
        pb.cubic_to(r.r - k, r.t, r.r, r.t + k, r.r, r.t + q);
        pb.line_to(r.r, r.b - q);
        pb.cubic_to(r.r, r.b - k, r.r - k, r.b, r.r - q, r.b);
        pb.line_to(r.l + q, r.b);
        pb.cubic_to(r.l + k, r.b, r.l, r.b - k, r.l, r.b - q);
        pb.line_to(r.l, r.t + q);
        pb.cubic_to(r.l, r.t + k, r.l + k, r.t, r.l + q, r.t);
        pb.close();
        pb.finish()
    }

    pub fn round_fill(&mut self, r: &Rect, radius: f32, c: u32) {
        if let Some(p) = Self::round_path(r, radius) {
            self.fill_path(&p, c);
        }
    }

    pub fn round_stroke(&mut self, r: &Rect, radius: f32, c: u32, width: f32) {
        if let Some(p) = Self::round_path(r, radius) {
            self.stroke_path(&p, c, width);
        }
    }

    /// Part of a circle, from `from` degrees clockwise (0: right, 90: down) through `sweep`.
    pub fn arc(&mut self, cx: f32, cy: f32, r: f32, from: f32, sweep: f32, c: u32, width: f32) {
        if sweep < 0.05 {
            return;
        }
        let steps = (sweep / 3.0).ceil().max(1.0) as u32;
        let mut pb = PathBuilder::new();
        for i in 0..=steps {
            let a = (sweep / steps as f32).mul_add(i as f32, from).to_radians();
            let (x, y) = (r.mul_add(a.cos(), cx), r.mul_add(a.sin(), cy));
            if i == 0 {
                pb.move_to(x, y);
            } else {
                pb.line_to(x, y);
            }
        }
        if let Some(p) = pb.finish() {
            self.stroke_path(&p, c, width);
        }
    }

    pub fn disc(&mut self, cx: f32, cy: f32, r: f32, c: u32) {
        if let Some(p) = PathBuilder::from_circle(cx, cy, r) {
            self.fill_path(&p, c);
        }
    }

    /// The emblem's ship centred on (x, y), its nose turned `turn` degrees clockwise from up.
    pub fn ship(&mut self, x: f32, y: f32, unit: f32, turn: f32, c: u32) {
        let mut pb = PathBuilder::new();
        pb.move_to(SHIP_NOSE.0, SHIP_NOSE.1);
        let [a, b, e] = SHIP_CURVE;
        pb.cubic_to(a.0, a.1, b.0, b.1, e.0, e.1);
        for (px, py) in SHIP_SIDE {
            pb.line_to(px, py);
        }
        for (px, py) in SHIP_SIDE.into_iter().rev() {
            pb.line_to(-px, py);
        }
        pb.line_to(-e.0, e.1);
        pb.cubic_to(-b.0, b.1, -a.0, a.1, SHIP_NOSE.0, SHIP_NOSE.1);
        pb.close();
        let place = Transform::from_scale(unit, unit)
            .post_concat(Transform::from_rotate(turn))
            .post_translate(x, y);
        if let Some(p) = pb.finish().and_then(|p| p.transform(place)) {
            self.fill_path(&p, c);
        }
    }

    fn fill_path(&mut self, p: &tiny_skia::Path, c: u32) {
        let tf = self.tf();
        self.pix
            .fill_path(p, &paint(c), FillRule::Winding, tf, None);
    }

    fn stroke_path(&mut self, p: &tiny_skia::Path, c: u32, w: f32) {
        let tf = self.tf();
        let s = Stroke {
            width: w,
            ..Stroke::default()
        };
        self.pix.stroke_path(p, &paint(c), &s, tf, None);
    }

    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: u32, w: f32) {
        let mut pb = PathBuilder::new();
        pb.move_to(x0, y0);
        pb.line_to(x1, y1);
        if let Some(p) = pb.finish() {
            self.stroke_path(&p, c, w);
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, stroke: u32, sw: f32) {
        if let Some(p) = PathBuilder::from_circle(cx, cy, r) {
            self.stroke_path(&p, stroke, sw);
        }
    }

    /// Cuts text off at `r`; shapes are not ([`Self::uncover`] puts back what they covered).
    pub const fn clip(&mut self, r: Option<&Rect>) {
        self.clip = match r {
            Some(r) => *r,
            None => Rect::new(0.0, 0.0, f32::MAX, f32::MAX),
        };
    }

    // ---- text ---------------------------------------------------------------------------------

    fn face(&self, f: Font) -> (&FontRef<'static>, PxScale, usize) {
        let (i, size) = (usize::from(f.face), f.size());
        let face = &self.faces[i];
        let upem = face.units_per_em().unwrap_or(1000.0);
        (face, PxScale::from(size * face.height_unscaled() / upem), i)
    }

    /// Ascent and line height in points.
    fn metrics(&self, f: Font) -> (f32, f32) {
        let (face, px, _) = self.face(f);
        let s = face.as_scaled(px);
        (s.ascent(), s.ascent() - s.descent() + s.line_gap())
    }

    fn advance(&self, f: Font, s: &str) -> f32 {
        let (face, px, _) = self.face(f);
        let sf = face.as_scaled(px);
        let mut w = 0.0;
        let mut prev: Option<GlyphId> = None;
        for ch in s.chars() {
            let g = sf.glyph_id(ch);
            if let Some(p) = prev {
                w += sf.kern(p, g);
            }
            w += sf.h_advance(g);
            prev = Some(g);
        }
        w
    }

    fn cut_with_dots(&self, f: Font, s: &str, width: f32) -> String {
        if self.advance(f, s.trim_end()) <= width + 0.01 {
            return s.to_string();
        }
        let dots = self.advance(f, "…");
        let mut out = String::new();
        let mut w = 0.0;
        for ch in s.chars() {
            let cw = self.advance(f, &ch.to_string());
            if w + cw + dots > width {
                break;
            }
            w += cw;
            out.push(ch);
        }
        let mut out = out.trim_end().to_string();
        out.push('…');
        out
    }

    fn wrap_para(&self, f: Font, para: &str, width: f32, out: &mut Vec<String>) {
        let mut line = String::new();
        for word in para.split_inclusive(' ') {
            let mut try_line = line.clone();
            try_line.push_str(word);
            if self.advance(f, try_line.trim_end()) <= width || line.is_empty() {
                if line.is_empty() && self.advance(f, word.trim_end()) > width {
                    // A word longer than the line: broken inside, as DirectWrite does.
                    for ch in word.chars() {
                        let mut t = line.clone();
                        t.push(ch);
                        if !line.is_empty() && self.advance(f, t.trim_end()) > width {
                            out.push(std::mem::take(&mut line));
                        }
                        line.push(ch);
                    }
                } else {
                    line = try_line;
                }
            } else {
                out.push(std::mem::take(&mut line));
                if self.advance(f, word.trim_end()) > width {
                    for ch in word.chars() {
                        let mut t = line.clone();
                        t.push(ch);
                        if !line.is_empty() && self.advance(f, t.trim_end()) > width {
                            out.push(std::mem::take(&mut line));
                        }
                        line.push(ch);
                    }
                } else {
                    line = word.to_string();
                }
            }
        }
        out.push(line);
    }

    /// The lines of `s`: wrapped at `width` (words, and inside a word too long for a line), or
    /// one per paragraph cut with "…" at `width` (`width` <= 0: no cut). The screens' wording
    /// says it the local way here (`ui_text`).
    fn lay(&mut self, s: &str, f: Font, width: f32, wrap: bool) -> &Laid {
        let key = (f, wrap, width.to_bits(), s.to_string());
        if !self.laid.contains_key(&key) {
            if self.laid.len() > 2048 {
                self.laid.clear();
            }
            let text = crate::profile::ui_text(s);
            let mut lines = Vec::new();
            for para in text.split('\n') {
                if wrap {
                    self.wrap_para(f, para, width.max(1.0), &mut lines);
                } else if width > 0.0 {
                    lines.push(self.cut_with_dots(f, para, width));
                } else {
                    lines.push(para.to_string());
                }
            }
            let lines: Vec<(String, f32)> = lines
                .into_iter()
                .map(|l| {
                    let w = self.advance(f, l.trim_end());
                    (l, w)
                })
                .collect();
            let max_width = lines.iter().map(|l| l.1).fold(0.0, f32::max);
            self.laid.insert(key.clone(), Laid { lines, max_width });
        }
        &self.laid[&key]
    }

    pub fn text_width(&mut self, s: &str, f: Font) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        self.lay(s, f, 0.0, false).max_width
    }

    /// The height of `s` wrapped at `width`.
    pub fn text_height(&mut self, s: &str, f: Font, width: f32) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        let lh = self.metrics(f).1;
        lh * self.lay(s, f, width.max(1.0), true).lines.len() as f32
    }

    pub fn text(
        &mut self,
        s: &str,
        r: &Rect,
        f: Font,
        c: u32,
        a: Align,
        wrap: bool,
        vcenter: bool,
    ) {
        if s.is_empty() {
            return;
        }
        let (asc, lh) = self.metrics(f);
        let lines: Vec<(String, f32)> = self.lay(s, f, r.w(), wrap).lines.clone();
        let total = lh * lines.len() as f32;
        let mut y = if vcenter {
            r.t + (r.h() - total) / 2.0
        } else {
            r.t
        };
        let clip = self.clip.intersect(r);
        for (line, w) in &lines {
            let x = match a {
                Align::Center => r.l + (r.w() - w) / 2.0,
                Align::Left => r.l,
            };
            self.draw_line(line, f, x, y + asc, c, &clip);
            y += lh;
        }
    }

    fn glyph(&mut self, face_i: usize, g: GlyphId, px: f32, sub: u8) -> Option<&Glyph> {
        let key = (face_i, px.to_bits(), g.0, sub);
        if !self.glyphs.contains_key(&key) {
            let face = &self.faces[face_i];
            let glyph = g.with_scale_and_position(px, ab_glyph::point(f32::from(sub) / 4.0, 0.0));
            let made = face.outline_glyph(glyph).map(|o| {
                let b = o.px_bounds();
                let w = b.width() as usize;
                let h = b.height() as usize;
                let mut cov = vec![0u8; w * h];
                o.draw(|x, y, v| {
                    let i = y as usize * w + x as usize;
                    if i < cov.len() {
                        cov[i] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                });
                Glyph {
                    w,
                    h,
                    left: b.min.x as i32,
                    top: b.min.y as i32,
                    cov,
                }
            });
            if self.glyphs.len() > 8192 {
                self.glyphs.clear();
            }
            self.glyphs.insert(key, made);
        }
        self.glyphs.get(&key).and_then(Option::as_ref)
    }

    fn draw_line(&mut self, s: &str, f: Font, x: f32, baseline: f32, c: u32, clip: &Rect) {
        let (fi, size) = (usize::from(f.face), f.size());
        let face = &self.faces[fi];
        let upem = face.units_per_em().unwrap_or(1000.0);
        let px = size * face.height_unscaled() / upem * self.scale;
        let sf = face.as_scaled(PxScale::from(px));
        let mut pen = x * self.scale;
        let base = (baseline * self.scale).round() as i32;
        let (cl, ct) = (
            (clip.l * self.scale).floor() as i32,
            (clip.t * self.scale).floor() as i32,
        );
        let (cr, cb) = (
            (clip.r * self.scale).ceil() as i32,
            (clip.b * self.scale).ceil() as i32,
        );
        let (pw, ph) = (self.pix.width() as i32, self.pix.height() as i32);
        let (cl, ct, cr, cb) = (cl.max(0), ct.max(0), cr.min(pw), cb.min(ph));
        let (sr, sg, sb, sa) = ((c >> 16) & 255, (c >> 8) & 255, c & 255, c >> 24);
        let mut prev: Option<GlyphId> = None;
        let mut ids = Vec::new();
        for ch in s.chars() {
            let g = sf.glyph_id(ch);
            if let Some(p) = prev {
                pen += sf.kern(p, g);
            }
            ids.push((g, pen));
            pen += sf.h_advance(g);
            prev = Some(g);
        }
        for (g, gx) in ids {
            let ix = gx.floor();
            let sub = ((gx - ix) * 4.0).floor().clamp(0.0, 3.0) as u8;
            let Some(gl) = self.glyph(fi, g, px, sub) else {
                continue;
            };
            let (gw, gh, left, top) = (gl.w, gl.h, gl.left, gl.top);
            let cov = gl.cov.clone();
            let data = self.pix.data_mut();
            for yy in 0..gh {
                let py = base + top + yy as i32;
                if py < ct || py >= cb {
                    continue;
                }
                for xx in 0..gw {
                    let pxx = ix as i32 + left + xx as i32;
                    if pxx < cl || pxx >= cr {
                        continue;
                    }
                    let a = u32::from(cov[yy * gw + xx]) * sa / 255;
                    if a == 0 {
                        continue;
                    }
                    let i = (py * pw + pxx) as usize * 4;
                    let inv = 255 - a;
                    // Premultiplied source over premultiplied destination.
                    data[i] = ((sr * a + u32::from(data[i]) * inv) / 255) as u8;
                    data[i + 1] = ((sg * a + u32::from(data[i + 1]) * inv) / 255) as u8;
                    data[i + 2] = ((sb * a + u32::from(data[i + 2]) * inv) / 255) as u8;
                    data[i + 3] = ((255 * a + u32::from(data[i + 3]) * inv) / 255) as u8;
                }
            }
        }
    }

    /// The frame as PNG bytes.
    pub fn png(&self) -> Option<Vec<u8>> {
        self.pix.encode_png().ok()
    }

    /// The frame as 0RGB words for the window. The glow under everything is opaque, so the
    /// pixels are as they are, not premultiplied.
    pub fn copy_to(&self, out: &mut [u32]) {
        let (pixels, _) = self.pix.data().as_chunks::<4>();
        for (o, p) in out.iter_mut().zip(pixels) {
            *o = u32::from_be_bytes([0, p[0], p[1], p[2]]);
        }
    }
}
