//! Hard-surface remodelling of a game mesh, from the mesh itself.
//!
//! Subdividing triangles keeps their diagonals, so a coarse cylinder or knob comes back rippled.
//! This rebuilds the surface instead:
//!
//! 1. Triangles that make one four-sided panel are put back together, so a tube is panels around
//!    an axis again and its triangulation no longer shows.
//! 2. Every edge becomes a curve. Along a hard edge (a rim, the outline of a cap) it is the arc
//!    through the neighbouring points; across a smooth surface it leaves each end in the
//!    surface's own tangent plane. The original points stay on it, so the outline keeps its size
//!    and gains only what the straight chords cut off.
//! 3. Each panel is filled between its four curves, a triangle as a curved (PN) triangle, as
//!    finely as the bend needs. Flat stays flat.
//! 4. Hard edges get a rounded bevel, with rows of points that hold its width.
//!
//! Shape comes from positions and the reference layout's hard edges alone, so every layout of
//! a surface (depth, shadow, material) gets the same points.

use std::collections::{BTreeMap, HashMap};

use aphelion_engine::mesh_regs::regs;
use perihelion_mesh::Mesh;

use crate::relief;

type V = [f64; 3];
fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn mul(a: V, k: f64) -> V {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn len(a: V) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: V) -> V {
    let l = len(a);
    if l > 1e-12 { mul(a, 1.0 / l) } else { [0.0; 3] }
}
fn off(a: V, n: V) -> V {
    sub(a, mul(n, dot(a, n)))
}

#[derive(Clone, Copy, Debug)]
pub struct Opts {
    /// The largest turn one segment of a curve makes, degrees.
    pub step: f64,
    /// Bevel width, as a share of the mesh's diagonal.
    pub bevel: f64,
    /// Rows a bevel has on each side of its edge.
    pub rows: usize,
    /// Relief, in texels of height for one texel of slope.
    pub relief: f64,
    /// The most points refined for relief.
    pub max_points: usize,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            step: 7.0,
            bevel: 0.01,
            rows: 2,
            relief: 1.0,
            max_points: 40_000,
        }
    }
}

struct Edge {
    a: usize,
    b: usize,
    /// (polygon, side of it)
    polys: Vec<(usize, usize)>,
    hard: bool,
    c: [V; 4],
    /// Parameters of its points, 0 and 1 included.
    ts: Vec<f64>,
    /// For a hard edge between two faces: bevel width (0: none) .
    w: f64,
}

struct Poly {
    /// Welded points, 3 or 4 of them.
    p: Vec<usize>,
    /// The mesh vertex of each corner, as (triangle, corner) of the reference.
    c: Vec<(usize, usize)>,
    n: V,
    area: f64,
    e: Vec<usize>,
    sector: Vec<usize>,
}

fn bez(c: &[V; 4], t: f64) -> V {
    let s = 1.0 - t;
    let k = [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t];
    (0..4).fold([0.0; 3], |a, i| add(a, mul(c[i], k[i])))
}
fn dbez(c: &[V; 4], t: f64) -> V {
    let s = 1.0 - t;
    let k = [s * s, 2.0 * s * t, t * t];
    (0..3).fold([0.0; 3], |a, i| add(a, mul(sub(c[i + 1], c[i]), k[i])))
}
/// The handle of a cubic whose tangent leaves the chord at `phi`: exact for an arc.
fn handle(chord: f64, phi: f64) -> f64 {
    let phi = phi.min(1.2);
    if phi < 1e-3 {
        chord / 3.0
    } else {
        chord * 2.0 / 3.0 * (phi / 2.0).tan() / phi.sin()
    }
}
fn angle(a: V, b: V) -> f64 {
    dot(unit(a), unit(b)).clamp(-1.0, 1.0).acos()
}

fn find(p: &mut [usize], mut i: usize) -> usize {
    while p[i] != i {
        p[i] = p[p[i]];
        i = p[i];
    }
    i
}

/// Bones and weights blended over a face's corners, when no more than `most` bones meet there.
fn skin(
    m: &Mesh,
    b: usize,
    w: usize,
    vs: &[usize],
    k: &[f64],
    most: usize,
) -> Option<([f32; 4], [f32; 4])> {
    let mut all: Vec<(u32, f64)> = Vec::new();
    for (&v, &k) in vs.iter().zip(k) {
        for (i, x) in m.get(v, b).iter().zip(m.get(v, w)) {
            if x > 0.0 && k > 1e-9 {
                match all.iter_mut().find(|e| e.0 == i.to_bits()) {
                    Some(e) => e.1 += f64::from(x) * k,
                    None => all.push((i.to_bits(), f64::from(x) * k)),
                }
            }
        }
    }
    if all.is_empty() || all.len() > most.min(4) {
        return None;
    }
    all.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let (mut i, mut o) = ([0.0; 4], [0.0; 4]);
    for (j, e) in all.iter().enumerate() {
        i[j] = f32::from_bits(e.0);
        o[j] = e.1 as f32;
    }
    Some((i, o))
}

/// One attribute's blend over a face's corners.
fn blend(m: &Mesh, slot: usize, vs: &[usize], w: &[f64]) -> [f32; 4] {
    let mut o = [0.0f64; 4];
    for (&v, &k) in vs.iter().zip(w) {
        for (o, x) in o.iter_mut().zip(m.get(v, slot)) {
            *o += f64::from(x) * k;
        }
    }
    o.map(|x| x as f32)
}

/// Every layout of one surface remodelled alike.
pub fn remodel(ms: &[Mesh], map: Option<&relief::Map>, o: &Opts) -> Vec<Mesh> {
    let r = (0..ms.len())
        .filter(|&i| regs(&ms[i]).normal.is_some())
        .max_by_key(|&i| (ms[i].attrs.len(), std::cmp::Reverse(i)))
        .unwrap_or(0);
    let m = &ms[r];
    let sem = regs(m);
    // Weld.
    let mut ids: HashMap<[u32; 3], usize> = HashMap::new();
    let mut pos: Vec<V> = Vec::new();
    let nt = m.triangle_count();
    let vert = |t: usize, c: usize| m.indices[3 * t + c] as usize;
    let mut tp = vec![[0usize; 3]; nt];
    for (t, tri) in tp.iter_mut().enumerate() {
        for (c, id) in tri.iter_mut().enumerate() {
            let q = m.get(vert(t, c), sem.position);
            let k = [q[0], q[1], q[2]].map(|x| (x + 0.0).to_bits());
            *id = *ids.entry(k).or_insert_with(|| {
                pos.push([f64::from(q[0]), f64::from(q[1]), f64::from(q[2])]);
                pos.len() - 1
            });
        }
    }
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for p in &pos {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let diag = len(sub(hi, lo));
    let nrm = |t: usize, c: usize| {
        sem.normal.map(|s| {
            let n = m.get(vert(t, c), s);
            unit([f64::from(n[0]), f64::from(n[1]), f64::from(n[2])])
        })
    };
    let uv = |t: usize, c: usize| {
        sem.texcoord.map_or([0.0; 2], |s| {
            let n = m.get(vert(t, c), s);
            [f64::from(n[0]), f64::from(n[1])]
        })
    };
    let live: Vec<usize> = (0..nt)
        .filter(|&t| {
            let [a, b, c] = tp[t];
            a != b
                && b != c
                && a != c
                && len(cross(sub(pos[b], pos[a]), sub(pos[c], pos[a]))) > diag * diag * 1e-10
        })
        .collect();
    let fnorm: Vec<V> = (0..nt)
        .map(|t| {
            let [a, b, c] = tp[t].map(|p| pos[p]);
            unit(cross(sub(b, a), sub(c, a)))
        })
        .collect();
    // Which way the winding faces against the game's normals.
    let facing: f64 = live
        .iter()
        .map(|&t| {
            (0..3)
                .map(|c| nrm(t, c).map_or(0.0, |n| dot(n, fnorm[t]).signum()))
                .sum::<f64>()
        })
        .sum();
    let flip = if facing < 0.0 { -1.0 } else { 1.0 };
    // Triangle edges.
    let mut te: BTreeMap<(usize, usize), Vec<(usize, usize)>> = BTreeMap::new();
    for &t in &live {
        for s in 0..3 {
            let (a, b) = (tp[t][s], tp[t][(s + 1) % 3]);
            te.entry((a.min(b), a.max(b))).or_default().push((t, s));
        }
    }
    let corner = |t: usize, p: usize| (0..3).find(|&c| tp[t][c] == p).unwrap_or(0);
    // Hard: open or shared by more than two faces, folded back, or the game's normals split.
    let hard = |k: &(usize, usize), v: &[(usize, usize)]| -> bool {
        let [(t, _), (u, _)] = v else { return true };
        let d = dot(fnorm[*t], fnorm[*u]);
        if d < 0.2 {
            return true;
        }
        if sem.normal.is_none() {
            return d < 0.7;
        }
        [k.0, k.1].iter().any(|&p| {
            let (x, y) = (nrm(*t, corner(*t, p)), nrm(*u, corner(*u, p)));
            x.zip(y).is_some_and(|(x, y)| dot(x, y) < 0.97)
        })
    };
    let hards: BTreeMap<(usize, usize), bool> = te.iter().map(|(k, v)| (*k, hard(k, v))).collect();
    // Panels: pairs of triangles across a smooth edge that make a good four-sided one.
    let mut cand: Vec<(f64, usize, usize, usize, usize)> = Vec::new();
    for (k, v) in &te {
        if hards[k] || v.len() != 2 {
            continue;
        }
        let ((t, s), (u, s2)) = (v[0], v[1]);
        let seam = [k.0, k.1].iter().any(|&p| {
            let (x, y) = (uv(t, corner(t, p)), uv(u, corner(u, p)));
            (x[0] - y[0]).abs() + (x[1] - y[1]).abs() > 1e-4
        });
        let d = dot(fnorm[t], fnorm[u]);
        if seam || d < 0.975 {
            continue;
        }
        let q = [
            tp[t][(s + 2) % 3],
            tp[t][s],
            tp[u][(s2 + 2) % 3],
            tp[t][(s + 1) % 3],
        ];
        if q[0] == q[2] {
            continue;
        }
        let mut worst: f64 = 0.0;
        let mut convex = true;
        let n = unit(add(fnorm[t], fnorm[u]));
        for i in 0..4 {
            let (a, b, c) = (pos[q[(i + 3) % 4]], pos[q[i]], pos[q[(i + 1) % 4]]);
            worst = worst.max((angle(sub(a, b), sub(c, b)) - std::f64::consts::FRAC_PI_2).abs());
            convex &= dot(cross(sub(b, a), sub(c, b)), n) > 0.0;
        }
        if !convex || worst > 1.05 {
            continue;
        }
        cand.push((worst + (1.0 - d) * 3.0, t, u, s, s2));
    }
    cand.sort_by(|a, b| a.0.total_cmp(&b.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    let mut used = vec![false; nt];
    let mut polys: Vec<Poly> = Vec::new();
    let mk = |c: Vec<(usize, usize)>, n: V, area: f64| Poly {
        p: c.iter().map(|&(t, k)| tp[t][k]).collect(),
        c,
        n,
        area,
        e: vec![],
        sector: vec![],
    };
    let area = |t: usize| {
        let [a, b, c] = tp[t].map(|p| pos[p]);
        len(cross(sub(b, a), sub(c, a))) / 2.0
    };
    for (_, t, u, s, s2) in cand {
        if used[t] || used[u] {
            continue;
        }
        used[t] = true;
        used[u] = true;
        let n = unit(add(mul(fnorm[t], area(t)), mul(fnorm[u], area(u))));
        polys.push(mk(
            vec![
                (t, (s + 2) % 3),
                (t, s),
                (u, (s2 + 2) % 3),
                (t, (s + 1) % 3),
            ],
            n,
            area(t) + area(u),
        ));
    }
    for &t in &live {
        if !used[t] {
            polys.push(mk(vec![(t, 0), (t, 1), (t, 2)], fnorm[t], area(t)));
        }
    }
    // Edges of the panels.
    let mut em: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut edges: Vec<Edge> = Vec::new();
    for (i, p) in polys.iter_mut().enumerate() {
        for s in 0..p.p.len() {
            let (a, b) = (p.p[s], p.p[(s + 1) % p.p.len()]);
            let k = (a.min(b), a.max(b));
            let e = *em.entry(k).or_insert_with(|| {
                edges.push(Edge {
                    a: k.0,
                    b: k.1,
                    polys: vec![],
                    hard: hards[&k],
                    c: [[0.0; 3]; 4],
                    ts: vec![],
                    w: 0.0,
                });
                edges.len() - 1
            });
            edges[e].polys.push((i, s));
            p.e.push(e);
        }
    }
    // Sectors: the faces round a point between its hard edges. One id a (panel, corner).
    let mut base = Vec::with_capacity(polys.len());
    let mut total = 0;
    for p in &polys {
        base.push(total);
        total += p.p.len();
    }
    let mut uf: Vec<usize> = (0..total).collect();
    for e in &edges {
        if e.hard {
            continue;
        }
        let [(i, _), (j, _)] = e.polys[..] else {
            continue;
        };
        for q in [e.a, e.b] {
            let ci = base[i] + polys[i].p.iter().position(|&x| x == q).unwrap_or(0);
            let cj = base[j] + polys[j].p.iter().position(|&x| x == q).unwrap_or(0);
            let (x, y) = (find(&mut uf, ci), find(&mut uf, cj));
            uf[x.max(y)] = x.min(y);
        }
    }
    let mut sn = vec![[0.0; 3]; total];
    for (i, p) in polys.iter_mut().enumerate() {
        let k = p.p.len();
        for c in 0..k {
            let s = find(&mut uf, base[i] + c);
            p.sector.push(s);
            let ang = angle(
                sub(pos[p.p[(c + 1) % k]], pos[p.p[c]]),
                sub(pos[p.p[(c + k - 1) % k]], pos[p.p[c]]),
            );
            sn[s] = add(sn[s], mul(p.n, p.area * ang));
        }
    }
    for n in &mut sn {
        *n = unit(*n);
    }
    // Curves.
    let mut star: Vec<Vec<usize>> = vec![vec![]; pos.len()];
    for (i, e) in edges.iter().enumerate() {
        if e.hard {
            star[e.a].push(i);
            star[e.b].push(i);
        }
    }
    let mut all: Vec<Vec<usize>> = vec![vec![]; pos.len()];
    for (i, e) in edges.iter().enumerate() {
        all[e.a].push(i);
        all[e.b].push(i);
    }
    let far = |i: usize, p: usize| {
        if edges[i].a == p {
            edges[i].b
        } else {
            edges[i].a
        }
    };
    // The edge that carries `i` on past `p`: the other hard edge of a hard line, or the straightest
    // smooth one on the far side of the faces round `p`.
    let best = |i: usize, p: usize| -> Option<usize> {
        if edges[i].hard {
            let [x, y] = star[p][..] else { return None };
            return Some(if x == i { y } else { x });
        }
        let out = sub(pos[p], pos[far(i, p)]);
        all[p]
            .iter()
            .copied()
            .filter(|&j| {
                j != i
                    && !edges[j]
                        .polys
                        .iter()
                        .any(|x| edges[i].polys.iter().any(|y| x.0 == y.0))
            })
            .map(|j| (angle(out, sub(pos[far(j, p)], pos[p])), j))
            .filter(|x| x.0 < 1.12)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|x| x.1)
    };
    let next = |i: usize, p: usize| {
        best(i, p).filter(|&j| edges[j].hard != edges[i].hard || best(j, p) == Some(i))
    };
    // The bend of three points in a row: how much it turns, about which axis, on what radius.
    let bend = |a: usize, b: usize, c: usize| -> (f64, V, f64) {
        let (x, y) = (sub(pos[b], pos[a]), sub(pos[c], pos[b]));
        let t = angle(x, y);
        (
            t,
            unit(cross(x, y)),
            len(add(x, y)) / (2.0 * t.sin()).max(1e-9),
        )
    };
    let alike = |x: &(f64, V, f64), y: &(f64, V, f64)| {
        (x.0 < 0.03 && y.0 < 0.03)
            || (dot(x.1, y.1) > 0.7 && (x.2 / y.2).ln().abs() < 0.45 && (x.0 - y.0).abs() < 0.4)
    };
    // Rings: closed lines that turn one way by steps of up to 62 degrees, with no side much longer
    // than another. A stretched octagon is a coarse oval, whatever its radii say.
    let mut ring = vec![false; edges.len()];
    for i in 0..edges.len() {
        let (mut e, mut p) = (i, edges[i].b);
        let mut seen = vec![i];
        let mut axis: Option<V> = None;
        while let Some(j) = next(e, p) {
            let b = bend(far(e, p), p, far(j, p));
            if !(0.15..1.09).contains(&b.0)
                || axis.is_some_and(|a| dot(a, b.1) < 0.8)
                || seen.len() > 40
            {
                break;
            }
            axis = axis.or(Some(b.1));
            if j == i {
                let l: Vec<f64> = seen
                    .iter()
                    .map(|&k| len(sub(pos[edges[k].a], pos[edges[k].b])))
                    .collect();
                if seen.len() >= 6
                    && l.iter().copied().fold(0.0, f64::max)
                        < 2.6 * l.iter().copied().fold(f64::MAX, f64::min)
                {
                    for k in seen {
                        ring[k] = true;
                    }
                }
                break;
            }
            seen.push(j);
            p = far(j, p);
            e = j;
        }
    }
    // The tangent at `p` of the line through edge `i`, pointing out along it. A line is taken for
    // round where its bend goes on alike past one of its neighbours (a rim, a tube) or is slight;
    // a lone turn, such as a chamfered corner, stays the corner it is.
    let tangent = |i: usize, p: usize| -> Option<(V, bool)> {
        let j = next(i, p)?;
        let (q, h) = (far(i, p), far(j, p));
        let here = bend(h, p, q);
        let (out, inn) = (sub(pos[q], pos[p]), sub(pos[p], pos[h]));
        let (lo, li) = (len(out), len(inn));
        if here.0 < 0.02 {
            return Some((unit(add(mul(unit(inn), lo), mul(unit(out), li))), false));
        }
        if ring[i] && ring[j] {
            return Some((unit(add(mul(unit(inn), lo), mul(unit(out), li))), true));
        }
        if here.0 > 1.12 {
            return None;
        }
        let on = next(i, q).map(|k| bend(p, q, far(k, q)));
        let back = next(j, h).map(|k| bend(far(k, h), h, p));
        let ratio = (lo / li).max(li / lo);
        let regular =
            on.is_some_and(|b| alike(&here, &b)) || back.is_some_and(|b| alike(&here, &b));
        if (regular && ratio < 2.2) || (here.0 < 0.3 && ratio < 1.8) {
            return Some((
                unit(add(mul(unit(inn), lo), mul(unit(out), li))),
                regular && ratio < 2.2,
            ));
        }
        // A straight run into a rounded corner of several short turns leaves it straight.
        let short = if lo < li { &on } else { &back };
        if ratio >= 1.8
            && here.0 < 0.8
            && short
                .as_ref()
                .is_some_and(|b| b.0 > 0.15 && b.0 < 0.8 && dot(b.1, here.1) > 0.7)
        {
            return Some((unit(if lo > li { out } else { inn }), true));
        }
        None
    };
    let mut corner_at = vec![false; pos.len()];
    let mut curves = Vec::with_capacity(edges.len());
    for (i, e) in edges.iter().enumerate() {
        let (a, b) = (pos[e.a], pos[e.b]);
        let ch = sub(b, a);
        let l = len(ch);
        let side = |p: usize, d: V| -> Option<(V, bool)> {
            tangent(i, p).filter(|&(t, _)| dot(t, d) > 0.35 * l)
        };
        let u = unit(ch);
        let (ta, tb) = (side(e.a, ch), side(e.b, mul(ch, -1.0)));
        for (t, p) in [(&ta, e.a), (&tb, e.b)] {
            if t.is_none() && next(i, p).is_some_and(|j| bend(far(j, p), p, far(i, p)).0 > 0.2) {
                corner_at[p] = true;
            }
        }
        // A tangent known at one end only makes the arc that leaves the other end alike.
        let mirror = |t: V| -> V { add(mul(u, -dot(t, u)), off(t, u)) };
        // Bends the two ways at its ends, and round at neither: it isn't a curve.
        let (ta, tb) = match (ta, tb) {
            (Some((x, sx)), Some((y, sy))) if !(sx && sy) && dot(off(x, u), off(y, u)) < 0.0 => {
                (Some((x, sx)).filter(|t| t.1), Some((y, sy)).filter(|t| t.1))
            }
            t => t,
        };
        let (ta, tb) = match (ta, tb) {
            (Some((x, _)), Some((y, _))) => (x, y),
            // Only a line that is surely round carries its bend on to a corner.
            (Some((x, true)), None) => (x, mirror(x)),
            (None, Some((y, true))) => (mirror(y), y),
            _ => (u, mul(u, -1.0)),
        };
        let (pa, pb) = (angle(ta, u), angle(tb, mul(u, -1.0)));
        let c = [
            a,
            add(a, mul(ta, handle(l, pa))),
            add(b, mul(tb, handle(l, pb))),
            b,
        ];
        let turn = (pa + pb).to_degrees();
        // As many pieces as keep every turn small, wherever along the curve it is.
        let mut n = ((turn / o.step).ceil() as usize).clamp(1, 16);
        while turn > 1.0
            && n < 16
            && (0..=n)
                .map(|k| {
                    angle(
                        sub(
                            bez(&c, k as f64 / n as f64),
                            if k == 0 {
                                sub(a, dbez(&c, 0.0))
                            } else {
                                bez(&c, (k as f64 - 1.0) / n as f64)
                            },
                        ),
                        if k == n {
                            dbez(&c, 1.0)
                        } else {
                            sub(
                                bez(&c, (k as f64 + 1.0) / n as f64),
                                bez(&c, k as f64 / n as f64),
                            )
                        },
                    )
                })
                .fold(0.0, f64::max)
                > (o.step * 1.3).to_radians()
        {
            n += 1;
        }
        curves.push((c, n));
    }
    for (e, (c, n)) in edges.iter_mut().zip(curves) {
        e.c = c;
        e.ts = (0..=n).map(|k| k as f64 / n as f64).collect();
    }
    // Bevel widths: no wider than a third of what's beside the edge.
    let elen: Vec<f64> = edges.iter().map(|e| len(sub(pos[e.b], pos[e.a]))).collect();
    let mut pw = vec![f64::MAX; pos.len()];
    for e in &mut edges {
        if !e.hard {
            continue;
        }
        let [(i, _), (j, _)] = e.polys[..] else {
            continue;
        };
        let d = dot(polys[i].n, polys[j].n);
        if d < -0.94 || d > 0.985 {
            continue;
        }
        let u = unit(sub(pos[e.b], pos[e.a]));
        let mut room = f64::MAX;
        for x in [i, j] {
            let h = polys[x]
                .p
                .iter()
                .map(|&p| len(off(sub(pos[p], pos[e.a]), u)))
                .fold(0.0, f64::max);
            room = room.min(h);
        }
        e.w = (o.bevel * diag).min(room * 0.33);
        for p in [e.a, e.b] {
            pw[p] = pw[p].min(e.w);
        }
    }
    // One width along a straight line of edges: the narrowest.
    for _ in 0..8 {
        for i in 0..edges.len() {
            for p in [edges[i].a, edges[i].b] {
                for &j in &all[p] {
                    if j == i || edges[i].w <= 0.0 || edges[j].w <= 0.0 || edges[j].w >= edges[i].w
                    {
                        continue;
                    }
                    let far = |k: usize| {
                        if edges[k].a == p {
                            edges[k].b
                        } else {
                            edges[k].a
                        }
                    };
                    if angle(sub(pos[p], pos[far(j)]), sub(pos[far(i)], pos[p])) < 0.35 {
                        edges[i].w = edges[j].w;
                    }
                }
            }
        }
    }
    pw.fill(f64::MAX);
    for e in &edges {
        if e.w > 0.0 {
            pw[e.a] = pw[e.a].min(e.w);
            pw[e.b] = pw[e.b].min(e.w);
        }
    }
    // A line of hard edges keeps one width at each point; the width runs linearly between.
    let width = |e: &Edge, t: f64| {
        if e.w > 0.0 {
            (1.0 - t) * pw[e.a].min(e.w) + t * pw[e.b].min(e.w)
        } else {
            0.0
        }
    };
    // Points that hold a bevel's width where an edge runs into one.
    let mut extra: Vec<Vec<f64>> = vec![vec![]; edges.len()];
    for p in &polys {
        let k = p.p.len();
        for s in 0..k {
            let e = &edges[p.e[s]];
            if e.w <= 0.0 {
                continue;
            }
            for (nb, at) in [((s + 1) % k, p.p[(s + 1) % k]), ((s + k - 1) % k, p.p[s])] {
                let f = &edges[p.e[nb]];
                let w = pw[at].min(e.w);
                let sin = angle(sub(pos[e.b], pos[e.a]), sub(pos[f.b], pos[f.a]))
                    .sin()
                    .max(0.25);
                for r in 0..o.rows {
                    let x = w / sin * (1.0 - r as f64 / o.rows as f64) / elen[p.e[nb]];
                    if x < 0.5 {
                        extra[p.e[nb]].push(if f.a == at { x } else { 1.0 - x });
                    }
                }
            }
        }
    }
    for ((e, mut x), l) in edges.iter_mut().zip(extra).zip(&elen) {
        // Uniform points too close to a holding point go.
        x.sort_by(f64::total_cmp);
        x.dedup_by(|a, b| (*a - *b).abs() * l < o.bevel * diag * 0.12);
        let gap = |t: f64, y: &f64| (t - y).abs();
        let min = (0.3 / e.ts.len() as f64).max(o.bevel * diag * 0.2 / l);
        e.ts.retain(|&t| t == 0.0 || t == 1.0 || x.iter().all(|y| gap(t, y) > min));
        x.retain(|&t| t * l > o.bevel * diag * 0.05 && (1.0 - t) * l > o.bevel * diag * 0.05);
        e.ts.extend(x);
        e.ts.sort_by(f64::total_cmp);
        e.ts.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    }
    // How much of a bevel's turn the normals show: all of it, but none where the game's map has
    // that bevel painted in already.
    let soft: Vec<f64> = edges
        .iter()
        .map(|e| {
            let Some(map) = map else { return 1.0 };
            let mut painted: f64 = 0.0;
            for &(i, s) in &e.polys {
                let p = &polys[i];
                let k = p.p.len();
                let q = [s, (s + 1) % k].map(|c| uv(p.c[c].0, p.c[c].1));
                let mid = (0..k).fold([0.0; 2], |a, c| {
                    let z = uv(p.c[c].0, p.c[c].1);
                    [a[0] + z[0] / k as f64, a[1] + z[1] / k as f64]
                });
                let (dx, dy) = (
                    (mid[0] - (q[0][0] + q[1][0]) / 2.0) * map.w as f64,
                    (mid[1] - (q[0][1] + q[1][1]) / 2.0) * map.h as f64,
                );
                let l = dx.hypot(dy).max(1e-6);
                let mut sum = 0.0;
                for a in 1..8 {
                    for d in [1.0, 2.5] {
                        let t = f64::from(a) / 8.0;
                        let x = (q[0][0] + (q[1][0] - q[0][0]) * t) * map.w as f64 + dx / l * d;
                        let y = (q[0][1] + (q[1][1] - q[0][1]) * t) * map.h as f64 + dy / l * d;
                        sum += map.slope(x, y);
                    }
                }
                painted = painted.max(sum / 14.0);
            }
            (1.0 - (painted - 0.12) / 0.2).clamp(0.0, 1.0)
        })
        .collect();
    // Bevelled edges near a face: its own and its corners'.
    struct Stop {
        x: V,
        w: f64,
        /// Each side's normal, and its way in from the edge.
        n: [V; 2],
        inn: [V; 2],
    }
    struct Line {
        pts: Vec<Stop>,
        sect: [Vec<usize>; 2],
        poly: [usize; 2],
    }
    let sector_of =
        |i: usize, p: usize| polys[i].sector[polys[i].p.iter().position(|&x| x == p).unwrap_or(0)];
    let lines: Vec<Option<Line>> = edges
        .iter()
        .map(|e| {
            if e.w <= 0.0 {
                return None;
            }
            let [(i, _), (j, _)] = e.polys[..] else {
                return None;
            };
            let mut pts = Vec::new();
            let steps = (e.ts.len() - 1).max(4) * 2;
            for k in 0..=steps {
                let t = k as f64 / steps as f64;
                let q = bez(&e.c, t);
                let tan = unit(dbez(&e.c, t));
                let mut ns = [[0.0; 3]; 2];
                let mut ins = [[0.0; 3]; 2];
                for (x, &f) in [i, j].iter().enumerate() {
                    let (na, nb) = (sn[sector_of(f, e.a)], sn[sector_of(f, e.b)]);
                    let n = unit(off(add(mul(na, 1.0 - t), mul(nb, t)), tan));
                    ns[x] = n;
                    let c = polys[f].p.iter().fold([0.0; 3], |a, &p| {
                        add(a, mul(pos[p], 1.0 / polys[f].p.len() as f64))
                    });
                    let d = cross(n, tan);
                    ins[x] = if dot(d, sub(c, q)) < 0.0 {
                        mul(d, -1.0)
                    } else {
                        d
                    };
                }
                pts.push(Stop {
                    x: q,
                    w: width(e, t),
                    n: ns,
                    inn: ins,
                });
            }
            Some(Line {
                pts,
                sect: [
                    vec![sector_of(i, e.a), sector_of(i, e.b)],
                    vec![sector_of(j, e.a), sector_of(j, e.b)],
                ],
                poly: [i, j],
            })
        })
        .collect();
    let mut by_sector: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    for (i, l) in lines.iter().enumerate() {
        if let Some(l) = l {
            for (x, sect) in l.sect.iter().enumerate() {
                for &s in sect {
                    by_sector.entry(s).or_default().push((i, x));
                }
            }
        }
    }
    // Every panel's points. Shared ones (corners, edges) are found by id, so faces can't part.
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
    enum Id {
        P(usize),
        E(usize, usize),
        F(usize, usize),
        M(usize),
    }
    struct Pt {
        id: Id,
        x: V,
        n: V,
        w: Vec<f64>,
        /// The same for texture coordinates: on a flat face, where the point lies in the game's own
        /// triangle, so a flat panel's texture stays exactly as it was.
        t: Vec<f64>,
        dir: V,
        up: V,
        /// How far into a bevel it is: 0 outside, a half on the edge.
        edge: f64,
        /// What a bevel adds to the game's own normal.
        turn: V,
    }
    let mut faces: Vec<(Vec<Pt>, Vec<usize>)> = Vec::new();
    for (i, p) in polys.iter().enumerate() {
        let k = p.p.len();
        let ns: Vec<V> = p.sector.iter().map(|&s| sn[s]).collect();
        let mix = |w: &[f64]| unit((0..k).fold([0.0; 3], |a, c| add(a, mul(ns[c], w[c]))));
        // Side s's curve in the face's own direction.
        let cs: Vec<[V; 4]> = (0..k)
            .map(|s| {
                let e = &edges[p.e[s]];
                let mut c = e.c;
                if e.a != p.p[s] {
                    c.reverse();
                }
                c
            })
            .collect();
        let sts: Vec<Vec<(f64, usize)>> = (0..k)
            .map(|s| {
                let e = &edges[p.e[s]];
                let mut v: Vec<(f64, usize)> =
                    e.ts.iter()
                        .copied()
                        .enumerate()
                        .map(|(j, t)| (t, j))
                        .collect();
                if e.a != p.p[s] {
                    for x in &mut v {
                        x.0 = 1.0 - x.0;
                    }
                    v.reverse();
                }
                v
            })
            .collect();
        let mut pts: Vec<Pt> = Vec::new();
        // Points in the face's parameter plane.
        let mut plane: Vec<[f64; 2]> = Vec::new();
        let ls: Vec<f64> = (0..k).map(|s| elen[p.e[s]]).collect();
        let corner2: Vec<[f64; 2]> = if k == 4 {
            let (w, h) = ((ls[0] + ls[2]) / 2.0, (ls[1] + ls[3]) / 2.0);
            vec![[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]]
        } else {
            let (a, b, c) = (pos[p.p[0]], pos[p.p[1]], pos[p.p[2]]);
            let u = unit(sub(b, a));
            let ac = sub(c, a);
            vec![[0.0, 0.0], [ls[0], 0.0], [dot(ac, u), len(off(ac, u))]]
        };
        let weights = |a: f64, b: f64| -> Vec<f64> {
            if k == 4 {
                vec![(1.0 - a) * (1.0 - b), a * (1.0 - b), a * b, (1.0 - a) * b]
            } else {
                vec![1.0 - a - b, a, b]
            }
        };
        let ctr = if k == 3 {
            // The PN triangle's middle control point.
            let e = (0..3).fold([0.0; 3], |a, s| add(a, add(cs[s][1], cs[s][2])));
            let v =
                p.p.iter()
                    .fold([0.0; 3], |a, &q| add(a, mul(pos[q], 1.0 / 3.0)));
            let e = mul(e, 1.0 / 6.0);
            add(e, mul(sub(e, v), 0.5))
        } else {
            [0.0; 3]
        };
        let surf = |a: f64, b: f64| -> V {
            if k == 4 {
                let r0 = add(mul(bez(&cs[0], a), 1.0 - b), mul(bez(&cs[2], 1.0 - a), b));
                let r1 = add(mul(bez(&cs[3], 1.0 - b), 1.0 - a), mul(bez(&cs[1], b), a));
                let w = weights(a, b);
                let bl = (0..4).fold([0.0; 3], |x, c| add(x, mul(pos[p.p[c]], w[c])));
                sub(add(r0, r1), bl)
            } else {
                let (u, v, w) = (1.0 - a - b, a, b);
                let mut x = add(
                    add(mul(pos[p.p[0]], u * u * u), mul(pos[p.p[1]], v * v * v)),
                    mul(pos[p.p[2]], w * w * w),
                );
                for (s, (p0, p1)) in [(0, (u, v)), (1, (v, w)), (2, (w, u))] {
                    x = add(x, mul(cs[s][1], 3.0 * p0 * p0 * p1));
                    x = add(x, mul(cs[s][2], 3.0 * p0 * p1 * p1));
                }
                add(x, mul(ctr, 6.0 * u * v * w))
            }
        };
        let mut push = |id: Id, w: Vec<f64>, x: V| {
            let q = (0..k).fold([0.0; 2], |a, c| {
                [a[0] + corner2[c][0] * w[c], a[1] + corner2[c][1] * w[c]]
            });
            plane.push(q);
            let n = mix(&w);
            pts.push(Pt {
                id,
                x,
                n,
                t: w.clone(),
                w,
                dir: [0.0; 3],
                up: n,
                edge: 0.0,
                turn: [0.0; 3],
            });
        };
        for s in 0..k {
            for &(t, j) in &sts[s][..sts[s].len() - 1] {
                let mut w = vec![0.0; k];
                w[s] = 1.0 - t;
                w[(s + 1) % k] = t;
                let id = if t == 0.0 {
                    Id::P(p.p[s])
                } else {
                    Id::E(p.e[s], j)
                };
                push(id, w, bez(&cs[s], t));
            }
        }
        // Inside: where the rows from opposite sides cross.
        let mut inner = 0;
        if k == 4 {
            let axis = |x: usize, y: usize| -> Vec<f64> {
                let (p, q) = (&sts[x], &sts[y]);
                let (a, b): (Vec<f64>, Vec<f64>) = (
                    p.iter().map(|t| t.0).collect(),
                    q.iter().rev().map(|t| 1.0 - t.0).collect(),
                );
                let mut v = if a.len() == b.len() {
                    a.iter().zip(&b).map(|(x, y)| (x + y) / 2.0).collect()
                } else if a.len() > b.len() {
                    a
                } else {
                    b
                };
                v.retain(|&t| t > 1e-6 && t < 1.0 - 1e-6);
                v
            };
            let (us, vs) = (axis(0, 2), axis(1, 3));
            for &v in &vs {
                for &u in &us {
                    push(Id::F(i, inner), weights(u, v), surf(u, v));
                    inner += 1;
                }
            }
        } else {
            // Rows at a bevel's width inside each hard side, and a middle grid on a curved face.
            let h: Vec<f64> = (0..3).map(|s| 2.0 * p.area / ls[s]).collect();
            let mut cand: Vec<[f64; 3]> = Vec::new();
            for s in 0..3 {
                let e = &edges[p.e[s]];
                if e.w <= 0.0 {
                    continue;
                }
                for r in 0..o.rows {
                    let d = e.w * (1.0 - r as f64 / o.rows as f64) / h[s];
                    for &(t, _) in &sts[s] {
                        let mut w = [0.0; 3];
                        w[(s + 2) % 3] = d;
                        w[s] = (1.0 - t) * (1.0 - d);
                        w[(s + 1) % 3] = t * (1.0 - d);
                        cand.push(w);
                    }
                }
            }
            let n = sts.iter().map(Vec::len).max().unwrap_or(2) - 1;
            let bend = ns.iter().any(|a| dot(*a, p.n) < 0.9995);
            if bend && n > 1 {
                for a in 1..n {
                    for b in 1..n - a {
                        let (x, y) = (a as f64 / n as f64, b as f64 / n as f64);
                        cand.push([1.0 - x - y, x, y]);
                    }
                }
            }
            let mut kept: Vec<[f64; 2]> = Vec::new();
            for w in cand {
                // Not on or too near a side or another point.
                if (0..3).any(|s| w[(s + 2) % 3] * h[s] < o.bevel * diag * 0.08) {
                    continue;
                }
                let q = (0..3).fold([0.0; 2], |a, c| {
                    [a[0] + corner2[c][0] * w[c], a[1] + corner2[c][1] * w[c]]
                });
                if kept
                    .iter()
                    .any(|r| (r[0] - q[0]).hypot(r[1] - q[1]) < o.bevel * diag * 0.2)
                {
                    continue;
                }
                kept.push(q);
                push(Id::F(i, inner), w.to_vec(), surf(w[1], w[2]));
                inner += 1;
            }
        }
        // Bevels: every bevelled edge this face's corners meet, by distance.
        let mut near: Vec<(usize, usize)> = p
            .sector
            .iter()
            .flat_map(|s| by_sector.get(s).into_iter().flatten().copied())
            .collect();
        near.sort_unstable();
        near.dedup();
        for q in &mut pts {
            let (mut d, mut n) = ([0.0; 3], q.n);
            let mut best: Vec<(f64, V, V, V)> = Vec::new();
            for &(e, side) in &near {
                let Some(l) = &lines[e] else { continue };
                if l.sect[0].iter().any(|s| l.sect[1].contains(s))
                    && l.poly[0] != i
                    && l.poly[1] != i
                {
                    continue;
                }
                let side = if l.poly[0] == i {
                    0
                } else if l.poly[1] == i {
                    1
                } else {
                    side
                };
                // The nearest place on the line.
                let mut hit = (f64::MAX, 0usize, 0.0);
                for (j, s) in l.pts.windows(2).enumerate() {
                    let ab = sub(s[1].x, s[0].x);
                    let t = (dot(sub(q.x, s[0].x), ab) / dot(ab, ab).max(1e-20)).clamp(0.0, 1.0);
                    let dd = len(sub(q.x, add(s[0].x, mul(ab, t))));
                    if dd < hit.0 {
                        hit = (dd, j, t);
                    }
                }
                let (dd, j, t) = hit;
                let (a, b) = (&l.pts[j], &l.pts[j + 1]);
                let lerp = |x: V, y: V| unit(add(mul(x, 1.0 - t), mul(y, t)));
                let w = a.w * (1.0 - t) + b.w * t;
                if w <= 0.0 || dd >= w {
                    continue;
                }
                let (ia, ic) = (
                    lerp(a.inn[side], b.inn[side]),
                    lerp(a.inn[1 - side], b.inn[1 - side]),
                );
                let nc = lerp(a.n[1 - side], b.n[1 - side]);
                let na = lerp(a.n[side], b.n[side]);
                let h = (1.0 - dd / w) / 2.0;
                let mv = sub(
                    add(mul(ia, w * (1.0 - h) * (1.0 - h)), mul(ic, w * h * h)),
                    mul(ia, dd),
                );
                let turn = mul(sub(nc, na), h * soft[e]);
                // One smooth line in two pieces moves a point once.
                if let Some(x) = best.iter_mut().find(|x| angle(x.2, nc) < 0.5) {
                    if h > x.0 {
                        *x = (h, mv, nc, turn);
                    }
                } else {
                    best.push((h, mv, nc, turn));
                }
            }
            for (h, mv, nc, turn) in &best {
                d = add(d, *mv);
                q.turn = add(q.turn, *turn);
                n = add(n, mul(sub(*nc, q.n), *h));
            }
            q.dir = d;
            q.edge = best.iter().map(|x| x.0).fold(0.0, f64::max);
            q.n = unit(n);
        }
        // Triangles between the points.
        let tri = delaunator::triangulate(
            &plane
                .iter()
                .map(|q| delaunator::Point { x: q[0], y: q[1] })
                .collect::<Vec<_>>(),
        );
        let total2: f64 = (0..k)
            .map(|c| {
                let (a, b) = (corner2[c], corner2[(c + 1) % k]);
                a[0] * b[1] - b[0] * a[1]
            })
            .sum::<f64>()
            .abs()
            / 2.0;
        let mut ix = Vec::new();
        for t in tri.triangles.chunks(3) {
            let (a, b, c) = (plane[t[0]], plane[t[1]], plane[t[2]]);
            let ar = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if ar.abs() < total2 * 1e-7 {
                continue;
            }
            if ar > 0.0 {
                ix.extend([t[0], t[1], t[2]])
            } else {
                ix.extend([t[0], t[2], t[1]])
            }
        }
        let flat = k == 3 && p.sector.iter().all(|&s| dot(sn[s], p.n) > 0.999)
            || k == 4 && {
                let c = |i: usize| pos[p.p[i]];
                let f =
                    |a: usize, b: usize, d: usize| unit(cross(sub(c(b), c(a)), sub(c(d), c(a))));
                dot(f(0, 1, 3), f(1, 2, 3)) > 0.9998
            };
        if flat {
            let bary = |t: [usize; 3], x: V| -> [f64; 3] {
                let c = t.map(|i| pos[p.p[i]]);
                let n = cross(sub(c[1], c[0]), sub(c[2], c[0]));
                let d = dot(n, n).max(1e-20);
                [1, 2, 0].map(|j| dot(cross(sub(c[(j + 1) % 3], c[j]), sub(x, c[j])), n) / d)
            };
            for q in &mut pts {
                let (t, b) = if k == 3 {
                    ([0, 1, 2], bary([0, 1, 2], q.x))
                } else {
                    // The panel's two triangles meet from corner 1 to corner 3.
                    let (a, b) = (bary([0, 1, 3], q.x), bary([2, 3, 1], q.x));
                    if a[0] >= 0.0 {
                        ([0, 1, 3], a)
                    } else {
                        ([2, 3, 1], b)
                    }
                };
                q.t = vec![0.0; k];
                for (i, w) in t.iter().zip(b) {
                    q.t[*i] = w;
                }
            }
        }
        faces.push((pts, ix));
    }
    // Relief: finer triangles where the height map bends, then each point out or in along the
    // surface. An edge splits for both its faces or neither.
    if let Some(map) = map.filter(|_| o.relief != 0.0) {
        // What the new surface already does, as the map would say it: the turn from the game's
        // normal to the surface's own, in the texture's directions. Only the rest is relief.
        let (mw, mh) = (map.w as f64, map.h as f64);
        let mut base = vec![[0.0f64; 3]; map.w * map.h];
        let uv_of = |p: &Poly, w: &[f64]| {
            let mut q = [0.0; 2];
            for (&(t, c), k) in p.c.iter().zip(w) {
                let x = uv(t, c);
                q = [q[0] + x[0] * k, q[1] + x[1] * k];
            }
            q
        };
        for (p, (pts, ix)) in polys.iter().zip(&faces) {
            // Only flat panels take relief: on a tube or a knob the map mostly makes up for the coarse
            // facets, and what little detail it has can't be told from that.
            let flat = p
                .sector
                .iter()
                .map(|&s| 1.0 - ((angle(sn[s], p.n) - 0.1) / 0.15).clamp(0.0, 1.0))
                .fold(1.0, f64::min);
            let gn: Vec<V> = p.c.iter().map(|&(t, c)| nrm(t, c).unwrap_or(p.n)).collect();
            for t in ix.chunks(3) {
                let v = [0, 1, 2].map(|k| &pts[t[k]]);
                let q = v.map(|x| {
                    let q = uv_of(p, &x.t);
                    [q[0] * mw, q[1] * mh]
                });
                let (e1, e2) = (sub(v[1].x, v[0].x), sub(v[2].x, v[0].x));
                let (a, b, c, d) = (
                    q[1][0] - q[0][0],
                    q[1][1] - q[0][1],
                    q[2][0] - q[0][0],
                    q[2][1] - q[0][1],
                );
                let det = a * d - b * c;
                if det.abs() < 1e-9 {
                    continue;
                }
                let tu = mul(sub(mul(e1, d), mul(e2, b)), 1.0 / det);
                let tv = mul(sub(mul(e2, a), mul(e1, c)), 1.0 / det);
                let g = v.map(|x| {
                    let n = unit(
                        x.w.iter()
                            .zip(&gn)
                            .fold([0.0; 3], |a, (&k, &g)| add(a, mul(g, k))),
                    );
                    let (u, w) = (unit(off(tu, n)), unit(off(tv, n)));
                    let m = mul(x.n, flip);
                    let z = dot(m, n).max(0.4);
                    [-dot(m, u) / z, -dot(m, w) / z, (1.0 - x.edge * 2.0) * flat]
                });
                relief::fill(&q, map.w, map.h, |k, b| {
                    base[k] = [0, 1, 2].map(|c| g[0][c] * b[0] + g[1][c] * b[1] + g[2][c] * b[2]);
                });
            }
        }
        // Texels by an edge the model keeps, or by a texture seam, have no relief: the map's slopes
        // there are the bevel or the turn that the shape makes itself.
        let mut creases: Vec<[[f64; 2]; 2]> = Vec::new();
        for (i, p) in polys.iter().enumerate() {
            let k = p.p.len();
            for s in 0..k {
                let e = &edges[p.e[s]];
                let q = [s, (s + 1) % k].map(|c| uv(p.c[c].0, p.c[c].1));
                let keep = match e.polys[..] {
                    [(x, _), (y, _)] if !e.hard => {
                        let o = &polys[if x == i { y } else { x }];
                        let seam = [0, 1].iter().any(|&j| {
                            let at = p.p[(s + j) % k];
                            let c = o.p.iter().position(|&z| z == at).unwrap_or(0);
                            let z = uv(o.c[c].0, o.c[c].1);
                            (z[0] - q[j][0]).abs() + (z[1] - q[j][1]).abs() > 1e-3
                        });
                        seam || (angle(p.n, o.n) > 0.2 && corner_at[e.a] && corner_at[e.b])
                    }
                    _ => true,
                };
                if keep {
                    creases.push(q.map(|z| [z[0] * mw, z[1] * mh]));
                }
            }
        }
        relief::fade(&mut base, map.w, map.h, &creases, map.margin);
        let hm = &map.height(&mask(m, map.w, map.h), &base);
        let mut mids: HashMap<(Id, Id), usize> = HashMap::new();
        for _ in 0..7 {
            let mut split: std::collections::HashSet<(Id, Id)> = std::collections::HashSet::new();
            let count: usize = faces.iter().map(|f| f.0.len()).sum();
            if count > o.max_points {
                break;
            }
            for (p, (pts, ix)) in polys.iter().zip(&faces) {
                for t in ix.chunks(3) {
                    for s in 0..3 {
                        let (a, b) = (&pts[t[s]], &pts[t[(s + 1) % 3]]);
                        let (x, y) = (uv_of(p, &a.t), uv_of(p, &b.t));
                        let l = ((x[0] - y[0]) * hm.w as f64).hypot((x[1] - y[1]) * hm.h as f64);
                        if l < 1.6 {
                            continue;
                        }
                        let (ha, hb) = (hm.at(x[0], x[1]), hm.at(y[0], y[1]));
                        let n = (l.ceil() as usize).clamp(2, 24);
                        let off = (1..n)
                            .map(|j| {
                                let f = j as f64 / n as f64;
                                (hm.at(x[0] + (y[0] - x[0]) * f, x[1] + (y[1] - x[1]) * f)
                                    - ha
                                    - (hb - ha) * f)
                                    .abs()
                            })
                            .fold(0.0, f64::max);
                        if off * o.relief > 0.18 {
                            split.insert((a.id.min(b.id), a.id.max(b.id)));
                        }
                    }
                }
            }
            if split.is_empty() {
                break;
            }
            for (pts, ix) in &mut faces {
                let mut local: HashMap<(usize, usize), usize> = HashMap::new();
                let mut out = Vec::with_capacity(ix.len());
                for t in ix.chunks(3) {
                    let mut m = [usize::MAX; 3];
                    for s in 0..3 {
                        let (a, b) = (t[s], t[(s + 1) % 3]);
                        let k = (pts[a].id.min(pts[b].id), pts[a].id.max(pts[b].id));
                        if !split.contains(&k) {
                            continue;
                        }
                        m[s] = *local.entry((a.min(b), a.max(b))).or_insert_with(|| {
                            let next = mids.len();
                            let id = Id::M(*mids.entry(k).or_insert(next));
                            // The same sum whichever face asks.
                            let (x, y) = if pts[a].id <= pts[b].id {
                                (a, b)
                            } else {
                                (b, a)
                            };
                            let (x, y) = (&pts[x], &pts[y]);
                            let q = Pt {
                                id,
                                x: mul(add(x.x, y.x), 0.5),
                                n: unit(add(x.n, y.n)),
                                w: x.w.iter().zip(&y.w).map(|(a, b)| (a + b) / 2.0).collect(),
                                t: x.t.iter().zip(&y.t).map(|(a, b)| (a + b) / 2.0).collect(),
                                dir: mul(add(x.dir, y.dir), 0.5),
                                up: unit(add(x.up, y.up)),
                                edge: (x.edge + y.edge) / 2.0,
                                turn: mul(add(x.turn, y.turn), 0.5),
                            };
                            pts.push(q);
                            pts.len() - 1
                        });
                    }
                    let [a, b, c] = [t[0], t[1], t[2]];
                    match m.map(|x| x != usize::MAX) {
                        [false, false, false] => out.extend([a, b, c]),
                        [true, true, true] => out.extend([
                            a, m[0], m[2], m[0], b, m[1], m[2], m[1], c, m[0], m[1], m[2],
                        ]),
                        two => {
                            // Turn it so the first side is split; and the second, if two are.
                            let s = (0..3).find(|&s| two[s] && !two[(s + 2) % 3]).unwrap_or(0);
                            let (a, b, c) = (t[s], t[(s + 1) % 3], t[(s + 2) % 3]);
                            let (x, y) = (m[s], m[(s + 1) % 3]);
                            if y == usize::MAX {
                                out.extend([a, x, c, x, b, c]);
                            } else {
                                out.extend([x, b, y, a, x, y, a, y, c]);
                            }
                        }
                    }
                }
                *ix = out;
            }
        }
        for (p, (pts, _)) in polys.iter().zip(&mut faces) {
            // World units a texel covers on this face.
            let q: Vec<[f64; 2]> = p.c.iter().map(|&(t, c)| uv(t, c)).collect();
            let k = q.len();
            let a = (0..k)
                .map(|i| {
                    let (x, y) = (q[i], q[(i + 1) % k]);
                    x[0] * y[1] - y[0] * x[1]
                })
                .sum::<f64>()
                .abs()
                / 2.0
                * (hm.w * hm.h) as f64;
            let texel = if a > 0.5 { (p.area / a).sqrt() } else { 0.0 };
            for x in pts {
                let q = uv_of(p, &x.t);
                x.dir = add(
                    x.dir,
                    mul(
                        x.up,
                        hm.at(q[0], q[1]).clamp(-3.0, 3.0) * texel * o.relief * flip,
                    ),
                );
            }
        }
    }
    // One place for each shared point.
    let mut moved: HashMap<Id, (V, f64)> = HashMap::new();
    for (pts, _) in &faces {
        for q in pts {
            let e = moved.entry(q.id).or_insert(([0.0; 3], 0.0));
            e.0 = add(e.0, q.dir);
            e.1 += 1.0;
        }
    }
    // Out in every layout.
    ms.iter()
        .map(|m| {
            let sem = regs(m);
            // The most bones a vertex uses in this mesh: no more can be sure to be read.
            let nb = sem.weights.map_or(0, |w| {
                (0..m.vertex_count())
                    .map(|v| m.get(v, w).iter().filter(|&&x| x > 0.0).count())
                    .max()
                    .unwrap_or(0)
            });
            let mut verts: Vec<[f32; 4]> = Vec::new();
            let mut idx: Vec<u32> = Vec::new();
            let mut map: HashMap<Vec<u32>, u32> = HashMap::new();
            for (p, (pts, ix)) in polys.iter().zip(&faces) {
                let vs: Vec<usize> =
                    p.c.iter()
                        .map(|&(t, c)| m.indices[3 * t + c] as usize)
                        .collect();
                let local: Vec<u32> = pts
                    .iter()
                    .map(|q| {
                        let (d, c) = moved[&q.id];
                        let x = add(q.x, mul(d, 1.0 / c));
                        // The corner that weighs most gives what can't be averaged.
                        let top = (0..vs.len())
                            .max_by(|&a, &b| q.w[a].total_cmp(&q.w[b]).then(p.p[b].cmp(&p.p[a])))
                            .unwrap_or(0);
                        let skin = sem
                            .bones
                            .zip(sem.weights)
                            .and_then(|(b, w)| skin(m, b, w, &vs, &q.w, nb));
                        let game = sem.normal.map_or([0.0; 3], |s| {
                            let b = blend(m, s, &vs, &q.w);
                            unit(add(
                                unit([f64::from(b[0]), f64::from(b[1]), f64::from(b[2])]),
                                mul(q.turn, flip),
                            ))
                        });
                        let mut row = Vec::with_capacity(m.attrs.len());
                        for s in 0..m.attrs.len() {
                            let near = m.get(vs[top], s);
                            row.push(if s == sem.position {
                                [x[0] as f32, x[1] as f32, x[2] as f32, near[3]]
                            } else if Some(s) == sem.normal {
                                let l = (near[0] * near[0] + near[1] * near[1] + near[2] * near[2])
                                    .sqrt();
                                let k = f64::from(l);
                                [
                                    (game[0] * k) as f32,
                                    (game[1] * k) as f32,
                                    (game[2] * k) as f32,
                                    near[3],
                                ]
                            } else if Some(s) == sem.texcoord {
                                let b = blend(m, s, &vs, &q.t);
                                [b[0], b[1], near[2], near[3]]
                            } else if sem.tangents.contains(&s) {
                                // Turned with the new normal, at the length it had.
                                let l = f64::from(
                                    (near[0] * near[0] + near[1] * near[1] + near[2] * near[2])
                                        .sqrt(),
                                );
                                let b = blend(m, s, &vs, &q.w);
                                let t = unit(off(
                                    [f64::from(b[0]), f64::from(b[1]), f64::from(b[2])],
                                    game,
                                ));
                                [
                                    (t[0] * l) as f32,
                                    (t[1] * l) as f32,
                                    (t[2] * l) as f32,
                                    near[3],
                                ]
                            } else if Some(s) == sem.bones {
                                skin.map_or(near, |x| x.0)
                            } else if Some(s) == sem.weights {
                                skin.map_or(near, |x| x.1)
                            } else {
                                near
                            });
                        }
                        let key: Vec<u32> = row.iter().flatten().map(|f| f.to_bits()).collect();
                        let next = map.len() as u32;
                        *map.entry(key).or_insert_with(|| {
                            verts.extend(&row);
                            next
                        })
                    })
                    .collect();
                for t in ix.chunks(3) {
                    let (a, b, c) = (local[t[0]], local[t[1]], local[t[2]]);
                    if a != b && b != c && a != c {
                        idx.extend([a, b, c]);
                    }
                }
            }
            Mesh {
                attrs: m.attrs.clone(),
                verts,
                indices: idx,
            }
        })
        .collect()
}

/// The texels a mesh's triangles cover.
pub fn mask(m: &Mesh, w: usize, h: usize) -> Vec<bool> {
    let mut o = vec![false; w * h];
    let Some(s) = regs(m).texcoord else { return o };
    for t in m.indices.chunks(3) {
        let q = [0, 1, 2].map(|k| {
            let p = m.get(t[k] as usize, s);
            [f64::from(p[0]) * w as f64, f64::from(p[1]) * h as f64]
        });
        let (x0, x1) = (
            q.iter().map(|p| p[0]).fold(f64::MAX, f64::min),
            q.iter().map(|p| p[0]).fold(f64::MIN, f64::max),
        );
        let (y0, y1) = (
            q.iter().map(|p| p[1]).fold(f64::MAX, f64::min),
            q.iter().map(|p| p[1]).fold(f64::MIN, f64::max),
        );
        let e = |a: [f64; 2], b: [f64; 2], p: [f64; 2]| {
            (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
        };
        let ar = e(q[0], q[1], q[2]);
        for y in y0.floor() as i64..=y1.ceil() as i64 {
            for x in x0.floor() as i64..=x1.ceil() as i64 {
                let p = [x as f64 + 0.5, y as f64 + 0.5];
                if (0..3).all(|k| e(q[k], q[(k + 1) % 3], p) * ar.signum() >= 0.0) {
                    o[y.rem_euclid(h as i64) as usize * w + x.rem_euclid(w as i64) as usize] = true;
                }
            }
        }
    }
    o
}

/// The length of the edges only one triangle has. A crack adds to it.
pub fn open_length(m: &Mesh) -> f64 {
    type P = [u32; 3];
    let slot = m.semantics().position;
    let at = |i: u32| -> P {
        let p = m.get(i as usize, slot);
        [p[0], p[1], p[2]].map(|x| (x + 0.0).to_bits())
    };
    let mut n: HashMap<(P, P), u32> = HashMap::new();
    for t in m.indices.chunks(3) {
        for s in 0..3 {
            let (a, b) = (at(t[s]), at(t[(s + 1) % 3]));
            if a != b {
                *n.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
    }
    let v = |p: &P| p.map(|x| f64::from(f32::from_bits(x)));
    n.iter()
        .filter(|x| *x.1 == 1)
        .map(|((a, b), _)| len(sub(v(a), v(b))))
        .sum()
}
