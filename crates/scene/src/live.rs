//! The moving part of a frame, read from guest memory (update 1.20).
//!
//! That is the camera, the mobys with their poses and the dynamic lights. The static part ([`crate::level`]) stays as it was loaded;
//! [`frame`] puts the moving part on top.
//!
//! Where things are:
//!
//! - the view table is the word at `[toc - 0x52A8] - 0x7FEC` and its first view the word at
//!   `+ 0x1C`; the view's word 4 is its camera, which has its world to clip transform at
//!   `+ 0x180` (four columns) and its position at `+ 0x200`;
//! - the moby table is the word at [`MOBYS`]: word 0 the records (0x180 bytes each), word 6 the
//!   last index. A record in use has its index in the low half of `+ 0x44`. It has its object to
//!   world matrix at 0 (three axis rows, then the translation at 0x30), its class at 0x54, its
//!   sphere at 0x70, its pose at 0x98 (a 4x4 matrix a joint, in the model's space), its scale at 0xD0, the
//!   groups of meshes it shows at 0x118 (a bit each, the first the lowest of the second word) and the last frame it was drawn at 0x178;
//! - a class is the 0xD100 section of its file as loaded, its offsets turned into addresses:
//!   groups at 0x18 (count) and 0x24, levels of detail at 0x1A, joints at 0x1C, the skeleton at 0x28 (its word 3 the
//!   inverse bind matrices), the file's id at 0xB0;
//! - the light pool is the one `aphelion_engine::lights` reads.

use std::collections::HashMap;
use std::path::Path;

use crate::ighw::Be;
use crate::level::Ids;
use crate::scene::{Camera, Instance, Light, NONE, Scene};

/// The table of contents pointer (r2) of update 1.20's main program.
pub const TOC: u32 = 0x00D3_47B0;
/// The global that holds the moby table's address.
pub const MOBYS: u32 = 0x00C9_FE18;
const RECORD: u32 = 0x180;
/// More mobys than any level has.
const MOST: u32 = 0x4000;
/// How many frames ago a moby can have last been drawn and still count as on screen.
const RECENT: u32 = 3;

/// Guest memory, live or a snapshot.
pub trait Guest {
    /// `N` bytes at `ea`, zeros where nothing is mapped.
    fn read(&self, ea: u32, to: &mut [u8]);

    fn bytes(&self, ea: u32, n: usize) -> Vec<u8> {
        let mut v = vec![0; n];
        self.read(ea, &mut v);
        v
    }

    fn word(&self, ea: u32) -> u32 {
        let mut b = [0; 4];
        self.read(ea, &mut b);
        u32::from_be_bytes(b)
    }
}

/// An `APH_RAMDUMP` snapshot (crates/engine `ramdump.rs`): records of a little-endian address
/// and length, then the bytes.
#[derive(Default)]
pub struct Snapshot {
    runs: Vec<(u32, Vec<u8>)>,
}

impl Snapshot {
    /// # Errors
    /// When the file can't be read or ends inside a record.
    pub fn open(path: &Path) -> Result<Self, String> {
        let d = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut runs = Vec::new();
        let mut rest = d.as_slice();
        while let Some((head, tail)) = rest.split_first_chunk::<8>() {
            let ea = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
            let n = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
            let (run, tail) = tail
                .split_at_checked(n)
                .ok_or_else(|| format!("{}: cut short", path.display()))?;
            runs.push((ea, run.to_vec()));
            rest = tail;
        }
        runs.sort_by_key(|r| r.0);
        Ok(Self { runs })
    }
}

impl Guest for Snapshot {
    fn read(&self, ea: u32, to: &mut [u8]) {
        to.fill(0);
        let (from, end) = (u64::from(ea), u64::from(ea) + to.len() as u64);
        let first = self.runs.partition_point(|r| r.0 <= ea).saturating_sub(1);
        for (at, run) in &self.runs[first..] {
            let at = u64::from(*at);
            if at >= end {
                break;
            }
            let (lo, hi) = (from.max(at), end.min(at + run.len() as u64));
            if lo < hi {
                to[(lo - from) as usize..(hi - from) as usize]
                    .copy_from_slice(&run[(lo - at) as usize..(hi - at) as usize]);
            }
        }
    }
}

/// The main view's camera, or none before a level has one.
pub fn camera(g: &impl Guest) -> Option<Camera> {
    let table = g.word(g.word(TOC - 0x52A8).wrapping_sub(0x7FEC));
    let view = g.word(table.wrapping_add(0x1C));
    let cam = g.word(view.wrapping_add(0x10));
    if table == 0 || view == 0 || cam == 0 {
        return None;
    }
    let b = g.bytes(cam + 0x180, 0x90);
    let d = Be(&b);
    let clip = std::array::from_fn(|r| std::array::from_fn(|c| d.f32(c * 16 + r * 4)));
    let position = d.f32s(0x80);
    let real = clip[3].iter().any(|v: &f32| *v != 0.0)
        && clip
            .iter()
            .flatten()
            .chain(&position)
            .all(|v| v.is_finite());
    real.then_some(Camera { position, clip })
}

/// Rows by columns, each a matrix of four rows that multiplies row vectors from the right.
fn product(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    a.map(|r| std::array::from_fn(|c| (0..4).map(|k| r[k] * b[k][c]).sum()))
}

fn matrices(d: &[u8]) -> Vec<[[f32; 4]; 4]> {
    Be(d)
        .records(64)
        .map(|m| std::array::from_fn(|r| m.f32s(r * 16)))
        .collect()
}

/// A class as the game loaded it, once a frame.
struct Class {
    model: u32,
    /// Which of the model's meshes each group shows.
    groups: Vec<std::ops::Range<u32>>,
    inverse_bind: Vec<[[f32; 4]; 4]>,
}

fn class(g: &impl Guest, ea: u32, ids: &Ids) -> Option<Class> {
    let h = g.bytes(ea, 0x100);
    let h = Be(&h);
    let model = *ids.models.get(&h.u64(0xB0))?;
    let groups = usize::from(h.u16(0x18));
    let joints = usize::from(h.u16(0x1C));
    let table = g.bytes(h.u32(0x24), groups.min(64) * 8);
    let table = Be(&table);
    // The meshes are one array, in the groups' order: a group's place is its distance from the
    // first one's.
    let start = (0..table.len() / 8).map(|i| table.u32(i * 8)).min()?;
    let groups = table
        .records(8)
        .map(|r| {
            let first = r.u32(0).wrapping_sub(start) / 64;
            first..first + r.u32(4)
        })
        .collect();
    let skeleton = h.u32(0x28);
    let inverse_bind = if skeleton == 0 || joints == 0 || joints > 400 {
        Vec::new()
    } else {
        matrices(&g.bytes(g.word(skeleton + 12), joints * 64))
    };
    Some(Class {
        model,
        groups,
        inverse_bind,
    })
}

/// The mobys on screen, as instances after the static ones. A moby that shows only some of its
/// class's groups gets a model of its own with just those meshes.
pub fn mobys(g: &impl Guest, ids: &Ids, s: &mut Scene) {
    let table = g.word(MOBYS);
    let (base, last) = (g.word(table), g.word(table.wrapping_add(0x18)));
    if table == 0 || base == 0 || last > MOST {
        return;
    }
    let all = g.bytes(base, (last + 1) as usize * RECORD as usize);
    let records: Vec<Be> = Be(&all).records(RECORD as usize).collect();
    let now = records
        .iter()
        .map(|r| r.u32(0x178))
        .filter(|&f| f != NONE)
        .max()
        .unwrap_or(0);
    let mut classes: HashMap<u32, Option<Class>> = HashMap::new();
    let mut parts: HashMap<(u32, u64), u32> = HashMap::new();
    for (i, r) in records.iter().enumerate() {
        let drawn = r.u32(0x178);
        if r.u32(0x44) & 0xffff != i as u32 || drawn == NONE || now - drawn > RECENT {
            continue;
        }
        let ea = r.u32(0x54);
        let Some(c) = classes.entry(ea).or_insert_with(|| class(g, ea, ids)) else {
            continue;
        };
        let shown = r.u64(0x118);
        let model = *parts
            .entry((ea, shown))
            .or_insert_with(|| part(s, c, shown));
        if model == NONE {
            continue;
        }
        let scale = r.f32(0xD0);
        let axes: [[f32; 4]; 4] = std::array::from_fn(|k| r.f32s(k * 16));
        let place: [[f32; 4]; 4] = std::array::from_fn(|k| {
            let m = if k < 3 { scale } else { 1.0 };
            [
                axes[k][0] * m,
                axes[k][1] * m,
                axes[k][2] * m,
                axes[3][3] * f32::from(k == 3),
            ]
        });
        // Columns of a row-vector matrix are the world's rows.
        let rows = |m: &[[f32; 4]; 4]| -> [[f32; 4]; 3] {
            std::array::from_fn(|c| std::array::from_fn(|k| m[k][c]))
        };
        let pose = r.u32(0x98);
        let joints = if pose == 0 || c.inverse_bind.is_empty() {
            NONE
        } else {
            let first = s.joints.len() as u32;
            let pose = matrices(&g.bytes(pose, c.inverse_bind.len() * 64));
            s.joints.extend(
                c.inverse_bind
                    .iter()
                    .zip(&pose)
                    .map(|(a, b)| rows(&product(&product(a, b), &place))),
            );
            first
        };
        s.instances.push(Instance {
            model,
            transform: rows(&place),
            sphere: r.f32s(0x70),
            colours: NONE,
            lightmaps: [NONE; 2],
            light: [1.0; 3],
            gains: [1.0; 2],
            layer: [NONE; 2],
            zone: NONE,
            joints,
        });
    }
}

/// The model that shows only the groups in `shown`, at the finest of the class's levels of
/// detail: a class has each level's groups one after another, and the first set is the finest.
fn part(s: &mut Scene, c: &Class, shown: u64) -> u32 {
    let on = |i: usize| shown >> i & 1 != 0;
    let whole = &s.models[c.model as usize];
    let finest: u32 = c.groups.iter().map(|g| g.end - g.start).sum();
    if finest == whole.meshes && (0..c.groups.len()).all(on) {
        return c.model;
    }
    let (first, most) = (whole.first_mesh, whole.meshes);
    let mut m = whole.clone();
    let at = s.meshes.len() as u32;
    for (i, g) in c.groups.iter().enumerate() {
        if on(i) {
            for k in g.clone().filter(|&k| k < most) {
                s.meshes.push(s.meshes[(first + k) as usize]);
            }
        }
    }
    m.first_mesh = at;
    m.meshes = s.meshes.len() as u32 - at;
    if m.meshes == 0 {
        return NONE;
    }
    s.models.push(m);
    s.models.len() as u32 - 1
}

/// The dynamic lights in use.
pub fn lights(g: &impl Guest) -> Vec<Light> {
    let header = g.word(g.word(TOC - 0x50F4).wrapping_sub(0x7FF0));
    let pool = g.word(header);
    if header == 0 || pool == 0 {
        return Vec::new();
    }
    let used = g.bytes(header + 0x40, 64);
    let all = g.bytes(pool, 512 * 128);
    Be(&all)
        .records(128)
        .enumerate()
        .filter(|(i, r)| {
            let word = Be(&used).u64(i / 64 * 8);
            word >> (i % 64) & 1 != 0 && r.u8(0) <= 1
        })
        .map(|(_, r)| Light {
            position: r.f32s(0x40),
            colour: r.f32s(0x60),
            outer_radius: r.f32(0x20),
            inner_radius: r.f32(0x24),
            spot: (r.u8(0) == 1).then(|| (r.f32s(0x50), [r.f32(0x28), r.f32(0x2C)])),
        })
        .collect()
}

/// Puts a frame's moving part into a level's static scene.
pub fn frame(g: &impl Guest, ids: &Ids, s: &mut Scene) {
    s.camera = camera(g);
    s.lights = lights(g);
    s.joints.clear();
    mobys(g, ids, s);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_reads_across_runs_and_gaps() {
        let s = Snapshot {
            runs: vec![
                (0x100, vec![1; 4]),
                (0x104, vec![2; 4]),
                (0x10C, vec![3; 4]),
            ],
        };
        assert_eq!(s.bytes(0x102, 12), [1, 1, 2, 2, 2, 2, 0, 0, 0, 0, 3, 3]);
        assert_eq!(s.word(0x50), 0);
    }

    #[test]
    fn matrices_multiply_as_the_game_does() {
        let move_x = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [5.0, 0.0, 0.0, 1.0],
        ];
        let turn = [
            [0.0, 1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        // Moved first, then turned: the row vector (0, 0, 0, 1) ends at (0, 5, 0).
        assert_eq!(product(&move_x, &turn)[3], [0.0, 5.0, 0.0, 1.0]);
    }
}
