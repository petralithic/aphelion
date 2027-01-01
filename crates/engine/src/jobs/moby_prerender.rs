//! Moby prerender (SPU job GUID 430F5602, `MobyPreRender`, job_B5FC80), the whole job: its main
//! function at local store 0x14A0. Mobies are the moving objects.
//!
//! r3 is the address of a 1280-byte context, r4 the array of 384-byte moby records and r5 the
//! index of the last one. For each record the job tests its sphere against its draw distance,
//! the frustum, last frame's occlusion result and, for one that casts a shadow, the frustum
//! along the light. A moby that shows or casts gets an entry in the job's output lists, room for
//! its joint matrices and, the first time in a frame, a constants block from a heap the SPU jobs
//! and the PPU share ([`heap_take`]).
//!
//! The records go round four slots while the next ones come in and the last ones go back, so
//! each is written in place. The lists follow the occlusion table in local store and go out
//! whole at the end. Addresses, DMA and its order are the lifted code's; the stack frame isn't
//! kept ([`dead`]).

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::fields::{
    HALF, LockMfc, NEAR_ONE, Planes, all, all_over, byte, clear, distances, gt, half, heap_take,
    lower, planes, set_byte, set_half,
};
use super::spu_ops::{Regs, W};

const CTX: u32 = 0x1F80;
const CTX_SIZE: u32 = 1280;
const RECORDS: u32 = 0x2480;
const RECORD_SIZE: u32 = 384;
/// Each slot's class block (256 bytes): its meshes and matrix count.
const CLASSES: u32 = 0x2A80;
const CLASS_SIZE: u32 = 256;
/// Last frame's occlusion results, a byte each; the lists come after.
const OCCLUSION: u32 = 0x2E80;
/// Where the lists end, and where the occlusion table is.
const LISTS_END: u32 = 0x2_5E80;
const OCCLUSION_AT: u32 = 0x2_5E90;
/// What a new constants block starts as.
const BLOCK: u32 = 0x2_5EA0;
/// How much of it is zeros: up to a word of the program's start, which ends the cleared memory.
const BLOCK_SIZE: u32 = 0x400;
/// The heap's lock line, in the context.
const HEAP: u32 = 0x43C;
const DMA_MAX: u32 = 16384;
const NONE: u32 = 0xFFFF;
const FAR: u32 = 0x4680_0000; // 16384.0
/// A list's last entry number, and the shadow list's.
const LIST_MAX: u32 = 1023;
const SHADOWS_MAX: u32 = 127;
/// A moby this solid casts a shadow (0.98), and one fading through a half does too.
const SOLID: u32 = 0x3F7A_E147;
const HALF_FROM: u32 = 0x3EFF_FEB0;
const HALF_TO: u32 = 0x3F00_00A7;

/// The frames of the main function, the moby loop and the heap's, in bytes.
const FRAMES: u32 = 272 + 3232 + 288;

/// The part of local store the job leaves different from the lifted code: its own stack frames,
/// for the stack pointer it was called with. Nothing reads them once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    r1.wrapping_sub(FRAMES)..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is where the frames fit.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= BLOCK + 0x4000 && r1 < 0x3_FFE0
}

/// An output list: where its next entry goes and how many it has.
#[derive(Clone, Copy)]
struct List {
    base: u32,
    entry: u32,
    count: u32,
}

impl List {
    const fn new(base: u32, entry: u32) -> Self {
        Self {
            base,
            entry,
            count: 0,
        }
    }
    const fn size(self) -> u32 {
        self.entry * self.count
    }
    /// The next entry's local store address.
    const fn push(&mut self) -> u32 {
        let at = self.base + self.size();
        self.count += 1;
        at
    }
}

/// The context's values, and the lists.
struct Job {
    f: Fpu,
    /// The view being drawn, and its bit in the records' flags.
    view: u32,
    bit: u32,
    camera: W,
    planes: Planes,
    /// The frustum for shadows, with one of two far distances.
    shadow_planes: [Planes; 2],
    /// Draw distances' scale.
    range: u32,
    /// The row of the view matrix that gives depth, by the point's x, y, z and 1.
    depth: W,
    /// Which mobies in four are asked about again this frame.
    turn: u32,
    /// The pose and the caster whose data other views use.
    pose_of: u32,
    caster_of: u32,
    /// Shadows are on, and how far they reach (a moby's own when it isn't over 0).
    shadows: bool,
    reach: u32,
    reach_default: u32,
    /// This frame's number.
    frame: u32,
    draws_ea: u32,
    occlusion_size: u32,
    /// Room for joint matrices in main memory.
    poses: u32,
    poses_left: u32,
    /// The lock line's place in local store.
    line: u32,
    /// Every moby to draw or cast (32 bytes), the ones that show (16), the ones to ask the
    /// occlusion test about (8), poses to make (32) and shadow casters (16).
    draws: List,
    shown: List,
    asked: List,
    posed: List,
    casters: List,
    /// A byte a class, how many show or cast; and a float a class, the nearest.
    counts: u32,
    nearest: u32,
}

/// A record being worked on.
#[derive(Clone, Copy)]
struct Moby {
    index: u32,
    rec: u32,
    class: u32,
    ea: u32,
}

const fn add(a: W, b: W) -> W {
    [
        a[0].wrapping_add(b[0]),
        a[1].wrapping_add(b[1]),
        a[2].wrapping_add(b[2]),
        a[3].wrapping_add(b[3]),
    ]
}

/// `a` with its words moved `n` to the left, round.
const fn turned(a: W, n: usize) -> W {
    [a[n & 3], a[(n + 1) & 3], a[(n + 2) & 3], a[(n + 3) & 3]]
}

const fn slot(i: u32) -> u32 {
    RECORDS + RECORD_SIZE * i
}

/// The context's size at `a`, in whole quadwords.
fn w_end(ls: &Ls, a: u32) -> u32 {
    (ls.w(CTX + a) + 15) & !15
}

impl Job {
    /// Reads the context and lays the lists out behind the occlusion table.
    fn new(ls: &mut Ls, f: Fpu, sp: u32) -> Self {
        let w = |a: u32| ls.w(CTX + a);
        let q = |a: u32| ls.q(CTX + a).0;
        // The size words of the seven lists, added up in whole quadwords as the SPU code does.
        let draws = ls.q(LISTS_END).0;
        let shown = add(draws, q(0x460));
        let asked = add(shown, turned(q(0x460), 2));
        let posed = add(asked, turned(q(0x470), 1));
        let casters = add(posed, q(0x480));
        let counts = add(casters, turned(q(0x480), 3));
        let nearest = add(counts, turned(q(0x490), 2));
        let end = add(nearest, q(0x4A0));

        let view = w(0x430);
        let range = w(0x434);
        let shadow = |scale: u32| {
            let far = f.fs(f.fs(f.fm(scale, range), w(0x3D0)), w(0x2C));
            let mut p = planes(ls, CTX + 0x80);
            p[1][3][3] = far;
            p
        };
        let nearest_size = w(0x4A0);
        let job = Self {
            f,
            view,
            bit: shl(1, view),
            camera: q(0),
            planes: planes(ls, CTX + 0x80),
            shadow_planes: [shadow(w(0x454)), shadow(w(0x458))],
            range,
            depth: [w(0x108), w(0x118), w(0x128), w(0x138)],
            turn: w(0x428),
            pose_of: w(0x42C),
            caster_of: w(0x444),
            shadows: w(0x440) != 0,
            reach: w(0x44C),
            reach_default: w(0x450),
            frame: w(0x448),
            draws_ea: w(0x45C),
            occlusion_size: w(0x424),
            poses: w(0x4A4),
            poses_left: w(0x4A8),
            line: (sp - FRAMES + 159) & !127,
            draws: List::new(draws[0], 32),
            shown: List::new(shown[0], 16),
            asked: List::new(asked[0], 8),
            posed: List::new(posed[0], 32),
            casters: List::new(casters[0], 16),
            counts: counts[0],
            nearest: nearest[0],
        };
        ls.set_q(LISTS_END, Q(end));
        clear(ls, job.counts, w_end(ls, 0x498));
        clear(ls, job.nearest, w_end(ls, 0x4A0));
        for i in 0..4 * (nearest_size >> 6) {
            ls.set_q(job.nearest + 16 * i, Q([FAR; 4]));
        }
        job
    }

    /// The last occlusion result asked for: 0 when the moby was hidden. Each is read once.
    fn answer(&self, ls: &mut Ls, rec: u32) -> u32 {
        let at = rec + 0x108 + 2 * self.view;
        let i = half(ls, at);
        if i == NONE {
            return 1;
        }
        set_half(ls, at, NONE);
        if self.occlusion_size > i {
            byte(ls, OCCLUSION + i)
        } else {
            1
        }
    }

    /// The distance from the camera to the moby's sphere, or None past its draw distance.
    fn distance(&self, ls: &Ls, rec: u32, s: W) -> Option<u32> {
        let f = self.f;
        let range = f.fm(ls.w(rec + 0x110), self.range);
        let v = f.fs4(self.camera, s);
        let [x, y, z, _] = f.fm4(v, v);
        let d = f.fa(f.fa(x, y), z);
        if gt(d, f.fm(range, range)) {
            return None;
        }
        let inv = float::fi(d, float::frsqest(d));
        let len = f.fm(inv, d);
        let len = f.fma(f.fnms(inv, len, NEAR_ONE), f.fm(len, HALF), len);
        let dist = f.fs(len, s[3]);
        Some(if gt(dist, 0) { dist } else { 0 })
    }

    /// Whether the moby's shadow may show: its sphere, or the sphere as far along the light as
    /// the shadow reaches, is inside each plane.
    fn casts(&self, ls: &Ls, rec: u32, flags: u32, s: W) -> bool {
        let f = self.f;
        if flags >> 20 & 1 == 0 || self.casters.count > SHADOWS_MAX || !self.shadows {
            return false;
        }
        let light = ls.q(CTX + 0x400 + (flags >> 8 & 16)).0;
        let reach = if gt(self.reach, 0) {
            self.reach
        } else {
            ls.w(rec + 0x134)
        };
        let reach = if gt(0, reach) {
            self.reach_default
        } else {
            reach
        };
        let far = f.fma4(light, all(reach), s);
        let p = &self.shadow_planes[(flags >> 23 & 1) as usize];
        let (near, far) = (distances(f, p, s), distances(f, p, far));
        let higher = |i: usize| -> W {
            std::array::from_fn(|l| {
                if gt(near[i][l], far[i][l]) {
                    near[i][l]
                } else {
                    far[i][l]
                }
            })
        };
        all_over(lower(higher(0), higher(1)), all(f.fs(0, s[3])))
    }

    fn moby(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc, m: Moby) {
        let Moby { rec, class, .. } = m;
        let kind = half(ls, rec + 0x50);
        if kind == NONE {
            return;
        }
        let seen = byte(ls, rec + 0x6E);
        set_byte(ls, rec + 0x6E, seen & !shl(17, self.view));
        let (flags, state) = (ls.w(rec + 0x68), half(ls, rec + 0x6C));
        if flags & 0x8_0001 != 0 || byte(ls, rec + 0x100 + self.view) & 1 != 0 || state & 4 != 0 {
            set_half(ls, rec + 0x6C, state & !4);
            return;
        }
        let answer = self.answer(ls, rec);
        let s = ls.q(rec + 0x70).0;
        let Some(dist) = self.distance(ls, rec, s) else {
            return;
        };
        let [a, b] = distances(self.f, &self.planes, s);
        let visible =
            all_over(lower(a, b), all(s[3] ^ 1 << 31)) && !super::tiny::skipped(dist, s[3]);
        // Ask about it again: always once it was hidden, else every fourth frame.
        if visible
            && gt(dist, self.f.fa(s[3], s[3]))
            && (seen & self.bit == 0 || answer == 0 || m.index & 3 == self.turn)
            && self.asked.count <= LIST_MAX
        {
            let at = self.asked.push();
            ls.set_w(at, m.ea.wrapping_add(0x108));
            ls.set_w(at + 4, m.ea.wrapping_add(0x70));
        }

        let joints = half(ls, class + 0x1C);
        let size = 48 * ((joints + 1) & !1);
        if size > self.poses_left || self.draws.count > LIST_MAX {
            return;
        }
        let (pose_of, used) = (ls.w(rec + 0x160), ls.w(rec + 0x16C));
        let held = pose_of != 0 && used & self.bit == 0;
        let shows = visible
            && self.shown.count <= LIST_MAX
            && (answer != 0 || flags & 0x400 != 0 || held && used & 16 != 0);
        let casts = self.casts(ls, rec, flags, s);
        let caster = ls.w(rec + 0x170) & 0xFFFF == self.caster_of;
        let draw = self.draws_ea.wrapping_add(self.draws.size());
        if casts || caster || shows {
            let pose = if held && pose_of == self.pose_of {
                ls.w(rec + 0x168)
            } else {
                let at = self.poses;
                self.poses = at.wrapping_add(size);
                self.poses_left -= size;
                at
            };
            self.draw(ls, mfc, m, (joints, pose));
            if caster {
                ls.set_w(rec + 0x174, draw);
            }
        }
        if shows {
            self.show(ls, m, kind, (dist, draw), s);
        }
        let fade = ls.w(rec + 0x14C);
        let listed = casts && (gt(fade, SOLID) || gt(fade, HALF_FROM) && gt(HALF_TO, fade));
        if listed {
            let bits = byte(ls, rec + 0x6E) | shl(16, self.view);
            set_byte(ls, rec + 0x6E, bits);
            let at = self.casters.push();
            ls.set_w(at, m.ea);
            ls.set_w(at + 4, draw);
            ls.set_w(at + 8, 0);
            ls.set_w(at + 12, 0);
        }
        let count = byte(ls, self.counts + kind) + u32::from(shows || listed);
        set_byte(ls, self.counts + kind, count);
    }

    /// The moby's draw entry, with its pose's (when it has joints) and its constants block.
    fn draw(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc, m: Moby, (joints, pose): (u32, u32)) {
        let Moby { rec, class, .. } = m;
        if joints != 0 {
            let at = self.posed.push();
            let first = i32::from(ls.h(class + 0x10) as i16) << 6;
            let bones = ls.w(class + 0x28).wrapping_add(first as u32);
            ls.set_q(at, Q([pose, m.ea, ls.w(rec + 0x98), bones]));
            ls.set_w(at + 16, ls.w(rec + 0xD0));
            ls.set_w(at + 20, joints);
            ls.set_w(at + 24, 0);
            ls.set_w(at + 28, 0);
        }
        let last = ls.w(rec + 0x178);
        if half(ls, rec + 0x6C) & 0x100 != 0 && last != self.frame {
            // The block it had last frame, for motion blur.
            let old = if self.frame.wrapping_sub(1) == last {
                ls.w(rec + 0x17C)
            } else {
                0
            };
            ls.set_w(rec + 0x168, old);
        }
        if last != self.frame {
            let size = (4 * half(ls, rec + 0x124) + 15) & !15;
            let block = heap_take(ls, mfc, ls.w(CTX + HEAP), size, 16, self.line);
            ls.set_w(rec + 0x178, self.frame);
            ls.set_w(rec + 0x17C, block);
            mfc.dma(ls, BLOCK, block, size, 2, cmd::PUT);
        }
        let at = self.draws.push();
        let [x, y, z, _] = ls.q(rec + 0x30).0;
        ls.set_q(at, Q([x, y, z, ls.w(class + 0x70)]));
        let mesh = [ls.w(class + 0x3C), ls.w(class + 0x38)];
        let block = ls.w(rec + 0x17C);
        ls.set_q(at + 16, Q([pose, mesh[0], mesh[1], block]));
    }

    /// Lists a moby that shows, `draw` its draw entry's address.
    fn show(&mut self, ls: &mut Ls, m: Moby, kind: u32, (dist, draw): (u32, u32), s: W) {
        let f = self.f;
        let near = self.nearest + 4 * kind;
        if gt(ls.w(near), dist) {
            ls.set_w(near, dist);
        }
        let bits = byte(ls, m.rec + 0x6E) | self.bit;
        set_byte(ls, m.rec + 0x6E, bits);
        let [x, y, z, w] = self.depth;
        let depth = f.fma(x, s[0], f.fm(y, s[1]));
        let depth = f.fa(f.fma(z, s[2], depth), w);
        let at = self.shown.push();
        ls.set_q(at, Q([m.ea, draw, dist, depth]));
    }

    /// Puts the lists out and their counts in the context.
    fn finish(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc) {
        // The entries to ask about go out in whole quadwords.
        let asked = self.asked;
        if asked.count & 1 != 0 {
            let at = self.asked.push();
            ls.set_w(at, 0);
            ls.set_w(at + 4, 0);
            self.asked = asked;
        }
        let w = |a: u32| ls.w(CTX + a);
        for (l, ea) in [
            (self.draws, w(0x45C)),
            (self.shown, w(0x464)),
            (self.posed, w(0x47C)),
        ] {
            let mut done = 0;
            while done < l.size() {
                let n = (l.size() - done).min(DMA_MAX);
                mfc.dma(ls, l.base + done, ea.wrapping_add(done), n, 0, cmd::PUT);
                done += n;
            }
        }
        for (at, ea, size) in [
            (self.asked.base, w(0x470), (self.asked.size() + 15) & !15),
            (self.casters.base, w(0x488), self.casters.size()),
            (self.counts, w(0x494), w(0x498)),
            (self.nearest, w(0x49C), w(0x4A0)),
        ] {
            mfc.dma(ls, at, ea, size, 0, cmd::PUT);
        }
        for (a, v) in [
            (0x46C, self.shown.count),
            (0x478, self.asked.count),
            (0x484, self.posed.count),
            (0x490, self.casters.count),
            (0x4A8, self.poses_left),
        ] {
            ls.set_w(CTX + a, v);
        }
    }
}

/// shl: a shift of 32 or more leaves nothing.
fn shl(x: u32, by: u32) -> u32 {
    x.checked_shl(by & 63).unwrap_or(0)
}

/// The job as its main function is called: with registers, and memory that was cleared.
pub fn run(ls: &mut Ls, r: &mut Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    work(ls, mfc, f, r[1][0], [r[3][0], r[4][0], r[5][0]]);
    // The DMA guard's check of the last PUT leaves the end address in r3.
    r[3] = r[3].map(|x| x.wrapping_add(CTX_SIZE));
}

/// The job on the context at `ctx`: the mobies' records from `first` to number `last`. It needs
/// nothing in local store, and works below `sp`.
pub fn work(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, sp: u32, [ctx, first, last]: [u32; 3]) {
    // The first turn puts out a slot nothing was read into, and a new block starts as zeros.
    clear(ls, slot(3), RECORD_SIZE);
    clear(ls, BLOCK, BLOCK_SIZE);
    let end = first.wrapping_add(last.wrapping_mul(RECORD_SIZE));
    mfc.dma(ls, RECORDS, first, RECORD_SIZE, 0, cmd::GET);
    mfc.dma(ls, CTX, ctx, CTX_SIZE, 0, cmd::GET);
    mfc.wait_all(1);
    ls.set_q(OCCLUSION_AT, Q([OCCLUSION; 4]));
    let table = turned(ls.q(CTX + 0x420).0, 1).map(|n| n.wrapping_add(127) & !127);
    ls.set_q(LISTS_END, Q(add(table, [OCCLUSION; 4])));
    mfc.dma(ls, OCCLUSION, ls.w(CTX + 0x420), table[0], 0, cmd::GET);
    let second = first.wrapping_add(RECORD_SIZE).min(end);
    mfc.dma(ls, slot(1), second, RECORD_SIZE, 0, cmd::GET);
    let get_class = |ls: &Ls, mfc: &mut dyn LockMfc, i: u32| {
        if half(ls, slot(i) + 0x50) != NONE {
            let ea = ls.w(slot(i) + 0x54);
            mfc.dma(ls, CLASSES + CLASS_SIZE * i, ea, CLASS_SIZE, 0, cmd::GET);
        }
    };
    get_class(ls, mfc, 0);

    let mut job = Job::new(ls, f, sp);
    let mut ea = first.wrapping_sub(RECORD_SIZE);
    let mut ahead = first.wrapping_add(2 * RECORD_SIZE);
    let mut index = 0;
    loop {
        let at = index & 3;
        mfc.wait_all(1);
        // The record before this one goes back. The first turn puts whatever its slot has over
        // the first record, which goes back itself on the next.
        let back = slot((at + 3) & 3);
        mfc.dma(ls, back, ea.max(first), RECORD_SIZE, 0, cmd::PUT);
        ea = ea.wrapping_add(RECORD_SIZE);
        ahead = ahead.min(end);
        mfc.dma(ls, slot((at + 2) & 3), ahead, RECORD_SIZE, 0, cmd::GET);
        get_class(ls, mfc, (at + 1) & 3);
        let m = Moby {
            index,
            rec: slot(at),
            class: CLASSES + CLASS_SIZE * at,
            ea,
        };
        job.moby(ls, mfc, m);
        index += 1;
        if index > last {
            if ea != 0 {
                mfc.dma(ls, slot(at), ea, RECORD_SIZE, 0, cmd::PUT);
            }
            break;
        }
        ahead = ahead.wrapping_add(RECORD_SIZE);
    }
    job.finish(ls, mfc);
    mfc.dma(ls, CTX, ctx, CTX_SIZE, 0, cmd::PUT);
    mfc.wait_all(5);
}
