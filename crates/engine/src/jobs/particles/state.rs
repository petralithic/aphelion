//! What the graphics chip is set to before the particle job's modules draw: the picture drawn
//! into, blending, alpha test and depth.

use super::behind::part;
use super::commands::{Commands, SHARED, header};
use crate::jobs::fields::from_uint;
use crate::jobs::lanes::ONE;
use crate::jobs::spu_ops::shufb;

const SURFACE_CLIP: u32 = 0x200;
const SURFACE_PITCH_C: u32 = 0x280;
const SURFACE_PITCH_Z: u32 = 0x22C;
const SURFACE_SAMPLES: u32 = 0x1D7C;
const SURFACE_COMPRESSION: u32 = 0x1D88;
const WINDOW_OFFSET: u32 = 0x2B8;
pub const VIEWPORT: u32 = 0xA00;
pub const VIEWPORT_OFFSET: u32 = 0xA20;
pub const SCISSOR: u32 = 0x8C0;
pub const DEPTH_RANGE: u32 = 0x394;
pub const ALPHA_TEST: u32 = 0x304;
pub const ALPHA_FUNCTION: u32 = 0x308;
pub const BLEND: u32 = 0x310;
pub const BLEND_FACTORS: u32 = 0x314;
pub const BLEND_EQUATION: u32 = 0x320;
pub const DEPTH_TEST: u32 = 0xA74;
pub const DEPTH_WRITE: u32 = 0xA70;
pub const CULL_FACE: u32 = 0x183C;
pub const CONSTANT: u32 = 0x1EFC;

/// Each view's settings, its material and which picture it draws into (a byte).
pub const SETTINGS: u32 = 0x2_1C60;
pub const MATERIAL: u32 = 0x2_1CA0;
const PICTURE: u32 = 0x2_1C80;
/// The object being drawn.
const OBJECT: u32 = 0x2_1630;
/// The pictures' addresses, 84 bytes each, from this quadword's third word.
const PICTURES: u32 = 0x1_F300;

/// Settings that draw into a spare picture first, to be put on the view's afterwards.
pub const SPARE_PICTURE: u32 = 0xC0_0000;
/// A sort of blending each, from 0: its equation and factors, and how the fog acts on it.
const BLENDS: u32 = 0x1_DA90;

impl Commands<'_, '_> {
    pub fn picture_at(&self, picture: u32) -> u32 {
        self.ls
            .w(PICTURES + 8)
            .wrapping_add((picture & 0xFFFF).wrapping_mul(84))
    }

    /// Draws into picture `picture` from here on (0x10550).
    pub fn picture(&mut self, picture: u32) {
        let view = self.view();
        let in_use = PICTURE.wrapping_add(view);
        if self.byte(in_use) == picture {
            return;
        }
        self.room(256);
        let size = self.surface(picture);
        let depth = self.ls.w(0x2_1C90_u32.wrapping_add(4 * view));
        let depth = self.fpu.fm(depth, ONE);
        let [columns, rows] = self.viewport(size.map(from_uint), depth);
        self.add(&[header(SCISSOR, 2), columns, rows]);
        self.set_byte(in_use, picture);
    }

    /// The commands that make `picture` the one drawn into: its width and height.
    pub fn surface(&mut self, picture: u32) -> [u32; 2] {
        let at = self.picture_at(picture);
        let w: [u32; 21] = std::array::from_fn(|i| self.ls.w(at.wrapping_add(4 * i as u32)));
        let compressed = 0xFFFF_0000 | u32::from(w[3] >> 12 & 15 != 0);
        self.add(&[header(SURFACE_CLIP, 8)]);
        self.add(&[w[1], w[2], w[3], w[4], w[8], w[16], w[9], w[5]]);
        self.add(&[header(SURFACE_PITCH_Z, 1), w[17]]);
        self.add(&[header(SURFACE_PITCH_C, 4), w[6], w[7], w[10], w[11]]);
        self.add(&[header(WINDOW_OFFSET, 1), w[19]]);
        self.add(&[header(SURFACE_COMPRESSION, 1), w[20]]);
        self.add(&[header(SURFACE_SAMPLES, 1), compressed]);
        self.add(&[header(0x194, 2), w[12], w[18]]);
        self.add(&[header(0x18C, 1), w[13]]);
        self.add(&[header(0x1B4, 2), w[14], w[15]]);

        [w[1] >> 16, w[2] >> 16]
    }

    /// Sets the chip up for `settings` and the object's material, if they aren't what the view
    /// has (0x16CB0).
    pub fn material(&mut self, mut settings: u32) {
        let object = self.ls.w(OBJECT);
        let material = self.ls.w(object.wrapping_add(0x110));
        // Which picture the soft edges are looked up in.
        let kind = settings >> 22 & 3 | settings >> 27 & 1;
        for i in 0..4 {
            self.ls.set_w(0x2_1214 + 32 * i, self.soft_edges(i, kind));
        }
        let view = self.view();
        let (its_settings, its_material) = (
            SETTINGS.wrapping_add(4 * view),
            MATERIAL.wrapping_add(4 * view),
        );
        if self.ls.w(its_material) == material && self.ls.w(its_settings) == settings {
            if settings & SPARE_PICTURE != 0 {
                self.still_covered();
            }
            return;
        }
        let last = self.ls.w(its_settings);
        if last & SPARE_PICTURE != 0 {
            self.onto_main(last);
        }
        if settings & 0x1_0000 != 0 && self.ls.w(0x2_0E20) == 0 {
            settings |= 0x2_8000;
        }
        self.ls.set_w(its_material, material);
        self.ls.set_w(its_settings, settings);
        if material != 0 {
            for i in 0..8 {
                let q = self.ls.q(0x2_1200 + 16 * i);
                self.ls
                    .set_q(0x2_1CB0_u32.wrapping_add(128 * view + 16 * i), q);
            }
            let q = self.ls.q(object.wrapping_add(0x120));
            self.ls.set_q(0x2_1EB0_u32.wrapping_add(16 * view), q);
        }

        self.room(108);
        let off = |bit: u32| u32::from(settings & bit == 0);
        self.add(&[header(DEPTH_TEST, 1), off(0x8000)]);
        self.add(&[header(DEPTH_WRITE, 1), off(0x2_0000)]);
        self.add(&[header(CULL_FACE, 1), off(0x4000)]);
        self.add(&[header(ALPHA_TEST, 1), u32::from(settings & 0x4_0000 != 0)]);
        // Always when it's off; over the settings' own number, or not 0, when it's on.
        let function = if settings & 0x8_0000 == 0 {
            0x206
        } else {
            0x201
        };
        self.add(&[header(ALPHA_FUNCTION, 2), function, settings & 0xFF]);

        if settings & SPARE_PICTURE != 0 {
            self.start_spare(settings);
            return;
        }
        let picture = if settings & 0x800_0000 == 0 { 9 } else { 10 };
        self.picture(picture);
        self.room(116);
        let blends = settings & 0x3F00 != 0;
        let kind = BLENDS + ((settings & 0xF00) >> 4);
        let [equation, from, to, fog] = self.ls.q(kind).0;
        // Some settings blend the alpha differently from the colour.
        let (alpha_from, alpha_to) = match settings & 0x3000 {
            0 => (from, to),
            s if s & 0x1000 == 0 => (0, 1),
            _ => (0, 0x303),
        };
        let factors = [alpha_from << 16 | from, alpha_to << 16 | to];
        self.add(&[header(BLEND, 1), u32::from(blends)]);
        self.add(&[header(BLEND_EQUATION, 1), equation | 0x8006_0000]);
        self.add(&[header(BLEND_FACTORS, 2)]);
        self.add(&factors);

        let share = self.share_of_main(picture);
        self.fog(fog, share);
    }

    /// How much wider the main picture is than `picture`.
    pub fn share_of_main(&self, picture: u32) -> u32 {
        let f = self.fpu;
        let width = |p: u32| from_uint(self.ls.w(self.picture_at(p).wrapping_add(4)) >> 16);
        part(f, width(9), width(picture))
    }

    /// The fog's colour, as the blending needs it (1 for one sort, 0 for another), and `share`.
    pub fn fog(&mut self, fog: u32, share: u32) {
        let colour = match fog {
            1 => self.ls.q(0x1_D950).0,
            2 => [0; 4],
            _ => self.ls.q(self.ls.w(SHARED).wrapping_add(0xF50)).0,
        };
        let last = shufb(colour, [share, 0, 0, 0], self.ls.q(0x1_D6B0).0);
        self.add(&[header(CONSTANT, 5), 57]);
        self.add(&last);
    }

    /// The word of soft-edge data `i` that says which picture its depth is in (0xEDB0).
    fn soft_edges(&self, i: u32, kind: u32) -> u32 {
        let was = self.ls.w(0x2_1214 + 32 * i);
        let row = kind.wrapping_mul(250).wrapping_neg();
        was & !0x1FFF | row & 0x1FFF
    }
}
