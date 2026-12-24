//! `mesh-remodel`: weapons and other hard-surface models rebuilt from the player's own mesh dump
//! into a mesh pack.
//!
//! ```text
//! mesh-remodel DUMP PACK LIST... [--textures DIR] [--step DEG] [--bevel F] [--relief F]
//! ```
//!
//! `mesh-pack smooth` splits the game's triangles, so a coarse tube or knob keeps their pattern as
//! ripples. This puts the triangles back into panels, turns their edges into the arcs they stand
//! for, fills the panels again and rounds the hard edges ([`remodel`]). The original points stay
//! on the surface, and the texture coordinates, bones and weights are the game's.
//!
//! A list names surfaces, one a line (`#` starts a comment). Every layout of a surface in the dump
//! (depth, shadow, material) comes out with the same points:
//!
//! ```text
//! surface 0123456789abcdef                                      by shape alone
//! surface 0123456789abcdef normal=0123456789abcdef-512x512-88   and with its normal map
//! surface 0123456789abcdef normal=... relief=0                  its bevels only, no raised detail
//! ```
//!
//! With `--textures DIR` (a `--texdump` folder) a named normal map does two things. Detail it has on
//! flat panels (rivets, slots, rings) is raised into the mesh ([`relief`]). And an edge whose bevel
//! it already paints keeps the game's own normals, where a plain edge gets the new bevel's.
//!
//! The output is made of the game's data: it stays on the player's machine.

mod relief;
mod remodel;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use aphelion_engine::texdecode;
use perihelion_mesh::{Mesh, glb, pack, subdiv};
use serde_json::{Value, json};

const USAGE: &str = "\
mesh-remodel DUMP PACK LIST... [--textures DIR] [--step DEG] [--bevel F] [--relief F]
  LIST        lines `surface KEY [normal=TEXTURE [relief=F]]` (games/acit/mesh-remodel)
  --textures  a texture dump with the normal maps the lists name
  --step      the most one piece of a curve turns, degrees (7)
  --bevel     bevel width, a share of the mesh's diagonal (0.01)
  --relief    how far a normal map's detail is raised: 1 as painted, 0 off (1)";

/// 16-bit indices, the game's own, reach this many vertices.
const MAX_VERTICES: usize = 1 << 16;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(
        args.first().map(String::as_str),
        Some("help" | "--help" | "-h")
    ) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    run(&args).unwrap_or_else(|e| {
        eprintln!("mesh-remodel: {e}");
        ExitCode::from(2)
    })
}

/// A list line's normal map, and how much of it is raised (the command's own when not given).
#[derive(Clone, Debug, Default, PartialEq)]
struct Entry {
    normal: Option<String>,
    relief: Option<f64>,
}

/// A list's surfaces.
fn parse(text: &str) -> Result<Vec<(u64, Entry)>, String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let bad = || {
            format!(
                "line {}: `surface KEY [normal=TEXTURE [relief=F]]`, not `{line}`",
                i + 1
            )
        };
        let mut w = line.split_whitespace();
        let key = match (w.next(), w.next().and_then(pack::parse_key)) {
            (Some("surface"), Some(k)) => k,
            _ => return Err(bad()),
        };
        let mut e = Entry::default();
        for v in w {
            match v.split_once('=') {
                Some(("normal", t)) => e.normal = Some(t.to_string()),
                Some(("relief", f)) => {
                    let f = f.parse::<f64>().ok().filter(|f| (0.0..=4.0).contains(f));
                    e.relief = Some(f.ok_or_else(bad)?);
                }
                _ => return Err(bad()),
            }
        }
        out.push((key, e));
    }
    Ok(out)
}

/// A dumped normal map (`KEY-WxH-FORMAT.raw` and `.meta`), its x in alpha and its y in green.
fn read_map(dir: &Path, name: &str) -> Result<relief::Map, String> {
    let bad = || format!("{name}: not KEY-WxH-FORMAT");
    let mut f = name.split('-').skip(1);
    let (w, h) = f.next().and_then(|s| s.split_once('x')).ok_or_else(bad)?;
    let (w, h): (u32, u32) = (w.parse().map_err(|_| bad())?, h.parse().map_err(|_| bad())?);
    let fmt = f
        .next()
        .and_then(|s| u32::from_str_radix(s, 16).ok())
        .ok_or_else(bad)?;
    let raw = dir.join(format!("{name}.raw"));
    let bytes = std::fs::read(&raw).map_err(|e| format!("{}: {e}", raw.display()))?;
    let meta = std::fs::read_to_string(dir.join(format!("{name}.meta"))).unwrap_or_default();
    let mut meta = meta.split_whitespace().map(|v| v.parse().unwrap_or(0));
    let (pitch, control1) = (meta.next().unwrap_or(0), meta.next().unwrap_or(0));
    let rgba = texdecode::decode(fmt, w, h, pitch, control1, &bytes)
        .map_err(|e| format!("{name}: {e}"))?;
    let channel = |c: usize| rgba.iter().skip(c).step_by(4).copied().collect();
    Ok(relief::Map {
        x: channel(3),
        y: channel(1),
        w: w as usize,
        h: h as usize,
        sigma: 6.0,
        margin: [3.0, 7.0],
    })
}

/// One dumped layout of a surface: its file's key, the mesh and the dump's extras.
type Layout = (u64, Mesh, Value);

fn read_dump(dir: &Path, wanted: &BTreeSet<u64>) -> Result<BTreeMap<u64, Vec<Layout>>, String> {
    let mut out: BTreeMap<u64, Vec<Layout>> = BTreeMap::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "glb"))
        .collect();
    files.sort();
    for p in files {
        let Some(key) = p
            .file_stem()
            .and_then(|s| pack::parse_key(&s.to_string_lossy()))
        else {
            continue;
        };
        let read = || -> Result<(Mesh, Value), String> {
            let g = glb::read(&std::fs::read(&p).map_err(|e| e.to_string())?)?;
            Ok((pack::read_dump(&g)?, g.extras.unwrap_or_default()))
        };
        let (m, extras) = read().map_err(|e| format!("{}: {e}", p.display()))?;
        let s = subdiv::surface_key(&m);
        if wanted.contains(&s) {
            out.entry(s).or_default().push((key, m, extras));
        }
    }
    Ok(out)
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    let mut o = remodel::Opts::default();
    let (mut paths, mut textures) = (Vec::new(), None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if !a.starts_with("--") {
            paths.push(PathBuf::from(a));
            continue;
        }
        let v = it.next().ok_or_else(|| format!("{a} needs a value"))?;
        let n = || {
            v.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n >= 0.0)
                .ok_or_else(|| format!("{a} {v}: not a number of 0 or more"))
        };
        match a.as_str() {
            "--textures" => textures = Some(PathBuf::from(v)),
            "--step" => o.step = n()?.max(1.0),
            "--bevel" => o.bevel = n()?,
            "--relief" => o.relief = n()?,
            _ => return Err(format!("unknown option {a}\n{USAGE}")),
        }
    }
    let [dump, dst, lists @ ..] = &paths[..] else {
        return Err(USAGE.into());
    };
    if lists.is_empty() {
        return Err(USAGE.into());
    }
    let mut named: BTreeMap<u64, Entry> = BTreeMap::new();
    for l in lists {
        let text = std::fs::read_to_string(l).map_err(|e| format!("{}: {e}", l.display()))?;
        named.extend(parse(&text).map_err(|e| format!("{}: {e}", l.display()))?);
    }
    pack::init(dst)?;
    if std::fs::read_dir(dst)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .any(|e| {
            e.path()
                .extension()
                .is_some_and(|x| x == "glb" || x == "bin")
        })
    {
        return Err(format!(
            "{}: has meshes already; make a new pack and join them with mesh-pack merge",
            dst.display()
        ));
    }
    let groups = read_dump(dump, &named.keys().copied().collect())?;
    let mut layouts = BTreeSet::new();
    let mut bad = 0;
    for (s, entry) in &named {
        let name = pack::key_name(*s);
        let Some(group) = groups.get(s) else {
            println!("{name}: not in this dump");
            continue;
        };
        let map = match (&entry.normal, &textures) {
            (Some(m), Some(d)) => Some(read_map(d, m)?),
            _ => None,
        };
        let ms: Vec<Mesh> = group.iter().map(|g| g.1.clone()).collect();
        let new = remodel::remodel(
            &ms,
            map.as_ref(),
            &remodel::Opts {
                relief: entry.relief.unwrap_or(o.relief),
                ..o
            },
        );
        let (before, after) = (remodel::open_length(&ms[0]), remodel::open_length(&new[0]));
        let most = new.iter().map(Mesh::vertex_count).max().unwrap_or(0);
        println!(
            "{name}: {} layouts, {} -> {most} vertices, {} -> {} triangles, open edges {before:.0} -> {after:.0}",
            ms.len(),
            ms[0].vertex_count(),
            ms[0].triangle_count(),
            new[0].triangle_count(),
        );
        // A crack shows as open edges the game's mesh doesn't have. Curved rims are a little longer.
        if after > before * 1.1 + 1e-3 || most > MAX_VERTICES || new[0].indices.is_empty() {
            println!("{name}: left out (a crack, no triangles, or over {MAX_VERTICES} vertices)");
            bad += 1;
            continue;
        }
        for ((key, m, extras), n) in group.iter().zip(&new) {
            layouts.insert(
                m.attrs
                    .iter()
                    .map(u8::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            );
            let mut extras = extras.clone();
            extras["edited"] = json!({ "from": "mesh-remodel", "vertices": n.vertex_count(), "triangles": n.triangle_count() });
            let p = dst.join(format!("{}.glb", pack::key_name(*key)));
            std::fs::write(
                &p,
                glb::write(n, &m.semantics(), &pack::key_name(*key), extras),
            )
            .map_err(|e| format!("{}: {e}", p.display()))?;
        }
    }
    let layouts: Vec<String> = layouts.into_iter().collect();
    std::fs::write(
        dst.join("pack.txt"),
        format!(
            "{}layouts {}\nskinned 1\n",
            pack::manifest(),
            layouts.join(" ")
        ),
    )
    .map_err(|e| format!("pack.txt: {e}"))?;
    Ok(ExitCode::from(u8::from(bad > 0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aphelion_engine::mesh_regs;
    use remodel::{Opts, open_length, remodel};

    /// A lathe's rings `(radius, height)` of `n` sides, closed by flat caps, with the normals of a
    /// smooth-sided tube split at the caps. Layout: position, normal, texture coordinate.
    fn tube(n: usize, rings: &[(f32, f32)]) -> Mesh {
        let mut verts = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        let at = |r: f32, y: f32, i: usize| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            [r * a.cos(), y, r * a.sin(), 1.0]
        };
        for (k, &(r, y)) in rings.iter().enumerate() {
            for i in 0..=n {
                let p = at(r, y, i % n);
                verts.extend([
                    p,
                    [p[0] / r, 0.0, p[2] / r, 1.0],
                    [i as f32 / n as f32, k as f32 / 8.0, 0.0, 1.0],
                ]);
            }
        }
        let row = n as u32 + 1;
        for k in 0..rings.len() as u32 - 1 {
            for i in 0..n as u32 {
                let (a, b) = (k * row + i, (k + 1) * row + i);
                indices.extend([a, b, a + 1, a + 1, b, b + 1]);
            }
        }
        for (up, &(r, y)) in [(false, &rings[0]), (true, &rings[rings.len() - 1])] {
            let c = (verts.len() / 3) as u32;
            let ny = if up { 1.0 } else { -1.0 };
            verts.extend([
                [0.0, y, 0.0, 1.0],
                [0.0, ny, 0.0, 1.0],
                [0.5, 0.5, 0.0, 1.0],
            ]);
            for i in 0..n {
                let p = at(r, y, i);
                verts.extend([
                    p,
                    [0.0, ny, 0.0, 1.0],
                    [0.5 + p[0] / r * 0.2, 0.5 + p[2] / r * 0.2, 0.0, 1.0],
                ]);
            }
            for i in 0..n as u32 {
                let (a, b) = (c + 1 + i, c + 1 + (i + 1) % n as u32);
                indices.extend(if up { [c, b, a] } else { [c, a, b] });
            }
        }
        Mesh {
            attrs: vec![0, 2, 8],
            verts,
            indices,
        }
    }

    /// The same mesh as a depth pass draws it: positions only.
    fn depth_only(m: &Mesh) -> Mesh {
        Mesh {
            attrs: vec![0],
            verts: m.verts.iter().step_by(m.attrs.len()).copied().collect(),
            indices: m.indices.clone(),
        }
    }

    fn corners(m: &Mesh) -> Vec<[u32; 3]> {
        m.indices
            .iter()
            .map(|&i| m.get(i as usize, 0))
            .map(|p| [p[0], p[1], p[2]].map(f32::to_bits))
            .collect()
    }

    #[test]
    fn an_eight_sided_tube_comes_back_round_and_closed() {
        let m = tube(8, &[(1.0, 0.0), (1.0, 3.0)]);
        let o = Opts {
            bevel: 0.0,
            ..Opts::default()
        };
        let n = remodel(std::slice::from_ref(&m), None, &o).remove(0);
        assert!(
            open_length(&m) < 1e-6 && open_length(&n) < 1e-6,
            "open: {}",
            open_length(&n)
        );
        // Every point of the side is on the circle; the coarse one's sides cut 7.6% inside it.
        let rim: Vec<f32> = (0..n.vertex_count())
            .filter(|&v| n.get(v, 1)[1].abs() < 0.5)
            .map(|v| n.get(v, 0))
            .map(|p| p[0].hypot(p[2]))
            .collect();
        assert!(rim.len() > 60);
        assert!(rim.iter().all(|r| (r - 1.0).abs() < 2e-3), "{rim:?}");
    }

    #[test]
    fn a_box_keeps_its_shape_and_gets_bevels() {
        // Four sides turn 90 degrees: corners, never an arc.
        let m = tube(4, &[(1.0, 0.0), (1.0, 1.0)]);
        let flat = remodel(
            std::slice::from_ref(&m),
            None,
            &Opts {
                bevel: 0.0,
                ..Opts::default()
            },
        )
        .remove(0);
        assert_eq!(flat.triangle_count(), m.triangle_count());
        let round = remodel(&[m], None, &Opts::default()).remove(0);
        assert!(round.triangle_count() > flat.triangle_count() * 3);
        assert!(open_length(&round) < 1e-6);
        let far = (0..round.vertex_count())
            .map(|v| round.get(v, 0))
            .map(|p| p[0].hypot(p[2]))
            .fold(0.0, f32::max);
        assert!(far < 1.0 && far > 0.97, "{far}");
    }

    #[test]
    fn every_layout_gets_the_same_points() {
        let m = tube(8, &[(1.0, 0.0), (1.2, 1.0), (0.7, 2.0)]);
        let n = remodel(&[depth_only(&m), m], None, &Opts::default());
        assert_eq!(corners(&n[0]), corners(&n[1]));
    }

    #[test]
    fn a_rivet_in_the_normal_map_stands_proud_of_a_flat_cap() {
        let m = tube(24, &[(4.0, 0.0), (4.0, 1.0)]);
        // A dome 8 texels wide in the middle of the cap's texture disc.
        let (w, h) = (128usize, 128usize);
        let (mut x, mut y) = (vec![128u8; w * h], vec![128u8; w * h]);
        for v in 0..h {
            for u in 0..w {
                let (dx, dy) = (u as f64 + 0.5 - 64.0, v as f64 + 0.5 - 64.0);
                let r = dx.hypot(dy);
                if r < 8.0 && r > 2.0 {
                    x[v * w + u] = (127.5 + 80.0 * dx / r) as u8;
                    y[v * w + u] = (127.5 + 80.0 * dy / r) as u8;
                }
            }
        }
        let map = relief::Map {
            x,
            y,
            w,
            h,
            sigma: 6.0,
            margin: [2.0, 4.0],
        };
        let n = remodel(&[m], Some(&map), &Opts::default()).remove(0);
        let top = (0..n.vertex_count())
            .map(|v| n.get(v, 0))
            .filter(|p| p[0].hypot(p[2]) < 1.0)
            .map(|p| p[1])
            .fold(0.0, f32::max);
        assert!(top > 1.05, "{top}");
        assert!(open_length(&n) < 1e-6);
    }

    #[test]
    fn bone_weights_are_never_taken_for_a_normal() {
        let m = tube(8, &[(1.0, 0.0), (1.0, 1.0)]);
        // Bones and weights in registers 1 and 2, where a normal often is, and the normal in 4.
        let mut verts = Vec::new();
        for v in 0..m.vertex_count() {
            let two = m.get(v, 0)[1] > 0.5;
            verts.extend([
                m.get(v, 0),
                if two {
                    [3.0, 1.0, 0.0, 0.0]
                } else {
                    [3.0, 0.0, 0.0, 0.0]
                },
                if two {
                    [0.75, 0.25, 0.0, 0.0]
                } else {
                    [1.0, 0.0, 0.0, 0.0]
                },
                m.get(v, 1),
                m.get(v, 2),
            ]);
        }
        let s = Mesh {
            attrs: vec![0, 1, 2, 4, 8],
            verts,
            indices: m.indices,
        };
        let r = mesh_regs::regs(&s);
        assert_eq!((r.bones, r.weights, r.normal), (Some(1), Some(2), Some(3)));
        let n = remodel(&[s], None, &Opts::default()).remove(0);
        for v in 0..n.vertex_count() {
            let (b, w) = (n.get(v, 1), n.get(v, 2));
            assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-4);
            assert!(
                b.iter()
                    .zip(w)
                    .all(|(&b, w)| w == 0.0 || b == 3.0 || b == 1.0),
                "{b:?} {w:?}"
            );
        }
    }

    #[test]
    fn lists_parse_and_bad_lines_are_refused() {
        let text = "# a\nsurface 0123456789abcdef  # b\nsurface 1123456789abcdef normal=ab-8x8-88 relief=0\n";
        let l = parse(text).unwrap();
        assert_eq!(l[0], (0x0123_4567_89ab_cdef, Entry::default()));
        assert_eq!(l[1].0, 0x1123_4567_89ab_cdef);
        assert_eq!(l[1].1.normal.as_deref(), Some("ab-8x8-88"));
        assert_eq!(l[1].1.relief, Some(0.0));
        assert!(parse("surface 0123456789abcdef relief=x").is_err());
        assert!(parse("mesh 0123456789abcdef").is_err());
        assert!(parse("surface 0123456789abcdef bump=1").is_err());
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../games/acit/mesh-remodel/weapons.txt");
        assert!(parse(&std::fs::read_to_string(dir).unwrap()).unwrap().len() >= 8);
    }

    #[test]
    fn textures_named_wrong_are_an_error() {
        let e = read_map(Path::new("/nonexistent"), "abc").err().unwrap();
        assert!(e.contains("KEY-WxH-FORMAT"), "{e}");
    }
}
