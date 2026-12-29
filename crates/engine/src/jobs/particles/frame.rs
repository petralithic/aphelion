//! At + 30 of the parent's second table: the frame an emitter's particles are kept and moved in.
//!
//! Particles live either in the world or in the emitter's own space ([`OWN`]), so that they move
//! along with it. The frame has the way between the two, the eyes and their planes in the
//! particles' space, and what pushes the particles this frame.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::parent::{face_out, mul3, mul4, rows, set_rows, sum, turn, words};
use super::tracks::{FRAME, faded, matrix};
use crate::jobs::lanes::{Lanes, ONE, run};
use crate::jobs::spu_ops::W;

/// The frame, and what is where in it: the particles' space in the world, scaled; the world's axes
/// and middle in the particles' space.
const AT: u32 = 0x2_17D0;
const INTO: u32 = 0x40;
const MIDDLE: u32 = 0x80;
/// Its eyes, their planes and how far off each plane is.
const EYES: u32 = 0xA0;
const PLANES: u32 = 0xE0;
const OFF: u32 = 0x120;
/// The way it pushes, how fast that is, what is left of a speed and how long the frame is.
const PUSH: u32 = 0x160;
/// What falls, by the frame's time.
const FALL: u32 = 0x1A0;
/// Two sizes from the settings.
const SIZES: u32 = 0x1B0;
/// The emitter's turn and place in the particles' space, then its three sizes.
const EMITTER: u32 = 0x1D0;
const SCALES: u32 = 0x210;
/// The particles' space in the world again.
const SPACE: u32 = 0x240;

/// The emitter's axes, matrix, sizes and place as the job has them.
const AXES: u32 = 0x2_0BF0;
const MATRIX: u32 = 0x2_0C20;
const SIZE: u32 = 0x2_0C60;
const PLACE: u32 = 0x2_0C90;
/// How many views, where they are and their planes.
const VIEWS: u32 = 0x2_0CA0;
const VIEW: u32 = 0x2_0CB0;
const VIEW_PLANES: u32 = 0x2_0CE0;
/// The frame's time.
const STEP: u32 = 0x2_0B80;
/// The middle of what is drawn, and the same without its last word.
const DRAWN: u32 = 0x2_1300;
const SHARED: u32 = 0x2_1C40;

/// The settings' switches: the particles are in the emitter's own space, and it is placed by its
/// own place and not by the end of its matrix.
const OWN: u32 = 32;
const BY_PLACE: u32 = 64;

const SAME: [W; 4] = [
    [ONE, 0, 0, 0],
    [0, ONE, 0, 0],
    [0, 0, ONE, 0],
    [0, 0, 0, ONE],
];

#[inline(always)]
fn times<L: Lanes>(o: &mut L, a: W, b: W) -> W {
    words::<L>(o.fm(L::v(a), L::v(b)))
}

/// The state's matrix by the emitter's, its last row from `place` if there is one.
#[inline(always)]
fn space<L: Lanes>(o: &mut L, [state, emitter]: [[W; 4]; 2], place: Option<W>) -> [W; 4] {
    let mut m = mul4(o, state.map(L::v), emitter.map(L::v));
    if let Some(place) = place {
        let v = o.fs(m[3], L::v(emitter[3]));
        m[3] = o.fa(v, L::v(place));
    }
    m.map(words::<L>)
}

#[inline(always)]
fn less<L: Lanes>(o: &mut L, a: W, b: W) -> W {
    words::<L>(o.fs(L::v(a), L::v(b)))
}

#[inline(always)]
fn turned<L: Lanes>(o: &mut L, v: W, m: [W; 3]) -> W {
    words::<L>(turn(o, L::v(v), m.map(L::v)))
}

#[inline(always)]
fn both<L: Lanes>(o: &mut L, a: [W; 3], b: [W; 3]) -> [W; 3] {
    mul3(o, a.map(L::v), b.map(L::v)).map(words::<L>)
}

/// How far off a plane an eye is: `a` by `b`, and `more`.
#[inline(always)]
fn off<L: Lanes>(o: &mut L, a: W, b: W, more: W) -> W {
    let m = o.fm(L::v(a), L::v(b));
    let s = sum(o, m);
    words::<L>(o.fa(s, L::dup(more[0])))
}

/// Works out the frame and returns where it is.
pub fn frame(ls: &mut Ls, f: Fpu) -> u32 {
    let q = |ls: &Ls, at: u32| ls.q(at).0;
    let put = |ls: &mut Ls, by: u32, x: W| ls.set_q(AT + by, Q(x));
    let settings = ls.w(FRAME);
    let state = ls.w(FRAME + 4);
    let more = ls.w(settings.wrapping_add(0x150));
    let flags = ls.w(settings);
    for (i, by) in (0..).zip([0xE0, 0xF0, 0x1C0]) {
        let (size, own) = (q(ls, SIZE + 16 * i), q(ls, state.wrapping_add(by)));
        put(ls, SCALES + 16 * i, run!(f, |o| times(o, size, own)));
    }
    let scale = q(ls, AT + SCALES);
    for i in 0..2 {
        let size = q(ls, more.wrapping_add(0x6C0 + 16 * i));
        put(ls, SIZES + 16 * i, size);
    }

    let matrices = [matrix(ls, state.wrapping_add(0x30)), matrix(ls, MATRIX)];
    let place = q(ls, PLACE);
    let by_place = (flags & BY_PLACE != 0).then_some(place);
    let m = run!(f, |o| space(o, matrices, by_place));
    let own = flags & OWN != 0;
    // The world's axes in the particles' space, a column each of the turn there.
    let mut into = [SAME[0], SAME[1], SAME[2]];
    let mut axes = rows(ls, AXES);
    let middle = if own {
        let [a, b, c] = [m[0], m[1], m[2]].map(|v| run!(f, |o| times(o, v, scale)));
        into = [0, 1, 2].map(|i| [a[i], b[i], c[i], 0]);
        set_rows(ls, AT, &[a, b, c, m[3]]);
        set_rows(ls, AT + SPACE, &[a, b, c, m[3]]);
        let from = run!(f, |o| less(o, place, m[3]));
        let [x, y, z, _] = run!(f, |o| turned(o, from, into));
        set_rows(ls, AT + MIDDLE - 16, &[[x, y, z, ONE], [0; 4], [0; 4]]);
        set_rows(ls, AT + EMITTER, &SAME);
        axes = run!(f, |o| both(o, into, axes));
        m[3]
    } else {
        let drawn = q(ls, DRAWN + 16);
        set_rows(ls, AT, &SAME);
        set_rows(ls, AT + SPACE, &[SAME[0], SAME[1], SAME[2], drawn]);
        let middle = q(ls, DRAWN);
        set_rows(ls, AT + MIDDLE - 16, &[place, middle, drawn]);
        set_rows(ls, AT + EMITTER, &m);
        [0; 4]
    };
    set_rows(ls, AT + INTO, &into);
    let view = ls.w(VIEW).wrapping_add(192);
    for i in 0..ls.w(VIEWS) {
        let mut eye = q(ls, view.wrapping_add(i << 8));
        let mut plane = q(ls, VIEW_PLANES.wrapping_add(i << 6));
        if own {
            eye = run!(f, |o| less(o, eye, middle));
            eye = run!(f, |o| turned(o, eye, into));
            plane = run!(f, |o| turned(o, plane, into));
        }
        put(ls, EYES.wrapping_add(16 * i), eye);
        put(ls, PLANES.wrapping_add(16 * i), plane);
        let more = q(ls, ls.w(settings.wrapping_add(0x60)).wrapping_add(0x60));
        let far = run!(f, |o| off(o, eye, plane, more));
        put(ls, OFF.wrapping_add(16 * i), far);
    }

    let number = |ls: &Ls, by: u32| q(ls, more.wrapping_add(by));
    let step = q(ls, STEP);
    let way = face_out(number(ls, 0xB0)[0], axes, rows(ls, AT + EMITTER));
    let fast = run!(f, |o| times(o, number(ls, 0xC0), step));
    put(ls, PUSH, run!(f, |o| times(o, way, fast)));
    let turning = number(ls, 0xD0);
    put(ls, PUSH + 16, run!(f, |o| times(o, turning, step)));
    let rate = number(ls, 0xE0);
    let rest = run!(f, |o| faded(o, rate, step));
    put(ls, PUSH + 32, [rest; 4]);
    let mut fall = q(ls, ls.w(SHARED).wrapping_add(0xF40));
    let time = if own {
        fall = run!(f, |o| turned(o, fall, into));
        step
    } else {
        run!(f, |o| times(o, step, scale))
    };
    put(ls, PUSH + 48, time);
    let fall = run!(f, |o| times(o, fall, step));
    let much = number(ls, 0x110);
    put(ls, FALL, run!(f, |o| times(o, much, fall)));
    AT
}
