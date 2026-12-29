//! Each view's graphics commands, from their start to their end: the matrices, the lights that
//! reach the group, and what the last of them does.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::fi;
use perihelion_runtime::spu::float::frest;

use super::commands::{
    BUFFER, BUFFERS, Commands, OWN_SPACE, PLACES, SHARED, SPACES, SPARE, TAG_MASK, header,
};
use super::parent::{mul4, words};
use super::state::SETTINGS;
use crate::jobs::fields::{from_uint, gt};
use crate::jobs::lanes::{Lanes, ONE, run};
use crate::jobs::spu_ops::W;

/// What the group's settings say, the bit that gives it matrices of its own.
const FLAGS: u32 = 0x2_12B0;
const OWN_MATRICES: u32 = 0x1_0000;
/// Each view's material and textures in use, its vertex program and how deep it is.
const MATERIALS: u32 = 0x2_1C70;
const TEXTURES: u32 = 0x2_1C80;
const PROGRAMS: u32 = 0x1_E3C0;
const DEPTHS: u32 = 0x2_1C90;
const COVERS: u32 = 0x2_1CA0;
/// The corners of the box round the group.
const LEAST: u32 = 0x2_13B0;
const GREATEST: u32 = 0x2_13C0;
/// Where the lights are here: the boxes' least and greatest corners, and the spheres.
const BOXES: u32 = 0x1_F360;
const BOX_ENDS: u32 = 0x1_F370;
const SPHERES: u32 = 0x1_F400;

/// The registers this uses, and the numbers of the vertex program's constants.
const CONSTANT: u32 = 0x1EFC;
const SCREEN: u32 = 0x0A20;
const CLIP: u32 = 0x0A00;
const DEPTH_RANGE: u32 = 0x0394;
const TO_PICTURE: u32 = 8;
const TO_VIEW: u32 = 12;
const FOG: u32 = 52;
const COUNTS: u32 = 80;
const BOX_LIGHTS: u32 = 81;
const SPHERE_LIGHTS: u32 = 85;
/// The command that ends a buffer.
const END: u32 = 0x2_0000;

/// The numbers of the lights that reach a group, as floats, four to a constant.
#[derive(Default)]
struct Lights {
    numbers: [W; 4],
    n: usize,
}

impl Lights {
    fn add(&mut self, number: u32) {
        if let Some(row) = self.numbers.get_mut(self.n / 4) {
            row[self.n % 4] = from_uint(number);
        }
        self.n += 1;
    }
    fn words(&self) -> [u32; 16] {
        std::array::from_fn(|i| self.numbers[i / 4][i % 4])
    }
}

/// Whether `a` is over `b` in x, y and z.
fn over(a: W, b: W) -> bool {
    (0..3).all(|i| gt(a[i], b[i]))
}

#[inline(always)]
fn across<L: Lanes>(o: &mut L, a: [W; 4], b: [W; 4]) -> [W; 4] {
    let m = mul4(o, a.map(L::v), b.map(L::v));
    L::tr(m).map(words::<L>)
}

impl Commands<'_, '_> {
    fn flags(&self) -> u32 {
        self.ls.w(FLAGS)
    }

    /// The view's fog, matrices and place on the screen (0x17B88): the group's `own` ones or the
    /// world's.
    fn matrices(&mut self, own: bool) {
        self.room(292);
        let f = self.fpu;
        let view = self.view();
        let shared = self.ls.w(SHARED);
        let settings = shared.wrapping_add(176u32.wrapping_mul(view) + 0x480);
        let [near, far, ..] = self.ls.q(settings.wrapping_add(0x80)).0;
        let inverse = |x: u32| fi(x, frest(x));
        let first = f.fm(ONE, inverse(near));
        let nearly = f.fma(f.fnms(first, near, ONE), inverse(near), first);
        let (both, apart) = (f.fm(near, far), f.fs(near, far));
        let first = f.fm(apart, inverse(both));
        let share = f.fma(f.fnms(first, both, apart), inverse(both), first);
        let by = |x: u32| f.fm(share, x);
        self.add(&[
            header(CONSTANT, 5),
            FOG,
            by(0x3B7F_0000),
            by(0x377F_0000),
            nearly,
            by(0x3F7F_0000),
        ]);

        let depth = if own {
            self.ls.w(settings.wrapping_add(0xA8))
        } else {
            ONE
        };
        self.ls.set_w(DEPTHS.wrapping_add(4 * view), depth);
        let four = |c: &Self, at: u32| [0, 1, 2, 3].map(|i| c.ls.q(at.wrapping_add(16 * i)).0);
        let to_view = four(self, settings.wrapping_add(if own { 0x40 } else { 0 }));
        let to_picture = four(self, shared.wrapping_add((view << 8).wrapping_add(0x100)));
        let whole = run!(f, |o| across(o, to_picture, to_view));
        let columns: [W; 4] = std::array::from_fn(|i| to_view.map(|row| row[i]));
        for (number, m) in [(TO_PICTURE, whole), (TO_VIEW, columns)] {
            self.add(&[header(CONSTANT, 17), number]);
            for row in m {
                self.add(&row);
            }
        }

        // The part of the picture that's the view's: its corner and its size.
        let [_, _, a, b] = self.ls.q(settings.wrapping_add(0x80)).0;
        let ([x, y], [w, h]) = ([a >> 16, a & 0xFFFF], [b >> 16, b & 0xFFFF]);
        let [x_, y_, w_, h_] = [x, y, w, h].map(from_uint);
        let [half_w, half_h] = [w_, h_].map(half);
        let depth = f.fm(depth, ONE);
        self.add(&[header(CLIP, 2), w << 16 | x, h << 16 | y]);
        self.add(&[header(DEPTH_RANGE, 2), 0, ONE]);
        self.add(&[
            header(SCREEN, 8),
            f.fa(x_, half_w),
            f.fa(y_, half_h),
            0,
            0,
            half_w,
            half_h ^ 1 << 31,
            depth,
            0,
        ]);
    }

    /// Starts every view's commands, which go to the addresses at `places` (0x187C0).
    pub fn start_views(&mut self, places: u32) {
        let shared = self.ls.w(SHARED);
        let views = self.ls.q(shared.wrapping_add(0x1780));
        for i in 0..views.0[0] {
            self.ls.set_q(PLACES + 16 * i, self.ls.q(places + 16 * i));
            self.ls.set_q(OWN_SPACE + 16 * i, Q([i; 4]));
            self.set_byte(MATERIALS + i, 9);
            self.set_byte(TEXTURES + i, 0xFF);
            let start = self.ls.w(SPACES + 16 * i);
            let record = BUFFERS + 32 * i;
            for (at, x) in [
                (record, start),
                (record + 4, start.wrapping_add(BUFFER)),
                (record + 8, start),
                (SETTINGS + 4 * i, 0),
                (PROGRAMS + 4 * i, !0),
                (DEPTHS + 4 * i, ONE),
                (COVERS + 4 * i, 0),
            ] {
                self.ls.set_w(at, x);
            }
        }
        self.ls.set_q(SPARE, views);
        if self.flags() & OWN_MATRICES != 0 {
            self.first_view();
            while self.next_view()[0] != 0 {
                self.matrices(true);
            }
        }
        self.first_view();
        while self.next_view()[0] != 0 {
            self.lights();
        }
    }

    /// The lights that reach the group in the view.
    fn lights(&mut self) {
        self.room(232);
        let f = self.fpu;
        let counts = self.ls.w(SHARED).wrapping_add(4 * self.view());
        let count = |c: &Self, by: u32| c.ls.w(counts.wrapping_add(by));
        let (greatest, least) = (self.ls.q(GREATEST).0, self.ls.q(LEAST).0);

        let mut boxes = Lights::default();
        let (ends, starts) = (self.ls.w(BOX_ENDS), self.ls.w(BOXES));
        for i in 0..count(self, 0xF80) {
            let at = |c: &Self, from: u32| c.ls.q(from.wrapping_add(16 * i)).0;
            if over(at(self, ends), least) && over(greatest, at(self, starts)) {
                boxes.add(i);
            }
        }
        self.add(&[header(CONSTANT, 17), BOX_LIGHTS]);
        self.add(&boxes.words());

        let mut spheres = Lights::default();
        let from = self.ls.w(SPHERES);
        let first = count(self, 0xF98);
        for i in 0..first.wrapping_add(count(self, 0xFA8)) {
            let p = self.ls.q(from.wrapping_add(16 * i)).0;
            let more = greatest.map(|x| f.fa(x, p[3]));
            let less = least.map(|x| f.fs(x, p[3]));
            if over(more, p) && over(p, less) {
                spheres.add(i);
            }
        }
        self.add(&[header(CONSTANT, 17), SPHERE_LIGHTS]);
        self.add(&spheres.words());
        let [a, b, c] = [first, boxes.n as u32, spheres.n as u32].map(from_uint);
        self.add(&[header(CONSTANT, 5), COUNTS, a, b, c, 0]);
    }

    /// Ends every view's commands and sends them (0x186D0).
    pub fn end_views(&mut self) {
        self.mfc.wait_all(self.ls.w(TAG_MASK));
        self.first_view();
        while self.next_view()[0] != 0 {
            let settings = self.ls.w(SETTINGS.wrapping_add(4 * self.view()));
            if settings & 0x00C0_0000 != 0 {
                self.onto_main(settings);
                self.mfc.wait_all(self.ls.w(TAG_MASK));
            }
            if self.flags() & OWN_MATRICES != 0 {
                self.matrices(false);
            }
            self.add(&[END]);
            self.put_buffer();
        }
    }
}

/// Half of a float that came from a whole number.
const fn half(x: u32) -> u32 {
    if x == 0 { 0 } else { x - (1 << 23) }
}
