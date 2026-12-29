//! Moving and turning a body the particles start from: the second table's function at 0C.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::parent::{
    M3, X_AXIS, about, clamp, cross, face_out, inverse_length, mul3, next_random, rows, set_rows,
    sum, turn, words,
};
use super::tracks::faded;
use crate::jobs::lanes::{HALF, Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::W;

/// The time since the last frame, in every word.
const STEP: u32 = 0x2_0B80;
const PI: u32 = 0x4049_0FDA;
/// The least square of a length to divide by.
const SHORT: u32 = 0x33D6_0000;
/// The cosine from which two directions count as the same (or, negated, as opposite).
const SAME: u32 = 0x3F7F_F972;

/// `v` at length 1, or `other` if it's too short; and its length's square.
#[inline(always)]
pub fn unit<L: Lanes>(o: &mut L, v: L::V, other: W) -> (L::V, L::V) {
    let square = o.fm(v, v);
    let square = sum(o, square);
    let near = inverse_length(o, square);
    let one = o.fm(v, near);
    let long = L::gt_spu(square, L::dup(SHORT));
    (L::sel(long, one, L::v(other)), square)
}

/// The angle whose cosine is `c`, in every lane.
#[inline(always)]
fn arc_cosine<L: Lanes>(o: &mut L, c: u32) -> L::V {
    let k = L::dup;
    let x = k(c & !SIGN);
    let rest = o.fs(k(ONE), x);
    let near = L::rsqrt(rest);
    let a = o.fma(x, k(0xBAA5_7A2C), k(0x3BDA_90C5));
    let b = o.fma(x, k(0xBD4D_8392), k(0x3DB6_3A9E));
    let a = o.fma(a, x, k(0xBC8B_FC66));
    let b = o.fma(b, x, k(0xBE5B_BFCA));
    let a = o.fma(a, x, k(0x3CFD_10F8));
    let b = o.fma(b, x, k(0x3FC9_0FDA));
    let x2 = o.fm(x, x);
    let x4 = o.fm(x2, x2);
    let p = o.fma(a, x4, b);
    // The root of `rest`, one step nearer.
    let root = o.fm(near, rest);
    let more = o.fnms(near, root, k(0x3F80_0001));
    let half = o.fm(root, k(HALF));
    let root = o.fma(more, half, root);
    if c & SIGN == 0 {
        o.fm(root, p)
    } else {
        o.fnms(root, p, k(PI))
    }
}

/// The turn that takes direction `from` to direction `to`, or `part` of the way (0x1B3B8).
#[inline(always)]
fn between<L: Lanes>(o: &mut L, from: L::V, to: L::V, part: L::V) -> M3<L> {
    let k = L::dup;
    let along = o.fm(from, to);
    let along = sum(o, along);
    let c = L::w(clamp::<L>(along, k(ONE | SIGN), k(ONE)))[0];
    let more = |a: u32, b: u32| L::w(L::gt_spu(k(a), k(b)))[0] != 0;
    if more(c, SAME) {
        return [[ONE, 0, 0, 0], [0, ONE, 0, 0], [0, 0, ONE, 0]].map(L::v);
    }
    if !more(SAME | SIGN, c) {
        let axis = cross(o, from, to);
        let (axis, _) = unit(o, axis, X_AXIS);
        let angle = arc_cosine(o, c);
        let angle = o.fm(angle, part);
        return about(o, axis, angle);
    }
    // Half a turn, round anything square to `from`.
    let up = o.fm(from, L::v([0, ONE, 0, 0]));
    let up = L::w(sum(o, up))[0];
    let axis = if more(up & !SIGN, SAME) {
        L::v(X_AXIS)
    } else {
        let back = o.fm(from, k(ONE | SIGN));
        let side = L::v([L::w(from)[2], 0, L::w(back)[0], 0]);
        unit(o, side, X_AXIS).0
    };
    let angle = o.fm(part, k(PI));
    about(o, axis, angle)
}

/// The settings of a flight, as they are in the store.
struct Flight {
    /// How hard it's pushed the way its face looks, and how hard any way at random.
    push: W,
    shake: W,
    /// How fast it slows down, and its least and greatest speed.
    drag: W,
    least: W,
    most: W,
    /// What it turns round.
    axis: W,
}

/// At 0C: moves the body at `body` (three rows and a place) by its speed at `speed` for a frame,
/// after what `settings` does to that speed; then turns it by `angle` from the rows at `basis`,
/// and, if the settings say so, on to look where it goes.
pub fn fly(ls: &mut Ls, f: Fpu, [body, speed, other, settings, basis]: [u32; 5], angle: W) {
    let q = |ls: &Ls, at: u32| ls.q(at).0;
    let set = |by: u32| q(ls, settings.wrapping_add(by));
    let out = face_out(set(0x20)[0], rows(ls, other), rows(ls, body));
    let flight = Flight {
        push: set(0x30),
        shake: set(0x40),
        drag: set(0x50),
        least: set(0x60),
        most: set(0x70),
        axis: set(0xA0),
    };
    let (step, old) = (q(ls, STEP), q(ls, speed));
    let random = next_random(ls);
    let new = run!(f, |o| sped(o, &flight, old, out, random, step));
    ls.set_q(speed, Q(new));
    let place = q(ls, body.wrapping_add(48));
    let place = run!(f, |o| moved(o, new, step, place));
    ls.set_q(body.wrapping_add(48), Q(place));

    let turned = run!(f, |o| axis_turn(o, flight.axis, angle));
    // A row at a time, as `basis` may be the body itself.
    for (i, row) in (0..).zip(turned) {
        let basis = rows(ls, basis);
        let row = run!(f, |o| row_by(o, row, basis));
        ls.set_q(body.wrapping_add(16 * i), Q(row));
    }
    if q(ls, settings)[0] & 1 != 0 {
        let now = rows(ls, body);
        if let Some(rows) = run!(f, |o| facing(o, now, new)) {
            set_rows(ls, body, &rows);
        }
    }
}

/// The speed after a frame.
#[inline(always)]
fn sped<L: Lanes>(o: &mut L, t: &Flight, old: W, out: W, random: W, step: W) -> W {
    let push = o.fm(L::v(out), L::v(t.push));
    let v = o.fma(push, L::v(step), L::v(old));
    let square = o.fm(v, v);
    let square = sum(o, square);
    let near = inverse_length(o, square);
    let long = o.fm(near, square);
    let long = L::sel(L::gt_spu(square, L::dup(0)), long, L::dup(0));
    let shake = o.fm(L::v(t.shake), L::v(random));
    let v = o.fma(shake, long, v);
    let (way, _) = unit(o, v, [0; 4]);
    let left = L::dup(faded(o, t.drag, step));
    let long = o.fm(left, long);
    let long = clamp::<L>(long, L::v(t.least), L::v(t.most));
    let [x, y, z, _] = words::<L>(o.fm(way, long));
    [x, y, z, 0]
}

#[inline(always)]
fn moved<L: Lanes>(o: &mut L, speed: W, step: W, place: W) -> W {
    words::<L>(o.fma(L::v(speed), L::v(step), L::v(place)))
}

#[inline(always)]
fn axis_turn<L: Lanes>(o: &mut L, axis: W, angle: W) -> [W; 3] {
    about(o, L::v(axis), L::v(angle)).map(words::<L>)
}

#[inline(always)]
fn row_by<L: Lanes>(o: &mut L, row: W, basis: [W; 3]) -> W {
    words::<L>(turn(o, L::v(row), basis.map(L::v)))
}

/// `rows` turned so that the last one is the way `speed` goes, if it goes anywhere.
#[inline(always)]
fn facing<L: Lanes>(o: &mut L, rows: [W; 3], speed: W) -> Option<[W; 3]> {
    let (way, square) = unit(o, L::v(speed), X_AXIS);
    if L::w(L::gt_spu(square, L::dup(0x3727_C5AC)))[0] == 0 {
        return None;
    }
    let rows = rows.map(L::v);
    let m = between(o, rows[2], way, L::dup(ONE));
    Some(mul3(o, rows, m).map(words::<L>))
}
