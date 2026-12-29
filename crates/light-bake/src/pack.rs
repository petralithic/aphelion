//! Baked maps as a texture pack (`crates/engine/src/texpack.rs`): each is a DDS named by the hash
//! of the game's map it replaces, so the game takes it with nothing else changed.

use aphelion_files::rsxhash;
use aphelion_scene::scene::{Format, Scene, Texture};
use std::collections::HashMap;
use std::io;
use std::path::Path;

/// The game's byte for a DXT1 texture (`CELL_GCM_TEXTURE_COMPRESSED_DXT1`).
const DXT1: u32 = 0x86;

/// The name a pack has for one of the game's maps.
#[must_use]
pub fn key(old: &Texture) -> String {
    let hash = rsxhash::content(&old.data);
    format!("{hash:016x}-{}x{}-{DXT1:02x}", old.width, old.height)
}

/// Writes `maps`, each by the texture of `scene` it replaces, into the pack folder `out`.
///
/// Returns how many it wrote and how many it left out: where several of the game's maps are the
/// same, as flat ones are, a pack can't tell them apart, and the game's own stays unless the new
/// ones agree too.
///
/// # Errors
/// When the folder or a file can't be written.
pub fn write(scene: &Scene, maps: &[(u32, Texture)], out: &Path) -> io::Result<(usize, usize)> {
    let mut by_key: HashMap<String, Option<&Texture>> = HashMap::new();
    for (id, new) in maps {
        let old = &scene.textures[*id as usize];
        if new.format != Format::Bc1 || old.format != Format::Bc1 {
            continue;
        }
        by_key
            .entry(key(old))
            .and_modify(|had| *had = had.filter(|had| *had == new))
            .or_insert(Some(new));
    }
    std::fs::create_dir_all(out)?;
    std::fs::write(out.join("pack.txt"), "format 1\nhash rsx-content-1\n")?;
    let mut made = 0;
    for (key, t) in &by_key {
        let file = out.join(format!("{key}.dds"));
        let Some(t) = t else {
            // One an earlier bake left here would still be drawn.
            if file.exists() {
                std::fs::remove_file(file)?;
            }
            continue;
        };
        std::fs::write(file, dds(t))?;
        made += 1;
    }
    Ok((made, by_key.len() - made))
}

/// A BC1 texture in the DDS container, with the newer header that says it is not sRGB.
fn dds(t: &Texture) -> Vec<u8> {
    // Size, caps, height, width, linear size and mips.
    let flags = 0x1 | 0x2 | 0x4 | 0x1000 | 0x8_0000 | 0x2_0000;
    let top = t.width.div_ceil(4) * t.height.div_ceil(4) * 8;
    let mut words = vec![
        u32::from_le_bytes(*b"DDS "),
        124,
        flags,
        t.height,
        t.width,
        top,
        0,
        t.mips,
    ];
    words.extend([0; 11]);
    // The pixel format: a four-letter code, in the header after this one.
    words.extend([32, 0x4, u32::from_le_bytes(*b"DX10"), 0, 0, 0, 0, 0]);
    // A texture with mips.
    words.extend([0x1000 | 0x40_0000 | 0x8, 0, 0, 0, 0]);
    // BC1_UNORM, two dimensions, one of it.
    words.extend([71, 3, 0, 1, 0]);
    let mut out: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    out.extend(&t.data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dds_has_its_headers_then_its_blocks() {
        let t = Texture {
            format: Format::Bc1,
            width: 8,
            height: 4,
            mips: 1,
            data: (0..16).collect(),
        };
        let d = dds(&t);
        assert_eq!(d.len(), 4 + 124 + 20 + 16);
        assert_eq!((d[12], d[16], d[28]), (4, 8, 1));
        assert_eq!((&d[84..88], d[128]), (&b"DX10"[..], 71));
        assert_eq!(d[148..], t.data);
    }
}
