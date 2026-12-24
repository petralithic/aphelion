//! `mesh-pack`: makes and checks a mesh pack folder (crates/engine meshpack.rs).
//!
//! ```text
//! mesh-pack init DIR                 write DIR/pack.txt (format 1, hash rsx-mesh-1) if missing
//! mesh-pack check DIR                check pack.txt, every .glb's name and that it reads
//! mesh-pack smooth DUMP PACK [opts]  every rigid mesh of a dump (APH_MESH_DUMP_DIR),
//!                                    Loop-subdivided, into PACK; every layout of one surface
//!                                    together, with the hard edges of its normals
//!     --levels N      subdivision levels (default 1: four triangles for one)
//!     --hard DEG      faces meeting at more than DEG degrees make a hard edge, kept as a
//!                     crease (default 40); so are edges where the game's normals are split
//!     --angle         hard edges by angle alone, not also from the normals
//!     --unpin         let Loop move the original vertices (default: they stay put, only
//!                     the new points move)
//!     --min-tris N    skip meshes with fewer triangles (default 8)
//!     --max-tris N    skip meshes with more triangles (default 20000)
//!     --key HEX       only this mesh (repeatable)
//!     --normals       recompute normals from the new surface (default: the game's,
//!                     interpolated)
//!     --adaptive DEG  split only edges whose faces bend past DEG degrees (and aren't hard):
//!                     curved outlines get the new points, flat and boxy parts keep theirs
//!     --bevel F       bevel the hard edges first, F of the mesh's diagonal wide: a narrow
//!                     chamfer whose normals turn from face to face (rigid meshes only)
//!     --skinned       also skinned meshes (characters, weapons in hand); new points between
//!                     bones follow one end's bones, and the pack says `skinned 1`
//!     --only-skinned  skinned meshes only (heroes at their own level count, in a pack of
//!                     their own)
//! mesh-pack export DUMP OUT [--min-tris N] [--max-tris N]
//!                                    every rigid mesh of a dump as a .glb for Blender (positions,
//!                                    normals, texture coordinates; the key in the node's extras)
//! mesh-pack import SRC DUMP PACK     edited .glb files (export's, through Blender) into PACK, each
//!                                    checked against its dumped original and stored in its layout
//! mesh-pack virtual DUMP PACK [--rebuild LIST] [--min-tris N] [--max-tris N] [--key HEX]...
//!                                    every rigid mesh of a dump virtualized (cluster LOD
//!                                    hierarchy, ray-tracing proxy) into PACK; the surfaces LIST
//!                                    names rebuilt with real relief first. LIST: one line a
//!                                    surface, `SURFACE [ground] [size=WxH] [height=FILE]
//!                                    [normal=FILE] [texture=KEY]`: ground only rises; size is the
//!                                    (4x) texture's; height is an authored height (grey PNG, or
//!                                    a .height file), normal a tangent-space normal map (PNG)
//!                                    to derive one from (authored first); texture is its key in
//!                                    the texture pack
//!     --textures DIR  the texture pack: KEY.h.png there is the height of a line with
//!                     texture=KEY and no height=; DIR/dense.txt lists those keys
//!     --texel-edge N  subdivide to about N texels an edge (default 4)
//!     --max-levels N  at most N levels (default 4)
//!     --relief N      the height's peak in texels (default 6)
//!     --detail F      the detail layer, a fraction of the mesh's diagonal (default 0.006)
//!     --cap F         the largest move, a fraction of the diagonal (default 0.015)
//! mesh-pack merge DST SRC SRC...     one pack of several in DST (new or empty), a later SRC
//!                                    winning a key both hold: shards cloned, index and surfaces
//!                                    joined, every pack.txt line kept, each SRC's smoothing in
//!                                    smooth.txt for its surfaces, the lists (scatter, wind, fur,
//!                                    exclude, ...) joined
//! mesh-pack lean DST SRC [opts]      SRC with its skinned surfaces smoothed only where it shows:
//!                                    a surface whose faces meet at soft angles (a curved, coarse
//!                                    outline) keeps its held versions' place to smoothing on
//!                                    demand at --levels; the others (flat, boxy or already dense)
//!                                    are drawn as the game's (exclude.txt)
//!     --levels N      levels for the surfaces kept (default 1)
//!     --soft DEG      faces meeting at more than DEG degrees (and less than the pack's hard
//!                     angle) make a soft edge (default 12)
//!     --min-share F   a surface is smoothed when at least F of its inner edges are soft
//!                     (default 0.2)
//! ```
//!
//! Blender is for editing meshes by hand (export, edit, import); the pack's smoothing is
//! `smooth`, here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use perihelion_mesh::dense::Rebuild;
use perihelion_mesh::displace::{Height, height_from_normals};
use perihelion_mesh::pack::{self, Filter, RebuildSurface, Report};
use perihelion_mesh::subdiv::Options;
use perihelion_mesh::{Mesh, glb};
use serde_json::json;

const USAGE: &str = "\
mesh-pack init DIR                 write DIR/pack.txt (format 1, hash rsx-mesh-1) if missing
mesh-pack check DIR                check pack.txt, that every file is <16 hex digits>.glb and reads
mesh-pack smooth DUMP PACK [--levels N] [--hard DEG] [--angle] [--unpin] [--min-tris N] [--max-tris N] [--key HEX]... [--normals] [--adaptive DEG] [--bevel F] [--skinned] [--only-skinned]
                                   every rigid mesh of a dump (APH_MESH_DUMP_DIR), Loop-subdivided
                                   (original vertices, hard edges, UV seams and open edges kept;
                                   every layout of a surface alike), into PACK
mesh-pack export DUMP OUT [--min-tris N] [--max-tris N]
                                   every rigid mesh of a dump as a .glb for Blender
mesh-pack import SRC DUMP PACK     edited .glb files from Blender into PACK, checked against the dump
                                   (a model of your own, with new triangles, UVs or textures: model-pack)
mesh-pack virtual DUMP PACK [--rebuild LIST] [--textures DIR] [--texel-edge N] [--max-levels N] [--relief N] [--detail F] [--cap F] [--min-tris N] [--max-tris N] [--key HEX]...
                                   every rigid mesh of a dump virtualized into PACK, LIST's surfaces
                                   rebuilt with relief first (`SURFACE [ground] [size=WxH] [height=F] [normal=F]`)
mesh-pack merge DST SRC SRC...     one pack of several in DST (new or empty), a later SRC winning a
                                   key both hold; every pack.txt line and list kept";

fn print(r: &Report, what: &str) -> ExitCode {
    for w in &r.warnings {
        println!("warning: {w}");
    }
    for e in &r.errors {
        println!("error: {e}");
    }
    println!(
        "{} {what}, {} skipped, {} errors, {} warnings",
        r.meshes,
        r.skipped,
        r.errors.len(),
        r.warnings.len()
    );
    if r.errors.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn smooth(args: &[String]) -> Result<ExitCode, String> {
    let [src, dst, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let mut o = Options::default();
    let mut f = Filter {
        min_tris: 8,
        max_tris: 20_000,
        ..Filter::default()
    };
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--levels" => o.levels = val()?.parse().map_err(|_| "--levels N")?,
            "--hard" => {
                let deg: f32 = val()?.parse().map_err(|_| "--hard DEG")?;
                o.hard_dot = deg.to_radians().cos();
            }
            "--angle" => o.normal_creases = false,
            "--unpin" => o.pin = false,
            "--normals" => o.recompute_normals = true,
            "--adaptive" => {
                let deg: f32 = val()?.parse().map_err(|_| "--adaptive DEG")?;
                o.adaptive = Some(deg.to_radians().cos());
            }
            "--bevel" => o.bevel = Some(val()?.parse().map_err(|_| "--bevel F")?),
            "--skinned" => f.skinned = true,
            "--only-skinned" => f.only_skinned = true,
            "--min-tris" => f.min_tris = val()?.parse().map_err(|_| "--min-tris N")?,
            "--max-tris" => f.max_tris = val()?.parse().map_err(|_| "--max-tris N")?,
            "--key" => f
                .keys
                .push(pack::parse_key(&val()?).ok_or("--key: 16 hex digits")?),
            _ => return Err(format!("unknown option {a}\n{USAGE}")),
        }
    }
    let r = pack::smooth_dump(Path::new(src), Path::new(dst), &o, &f)?;
    Ok(print(&r, "meshes smoothed"))
}

/// A PNG as `(width, height, RGBA floats in 0..1)`.
fn png_rgba(path: &str) -> Result<(usize, usize, Vec<[f32; 4]>), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(file));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().map_err(|e| format!("{path}: {e}"))?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("image too large")?];
    let info = r.next_frame(&mut buf).map_err(|e| format!("{path}: {e}"))?;
    let ch = info.color_type.samples();
    let px = buf[..info.buffer_size()]
        .chunks_exact(ch)
        .map(|p| {
            let c = |i: usize| f32::from(p[i]) / 255.0;
            // Grey (and grey+alpha) repeats its one value for red, green and blue.
            match ch {
                1 => [c(0), c(0), c(0), 1.0],
                2 => [c(0), c(0), c(0), c(1)],
                3 => [c(0), c(1), c(2), 1.0],
                _ => [c(0), c(1), c(2), c(3)],
            }
        })
        .collect();
    Ok((info.width as usize, info.height as usize, px))
}

/// An authored height: a grey PNG (0.5 the surface) or a `.height` file.
fn read_height(path: &str) -> Result<Height, String> {
    if Path::new(path)
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("height"))
    {
        let b = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        return Height::from_bytes(&b).ok_or_else(|| format!("{path}: not a .height file"));
    }
    let (w, h, px) = png_rgba(path)?;
    Ok(Height {
        w,
        h,
        data: px.iter().map(|p| p[0].mul_add(2.0, -1.0)).collect(),
    })
}

/// `--rebuild`'s list.
/// A `--rebuild` line: the surface, how to rebuild it, its texture size when given, and its
/// texture's key in the texture pack (`texture=KEY`) when given.
type ListEntry = (u64, RebuildSurface, Option<[u32; 2]>, Option<String>);

fn read_rebuild_list(path: &str, textures: Option<&Path>) -> Result<Vec<ListEntry>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        let mut w = line.split_whitespace();
        let Some(first) = w.next() else { continue };
        let at = |e: &str| format!("{path}:{}: {e}", n + 1);
        let surface = pack::parse_key(first).ok_or_else(|| at("a surface is 16 hex digits"))?;
        let mut s = RebuildSurface {
            ground: false,
            height: None,
        };
        let (mut size, mut normal, mut texture) = (None, None, None);
        for opt in w {
            match opt.split_once('=') {
                None if opt == "ground" => s.ground = true,
                Some(("size", v)) => {
                    let (a, b) = v.split_once('x').ok_or_else(|| at("size=WxH"))?;
                    size = Some([
                        a.parse().map_err(|_| at("size=WxH"))?,
                        b.parse().map_err(|_| at("size=WxH"))?,
                    ]);
                }
                Some(("height", v)) => s.height = Some(read_height(v).map_err(|e| at(&e))?),
                Some(("normal", v)) => normal = Some(v.to_string()),
                Some(("texture", v)) => texture = Some(v.to_string()),
                _ => return Err(at(&format!("unknown {opt}"))),
            }
        }
        // The texture pack's authored height (`KEY.h.png`, 0.5 the surface) before one
        // derived from the normal map.
        if s.height.is_none()
            && let (Some(dir), Some(t)) = (textures, &texture)
            && let h = dir.join(format!("{t}.h.png"))
            && h.exists()
        {
            s.height = Some(read_height(&h.to_string_lossy()).map_err(|e| at(&e))?);
        }
        if s.height.is_none()
            && let Some(nm) = normal
        {
            let (w, h, px) = png_rgba(&nm).map_err(|e| at(&e))?;
            let n: Vec<[f32; 3]> = px
                .iter()
                .map(|p| [p[0], p[1], p[2]].map(|c| c.mul_add(2.0, -1.0)))
                .collect();
            s.height = Some(height_from_normals(w, h, &n, false));
        }
        out.push((surface, s, size, texture));
    }
    Ok(out)
}

fn virtualize(args: &[String]) -> Result<ExitCode, String> {
    let [src, dst, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let mut o = Rebuild::default();
    let mut f = Filter {
        min_tris: 8,
        max_tris: 0,
        ..Filter::default()
    };
    let (mut list, mut textures) = (None, None);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or(format!("{a} needs a value"));
        let num = |v: String, what: &str| v.parse::<f32>().map_err(|_| format!("{a} {what}"));
        match a.as_str() {
            "--rebuild" => list = Some(val()?),
            "--textures" => textures = Some(PathBuf::from(val()?)),
            "--texel-edge" => o.texel_edge = num(val()?, "N")?,
            "--max-levels" => o.max_levels = val()?.parse().map_err(|_| "--max-levels N")?,
            "--relief" => o.relief = num(val()?, "N")?,
            "--detail" => o.detail = num(val()?, "F")?,
            "--cap" => o.cap = num(val()?, "F")?,
            "--min-tris" => f.min_tris = val()?.parse().map_err(|_| "--min-tris N")?,
            "--max-tris" => f.max_tris = val()?.parse().map_err(|_| "--max-tris N")?,
            "--key" => f
                .keys
                .push(pack::parse_key(&val()?).ok_or("--key: 16 hex digits")?),
            _ => return Err(format!("unknown option {a}\n{USAGE}")),
        }
    }
    let entries = list
        .as_deref()
        .map(|l| read_rebuild_list(l, textures.as_deref()))
        .transpose()?
        .unwrap_or_default();
    // One texture size a run: the list's sizes must agree (the usual case: one level's 4x pack).
    let sizes: std::collections::BTreeSet<[u32; 2]> = entries.iter().filter_map(|e| e.2).collect();
    if sizes.len() > 1 {
        return Err("--rebuild: one texture size a run (split the list by size=)".into());
    }
    if let Some(&s) = sizes.first() {
        o.texture = s;
    }
    let dense: std::collections::BTreeSet<String> = entries
        .iter()
        .filter(|e| e.1.height.is_some())
        .filter_map(|e| e.3.clone())
        .collect();
    let rebuild: HashMap<u64, RebuildSurface> =
        entries.into_iter().map(|(k, s, _, _)| (k, s)).collect();
    let r = pack::virtual_dump(Path::new(src), Path::new(dst), &rebuild, &o, &f)?;
    // The textures of surfaces rebuilt with a height, for the texture pack to weaken their normal maps
    // (the relief is in the mesh now).
    if let Some(dir) = &textures
        && !dense.is_empty()
    {
        let text: String = dense.iter().map(|k| format!("{k}\n")).collect();
        let at = dir.join("dense.txt");
        std::fs::write(&at, text).map_err(|e| format!("{}: {e}", at.display()))?;
        println!("{} textures listed in {}", dense.len(), at.display());
    }
    Ok(print(&r, "meshes virtualized"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("init") if args.len() == 2 => pack::init(Path::new(&args[1])).map(|w| {
            println!(
                "{} {}",
                Path::new(&args[1]).join("pack.txt").display(),
                if w { "written" } else { "is already there" }
            );
            ExitCode::SUCCESS
        }),
        Some("check") if args.len() == 2 => {
            pack::check(Path::new(&args[1])).map(|r| print(&r, "meshes"))
        }
        Some("smooth") => smooth(&args[1..]),
        Some("export") => export(&args[1..]),
        Some("import") => import(&args[1..]),
        Some("virtual") => virtualize(&args[1..]),
        Some("merge") => merge(&args[1..]),
        Some("lean") => lean(&args[1..]),
        Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => Err(USAGE.into()),
    };
    r.unwrap_or_else(|e| {
        eprintln!("mesh-pack: {e}");
        ExitCode::from(2)
    })
}

/// A Blender-friendly `.glb` of `m`: positions, unit normals and texture coordinates (when
/// the layout has them) and triangles, with the key and layout in the node's extras (Blender
/// keeps them as the object's custom properties and writes them back on export).
fn blender_glb(m: &Mesh, key: u64, layout: &str) -> Vec<u8> {
    let sem = m.semantics();
    let n = m.vertex_count();
    let mut bin: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut attrs = serde_json::Map::new();
    let mut push = |bin: &mut Vec<u8>, data: &[f32], comps: usize, kind: &str, name: &str| {
        let off = bin.len();
        for v in data {
            bin.extend_from_slice(&v.to_le_bytes());
        }
        let mut min = vec![f32::MAX; comps];
        let mut max = vec![f32::MIN; comps];
        for c in data.chunks(comps) {
            for k in 0..comps {
                min[k] = min[k].min(c[k]);
                max[k] = max[k].max(c[k]);
            }
        }
        views.push(json!({ "buffer": 0, "byteOffset": off, "byteLength": data.len() * 4, "target": 34962 }));
        accessors.push(json!({
            "bufferView": views.len() - 1, "componentType": 5126, "count": n, "type": kind,
            "min": min, "max": max
        }));
        attrs.insert(name.into(), json!(accessors.len() - 1));
    };
    let pos: Vec<f32> = (0..n)
        .flat_map(|v| m.get(v, sem.position)[..3].to_vec())
        .collect();
    push(&mut bin, &pos, 3, "VEC3", "POSITION");
    if let Some(s) = sem.normal {
        let nrm: Vec<f32> = (0..n)
            .flat_map(|v| {
                let [x, y, z, _] = m.get(v, s);
                let l = (x * x + y * y + z * z).sqrt();
                if l > 0.0 {
                    [x / l, y / l, z / l]
                } else {
                    [0.0, 0.0, 1.0]
                }
            })
            .collect();
        push(&mut bin, &nrm, 3, "VEC3", "NORMAL");
    }
    if let Some(s) = sem.texcoord {
        let uv: Vec<f32> = (0..n).flat_map(|v| m.get(v, s)[..2].to_vec()).collect();
        push(&mut bin, &uv, 2, "VEC2", "TEXCOORD_0");
    }
    let off = bin.len();
    for i in &m.indices {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    views.push(json!({ "buffer": 0, "byteOffset": off, "byteLength": m.indices.len() * 4, "target": 34963 }));
    accessors.push(json!({
        "bufferView": views.len() - 1, "componentType": 5125, "count": m.indices.len(), "type": "SCALAR"
    }));
    let name = pack::key_name(key);
    let doc = json!({
        "asset": { "version": "2.0", "generator": "mesh-pack export" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "mesh": 0, "name": name, "extras": { "perihelion_key": name, "perihelion_layout": layout } }],
        "meshes": [{ "name": name, "primitives": [{ "attributes": attrs, "indices": accessors.len() - 1, "mode": 4 }] }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": views,
        "accessors": accessors,
    });
    let mut js = serde_json::to_vec(&doc).unwrap_or_default();
    while !js.len().is_multiple_of(4) {
        js.push(b' ');
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let total = 12 + 8 + js.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(js.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&js);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    out
}

/// The `.glb` files of `dir`, sorted.
fn glb_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("glb")))
        .collect();
    v.sort();
    Ok(v)
}

/// A dump's mesh, its extras and its key.
fn read_dump(p: &Path) -> Result<(Mesh, serde_json::Value), String> {
    let g = std::fs::read(p)
        .map_err(|e| e.to_string())
        .and_then(|b| glb::read(&b))?;
    let m = pack::mesh_of_dump(&g).ok_or("not a dump (no layout or raw attributes)")?;
    Ok((m, g.extras.unwrap_or_else(|| json!({}))))
}

fn layout_of(attrs: &[u8]) -> String {
    attrs
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// `export DUMP OUT`: each rigid mesh of a dump as a Blender-friendly `.glb`.
fn export(args: &[String]) -> Result<ExitCode, String> {
    let [src, dst, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let (mut min_tris, mut max_tris) = (8usize, 20_000usize);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let v = it.next().ok_or(format!("{a} needs a value"))?;
        match a.as_str() {
            "--min-tris" => min_tris = v.parse().map_err(|_| "--min-tris N")?,
            "--max-tris" => max_tris = v.parse().map_err(|_| "--max-tris N")?,
            _ => return Err(format!("unknown option {a}\n{USAGE}")),
        }
    }
    let dst = Path::new(dst);
    std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    let mut r = Report::default();
    for p in glb_files(Path::new(src))? {
        let name = p
            .file_name()
            .map_or_default(|n| n.to_string_lossy().into_owned());
        let Some(key) = p
            .file_stem()
            .and_then(|s| pack::parse_key(&s.to_string_lossy()))
        else {
            continue;
        };
        let (m, extras) = match read_dump(&p) {
            Ok(x) => x,
            Err(e) => {
                r.errors.push(format!("{name}: {e}"));
                continue;
            }
        };
        let t = m.triangle_count();
        if extras.get("class").and_then(serde_json::Value::as_str) != Some("rigid")
            || t < min_tris
            || t > max_tris
        {
            r.skipped += 1;
            continue;
        }
        let out = dst.join(&name);
        if let Err(e) = std::fs::write(&out, blender_glb(&m, key, &layout_of(&m.attrs))) {
            r.errors.push(format!("{}: {e}", out.display()));
            continue;
        }
        r.meshes += 1;
    }
    Ok(print(&r, "meshes exported"))
}

/// The key a `.glb` names: its node's `perihelion_key` extra, else its file name.
fn key_of(bytes: &[u8], p: &Path) -> Option<u64> {
    let len = bytes
        .get(12..16)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)?;
    let doc: serde_json::Value = serde_json::from_slice(bytes.get(20..20 + len)?).ok()?;
    doc["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|n| {
            n["extras"]["perihelion_key"]
                .as_str()
                .and_then(pack::parse_key)
        })
        .or_else(|| {
            p.file_stem()
                .and_then(|s| pack::parse_key(&s.to_string_lossy()))
        })
}

/// `import SRC DUMP PACK`: edited `.glb` files (from `export`, through Blender) into a pack,
/// each checked against its dumped original and stored in the original's layout.
fn import(args: &[String]) -> Result<ExitCode, String> {
    let [src, dump, dst] = args else {
        return Err(USAGE.into());
    };
    let (dump, dst) = (Path::new(dump), Path::new(dst));
    pack::init(dst)?;
    let fresh = glb_files(dst)?.is_empty();
    let mut layouts = std::collections::BTreeSet::new();
    let mut r = Report::default();
    let mut unchanged = 0usize;
    for p in glb_files(Path::new(src))? {
        let name = p
            .file_name()
            .map_or_default(|n| n.to_string_lossy().into_owned());
        let res = (|| -> Result<(u16, bool), String> {
            let bytes = std::fs::read(&p).map_err(|e| e.to_string())?;
            let key = key_of(&bytes, &p).ok_or("no perihelion_key and not named by a key")?;
            let g = glb::read(&bytes)?;
            let (orig, extras) = read_dump(&dump.join(format!("{}.glb", pack::key_name(key))))
                .map_err(|e| format!("its dumped original: {e}"))?;
            let sem = orig.semantics();
            if g.positions.is_empty() {
                return Err("no positions".into());
            }
            if sem.normal.is_some() && g.normals.is_none() {
                return Err("no normals, and the original layout has them".into());
            }
            if sem.texcoord.is_some() && g.uvs.is_none() {
                return Err("no texture coordinates, and the original layout has them".into());
            }
            let m = perihelion_mesh::encode::encode(&g, &orig)?;
            if m.attrs != orig.attrs {
                return Err(format!(
                    "layout {} came out as {}",
                    layout_of(&orig.attrs),
                    layout_of(&m.attrs)
                ));
            }
            // The original's indices fit 16 bits (the game's guest index format): keep it so.
            if orig.vertex_count() <= 1 << 16 && m.vertex_count() > 1 << 16 {
                return Err(format!(
                    "{} vertices: over 16-bit indices",
                    m.vertex_count()
                ));
            }
            let mut extras = extras;
            extras["edited"] = json!({ "from": name, "vertices": m.vertex_count(), "triangles": m.triangle_count() });
            let out = dst.join(format!("{}.glb", pack::key_name(key)));
            std::fs::write(&out, glb::write(&m, &sem, &pack::key_name(key), extras))
                .map_err(|e| format!("{}: {e}", out.display()))?;
            Ok((
                m.attrs.iter().fold(0u16, |a, &b| a | 1 << b),
                m.key() == key,
            ))
        })();
        match res {
            Ok((mask, same)) => {
                unchanged += usize::from(same);
                layouts.insert(mask);
                r.meshes += 1;
            }
            Err(e) => r.errors.push(format!("{name}: {e}")),
        }
    }
    if fresh {
        let names: Vec<String> = layouts
            .iter()
            .map(|&m| layout_of(&(0..16u8).filter(|a| m >> a & 1 != 0).collect::<Vec<_>>()))
            .collect();
        std::fs::write(
            dst.join("pack.txt"),
            format!("{}layouts {}\n", pack::manifest(), names.join(" ")),
        )
        .map_err(|e| format!("pack.txt: {e}"))?;
    } else {
        r.warnings
            .push("the pack had meshes already: pack.txt's layouts line left as it was".into());
    }
    println!("{unchanged} came back exactly as dumped (unedited)");
    Ok(print(&r, "meshes imported"))
}

/// The files `merge` writes itself; every other `.txt` of a pack is a list of keys.
const MERGED_FILES: [&str; 4] = ["pack.txt", "index.txt", "surfaces.txt", "smooth.txt"];

fn read_text(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).unwrap_or_default()
}

/// `mesh-pack merge DST SRC...`: one pack of several, a later SRC winning a key both hold.
/// Shards are copied (APFS clones them); `index.txt` and `surfaces.txt` are joined with the
/// shard numbers moved on; `pack.txt` gets every layout and every line any SRC has (the first
/// SRC's `smooth` stays the pack's); each SRC's `smooth` is written for its own surfaces in
/// `smooth.txt`, so on-demand smoothing keeps each surface's levels; the lists (`scatter.txt`,
/// `wind.txt`, `fur.txt`, `exclude.txt`, ...) are joined, a later SRC's line winning, and a key
/// a later SRC holds is dropped from an earlier `exclude.txt`.
#[allow(clippy::too_many_lines)]
fn merge(args: &[String]) -> Result<ExitCode, String> {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt::Write as _;
    let [dst, srcs @ ..] = args else {
        return Err(USAGE.into());
    };
    if srcs.len() < 2 {
        return Err(format!("merge needs two packs or more\n{USAGE}"));
    }
    let dst = Path::new(dst);
    if dst.exists()
        && std::fs::read_dir(dst)
            .map_err(|e| e.to_string())?
            .next()
            .is_some()
    {
        return Err(format!("{}: not empty", dst.display()));
    }
    std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    let srcs: Vec<&Path> = srcs.iter().map(Path::new).collect();
    // Every key or surface each SRC holds, for `exclude.txt`.
    let held: Vec<BTreeSet<u64>> = srcs
        .iter()
        .map(|s| {
            let mut h = BTreeSet::new();
            for l in read_text(s, "index.txt").lines() {
                if let Some(k) = l.split_whitespace().nth(1).and_then(pack::parse_key) {
                    h.insert(k);
                }
            }
            for l in read_text(s, "surfaces.txt").lines() {
                h.extend(l.split_whitespace().filter_map(pack::parse_key));
            }
            h
        })
        .collect();
    let mut next = 0u32;
    // (kind, key) -> the index line, a later SRC's replacing.
    let mut index: BTreeMap<(String, u64), String> = BTreeMap::new();
    let mut surfaces: BTreeMap<u64, u64> = BTreeMap::new();
    let mut smooth_of: BTreeMap<u64, String> = BTreeMap::new();
    let mut lists: BTreeMap<String, BTreeMap<u64, String>> = BTreeMap::new();
    let (mut hash, mut first_smooth) = (None::<String>, None::<String>);
    let mut layouts: Option<BTreeSet<String>> = Some(BTreeSet::new());
    let mut other: Vec<String> = Vec::new();
    for (si, src) in srcs.iter().enumerate() {
        let manifest = std::fs::read_to_string(src.join("pack.txt"))
            .map_err(|e| format!("{}: {e}", src.join("pack.txt").display()))?;
        let mut smooth = None;
        let mut has_layouts = false;
        for line in manifest.lines() {
            let (word, v) = line.split_once(' ').unwrap_or((line, ""));
            match word {
                "format" if v.trim() != "1" => {
                    return Err(format!("{}: format {v}, this merges 1", src.display()));
                }
                "format" | "" => {}
                "hash" => match &hash {
                    Some(h) if h != v.trim() => {
                        return Err(format!("{}: hash {v}, not {h}", src.display()));
                    }
                    _ => hash = Some(v.trim().to_string()),
                },
                "layouts" => {
                    has_layouts = true;
                    if let Some(l) = &mut layouts {
                        l.extend(v.split_whitespace().map(str::to_string));
                    }
                }
                "smooth" => {
                    smooth = Some(v.trim().to_string());
                    first_smooth.get_or_insert_with(|| v.trim().to_string());
                }
                _ => {
                    if !other.iter().any(|o| o.split(' ').next() == Some(word)) {
                        other.push(line.to_string());
                    }
                }
            }
        }
        // A pack without a layouts line takes every layout: so does the merge.
        if !has_layouts {
            layouts = None;
        }
        // Its shards, renumbered after the earlier packs'.
        let mut shard_of: HashMap<u32, u32> = HashMap::new();
        let mut names: Vec<(u32, PathBuf)> = std::fs::read_dir(src)
            .map_err(|e| format!("{}: {e}", src.display()))?
            .filter_map(Result::ok)
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let num = n
                    .strip_prefix("shard-")?
                    .strip_suffix(".bin")?
                    .parse()
                    .ok()?;
                Some((num, e.path()))
            })
            .collect();
        names.sort();
        for (num, p) in names {
            let to = dst.join(format!("shard-{next:03}.bin"));
            std::fs::copy(&p, &to)
                .map_err(|e| format!("{} -> {}: {e}", p.display(), to.display()))?;
            shard_of.insert(num, next);
            next += 1;
        }
        // Loose meshes, older packs' references.
        for e in std::fs::read_dir(src)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
        {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.strip_suffix(".glb").and_then(pack::parse_key).is_some() {
                std::fs::copy(e.path(), dst.join(&n)).map_err(|e| format!("{n}: {e}"))?;
            }
        }
        if src.join("surfaces").is_dir() {
            println!(
                "warning: {}/surfaces/ (old references) not merged",
                src.display()
            );
        }
        for line in read_text(src, "index.txt").lines() {
            let w: Vec<&str> = line.split_whitespace().collect();
            let [kind, k, s, o, n] = w.as_slice() else {
                continue;
            };
            let (Some(key), Some(&s)) = (
                pack::parse_key(k),
                s.parse().ok().and_then(|s| shard_of.get(&s)),
            ) else {
                continue;
            };
            index.insert(
                ((*kind).to_string(), key),
                format!("{kind} {k} {s} {o} {n}"),
            );
        }
        for line in read_text(src, "surfaces.txt").lines() {
            if let Some((k, s)) = line.split_once(' ')
                && let (Some(k), Some(s)) = (pack::parse_key(k), pack::parse_key(s.trim()))
            {
                surfaces.insert(k, s);
                if let Some(o) = &smooth {
                    smooth_of.insert(s, o.clone());
                }
            }
        }
        for line in read_text(src, "smooth.txt").lines() {
            let mut w = line
                .split('#')
                .next()
                .unwrap_or("")
                .splitn(2, char::is_whitespace);
            if let (Some(s), Some(o)) = (w.next().and_then(pack::parse_key), w.next()) {
                smooth_of.insert(s, o.trim().to_string());
            }
        }
        // The lists, a later pack's line for a key replacing an earlier one.
        let later: BTreeSet<u64> = held[si + 1..].iter().flatten().copied().collect();
        for e in std::fs::read_dir(src)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
        {
            let n = e.file_name().to_string_lossy().into_owned();
            if !n.ends_with(".txt") || MERGED_FILES.contains(&n.as_str()) {
                continue;
            }
            let list = lists.entry(n.clone()).or_default();
            for line in read_text(src, &n).lines() {
                let Some(k) = line.split_whitespace().next().and_then(pack::parse_key) else {
                    continue;
                };
                if n == "exclude.txt" && later.contains(&k) {
                    continue;
                }
                list.insert(k, line.to_string());
            }
        }
    }
    let mut text = format!("format 1\nhash {}\n", hash.ok_or("no pack names its hash")?);
    if let Some(l) = &layouts {
        let l: Vec<&str> = l.iter().map(String::as_str).collect();
        let _ = writeln!(text, "layouts {}", l.join(" "));
    }
    if let Some(s) = &first_smooth {
        let _ = writeln!(text, "smooth {s}");
    }
    for o in &other {
        let _ = writeln!(text, "{o}");
    }
    let write = |name: &str, body: String| {
        std::fs::write(dst.join(name), body).map_err(|e| format!("{name}: {e}"))
    };
    write("pack.txt", text)?;
    let mut idx = String::new();
    for l in index.values() {
        let _ = writeln!(idx, "{l}");
    }
    write("index.txt", idx)?;
    let mut sf = String::new();
    for (k, s) in &surfaces {
        let _ = writeln!(sf, "{} {}", pack::key_name(*k), pack::key_name(*s));
    }
    write("surfaces.txt", sf)?;
    let mut sm = String::new();
    for (s, o) in &smooth_of {
        let _ = writeln!(sm, "{} {o}", pack::key_name(*s));
    }
    write("smooth.txt", sm)?;
    for (name, list) in &lists {
        let mut b = String::new();
        for l in list.values() {
            let _ = writeln!(b, "{l}");
        }
        write(name, b)?;
    }
    println!(
        "{}: {} shards, {} index entries, {} surfaces ({} with their own smoothing), lists: {}",
        dst.display(),
        next,
        index.len(),
        surfaces.len(),
        smooth_of.len(),
        lists.keys().cloned().collect::<Vec<_>>().join(" ")
    );
    Ok(ExitCode::SUCCESS)
}

/// The share of a triangle list's inner edges (two faces, vertices welded by position) whose
/// faces meet at a soft angle: their normals' dot below `soft_dot` and above `hard_dot`.
fn soft_share(p: &[[f32; 3]], idx: &[u32], soft_dot: f32, hard_dot: f32) -> f32 {
    let mut id: HashMap<[u32; 3], u32> = HashMap::new();
    let weld: Vec<u32> = p
        .iter()
        .map(|v| {
            let n = id.len() as u32;
            *id.entry(v.map(f32::to_bits)).or_insert(n)
        })
        .collect();
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let mut normals = Vec::with_capacity(idx.len() / 3);
    let mut edges: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (t, tri) in idx.as_chunks::<3>().0.iter().enumerate() {
        let [a, b, c] = tri.map(|i| i as usize);
        if a.max(b).max(c) >= p.len() {
            normals.push([0.0; 3]);
            continue;
        }
        let (u, v) = (sub(p[b], p[a]), sub(p[c], p[a]));
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        normals.push(if l > 0.0 { n.map(|x| x / l) } else { [0.0; 3] });
        for (x, y) in [(a, b), (b, c), (c, a)] {
            let (x, y) = (weld[x], weld[y]);
            edges.entry((x.min(y), x.max(y))).or_default().push(t);
        }
    }
    let (mut soft, mut inner) = (0u32, 0u32);
    for f in edges.values() {
        if let [f0, f1] = f.as_slice() {
            inner += 1;
            let (m, n) = (normals[*f0], normals[*f1]);
            let d = m[0] * n[0] + m[1] * n[1] + m[2] * n[2];
            if d < soft_dot && d > hard_dot {
                soft += 1;
            }
        }
    }
    if inner == 0 {
        0.0
    } else {
        soft as f32 / inner as f32
    }
}

/// `m` with one level of [`perihelion_mesh::subdiv`]'s smoothing undone: its triangles come in
/// fours `[a ab ca, ab b bc, ca bc c, ab bc ca]` with the original corners below every new
/// point, and those corners are the level below (at their smoothed places). `None` when `m`
/// isn't laid out so.
fn coarsen(m: &Mesh) -> Option<Mesh> {
    let (quads, rest) = m.indices.as_chunks::<12>();
    if quads.is_empty() || !rest.is_empty() {
        return None;
    }
    let mut indices = Vec::with_capacity(quads.len() * 3);
    let (mut corner_max, mut mid_min) = (0u32, u32::MAX);
    for q in quads {
        let [a, ab, ca, ab1, b, bc, ca1, bc1, c, ab2, bc2, ca2] = *q;
        if [ab1, ab2] != [ab; 2] || [ca1, ca2] != [ca; 2] || [bc1, bc2] != [bc; 2] {
            return None;
        }
        corner_max = corner_max.max(a).max(b).max(c);
        mid_min = mid_min.min(ab).min(bc).min(ca);
        indices.extend([a, b, c]);
    }
    if corner_max >= mid_min {
        return None;
    }
    let n = mid_min as usize * m.attrs.len();
    Some(Mesh {
        attrs: m.attrs.clone(),
        verts: m.verts.get(..n)?.to_vec(),
        indices,
    })
}

/// A reference for skinned surface `s` made from `held`, one of its held versions: every
/// level of smoothing [`coarsen`] can undo undone, written as a dump with `held`'s extras.
fn reference_from_held(held: &glb::Glb, s: u64) -> Option<Vec<u8>> {
    let extras = held.extras.clone()?;
    if extras.get("class").and_then(serde_json::Value::as_str) != Some("skinned") {
        return None;
    }
    let mut m = pack::mesh_of_dump(held)?;
    let mut undone = 0;
    while undone < 4
        && let Some(c) = coarsen(&m)
    {
        m = c;
        undone += 1;
    }
    if undone == 0 {
        return None;
    }
    let mut extras = extras;
    extras["coarsened"] = json!({ "levels": undone });
    Some(glb::write(&m, &m.semantics(), &pack::key_name(s), extras))
}

/// `mesh-pack lean DST SRC [--levels N] [--soft DEG] [--min-share F]`: SRC with each skinned
/// surface either smoothed on demand at `--levels` (its held versions
/// dropped from `index.txt`, its smoothing in `smooth.txt`) when [`soft_share`] of its reference
/// is at least `--min-share`, or drawn as the game's (`exclude.txt`). A surface with no
/// reference gets one made from a held version ([`reference_from_held`], in `surfaces/`) and is
/// smoothed whatever its share (its points are already rounded).
/// Everything else as in SRC; shards cloned.
#[allow(clippy::too_many_lines)]
fn lean(args: &[String]) -> Result<ExitCode, String> {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt::Write as _;
    let (mut levels, mut soft, mut min_share) = (1u32, 12.0f32, 0.2f32);
    let mut pos: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let val = |i: usize| {
            args.get(i + 1)
                .ok_or_else(|| format!("{} needs a value", args[i]))
        };
        match args[i].as_str() {
            "--levels" => levels = val(i)?.parse().map_err(|e| format!("--levels: {e}"))?,
            "--soft" => soft = val(i)?.parse().map_err(|e| format!("--soft: {e}"))?,
            "--min-share" => {
                min_share = val(i)?.parse().map_err(|e| format!("--min-share: {e}"))?;
            }
            a => {
                pos.push(a);
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    let [dst, src] = pos.as_slice() else {
        return Err(USAGE.into());
    };
    let (dst, src) = (Path::new(dst), Path::new(src));
    if dst.exists()
        && std::fs::read_dir(dst)
            .map_err(|e| e.to_string())?
            .next()
            .is_some()
    {
        return Err(format!("{}: not empty", dst.display()));
    }
    let pk = pack::Pack::open(src)?;
    let mut keys_of: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for l in read_text(src, "surfaces.txt").lines() {
        if let Some((k, s)) = l.split_once(' ')
            && let (Some(k), Some(s)) = (pack::parse_key(k), pack::parse_key(s.trim()))
        {
            keys_of.entry(s).or_default().push(k);
        }
    }
    let manifest = read_text(src, "pack.txt");
    let default_smooth = manifest
        .lines()
        .find_map(|l| l.strip_prefix("smooth "))
        .map(|v| v.trim().to_string());
    let mut smooth_of: BTreeMap<u64, String> = read_text(src, "smooth.txt")
        .lines()
        .filter_map(|l| {
            let (s, v) = l.split_once(' ')?;
            Some((pack::parse_key(s)?, v.trim().to_string()))
        })
        .collect();
    let mut exclude: BTreeSet<u64> = read_text(src, "exclude.txt")
        .lines()
        .filter_map(|l| pack::parse_key(l.split('#').next()?.trim()))
        .collect();
    let soft_dot = soft.to_radians().cos();
    let mut dropped: BTreeSet<u64> = BTreeSet::new();
    let mut shares: Vec<(f32, u64)> = Vec::new();
    let (mut kept, mut plain, mut before, mut after) = (0u32, 0u32, 0u64, 0u64);
    let mut new_refs: Vec<(u64, Vec<u8>)> = Vec::new();
    for (&s, keys) in &keys_of {
        // No reference: one made from a held version, its levels undone ([`coarsen`]), so
        // the surface's runtime smoothing still knows its bones and starts from its own points.
        let (g, made) = if let Some(g) = pk.reference_glb(s)? {
            (g, None)
        } else {
            let Some(made) = keys
                .iter()
                .filter(|&&k| pk.contains(k))
                .find_map(|&k| reference_from_held(&pk.load(k).ok()?, s))
            else {
                continue;
            };
            (glb::read(&made)?, Some(made))
        };
        let skinned = g
            .extras
            .as_ref()
            .and_then(|e| e.get("class"))
            .and_then(serde_json::Value::as_str)
            == Some("skinned");
        let Some(sm) = smooth_of
            .get(&s)
            .cloned()
            .or_else(|| default_smooth.clone())
        else {
            continue;
        };
        let mut w: Vec<String> = sm.split_whitespace().map(str::to_string).collect();
        let (Some(old), Some(hard_dot)) = (
            w.first().and_then(|l| l.parse::<u32>().ok()),
            w.get(1).and_then(|h| h.parse::<f32>().ok()),
        ) else {
            continue;
        };
        if !skinned {
            continue;
        }
        let tris = (g.indices.len() / 3) as u64;
        // A held version's own triangles (held meshes keep the levels they were made at,
        // whatever the smoothing line says); else the reference's at the line's levels.
        before += keys
            .iter()
            .find(|&&k| pk.contains(k))
            .and_then(|&k| pk.load(k).ok())
            .map_or(tris << (2 * old), |h| (h.indices.len() / 3) as u64);
        dropped.extend(keys.iter().copied());
        let share = soft_share(&g.positions, &g.indices, soft_dot, hard_dot);
        shares.push((share, tris));
        // A made reference has its smoothed points: its folds are already rounded, so its
        // share says nothing. Its held versions were smoothed by choice: it keeps smoothing.
        if share >= min_share || made.is_some() {
            w[0] = levels.to_string();
            smooth_of.insert(s, w.join(" "));
            kept += 1;
            if let Some(made) = made {
                new_refs.push((s, made));
            }
            after += tris << (2 * levels);
        } else {
            exclude.insert(s);
            plain += 1;
            after += tris;
        }
    }
    std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    for e in std::fs::read_dir(src)
        .map_err(|e| format!("{}: {e}", src.display()))?
        .filter_map(Result::ok)
    {
        let n = e.file_name().to_string_lossy().into_owned();
        if e.path().is_dir() {
            println!("warning: {}/{n}/ not copied", src.display());
            continue;
        }
        if !matches!(n.as_str(), "index.txt" | "smooth.txt" | "exclude.txt") {
            std::fs::copy(e.path(), dst.join(&n)).map_err(|e| format!("{n}: {e}"))?;
        }
    }
    let mut index = String::new();
    for l in read_text(src, "index.txt").lines() {
        let mut w = l.split_whitespace();
        let held = w.next() == Some("m")
            && w.next()
                .and_then(pack::parse_key)
                .is_some_and(|k| dropped.contains(&k));
        if !held {
            index.push_str(l);
            index.push('\n');
        }
    }
    if !new_refs.is_empty() {
        let dir = dst.join("surfaces");
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for (s, bytes) in &new_refs {
            let at = dir.join(format!("{}.glb", pack::key_name(*s)));
            std::fs::write(&at, bytes).map_err(|e| format!("{}: {e}", at.display()))?;
        }
    }
    let mut smooth = String::new();
    for (s, v) in &smooth_of {
        let _ = writeln!(smooth, "{} {v}", pack::key_name(*s));
    }
    let mut out = String::new();
    for s in &exclude {
        let _ = writeln!(out, "{}", pack::key_name(*s));
    }
    for (name, text) in [
        ("index.txt", index),
        ("smooth.txt", smooth),
        ("exclude.txt", out),
    ] {
        let at = dst.join(name);
        std::fs::write(&at, text).map_err(|e| format!("{}: {e}", at.display()))?;
    }
    shares.sort_by(|a, b| a.0.total_cmp(&b.0));
    let decile: Vec<String> = (1..10)
        .filter_map(|d| {
            shares
                .get(shares.len() * d / 10)
                .map(|x| format!("{:.2}", x.0))
        })
        .collect();
    println!(
        "{}: {kept} skinned surfaces smoothed at {levels} level(s) ({} with a reference made from a held version), {plain} drawn as the game's, {} held versions dropped; triangles a surface (one version each) {before} -> {after}; soft-edge share deciles {}",
        dst.display(),
        new_refs.len(),
        dropped.len(),
        decile.join(" ")
    );
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_share_counts_folds_between_soft_and_hard() {
        // Two triangles over the edge (0,0,0)-(1,0,0), the second tilted by `deg`.
        let fold = |deg: f32| {
            let (s, c) = deg.to_radians().sin_cos();
            let p = [
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, -c, s],
            ];
            soft_share(&p, &[0, 1, 2, 1, 0, 3], 12f32.to_radians().cos(), 0.766)
        };
        assert!(fold(0.0).abs() < 1e-6, "flat");
        assert!((fold(25.0) - 1.0).abs() < 1e-6, "soft");
        assert!(fold(80.0).abs() < 1e-6, "hard");
    }

    #[test]
    fn coarsen_undoes_each_level_of_smoothing() {
        // A 4x4-point grid, position only.
        let mut verts = Vec::new();
        for y in 0..4u8 {
            for x in 0..4u8 {
                verts.push([f32::from(x), f32::from(y), f32::from(x * y) * 0.1, 1.0]);
            }
        }
        let mut indices = Vec::new();
        for y in 0..3u32 {
            for x in 0..3u32 {
                let v = y * 4 + x;
                indices.extend([v, v + 1, v + 4, v + 1, v + 5, v + 4]);
            }
        }
        let m = Mesh {
            attrs: vec![0],
            verts,
            indices,
        };
        assert!(coarsen(&m).is_none(), "the grid is level 0");
        let o = Options {
            levels: 2,
            ..Options::default()
        };
        let s = perihelion_mesh::subdiv::smooth(&m, &o);
        assert_eq!(s.indices.len(), m.indices.len() * 16);
        let c = coarsen(&coarsen(&s).expect("level 1")).expect("level 0");
        assert_eq!(c.indices, m.indices);
        assert_eq!(c.vertex_count(), m.vertex_count());
        assert!(coarsen(&c).is_none());
    }
}
