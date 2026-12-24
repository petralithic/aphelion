//! `repair`: closes the open skull and roots the floating ears of a dumped hero, bones and all.
//!
//! ```text
//! repair DUMP OUT --head KEY --ears KEY
//! ```
//!
//! Every layout of the two surfaces (depth, shadow, material) gets the same new triangles. A new
//! point copies every register but position and normal from the rim point it grows from, so it
//! follows that point's bones. OUT holds the meshes under the dump's own keys, ready for
//! `mesh-pack smooth OUT PACK --only-skinned`. It is made of the game's data and stays on the
//! player's machine.
use glam::{Vec3, vec3};
use hero_remaster::rings;
use perihelion_mesh::{Mesh, glb, pack, subdiv};
use std::collections::BTreeMap;
use std::path::Path;

type Fail = Box<dyn std::error::Error>;
/// A place on the rim: the index-list position of a triangle corner, alike in every layout.
type Corner = usize;

/// The middle of the skull, in the game's units.
const CORE: Vec3 = vec3(0.0, 13600.0, 0.0);
/// Below this an open loop belongs to the neck or tail, not the head.
const HEAD: f32 = 10000.0;

/// A point to add: where, and the corner whose registers it takes.
struct Point {
    at: Vec3,
    from: Corner,
}
/// New points, and triangles over them: `Ok` is one of them, `Err` a corner of the old mesh.
#[derive(Default)]
struct Patch {
    points: Vec<Point>,
    tris: Vec<[Result<usize, Corner>; 3]>,
}

fn place(m: &Mesh, c: Corner) -> Vec3 {
    let p = m.get(m.indices[c] as usize, m.semantics().position);
    vec3(p[0], p[1], p[2])
}

/// The open loops, points in the order that keeps the surface on the left, joined by position.
fn loops(m: &Mesh) -> Vec<Vec<Corner>> {
    let slot = m.semantics().position;
    let id = |c: Corner| {
        let p = m.get(m.indices[c] as usize, slot);
        [p[0], p[1], p[2]].map(|x| (x + 0.0).to_bits()) // -0.0 is 0.0
    };
    let mut edges = BTreeMap::new();
    for c in 0..m.indices.len() {
        let d = if c % 3 == 2 { c - 2 } else { c + 1 };
        edges.entry((id(c), id(d))).or_insert((c, 0)).1 += 1;
    }
    let open = edges
        .iter()
        .filter(|((a, b), _)| a != b && !edges.contains_key(&(*b, *a)))
        .map(|((a, b), (c, _))| (*a, *b, *c));
    rings(open)
        .into_iter()
        .filter(|r| r.closed && r.points.len() > 2)
        .map(|r| r.points.into_iter().map(|p| p.1).collect())
        .collect()
}

/// Quads between two rings, wound to go on from the surface beyond the first.
fn band(p: &mut Patch, a: &[Result<usize, Corner>], b: &[Result<usize, Corner>]) {
    for i in 0..a.len() {
        let j = (i + 1) % a.len();
        p.tris.push([a[j], a[i], b[i]]);
        p.tris.push([a[j], b[i], b[j]]);
    }
}

/// Carries the rim over the opening on a dome that runs from the rim's own radii to their mean.
fn dome(m: &Mesh, ring: &[Corner]) -> Patch {
    const RINGS: usize = 6;
    let rim: Vec<Vec3> = ring.iter().map(|c| place(m, *c) - CORE).collect();
    let n = rim.len();
    let mut pole = (0..n)
        .map(|i| rim[i].cross(rim[(i + 1) % n]))
        .sum::<Vec3>()
        .normalize();
    if pole.z > 0.0 {
        pole = -pole; // the opening is at the back
    }
    let mean = rim.iter().map(|r| r.length()).sum::<f32>() / n as f32 * 0.95;
    let mut p = Patch::default();
    let mut last: Vec<_> = ring.iter().map(|c| Err(*c)).collect();
    for k in 1..RINGS {
        let t = k as f32 / RINGS as f32;
        let ease = (t / 0.8).min(1.0);
        let ease = ease * ease * (3.0 - 2.0 * ease);
        let mut row = vec![];
        for (r, c) in rim.iter().zip(ring) {
            let d = r.normalize();
            let turn = d.dot(pole).clamp(-1.0, 1.0).acos();
            let d = (d * ((1.0 - t) * turn).sin() + pole * (t * turn).sin()).normalize();
            row.push(Ok(p.points.len()));
            p.points.push(Point {
                at: CORE + d * (r.length() + (mean - r.length()) * ease),
                from: *c,
            });
        }
        band(&mut p, &last, &row);
        last = row;
    }
    let tip = Ok(p.points.len());
    p.points.push(Point {
        at: CORE + pole * mean,
        from: ring[0],
    });
    for i in 0..n {
        p.tris.push([last[(i + 1) % n], last[i], tip]);
    }
    p
}

/// Runs an ear's open rim on into the head, so no gap shows however the ear turns.
fn root(m: &Mesh, ring: &[Corner], p: &mut Patch) {
    let mut last: Vec<_> = ring.iter().map(|c| Err(*c)).collect();
    for share in [0.18, 0.4] {
        let mut row = vec![];
        for c in ring {
            let r = place(m, *c);
            row.push(Ok(p.points.len()));
            p.points.push(Point {
                at: r.lerp(CORE, share),
                from: *c,
            });
        }
        band(p, &last, &row);
        last = row;
    }
}

fn apply(m: &Mesh, p: &Patch) -> Mesh {
    let (mut out, sem, stride) = (m.clone(), m.semantics(), m.attrs.len());
    let base = m.vertex_count() as u32;
    let index = |v: &Result<usize, Corner>| match v {
        Ok(i) => base + *i as u32,
        Err(c) => m.indices[*c],
    };
    let mut normal = vec![Vec3::ZERO; p.points.len()];
    for t in &p.tris {
        let q = t.map(|v| v.map_or_else(|c| place(m, c), |i| p.points[i].at));
        let n = (q[1] - q[0]).cross(q[2] - q[0]);
        for i in t.iter().flatten() {
            normal[*i] += n;
        }
        out.indices.extend(t.iter().map(index));
    }
    for (q, n) in p.points.iter().zip(normal) {
        let v = m.indices[q.from] as usize * stride;
        let at = out.verts.len();
        out.verts.extend_from_slice(&m.verts[v..v + stride]);
        out.verts[at + sem.position][..3].copy_from_slice(&q.at.to_array());
        if let Some(s) = sem.normal {
            out.verts[at + s][..3].copy_from_slice(&n.normalize_or(Vec3::Y).to_array());
        }
    }
    out
}

fn main() -> Result<(), Fail> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [dump, out, h, head, e, ears] = &a[..] else {
        return Err("repair DUMP OUT --head KEY --ears KEY".into());
    };
    if h != "--head" || e != "--ears" {
        return Err("repair DUMP OUT --head KEY --ears KEY".into());
    }
    let load = |f: &Path| -> Result<_, Fail> {
        let g = glb::read(&std::fs::read(f)?)?;
        Ok((pack::read_dump(&g)?, g.extras.unwrap_or_default()))
    };
    std::fs::create_dir_all(out)?;
    if std::fs::canonicalize(dump)? == std::fs::canonicalize(out)? {
        return Err("OUT is the dump itself; its index would be lost".into());
    }
    let mut index = String::new();
    let lines = std::fs::read_to_string(Path::new(dump).join("index.txt")).unwrap_or_default();
    for (key, skull) in [(head, true), (ears, false)] {
        let (main, _) = load(&Path::new(dump).join(format!("{key}.glb")))?;
        let surface = subdiv::surface_key(&main);
        for f in std::fs::read_dir(dump)?.flatten().map(|f| f.path()) {
            if f.extension().is_none_or(|x| x != "glb") {
                continue;
            }
            let (m, extras) = load(&f)?;
            if subdiv::surface_key(&m) != surface {
                continue;
            }
            let mut open = loops(&m);
            open.retain(|r| r.iter().all(|c| place(&m, *c).y > HEAD));
            open.sort_by_key(|r| std::cmp::Reverse(r.len()));
            let patch = if skull {
                dome(&m, open.first().ok_or("no opening in the head")?)
            } else {
                let mut p = Patch::default();
                open.iter().for_each(|r| root(&m, r, &mut p));
                p
            };
            let new = apply(&m, &patch);
            let name = f.file_stem().ok_or("name")?.to_string_lossy().into_owned();
            println!(
                "{name}: open loops {:?}, {} -> {} triangles",
                open.iter().map(Vec::len).collect::<Vec<_>>(),
                m.triangle_count(),
                new.triangle_count()
            );
            std::fs::write(
                Path::new(out).join(format!("{name}.glb")),
                glb::write(&new, &m.semantics(), &name, extras),
            )?;
            if let Some(l) = lines.lines().find(|l| l.starts_with(&name)) {
                index += l;
                index.push('\n');
            }
        }
    }
    std::fs::write(Path::new(out).join("index.txt"), index)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An open tube around the skull's middle, its opening at the back, each point on its own bone.
    fn tube() -> Mesh {
        const N: u32 = 10;
        let mut m = Mesh {
            attrs: vec![0, 7],
            ..Mesh::default()
        };
        for z in [900.0, -900.0] {
            for i in 0..N {
                let (s, c) = (i as f32 / N as f32 * std::f32::consts::TAU).sin_cos();
                m.verts.push([c * 1000.0, CORE.y + s * 1000.0, z, 1.0]);
                m.verts.push([i as f32, 0.0, 0.0, 0.0]);
            }
        }
        for i in 0..N {
            let j = (i + 1) % N;
            m.indices.extend([i, i + N, j, j, i + N, j + N]);
        }
        m
    }

    #[test]
    fn a_dome_closes_its_opening_and_keeps_the_rims_bones() {
        let m = tube();
        let rims = loops(&m);
        assert_eq!(rims.len(), 2);
        let back = rims
            .iter()
            .find(|r| place(&m, r[0]).z < 0.0)
            .expect("back rim");
        let p = dome(&m, back);
        let new = apply(&m, &p);
        // Only the front rim is left open, and nothing new sits inside the tube.
        let left = loops(&new);
        assert_eq!(left.len(), 1);
        assert!(place(&new, left[0][0]).z > 0.0);
        for (i, q) in p.points.iter().enumerate() {
            let bone = new.get(m.vertex_count() + i, 1)[0];
            assert!((bone - m.get(m.indices[q.from] as usize, 1)[0]).abs() < f32::EPSILON);
            assert!(q.at.z < -900.0 + 1.0);
        }
    }
}
