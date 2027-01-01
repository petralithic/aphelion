//! Dust in the air (SPU job GUID 439E4A02, job_B5E400), the whole job: its main function at local
//! store 0xE50.
//!
//! The space round the camera is cut into cells of one unit. An octree from the camera's block of 16
//! finds the ones in view, and each cell then has its own motes: how many comes from the density
//! and the cell's place, so a cell looks the same whenever it's seen. A mote has a fixed place in
//! its cell and drifts along a curve through random numbers. The job writes where it is on the
//! screen now and where it was the last frame, for motion blur.
//!
//! r3 is the job's settings, 160 bytes: + 00 the grid's corner, + 20 the wind, + 40 the addresses of
//! the view's six planes, the camera's place and the two frames' matrices, + 50 where the list of
//! motes ends, + 60 the time (y) and how much of it a frame is (x), + 70 the density for this frame
//! and the last and how far the motes drift for each, + 80 the depth the far plane goes to (z) and
//! the motes' size (w). The count goes to + 80.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{Fpu, fcgt, fi, frest, is_zero};
use perihelion_runtime::spu::ls::{Ls, Mfc, cmd};

use super::fields::{Planes, distances, from_int, from_uint, to_int, to_uint};
use super::lanes::{Lanes, ONE, SIGN, run};
use super::particles::parent::words;
use super::simd::inlined;
use super::spu_ops::{Regs, W};

const MATRICES: u32 = 0x1_C040;
const PLANES: u32 = 0x1_C0C0;
const CAMERA: u32 = 0x1_C140;
const SETTINGS: u32 = 0x1_C170;
const COUNT: u32 = 0x1_C210;
/// The motes go out from two buffers in turn, each with its tag.
const BUFFERS: [u32; 2] = [0x6080, 0xA080];
const TAGS: [u32; 2] = [2, 3];
/// How many motes a buffer holds, and a mote's size.
const ROOM: u32 = 512;
const MOTE: u32 = 32;
/// The most blocks of a size that are cut further.
const MOST: usize = 160;

const MINUS: u32 = ONE | SIGN;
const TWO: u32 = 0x4000_0000;
const THREE: u32 = 0x4040_0000;
/// 1000.5, which makes a cell's place a whole number that isn't negative.
const TO_CELL: u32 = 0x447A_2000;
const OVER_512: u32 = 0x3B00_0000;
const LEAST_WIND: u32 = 0x3727_C5AC;

/// The weights of a curve's two ends and of its slopes there, by the powers of the way along it.
const CURVE: [W; 4] = [
    [ONE, 0, 0, 0],
    [0, 0, ONE, 0],
    [THREE | SIGN, THREE, TWO | SIGN, MINUS],
    [TWO, TWO | SIGN, ONE, ONE],
];

const RANDOMS: usize = 512;
static RANDOM: [W; RANDOMS] = random();

/// The job's random numbers from -1 to 1, which are the same every time.
const fn random() -> [W; RANDOMS] {
    let mut all = [[0; 4]; RANDOMS];
    let mut s: W = [0x3141_5926, 0x1414_2135, 0x2718_2818, 0x1234_5678];
    let mut i = 0;
    while i < RANDOMS {
        let mut next = [0; 4];
        let mut k = 0;
        while k < 4 {
            all[i][k] = (f32::from_bits(s[k] & 0x7F_FFFF | TWO) - 3.0).to_bits();
            next[k] = (s[k] << 1 | (s[k] >> 5 & 1) ^ s[k] >> 31) ^ s[(k + 1) & 3];
            k += 1;
        }
        s = next;
        i += 1;
    }
    all
}

/// The part of local store the job leaves different from the lifted code: what it works in and its
/// stack. Nothing reads them once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    0x4000..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is above what the job works in.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= 0x1_C800 && r1 < 0x3_FFE0
}

/// 1 / x, or 0 when `x` is.
fn over(f: Fpu, x: u32) -> u32 {
    if is_zero(x) {
        return 0;
    }
    let guess = fi(x, frest(x));
    let near = f.fm(ONE, guess);
    f.fma(f.fnms(near, x, ONE), guess, near)
}

/// What every mote of the frame needs.
struct Frame {
    /// This frame's matrix and the last one's.
    now: [W; 4],
    last: [W; 4],
    /// How far the motes drift.
    drift: [W; 2],
}

/// Where the mote is on the screen now and where it was: `place` is where it stays without its
/// drift, `ends` the curve's ends and slopes, and `ways` how far along it is.
#[inline(always)]
fn mote<L: Lanes>(o: &mut L, it: &Frame, cell: W, own: W, ends: [W; 4], ways: [u32; 2]) -> [W; 2] {
    let place = o.fma(L::v([ONE, ONE, ONE, 0]), L::v(own), L::v(cell));
    let [a, b, c, d] = ends.map(L::v);
    let apart = o.fs(a, b);
    let curve = CURVE.map(L::v);
    let mut at = inlined!(|way, drift, m| {
        let m: &[W; 4] = m;
        let way = L::dup(way);
        let h = o.fma(curve[3], way, curve[2]);
        let h = o.fma(h, way, curve[1]);
        let h = o.fma(h, way, curve[0]);
        let h = words::<L>(h).map(L::dup);
        let on = o.fma(apart, h[0], b);
        let on = o.fma(c, h[2], on);
        let on = o.fma(d, h[3], on);
        let p = words::<L>(o.fma(on, L::v(drift), place));
        let m = m.map(L::v);
        let r = o.fma(m[0], L::dup(p[0]), m[3]);
        let r = o.fma(m[1], L::v([p[1], p[1], p[1], p[3]]), r);
        words::<L>(o.fma(m[2], L::dup(p[2]), r))
    });
    [
        at(ways[0], it.drift[0], &it.now),
        at(ways[1], it.drift[1], &it.last),
    ]
}

/// The cells of one unit in view, from the largest blocks down (0x7D0).
fn cells(f: Fpu, planes: [W; 8], origin: W) -> Vec<W> {
    let mut found = vec![origin];
    for level in (0..6).rev() {
        let size = from_uint(1 << level);
        // How far a block reaches towards each plane.
        let reach = planes.map(|p| {
            let [x, y, z, _] = f.fm4(p, [size, size, size, 0]).map(|x| x & !SIGN);
            f.fa(f.fa(x, y), z)
        });
        let view: Planes = [0, 4].map(|b| {
            std::array::from_fn(|k| {
                std::array::from_fn(|i| {
                    let p = planes[b + i][k];
                    if k == 3 { f.fa(p, reach[b + i]) } else { p }
                })
            })
        });
        found.truncate(MOST);
        let mut kept = Vec::with_capacity(8 * found.len());
        for block in found {
            for part in 0..8 {
                let way = |bit: u32| if part & bit == 0 { MINUS } else { ONE };
                let at = f.fma4([size, size, size, 0], [way(1), way(2), way(4), 0], block);
                let [a, b] = distances(f, &view, at);
                let any = a.into_iter().chain(b).fold(0, |a, b| a | b);
                if any & SIGN == 0 && !is_zero(any) {
                    kept.push(at);
                }
            }
        }
        found = kept;
    }
    found
}

struct Cell {
    at: W,
    /// Its first mote's random numbers, for its place and for its drift, and how far along.
    first: [u32; 2],
    way: u32,
    motes: u32,
}

/// What a cell has, from its place in the grid (0x5B0).
fn cell(f: Fpu, mut at: W, origin: W, size: u32, time: u32, density: u32) -> Cell {
    at[3] = size;
    let on = f.fa4(f.fs4(at, origin), [TO_CELL; 4]);
    let [x, y, z] = [0, 1, 2].map(|i| {
        let n = to_int(on[i], 0) & 15;
        RANDOM[n as usize][i] >> 16 & 511
    });
    let place = x ^ y ^ z;
    let along = f.fma(from_int(place), OVER_512, time);
    let whole = to_uint(density, 0);
    let rest = f.fs(density, from_uint(whole));
    Cell {
        at,
        first: [place, to_uint(along, 0).wrapping_sub(x + y + z) & 511],
        way: f.fs(along, from_int(to_int(along, 0))),
        motes: whole.wrapping_add(u32::from(to_uint(rest, 9) > place)),
    }
}

/// The motes on their way out.
struct Out {
    buffer: usize,
    from: u32,
    to: u32,
    ea: u32,
}

impl Out {
    /// Sends what the buffer has and goes on in the other, as far past a line as `ea` is.
    fn send(&mut self, ls: &mut Ls, mfc: &mut dyn Mfc) {
        let size = self.to.wrapping_sub(self.from);
        if size == 0 {
            return;
        }
        mfc.dma(ls, self.from, self.ea, size, TAGS[self.buffer], cmd::PUT);
        self.buffer ^= 1;
        self.ea = self.ea.wrapping_add(size);
        self.from = BUFFERS[self.buffer] + (self.ea & 127);
        self.to = self.from;
    }

    /// Makes room for `motes` more.
    fn room(&mut self, ls: &mut Ls, mfc: &mut dyn Mfc, motes: u32) {
        let used = (self.to - BUFFERS[self.buffer]) / MOTE;
        if motes > ROOM.wrapping_sub(used) {
            self.send(ls, mfc);
            mfc.wait_all(1 << TAGS[self.buffer]);
        }
    }

    fn add(&mut self, ls: &mut Ls, [now, last]: [W; 2]) {
        ls.set_q(self.to, Q(now));
        ls.set_q(self.to + 16, Q(last));
        self.to += MOTE;
    }
}

/// The job as its main function is called: with registers.
pub fn run(ls: &mut Ls, r: &mut Regs, mfc: &mut dyn Mfc, f: Fpu) {
    work(ls, mfc, f, r[3][0]);
    // The tags' bits, as the wait for them leaves them.
    r[3] = [8, 1, 1, 4];
}

/// The job with the settings at `from`. It needs nothing in local store.
pub fn work(ls: &mut Ls, mfc: &mut dyn Mfc, f: Fpu, from: u32) {
    mfc.dma(ls, SETTINGS, from, 160, 0, cmd::GET);
    mfc.wait_all(1);
    let set: [W; 10] = std::array::from_fn(|i| ls.q(SETTINGS + 16 * i as u32).0);
    mfc.dma(ls, PLANES, set[4][0], 128, 0, cmd::GET);
    mfc.dma(ls, CAMERA, set[4][1], 16, 0, cmd::GET);
    mfc.dma(ls, MATRICES, set[4][2], 128, 0, cmd::GET);
    mfc.wait_all(1);
    let mut planes: [W; 8] = std::array::from_fn(|i| ls.q(PLANES + 16 * i as u32).0);
    // Six planes: the first stands in for the two there aren't.
    planes[6] = planes[0];
    planes[7] = planes[0];
    planes[5][3] = f.fs(set[8][2], planes[0][3]);

    let block = f.fs4(ls.q(CAMERA).0, set[0]);
    let block = block.map(|x| from_int(to_int(x, 0) & !15));
    let mut origin = f.fa4(set[0], block);
    origin[3] = ONE;

    let matrix = |ls: &Ls, at: u32| [0, 16, 32, 48].map(|i| ls.q(at + i).0);
    let (mut now, mut last) = (matrix(ls, MATRICES), matrix(ls, MATRICES + 64));
    for (row, w) in now.iter_mut().zip([0, ONE, 0, 0]) {
        row[3] = w;
    }
    // The wind moved the motes since the last frame.
    let wind = set[2].map(|x| {
        if fcgt(x & !SIGN, LEAST_WIND) == 0 {
            LEAST_WIND
        } else {
            x
        }
    });
    let one = f.fma4(last[2], [wind[2]; 4], f.fm4(last[0], [wind[0]; 4]));
    let two = f.fma4(last[3], [0; 4], f.fm4(last[1], [wind[1]; 4]));
    last[3] = f.fs4(last[3], f.fa4(one, two));

    let [density, then, drift, drifted] = set[7];
    let it = Frame {
        now,
        last,
        drift: [drift, drifted].map(|x| [x, x, x, 0]),
    };
    let density = f.fm(density, ONE);
    let (step, step_then) = (over(f, density), over(f, f.fm(then, ONE)));

    let [passed, time, ..] = set[6];
    let all = cells(f, planes, origin)
        .into_iter()
        .map(|at| cell(f, at, origin, set[8][3], time, density))
        .collect::<Vec<_>>();
    let total = all.iter().fold(0u32, |n, c| n.wrapping_add(c.motes));

    let mut out = Out {
        buffer: 0,
        from: BUFFERS[0],
        to: BUFFERS[0],
        ea: set[5][0].wrapping_sub(MOTE.wrapping_mul(total)) & !127,
    };
    // A mote is a step along from the one before it, and starts another curve at the end.
    let on = [step, step_then];
    let again = on.map(|x| f.fs(x, ONE));
    let end = f.fs(ONE, step);
    for c in all.iter().filter(|c| c.motes != 0) {
        out.room(ls, mfc, c.motes);
        let [mut own, mut curve] = c.first.map(|n| n as usize);
        let mut ways = [c.way, f.fs(c.way, passed)];
        for _ in 0..c.motes {
            let ends = std::array::from_fn(|i| RANDOM[(curve + i) % RANDOMS]);
            let place = RANDOM[own % RANDOMS];
            out.add(ls, run!(f, |o| mote(o, &it, c.at, place, ends, ways)));
            let more = fcgt(end, ways[0]) != 0;
            let by = if more { on } else { again };
            ways = [f.fa(ways[0], by[0]), f.fa(ways[1], by[1])];
            own += 1;
            curve += if more { 1 } else { 2 };
        }
    }
    out.send(ls, mfc);

    ls.set_w(COUNT, total);
    mfc.dma(ls, COUNT, from.wrapping_add(128), 4, 1, cmd::PUT);
    mfc.wait_all(0xF);
}
