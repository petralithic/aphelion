//! Finds which texture a mesh wears: the right one agrees across the mesh's UV seams.
//! texmatch TEXTURE_DIR TOP MESH.glb...
use glam::{Vec2, Vec3};
use hero_remaster::{Mesh, Tex, load_glb, load_tex};
use rayon::prelude::*;
use std::collections::HashMap;

/// Colour with each channel's gamma undone roughly, so dark cloth counts as much as light.
fn look(t: &Tex, uv: Vec2) -> Vec3 {
    let c = t.sample(uv);
    Vec3::new(c[0], c[1], c[2]).powf(0.45)
}

/// Pairs of texture points that lie on the two sides of one spot on the surface.
fn seams(m: &Mesh, pair: &mut Vec<[Vec2; 2]>) {
    let at = |v: u32| m.pos[v as usize].to_array().map(|x| x.round() as i32);
    let mut edge: HashMap<_, Vec<[Vec2; 3]>> = HashMap::new();
    for t in &m.tri {
        for k in 0..3 {
            let (a, b, c) = (t[k], t[(k + 1) % 3], t[(k + 2) % 3]);
            let (a, b) = if at(a) <= at(b) { (a, b) } else { (b, a) };
            edge.entry((at(a), at(b)))
                .or_default()
                .push([a, b, c].map(|v| m.uv[v as usize]));
        }
    }
    // Sample pairs straddling each seam, stepped a little into either island.
    for e in edge.values().filter(|e| e.len() == 2) {
        if (e[0][0] - e[1][0]).length() + (e[0][1] - e[1][1]).length() < 0.02 {
            continue;
        }
        for s in [0.2, 0.5, 0.8] {
            pair.push([0, 1].map(|i| e[i][0].lerp(e[i][1], s).lerp(e[i][2], 0.06)));
        }
    }
}

fn main() {
    let av: Vec<String> = std::env::args().collect();
    let top = av[2].parse().expect("count");
    let mut pair = vec![];
    for f in &av[3..] {
        seams(&load_glb(f), &mut pair);
    }
    let files: Vec<_> = walk(std::path::Path::new(&av[1]));
    let mut out: Vec<(f32, f32, String)> = files
        .par_iter()
        .filter_map(|f| {
            let t = open(f)?;
            if t.w < 64 || t.h < 64 {
                return None;
            }
            // Correlation across the seams, so a texture that is blank there scores nothing.
            let side: Vec<[Vec3; 2]> = pair.iter().map(|p| p.map(|u| look(&t, u))).collect();
            let mean = side.iter().map(|p| p[0] + p[1]).sum::<Vec3>() / (2 * side.len()) as f32;
            let var = side
                .iter()
                .map(|p| (p[0] - mean).length_squared() + (p[1] - mean).length_squared())
                .sum::<f32>()
                / (2 * side.len()) as f32;
            let cov = side
                .iter()
                .map(|p| (p[0] - mean).dot(p[1] - mean))
                .sum::<f32>()
                / side.len() as f32;
            // A smooth ramp agrees with itself everywhere: ask for detail at a few texels' distance.
            let step = Vec2::new(0.02, 0.013);
            let near = pair
                .iter()
                .map(|p| (look(&t, p[0]) - look(&t, p[0] + step)).length_squared())
                .sum::<f32>()
                / pair.len() as f32;
            (var.sqrt() > 0.05 && near > 0.12 * var)
                .then(|| (1.0 - cov / var, var.sqrt(), f.clone()))
        })
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    println!("{} seam samples, {} textures", pair.len(), out.len());
    for (r, s, f) in out.iter().take(top) {
        println!("{r:.3} spread {s:.3} {f}");
    }
}

/// A decoded picture, or a base-colour texture from a `.dds.zst` pack.
fn open(f: &str) -> Option<Tex> {
    if f.ends_with(".png") {
        return Some(load_tex(f));
    }
    if [".n.", ".r.", ".e."]
        .iter()
        .any(|k| f.ends_with(&format!("{k}dds.zst")))
    {
        return None;
    }
    hero_remaster::load_dds(f, 256, true)
}

fn walk(d: &std::path::Path) -> Vec<String> {
    let mut v = vec![];
    for e in std::fs::read_dir(d).expect("dir").flatten() {
        let p = e.path();
        if p.is_dir() {
            v.extend(walk(&p));
        } else if p.extension().is_some_and(|x| x == "png" || x == "zst") {
            v.push(p.display().to_string());
        }
    }
    v
}
