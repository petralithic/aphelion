//! Rings and domes (the effects job's program BF2200): shapes turned round an axis, drawn from the
//! farthest quad to the nearest.
//!
//! A shape is 160 bytes: + 00 where its commands went (w), + 08, 98 and 9C the colours at its start,
//! middle and end, + 10 its rows and columns, + 18 how far its texture moves by the row, + 20 by the
//! column, + 30, 40 and 50 its axes, + 60 its centre, + 70 and 90 which columns and rows are drawn, a
//! bit each, + 80 where its texture starts, + 88 how much of it shows when seen from the front and
//! + 8C from the side.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{Fpu, fcgt};
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::super::fields::{LockMfc, from_uint, half, heap_take, set_half, to_uint};
use super::super::lanes::{Lanes, ONE, SIGN, run};
use super::super::particles::parent::{clamp, inverse_length, sin_cos, splat, sum, words};
use super::super::simd::map;
use super::super::spu_ops::W;
use super::ops::over;
use super::transfer;

/// Its stack.
pub const STACK: u32 = 1360;

const SHAPE: u32 = 160;
const VERTEX: u32 = 32;
/// A quad's commands, and what goes before and after all of them.
const QUAD: u32 = 144;
const REST: u32 = 48;
/// Room the commands always leave.
const SPARE: u32 = 128;

const PI: u32 = 0x4049_0FDA;
const TURN: u32 = 0x40C9_0FDA;
const HALF: u32 = 0x3F00_0000;
const QUARTER: u32 = 0x3E80_0000;
const TWO: u32 = 0x4000_0000;
const OVER_255: u32 = 0x3B80_8080;
const FULL: u32 = 0x437F_0000;
/// The shortest square a direction is made from.
const SHORTEST: u32 = 0x33D6_0000;

/// The graphics chip's commands: draw quads or stop, a corner's texture place, its colour, and its
/// place, which ends the corner.
const DRAW: u32 = 0x0004_1808;
const TEXTURE: u32 = 0x0008_1890;
const COLOUR: u32 = 0x0004_1944;
const PLACE: u32 = 0x000C_1500;
const START: u32 = 0x400C_1714;
const RETURN: u32 = 0x0002_0000;

/// What the program is started with.
pub struct Call {
    /// Its stack's lowest address, where four shapes and a line are kept.
    pub frame: u32,
    /// In local store: + 00 the address of the commands' heap, + 30 which way the camera looks,
    /// + 40 where it is.
    pub view: u32,
    /// The shapes in main memory.
    pub shapes: u32,
    pub count: u32,
    /// Local store to work in.
    pub room: u32,
    pub size: u32,
    /// For the shapes coming in and going out, the commands, and a line read back.
    pub tags: [u32; 4],
}

/// Where a shape's parts are in the room.
struct Parts {
    vertices: u32,
    quads: u32,
    order: u32,
    /// The columns' sines and cosines. The commands go over these and the depths.
    turns: u32,
    depths: u32,
}

/// `x` rounded up to 16.
const fn whole(x: u32) -> u32 {
    x.wrapping_add(15) & !15
}

impl Parts {
    /// The parts and where they end, from the start of the room.
    const fn of(rows: u32, columns: u32) -> (Self, u32) {
        let line = columns.wrapping_add(1);
        let points = line.wrapping_mul(rows.wrapping_add(1));
        let all = rows.wrapping_mul(columns);
        let quads = points.wrapping_mul(VERTEX);
        let order = whole(quads.wrapping_add(all.wrapping_mul(8)));
        let turns = whole(order.wrapping_add(points.wrapping_mul(2)));
        // With room for one more turn.
        let depths = whole(turns.wrapping_add(line.wrapping_mul(8)).wrapping_add(8));
        let parts = Self {
            vertices: 0,
            quads,
            order,
            turns,
            depths,
        };
        (parts, whole(depths.wrapping_add(all.wrapping_mul(4))))
    }

    const fn at(self, room: u32) -> Self {
        Self {
            vertices: room.wrapping_add(self.vertices),
            quads: room.wrapping_add(self.quads),
            order: room.wrapping_add(self.order),
            turns: room.wrapping_add(self.turns),
            depths: room.wrapping_add(self.depths),
        }
    }
}

/// A shape, as its rows need it.
struct Shape {
    rows: u32,
    columns: u32,
    colours: [u32; 3],
    /// By the row and by the column.
    texture: [[u32; 2]; 2],
    axes: [W; 3],
    centre: W,
    start: [u32; 2],
    /// From the side, and how much more from the front.
    shown: Option<[u32; 2]>,
}

/// A colour's four bytes, from 0 to 1.
#[inline(always)]
fn colour<L: Lanes>(o: &mut L, c: u32) -> L::V {
    let c = L::v(c.to_be_bytes().map(|b| from_uint(b.into())));
    o.fm(c, L::dup(OVER_255))
}

/// From 0 to 1.
#[inline(always)]
fn unit<L: Lanes>(x: L::V) -> L::V {
    clamp::<L>(x, L::dup(0), L::dup(ONE))
}

/// The sine and cosine of each column.
fn turns(ls: &mut Ls, f: Fpu, at: u32, columns: u32) {
    let step = words::<Fpu>(over(&mut { f }, [TURN; 4], [from_uint(columns); 4]))[0];
    for i in 0..columns {
        let [s, c] = run!(f, |o| turn(o, step, from_uint(i)));
        ls.set_w(at + 8 * i, s);
        ls.set_w(at + 8 * i + 4, c);
    }
    // The last is the first again.
    for i in [0, 4] {
        ls.set_w(at + 8 * columns + i, ls.w(at + i));
    }
}

/// The sine and cosine of `i` steps.
#[inline(always)]
fn turn<L: Lanes>(o: &mut L, step: u32, i: u32) -> [u32; 2] {
    let x = o.fm(L::dup(step), L::dup(i));
    let (s, c) = sin_cos(o, x);
    [s, c].map(|x| L::w(L::flush(x))[0])
}

/// What a row's vertices share.
struct Row<V> {
    colour: V,
    /// The row's centre and how far it is from it.
    centre: V,
    wide: V,
    /// How far down the shape it is, from 0 to 1.
    down: V,
}

#[inline(always)]
fn row<L: Lanes>(o: &mut L, it: &Shape, step: u32, i: u32) -> Row<L::V> {
    let x = o.fm(L::dup(step), L::dup(i));
    let (wide, along) = sin_cos(o, x);
    let down = over(o, x, L::dup(PI));
    let down = unit::<L>(down);
    let [first, middle, last] = map!(it.colours, |c| colour(o, c));
    let start = L::gt_spu(L::dup(HALF), down);
    let before = o.fa(down, down);
    let after = o.fma(down, L::dup(TWO | SIGN), L::dup(TWO));
    let (end, way) = (L::sel(start, first, last), L::sel(start, before, after));
    let on = o.fs(middle, end);
    Row {
        colour: o.fma(on, way, end),
        centre: o.fma(L::v(it.axes[1]), along, L::v(it.centre)),
        wide,
        down,
    }
}

/// A vertex: where it is, its colour from 0 to 255 and its place in the texture.
#[inline(always)]
fn vertex<L: Lanes>(
    o: &mut L,
    it: &Shape,
    row: &Row<L::V>,
    [side, front]: [u32; 2],
    [k, step]: [u32; 2],
    [ahead, instead]: [W; 2],
) -> (W, W, [u32; 2]) {
    let x = o.fm(L::dup(step), L::dup(k));
    let round = over(o, x, L::dup(TURN));
    let round = unit::<L>(round);
    let side = o.fm(row.wide, L::dup(side));
    let front = o.fm(row.wide, L::dup(front));
    let at = o.fma(L::v(it.axes[2]), front, row.centre);
    let at = o.fma(L::v(it.axes[0]), side, at);

    let mut c = row.colour;
    if let Some([least, more]) = it.shown {
        let out = o.fs(at, L::v(it.centre));
        let square = o.fm(out, out);
        let square = sum(o, square);
        let over = inverse_length(o, square);
        let out = o.fm(out, over);
        let out = L::sel(L::gt_spu(square, L::dup(SHORTEST)), out, L::v(instead));
        let facing = o.fm(out, L::v(ahead));
        let facing = L::flush(sum(o, facing));
        let facing = L::sel(
            L::gt_spu(facing, L::dup(0)),
            facing,
            L::xor(facing, L::dup(SIGN)),
        );
        let shown = o.fma(facing, L::dup(more), L::dup(least));
        let shown = unit::<L>(shown);
        let faded = o.fm(shown, splat::<3, L>(c));
        c = L::sel(L::v([0, 0, 0, !0]), faded, c);
    }
    let c = o.fm(unit::<L>(c), L::dup(FULL));

    let [by_row, by_column] = it.texture.map(|t| L::v([t[0], t[1], 0, 0]));
    let texture = o.fm(by_row, row.down);
    let texture = o.fa(texture, L::v([it.start[0], it.start[1], 0, 0]));
    let texture = L::w(L::flush(o.fma(by_column, round, texture)));
    (
        L::w(L::flush(at)),
        L::w(L::flush(c)),
        [texture[0], texture[1]],
    )
}

fn vertices(ls: &mut Ls, f: Fpu, parts: &Parts, it: &Shape, ahead: W) {
    let over = |a: u32, n: u32| words::<Fpu>(over(&mut { f }, [a; 4], [from_uint(n); 4]))[0];
    let (down, round) = (over(PI, it.rows), over(TURN, it.columns));
    // The direction of a vertex at the centre.
    let instead = ls.q(0x1_1F50).0;
    // Each column's sine and cosine, and its number.
    let columns: Vec<_> = (0..=it.columns)
        .map(|j| {
            let turn = [0, 4].map(|w| ls.w(parts.turns + 8 * j + w));
            (turn, from_uint(j))
        })
        .collect();
    let mut to = parts.vertices;
    for i in 0..=it.rows {
        let all = run!(f, |o| {
            let row = row(o, it, down, from_uint(i));
            let mut all = Vec::with_capacity(columns.len());
            for &(turn, j) in &columns {
                all.push(vertex(o, it, &row, turn, [j, round], [ahead, instead]));
            }
            all
        });
        for (at, c, texture) in all {
            ls.set_q(to, Q(at));
            let [r, g, b, a] = c.map(|x| to_uint(x, 0));
            ls.set_w(to + 16, r << 24 | g << 16 | b << 8 | a);
            ls.set_w(to + 20, texture[0]);
            ls.set_w(to + 24, texture[1]);
            to += VERTEX;
        }
    }
}

/// The quads that are drawn, with each one's distance from the camera; how many.
fn quads(ls: &mut Ls, f: Fpu, parts: &Parts, it: &Shape, drawn: [u64; 2], eye: W) -> u32 {
    let bit = |bits: u64, i: u32| bits.checked_shr(i).unwrap_or(0) & 1 != 0;
    let mut n = 0;
    for i in (0..it.rows).filter(|&i| bit(drawn[0], i)) {
        let from = i * (it.columns + 1);
        for j in (0..it.columns).filter(|&j| bit(drawn[1], j)) {
            let first = from + j;
            let below = first + it.columns + 1;
            let corners = [first, first + 1, below + 1, below].map(|c| c & 0xFFFF);
            let quad = parts.quads + 8 * n;
            ls.set_w(quad, corners[0] << 16 | corners[1]);
            ls.set_w(quad + 4, corners[2] << 16 | corners[3]);
            let [a, b, c, d] = corners.map(|c| ls.q(parts.vertices + c * VERTEX).0);
            let middle = f.fa4(f.fa4(a, b), f.fa4(c, d));
            let [x, y, z] = [0, 1, 2].map(|i| {
                let away = f.fms(middle[i], QUARTER, eye[i]);
                f.fm(away, away)
            });
            ls.set_w(parts.depths + 4 * n, f.fa(f.fa(x, y), z));
            n += 1;
        }
    }
    n
}

/// Sorts `order` from the farthest to the nearest as the program does, which decides between two as
/// far.
fn sort(order: &mut [u16], depths: &[u32]) {
    let mut rest = order;
    while let Some(last) = rest.len().checked_sub(1).filter(|&n| n > 0) {
        let pivot = rest[0];
        let far = |q: u16| depths[usize::from(q)];
        let (mut i, mut j) = (0, last);
        while i < j {
            while i < j && fcgt(far(rest[j]), far(pivot)) == 0 {
                j -= 1;
            }
            if i == j {
                break;
            }
            rest[i] = rest[j];
            i += 1;
            while i < j && fcgt(far(pivot), far(rest[i])) == 0 {
                i += 1;
            }
            if i == j {
                break;
            }
            rest[j] = rest[i];
            j -= 1;
        }
        rest[i] = pivot;
        let (before, after) = rest.split_at_mut(i);
        sort(before, depths);
        rest = &mut after[1..];
    }
}

/// The commands on their way out, from a buffer as far past a line as where they go.
struct Out<'a> {
    call: &'a Call,
    buffer: u32,
    from: u32,
    to: u32,
    ea: u32,
}

impl Out<'_> {
    fn add(&mut self, ls: &mut Ls, all: &[u32]) {
        for &w in all {
            ls.set_w(self.to, w);
            self.to += 4;
        }
    }

    /// Sends what there is. The start of its first line is read back first, if it's `split`.
    fn send(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc, split: bool) {
        let [_, _, tag, back] = self.call.tags;
        let used = self.to - self.from;
        let past = self.ea & 15;
        let mut sent = 0;
        if split {
            let line = self.call.frame + 32;
            mfc.dma(ls, line, self.ea & !15, 16, back, cmd::GET);
            mfc.wait_all(1 << back);
            sent = 16 - past;
            for i in (0..sent).step_by(4) {
                ls.set_w(line + past + i, ls.w(self.from + i));
            }
            mfc.dma(ls, line, self.ea & !15, 16, tag, cmd::PUT);
        }
        let (ls_at, ea) = (self.from + sent, self.ea.wrapping_add(sent));
        transfer(ls, mfc, ls_at, ea, whole(used - sent), tag, cmd::PUT);
        self.ea = self.ea.wrapping_add(used);
        mfc.wait_all(1 << tag);
        self.from = self.buffer + (self.ea & 15);
        self.to = self.from;
    }
}

/// The commands for the quads in `order`; where they went.
fn draw(ls: &mut Ls, mfc: &mut dyn LockMfc, call: &Call, parts: &Parts, end: u32, n: u32) -> u32 {
    let heap = ls.w(call.view);
    // The line the heap's lock needs, in the stack below this program's.
    let line = (call.frame - 0x100) & !127;
    let start = heap_take(ls, mfc, heap, n * QUAD + REST, 16, line);
    let from = parts.turns + (start & 15);
    let mut out = Out {
        call,
        buffer: parts.turns,
        from,
        to: from,
        ea: start,
    };
    let room = call.size - end;
    out.add(ls, &[START, 0, 0, 0, DRAW, 8]);
    for i in 0..n {
        let left = room.wrapping_sub(out.from - out.buffer);
        if out.to - out.from + SPARE > left {
            let split = out.ea & 15 != 0;
            out.send(ls, mfc, split);
        }
        let quad = parts.quads + 8 * half(ls, parts.order + 2 * i);
        for c in 0..4 {
            let v = parts.vertices + VERTEX * half(ls, quad + 2 * c);
            let Q([x, y, z, _]) = ls.q(v);
            let Q([colour, s, t, _]) = ls.q(v + 16);
            let colour = colour.swap_bytes();
            out.add(ls, &[TEXTURE, s, t, COLOUR, colour, PLACE, x, y, z]);
        }
    }
    out.add(ls, &[DRAW, 0, RETURN]);
    out.send(ls, mfc, true);
    start
}

/// One shape, at `at` in local store; whether it had room.
fn shape(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, call: &Call, at: u32) -> bool {
    let [_, _, first, _] = ls.q(at).0;
    let [rows, columns, a, b] = ls.q(at + 16).0;
    let (parts, end) = Parts::of(rows, columns);
    if call.size <= end {
        return false;
    }
    let parts = parts.at(call.room);
    let [s, t, front, side] = ls.q(at + 0x80).0;
    let [r0, r1, middle, last] = ls.q(at + 0x90).0;
    let faded = fcgt(ONE, side) != 0 || fcgt(ONE, front) != 0;
    let it = Shape {
        rows,
        columns,
        colours: [first, middle, last],
        texture: [[a, b], [ls.w(at + 0x20), ls.w(at + 0x24)]],
        axes: [0x30, 0x40, 0x50].map(|i| ls.q(at + i).0),
        centre: ls.q(at + 0x60).0,
        start: [s, t],
        shown: faded.then(|| [side, f.fs(front, side)]),
    };
    let long = |a: u32, b: u32| u64::from(a) << 32 | u64::from(b);
    let drawn = [long(r0, r1), long(ls.w(at + 0x70), ls.w(at + 0x74))];
    let (ahead, eye) = (ls.q(call.view + 0x30).0, ls.q(call.view + 0x40).0);

    turns(ls, f, parts.turns, columns);
    vertices(ls, f, &parts, &it, ahead);
    let n = quads(ls, f, &parts, &it, drawn, eye);
    // With none, the program sorts what an earlier shape left behind, which nothing reads.
    let depths: Vec<u32> = (0..n).map(|i| ls.w(parts.depths + 4 * i)).collect();
    let mut order: Vec<u16> = (0..n).map(|i| i as u16).collect();
    sort(&mut order, &depths);
    for (i, &q) in (0..).zip(&order) {
        set_half(ls, parts.order + 2 * i, q.into());
    }
    let to = draw(ls, mfc, call, &parts, end, n);
    ls.set_w(at + 12, to);
    true
}

/// The program.
///
/// Each time round it brings the shape after the one it draws, but it begins by bringing the first
/// one twice. So the first is drawn twice and the last never, and what goes back to main memory goes
/// over the shape after.
pub fn run(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, call: &Call) {
    let [coming, going, ..] = call.tags;
    let slot = |i: u32| call.frame + 48 + SHAPE * (i & 3);
    let mut ea = call.shapes;
    mfc.dma(ls, slot(0), ea, SHAPE, coming, cmd::GET);
    for i in 0..call.count {
        mfc.wait_all(1 << coming);
        mfc.dma(ls, slot(i + 1), ea, SHAPE, coming, cmd::GET);
        if shape(ls, mfc, f, call, slot(i)) {
            mfc.dma(ls, slot(i), ea, 16, going, cmd::PUT);
        }
        ea = ea.wrapping_add(SHAPE);
    }
    mfc.wait_all(1 << going);
}

#[cfg(test)]
mod tests {
    use super::sort;

    #[test]
    fn the_farthest_comes_first() {
        let depths = [1.0f32, 5.0, 3.0, 5.0, 0.5].map(f32::to_bits);
        let mut order = [0, 1, 2, 3, 4];
        sort(&mut order, &depths);
        assert_eq!(
            order.map(|q| depths[usize::from(q)]),
            [5.0f32, 5.0, 3.0, 1.0, 0.5].map(f32::to_bits)
        );
    }
}
