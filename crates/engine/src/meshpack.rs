//! Mesh packs: a remaster effect ([`MESH_PACK`], on in the Remastered look) that draws a
//! pack's models in place of the game's, the way texpack.rs does for textures.
//!
//! The work is Perihelion's `perihelion-mesh` crate (a wrapper around the draw engine's
//! backend): every draw of triangles with depth is keyed by a content hash of the vertices
//! and indices as the vertex program reads them (scheme `rsx-mesh-1`), and a rigid draw whose
//! key the pack has is drawn with the pack's mesh instead, re-encoded to the draw's own vertex
//! layout, with the same program, constants and textures. Skinned characters and per-draw
//! index draws are drawn as the game has them.
//!
//! A pack is a folder outside the repo, the profile's `mesh-pack` (the launcher passes it as
//! `APH_MESH_PACK`; set it by hand to try another): `pack.txt` (`format 1`, `hash
//! rsx-mesh-1`) and one glTF binary per mesh, `<16 hex digit key>.glb`.
//!
//! `APH_MESH_DUMP_DIR=<dir>` writes every mesh the game draws, once each, as `<key>.glb` in
//! the mesh's own space (Blender: File > Import > glTF), with `index.txt` listing key, class
//! (rigid, skinned, per-draw), vertices, triangles and attribute registers. It changes nothing
//! on screen and runs in either look. A dumped rigid mesh edited in Blender and exported as
//! glTF binary under the same name, or smoothed with `mesh-pack smooth`, goes into the pack.
//!
//! The wrapper goes in at the draw engine's next present
//! (`rsx_draw_engine_set_backend_wrap`), only when a pack or a dump is configured, so a
//! default run is exactly today's. On Android the backend table has one more slot
//! (`set_half_rate`, ps3recomp-android.patch); the hook knows it, and the patch asserts it.
//!
//! Foliage rides on the pack, by surface: `scatter.txt` adds copies of each plant in the
//! same draw (also for surfaces the pack holds no model of; [`DENSE_FOLIAGE`]: how many, and
//! thinned with distance), and `wind.txt` makes the listed
//! surfaces sway with Foliage wind in every pass (ferns, grass and moss, which aren't
//! alpha-tested). Both are off with Mesh packs, and in Classic.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use perihelion_mesh::{fade::Foliage, hook, pack::Pack};

use crate::remaster::{self, Feature};

/// The switch table's row.
pub const MESH_PACK: Feature = Feature {
    key: "mesh_pack",
    label: "Mesh packs",
    help: "Draws the profile's mesh pack (mesh-pack in the profile folder): smoother or edited models in place of the game's rigid ones. Costs a hash of each draw's indices, and the pack's memory.",
    remastered: true,
};

unsafe extern "C" {
    fn rsx_draw_engine_set_backend_wrap(
        f: Option<unsafe extern "C" fn(*const std::ffi::c_void) -> *const std::ffi::c_void>,
    );
}

/// Denser foliage: `scatter.txt`'s copies of each plant around it, thinned with distance. On
/// in Remastered; read once, when the hook goes in (`APH_REMASTER_DENSE_FOLIAGE=0` adds no
/// copies). `APH_FOLIAGE_DENSITY` scales the listed copies (default 1, at most 16 a plant)
/// and `APH_FOLIAGE_FADE=NEAR,FAR` sets where they thin out, in the game's view distance.
pub const DENSE_FOLIAGE: Feature = Feature {
    key: "dense_foliage",
    label: "Denser foliage",
    help: "Adds copies of the level's own grass, ferns and small plants around the ones it has, with the same textures and wind, thinning out with distance (APH_FOLIAGE_DENSITY scales how many). Costs their triangles, near the camera only.",
    remastered: true,
};

/// Default distances, in clip w (the game's view distance), between which copies thin out.
const FADE_NEAR: f32 = 25.0;
const FADE_FAR: f32 = 70.0;

/// Denser foliage's setting from `density` and `fade` (`APH_FOLIAGE_DENSITY`,
/// `APH_FOLIAGE_FADE`); density 0 when the switch is off.
#[must_use]
pub fn foliage(off: bool, density: Option<&str>, fade: Option<&str>) -> Foliage {
    let density = if off {
        0.0
    } else {
        density
            .and_then(|d| d.trim().parse::<f32>().ok())
            .filter(|d| d.is_finite() && *d >= 0.0)
            .unwrap_or(1.0)
    };
    let (near, far) = fade
        .and_then(|f| {
            let (n, f) = f.split_once(',')?;
            Some((n.trim().parse::<f32>().ok()?, f.trim().parse::<f32>().ok()?))
        })
        .filter(|(n, f)| *n >= 0.0 && f > n)
        .unwrap_or((FADE_NEAR, FADE_FAR));
    Foliage {
        view_projection: remaster::RT_WORLD_VP,
        model: Some(remaster::RT_MODEL),
        near,
        far,
        density,
    }
}

/// Virtualized geometry: the pack's clustered meshes
/// drawn as a per-draw cluster cut held to a triangle budget. Off by default, in both looks;
/// `APH_REMASTER_VIRTUAL_GEOMETRY=1` turns it on (read once, when the hook goes in). Classic
/// draws the game's own meshes either way: the hook asks `replace_on` (`on`, the look and
/// the mesh pack switch) every 256 draws and draws nothing of the pack while it is false.
pub const VIRTUAL_GEOMETRY: Feature = Feature {
    key: "virtual_geometry",
    label: "Virtualized geometry",
    help: "Draws the mesh pack's dense rebuilt rocks and cliffs as clusters picked each frame by on-screen size, within a triangle budget (APH_VIRTUAL_BUDGET: low, medium, high, ultra). Costs CPU per drawn mesh and the pack's memory.",
    remastered: false,
};

/// Triangles a frame for each tier (the design's section 7); Medium is the default.
#[must_use]
pub fn budget(tier: Option<&str>) -> usize {
    match tier.map(|t| t.trim().to_ascii_lowercase()).as_deref() {
        Some("low") => 300_000,
        Some("high") => 1_000_000,
        Some("ultra") => 2_000_000,
        _ => 600_000,
    }
}

fn virt() -> Option<hook::VirtConfig> {
    remaster::switched_on(&VIRTUAL_GEOMETRY).then(|| hook::VirtConfig {
        view_projection: remaster::RT_WORLD_VP,
        model: Some(remaster::RT_MODEL),
        tau: 1.0,
        budget: budget(std::env::var("APH_VIRTUAL_BUDGET").ok().as_deref()),
    })
}

/// Distance levels for skinned replacements (perihelion `skin_lod`): off unless
/// `APH_SKIN_LOD` is set. `1` takes the defaults; `NEAR,FAR` or `NEAR,FAR,MARGIN` set where
/// characters drop from 2 levels to 1 and from 1 to the game's mesh, in clip w (view distance,
/// the game's units), and how far each boundary moves for hysteresis.
#[must_use]
pub fn skin_lod(v: Option<&str>) -> Option<perihelion_mesh::skin_lod::SkinLod> {
    let v = v.map(str::trim).filter(|v| !v.is_empty() && *v != "0")?;
    let mut n = v.split(',').map(|x| x.trim().parse::<f32>().ok());
    let (near, far, margin) = if v == "1" {
        (8.0, 24.0, 0.15)
    } else {
        let near = n.next().flatten()?;
        let far = n.next().flatten()?;
        (near, far, n.next().flatten().unwrap_or(0.15))
    };
    (near > 0.0 && far > near && (0.0..0.5).contains(&margin)).then_some(
        perihelion_mesh::skin_lod::SkinLod {
            view_projection: remaster::RT_WORLD_VP,
            model: None,
            near,
            far,
            margin,
        },
    )
}

fn on() -> bool {
    remaster::on(&MESH_PACK)
}

/// Reads `APH_MESH_PACK` and `APH_MESH_DUMP_DIR` and puts the wrapper in when either is set.
pub fn install() {
    let say = |m: String| {
        let _ = writeln!(std::io::stderr(), "[meshpack] {m}");
    };
    let pack = std::env::var_os("APH_MESH_PACK")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .filter(|d| d.join("pack.txt").exists())
        .and_then(|d| match Pack::open(&d) {
            Ok(p) => {
                say(format!(
                    "{} replacements in {} ({})",
                    p.len(),
                    d.display(),
                    if on() { "on" } else { "off in this look" }
                ));
                Some(p)
            }
            Err(e) => {
                say(format!("not used: {e}"));
                None
            }
        });
    let dump_dir = std::env::var_os("APH_MESH_DUMP_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from);
    if pack.is_none() && dump_dir.is_none() {
        return;
    }
    if let Some(c) = skin_lod(std::env::var("APH_SKIN_LOD").ok().as_deref()) {
        hook::set_skin_lod(c);
    }
    hook::set_foliage(foliage(
        remaster::switched_off(&DENSE_FOLIAGE),
        std::env::var("APH_FOLIAGE_DENSITY").ok().as_deref(),
        std::env::var("APH_FOLIAGE_FADE").ok().as_deref(),
    ));
    crate::fur::install_lod();
    if let Some(d) = std::env::var_os("APH_MESH_PACK").filter(|d| !d.is_empty()) {
        crate::fur::install_coverage(Path::new(&d));
    }
    hook::configure(hook::Config {
        dump_dir,
        pack,
        replace_on: on,
        virt: virt(),
    });
    // The pack's wind.txt surfaces (ferns, grass, moss) sway with Foliage wind.
    hook::set_wind_mark(perihelion_runtime::rsx::ffi::rsx_draw_engine_wind_word);
    // SAFETY: the engine applies the wrapper on its own thread at the next present.
    unsafe {
        rsx_draw_engine_set_backend_wrap(Some(hook::wrap));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foliage_density_and_fade_from_the_settings() {
        let f = foliage(false, None, None);
        assert_eq!((f.density, f.near, f.far), (1.0, FADE_NEAR, FADE_FAR));
        assert_eq!(f.view_projection, remaster::RT_WORLD_VP);
        let f = foliage(false, Some(" 2.5 "), Some("10, 40"));
        assert_eq!((f.density, f.near, f.far), (2.5, 10.0, 40.0));
        // Off, or nonsense: no copies, or the defaults.
        assert_eq!(foliage(true, Some("3"), None).density, 0.0);
        let f = foliage(false, Some("-1"), Some("40,10"));
        assert_eq!((f.density, f.near, f.far), (1.0, FADE_NEAR, FADE_FAR));
    }

    #[test]
    fn budget_tiers() {
        assert_eq!(budget(None), 600_000);
        assert_eq!(budget(Some(" Low")), 300_000);
        assert_eq!(budget(Some("ultra")), 2_000_000);
        assert_eq!(budget(Some("bogus")), 600_000);
    }

    #[test]
    fn skin_lod_is_off_unless_set() {
        assert_eq!(skin_lod(None), None);
        assert_eq!(skin_lod(Some("")), None);
        assert_eq!(skin_lod(Some("0")), None);
        let d = skin_lod(Some("1")).expect("defaults");
        assert!((d.near - 8.0).abs() < 1e-6 && (d.far - 24.0).abs() < 1e-6);
        let c = skin_lod(Some("5, 20, 0.1")).expect("set");
        assert!((c.near - 5.0).abs() < 1e-6 && (c.far - 20.0).abs() < 1e-6);
        assert!((c.margin - 0.1).abs() < 1e-6);
        assert_eq!(skin_lod(Some("20,5")), None, "far before near");
        assert_eq!(skin_lod(Some("bogus")), None);
    }
}
