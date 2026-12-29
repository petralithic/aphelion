//! The renderer's view of a level: plain arrays, laid out to go to a GPU as they are.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};

/// "None" in every index field.
pub const NONE: u32 = u32::MAX;

/// One vertex of any kind of mesh. Normals and tangents are octahedral, 16 bits a side.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [i16; 2],
    pub tangent: [i16; 2],
    pub uv: [f32; 2],
    /// Lightmap coordinates. A foliage card keeps its corner's offset from the card's centre
    /// (the vertex's position) here instead.
    pub uv2: [f32; 2],
    /// Joint indices into the model's skeleton, and their weights (0 to 255).
    pub joints: [u8; 4],
    pub weights: [u8; 4],
    /// Its place in an instance's baked light ([`Instance::colours`]). The top
    /// byte is a static vertex's own: how much an overlay covers there (0 to 127) and its
    /// bitangent's side (128). A foliage card's is how bright its class is, in 1/256.
    pub baked: u32,
}

impl Vertex {
    /// Keeps the coordinates of a terrain's paint mask where a skinned vertex has its joints.
    #[must_use]
    pub const fn with_mask_uv(mut self, uv: [f32; 2]) -> Self {
        self.joints = uv[0].to_bits().to_le_bytes();
        self.weights = uv[1].to_bits().to_le_bytes();
        self
    }

    #[must_use]
    pub const fn mask_uv(self) -> [f32; 2] {
        [
            f32::from_bits(u32::from_le_bytes(self.joints)),
            f32::from_bits(u32::from_le_bytes(self.weights)),
        ]
    }
}

/// What draws a mesh, for passes that treat kinds apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Kind {
    /// Instanced static scenery.
    Tie,
    /// A piece of terrain.
    Terrain,
    /// Small plants, instanced by the thousand.
    Shrub,
    /// A tree's leaf cards, turned to the camera.
    Foliage,
    /// A moving object with a skeleton.
    Moby,
}

/// A run of triangles with one material.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mesh {
    pub first_vertex: u32,
    pub vertices: u32,
    pub first_index: u32,
    pub indices: u32,
    pub material: u32,
    /// Whether its vertices have lightmap coordinates (else the baked light is in the
    /// instance's colours alone).
    pub lightmapped: bool,
}

/// A class of object: its meshes and its bounds in its own space.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub name: String,
    pub kind: Kind,
    pub first_mesh: u32,
    pub meshes: u32,
    pub first_vertex: u32,
    pub vertices: u32,
    pub centre: [f32; 3],
    pub radius: f32,
    /// Joints in its skeleton (0 for a rigid model).
    pub joints: u32,
}

/// One placed object.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Instance {
    pub model: u32,
    /// Object to world, three rows.
    pub transform: [[f32; 4]; 3],
    /// World bounds: centre and radius.
    pub sphere: [f32; 4],
    /// Its first per-vertex baked light in [`Scene::colours`], indexed by [`Vertex::baked`].
    pub colours: u32,
    /// Its two lightmaps in [`Scene::textures`].
    pub lightmaps: [u32; 2],
    /// A multiplier on its baked light (shrubs carry one; 1 otherwise).
    pub light: [f32; 3],
    /// The light a full lightmap and full vertex light stand for: each object has its own.
    pub gains: [f32; 2],
    /// Terrain painted with a second material: the mask of where it lies, in
    /// [`Scene::textures`], and the material. The mask's coordinates are in its vertices ([`Vertex::mask_uv`]).
    pub layer: [u32; 2],
    /// The place of its zone in [`Scene::zones`].
    pub zone: u32,
    /// Its first joint in [`Scene::joints`].
    pub joints: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    /// DXT1.
    Bc1,
    /// DXT2 and 3.
    Bc2,
    /// DXT4 and 5.
    Bc3,
    /// What rebuilt maps come in; none of the game's own do.
    Bc7,
    /// Eight bits a channel, red first.
    Rgba8,
}

impl Format {
    /// The bytes of one `w` by `h` level.
    #[must_use]
    pub const fn level_bytes(self, w: u32, h: u32) -> usize {
        let blocks = (w.div_ceil(4) * h.div_ceil(4)) as usize;
        match self {
            Self::Bc1 => blocks * 8,
            Self::Bc2 | Self::Bc3 | Self::Bc7 => blocks * 16,
            Self::Rgba8 => (w * h * 4) as usize,
        }
    }
}

/// A texture's whole mip chain, largest first, as the GPU takes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Texture {
    pub format: Format,
    pub width: u32,
    pub height: u32,
    pub mips: u32,
    pub data: Vec<u8>,
}

impl Texture {
    /// One white texel, for what can't be read.
    #[must_use]
    pub fn white() -> Self {
        Self {
            format: Format::Rgba8,
            width: 1,
            height: 1,
            mips: 1,
            data: vec![255; 4],
        }
    }
}

/// What a surface is made of, from the artists' own names for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Surface {
    #[default]
    Plain,
    Stone,
    Metal,
    Leaf,
    Bark,
    Ground,
    Cloth,
    Skin,
    Fur,
    Glass,
    Water,
}

/// How a material goes over what is behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Blend {
    #[default]
    Opaque,
    /// Texels under half alpha are cut out.
    Cutout,
    /// Dirt and moss laid over the opaque surface under it, blended into it before the light.
    Overlay,
    Alpha,
    Additive,
    /// Never seen, only casts shadows.
    ShadowOnly,
}

/// A material: the game's own maps and numbers for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    /// The artists' path for it.
    pub name: String,
    /// Colour, normal, extra (polish, height, glow) and detail maps in [`Scene::textures`].
    pub maps: [u32; 4],
    /// The artists' paths for those maps.
    pub map_names: [String; 4],
    pub flags: u32,
    pub tint: [f32; 3],
    pub specular: [f32; 3],
    /// Whether the extra map's blue is glow. Elsewhere it holds something else.
    pub glows: bool,
    /// The game's Blinn exponent.
    pub exponent: f32,
    pub detail_scale: f32,
    /// Height scale and bias for the game's parallax mapping.
    pub parallax: [f32; 2],
    /// How deep a rebuilt surface goes, in lengths of its tile; the extra map's green is then its
    /// whole height. Nothing for the game's own.
    pub relief: f32,
    pub blend: Blend,
    pub surface: Surface,
}

/// The light a zone or a box in it is lit with.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Environment {
    pub ambient_ground: [f32; 3],
    pub sun: [f32; 3],
    pub ambient_sky: [f32; 3],
    /// Towards the sun.
    pub sun_direction: [f32; 3],
    /// Towards the second light.
    pub fill_direction: [f32; 3],
}

/// An [`Environment`] that holds inside a box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightBox {
    pub environment: Environment,
    /// Three unit axes, each with its half extent.
    pub axes: [[f32; 4]; 3],
    pub centre: [f32; 3],
}

/// What distance does to a colour: a linear fog, then a grade.
///
/// The grade is a ramp of 512 colours over `range`, each (amount, red, green, blue) as bytes. A
/// colour `s` (1 is white) under a ramp colour `l` becomes `s (s + 2 l (1 - s))`, by the amount.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fog {
    pub colour: [f32; 3],
    pub start: f32,
    pub end: f32,
    pub most: f32,
    pub range: f32,
    /// Empty where the level has none.
    pub ramp: Vec<[u8; 4]>,
}

/// A flat body of water.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Water {
    pub centre: [f32; 3],
    /// Half extents along x and z.
    pub half: [f32; 2],
    pub colour: [f32; 3],
    pub opacity: f32,
}

/// The sky dome's vertex: a unit direction, a colour and texture coordinates.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct SkyVertex {
    pub position: [f32; 3],
    pub colour: [u8; 4],
    pub uv: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkyLayer {
    pub first_index: u32,
    pub indices: u32,
    pub first_vertex: u32,
    pub texture: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sky {
    /// Its colours overhead, half way down and at the horizon, as the level gives them.
    pub gradient: [[f32; 3]; 3],
    pub vertices: Vec<SkyVertex>,
    pub indices: Vec<u16>,
    pub layers: Vec<SkyLayer>,
}

/// A dynamic light, as the game's pool has it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub position: [f32; 3],
    pub colour: [f32; 3],
    pub inner_radius: f32,
    pub outer_radius: f32,
    /// A spot light's direction and its cone's outer and inner half angles, in radians.
    pub spot: Option<([f32; 3], [f32; 2])>,
}

/// The view a frame is drawn from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub position: [f32; 3],
    /// World to clip, four rows.
    pub clip: [[f32; 4]; 4],
}

/// A level, or one frame of it.
#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub meshes: Vec<Mesh>,
    /// What stands in for a mesh (by its place in `meshes`) close by, where one does.
    pub near: HashMap<u32, Mesh>,
    pub models: Vec<Model>,
    pub instances: Vec<Instance>,
    /// The level's zones by the artists' names. Some hold what only part of the story shows.
    pub zones: Vec<String>,
    pub materials: Vec<Material>,
    pub textures: Vec<Texture>,
    /// Baked per-vertex light. Ties and terrain: the light's main direction over the surface
    /// (tangent space x and y, 5 bits each around 16, from the top), 6 bits of luminance, then
    /// the square roots of red's and green's shares of it (8 bits each; blue has the rest).
    /// Shrubs: 8 bits of luminance, under [`Instance::light`]'s colour.
    pub colours: Vec<u32>,
    /// Joint matrices (object to world), three rows each.
    pub joints: Vec<[[f32; 4]; 3]>,
    pub environment: Environment,
    pub light_boxes: Vec<LightBox>,
    pub fog: Fog,
    pub water: Vec<Water>,
    pub sky: Sky,
    pub lights: Vec<Light>,
    pub camera: Option<Camera>,
}

impl Camera {
    /// The camera of a world to clip matrix (four rows): its position is where x, y and w
    /// vanish.
    #[must_use]
    pub fn from_clip(clip: [[f32; 4]; 4]) -> Self {
        let r = [clip[0], clip[1], clip[3]].map(|r| r.map(f64::from));
        let cross = |a: [f64; 4], b: [f64; 4]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let (u, v, w) = (cross(r[1], r[2]), cross(r[2], r[0]), cross(r[0], r[1]));
        let det = r[0][0] * u[0] + r[0][1] * u[1] + r[0][2] * u[2];
        let position = std::array::from_fn(|k| {
            (-(u[k] * r[0][3] + v[k] * r[1][3] + w[k] * r[2][3]) / det) as f32
        });
        Self { position, clip }
    }
}

impl Scene {
    /// The light of the open level: the region's colours, from the direction most light boxes
    /// give (which is the sun the game's lit materials get;
    /// the region's own direction is another).
    #[must_use]
    pub fn daylight(&self) -> Environment {
        let most = self.light_boxes.iter().max_by_key(|a| {
            let bits = |b: &LightBox| b.environment.sun_direction.map(f32::to_bits);
            let same = |b: &&LightBox| bits(b) == bits(a);
            self.light_boxes.iter().filter(same).count()
        });
        most.map_or(self.environment, |b| Environment {
            sun_direction: b.environment.sun_direction,
            fill_direction: b.environment.fill_direction,
            ..self.environment
        })
    }

    /// The light at a point: the smallest light box that holds it, else the open level's.
    #[must_use]
    pub fn environment_at(&self, p: [f32; 3]) -> Environment {
        let volume = |b: &LightBox| b.axes.iter().map(|a| a[3]).product::<f32>();
        self.light_boxes
            .iter()
            .filter(|b| {
                b.axes.iter().all(|a| {
                    let d: f32 = (0..3).map(|k| (p[k] - b.centre[k]) * a[k]).sum();
                    d.abs() <= a[3]
                })
            })
            .min_by(|a, b| volume(a).total_cmp(&volume(b)))
            .map_or_else(|| self.daylight(), |b| b.environment)
    }
}

/// A unit vector as an octahedral pair.
#[must_use]
pub fn oct(v: [f32; 3]) -> [i16; 2] {
    let s = v[0].abs() + v[1].abs() + v[2].abs();
    if s <= 0.0 || !s.is_finite() {
        return [0, 0];
    }
    let (x, y) = (v[0] / s, v[1] / s);
    let (x, y) = if v[2] < 0.0 {
        ((1.0 - y.abs()).copysign(x), (1.0 - x.abs()).copysign(y))
    } else {
        (x, y)
    };
    let side = |c: f32| (c * 32767.0).round() as i16;
    [side(x), side(y)]
}

/// The vector [`oct`] packed.
#[must_use]
pub fn unoct(p: [i16; 2]) -> [f32; 3] {
    let [x, y] = p.map(|c| f32::from(c) / 32767.0);
    let z = 1.0 - x.abs() - y.abs();
    let t = (-z).max(0.0);
    let v = [x - t.copysign(x), y - t.copysign(y), z];
    let l = v.iter().map(|c| c * c).sum::<f32>().sqrt();
    v.map(|c| c / l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn octahedral_vectors_come_back() {
        for v in [
            [0.0, 1.0, 0.0],
            [0.6, 0.0, -0.8],
            [-0.48, -0.6, -0.64],
            [0.0, 0.0, -1.0],
        ] {
            let u = unoct(oct(v));
            let d: f32 = v.iter().zip(u).map(|(a, b)| a * b).sum();
            assert!(d > 0.999_99, "{v:?} {u:?}");
        }
        assert_eq!(oct([0.0; 3]), [0, 0]);
    }
}
