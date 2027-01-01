//! Tie render (SPU job GUID 42F58202, `TieRender`, job_B5A280), the whole job: its main function
//! at local store 0x818. Ties are the instanced static level geometry.
//!
//! r3 is the address of a 384-byte context. For each of its groups the job gets the group's
//! record, parts, part boxes and instance list, then works on up to 32 instances at a time:
//!
//! 1. gathers their 128-byte records and drops the ones the bit table, their own flags or the
//!    group's switch off;
//! 2. drops the ones outside the frustum or past the group's draw distance, and tests the parts
//!    of the ones that straddle a plane one by one ([`tie_box`]);
//! 3. for each part that shows, picks its level of detail and writes its draw entries (16 bytes
//!    each) and its 12-byte stream record;
//! 4. writes a 256-byte object record for the instance, with its matrix in view space.
//!
//! Draw entries, object records and stream records go through three buffers put out as they
//! fill, and a group's 64 nearest distances through a fourth. The context goes back at the end
//! with how much was written.
//!
//! The buffers are at the SPU code's addresses, and the DMA is the same in the same order: some
//! PUTs carry bytes an earlier turn left in a buffer. The SPU code's stack frame is gone (its
//! values are locals here), so the frame's dead bytes are the one part of local store that ends
//! up different ([`dead`]).

#![allow(clippy::many_single_char_names, clippy::similar_names)]

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::{Ls, Mfc, cmd};

use super::fields::{
    Planes, all, all_over, byte, clear, distances, gt, half, lower, pair, planes, set_half, to_uint,
};
use super::lanes::{Lanes, inv_sqrt, run};
use super::simd::map;
use super::spu_ops::{Regs, W};
use super::tie_box;

const CTX: u32 = 0x3880;
const CTX_SIZE: u32 = 384;
/// One bit an instance: set, it isn't drawn.
const HIDDEN: u32 = 0x3A80;
const HIDDEN_SIZE: u32 = 4096;
/// The tie class record the last alpha part used (128 bytes).
const CLASS: u32 = 0x3A00;
const DMA_LIST: u32 = 0x3780;
/// A halfword a group: its object records.
const COUNTS: u32 = 0x4A80;
/// A float a group: its nearest scaled distance.
const NEAREST: u32 = 0x4E80;
/// 64 floats of the group: the nearest scaled distance by texture slot.
const SLOTS: u32 = 0x5680;
const DRAWS: u32 = 0x5780;
const DRAWS_FULL: u32 = 0x7780;
const OBJECTS: u32 = 0x9780;
const OBJECT_SIZE: u32 = 256;
const OBJECTS_MAX: u32 = 64;
const GROUP: u32 = 0xD780;
const GROUP_SIZE: u32 = 128;
const PARTS: u32 = 0xD800;
const PART_SIZE: u32 = 64;
const BOXES: u32 = 0xE800;
const BOX_SIZE: u32 = 32;
const POINTERS: u32 = 0xF000;
const RECORDS: u32 = 0x1_1000;
const RECORD_SIZE: u32 = 128;
const STREAM: u32 = 0x1_2000;
const STREAM_SIZE: u32 = 16384;
/// Below this much room in main memory the stream stops.
const STREAM_LOW: u32 = 783;
const STREAM_LIST: u32 = 0x1_6000;
const BATCH: u32 = 32;
const MAX_INSTANCES: u32 = 2048;
/// The main function's frame, and the quadword above it where it saves the link register.
const FRAME: u32 = 2064;

/// 16384.0, further than anything drawn.
const FAR: u32 = 0x4680_0000;
const LOD_MAX: u32 = 0x447F_C000; // 1023.0
const F128: u32 = 0x4300_0000;
const F8: u32 = 0x4100_0000;
const DEPTH_MAX: u32 = 0x467F_FC00; // 16383.0
const ONE: u32 = 0x3F80_0000;
const MINUS_ONE: u32 = 0xBF80_0000;
/// 1/255.99, as the SPU code has it.
const BYTE_SCALE: u32 = 0x3B80_0080;
/// The second draw entry's fade bits, by which vertex streams the part has.
const FADE: [u32; 8] = [0, 0x1000, 0x6000, 0x6000, 0x4000, 0x5000, 0x6000, 0x6000];

/// The part of local store the job leaves different from the lifted code: its own stack frame,
/// for the stack pointer it was called with. Nothing reads it once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    r1.wrapping_sub(FRAME)..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is where a frame fits.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= STREAM_LIST + 0x4000 && r1 < 0x3_FFE0
}

/// Whether the job on the context at `ctx` can read what it finds in local store, its image and
/// cleared memory included ([`Parts::whole`]): one of its groups is drawn whole. `word` reads main
/// memory.
pub fn reads_what_it_finds(ctx: u32, mut word: impl FnMut(u32) -> u32) -> bool {
    let (first, groups) = (
        word(ctx.wrapping_add(0xF0)),
        word(ctx.wrapping_add(0xF4)) >> 16,
    );
    (0..groups).any(|i| {
        let group = first.wrapping_add(GROUP_SIZE * i);
        let (parts, skip) = (
            word(group.wrapping_add(0xC)) & 0xFF,
            word(group.wrapping_add(0x7C)) >> 26,
        );
        parts == skip
    })
}

/// cuflt of a halfword, which is always exact.
fn from_half(x: u32) -> u32 {
    (x as f32).to_bits()
}

/// The view: the frustum's planes, the camera and the matrix the object records' rows take.
struct View {
    planes: Planes,
    camera: W,
    rows: [W; 4],
    /// The scale from distance to level of detail (context + 0x124).
    scale: u32,
    /// Past this distance a part's draw entries say so (context + 0x12E).
    fade_at: u32,
    /// An extra draw entry's last word, and the distance it's for (context + 0x138).
    extra: u32,
    extra_to: u32,
    /// The depth bias of a sorted part (context + 0x11C).
    bias: u32,
}

/// What the job has written so far and where the rest goes.
struct Out {
    draws: u32,
    draws_ea: u32,
    objects: u32,
    /// Main memory's end of the object records written, buffered ones included.
    objects_ea: u32,
    objects_left: u32,
    /// Instances the context still lets the job draw, and draw entries.
    budget: i32,
    room: i32,
    /// Object records so far: the next one's number.
    serial: u32,
    /// Second draw entries so far.
    seconds: u32,
    /// Where the stream buffer goes, or 0 when main memory has no room left for it.
    stream_ea: u32,
    stream: u32,
    stream_end: u32,
    /// How much of the stream buffer was this job's at some time, and how far its draw entries went:
    /// past those the memory is as the job found it.
    stream_used: u32,
    draws_used: u32,
    /// The stream list's length, and what a record adds to it (0 once the stream stopped).
    listed: u32,
    list_step: u32,
    class_ea: u32,
}

/// A group's values the instances use.
struct Group {
    parts: u32,
    draw_to: u32,
    slots_to: u32,
    parts_ea: u32,
    /// The base of its indices and vertices in the stream records.
    index_base: u32,
    vertex_base: u32,
    /// How many parts at the front aren't drawn.
    skip: u32,
}

/// An instance to draw: its record, distance, depth and the parts that show.
#[derive(Clone, Copy, Default)]
struct Shown {
    rec: u32,
    dist: u32,
    depth: u32,
    parts: u64,
}

fn put_wait(ls: &Ls, mfc: &mut dyn Mfc, lsa: u32, ea: u32, size: u32) {
    mfc.dma(ls, lsa, ea, size, 0, cmd::PUT);
    mfc.wait_all(1);
}

impl View {
    fn read(ls: &Ls) -> Self {
        let q = |at: u32| ls.q(CTX + at).0;
        let rows = |at: u32| std::array::from_fn(|i| q(at + 16 * i as u32));
        Self {
            planes: planes(ls, CTX),
            rows: rows(0x80),
            camera: q(0xC0),
            scale: super::tiny::detail_scale(ls.w(CTX + 0x124)),
            fade_at: from_half(half(ls, CTX + 0x12E)),
            extra: ls.w(CTX + 0x138),
            extra_to: ls.w(CTX + 0x13C),
            bias: ls.w(CTX + 0x11C),
        }
    }

    /// The instance at `rec` against the frustum and the draw distance: None when it doesn't
    /// show, else what to draw and whether it's wholly inside.
    fn cull(&self, f: Fpu, ls: &Ls, rec: u32, to: u32) -> Option<(Shown, bool)> {
        let s = ls.q(rec + 0x40).0;
        let [first, second] = distances(f, &self.planes, s);
        let radius = all(s[3]);
        let near = lower(first, second);
        if !all_over(near, f.fs4([0; 4], radius)) {
            return None;
        }
        let len = length(f, f.fs4(self.camera, s));
        let dist = f.fs(len, s[3]);
        let dist = if gt(dist, 0) { dist } else { 0 };
        (gt(to, dist) && !super::tiny::skipped(dist, s[3])).then(|| {
            let shown = Shown {
                rec,
                dist,
                depth: second[0],
                parts: 0,
            };
            (shown, all_over(near, radius))
        })
    }

    /// The nearest of an instance's parts to the camera: its first, then the ones `mask` lists
    /// from bit 1 on, from their boxes (32 bytes each, the centre and radius the second half).
    fn nearest_part(&self, f: Fpu, ls: &Ls, rec: u32, boxes: u32, mask: u32) -> u32 {
        let [x, y, z, t] = std::array::from_fn(|i| ls.q(rec + 16 * i as u32).0);
        let scale = ls.w(rec + 0x6C);
        let inv = float::fi(scale, float::frest(scale));
        let (mut left, mut at, mut best) = (mask << 1 | 1, boxes, FAR);
        while left != 0 {
            if left & 1 != 0 {
                let c = ls.q(at + 16).0;
                let p = f.fma4(x, all(c[0]), t);
                let p = f.fma4(y, all(c[1]), p);
                let p = f.fma4(z, all(c[2]), p);
                let q = f.fm(c[3], inv);
                let radius = f.fma(f.fnms(q, scale, c[3]), inv, q);
                let d = f.fs(length(f, f.fs4(self.camera, p)), radius);
                if gt(best, d) {
                    best = d;
                }
            }
            left >>= 1;
            at += BOX_SIZE;
        }
        best
    }

    /// A sorted part's depth, back to front, in the top 14 bits.
    fn depth(&self, f: Fpu, near: u32, layer: u32) -> u32 {
        let d = f.fm(f.fa(f.fa(near, self.bias), F128), F8);
        let d = if gt(d, DEPTH_MAX) { DEPTH_MAX } else { d };
        let d = if gt(d, 0) { d } else { 0 };
        (!to_uint(d, 0) << 2 | layer) & 0xFFFF
    }

    /// Rows of an instance's matrix in view space.
    #[inline(always)]
    fn matrix<L: Lanes>(&self, o: &mut L, m: &[W; 4]) -> [W; 4] {
        let [x, y, z, w] = self.rows.map(L::v);
        map!(*m, |r| {
            let a = o.fm(x, L::dup(r[0]));
            let a = o.fma(y, L::dup(r[1]), a);
            let a = o.fma(z, L::dup(r[2]), a);
            let a = o.fma(w, L::dup(r[3]), a);
            L::w(L::flush(a))
        })
    }
}

/// The length of a vector's first three words; 0 for none.
fn length(f: Fpu, v: W) -> u32 {
    let [x, y, z, _] = f.fm4(v, v);
    let d = f.fa(f.fa(x, y), z);
    if gt(d, 0) { f.fm(inv_sqrt(f, d), d) } else { 0 }
}

/// A draw entry: two halfwords and three words.
fn draw(ls: &mut Ls, at: u32, kind: u32, state: u32, rest: [u32; 3]) {
    ls.set_q(at, Q([pair(kind, state), rest[0], rest[1], rest[2]]));
}

/// An instance's parts as they're drawn.
struct Parts<'a> {
    v: &'a View,
    g: &'a Group,
    f: Fpu,
    s: Shown,
    /// Its number, in the top half of a draw entry's third word.
    id: u32,
    /// The record's flag bits at + 0x5E: bit 0, and bit 2.
    first: bool,
    plain: bool,
    /// The scaled distance as a float, with 8 fraction bits, and as a whole number.
    far: u32,
    far8: u32,
    far1: u32,
    /// The depth in the draw entries that carry it.
    depth: u32,
    /// Where its stream records start.
    stream: u32,
    /// The parts whose stream record counts.
    live: u64,
}

/// A part being drawn.
#[derive(Clone, Copy)]
struct Part {
    index: u32,
    at: u32,
    bit: u64,
    lod: u32,
    /// The parts after it drawn with it: how many, and which show, in the top half.
    more: u32,
    follow: u32,
    kind: u32,
    fading: u32,
}

impl Parts<'_> {
    /// Part `index`'s stream record; false when its vertex count at this level is 0.
    fn stream_record(&self, ls: &mut Ls, index: u32, part: u32, lod: u32) -> bool {
        let at = self.stream + 12 * index;
        let first = half(ls, part + 0x10 + 4 * lod) + ls.w(part);
        let count = half(ls, part + 0x12 + 4 * lod);
        let vertices = half(ls, part + 4) * 20;
        ls.set_w(at + 12, (first << 1).wrapping_add(self.g.index_base));
        ls.set_w(at + 16, vertices.wrapping_add(self.g.vertex_base));
        ls.set_w(at + 20, pair(count, half(ls, part + 8)));
        count != 0
    }

    /// Whether a part is drawn at this distance, and how: its level of detail, kind and fade.
    fn pick(&self, ls: &Ls, part: u32) -> Option<(u32, u32, u32)> {
        let (mut kind, mut fading) = (2 + 2 * u32::from(gt(self.s.dist, self.v.fade_at)), 0);
        let end = half(ls, part + 0x2C);
        if end != 0 {
            if end << 8 <= self.far8 {
                return None;
            }
            // Its last quarter fades out.
            if end * 192 <= self.far8 {
                (kind, fading) = (12, 1);
            }
        }
        if self.plain {
            kind = 7;
        }
        let step = half(ls, part + 0x2E);
        let mut lod = 0;
        if step != 0 && step <= self.far1 {
            let last = byte(ls, part + 0xF).wrapping_sub(1);
            if last != 0 {
                let mut next = 2 * step;
                loop {
                    lod += 1;
                    if next > self.far1 || last <= lod {
                        break;
                    }
                    next += step;
                }
            }
        }
        Some((lod, kind, fading))
    }

    /// Every part of `visible` that shows, from the group's first.
    fn run(&mut self, ls: &mut Ls, mfc: &mut dyn Mfc, out: &mut Out, mut visible: u64) -> u32 {
        let mut cur = out.draws;
        let need = self.g.parts as i32 + 32;
        let mut index = 0;
        while index < self.g.parts {
            let at = PARTS + PART_SIZE * index;
            let bit = 1u64.checked_shl(index).unwrap_or(0);
            let on = visible & 1 != 0 && out.room > need && byte(ls, at + 0x27) & 3 == 0;
            visible >>= 1;
            let Some((lod, kind, fading)) = on.then(|| self.pick(ls, at)).flatten() else {
                self.live &= !bit;
                index += 1;
                continue;
            };
            let flags = byte(ls, at + 0x26);
            let hollow = flags & 2 != 0;
            if hollow {
                self.live &= !bit;
            }
            self.stream_record(ls, index, at, lod);
            let more = byte(ls, at + 0xD);
            for j in 1..=more {
                if !self.stream_record(ls, index + j, at + PART_SIZE * j, lod) || hollow {
                    self.live &= !bit.checked_shl(j).unwrap_or(0);
                }
            }
            let shown = (visible as u32) & 1u32.checked_shl(more & 63).unwrap_or(0).wrapping_sub(1);
            let p = Part {
                index,
                at,
                bit,
                lod,
                more,
                follow: shown << 16,
                kind,
                fading,
            };
            cur = if flags & 32 != 0 {
                self.alpha(ls, mfc, out, cur, p)
            } else {
                self.solid(ls, out, cur, p)
            };
            visible = visible.checked_shr(p.more).unwrap_or(0);
            index += 1 + p.more;
        }
        cur
    }

    /// Where a part's record is in main memory, with its level of detail in the low bits.
    fn part_word(&self, p: Part) -> u32 {
        self.g.parts_ea.wrapping_add(PART_SIZE * p.index) | p.lod
    }

    /// The part's vertex streams still in use at `far` (byte + 0x24): each has its own end.
    fn streams(ls: &Ls, part: u32, far: u32) -> u32 {
        [(0x30, 0x09), (0x32, 0x06), (0x34, 0x10)].iter().fold(
            byte(ls, part + 0x24),
            |s, &(end, bits)| {
                if far > half(ls, part + end) {
                    s & !bits
                } else {
                    s
                }
            },
        )
    }

    /// A part with its class's own shader (flag 32), which needs the class record.
    fn alpha(&mut self, ls: &mut Ls, mfc: &mut dyn Mfc, out: &mut Out, cur: u32, p: Part) -> u32 {
        let class = ls.w(CTX + 0x100).wrapping_add(half(ls, p.at + 0x20) << 7);
        if class != out.class_ea {
            mfc.dma(ls, CLASS, class, 128, 0, cmd::GET);
            mfc.wait_all(1);
            out.class_ea = class;
        }
        let rest = [
            self.part_word(p),
            self.id | p.follow >> 16,
            ls.w(CLASS + 0x1C),
        ];
        let sort = byte(ls, p.at + 0x25);
        if sort > 1 {
            let depth = self
                .v
                .depth(self.f, self.s.depth, byte(ls, p.at + 0x27) >> 6);
            draw(ls, cur, 71, depth, rest);
            let word = ls.w(CTX + 0x148);
            draw(ls, cur + 16, 71, depth, [71 << 16, 0, word]);
            self.live &= !p.bit;
            out.room -= 2;
            return cur + 32;
        }
        let state = byte(ls, CLASS + 0x22) << 11 | half(ls, p.at + 0x20) & 2047;
        draw(ls, cur, 54, state, rest);
        out.room -= 1;
        if sort != 0 {
            return cur + 16;
        }
        let far = to_uint(self.f.fm(self.v.scale, self.s.dist), 0);
        let streams = Self::streams(ls, p.at, far);
        let index = (!streams & 24) >> 2 | u32::from(half(ls, p.at + 0x22) != 0xFFFF);
        let state = self.depth & 1023 | FADE[index as usize];
        let second = self.second(out);
        let last = p.follow | p.fading;
        draw(ls, cur + 16, p.kind, state, [rest[0], second, last]);
        out.room -= 1;
        cur + 32
    }

    /// The third word of a second draw entry, which has its own number.
    fn second(&self, out: &mut Out) -> u32 {
        let word = self.id | out.seconds & 0xFFFF;
        out.seconds = out.seconds.wrapping_add(1);
        word
    }

    /// The nearest distance of the part and its followers, by the one or two texture slots it
    /// uses.
    fn slots(&self, ls: &mut Ls, p: Part) {
        let boxes = BOXES + BOX_SIZE * p.index;
        let near = self.v.nearest_part(self.f, ls, self.s.rec, boxes, p.follow);
        let near = self.f.fm(self.scale(ls), near);
        let near = if gt(near, self.far) { near } else { self.far };
        for (i, at) in [0x2A, 0x2B].into_iter().enumerate() {
            let slot = byte(ls, p.at + at);
            if i == 1 && slot == 0xFF {
                break;
            }
            let word = SLOTS + 4 * slot;
            if gt(ls.w(word), near) {
                ls.set_w(word, near);
            }
        }
    }

    /// The instance's scale from distance to level of detail.
    fn scale(&self, ls: &Ls) -> u32 {
        self.f.fm(self.v.scale, ls.w(self.s.rec + 0x6C))
    }

    /// A part with the ties' shared shaders.
    fn solid(&self, ls: &mut Ls, out: &mut Out, mut cur: u32, p: Part) -> u32 {
        let word = self.part_word(p);
        if self.v.extra != 0 && gt(self.v.extra_to, self.s.dist) {
            let rest = [word, self.id | p.follow >> 16, self.v.extra];
            draw(ls, cur, 54, 0xFFFF, rest);
            out.room -= 1;
            cur += 16;
        }
        if gt(self.g.slots_to, self.far) {
            self.slots(ls, p);
        }
        let far = to_uint(self.f.fm(self.v.scale, self.s.dist), 0);
        let streams = Self::streams(ls, p.at, far);
        let extra = half(ls, self.s.rec + 0x5A);
        let has_extra = extra != 0xFFFF;
        let takes_extra = byte(ls, p.at + 0xE) & 1 != 0;
        let own = half(ls, p.at + 0x22) != 0xFFFF;
        // Its own light map, unless this pass leaves it to the second draw.
        let lit = u32::from(own && (self.first || (takes_extra && has_extra)));
        let fade = FADE[(lit | (!streams & 24) >> 2) as usize];
        let sort = byte(ls, p.at + 0x25);
        let id = self.id | out.seconds & 0xFFFF;
        let flags = p.follow | streams & 29;
        ls.set_w(cur + 4, word);
        ls.set_w(cur + 8, id);
        ls.set_w(cur + 12, flags | p.fading << 8);
        out.room -= 1;

        let tint = u32::from(takes_extra && has_extra);
        let class = half(ls, p.at + 0x20);
        let state = lit << 12 | tint << 13 | (class & 1023) << 2 | (streams & 12) >> 2;
        let plain_state =
            tint << 13 | lit << 12 | extra & 7 | (!streams & 4) << 12 | (class & 511) << 3 | 0x8000;
        let state = if !self.first && matches!(streams, 0 | 4) {
            plain_state
        } else {
            state & 0xFFFF
        };
        let flag = u32::from(self.first);
        let pass = if self.plain { 0 } else { sort };
        match pass {
            1 => ls.set_w(cur, pair(45 + flag, state)),
            3 => ls.set_w(cur, pair(50, class)),
            0 | 4 | 5 => {
                out.seconds = out.seconds.wrapping_add(1);
                let kind = if self.plain { 30 } else { 26 } + flag;
                ls.set_w(cur, pair(kind, state));
                let sorted = if !self.plain && sort != 0 { 0x8000 } else { 0 };
                let state = sorted | self.depth & 1023 | fade;
                draw(ls, cur + 16, p.kind, state, [word, id, p.follow | p.fading]);
                out.room -= 1;
                return cur + 32;
            }
            2 | 6 => {
                let layer = byte(ls, p.at + 0x27) >> 6;
                let depth = self.v.depth(self.f, self.s.depth, layer);
                ls.set_w(cur, pair(71, depth));
                let word = ls.w(CTX + 0x140 + 4 * flag);
                let rest = [pair(26 + flag, tint), 0, word];
                draw(ls, cur + 16, 71, depth, rest);
                out.room -= 1;
                return cur + 32;
            }
            // The SPU code writes no first word: it is what the buffer had there.
            _ if cur >= out.draws_used => ls.set_w(cur, 0),
            _ => {}
        }
        cur + 16
    }

    /// A whole instance as one entry, when the group is drawn that way and no part was.
    fn whole(&self, ls: &mut Ls, out: &mut Out) {
        let at = out.draws;
        // The SPU code reads two bytes of the first part through its main memory address, so
        // from whatever local store has there. That can be these two entries, so the stores and
        // the two reads keep its order. (Its own frame can't be read back: see `dead`.)
        let ea = self.g.parts_ea;
        let odd = |ls: &Ls, a: u32| byte(ls, ea.wrapping_add(a));
        let flag = u32::from(self.first);
        ls.set_w(at + 4, ea);
        ls.set_w(at + 8, self.id);
        let depth = self.v.depth(self.f, self.s.depth, odd(ls, 0x27) >> 6);
        ls.set_w(at, pair(82, depth));
        ls.set_w(at + 16, pair(82, depth));
        set_half(ls, at + 20, 26 + flag);
        let has_extra = half(ls, self.s.rec + 0x5A) != 0xFFFF;
        let tint = u32::from(odd(ls, 0xE) & 1 != 0 && has_extra);
        let word = ls.w(CTX + 0x140 + 4 * flag);
        draw(ls, at + 16, 82, depth, [pair(26 + flag, tint), 0, word]);
        out.room -= 2;
        out.draws += 32;
    }

    /// The instance's object record.
    fn object(&self, ls: &mut Ls, out: &mut Out) {
        let (at, rec) = (out.objects, self.s.rec);
        let row = |i: u32| ls.q(rec + 16 * i).0;
        let m = std::array::from_fn(|i| row(i as u32));
        let (scale, tint, info, light) = (ls.q(GROUP + 0x20).0, row(7), row(5), row(6));
        let view: [W; 4] = run!(self.f, |o| self.v.matrix(o, &m));
        for (i, r) in view.into_iter().enumerate() {
            ls.set_q(at + 16 * i as u32, Q(r));
        }
        for i in 0..3 {
            let to = at + 16 * i as u32;
            ls.set_q(to + 0x40, Q(self.f.fm4(m[i], all(scale[i]))));
            ls.set_q(to + 0x80, Q(self.f.fm4(m[i], all(tint[i]))));
        }
        ls.set_q(at + 0x70, Q(m[3]));

        let mask = 1u64.checked_shl(self.g.parts).unwrap_or(0).wrapping_sub(1);
        let live = self.live & mask;
        ls.set_w(self.stream, (live >> 32) as u32);
        ls.set_w(self.stream + 4, live as u32);
        let mut stream_word = 0;
        if live != 0 {
            let size = stream_size(self.g.parts);
            let to = out.stream_ea.wrapping_add(out.stream);
            if out.stream_ea.wrapping_sub(1) as i32 >= 0 {
                stream_word = to;
            }
            let base = ls.w(CTX + 0x110);
            // The list goes out in whole quadwords.
            if out.listed & 3 == 0 {
                ls.set_q(STREAM_LIST + 4 * out.listed, Q([0; 4]));
            }
            ls.set_w(
                STREAM_LIST + 4 * out.listed,
                to.wrapping_sub(base) | size << 20,
            );
            out.stream += size;
            out.listed += out.list_step;
        }

        let c = |a: u32| ls.w(CTX + a);
        let g = |a: u32| ls.w(GROUP + a);
        let (set, kind) = (info[3] >> 16 & 0xFF, info[3] >> 24);
        let set_word = c(0x108).wrapping_add(if set < c(0x10C) { set << 7 } else { 0 });
        let sign = if kind != 0 { MINUS_ONE } else { ONE };
        let share = |h: u32| self.f.fm(from_half(h & 0xFFFF), BYTE_SCALE);
        let glow = share(light[1] >> 16);
        let quads = [
            [
                c(0x14C),
                stream_word,
                ls.w(POINTERS + 4 * (info[2] >> 16)),
                g(0x74),
            ],
            [scale[0], scale[1], scale[2], sign],
            [info[1], g(0x14), g(0x18), g(0x10)],
            [set_word, pair(info[2], kind), self.s.dist, self.far],
            [self.f.fa(glow, glow), glow, share(light[1]), light[2]],
        ];
        for (i, q) in quads.into_iter().enumerate() {
            ls.set_q(at + 0xB0 + 16 * i as u32, Q(q));
        }
        out.objects += OBJECT_SIZE;
    }
}

/// An instance's stream records with their header, in whole quadwords.
const fn stream_size(parts: u32) -> u32 {
    (12 * parts + 31) & !15
}

impl Out {
    /// Room for an instance's stream records: puts the buffer out when they don't fit.
    fn stream_room(&mut self, ls: &mut Ls, mfc: &mut dyn Mfc, size: u32) {
        if self.stream + size <= self.stream_end {
            return;
        }
        if self.stream_ea != 0 {
            put_wait(ls, mfc, STREAM, self.stream_ea, self.stream);
            self.stream_ea = self.stream_ea.wrapping_add(self.stream);
            let left = ls.w(CTX + 0x114).wrapping_sub(self.stream_ea) as i32;
            self.stream_end = (left.max(0) as u32).min(STREAM_SIZE);
            if self.stream_end <= STREAM_LOW {
                // Full: the rest is built over and over in the buffer and goes nowhere.
                ls.set_w(CTX + 0x110, self.stream_ea);
                set_half(ls, CTX + 0x162, 1);
                self.stream_ea = 0;
                self.list_step = 0;
                self.stream_end = STREAM_SIZE;
            }
        } else {
            self.stream_end = STREAM_SIZE;
        }
        self.stream = 0;
    }

    /// Zeroes the next `size` bytes of the stream where nothing of this job's was yet: the parts
    /// that don't show leave their records as they are.
    fn new_stream(&mut self, ls: &mut Ls, size: u32) {
        let end = self.stream + size;
        if end > self.stream_used {
            clear(ls, STREAM + self.stream_used, end - self.stream_used);
            self.stream_used = end;
        }
    }

    fn put_draws(&mut self, ls: &Ls, mfc: &mut dyn Mfc, wait: bool) {
        let size = self.draws - DRAWS;
        self.draws_used = self.draws_used.max(self.draws);
        mfc.dma(ls, DRAWS, self.draws_ea, size, 0, cmd::PUT);
        if wait {
            mfc.wait_all(1);
        }
        self.draws_ea = self.draws_ea.wrapping_add(size);
        self.draws = DRAWS;
    }
}

/// Gathers a batch's records and lists the ones that are switched on.
fn gather(ls: &mut Ls, mfc: &mut dyn Mfc, pointers: u32, n: u32, on: &mut [u32; 32]) -> usize {
    for i in 0..n {
        let ea = ls.w(pointers + 4 * i);
        ls.set_w(DMA_LIST + 8 * i, RECORD_SIZE);
        ls.set_w(DMA_LIST + 8 * i + 4, ea);
    }
    mfc.dma(ls, RECORDS, DMA_LIST, 8 * n, 0, cmd::GETL);
    mfc.wait_all(1);
    if byte(ls, GROUP + 0xE) & 1 != 0 {
        return 0;
    }
    let mut kept = 0;
    for i in 0..n {
        let rec = RECORDS + RECORD_SIZE * i;
        let id = half(ls, rec + 0x7C);
        if byte(ls, HIDDEN + (id >> 3)) >> (id & 7) & 1 == 0 && byte(ls, rec + 0x5E) & 2 == 0 {
            on[kept] = rec;
            kept += 1;
        }
    }
    kept
}

/// Draws one instance; false when the context's instances are used up.
fn instance(
    ls: &mut Ls,
    mfc: &mut dyn Mfc,
    f: Fpu,
    out: &mut Out,
    (v, g): (&View, &Group),
    (index, s): (u32, Shown),
    nearest: &mut u32,
) -> bool {
    let far = f.fm(s.dist, f.fm(v.scale, ls.w(s.rec + 0x6C)));
    if gt(*nearest, far) {
        *nearest = far;
    }
    if out.budget <= 0 {
        return false;
    }
    let depth = if gt(s.depth, LOD_MAX) {
        LOD_MAX
    } else {
        s.depth
    };
    out.stream_room(ls, mfc, stream_size(g.parts));
    out.new_stream(ls, stream_size(g.parts));
    let flags = byte(ls, s.rec + 0x5E);
    let far8 = to_uint(far, 8);
    let visible = s.parts & (!0u64).checked_shl(g.skip).unwrap_or(0);
    let mut p = Parts {
        v,
        g,
        f,
        s,
        id: out.serial << 16,
        first: flags & 1 != 0,
        plain: flags & 4 != 0,
        far,
        far8,
        far1: far8 >> 8,
        depth: to_uint(depth, 0),
        stream: STREAM + out.stream,
        live: visible,
    };
    ls.set_w(p.stream, (visible >> 32) as u32);
    ls.set_w(p.stream + 4, visible as u32);
    set_half(ls, p.stream + 8, out.serial);
    let end = p.run(ls, mfc, out, visible);
    if end == out.draws {
        ls.set_w(p.stream, (p.live >> 32) as u32);
        ls.set_w(p.stream + 4, p.live as u32);
        if g.skip != g.parts {
            return true;
        }
        if out.room > 1 {
            p.whole(ls, out);
        }
    } else {
        out.draws = end;
    }
    let count = COUNTS + 2 * index;
    set_half(ls, count, half(ls, count) + 1);
    p.object(ls, out);
    out.objects_ea = out.objects_ea.wrapping_add(OBJECT_SIZE);
    out.budget -= 1;
    out.serial = out.serial.wrapping_add(1);
    out.objects_left -= 1;
    if out.objects_left == 0 {
        let size = out.objects - OBJECTS;
        put_wait(ls, mfc, OBJECTS, out.objects_ea.wrapping_sub(size), size);
        out.objects = OBJECTS;
        out.objects_left = OBJECTS_MAX;
    }
    if out.draws > DRAWS_FULL {
        out.put_draws(ls, mfc, true);
    }
    true
}

/// One group's instances (its record is at [`GROUP`]); false when the job is out of instances.
fn group(
    ls: &mut Ls,
    mfc: &mut dyn Mfc,
    f: Fpu,
    out: &mut Out,
    v: &View,
    (index, instances): (u32, u32),
) -> bool {
    let parts = byte(ls, GROUP + 0xF);
    let ea = |i: u32| ls.w(GROUP + 4 * i);
    let pointers = (4 * instances + 15) & !15;
    mfc.dma(ls, PARTS, ea(0), PART_SIZE * parts, 0, cmd::GET);
    mfc.dma(ls, BOXES, ea(1), BOX_SIZE * parts, 0, cmd::GET);
    mfc.dma(ls, POINTERS, ea(2), pointers, 0, cmd::GET);
    let g = Group {
        parts,
        draw_to: ls.w(GROUP + 0x1C),
        slots_to: ls.w(GROUP + 0x70),
        parts_ea: ea(0),
        index_base: ls.w(GROUP + 0x10),
        vertex_base: ls.w(GROUP + 0x14),
        skip: byte(ls, GROUP + 0x7C) >> 2,
    };
    for i in 0..16 {
        ls.set_q(SLOTS + 16 * i, Q([FAR; 4]));
    }
    mfc.wait_all(1);
    let mut nearest = FAR;
    let mut done = 0;
    while done < instances {
        let n = (instances - done).min(BATCH);
        let mut on = [0; 32];
        let kept = gather(ls, mfc, POINTERS + 4 * done, n, &mut on);
        let mut shown = [Shown::default(); 32];
        let mut m = 0;
        for &rec in &on[..kept] {
            let Some((mut s, inside)) = v.cull(f, ls, rec, g.draw_to) else {
                continue;
            };
            if inside {
                s.parts = 1u64.checked_shl(parts).unwrap_or(0).wrapping_sub(1);
            } else {
                let r = tie_box::parts(ls, f, CTX, rec, [GROUP + 0x50, GROUP + 0x40], BOXES, parts);
                s.parts = u64::from(r[0]) << 32 | u64::from(r[1]);
                if s.parts == 0 {
                    continue;
                }
            }
            shown[m] = s;
            m += 1;
        }
        for &s in &shown[..m] {
            if !instance(ls, mfc, f, out, (v, &g), (index, s), &mut nearest) {
                return false;
            }
        }
        done += n;
    }
    ls.set_w(NEAREST + 4 * index, nearest);
    true
}

/// The job as its main function is called: with registers, and memory that was cleared.
pub fn run(ls: &mut Ls, r: &mut Regs, mfc: &mut dyn Mfc, f: Fpu) {
    work(ls, mfc, f, r[3][0]);
    // The DMA guard's check of the last PUT leaves the end address in r3.
    r[3] = r[3].map(|x| x.wrapping_add(CTX_SIZE));
}

/// The job on the context at `ctx`. It needs nothing in local store.
pub fn work(ls: &mut Ls, mfc: &mut dyn Mfc, f: Fpu, ctx: u32) {
    mfc.dma(ls, CTX, ctx, CTX_SIZE, 0, cmd::GET);
    mfc.wait_all(1);
    let c = |ls: &Ls, a: u32| ls.w(CTX + a);
    mfc.dma(ls, HIDDEN, c(ls, 0x120), HIDDEN_SIZE, 0, cmd::GET);
    let counts = c(ls, 0xEC).max(2 * half(ls, CTX + 0xF4));
    clear(ls, COUNTS, (counts + 15) & !15);
    // An object record's place in its group's list can lie past the list's end.
    clear(ls, POINTERS, 4 * MAX_INSTANCES);
    clear(ls, NEAREST, (half(ls, CTX + 0xF6) + 15) & !15);
    for i in 0..4 * (half(ls, CTX + 0xF6) >> 6) {
        ls.set_q(NEAREST + 16 * i, Q([FAR; 4]));
    }
    let v = View::read(ls);
    let stream_ea = c(ls, 0x110);
    let mut out = Out {
        draws: DRAWS,
        draws_ea: c(ls, 0xD0),
        objects: OBJECTS,
        objects_ea: c(ls, 0xD8),
        objects_left: OBJECTS_MAX,
        budget: c(ls, 0xDC) as i32,
        room: c(ls, 0xD4).wrapping_sub(1) as i32,
        serial: 0,
        seconds: 0,
        stream_ea,
        stream: 0,
        stream_end: STREAM_SIZE,
        stream_used: 0,
        draws_used: DRAWS,
        listed: 0,
        list_step: u32::from(stream_ea.wrapping_sub(1) as i32 >= 0),
        class_ea: 0,
    };
    let (first, mut slots_ea) = (c(ls, 0xF0), c(ls, 0xFC));
    let groups = half(ls, CTX + 0xF4);
    for i in 0..groups {
        mfc.dma(
            ls,
            GROUP,
            first.wrapping_add(GROUP_SIZE * i),
            GROUP_SIZE,
            0,
            cmd::GET,
        );
        if i != 0 && slots_ea != 0 {
            mfc.dma(ls, SLOTS, slots_ea, 256, 0, cmd::PUT);
            slots_ea = slots_ea.wrapping_add(256);
        }
        mfc.wait_all(1);
        let n = half(ls, GROUP + 0xC).min(MAX_INSTANCES);
        if n != 0 && !group(ls, mfc, f, &mut out, &v, (i, n)) {
            break;
        }
    }
    if groups != 0 {
        if slots_ea != 0 {
            mfc.dma(ls, SLOTS, slots_ea, 256, 0, cmd::PUT);
        }
        let size = out.objects - OBJECTS;
        if size != 0 {
            let ea = out.objects_ea.wrapping_sub(size);
            mfc.dma(ls, OBJECTS, ea, size, 0, cmd::PUT);
        }
        if out.draws > DRAWS {
            out.put_draws(ls, mfc, false);
        }
    }
    if out.stream_ea != 0 {
        mfc.dma(ls, STREAM, out.stream_ea, out.stream, 0, cmd::PUT);
        ls.set_w(CTX + 0x110, out.stream_ea.wrapping_add(out.stream));
    }
    let list_ea = c(ls, 0xE0);
    if list_ea != 0 {
        let size = (4 * out.listed + 15) & !15;
        mfc.dma(ls, STREAM_LIST, list_ea, size, 0, cmd::PUT);
    }
    // What was written: the draw entries, the object records and the second entries.
    let draws = out.draws_ea.wrapping_sub(c(ls, 0xD0)) as i32 >> 4;
    let objects = out.objects_ea.wrapping_sub(c(ls, 0xD8)) as i32 >> 8;
    let mut seconds = out.seconds;
    if seconds == 0xFFFF && half(ls, CTX + 0x12C) == 0 {
        seconds = 0;
    }
    ls.set_w(CTX + 0x150, draws as u32);
    ls.set_w(CTX + 0x154, objects as u32);
    ls.set_w(CTX + 0x15C, seconds);
    let (counts, nearest) = (c(ls, 0xE8), c(ls, 0xF8));
    mfc.dma(ls, COUNTS, counts, c(ls, 0xEC), 0, cmd::PUT);
    let size = half(ls, CTX + 0xF6);
    mfc.dma(ls, NEAREST, nearest, size, 0, cmd::PUT);
    set_half(ls, CTX + 0x160, out.listed);
    mfc.dma(ls, CTX, ctx, CTX_SIZE, 0, cmd::PUT);
    mfc.wait_all(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A group whose parts are all skipped is drawn whole, which reads local store at a main memory
    /// address; any other leaves the job to what it brings.
    #[test]
    fn a_group_drawn_whole_reads_what_it_finds() {
        let word = |whole: Option<u32>| {
            move |ea: u32| match ea {
                0x10F0 => 0x4000,
                0x10F4 => 3 << 16 | 7,
                _ => {
                    let (i, at) = ((ea - 0x4000) / GROUP_SIZE, (ea - 0x4000) % GROUP_SIZE);
                    assert!(i < 3);
                    match at {
                        0xC => 0x20_0005,
                        0x7C => {
                            if whole == Some(i) {
                                5 << 26
                            } else {
                                2 << 26 | 5
                            }
                        }
                        _ => panic!("{at:X}"),
                    }
                }
            }
        };
        assert!(!reads_what_it_finds(0x1000, word(None)));
        assert!((0..3).all(|i| reads_what_it_finds(0x1000, word(Some(i)))));
    }
}
