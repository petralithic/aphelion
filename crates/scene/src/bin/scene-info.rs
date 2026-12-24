//! `scene-info USRDIR FOLDER`: what a level's files hold, one line a kind.

use aphelion_scene::level::{Files, read};
use aphelion_scene::scene::{Kind, NONE};

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [usrdir, folder] = a.as_slice() else {
        return Err("usage: scene-info USRDIR FOLDER".into());
    };
    let t = std::time::Instant::now();
    let files = Files::open(usrdir.as_ref(), folder)?;
    let opened = t.elapsed();
    let (s, _) = read(&files)?;
    println!(
        "read in {:.2} s, decoded in {:.2} s",
        opened.as_secs_f32(),
        t.elapsed().saturating_sub(opened).as_secs_f32()
    );
    println!(
        "{} vertices, {} triangles, {} materials, {} textures ({} MB), {} colours",
        s.vertices.len(),
        s.indices.len() / 3,
        s.materials.len(),
        s.textures.len(),
        s.textures.iter().map(|t| t.data.len()).sum::<usize>() >> 20,
        s.colours.len()
    );
    for k in [
        Kind::Tie,
        Kind::Terrain,
        Kind::Shrub,
        Kind::Foliage,
        Kind::Moby,
    ] {
        let of = |m: u32| s.models[m as usize].kind == k;
        let placed: Vec<_> = s.instances.iter().filter(|i| of(i.model)).collect();
        let triangles: u64 = placed
            .iter()
            .map(|i| {
                let m = &s.models[i.model as usize];
                (m.first_mesh..m.first_mesh + m.meshes)
                    .map(|j| u64::from(s.meshes[j as usize].indices / 3))
                    .sum::<u64>()
            })
            .sum();
        let off = placed
            .iter()
            .filter(|i| {
                let (m, t) = (&s.models[i.model as usize], &i.transform);
                let c: [f32; 3] = std::array::from_fn(|r| {
                    t[r][3] + (0..3).map(|k| t[r][k] * m.centre[k]).sum::<f32>()
                });
                let d: f32 = (0..3).map(|k| (c[k] - i.sphere[k]).powi(2)).sum();
                d.sqrt() > i.sphere[3].max(0.1)
            })
            .count();
        println!(
            "{k:?}: {} models, {} instances, {triangles} triangles placed, {off} off their sphere",
            s.models.iter().filter(|m| m.kind == k).count(),
            placed.len(),
        );
    }
    let bare = s.meshes.iter().filter(|m| m.material == NONE).count();
    println!(
        "{} of {} meshes without a material, {} water planes, {} light boxes, sky {} layers",
        bare,
        s.meshes.len(),
        s.water.len(),
        s.light_boxes.len(),
        s.sky.layers.len()
    );
    println!("{:?}\n{:?}", s.environment, s.fog);
    Ok(())
}
