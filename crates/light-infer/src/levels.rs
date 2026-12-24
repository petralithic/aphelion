//! Each level light-infer knows: its number (`acit_current_level`, the order of savesync
//! warp.rs `LEVELS`, which also names its light file `level-NN.lights`), its folder in the
//! game's `packed/levels`, and how its pools of light are found. A new planet needs only its row
//! here; its file is then `light-infer pack GAME_ROOT PACK_DIR SLUG`.

/// How pools of light are found in a set of samples ([`crate::infer`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tuning {
    /// Grid cell (world units): samples in touching cells join one pool.
    pub cell: f32,
    /// The widest spread (world units) a pool can have and be a point light (a lamp, a glowing
    /// thing); wider pools are area lights (bounced light).
    pub compact: f32,
    /// Fewest samples a pool needs to become a light.
    pub min_pool: usize,
    /// How much brighter than the ambient (the median sample) a sample must be to count.
    pub rise: f32,
}

/// Mesh dump vertices: dense, so small cells and big pools.
pub const MESH: Tuning = Tuning {
    cell: 2.0,
    compact: 8.0,
    min_pool: 12,
    rise: 1.5,
};

/// Lightmap probes (one a tie instance): sparse, so wide cells and a few probes a pool.
pub const PROBES: Tuning = Tuning {
    cell: 8.0,
    compact: 24.0,
    min_pool: 3,
    rise: 1.6,
};

/// One level.
#[derive(Clone, Copy, Debug)]
pub struct Level {
    pub number: u32,
    /// savesync warp.rs's slug.
    pub slug: &'static str,
    /// The folder under `PS3_GAME/USRDIR/packed/levels`.
    pub folder: &'static str,
    pub name: &'static str,
    /// Lightmap probe tuning (mesh dumps use [`MESH`]).
    pub probes: Tuning,
}

const fn level(number: u32, slug: &'static str, folder: &'static str, name: &'static str) -> Level {
    Level {
        number,
        slug,
        folder,
        name,
        probes: PROBES,
    }
}

/// Every playable level (savesync warp.rs `LEVELS`, 1 to 21). Space sectors have few or no
/// lightmaps and get no lights.
pub const LEVELS: [Level; 21] = [
    level(1, "great-clock-a", "great_clock_a", "Great Clock A"),
    level(2, "zolar-forest", "zolar_forest", "Zolar Forest"),
    level(3, "space-sector-1", "space_sector_1", "Space Sector 1"),
    level(4, "galacton-ship", "galacton_ship", "Vorselon's ship"),
    level(5, "great-clock-b", "great_clock_b", "Great Clock B"),
    level(6, "space-sector-2", "space_sector_2", "Space Sector 2"),
    level(7, "molonoth", "molonoth", "Molonoth"),
    level(8, "axiom-city", "axiom_city", "Axiom City"),
    level(9, "great-clock-c", "great_clock_c", "Great Clock C"),
    level(10, "space-sector-3", "space_sector_3", "Space Sector 3"),
    level(11, "krell-canyon", "krell_canyon", "Krell Canyon"),
    level(12, "agorian-arena", "agorian_arena", "Agorian arena"),
    level(13, "tombli", "tombli", "Tombli"),
    level(14, "great-clock-d", "great_clock_d", "Great Clock D"),
    level(15, "space-sector-4", "space_sector_4", "Space Sector 4"),
    level(16, "valkyrie-fleet", "valkyrie_fleet", "Valkyrie fleet"),
    level(
        17,
        "nefarious-station",
        "nefarious_station",
        "Nefarious space station",
    ),
    level(
        18,
        "space-sector-5",
        "space_sector_5",
        "Space Sector 5 (Corvus)",
    ),
    level(19, "gimlick", "gimlick_valley", "Gimlick"),
    level(20, "great-clock-e", "great_clock_e", "Great Clock E"),
    level(21, "museum", "insomniac_museum", "Insomniac Museum"),
];

/// A level by its slug, folder or number.
#[must_use]
pub fn find(key: &str) -> Option<&'static Level> {
    LEVELS.iter().find(|l| {
        l.slug == key || l.folder == key || key.parse::<u32>().is_ok_and(|n| n == l.number)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_numbered_in_order_and_found_by_any_name() {
        for (i, l) in LEVELS.iter().enumerate() {
            assert_eq!(l.number as usize, i + 1);
            assert_eq!(l.folder, l.folder.to_ascii_lowercase());
        }
        assert_eq!(find("zolar-forest").map(|l| l.number), Some(2));
        assert_eq!(find("axiom_city").map(|l| l.number), Some(8));
        assert_eq!(find("20").map(|l| l.folder), Some("great_clock_e"));
        assert!(find("nowhere").is_none());
    }
}
