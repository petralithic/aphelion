//! Sharp menu text: Scaleform rasterizes the menus' glyphs at the size they are shown.
//!
//! The menus, the pause screen and the notices are Scaleform movies laid out in a 1280x720
//! frame. Their text comes from a glyph cache (a 512x512 one-channel page) that Scaleform fills
//! from the fonts' outlines as text appears, sized for 720p. At an internal resolution above 1
//! those glyphs are magnified and blur, and the page's contents (and so its texture hash) change
//! from screen to screen, so a texture pack keyed by hash can't replace it.
//!
//! Scaleform's viewport carries a scale word after the buffer size, the rectangle and the
//! scissor (`movie` + 0x34, word 10, 1.0 as the game sets it). [`apply`] sets it to the internal
//! resolution scale as `SetViewport` copies the viewport in, so the glyphs are rasterized from the
//! outlines that much finer. Off ([`MENU_TEXT`] or Classic) leaves the game's 1.0.

use crate::remaster::Feature;

/// The switch for rasterizing Scaleform's glyphs at the internal resolution.
pub const MENU_TEXT: Feature = Feature {
    key: "menu_text",
    label: "Sharp menu text",
    help: "Has the menus draw their text from the fonts' outlines at the internal resolution, instead of magnifying 720p glyphs. Costs a little CPU when a menu first shows its text.",
    remastered: true,
};

/// The viewport's scale word: `movie` + 0x34 (the viewport), then ten words (buffer width and
/// height, left, top, width, height, the scissor's four).
pub const SCALE_OFFSET: u32 = 0x34 + 10 * 4;

/// The most the glyphs are scaled: the internal resolution's own limit (400%).
pub const MAX_SCALE: f32 = 4.0;

/// The glyph raster scale: `forced` (`APH_UI_RASTER_SCALE`, for probes) when it is a number of
/// at least 1, else the internal resolution scale (`APH_RES_SCALE`) while the feature is on,
/// clamped to 1 to [`MAX_SCALE`]. Below 100% the game's 1 stays: smaller glyphs gain nothing.
#[must_use]
pub fn raster_scale(res_scale: Option<f32>, on: bool, forced: Option<f32>) -> f32 {
    if let Some(k) = forced.filter(|k| k.is_finite() && *k >= 1.0) {
        return k.min(MAX_SCALE);
    }
    if !on {
        return 1.0;
    }
    res_scale
        .filter(|r| r.is_finite())
        .map_or(1.0, |r| r.clamp(1.0, MAX_SCALE))
}

/// Sets the scale word of the viewport `SetViewport` just copied into `movie` to `k`, when the
/// game left it at 1.0 and `k` isn't 1. `read` and `write` are big-endian guest words. Returns
/// the address written, if any.
pub fn apply(
    movie: u32,
    k: f32,
    read: impl FnOnce(u32) -> u32,
    write: impl FnOnce(u32, [u8; 4]),
) -> Option<u32> {
    if movie == 0 || k == 1.0 || !k.is_finite() {
        return None;
    }
    let at = movie.wrapping_add(SCALE_OFFSET);
    let was = f32::from_bits(read(at));
    if (was - 1.0).abs() > 1e-6 {
        return None;
    }
    write(at, k.to_bits().to_be_bytes());
    Some(at)
}

/// The scale for this `SetViewport` call. The look and the switch are read every call (it runs
/// once per layout change, not per frame), so F4 takes effect at the next menu; the numbers come
/// from the environment once.
#[must_use]
pub fn current() -> f32 {
    use std::sync::OnceLock;
    static NUMS: OnceLock<(Option<f32>, Option<f32>)> = OnceLock::new();
    let (res, forced) = *NUMS.get_or_init(|| {
        let num = |n: &str| {
            std::env::var(n)
                .ok()
                .and_then(|v| v.trim().parse::<f32>().ok())
        };
        (num("APH_RES_SCALE"), num("APH_UI_RASTER_SCALE"))
    });
    raster_scale(res, crate::remaster::on(&MENU_TEXT), forced)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn scale_follows_the_internal_resolution_while_on() {
        assert_eq!(raster_scale(Some(2.0), true, None), 2.0);
        assert_eq!(raster_scale(Some(1.5), true, None), 1.5);
        assert_eq!(raster_scale(Some(2.0), false, None), 1.0);
        assert_eq!(raster_scale(Some(0.5), true, None), 1.0);
        assert_eq!(raster_scale(Some(8.0), true, None), 4.0);
        assert_eq!(raster_scale(Some(f32::NAN), true, None), 1.0);
        assert_eq!(raster_scale(None, true, None), 1.0);
    }

    #[test]
    fn a_forced_scale_wins_even_when_off() {
        assert_eq!(raster_scale(Some(1.0), false, Some(2.0)), 2.0);
        assert_eq!(raster_scale(Some(2.0), true, Some(9.0)), 4.0);
        // Below 1 or not a number: ignored.
        assert_eq!(raster_scale(Some(2.0), true, Some(0.5)), 2.0);
        assert_eq!(raster_scale(Some(2.0), false, Some(f32::INFINITY)), 1.0);
    }

    fn run(word: u32, k: f32) -> (Option<u32>, Vec<(u32, [u8; 4])>) {
        let writes = RefCell::new(Vec::new());
        let at = apply(
            0x255B_9A04,
            k,
            |ea| {
                assert_eq!(ea, 0x255B_9A04 + 0x5C);
                word
            },
            |ea, b| writes.borrow_mut().push((ea, b)),
        );
        (at, writes.into_inner())
    }

    #[test]
    fn writes_the_scale_word_big_endian_over_the_games_one() {
        let (at, w) = run(1.0f32.to_bits(), 2.0);
        assert_eq!(at, Some(0x255B_9A60));
        assert_eq!(w, vec![(0x255B_9A60, [0x40, 0, 0, 0])]);
    }

    #[test]
    fn leaves_a_scale_the_game_set_otherwise_and_the_off_case() {
        assert_eq!(run(1.5f32.to_bits(), 2.0), (None, vec![]));
        assert_eq!(run(0, 2.0), (None, vec![]));
        let none = apply(0x1000, 1.0, |_| panic!("no read when off"), |_, _| panic!());
        assert_eq!(none, None);
        assert_eq!(apply(0, 2.0, |_| panic!(), |_, _| panic!()), None);
    }
}
