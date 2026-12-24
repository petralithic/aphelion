//! A level's scene, read from the player's own game: the static part (meshes, materials,
//! instances, baked light, sky, water) from the level's files, and the moving part (the camera,
//! skinned objects, dynamic lights) from guest memory or a snapshot of it. What comes out
//! ([`scene::Scene`]) knows nothing of the console, so a renderer can draw it as it likes.
//!
//! Each module documents the formats it reads.

pub mod ighw;
pub mod level;
pub mod live;
pub mod material;
pub mod scene;

pub use scene::Scene;
