//! Infers a level's placed lights (`crates/engine/src/placed_lights.rs`) from the light the game
//! baked: its lightmaps, read statically from the level's game files ([`level`]), and the baked
//! vertex colours in a replay's mesh dump (`rsx-gpu-replay --mesh-dump DIR`). The light files
//! are made from the game's data, so they go in a pack folder (the engine's `APH_LIGHT_PACK`),
//! never in the repo.
//!
//! ```text
//! light-infer levels
//! light-infer pack GAME_ROOT PACK_DIR [LEVEL...] [--mesh MESHDIR VP[,VP]...] [--place-game-lights]
//! light-infer level GAME_ROOT LEVEL [--mesh MESHDIR VP[,VP]...] [--place-game-lights] > level-NN.lights
//! light-infer params GAME_ROOT LEVEL X,Y,Z [--mesh MESHDIR VP[,VP]...]
//! light-infer check GAME_ROOT LEVEL FILE
//! light-infer palette CLASSIC.png REMASTERED.png [GRID]
//! light-infer survey MESHDIR [DRAWLOG]
//! ```
//!
//! `levels` lists the levels it knows ([`levels::LEVELS`]: number, slug, folder). LEVEL is any
//! of them; `GAME_ROOT` is the folder with `PS3_GAME`.
//!
//! `pack` writes each level's light file (`PACK_DIR/level-NN.lights`, every level with lights
//! when none are named) and prints each one's lights and predicted palette shift; `level`
//! prints one file. The game's own lights (section `0x7800` of each zone: position, reach,
//! colour; [`level::game_lights`]) are drawn by the game's light pass already, so by default
//! they only cover: no light is inferred where one of them reaches. With
//! `--place-game-lights` they also go in, as authored (spots with their cone), taking nothing
//! back from the bake.
//!
//! The emitters: the lightmap probes (one a lit tie instance: the instance's centre and its
//! lightmap's average) and, with `--mesh`, the dumped meshes of those vertex programs (taken as
//! world space) are each searched for where the baked light rises above its region's dominant
//! colour (the median sample of its 64-unit square, [`place::dominant`]): the brighter samples
//! are gathered in grid cells, joined with their neighbours into pools of light, and each pool
//! big enough ([`levels::Tuning`]) becomes a light at its brightness-weighted centre, lifted off
//! the surface along its normals, coloured by the light it adds over the region's colour. A
//! compact pool (a lamp, a glowing plant or panel) becomes a point light; a broad one (light
//! bounced off a lit floor or wall) an area light as wide as half its spread. The ambient
//! itself stays in the bake: each light takes back only its own share where it reaches
//! ([`place::calibrate`]), worked out so the samples it reaches keep their average, and the
//! palette is predicted region by region ([`place::palette`]).
//!
//! `params` prints the same lights as `rsx-gpu-replay --fx-params` values: slots 0 to 41, zero
//! but for the eight that reach nearest the camera at X,Y,Z in slots 17 to 32, their count in
//! 33 and their shapes in 34 to 41 (as the engine's `placed_lights::fill` sets them each frame).
//!
//! `check` predicts any light file's palette (one `pack` wrote, or one edited by hand) region
//! by region over the level's probes: each region's average baked light and its light with the
//! file's lights.
//!
//! `palette` compares two captures of the same view (Classic and Remastered) square by square
//! (GRID by GRID, 4 by default): each square's average colour in both and how far apart they
//! are (the largest channel's difference over the Classic brightness), then the worst and the
//! mean. It is the check that re-placed lights keep each region's colours.
//!
//! `survey` lists a mesh dump by vertex program: meshes, vertices, how many carry a colour, their
//! bounds and colour range, and (with a draw log taken with `RSX_DRAW_LOG_VC`) the bounds of
//! the camera positions (vertex constant 7). The level's own geometry is drawn by programs whose
//! positions are already in world space (no object to world rows, c32..c34): its bounds hold the
//! camera's path, where an object's sit around the origin.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;

mod level;
mod levels;
mod palette;
mod place;

use levels::Tuning;

/// One sample of the level's baked light: a world-space vertex or a lightmap probe.
#[derive(Clone, Copy, Debug)]
struct Vert {
    p: [f32; 3],
    n: [f32; 3],
    c: [f32; 3],
    /// Whether `n` is the surface's own normal (a mesh vertex); a probe's surfaces face every
    /// way ([`place::PROBE_NORMALS`]).
    oriented: bool,
}

/// How a light spreads its light (the engine's `placed_lights::Shape`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    Point,
    Spot { dir: [f32; 3], cos_outer: f32 },
    Area { size: f32 },
}

/// A placed light: one of the game's own, or one inferred from the bake.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Light {
    pos: [f32; 3],
    radius: f32,
    colour: [f32; 3],
    /// The pool's total excess light (for ordering); infinite for the game's own lights.
    weight: f32,
    /// The share of it the bake already holds (the engine takes that much back).
    baked: f32,
    shape: Shape,
}

fn lum(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

fn read_dir(dir: &Path) -> Vec<(String, String, perihelion_mesh::glb::Glb)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        eprintln!("{}: not a directory", dir.display());
        return out;
    };
    let mut paths: Vec<_> = rd
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "glb"))
        .collect();
    paths.sort();
    for p in paths {
        let Ok(bytes) = std::fs::read(&p) else {
            continue;
        };
        let Ok(g) = perihelion_mesh::glb::read(&bytes) else {
            continue;
        };
        let field = |k: &str| {
            g.extras
                .as_ref()
                .and_then(|e| e.get(k))
                .and_then(|v| v.as_str())
                .unwrap_or("?")
                .to_string()
        };
        out.push((field("vertex_program"), field("class"), g));
    }
    out
}

#[derive(Default)]
struct Bounds {
    lo: [f32; 3],
    hi: [f32; 3],
    any: bool,
}

impl Bounds {
    fn add(&mut self, p: [f32; 3]) {
        if !p.iter().all(|v| v.is_finite()) {
            return;
        }
        if !self.any {
            self.lo = p;
            self.hi = p;
            self.any = true;
        }
        for i in 0..3 {
            self.lo[i] = self.lo[i].min(p[i]);
            self.hi[i] = self.hi[i].max(p[i]);
        }
    }

    fn show(&self) -> String {
        if !self.any {
            return "-".into();
        }
        format!(
            "({:.0},{:.0},{:.0})..({:.0},{:.0},{:.0})",
            self.lo[0], self.lo[1], self.lo[2], self.hi[0], self.hi[1], self.hi[2]
        )
    }
}

fn survey(dir: &Path, drawlog: Option<&Path>) {
    #[derive(Default)]
    struct Row {
        class: String,
        meshes: usize,
        verts: usize,
        coloured: usize,
        b: Bounds,
        lum_lo: f32,
        lum_hi: f32,
    }
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();
    for (vp, class, g) in read_dir(dir) {
        let r = rows.entry(vp).or_default();
        if r.meshes == 0 {
            r.lum_lo = f32::INFINITY;
            r.lum_hi = f32::NEG_INFINITY;
        }
        r.class = class;
        r.meshes += 1;
        r.verts += g.positions.len();
        for p in &g.positions {
            r.b.add(*p);
        }
        if let Some(c) = &g.colors {
            r.coloured += c.len();
            for c in c {
                let l = lum([c[0], c[1], c[2]]);
                r.lum_lo = r.lum_lo.min(l);
                r.lum_hi = r.lum_hi.max(l);
            }
        }
    }
    println!("vertex_program class meshes verts coloured lum bounds");
    for (vp, r) in &rows {
        println!(
            "{vp} {} {} {} {} {:.2}..{:.2} {}",
            r.class,
            r.meshes,
            r.verts,
            r.coloured,
            r.lum_lo,
            r.lum_hi,
            r.b.show()
        );
    }
    if let Some(log) = drawlog {
        let mut cams = Bounds::default();
        if let Ok(text) = std::fs::read_to_string(log) {
            for line in text.lines() {
                if let Some(at) = line.find(" v7=(") {
                    let v: Vec<f32> = line[at + 5..]
                        .split(')')
                        .next()
                        .unwrap_or("")
                        .split(',')
                        .filter_map(|s| s.parse().ok())
                        .collect();
                    if v.len() == 4 {
                        cams.add([v[0], v[1], v[2]]);
                    }
                }
            }
        }
        println!("camera {}", cams.show());
    }
}

fn gather(dir: &Path, vps: &[&str]) -> Vec<Vert> {
    let mut out = Vec::new();
    for (vp, _, g) in read_dir(dir) {
        if !vps.contains(&vp.as_str()) {
            continue;
        }
        let (Some(c), n) = (&g.colors, &g.normals) else {
            continue;
        };
        for (i, p) in g.positions.iter().enumerate() {
            let col = c[i];
            let nn = n.as_ref().map(|n| n[i]);
            if p.iter().chain(&col[..3]).all(|v| v.is_finite()) {
                out.push(Vert {
                    p: *p,
                    n: nn.unwrap_or([0.0, 1.0, 0.0]),
                    c: [col[0], col[1], col[2]],
                    oriented: nn.is_some(),
                });
            }
        }
    }
    out
}

/// Regions with fewer samples than this take the level's dominant colour.
const REGION_MIN: usize = 8;

/// The pools of light above their region's dominant colour in `verts`, as lights, and the
/// level's dominant colour.
fn infer(verts: &[Vert], t: &Tuning) -> (Vec<Light>, [f32; 3]) {
    let cell = t.cell;
    if verts.is_empty() {
        return (Vec::new(), [0.0; 3]);
    }
    let (dom, level) = place::dominant(verts, REGION_MIN);
    let amb_at = |p: [f32; 3]| *dom.get(&place::region(p)).unwrap_or(&level);
    // Samples clearly above their region's colour, by cell.
    let key = |p: [f32; 3]| p.map(|v| (v / cell).floor() as i64);
    let mut cells: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    for (i, v) in verts.iter().enumerate() {
        if lum(v.c) > lum(amb_at(v.p)).max(1e-4) * t.rise {
            cells.entry(key(v.p)).or_default().push(i);
        }
    }
    // Cells joined with their 26 neighbours into pools.
    let mut pool_of: HashMap<[i64; 3], usize> = HashMap::new();
    let mut pools: Vec<Vec<[i64; 3]>> = Vec::new();
    let mut keys: Vec<[i64; 3]> = cells.keys().copied().collect();
    keys.sort_unstable();
    for k in keys {
        if pool_of.contains_key(&k) {
            continue;
        }
        let id = pools.len();
        let mut stack = vec![k];
        let mut members = Vec::new();
        pool_of.insert(k, id);
        while let Some(c) = stack.pop() {
            members.push(c);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        let nb = [c[0] + dx, c[1] + dy, c[2] + dz];
                        if cells.contains_key(&nb) && !pool_of.contains_key(&nb) {
                            pool_of.insert(nb, id);
                            stack.push(nb);
                        }
                    }
                }
            }
        }
        pools.push(members);
    }
    let mut lights = Vec::new();
    for members in pools {
        let idx: Vec<usize> = members
            .iter()
            .flat_map(|k| cells[k].iter().copied())
            .collect();
        if idx.len() < t.min_pool {
            continue;
        }
        let mut w_sum = 0.0f32;
        let mut pos = [0.0f32; 3];
        let mut nrm = [0.0f32; 3];
        let mut col = [0.0f32; 3];
        let mut peak = 0.0f32;
        for &i in &idx {
            let v = verts[i];
            let amb = amb_at(v.p);
            let e = lum(v.c) - lum(amb);
            let w = e * e;
            w_sum += w;
            peak = peak.max(e);
            for k in 0..3 {
                pos[k] += v.p[k] * w;
                nrm[k] += v.n[k] * w;
                col[k] += (v.c[k] - amb[k]).max(0.0) * w;
            }
        }
        if w_sum <= 0.0 {
            continue;
        }
        let pos = pos.map(|v| v / w_sum);
        let col = col.map(|v| v / w_sum);
        let nl = nrm.iter().map(|v| v * v).sum::<f32>().sqrt();
        let nrm = if nl > 1e-6 {
            nrm.map(|v| v / nl)
        } else {
            [0.0, 1.0, 0.0]
        };
        // How far the pool spreads (brightness-weighted), and the light that far again.
        let spread = (idx
            .iter()
            .map(|&i| {
                let v = verts[i];
                let e = lum(v.c) - lum(amb_at(v.p));
                e * e * (0..3).map(|k| (v.p[k] - pos[k]).powi(2)).sum::<f32>()
            })
            .sum::<f32>()
            / w_sum)
            .sqrt()
            .max(cell * 0.5);
        // A compact pool is a lamp or a glowing thing; a broad one is light bounced off a lit
        // surface, as wide as half its spread and lifted further.
        let (shape, lift) = if spread <= t.compact {
            (Shape::Point, spread * 0.35)
        } else {
            (Shape::Area { size: spread * 0.5 }, spread * 0.5)
        };
        lights.push(Light {
            pos: [0, 1, 2].map(|k| pos[k] + nrm[k] * lift),
            radius: spread * 2.5,
            // As bright as the pool's brightest surface took over its region's colour.
            colour: col.map(|v| v * peak / lum(col).max(1e-4)),
            weight: w_sum,
            baked: 0.5,
            shape,
        });
    }
    lights.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    (lights, level)
}

/// A level's lights with what was learned making them.
struct Made {
    lights: Vec<Light>,
    /// The level's dominant baked colour.
    amb: [f32; 3],
    /// Lightmap probes and mesh vertices read.
    n: [usize; 2],
    /// The predicted palette, region by region.
    palette: Vec<place::Area>,
}

impl Made {
    /// Points, spots and area lights.
    fn kinds(&self) -> [usize; 3] {
        let mut k = [0; 3];
        for l in &self.lights {
            k[match l.shape {
                Shape::Point => 0,
                Shape::Spot { .. } => 1,
                Shape::Area { .. } => 2,
            }] += 1;
        }
        k
    }

    /// The predicted palette shift: the worst region's and the mean (fractions), over the
    /// regions a light reaches.
    fn shift(&self) -> (f32, f32) {
        let s: Vec<f32> = self.palette.iter().map(place::Area::shift).collect();
        let worst = s.iter().copied().fold(0.0f32, f32::max);
        #[allow(clippy::cast_precision_loss)] // a region count
        let mean = if s.is_empty() {
            0.0
        } else {
            s.iter().sum::<f32>() / s.len() as f32
        };
        (worst, mean)
    }
}

/// A level's light file: comment lines saying where it came from, then one light a line in the
/// engine's format (`placed_lights::parse`).
fn emit(lv: &levels::Level, m: &Made) -> String {
    let [points, spots, areas] = m.kinds();
    let game = m.lights.iter().filter(|l| l.weight.is_infinite()).count();
    let (worst, mean) = m.shift();
    let mut s = format!(
        "# {} (level {}): placed lights made by light-infer (crates/light-infer) from the game's\n# lightmaps; read by the engine's placed_lights (APH_LIGHT_PACK/{}).\n# {} points, {} spots, {} area lights ({} of them the game's own); dominant baked colour\n# ({:.3}, {:.3}, {:.3}); {} lightmap probes, {} mesh vertices.\n# Predicted palette over {} regions: worst shift {:.1}%, mean {:.2}%.\n",
        lv.name,
        lv.number,
        file_name(lv.number),
        points,
        spots,
        areas,
        game,
        m.amb[0],
        m.amb[1],
        m.amb[2],
        m.n[0],
        m.n[1],
        m.palette.len(),
        worst * 100.0,
        mean * 100.0,
    );
    for l in &m.lights {
        let head = format!(
            "{:.2} {:.2} {:.2} {:.2} {:.4} {:.4} {:.4} {:.3}",
            l.pos[0], l.pos[1], l.pos[2], l.radius, l.colour[0], l.colour[1], l.colour[2], l.baked
        );
        let _ = match l.shape {
            Shape::Point => writeln!(s, "point {head}"),
            Shape::Spot { dir, cos_outer } => writeln!(
                s,
                "spot {head} {:.4} {:.4} {:.4} {cos_outer:.4}",
                dir[0], dir[1], dir[2]
            ),
            Shape::Area { size } => writeln!(s, "area {head} {size:.2}"),
        };
    }
    s
}

/// The engine's name for level `n`'s light file (`placed_lights::file_name`).
fn file_name(n: u32) -> String {
    format!("level-{n:02}.lights")
}

/// A light's shape as the engine's float4 (`Placed::shape4`).
fn shape4(l: &Light) -> [f32; 4] {
    match l.shape {
        Shape::Point => [0.0; 4],
        Shape::Spot { dir, cos_outer } => [dir[0], dir[1], dir[2], cos_outer.clamp(1e-3, 0.999)],
        Shape::Area { size } => [0.0, 0.0, 0.0, -size.max(1e-3)],
    }
}

/// `--fx-params` values: 42 float4s, the eight lights nearest `cam` (by distance less radius)
/// from slot 17, their count in slot 33's x, their shapes from 34.
fn params(lights: &[Light], cam: [f32; 3]) -> String {
    const MAX: usize = 8;
    let gap = |l: &Light| {
        (0..3)
            .map(|k| (l.pos[k] - cam[k]).powi(2))
            .sum::<f32>()
            .sqrt()
            - l.radius
    };
    let mut near: Vec<&Light> = lights.iter().collect();
    near.sort_by(|a, b| gap(a).total_cmp(&gap(b)));
    near.truncate(MAX);
    let mut v = vec![0.0f32; 42 * 4];
    for (i, l) in near.iter().enumerate() {
        let a = (17 + 2 * i) * 4;
        v[a..a + 4].copy_from_slice(&[l.pos[0], l.pos[1], l.pos[2], l.radius]);
        v[a + 4..a + 8].copy_from_slice(&[l.colour[0], l.colour[1], l.colour[2], l.baked]);
        let s = (34 + i) * 4;
        v[s..s + 4].copy_from_slice(&shape4(l));
    }
    v[33 * 4] = near.len() as f32;
    v.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

fn fail(msg: &str) -> ! {
    eprintln!("light-infer: {msg}");
    std::process::exit(2);
}

/// A level's lights: the pools found in its lightmaps and, with `mesh`, a mesh dump's vertices
/// of those programs (each source on its own: their brightness scales differ), merged with the
/// game's own lights ([`merge`]), each one's baked share worked out over every sample. At most
/// 64.
fn level_lights(
    root: &Path,
    l: &levels::Level,
    mesh: Option<(&Path, &[&str])>,
    place_game: bool,
) -> Made {
    let (zones, lighting) = level::read(root, l.folder).unwrap_or_else(|e| fail(&e));
    let mut samples = level::probes(&zones, &lighting).unwrap_or_else(|e| fail(&e));
    let (mut lights, amb) = infer(&samples, &l.probes);
    let mut n = [samples.len(), 0];
    if let Some((dir, vps)) = mesh {
        let verts = gather(dir, vps);
        n[1] = verts.len();
        lights.extend(infer(&verts, &levels::MESH).0);
        samples.extend(verts);
    }
    let mut lights = merge(lights, game_lights(&level::game_lights(&zones)), place_game);
    place::calibrate(&mut lights, &samples);
    // The palette over the regions the lights reach (the rest keep the bake exactly).
    let reached: Vec<Vert> = samples
        .into_iter()
        .filter(|v| lights.iter().any(|l| reaches(l, v.p)))
        .collect();
    let palette = place::palette(&reached, &lights, REGION_MIN);
    Made {
        lights,
        amb,
        n,
        palette,
    }
}

/// A light file's lights (the engine's format, `placed_lights::parse`; lines that don't read
/// are skipped, as `pack` writes only good ones).
fn read_file(text: &str) -> Vec<Light> {
    text.lines()
        .filter_map(|line| {
            let line = line.split('#').next()?.trim();
            let mut w = line.split_whitespace();
            let kind = w.next()?;
            let v: Vec<f32> = w.map(str::parse).collect::<Result<_, _>>().ok()?;
            let shape = match (kind, v.len()) {
                ("point", 8) => Shape::Point,
                ("spot", 12) => Shape::Spot {
                    dir: [v[8], v[9], v[10]],
                    cos_outer: v[11],
                },
                ("area", 9) => Shape::Area { size: v[8] },
                _ => return None,
            };
            Some(Light {
                pos: [v[0], v[1], v[2]],
                radius: v[3],
                colour: [v[4], v[5], v[6]],
                weight: 1.0,
                baked: v[7],
                shape,
            })
        })
        .collect()
}

/// The predicted palette of a light file (one `pack` wrote, or one edited by hand) over the
/// level's lightmap probes the lights reach.
fn file_palette(root: &Path, l: &levels::Level, text: &str) -> Made {
    let (zones, lighting) = level::read(root, l.folder).unwrap_or_else(|e| fail(&e));
    let samples = level::probes(&zones, &lighting).unwrap_or_else(|e| fail(&e));
    let lights = read_file(text);
    let reached: Vec<Vert> = samples
        .iter()
        .copied()
        .filter(|v| lights.iter().any(|li| reaches(li, v.p)))
        .collect();
    Made {
        palette: place::palette(&reached, &lights, REGION_MIN),
        amb: place::dominant(&samples, REGION_MIN).1,
        n: [samples.len(), 0],
        lights,
    }
}

/// Inferred lights where no game light reaches (the game draws its own), and with `place` the
/// game's lights too, first. At most 64.
fn merge(mut inferred: Vec<Light>, game: Vec<Light>, place: bool) -> Vec<Light> {
    inferred.retain(|i| !game.iter().any(|g| reaches(g, i.pos)));
    if place {
        inferred.extend(game);
    }
    inferred.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    inferred.truncate(64);
    inferred
}

/// The game's lights as placed lights: authored, so first, and none of them in the bake. A
/// spot's stored cone values are taken as half-angles in radians, outer first (0.271 and 0.262
/// in the records read: the outer the wider).
fn game_lights(g: &[level::GameLight]) -> Vec<Light> {
    g.iter()
        .map(|l| Light {
            pos: l.pos,
            radius: l.radius,
            colour: l.colour,
            weight: f32::INFINITY,
            baked: 0.0,
            shape: l.spot.map_or(Shape::Point, |s| Shape::Spot {
                dir: s.dir,
                cos_outer: s.cone[0].clamp(0.0, 1.5).cos(),
            }),
        })
        .collect()
}

/// Whether a light reaches `p`.
fn reaches(l: &Light, p: [f32; 3]) -> bool {
    (0..3).map(|k| (l.pos[k] - p[k]).powi(2)).sum::<f32>() < l.radius * l.radius
}

/// `--mesh DIR VPS` among the arguments after the positional ones, and what is left.
fn mesh_arg(rest: &[String]) -> (Option<(&Path, Vec<&str>)>, Vec<&str>) {
    let mut left = Vec::new();
    let mut mesh = None;
    let mut i = 0;
    while i < rest.len() {
        if rest[i] == "--mesh" {
            let (Some(dir), Some(vps)) = (rest.get(i + 1), rest.get(i + 2)) else {
                fail("expected --mesh MESHDIR VP[,VP]...");
            };
            mesh = Some((Path::new(dir.as_str()), vps.split(',').collect()));
            i += 3;
        } else {
            left.push(rest[i].as_str());
            i += 1;
        }
    }
    (mesh, left)
}

const USAGE: &str = "light-infer levels | pack GAME_ROOT PACK_DIR [LEVEL...] [--mesh MESHDIR VPS] [--place-game-lights] | level GAME_ROOT LEVEL [--mesh MESHDIR VPS] [--place-game-lights] | params GAME_ROOT LEVEL X,Y,Z [--mesh MESHDIR VPS] [--place-game-lights] | check GAME_ROOT LEVEL FILE | palette CLASSIC.png REMASTERED.png [GRID] | survey MESHDIR [DRAWLOG]";

fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    let place_game = args.iter().any(|a| a == "--place-game-lights");
    args.retain(|a| a != "--place-game-lights");
    let find = |k: &str| {
        levels::find(k).unwrap_or_else(|| fail(&format!("no level {k} (light-infer levels)")))
    };
    match args.get(1).map(String::as_str) {
        Some("levels") => {
            for l in &levels::LEVELS {
                println!("{:2} {} {} {}", l.number, l.slug, l.folder, l.name);
            }
        }
        Some("pack") if args.len() >= 4 => {
            let root = Path::new(&args[2]);
            let out = Path::new(&args[3]);
            let (mesh, named) = mesh_arg(&args[4..]);
            let mesh = mesh.as_ref().map(|(d, v)| (*d, &v[..]));
            let chosen: Vec<&levels::Level> = if named.is_empty() {
                levels::LEVELS.iter().collect()
            } else {
                named.iter().map(|k| find(k)).collect()
            };
            std::fs::create_dir_all(out)
                .unwrap_or_else(|e| fail(&format!("{}: {e}", out.display())));
            for l in chosen {
                let m = level_lights(root, l, mesh, place_game);
                let [p, s, a] = m.kinds();
                let (worst, mean) = m.shift();
                if m.lights.is_empty() {
                    println!("{:2} {}: no lights", l.number, l.slug);
                    continue;
                }
                let path = out.join(file_name(l.number));
                std::fs::write(&path, emit(l, &m))
                    .unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())));
                println!(
                    "{:2} {}: {} lights ({p} points, {s} spots, {a} area), {} probes; palette over {} regions: worst {:.1}%, mean {:.2}%",
                    l.number,
                    l.slug,
                    m.lights.len(),
                    m.n[0],
                    m.palette.len(),
                    worst * 100.0,
                    mean * 100.0
                );
            }
        }
        Some("level") if args.len() >= 4 => {
            let l = find(&args[3]);
            let (mesh, _) = mesh_arg(&args[4..]);
            let m = level_lights(
                Path::new(&args[2]),
                l,
                mesh.as_ref().map(|(d, v)| (*d, &v[..])),
                place_game,
            );
            print!("{}", emit(l, &m));
        }
        Some("params") if args.len() >= 5 => {
            let l = find(&args[3]);
            let c: Vec<f32> = args[4].split(',').filter_map(|v| v.parse().ok()).collect();
            let [x, y, z] = c[..] else {
                fail("params: the camera as X,Y,Z");
            };
            let (mesh, _) = mesh_arg(&args[5..]);
            let m = level_lights(
                Path::new(&args[2]),
                l,
                mesh.as_ref().map(|(d, v)| (*d, &v[..])),
                place_game,
            );
            println!("{}", params(&m.lights, [x, y, z]));
        }
        Some("check") if args.len() >= 5 => {
            let l = find(&args[3]);
            let text = std::fs::read_to_string(&args[4])
                .unwrap_or_else(|e| fail(&format!("{}: {e}", args[4])));
            let m = file_palette(Path::new(&args[2]), l, &text);
            let [p, s, a] = m.kinds();
            let (worst, mean) = m.shift();
            println!(
                "{:2} {}: {} lights ({p} points, {s} spots, {a} area); palette over {} regions: worst {:.1}%, mean {:.2}%",
                l.number,
                l.slug,
                m.lights.len(),
                m.palette.len(),
                worst * 100.0,
                mean * 100.0
            );
            for r in &m.palette {
                println!(
                    "  region {},{} ({} probes): {:.3}/{:.3}/{:.3} -> {:.3}/{:.3}/{:.3} ({:+.1}% brightness)",
                    r.key.0,
                    r.key.1,
                    r.samples,
                    r.classic[0],
                    r.classic[1],
                    r.classic[2],
                    r.remastered[0],
                    r.remastered[1],
                    r.remastered[2],
                    (lum(r.remastered) / lum(r.classic).max(1e-4) - 1.0) * 100.0
                );
            }
        }
        Some("palette") if args.len() >= 4 => {
            let grid = args.get(4).and_then(|g| g.parse().ok()).unwrap_or(4);
            match palette::compare(Path::new(&args[2]), Path::new(&args[3]), grid) {
                Ok(r) => print!("{r}"),
                Err(e) => fail(&e),
            }
        }
        Some("survey") if args.len() >= 3 => {
            survey(Path::new(&args[2]), args.get(3).map(Path::new));
        }
        _ => fail(USAGE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, weight: f32) -> Light {
        Light {
            pos: [x, 0.0, 0.0],
            radius: 5.0,
            colour: [1.0; 3],
            weight,
            baked: 0.5,
            shape: Shape::Point,
        }
    }

    /// A pool a game light reaches is dropped; the game light itself goes in only when placed.
    #[test]
    fn game_lights_cover_their_pools_and_are_placed_only_when_asked() {
        let inferred = || vec![at(0.0, 2.0), at(20.0, 1.0)];
        let game = || {
            vec![Light {
                weight: f32::INFINITY,
                baked: 0.0,
                ..at(3.0, 0.0)
            }]
        };
        let m = merge(inferred(), game(), false);
        assert_eq!(m, vec![at(20.0, 1.0)]);
        let m = merge(inferred(), game(), true);
        assert_eq!(m.len(), 2);
        assert!(m[0].weight.is_infinite() && m[0].baked == 0.0);
        assert_eq!(m[1], at(20.0, 1.0));
    }

    #[test]
    fn a_games_spot_keeps_its_aim_and_cone() {
        let g = level::GameLight {
            name: "lamp".into(),
            pos: [0.0; 3],
            radius: 9.0,
            colour: [1.0; 3],
            spot: Some(level::Spot {
                dir: [0.0, -1.0, 0.0],
                cone: [0.271, 0.262],
            }),
        };
        let l = game_lights(&[g]);
        let Shape::Spot { dir, cos_outer } = l[0].shape else {
            panic!("{:?}", l[0].shape);
        };
        assert_eq!(dir, [0.0, -1.0, 0.0]);
        assert!((cos_outer - 0.271f32.cos()).abs() < 1e-6);
    }

    fn floor(f: impl Fn(f32, f32) -> f32) -> Vec<Vert> {
        let mut v = Vec::new();
        for x in 0..40u8 {
            for z in 0..40u8 {
                let p = [f32::from(x), 0.0, f32::from(z)];
                let c = f(p[0], p[2]);
                v.push(Vert {
                    p,
                    n: [0.0, 1.0, 0.0],
                    c: [c, c * 0.8, 0.2],
                    oriented: true,
                });
            }
        }
        v
    }

    #[test]
    fn a_bright_pool_on_a_dim_floor_becomes_one_point_light_above_it() {
        let v = floor(|x, z| 0.2 + 0.8 * (-((x - 10.0).powi(2) + (z - 30.0).powi(2)) / 8.0).exp());
        let (lights, amb) = infer(&v, &levels::MESH);
        assert!((amb[0] - 0.2).abs() < 1e-3);
        assert_eq!(lights.len(), 1, "{lights:?}");
        let l = &lights[0];
        assert_eq!(l.shape, Shape::Point);
        assert!((l.pos[0] - 10.0).abs() < 0.5 && (l.pos[2] - 30.0).abs() < 0.5);
        assert!(l.pos[1] > 0.0, "lifted off the floor");
        assert!(
            l.colour[0] > l.colour[1] && l.colour[2] < 0.01,
            "warm: {l:?}"
        );
    }

    #[test]
    fn a_broad_pool_becomes_an_area_light_and_the_file_reads_back() {
        let v = floor(|x, z| 0.2 + 0.5 * (-((x - 20.0).powi(2) + (z - 20.0).powi(2)) / 60.0).exp());
        let t = Tuning {
            compact: 3.0,
            ..levels::MESH
        };
        let (mut lights, amb) = infer(&v, &t);
        assert_eq!(lights.len(), 1, "{lights:?}");
        assert!(matches!(lights[0].shape, Shape::Area { size } if size > 2.0));
        place::calibrate(&mut lights, &v);
        let m = Made {
            palette: place::palette(&v, &lights, 1),
            lights,
            amb,
            n: [0, v.len()],
        };
        let text = emit(&levels::LEVELS[10], &m);
        assert!(text.starts_with("# Krell Canyon (level 11)"));
        let line = text.lines().find(|l| !l.starts_with('#')).unwrap();
        let words: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(words[0], "area");
        assert_eq!(words.len(), 10);
        assert!(words[1..].iter().all(|w| w.parse::<f32>().is_ok()));
        assert_eq!(file_name(11), "level-11.lights");
    }

    #[test]
    fn an_evenly_lit_level_has_no_lights() {
        let v: Vec<Vert> = (0..500u16)
            .map(|i| Vert {
                p: [f32::from(i), 0.0, 0.0],
                n: [0.0, 1.0, 0.0],
                c: [0.4; 3],
                oriented: true,
            })
            .collect();
        assert_eq!(infer(&v, &levels::MESH).0, Vec::<Light>::new());
    }

    #[test]
    fn params_carry_the_shapes_after_the_count() {
        let mut a = at(1.0, 1.0);
        a.shape = Shape::Area { size: 2.0 };
        let v: Vec<f32> = params(&[a], [0.0; 3])
            .split(',')
            .map(|s| s.parse().unwrap())
            .collect();
        assert_eq!(v.len(), 42 * 4);
        assert_eq!(v[33 * 4], 1.0);
        assert_eq!(v[34 * 4 + 3], -2.0);
    }
}
