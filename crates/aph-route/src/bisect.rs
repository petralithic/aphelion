//! Leave-one-out Remastered effect bisect in the real game.
//!
//! Runs each level's warp test save (reusing [`crate::tour`]'s headless runner, fake profile,
//! seed copy, pad steps and wait) through `00-classic`, `01-remastered`, and one Remastered run
//! per effect group with only that group switched off via `APH_REMASTER_<KEY>=0` (matching the
//! candidate list of the old `scripts/bisect-remaster-noise.sh` replay bisect, plus `wind`, which only runs in the
//! real game).
//!
//! Output per level in `OUT/<NN-slug>/`:
//! - `<NN-name>.png` (plus `<NN-name>.game.log` and `<NN-name>.runner.log`), captured at the
//!   same frame/time for every variant.
//! - `sheet.png`: a 4-column labelled contact sheet rendered with an embedded 5x7 bitmap font
//!   (no external font dependency).
//! - `noise.tsv`: high-frequency noise scores of each variant against `00-classic` (mean
//!   absolute 4-neighbour Laplacian of `(variant - classic)` on Rec.709 luma, its delta versus
//!   `01-remastered`, and the count/percentage of isolated pixels differing by more than 12%
//!   from all 4 neighbours). The culprit is the leave-one-out variant whose score drops most
//!   versus `01-remastered`.

use crate::sys::CANCEL;
use crate::tour::{self, Tour};
use crate::visual::{Image, read_png};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;

/// One bisect capture variant: its filename stem, `APH_LOOK` value and comma-separated
/// `APH_REMASTER_<KEY>=0` overrides (empty for plain Classic or full Remastered).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Variant {
    pub name: &'static str,
    pub look: &'static str,
    pub toggles: &'static str,
}

/// Ordered bisect variants: Classic, full Remastered, then leave-one-out effect groups
/// matching the old replay bisect script plus real-game foliage wind.
pub const VARIANTS: [Variant; 16] = [
    Variant {
        name: "00-classic",
        look: "classic",
        toggles: "",
    },
    Variant {
        name: "01-remastered",
        look: "remastered",
        toggles: "",
    },
    Variant {
        name: "02-no-taa",
        look: "remastered",
        toggles: "APH_REMASTER_TAA=0",
    },
    Variant {
        name: "03-no-aa",
        look: "remastered",
        toggles: "APH_REMASTER_TAA=0,APH_REMASTER_FXAA=0",
    },
    Variant {
        name: "04-no-ssr",
        look: "remastered",
        toggles: "APH_REMASTER_SSR=0",
    },
    Variant {
        name: "05-no-ao",
        look: "remastered",
        toggles: "APH_REMASTER_AMBIENT_OCCLUSION=0",
    },
    Variant {
        name: "06-no-contact-shadows",
        look: "remastered",
        toggles: "APH_REMASTER_CONTACT_SHADOWS=0",
    },
    Variant {
        name: "07-no-soft-shadows",
        look: "remastered",
        toggles: "APH_REMASTER_SOFT_SHADOWS=0",
    },
    Variant {
        name: "08-no-tonemap",
        look: "remastered",
        toggles: "APH_REMASTER_TONEMAP=0",
    },
    Variant {
        name: "09-no-bloom",
        look: "remastered",
        toggles: "APH_REMASTER_WIDE_BLOOM=0,APH_REMASTER_STABLE_BLOOM=0",
    },
    Variant {
        name: "10-no-fog-scatter",
        look: "remastered",
        toggles: "APH_REMASTER_FOG_SCATTER=0",
    },
    Variant {
        name: "11-no-particles-fx",
        look: "remastered",
        toggles: "APH_REMASTER_SOFT_PARTICLES=0,APH_REMASTER_BLAST_GLOW=0,APH_REMASTER_BLAST_LIGHT=0,APH_REMASTER_LIT_SMOKE=0,APH_REMASTER_SHOCKWAVE=0",
    },
    Variant {
        name: "12-no-water",
        look: "remastered",
        toggles: "APH_REMASTER_WATER=0",
    },
    Variant {
        name: "13-no-light-falloff",
        look: "remastered",
        toggles: "APH_REMASTER_LIGHT_FALLOFF=0",
    },
    Variant {
        name: "14-no-hit-fx",
        look: "remastered",
        toggles: "APH_REMASTER_HIT_FX=0",
    },
    Variant {
        name: "15-no-wind",
        look: "remastered",
        toggles: "APH_REMASTER_WIND=0",
    },
];

/// Minimum luma-residual jump (12% of full scale) from all 4 orthogonal neighbours for a
/// pixel to count as an isolated noise spike.
pub const ISOLATED_THRESHOLD: f64 = 0.12;

/// High-frequency noise metrics of a variant capture compared against `00-classic`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseScore {
    /// Mean absolute 4-neighbour Laplacian of `(variant - classic)` on Rec.709 luma, scaled by
    /// `0.25` so each pixel contributes `|d(center) - mean_4_neighbours(d)|`.
    pub laplacian: f64,
    /// Interior pixels whose `(variant - classic)` luma sits more than [`ISOLATED_THRESHOLD`]
    /// above all 4 neighbours or more than [`ISOLATED_THRESHOLD`] below all 4 neighbours.
    pub isolated_px: u64,
    /// Total interior pixels examined (`(w - 2) * (h - 2)`, or 0 when `w < 3 || h < 3`).
    pub interior_px: u64,
}

impl NoiseScore {
    /// Percentage (`0.0..=100.0`) of interior pixels classified as isolated noise spikes.
    #[must_use]
    pub fn isolated_pct(self) -> f64 {
        if self.interior_px == 0 {
            0.0
        } else {
            100.0 * count_to_f64(self.isolated_px) / count_to_f64(self.interior_px)
        }
    }
}

/// One scored row in `noise.tsv`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub variant: Variant,
    pub score: Option<NoiseScore>,
}

/// One tile in a level's labelled contact sheet.
pub struct SheetTile<'a> {
    pub label: String,
    pub image: Option<&'a Image>,
}

/// Builds the `RCCIT_GAME_ENV` string for `variant`, applying `remaster_env` (`APH_TOUR_ENV`)
/// to Remastered runs before the variant's disable toggles so the disable toggles always win.
#[must_use]
pub fn variant_env(variant: Variant, remaster_env: &str) -> String {
    let mut env = format!("APH_LOOK={}", variant.look);
    if variant.look == "remastered" && !remaster_env.is_empty() {
        env.push(',');
        env.push_str(remaster_env);
    }
    if !variant.toggles.is_empty() {
        env.push(',');
        env.push_str(variant.toggles);
    }
    env
}

#[allow(clippy::cast_precision_loss)]
fn count_to_f64(count: u64) -> f64 {
    count as f64
}

fn luma(rgb: [u8; 3]) -> f64 {
    (0.2126 * f64::from(rgb[0]) + 0.7152 * f64::from(rgb[1]) + 0.0722 * f64::from(rgb[2])) / 255.0
}

/// Computes the high-frequency noise score of `variant` against `classic`.
///
/// Forms the signed Rec.709 luma residual `d = luma(variant) - luma(classic)` per pixel. Over
/// every interior pixel `(1..w-1, 1..h-1)`:
/// - `laplacian` is the mean of `|4 * d(center) - d(left) - d(right) - d(up) - d(down)| / 4`,
///   which cancels uniform exposure shifts and smooth ramps (tonemap, bloom, fog) while spiking
///   on high-frequency speckles and 1-pixel dotted streaks.
/// - `isolated_px` counts pixels that sit more than [`ISOLATED_THRESHOLD`] above all 4
///   neighbours or below all 4 neighbours (so step edges and steep ramps do not trigger it).
///
/// # Errors
/// Returns an error if the two images differ in size or have RGB buffers shorter than
/// `width * height * 3`.
pub fn noise_score(variant: &Image, classic: &Image) -> Result<NoiseScore, String> {
    if (variant.w, variant.h) != (classic.w, classic.h) {
        return Err(format!(
            "size {}x{} against classic {}x{}",
            variant.w, variant.h, classic.w, classic.h
        ));
    }
    let expected = variant
        .w
        .checked_mul(variant.h)
        .and_then(|pixels| pixels.checked_mul(3))
        .ok_or_else(|| "image dimensions overflow".to_string())?;
    if variant.rgb.len() < expected || classic.rgb.len() < expected {
        return Err("RGB buffer shorter than width * height * 3".to_string());
    }
    let (width, height) = (variant.w, variant.h);
    if width < 3 || height < 3 {
        return Ok(NoiseScore {
            laplacian: 0.0,
            isolated_px: 0,
            interior_px: 0,
        });
    }
    let var_pixels = variant.rgb[..expected].as_chunks::<3>().0;
    let cls_pixels = classic.rgb[..expected].as_chunks::<3>().0;
    let mut diff = Vec::with_capacity(width * height);
    for (&var_px, &cls_px) in var_pixels.iter().zip(cls_pixels) {
        diff.push(luma(var_px) - luma(cls_px));
    }
    let mut lap_sum = 0.0_f64;
    let mut isolated_px = 0_u64;
    for row in 1..height - 1 {
        let base = row * width;
        for col in 1..width - 1 {
            let center = diff[base + col];
            let left = diff[base + col - 1];
            let right = diff[base + col + 1];
            let up = diff[base - width + col];
            let down = diff[base + width + col];
            lap_sum += (4.0 * center - left - right - up - down).abs() * 0.25;
            let max_nb = left.max(right).max(up).max(down);
            let min_nb = left.min(right).min(up).min(down);
            if center - max_nb > ISOLATED_THRESHOLD || min_nb - center > ISOLATED_THRESHOLD {
                isolated_px += 1;
            }
        }
    }
    let interior_px = u64::try_from((width - 2) * (height - 2)).unwrap_or(u64::MAX);
    Ok(NoiseScore {
        laplacian: lap_sum / count_to_f64(interior_px),
        isolated_px,
        interior_px,
    })
}

fn remastered_laplacian(rows: &[Row]) -> Option<f64> {
    rows.iter()
        .find(|row| row.variant.look == "remastered" && row.variant.toggles.is_empty())
        .and_then(|row| row.score.map(|score| score.laplacian))
}

/// Returns the leave-one-out variant whose `laplacian` score dropped most versus full
/// Remastered, along with its signed delta (`variant.laplacian - remastered.laplacian`).
#[must_use]
pub fn top_suspect(rows: &[Row]) -> Option<(Variant, f64)> {
    let base = remastered_laplacian(rows)?;
    rows.iter()
        .filter(|row| row.variant.look == "remastered" && !row.variant.toggles.is_empty())
        .filter_map(|row| Some((row.variant, row.score?.laplacian - base)))
        .min_by(|first, second| first.1.total_cmp(&second.1))
}

/// Formats `rows` as `noise.tsv` (tab-separated, with header).
#[must_use]
pub fn format_tsv(rows: &[Row], remaster_env: &str) -> String {
    let base = remastered_laplacian(rows);
    let mut out =
        String::from("variant\tlaplacian\tdelta_vs_remastered\tisolated_px\tisolated_pct\tenv\n");
    for row in rows {
        let env = variant_env(row.variant, remaster_env);
        if let Some(score) = row.score {
            let delta = base.map_or_else(
                || "n/a".to_string(),
                |rem| format!("{:+.6}", score.laplacian - rem),
            );
            let _ = writeln!(
                out,
                "{}\t{:.6}\t{delta}\t{}\t{:.4}\t{env}",
                row.variant.name,
                score.laplacian,
                score.isolated_px,
                score.isolated_pct()
            );
        } else {
            let _ = writeln!(out, "{}\tn/a\tn/a\tn/a\tn/a\t{env}", row.variant.name);
        }
    }
    out
}

const SHEET_COLS: usize = 4;
const TARGET_TILE_W: usize = 640;
const SHEET_GAP: usize = 6;
const HEADER_H: usize = 24;
const FONT_SCALE: usize = 2;
const BG_COLOR: [u8; 3] = [17, 17, 17];
const HEADER_BG: [u8; 3] = [28, 28, 28];
const MISSING_BG: [u8; 3] = [48, 20, 20];
const TEXT_COLOR: [u8; 3] = [240, 240, 240];

struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

fn fill_rect(dst: &mut Image, rect: Rect, color: [u8; 3]) {
    let x_end = (rect.x + rect.w).min(dst.w);
    let y_end = (rect.y + rect.h).min(dst.h);
    if rect.x >= x_end || rect.y >= y_end {
        return;
    }
    for py in rect.y..y_end {
        let start = (py * dst.w + rect.x) * 3;
        let end = (py * dst.w + x_end) * 3;
        for px in dst.rgb[start..end].as_chunks_mut::<3>().0 {
            px.copy_from_slice(&color);
        }
    }
}

/// 5x7 uppercase ASCII bitmap font (bit 4 is leftmost pixel, bit 0 is rightmost).
fn glyph(ch: u8) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        b'0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        b'1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        b'2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        b'3' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110,
        ],
        b'4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        b'5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        b'6' => [
            0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        b'7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        b'8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        b'9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110,
        ],
        b'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        b'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        b'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        b'D' => [
            0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110,
        ],
        b'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        b'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        b'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        b'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        b'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        b'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100,
        ],
        b'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        b'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        b'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        b'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        b'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        b'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        b'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        b'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        b'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        b'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        b'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        b'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        b'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        b'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        b'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        b'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        b'-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        b'+' => [
            0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000,
        ],
        b'.' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100,
        ],
        b'(' => [
            0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010,
        ],
        b')' => [
            0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000,
        ],
        b'_' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111,
        ],
        b':' => [
            0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000,
        ],
        b'%' => [
            0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011,
        ],
        _ => [0; 7],
    }
}

fn draw_text(
    dst: &mut Image,
    text: &str,
    origin_x: usize,
    origin_y: usize,
    limit_x: usize,
    color: [u8; 3],
) {
    let char_advance = 6 * FONT_SCALE;
    let mut cursor_x = origin_x;
    for byte in text.bytes() {
        if cursor_x + 5 * FONT_SCALE > limit_x {
            break;
        }
        let rows = glyph(byte);
        for (row_idx, &bits) in rows.iter().enumerate() {
            for col_idx in 0..5 {
                if (bits >> (4 - col_idx)) & 1 != 0 {
                    fill_rect(
                        dst,
                        Rect {
                            x: cursor_x + col_idx * FONT_SCALE,
                            y: origin_y + row_idx * FONT_SCALE,
                            w: FONT_SCALE,
                            h: FONT_SCALE,
                        },
                        color,
                    );
                }
            }
        }
        cursor_x += char_advance;
    }
}

fn tile_shrink_factor(width: usize) -> usize {
    (width / TARGET_TILE_W).max(1)
}

/// Assembles a 4-column labelled contact sheet from `tiles`. Returns `None` when no tile has a
/// non-empty image.
#[must_use]
pub fn contact_sheet(tiles: &[SheetTile<'_>]) -> Option<Image> {
    let first = tiles
        .iter()
        .find_map(|tile| tile.image.filter(|img| img.w > 0 && img.h > 0))?;
    let factor = tile_shrink_factor(first.w);
    let tile_w = (first.w / factor).max(1);
    let tile_h = (first.h / factor).max(1);
    let cols = tiles.len().clamp(1, SHEET_COLS);
    let rows = tiles.len().div_ceil(cols);
    let cell_w = tile_w + SHEET_GAP;
    let cell_h = HEADER_H + tile_h + SHEET_GAP;
    let sheet_w = cols * cell_w + SHEET_GAP;
    let sheet_h = rows * cell_h + SHEET_GAP;
    let mut sheet = Image {
        w: sheet_w,
        h: sheet_h,
        rgb: vec![0; sheet_w * sheet_h * 3],
    };
    fill_rect(
        &mut sheet,
        Rect {
            x: 0,
            y: 0,
            w: sheet_w,
            h: sheet_h,
        },
        BG_COLOR,
    );
    for (idx, tile) in tiles.iter().enumerate() {
        let cell_x = SHEET_GAP + (idx % cols) * cell_w;
        let cell_y = SHEET_GAP + (idx / cols) * cell_h;
        fill_rect(
            &mut sheet,
            Rect {
                x: cell_x,
                y: cell_y,
                w: tile_w,
                h: HEADER_H,
            },
            HEADER_BG,
        );
        draw_text(
            &mut sheet,
            &tile.label,
            cell_x + 6,
            cell_y + 5,
            cell_x + tile_w,
            TEXT_COLOR,
        );
        if let Some(img) = tile.image {
            let img_factor = tile_shrink_factor(img.w);
            if img_factor > 1 {
                let shrunk = tour::shrink(img, img_factor);
                tour::blit(&mut sheet, &shrunk, cell_x, cell_y + HEADER_H);
            } else {
                tour::blit(&mut sheet, img, cell_x, cell_y + HEADER_H);
            }
        } else {
            fill_rect(
                &mut sheet,
                Rect {
                    x: cell_x,
                    y: cell_y + HEADER_H,
                    w: tile_w,
                    h: tile_h,
                },
                MISSING_BG,
            );
        }
    }
    Some(sheet)
}

fn tile_label(row: Row, remastered_lap: Option<f64>) -> String {
    let Some(score) = row.score else {
        return format!("{} FAILED", row.variant.name);
    };
    if row.variant.look == "remastered"
        && !row.variant.toggles.is_empty()
        && let Some(base) = remastered_lap
    {
        return format!(
            "{} {:.4} {:+.4}",
            row.variant.name,
            score.laplacian,
            score.laplacian - base
        );
    }
    format!("{} {:.4}", row.variant.name, score.laplacian)
}

struct LevelCtx<'a> {
    name: &'a str,
    dir: &'a Path,
    seed: &'a Path,
}

fn capture_variant(
    t: &Tour,
    level: &LevelCtx<'_>,
    variant: Variant,
    classic: &mut Option<Image>,
    emit: &mut dyn FnMut(&str),
) -> (Row, Option<Image>, bool) {
    let env = variant_env(variant, &t.remaster_env);
    let path = match tour::capture_one(t, level.seed, level.dir, variant.name, &env) {
        Ok(path) => {
            emit(&format!(
                "bisect: {} {}: {}",
                level.name,
                variant.name,
                path.display()
            ));
            path
        }
        Err(e) => {
            emit(&format!(
                "bisect: {} {}: FAILED: {e}",
                level.name, variant.name
            ));
            return (
                Row {
                    variant,
                    score: None,
                },
                None,
                false,
            );
        }
    };
    let img = match read_png(&path) {
        Ok(img) => img,
        Err(e) => {
            emit(&format!("bisect: {} {}: {e}", level.name, variant.name));
            return (
                Row {
                    variant,
                    score: None,
                },
                None,
                false,
            );
        }
    };
    let factor = tile_shrink_factor(img.w);
    let thumb = if factor > 1 {
        tour::shrink(&img, factor)
    } else {
        Image {
            w: img.w,
            h: img.h,
            rgb: img.rgb.clone(),
        }
    };
    let mut ok = true;
    let score = if variant.look == "classic" {
        let interior_px =
            u64::try_from(img.w.saturating_sub(2) * img.h.saturating_sub(2)).unwrap_or(u64::MAX);
        *classic = Some(img);
        Some(NoiseScore {
            laplacian: 0.0,
            isolated_px: 0,
            interior_px,
        })
    } else if let Some(cls) = classic.as_ref() {
        match noise_score(&img, cls) {
            Ok(score) => Some(score),
            Err(e) => {
                emit(&format!(
                    "bisect: {} {}: score error: {e}",
                    level.name, variant.name
                ));
                ok = false;
                None
            }
        }
    } else {
        None
    };
    (Row { variant, score }, Some(thumb), ok)
}

fn run_level(t: &Tour, level_name: &str, seed: &Path, emit: &mut dyn FnMut(&str)) -> bool {
    let level_dir = t.out.join(level_name);
    if let Err(e) = fs::create_dir_all(&level_dir) {
        emit(&format!("bisect: {}: {e}", level_dir.display()));
        return false;
    }
    let level = LevelCtx {
        name: level_name,
        dir: &level_dir,
        seed,
    };
    let mut ok = true;
    let mut classic: Option<Image> = None;
    let mut rows: Vec<Row> = Vec::with_capacity(VARIANTS.len());
    let mut thumbs: Vec<Option<Image>> = Vec::with_capacity(VARIANTS.len());

    for variant in VARIANTS {
        if CANCEL.load(Ordering::SeqCst) {
            return false;
        }
        let (row, thumb, variant_ok) = capture_variant(t, &level, variant, &mut classic, emit);
        ok &= variant_ok;
        rows.push(row);
        thumbs.push(thumb);
    }

    let tsv_path = level_dir.join("noise.tsv");
    let tsv = format_tsv(&rows, &t.remaster_env);
    match fs::write(&tsv_path, tsv) {
        Ok(()) => emit(&format!(
            "bisect: {level_name} noise: {}",
            tsv_path.display()
        )),
        Err(e) => {
            emit(&format!("bisect: {}: {e}", tsv_path.display()));
            ok = false;
        }
    }
    if let Some((suspect, delta)) = top_suspect(&rows) {
        emit(&format!(
            "bisect: {level_name} largest drop vs remastered: {} ({delta:+.6})",
            suspect.name
        ));
    }

    let base = remastered_laplacian(&rows);
    let sheet_tiles: Vec<SheetTile<'_>> = rows
        .iter()
        .zip(&thumbs)
        .map(|(&row, thumb)| SheetTile {
            label: tile_label(row, base),
            image: thumb.as_ref(),
        })
        .collect();
    if let Some(sheet) = contact_sheet(&sheet_tiles) {
        let dest = level_dir.join("sheet.png");
        match tour::write_png(&sheet, &dest) {
            Ok(()) => emit(&format!("bisect: {level_name} sheet: {}", dest.display())),
            Err(e) => {
                emit(&format!("bisect: {}: {e}", dest.display()));
                ok = false;
            }
        }
    }
    ok
}

/// Runs the Remastered effect bisect across every selected level; true if every capture,
/// score table and contact sheet succeeded.
#[must_use]
pub fn run(t: &Tour, emit: &mut dyn FnMut(&str)) -> bool {
    if !tour::check_scratch(t, "bisect", emit) {
        return false;
    }
    if let Err(e) = fs::create_dir_all(&t.out) {
        emit(&format!("bisect: {}: {e}", t.out.display()));
        return false;
    }
    let levels = match tour::seeds(t) {
        Ok(levels) if !levels.is_empty() => levels,
        Ok(_) => {
            emit("bisect: no warp-NN seeds matched");
            return false;
        }
        Err(e) => {
            emit(&format!("bisect: {}: {e}", t.seeds.display()));
            return false;
        }
    };
    let mut ok = true;
    for (num, slug, seed) in &levels {
        if CANCEL.load(Ordering::SeqCst) {
            return false;
        }
        let level_name = format!("{num:02}-{slug}");
        ok &= run_level(t, &level_name, seed, emit);
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::{
        BG_COLOR, HEADER_BG, HEADER_H, Image, NoiseScore, Row, SHEET_GAP, SheetTile, VARIANTS,
        contact_sheet, format_tsv, noise_score, top_suspect, variant_env,
    };

    fn solid(w: usize, h: usize, rgb: [u8; 3]) -> Image {
        let mut buf = Vec::with_capacity(w * h * 3);
        for _ in 0..w * h {
            buf.extend_from_slice(&rgb);
        }
        Image { w, h, rgb: buf }
    }

    fn set_px(img: &mut Image, x: usize, y: usize, rgb: [u8; 3]) {
        let off = (y * img.w + x) * 3;
        img.rgb[off..off + 3].copy_from_slice(&rgb);
    }

    fn textured(width: usize, height: usize) -> Image {
        let mut rgb = Vec::with_capacity(width * height * 3);
        for row in 0..height {
            for col in 0..width {
                let red = u8::try_from((40 + (col * 5 + row * 3) % 100).min(255)).unwrap();
                let green = u8::try_from((50 + (col * 3 + row * 7) % 100).min(255)).unwrap();
                let blue = u8::try_from((60 + (col * 7 + row * 5) % 100).min(255)).unwrap();
                rgb.extend_from_slice(&[red, green, blue]);
            }
        }
        Image {
            w: width,
            h: height,
            rgb,
        }
    }

    #[test]
    fn identical_images_score_zero() {
        let img = textured(32, 24);
        let score = noise_score(&img, &img).unwrap();
        assert!(score.laplacian <= 1e-12);
        assert_eq!(score.isolated_px, 0);
        assert_eq!(score.interior_px, 30 * 22);
    }

    #[test]
    fn uniform_shift_and_smooth_ramp_score_zero() {
        let classic = solid(32, 24, [80, 90, 100]);
        let shifted = solid(32, 24, [130, 140, 150]);
        let shift_score = noise_score(&shifted, &classic).unwrap();
        assert!(shift_score.laplacian <= 1e-12, "{shift_score:?}");
        assert_eq!(shift_score.isolated_px, 0);

        // Linear brightness ramp added across x and y has zero discrete Laplacian everywhere.
        let mut ramp = solid(32, 24, [80, 90, 100]);
        for row in 0..24 {
            for col in 0..32 {
                let add = u8::try_from(col * 2 + row * 2).unwrap();
                set_px(&mut ramp, col, row, [80 + add, 90 + add, 100 + add]);
            }
        }
        let ramp_score = noise_score(&ramp, &classic).unwrap();
        assert!(ramp_score.laplacian <= 1e-12, "{ramp_score:?}");
        assert_eq!(ramp_score.isolated_px, 0);
    }

    #[test]
    fn green_yellow_dotted_streaks_raise_score() {
        let classic = textured(40, 30);
        let mut sparse = textured(40, 30);
        let mut dense = textured(40, 30);

        // Dotted green/yellow streak on sparse (every 4th column on one row).
        for col in (4..36).step_by(4) {
            set_px(&mut sparse, col, 15, [210, 250, 30]);
        }
        // Multiple dotted green/yellow streaks on dense.
        for row in (4..26).step_by(4) {
            for col in (4..36).step_by(2) {
                set_px(&mut dense, col, row, [190, 255, 20]);
            }
        }

        let sparse_score = noise_score(&sparse, &classic).unwrap();
        let dense_score = noise_score(&dense, &classic).unwrap();
        assert!(sparse_score.laplacian > 0.005, "{sparse_score:?}");
        assert!(sparse_score.isolated_px >= 8, "{sparse_score:?}");
        assert!(
            dense_score.laplacian > sparse_score.laplacian * 4.0,
            "dense {dense_score:?} vs sparse {sparse_score:?}"
        );
        assert!(dense_score.isolated_px > sparse_score.isolated_px * 4);
    }

    #[test]
    fn clean_step_edge_has_no_isolated_spikes() {
        let classic = solid(32, 24, [60, 60, 60]);
        let mut step = solid(32, 24, [60, 60, 60]);
        for row in 0..24 {
            for col in 16..32 {
                set_px(&mut step, col, row, [200, 200, 200]);
            }
        }
        let score = noise_score(&step, &classic).unwrap();
        assert_eq!(score.isolated_px, 0, "{score:?}");
        assert!(score.laplacian > 0.0);
    }

    #[test]
    fn tiny_and_mismatched_images_are_handled() {
        let tiny = solid(2, 2, [10, 20, 30]);
        let score = noise_score(&tiny, &tiny).unwrap();
        assert!(score.laplacian <= 1e-12);
        assert_eq!(score.interior_px, 0);
        assert!(score.isolated_pct() <= 1e-12);
        assert!(noise_score(&solid(8, 8, [0, 0, 0]), &solid(8, 9, [0, 0, 0])).is_err());
    }

    #[test]
    fn top_suspect_picks_largest_drop_and_formats_tsv() {
        let rows = [
            Row {
                variant: VARIANTS[0],
                score: Some(NoiseScore {
                    laplacian: 0.0,
                    isolated_px: 0,
                    interior_px: 1000,
                }),
            },
            Row {
                variant: VARIANTS[1],
                score: Some(NoiseScore {
                    laplacian: 0.020,
                    isolated_px: 150,
                    interior_px: 1000,
                }),
            },
            Row {
                variant: VARIANTS[2],
                score: Some(NoiseScore {
                    laplacian: 0.019,
                    isolated_px: 140,
                    interior_px: 1000,
                }),
            },
            Row {
                variant: VARIANTS[4],
                score: Some(NoiseScore {
                    laplacian: 0.001,
                    isolated_px: 2,
                    interior_px: 1000,
                }),
            },
            Row {
                variant: VARIANTS[5],
                score: None,
            },
        ];
        let (suspect, delta) = top_suspect(&rows).unwrap();
        assert_eq!(suspect.name, "04-no-ssr");
        assert!((delta + 0.019).abs() < 1e-9, "{delta}");

        let tsv = format_tsv(&rows, "");
        let lines: Vec<&str> = tsv.lines().collect();
        assert_eq!(
            lines[0],
            "variant\tlaplacian\tdelta_vs_remastered\tisolated_px\tisolated_pct\tenv"
        );
        assert!(lines[4].starts_with("04-no-ssr\t0.001000\t-0.019000\t2\t0.2000\t"));
        assert!(lines[4].ends_with("APH_LOOK=remastered,APH_REMASTER_SSR=0"));
        assert!(lines[5].starts_with("05-no-ao\tn/a\tn/a\tn/a\tn/a\t"));
    }

    #[test]
    fn variants_build_expected_env_toggles() {
        assert_eq!(VARIANTS[0].name, "00-classic");
        assert_eq!(VARIANTS[1].name, "01-remastered");
        assert_eq!(
            variant_env(VARIANTS[0], "APH_REMASTER_RT_SHADOWS=1"),
            "APH_LOOK=classic"
        );
        assert_eq!(
            variant_env(VARIANTS[1], "APH_REMASTER_RT_SHADOWS=1"),
            "APH_LOOK=remastered,APH_REMASTER_RT_SHADOWS=1"
        );
        assert_eq!(
            variant_env(VARIANTS[2], "APH_REMASTER_RT_SHADOWS=1"),
            "APH_LOOK=remastered,APH_REMASTER_RT_SHADOWS=1,APH_REMASTER_TAA=0"
        );
        for (idx, variant) in VARIANTS.iter().enumerate() {
            assert!(
                variant.name.starts_with(&format!("{idx:02}-")),
                "bad prefix: {}",
                variant.name
            );
            if idx >= 2 {
                assert_eq!(variant.look, "remastered");
                assert!(!variant.toggles.is_empty());
                for kv in variant.toggles.split(',') {
                    assert!(
                        kv.starts_with("APH_REMASTER_") && kv.ends_with("=0"),
                        "unexpected toggle {kv} in {}",
                        variant.name
                    );
                }
            }
        }
    }

    #[test]
    fn contact_sheet_renders_labels_and_tiles() {
        let green = solid(64, 32, [10, 200, 30]);
        let red = solid(64, 32, [200, 30, 10]);
        let tiles = [
            SheetTile {
                label: "00-classic 0.0000".into(),
                image: Some(&green),
            },
            SheetTile {
                label: "01-remastered".into(),
                image: Some(&red),
            },
            SheetTile {
                label: "02-no-taa FAILED".into(),
                image: None,
            },
        ];
        let sheet = contact_sheet(&tiles).unwrap();
        assert_eq!(sheet.w, 3 * (64 + SHEET_GAP) + SHEET_GAP);
        assert_eq!(sheet.h, HEADER_H + 32 + 2 * SHEET_GAP);
        // Header bar of tile 0 contains lit bitmap text pixels distinct from background.
        let mut lit = 0usize;
        for row in SHEET_GAP..SHEET_GAP + HEADER_H {
            for col in SHEET_GAP..SHEET_GAP + 64 {
                let off = (row * sheet.w + col) * 3;
                let px = &sheet.rgb[off..off + 3];
                if px != HEADER_BG && px != BG_COLOR {
                    lit += 1;
                }
            }
        }
        assert!(lit > 20, "expected drawn glyph pixels in header, got {lit}");
        // Tile 0 body matches `green`.
        let body_off = ((SHEET_GAP + HEADER_H + 4) * sheet.w + SHEET_GAP + 4) * 3;
        assert_eq!(&sheet.rgb[body_off..body_off + 3], &[10, 200, 30]);
    }
}
