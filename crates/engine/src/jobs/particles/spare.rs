//! Drawing particles into a smaller, spare picture first: which one, and putting it on the main
//! picture afterwards, blurred if the settings ask for it. It saves the graphics chip work on
//! particles that cover much of the screen.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float;

use super::behind::{less, more, over, part, up};
use super::bounds::{View, by};
use super::commands::{Commands, SHARED, header};
use super::pack::cut_half;
use super::parent::{mul4, words};
use super::state::{ALPHA_FUNCTION, ALPHA_TEST, MATERIAL, SETTINGS};
use super::state::{BLEND, BLEND_EQUATION, BLEND_FACTORS, CONSTANT, SCISSOR, SPARE_PICTURE};
use super::state::{CULL_FACE, DEPTH_RANGE, DEPTH_TEST, DEPTH_WRITE, VIEWPORT, VIEWPORT_OFFSET};
use crate::jobs::fields::{from_int, from_uint, to_int, to_uint};
use crate::jobs::lanes::{Lanes, ONE, run};
use crate::jobs::spu_ops::W;

const TEXTURE: u32 = 0x1A00;
const TEXTURE_SIZE_3: u32 = 0x1840;
const VERTEX_ATTRIBUTE_FORMAT: u32 = 0x1740;
const VERTEX_ATTRIBUTE_OFFSET: u32 = 0x1680;
const VERTEX_CACHE: u32 = 0x1714;
const BEGIN_END: u32 = 0x1808;
const DRAW_ARRAYS: u32 = 0x1814;
const TEXTURE_CACHE: u32 = 0x1FD8;
const VERTEX_ATTRIBUTE_MASK: u32 = 0x1FF8;
const CLEAR: u32 = 0x1D94;

/// Each view's corners of what its particles cover, from -1 to 1 and with how far they are: of
/// those since the last settings, and of all since the spare picture was started.
const NEWEST: [u32; 2] = [0x2_09D0, 0x2_0A10];
const COVERED: [u32; 2] = [0x2_0A50, 0x2_0A90];
/// Which picture a view's last texture unit has the depth of (a byte), and those textures.
const DEPTH_OF: u32 = 0x2_1C70;
const DEPTHS: u32 = 0x1_F310;
/// The pictures as textures, and the small programs that put one on another.
const PICTURES: u32 = 0x1_F30C;
const PROGRAMS: u32 = 0x1_F314;
const PROGRAM_IN_USE: u32 = 0x1_E3C0;
/// The local store's copies of the textures the blur reads: the spare picture's, and the two
/// smaller pictures' it goes between.
const BLUR_TEXTURES: [u32; 3] = [0x2_2020, 0x2_2000, 0x2_1FE0];
/// A sort of blending each: how the particles go into the spare picture (its colour's equation
/// and factors and how the fog acts on it, and its alpha's factors), and how that goes on the
/// main one.
const INTO: u32 = 0x1_DB40;
const INTO_ALPHA: u32 = 0x1_DB00;
const ONTO: u32 = 0x1_DBB0;

const HALF: u32 = 0x3F00_0000;
const MINUS_HALF: u32 = 0xBF00_0000;
const TWO: u32 = 0x4000_0000;
const MINUS_TWO: u32 = 0xC000_0000;
const FOUR: u32 = 0x4080_0000;
/// 0.2.
const FIFTH: u32 = 0x3E4C_CCCC;
/// How far a material's own program can move the picture: 0.03 of it.
const MARGIN: u32 = 0x3CF5_C28F;
/// Added to a number, leaves it whole in the low bits.
const TO_WHOLE: u32 = 0x4B40_0000;
/// What to clear a picture with: its four colours, not its depth.
const COLOURS: u32 = 0xF0;

/// How often the settings have the spare picture blurred.
const fn passes(settings: u32) -> u32 {
    settings >> 24 & 7
}

/// A rectangle's corners: left, top, right and bottom.
type Corners = [u32; 4];

/// A rectangle in pixels: left, top, width and height.
type Pixels = [u32; 4];

/// What the blur leaves for putting the picture on the main one.
struct Blurred {
    place: Corners,
    texture: Corners,
    /// The pixels it wrote to, in both small pictures.
    wrote: Pixels,
    width: u32,
}

/// Whether `a` and `b` share a part of a line, each a start and a length.
const fn meet(a: [u32; 2], b: [u32; 2]) -> bool {
    a[0].wrapping_add(a[1]) > b[0] && b[0].wrapping_add(b[1]) > a[0]
}

impl Commands<'_, '_> {
    /// Which picture `settings` draw into first: 0 is as big as the main one, 2 the smallest
    /// (0xFA20).
    fn spare(&self, settings: u32) -> u32 {
        let kind = (settings & SPARE_PICTURE) >> 22;
        let shared = self.ls.w(SHARED).wrapping_add(4 * self.view());
        let near = self.ls.w(shared.wrapping_add(0x172C));
        // Drawn smaller when the frame is late.
        if self.ls.w(0x1_F770) == 0 && !over(0x3F33_3333, near) {
            kind.wrapping_sub(1)
        } else {
            kind.min(2)
        }
    }

    /// More was drawn with the same settings: takes in what it covers.
    pub(super) fn still_covered(&mut self) {
        let [low, high] = NEWEST.map(|a| a.wrapping_add(16 * self.view()));
        let [all_low, all_high] = COVERED.map(|a| a.wrapping_add(16 * self.view()));
        let (a, b) = (self.ls.q(all_low).0, self.ls.q(low).0);
        let least = [0, 1, 2, 3].map(|i| less(a[i], b[i]));
        let (a, b) = (self.ls.q(high).0, self.ls.q(all_high).0);
        let most = [0, 1, 2, 3].map(|i| if over(b[i], a[i]) { b[i] } else { a[i] });
        self.ls.set_q(all_low, Q(least));
        self.ls.set_q(all_high, Q(most));
        self.nothing_covered();
    }

    fn nothing_covered(&mut self) {
        let [low, high] = NEWEST.map(|a| a.wrapping_add(16 * self.view()));
        self.ls.set_q(low, Q([ONE; 4]));
        self.ls.set_q(high, Q([ONE | 1 << 31; 4]));
    }

    /// Starts drawing into the spare picture of `settings`: its depth, and the blending into it.
    pub(super) fn start_spare(&mut self, settings: u32) {
        let picture = self.spare(settings);
        for i in 0..2 {
            let by = 16 * self.view();
            let q = self.ls.q(NEWEST[i].wrapping_add(by));
            self.ls.set_q(COVERED[i].wrapping_add(by), q);
        }
        self.nothing_covered();
        self.room(156);
        let blurred = passes(settings) != 0;
        if blurred || settings & 0x2_0000 == 0 {
            self.depth_of(picture, picture);
        }
        let kind = settings >> 8 & 15;
        let [equation, from, to, fog] = self.ls.q(INTO + 16 * kind).0;
        let [alpha_from, alpha_to] = [0, 4].map(|i| self.ls.w(INTO_ALPHA + 8 * kind + i));
        let factors = [alpha_from << 16 | from, alpha_to << 16 | to];
        self.add(&[header(BLEND, 1), 1]);
        self.add(&[header(BLEND_EQUATION, 1), equation << 16 | equation]);
        self.add(&[header(BLEND_FACTORS, 2)]);
        self.add(&factors);
        // How much smaller it is than the main one, unless the blur makes up for it.
        let share = if blurred {
            ONE
        } else {
            self.share_of_main(picture)
        };
        self.fog(fog, share);
        self.picture(picture);
    }

    /// The last texture unit gets the depth of `picture`, as `named`.
    fn depth_of(&mut self, picture: u32, named: u32) {
        let at = self.ls.w(DEPTHS).wrapping_add(picture << 5);
        self.texture_words(15, at);
        self.set_byte(DEPTH_OF.wrapping_add(self.view()), named);
    }

    /// Back to drawing into the main picture (0x10C48).
    fn main_picture(&mut self) {
        self.picture(9);
        self.room(112);
        self.add(&[header(TEXTURE_CACHE, 1), 1]);
        self.depth_of(9, 9);
    }

    /// Texture `unit`'s eight words at `at`, with room made for them already.
    fn texture_words(&mut self, unit: u32, at: u32) {
        let w: [u32; 8] = std::array::from_fn(|i| self.ls.w(at.wrapping_add(4 * i as u32)));
        self.add(&[header(TEXTURE + 32 * unit, 7)]);
        self.add(&w[..7]);
        self.add(&[header(TEXTURE_SIZE_3 + 4 * unit, 1), w[7]]);
    }

    /// Uses one of the small programs, which the local store has (0xEE10).
    fn small_program(&mut self, program: u32) {
        let in_use = PROGRAM_IN_USE.wrapping_add(4 * self.view());
        self.ls.set_w(in_use, program);
        let from = self.ls.w(PROGRAMS).wrapping_add(program << 6);
        let w: [u32; 16] = std::array::from_fn(|i| self.ls.w(from.wrapping_add(4 * i as u32)));
        self.add(&w);
    }

    /// Uses material `material`'s program, with what it needs: a point of the world on the
    /// screen, the object's own numbers and four textures (0x124D0).
    fn material_program(&mut self, material: u32) {
        if material <= 5 {
            self.room(128);
            self.small_program(material);
            return;
        }
        self.load_program(material);
        self.room(264);
        let v = View::now(self.ls);
        let at = self.ls.q(0x1_FC40).0;
        let [x, y, far] = run!(self.fpu, |o| point_on_screen(o, &v, at));
        let shared = self.ls.w(SHARED);
        let time = self.ls.w(shared.wrapping_add(5924));
        let time = self.fpu.fm(time, self.ls.w(0x2_1440));
        let view = self.view();
        let own = self.ls.q(0x2_1EB0_u32.wrapping_add(16 * view)).0;
        self.add(&[header(CONSTANT, 9), 46, x, y, far, time]);
        self.add(&own);
        let textures = 0x2_1CB0_u32.wrapping_add(128 * view);
        for i in 0..3 {
            self.texture_words(1 + i, textures.wrapping_add(32 * i));
        }
        let last = textures.wrapping_add(96);
        let w = self.ls.w(last.wrapping_add(8));
        self.ls.set_w(last.wrapping_add(8), w & !0x00F0_0000);
        self.texture_words(4, last);
    }

    /// Clears `[left, top, width, height]` of the picture.
    fn clear(&mut self, [x, y, w, h]: Pixels) {
        self.add(&[header(SCISSOR, 2), w << 16 | x, h << 16 | y]);
        self.add(&[header(CLEAR, 1), COLOURS]);
    }

    /// Draws the four corners.
    fn four(&mut self) {
        self.add(&[0x4000_0000 | header(VERTEX_CACHE, 3), 0, 0, 0]);
        self.add(&[header(BEGIN_END, 1), 8]);
        self.add(&[header(DRAW_ARRAYS, 1), 0x0300_0000]);
        self.add(&[header(BEGIN_END, 1), 0]);
    }

    /// Four corners' places and where they are in the texture, for the chip to read: where they
    /// are in main memory.
    fn corners(&mut self, place: Corners, texture: Corners) -> u32 {
        let (here, there) = self.take(32);
        for (i, c) in (0..).zip([place, texture]) {
            let [left, top, right, bottom] = c.map(cut_half);
            let two = |x: u32, y: u32| x << 16 | y;
            let q = [
                two(left, top),
                two(left, bottom),
                two(right, bottom),
                two(right, top),
            ];
            self.ls.set_q(here.wrapping_add(16 * i), Q(q));
        }
        there
    }

    fn use_corners(&mut self, at: u32) {
        for (slot, by) in [(0, 0), (5, 16)] {
            let at = self.seen(at.wrapping_add(by));
            self.add(&[header(VERTEX_ATTRIBUTE_OFFSET + 4 * slot, 1), at]);
        }
    }

    /// The view's part of a picture `width` by `height` in pixels, and as shares: left, top,
    /// width and height.
    fn own_part(&self, [width, height]: [u32; 2]) -> (Pixels, [u32; 4]) {
        let at = self
            .ls
            .w(SHARED)
            .wrapping_add(176 * self.view())
            .wrapping_add(0x480 + 0x90);
        let share = [0, 4, 16, 20].map(|i| self.ls.w(at.wrapping_add(i)));
        let size = [width, height, width, height];
        let f = self.fpu;
        let pixels = [0, 1, 2, 3].map(|i| to_uint(f.fm(size[i], share[i]), 0));
        (pixels, share)
    }

    fn size_of(&self, picture: u32) -> [u32; 2] {
        let at = self.picture_at(picture);
        [4, 8].map(|i| self.ls.w(at.wrapping_add(i)) >> 16)
    }

    /// Puts the spare picture of `settings` on the main one, where the particles covered it, and
    /// clears it for the next ones (0x12D18).
    pub(super) fn onto_main(&mut self, settings: u32) {
        let view = self.view();
        self.ls.set_w(SETTINGS.wrapping_add(4 * view), 0);
        let picture = self.spare(settings);
        let material = self.ls.w(MATERIAL.wrapping_add(4 * view));
        let f = self.fpu;
        let [mut low, mut high] = COVERED.map(|a| self.ls.q(a.wrapping_add(16 * view)).0);
        if material > 5 {
            low = low.map(|x| f.fs(x, MARGIN));
            high = high.map(|x| f.fa(x, MARGIN));
        }
        let minus_one = ONE | 1 << 31;
        let least = [minus_one, minus_one, 0, 0];
        let high = high.map(|x| less(x, ONE));
        let low = [0, 1, 2, 3].map(|i| {
            if over(low[i], least[i]) {
                low[i]
            } else {
                least[i]
            }
        });
        if !(over(high[0], low[0]) && over(high[1], low[1])) {
            self.main_picture();
            return;
        }

        // Where that is in the picture: as shares of it, then in pixels.
        let size = self.size_of(picture).map(from_uint);
        let (whole, [x, y, w, h]) = self.own_part(size);
        let along = |a: u32, by: u32, half: u32| f.fm(f.fa(a, by), half);
        let left = f.fma(along(low[0], ONE, HALF), w, x);
        let right = f.fma(along(high[0], ONE, HALF), w, x);
        let top = f.fma(along(high[1], minus_one, MINUS_HALF), h, y);
        let bottom = f.fma(along(low[1], minus_one, MINUS_HALF), h, y);
        let from = [f.fm(left, size[0]), f.fm(top, size[1])];
        let across = f.fm(f.fs(right, left), size[0]);
        let down = f.fm(f.fs(bottom, top), size[1]);
        let covered = [self.down(from[0]), self.down(from[1]), up(across), up(down)];

        self.room(120);
        self.add(&[header(TEXTURE_CACHE, 1), 1]);
        self.add(&[header(DEPTH_TEST, 1), 0]);
        self.add(&[header(DEPTH_WRITE, 1), 0]);
        self.add(&[header(CULL_FACE, 1), 0]);
        self.add(&[header(VERTEX_ATTRIBUTE_MASK, 1), 0x200]);
        // Two halves each.
        self.add(&[header(VERTEX_ATTRIBUTE_FORMAT, 1), 0x423]);
        self.add(&[header(VERTEX_ATTRIBUTE_FORMAT + 20, 1), 0x423]);
        let corners = [left, top, right, bottom];
        let blurred = (passes(settings) != 0).then(|| {
            let to = [right, bottom];
            self.blur(picture, passes(settings), size, [from, to], covered)
        });
        let (place, shares) = blurred.as_ref().map_or_else(
            || {
                let width = f.fa(low[0], f.fs(high[0], low[0]));
                let height = f.fa(high[1], f.fs(low[1], high[1]));
                ([low[0], high[1], width, height], corners)
            },
            |b| (b.place, b.texture),
        );

        self.main_picture();
        let at = self.corners(place, shares);
        self.material_program(material);
        self.room(240);
        self.add(&[header(DEPTH_TEST, 1), 1]);
        // Fades what's near the eye.
        let far = low[2];
        let fade = f.fm(f.fma(far, far, f.fm(far, FOUR)), FIFTH);
        self.add(&[header(CONSTANT, 5), 58, more(fade, FIFTH), 0, 0, 0]);
        self.add(&[header(BLEND, 1), 1]);
        self.add(&[header(ALPHA_TEST, 1), 1]);
        self.add(&[header(ALPHA_FUNCTION, 2), 0x206, 1]);
        let kind = ONTO + 12 * (settings >> 8 & 15);
        let [equation, from, to] = [0, 4, 8].map(|i| self.ls.w(kind + i));
        self.add(&[header(BLEND_EQUATION, 1), equation | 0x8006_0000]);
        let alpha_from = u32::from(settings & 0x3000 == 0);
        let alpha_to = if settings & 0x1000 == 0 { 1 } else { 0x303 };
        self.add(&[header(BLEND_FACTORS, 2)]);
        self.add(&[alpha_from << 16 | from, alpha_to << 16 | to]);
        let last = picture + if blurred.is_some() { 3 } else { 0 };
        self.texture_words(0, self.ls.w(PICTURES).wrapping_add(last << 5));
        self.use_corners(at);
        self.four();
        self.picture(picture);
        self.room(136);
        self.clear(covered);
        if let Some(b) = blurred {
            self.clear_rest(&b, covered);
        }
        let [x, y, w, h] = whole;
        self.add(&[header(SCISSOR, 2), w << 16 | x, h << 16 | y]);
    }

    /// The whole number under `x`.
    fn down(&self, x: u32) -> u32 {
        self.fpu.fa(x, TO_WHOLE).wrapping_sub(TO_WHOLE)
    }

    /// Clears what the blur wrote to, in both small pictures, but for what's clear already.
    fn clear_rest(&mut self, b: &Blurred, [x, y, w, h]: Pixels) {
        let ([left, top, width, height], to) = (b.wrote, [x.wrapping_add(w), y.wrapping_add(h)]);
        let over = |a: u32, b: u32| a.cast_signed() > b.cast_signed();
        let (from, tall) = (top >> 1, (height >> 1).wrapping_add(1));
        let end = from.wrapping_add(tall);
        for left in [left, left.wrapping_add(b.width)] {
            let right = left.wrapping_add(width);
            let inside_y = !over(y, from) && !over(end, to[1]);
            let inside_x = !over(x, left) && !over(right, to[0]);
            let start = if over(to[0], left) && !over(x, left) && inside_y {
                to[0]
            } else {
                left
            };
            let stop = if over(right, x) && !over(right, to[0]) && inside_y {
                x
            } else {
                right
            };
            let last = if inside_x && over(end, y) && !over(end, to[1]) {
                y
            } else {
                end
            };
            let (wide, high) = (stop.wrapping_sub(start), last.wrapping_sub(from));
            if over(wide, 0) && over(high, 0) {
                self.clear([start, from, wide, high]);
            }
        }
    }

    /// Blurs the part of `picture` from `from`, in pixels, to `to`, a share of its `size`,
    /// `passes` times: half as big, back and forth between two small pictures.
    fn blur(
        &mut self,
        picture: u32,
        passes: u32,
        size: [u32; 2],
        [from, to]: [[u32; 2]; 2],
        covered: Pixels,
    ) -> Blurred {
        let textures = self.ls.w(PICTURES).wrapping_add(picture << 5);
        for (i, at) in (0..).zip(BLUR_TEXTURES) {
            for j in 0..2 {
                let q = self.ls.q(textures.wrapping_add(96 * i + 16 * j));
                self.ls.set_q(at + 16 * j, q);
            }
            let w = self.ls.w(at + 4);
            self.ls.set_w(at + 4, w | 0x4000);
        }

        // Each pass reaches four pixels further, and the small pictures' edges two of the big one's.
        let f = self.fpu;
        let reach = from_uint(passes << 2);
        let half = size.map(|x| f.fm(x, HALF));
        let within = |x: u32, most: u32| {
            let x = from_int(x);
            let x = if over(x, most) { most } else { x };
            if over(x, 0) { x } else { 0 }
        };
        let (mut big, mut small) = ([0; 4], [0; 4]);
        for i in 0..2 {
            let low = f.fs(from[i], reach);
            big[i] = within(self.down(f.fs(low, TWO)), size[i]);
            small[i] = within(self.down(f.fm(low, HALF)), half[i]);
            let high = f.fma(to[i], size[i], reach);
            big[2 + i] = within(up(f.fa(high, TWO)), size[i]);
            small[2 + i] = within(up(f.fm(high, HALF)), half[i]);
        }
        let (_, [x, y, w, h]) = self.own_part(size);
        let shares = |c: Corners, size: [u32; 2]| [0, 1, 2, 3].map(|i| part(f, c[i], size[i & 1]));
        let place = |c: Corners| {
            let along = |a: u32, from: u32, size: u32| part(f, f.fs(a, from), size);
            let across = |a: u32| {
                let a = along(a, x, w);
                f.fs(f.fa(a, a), ONE)
            };
            let down = |a: u32| f.fma(along(a, y, h), MINUS_TWO, ONE);
            [across(c[0]), down(c[1]), across(c[2]), down(c[3])]
        };
        let squared = |[left, top, right, bottom]: Corners| {
            let right = f.fa(left, f.fs(right, left));
            [left, top, right, f.fa(top, f.fs(bottom, top))]
        };
        let texture = shares(small, half);
        let (on_big, on_small) = (place(shares(big, size)), place(texture));
        let (on_big, on_small) = (squared(on_big), squared(on_small));
        let first = self.corners(on_big, big);
        let rest = self.corners(on_small, small);

        // The same in pixels, with three more round it.
        let to_pixels = self.size_of(picture + 3);
        let from = [0, 1].map(|i| {
            let x = to_int(small[i], 0).wrapping_sub(3);
            if x.cast_signed() < 0 { 0 } else { x }
        });
        let [wide, high] = [0, 1].map(|i| {
            let size = to_uint(f.fs(small[2 + i], small[i]), 0).wrapping_add(6);
            size.min(to_pixels[i].wrapping_sub(from[i]))
        });
        let wrote = [from[0], from[1], wide, high];

        self.room(460);
        self.small_program(0);
        self.texture_words(0, BLUR_TEXTURES[0]);
        self.surface(picture + 3);
        let [columns, rows] = self.viewport(to_pixels.map(from_uint), ONE);
        // The materials with their own program may read past what was blurred.
        let material = self.ls.w(MATERIAL.wrapping_add(4 * self.view()));
        if (6..38).contains(&material) {
            self.clear([0, 0, to_pixels[0], to_pixels[1]]);
        } else {
            self.clear(wrote);
        }
        self.add(&[header(SCISSOR, 2), columns, rows]);
        self.add(&[header(ALPHA_TEST, 1), 0]);
        self.add(&[header(BLEND, 1), 0]);
        self.use_corners(first);
        self.four();
        self.add(&[header(TEXTURE_CACHE, 1), 1]);

        self.room(656);
        self.use_corners(rest);
        self.surface(picture + 6);
        self.texture_words(0, BLUR_TEXTURES[1]);
        let programs = if passes == 1 { [1, 2] } else { [3, 4] };
        self.small_program(programs[0]);
        // The spare picture can share its memory with the small ones, side by side.
        let [left, top, width, height] = covered;
        let halved = [from[1] >> 1, (high >> 1).wrapping_add(1)];
        let beside = from[0].wrapping_add(to_pixels[0]);
        if meet(halved, [top, height])
            && [from[0], beside]
                .iter()
                .any(|&x| meet([x, wide], [left, width]))
        {
            self.clear(wrote);
            self.add(&[header(SCISSOR, 2), columns, rows]);
        }
        self.end_pass(picture + 3, programs[1]);
        for _ in 2..passes {
            self.room(608);
            self.surface(picture + 6);
            self.texture_words(0, BLUR_TEXTURES[1]);
            self.small_program(3);
            self.end_pass(picture + 3, 4);
        }
        Blurred {
            place: on_small,
            texture,
            wrote,
            width: to_pixels[0],
        }
    }

    /// The rest of a pass: draws, then goes back to `picture` with the other small one's texture.
    fn end_pass(&mut self, picture: u32, program: u32) {
        self.four();
        self.add(&[header(TEXTURE_CACHE, 1), 1]);
        self.surface(picture);
        self.texture_words(0, BLUR_TEXTURES[2]);
        self.small_program(program);
        self.four();
        self.add(&[header(TEXTURE_CACHE, 1), 1]);
    }

    /// The part of the chip's picture that's the view's.
    pub(super) fn viewport(&mut self, size: [u32; 2], depth: u32) -> [u32; 2] {
        let f = self.fpu;
        let ([x, y, across, down], _) = self.own_part(size);
        let half = |x: u32| f.fm(from_uint(x), HALF);
        let (columns, rows) = (across << 16 | x, down << 16 | y);
        self.add(&[header(VIEWPORT, 2), columns, rows]);
        self.add(&[header(DEPTH_RANGE, 2), 0, ONE]);
        self.add(&[
            header(VIEWPORT_OFFSET, 8),
            f.fa(from_uint(x), half(across)),
            f.fa(from_uint(y), half(down)),
            0,
            0,
            half(across),
            half(down) ^ 0x8000_0000,
            depth,
            0,
        ]);
        [columns, rows]
    }
}

/// Where `at` is on the screen, half of it either way from the middle, and how far.
#[inline(always)]
fn point_on_screen<L: Lanes>(o: &mut L, v: &View, at: W) -> [u32; 3] {
    let m = mul4(o, v.camera.map(L::v), v.screen.map(L::v));
    let at = by(o, at, m);
    let [_, _, _, far] = words::<L>(at);
    let near = float::fi(far, float::frest(far));
    let x = o.fm(at, L::dup(near));
    let [x, y, _, _] = words::<L>(o.fma(
        x,
        L::v([HALF, MINUS_HALF, ONE, ONE]),
        L::v([HALF, HALF, 0, 0]),
    ));
    [x, y, far]
}
