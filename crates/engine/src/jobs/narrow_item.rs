//! The narrow-phase contact tests of job_B8A980 on one candidate object, in Rust: 0x97C0 (a
//! segment), 0xC6E0 and 0x22E8 (a moving sphere) and 0xC240 (a sphere at rest).
//!
//! They are one function with four sets of arguments. A mesh (shape kind 1) has its vertices
//! brought into the query's space and its triangles gathered, and goes to the overlay's triangle
//! test; any other shape goes to the overlay's other test as it is. When the object is then the
//! nearest so far, the name the shape keeps for the touched part goes into the result.
//!
//! Two paths stay lifted, as no recorded
//! command takes them: a mesh in main memory, and shape kind 4.

use perihelion_runtime::spu::float::{Fpu, fcgt};
use perihelion_runtime::spu::{Q, ls::Ls};

use super::broad_cmd::set_h;
use super::lanes::{SIGN, inv_sqrt};
use super::narrow_cmd::Unported;
use super::narrow_mesh::{gather_takes, transform_takes};
use super::narrow_obj::{self as obj, VERTS};
use super::spu_ops::{Regs, W, rotqbyi, zip};
use super::{narrow_ball, narrow_near, narrow_shape, simd};

/// What the overlay is told besides the query: 0x22760, whose first word the sphere test clears.
const EXTRA: u32 = 0x2_2760;
/// The best distance so far, how much it may grow, and the nearest object, in a result.
const BEST: u32 = 84;
const REACH: u32 = 88;
const NEAREST: u32 = 80;
const PART: u32 = 96;

/// A contact test: the query it is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Query {
    /// 0x97C0.
    Segment,
    /// 0xC6E0.
    Sweep,
    /// 0x22E8: gives up on a mesh once the best so far is nearer than the radius.
    NearSweep,
    /// 0xC240.
    Sphere,
}

impl Query {
    const fn of(test: u32) -> Option<Self> {
        Some(match test {
            0x97C0 => Self::Segment,
            0xC6E0 => Self::Sweep,
            0x22E8 => Self::NearSweep,
            0xC240 => Self::Sphere,
            _ => return None,
        })
    }

    /// How much stack the lifted test takes.
    const fn frame(self) -> u32 {
        match self {
            Self::Sphere => 288,
            Self::Segment => 528,
            Self::Sweep | Self::NearSweep => 560,
        }
    }
}

/// A test's arguments: the command, the result, the shape's data, the object, and the overlay's
/// tests for a mesh and for any other shape.
pub type Args = [u32; 6];

/// A mesh gathered for the overlay: its triangles, the table that goes with them, and how many.
struct Mesh {
    triangles: u32,
    table: u32,
    count: W,
    /// The query's length (0 for a sphere at rest).
    length: u32,
}

/// Run the contact test at `test` into its result.
pub fn run(ls: &mut Ls, test: u32, r1: u32, args: &Args) -> Result<(), Unported> {
    let query = Query::of(test).ok_or(Unported)?;
    let &[command, result, data, object, on_mesh, on_other] = args;
    let kind = ls.w(data + 0x24) >> 8 & 15;
    if kind == 4 {
        return Err(Unported);
    }
    let sp = r1.wrapping_sub(query.frame());
    let [from, to, size, group] = [0x40, 0x50, 0x30, 0x10].map(|at| ls.q(command + at).0);
    let radius = rotqbyi(size, 12);
    let best = [ls.w(result + BEST); 4];
    let [result_, data_, object_, extra] = [result, data, object, EXTRA].map(|x| [x; 4]);
    if kind == 1 {
        // The bounds the transform sorts the vertices by, or none for the segment and sweeps.
        if matches!(query, Query::Sphere | Query::NearSweep) {
            let left = Fpu::current().fa(radius[0], ls.w(result + REACH));
            if fcgt(0, left) != 0 {
                if query == Query::Sphere {
                    ls.set_q(EXTRA, Q([0; 4]));
                }
                return Ok(());
            }
        }
        let m = mesh(ls, query, sp, data, [from, to, size, group]).ok_or(Unported)?;
        let frame = [sp + 0x60; 4];
        let [triangles, table, length] = [m.triangles, m.table, m.length].map(|x| [x; 4]);
        let n = m.count;
        match query {
            Query::Segment => touch(
                ls,
                query,
                (on_mesh, sp),
                &[
                    from, to, frame, size, group, best, result_, data_, object_, triangles, table,
                    n, extra,
                ],
            ),
            Query::Sweep => touch(
                ls,
                query,
                (on_mesh, sp),
                &[
                    from, to, radius, frame, size, group, best, result_, data_, object_, triangles,
                    table, n, extra,
                ],
            ),
            Query::NearSweep => touch(
                ls,
                query,
                (on_mesh, sp),
                &[
                    from, to, radius, frame, length, size, group, result_, data_, object_,
                    triangles, table, n, extra,
                ],
            ),
            Query::Sphere => {
                ls.set_q(EXTRA, Q([0; 4]));
                touch(
                    ls,
                    query,
                    (on_mesh, sp),
                    &[
                        from, radius, size, group, result_, data_, object_, triangles, table, n,
                        extra,
                    ],
                )
            }
        }?;
    } else {
        let mask = rotqbyi(group, 4);
        // The sphere's radius, and the best so far, are for the queries that have them.
        let q = narrow_shape::Query {
            from,
            to,
            radius: radius[0],
            flags: size[0],
            groups: group[0],
            mask: mask[0],
            best: best[0],
            result,
            data,
            object,
        };
        match query {
            Query::Segment => {
                narrow_shape::segment(ls, on_other, &q);
            }
            Query::Sweep => {
                narrow_shape::sweep(ls, on_other, sp, &q)?;
            }
            Query::NearSweep => {
                narrow_near::pass(ls, on_other, sp, &q)?;
            }
            Query::Sphere => {
                ls.set_q(EXTRA, Q([0; 4]));
                narrow_near::rest(ls, on_other, &q);
            }
        };
    }
    if ls.w(result + NEAREST) == object {
        name_part(ls, result, data);
    }
    Ok(())
}

/// 0xCB98: the part's number in the result becomes the shape's own name for it.
fn name_part(ls: &mut Ls, result: u32, data: u32) {
    let names = data + 132 + u32::from(ls.h(data + 0x24));
    let part = ls.w(result + PART);
    ls.set_w(result + PART, ls.w(names.wrapping_add(4 * part)));
}

/// The mesh in `data`'s vertices into the query's space, at [`VERTS`], and its triangles after
/// them. None, with nothing done, when it is in main memory or doesn't fit its kernels.
fn mesh(
    ls: &mut Ls,
    query: Query,
    sp: u32,
    data: u32,
    [from, to, size, group]: [W; 4],
) -> Option<Mesh> {
    if ls.w(data + 0x2C) != 0 || !simd::truncates() {
        return None;
    }
    let head = data + 128;
    let [vertices, points, faces, corners, table] =
        [0, 2, 6, 8, 12].map(|at| u32::from(ls.h(head + at)));
    let (points, table) = (head + points, head + table);
    let triangles = VERTS + 16 * vertices;
    // 0xCEC0's frame has the matrix the vertices go through.
    let matrix = sp - 0x40;
    let p = ls.as_ptr().cast_mut();
    if vertices != 0 && !transform_takes(p, VERTS, points + 16, vertices, matrix) {
        return None;
    }
    if faces != 0 {
        let used = triangles - VERTS;
        if used > 0xE000 {
            return None;
        }
        let (chunk, last) = obj::chunks(faces, obj::capacity(used))?;
        if !gather_takes(p, last, VERTS) || (chunk != last && !gather_takes(p, chunk, VERTS)) {
            return None;
        }
    }
    let radius = size[3];
    let f = Fpu::current();
    let own = [0x30, 0x40, 0x50, 0x60].map(|at| ls.q(data + at).0);
    let (rows, near, far, length) = if query == Query::Sphere {
        let near = from.map(|x| f.fs(x, radius));
        (own, near, from.map(|x| f.fa(x, radius)), 0)
    } else {
        let (length, (out, into)) = obj::capsule(f, from, to, &obj::consts(p));
        let rows = simd::wide(|| obj::product_of(f, into, own));
        for (at, q) in (0x20..)
            .step_by(16)
            .zip(into.iter().chain(&out).chain(&rows))
        {
            ls.set_q(sp + at, Q(*q));
        }
        if query == Query::Segment {
            (rows, [0; 4], [0, 0, length, 0], length)
        } else {
            let far = [radius, radius, f.fa(radius, length), radius];
            (rows, [radius ^ 0x8000_0000; 4], far, length)
        }
    };

    let mut r: Regs = [[0; 4]; 128];
    r[1] = [sp; 4];
    if vertices != 0 {
        let offset = simd::wide(|| obj::csflt145(ls.q(points).0));
        let origin = simd::wide(|| obj::origin_of(f, rows, offset));
        let last = [origin[0], origin[1], origin[2], rows[3][3]];
        for (at, q) in (0..).step_by(16).zip([rows[0], rows[1], rows[2], last]) {
            ls.set_q(matrix + at, Q(q));
        }
        let to = [VERTS, points + 16, vertices, matrix].map(|x| [x; 4]);
        r[3..=6].copy_from_slice(&to);
        (r[7], r[8]) = (near, far);
        let took = super::narrow_mesh::transform(p, &mut r);
        debug_assert!(took);
    }
    let flat = ls.w(data + 0x24) & 1;
    let args = [
        [triangles; 4],
        [head + corners; 4],
        [faces; 4],
        [VERTS; 4],
        [table; 4],
        // Which triangles the query is for.
        size,
        group,
        [flat; 4],
    ];
    let count = simd::wide(|| obj::gathers(p, &mut r, 0, args));
    Some(Mesh {
        triangles,
        table,
        count,
        length,
    })
}

/// 0xC1E8, before a sweep's first object: a sphere that hardly moves (under a hundredth of a
/// unit a side or so) is tested at rest instead.
pub fn rest(ls: &mut Ls, command: u32) {
    let f = Fpu::current();
    let moved = f.fs4(ls.q(command + 0x50).0, ls.q(command + 0x40).0);
    if fcgt(length2(f, moved), 0x3727_C5AC) == 0 {
        set_h(ls, command + 0x18, 4);
    }
}

/// The squared length of `x`'s words 0 to 2.
fn length2(f: Fpu, x: W) -> u32 {
    let s = f.fm4(x, x);
    f.fa(f.fa(s[0], s[1]), s[2])
}

fn scaled(f: Fpu, x: W, k: u32) -> W {
    f.fm4(x, [k; 4])
}

/// `x` with word 3 cleared: a direction.
const fn xyz([x, y, z, _]: W) -> W {
    [x, y, z, 0]
}

/// The squared length a direction must exceed to be normalized (about 1e-7).
const TINY: u32 = 0x33D6_0000;
/// The module's constants: the direction for a normal of no length, word 3 of a point, and the
/// normal of a sphere that starts at the touched point.
const DEFAULT: u32 = 0x1_0830;
const POINT: u32 = 0x1_0840;
const STUCK: u32 = 0x1_0950;

/// Finish a test's result with its `end` function; false when that isn't one of these. Each
/// turns what the overlay left into the command's answer: the point the query stops at, the
/// point touched, the way back and out, and how deep.
pub fn finish(ls: &mut Ls, end: u32, command: u32, result: u32) -> bool {
    if !matches!(end, 0x9708 | 0xB6E0 | 0xC548 | 0x21F8) {
        return false;
    }
    if ls.w(result + NEAREST) == 0 {
        return true;
    }
    let f = Fpu::current();
    let point = |ls: &Ls, q: W| zip(xyz(q), ls.q(POINT).0, |a, b| a | b);
    let touched = ls.q(result + 0x10).0;
    let unit = |ls: &Ls, x: W| {
        let l = length2(f, x);
        if fcgt(l, TINY) == 0 {
            ls.q(DEFAULT).0
        } else {
            scaled(f, x, inv_sqrt(f, l))
        }
    };
    let from = ls.q(command + 0x40).0;
    if end == 0x9708 {
        let normal = xyz(unit(ls, ls.q(result + 0x30).0));
        let at = point(ls, touched);
        ls.set_q(result, Q(at));
        ls.set_q(result + 0x10, Q(at));
        ls.set_q(result + 0x20, Q(normal));
        ls.set_q(result + 0x30, Q(normal));
        ls.set_q(result + 0x40, Q(xyz(f.fs4(from, touched))));
        return true;
    }
    if end == 0xB6E0 {
        // The overlay left all but the normal's length right.
        let n = ls.q(result + 0x30).0;
        let none = (0..3).all(|k| fcgt(0x3727_C5AC, n[k] & !SIGN) != 0);
        let normal = if none { ls.q(STUCK).0 } else { unit(ls, n) };
        for at in [0, 0x10] {
            let at = result + at;
            ls.set_q(at, Q(point(ls, ls.q(at).0)));
        }
        ls.set_q(result + 0x20, Q(xyz(f.fs4([0; 4], normal))));
        ls.set_q(result + 0x30, Q(xyz(normal)));
        ls.set_w(result + 0x4C, 0);
        return true;
    }
    let (centre, normal) = if end == 0xC548 {
        let out = f.fs4(from, touched);
        let l = length2(f, out);
        let normal = if fcgt(l, TINY) != 0 {
            scaled(f, out, inv_sqrt(f, l))
        } else if ls.w(EXTRA) == 1 {
            // The touched triangle's own normal.
            let [a, b, c] = [0x10, 0x20, 0x30].map(|at| ls.q(EXTRA + at).0);
            let turn = |[x, y, z, _]: W| [y, z, x, x];
            let (ab, ac) = (f.fs4(b, a), f.fs4(c, a));
            let n = turn(f.fnms4(turn(ac), ab, f.fm4(ac, turn(ab))));
            scaled(f, n, inv_sqrt(f, length2(f, n)))
        } else {
            ls.q(STUCK).0
        };
        (from, normal)
    } else {
        (ls.q(result).0, unit(ls, ls.q(result + 0x30).0))
    };
    let back = f.fs4([0; 4], normal);
    let radius = [ls.w(command + 0x3C); 4];
    let deep = scaled(f, back, ls.w(result + REACH));
    ls.set_q(result + 0x10, Q(point(ls, touched)));
    ls.set_q(result + 0x20, Q(xyz(back)));
    ls.set_q(result + 0x30, Q(xyz(normal)));
    ls.set_q(result + 0x40, Q(xyz(deep)));
    ls.set_q(result, Q(point(ls, f.fma4(back, radius, centre))));
    true
}

/// Where each overlay for meshes has its test.
const ON_MESH: u32 = 0x1_0D30;

/// The overlay's test of the query against the gathered triangles: `args` are its r3 on.
fn touch(ls: &mut Ls, query: Query, (at, sp): (u32, u32), args: &[W]) -> Result<(), Unported> {
    if at == ON_MESH {
        let p = ls.as_ptr().cast_mut();
        let mut r: Regs = [[0; 4]; 128];
        r[1] = [sp; 4];
        r[3..3 + args.len()].copy_from_slice(args);
        let took = match query {
            Query::Segment => super::narrow_ray::rays(p, &mut r, 0),
            Query::Sweep => super::narrow_path::path(p, &mut r, 0),
            Query::NearSweep => super::narrow_seg::triangles(p, &mut r, 0),
            Query::Sphere => {
                let w = |k: usize| r[k][0];
                let q = narrow_ball::Query {
                    centre: r[3],
                    radius: w(4),
                    size: w(5),
                    result: w(7),
                    object: w(9),
                    triangles: w(10),
                    table: w(11),
                    count: w(12),
                    extra: w(13),
                };
                narrow_ball::triangles(ls, &q);
                true
            }
        };
        if took {
            return Ok(());
        }
    }
    Err(Unported)
}
