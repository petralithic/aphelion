//! seams GLB...: where a model is open. Welds each mesh by position, walks its open edges into
//! loops, and says how near each loop is to any other mesh (a gap to bridge) or none (a hole to fill).
use glam::Vec3;
use hero_remaster::rings;
use std::collections::HashMap;

struct Part {
    name: String,
    pos: Vec<Vec3>,
    tri: Vec<[u32; 3]>,
}

fn main() {
    let parts: Vec<Part> = std::env::args()
        .skip(1)
        .map(|p| {
            let m = hero_remaster::load_glb(&p);
            let mut id: HashMap<[i32; 3], u32> = HashMap::new();
            let mut pos = vec![];
            let map: Vec<u32> = m
                .pos
                .iter()
                .map(|v| {
                    *id.entry(v.round().as_ivec3().to_array())
                        .or_insert_with(|| {
                            pos.push(*v);
                            pos.len() as u32 - 1
                        })
                })
                .collect();
            let tri = m
                .tri
                .iter()
                .map(|t| t.map(|i| map[i as usize]))
                .filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2])
                .collect();
            println!(
                "{} vertices {} -> {} welded",
                &p[p.len().saturating_sub(20)..],
                m.pos.len(),
                pos.len()
            );
            Part {
                name: p[p.len().saturating_sub(20)..p.len() - 4].to_string(),
                pos,
                tri,
            }
        })
        .collect();
    for (pi, p) in parts.iter().enumerate() {
        let mut edges: HashMap<(u32, u32), (u32, (u32, u32))> = HashMap::new();
        for t in &p.tri {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                edges.entry((a.min(b), a.max(b))).or_insert((0, (a, b))).0 += 1;
            }
        }
        let odd = edges.values().filter(|e| e.0 > 2).count();
        let open = edges.values().filter(|e| e.0 == 1);
        let mut loops: Vec<(bool, Vec<u32>)> = rings(open.map(|e| (e.1.0, e.1.1, ())))
            .into_iter()
            .map(|r| (r.closed, r.points.iter().map(|p| p.0).collect()))
            .collect();
        loops.sort_by_key(|l| std::cmp::Reverse(l.1.len()));
        println!(
            "\n{}: {} triangles, {} open loops, {} edges shared by 3+ faces",
            p.name,
            p.tri.len(),
            loops.len(),
            odd
        );
        for (closed, l) in loops.iter().take(14) {
            let pts: Vec<Vec3> = l.iter().map(|i| p.pos[*i as usize]).collect();
            let c = pts.iter().sum::<Vec3>() / pts.len() as f32;
            let back = if *closed {
                pts[pts.len() - 1].distance(pts[0])
            } else {
                0.0
            };
            let len = back + pts.windows(2).map(|w| w[0].distance(w[1])).sum::<f32>();
            let near = parts
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != pi)
                .map(|(_, q)| {
                    let mean = pts
                        .iter()
                        .map(|v| {
                            q.pos
                                .iter()
                                .map(|w| v.distance(*w))
                                .fold(f32::MAX, f32::min)
                        })
                        .sum::<f32>()
                        / pts.len() as f32;
                    (mean, &q.name)
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            println!(
                "  loop of {:3} at ({:6.0},{:6.0},{:6.0}) length {:6.0}  nearest {} mean gap {:.0}",
                l.len(),
                c.x,
                c.y,
                c.z,
                len,
                near.map_or("-", |n| n.1),
                near.map_or(0.0, |n| n.0)
            );
        }
    }
}
