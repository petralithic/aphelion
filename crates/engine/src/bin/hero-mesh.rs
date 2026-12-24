//! `hero-mesh`: the hero characters' and their weapons' meshes from a mesh dump, through Blender, ready for
//! `mesh-pack smooth` (crates/engine meshpack.rs).
//!
//! ```text
//! hero-mesh select DUMP OUT LIST...  the meshes each list names (games/acit/mesh-heroes/*.txt, mesh-weapons/*.txt),
//!                                    cloned from the dump into OUT/<list name>/ with their
//!                                    index.txt lines (added to what an earlier dump put there)
//! hero-mesh blender DIR OUT [--blender BIN] [--script FILE]
//!                                    every .glb of DIR through headless Blender (Perihelion's
//!                                    tools/blender/roundtrip.py), each checked to come back as the
//!                                    same mesh: every vertex register bit for bit and the same
//!                                    triangles (Blender may reorder them); a mesh that came back
//!                                    unchanged keeps the dump's file, in the game's order, since
//!                                    a surface's key follows it; index.txt copied
//! hero-mesh count DIR [PACK]         vertices and triangles of DIR's meshes, and of the same keys'
//!                                    replacements in PACK
//! hero-mesh info DUMP [--skinned]    one line a mesh for picking the lists: key, class, vertex
//!                                    program, surface, vertices, triangles, bind-pose bounds
//! hero-mesh obj DIR KEY OUT [PACK]   one mesh's bind-pose positions and triangles as Wavefront OBJ,
//!                                    the dump's or (with PACK) its replacement's, for a look
//! ```
//!
//! A hero list names meshes three ways, one a line (`#` starts a comment):
//!
//! ```text
//! surface 0123456789abcdef   every layout and version of one surface (the positions of its
//!                            triangle corners: depth, shadow and material passes alike)
//! mesh 0123456789abcdef      one dumped mesh
//! program 0123456789abcdef   every mesh the vertex program draws (the dump's `vertex_program`)
//! ```
//!
//! The route: `APH_MESH_DUMP_DIR` in a level with the hero on screen, `select`, `blender` (the
//! hand-edit stage: the dump opens in Blender as it was drawn, bones raw in `_ATTR<n>`), then
//! `mesh-pack smooth OUT/<name> PACK --only-skinned --levels N`, which subdivides with the
//! original vertices pinned, hard edges kept as creases, the texture coordinates interpolated
//! per side of a seam and new points between bones blending both ends' weights. Blender's own
//! subdivision is not used: it would average the raw bone index registers and pull the
//! outline in, off-model.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use perihelion_mesh::pack::{self, Pack};
use perihelion_mesh::{Mesh, glb, subdiv};
use serde_json::Value;

const USAGE: &str = "\
hero-mesh select DUMP OUT LIST...  the meshes each hero list names, cloned into OUT/<list name>/
hero-mesh blender DIR OUT [--blender BIN] [--script FILE]
                                   every .glb of DIR through headless Blender, checked to come back unchanged
hero-mesh count DIR [PACK]         vertices and triangles of DIR's meshes and of their replacements in PACK
hero-mesh info DUMP [--skinned]    key, class, program, surface, vertices, triangles and bounds of each mesh
hero-mesh obj DIR KEY OUT [PACK]   one mesh as OBJ (positions, triangles), the dump's or its replacement in PACK";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("select") => select(&args[1..]),
        Some("blender") => blender(&args[1..]),
        Some("count") => count(&args[1..]),
        Some("info") => info(&args[1..]),
        Some("obj") => obj(&args[1..]),
        Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => Err(USAGE.into()),
    };
    r.unwrap_or_else(|e| {
        eprintln!("hero-mesh: {e}");
        ExitCode::from(2)
    })
}

/// What a hero list names.
#[derive(Debug, Default, PartialEq, Eq)]
struct List {
    surfaces: HashSet<u64>,
    meshes: HashSet<u64>,
    programs: HashSet<u64>,
}

impl List {
    /// A list file's text.
    fn parse(text: &str) -> Result<Self, String> {
        let mut l = Self::default();
        for (n, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let bad = || {
                format!(
                    "line {}: `{line}`: want surface|mesh|program and 16 hex digits",
                    n + 1
                )
            };
            let (kind, key) = line.split_once(char::is_whitespace).ok_or_else(bad)?;
            let key = pack::parse_key(key.trim()).ok_or_else(bad)?;
            match kind {
                "surface" => l.surfaces.insert(key),
                "mesh" => l.meshes.insert(key),
                "program" => l.programs.insert(key),
                _ => return Err(bad()),
            };
        }
        Ok(l)
    }

    fn is_empty(&self) -> bool {
        self.surfaces.is_empty() && self.meshes.is_empty() && self.programs.is_empty()
    }

    /// Whether the list takes a dumped mesh: its key, its surface or its vertex program.
    fn takes(&self, key: u64, m: &Mesh, extras: &Value) -> bool {
        self.meshes.contains(&key)
            || (!self.programs.is_empty()
                && extras
                    .get("vertex_program")
                    .and_then(Value::as_str)
                    .and_then(pack::parse_key)
                    .is_some_and(|p| self.programs.contains(&p)))
            || (!self.surfaces.is_empty() && self.surfaces.contains(&subdiv::surface_key(m)))
    }
}

/// The `.glb` files of `dir` named by a key, sorted.
fn glb_files(dir: &Path) -> Result<Vec<(u64, PathBuf)>, String> {
    let mut v: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("glb")))
        .filter_map(|p| {
            let key = pack::parse_key(&p.file_stem()?.to_string_lossy())?;
            Some((key, p))
        })
        .collect();
    v.sort();
    Ok(v)
}

/// A dumped mesh as drawn, and its extras.
fn read_dump(p: &Path) -> Result<(Mesh, Value), String> {
    let g = std::fs::read(p)
        .map_err(|e| format!("{}: {e}", p.display()))
        .and_then(|b| glb::read(&b))?;
    let m = pack::mesh_of_dump(&g).ok_or_else(|| format!("{}: not a mesh dump", p.display()))?;
    Ok((m, g.extras.unwrap_or(Value::Null)))
}

/// A dump's `index.txt` lines by key (`key class vertices triangles layout note`).
fn index_lines(dir: &Path) -> BTreeMap<u64, String> {
    std::fs::read_to_string(dir.join("index.txt"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| Some((pack::parse_key(l.split_whitespace().next()?)?, l.to_owned())))
        .collect()
}

fn write_index(dir: &Path, lines: &BTreeMap<u64, String>, keys: &[u64]) -> Result<(), String> {
    let mut text = String::new();
    for k in keys {
        if let Some(l) = lines.get(k) {
            text.push_str(l);
            text.push('\n');
        }
    }
    let p = dir.join("index.txt");
    std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))
}

/// `select DUMP OUT LIST...`.
fn select(args: &[String]) -> Result<ExitCode, String> {
    let [dump, out, lists @ ..] = args else {
        return Err(USAGE.into());
    };
    if lists.is_empty() {
        return Err(USAGE.into());
    }
    let (dump, out) = (Path::new(dump), Path::new(out));
    let mut named: Vec<(String, List)> = Vec::new();
    for l in lists {
        let p = Path::new(l);
        let name = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{l}: no file name"))?;
        let list = std::fs::read_to_string(p)
            .map_err(|e| format!("{l}: {e}"))
            .and_then(|t| List::parse(&t).map_err(|e| format!("{l}: {e}")))?;
        if list.is_empty() {
            return Err(format!("{l}: names nothing"));
        }
        named.push((name, list));
    }
    let index = index_lines(dump);
    let mut taken: Vec<Vec<u64>> = vec![Vec::new(); named.len()];
    let mut totals = vec![(0usize, 0usize); named.len()];
    let mut errors = 0usize;
    for (key, p) in glb_files(dump)? {
        let (m, extras) = match read_dump(&p) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("error: {e}");
                errors += 1;
                continue;
            }
        };
        for (i, (name, list)) in named.iter().enumerate() {
            if !list.takes(key, &m, &extras) {
                continue;
            }
            let dir = out.join(name);
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            // std::fs::copy clones on APFS: no second copy of the bytes.
            let to = dir.join(format!("{}.glb", pack::key_name(key)));
            std::fs::copy(&p, &to).map_err(|e| format!("{}: {e}", to.display()))?;
            taken[i].push(key);
            totals[i].0 += m.vertex_count();
            totals[i].1 += m.triangle_count();
        }
    }
    for (i, (name, _)) in named.iter().enumerate() {
        if !taken[i].is_empty() {
            // A folder another dump already filled (one hero seen in two levels) keeps its lines.
            let dir = out.join(name);
            let mut lines = index_lines(&dir);
            let mut keys: Vec<u64> = lines.keys().copied().collect();
            for k in &taken[i] {
                if let Some(l) = index.get(k) {
                    lines.insert(*k, l.clone());
                }
                keys.push(*k);
            }
            keys.sort_unstable();
            keys.dedup();
            write_index(&dir, &lines, &keys)?;
        }
        println!(
            "{name}: {} meshes, {} vertices, {} triangles",
            taken[i].len(),
            totals[i].0,
            totals[i].1
        );
    }
    Ok(if errors == 0 && taken.iter().all(|t| !t.is_empty()) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// How a mesh came back from Blender.
#[derive(Debug, PartialEq, Eq)]
enum Same {
    /// Byte for byte: the same key.
    Identical,
    /// The same vertices and triangles, in another order.
    Reordered,
    /// Every other register bit for bit and the same triangles, but the normals re-encoded by
    /// Blender (unit length, its custom-normal precision): no direction moved more than
    /// [`NORMAL_SLACK`]. The dump's own file is kept, so the game's normals reach the pack.
    Renormalized,
    /// Something changed; what.
    Differs(String),
}

/// The most a normal's direction (each component at unit length) may move through Blender and
/// still be the game's normal: Blender keeps custom normals normalized and to about 1e-3 a
/// component (the weapons' moved up to 7.7e-4, under 0.05 degrees).
const NORMAL_SLACK: f32 = 1e-3;

/// A normal's direction at unit length.
fn unit(n: &[f32; 4]) -> [f32; 3] {
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if l > 0.0 {
        [n[0] / l, n[1] / l, n[2] / l]
    } else {
        [0.0; 3]
    }
}

/// Each triangle as its three corners' register bits (the `skip` slot left out), rotated to start
/// at its least corner (winding kept), the list sorted.
fn triangles(m: &Mesh, skip: Option<usize>) -> Vec<[Vec<u32>; 3]> {
    let slots: Vec<usize> = (0..m.attrs.len()).filter(|&s| Some(s) != skip).collect();
    let corner = |i: u32| -> Vec<u32> {
        slots
            .iter()
            .flat_map(|&s| m.get(i as usize, s).map(f32::to_bits))
            .collect()
    };
    let mut v: Vec<[Vec<u32>; 3]> = m
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|&[a, b, c]| {
            let c = [corner(a), corner(b), corner(c)];
            let k = (0..3).min_by(|&a, &b| c[a].cmp(&c[b])).unwrap_or(0);
            [c[k].clone(), c[(k + 1) % 3].clone(), c[(k + 2) % 3].clone()]
        })
        .collect();
    v.sort_unstable();
    v
}

/// Each used vertex's other registers (and its normal's fourth lane) with the normals they carry (sorted), for matching normals
/// across a reorder: a hard edge's corners share everything but the normal.
fn normals_by_vertex(m: &Mesh, n: usize) -> BTreeMap<Vec<u32>, Vec<[f32; 4]>> {
    let mut map: BTreeMap<Vec<u32>, Vec<[f32; 4]>> = BTreeMap::new();
    let used: std::collections::BTreeSet<u32> = m.indices.iter().copied().collect();
    for v in used {
        // The normal's fourth lane is no direction: it must come back bit for bit too.
        let nv = m.get(v as usize, n);
        let rest = (0..m.attrs.len())
            .filter(|&s| s != n)
            .flat_map(|s| m.get(v as usize, s).map(f32::to_bits))
            .chain([nv[3].to_bits()])
            .collect();
        map.entry(rest).or_default().push(nv);
    }
    // By direction, not raw value: Blender renormalizes, which can reorder raw lengths.
    for ns in map.values_mut() {
        ns.sort_by(|a, b| {
            let (ua, ub) = (unit(a), unit(b));
            (0..3)
                .map(|c| ua[c].total_cmp(&ub[c]))
                .find(|o| o.is_ne())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    map
}

fn compare(a: &Mesh, b: &Mesh) -> Same {
    if a.attrs != b.attrs {
        return Same::Differs(format!("layout {:?} came back as {:?}", a.attrs, b.attrs));
    }
    if a.key() == b.key() {
        return Same::Identical;
    }
    if a.triangle_count() != b.triangle_count() {
        return Same::Differs(format!(
            "{} triangles came back as {}",
            a.triangle_count(),
            b.triangle_count()
        ));
    }
    if triangles(a, None) == triangles(b, None) {
        return Same::Reordered;
    }
    let changed = || Same::Differs("vertex values or triangles changed".into());
    let Some(n) = a.semantics().normal else {
        return changed();
    };
    if triangles(a, Some(n)) != triangles(b, Some(n)) {
        return changed();
    }
    let (na, nb) = (normals_by_vertex(a, n), normals_by_vertex(b, n));
    let paired = na.len() == nb.len()
        && na
            .iter()
            .zip(&nb)
            .all(|((ka, va), (kb, vb))| ka == kb && va.len() == vb.len());
    if !paired {
        return changed();
    }
    let moved = na
        .values()
        .zip(nb.values())
        .flat_map(|(va, vb)| va.iter().zip(vb))
        .flat_map(|(x, y)| {
            let (x, y) = (unit(x), unit(y));
            (0..3).map(move |c| (x[c] - y[c]).abs())
        })
        // A NaN (a broken normal) counts as moved all the way, never as within the slack.
        .fold(
            0f32,
            |m, d| if d.is_nan() { f32::INFINITY } else { m.max(d) },
        );
    if moved <= NORMAL_SLACK {
        Same::Renormalized
    } else {
        Same::Differs(format!("a normal moved {moved:.2e}"))
    }
}

/// Perihelion's Blender round trip script, beside this checkout.
fn default_script() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join("Projects/perihelion/tools/blender/roundtrip.py")
}

/// `blender DIR OUT [--blender BIN] [--script FILE]`.
fn blender(args: &[String]) -> Result<ExitCode, String> {
    let [src, dst, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let (mut bin, mut script) = (PathBuf::from("blender"), default_script());
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let v = it.next().ok_or(format!("{a} needs a value"))?;
        match a.as_str() {
            "--blender" => bin = PathBuf::from(v),
            "--script" => script = PathBuf::from(v),
            _ => return Err(format!("unknown option {a}\n{USAGE}")),
        }
    }
    if !script.is_file() {
        return Err(format!(
            "{}: no Blender script (--script FILE)",
            script.display()
        ));
    }
    let (src, dst) = (Path::new(src), Path::new(dst));
    std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    // Blender writes into OUT and a match copies the dump there: OUT must not be the dump.
    if src.canonicalize().ok() == dst.canonicalize().ok() {
        return Err(format!("{}: OUT is the dump folder", dst.display()));
    }
    let (mut identical, mut reordered, mut renormalized, mut failed) =
        (0usize, 0usize, 0usize, Vec::new());
    let files = glb_files(src)?;
    for (key, p) in &files {
        let name = format!("{}.glb", pack::key_name(*key));
        let out = dst.join(&name);
        // A file left by an earlier run must not pass for this one.
        if let Err(e) = std::fs::remove_file(&out)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("{}: {e}", out.display()));
        }
        let run = Command::new(&bin)
            // A script that raises fails the run (Blender exits 0 otherwise).
            .args([
                "-b",
                "--factory-startup",
                "-noaudio",
                "--python-exit-code",
                "1",
                "-P",
            ])
            .arg(&script)
            .arg("--")
            .args([p, &out])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("{}: {e}", bin.display()))?;
        if !run.status.success() || !out.is_file() {
            let err = String::from_utf8_lossy(&run.stderr);
            let tail: Vec<&str> = err.lines().rev().take(3).collect();
            failed.push(format!("{name}: Blender failed: {}", tail.join(" | ")));
            continue;
        }
        let same = read_dump(p).and_then(|(a, _)| read_dump(&out).map(|(b, _)| compare(&a, &b)));
        match same {
            // The same mesh came back: keep the dump's own file, in the game's order (a surface's
            // key is its corners in triangle order, and the layouts of a surface group by it) and
            // with the dump's exact attribute columns (a newer reader rebuilds a register from
            // Blender's standard attributes and can round it differently).
            Ok(s @ (Same::Identical | Same::Reordered | Same::Renormalized)) => {
                match std::fs::copy(p, &out) {
                    Ok(_) if s == Same::Identical => identical += 1,
                    Ok(_) if s == Same::Reordered => reordered += 1,
                    Ok(_) => renormalized += 1,
                    Err(e) => failed.push(format!("{name}: {e}")),
                }
            }
            Ok(Same::Differs(why)) => failed.push(format!("{name}: {why}")),
            Err(e) => failed.push(format!("{name}: {e}")),
        }
    }
    let keys: Vec<u64> = files.iter().map(|(k, _)| *k).collect();
    write_index(dst, &index_lines(src), &keys)?;
    for f in &failed {
        println!("error: {f}");
    }
    println!(
        "{} meshes through Blender: {identical} identical, {reordered} the same triangles reordered, {renormalized} with only the normals re-encoded, {} failed",
        files.len(),
        failed.len()
    );
    Ok(if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// `count DIR [PACK]`.
fn count(args: &[String]) -> Result<ExitCode, String> {
    let (dir, pack) = match args {
        [d] => (Path::new(d), None),
        [d, p] => (Path::new(d), Some(Pack::open(Path::new(p))?)),
        _ => return Err(USAGE.into()),
    };
    let (mut n, mut v, mut t) = (0usize, 0usize, 0usize);
    let (mut pn, mut pv, mut pt, mut pv0, mut pt0) = (0usize, 0usize, 0usize, 0usize, 0usize);
    // The largest move of a replacement's bounds against its original's, as a share of the
    // original's largest side: the outline's extent, kept when it's near 0.
    let mut grow = 0f32;
    for (key, p) in glb_files(dir)? {
        let (m, _) = read_dump(&p)?;
        n += 1;
        v += m.vertex_count();
        t += m.triangle_count();
        if let Some(pk) = pack.as_ref().filter(|pk| pk.contains(key)) {
            let g = pk.load(key)?;
            pn += 1;
            pv += g.positions.len();
            pt += g.indices.len() / 3;
            pv0 += m.vertex_count();
            pt0 += m.triangle_count();
            if m.vertex_count() == 0 || g.positions.is_empty() {
                continue;
            }
            let pos = m.semantics().position;
            let (lo, hi) = bounds((0..m.vertex_count()).map(|v| {
                let q = m.get(v, pos);
                [q[0], q[1], q[2]]
            }));
            let (nlo, nhi) = bounds(g.positions.iter().copied());
            let size = (0..3)
                .map(|c| hi[c] - lo[c])
                .fold(f32::MIN_POSITIVE, f32::max);
            for c in 0..3 {
                grow = grow.max((nlo[c] - lo[c]).abs().max((nhi[c] - hi[c]).abs()) / size);
            }
        }
    }
    let mut line = format!("{n} meshes: {v} vertices, {t} triangles");
    if pack.is_some() {
        let ratio = |a: usize, b: usize| {
            if b == 0 {
                0.0
            } else {
                #[allow(clippy::cast_precision_loss)]
                let r = a as f64 / b as f64;
                r
            }
        };
        let _ = write!(
            line,
            "; {pn} in the pack: {pv0} -> {pv} vertices ({:.2}x), {pt0} -> {pt} triangles ({:.2}x), bounds moved at most {:.3}%",
            ratio(pv, pv0),
            ratio(pt, pt0),
            grow * 100.0
        );
    }
    println!("{line}");
    Ok(ExitCode::SUCCESS)
}

/// The least and greatest corner of a set of points.
fn bounds(ps: impl Iterator<Item = [f32; 3]>) -> ([f32; 3], [f32; 3]) {
    ps.fold(([f32::MAX; 3], [f32::MIN; 3]), |(mut lo, mut hi), q| {
        for c in 0..3 {
            lo[c] = lo[c].min(q[c]);
            hi[c] = hi[c].max(q[c]);
        }
        (lo, hi)
    })
}

/// `info DUMP [--skinned]`.
fn info(args: &[String]) -> Result<ExitCode, String> {
    let (dump, skinned) = match args {
        [d] => (Path::new(d), false),
        [d, f] if f == "--skinned" => (Path::new(d), true),
        _ => return Err(USAGE.into()),
    };
    println!("key class program surface vertices triangles min max");
    for (key, p) in glb_files(dump)? {
        let (m, extras) = read_dump(&p)?;
        let class = extras.get("class").and_then(Value::as_str).unwrap_or("-");
        if skinned && class != "skinned" {
            continue;
        }
        let pos = m.semantics().position;
        let (lo, hi) = bounds((0..m.vertex_count()).map(|v| {
            let q = m.get(v, pos);
            [q[0], q[1], q[2]]
        }));
        println!(
            "{} {class} {} {} {} {} {:.0},{:.0},{:.0} {:.0},{:.0},{:.0}",
            pack::key_name(key),
            extras
                .get("vertex_program")
                .and_then(Value::as_str)
                .unwrap_or("-"),
            pack::key_name(subdiv::surface_key(&m)),
            m.vertex_count(),
            m.triangle_count(),
            lo[0],
            lo[1],
            lo[2],
            hi[0],
            hi[1],
            hi[2]
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn obj(args: &[String]) -> Result<ExitCode, String> {
    let (dir, key, out, pk) = match args {
        [d, k, o] => (d, k, o, None),
        [d, k, o, p] => (d, k, o, Some(Pack::open(Path::new(p))?)),
        _ => return Err(USAGE.into()),
    };
    let k = pack::parse_key(key).ok_or_else(|| format!("{key}: not a mesh key"))?;
    let (pos, idx): (Vec<[f32; 3]>, Vec<u32>) = if let Some(pk) = pk {
        let g = pk.load(k)?;
        (g.positions, g.indices)
    } else {
        let (m, _) = read_dump(&Path::new(dir).join(format!("{}.glb", pack::key_name(k))))?;
        let s = m.semantics().position;
        let p = (0..m.vertex_count())
            .map(|v| {
                let q = m.get(v, s);
                [q[0], q[1], q[2]]
            })
            .collect();
        (p, m.indices.clone())
    };
    let mut s = String::new();
    for p in &pos {
        let _ = writeln!(s, "v {} {} {}", p[0], p[1], p[2]);
    }
    for &[a, b, c] in idx.as_chunks::<3>().0 {
        let _ = writeln!(s, "f {} {} {}", a + 1, b + 1, c + 1);
    }
    std::fs::write(out, s).map_err(|e| format!("{out}: {e}"))?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tri_mesh() -> Mesh {
        // Two triangles, registers 0 (position) and 2 (normal).
        let v = |x: f32| [[x, 0.0, 1.0, 1.0], [0.0, 0.0, 1.0, 0.0]];
        Mesh {
            attrs: vec![0, 2],
            verts: [0.0, 1.0, 2.0, 3.0].into_iter().flat_map(v).collect(),
            indices: vec![0, 1, 2, 1, 3, 2],
        }
    }

    #[test]
    fn lists_parse_and_refuse_bad_lines() {
        let l = List::parse(
            "# Ratchet\nsurface f3a6c59a6dbb55d4  # head\n\nmesh 00000000000000AB\nprogram 2dfa0759cc395ea4\n",
        )
        .unwrap();
        assert!(l.surfaces.contains(&0xf3a6_c59a_6dbb_55d4));
        assert!(l.meshes.contains(&0xab));
        assert!(l.programs.contains(&0x2dfa_0759_cc39_5ea4));
        assert!(List::parse("surface f3a6").is_err());
        assert!(List::parse("bone f3a6c59a6dbb55d4").is_err());
        assert!(List::parse("f3a6c59a6dbb55d4").is_err());
        assert!(List::parse("# nothing\n").unwrap().is_empty());
    }

    #[test]
    fn a_list_takes_by_mesh_surface_or_program() {
        let m = tri_mesh();
        let extras = serde_json::json!({ "vertex_program": "2dfa0759cc395ea4" });
        let by = |t: &str| List::parse(t).unwrap().takes(7, &m, &extras);
        assert!(by("mesh 0000000000000007"));
        assert!(!by("mesh 0000000000000008"));
        assert!(by(&format!(
            "surface {}",
            pack::key_name(subdiv::surface_key(&m))
        )));
        assert!(by("program 2dfa0759cc395ea4"));
        assert!(!by("program 1a75000000000000"));
    }

    #[test]
    fn reordered_or_renormalized_is_the_same_mesh_and_moved_vertices_are_not() {
        let a = tri_mesh();
        assert_eq!(compare(&a, &a), Same::Identical);
        // The vertices in another order, the triangles in another order and rotated.
        let mut b = tri_mesh();
        let order = [3usize, 2, 1, 0];
        b.verts = order
            .iter()
            .flat_map(|&v| a.verts[v * 2..v * 2 + 2].to_vec())
            .collect();
        let at = |v: u32| order.iter().position(|&o| o == v as usize).unwrap() as u32;
        b.indices = vec![at(3), at(2), at(1), at(2), at(0), at(1)];
        assert_eq!(compare(&a, &b), Same::Reordered);
        // Winding flipped is a change.
        let mut c = tri_mesh();
        c.indices = vec![0, 2, 1, 1, 3, 2];
        assert!(matches!(compare(&a, &c), Same::Differs(_)));
        // One bit of one register is a change.
        let mut d = tri_mesh();
        d.verts[1][3] = 1.0;
        assert!(matches!(compare(&a, &d), Same::Differs(_)));
        // A normal re-encoded in its last bits (as Blender does), reordered too, is the same
        // mesh; the position moving by as little is not.
        let mut e = b.clone();
        e.verts[1][2] = f32::from_bits(1.0f32.to_bits() - 3);
        assert_eq!(compare(&a, &e), Same::Renormalized);
        let mut f = tri_mesh();
        f.verts[2][0] = f32::from_bits(1.0f32.to_bits() + 3);
        assert!(matches!(compare(&a, &f), Same::Differs(_)));
    }

    #[test]
    fn the_shipped_lists_parse() {
        let games = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../games/acit");
        for (dir, want) in [("mesh-heroes", 3), ("mesh-weapons", 2)] {
            let mut n = 0;
            for e in std::fs::read_dir(games.join(dir)).unwrap().flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "txt") {
                    let l = List::parse(&std::fs::read_to_string(&p).unwrap()).unwrap();
                    assert!(!l.is_empty(), "{} names nothing", p.display());
                    n += 1;
                }
            }
            assert_eq!(n, want, "{dir}");
        }
    }
}
