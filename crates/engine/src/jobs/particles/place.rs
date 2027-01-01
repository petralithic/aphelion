//! Where new particles start and which way they face: 61 of the particle job's modules, eight
//! particles a call.
//!
//! Each module is one [`Shape`] to start in with one way to [`Face`], so they are one function
//! and a table ([`MODULES`]) by where the module is in the executable.
//!
//! A module is called with the job's function table (r3), the emitter (r4), its frame (r5), the
//! particles' four sizes twice (r6, r7), and where the eight places (r8) and eight ways to face
//! (r9) go. It only writes those and the random numbers' state.

use crate::jobs::simd::map;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::parent::{
    about, by_angles, cross, inverse_length, next_bits, next_random, next_signed, next_unit, rows,
    set_rows, sin_cos, sum, turn, words,
};
use crate::jobs::lanes::{HALF, Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::{Regs, W};

const MINUS: u32 = ONE | SIGN;
const TWO: u32 = 0x4000_0000;
/// Squared lengths up to this count as none.
const TINY: u32 = 0x33D6_0000;
const X_AXIS: W = [ONE, 0, 0, 0];
/// Pi / 180 and pi / 2.
const DEGREE: u32 = 0x3C8E_FA35;
const QUARTER: u32 = 0x3FC9_0FDA;

/// The frame's rows, the emitter's place and the target's, in r5 and r4.
const ROWS: u32 = 0x1D0;
const PLACE: u32 = 0x200;
const TARGET: u32 = 0x190;
/// The emitter's settings, by way of 0xB30: the first angle and how far round from it.
const SETTINGS: u32 = 0xB30;
const ANGLES: u32 = 0x150;
const FIRST: u32 = 0x70;
const ROUND: u32 = 0x90;

/// Where particles start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A ball, at a random part of the size.
    Ball,
    /// The ball's skin.
    Sphere,
    /// An arc round the frame's up axis, at random parts of the size.
    Disc,
    /// The arc's edge.
    Ring,
    /// The way from the axis to a random point, faced after a turn: inside and on the edge.
    Fan,
    FanEdge,
    /// A flat square and a cube.
    Square,
    Cube,
    /// Along the up axis.
    Line,
    /// A cone round the up axis, at random parts of the size.
    Cone,
    /// The cone's end.
    ConeEnd,
    /// The cone's facing from places along the frame's first axis.
    Spray,
    /// Along the line to the target, a random way off it.
    Beam,
    /// Round the middle of the line to the target, less by a random part of the size.
    Around,
    /// The same, from the emitter.
    Reach,
}

/// Which way they face.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    Out,
    In,
    /// Out or in, at random.
    Either,
    /// The way another of the eight went out.
    Other,
    /// Any way.
    Any,
    /// Across the way out.
    Across,
    AcrossEither,
    /// Up the frame's axis.
    Up,
    /// [`Shape::FanEdge`]'s two other angles: turned the other way, and either way.
    Back,
    Both,
}

/// Each module's address in the executable, shape and facing.
pub const MODULES: [(u32, Shape, Face); 61] = {
    use Face::{Across, AcrossEither, Any, Back, Both, Either, In, Other, Out, Up};
    use Shape::{
        Around, Ball, Beam, Cone, ConeEnd, Cube, Disc, Fan, FanEdge, Line, Reach, Ring, Sphere,
        Spray, Square,
    };
    [
        (0xBC_D680, Cone, Out),
        (0xBC_DC00, Cone, In),
        (0xBC_E180, Cone, Either),
        (0xBC_E780, Cone, Any),
        (0xBC_ED80, Cone, Across),
        (0xBC_F400, ConeEnd, Out),
        (0xBC_F980, ConeEnd, In),
        (0xBC_FF00, ConeEnd, Either),
        (0xBD_0480, ConeEnd, Any),
        (0xBD_0A00, ConeEnd, Across),
        (0xBD_1080, Ball, Out),
        (0xBD_1300, Ball, In),
        (0xBD_1600, Ball, Either),
        (0xBD_1900, Ball, Other),
        (0xBD_1C00, Ball, Across),
        (0xBD_2200, Sphere, Out),
        (0xBD_2480, Sphere, In),
        (0xBD_2700, Sphere, Either),
        (0xBD_2980, Sphere, Other),
        (0xBD_2C80, Sphere, Across),
        (0xBD_3200, Disc, Out),
        (0xBD_3580, Disc, In),
        (0xBD_3900, Disc, Either),
        (0xBD_3D00, Disc, Any),
        (0xBD_4080, Disc, Up),
        (0xBD_4400, Fan, Out),
        (0xBD_4880, Fan, In),
        (0xBD_4D00, Disc, AcrossEither),
        (0xBD_5100, Disc, Across),
        (0xBD_5500, Ring, Out),
        (0xBD_5880, Ring, In),
        (0xBD_5C00, Ring, Either),
        (0xBD_5F80, Ring, Any),
        (0xBD_6300, Ring, Up),
        (0xBD_6680, FanEdge, Out),
        (0xBD_6A80, FanEdge, Back),
        (0xBD_6F00, FanEdge, Both),
        (0xBD_7380, Ring, AcrossEither),
        (0xBD_7780, Ring, Across),
        (0xBD_7B00, Square, Up),
        (0xBD_7F80, Square, Any),
        (0xBD_8400, Cube, Out),
        (0xBD_8980, Cube, In),
        (0xBD_8E80, Cube, Either),
        (0xBD_9480, Cube, Any),
        (0xBD_9800, Line, Any),
        (0xBD_9B00, Line, Either),
        (0xBD_9E00, Spray, Out),
        (0xBD_A400, Beam, Up),
        (0xBD_A600, Beam, Out),
        (0xBD_A800, Beam, In),
        (0xBD_AA00, Beam, Any),
        (0xBD_AC00, Beam, Across),
        (0xBD_AF00, Around, Out),
        (0xBD_B180, Around, In),
        (0xBD_B400, Around, Across),
        (0xBD_B700, Around, Any),
        (0xBD_B980, Reach, Out),
        (0xBD_BC00, Reach, In),
        (0xBD_BE80, Reach, Across),
        (0xBD_C180, Reach, Any),
    ]
};

type Eight = [W; 8];
const EIGHT: [usize; 8] = [0, 1, 2, 3, 4, 5, 6, 7];

/// The eight places and ways to face.
pub type Placed = (Eight, Eight);

/// Lane `i` of the eight in `a` and `b`, in every lane.
#[inline(always)]
fn nth<L: Lanes>(a: L::V, b: L::V, i: usize) -> L::V {
    L::dup(if i < 4 { L::w(a)[i] } else { L::w(b)[i - 4] })
}

/// [`nth`] as the modules that loop over the eight have it: their shuffle moves on by two bytes of
/// the four, so the low half is always the first lane's.
#[inline(always)]
fn loose_nth<L: Lanes>(a: L::V, b: L::V, i: usize) -> L::V {
    let high = L::w(nth::<L>(a, b, i))[0];
    L::dup(high & 0xFFFF_0000 | L::w(a)[0] & 0xFFFF)
}

/// `v` a length of 1, or `none` when it has next to no length.
#[inline(always)]
fn unit<L: Lanes>(o: &mut L, v: L::V, none: L::V) -> L::V {
    let square = o.fm(v, v);
    let square = sum(o, square);
    let near = inverse_length(o, square);
    let d = o.fm(v, near);
    L::sel(L::gt_spu(square, L::dup(TINY)), L::flush(d), none)
}

/// `v` without its part along `along`, a length of 1.
#[inline(always)]
fn beside<L: Lanes>(o: &mut L, v: L::V, along: L::V) -> L::V {
    let m = o.fm(v, along);
    let part = sum(o, m);
    let v = o.fnms(along, part, v);
    unit(o, v, L::v(X_AXIS))
}

/// 1 where `x` is over a half, -1 elsewhere.
#[inline(always)]
fn way<L: Lanes>(x: L::V) -> L::V {
    L::sel(L::gt_spu(x, L::dup(HALF)), L::dup(ONE), L::dup(MINUS))
}

fn eight(mut f: impl FnMut() -> W) -> Eight {
    [0; 8].map(|_| f())
}

/// `v` the other way where `sign`'s top bit is set.
#[inline(always)]
fn flip<L: Lanes>(v: L::V, sign: u32) -> W {
    L::w(L::xor(L::flush(v), L::dup(sign & SIGN)))
}

/// What a call was given.
struct Given {
    sizes: [W; 2],
    rows: [W; 3],
    /// The first angle and how far round from it.
    first: W,
    round: W,
    /// The frame's place and the emitter's target.
    from: W,
    to: W,
}

impl Given {
    fn new(ls: &Ls, [emitter, frame]: [u32; 2], sizes: [W; 2]) -> Self {
        let q = |a: u32, by: u32| ls.q(a.wrapping_add(by)).0;
        let settings = q(q(emitter, SETTINGS)[0], ANGLES)[0];
        Self {
            sizes,
            rows: rows(ls, frame.wrapping_add(ROWS)),
            first: q(settings, FIRST),
            round: q(settings, ROUND),
            from: q(frame, PLACE),
            to: q(emitter, TARGET),
        }
    }
}

/// The number of the module that is loaded.
pub const LOADED: u32 = 0x1_F290;
/// The modules by the game's numbers for them: the order of its own table.
pub const NUMBERED: [u32; 61] = [
    0xBD_1080, 0xBD_1300, 0xBD_1600, 0xBD_1900, 0xBD_1C00, 0xBD_2200, 0xBD_2480, 0xBD_2700,
    0xBD_2980, 0xBD_2C80, 0xBC_D680, 0xBC_DC00, 0xBC_E180, 0xBC_E780, 0xBC_ED80, 0xBC_F400,
    0xBC_F980, 0xBC_FF00, 0xBD_0480, 0xBD_0A00, 0xBD_3200, 0xBD_3580, 0xBD_3900, 0xBD_3D00,
    0xBD_4080, 0xBD_4400, 0xBD_4880, 0xBD_4D00, 0xBD_5100, 0xBD_5500, 0xBD_5880, 0xBD_5C00,
    0xBD_5F80, 0xBD_6300, 0xBD_6680, 0xBD_6A80, 0xBD_6F00, 0xBD_7380, 0xBD_7780, 0xBD_7F80,
    0xBD_7B00, 0xBD_8400, 0xBD_8980, 0xBD_8E80, 0xBD_9480, 0xBD_9800, 0xBD_9B00, 0xBD_9E00,
    0xBD_A400, 0xBD_A600, 0xBD_A800, 0xBD_AA00, 0xBD_AC00, 0xBD_AF00, 0xBD_B180, 0xBD_B400,
    0xBD_B700, 0xBD_B980, 0xBD_BC00, 0xBD_BE80, 0xBD_C180,
];

/// The module that is at `module` in the executable, called as the parent job does; whether it's
/// one of these.
pub fn call(ls: &mut Ls, r: &Regs, f: Fpu, module: u32) -> bool {
    let Ok(at) = MODULES.binary_search_by_key(&module, |m| m.0) else {
        return false;
    };
    let (_, shape, face) = MODULES[at];
    let g = Given::new(ls, [r[4][0], r[5][0]], [r[6], r[7]]);
    let (places, faces) = started(ls, f, &g, shape, face);
    set_rows(ls, r[8][0], &places);
    set_rows(ls, r[9][0], &faces);
    true
}

/// Eight places and ways from `module` for the emitter and frame `of`, if it's one of these.
pub fn eight_at(ls: &mut Ls, f: Fpu, module: u32, of: [u32; 2], sizes: [W; 2]) -> Option<Placed> {
    let at = MODULES.binary_search_by_key(&module, |m| m.0).ok()?;
    let (_, shape, face) = MODULES[at];
    let g = Given::new(ls, of, sizes);
    Some(started(ls, f, &g, shape, face))
}

fn started(ls: &mut Ls, f: Fpu, g: &Given, shape: Shape, face: Face) -> Placed {
    match shape {
        Shape::Ball | Shape::Sphere => ball(ls, f, g, shape, face),
        Shape::Disc | Shape::Ring => disc(ls, f, g, shape, face),
        Shape::Fan | Shape::FanEdge => fan(ls, f, g, shape, face),
        Shape::Square | Shape::Cube => cube(ls, f, g, shape, face),
        Shape::Line => line(ls, f, g, face),
        Shape::Cone | Shape::ConeEnd | Shape::Spray => cone(ls, f, g, shape, face),
        Shape::Beam => beam(ls, f, g, face),
        Shape::Around | Shape::Reach => around(ls, f, g, shape, face),
    }
}

/// `a` by `b`, twice four at a time.
#[inline(always)]
fn scaled<L: Lanes>(o: &mut L, a: [W; 2], b: [W; 2]) -> [L::V; 2] {
    map!([0, 1], |n| o.fm(L::v(a[n]), L::v(b[n])))
}

fn ball(ls: &mut Ls, f: Fpu, g: &Given, shape: Shape, face: Face) -> Placed {
    let part = shape == Shape::Ball;
    let (mut d, mut u) = ([[0; 4]; 8], [[0; 4]; 2]);
    for (d, u) in d.as_chunks_mut::<4>().0.iter_mut().zip(&mut u) {
        d.fill_with(|| next_random(ls));
        if part || face == Face::Either {
            *u = next_unit(ls);
        }
    }
    let places = run!(f, |o| ball_places(o, g.sizes, &d, u, part, face));
    let faces = match face {
        Face::Other => {
            d.reverse();
            d
        }
        Face::Across => run!(f, |o| ball_across(o, &d)),
        _ => d,
    };
    (places, faces)
}

#[inline(always)]
fn ball_places<L: Lanes>(
    o: &mut L,
    sizes: [W; 2],
    d: &Eight,
    u: [W; 2],
    part: bool,
    face: Face,
) -> Eight {
    let far = map!([0, 1], |n| {
        let (size, u) = (L::v(sizes[n]), L::v(u[n]));
        let size = if part { o.fm(size, u) } else { size };
        match face {
            Face::In => o.fm(size, L::dup(MINUS)),
            Face::Either => o.fm(size, way::<L>(u)),
            _ => size,
        }
    });
    // The skin's particles that face in have a size for each axis: the game takes the four
    // sizes for a vector there.
    let by_axis = !part && matches!(face, Face::In | Face::Either);
    map!(EIGHT, |i| {
        let far = if by_axis {
            far[i / 4]
        } else {
            nth::<L>(far[0], far[1], i)
        };
        words::<L>(o.fm(L::v(d[i]), far))
    })
}

#[inline(always)]
fn ball_across<L: Lanes>(o: &mut L, d: &Eight) -> Eight {
    let mut faces = [[0; 4]; 8];
    for i in 0..4 {
        let (one, other) = (L::v(d[i]), L::v(d[i + 4]));
        let a = beside(o, other, one);
        let b = beside(o, a, other);
        (faces[i], faces[i + 4]) = (L::w(a), L::w(b));
    }
    faces
}

/// The eight angles from the emitter's settings, in every lane, each `u` of the way round.
#[inline(always)]
fn angles<L: Lanes>(o: &mut L, first: L::V, round: L::V, u: [W; 2]) -> [L::V; 8] {
    map!(EIGHT, |i| {
        let angle = o.fma(round, loose_nth::<L>(L::v(u[0]), L::v(u[1]), i), first);
        o.fm(angle, L::dup(DEGREE))
    })
}

fn disc(ls: &mut Ls, f: Fpu, g: &Given, shape: Shape, face: Face) -> Placed {
    let mut two =
        |on: bool, get: fn(&mut Ls) -> W| [0; 2].map(|_| if on { get(ls) } else { [0; 4] });
    let u = two(true, next_unit);
    let part = two(shape == Shape::Disc, next_unit);
    let part = (shape == Shape::Disc).then_some(part);
    let either = matches!(face, Face::Either | Face::AcrossEither);
    let signs = two(either, next_signed);
    let mut placed = run!(f, |o| disc_places(o, g, u, part, signs, face));
    if face == Face::Any {
        placed.1 = eight(|| next_random(ls));
    }
    placed
}

#[inline(always)]
fn disc_places<L: Lanes>(
    o: &mut L,
    g: &Given,
    u: [W; 2],
    part: Option<[W; 2]>,
    signs: [W; 2],
    face: Face,
) -> Placed {
    let x = L::v(X_AXIS);
    let side = unit(o, L::v(g.rows[1]), x);
    let up = unit(o, L::v(g.rows[2]), x);
    let first = o.fm(L::v(g.first), L::dup(TWO));
    let round = o.fm(L::v(g.round), L::dup(TWO));
    let angles = angles(o, first, round, u);
    let (mut places, mut faces) = ([[0; 4]; 8], [[0; 4]; 8]);
    for i in EIGHT {
        let m = about(o, up, angles[i]);
        let v = turn(o, side, m);
        let mut far = loose_nth::<L>(L::v(g.sizes[0]), L::v(g.sizes[1]), i);
        if let Some(p) = part {
            far = o.fm(far, loose_nth::<L>(L::v(p[0]), L::v(p[1]), i));
        }
        places[i] = words::<L>(o.fm(v, far));
        let sign = signs[i / 4][i % 4];
        faces[i] = match face {
            Face::In => words::<L>(o.fm(v, L::dup(MINUS))),
            Face::Either => flip::<L>(v, sign),
            Face::Up => L::w(up),
            Face::Across | Face::AcrossEither => flip::<L>(cross(o, up, v), sign),
            _ => words::<L>(v),
        };
    }
    (places, faces)
}

fn fan(ls: &mut Ls, f: Fpu, g: &Given, shape: Shape, face: Face) -> Placed {
    let u = [0; 2].map(|_| next_unit(ls));
    let part = (shape == Shape::Fan).then(|| [0; 2].map(|_| next_unit(ls)));
    let d = eight(|| next_random(ls));
    run!(f, |o| fan_places(o, g, u, part, &d, face))
}

#[inline(always)]
fn fan_places<L: Lanes>(
    o: &mut L,
    g: &Given,
    u: [W; 2],
    part: Option<[W; 2]>,
    d: &Eight,
    face: Face,
) -> Placed {
    let (up, x) = (L::v(g.rows[2]), L::v(X_AXIS));
    let (mut first, mut round) = (L::v(g.first), L::v(g.round));
    match face {
        Face::Back => {
            first = o.fm(first, L::dup(MINUS));
            round = o.fm(round, L::dup(MINUS));
        }
        Face::Both => {
            round = o.fma(first, L::dup(TWO), round);
            first = o.fm(first, L::dup(MINUS));
        }
        _ => {}
    }
    let angles = angles(o, first, round, u);
    let mut sizes = g.sizes.map(L::v);
    if let Some(p) = part {
        // The second four's sizes come from the first four's.
        sizes[0] = o.fm(sizes[0], L::v(p[0]));
        sizes[1] = o.fm(sizes[0], L::v(p[1]));
    }
    let (mut places, mut faces) = ([[0; 4]; 8], [[0; 4]; 8]);
    for i in EIGHT {
        let out = beside(o, L::v(d[i]), up);
        places[i] = words::<L>(o.fm(out, loose_nth::<L>(sizes[0], sizes[1], i)));
        let out = if face == Face::In {
            L::xor(out, L::dup(SIGN))
        } else {
            out
        };
        let axis = cross(o, up, out);
        let axis = unit(o, axis, x);
        let m = about(o, axis, angles[i]);
        let v = turn(o, up, m);
        faces[i] = L::w(unit(o, v, x));
    }
    (places, faces)
}

fn cube(ls: &mut Ls, f: Fpu, g: &Given, shape: Shape, face: Face) -> Placed {
    let u = eight(|| next_unit(ls));
    let mut placed = run!(f, |o| cube_places(o, g, &u, shape, face));
    if face == Face::Any {
        placed.1 = eight(|| next_random(ls));
    }
    placed
}

#[inline(always)]
fn cube_places<L: Lanes>(o: &mut L, g: &Given, u: &Eight, shape: Shape, face: Face) -> Placed {
    let flat = shape == Shape::Square;
    let deep = |x: u32| if flat { 0 } else { x };
    let twice = L::v([TWO, TWO, deep(TWO), 0]);
    let less = L::v([MINUS, MINUS, deep(MINUS), SIGN]);
    let x = L::v(X_AXIS);
    let up = unit(o, L::v(g.rows[2]), x);
    let sizes = map!(g.sizes, |s| {
        let s = L::v(s);
        if face == Face::In {
            o.fm(s, L::dup(MINUS))
        } else {
            s
        }
    });
    let (mut places, mut faces) = ([[0; 4]; 8], [[0; 4]; 8]);
    for i in EIGHT {
        let mut v = o.fma(L::v(u[i]), twice, less);
        if flat {
            v = turn(o, v, g.rows.map(L::v));
        }
        // As in a ball's skin, facing in takes a size for each axis.
        let far = if face == Face::In {
            sizes[i / 4]
        } else {
            nth::<L>(sizes[0], sizes[1], i)
        };
        places[i] = words::<L>(o.fm(v, far));
        faces[i] = match face {
            Face::Up => L::w(up),
            Face::Any => [0; 4],
            _ => {
                let v = unit(o, v, x);
                if face == Face::Either {
                    let way = way::<L>(L::dup(u[i & 4][i % 4]));
                    words::<L>(o.fm(v, way))
                } else {
                    L::w(v)
                }
            }
        };
    }
    (places, faces)
}

fn line(ls: &mut Ls, f: Fpu, g: &Given, face: Face) -> Placed {
    let u = [0; 2].map(|_| next_unit(ls));
    let mut placed = run!(f, |o| line_places(o, g, u));
    if face == Face::Any {
        placed.1 = eight(|| next_random(ls));
    }
    placed
}

#[inline(always)]
fn line_places<L: Lanes>(o: &mut L, g: &Given, u: [W; 2]) -> Placed {
    let up = unit(o, L::v(g.rows[2]), L::v(X_AXIS));
    let far = scaled(o, g.sizes, u);
    let ways = u.map(|u| way::<L>(L::v(u)));
    (
        map!(EIGHT, |i| words::<L>(o.fm(up, nth::<L>(far[0], far[1], i)))),
        map!(EIGHT, |i| words::<L>(
            o.fm(up, nth::<L>(ways[0], ways[1], i))
        )),
    )
}

/// What a cone draws before its particles: which way round (random bits), and twice four turns
/// round it and tilts from its axis.
struct Tilts {
    bits: W,
    round: [W; 2],
    tilt: [W; 2],
}

fn cone(ls: &mut Ls, f: Fpu, g: &Given, shape: Shape, face: Face) -> Placed {
    let bits = next_bits(ls);
    let mut t = Tilts {
        bits,
        round: [[0; 4]; 2],
        tilt: [[0; 4]; 2],
    };
    for n in 0..2 {
        t.round[n] = next_signed(ls);
        t.tilt[n] = next_unit(ls);
    }
    let part = match shape {
        Shape::Cone => Some([0; 2].map(|_| next_unit(ls))),
        Shape::Spray => Some([0; 2].map(|_| next_signed(ls))),
        _ => None,
    };
    let mut placed = run!(f, |o| cone_places(o, g, &t, part, shape, face));
    if face == Face::Any {
        placed.1 = eight(|| next_random(ls));
    }
    placed
}

#[inline(always)]
fn cone_places<L: Lanes>(
    o: &mut L,
    g: &Given,
    t: &Tilts,
    part: Option<[W; 2]>,
    shape: Shape,
    face: Face,
) -> Placed {
    let x = L::v(X_AXIS);
    let along = unit(o, L::v(g.rows[0]), x);
    // The angles about the first two axes, four at a time.
    let tilts = map!([0, 1], |n| {
        let round = o.fm(L::v(t.round[n]), L::dup(QUARTER));
        let (s, c) = sin_cos(o, round);
        let sign = L::v(t.bits.map(|b| b << [3, 11][n] & SIGN));
        let far = o.fma(L::v(t.tilt[n]), L::v(g.round), L::v(g.first));
        let far = o.fm(far, L::dup(DEGREE));
        map!([s, c], |v| words::<L>(o.fm(far, L::xor(sign, v))))
    });
    let sizes = part.map_or_else(|| g.sizes.map(L::v), |p| scaled(o, g.sizes, p));
    let bytes: [[u8; 4]; 4] = t.bits.map(u32::to_be_bytes);
    let (mut places, mut faces) = ([[0; 4]; 8], [[0; 4]; 8]);
    for i in EIGHT {
        let [s, c] = tilts[i / 4];
        let m = by_angles(o, L::v([s[i % 4], c[i % 4], 0, 0]));
        let v = turn(o, m[2], g.rows.map(L::v));
        let far = loose_nth::<L>(sizes[0], sizes[1], i);
        let start = if shape == Shape::Spray { along } else { v };
        places[i] = words::<L>(o.fm(start, far));
        faces[i] = match face {
            Face::In => flip::<L>(v, SIGN),
            Face::Either => flip::<L>(v, u32::from(bytes[(i + 2) / 4][(i + 2) % 4]) << 24),
            Face::Across => {
                let a = cross(o, v, L::v(g.rows[2]));
                L::w(unit(o, a, x))
            }
            _ => words::<L>(v),
        };
    }
    (places, faces)
}

/// Two random parts, then a way out for each particle, and with `more` a second one after it.
fn outs(ls: &mut Ls, more: bool) -> (Eight, Eight) {
    let mut second = [[0; 4]; 8];
    let first = EIGHT.map(|i| {
        let d = next_random(ls);
        if more {
            second[i] = next_random(ls);
        }
        d
    });
    (first, second)
}

fn beam(ls: &mut Ls, f: Fpu, g: &Given, face: Face) -> Placed {
    let u = [0; 2].map(|_| next_unit(ls));
    let (d, any) = outs(ls, face == Face::Any);
    let (places, across) = run!(f, |o| beam_places(o, g, u, &d, face));
    let faces = match face {
        Face::Up => [g.rows[2]; 8],
        Face::In => d.map(|d| d.map(|x| x ^ SIGN)),
        Face::Any => any,
        Face::Across => across,
        _ => d,
    };
    (places, faces)
}

#[inline(always)]
fn beam_places<L: Lanes>(o: &mut L, g: &Given, u: [W; 2], d: &Eight, face: Face) -> Placed {
    let along = o.fs(L::v(g.to), L::v(g.from));
    let (mut places, mut faces) = ([[0; 4]; 8], [[0; 4]; 8]);
    for i in EIGHT {
        let v = L::v(d[i]);
        let on = o.fm(along, loose_nth::<L>(L::v(u[0]), L::v(u[1]), i));
        let far = loose_nth::<L>(L::v(g.sizes[0]), L::v(g.sizes[1]), i);
        places[i] = words::<L>(o.fma(v, far, on));
        if face == Face::Across {
            let a = cross(o, along, v);
            faces[i] = L::w(unit(o, a, v));
        }
    }
    (places, faces)
}

fn around(ls: &mut Ls, f: Fpu, g: &Given, shape: Shape, face: Face) -> Placed {
    let u = [0; 2].map(|_| next_unit(ls));
    let before = if face == Face::Across {
        next_random(ls)
    } else {
        [0; 4]
    };
    let (d, any) = outs(ls, face == Face::Any);
    let (places, across) = run!(f, |o| around_places(o, g, u, &d, before, shape, face));
    let faces = match face {
        Face::In => d.map(|d| d.map(|x| x ^ SIGN)),
        Face::Any => any,
        Face::Across => across,
        _ => d,
    };
    (places, faces)
}

#[inline(always)]
fn around_places<L: Lanes>(
    o: &mut L,
    g: &Given,
    u: [W; 2],
    d: &Eight,
    before: W,
    shape: Shape,
    face: Face,
) -> Placed {
    let along = o.fs(L::v(g.to), L::v(g.from));
    let half = o.fm(along, L::dup(HALF));
    let reach = if shape == Shape::Reach { along } else { half };
    let square = o.fm(reach, reach);
    let square = sum(o, square);
    let near = inverse_length(o, square);
    let long = o.fm(near, square);
    let long = L::sel(L::gt_spu(square, L::dup(0)), long, L::dup(0));
    let long = L::dup(L::w(long)[0]);
    let sizes = g.sizes.map(|s| {
        let s = L::v(s);
        L::sel(L::gt_spu(s, long), long, s)
    });
    let (mut places, mut faces) = ([[0; 4]; 8], [[0; 4]; 8]);
    let mut last = L::v(before);
    for i in EIGHT {
        let v = L::v(d[i]);
        let u = loose_nth::<L>(L::v(u[0]), L::v(u[1]), i);
        let far = o.fnms(u, loose_nth::<L>(sizes[0], sizes[1], i), long);
        places[i] = words::<L>(if shape == Shape::Reach {
            o.fm(v, far)
        } else {
            o.fma(v, far, half)
        });
        if face == Face::Across {
            faces[i] = words::<L>(cross(o, v, last));
            last = v;
        }
    }
    (places, faces)
}
