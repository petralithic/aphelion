//! loops GLB MIN: prints the points of every open loop with at least MIN edges.
use std::collections::HashMap;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let m = hero_remaster::load_glb(&a[1]);
    let mut id = HashMap::new();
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
    let mut e: HashMap<(u32, u32), (u32, u32, u32)> = HashMap::new();
    for t in &m.tri {
        let v = t.map(|i| map[i as usize]);
        for k in 0..3 {
            let (x, y) = (v[k], v[(k + 1) % 3]);
            if x != y {
                e.entry((x.min(y), x.max(y))).or_insert((0, x, y)).0 += 1;
            }
        }
    }
    let open = e.values().filter(|v| v.0 == 1).map(|v| (v.1, v.2, ()));
    let min: usize = a[2].parse().unwrap();
    for ring in hero_remaster::rings(open) {
        let l: Vec<u32> = ring.points.iter().map(|p| p.0).collect();
        if ring.closed && l.len() >= min {
            println!(
                "loop {}: {}",
                l.len(),
                l.iter()
                    .map(|i| {
                        let p = pos[*i as usize];
                        format!("{:.0},{:.0},{:.0}", p.x, p.y, p.z)
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
    }
}
