//! Narrow-phase collision: a sphere at rest against a list of triangles (the narrow job's overlay
//! module sub_DB9580_10D00, function 0x10D30 with all it calls), in Rust.
//!
//! For each triangle: the sphere's centre put onto its plane, then moved to the nearest edge when
//! it falls outside ([`inside`]). The nearest such point within the best reach so far becomes the
//! result. A triangle that faces away is passed over, unless the query takes both sides.

use perihelion_runtime::spu::float::{self, Fpu, fcgt};
use perihelion_runtime::spu::{Q, ls::Ls};

use super::broad_cmd::set_h;
use super::lanes::{ONE, inv_sqrt};
use super::spu_ops::W;

/// Twice a triangle's area squared below which it is a line (about 1e-5).
const THIN: u32 = 0x3727_C5AC;
/// Word 3 of a point, in the module.
const POINT: u32 = 0x1_1230;
/// In the query's size words: triangles count from both sides.
const BOTH_SIDES: u32 = 0x10_0000;

/// The test's arguments (r3 to r7, r9 to r13); r8, the shape, isn't read.
pub struct Query {
    pub centre: W,
    pub radius: u32,
    pub size: u32,
    pub result: u32,
    pub object: u32,
    /// The triangles, 48 bytes each, and the bytes that go with them by number.
    pub triangles: u32,
    pub table: u32,
    pub count: u32,
    /// Where the triangle touched is kept, for a sphere stuck in it.
    pub extra: u32,
}

const fn yzx([x, y, z, _]: W) -> W {
    [y, z, x, x]
}

fn cross(f: Fpu, a: W, b: W) -> W {
    yzx(f.fnms4(yzx(b), a, f.fm4(b, yzx(a))))
}

fn dot(f: Fpu, a: W, b: W) -> u32 {
    let p = f.fm4(a, b);
    f.fa(f.fa(p[0], p[1]), p[2])
}

/// `a / b` as the SPU code refines it: frest, fi and one step.
fn over(f: Fpu, a: u32, b: u32) -> u32 {
    let e = float::fi(b, float::frest(b));
    let x = f.fm(a, e);
    f.fma(f.fnms(x, b, a), e, x)
}

/// 0x110D8: None when `p`, on the plane of the triangle 0, `b`, `c` with the normal `n`, is inside
/// it; else the nearest point of the first edge it is outside of.
fn inside(f: Fpu, b: W, c: W, n: W, p: W) -> Option<W> {
    let out = |x: W| fcgt(0, dot(f, x, n)) != 0;
    let (from, to) = if out(cross(f, b, p)) {
        ([0; 4], b)
    } else if out(cross(f, p, c)) {
        (c, [0; 4])
    } else if out(cross(f, f.fs4(c, b), f.fs4(p, b))) {
        (b, c)
    } else {
        return None;
    };
    let along = f.fs4(to, from);
    let t = over(f, dot(f, f.fs4(p, from), along), dot(f, along, along));
    let t = if fcgt(t, ONE) != 0 { ONE } else { t };
    let t = if fcgt(0, t) != 0 { 0 } else { t };
    Some(f.fma4(along, [t; 4], from))
}

/// Test the query's triangles, keeping the nearest hit in its result.
pub fn triangles(ls: &mut Ls, q: &Query) {
    let f = Fpu::current();
    let reach = f.fa(ls.w(q.result + 0x58), q.radius);
    let mut best = f.fm(reach, reach);
    let mut last = None;
    let point = ls.q(POINT).0;
    for i in 0..q.count {
        let at = q.triangles + 48 * i;
        let [a, b, c] = [0, 16, 32].map(|k| ls.q(at + k).0);
        let from_a = f.fs4(q.centre, a);
        let (ab, ac) = (f.fs4(b, a), f.fs4(c, a));
        let n = cross(f, ab, ac);
        let height = dot(f, from_a, n);
        if q.size & BOTH_SIDES == 0 && fcgt(0, height) != 0 {
            continue;
        }
        let area = dot(f, n, n);
        if fcgt(THIN, area) != 0 {
            continue;
        }
        let t = over(f, height, area);
        let mut far = f.fm(t, f.fm(t, area));
        if fcgt(far, best) != 0 {
            continue;
        }
        let mut p = f.fma4(n, [t ^ 0x8000_0000; 4], from_a);
        if let Some(edge) = inside(f, ab, ac, n, p) {
            p = edge;
            let d = f.fs4(p, from_a);
            far = dot(f, d, d);
            if fcgt(far, best) != 0 {
                continue;
            }
        }
        best = far;
        last = Some(i);
        let length = if fcgt(far, 0) == 0 {
            0
        } else {
            f.fm(inv_sqrt(f, far), far)
        };
        let whole = |[x, y, z, _]: W| Q([x | point[0], y | point[1], z | point[2], point[3]]);
        let first = ls.q(q.result).0;
        ls.set_q(q.result, whole(first));
        ls.set_q(q.result + 0x10, whole(f.fa4(p, a)));
        for k in [0x2C, 0x3C, 0x4C] {
            ls.set_w(q.result + k, 0);
        }
        ls.set_w(q.result + 0x50, q.object);
        ls.set_w(q.result + 0x58, f.fs(length, q.radius));
        // The triangle's number, its kind, and its byte in the table.
        set_h(ls, q.result + 0x5C, a[3] & 0xFFFF);
        let low = u32::from(ls.h(q.result + 0x5E)) & 0xFF;
        set_h(ls, q.result + 0x5E, b[3] >> 27 << 8 | low);
        let name = q.table.wrapping_add(a[3]);
        let byte = u32::from(ls.h(name & !1)) >> (8 * (!name & 1)) & 0xFF;
        ls.set_w(q.result + 0x60, byte);
    }
    if ls.w(q.result + 0x50) == q.object {
        // The hit can be another part's: then this is what comes before the list, as the SPU's.
        let at = q
            .triangles
            .wrapping_add(48u32.wrapping_mul(last.unwrap_or(u32::MAX)));
        ls.set_q(q.extra, Q([1; 4]));
        for k in [0, 16, 32] {
            let corner = ls.q(at.wrapping_add(k));
            ls.set_q(q.extra + 16 + k, corner);
        }
    }
}
