//! Layout and drawing: the ring, its sun and its ship, the text column beside it, lists, the
//! hints at the bottom, and dialogs. The numbers are the shared launcher design's, in points of
//! a 1280x720 window; `zoom` makes a bigger window (or a bigger text size) bigger all over.

use super::{App, Item, Kind, Look, OvType, PadFamily, Place};
use crate::gfx::{Align, Font, Gfx, Rect, col, with_alpha};
use crate::util::{Unit, format_size};

const M: f32 = 48.0;
const FOOTER_H: f32 = 56.0;
/// Where the ship rests on the ring, in degrees clockwise from the right, and the gap each side.
const REST: f32 = -38.0;
const GAP: f32 = 11.0;
const PILL_H: f32 = 48.0;
/// The widest a list gets.
const LIST_W: f32 = 720.0;

/// The ring: its centre and the radius of its line.
#[derive(Clone, Copy, Debug)]
pub struct Ring {
    pub x: f32,
    pub y: f32,
    pub r: f32,
}

impl Ring {
    /// Beside a column of text (Home, Working).
    fn wide(w: f32, h: f32) -> Self {
        let r = (0.35 * h).min(0.20 * w);
        Self {
            x: (0.27 * w).max(1.3 * r),
            y: 0.55 * h,
            r,
        }
    }

    /// Smaller, beside the set-up list; `None` when the window has no room for both.
    fn aside(w: f32, h: f32) -> Option<Self> {
        let r = (0.26 * h).min(0.15 * w);
        // The ring and the list are centred as one in a wide window.
        let left = ((w - 2.35 * r - LIST_W) / 2.0).max(M - 16.0);
        (w >= 960.0).then(|| Self {
            x: 1.35f32.mul_add(r, left),
            y: 0.5 * h,
            r,
        })
    }

    /// The sun's centre and radius.
    fn sun(self) -> (f32, f32, f32) {
        let a = REST.to_radians();
        (
            (0.13 * self.r).mul_add(-a.cos(), self.x),
            (0.13 * self.r).mul_add(-a.sin(), self.y),
            0.56 * self.r,
        )
    }

    /// Beside a list, at its right; `None` when the list needs the room.
    fn beside_list(w: f32, h: f32) -> Option<Self> {
        let r = (0.26 * h).min(0.15 * w);
        let left = Self::list_left(w, h);
        (w >= 1100.0).then_some(Self {
            x: left + LIST_W + 72.0 + r,
            y: 0.5 * h,
            r,
        })
    }

    /// A list and its ring are centred as one in a wide window.
    fn list_left(w: f32, h: f32) -> f32 {
        let r = (0.26 * h).min(0.15 * w);
        ((w - LIST_W - 72.0 - 2.0 * r) / 2.0).max(M)
    }

    const fn text_left(self) -> f32 {
        1.35f32.mul_add(self.r, self.x)
    }
}

/// How much a window of `w` x `h` points enlarges the design.
pub fn zoom(w: f32, h: f32, text: f32) -> f32 {
    (w / 1280.0).min(h / 720.0).max(1.0) * text
}

fn focus_ring(g: &mut Gfx, r: &Rect, radius: f32) {
    let o = Rect::new(r.l - 4.5, r.t - 4.5, r.r + 4.5, r.b + 4.5);
    g.round_stroke(&o, radius + 4.5, col::CREAM, 3.0);
}

fn tick(g: &mut Gfx, x: f32, y: f32) {
    g.line(x - 6.0, y, x - 2.0, y + 5.0, col::CREAM, 2.5);
    g.line(x - 2.5, y + 5.0, x + 7.0, y - 5.0, col::CREAM, 2.5);
}

impl App {
    fn ring(&self) -> Ring {
        Ring::wide(self.g.width(), self.g.height())
    }

    /// The part of the window the flowing items scroll in.
    pub fn viewport(&self) -> Rect {
        let (w, h) = (self.g.width(), self.g.height());
        let bottom = h - FOOTER_H;
        match self.scr.look {
            Look::Home => {
                let l = self.ring().text_left();
                Rect::new(l, 88.0, (w - M).min(l + 560.0), bottom)
            }
            Look::Setup => {
                let l = Ring::aside(w, h).map_or(M, |r| r.text_left() + 16.0);
                Rect::new(l, 104.0, (w - M).min(l + LIST_W), bottom)
            }
            Look::List => {
                let l = Ring::list_left(w, h);
                Rect::new(l, 104.0, (w - M).min(l + LIST_W), bottom)
            }
        }
    }

    fn item_height(g: &mut Gfx, i: &Item, width: f32) -> f32 {
        match i.kind {
            Kind::Text => g.text_height(&i.label, i.font, width),
            Kind::Header => 44.0,
            Kind::Bar => 8.0,
            Kind::Option => 48.0,
            Kind::Pill => PILL_H,
            Kind::Step => {
                if i.sub.is_empty() {
                    40.0
                } else {
                    24.0 + 8.0 + g.text_height(&i.sub, Font::NOTE, width - 48.0)
                }
            }
            Kind::Button if i.sub.is_empty() => 48.0,
            Kind::Button => 34.0 + g.text_height(&i.sub, Font::NOTE, width - 32.0) + 10.0,
        }
    }

    pub fn layout(&mut self) {
        let vp = self.viewport();
        let mut items = std::mem::take(&mut self.scr.items);
        let (w, look) = (self.g.width(), self.scr.look);
        let ring = self.ring();
        let g = &mut self.g;
        // The top right, from the right edge in.
        let mut x = w - M;
        for i in items.iter_mut().filter(|i| i.place == Place::Nav).rev() {
            let tw = g.text_width(&i.label, Font::ROW) + 24.0;
            i.rc = Rect::new(x - tw, 28.0, x, 68.0);
            x -= tw + 8.0;
        }
        for i in items.iter_mut().filter(|i| i.place == Place::Sun) {
            let (sx, sy, sr) = ring.sun();
            i.rc = Rect::new(sx - sr, sy - sr, sx + sr, sy + sr);
        }
        // The column: pills side by side while they fit, everything else on its own line.
        let mut y = 0.0;
        let mut row_right: Option<f32> = None;
        let mut after_text = false;
        for i in items.iter_mut().filter(|i| i.place == Place::Flow) {
            let left = vp.l + i.indent;
            let h = Self::item_height(g, i, vp.r - left);
            if i.kind == Kind::Pill {
                let pw = g.text_width(&i.label, Font::ROW) + 48.0;
                if let Some(r) = row_right
                    && !i.breaks
                    && r + 16.0 + pw <= vp.r
                {
                    i.rc = Rect::new(r + 16.0, y - PILL_H, r + 16.0 + pw, y);
                } else {
                    if row_right.is_some() {
                        y += 12.0;
                    }
                    y += i.gap;
                    i.rc = Rect::new(left, y, left + pw, y + h);
                    y += h;
                }
                row_right = Some(i.rc.r);
                after_text = false;
                continue;
            }
            if row_right.take().is_some() {
                y += 12.0;
            }
            // Room between a paragraph and the first row under it.
            if after_text && matches!(i.kind, Kind::Button | Kind::Option) {
                y += 10.0;
            }
            after_text = i.kind == Kind::Text;
            y += i.gap;
            i.rc = Rect::new(left, y, vp.r, y + h);
            y += h + match i.kind {
                Kind::Text => 8.0,
                Kind::Bar => 12.0,
                _ => 4.0,
            };
        }
        let content = y;
        // Home's column is centred on the ring while it fits.
        let top = if look == Look::Home && content < vp.h() {
            (ring.y - content / 2.0).clamp(vp.t, vp.b - content)
        } else {
            vp.t
        };
        // Keep the focused item in view, where the list is going rather than where it is.
        if self.follow_focus
            && let Some(f) = usize::try_from(self.focus).ok().and_then(|f| items.get(f))
            && f.place == Place::Flow
        {
            let first = !items
                .iter()
                .take(self.focus as usize)
                .any(|i| i.place == Place::Flow && i.focusable());
            let last = !items
                .iter()
                .skip(self.focus as usize + 1)
                .any(|i| i.place == Place::Flow && i.focusable());
            // The first one shows what is above it too, and the last one what is below.
            let t = if first { 0.0 } else { f.rc.t - 40.0 };
            let b = if last { content } else { f.rc.b + 24.0 };
            if b - self.scroll_to > vp.h() {
                self.scroll_to = b - vp.h();
            }
            if t < self.scroll_to {
                self.scroll_to = t;
            }
        }
        self.scroll_to = self.scroll_to.clamp(0.0, (content - vp.h() + 8.0).max(0.0));
        self.scroll = self.scroll.clamp(0.0, (content - vp.h() + 8.0).max(0.0));
        let dy = top - self.scroll;
        for i in items.iter_mut().filter(|i| i.place == Place::Flow) {
            i.rc.t += dy;
            i.rc.b += dy;
        }
        self.content_h = content;
        self.scr.items = items;
    }

    /// Item `i` can be seen and clicked where it is.
    pub fn in_view(&self, i: &Item) -> bool {
        let vp = self.viewport();
        i.place != Place::Flow || (i.rc.t >= vp.t - 8.0 && i.rc.b <= vp.b + 8.0)
    }

    pub fn draw_frame(&mut self) {
        self.layout();
        let (w, h) = (self.g.width(), self.g.height());
        let working = self.ov.ty == OvType::Progress && self.ov.work;
        let ring = match self.scr.look {
            Look::Home => Some(self.ring()),
            _ if working => Some(self.ring()),
            Look::Setup => Ring::aside(w, h),
            Look::List => Ring::beside_list(w, h),
        };
        // The glow sits behind the ring; a plain list has it off the right edge.
        let glow = ring.unwrap_or(Ring {
            x: w,
            y: 0.5 * h,
            r: 0.3 * h,
        });
        self.g
            .backdrop(glow.x, glow.y, glow.r * 2.6, col::TEAL, col::NIGHT);
        if working {
            self.draw_working();
            self.draw_hints();
            return;
        }
        // The list first: what it leaves outside its edges is put back before the rest is drawn.
        self.draw_items();
        self.draw_title();
        if let Some(r) = ring {
            self.draw_ring(r);
        }
        self.draw_fixed();
        self.draw_hints();
        self.draw_dialog();
    }

    /// The name and emblem on Home; the screen's title elsewhere.
    fn draw_title(&mut self) {
        let g = &mut self.g;
        if self.scr.look == Look::Home {
            let ring = Ring {
                x: M + 14.0,
                y: 48.0,
                r: 11.0,
            };
            // The emblem, small: at this size only the ring, the sun and a dot of a ship.
            g.arc(ring.x, ring.y, 13.0, REST + 25.0, 310.0, col::CREAM, 3.0);
            g.disc(ring.x - 3.0, ring.y + 3.0, 5.0, col::CREAM);
            g.ship(ring.x + 10.5, ring.y - 8.0, 0.05, 52.0, col::CREAM);
            g.text(
                "Aphelion",
                &Rect::new(M + 40.0, 28.0, M + 240.0, 68.0),
                Font::ROW,
                col::CREAM,
                Align::Left,
                false,
                true,
            );
            return;
        }
        let l = self.viewport().l;
        let g = &mut self.g;
        g.text(
            &self.scr.title,
            &Rect::new(l, 36.0, g.width() - M, 88.0),
            Font::TITLE,
            col::CREAM,
            Align::Left,
            false,
            true,
        );
    }

    /// The ring at `self.shown` (0 to 1, eased towards where it is going), with its sun.
    fn draw_ring(&mut self, ring: Ring) {
        let at = self.shown;
        let g = &mut self.g;
        let whole = 360.0 - 2.0 * GAP;
        // The ship flies anticlockwise from its resting place; what it has passed is closed.
        let ship = 360.0f32.mul_add(-at, REST);
        g.arc(
            ring.x,
            ring.y,
            ring.r,
            REST + GAP,
            360.0f32.mul_add(1.0 - at, -2.0 * GAP),
            with_alpha(col::MIST, 0.28),
            0.055 * ring.r,
        );
        let done = 360.0f32.mul_add(at, -2.0 * GAP).max(0.0);
        g.arc(
            ring.x,
            ring.y,
            ring.r,
            ship + GAP,
            if at >= 1.0 { whole } else { done },
            col::CREAM,
            0.055 * ring.r,
        );
        let a = ship.to_radians();
        let (x, y) = (
            ring.r.mul_add(a.cos(), ring.x),
            ring.r.mul_add(a.sin(), ring.y),
        );
        // Nose along the ring, anticlockwise.
        g.ship(x, y, 0.000_92 * ring.r, ship, col::CREAM);
        let working = self.ov.ty == OvType::Progress && self.ov.work;
        if self.scr.look != Look::Home && !working {
            let words = self.scr.sun.clone();
            self.draw_sun(ring, &words, col::TEAL, col::CREAM, false);
        }
    }

    fn draw_sun(&mut self, ring: Ring, words: &str, fill: u32, ink: u32, focus: bool) {
        let (x, y, r) = ring.sun();
        let g = &mut self.g;
        g.disc(x, y, r, fill);
        if focus {
            g.circle(x, y, r + 4.5, col::CREAM, 3.0);
        }
        let lines = words.lines().count().max(1) as f32;
        // As big as fits: 0.8 of the radius high for one line, 1.55 of it wide.
        let mut size = (0.72 * r).max(56.0).min(0.8 * r) / if lines > 1.0 { 1.45 } else { 1.0 };
        let wide = g.text_width(words, Font::sun(size));
        if wide > 1.55 * r {
            size *= 1.55 * r / wide;
        }
        g.text(
            words,
            &Rect::new(x - r, y - r, x + r, y + r),
            Font::sun(size),
            ink,
            Align::Center,
            false,
            true,
        );
    }

    /// The items that stay in their place: the sun, and the buttons in the top right.
    fn draw_fixed(&mut self) {
        let ring = self.ring();
        let items = std::mem::take(&mut self.scr.items);
        let focus = usize::try_from(self.focus).ok();
        let quiet = self.ov.ty != OvType::None;
        for (n, i) in items.iter().enumerate() {
            let f = focus == Some(n) && !quiet;
            match i.place {
                Place::Sun => {
                    let (fill, ink) = if i.enabled {
                        (col::AMBER, col::NIGHT)
                    } else {
                        (col::TEAL, col::CREAM)
                    };
                    self.draw_sun(ring, &i.label, fill, ink, f);
                }
                Place::Nav => {
                    if f {
                        self.g.round_fill(&i.rc, 12.0, col::TEAL);
                        focus_ring(&mut self.g, &i.rc, 12.0);
                    }
                    self.g.text(
                        &i.label,
                        &i.rc,
                        Font::ROW,
                        if f { col::CREAM } else { col::MIST },
                        Align::Center,
                        false,
                        true,
                    );
                }
                Place::Flow => {}
            }
        }
        self.scr.items = items;
    }

    /// The column, cut off at its top and bottom edges.
    fn draw_items(&mut self) {
        let vp = self.viewport();
        let items = std::mem::take(&mut self.scr.items);
        let focus = usize::try_from(self.focus).ok();
        let quiet = self.ov.ty != OvType::None;
        let edge = Rect::new(vp.l - 20.0, vp.t - 8.0, vp.r + 20.0, vp.b + 4.0);
        self.g.clip(Some(&edge));
        for (n, i) in items.iter().enumerate() {
            if i.place == Place::Flow && i.rc.b > vp.t - 20.0 && i.rc.t < vp.b + 20.0 {
                self.draw_item(i, focus == Some(n) && !quiet);
            }
        }
        self.g.clip(None);
        self.scr.items = items;
        // More below or above: a short bar at the right edge says where this is.
        if self.content_h > vp.h() + 1.0 {
            // A plate can reach past the edges: put the glow back there.
            let h = self.g.height();
            self.g.uncover(&Rect::new(edge.l, 0.0, edge.r, edge.t));
            self.g.uncover(&Rect::new(edge.l, edge.b, edge.r, h));
            let x = vp.r + 20.0;
            let len = (vp.h() * vp.h() / self.content_h).max(32.0);
            let t = (vp.h() - len).mul_add(self.scroll / (self.content_h - vp.h() + 8.0), vp.t);
            self.g.round_fill(
                &Rect::new(x, t, x + 4.0, t + len),
                2.0,
                with_alpha(col::MIST, 0.5),
            );
        }
    }

    fn draw_item(&mut self, i: &Item, f: bool) {
        let g = &mut self.g;
        let r = &i.rc;
        let ink = if i.enabled {
            col::CREAM
        } else {
            with_alpha(col::MIST, 0.6)
        };
        match i.kind {
            Kind::Text => {
                g.text(&i.label, r, i.font, i.color, Align::Left, true, false);
                return;
            }
            Kind::Header => {
                let b = Rect::new(r.l, r.t, r.r, r.b - 8.0);
                g.text(&i.label, &b, Font::ROW, col::MIST, Align::Left, false, true);
                return;
            }
            Kind::Pill => {
                let (fill, ink) = if i.accent && i.enabled {
                    (col::AMBER, col::NIGHT)
                } else {
                    (col::SHELF, ink)
                };
                g.round_fill(r, 24.0, fill);
                if !i.accent {
                    g.round_stroke(r, 24.0, with_alpha(col::MIST, 0.4), 1.5);
                }
                if f {
                    focus_ring(g, r, 24.0);
                }
                g.text(&i.label, r, Font::ROW, ink, Align::Center, false, true);
                return;
            }
            Kind::Step => {
                self.draw_step(i, f);
                return;
            }
            Kind::Bar => {
                g.round_fill(r, 4.0, with_alpha(col::MIST, 0.28));
                let end = (r.w() * i.at.clamp(0.0, 1.0)).max(8.0);
                g.round_fill(&Rect::new(r.l, r.t, r.l + end, r.b), 4.0, col::AMBER);
                return;
            }
            Kind::Button | Kind::Option => {}
        }
        let plate = Rect::new(r.l - 12.0, r.t, r.r, r.b);
        if f {
            g.round_fill(&plate, 12.0, col::TEAL);
            focus_ring(
                g,
                &Rect::new(plate.l + 3.0, plate.t + 3.0, plate.r - 3.0, plate.b - 3.0),
                9.0,
            );
        }
        if i.kind == Kind::Option {
            let vw = (r.w() * 0.55).min(g.text_width(&i.sub, Font::BODY) + 56.0);
            g.text(
                &i.label,
                &Rect::new(r.l + 4.0, r.t, r.r - vw - 16.0, r.b),
                Font::ROW,
                ink,
                Align::Left,
                false,
                true,
            );
            let v = Rect::new(r.r - vw, r.t, r.r - 16.0, r.b);
            if f && i.enabled {
                let y = f32::midpoint(r.t, r.b);
                for (x, d) in [(v.l + 6.0, -5.0), (v.r - 6.0, 5.0)] {
                    g.line(x - d, y - 5.0, x, y, col::CREAM, 2.5);
                    g.line(x, y, x - d, y + 5.0, col::CREAM, 2.5);
                }
            }
            g.text(
                &i.sub,
                &Rect::new(v.l + 20.0, v.t, v.r - 20.0, v.b),
                Font::BODY,
                if f { col::CREAM } else { col::MIST },
                Align::Center,
                false,
                true,
            );
            return;
        }
        let name = if i.sub.is_empty() {
            Rect::new(r.l + 4.0, r.t, r.r - 16.0, r.b)
        } else {
            Rect::new(r.l + 4.0, r.t + 6.0, r.r - 16.0, r.t + 34.0)
        };
        g.text(&i.label, &name, Font::ROW, ink, Align::Left, false, true);
        if !i.sub.is_empty() {
            g.text(
                &i.sub,
                &Rect::new(r.l + 4.0, r.t + 34.0, r.r - 28.0, r.b),
                Font::NOTE,
                if i.enabled { col::MIST } else { ink },
                Align::Left,
                true,
                false,
            );
        }
    }

    /// A set-up step's line: its mark, its name and what was found.
    fn draw_step(&mut self, i: &Item, f: bool) {
        let g = &mut self.g;
        let r = &i.rc;
        let plate = Rect::new(r.l - 8.0, r.t, r.r, r.b);
        if f {
            g.round_fill(&plate, 12.0, col::TEAL);
            focus_ring(
                g,
                &Rect::new(plate.l + 3.0, plate.t + 3.0, plate.r - 3.0, plate.b - 3.0),
                9.0,
            );
        }
        let (x, y) = (r.l + 14.0, r.t + 20.0);
        match i.mark {
            super::Mark::Done => tick(g, x, y),
            super::Mark::Wrong => {
                g.circle(x, y, 11.0, col::CORAL, 2.0);
                g.line(x, y - 6.0, x, y + 1.5, col::CORAL, 2.5);
                g.disc(x, y + 5.5, 1.6, col::CORAL);
            }
            super::Mark::Next => {
                g.circle(x, y, 11.0, col::CREAM, 2.0);
                g.disc(x, y, 4.0, col::CREAM);
            }
            super::Mark::Later => g.circle(x, y, 11.0, with_alpha(col::MIST, 0.6), 2.0),
        }
        g.text(
            &i.label,
            &Rect::new(r.l + 40.0, r.t + 4.0, r.r - 8.0, r.t + 36.0),
            Font::ROW,
            if i.mark == super::Mark::Later {
                col::MIST
            } else {
                col::CREAM
            },
            Align::Left,
            false,
            true,
        );
        if !i.sub.is_empty() {
            g.text(
                &i.sub,
                &Rect::new(r.l + 40.0, r.t + 32.0, r.r - 8.0, r.b),
                Font::NOTE,
                if i.mark == super::Mark::Wrong {
                    col::CORAL
                } else {
                    col::MIST
                },
                Align::Left,
                true,
                false,
            );
        }
    }

    // ---- hints --------------------------------------------------------------------------------

    /// What the buttons do here, for the input used last. Back can be clicked.
    fn draw_hints(&mut self) {
        let y = self.g.height() - FOOTER_H / 2.0;
        let mut x = M;
        self.back_hint = Rect::default();
        x = self.hint(x, y, Hint::Select, "Select");
        let back = match self.ov.ty {
            OvType::None => self.scr.back.is_some(),
            OvType::Confirm => true,
            _ => false,
        };
        if back {
            let l = x;
            let r = self.hint(x, y, Hint::Back, "Back");
            self.back_hint = Rect::new(l - 8.0, y - 20.0, r - 16.0, y + 20.0);
        }
    }

    fn hint(&mut self, x: f32, cy: f32, which: Hint, text: &str) -> f32 {
        let pad = self.pad_used.then_some(self.pad).flatten();
        let g = &mut self.g;
        let r = 11.0;
        let mut right = x + 2.0 * r;
        let key = match (which, pad) {
            (Hint::Select, Some(PadFamily::PlayStation)) => {
                let (cx, d) = (x + r, 4.5);
                g.circle(cx, cy, r, col::MIST, 1.5);
                g.line(cx - d, cy - d, cx + d, cy + d, col::CREAM, 2.0);
                g.line(cx + d, cy - d, cx - d, cy + d, col::CREAM, 2.0);
                ""
            }
            (Hint::Back, Some(PadFamily::PlayStation)) => {
                g.circle(x + r, cy, r, col::MIST, 1.5);
                g.circle(x + r, cy, 5.0, col::CREAM, 2.0);
                ""
            }
            // Nintendo's bottom button is B, and the right one A.
            (Hint::Select, Some(PadFamily::Switch)) | (Hint::Back, Some(PadFamily::Xbox)) => "B",
            (Hint::Back, Some(PadFamily::Switch)) | (Hint::Select, Some(PadFamily::Xbox)) => "A",
            (Hint::Select, None) => "Enter",
            (Hint::Back, None) => "Esc",
        };
        if !key.is_empty() {
            let kw = (g.text_width(key, Font::NOTE) + 16.0).max(2.0 * r);
            let k = Rect::new(x, cy - 13.0, x + kw, cy + 13.0);
            g.round_stroke(
                &k,
                if kw > 26.0 { 6.0 } else { 13.0 },
                with_alpha(col::MIST, 0.6),
                1.5,
            );
            g.text(key, &k, Font::NOTE, col::CREAM, Align::Center, false, true);
            right = k.r;
        }
        let tw = g.text_width(text, Font::NOTE);
        g.text(
            text,
            &Rect::new(right + 8.0, cy - 13.0, right + 12.0 + tw, cy + 13.0),
            Font::NOTE,
            col::MIST,
            Align::Left,
            false,
            true,
        );
        right + 8.0 + tw + 32.0
    }

    // ---- dialogs and long jobs ----------------------------------------------------------------

    /// A long job: the ring with the ship at how far it is, and beside it what is happening.
    fn draw_working(&mut self) {
        let ring = self.ring();
        self.draw_ring(ring);
        let Some(v) = self.working.clone() else {
            return;
        };
        self.draw_sun(ring, &v.sun, col::AMBER, col::NIGHT, false);
        let l = ring.text_left();
        let right = (self.g.width() - M).min(l + 560.0);
        let w = right - l;
        let lines = [
            (self.ov.title.as_str(), Font::TITLE, col::CREAM, 8.0),
            (v.step.as_str(), Font::BODY, col::CREAM, 20.0),
            (v.left.as_str(), Font::BODY, col::MIST, 24.0),
            (self.ov.text.as_str(), Font::NOTE, col::MIST, 32.0),
        ];
        let details = if self.details { v.log.as_str() } else { "" };
        let g = &mut self.g;
        let mut h = PILL_H + 32.0;
        for (t, f, _, gap) in lines {
            h += g.text_height(t, f, w) + gap;
        }
        let dh = g.text_height(details, Font::NOTE, w).min(160.0);
        h += dh;
        let mut y = (ring.y - h / 2.0).clamp(88.0, (g.height() - FOOTER_H - h).max(88.0));
        for (n, (t, f, c, gap)) in lines.into_iter().enumerate() {
            let th = g.text_height(t, f, w);
            g.text(
                t,
                &Rect::new(l, y, right, y + th + 2.0),
                f,
                c,
                Align::Left,
                true,
                false,
            );
            y += th + gap;
            if n == 1 {
                g.round_fill(
                    &Rect::new(l, y, right, y + 8.0),
                    4.0,
                    with_alpha(col::MIST, 0.28),
                );
                if let Some(at) = v.at {
                    let end = (w * at).max(8.0);
                    g.round_fill(&Rect::new(l, y, l + end, y + 8.0), 4.0, col::AMBER);
                }
                y += 24.0;
            }
        }
        let labels = [
            if v.stopping { "Stopping" } else { "Stop" },
            if self.details {
                "Hide details"
            } else {
                "Details"
            },
        ];
        let mut x = l;
        for (k, label) in labels.into_iter().enumerate() {
            let bw = g.text_width(label, Font::ROW) + 48.0;
            let b = Rect::new(x, y, x + bw, y + PILL_H);
            self.ov.btn[k] = b;
            g.round_fill(&b, 24.0, col::SHELF);
            g.round_stroke(&b, 24.0, with_alpha(col::MIST, 0.4), 1.5);
            if self.ov.focus == k {
                focus_ring(g, &b, 24.0);
            }
            g.text(label, &b, Font::ROW, col::CREAM, Align::Center, false, true);
            x += bw + 16.0;
        }
        if dh > 0.0 {
            let t = y + PILL_H + 16.0;
            let r = Rect::new(l, t, right, (t + dh).min(g.height() - FOOTER_H));
            g.text(details, &r, Font::NOTE, col::MIST, Align::Left, true, false);
        }
    }

    fn draw_dialog(&mut self) {
        if self.ov.ty == OvType::None {
            return;
        }
        let (w, h) = (self.g.width(), self.g.height());
        self.g
            .fill(&Rect::new(0.0, 0.0, w, h), with_alpha(col::NIGHT, 0.75));
        let pw = (w - 64.0).min(640.0);
        let tw = pw - 64.0;
        let mut text = self.ov.text.clone();
        let mut at = None;
        let progress = self.ov.ty == OvType::Progress;
        let mut stopping = false;
        if progress && let Some(t) = &self.task {
            let (d, total) = t.p.get();
            stopping = t.p.cancelled();
            text = t.p.line();
            if total > 0 {
                text += "\n";
                text += &match t.p.unit() {
                    Unit::Count => format!("{d} of {total}"),
                    Unit::Permille => format!("{}%", d / 10),
                    Unit::Bytes => format!("{} of {}", format_size(d), format_size(total)),
                };
                at = Some((d as f64 / total as f64).min(1.0) as f32);
            }
        }
        let capture = self.ov.ty == OvType::Capture;
        if capture {
            text += &format!(
                "\n\nStops waiting in {} s. Circle (B) on a controller cancels.",
                self.capture_left()
            );
        }
        let g = &mut self.g;
        let th = g.text_height(&text, Font::BODY, tw).min(h - 260.0);
        let buttons = match self.ov.ty {
            OvType::Confirm => 2,
            OvType::Capture => 0,
            _ => 1,
        };
        let ph = 32.0
            + 48.0
            + th
            + if progress { 32.0 } else { 0.0 }
            + if capture { 0.0 } else { 24.0 + PILL_H }
            + 32.0;
        let (l, t) = ((w - pw) / 2.0, ((h - ph) / 2.0).max(16.0));
        let p = Rect::new(l, t, l + pw, t + ph);
        g.round_fill(&p, 24.0, col::SHELF);
        g.round_stroke(&p, 24.0, with_alpha(col::MIST, 0.3), 1.5);
        g.text(
            &self.ov.title,
            &Rect::new(p.l + 32.0, p.t + 24.0, p.r - 32.0, p.t + 72.0),
            Font::sun(30.0),
            col::CREAM,
            Align::Left,
            false,
            true,
        );
        let mut y = p.t + 80.0;
        g.text(
            &text,
            &Rect::new(p.l + 32.0, y, p.r - 32.0, y + th + 2.0),
            Font::BODY,
            col::MIST,
            Align::Left,
            true,
            false,
        );
        y += th + 24.0;
        if progress {
            let bar = Rect::new(p.l + 32.0, y - 8.0, p.r - 32.0, y);
            g.round_fill(&bar, 4.0, with_alpha(col::MIST, 0.28));
            if let Some(f) = at {
                let end = (bar.w() * f).max(8.0);
                g.round_fill(
                    &Rect::new(bar.l, bar.t, bar.l + end, bar.b),
                    4.0,
                    col::AMBER,
                );
            }
            y += 32.0;
        }
        let mut x = p.l + 32.0;
        for k in 0..buttons {
            let label = if progress {
                if stopping { "Stopping" } else { "Stop" }
            } else if k == 0 {
                self.ov.yes.as_str()
            } else {
                self.ov.no.as_str()
            };
            let bw = g.text_width(label, Font::ROW) + 56.0;
            let b = Rect::new(x, y, x + bw, y + PILL_H);
            self.ov.btn[k] = b;
            let main = k == 0 && !progress;
            let (fill, ink) = if main {
                (col::AMBER, col::NIGHT)
            } else {
                (col::SHELF, col::CREAM)
            };
            g.round_fill(&b, 24.0, fill);
            if !main {
                g.round_stroke(&b, 24.0, with_alpha(col::MIST, 0.4), 1.5);
            }
            if self.ov.ty != OvType::Confirm || self.ov.focus == k {
                focus_ring(g, &b, 24.0);
            }
            g.text(label, &b, Font::ROW, ink, Align::Center, false, true);
            x += bw + 16.0;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hint {
    Select,
    Back,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use std::time::Instant;

    /// A scrolled list ends at its edges: the title above it and the hints below are drawn on
    /// the glow, with nothing of a row that reaches past.
    #[test]
    fn a_scrolled_list_stays_in_its_place() {
        let t = std::env::temp_dir().join(format!("aph-edge-{}", std::process::id()));
        let s = Store::new(t.clone(), &crate::profile::ACIT);
        let mut a = App::new(Gfx::new(960.0, 600.0, 1.0), vec![s], 0);
        a.go(crate::app::settings_screen);
        // The first row has the focus, so its plate reaches past the edge as the list scrolls.
        // These are the pixels just above the list, at the top and part way down.
        let strip = |a: &mut App, scroll: f32| {
            a.follow_focus = false;
            a.scroll_to = scroll;
            a.scroll = scroll;
            a.draw_frame();
            let (vp, w) = (a.viewport(), a.g.pix.width() as usize);
            let y = vp.t as usize - 12;
            let (l, r) = ((y * w + vp.l as usize) * 4, (y * w + vp.r as usize) * 4);
            a.g.pix.data()[l..r].to_vec()
        };
        let top = strip(&mut a, 0.0);
        let mut crossed = 0;
        for scroll in [30.0, 60.0, 75.0, 90.0] {
            assert_eq!(strip(&mut a, scroll), top, "scrolled by {scroll}");
            let row = a.scr.items[a.focus as usize].rc;
            let y = a.viewport().t - 12.0;
            crossed += i32::from(row.t < y && row.b > y);
        }
        assert!(crossed > 0, "no row crossed the edge");
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// What a frame costs, for a change to the drawing:
    /// `cargo test --release -p aphelion-launcher-gui frame_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "prints times"]
    fn frame_cost() {
        let t = std::env::temp_dir().join(format!("aph-frame-{}", std::process::id()));
        for (w, h) in [(2560.0, 1440.0), (3840.0, 2160.0)] {
            let s = Store::new(t.clone(), &crate::profile::ACIT);
            let mut a = App::new(Gfx::new(w, h, 1.0), vec![s], 0);
            a.fit(w, h);
            for (name, f) in [
                ("home", crate::app::home as fn(&mut App)),
                ("set up", crate::app::setup_screen),
                ("settings", crate::app::settings_screen),
            ] {
                a.go(f);
                a.draw_frame();
                let mut ms: Vec<f64> = (0..40)
                    .map(|_| {
                        let t0 = Instant::now();
                        a.draw_frame();
                        t0.elapsed().as_secs_f64() * 1e3
                    })
                    .collect();
                ms.sort_by(f64::total_cmp);
                println!("{w}x{h} {name}: median {:.2} ms", ms[20]);
            }
            let mut out = vec![0; (w * h) as usize];
            let t0 = Instant::now();
            a.g.copy_to(&mut out);
            println!(
                "{w}x{h} to the window: {:.2} ms",
                t0.elapsed().as_secs_f64() * 1e3
            );
        }
        std::fs::remove_dir_all(&t).unwrap();
    }
}
