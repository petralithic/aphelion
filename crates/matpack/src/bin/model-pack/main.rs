//! `model-pack`: models an artist made elsewhere, put into packs the game draws (docs/model-packs.md).
//!
//! ```text
//! model-pack template DUMP SURFACE OUT.glb   the game's mesh of a surface, with its bones, to model over
//! model-pack build SOURCE DUMP OUT           SOURCE/model-pack.json and its .glb files into
//!                                            OUT/mesh-pack and OUT/texture-pack
//! ```
//!
//! `mesh-pack import` takes edits of a dumped mesh. This takes a model with its own triangles, UVs
//! and textures. Each stands in for one game surface: it is checked against the game's mesh for
//! size, place and rig, takes its bone weights from the nearest places on it when it has none, and
//! is written in every layout the game draws the surface with ([`fit`]). Its glTF material becomes
//! the textures and material maps of the game texture it names.

// Vector maths reads better as written, and nothing here is a hot path.
#![allow(clippy::suboptimal_flops)]

#[path = "../../dds.rs"]
#[allow(dead_code)]
mod dds;
mod fit;
mod gltf;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use aphelion_engine::matpack::{self, Class, Material};
use aphelion_engine::texpack;
use perihelion_mesh::{Mesh, glb, pack, subdiv};
use serde_json::{Value, json};

const USAGE: &str = "\
model-pack template DUMP SURFACE OUT.glb
    DUMP: a mesh dump (APH_MESH_DUMP_DIR); SURFACE: 16 hex digits (hero-mesh info lists them)
model-pack build SOURCE DUMP OUT
    SOURCE: a folder with model-pack.json and the .glb files it names (docs/model-packs.md);
    OUT: a new folder, for mesh-pack and texture-pack";

/// Triangles kept at each coarser level.
const LEVELS: [f32; 2] = [0.5, 0.2];
/// The share of a model's points that may be the game's own before it counts as the game's mesh.
const COPIED: f32 = 0.05;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = match a[..] {
        ["template", dump, surface, out] => template(Path::new(dump), surface, Path::new(out)),
        ["build", source, dump, out] => build(Path::new(source), Path::new(dump), Path::new(out)),
        ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.into()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("model-pack: {e}");
            ExitCode::from(2)
        }
    }
}

/// One dumped layout of a surface: its file's key, the mesh and the dump's extras.
type Layout = (u64, Mesh, Value);

/// The dump's meshes of the surfaces in `wanted`, by surface.
fn read_dump(dir: &Path, wanted: &BTreeSet<u64>) -> Result<BTreeMap<u64, Vec<Layout>>, String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "glb"))
        .collect();
    files.sort();
    let mut out: BTreeMap<u64, Vec<Layout>> = BTreeMap::new();
    for p in files {
        let Some(key) = p
            .file_stem()
            .and_then(|s| pack::parse_key(&s.to_string_lossy()))
        else {
            continue;
        };
        let read = || {
            let g = glb::read(&std::fs::read(&p).map_err(|e| e.to_string())?)?;
            Ok::<_, String>((pack::read_dump(&g)?, g.extras.unwrap_or_default()))
        };
        let (m, extras) = read().map_err(|e| format!("{}: {e}", p.display()))?;
        let s = subdiv::surface_key(&m);
        if wanted.contains(&s) {
            out.entry(s).or_default().push((key, m, extras));
        }
    }
    Ok(out)
}

const MISSING: &str = "isn't in this mesh dump. Dump again with the surface on screen, or check the key with `hero-mesh info DUMP`";

fn template(dump: &Path, surface: &str, out: &Path) -> Result<(), String> {
    let key = pack::parse_key(surface).ok_or_else(|| format!("{surface}: not 16 hex digits"))?;
    let found = read_dump(dump, &BTreeSet::from([key]))?;
    let layouts = found
        .get(&key)
        .ok_or_else(|| format!("surface {surface} {MISSING}"))?;
    let shape = fit::Surface::new(layouts.iter().map(|l| &l.1).collect()).template();
    std::fs::write(out, gltf::write(&shape, surface, true, None, &[]))
        .map_err(|e| format!("{}: {e}", out.display()))?;
    println!(
        "{}: the game's own mesh, for your eyes only; don't share it",
        out.display()
    );
    Ok(())
}

/// The game textures a model's material takes the place of. A texture has several keys: the game
/// streams it in at a smaller size first, and each size is a texture of its own.
#[derive(Debug, Default, PartialEq, Eq)]
struct Textures {
    colour: Vec<String>,
    normal: Vec<String>,
    gloss: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct Entry {
    file: String,
    surface: u64,
    textures: Textures,
    /// The model keeps the game's UVs, so the game's textures still fit it.
    game_uvs: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Manifest {
    name: String,
    author: String,
    licence: String,
    models: Vec<Entry>,
}

impl Manifest {
    fn parse(text: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if v["format"] != 1 {
            return Err("\"format\": 1 is the one this reads".into());
        }
        let field = |k: &str| {
            v[k].as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| {
                    format!("\"{k}\" is missing: a shared pack says its name, author and licence")
                })
        };
        let mut models = Vec::new();
        for (i, m) in v["models"].as_array().into_iter().flatten().enumerate() {
            let bad = |what: &str| format!("model {}: {what}", i + 1);
            let file = m["file"]
                .as_str()
                .ok_or_else(|| bad("\"file\" is missing"))?;
            if Path::new(file)
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                return Err(bad("\"file\" must be inside the pack's folder"));
            }
            let surface = m["surface"]
                .as_str()
                .and_then(pack::parse_key)
                .ok_or_else(|| bad("\"surface\" must be 16 hex digits"))?;
            if models.iter().any(|e: &Entry| e.surface == surface) {
                return Err(bad("another model has this surface"));
            }
            let texture = |k: &str| {
                let v = &m["textures"][k];
                let one = |t: &Value| {
                    t.as_str()
                        .filter(|t| texpack::parse_key(t).is_some())
                        .map(str::to_ascii_lowercase)
                };
                match v {
                    Value::Null => Some(vec![]),
                    Value::Array(all) => all.iter().map(one).collect(),
                    v => one(v).map(|t| vec![t]),
                }
                .ok_or_else(|| {
                    bad(&format!(
                        "\"textures\": \"{k}\" must be a texture key (0123456789abcdef-512x512-86) or a list of them"
                    ))
                })
            };
            models.push(Entry {
                file: file.to_owned(),
                surface,
                textures: Textures {
                    colour: texture("colour")?,
                    normal: texture("normal")?,
                    gloss: texture("gloss")?,
                },
                game_uvs: m["game_uvs"].as_bool().unwrap_or(false),
            });
        }
        if models.is_empty() {
            return Err("\"models\" is empty".into());
        }
        Ok(Self {
            name: field("name")?,
            author: field("author")?,
            licence: field("licence")?,
            models,
        })
    }
}

/// A `.glb` as the shape to fit and its material; whether it is still marked as the template's.
fn read_model(bytes: &[u8]) -> Result<(gltf::Shape, Option<gltf::Material>, bool), String> {
    let doc = gltf::Doc::open(bytes)?;
    let g = glb::read(bytes)?;
    Ok((
        gltf::Shape {
            positions: g.positions,
            normals: g.normals.unwrap_or_default(),
            uvs: g.uvs.unwrap_or_default(),
            skin: doc.skin()?,
            indices: g.indices,
        },
        doc.material()?,
        doc.template(),
    ))
}

/// One pixel's worth of the material's maps, and the game's own kinds of texture made from them.
struct Baked {
    w: usize,
    h: usize,
    colour: Vec<u8>,
    rough_metal: Vec<u8>,
    glow: Vec<u8>,
    /// The material's normal map (glTF's green runs up the texture, as the material maps' does).
    normal: Vec<u8>,
    /// The game's normal map: x in alpha (and red), y down the texture in green, z fixed.
    game_normal: Vec<u8>,
    /// The game's gloss mask: shine in red, glow in blue.
    gloss: Vec<u8>,
    row: Material,
}

fn linear(x: f32) -> f32 {
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}
fn encoded(x: f32) -> f32 {
    if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055f32.mul_add(x.powf(1.0 / 2.4), -0.055)
    }
}
fn byte(x: f32) -> u8 {
    (x.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// The material at its largest map's size; the others are read at the nearest texel.
fn bake(m: &gltf::Material) -> Result<Baked, String> {
    let maps = [
        &m.colour_map,
        &m.rough_metal_map,
        &m.normal_map,
        &m.emissive_map,
    ];
    let (w, h) = maps
        .iter()
        .filter_map(|i| i.as_ref())
        .map(|i| (i.w, i.h))
        .max()
        .unwrap_or((4, 4));
    if w > 4096 || h > 4096 || !w.is_multiple_of(4) || !h.is_multiple_of(4) {
        return Err(format!(
            "textures of {w}x{h}: use up to 4096, in steps of 4"
        ));
    }
    let n = (w * h) as f32;
    let texel = |i: &Option<gltf::Image>, x: u32, y: u32| {
        i.as_ref().map(|i| {
            let (x, y) = (
                u64::from(x) * u64::from(i.w) / u64::from(w),
                u64::from(y) * u64::from(i.h) / u64::from(h),
            );
            let o = (y * u64::from(i.w) + x) as usize * 4;
            [0, 1, 2, 3].map(|k| f32::from(i.rgba[o + k]) / 255.0)
        })
    };
    let mut b = Baked {
        w: w as usize,
        h: h as usize,
        colour: vec![],
        rough_metal: vec![],
        glow: vec![],
        normal: vec![],
        game_normal: vec![],
        gloss: vec![],
        row: Material {
            class: Class::Metal,
            albedo: [0.0; 3],
            roughness: 0.0,
            metal: 0.0,
            emissive_rgb: [0.0; 3],
            emissive: 0.0,
            maps: "anr".into(),
        },
    };
    for y in 0..h {
        for x in 0..w {
            let c = texel(&m.colour_map, x, y).unwrap_or([1.0; 4]);
            let lin = [0, 1, 2].map(|k| linear(c[k]) * m.colour[k]);
            b.colour.extend(lin.map(|v| byte(encoded(v))));
            b.colour.push(255);
            let rm = texel(&m.rough_metal_map, x, y).unwrap_or([1.0; 4]);
            let (rough, metal) = (rm[1] * m.roughness, rm[2] * m.metal);
            b.rough_metal.extend([byte(rough), byte(metal), 0, 255]);
            let e = texel(&m.emissive_map, x, y).unwrap_or([1.0; 4]);
            let e = [0, 1, 2].map(|k| linear(e[k]) * m.emissive[k]);
            b.glow.extend(e.map(|v| byte(encoded(v))));
            b.glow.push(255);
            let q = texel(&m.normal_map, x, y).unwrap_or([0.5, 0.5, 1.0, 1.0]);
            b.normal.extend([byte(q[0]), byte(q[1]), byte(q[2]), 255]);
            b.game_normal
                .extend([byte(q[0]), byte(1.0 - q[1]), 255, byte(q[0])]);
            // How the game's masks run: about 0.92 rough at no shine, 0.3 at full.
            let shine = ((0.92 - rough) / 0.62).clamp(0.0, 1.0).powi(2);
            b.gloss
                .extend([byte(shine), 0, byte(e[0].max(e[1]).max(e[2])), 255]);
            for k in 0..3 {
                b.row.albedo[k] += lin[k] / n;
                b.row.emissive_rgb[k] += e[k] / n;
            }
            b.row.roughness += rough / n;
            b.row.metal += metal / n;
        }
    }
    if b.row.emissive_rgb.iter().any(|&x| x > 1e-4) {
        b.row.emissive = 1.0;
        b.row.maps.push('e');
    }
    if b.row.metal < 0.5 {
        b.row.class = Class::Stone;
    }
    Ok(b)
}

/// The texture pack: what each game texture becomes, and its row in the material table.
fn write_textures(
    dir: &Path,
    t: &Textures,
    b: &Baked,
    rows: &mut BTreeMap<String, Material>,
) -> Result<(), String> {
    texpack::init(dir)?;
    let store = || dds::Store {
        astc4: false,
        drop: 0,
        zstd: None,
    };
    let put = |name: String, rgba: &[u8], kind: dds::Kind| {
        dds::write(
            &dir.join(format!("{name}.dds")),
            rgba,
            b.w,
            b.h,
            kind,
            store(),
        )
    };
    for k in &t.colour {
        rows.insert(k.clone(), b.row.clone());
        put(k.clone(), &b.colour, dds::Kind::Colour)?;
        put(format!("{k}.n"), &b.normal, dds::Kind::Normal)?;
        put(format!("{k}.r"), &b.rough_metal, dds::Kind::Rg)?;
        if b.row.emissive > 0.0 {
            put(format!("{k}.e"), &b.glow, dds::Kind::Colour)?;
        }
    }
    for k in &t.normal {
        put(k.clone(), &b.game_normal, dds::Kind::Data)?;
    }
    for k in &t.gloss {
        put(k.clone(), &b.gloss, dds::Kind::Data)?;
    }
    Ok(())
}

fn build(source: &Path, dump: &Path, out: &Path) -> Result<(), String> {
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let text =
        String::from_utf8(read(&source.join("model-pack.json"))?).map_err(|e| e.to_string())?;
    let man = Manifest::parse(&text).map_err(|e| format!("model-pack.json: {e}"))?;
    if out.read_dir().is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!(
            "{}: not empty; build into a new folder",
            out.display()
        ));
    }
    let found = read_dump(dump, &man.models.iter().map(|m| m.surface).collect())?;
    // Everything is checked before anything is written, so one run lists every problem.
    let (mut ready, mut problems, mut game_mesh) = (Vec::new(), Vec::new(), false);
    let mut textures_named = BTreeSet::new();
    for m in &man.models {
        let mut say = |p: String| problems.push(format!("{}: {p}", m.file));
        let Some(layouts) = found.get(&m.surface) else {
            say(format!("surface {} {MISSING}", pack::key_name(m.surface)));
            continue;
        };
        let (shape, material, template) =
            match read(&source.join(&m.file)).and_then(|b| read_model(&b)) {
                Ok(x) => x,
                Err(e) => {
                    say(e);
                    continue;
                }
            };
        let surface = fit::Surface::new(layouts.iter().map(|l| &l.1).collect());
        surface.problems(&shape).into_iter().for_each(&mut say);
        let t = &m.textures;
        let named = [&t.colour, &t.normal, &t.gloss]
            .iter()
            .any(|k| !k.is_empty());
        if material.is_none() && named {
            say("\"textures\" are named, and the model has no material".into());
        }
        if !m.game_uvs && (t.colour.is_empty() || t.normal.is_empty() || t.gloss.is_empty()) {
            say("name the surface's colour, normal and gloss textures: with new UVs the game's own no longer fit. (\"game_uvs\": true if the model keeps the game's UVs)".into());
        }
        let baked = match material.filter(|_| named).map(|x| bake(&x)).transpose() {
            Ok(b) => b,
            Err(e) => {
                say(e);
                None
            }
        };
        for k in [&t.colour, &t.normal, &t.gloss].into_iter().flatten() {
            if !textures_named.insert(k) {
                say(format!(
                    "texture {k} is named twice: put the models on one texture, and name it once"
                ));
            }
        }
        game_mesh |= template || surface.copied(&shape) > COPIED;
        ready.push((m, layouts, surface, shape, baked));
    }
    if !problems.is_empty() {
        return Err(format!(
            "{} to fix, nothing written:\n  {}",
            problems.len(),
            problems.join("\n  ")
        ));
    }
    let (meshes, textures) = (out.join("mesh-pack"), out.join("texture-pack"));
    pack::init(&meshes)?;
    let (mut names, mut rows) = (BTreeSet::new(), BTreeMap::new());
    for (m, layouts, surface, mut shape, baked) in ready {
        let full = std::mem::take(&mut shape.indices);
        let mut counts = Vec::new();
        for level in 0..=LEVELS.len() {
            shape.indices.clone_from(&full);
            if level > 0 {
                let Some(i) = fit::coarser(&shape, LEVELS[level - 1]) else {
                    break;
                };
                shape.indices = i;
            }
            let dir = if level == 0 {
                meshes.clone()
            } else {
                out.join("levels").join(level.to_string())
            };
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            for ((key, old, extras), mut new) in layouts.iter().zip(surface.encode(&shape)) {
                new.optimize_order();
                let mut extras = extras.clone();
                extras["edited"] = json!({ "from": "model-pack", "pack": man.name, "author": man.author, "licence": man.licence });
                let key = pack::key_name(*key);
                let p = dir.join(format!("{key}.glb"));
                std::fs::write(&p, glb::write(&new, &old.semantics(), &key, extras))
                    .map_err(|e| format!("{}: {e}", p.display()))?;
                names.insert(
                    old.attrs
                        .iter()
                        .map(u8::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                );
            }
            counts.push((shape.indices.len() / 3).to_string());
        }
        if let Some(b) = &baked {
            write_textures(&textures, &m.textures, b, &mut rows)?;
        }
        println!(
            "{} -> surface {}: {} layouts, {} vertices, {} triangles, {}",
            m.file,
            pack::key_name(m.surface),
            layouts.len(),
            shape.positions.len(),
            counts.join(" / "),
            if shape.skin.is_some() {
                "its own weights"
            } else {
                "the game's weights where it has bones"
            },
        );
    }
    let write = |p: PathBuf, text: String| {
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))
    };
    let names: Vec<String> = names.into_iter().collect();
    write(
        meshes.join("pack.txt"),
        format!(
            "{}layouts {}\nskinned 1\n",
            pack::manifest(),
            names.join(" ")
        ),
    )?;
    if !rows.is_empty() {
        write(textures.join("materials.txt"), matpack::manifest())?;
        let table: Vec<String> = rows.iter().map(|(k, m)| matpack::row(k, m)).collect();
        write(
            textures.join("materials.tsv"),
            format!("{}\n{}\n", matpack::HEADER, table.join("\n")),
        )?;
    }
    let share = json!({
        "format": 1,
        "name": man.name,
        "author": man.author,
        "licence": man.licence,
        "surfaces": man.models.iter().map(|m| pack::key_name(m.surface)).collect::<Vec<_>>(),
        "contains_game_meshes": game_mesh,
    });
    write(out.join("model-pack.json"), format!("{share:#}\n"))?;
    println!(
        "{} by {} ({}): {}",
        man.name,
        man.author,
        man.licence,
        out.display()
    );
    if game_mesh {
        println!("it holds the game's own mesh, or points copied from it: keep it to yourself");
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // whole numbers put in and read back
mod tests {
    use super::*;
    use crate::gltf::Shape;

    /// A box from `lo` to `hi`, each side its own four corners, with a UV square a side.
    fn block(lo: [f32; 3], hi: [f32; 3]) -> Shape {
        let mut s = Shape::default();
        for axis in 0..3 {
            for up in [false, true] {
                let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
                let base = s.positions.len() as u32;
                for (x, y) in [(0, 0), (1, 0), (1, 1), (0, 1)] {
                    let mut p = lo;
                    p[axis] = if up { hi[axis] } else { lo[axis] };
                    p[a] = [lo[a], hi[a]][x];
                    p[b] = [lo[b], hi[b]][y];
                    let mut n = [0.0; 3];
                    n[axis] = if up { 1.0 } else { -1.0 };
                    s.positions.push(p);
                    s.normals.push(n);
                    s.uvs.push([x as f32, y as f32]);
                }
                let q = if up {
                    [0, 1, 2, 0, 2, 3]
                } else {
                    [0, 2, 1, 0, 3, 2]
                };
                s.indices.extend(q.map(|i| i + base));
            }
        }
        s
    }

    /// A made-up game surface: a bar along x, its left end on bone 4 and its right on bone 7,
    /// in the layouts a game draws: position, bones, weights, normal, tangent (its sign in the
    /// position's w) and texture coordinate; and the same without the last three, for depth.
    fn surface() -> [Mesh; 2] {
        let s = block([-1000.0, -100.0, -100.0], [1000.0, 100.0, 100.0]);
        let row = |v: usize| {
            let (p, n) = (s.positions[v], s.normals[v]);
            let axis = n.iter().position(|x| x.abs() > 0.5).unwrap_or(0);
            let mut t = [0.0, 0.0, 0.0, 1.0];
            t[(axis + 1) % 3] = 1.0;
            // u, v and the normal: right-handed on the upper sides, mirrored on the lower.
            let hand = if n[axis] > 0.0 { 128.0 } else { -128.0 };
            let bone = if p[0] < 0.0 { 4.0 } else { 7.0 };
            [
                [p[0], p[1], p[2], hand],
                [bone, 0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0, 0.0],
                [n[0], n[1], n[2], 1.0],
                t,
                [s.uvs[v][0], s.uvs[v][1], 0.0, 1.0],
            ]
        };
        // Weights look like weights only when some vertex has two bones: the middle of one side.
        let mut full: Vec<[f32; 4]> = (0..s.positions.len()).flat_map(row).collect();
        full[1] = [4.0, 7.0, 0.0, 0.0];
        full[2] = [0.5, 0.5, 0.0, 0.0];
        let depth = full
            .as_chunks::<6>()
            .0
            .iter()
            .flat_map(|r| [r[0], r[1], r[2]])
            .collect();
        [
            Mesh {
                attrs: vec![0, 1, 2, 4, 5, 8],
                verts: full,
                indices: s.indices.clone(),
            },
            Mesh {
                attrs: vec![0, 1, 2],
                verts: depth,
                indices: s.indices,
            },
        ]
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("model-pack-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("dump")).unwrap();
        std::fs::create_dir_all(d.join("src")).unwrap();
        for m in surface() {
            let e = pack::dump_extras(&m, m.key(), "skinned", 1, Some(1));
            std::fs::write(
                d.join("dump")
                    .join(format!("{}.glb", pack::key_name(m.key()))),
                glb::write(&m, &m.semantics(), "bar", e),
            )
            .unwrap();
        }
        d
    }

    const KEYS: [&str; 4] = [
        "0123456789abcdef-8x8-86",
        "1123456789abcdef-8x8-88",
        "2123456789abcdef-8x8-86",
        "3123456789abcdef-4x4-86",
    ];

    fn manifest(d: &Path, surface: u64) {
        let j = json!({
            "format": 1, "name": "Test bar", "author": "Tester", "licence": "CC0-1.0",
            "models": [{ "file": "bar.glb", "surface": pack::key_name(surface),
                "textures": { "colour": [KEYS[0], KEYS[3]], "normal": KEYS[1], "gloss": KEYS[2] } }],
        });
        std::fs::write(d.join("src/model-pack.json"), j.to_string()).unwrap();
    }

    /// Red paint at half metal, with a roughness map of two halves.
    fn material() -> (Value, Vec<u8>) {
        let mut png = Vec::new();
        let mut e = png::Encoder::new(&mut png, 8, 8);
        e.set_color(png::ColorType::Rgb);
        let mut w = e.write_header().unwrap();
        let px: Vec<u8> = (0..64)
            .flat_map(|i| [0, if i % 8 < 4 { 51 } else { 204 }, 255])
            .collect();
        w.write_image_data(&px).unwrap();
        drop(w);
        let m = json!({
            "pbrMetallicRoughness": { "baseColorFactor": [1.0, 0.0, 0.0, 1.0], "metallicFactor": 0.5, "metallicRoughnessTexture": { "index": 0 } },
            "emissiveFactor": [0.0, 0.0, 0.25],
        });
        (m, png)
    }

    /// The artist's bar: another shape altogether, in three pieces along x.
    fn model() -> Shape {
        let mut s = block([-900.0, -90.0, -110.0], [-300.0, 90.0, 110.0]);
        for (lo, hi) in [(-300.0, 300.0), (300.0, 900.0)] {
            let b = block([lo, -60.0, -60.0], [hi, 60.0, 60.0]);
            let base = s.positions.len() as u32;
            s.positions.extend(b.positions);
            s.normals.extend(b.normals);
            s.uvs.extend(b.uvs);
            s.indices.extend(b.indices.iter().map(|i| i + base));
        }
        s
    }

    fn put(d: &Path, s: &Shape) {
        let (m, png) = material();
        std::fs::write(
            d.join("src/bar.glb"),
            gltf::write(s, "bar", false, Some(m), &[png]),
        )
        .unwrap();
    }

    fn built(d: &Path) -> Vec<Mesh> {
        surface()
            .iter()
            .map(|m| {
                let p = d
                    .join("out/mesh-pack")
                    .join(format!("{}.glb", pack::key_name(m.key())));
                pack::read_dump(&glb::read(&std::fs::read(p).unwrap()).unwrap()).unwrap()
            })
            .collect()
    }

    #[test]
    fn a_new_shape_takes_the_surface_in_every_layout_with_the_games_bones() {
        let d = folder("whole");
        manifest(&d, subdiv::surface_key(&surface()[0]));
        put(&d, &model());
        build(&d.join("src"), &d.join("dump"), &d.join("out")).unwrap();
        let [full, depth] = &built(&d)[..] else {
            panic!()
        };
        let corners = |m: &Mesh| {
            m.indices
                .iter()
                .map(|&i| m.get(i as usize, 0).map(f32::to_bits))
                .collect::<Vec<_>>()
        };
        assert_eq!(corners(full), corners(depth), "the passes meet");
        for v in 0..full.vertex_count() {
            let (p, b, w) = (full.get(v, 0), full.get(v, 1), full.get(v, 2));
            assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-4);
            let on = |bone: f32| (0..4).filter(|&k| b[k] == bone).map(|k| w[k]).sum::<f32>();
            // The bar's ends follow their own bones; its middle blends.
            if p[0] == -900.0 {
                assert!(on(4.0) > 0.85, "{p:?} {b:?} {w:?}");
            }
            if p[0] == 900.0 {
                assert!(on(7.0) > 0.85, "{p:?} {b:?} {w:?}");
            }
            // Tangents along u, and the handedness the game keeps in w.
            let (n, t) = (full.get(v, 3), full.get(v, 4));
            let axis = (0..3).find(|&k| n[k].abs() > 0.5).unwrap();
            assert!(t[(axis + 1) % 3] > 0.99, "{n:?} {t:?}");
            assert_eq!(p[3], if n[axis] > 0.0 { 128.0 } else { -128.0 });
        }
        // Its material, under the game's texture keys.
        let t = d.join("out/texture-pack");
        for f in [
            format!("{}.dds", KEYS[0]),
            format!("{}.r.dds", KEYS[0]),
            format!("{}.n.dds", KEYS[0]),
            format!("{}.e.dds", KEYS[0]),
            format!("{}.dds", KEYS[1]),
            format!("{}.dds", KEYS[2]),
            format!("{}.r.dds", KEYS[3]),
        ] {
            assert!(t.join(&f).is_file(), "{f}");
        }
        let (k, m) = std::fs::read_to_string(t.join("materials.tsv"))
            .unwrap()
            .lines()
            .find_map(matpack::parse_row)
            .unwrap();
        assert_eq!(k, KEYS[0]);
        assert!(
            (m.roughness - 0.5).abs() < 0.01 && (m.metal - 0.5).abs() < 0.01,
            "{m:?}"
        );
        let j: Value =
            serde_json::from_slice(&std::fs::read(d.join("out/model-pack.json")).unwrap()).unwrap();
        assert_eq!(
            (&j["author"], &j["licence"], &j["contains_game_meshes"]),
            (&json!("Tester"), &json!("CC0-1.0"), &json!(false))
        );
        let checked = pack::check(&d.join("out/mesh-pack")).unwrap();
        assert_eq!(checked.errors, [""; 0]);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_models_own_weights_are_kept() {
        let d = folder("weights");
        manifest(&d, subdiv::surface_key(&surface()[0]));
        let mut s = model();
        // The wrong way round on purpose, so they can't be the borrowed ones.
        s.skin = Some(
            s.positions
                .iter()
                .map(|p| {
                    (
                        [if p[0] < 0.0 { 7 } else { 4 }, 0, 0, 0],
                        [1.0, 0.0, 0.0, 0.0],
                    )
                })
                .collect(),
        );
        put(&d, &s);
        build(&d.join("src"), &d.join("dump"), &d.join("out")).unwrap();
        let m = &built(&d)[0];
        assert!(
            (0..m.vertex_count())
                .all(|v| m.get(v, 1)[0] == if m.get(v, 0)[0] < 0.0 { 7.0 } else { 4.0 })
        );
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn mismatches_say_what_to_fix_and_write_nothing() {
        let d = folder("bad");
        let key = subdiv::surface_key(&surface()[0]);
        let fails = |s: &Shape| {
            put(&d, s);
            let e = build(&d.join("src"), &d.join("dump"), &d.join("out")).unwrap_err();
            assert!(!d.join("out").exists());
            e
        };
        manifest(&d, key);
        let mut small = model();
        small
            .positions
            .iter_mut()
            .flatten()
            .for_each(|x| *x /= 100.0);
        assert!(
            fails(&small).contains("scale: it is 0.009 times"),
            "{}",
            fails(&small)
        );
        let mut far = model();
        far.positions.iter_mut().for_each(|p| p[1] += 5000.0);
        assert!(fails(&far).contains("place:"));
        let mut rig = model();
        rig.skin = Some(vec![
            ([9, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]);
            rig.positions.len()
        ]);
        assert!(fails(&rig).contains("rig: bones 9 aren't this surface's (it has 4, 7)"));
        let mut bare = model();
        bare.uvs.clear();
        assert!(fails(&bare).contains("no UV map"));
        manifest(&d, 0x1234);
        assert!(fails(&model()).contains("surface 0000000000001234 isn't in this mesh dump"));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_template_comes_back_with_its_bones_and_is_marked_as_the_games() {
        let d = folder("template");
        let key = subdiv::surface_key(&surface()[0]);
        template(
            &d.join("dump"),
            &pack::key_name(key),
            &d.join("src/bar.glb"),
        )
        .unwrap();
        let (s, _, marked) = read_model(&std::fs::read(d.join("src/bar.glb")).unwrap()).unwrap();
        assert!(marked);
        let bones: BTreeSet<u16> = s
            .skin
            .as_ref()
            .unwrap()
            .iter()
            .flat_map(|(b, w)| (0..4).filter(|&k| w[k] > 0.0).map(|k| b[k]))
            .collect();
        assert_eq!(bones, BTreeSet::from([4, 7]));
        let own = surface();
        let game = fit::Surface::new(own.iter().collect());
        assert_eq!(game.problems(&s), [""; 0]);
        assert!(game.copied(&s) > 0.99 && game.copied(&model()) < COPIED);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_pack_without_an_author_or_licence_is_refused() {
        let j = |x: &str| {
            format!(
                r#"{{"format":1,"name":"a","author":"b",{x}"models":[{{"file":"a.glb","surface":"0123456789abcdef"}}]}}"#
            )
        };
        assert!(Manifest::parse(&j("")).unwrap_err().contains("licence"));
        assert!(Manifest::parse(&j(r#""licence":" ","#)).is_err());
        assert_eq!(
            Manifest::parse(&j(r#""licence":"CC-BY-4.0","#))
                .unwrap()
                .licence,
            "CC-BY-4.0"
        );
        let out = j(r#""licence":"x","#).replace("a.glb", "../a.glb");
        assert!(Manifest::parse(&out).unwrap_err().contains("inside"));
    }

    #[test]
    fn coarser_levels_have_fewer_triangles() {
        // A round bar, fine enough to lose some.
        let mut s = Shape::default();
        let (n, rows) = (48u32, 12u32);
        for r in 0..=rows {
            for i in 0..=n {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                s.positions.push([r as f32, a.cos(), a.sin()]);
            }
        }
        for r in 0..rows {
            for i in 0..n {
                let (a, b) = (r * (n + 1) + i, (r + 1) * (n + 1) + i);
                s.indices.extend([a, b, a + 1, a + 1, b, b + 1]);
            }
        }
        let i = fit::coarser(&s, 0.5).unwrap();
        assert!(i.len() <= s.indices.len() * 6 / 10 && i.len().is_multiple_of(3));
    }
}
