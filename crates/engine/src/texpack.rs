//! Texture replacement by hash: a remaster
//! effect ([`TEXTURES`], on in the Remastered look) that draws a pack's images in place of the
//! game's textures.
//!
//! A pack is a folder outside the repo, the profile's `texture-pack` (the launcher passes it
//! as `APH_TEXTURE_PACK`), made on the player's machine. It holds `pack.txt` and one PNG per
//! replaced texture:
//!
//! ```text
//! format 1
//! hash rsx-content-1
//! ```
//!
//! `format` is this layout's version and `hash` the key scheme: `rsx-content-1` is the draw
//! engine's texture cache hash (Perihelion's `eng_texture_content_hash` over the texture's
//! guest bytes, mip chain included). A PNG is named by its key, `<hash>-<w>x<h>-<fmt>.png`:
//! the hash as 16 hex digits, the guest texture's size and its SET_TEXTURE_FORMAT byte as two
//! hex digits, so `0123456789abcdef-256x256-86.png`. Its own size can differ (an upscale); it
//! is drawn as one level of RGBA8 through the same channel mapping as the game's texture.
//! `<key>.dds` instead (it wins when both are there) is drawn in its own format with its mip
//! chain: BC1, BC3, BC5, BC7 or ASTC 4x4, as `aph-materials` writes them; a GPU without BC
//! gets BC decoded to RGBA8 from the second level down, and one without ASTC the game's own
//! texture (texload.rs).
//!
//! A DDS replacement can have material maps beside it, as `aph-materials` writes them:
//! `<key>.n.dds` a tangent-space normal map, `<key>.r.dds` roughness and metal, `<key>.e.dds`
//! emitted light. The draw engine asks for them (`rsx_draw_engine_set_texture_maps`) right after
//! it takes the replacement and binds them beside it, at register(t20) to (t22), for every draw
//! whose unit 0 is that texture; the remastered material shaders read them there.
//!
//! `dense.txt` lists keys (one a line, `#` comments) whose surfaces the geometry pass rebuilds
//! as dense meshes from the pack's height maps: the mesh carries the big relief, so their
//! normal maps are flattened toward flat by a strength (a second column, 0 to 1, else
//! [`DENSE_NORMAL`]) while [`MATERIALS_DENSE_NORMAL`] is on, so the relief isn't lit twice. The
//! strength applies as a map loads: BC5 maps are scaled in their block endpoints, RGBA8 ones per
//! texel, and ASTC ones are left as they are.
//!
//! `<key>.msdf.png` is the texture as a multi-channel signed distance field (RGB, 0.5 on the
//! edge, inside above; the `hud-msdf` tool bakes one from a HUD font or icon texture with the
//! same UV layout). The draw engine decodes it in every fragment program that fetches it into
//! white with the shape's coverage as alpha, anti-aliased on screen, so the shape stays sharp
//! at any resolution. It is drawn in place of `<key>.png` while [`VECTOR_HUD`] is on, and the
//! plain image (an upscale, say) stays the fallback when it is off.
//!
//! `<key>.layers.png` is a multi-colour icon as layers (the `hud-msdf layers` bake): a smooth
//! base for its glows and gradients, and its flat colour regions as distance-field layers with
//! their colours, drawn over the base with edges sharp at any size. Also under [`VECTOR_HUD`],
//! and it wins over a `.msdf.png` of the same key.
//!
//! `<key>.decal.dds` (or `.decal.png`) is a sign, decal or other hard-edged flat graphic in
//! the world as vector colour layers (the `hud-msdf decal` bake): one MTSDF per colour region,
//! the colours, and a residual that keeps the original's wear and grime, with its own mips.
//! The draw engine draws it through the layered path (it marks itself in its last texel), with
//! edges sharp at any distance and angle and a wrapping coordinate for tiled panels. It is
//! drawn in place of the plain image (the materials pack's upscale, say) while
//! [`VECTOR_DECALS`] is on; the plain one stays the fallback when it is off.
//!
//! The light pack (`APH_LIGHT_PACK`) can hold a second pack in its `maps` folder: the lightmaps
//! `light-bake` traced for a level, drawn in place of the game's while [`TRACED_LIGHT`] is on.
//! Each folder in `maps` with a `pack.txt` is one more level's.
//!
//! `APH_TEXTURE_DUMP=<file>` appends the key of every texture the pack doesn't have, once each
//! (`key fmt w h levels`), so a pack can be made from what a level loads. It changes nothing on
//! screen and runs in either look.
//!
//! `APH_TEXTURE_DUMP_DIR=<dir>` writes the top mip level of every texture the pack doesn't
//! have, once each, as an RGBA8 PNG named by its key (`<key>.png`), so it can be edited or
//! upscaled and dropped into the pack folder unchanged. The image is what the game shows:
//! deswizzled, decoded (A8R8G8B8, D8R8G8B8, DXT1/3/5, the 16-bit formats, B8 and G8B8;
//! texdecode.rs) and passed through the texture's channel crossbar. Other formats are skipped
//! and logged once each. The draw engine's thread only copies the bytes into a queue; a writer
//! thread decodes and writes. It needs the draw engine's dump hook (`dump_hook`, registered
//! through `rsx_draw_engine_set_texture_dump` when the directory is set, and with a pack for
//! the menu text baker, `GlyphPages`).
//!
//! The `texture-pack` tool (src/bin/texture-pack.rs) makes and checks a pack folder:
//! `texture-pack init DIR` writes `pack.txt` when it is missing, and `texture-pack check DIR`
//! reads it, checks every PNG's name is a key and that it decodes, and warns about keys whose
//! guest size or format byte no texture of the game has.
//!
//! The draw engine asks for each new 2D texture, through
//! `rsx_draw_engine_set_texture_replace2`, only when a pack or a dump is configured. In the
//! Classic look the answer is always "keep the game's", so the picture is the game's own; a
//! texture replaced before F4 switched to Classic stays until the game uploads it again.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::remaster::{self, Feature};
use crate::texload::{self, Texture};

/// The switch table's row.
pub const TEXTURES: Feature = Feature {
    key: "textures",
    label: "Texture packs",
    help: "Draws the profile's texture pack (texture-pack in the profile folder) in place of the game's textures. Costs a hash of each texture as it loads, and the pack's memory.",
    remastered: true,
};

/// The switch for the light pack's lightmaps ([`TRACED_DIR`]). Off in Remastered until a level
/// played with them has been checked.
pub const TRACED_LIGHT: Feature = Feature {
    key: "traced_light",
    label: "Traced light",
    help: "Draws the scenery with sunlight, shade and bounced light traced ray by ray ahead of time (the light pack's maps folder, made by light-bake), in place of the lightmaps the game shipped with. Costs nothing a frame: the maps are the size of the game's. Turn Placed lights off with it: they stand for lamps in the old maps. Changes as each map loads.",
    remastered: false,
};

/// The light pack's folder of lightmaps, a pack of its own with a `pack.txt`.
pub const TRACED_DIR: &str = "maps";

/// The switch for `dense.txt`'s normal-map strength.
pub const MATERIALS_DENSE_NORMAL: Feature = Feature {
    key: "materials_dense_normal",
    label: "Dense-mesh normal strength",
    help: "Surfaces the geometry pass rebuilds as dense meshes (the pack's dense.txt) take their normal maps at half strength, so the mesh's own relief isn't lit twice. Applies as each map loads. Needs texture packs on.",
    remastered: true,
};

/// The normal-map strength for a `dense.txt` key without one of its own.
pub const DENSE_NORMAL: f32 = 0.5;

/// The switch for `<key>.msdf.png` images.
pub const VECTOR_HUD: Feature = Feature {
    key: "vector_hud",
    label: "Vector HUD and fonts",
    help: "Draws the HUD's text and icons from the texture pack's vector (MSDF) images, sharp at any resolution, in place of upscaled bitmaps. Costs a few instructions in the HUD's draws.",
    remastered: true,
};

/// The switch for `<key>.decal` images. Off in Remastered until the integration build has
/// checked it.
pub const VECTOR_DECALS: Feature = Feature {
    key: "vector_decals",
    label: "Vector signs and decals",
    help: "Draws the world's signs, emblems, panels and other hard-edged flat graphics from the texture pack's vector images, sharp at any distance, with the original wear kept on top. Costs a few texture reads in the draws that use them.",
    remastered: false,
};

/// The switch for baking the menus' font pages in game ([`GlyphPages`]). On in Remastered, so
/// every screen's text goes vector without a capture of it; Classic keeps the game's pages.
pub const VECTOR_MENU_TEXT: Feature = Feature {
    key: "vector_menu_text",
    label: "Vector menu text",
    help: "Bakes each menu font page into a vector image in the background the first time it shows, kept in the texture pack's baked folder: the page shows as it is for the moment the bake takes, then sharp at any resolution, and at once on later showings. Costs under a second of one background core per new page. Needs texture packs and Vector HUD on.",
    remastered: true,
};

/// The pack's subfolder for the font pages the game bakes.
pub const BAKED_DIR: &str = "baked";

/// Whether a texture can be a font page Scaleform fills as text appears: one linear channel
/// (B8) and square, 256 to 1024 texels a side. A swizzled one is art: Zolar Forest's sun glow
/// passed for letters, and its outline left a small hard disc for a sun.
#[must_use]
pub const fn glyph_page_shape(fmt: u32, w: u32, h: u32) -> bool {
    fmt & 0xBF == 0xA1 && w == h && w.is_power_of_two() && w >= 256 && w <= 1024
}

/// The vector images of a key, `<key>.<suffix>`, as [`pick`] prefers them.
const VECTOR_SUFFIXES: [&str; 3] = [".decal", ".layers", ".msdf"];

/// `stem` without its vector suffix, if it has one.
fn bare(stem: &str) -> &str {
    VECTOR_SUFFIXES
        .iter()
        .find_map(|x| stem.strip_suffix(x))
        .unwrap_or(stem)
}

/// The draw engine's flag for an MSDF image (`RSX_TEX_REPLACE_MSDF`).
const REPLACE_MSDF: u32 = 1;
/// The draw engine's flag for a layered image (`RSX_TEX_REPLACE_LAYERED`).
const REPLACE_LAYERED: u32 = 2;

/// The key scheme this engine computes.
pub const HASH_SCHEME: &str = "rsx-content-1";

/// A texture's key.
#[must_use]
pub fn key(hash: u64, fmt: u32, w: u32, h: u32) -> String {
    format!("{hash:016x}-{w}x{h}-{:02x}", fmt & 0xFF)
}

/// A key's parts, read back from a PNG's file stem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub hash: u64,
    pub w: u32,
    pub h: u32,
    pub fmt: u8,
}

/// Reads a key (`<16 hex>-<w>x<h>-<2 hex>`, any case) as [`key`] writes it.
#[must_use]
pub fn parse_key(s: &str) -> Option<Key> {
    let (hash, rest) = s.split_once('-')?;
    let (size, fmt) = rest.split_once('-')?;
    let (w, h) = size.split_once('x')?;
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    let hexes = |t: &str, n| t.len() == n && t.bytes().all(|b| b.is_ascii_hexdigit());
    if !hexes(hash, 16) || !hexes(fmt, 2) || !digits(w) || !digits(h) {
        return None;
    }
    Some(Key {
        hash: u64::from_str_radix(hash, 16).ok()?,
        w: w.parse().ok().filter(|&v| v > 0)?,
        h: h.parse().ok().filter(|&v| v > 0)?,
        fmt: u8::from_str_radix(fmt, 16).ok()?,
    })
}

impl Key {
    /// Whether the game draws this texture itself, as a render target it rewrites, so that no
    /// fixed image can stand in for it: a depth or floating-point format (only render targets
    /// have those), or a linear (pitched, unswizzled) texture the size of a screen, which is a
    /// colour target read back as a texture. A pack image for one froze whatever the game
    /// draws there (in Zolar Forest, a 1280x720 linear target took the sun's glare with it).
    #[must_use]
    pub const fn rewritten_by_game(&self) -> bool {
        let base = self.fmt & 0x9F;
        let linear = self.fmt & 0x20 != 0;
        let target_format = matches!(base, 0x90..=0x93 | 0x9A..=0x9C | 0x9F);
        let screen_sized = self.w >= 640
            && self.h >= 352
            && !(self.w.is_power_of_two() && self.h.is_power_of_two());
        target_format || (linear && screen_sized)
    }

    /// Whether the guest format has one or two channels (B8, G8B8, X16, Y16X16, HILO8). The
    /// game reads those through a crossbar that spreads a channel the pack's RGBA image doesn't
    /// hold where the dump put it, so a replacement comes out wrong (Zolar Forest's B8 sun glow
    /// turned the sun brown).
    #[must_use]
    pub const fn narrow_channels(&self) -> bool {
        matches!(self.fmt & 0x9F, 0x81 | 0x8B | 0x94 | 0x95 | 0x98 | 0x99)
    }

    /// Whether a pack leaves this texture as the game has it: a target it rewrites or a mask
    /// with fewer than three channels.
    #[must_use]
    pub const fn left_out(&self) -> bool {
        self.rewritten_by_game() || self.narrow_channels()
    }
}

/// The manifest `init` writes.
#[must_use]
pub fn manifest() -> String {
    format!("format 1\nhash {HASH_SCHEME}\n")
}

/// Writes `pack.txt` into `dir` (made if missing) unless one is there; true when written.
///
/// # Errors
/// When the folder or file can't be made.
pub fn init(dir: &Path) -> Result<bool, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join("pack.txt");
    if path.exists() {
        return Ok(false);
    }
    std::fs::write(&path, manifest()).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(true)
}

/// What [`check`] found: each line names a file.
#[derive(Debug, Default)]
pub struct Report {
    pub images: usize,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// Whether a format byte is one of the RSX texture formats (any LN/UN flags).
const fn known_format(fmt: u8) -> bool {
    matches!(fmt & 0x9F, 0x81..=0x88 | 0x8B | 0x8E | 0x8F | 0x90..=0x9F)
        || matches!(fmt, 0xAD | 0xAE)
}

/// Checks a pack folder: its manifest (as [`Pack::open`] reads it), every PNG's and DDS's
/// (zstd or not, material maps included) name and that it decodes. Names whose size or format no game texture can have are warnings.
///
/// # Errors
/// When the manifest is missing or wrong, so the engine wouldn't use the pack at all.
pub fn check(dir: &Path) -> Result<Report, String> {
    Pack::open(dir)?;
    let mut r = Report::default();
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| texload::stem_ext(p).is_some_and(|(_, x)| x == "png" || x == "dds"))
        .collect();
    paths.sort();
    for p in paths {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (stem, ext) = texload::stem_ext(&p).unwrap_or_default();
        // A material map (`<key>.n.dds`) is checked under its key.
        let stem = match stem.rsplit_once('.') {
            Some((k, "n" | "r" | "e")) if ext == "dds" => k.to_owned(),
            _ => stem,
        };
        let vector = bare(&stem) != stem;
        let Some(k) = parse_key(bare(&stem)) else {
            r.errors.push(format!(
                "{name}: not a key (<16 hex digits>-<w>x<h>-<2 hex digits>.png, .msdf.png, .layers.png or .decal.png)"
            ));
            continue;
        };
        let read = if ext == "dds" {
            texload::from_dds(&p, u32::MAX, vector).map(drop)
        } else {
            decode_png(&p).map(drop)
        };
        if let Err(e) = read {
            r.errors.push(format!("{name}: {e}"));
            continue;
        }
        r.images += 1;
        if !known_format(k.fmt) {
            r.warnings.push(format!(
                "{name}: {:02x} is not an RSX texture format",
                k.fmt
            ));
        }
        if k.w > 4096 || k.h > 4096 {
            r.warnings.push(format!(
                "{name}: guest size {}x{} is over the RSX's 4096 limit",
                k.w, k.h
            ));
        }
    }
    Ok(r)
}

/// A decoded replacement: RGBA8 rows.
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub rgba: Box<[u8]>,
}

/// Decodes a PNG to RGBA8.
///
/// # Errors
/// When the file can't be read or isn't a PNG this decoder handles.
pub fn decode_png(path: &Path) -> Result<Image, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(file));
    dec.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width, info.height);
    let px = (w * h) as usize;
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => buf[..px * 4].to_vec(),
        png::ColorType::GrayscaleAlpha => buf[..px * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        c => return Err(format!("unexpected colour type {c:?}")),
    };
    Ok(Image {
        w,
        h,
        rgba: rgba.into_boxed_slice(),
    })
}

/// Writes RGBA8 rows as a PNG.
///
/// # Errors
/// When the file can't be written.
pub fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(rgba).map_err(|e| e.to_string())
}

/// A loaded pack: which keys it has, and the images decoded for the draw engine's current
/// question. The draw engine reads an image's bytes only while it uploads it, right after the
/// hook returns and before it asks again, so each question first drops the last one's images
/// ([`Self::release_uploaded`]): the CPU keeps none of a pack's images once the GPU has them,
/// and a texture the game uploads again (evicted, or the device recreated) is read from the pack
/// again. Files that didn't read stay remembered, so they're logged once and not retried.
#[derive(Default)]
pub struct Pack {
    files: HashMap<String, PathBuf>,
    /// Each key's material maps, by slot ([`MAP_SUFFIXES`]).
    maps: HashMap<String, [Option<PathBuf>; 3]>,
    /// `dense.txt`'s keys and their normal-map strengths.
    dense: HashMap<String, f32>,
    /// Images by file stem (`<key>` or `<key>.n` and the like).
    decoded: HashMap<String, Option<Texture>>,
    /// Glowing textures' mean emitted light by content hash, from `materials.tsv`: linear RGB
    /// times strength, then strength.
    emissive: HashMap<u64, [f32; 4]>,
    /// The stems (`<key>.msdf`) of the font pages baked in game ([`BAKED_DIR`]), drawn only
    /// under [`VECTOR_MENU_TEXT`].
    baked: HashSet<String>,
    /// The light pack's lightmaps by key, drawn only under [`TRACED_LIGHT`].
    traced: HashMap<String, PathBuf>,
}

/// `dense.txt`'s keys (lower case) and strengths: `KEY [STRENGTH]` a line, `#` comments,
/// [`DENSE_NORMAL`] without a strength, clamped to 0 to 1.
fn parse_dense(text: &str) -> HashMap<String, f32> {
    text.lines()
        .filter_map(|l| {
            let mut w = l.split('#').next()?.split_whitespace();
            let k = w.next()?.to_ascii_lowercase();
            parse_key(&k)?;
            let s = w
                .next()
                .and_then(|v| v.parse::<f32>().ok())
                .filter(|v| v.is_finite())
                .unwrap_or(DENSE_NORMAL);
            Some((k, s.clamp(0.0, 1.0)))
        })
        .collect()
}

/// `materials.tsv`'s glowing rows (strength above 0) by content hash, as [`Pack::emissive`] keeps
/// them; rows for textures a pack leaves out are skipped.
fn parse_emissive(tsv: &str) -> HashMap<u64, [f32; 4]> {
    let mut out = HashMap::new();
    for line in tsv.lines().filter(|l| !l.starts_with('#')) {
        let c: Vec<&str> = line.split('\t').collect();
        let (Some(k), Some(rgb), Some(s)) = (
            c.first().and_then(|k| parse_key(k)),
            c.get(7..10),
            c.get(10).and_then(|v| v.parse::<f32>().ok()),
        ) else {
            continue;
        };
        let Ok(rgb) = rgb
            .iter()
            .map(|v| v.parse::<f32>())
            .collect::<Result<Vec<_>, _>>()
        else {
            continue;
        };
        if s > 0.0 && !k.left_out() {
            out.entry(k.hash)
                .or_insert([rgb[0] * s, rgb[1] * s, rgb[2] * s, s]);
        }
    }
    out
}

/// The material maps' file suffixes, in the draw engine's slot order: normal, roughness and
/// metal, emitted light.
pub const MAP_SUFFIXES: [&str; 3] = ["n", "r", "e"];

/// `<key>.<suffix>` as a key and a map slot.
fn parse_map(stem: &str) -> Option<(&str, usize)> {
    let (k, sfx) = stem.rsplit_once('.')?;
    parse_key(k)?;
    Some((k, MAP_SUFFIXES.iter().position(|m| *m == sfx)?))
}

impl Pack {
    /// Reads a pack folder's manifest and file names.
    ///
    /// # Errors
    /// When `pack.txt` is missing or names another format or key scheme.
    pub fn open(dir: &Path) -> Result<Self, String> {
        let manifest = std::fs::read_to_string(dir.join("pack.txt"))
            .map_err(|e| format!("{}: {e}", dir.join("pack.txt").display()))?;
        let mut format = None;
        let mut scheme = None;
        for line in manifest.lines() {
            match line.split_once(' ') {
                Some(("format", v)) => format = Some(v.trim().to_string()),
                Some(("hash", v)) => scheme = Some(v.trim().to_string()),
                _ => {}
            }
        }
        if format.as_deref() != Some("1") {
            return Err(format!("pack.txt: format {format:?}, this engine reads 1"));
        }
        if scheme.as_deref() != Some(HASH_SCHEME) {
            return Err(format!(
                "pack.txt: hash {scheme:?}, this engine computes {HASH_SCHEME}"
            ));
        }
        // One image per key: a DDS (block-compressed, with mips) wins over a PNG. Material
        // maps (`<key>.n.dds` and the like) aren't keys: they go beside their key's image.
        let mut files: HashMap<String, PathBuf> = HashMap::new();
        let mut maps: HashMap<String, [Option<PathBuf>; 3]> = HashMap::new();
        // Render targets the game rewrites are never replaced, whatever a pack holds for them.
        let mut skipped = 0usize;
        for e in std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
            let p = e.path();
            // `<key>.dds.zst` reads as `<key>.dds` (texload::stem_ext).
            let Some((stem, ext)) = texload::stem_ext(&p) else {
                continue;
            };
            let ext = Some(ext);
            let Some(k) = parse_key(stem.split('.').next().unwrap_or(&stem)) else {
                continue;
            };
            // A vector image of a one-channel texture (a font page) is drawn through its own
            // identity view, not the crossbar, so only the plain image of one is left out.
            let vector = bare(&stem).len() != stem.len();
            if k.rewritten_by_game() || (k.narrow_channels() && !vector) {
                skipped += 1;
                continue;
            }
            // `<key>.msdf` and `<key>.layers` are vector images of `<key>` (VECTOR_HUD),
            // `<key>.decal` one of a world texture (VECTOR_DECALS).
            if parse_key(bare(&stem)).is_none() {
                if ext.as_deref() == Some("dds")
                    && let Some((k, slot)) = parse_map(&stem)
                {
                    maps.entry(k.to_string()).or_default()[slot] = Some(p);
                }
                continue;
            }
            match ext.as_deref() {
                Some("dds") => {
                    files.insert(stem, p);
                }
                Some("png") => {
                    files.entry(stem).or_insert(p);
                }
                _ => {}
            }
        }
        if skipped > 0 {
            let _ = writeln!(
                std::io::stderr(),
                "[texpack] {skipped} files left out: render targets the game rewrites and one- or two-channel masks"
            );
        }
        // Font pages the game baked itself (VECTOR_MENU_TEXT, `GlyphPages`); the pack's own
        // image of a key wins.
        let mut baked = HashSet::new();
        for e in std::fs::read_dir(dir.join(BAKED_DIR))
            .into_iter()
            .flatten()
            .flatten()
        {
            let p = e.path();
            if let Some(stem) = p
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_suffix(".png"))
                .filter(|s| {
                    s.strip_suffix(".msdf")
                        .and_then(parse_key)
                        .is_some_and(|k| glyph_page_shape(k.fmt.into(), k.w, k.h))
                })
                .map(str::to_ascii_lowercase)
                && !files.contains_key(&stem)
            {
                files.insert(stem.clone(), p);
                baked.insert(stem);
            }
        }
        let emissive = std::fs::read_to_string(dir.join("materials.tsv"))
            .map(|t| parse_emissive(&t))
            .unwrap_or_default();
        let dense = std::fs::read_to_string(dir.join("dense.txt"))
            .map(|t| parse_dense(&t))
            .unwrap_or_default();
        Ok(Self {
            files,
            maps,
            dense,
            decoded: HashMap::new(),
            emissive,
            baked,
            traced: HashMap::new(),
        })
    }

    /// Takes the lightmaps of the pack folder `dir` and of every pack folder in it, one a level,
    /// and says how many there are. A map two levels share stays the game's: they light it
    /// differently, and nothing here says which level is on.
    ///
    /// # Errors
    /// As [`Self::open`], and when there is no pack at all.
    pub fn add_traced(&mut self, dir: &Path) -> Result<usize, String> {
        let mut levels: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .flatten()
            .map(|e| e.path())
            .chain([dir.to_path_buf()])
            .filter(|d| d.join("pack.txt").exists())
            .collect();
        levels.sort();
        if levels.is_empty() {
            return Err(format!("{}: no pack.txt", dir.display()));
        }
        let mut found: HashMap<String, Option<PathBuf>> = HashMap::new();
        for level in &levels {
            let files = match Self::open(level) {
                Ok(p) => p.files,
                // One level that does not read leaves the others theirs.
                Err(e) => {
                    let _ = writeln!(std::io::stderr(), "[texpack] traced lightmaps: {e}");
                    continue;
                }
            };
            for (key, path) in files {
                found
                    .entry(key)
                    .and_modify(|had| *had = None)
                    .or_insert(Some(path));
            }
        }
        self.traced = found
            .into_iter()
            .filter_map(|(key, path)| Some((key, path?)))
            .collect();
        Ok(self.traced.len())
    }

    /// `key`'s lightmap from the light pack, like [`Self::get`].
    pub fn traced(&mut self, key: &str, formats: u32) -> Option<&Texture> {
        let path = self.traced.get(key)?.clone();
        self.load(format!("{key}.traced"), &path, formats)
    }

    /// A glowing texture's mean emitted light by content hash: linear RGB times strength, then
    /// strength. `None` when it doesn't glow or the pack has no `materials.tsv` row for it.
    #[must_use]
    pub fn emissive(&self, hash: u64) -> Option<[f32; 4]> {
        self.emissive.get(&hash).copied()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.files.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Drops the images handed out for the last question (uploaded by now), keeping the
    /// record of files that didn't read.
    pub fn release_uploaded(&mut self) {
        self.decoded.retain(|_, t| t.is_none());
    }

    /// Takes a font page the game just baked (`<key>.msdf`, in [`BAKED_DIR`]).
    fn add_baked(&mut self, stem: String, path: PathBuf) {
        if !self.files.contains_key(&stem) {
            self.files.insert(stem.clone(), path);
            self.baked.insert(stem);
        }
    }

    /// How many decoded images the pack holds.
    #[must_use]
    pub fn held(&self) -> usize {
        self.decoded.values().filter(|t| t.is_some()).count()
    }

    /// The replacement for `key` as the GPU takes it (`formats`, a bit per `rsx_be_format`;
    /// texload.rs), read when first asked for since the last [`Self::release_uploaded`]; `None` when the pack lacks it, it doesn't read (logged
    /// once) or the GPU can't take it.
    pub fn get(&mut self, key: &str, formats: u32) -> Option<&Texture> {
        let path = self.files.get(key)?.clone();
        self.load(key.to_string(), &path, formats)
    }

    /// `key`'s material map in `slot` ([`MAP_SUFFIXES`]) as the GPU takes it, like [`Self::get`].
    /// With `dense` (the switch on), a `dense.txt` key's normal map comes flattened to its
    /// strength.
    pub fn map(&mut self, key: &str, slot: usize, formats: u32, dense: bool) -> Option<&Texture> {
        let path = self.maps.get(key)?.get(slot)?.clone()?;
        let stem = format!("{key}.{}", MAP_SUFFIXES[slot]);
        let strength = if slot == 0 && dense {
            self.dense.get(key).copied()
        } else {
            None
        };
        // A roughness map without metal goes up as BC4 where the GPU takes it: half the memory
        // and bandwidth, the same samples (texload::red_only).
        if slot == 1 && formats & (1 << texload::FMT_BC4) != 0 {
            let one = format!("{stem}.bc4");
            if !self.decoded.contains_key(&one) {
                let t = self
                    .load(stem.clone(), &path, formats)
                    .and_then(texload::red_only);
                self.decoded.insert(one.clone(), t);
            }
            if self.decoded.get(&one).is_some_and(Option::is_some) {
                // The BC5 copy goes now: only the BC4 one is handed over.
                self.decoded.remove(&stem);
                return self.decoded.get(&one)?.as_ref();
            }
            return self.load(stem, &path, formats);
        }
        let Some(s) = strength else {
            return self.load(stem, &path, formats);
        };
        let flat = format!("{stem}.dense");
        if !self.decoded.contains_key(&flat) {
            let t = self
                .load(stem, &path, formats)
                .map(|t| texload::flatten_normal(t, s));
            self.decoded.insert(flat.clone(), t);
        }
        self.decoded.get(&flat)?.as_ref()
    }

    /// How many keys `dense.txt` lists.
    #[must_use]
    pub fn dense(&self) -> usize {
        self.dense.len()
    }

    /// How many keys have material maps.
    #[must_use]
    pub fn with_maps(&self) -> usize {
        self.maps.len()
    }

    fn load(&mut self, stem: String, path: &Path, formats: u32) -> Option<&Texture> {
        // Uncompressed RGBA8 only for a vector decal (`<key>.decal`).
        let decal = stem.ends_with(".decal");
        self.decoded
            .entry(stem)
            .or_insert_with(|| {
                let dds = texload::stem_ext(path).is_some_and(|(_, x)| x == "dds");
                let r = if dds {
                    texload::from_dds(path, formats, decal)
                } else {
                    texload::from_png(path).map(Some)
                };
                r.unwrap_or_else(|e| {
                    let _ = writeln!(std::io::stderr(), "[texpack] {}: {e}", path.display());
                    None
                })
            })
            .as_ref()
    }
}

/// One texture for the writer thread: its key and a copy of its guest bytes.
struct DumpJob {
    path: PathBuf,
    fmt: u32,
    w: u32,
    h: u32,
    pitch: u32,
    control1: u32,
    bytes: Vec<u8>,
}

/// `APH_TEXTURE_DUMP_DIR`: the queue to the writer thread, the keys queued so far and the
/// formats already logged as skipped.
pub struct ImageDump {
    dir: PathBuf,
    tx: std::sync::mpsc::Sender<DumpJob>,
    seen: HashSet<String>,
    skipped: HashSet<u32>,
}

impl ImageDump {
    /// Makes `dir` and starts the writer thread.
    ///
    /// # Errors
    /// When the folder can't be made or the thread can't start.
    pub fn start(dir: PathBuf) -> Result<Self, String> {
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let (tx, rx) = std::sync::mpsc::channel::<DumpJob>();
        std::thread::Builder::new()
            .name("aph-texdump".into())
            .spawn(move || {
                for j in rx {
                    let r =
                        crate::texdecode::decode(j.fmt, j.w, j.h, j.pitch, j.control1, &j.bytes)
                            .and_then(|rgba| write_png(&j.path, j.w, j.h, &rgba));
                    if let Err(e) = r {
                        let _ = writeln!(std::io::stderr(), "[texpack] {}: {e}", j.path.display());
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            dir,
            tx,
            seen: HashSet::new(),
            skipped: HashSet::new(),
        })
    }

    /// Queues one texture unless it was queued before or its format isn't decoded (logged
    /// once per format). Only copies; the writer thread decodes and writes. True when queued.
    #[allow(clippy::too_many_arguments)]
    pub fn offer(
        &mut self,
        k: &str,
        fmt: u32,
        w: u32,
        h: u32,
        pitch: u32,
        control1: u32,
        src: &[u8],
    ) -> bool {
        if !crate::texdecode::supported(fmt) {
            if self.skipped.insert(fmt & 0xFF) {
                let _ = writeln!(
                    std::io::stderr(),
                    "[texpack] dump: format {:02x} isn't decoded, its textures are skipped",
                    fmt & 0xFF
                );
            }
            return false;
        }
        let Some(n) = crate::texdecode::top_level_bytes(fmt, w, h, pitch) else {
            return false;
        };
        if src.len() < n || !self.seen.insert(k.to_string()) {
            return false;
        }
        self.tx
            .send(DumpJob {
                path: self.dir.join(format!("{k}.png")),
                fmt,
                w,
                h,
                pitch,
                control1,
                bytes: src[..n].to_vec(),
            })
            .is_ok()
    }
}

/// The pages the baker has finished and the pack hasn't heard about: the page's key, and its
/// `<key>.msdf` image when it was kept (`None`: not a font page, or the bake failed).
type Baked = std::sync::Arc<Mutex<Vec<(String, Option<PathBuf>)>>>;

/// [`VECTOR_MENU_TEXT`]: the queue to the baker thread, the keys offered so far and the pages it
/// has finished. The menus' text comes from Scaleform's glyph cache, a one-channel page filled
/// as text appears, so its hash changes from screen to screen and no pack made beforehand can
/// key every state of it. Each new state the draw engine sees is copied here; the baker thread
/// decodes it, checks it holds hard-edged glyphs on a clear ground (`looks_like_glyphs`), bakes
/// it the way `hud-msdf bake` does and writes `<key>.msdf.png` into the pack's [`BAKED_DIR`]
/// folder. Until then [`replace`] answers that the page is pending: the draw engine shows the
/// game's page and asks again each frame, and swaps the vector page in the moment it is ready,
/// so a screen no capture has seen goes vector on its first showing, and every later showing
/// (this session or the next) draws it at once.
pub struct GlyphPages {
    tx: std::sync::mpsc::Sender<DumpJob>,
    seen: HashSet<String>,
    /// Keys offered whose bake hasn't come back yet.
    waiting: HashSet<String>,
    done: Baked,
}

/// A page is only kept when its outline puts at most a quarter as many source texels on the
/// wrong side of the edge as there are inside (the game's own font bakes are near 12%, nearly
/// all of it the anti-aliased fringe).
const PAGE_MAX_WRONG: usize = 4;

impl GlyphPages {
    /// Starts the baker thread, which writes into `dir` (made when the first page is kept).
    ///
    /// # Errors
    /// When the thread can't start.
    pub fn start(dir: PathBuf) -> Result<Self, String> {
        let (tx, rx) = std::sync::mpsc::channel::<DumpJob>();
        let done = Baked::default();
        let out = std::sync::Arc::clone(&done);
        std::thread::Builder::new()
            .name("aph-glyphbake".into())
            .spawn(move || {
                for j in rx {
                    let t0 = std::time::Instant::now();
                    let stem = j
                        .path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .to_string();
                    // A page the tracer can't take must not end the thread: later pages still bake.
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        bake_glyph_page(&j, &dir)
                    }))
                    .unwrap_or_else(|_| Err("the bake panicked, left as it is".into()));
                    let (kept, msg) = match r {
                        Ok(Some((path, wrong, inside))) => (
                            Some(path),
                            format!("baked, {wrong} of {inside} texels off the edge"),
                        ),
                        Ok(None) => (None, "not a font page, left as it is".into()),
                        Err(e) => (None, e),
                    };
                    // Every outcome goes back, so a page never waits on a bake that won't come.
                    if let Ok(mut d) = out.lock() {
                        d.push((bare(&stem).to_string(), kept));
                    }
                    let _ = writeln!(
                        std::io::stderr(),
                        "[texpack] menu text {stem}: {msg} ({:.1} s)",
                        t0.elapsed().as_secs_f64()
                    );
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx,
            seen: HashSet::new(),
            waiting: HashSet::new(),
            done,
        })
    }

    /// Queues a page shown for the first time, a copy of its top level. True when queued.
    #[allow(clippy::too_many_arguments)]
    pub fn offer(
        &mut self,
        k: &str,
        fmt: u32,
        w: u32,
        h: u32,
        pitch: u32,
        control1: u32,
        src: &[u8],
    ) -> bool {
        if !glyph_page_shape(fmt, w, h) || !crate::texdecode::supported(fmt) {
            return false;
        }
        let Some(n) = crate::texdecode::top_level_bytes(fmt, w, h, pitch) else {
            return false;
        };
        if src.len() < n || !self.seen.insert(k.to_string()) {
            return false;
        }
        let sent = self
            .tx
            .send(DumpJob {
                path: PathBuf::from(format!("{k}.msdf.png")),
                fmt,
                w,
                h,
                pitch,
                control1,
                bytes: src[..n].to_vec(),
            })
            .is_ok();
        if sent {
            self.waiting.insert(k.to_string());
        }
        sent
    }

    /// The pages kept since the last call (`<key>.msdf` and the file); every page that came
    /// back, kept or not, stops waiting.
    fn take_done(&mut self) -> Vec<(String, PathBuf)> {
        let back = self
            .done
            .lock()
            .map(|mut d| std::mem::take(&mut *d))
            .unwrap_or_default();
        back.into_iter()
            .filter_map(|(k, path)| {
                self.waiting.remove(&k);
                path.map(|p| (format!("{k}.msdf"), p))
            })
            .collect()
    }

    /// Whether key `k`'s page is still being baked.
    fn waiting(&self, k: &str) -> bool {
        self.waiting.contains(k)
    }
}

/// Decodes, checks and bakes one page into `dir`: the file, the texels the outline gets wrong
/// and those inside, or `None` when it isn't a font page or the outline misses it.
fn bake_glyph_page(j: &DumpJob, dir: &Path) -> Result<Option<(PathBuf, usize, usize)>, String> {
    // The page's one channel is its coverage, whichever channels the crossbar copies it to
    // (others may be a constant): the first channel that varies over the page.
    let raw = crate::texdecode::decode(j.fmt, j.w, j.h, j.pitch, 0, &j.bytes)?;
    let px = raw.as_chunks::<4>().0;
    let c = (0..4)
        .find(|&c| px.iter().any(|p| p[c] != px[0][c]))
        .unwrap_or(3);
    let mut src = aphelion_hud_msdf::Image {
        w: j.w,
        h: j.h,
        rgba: px.iter().flat_map(|p| [255, 255, 255, p[c]]).collect(),
    };
    aphelion_hud_msdf::clear_unused(&mut src);
    if !aphelion_hud_msdf::looks_like_glyphs(&src) {
        return Ok(None);
    }
    let page = aphelion_hud_msdf::bake_page(&src);
    if page.wrong * PAGE_MAX_WRONG > page.inside {
        return Ok(None);
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // Written whole under another name first, so a page is never read half written.
    let path = dir.join(&j.path);
    let part = path.with_extension("part");
    write_png(&part, page.w, page.h, &page.rgba)?;
    std::fs::rename(&part, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some((path, page.wrong, page.inside)))
}

struct State {
    pack: Option<Pack>,
    pages: Option<GlyphPages>,
    dump: Option<(std::fs::File, HashSet<String>)>,
    images: Option<ImageDump>,
    replaced: u64,
}

/// A glowing pack texture's mean emitted light by content hash (linear RGB times strength,
/// then strength), for ray-traced GI's material table. `None` in Classic, with texture packs or
/// emissive lights off, or when the texture doesn't glow. A map lookup under the pack's lock:
/// cheap enough once per texture upload.
#[must_use]
pub fn emissive(hash: u64) -> Option<[f32; 4]> {
    if !remaster::on(&TEXTURES) || !remaster::on(&crate::shaders::EMISSIVE_LIGHTS) {
        return None;
    }
    let s = STATE.get()?.lock().ok()?;
    s.pack.as_ref()?.emissive(hash)
}

/// The draw engine's dump hook for a new 2D texture (RSX thread): its content hash, format
/// byte, size, TEXTURE_CONTROL3 pitch, TEXTURE_CONTROL1 crossbar and its guest bytes from the
/// top level on (`len` of them). For `rsx_draw_engine_set_texture_dump`.
///
/// # Safety
/// `src` points at `len` readable bytes for the call.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn dump_hook(
    hash: u64,
    fmt: u32,
    w: u32,
    h: u32,
    pitch: u32,
    control1: u32,
    src: *const u8,
    len: usize,
) {
    let Some(Ok(mut s)) = STATE.get().map(Mutex::lock) else {
        return;
    };
    if src.is_null() {
        return;
    }
    let k = key(hash, fmt, w, h);
    if s.pack.as_ref().is_some_and(|p| p.files.contains_key(&k)) {
        return;
    }
    // SAFETY: the caller passes `len` readable bytes.
    let bytes = unsafe { std::slice::from_raw_parts(src, len) };
    if let Some(d) = s.images.as_mut() {
        d.offer(&k, fmt, w, h, pitch, control1, bytes);
    }
    if glyph_page_shape(fmt, w, h)
        && remaster::on(&TEXTURES)
        && remaster::on(&VECTOR_HUD)
        && remaster::on(&VECTOR_MENU_TEXT)
    {
        let st = &mut *s;
        if let (Some(g), Some(p)) = (st.pages.as_mut(), st.pack.as_ref())
            && !p.files.contains_key(&format!("{k}.msdf"))
        {
            g.offer(&k, fmt, w, h, pitch, control1, bytes);
        }
    }
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

/// Whether the pack that loaded has any material maps (set once, at [`install`]).
static HAS_MAPS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a pack with material maps is drawn: the material effects have nothing to read
/// otherwise, and the game's programs stay as they are.
#[must_use]
pub fn maps_drawn() -> bool {
    HAS_MAPS.load(std::sync::atomic::Ordering::Relaxed) && remaster::on(&TEXTURES)
}

unsafe extern "C" {
    fn rsx_draw_engine_set_texture_replace2(
        hook: Option<unsafe extern "C" fn(u64, u32, u32, u32, u32, u32, *mut TexImage) -> i32>,
    );
    fn rsx_draw_engine_set_texture_maps(
        hook: Option<unsafe extern "C" fn(u64, u32, u32, u32, u32, u32, *mut TexImage) -> u32>,
    );
    fn rsx_draw_engine_set_texture_dump(
        hook: Option<unsafe extern "C" fn(u64, u32, u32, u32, u32, u32, *const u8, usize)>,
    );
}

/// The pack's image for key `k`, its replace flags and a label for the log: with `textures`
/// (the Textures switch) off nothing, and nothing is read or decoded; with `decals` (Vector
/// decals) a vector decal, then with `vector` (Vector HUD) a layered image, else an MSDF,
/// before the plain one; a page baked in game only with `menu_text` (Vector menu text). The pick is made first and the image taken after
/// (decoded once, then cached), so no borrow of the pack outlives a miss.
fn pick<'a>(
    p: &'a mut Pack,
    k: &str,
    textures: bool,
    vector: bool,
    decals: bool,
    menu_text: bool,
    formats: u32,
) -> Option<(&'a Texture, u32, &'static str)> {
    if !textures {
        return None;
    }
    let [decal, layers, msdf] = VECTOR_SUFFIXES.map(|x| format!("{k}{x}"));
    // A font page the game baked is drawn only under its own switch.
    let page = menu_text || !p.baked.contains(&msdf);
    let (key, flags, label) = [
        (decal.as_str(), REPLACE_LAYERED, " (vector decal)", decals),
        (layers.as_str(), REPLACE_LAYERED, " (layered)", vector),
        (msdf.as_str(), REPLACE_MSDF, " (MSDF)", vector && page),
    ]
    .into_iter()
    .find(|&(vk, _, _, on)| on && p.get(vk, formats).is_some())
    .map_or((k, 0, ""), |(vk, f, l, _)| (vk, f, l));
    p.get(key, formats).map(|t| (t, flags, label))
}

/// Perihelion's `rsx_tex_image`: what [`replace`] hands the draw engine.
#[repr(C)]
pub struct TexImage {
    pub fmt: u32,
    pub w: u32,
    pub h: u32,
    pub levels: u32,
    pub data: *const c_void,
    pub len: u64,
    /// `RSX_TEX_REPLACE_MSDF` or `RSX_TEX_REPLACE_LAYERED` (an RGBA8 image), else 0.
    pub flags: u32,
}

/// `RSX_TEX_REPLACE_PENDING`: draw the game's texture for now and ask again at frame end.
/// A draw engine older than the answer takes it as "keep the game's".
const REPLACE_PENDING: i32 = 2;

/// The draw engine's question for a new texture (RSX thread): 1 with `out` filled to draw the
/// pack's image, 0 to keep the game's, [`REPLACE_PENDING`] for a font page still baking.
/// `formats` has a bit per `rsx_be_format` the GPU takes.
unsafe extern "C" fn replace(
    hash: u64,
    fmt: u32,
    w: u32,
    h: u32,
    levels: u32,
    formats: u32,
    out: *mut TexImage,
) -> i32 {
    let Some(state) = STATE.get() else {
        return 0;
    };
    let Ok(mut s) = state.lock() else {
        return 0;
    };
    // The last answer's images are on the GPU by now (the draw engine uploads before it asks
    // again): free them before reading this one.
    let st = &mut *s;
    if let Some(p) = st.pack.as_mut() {
        p.release_uploaded();
        for (stem, path) in st
            .pages
            .as_mut()
            .map(GlyphPages::take_done)
            .unwrap_or_default()
        {
            p.add_baked(stem, path);
        }
    }
    let k = key(hash, fmt, w, h);
    let on = remaster::on(&TEXTURES);
    let vector = on && remaster::on(&VECTOR_HUD);
    let decals = on && remaster::on(&VECTOR_DECALS);
    let menu_text = vector && remaster::on(&VECTOR_MENU_TEXT);
    let traced = remaster::on(&TRACED_LIGHT);
    let found = s.pack.as_mut().and_then(|p| {
        if traced && p.traced.contains_key(&k) {
            p.traced(&k, formats).map(|t| (t, 0, ""))
        } else {
            pick(p, &k, on, vector, decals, menu_text, formats)
        }
    });
    if !out.is_null()
        && let Some((t, flags, label)) = found
    {
        let img = TexImage {
            fmt: t.fmt,
            w: t.w,
            h: t.h,
            levels: t.levels,
            // The image lives in the pack until the next question (STATE is never dropped).
            data: t.data.as_ptr().cast::<c_void>(),
            len: t.data.len() as u64,
            flags,
        };
        let (iw, ih, f, l) = (t.w, t.h, t.fmt, t.levels);
        s.replaced += 1;
        // Every vector image (a few dozen at most), so a check can count them.
        if s.replaced <= 16 || s.replaced.is_power_of_two() || !label.is_empty() {
            let _ = writeln!(
                std::io::stderr(),
                "[texpack] replaced {k} with {iw}x{ih} format {f} {l} levels{label} ({} so far)",
                s.replaced
            );
        }
        // SAFETY: the draw engine passes a writable rsx_tex_image.
        unsafe { *out = img };
        return 1;
    }
    // A font page the baker has (the dump hook offered it just before this question): the
    // vector page replaces the game's once baked, on this showing.
    if menu_text && s.pages.as_ref().is_some_and(|g| g.waiting(&k)) {
        return REPLACE_PENDING;
    }
    let known = s.pack.as_ref().is_some_and(|p| {
        p.files.contains_key(&k)
            || p.traced.contains_key(&k)
            || VECTOR_SUFFIXES
                .iter()
                .any(|x| p.files.contains_key(&format!("{k}{x}")))
    });
    if !known
        && let Some((f, seen)) = s.dump.as_mut()
        && seen.insert(k.clone())
    {
        let _ = writeln!(f, "{k} {:02x} {w} {h} {levels}", fmt & 0xFF);
    }
    0
}

/// The draw engine's question right after it took a replacement (RSX thread): its material
/// maps into `out[0..3]`, bit `i` of the answer for each `out[i]` filled. Only maps the GPU
/// takes in their own format; one it would have to decode is left out (a phone without BC).
unsafe extern "C" fn maps(
    hash: u64,
    fmt: u32,
    w: u32,
    h: u32,
    _levels: u32,
    formats: u32,
    out: *mut TexImage,
) -> u32 {
    let Some(state) = STATE.get() else {
        return 0;
    };
    let Ok(mut s) = state.lock() else {
        return 0;
    };
    let Some(pack) = s.pack.as_mut() else {
        return 0;
    };
    if out.is_null() || !remaster::on(&TEXTURES) {
        return 0;
    }
    let k = key(hash, fmt, w, h);
    // A vector decal is its own path: the upscale's maps don't belong to it.
    if remaster::on(&VECTOR_DECALS) && pack.files.contains_key(&format!("{k}.decal")) {
        return 0;
    }
    let dense = remaster::on(&MATERIALS_DENSE_NORMAL);
    let mut have = 0;
    for slot in 0..MAP_SUFFIXES.len() {
        let Some(t) = pack.map(&k, slot, formats, dense) else {
            continue;
        };
        if formats & (1 << t.fmt) == 0 {
            continue;
        }
        // SAFETY: the draw engine passes 3 writable rsx_tex_images; the image lives in the
        // pack, which lives for the program.
        unsafe {
            *out.add(slot) = TexImage {
                fmt: t.fmt,
                w: t.w,
                h: t.h,
                levels: t.levels,
                data: t.data.as_ptr().cast::<c_void>(),
                len: t.data.len() as u64,
                flags: 0,
            };
        }
        have |= 1 << slot;
    }
    have
}

/// `pack` with the light pack's lightmaps (`APH_LIGHT_PACK`, [`TRACED_DIR`]), if it has any.
fn with_traced(pack: Option<Pack>) -> Option<Pack> {
    let Some(dir) = std::env::var_os("APH_LIGHT_PACK")
        .filter(|d| !d.is_empty())
        .map(|d| PathBuf::from(d).join(TRACED_DIR))
        .filter(|d| d.is_dir())
    else {
        return pack;
    };
    let had = pack.is_some();
    let mut both = pack.unwrap_or_default();
    let (any, said) = match both.add_traced(&dir) {
        Ok(n) => (n > 0, format!("{n} traced lightmaps in {}", dir.display())),
        Err(e) => (false, format!("traced lightmaps not used: {e}")),
    };
    let _ = writeln!(std::io::stderr(), "[texpack] {said}");
    // With no pack either way there is nothing to register the hook for.
    (had || any).then_some(both)
}

/// Puts the hook in when a pack (`APH_TEXTURE_PACK`) or a dump (`APH_TEXTURE_DUMP`) is set up
/// (the main thread's first frame end). Neither: nothing is registered and the draw engine
/// runs as without this.
pub fn install() {
    let mut pack_dir = None;
    let pack = std::env::var_os("APH_TEXTURE_PACK")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .filter(|d| d.is_dir())
        .and_then(|d| match Pack::open(&d) {
            Ok(p) => {
                pack_dir = Some(d.clone());
                let _ = writeln!(
                    std::io::stderr(),
                    "[texpack] {} replacements ({} with material maps) in {} ({})",
                    p.len(),
                    p.with_maps(),
                    d.display(),
                    if remaster::on(&TEXTURES) {
                        "on"
                    } else {
                        "off in this look"
                    }
                );
                Some(p)
            }
            Err(e) => {
                let _ = writeln!(std::io::stderr(), "[texpack] not used: {e}");
                None
            }
        });
    let pack = with_traced(pack);
    let dump = std::env::var_os("APH_TEXTURE_DUMP")
        .filter(|d| !d.is_empty())
        .and_then(|f| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&f)
                .map_err(|e| {
                    let _ = writeln!(
                        std::io::stderr(),
                        "[texpack] dump {}: {e}",
                        Path::new(&f).display()
                    );
                })
                .ok()
        })
        .map(|f| (f, HashSet::new()));
    let images = std::env::var_os("APH_TEXTURE_DUMP_DIR")
        .filter(|d| !d.is_empty())
        .and_then(|d| {
            ImageDump::start(PathBuf::from(d))
                .map_err(|e| {
                    let _ = writeln!(std::io::stderr(), "[texpack] dump dir {e}");
                })
                .ok()
        });
    if pack.is_none() && dump.is_none() && images.is_none() {
        return;
    }
    let pages = pack_dir.and_then(|d| {
        GlyphPages::start(d.join(BAKED_DIR))
            .map_err(|e| {
                let _ = writeln!(std::io::stderr(), "[texpack] menu text baker: {e}");
            })
            .ok()
    });
    // The dump hook carries each new texture's bytes: to the dump, and to the page baker.
    let dumping = images.is_some() || pages.is_some();
    let has_maps = pack.as_ref().is_some_and(|p| p.with_maps() > 0);
    if STATE
        .set(Mutex::new(State {
            pack,
            pages,
            dump,
            images,
            replaced: 0,
        }))
        .is_err()
    {
        // Installed already: the first pack stays, and so does what it said about maps.
        return;
    }
    HAS_MAPS.store(has_maps, std::sync::atomic::Ordering::Relaxed);
    // SAFETY: `replace` matches the hook's C signature and never unwinds (it only formats).
    unsafe { rsx_draw_engine_set_texture_replace2(Some(replace)) };
    // SAFETY: as `replace`.
    unsafe { rsx_draw_engine_set_texture_maps(Some(maps)) };
    // Ray-traced GI reads each texture's glow from the pack's material table.
    perihelion_runtime::rsx::rt::set_emissive_source(emissive);
    if dumping {
        // SAFETY: `dump_hook` matches the hook's C signature and never unwinds (it locks,
        // copies and queues).
        unsafe { rsx_draw_engine_set_texture_dump(Some(dump_hook)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aph-texpack-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Writes a solid-colour test pack: one `size`-square PNG per key.
    fn solid_pack(dir: &Path, keys: &[String], size: u32) {
        std::fs::write(
            dir.join("pack.txt"),
            format!("format 1\nhash {HASH_SCHEME}\n"),
        )
        .unwrap();
        const COLOURS: [[u8; 4]; 6] = [
            [255, 0, 255, 255],
            [0, 255, 0, 255],
            [0, 128, 255, 255],
            [255, 255, 0, 255],
            [255, 64, 0, 255],
            [0, 255, 255, 255],
        ];
        for (i, k) in keys.iter().enumerate() {
            let px = COLOURS[i % COLOURS.len()];
            let rgba: Vec<u8> = std::iter::repeat_n(px, (size * size) as usize)
                .flatten()
                .collect();
            write_png(&dir.join(format!("{k}.png")), size, size, &rgba).unwrap();
        }
    }

    #[test]
    fn traced_maps_of_several_levels_leave_out_the_ones_they_share() {
        let maps = std::env::temp_dir().join(format!("aph-traced-{}", std::process::id()));
        for (level, keys) in [("one", ["01", "02"]), ("two", ["02", "03"])] {
            let dir = maps.join(level);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("pack.txt"), "format 1\nhash rsx-content-1\n").unwrap();
            for k in keys {
                std::fs::write(dir.join(format!("00000000000000{k}-64x64-86.dds")), "").unwrap();
            }
        }
        std::fs::create_dir_all(maps.join("notes")).unwrap();
        // One that does not read costs the others nothing.
        std::fs::create_dir_all(maps.join("three")).unwrap();
        std::fs::write(maps.join("three/pack.txt"), "format 999\n").unwrap();
        let mut p = Pack::default();
        let said = p.add_traced(&maps);
        let none = Pack::default().add_traced(&maps.join("notes"));
        std::fs::remove_dir_all(&maps).unwrap();
        assert_eq!(said, Ok(2));
        assert!(!p.traced.contains_key("0000000000000002-64x64-86"));
        assert!(none.is_err());
    }

    #[test]
    fn traced_maps_come_from_their_own_folder_and_leave_the_pack_alone() {
        let (own, maps) = (tmp("traced-own"), tmp("traced-maps"));
        let k = |h| key(h, 0x86, 8, 8);
        solid_pack(&own, &[k(1)], 8);
        solid_pack(&maps, &[k(2), k(1)], 8);
        let mut p = Pack::open(&own).unwrap();
        assert_eq!(p.add_traced(&maps), Ok(2));
        let all = 1 << texload::FMT_RGBA8;
        // The pack never offers one as its own image.
        assert!(p.get(&k(2), all).is_none());
        let of = |t: Option<&Texture>| t.unwrap().data[..4].to_vec();
        let (plain, traced) = (of(p.get(&k(1), all)), of(p.traced(&k(1), all)));
        assert_ne!(plain, traced);
        assert!(p.traced(&k(3), all).is_none());
    }

    #[test]
    fn keys_name_the_hash_size_and_format() {
        assert_eq!(
            key(0x0123_4567_89ab_cdef, 0x186, 256, 128),
            "0123456789abcdef-256x128-86"
        );
    }

    #[test]
    fn keys_round_trip_through_the_parser() {
        let k = key(0x0123_4567_89ab_cdef, 0x186, 256, 128);
        assert_eq!(
            parse_key(&k),
            Some(Key {
                hash: 0x0123_4567_89ab_cdef,
                w: 256,
                h: 128,
                fmt: 0x86
            })
        );
        for bad in [
            "0123-256x128-86",
            "0123456789abcdef-256x128-8",
            "0123456789abcdef-0x4-86",
            "0123456789abcdeg-4x4-86",
            "0123456789abcdef-4x4",
        ] {
            assert!(parse_key(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_dump_writes_a_png_a_pack_takes_unchanged() {
        let d = tmp("dumpdir");
        let mut dump = ImageDump::start(d.clone()).unwrap();
        let k = key(7, 0x85, 2, 1);
        let src = [0xFF, 1, 2, 3, 0x80, 4, 5, 6];
        assert!(dump.offer(&k, 0x85, 2, 1, 0, 0, &src));
        assert!(!dump.offer(&k, 0x85, 2, 1, 0, 0, &src), "once each");
        assert!(!dump.offer(&key(8, 0x9a, 1, 1), 0x9a, 1, 1, 0, 0, &[0; 8]));
        drop(dump); // closes the queue; the writer finishes what it has
        init(&d).unwrap();
        let png = d.join(format!("{k}.png"));
        let mut waited = 0;
        while !(png.exists() && decode_png(&png).is_ok()) && waited < 200 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            waited += 1;
        }
        let mut p = Pack::open(&d).unwrap();
        let img = p.get(&k, 1 << texload::FMT_RGBA8).unwrap();
        assert_eq!(&*img.data, &[1, 2, 3, 0xFF, 4, 5, 6, 0x80]);
        let r = check(&d).unwrap();
        assert_eq!((r.images, r.errors.len(), r.warnings.len()), (1, 0, 0));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn check_rejects_bad_names_and_init_keeps_a_manifest() {
        let d = tmp("check");
        assert!(check(&d).is_err(), "no pack.txt");
        assert!(init(&d).unwrap());
        assert!(!init(&d).unwrap());
        write_png(&d.join("not-a-key.png"), 1, 1, &[0; 4]).unwrap();
        write_png(&d.join("0123456789abcdef-8192x4-01.png"), 1, 1, &[0; 4]).unwrap();
        std::fs::write(d.join("0123456789abcdef-4x4-86.png"), b"nope").unwrap();
        let r = check(&d).unwrap();
        assert_eq!(r.images, 1);
        assert_eq!(r.errors.len(), 2, "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.starts_with("not-a-key.png")));
        assert_eq!(r.warnings.len(), 2, "{:?}", r.warnings);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_solid_pack_loads_and_decodes() {
        let d = tmp("solid");
        let k = key(42, 0x86, 64, 64);
        solid_pack(&d, std::slice::from_ref(&k), 4);
        let mut p = Pack::open(&d).unwrap();
        assert_eq!(p.len(), 1);
        let img = p.get(&k, 1 << texload::FMT_RGBA8).unwrap();
        assert_eq!(
            (img.w, img.h, img.fmt, img.levels),
            (4, 4, texload::FMT_RGBA8, 1)
        );
        assert_eq!(&img.data[..4], &[255, 0, 255, 255]);
        assert!(
            p.get(&key(43, 0x86, 64, 64), 1 << texload::FMT_RGBA8)
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn render_targets_the_game_rewrites_are_never_replaced() {
        let k = |s: &str| parse_key(s).unwrap();
        assert!(k("6284bbf850658a4a-1280x720-a6").rewritten_by_game());
        assert!(k("7974ad92dabf8fca-1920x704-e5").rewritten_by_game());
        assert!(
            k("0000000000000001-64x64-9a").rewritten_by_game(),
            "float target"
        );
        assert!(
            k("0000000000000001-256x256-92").rewritten_by_game(),
            "depth"
        );
        assert!(
            !k("0000000000000001-1024x1024-a6").rewritten_by_game(),
            "a linear square image"
        );
        assert!(
            !k("0000000000000001-1280x720-86").rewritten_by_game(),
            "swizzled art"
        );
        assert!(
            !k("0000000000000001-136x56-a8").rewritten_by_game(),
            "small linear art"
        );
        assert!(k("5eb68ed836d8949c-512x512-81").left_out(), "B8 sun glow");
        assert!(k("0000000000000001-512x512-a1").left_out(), "linear B8");
        assert!(k("0000000000000001-128x128-ab").left_out(), "G8B8");
        assert!(!k("0000000000000001-128x128-85").left_out(), "A8R8G8B8");
        assert!(!k("0000000000000001-128x128-88").left_out(), "DXT5");
        let d = tmp("targets");
        let keys = [key(1, 0xa6, 1280, 720), key(2, 0x86, 64, 64)];
        solid_pack(&d, &keys, 4);
        let p = Pack::open(&d).unwrap();
        assert_eq!(p.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn glowing_rows_give_emitted_light_by_hash() {
        let t = "# key\tclass\tar\tag\tab\tr\tm\ter\teg\teb\te\tmaps\n\
                 00000000000000aa-64x64-86\tlamp\t0.1\t0.1\t0.1\t0.5\t0\t1.0\t0.5\t0.25\t2.0\tae\n\
                 00000000000000bb-64x64-86\tstone\t0.1\t0.1\t0.1\t0.9\t0\t0\t0\t0\t0.00\ta\n\
                 00000000000000cc-512x512-81\tglow\t0\t0\t0\t0.5\t0\t1\t1\t1\t1.0\ta\n";
        let e = parse_emissive(t);
        assert_eq!(e.get(&0xaa), Some(&[2.0, 1.0, 0.5, 2.0]));
        assert!(!e.contains_key(&0xbb), "no glow");
        assert!(!e.contains_key(&0xcc), "a mask the pack leaves out");
    }

    #[test]
    fn material_maps_go_beside_their_key() {
        let k = key(42, 0x86, 64, 64);
        assert_eq!(parse_map(&format!("{k}.n")), Some((k.as_str(), 0)));
        assert_eq!(parse_map(&format!("{k}.e")), Some((k.as_str(), 2)));
        assert_eq!(parse_map(&format!("{k}.x")), None);
        assert_eq!(parse_map("notakey.n"), None);
        let d = tmp("maps");
        solid_pack(&d, std::slice::from_ref(&k), 4);
        std::fs::write(d.join(format!("{k}.n.dds")), b"").unwrap();
        std::fs::write(d.join(format!("{k}.r.png")), b"").unwrap();
        let mut p = Pack::open(&d).unwrap();
        assert_eq!((p.len(), p.with_maps()), (1, 1), "maps aren't replacements");
        let any = u32::MAX >> 1;
        assert!(p.map(&k, 1, any, false).is_none(), "maps are DDS only");
        assert!(p.map(&k, 2, any, false).is_none());
        assert!(
            p.map(&k, 0, any, true).is_none(),
            "an unreadable map is left out"
        );
        assert!(p.get(&k, 1 << texload::FMT_RGBA8).is_some());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_uploaded_image_is_freed_and_read_again_when_asked_again() {
        let d = tmp("free");
        let k = key(46, 0x86, 64, 64);
        solid_pack(&d, std::slice::from_ref(&k), 4);
        std::fs::write(
            d.join(format!("{}.png", key(47, 0x86, 64, 64))),
            b"not a png",
        )
        .unwrap();
        let mut p = Pack::open(&d).unwrap();
        let f = 1 << texload::FMT_RGBA8;
        assert!(p.get(&k, f).is_some());
        assert!(p.get(&key(47, 0x86, 64, 64), f).is_none());
        assert_eq!(p.held(), 1);
        p.release_uploaded();
        assert_eq!(p.held(), 0, "the CPU copy goes once it's uploaded");
        assert_eq!(p.decoded.len(), 1, "a file that didn't read is remembered");
        assert_eq!(
            p.get(&k, f).map(|t| &t.data[..4]),
            Some(&[255, 0, 255, 255][..]),
            "read again"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn with_textures_off_nothing_is_picked_or_decoded() {
        let d = tmp("off");
        let k = key(45, 0x86, 64, 64);
        let names = [k.clone(), format!("{k}.msdf"), format!("{k}.layers")];
        solid_pack(&d, &names, 4);
        let mut p = Pack::open(&d).unwrap();
        let f = 1 << texload::FMT_RGBA8;
        assert!(pick(&mut p, &k, false, true, true, false, f).is_none());
        assert!(p.decoded.is_empty(), "decoded with Textures off");
        assert_eq!(
            pick(&mut p, &k, true, true, false, false, f).map(|t| t.1),
            Some(REPLACE_LAYERED)
        );
        assert_eq!(
            pick(&mut p, &k, true, false, false, false, f).map(|t| t.1),
            Some(0)
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dense_keys_parse_with_their_strengths() {
        let a = key(1, 0x86, 64, 64);
        let b = key(2, 0x86, 128, 128);
        assert_eq!(
            parse_dense(&format!("{} nan\n", key(3, 0x86, 64, 64))).get(&key(3, 0x86, 64, 64)),
            Some(&DENSE_NORMAL),
            "a strength that isn't a number is no strength"
        );
        let d = parse_dense(&format!(
            "# dense meshes\n{}\n{b} 0.25\nnotakey\n{a}x 2\n",
            a.to_uppercase()
        ));
        assert_eq!(d.len(), 2);
        assert_eq!(d.get(&a), Some(&DENSE_NORMAL));
        assert_eq!(d.get(&b), Some(&0.25));
        let dir = tmp("dense");
        solid_pack(&dir, std::slice::from_ref(&a), 4);
        std::fs::write(dir.join("dense.txt"), format!("{a} 7\n")).unwrap();
        let p = Pack::open(&dir).unwrap();
        assert_eq!((p.dense(), p.dense.get(&a)), (1, Some(&1.0)), "clamped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pack_keeps_vector_images_beside_the_plain_one() {
        let d = tmp("vector");
        let k = key(44, 0x86, 64, 64);
        let names = [k.clone(), format!("{k}.msdf"), format!("{k}.layers")];
        solid_pack(&d, &names, 4);
        let mut p = Pack::open(&d).unwrap();
        assert_eq!(p.len(), 3);
        for n in &names {
            assert!(p.get(n, 1 << texload::FMT_RGBA8).is_some(), "{n}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_vector_decal_wins_only_under_its_own_switch() {
        let d = tmp("decal");
        let k = key(46, 0x86, 128, 128);
        let names = [k.clone(), format!("{k}.decal")];
        solid_pack(&d, &names, 4);
        let mut p = Pack::open(&d).unwrap();
        assert_eq!(p.len(), 2);
        let f = 1 << texload::FMT_RGBA8;
        let got = pick(&mut p, &k, true, true, true, false, f).map(|t| (t.1, t.2));
        assert_eq!(got, Some((REPLACE_LAYERED, " (vector decal)")));
        // Vector HUD alone doesn't draw a decal: the plain image (an upscale) stays.
        assert_eq!(
            pick(&mut p, &k, true, true, false, false, f).map(|t| t.1),
            Some(0)
        );
        assert!(pick(&mut p, &k, false, true, true, false, f).is_none());
        assert_eq!(bare(&format!("{k}.decal")), k);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn font_pages_are_square_one_channel_textures() {
        assert!(glyph_page_shape(0xA1, 512, 512));
        assert!(glyph_page_shape(0xA1, 256, 256));
        assert!(!glyph_page_shape(0x81, 512, 512), "the sun's glow");
        assert!(!glyph_page_shape(0x86, 512, 512), "four channels");
        assert!(!glyph_page_shape(0xA1, 512, 256), "not square");
        assert!(!glyph_page_shape(0xA1, 128, 128), "too small");
        assert!(!glyph_page_shape(0xA1, 2048, 2048), "too big");
    }

    #[test]
    fn a_font_page_keeps_its_vector_image_and_a_baked_one_waits_for_its_switch() {
        let d = tmp("pages");
        let (k1, k2) = (key(51, 0xA1, 512, 512), key(52, 0xA1, 512, 512));
        // The plain image of a one-channel texture is left out, its vector image isn't.
        solid_pack(&d, &[k1.clone(), format!("{k1}.msdf")], 4);
        std::fs::create_dir_all(d.join(BAKED_DIR)).unwrap();
        write_png(
            &d.join(BAKED_DIR).join(format!("{k2}.msdf.png")),
            4,
            4,
            &[9; 64],
        )
        .unwrap();
        // One an earlier version took the sun's glow for.
        let sun = key(53, 0x81, 512, 512);
        write_png(
            &d.join(BAKED_DIR).join(format!("{sun}.msdf.png")),
            4,
            4,
            &[9; 64],
        )
        .unwrap();
        let mut p = Pack::open(&d).unwrap();
        assert_eq!(p.len(), 2, "{:?}", p.files.keys().collect::<Vec<_>>());
        let f = 1 << texload::FMT_RGBA8;
        assert_eq!(
            pick(&mut p, &k1, true, true, false, false, f).map(|t| t.1),
            Some(REPLACE_MSDF)
        );
        assert!(pick(&mut p, &k2, true, true, false, false, f).is_none());
        assert_eq!(
            pick(&mut p, &k2, true, true, false, true, f).map(|t| t.1),
            Some(REPLACE_MSDF)
        );
        assert!(
            pick(&mut p, &k2, true, false, false, true, f).is_none(),
            "Vector HUD off"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn menu_text_bakes_by_default_in_remastered_only() {
        use remaster::{Look, Override, decide, remastered_default};
        let d = remastered_default(&VECTOR_MENU_TEXT);
        assert!(decide(Look::Remastered, Override::Auto, d));
        assert!(!decide(Look::Classic, Override::Auto, d));
    }

    #[test]
    fn the_baker_bakes_a_page_of_glyphs_and_leaves_a_mask() {
        let d = tmp("baker");
        let mut g = GlyphPages::start(d.clone()).unwrap();
        // Linear B8, 256x256: two solid 10x16 glyphs, and a flat grey mask.
        let glyphs: Vec<u8> = (0..256 * 256)
            .map(|i| {
                let (x, y) = (i % 256, i / 256);
                let ink = (8..24).contains(&y) && ((4..14).contains(&x) || (20..30).contains(&x));
                if ink { 255 } else { 0 }
            })
            .collect();
        let (k1, k2) = (key(61, 0xA1, 256, 256), key(62, 0xA1, 256, 256));
        assert!(g.offer(&k1, 0xA1, 256, 256, 256, 0, &glyphs));
        assert!(!g.offer(&k1, 0xA1, 256, 256, 256, 0, &glyphs), "once each");
        assert!(g.offer(&k2, 0xA1, 256, 256, 256, 0, &[0x80; 256 * 256]));
        assert!(!g.offer(
            &key(63, 0x86, 256, 256),
            0x86,
            256,
            256,
            0,
            0,
            &[0; 1 << 18]
        ));
        // Both wait on the baker (the draw engine is told they're pending), the refused shape not.
        assert!(g.waiting(&k1) && g.waiting(&k2));
        assert!(!g.waiting(&key(63, 0x86, 256, 256)));
        let mut done = Vec::new();
        // Unoptimized test builds bake slowly: up to two minutes.
        for _ in 0..12_000 {
            done.extend(g.take_done());
            if !g.waiting(&k1) && !g.waiting(&k2) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // The mask came back too, unkept, so it no longer waits.
        assert!(!g.waiting(&k1) && !g.waiting(&k2));
        assert_eq!(done.len(), 1, "{done:?}");
        assert_eq!(done[0].0, format!("{k1}.msdf"));
        let img = decode_png(&done[0].1).unwrap();
        assert_eq!((img.w, img.h), (512, 512));
        drop(g);
        // The mask is never baked (the queue is drained once the baker thread ends).
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!d.join(format!("{k2}.msdf.png")).exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_pack_for_another_scheme_is_refused() {
        let d = tmp("scheme");
        std::fs::write(d.join("pack.txt"), "format 1\nhash md5\n").unwrap();
        assert!(Pack::open(&d).err().unwrap().contains("rsx-content-1"));
        std::fs::write(d.join("pack.txt"), "format 2\nhash rsx-content-1\n").unwrap();
        assert!(Pack::open(&d).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Makes a solid-colour test pack from a dump (`APH_TEXTURE_DUMP`'s file) for a route
    /// check: `APH_TEST_PACK_DUMP=<dump> APH_TEST_PACK_OUT=<dir> [APH_TEST_PACK_MIN=256]
    /// [APH_TEST_PACK_COUNT=24] cargo test -p aphelion-engine make_test_pack -- --ignored`.
    /// Picks the dump's textures at least MIN wide and high, up to COUNT of them; the
    /// images are generated colours, nothing of the game's.
    #[test]
    #[ignore = "makes a pack for a route check from a dump"]
    fn make_test_pack() {
        let dump = std::env::var("APH_TEST_PACK_DUMP").expect("APH_TEST_PACK_DUMP");
        let out = PathBuf::from(std::env::var("APH_TEST_PACK_OUT").expect("APH_TEST_PACK_OUT"));
        let min: u32 = std::env::var("APH_TEST_PACK_MIN")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(256);
        let count: usize = std::env::var("APH_TEST_PACK_COUNT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(24);
        let keys: Vec<String> = std::fs::read_to_string(dump)
            .unwrap()
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                let (w, h) = (
                    f.get(2)?.parse::<u32>().ok()?,
                    f.get(3)?.parse::<u32>().ok()?,
                );
                (w >= min && h >= min).then(|| f[0].to_string())
            })
            .take(count)
            .collect();
        std::fs::create_dir_all(&out).unwrap();
        solid_pack(&out, &keys, 16);
        println!(
            "{} solid-colour replacements in {}",
            keys.len(),
            out.display()
        );
    }
}
