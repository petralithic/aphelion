//! Material packs: what each texture is made
//! of, keyed exactly as a texture pack is ([`crate::texpack::key`], `rsx-content-1`), so the
//! remaster lighting and the ray-traced GI can look a texture's material up by the key the
//! draw engine already computes for it.
//!
//! A material pack lives in the texture pack's folder: `materials.txt` and `materials.tsv`,
//! beside the maps it names.
//!
//! ```text
//! materials.txt:  format 1
//!                 hash rsx-content-1
//! materials.tsv:  # key class albedo_r albedo_g albedo_b roughness metal emissive_r emissive_g emissive_b emissive maps
//!                 0123456789abcdef-256x256-86 stone 0.312 0.288 0.251 0.85 0 0 0 0 0 anr
//! ```
//!
//! One row per texture, tab- or space-separated, `#` lines ignored. `albedo_*` is the mean
//! linear-RGB colour of the de-lit albedo; `roughness` and `metal` (0 to 1) are the values to
//! use where the texture has no map of its own; `emissive_*` is the mean linear colour of the
//! glowing part and `emissive` its strength (0 when nothing glows). `maps` lists the map files
//! the pack has for the key, one letter each, `-` for none:
//!
//! - `a`: `<key>.png`, the de-lit albedo the texture pack draws (its alpha is the game's).
//! - `n`: `<key>.n.png`, a tangent-space normal (R = +U, G = +V, B = out, 0.5 = zero).
//! - `r`: `<key>.r.png`, roughness in R and metal in G.
//! - `e`: `<key>.e.png`, emissive colour (linear, premultiplied by strength / `emissive`).
//!
//! Each map may instead be shipped block-compressed under the same stem with a `.dds`
//! extension; the PNG is the tool's intermediate.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

/// The manifest's version.
pub const FORMAT: &str = "1";

/// What a texture is made of. The heuristics that pick it are the pack tool's; the engine and
/// the GI only read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    Stone,
    Foliage,
    Metal,
    Water,
    Character,
    Emissive,
    Sky,
    Ui,
    /// One of the game's own normal maps: not a surface colour, never lit or bounced.
    Normal,
}

impl Class {
    pub const ALL: [Self; 9] = [
        Self::Stone,
        Self::Foliage,
        Self::Metal,
        Self::Water,
        Self::Character,
        Self::Emissive,
        Self::Sky,
        Self::Ui,
        Self::Normal,
    ];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Stone => "stone",
            Self::Foliage => "foliage",
            Self::Metal => "metal",
            Self::Water => "water",
            Self::Character => "character",
            Self::Emissive => "emissive",
            Self::Sky => "sky",
            Self::Ui => "ui",
            Self::Normal => "normal",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == s)
    }
}

/// One texture's row.
#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    pub class: Class,
    /// Mean linear RGB of the de-lit albedo.
    pub albedo: [f32; 3],
    pub roughness: f32,
    pub metal: f32,
    /// Mean linear RGB of the glowing part.
    pub emissive_rgb: [f32; 3],
    /// 0 when nothing glows.
    pub emissive: f32,
    /// Which map files the pack has: `a`, `n`, `r`, `e`.
    pub maps: String,
}

/// The table's header line.
pub const HEADER: &str = "# key\tclass\talbedo_r\talbedo_g\talbedo_b\troughness\tmetal\temissive_r\temissive_g\temissive_b\temissive\tmaps";

/// The manifest `materials.txt` holds.
#[must_use]
pub fn manifest() -> String {
    format!("format {FORMAT}\nhash {}\n", crate::texpack::HASH_SCHEME)
}

/// One row of `materials.tsv`.
#[must_use]
pub fn row(key: &str, m: &Material) -> String {
    let mut s = String::with_capacity(96);
    let _ = write!(s, "{key}\t{}", m.class.name());
    for v in m.albedo {
        let _ = write!(s, "\t{v:.3}");
    }
    let _ = write!(s, "\t{:.2}\t{:.2}", m.roughness, m.metal);
    for v in m.emissive_rgb {
        let _ = write!(s, "\t{v:.3}");
    }
    let maps = if m.maps.is_empty() { "-" } else { &m.maps };
    let _ = write!(s, "\t{:.2}\t{maps}", m.emissive);
    s
}

/// Reads one row: its key and material. `None` for comments, blank lines and malformed rows.
#[must_use]
pub fn parse_row(line: &str) -> Option<(String, Material)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let f: Vec<&str> = line.split_whitespace().collect();
    if f.len() != 12 {
        return None;
    }
    let key = f[0].to_ascii_lowercase();
    crate::texpack::parse_key(&key)?;
    let n = |i: usize| f[i].parse::<f32>().ok().filter(|v| v.is_finite());
    Some((
        key,
        Material {
            class: Class::parse(f[1])?,
            albedo: [n(2)?, n(3)?, n(4)?],
            roughness: n(5)?.clamp(0.0, 1.0),
            metal: n(6)?.clamp(0.0, 1.0),
            emissive_rgb: [n(7)?, n(8)?, n(9)?],
            emissive: n(10)?.max(0.0),
            maps: if f[11] == "-" {
                String::new()
            } else {
                f[11].to_string()
            },
        },
    ))
}

/// A loaded material table.
#[derive(Default)]
pub struct Table {
    pub rows: HashMap<String, Material>,
}

impl Table {
    /// Reads `materials.txt` and `materials.tsv` from a pack folder.
    ///
    /// # Errors
    /// When the manifest is missing or names another format or key scheme, or the table
    /// can't be read. Malformed rows are skipped and counted in the second value.
    pub fn open(dir: &Path) -> Result<(Self, usize), String> {
        let m = dir.join("materials.txt");
        let manifest = std::fs::read_to_string(&m).map_err(|e| format!("{}: {e}", m.display()))?;
        let mut format = None;
        let mut scheme = None;
        for line in manifest.lines() {
            match line.split_once(' ') {
                Some(("format", v)) => format = Some(v.trim()),
                Some(("hash", v)) => scheme = Some(v.trim()),
                _ => {}
            }
        }
        if format != Some(FORMAT) {
            return Err(format!(
                "materials.txt: format {format:?}, this engine reads {FORMAT}"
            ));
        }
        if scheme != Some(crate::texpack::HASH_SCHEME) {
            return Err(format!(
                "materials.txt: hash {scheme:?}, this engine computes {}",
                crate::texpack::HASH_SCHEME
            ));
        }
        let t = dir.join("materials.tsv");
        let text = std::fs::read_to_string(&t).map_err(|e| format!("{}: {e}", t.display()))?;
        let mut rows = HashMap::new();
        let mut bad = 0;
        for line in text.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            match parse_row(l) {
                Some((k, m)) => {
                    rows.insert(k, m);
                }
                None => bad += 1,
            }
        }
        Ok((Self { rows }, bad))
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Material> {
        self.rows.get(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_round_trips() {
        let m = Material {
            class: Class::Metal,
            albedo: [0.25, 0.5, 0.125],
            roughness: 0.35,
            metal: 1.0,
            emissive_rgb: [0.0, 0.0, 0.0],
            emissive: 0.0,
            maps: "anr".into(),
        };
        let k = "0123456789abcdef-256x128-86";
        let (k2, m2) = parse_row(&row(k, &m)).unwrap();
        assert_eq!(k2, k);
        assert_eq!(m2, m);
        let none = Material {
            maps: String::new(),
            ..m
        };
        assert!(row(k, &none).ends_with("\t-"));
        assert_eq!(parse_row(&row(k, &none)).unwrap().1.maps, "");
    }

    #[test]
    fn bad_rows_are_skipped() {
        assert!(parse_row("# key class").is_none());
        assert!(parse_row("nothex-1x1-86 stone 0 0 0 0 0 0 0 0 0 -").is_none());
        assert!(parse_row("0123456789abcdef-1x1-86 granite 0 0 0 0 0 0 0 0 0 -").is_none());
        assert!(parse_row("0123456789abcdef-1x1-86 stone 0 0 0 0 0 0 0 0 -").is_none());
    }
}
