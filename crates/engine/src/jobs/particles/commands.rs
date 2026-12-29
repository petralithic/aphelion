//! The graphics commands the particle job writes for its drawing modules: a 4 KB buffer of them
//! for each view, sent to main memory when full, and the functions that add to it.
//!
//! A command is a header (how many words, and the graphics chip's register they go to) and its
//! words. The names of the registers here are what the PlayStation 3's own headers call them.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, cmd};

use crate::jobs::fields::{LockMfc, heap_take, line_get, line_put};
use crate::jobs::spu_ops::{Regs, W};

/// The table of these functions in the job's local store.
pub const TABLE: u32 = 0x1_E310;
/// The view being drawn, the views still to draw and all the views, a bit each.
pub const VIEW: u32 = 0x2_1FD0;
const VIEWS_LEFT: u32 = 0x2_1FC0;
pub(super) const ALL_VIEWS: u32 = 0x2_1FB0;
/// Each view's buffer: where it starts, its end and where the next command goes, 32 bytes apart.
pub(super) const BUFFERS: u32 = 0x2_1EF0;
/// Where each view's buffer goes in main memory, 16 bytes apart.
pub(super) const PLACES: u32 = 0x2_1F70;
pub(super) const BUFFER: u32 = 0x1000;
/// The local store's buffers, and which one is spare; each view's.
pub(super) const SPACES: u32 = 0x1_F160;
pub(super) const OWN_SPACE: u32 = 0x1_F1B0;
pub(super) const SPARE: u32 = 0x1_F1F0;
/// The transfers' tag and its mask.
const TAG: u32 = 0x1_F090;
pub(super) const TAG_MASK: u32 = 0x1_F100;
/// The local store for the queue's line, and the queue's own transfers' tag and its mask.
pub const QUEUE_LINE: u32 = 0x1_EF80;
pub const QUEUE_TAG: u32 = 0x1_F0B0;
pub const QUEUE_TAG_MASK: u32 = 0x1_F120;
/// A record's size.
pub const RECORD: u32 = 320;
/// The data all the particle jobs share.
pub const SHARED: u32 = 0x2_1C40;

/// Starts over with the views (0xED68).
pub fn first_view(ls: &mut Ls) {
    ls.set_q(VIEWS_LEFT, ls.q(ALL_VIEWS));
}

/// Goes to the next view; whether there is one, in every word (0xEF48).
pub fn next_view(ls: &mut Ls) -> W {
    let left = ls.q(VIEWS_LEFT).0;
    let view = left.map(|w| 31u32.wrapping_sub(w.leading_zeros()));
    ls.set_q(VIEW, Q(view));
    let bit = |v: u32| 1u32.checked_shl(v & 63).unwrap_or(0);
    ls.set_q(VIEWS_LEFT, Q([0, 1, 2, 3].map(|i| left[i] & !bit(view[i]))));
    view.map(|v| if v.cast_signed() >= 0 { !0 } else { 0 })
}

/// The header of `N` words for the register at `register`.
pub const fn header(register: u32, n: u32) -> u32 {
    n << 18 | register
}
/// Each word goes to the same register.
const SAME: u32 = 0x4000_0000;

const VERTEX_ATTRIBUTE_FORMAT: u32 = 0x1740;
const VERTEX_ATTRIBUTE_OFFSET: u32 = 0x1680;
const VERTEX_ATTRIBUTE_MASK: u32 = 0x1FC0;
const VERTEX_CACHE: u32 = 0x1714;
const VERTEX_BASE: u32 = 0x173C;
const BEGIN_END: u32 = 0x1808;
const DRAW_ARRAYS: u32 = 0x1814;
const INDEX_ARRAY: u32 = 0x181C;
const DRAW_INDEXED: u32 = 0x1824;
const TEXTURE: u32 = 0x1A00;
const TEXTURE_SIZE_3: u32 = 0x1840;
const CONSTANT: u32 = 0x1EFC;
const CONTROL: u32 = 0x1FF8;

/// The current view's buffer.
pub struct Commands<'a, 'l> {
    pub ls: &'a mut Ls<'l>,
    pub mfc: &'a mut dyn LockMfc,
    /// 128 bytes of local store to take main memory with.
    pub line: u32,
    pub fpu: Fpu,
}

impl Commands<'_, '_> {
    pub fn view(&self) -> u32 {
        self.ls.w(VIEW)
    }

    pub fn byte(&self, at: u32) -> u32 {
        self.ls.w(at) >> (24 - 8 * (at & 3)) & 0xFF
    }

    pub fn set_byte(&mut self, at: u32, x: u32) {
        let shift = 24 - 8 * (at & 3);
        let old = self.ls.w(at);
        self.ls
            .set_w(at, old & !(0xFF << shift) | (x & 0xFF) << shift);
    }

    fn record(&self) -> u32 {
        BUFFERS.wrapping_add(32 * self.view())
    }

    /// Where the next command goes.
    pub fn next(&self) -> u32 {
        self.ls.w(self.record() + 8)
    }

    fn set_next(&mut self, at: u32) {
        let record = self.record();
        self.ls.set_w(record + 8, at);
    }

    /// Makes room for more than `bytes`: sends the buffer if it has less.
    pub fn room(&mut self, bytes: u32) {
        let left = self.ls.w(self.record() + 4).wrapping_sub(self.next());
        if left.cast_signed() <= bytes.cast_signed() {
            self.send();
        }
    }

    pub fn add(&mut self, words: &[u32]) {
        let mut at = self.next();
        for &w in words {
            self.ls.set_w(at, w);
            at = at.wrapping_add(4);
        }
        self.set_next(at);
    }

    /// A main memory address as the graphics chip has it: from the start of the memory it sees,
    /// with the top bit set (0xED80).
    pub fn seen(&self, address: u32) -> u32 {
        let start = self.ls.w(self.ls.w(SHARED).wrapping_add(0x1748));
        address.wrapping_sub(start) | 0x8000_0000
    }

    /// Ends the buffer with a jump to a new place in main memory, sends it, and goes on in the
    /// spare one (0xEF78).
    fn send(&mut self) {
        let heap = self.ls.w(self.ls.w(SHARED).wrapping_add(0x174C));
        let place = heap_take(self.ls, self.mfc, heap, BUFFER, 128, self.line);
        self.add(&[self.seen(place) & 0x7FFF_FFFF | 0x2000_0000]);
        self.put_buffer();
        let (view, record) = (self.view(), self.record());
        let own = PLACES.wrapping_add(16 * view);
        // The game keeps the words after the place too, as its allocator left them.
        let [a, b, c, d] = self.ls.q(self.line + (heap & 0x70)).0;
        self.ls.set_q(own, Q([b, c, d, a]));
        let spare = self.ls.q(SPARE);
        let own_space = OWN_SPACE.wrapping_add(16 * view);
        self.ls.set_q(SPARE, self.ls.q(own_space));
        self.ls.set_q(own_space, spare);
        let start = self.ls.w(SPACES.wrapping_add(16 * spare.0[0]));
        self.ls.set_w(record, start);
        self.ls.set_w(record + 4, start.wrapping_add(BUFFER));
        self.set_next(start);
    }

    /// Puts the buffer where it goes in main memory (0xEEA0).
    pub(super) fn put_buffer(&mut self) {
        self.mfc.wait_all(self.ls.w(TAG_MASK));
        let to = self.ls.w(PLACES.wrapping_add(16 * self.view()));
        let (from, tag) = (self.ls.w(self.record()), self.ls.w(TAG));
        self.mfc.dma(self.ls, from, to, BUFFER, tag, cmd::PUT);
    }

    /// Starts on the views again (0xED68).
    pub fn first_view(&mut self) {
        first_view(self.ls);
    }

    /// Goes to the next view; whether there is one (0xEF48).
    pub fn next_view(&mut self) -> [u32; 4] {
        next_view(self.ls)
    }

    /// Takes `size` bytes off the buffer's end for something the commands point at: where they
    /// are here and in main memory (0xF438).
    pub fn take(&mut self, size: u32) -> (u32, u32) {
        let size = size.wrapping_add(15) & !15;
        self.room(size.wrapping_add(64));
        let record = self.record();
        let end = self.ls.w(record + 4).wrapping_sub(size);
        self.ls.set_w(record + 4, end);
        let place = self.ls.w(PLACES.wrapping_add(16 * self.view()));
        let start = self.ls.w(record);
        (end, place.wrapping_add(end.wrapping_sub(start)))
    }

    /// Adds the `n` records at `at` to the queue all the particle jobs share, if they fit
    /// (0xDAF0). Its line has where the records are, how many bytes are used and the most.
    pub fn queue(&mut self, n: u32, at: u32) {
        let size = n.wrapping_mul(RECORD);
        let used = loop {
            let line = self.ls.w(self.ls.w(SHARED).wrapping_add(6052));
            line_get(self.ls, self.mfc, line, QUEUE_LINE);
            let used = self.ls.w(QUEUE_LINE + 4);
            if used.wrapping_add(size) > self.ls.w(QUEUE_LINE + 12) {
                return;
            }
            self.ls.set_w(QUEUE_LINE + 4, used.wrapping_add(size));
            if line_put(self.ls, self.mfc, line, QUEUE_LINE) {
                break used;
            }
        };
        self.mfc.wait_all(self.ls.w(QUEUE_TAG_MASK));
        let to = self.ls.w(QUEUE_LINE).wrapping_add(used);
        let tag = self.ls.w(QUEUE_TAG);
        self.mfc.dma(self.ls, at, to, size, tag, cmd::PUT);
    }

    /// Uses the vertex program `program` unless it's in use (0xF538).
    pub fn vertex_program(&mut self, mut program: u32) {
        let shared = self.ls.w(SHARED);
        let view = self.view();
        let near = f32::from_bits(
            self.ls
                .w(shared.wrapping_add(4 * view).wrapping_add(0x172C)),
        );
        let plain = self.ls.w(0x1_F770) != 0 || near < 0.7;
        if plain && self.byte(0x2_1C80_u32.wrapping_add(view)) != 10 {
            program = self.ls.w(0x1_E338_u32.wrapping_add(4 * program));
        }
        let in_use = 0x1_E3C0_u32.wrapping_add(4 * view);
        if self.ls.w(in_use) != program {
            self.load_program(program);
        }
    }

    /// Brings the vertex program `program` from main memory and uses it (0x10310).
    pub fn load_program(&mut self, program: u32) {
        let in_use = 0x1_E3C0_u32.wrapping_add(4 * self.view());
        self.room(140);
        let next = self.next();
        let at = next.wrapping_add(15) & !15;
        for a in (next..at).step_by(4) {
            self.ls.set_w(a, 0);
        }
        self.ls.set_w(in_use, program);
        let programs = self.ls.w(self.ls.w(SHARED).wrapping_add(0x1768));
        let from = programs.wrapping_add(((program << 16).cast_signed() >> 10).cast_unsigned());
        let tag = self.ls.w(TAG);
        self.mfc.dma(self.ls, at, from, 64, tag, cmd::GET);
        self.set_next(at.wrapping_add(64));
    }

    /// Texture `unit`'s eight words at `at` (0x10140).
    pub fn texture(&mut self, unit: u32, at: u32) {
        self.room(104);
        let w: [u32; 8] = std::array::from_fn(|i| self.ls.w(at.wrapping_add(4 * i as u32)));
        self.add(&[TEXTURE.wrapping_add(unit << 5) | header(0, 7)]);
        self.add(&w[..7]);
        self.add(&[TEXTURE_SIZE_3.wrapping_add(unit << 2) | header(0, 1), w[7]]);
    }

    /// The vertex attributes' formats: slot, kind, count, size of a vertex, how many vertices
    /// share one, and whether it's in the mask of shared ones (0xF808).
    pub fn formats(&mut self, formats: &[[u8; 6]]) {
        self.room(8 * formats.len() as u32 + 72);
        let mut mask = 0;
        for f in formats {
            let [slot, kind, count, stride, every, bits] = f.map(u32::from);
            self.add(&[
                (VERTEX_ATTRIBUTE_FORMAT + 4 * slot) | header(0, 1),
                every << 16 | stride << 8 | count << 4 | kind,
            ]);
            mask |= bits.checked_shl(slot & 63).unwrap_or(0);
        }
        self.add(&[header(VERTEX_ATTRIBUTE_MASK, 1), mask & 0xFFFF]);
    }

    /// The vertex attributes' addresses, each a slot and where in main memory (0xF2E8).
    pub fn attributes(&mut self, streams: &[(u32, u32)]) {
        self.room(8 * streams.len() as u32 + 64);
        for &(slot, address) in streams {
            let address = self.seen(address);
            self.add(&[
                VERTEX_ATTRIBUTE_OFFSET.wrapping_add(slot << 2) | header(0, 1),
                address,
            ]);
        }
    }

    /// Vertex program constants by number (0x11390).
    pub fn constants(&mut self, constants: &[(u32, W)]) {
        self.room(24 * constants.len() as u32 + 64);
        for &(number, [x, y, z, w]) in constants {
            self.add(&[header(CONSTANT, 5), number, x, y, z, w]);
        }
    }

    fn begin(&mut self, shape: u32) {
        self.add(&[SAME | header(VERTEX_CACHE, 3), 0, 0, 0]);
        self.add(&[header(BEGIN_END, 1), shape]);
    }

    /// Draws `n` vertices as `shape`s (0x110A0).
    pub fn draw(&mut self, n: u32, shape: u32) {
        let batches = n.wrapping_add(255) >> 8;
        self.room((batches << 2).wrapping_add(100));
        self.begin(shape);
        let (whole, rest) = (n >> 8, n & 255);
        self.add(&[(whole + u32::from(rest != 0)) << 18 | SAME | DRAW_ARRAYS]);
        for i in 0..whole {
            self.add(&[i << 8 | 0xFF00_0000]);
        }
        if rest != 0 {
            self.add(&[(rest - 1) << 24 | whole << 8]);
        }
        self.add(&[header(BEGIN_END, 1), 0]);
    }

    /// Starts an indexed draw of `shape`s with the indices at `at` in main memory (0x10E78).
    pub fn begin_indexed(&mut self, at: u32, shape: u32) {
        self.room(100);
        // 17 is the game's memory and 16 the graphics chip's; `seen` always gives the game's.
        let at = self.seen(at);
        let place = 16 + (at >> 31);
        self.add(&[header(INDEX_ARRAY, 2), at & 0x1FFF_FFFF, place]);
        self.begin(shape);
    }

    /// `n` of its indices, from vertex `base` (0xF0B8).
    pub fn indexed(&mut self, base: u32, n: u32) {
        self.room(80);
        let count = n.wrapping_sub(1) << 24;
        self.add(&[header(VERTEX_BASE, 1), base]);
        self.add(&[header(DRAW_INDEXED, 1), count]);
    }

    /// Ends it (0xFA98).
    pub fn end_indexed(&mut self) {
        self.room(80);
        self.add(&[header(BEGIN_END, 1), 0, header(VERTEX_BASE, 1), 0]);
    }

    pub fn control(&mut self, w: u32) {
        self.room(72);
        self.add(&[header(CONTROL, 1), w]);
    }
}

/// The `n` words at `at`, in pairs.
fn pairs(c: &Commands, at: u32, n: u32) -> Vec<(u32, u32)> {
    (0..n)
        .step_by(2)
        .map(|i| at.wrapping_add(4 * i))
        .map(|p| (c.ls.w(p), c.ls.w(p.wrapping_add(4))))
        .collect()
}

/// The function at `offset` of the job's table of them; whether it's one of these.
pub fn call(c: &mut Commands, r: &mut Regs, offset: u32) -> bool {
    let (a, b) = (r[3][0], r[4][0]);
    match offset {
        0x00 => c.first_view(),
        0x04 => r[3] = c.next_view(),
        0x08 => r[3] = c.ls.q(VIEW).0,
        0x0C => {
            let (here, there) = c.take(a);
            c.ls.set_w(b, there);
            r[3] = [here; 4];
        }
        0x10 => c.material(a),
        0x14 => c.vertex_program(a),
        0x18 => c.texture(a, b),
        0x1C => c.control(a),
        0x20 => {
            let v: Vec<_> = pairs(c, a, b)
                .into_iter()
                .map(|(number, at)| {
                    let w = [0, 4, 8, 12].map(|j| c.ls.w(at.wrapping_add(j)));
                    (number, w)
                })
                .collect();
            c.constants(&v);
        }
        0x24 => {
            let v: Vec<[u8; 6]> = (0..b)
                .map(|i| [0, 1, 2, 3, 4, 5].map(|j| c.byte(a.wrapping_add(6 * i + j)) as u8))
                .collect();
            c.formats(&v);
        }
        0x28 => {
            let v = pairs(c, a, b);
            c.attributes(&v);
        }
        0x2C => c.draw(a, b),
        0x30 => c.begin_indexed(a, b),
        0x34 => c.indexed(a, b),
        0x38 => c.end_indexed(),
        0x40 => c.queue(a, b),
        _ => return false,
    }
    true
}
