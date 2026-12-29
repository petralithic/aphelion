//! A level's static scene from its files.
//!
//! They are `packed/levels/<folder>/level_cached.psarc` and `level_uncached.psarc`. Every offset below is
//! big-endian and counts from the IGHW file it is in.

use std::collections::HashMap;
use std::path::Path;

use aphelion_files::psarc::Psarc;

use crate::ighw::{Be, Ighw, cmp, table};
use crate::material;
use crate::scene::{
    Environment, Fog, Format, Instance, Kind, LightBox, Material, Mesh, Model, NONE, Scene, Sky,
    SkyLayer, SkyVertex, Texture, Vertex, Water, oct,
};

/// The files a level's static scene comes from.
#[derive(Default)]
pub struct Files {
    pub lookup: Vec<u8>,
    pub shaders: Vec<u8>,
    pub textures: Vec<u8>,
    pub highmips: Vec<u8>,
    pub ties: Vec<u8>,
    pub shrubs: Vec<u8>,
    pub foliages: Vec<u8>,
    pub mobys: Vec<u8>,
    pub zones: Vec<u8>,
    pub lighting: Vec<u8>,
    pub region: Vec<u8>,
    pub sky: Vec<u8>,
}

impl Files {
    /// Reads level `folder` (as `zolar_forest`) from the game's `USRDIR`.
    ///
    /// # Errors
    /// When an archive can't be read or lacks a file every level has.
    pub fn open(usrdir: &Path, folder: &str) -> Result<Self, String> {
        let dir = usrdir.join("packed/levels").join(folder);
        let open = |f: &str| {
            let p = dir.join(f);
            Psarc::open(&p).map_err(|e| format!("{}: {e}", p.display()))
        };
        let (cached, uncached) = (open("level_cached.psarc")?, open("level_uncached.psarc")?);
        let get = |a: &Psarc, f: &str| {
            a.read_named_up_to(&format!("/built/levels/{folder}/{f}"), 1 << 30)
                .map_err(|e| format!("{folder}/{f}: {e}"))
        };
        let need = |f: &str| get(&cached, f)?.ok_or_else(|| format!("{folder}: no {f}"));
        let may = |f: &str| get(&cached, f).map(Option::unwrap_or_default);
        Ok(Self {
            lookup: need("assetlookup.dat")?,
            shaders: need("shaders.dat")?,
            textures: need("textures.dat")?,
            highmips: get(&uncached, "highmips.dat")?.unwrap_or_default(),
            ties: may("ties.dat")?,
            shrubs: may("shrubs.dat")?,
            foliages: may("foliages.dat")?,
            mobys: may("mobys.dat")?,
            zones: need("zones.dat")?,
            lighting: may("lighting.dat")?,
            region: may("default/region.dat")?,
            sky: may("default/sky.dat")?,
        })
    }
}

/// The tables that tie ids in the files to indices in the [`Scene`].
#[derive(Default)]
pub struct Ids {
    /// By the texture's own id.
    pub textures: HashMap<u32, u32>,
    pub materials: HashMap<u64, u32>,
    pub models: HashMap<u64, u32>,
}

/// Reads a level's whole static scene.
///
/// # Errors
/// When a file every level has isn't an IGHW file.
pub fn read(f: &Files) -> Result<(Scene, Ids), String> {
    let lookup = Ighw::new(&f.lookup).ok_or("assetlookup.dat: not an IGHW file")?;
    let mut s = Scene::default();
    let mut ids = Ids::default();
    textures(f, lookup, &mut s, &mut ids);
    for (id, file) in table(lookup.section(0x1D100), &f.shaders) {
        let m = file.map_or_else(material::missing, |x| material::read(x, &ids.textures));
        ids.materials.insert(id, s.materials.len() as u32);
        s.materials.push(m);
    }
    share_maps(&mut s.materials);
    for (section, data, read) in [
        (0x1D300, &f.ties, tie as Read),
        (0x1D500, &f.shrubs, shrub),
        (0x1D400, &f.foliages, foliage),
        (0x1D600, &f.mobys, moby),
    ] {
        for (id, file) in table(lookup.section(section), data) {
            let Some(file) = file else { continue };
            let used: Vec<u32> = file
                .section(0x5600)
                .records(8)
                .map(|r| ids.materials.get(&r.u64(0)).copied().unwrap_or(NONE))
                .collect();
            ids.models.insert(id, s.models.len() as u32);
            read(file, &used, &mut s);
        }
    }
    let lighting: HashMap<u64, Be> = lookup
        .section(0x1DB00)
        .records(16)
        .map(|r| {
            let (o, n) = (r.u32(8) as usize, r.u32(12) as usize);
            (r.u64(0), Be(&f.lighting).sub(o, n))
        })
        .collect();
    // The region names its zones: a list of NUL-ended names, beside one of their ids.
    let names: HashMap<u64, String> = Ighw::new(&f.region).map_or_else(HashMap::new, |r| {
        let text = r.section(0x1CF00).0.split(|&c| c == 0);
        r.section(0x1C010)
            .records(8)
            .map(|i| i.u64(0))
            .zip(text.map(|t| String::from_utf8_lossy(t).into_owned()))
            .collect()
    });
    for (id, file) in table(lookup.section(0x1DA00), &f.zones) {
        if let Some(z) = file {
            let light = lighting.get(&id).copied().unwrap_or(Be(&[]));
            read_zone(z, s.zones.len() as u32, light, &ids, &mut s);
            s.zones.push(names.get(&id).cloned().unwrap_or_default());
        }
    }
    if let Some(r) = Ighw::new(&f.region) {
        region(r, &f.sky, &mut s);
    }
    Ok((s, ids))
}

type Read = fn(Ighw, &[u32], &mut Scene);

/// A material can name a texture the level doesn't have under that id, while another material
/// has the same picture (by the artists' path) under another: Ratchet's body does, and his ears.
fn share_maps(materials: &mut [Material]) {
    let known: HashMap<String, u32> = materials
        .iter()
        .flat_map(|m| m.map_names.iter().cloned().zip(m.maps))
        .filter(|(name, map)| !name.is_empty() && *map != NONE)
        .collect();
    for m in materials {
        // The colour map only: the others can be left out on purpose.
        if m.maps[0] == NONE
            && let Some(&map) = known.get(&m.map_names[0])
        {
            m.maps[0] = map;
        }
    }
}

/// One texture from its bytes: every level that is there. Uncompressed ones are unswizzled into
/// RGBA; formats no material uses are left out.
fn texture(format: u8, w: u32, h: u32, mips: u32, data: &[u8]) -> Option<Texture> {
    let (fmt, texel) = match format & 0x1f {
        6 => (Format::Bc1, 0),
        7 => (Format::Bc2, 0),
        8 => (Format::Bc3, 0),
        5 => (Format::Rgba8, 4),
        3 | 0xb => (Format::Rgba8, 2),
        1 => (Format::Rgba8, 1),
        _ => return None,
    };
    let mut out = Vec::new();
    let (mut at, mut n) = (0, 0);
    let (mut lw, mut lh) = (w, h);
    while n < mips.max(1) {
        let bytes = if texel == 0 {
            fmt.level_bytes(lw, lh)
        } else {
            (lw * lh) as usize * texel
        };
        let Some(level) = data.get(at..at + bytes) else {
            break;
        };
        if texel == 0 {
            out.extend_from_slice(level);
        } else {
            unswizzle(format & 0x1f, lw, lh, level, &mut out);
        }
        at += bytes;
        n += 1;
        if lw == 1 && lh == 1 {
            break;
        }
        (lw, lh) = ((lw / 2).max(1), (lh / 2).max(1));
    }
    (n > 0).then_some(Texture {
        format: fmt,
        width: w,
        height: h,
        mips: n,
        data: out,
    })
}

/// The texel index of (x, y) in the RSX's swizzled order: the bits of both, interleaved up to
/// the smaller side, then the rest of the longer one.
const fn swizzled(x: u32, y: u32, w: u32, h: u32) -> usize {
    let (mut o, mut bit, mut k) = (0, 0, 0);
    while (1 << k) < w || (1 << k) < h {
        if (1 << k) < w {
            o |= (x >> k & 1) << bit;
            bit += 1;
        }
        if (1 << k) < h {
            o |= (y >> k & 1) << bit;
            bit += 1;
        }
        k += 1;
    }
    o as usize
}

fn unswizzle(format: u8, w: u32, h: u32, level: &[u8], out: &mut Vec<u8>) {
    let d = Be(level);
    for y in 0..h {
        for x in 0..w {
            let i = swizzled(x, y, w, h);
            out.extend_from_slice(&match format {
                5 => {
                    let [a, r, g, b] = d.u32(i * 4).to_be_bytes();
                    [r, g, b, a]
                }
                3 => {
                    let v = d.u16(i * 2);
                    let n = |s: u16| ((v >> s & 15) * 17) as u8;
                    [n(8), n(4), n(0), n(12)]
                }
                0xb => [d.u8(i * 2 + 1), d.u8(i * 2), 0, 255],
                _ => [d.u8(i); 4],
            });
        }
    }
}

fn textures(f: &Files, lookup: Ighw, s: &mut Scene, ids: &mut Ids) {
    let dims = lookup.section(0x1D140);
    let (low, high) = (lookup.section(0x1D180), lookup.section(0x1D1C0));
    for (i, d) in dims.records(4).enumerate() {
        let span = |t: Be, data: &'_ [u8]| {
            let r = t.sub(i * 16, 16);
            Be(data)
                .sub(r.u32(8) as usize, r.u32(12) as usize)
                .0
                .to_vec()
        };
        let mut data = span(high, &f.highmips);
        let lows = span(low, &f.textures);
        // Without its top level (not streamed) the chain starts one down.
        let top = data.is_empty() && !lows.is_empty();
        data.extend(lows);
        let (w, h) = (1u32 << d.u8(2).min(13), 1u32 << d.u8(3).min(13));
        let full = u32::from(d.u8(1));
        let whole = texture(d.u8(0), w, h, full, &data);
        let t = if top && whole.as_ref().is_none_or(|t| t.mips < full) {
            texture(
                d.u8(0),
                (w / 2).max(1),
                (h / 2).max(1),
                full.saturating_sub(1),
                &data,
            )
            .or(whole)
        } else {
            whole
        };
        // The materials name a texture by the second half of its id.
        ids.textures
            .insert(low.u32(i * 16 + 4), s.textures.len() as u32);
        s.textures.push(t.unwrap_or_else(Texture::white));
    }
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The end of a model being read: its bounds from its vertices.
fn close(s: &mut Scene, name: String, kind: Kind, mesh0: usize, vertex0: usize, joints: u32) {
    let v = &s.vertices[vertex0..];
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for p in v.iter().map(|v| v.position) {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    if v.is_empty() {
        (lo, hi) = ([0.0; 3], [0.0; 3]);
    }
    let centre: [f32; 3] = std::array::from_fn(|k| f32::midpoint(lo[k], hi[k]));
    let radius = v
        .iter()
        .map(|v| {
            let d: [f32; 3] = std::array::from_fn(|k| v.position[k] - centre[k]);
            let card = if kind == Kind::Foliage {
                v.uv2[0].hypot(v.uv2[1])
            } else {
                0.0
            };
            dot(d, d).sqrt() + card
        })
        .fold(0.0, f32::max);
    s.models.push(Model {
        name,
        kind,
        first_mesh: mesh0 as u32,
        meshes: (s.meshes.len() - mesh0) as u32,
        first_vertex: vertex0 as u32,
        vertices: v.len() as u32,
        centre,
        radius,
        joints,
    });
}

fn indices(s: &mut Scene, d: Be, first: usize, n: usize, vertices: u32) -> (u32, u32) {
    let at = s.indices.len() as u32;
    for t in 0..n / 3 {
        let t = [0, 1, 2].map(|k| u32::from(d.u16((first + t * 3 + k) * 2)));
        if t.iter().all(|&i| i < vertices) && t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
            s.indices.extend(t);
        }
    }
    (at, s.indices.len() as u32 - at)
}

/// A tie class: section 0x3400 its header (index and vertex counts, the scale of its 16-bit
/// positions at 0x20), 0x3300 its meshes (64 bytes), 0x3000 its vertices (20 bytes: position,
/// its side and cover, two half coordinates, packed normal and tangent) and after them (header 0x18) the
/// lightmap coordinates of the meshes that have them, 0x3200 its indices. A mesh with no
/// lightmap has its place in the instance's baked vertex light where the others have theirs in
/// the lightmap coordinates.
fn tie(f: Ighw, used: &[u32], s: &mut Scene) {
    let head = f.section(0x3400);
    let scale: [f32; 3] = head.f32s(0x20);
    let (v, ix) = (f.section(0x3000), f.section(0x3200));
    let uv2 = head.u32(0x18) as usize;
    let (mesh0, vertex0) = (s.meshes.len(), s.vertices.len());
    // Whole vertex array first, so an instance's colours index it straight.
    s.vertices
        .extend(v.sub(0, uv2).records(20).map(|r| rigid(r, scale)));
    for m in f.section(0x3300).records(64) {
        let (first, light) = (usize::from(m.u16(4)), usize::from(m.u16(6)));
        let count = usize::from(m.u16(8));
        let lightmapped = m.u8(14) != 0;
        for i in 0..count {
            let o = uv2 + (light + i) * 4;
            if let Some(x) = s.vertices.get_mut(vertex0 + first + i) {
                x.baked |= (light + i) as u32;
                if lightmapped {
                    x.uv2 = [v.half(o), v.half(o + 2)];
                }
            }
        }
        let (first_index, n) = indices(s, ix, m.u32(0) as usize, m.u32(16) as usize, count as u32);
        s.meshes.push(Mesh {
            first_vertex: (vertex0 + first) as u32,
            vertices: count as u32,
            first_index,
            indices: n,
            material: used.get(usize::from(m.u16(0x20))).copied().unwrap_or(NONE),
            lightmapped,
        });
    }
    close(s, f.text(0x3410), Kind::Tie, mesh0, vertex0, 0);
}

fn rigid(r: Be, scale: [f32; 3]) -> Vertex {
    Vertex {
        position: std::array::from_fn(|k| f32::from(r.i16(k * 2)) * scale[k]),
        uv: [r.half(8), r.half(10)],
        normal: oct(cmp(r.u32(12))),
        tangent: oct(cmp(r.u32(16))),
        baked: side_and_cover(r.i16(6)),
        ..Vertex::default()
    }
}

/// A shrub class: 16-byte vertices (position in 1/1024, two half coordinates, packed normal).
fn shrub(f: Ighw, used: &[u32], s: &mut Scene) {
    let (mesh0, vertex0) = (s.meshes.len(), s.vertices.len());
    s.vertices.extend(
        f.section(0xB300)
            .records(16)
            .enumerate()
            .map(|(i, r)| Vertex {
                baked: i as u32,
                position: std::array::from_fn(|k| f32::from(r.i16(k * 2)) / 1024.0),
                uv: [r.half(8), r.half(10)],
                normal: oct(cmp(r.u32(12))),
                ..Vertex::default()
            }),
    );
    let n = s.vertices.len() - vertex0;
    let ix = f.section(0xB400);
    let count = (f.section(0xB100).u32(8) as usize).min(ix.len() / 2);
    let (first_index, indices) = indices(s, ix, 0, count, n as u32);
    s.meshes.push(Mesh {
        first_vertex: vertex0 as u32,
        vertices: n as u32,
        first_index,
        indices,
        material: used.first().copied().unwrap_or(NONE),
        lightmapped: false,
    });
    close(s, f.text(0xB700), Kind::Shrub, mesh0, vertex0, 0);
}

/// A foliage class (a tree's leaf cards): four corners a card (half offsets from its centre and
/// coordinates, 8 bytes), then the cards (14 bytes: a half centre, a packed normal, flags). Its
/// header lists five levels of detail as corner ranges; the first is the closest. How bright a
/// class is against its instances' light goes with the ratio of the numbers at 0x48 and 0x4C:
/// that fits the two classes compared with the game, but what they are isn't known.
fn foliage(f: Ighw, used: &[u32], s: &mut Scene) {
    let (mesh0, vertex0) = (s.meshes.len(), s.vertices.len());
    let (d, head) = (f.section(0xA000), f.section(0xA200));
    let cards = head.u32(0x50) as usize;
    let (from, to) = (usize::from(head.u16(0x58)), usize::from(head.u16(0x5A)));
    let (first_vertex, first_index) = (vertex0 as u32, s.indices.len() as u32);
    let bright = (head.f32(0x48) / head.f32(0x4C).max(1e-3)).clamp(0.1, 8.0);
    for c in from / 4..to / 4 {
        let card = d.sub(cards + c * 14, 14);
        let at = s.vertices.len() as u32 - first_vertex;
        for k in 0..4 {
            let r = d.sub((c * 4 + k) * 8, 8);
            s.vertices.push(Vertex {
                position: std::array::from_fn(|k| card.half(k * 2)),
                normal: oct(cmp(card.u32(6))),
                // The corners' second number runs down the screen.
                uv2: [r.half(0), -r.half(2)],
                uv: [r.half(4), r.half(6)],
                baked: (bright * 256.0) as u32,
                ..Vertex::default()
            });
        }
        s.indices.extend([0, 1, 2, 0, 2, 3].map(|i| at + i));
    }
    s.meshes.push(Mesh {
        first_vertex,
        vertices: s.vertices.len() as u32 - first_vertex,
        first_index,
        indices: s.indices.len() as u32 - first_index,
        material: used.first().copied().unwrap_or(NONE),
        lightmapped: false,
    });
    close(s, f.text(0xA600), Kind::Foliage, mesh0, vertex0, 0);
}

/// A moby class: section 0xD100 its header (joint count at 0x1C, position scale at 0x70),
/// 0xD700 its groups of meshes (an offset and a count each), 0xDD00 the meshes (64 bytes), with
/// 28-byte skinned vertices (position, four joints, four weights, coordinates, normal, tangent)
/// or 20-byte rigid ones (the joint in the fourth position word), and each mesh's list of the
/// skeleton's joints. Every group is read; which ones an object shows is live state.
fn moby(f: Ighw, used: &[u32], s: &mut Scene) {
    let head = f.section(0xD100);
    let scale = [head.f32(0x70); 3];
    let (v, ix) = (f.section(0xE200), f.section(0xE100));
    let (mesh0, vertex0) = (s.meshes.len(), s.vertices.len());
    for m in f.section(0xDD00).records(64) {
        let (count, at) = (usize::from(m.u16(10)), m.u32(4) as usize);
        let (map, joints) = (m.u32(0x20) as usize, usize::from(m.u8(12)));
        let joint = |i: u8| {
            let i = usize::from(i);
            if i < joints {
                f.all.u16(map + i * 2) as u8
            } else {
                0
            }
        };
        let first_vertex = s.vertices.len() as u32;
        if m.u8(13) == 1 {
            s.vertices
                .extend(v.sub(at, count * 28).records(28).map(|r| Vertex {
                    position: std::array::from_fn(|k| f32::from(r.i16(k * 2)) * scale[k]),
                    joints: std::array::from_fn(|k| joint(r.u8(8 + k))),
                    weights: std::array::from_fn(|k| r.u8(12 + k)),
                    uv: [r.half(16), r.half(18)],
                    normal: oct(cmp(r.u32(20))),
                    tangent: oct(cmp(r.u32(24))),
                    ..Vertex::default()
                }));
        } else {
            s.vertices
                .extend(v.sub(at, count * 20).records(20).map(|r| Vertex {
                    joints: [joint(r.u16(6) as u8), 0, 0, 0],
                    weights: [255, 0, 0, 0],
                    ..rigid(r, scale)
                }));
        }
        let (first_index, n) = indices(s, ix, m.u32(0) as usize, m.u32(16) as usize, count as u32);
        s.meshes.push(Mesh {
            first_vertex,
            vertices: s.vertices.len() as u32 - first_vertex,
            first_index,
            indices: n,
            material: used.get(usize::from(m.u16(8))).copied().unwrap_or(NONE),
            lightmapped: false,
        });
    }
    let joints = u32::from(head.u16(0x1C));
    close(s, f.text(0xD200), Kind::Moby, mesh0, vertex0, joints);
}

/// A zone's own lightmap textures (section `id`), appended; returns the first one's index.
fn lightmaps(z: Ighw, id: u32, light: Be, s: &mut Scene) -> u32 {
    let at = s.textures.len() as u32;
    for r in z.section(id).records(32) {
        let (w, h) = (u32::from(r.u16(0x18)), u32::from(r.u16(0x1A)));
        let data = light.sub(r.u32(0) as usize, light.len());
        let t = texture(r.u8(6), w, h, u32::from(r.u8(5)), data.0);
        s.textures.push(t.unwrap_or_else(Texture::white));
    }
    at
}

fn colours(light: Be, at: u32, n: u32, all: &mut Vec<u32>) -> u32 {
    let d = light.sub(at as usize, n as usize * 4);
    if at == NONE || n == 0 || d.len() < n as usize * 4 {
        return NONE;
    }
    let first = all.len() as u32;
    all.extend(d.records(4).map(|c| c.u32(0)));
    first
}

/// Rows of the file's matrices are the object's axes; the renderer's rows are the world's.
fn transpose(r: Be) -> [[f32; 4]; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| r.f32(j * 16 + i * 4)))
}

const IDENTITY: [[f32; 4]; 3] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
];

fn read_zone(z: Ighw, zone: u32, light: Be, ids: &Ids, s: &mut Scene) {
    let maps = [0x5400, 0x5410].map(|id| lightmaps(z, id, light, s));
    let model = |class: Be| ids.models.get(&class.u64(0)).copied();
    let classes: Vec<Option<u32>> = z.section(0x7200).records(8).map(model).collect();
    for r in z.section(0x7240).records(128) {
        let Some(&Some(m)) = classes.get(r.u32(0x50) as usize) else {
            continue;
        };
        let map = r.u32(0x58);
        let n = baked(s, m, map >= 0xffff);
        s.instances.push(Instance {
            model: m,
            transform: transpose(r),
            sphere: r.f32s(0x40),
            colours: colours(light, r.u32(0x54), n, &mut s.colours),
            lightmaps: maps.map(|first| if map >= 0xffff { NONE } else { first + map }),
            light: [1.0; 3],
            gains: [r.u16(0x66), r.u16(0x64)].map(|g| f32::from(g) / 256.0),
            layer: [NONE; 2],
            zone,
            joints: NONE,
        });
    }
    shrubs(z, zone, light, ids, s);
    let classes: Vec<Option<u32>> = z.section(0x7400).records(8).map(model).collect();
    for r in z.section(0x7440).records(128) {
        let Some(&Some(m)) = classes.get(r.u32(0x70) as usize) else {
            continue;
        };
        s.instances.push(Instance {
            model: m,
            transform: transpose(r),
            sphere: r.f32s(0x40),
            colours: NONE,
            lightmaps: [NONE; 2],
            light: r.f32s(0x50),
            gains: [1.0; 2],
            layer: [NONE; 2],
            zone,
            joints: NONE,
        });
    }
    terrain(z, zone, light, maps, ids, s);
    for r in z.section(0x6641).records(80) {
        let [x, y, zz, _] = r.f32s(0);
        // The first point is its low corner and the second its whole size: in Krell Canyon the
        // corner plus the size is the pool mesh's far edge to a tenth of a unit.
        let [wide, _, deep] = r.f32s(16);
        s.water.push(Water {
            centre: [x + wide * 0.5, y, zz + deep * 0.5],
            half: [wide * 0.5, deep * 0.5],
            colour: r.f32s(32),
            opacity: r.f32(44),
        });
    }
    for r in z.section(0x8C00).records(256) {
        s.light_boxes.push(LightBox {
            environment: environment(r),
            axes: std::array::from_fn(|k| r.f32s(0x50 + k * 16)),
            centre: r.f32s(0x80),
        });
    }
}

fn environment(r: Be) -> Environment {
    Environment {
        ambient_ground: r.f32s(0),
        sun: r.f32s(0x10),
        ambient_sky: r.f32s(0x20),
        sun_direction: r.f32s(0x30),
        fill_direction: r.f32s(0x40),
    }
}

/// How many baked colours an instance of model `m` has: one a vertex of the meshes without a
/// lightmap, of all of them when the instance has none.
fn baked(s: &Scene, m: u32, all: bool) -> u32 {
    let m = &s.models[m as usize];
    s.meshes[m.first_mesh as usize..(m.first_mesh + m.meshes) as usize]
        .iter()
        .filter(|x| all || !x.lightmapped)
        .map(|x| x.vertices)
        .sum()
}

/// Shrub instances: 64 bytes (position and scale, where its own x and y axes point, the
/// baked light), in groups (section 0x75D0) that name their class.
fn shrubs(z: Ighw, zone: u32, light: Be, ids: &Ids, s: &mut Scene) {
    let classes: Vec<Option<u32>> = z
        .section(0x7500)
        .records(8)
        .map(|c| ids.models.get(&c.u64(0)).copied())
        .collect();
    let all = z.section(0x7540);
    for g in z.section(0x75D0).records(32) {
        let (first, n) = (g.u32(16) as usize, usize::from(g.u16(24)));
        let class = usize::from(g.u16(26));
        let Some(&Some(m)) = classes.get(class) else {
            continue;
        };
        for r in all.sub(first * 64, n * 64).records(64) {
            let [x, y, zz, scale] = r.f32s(0);
            let a: [f32; 3] = r.f32s(16);
            let b: [f32; 3] = r.f32s(32);
            let c = [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ];
            let col = |k: usize| [a[k], b[k], c[k]];
            let row = |v: [f32; 3], t: f32| [v[0] * scale, v[1] * scale, v[2] * scale, t];
            let model = &s.models[m as usize];
            let (radius, vertices) = (model.radius, model.vertices);
            let k = model.centre;
            let at = r.u32(0x2C);
            let d = light.sub(at as usize, vertices as usize);
            s.instances.push(Instance {
                model: m,
                transform: [row(col(0), x), row(col(1), y), row(col(2), zz)],
                sphere: [
                    x + dot(col(0), k) * scale,
                    y + dot(col(1), k) * scale,
                    zz + dot(col(2), k) * scale,
                    radius * scale,
                ],
                colours: if at == NONE || d.len() < vertices as usize {
                    NONE
                } else {
                    let first = s.colours.len() as u32;
                    s.colours.extend(d.0.iter().map(|&c| u32::from(c)));
                    first
                },
                lightmaps: [NONE; 2],
                light: r.f32s(0x30),
                gains: [1.0; 2],
                layer: [NONE; 2],
                zone,
                joints: NONE,
            });
        }
    }
}

/// A static vertex's fourth position word: its sign is the side its bitangent is on, and the
/// low 7 bits of its size how much an overlay covers there. As [`Vertex::baked`] keeps it, in
/// its top byte: the cover (0 to 127), and 128 for the other side.
const fn side_and_cover(w: i16) -> u32 {
    ((w.unsigned_abs() & 127) as u32 | if w < 0 { 128 } else { 0 }) << 24
}

/// Terrain: section 0x6200's pieces (128 bytes: an oriented box, a sphere at 0x30, index and
/// vertex byte offsets and counts from 0x40, the lightmap at 0x4C, the material's place in the
/// zone's list 0x71A0 at 0x50 and the position's bias in 1/256 units at 0x70), each with 24-byte
/// vertices (position, coordinates, lightmap coordinates, normal and tangent). A piece whose half
/// word at 0x52 isn't 0xFFFF is painted with a second material, that one of the zone's list: four
/// more bytes a vertex after the others are coordinates into the zone's mask of where it covers
/// the first (section 0x5700, in `lighting.dat`).
fn terrain(z: Ighw, zone: u32, light: Be, maps: [u32; 2], ids: &Ids, s: &mut Scene) {
    let materials: Vec<u32> = z
        .section(0x71A0)
        .records(8)
        .map(|r| ids.materials.get(&r.u64(0)).copied().unwrap_or(NONE))
        .collect();
    let (v, ix) = (z.section(0x6000), z.section(0x6100));
    let mask = if z.section(0x5700).is_empty() {
        NONE
    } else {
        lightmaps(z, 0x5700, light, s)
    };
    for r in z.section(0x6200).records(128) {
        let (mesh0, vertex0) = (s.meshes.len(), s.vertices.len());
        let (at, n) = (r.u32(0x44) as usize, usize::from(r.u16(0x4A)));
        let bias: [f32; 3] = r.f32s(0x70);
        let over = materials
            .get(usize::from(r.u16(0x52)))
            .copied()
            .unwrap_or(NONE);
        let painted = mask != NONE && over != NONE;
        s.vertices
            .extend(v.sub(at, n * 24).records(24).map(|d| Vertex {
                position: std::array::from_fn(|k| (f32::from(d.i16(k * 2)) + bias[k]) / 256.0),
                uv: [d.half(8), d.half(10)],
                uv2: [d.half(12), d.half(14)],
                normal: oct(cmp(d.u32(16))),
                tangent: oct(cmp(d.u32(20))),
                baked: side_and_cover(d.i16(6)),
                ..Vertex::default()
            }));
        if painted {
            let uv = v.sub(at + n * 24, n * 4);
            for (x, d) in s.vertices[vertex0..].iter_mut().zip(uv.records(4)) {
                *x = x.with_mask_uv([d.half(0), d.half(2)]);
            }
        }
        let (first_index, indices) = indices(
            s,
            ix,
            r.u32(0x40) as usize / 2,
            usize::from(r.u16(0x48)),
            n as u32,
        );
        let map = r.u32(0x4C);
        let material = materials.get(usize::from(r.u16(0x50)));
        s.meshes.push(Mesh {
            first_vertex: vertex0 as u32,
            vertices: n as u32,
            first_index,
            indices,
            material: material.copied().unwrap_or(NONE),
            lightmapped: map < 0xffff,
        });
        close(s, "terrain".into(), Kind::Terrain, mesh0, vertex0, 0);
        s.instances.push(Instance {
            model: s.models.len() as u32 - 1,
            transform: IDENTITY,
            sphere: r.f32s(0x30),
            colours: NONE,
            lightmaps: maps.map(|first| if map >= 0xffff { NONE } else { first + map }),
            light: [1.0; 3],
            gains: [r.f32(0x68), 0.0],
            layer: if painted { [mask, over] } else { [NONE; 2] },
            zone,
            joints: NONE,
        });
    }
}

/// The level's own settings: section 0x8B00 its light, 0x8100 its fog and 0x8120
/// the ramp that grades by distance, and the sky (an IGHW of
/// its own at section 0x81B0's offset).
fn region(r: Ighw, texels: &[u8], s: &mut Scene) {
    let g = r.section(0x8B00);
    if g.len() >= 0xA0 {
        s.environment = Environment {
            ambient_ground: g.f32s(0x40),
            sun: g.f32s(0x50),
            ambient_sky: g.f32s(0x60),
            sun_direction: g.f32s(0x70),
            fill_direction: g.f32s(0x80),
        };
    }
    let f = r.section(0x8100);
    s.fog = Fog {
        colour: f.f32s(0x30),
        start: f.f32(0x50),
        end: f.f32(0x54),
        most: f.f32(0x58),
        range: f.f32(0x5C),
        ramp: r.section(0x8120).0.as_chunks::<4>().0.to_vec(),
    };
    let at = r.section(0x81B0);
    let Some(k) = Ighw::new(r.all.sub(at.u32(8) as usize, usize::MAX).0) else {
        return;
    };
    let first = s.textures.len() as u32;
    for t in k.section(0x5200).records(32) {
        let data = Be(texels).sub(t.u32(0) as usize, texels.len());
        let (w, h) = (u32::from(t.u16(0x18)), u32::from(t.u16(0x1A)));
        let t = texture(t.u8(6), w, h, u32::from(t.u8(5)), data.0);
        s.textures.push(t.unwrap_or_else(Texture::white));
    }
    let head = k.section(0x8150);
    // Each colour sits after its place in the gradient; the numbers are display values.
    let linear = |o: usize| -> [f32; 3] { head.f32s::<3>(o).map(|c| c.max(0.0).powf(2.2)) };
    s.sky = Sky {
        gradient: [linear(0x24), linear(0x34), linear(0x44)],
        vertices: k
            .section(0x8180)
            .records(16)
            .map(|v| SkyVertex {
                position: std::array::from_fn(|i| v.half(i * 2)),
                colour: std::array::from_fn(|i| v.u8(8 + i)),
                uv: [v.half(12), v.half(14)],
            })
            .collect(),
        indices: k.section(0x8190).records(2).map(|i| i.u16(0)).collect(),
        layers: k
            .section(0x8160)
            .records(48)
            .map(|l| SkyLayer {
                first_index: l.u32(0),
                indices: u32::from(l.u16(4)),
                first_vertex: u32::from(l.u16(6)) / 16,
                texture: first + l.u32(8),
            })
            .collect(),
    };
}
