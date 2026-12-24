//! What a dumped mesh's vertex registers hold, found from the mesh itself, for the mesh tools
//! (mesh-remodel). The dump's own guess ([`Mesh::semantics`]) takes bone weights near (1, 0, 0) for
//! a normal on some skinned programs, and names no tangents, bones or weights.

use perihelion_mesh::Mesh;

type V = [f64; 3];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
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
    if l > 1e-12 {
        a.map(|x| x / l)
    } else {
        [0.0; 3]
    }
}

/// What each register holds, checked against the surface itself: the normal is the unit register
/// that agrees with the faces, so bone weights or a tangent are never taken for one.
#[derive(Clone, Debug)]
pub struct Regs {
    pub position: usize,
    pub normal: Option<usize>,
    pub texcoord: Option<usize>,
    /// Tangent and binormal.
    pub tangents: Vec<usize>,
    /// Bone indices: small whole numbers.
    pub bones: Option<usize>,
    /// Bone weights: they add up to one on every vertex.
    pub weights: Option<usize>,
}

/// `m`'s registers, as slots of its layout.
#[must_use]
pub fn regs(m: &Mesh) -> Regs {
    let sem = m.semantics();
    let n = m.vertex_count();
    let v3 = |v: usize, s: usize| {
        let p = m.get(v, s);
        [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]
    };
    let mut r = Regs {
        position: sem.position,
        normal: None,
        texcoord: sem.texcoord,
        tangents: vec![],
        bones: None,
        weights: None,
    };
    let mut best = 0.6;
    let mut units = vec![];
    let all = |s: usize, f: &dyn Fn([f32; 4]) -> bool| {
        (0..n).filter(|&v| f(m.get(v, s))).count() * 20 >= n * 19
    };
    let sums_to_one = |s: usize| {
        all(s, &|p| {
            (p.iter().sum::<f32>() - 1.0).abs() < 0.02
                && p.iter().all(|&x| (-1e-4..=1.0001).contains(&x))
        })
    };
    let rest = |s: &usize| *s != sem.position && Some(*s) != sem.texcoord;
    // Whole numbers: the bones. A boxy mesh's tangents can be whole too, but only 0 and 1.
    r.bones = (0..m.attrs.len())
        .filter(rest)
        .filter(|&s| all(s, &|p| p.iter().all(|&x| x >= 0.0 && x.fract() == 0.0)))
        .map(|s| (s, (0..n).flat_map(|v| m.get(v, s)).fold(0.0, f32::max)))
        .filter(|x| x.1 > 0.0)
        .max_by_key(|x| (x.1 > 1.0, std::cmp::Reverse(x.0)))
        .map(|x| x.0);
    let others: Vec<usize> = (0..m.attrs.len())
        .filter(rest)
        .filter(|&s| Some(s) != r.bones)
        .collect();
    let (blends, mut others): (Vec<usize>, Vec<usize>) = others
        .into_iter()
        .partition(|&s| sums_to_one(s) && (0..n).any(|v| m.get(v, s)[1] > 0.0));
    r.weights = blends.last().copied();
    // Each vertex follows one bone: every weight is (1, 0, 0, 0), a unit vector as a normal or a
    // tangent is, and only the bones beside it say what it is.
    if r.weights.is_none() && r.bones.is_some() {
        r.weights = others
            .iter()
            .copied()
            .find(|&s| all(s, &|p| p == [1.0, 0.0, 0.0, 0.0]));
        others.retain(|&s| Some(s) != r.weights);
    }
    for s in others {
        if all(s, &|p| {
            (0.8..=1.2).contains(&(p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt())
        }) {
            let (mut a, mut w) = (0.0, 0.0);
            for t in m.indices.chunks(3) {
                let q = [0, 1, 2].map(|k| v3(t[k] as usize, sem.position));
                let f = cross(sub(q[1], q[0]), sub(q[2], q[0]));
                a += (0..3)
                    .map(|k| dot(unit(v3(t[k] as usize, s)), f))
                    .sum::<f64>()
                    / 3.0;
                w += len(f);
            }
            let agree = (a / w.max(1e-20)).abs();
            units.push(s);
            if agree > best {
                best = agree;
                r.normal = Some(s);
            }
        }
    }
    units.retain(|&s| Some(s) != r.normal);
    r.tangents = units;
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every vertex follows one bone, so every weight is (1, 0, 0, 0): as long as a tangent.
    #[test]
    fn rigid_weights_are_weights_beside_bones() {
        let mut m = Mesh {
            attrs: vec![0, 1, 2, 7],
            verts: vec![],
            indices: vec![0, 1, 2, 2, 1, 3],
        };
        for v in 0..4u8 {
            let (x, y) = (f32::from(v & 1), f32::from(v >> 1));
            m.verts.extend([
                [x, y, 0.0, 1.0],
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 1.0],
                [3.0 + 4.0 * x, 0.0, 0.0, 0.0],
            ]);
        }
        let r = regs(&m);
        assert_eq!((r.bones, r.weights, r.normal), (Some(3), Some(1), Some(2)));
        assert!(r.tangents.is_empty());
    }
}
