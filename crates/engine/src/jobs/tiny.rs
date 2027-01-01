//! Drawing less, for devices that can't draw it all (`APH_FAR_DETAIL`, Distant detail): what covers
//! only a few pixels is left out, and scenery takes the game's own simpler models sooner.
//! `APH_SKIP_TINY` and `APH_SCENERY_DETAIL` set the two apart, for tests.
//!
//! The scenery job ([`super::tie_render`]) and the moving objects' ([`super::moby_prerender`]) draw
//! everything in view up to each object's own draw distance, however small it gets. With this on,
//! an object also goes once its distance passes its radius times a limit, so big things stay as far
//! as the game shows them. Off, both jobs do exactly what the game's do.

use std::sync::OnceLock;

/// Half the picture's height over the tangent of half the view's angle, at 720 lines: a sphere of
/// radius r at distance d is about 2 * `LINES` * r / d of those lines across. The game's usual view is
/// about 50 degrees high; a zoomed-in one shows more, so there the cut is a little early.
const LINES: f32 = 770.0;

/// What a Distant detail choice stands for: how small a thing may be drawn, in lines of 720, and how
/// many times farther away scenery counts as being.
fn choice(detail: Option<&str>) -> [Option<&'static str>; 2] {
    match detail.map(str::trim) {
        Some("less") => [Some("8"), Some("2.5")],
        Some("least") => [Some("40"), Some("8")],
        _ => [None, None],
    }
}

/// The value of `key`, else what the setting stands for in place `at`.
fn value(key: &str, at: usize) -> Option<String> {
    let own = std::env::var(key).ok();
    own.or_else(|| choice(std::env::var("APH_FAR_DETAIL").ok().as_deref())[at].map(str::to_owned))
}

/// The most a distance may be in radii before an object `lines` (of 720) across is left out; None
/// when nothing is.
fn limit(lines: Option<&str>) -> Option<f32> {
    let lines: f32 = lines?.trim().parse().ok()?;
    (lines > 0.0 && lines <= 100.0).then_some(2.0 * LINES / lines)
}

/// Whether a sphere at distance `dist` (to its surface, as the jobs count it) with radius `radius`
/// is too small to draw.
pub fn skipped(dist: u32, radius: u32) -> bool {
    static LIMIT: OnceLock<Option<f32>> = OnceLock::new();
    LIMIT
        .get_or_init(|| limit(value("APH_SKIP_TINY", 0).as_deref()))
        .is_some_and(|most| f32::from_bits(dist) > f32::from_bits(radius) * most)
}

/// How many times farther away scenery counts as being when its model is picked.
fn farther(v: Option<&str>) -> Option<f32> {
    let v: f32 = v?.trim().parse().ok()?;
    (v > 1.0 && v <= 8.0).then_some(v)
}

/// The scenery job's scale from distance to level of detail, `scale` as the game has it: larger
/// picks simpler models nearer, and ends the parts that have an end of their own nearer too.
pub fn detail_scale(scale: u32) -> u32 {
    static BY: OnceLock<Option<f32>> = OnceLock::new();
    BY.get_or_init(|| farther(value("APH_SCENERY_DETAIL", 1).as_deref()))
        .map_or(scale, |by| (f32::from_bits(scale) * by).to_bits())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_step_draws_less() {
        let of = |c| {
            let [tiny, detail] = choice(c);
            (limit(tiny), farther(detail))
        };
        assert_eq!(of(None), (None, None));
        assert_eq!(of(Some("full")), (None, None));
        let (less, least) = (of(Some("less")), of(Some("least")));
        assert!(least.0.unwrap() < less.0.unwrap() && least.1.unwrap() > less.1.unwrap());
    }

    #[test]
    fn detail_only_goes_down_and_only_when_asked() {
        for off in [
            None,
            Some(""),
            Some("0"),
            Some("1"),
            Some("0.5"),
            Some("99"),
        ] {
            assert_eq!(farther(off), None, "{off:?}");
        }
        assert_eq!(farther(Some("2")), Some(2.0));
        assert_eq!(detail_scale(0x3F12_3456), 0x3F12_3456);
    }

    #[test]
    fn only_a_size_leaves_things_out() {
        for off in [
            None,
            Some(""),
            Some("0"),
            Some("-3"),
            Some("off"),
            Some("5000"),
        ] {
            assert_eq!(limit(off), None, "{off:?}");
        }
        // 8 lines of 720: a ball of radius 1 goes past 192.5 units, one of radius 10 past 1925.
        assert_eq!(limit(Some("8")), Some(192.5));
    }

    #[test]
    fn unset_draws_everything() {
        assert!(!skipped(1e9f32.to_bits(), 0.001f32.to_bits()));
    }
}
