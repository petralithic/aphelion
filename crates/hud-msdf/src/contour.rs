//! The edge the game shows, traced exactly: the half-alpha contour of the source's alpha as
//! the GPU's bilinear filter interpolates it (marching squares between texel centres, the
//! crossing on each cell edge placed by linear interpolation), then simplified with
//! Douglas-Peucker to straight segments within [`TOLERANCE`] texels.
//!
//! This replaced visioncortex's spline trace of the alpha thresholded on a 2x grid. That grid
//! turned an anti-aliased diagonal into half-texel steps the spline fit followed, so the
//! diagonals of N, A, M, V and W came out with jogs and the inner corners where a diagonal
//! meets a stem were misshapen (visible on the main menu's NEW GAME). The exact
//! contour of an anti-aliased straight edge is straight to within a small ripple, which the
//! simplification removes, and the corners stay where the source puts them.

use std::collections::HashMap;

use fdsm::bezier::{Point, Segment};
use fdsm::shape::{Contour, Shape};

use crate::{Image, Traced};

/// The largest distance, in source texels, the simplified outline may stray from the
/// contour: below a tenth of a texel the ripple along a diagonal survives, above a fifth
/// round shapes turn visibly polygonal at 4x.
const TOLERANCE: f64 = 0.15;
/// Loops enclosing less than this (square texels) are specks.
const SPECK: f64 = 0.75;

/// Cell edges: horizontal `(i, j)` joins texel centres `(i, j)` and `(i + 1, j)`, vertical
/// joins `(i, j)` and `(i, j + 1)`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Edge {
    H(i64, i64),
    V(i64, i64),
}

pub fn trace(src: &Image) -> Vec<Traced> {
    trace_within(src, TOLERANCE)
}

/// [`trace`] simplified to `tol` texels: a hard-edged (one-bit) source wants about half a
/// texel, so the outline runs through its stair steps instead of along them.
pub fn trace_within(src: &Image, tol: f64) -> Vec<Traced> {
    let (w, h) = (i64::from(src.w), i64::from(src.h));
    let a = |x: i64, y: i64| -> f64 {
        if x < 0 || y < 0 || x >= w || y >= h {
            0.0
        } else {
            f64::from(src.rgba[((y * w + x) * 4 + 3) as usize]) / 255.0
        }
    };
    let th = 0.5;
    let inside = |x: i64, y: i64| a(x, y) >= th;
    // Where the contour crosses an edge, in texel units with texel i's centre at i + 0.5.
    let cross = |e: Edge| -> Point {
        let (x0, y0, x1, y1) = match e {
            Edge::H(i, j) => (i, j, i + 1, j),
            Edge::V(i, j) => (i, j, i, j + 1),
        };
        let (v0, v1) = (a(x0, y0), a(x1, y1));
        let t = if (v1 - v0).abs() > 1e-9 {
            ((th - v0) / (v1 - v0)).clamp(0.0, 1.0)
        } else {
            0.5
        };
        Point::new(
            x0 as f64 + 0.5 + (x1 - x0) as f64 * t,
            y0 as f64 + 0.5 + (y1 - y0) as f64 * t,
        )
    };
    // Each crossed edge joins two others through the two cells beside it.
    let mut links: HashMap<Edge, Vec<Edge>> = HashMap::new();
    let mut link = |p: Edge, q: Edge| {
        links.entry(p).or_default().push(q);
        links.entry(q).or_default().push(p);
    };
    for j in -1..h {
        for i in -1..w {
            let (tl, tr, br, bl) = (
                inside(i, j),
                inside(i + 1, j),
                inside(i + 1, j + 1),
                inside(i, j + 1),
            );
            let (t, r, b, l) = (
                Edge::H(i, j),
                Edge::V(i + 1, j),
                Edge::H(i, j + 1),
                Edge::V(i, j),
            );
            let mut crossed = Vec::with_capacity(4);
            if tl != tr {
                crossed.push(t);
            }
            if tr != br {
                crossed.push(r);
            }
            if bl != br {
                crossed.push(b);
            }
            if tl != bl {
                crossed.push(l);
            }
            match crossed.len() {
                2 => link(crossed[0], crossed[1]),
                4 => {
                    // A saddle: the bilinear centre decides which corners join.
                    let centre =
                        (a(i, j) + a(i + 1, j) + a(i + 1, j + 1) + a(i, j + 1)) / 4.0 >= th;
                    if centre == tl {
                        // The inside corners join across the centre: cut off the outside ones.
                        if tl {
                            link(t, r);
                            link(l, b);
                        } else {
                            link(t, l);
                            link(r, b);
                        }
                    } else if tl {
                        link(t, l);
                        link(r, b);
                    } else {
                        link(t, r);
                        link(l, b);
                    }
                }
                _ => {}
            }
        }
    }
    // Walk the loops.
    let mut loops: Vec<Vec<Point>> = Vec::new();
    let mut seen: std::collections::HashSet<Edge> = std::collections::HashSet::new();
    let mut starts: Vec<Edge> = links.keys().copied().collect();
    starts.sort_by_key(|e| match *e {
        Edge::H(i, j) => (0, j, i),
        Edge::V(i, j) => (1, j, i),
    });
    for s in starts {
        if seen.contains(&s) {
            continue;
        }
        let mut pts = Vec::new();
        let (mut prev, mut cur) = (s, s);
        loop {
            seen.insert(cur);
            pts.push(cross(cur));
            let next = links[&cur]
                .iter()
                .copied()
                .find(|n| *n != prev && !seen.contains(n));
            let Some(n) = next else { break };
            prev = cur;
            cur = n;
        }
        if pts.len() >= 3 && signed_area(&pts).abs() >= SPECK {
            loops.push(simplify(&pts, tol));
        }
    }
    group(loops)
}

/// Twice the signed area (positive clockwise on a y-down image, as `crate::area`).
fn signed_area(p: &[Point]) -> f64 {
    p.iter()
        .zip(p.iter().cycle().skip(1))
        .map(|(a, b)| a.x * b.y - b.x * a.y)
        .sum()
}

fn seg_dist(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.x - a.x - t * dx).hypot(p.y - a.y - t * dy)
}

fn dp(p: &[Point], tol: f64, out: &mut Vec<Point>) {
    let (a, b) = (p[0], p[p.len() - 1]);
    let (mut far, mut at) = (0.0, 0);
    for (i, q) in p.iter().enumerate().take(p.len() - 1).skip(1) {
        let d = seg_dist(*q, a, b);
        if d > far {
            far = d;
            at = i;
        }
    }
    if far > tol {
        dp(&p[..=at], tol, out);
        dp(&p[at..], tol, out);
    } else {
        out.push(a);
    }
}

/// A closed loop simplified, split at its first point and the point farthest from it.
fn simplify(p: &[Point], tol: f64) -> Vec<Point> {
    let far = (1..p.len())
        .max_by(|&i, &j| {
            let d = |k: usize| (p[k].x - p[0].x).powi(2) + (p[k].y - p[0].y).powi(2);
            d(i).total_cmp(&d(j))
        })
        .unwrap_or(1);
    let first: Vec<Point> = p[..=far].to_vec();
    let mut second: Vec<Point> = p[far..].to_vec();
    second.push(p[0]);
    let mut out = Vec::new();
    dp(&first, tol, &mut out);
    dp(&second, tol, &mut out);
    out
}

fn contains(poly: &[Point], q: Point) -> bool {
    let mut c = false;
    for (a, b) in poly.iter().zip(poly.iter().cycle().skip(1)) {
        if (a.y > q.y) != (b.y > q.y) && q.x < (b.x - a.x) * (q.y - a.y) / (b.y - a.y) + a.x {
            c = !c;
        }
    }
    c
}

/// Outlines with their holes, each wound for its role (outlines one way, holes the other).
fn group(mut loops: Vec<Vec<Point>>) -> Vec<Traced> {
    let n = loops.len();
    let depth: Vec<usize> = (0..n)
        .map(|i| {
            (0..n)
                .filter(|&j| j != i && contains(&loops[j], loops[i][0]))
                .count()
        })
        .collect();
    for (i, l) in loops.iter_mut().enumerate() {
        let outer = depth[i].is_multiple_of(2);
        if (signed_area(l) > 0.0) != outer {
            l.reverse();
        }
    }
    let mut out: Vec<(Vec<usize>, usize)> = Vec::new();
    let mut slot = vec![usize::MAX; n];
    for i in (0..n).filter(|&i| depth[i].is_multiple_of(2)) {
        slot[i] = out.len();
        out.push((vec![i], i));
    }
    for i in (0..n).filter(|&i| depth[i] % 2 == 1) {
        // The parent: the outline one level up that holds it, the smallest such.
        let parent = (0..n)
            .filter(|&j| depth[j] + 1 == depth[i] && contains(&loops[j], loops[i][0]))
            .min_by(|&x, &y| {
                signed_area(&loops[x])
                    .abs()
                    .total_cmp(&signed_area(&loops[y]).abs())
            });
        if let Some(p) = parent {
            out[slot[p]].0.push(i);
        }
    }
    out.into_iter()
        .map(|(ids, _)| {
            let mut shape = Shape::default();
            let (mut min, mut max) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
            for id in ids {
                let p = &loops[id];
                for q in p {
                    min = (min.0.min(q.x), min.1.min(q.y));
                    max = (max.0.max(q.x), max.1.max(q.y));
                }
                let segments = p
                    .iter()
                    .zip(p.iter().cycle().skip(1))
                    .map(|(a, b)| Segment::line(*a, *b))
                    .collect();
                shape.contours.push(Contour { segments });
            }
            Traced { shape, min, max }
        })
        .collect()
}
