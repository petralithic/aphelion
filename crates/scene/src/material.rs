//! Materials (`shaders.dat`): section 0x5000 the maps and numbers, 0x5D00 the ids, 0x11300 the
//! artists' names. The names say what a surface is, which the numbers alone don't.

use std::collections::HashMap;

use crate::ighw::Ighw;
use crate::scene::{Blend, Material, NONE, Surface};

/// Words in the artists' paths and what they mean, the first match winning.
const WORDS: &[(&str, Surface)] = &[
    ("water", Surface::Water),
    ("falls", Surface::Water),
    ("river", Surface::Water),
    ("caustic", Surface::Water),
    ("bubbles", Surface::Water),
    ("glass", Surface::Glass),
    ("grass", Surface::Leaf),
    ("leaf", Surface::Leaf),
    ("leaves", Surface::Leaf),
    ("furtree_trunk", Surface::Bark),
    ("kelp", Surface::Leaf),
    ("clover", Surface::Leaf),
    ("moss_vines", Surface::Leaf),
    ("fur", Surface::Fur),
    ("foliage", Surface::Leaf),
    ("canopy", Surface::Leaf),
    ("palm", Surface::Leaf),
    ("agave", Surface::Leaf),
    ("vine", Surface::Leaf),
    ("plant", Surface::Leaf),
    ("groundcover", Surface::Leaf),
    ("bark", Surface::Bark),
    ("trunk", Surface::Bark),
    ("wood", Surface::Bark),
    ("root", Surface::Bark),
    ("tree", Surface::Bark),
    ("ground", Surface::Ground),
    ("dirt", Surface::Ground),
    ("terrain", Surface::Ground),
    ("sand", Surface::Ground),
    ("metal", Surface::Metal),
    ("tech", Surface::Metal),
    ("ship", Surface::Metal),
    ("aphelion", Surface::Metal),
    ("weapon", Surface::Metal),
    ("armor", Surface::Metal),
    ("wrench", Surface::Metal),
    ("bolt", Surface::Metal),
    ("strap", Surface::Cloth),
    ("cloth", Surface::Cloth),
    ("glove", Surface::Cloth),
    ("skin", Surface::Skin),
    ("face", Surface::Skin),
    ("stone", Surface::Stone),
    ("rock", Surface::Stone),
    ("brick", Surface::Stone),
    ("column", Surface::Stone),
    ("cliff", Surface::Stone),
    ("concrete", Surface::Stone),
    ("pillar", Surface::Stone),
    ("architecture", Surface::Stone),
    ("walls", Surface::Stone),
    ("rubble", Surface::Stone),
];

/// The surface an artists' path names. Its last part counts before its folders.
#[must_use]
pub fn surface(path: &str) -> Surface {
    let path = path.to_ascii_lowercase();
    path.rsplit('/')
        .find_map(|part| WORDS.iter().find(|w| part.contains(w.0)).map(|w| w.1))
        .unwrap_or_default()
}

/// What a mesh with no known material is drawn with.
#[must_use]
pub const fn missing() -> Material {
    Material {
        name: String::new(),
        maps: [NONE; 4],
        map_names: [const { String::new() }; 4],
        flags: 0,
        tint: [1.0; 3],
        specular: [0.2; 3],
        glows: false,
        exponent: 9.0,
        detail_scale: 1.0,
        parallax: [0.0; 2],
        relief: 0.0,
        blend: Blend::Opaque,
        surface: Surface::Plain,
    }
}

/// Bits 16 to 18 of the flag word at 0x20 are how a material goes over what is behind it (told
/// apart by the artists' names).
const fn blend(flags: u32) -> Blend {
    match flags >> 16 & 7 {
        1 => Blend::Overlay,
        2 | 3 => Blend::Additive,
        4 | 5 => Blend::Cutout,
        6 | 7 => Blend::Alpha,
        _ => Blend::Opaque,
    }
}

/// Set where the extra map has no glow in its blue.
const NO_GLOW: u32 = 8;
/// Materials with their own shader (fur, leaf cards) keep other numbers where these are.
const SPECIAL: u32 = 0x0000_0C00;

/// Reads one material; `textures` maps a texture's id to its index.
#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn read(f: Ighw, textures: &HashMap<u32, u32>) -> Material {
    let (h, ids) = (f.section(0x5000), f.section(0x5D00));
    let names: Vec<String> = f
        .section(0x11300)
        .0
        .split(|&c| c == 0)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    let map = |k: usize| {
        let i = h.u32(k * 4);
        if i == NONE {
            return NONE;
        }
        textures
            .get(&ids.u32(0x10 + i as usize * 4))
            .copied()
            .unwrap_or(NONE)
    };
    let map_names: [String; 4] =
        std::array::from_fn(|k| names.get(k + 1).cloned().unwrap_or_default());
    let flags = h.u32(0x20);
    let name = names.first().cloned().unwrap_or_default();
    let named = surface(&name);
    let surface = if named == Surface::Plain {
        names.get(1).map_or(named, |n| surface(n))
    } else {
        named
    };
    // What a tree's name covers and its map cuts out is its leaves.
    let surface = if surface == Surface::Bark && blend(flags) == Blend::Cutout {
        Surface::Leaf
    } else {
        surface
    };
    let plain = missing();
    if flags & SPECIAL != 0 {
        let mut maps: [u32; 4] = std::array::from_fn(map);
        if flags & SPECIAL == SPECIAL {
            // A fur skin's second map is which way the fur lies, not a normal map.
            maps[1] = NONE;
        }
        return Material {
            maps,
            map_names,
            flags,
            surface,
            // Leaf cards and fur fins are cut out by their colour map's alpha.
            blend: if flags & 0x0200 != 0 {
                Blend::Cutout
            } else if flags & SPECIAL == SPECIAL {
                // The skin under the fur is solid; only the fins and shells are see-through.
                Blend::Opaque
            } else {
                blend(flags)
            },
            name,
            ..plain
        };
    }
    Material {
        maps: std::array::from_fn(map),
        map_names,
        flags,
        tint: h.f32s(0x24),
        specular: h.f32s(0x50),
        glows: flags & NO_GLOW == 0,
        exponent: h.f32(0x38),
        detail_scale: h.f32(0x3C),
        parallax: h.f32s(0x60),
        relief: 0.0,
        blend: if name.contains("shadowcaster_only") {
            Blend::ShadowOnly
        } else {
            blend(flags)
        },
        surface,
        name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_say_what_a_surface_is() {
        for (n, s) in [
            (
                "zolar_forest/shaders/vic_rubblebricks/vic_bricks_moss_a",
                Surface::Stone,
            ),
            (
                "artdepartment/environment/zolar_forest/plant/canopy_c",
                Surface::Leaf,
            ),
            ("characters/hero/xbow_upgrade_glass", Surface::Glass),
            ("bird_two_body/bird_two_body", Surface::Plain),
        ] {
            assert_eq!(surface(n), s, "{n}");
        }
    }
}
