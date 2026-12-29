//! Wavy meshes (SPU job GUID 43150E02, job_B61B00), the whole job: its main function at local
//! store 0x15A8.
//!
//! A mesh is patches, each a grid of control points that follow two bones. For every vertex of a
//! patch, smooth noise that moves with time picks a place on the grid, and the vertex takes the
//! control points' position and colour there, for this frame and the last. Out go the position
//! with the movement since the last frame packed into its fourth word, and a colour.
//!
//! r3 is the meshes (80 bytes each), r4 how many, r5 and r6 what a mesh's speed is multiplied by
//! for the time and for the step since the last frame, r7 a word that says how far the job is: 1
//! at the start and 3 at the end.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, Mfc, cmd};

use super::fields::{byte, from_int, from_uint, half, set_half, to_int, to_uint};
use super::lanes::{HALF, Lanes, ONE, run, st};
use super::spu_ops::{Regs, W};

const DMA_MAX: u32 = 16384;

/// The noise: 512 random points and the first 4 again, a quadword each.
const NOISE: u32 = 0x4000;
const NOISE_POINTS: u32 = 512;
/// How a place between two of them weighs four, by power: 1, t, t^2, t^3.
const BASIS: u32 = 0x8000;
const RANDOM: u32 = 0x8040;
/// The caller's r5 and r6 as they came, and those times a mesh's speed, then a patch's.
const TIME: u32 = 0x8050;
const STEP: u32 = 0x1B60;
const PATCH_TIME: u32 = 0x8060;
const MESH_TIME: u32 = 0x8070;
const PATCH_STEP: u32 = 0x1B70;
const MESH_STEP: u32 = 0x1B80;
/// For each vertex, the noise point and how far past it, for this frame and the last.
const POINT: u32 = 0x8080;
const LAST_POINT: u32 = 0x8880;
const PART: u32 = 0x9080;
const LAST_PART: u32 = 0x9880;
/// The mesh's bones (three rows of four), this frame's and the last.
const BONES: u32 = 0xA080;
const LAST_BONES: u32 = 0xEB80;
/// The ones the mesh uses, as four columns.
const USED: u32 = 0x1_3680;
const LAST_USED: u32 = 0x1_6680;
const PATCHES: u32 = 0x1_9680;
const USES: u32 = 0x1_9880;
/// Two buffers of each: control points, vertices out, the last frame's vertices, colours out.
const CONTROLS: u32 = 0x1_9C00;
const OUT: u32 = 0x1_DC00;
const LAST_OUT: u32 = 0x2_1C00;
const COLOURS: u32 = 0x2_5C00;
/// The control points where they are now, where they were, and their colours.
const PLACED: u32 = 0x2_6C00;
const LAST_PLACED: u32 = 0x2_8C00;
const PLACED_COLOURS: u32 = 0x2_AC00;
/// What a control point's coordinates are divided by, and one over it.
const SCALE: u32 = 0x2_CC00;
const UNSCALE: u32 = 0x2_CC10;
/// The least a place on the grid can be, never written by the job.
const LEAST: u32 = 0x2_CC20;
const END: u32 = 0x2_CC40;

/// The frames: the main function's, a mesh's, a patch's and the grid lookup's.
const MAIN_FRAME: u32 = 160;
const MESH_FRAME: u32 = 784;
const FRAMES: u32 = MAIN_FRAME + MESH_FRAME + 432 + 112;

/// The noise point's step from a vertex to the next: one and this.
const STRIDE: u32 = 0x3BA3_D70A;
const TWO: u32 = 0x4000_0000;
const THREE: u32 = 0x4040_0000;
const C255: u32 = 0x437F_0000;
const PER_255: u32 = 0x3B80_8080;
const NEARLY_ONE: u32 = 0x3F7F_FFEF;

/// The part of local store the job leaves different from the lifted code: its own stack frames,
/// for the stack pointer it was called with. Nothing reads them once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    r1.wrapping_sub(FRAMES)..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is where the frames fit.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= END + FRAMES && r1 < 0x3_FFE0
}

fn get(ls: &mut Ls, mfc: &mut dyn Mfc, to: u32, ea: u32, size: u32) {
    for at in (0..size).step_by(DMA_MAX as usize) {
        let part = (size - at).min(DMA_MAX);
        mfc.dma(ls, to + at, ea.wrapping_add(at), part, 0, cmd::GET);
    }
}

fn put(ls: &mut Ls, mfc: &mut dyn Mfc, from: u32, ea: u32, size: u32) {
    for at in (0..size).step_by(DMA_MAX as usize) {
        let part = (size - at).min(DMA_MAX);
        mfc.dma(ls, from + at, ea.wrapping_add(at), part, 1, cmd::PUT);
    }
}

/// The noise's random points, from -1 to 1, and the weights for a place between them.
fn make_noise(ls: &mut Ls, f: Fpu) {
    let mut state: W = [0x3141_5926, 0x1414_2135, 0x2718_2818, 0x1234_5678];
    for i in 0..NOISE_POINTS {
        let unit = state.map(|s| s & 0x7F_FFFF | TWO);
        let point = run!(f, |o| less_3(o, unit));
        ls.set_q(NOISE + 16 * i, Q(point));
        let turned = [state[1], state[2], state[3], state[0]];
        state = std::array::from_fn(|k| {
            let s = state[k];
            (s << 1 | (s >> 5 & 1) ^ (s >> 31)) ^ turned[k]
        });
    }
    ls.set_q(RANDOM, Q(state));
    for i in 0..4 {
        let q = ls.q(NOISE + 16 * i);
        ls.set_q(NOISE + 16 * (NOISE_POINTS + i), q);
    }
    let basis = [
        [1.0f32, 0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [-3.0, 3.0, -2.0, -1.0],
        [2.0, -2.0, 1.0, 1.0],
    ];
    for (i, row) in basis.into_iter().enumerate() {
        ls.set_q(BASIS + 16 * i as u32, Q(row.map(f32::to_bits)));
    }
}

#[inline(always)]
fn less_3<L: Lanes>(o: &mut L, x: W) -> W {
    let x = o.fs(L::v(x), L::dup(THREE));
    keep(o, x)
}

/// A block's result as words that can be stored.
#[inline(always)]
fn keep<L: Lanes>(_: &mut L, x: L::V) -> W {
    L::w(L::flush(x))
}

/// The bones the mesh uses, as the columns x, y, z and the place.
fn use_bones(ls: &mut Ls, n: u32) {
    for i in 0..n {
        let bone = 48 * half(ls, USES + 2 * i);
        for (from, to) in [(BONES, USED), (LAST_BONES, LAST_USED)] {
            let rows = [0, 16, 32].map(|r| ls.q(from + bone + r).0);
            for c in 0..4 {
                let last = if c == 3 { ONE } else { 0 };
                let column = [rows[0][c], rows[1][c], rows[2][c], last];
                ls.set_q(to + 64 * i + 16 * c as u32, Q(column));
            }
        }
    }
}

/// Moves `n` control points with their bones and unpacks their colours.
#[inline(always)]
fn place<L: Lanes>(o: &mut L, ls: &mut Ls, controls: u32, n: u32) {
    let store = ls.as_ptr().cast_mut();
    let unscale = L::ld(store, UNSCALE);
    let per_255 = L::dup(PER_255);
    for k in 0..n {
        let c = controls + 16 * k;
        let at = [0, 2, 4].map(|i| from_int(i32::from(ls.h(c + i) as i16) as u32));
        let at = L::w(o.fm(L::v([at[0], at[1], at[2], 0]), unscale));
        let [x, y, z] = [at[0], at[1], at[2]].map(L::dup);
        let second = o.fm(L::dup(from_uint(byte(ls, c + 6))), per_255);
        let first = o.fs(L::dup(ONE), second);
        let (b, a) = (64 * half(ls, c + 12), 64 * half(ls, c + 14));
        let mut on = |bone: u32| {
            let [cx, cy, cz, there] = [0, 16, 32, 48].map(|i| L::ld(store, bone + i));
            let v = o.fm(cx, x);
            let v = o.fma(cy, y, v);
            let v = o.fma(cz, z, v);
            let v = o.fa(there, v);
            L::sel(L::v([!0, !0, !0, 0]), v, L::dup(ONE))
        };
        let now = (on(USED + a), on(USED + b));
        let last = (on(LAST_USED + a), on(LAST_USED + b));
        for ((a, b), to) in [(now, PLACED), (last, LAST_PLACED)] {
            let v = o.fm(a, first);
            let v = o.fma(b, second, v);
            let v = keep(o, v);
            st(store, to + 16 * k, v);
        }
        let colour = [11, 10, 9, 8].map(|i| from_uint(byte(ls, c + i)));
        let colour = o.fm(L::v(colour), per_255);
        let colour = keep(o, colour);
        st(store, PLACED_COLOURS + 16 * k, colour);
    }
}

/// The noise points and parts of `n` vertices from the time; `patch` picks where they start.
#[inline(always)]
fn walk<L: Lanes>(o: &mut L, ls: &mut Ls, patch: u32, n: u32) {
    let start = ls.q(NOISE + 16 * patch).0;
    let start = (start[0] ^ start[1] ^ start[2]) >> 16 & 511;
    // In 512ths.
    let start = (start as f32 / 512.0).to_bits();
    let time = ls.w(PATCH_TIME);
    // A lane for this frame and one for the last.
    let step = o.fs(L::dup(time), L::dup(ls.w(PATCH_STEP)));
    let step = L::sel(L::v([!0, 0, 0, 0]), L::dup(time), step);
    let at = o.fa(L::dup(start), step);
    let words = keep(o, at);
    let whole = L::v(words.map(|x| from_int(to_int(x, 0))));
    let mut part = o.fs(at, whole);
    let mut point = [words[0], words[1]].map(|x| to_uint(x, 0) & 511);
    let one = L::dup(ONE);
    for i in 0..n {
        let kept = keep(o, part);
        for (k, (points, parts)) in [(POINT, PART), (LAST_POINT, LAST_PART)]
            .into_iter()
            .enumerate()
        {
            ls.set_w(parts + 4 * i, kept[k]);
            ls.set_w(points + 4 * i, point[k]);
        }
        let on = o.fa(part, L::dup(STRIDE));
        let below = L::gt(one, on);
        let back = o.fs(on, one);
        part = L::sel(below, on, back);
        let below = L::w(below);
        for k in 0..2 {
            let past = u32::from(below[k] == 0);
            point[k] = (point[k] + past + 1) & 511;
        }
    }
}

/// The smooth noise at a vertex's point and part.
#[inline(always)]
fn noise<L: Lanes>(o: &mut L, ls: &Ls, point: u32, part: u32) -> L::V {
    let store = ls.as_ptr().cast_mut();
    let t = L::dup(ls.w(part));
    let [one, first, second, third] = [0, 16, 32, 48].map(|i| L::ld(store, BASIS + i));
    let w = o.fma(third, t, second);
    let w = o.fma(w, t, first);
    let w = L::w(o.fma(w, t, one));
    let at = NOISE + 16 * ls.w(point);
    let [a, b, c, d] = [0, 16, 32, 48].map(|i| L::ld(store, at + i));
    let v = o.fm(a, L::dup(w[0]));
    let even = o.fma(c, L::dup(w[2]), v);
    let v = o.fm(b, L::dup(w[1]));
    let odd = o.fma(d, L::dup(w[3]), v);
    o.fa(even, odd)
}

/// No less than local store says and no more than 1.
#[inline(always)]
fn clamp<L: Lanes>(x: L::V, least: L::V) -> L::V {
    let one = L::dup(ONE);
    let x = L::sel(L::gt_spu(x, one), one, x);
    L::sel(L::gt_spu(x, least), x, least)
}

/// The position (from `points`) and colour at a place on a grid of `size` control points.
#[inline(always)]
fn look_up<L: Lanes>(
    o: &mut L,
    ls: &Ls,
    points: u32,
    size: [u32; 2],
    [u, v]: [u32; 2],
    least: L::V,
) -> (L::V, L::V) {
    let store = ls.as_ptr().cast_mut();
    let [rows, columns] = size;
    let one = L::dup(ONE);
    // Lane 0 is the row, lane 1 the column. The grid wraps round by columns.
    let place = clamp::<L>(L::v([v, u, 0, 0]), least);
    let ends = [from_uint(rows.wrapping_sub(1)), from_uint(columns), 0, 0];
    let place = o.fm(L::v(ends), place);
    let next = o.fa(place, L::v([NEARLY_ONE, ONE, 0, 0]));
    let (at, next) = (keep(o, place), keep(o, next));
    let (row, column) = (to_uint(at[0], 0), to_uint(at[1], 0));
    let whole = L::v([from_uint(row), from_uint(column), 0, 0]);
    let part = o.fs(place, whole);
    let rest = o.fs(one, part);
    let (part, rest) = (L::w(part), L::w(rest));
    let row = row.wrapping_mul(columns);
    let next_row = to_uint(next[0], 0).wrapping_mul(columns);
    let wrap = columns.wrapping_sub(1);
    let (column, next_column) = (column & wrap, to_uint(next[1], 0) & wrap);
    let corners = [
        (row.wrapping_add(column), rest[1], rest[0]),
        (row.wrapping_add(next_column), part[1], rest[0]),
        (next_row.wrapping_add(next_column), part[1], part[0]),
        (next_row.wrapping_add(column), rest[1], part[0]),
    ];
    let (mut position, mut colour) = (L::dup(0), L::dup(0));
    for (i, by_column, by_row) in corners {
        let weight = o.fm(L::dup(by_column), L::dup(by_row));
        position = o.fma(L::ld(store, points.wrapping_add(i << 4)), weight, position);
        colour = o.fma(
            L::ld(store, PLACED_COLOURS.wrapping_add(i << 4)),
            weight,
            colour,
        );
    }
    (position, colour)
}

/// A movement as 11 bits of x, 10 of y (at half the scale) and 11 of z.
fn pack_movement(v: W) -> u32 {
    let [x, y, z] = [(v[0], 10), (v[1], 9), (v[2], 10)].map(|(v, up)| to_int(v, up));
    y << 22 | (z & 0x7FF) << 11 | x & 0x7FF
}

/// A colour's four parts as bytes, the first one last.
fn pack_colour(v: W) -> u32 {
    let b = v.map(|x| to_uint(x, 0));
    // A part over 255 runs into the next.
    b[0] | b[1] << 8 | b[2] << 16 | b[2] >> 24 | b[3] << 24 | b[3] >> 16
}

/// The `n` vertices of a patch.
#[inline(always)]
fn vertices<L: Lanes>(o: &mut L, ls: &mut Ls, patch: u32, buffer: u32, n: u32) {
    let store = ls.as_ptr().cast_mut();
    let size = [byte(ls, patch + 8), byte(ls, patch + 9)];
    let least = L::ld(store, LEAST);
    let (one, half) = (L::dup(ONE), L::dup(HALF));
    for i in 0..n {
        let mut place = |points, parts| {
            let noise = noise(o, ls, points + 4 * i, parts + 4 * i);
            let x = o.fma(noise, half, half);
            L::w(clamp::<L>(x, least))
        };
        let now = place(POINT, PART);
        let last = place(LAST_POINT, LAST_PART);
        let least_everywhere = L::dup(L::w(least)[0]);
        let (at, colour) = look_up(o, ls, PLACED, size, [now[0], now[1]], least_everywhere);
        let (was, last_colour) = look_up(
            o,
            ls,
            LAST_PLACED,
            size,
            [last[0], last[1]],
            least_everywhere,
        );

        // The nearer the noise's z is to 0, the more the vertex stays where it was.
        let z = o.fm(L::dup(last[2]), L::dup(last[2]));
        let out = LAST_OUT + 0x2000 * buffer + 16 * i;
        let old = L::ld(store, out);
        let moved = o.fs(was, at);
        let go = o.fs(at, old);
        let position = o.fma(go, z, old);
        let mut position = keep(o, position);
        position[3] = pack_movement(keep(o, moved));
        st(store, OUT + 0x2000 * buffer + 16 * i, position);

        let colour = o.fa(colour, last_colour);
        let colour = o.fm(colour, half);
        // Brought down to 1 by the brightest part, lane by lane as the SPU code compares them.
        let c = keep(o, colour);
        let second = L::v([c[1], c[2], c[3], 0]);
        let third = L::v([c[2], c[3], 0, 0]);
        let more = L::sel(L::gt_spu(colour, second), colour, second);
        let most = L::sel(L::gt_spu(more, third), more, second);
        let brightest = L::dup(L::w(most)[1]);
        let near = L::recip(brightest);
        let by = o.fm(one, near);
        let rest = o.fnms(by, brightest, one);
        let by = o.fma(rest, near, by);
        let by = L::sel(L::gt_spu(most, one), by, one);
        let colour = o.fm(colour, by);
        let colour = o.fm(colour, L::dup(C255));
        let packed = pack_colour(keep(o, colour));
        ls.set_w(COLOURS + 0x800 * buffer + 4 * i, packed);
    }
}

/// A patch, whose control points and last vertices are in `buffer`; how many vertices it has.
fn patch(ls: &mut Ls, f: Fpu, at: u32, buffer: u32, index: u32) -> u32 {
    let controls = byte(ls, at + 8) * byte(ls, at + 9);
    run!(f, |o| place(o, ls, CONTROLS + 0x2000 * buffer, controls));
    let speed = ls.q(at).0;
    for (mesh, to) in [(MESH_TIME, PATCH_TIME), (MESH_STEP, PATCH_STEP)] {
        let by = ls.q(mesh).0;
        let x = run!(f, |o| times(o, speed, by));
        ls.set_q(to, Q(x));
    }
    let n = half(ls, at + 6);
    if n != 0 {
        run!(f, |o| walk(o, ls, index, n));
        run!(f, |o| vertices(o, ls, at, buffer, n));
    }
    n
}

#[inline(always)]
fn times<L: Lanes>(o: &mut L, a: W, b: W) -> W {
    let x = o.fm(L::v(a), L::v(b));
    keep(o, x)
}

/// One over `x`, with a step of Newton's method.
#[inline(always)]
fn one_over<L: Lanes>(o: &mut L, x: u32) -> u32 {
    let (one, x) = (L::dup(ONE), L::dup(x));
    let near = L::recip(x);
    let q = o.fm(one, near);
    let rest = o.fnms(q, x, one);
    let q = o.fma(rest, near, q);
    keep(o, q)[0]
}

/// The mesh at `ea`; `sp` is the frame its header goes in.
fn mesh(ls: &mut Ls, mfc: &mut dyn Mfc, f: Fpu, ea: u32, sp: u32) {
    let (header, about) = ((sp + 159) & !127, (sp + 367) & !127);
    mfc.dma(ls, header, ea, 80, 0, cmd::GET);
    mfc.wait_all(1);
    let flags = ls.w(header);
    if flags & 6 != 6 {
        return;
    }
    mfc.dma(ls, about, ls.w(header + 24), 32, 0, cmd::GET);
    mfc.wait_all(1);
    // The bones and vertices swap places every frame.
    let (now, last) = (header + 4 * (flags & 1), header + 4 * (flags & 1 ^ 1));
    let bones = 48 * half(ls, header + 10);
    get(ls, mfc, BONES, ls.w(now + 16), bones);
    get(ls, mfc, LAST_BONES, ls.w(last + 16), bones);
    let h = ls.q(header).0;
    let speed = [h[3], h[0], h[1], h[2]];
    for (from, to) in [(TIME, MESH_TIME), (STEP, MESH_STEP)] {
        let by = ls.q(from).0;
        let x = run!(f, |o| times(o, speed, by));
        ls.set_q(to, Q(x));
    }
    let patches = half(ls, about + 20);
    mfc.dma(ls, PATCHES, ls.w(about), 16 * patches, 0, cmd::GET);
    let used = half(ls, about + 22);
    mfc.dma(
        ls,
        USES,
        ls.w(about + 8),
        (2 * used + 15) & !15,
        0,
        cmd::GET,
    );
    mfc.wait_all(1);
    use_bones(ls, used);
    let a = ls.q(about).0;
    ls.set_q(SCALE, Q([a[3], a[0], a[1], a[2]]));
    let unscale = run!(f, |o| one_over(o, a[3]));
    ls.set_q(UNSCALE, Q([unscale; 4]));

    let controls = ls.w(about + 4);
    let grid = |ls: &Ls, at: u32| 16 * byte(ls, at + 8) * byte(ls, at + 9);
    // The first patch's place is taken as bytes; it is 0.
    let first = controls.wrapping_add(half(ls, PATCHES + 4));
    get(ls, mfc, CONTROLS, first, grid(ls, PATCHES));
    let mut old = ls.w(last + 32);
    get(ls, mfc, LAST_OUT, old, 16 * half(ls, PATCHES + 6));
    mfc.wait_all(1);
    let (mut out, mut colours) = (ls.w(now + 32), ls.w(now + 40));
    mfc.dma(ls, OUT, out, 0, 1, cmd::PUT);
    mfc.dma(ls, COLOURS, colours, 0, 1, cmd::PUT);

    let mut total = 0;
    // The SPU code never ends when there are none, so the game has no such mesh.
    let patches = patches.max(1);
    for i in 0..patches {
        let (at, buffer) = (PATCHES + 16 * i, i & 1);
        if i + 1 < patches {
            let (next, other) = (at + 16, 0x2000 * (buffer ^ 1));
            let from = controls.wrapping_add(16 * half(ls, next + 4));
            get(ls, mfc, CONTROLS + other, from, grid(ls, next));
            old = old.wrapping_add(16 * half(ls, at + 6));
            get(ls, mfc, LAST_OUT + other, old, 16 * half(ls, next + 6));
        }
        let n = patch(ls, f, at, buffer, i);
        mfc.wait_all(3);
        put(ls, mfc, OUT + 0x2000 * buffer, out, 16 * n);
        put(ls, mfc, COLOURS + 0x800 * buffer, colours, 4 * n);
        out = out.wrapping_add(16 * n);
        colours = colours.wrapping_add(4 * n);
        total += n;
    }
    set_half(ls, header + 8, total);
    mfc.dma(ls, header + 8, ea.wrapping_add(8), 2, 1, cmd::PUT);
    mfc.wait_all(2);
}

/// The job, from its main function's entry to its return.
pub fn run(ls: &mut Ls, r: &mut Regs, mfc: &mut dyn Mfc, f: Fpu) {
    let (meshes, n, done) = (r[3][0], r[4][0], r[7][0]);
    let sp = r[1][0] - MAIN_FRAME;
    ls.set_w(sp + 0x20, 1);
    mfc.dma(ls, sp + 0x20, done, 4, 0, cmd::PUT);
    ls.set_q(TIME, Q(r[5]));
    ls.set_q(STEP, Q(r[6]));
    make_noise(ls, f);
    for i in 0..n {
        let ea = meshes.wrapping_add(80 * i);
        mesh(ls, mfc, f, ea, sp - MESH_FRAME);
    }
    mfc.wait_all(1);
    ls.set_w(sp + 0x20, 3);
    mfc.dma(ls, sp + 0x20, done, 4, 0, cmd::PUT);
    mfc.wait_all(3);
    // The check of the last PUT leaves its end here.
    r[3] = r[7].map(|x| x.wrapping_add(4));
}
