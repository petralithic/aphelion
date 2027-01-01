//! The classic/remastered look (`APH_LOOK`, Settings > Graphics > Look) and the switch table
//! every remaster effect registers in.
//!
//! Classic is the default and draws exactly what the game draws: every effect in [`FEATURES`]
//! is off and none of its code runs, except the anti-aliasing a player turns on
//! ([`crate::smooth_edges`]). Remastered turns on the effects whose
//! [`Feature::remastered`] is true. Each effect can also be set on its own with
//! `APH_REMASTER_<KEY>` (`on` or `off`; unset follows the look), which only counts while the
//! look is Remastered, so Classic stays the original whatever else is set. F4 flips the look
//! while playing (the host menu calls [`aph_look_key`] on every platform), Halo Anniversary style, so every effect
//! can be compared against the original at any moment.
//!
//! An effect registers by adding a `pub const` [`Feature`] in its own module and a row for it
//! in [`FEATURES`]; it asks [`on`] each time it would run (a relaxed atomic load and a short
//! table lookup), so the key takes effect on the next frame.

use std::io::Write as _;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

/// One remaster effect's switch.
#[derive(Debug)]
pub struct Feature {
    /// Lower case, `[a-z0-9_]`: `APH_REMASTER_<KEY>` in upper case is its own switch.
    pub key: &'static str,
    pub label: &'static str,
    /// What it changes, and what it costs.
    pub help: &'static str,
    /// On by default in the Remastered look.
    pub remastered: bool,
}

/// Every remaster effect, in the order a menu lists them.
pub const FEATURES: &[&Feature] = &[
    &crate::texpack::TEXTURES,
    &crate::texpack::TRACED_LIGHT,
    &crate::shaders::MATERIALS_NORMAL,
    &crate::shaders::MATERIALS_ROUGH,
    &crate::shaders::MATERIALS_METAL,
    &crate::shaders::MATERIALS_DETAIL,
    &crate::texpack::MATERIALS_DENSE_NORMAL,
    &crate::shaders::MATERIALS_EMISSIVE,
    &crate::shaders::EMISSIVE_LIGHTS,
    &crate::shaders::EMISSIVE_MERGE,
    &crate::shaders::PLACED_LIGHTS,
    &crate::shaders::CHARACTER_SSS,
    &crate::shaders::CHARACTER_DETAIL,
    &crate::shaders::CHARACTER_EYES,
    &crate::shaders::CHARACTER_SHEEN,
    &crate::shaders::CHARACTER_WEAR,
    &crate::texpack::VECTOR_HUD,
    &crate::menu_text::MENU_TEXT,
    &crate::texpack::VECTOR_DECALS,
    &crate::texpack::VECTOR_MENU_TEXT,
    &crate::shaders::SOFT_SHADOWS,
    &crate::shaders::CONTACT_SHADOWS,
    &crate::shaders::LIGHT_FALLOFF,
    &crate::shaders::STABLE_BLOOM,
    &crate::shaders::AMBIENT_OCCLUSION,
    &crate::shaders::SOFT_PARTICLES,
    &crate::shaders::BLAST_GLOW,
    &crate::shaders::HEAT_HAZE,
    &crate::shaders::SSR,
    &crate::shaders::RT_SHADOWS,
    &crate::shaders::RT_REFLECTIONS,
    &crate::shaders::RT_WATER_REFLECT,
    &crate::shaders::RT_AMBIENT_OCCLUSION,
    &crate::shaders::RT_POINT_SHADOWS,
    &crate::shaders::BLAST_LIGHT,
    &crate::shaders::WETNESS,
    &crate::shaders::PUDDLES,
    &crate::shaders::FIRE_LIGHT,
    &crate::shaders::WATER,
    &crate::shaders::WATER_RIPPLES,
    &crate::shaders::WATER_REFRACT,
    &crate::shaders::WATER_FOAM,
    &crate::shaders::WATER_WAKES,
    &crate::shaders::LIT_SMOKE,
    &crate::shaders::SHOCKWAVE,
    &crate::shaders::BILLOWING_FX,
    &crate::shaders::BLAST_VOLUMES,
    &crate::shaders::DEBRIS,
    &crate::shaders::IMPACTS,
    &crate::shaders::BLAST_HEAT,
    &crate::shaders::BLAST_SHADOW,
    &crate::shaders::WEAPON_FIRE,
    &crate::shaders::TONEMAP,
    &crate::shaders::TAA,
    &crate::shaders::FXAA,
    &crate::shaders::WIDE_BLOOM,
    &crate::shaders::SUN_SHAFTS,
    &crate::shaders::FOG_SCATTER,
    &crate::shaders::VOLUMETRIC_FOG,
    &crate::shaders::LENS_FLARE,
    &crate::shaders::MOTION_BLUR,
    &crate::shaders::OBJECT_MOTION_BLUR,
    &crate::shaders::DOF,
    &crate::shaders::HIT_FX,
    &crate::shaders::CUTSCENE_FRAME,
    &crate::shaders::DEEP_AIR,
    &crate::meshpack::MESH_PACK,
    &crate::meshpack::VIRTUAL_GEOMETRY,
    &crate::meshpack::DENSE_FOLIAGE,
    &crate::wind::WIND,
    &crate::fur::FUR,
];

/// The look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Classic,
    Remastered,
}

impl Look {
    /// `APH_LOOK`'s text: `remastered` (any case, surrounding space ignored), else Classic.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        if text.trim().eq_ignore_ascii_case("remastered") {
            Self::Remastered
        } else {
            Self::Classic
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Remastered => "remastered",
        }
    }

    #[must_use]
    pub const fn flipped(self) -> Self {
        match self {
            Self::Classic => Self::Remastered,
            Self::Remastered => Self::Classic,
        }
    }
}

/// An effect's own switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Override {
    /// Follow the look.
    Auto,
    On,
    Off,
}

impl Override {
    /// `APH_REMASTER_<KEY>`'s text: `on`/`1`, `off`/`0`, anything else follows the look.
    #[must_use]
    pub fn parse(text: Option<&str>) -> Self {
        match text.map(|t| t.trim().to_ascii_lowercase()).as_deref() {
            Some("on" | "1") => Self::On,
            Some("off" | "0") => Self::Off,
            _ => Self::Auto,
        }
    }
}

/// Whether an effect runs: never in Classic; in Remastered its own switch, else its default.
#[must_use]
pub const fn decide(look: Look, own: Override, remastered: bool) -> bool {
    match (look, own) {
        (Look::Classic, _) | (Look::Remastered, Override::Off) => false,
        (Look::Remastered, Override::On) => true,
        (Look::Remastered, Override::Auto) => remastered,
    }
}

/// `APH_REMASTER_<KEY>`.
#[must_use]
pub fn env_name(key: &str) -> String {
    format!("APH_REMASTER_{}", key.to_ascii_uppercase())
}

/// The look now: 0 not read yet, else 1 + [`Look`] as a number. Relaxed: it is a switch, read
/// once a frame, with nothing else published through it.
static LOOK: AtomicU8 = AtomicU8::new(0);

const fn code(l: Look) -> u8 {
    match l {
        Look::Classic => 1,
        Look::Remastered => 2,
    }
}

/// The current look (`APH_LOOK` at the first call, then whatever F4 made it). Classic while the
/// release hides the Remastered look: `aphelion_settings::env` reads it as unset.
#[must_use]
pub fn look() -> Look {
    match LOOK.load(Ordering::Relaxed) {
        1 => Look::Classic,
        2 => Look::Remastered,
        _ => {
            let l = Look::parse(&aphelion_settings::env("APH_LOOK").unwrap_or_default());
            // A racing first read computes the same value from the same variable.
            let _ = LOOK.compare_exchange(0, code(l), Ordering::Relaxed, Ordering::Relaxed);
            log_look(l, "APH_LOOK");
            look()
        }
    }
}

/// Sets the look, and logs it with `why`.
pub fn set_look(l: Look, why: &str) {
    if LOOK.swap(code(l), Ordering::Relaxed) != code(l) {
        log_look(l, why);
    }
}

/// Flips the look; returns the new one.
pub fn toggle(why: &str) -> Look {
    let l = look().flipped();
    set_look(l, why);
    l
}

/// Effects Battery saver (`APH_BATTERY_SAVER=1`, Settings > Performance) keeps off whatever
/// their own switch says: ray tracing (with its sun GI, which [`rt_defaults`] then leaves out),
/// the full-screen passes and screen copies that cost GPU time for little visible gain at 60 FPS,
/// and the extra geometry. Everything Automatic sheds when hot ([`crate::thermal::SHED`]) is here.
/// The look stays the player's: Classic runs none of these anyway.
pub const BATTERY_SAVER_OFF: &[&str] = &[
    "rt_shadows",
    "rt_reflections",
    "rt_water_reflect",
    "rt_ambient_occlusion",
    "rt_point_shadows",
    "volumetric_fog",
    "motion_blur",
    "object_motion_blur",
    "dof",
    "sun_shafts",
    "lens_flare",
    "ssr",
    "ambient_occlusion",
    "contact_shadows",
    "fog_scatter",
    "wide_bloom",
    // FXAA stays on in its place: TAA draws moving things again for their motion.
    "taa",
    "heat_haze",
    "blast_volumes",
    "blast_shadows",
    "blast_heat",
    "fur",
    "dense_foliage",
    "virtual_geometry",
];

/// Whether Battery saver is on (`APH_BATTERY_SAVER=1`).
#[must_use]
pub fn battery_saver() -> bool {
    static B: OnceLock<bool> = OnceLock::new();
    *B.get_or_init(|| std::env::var("APH_BATTERY_SAVER").is_ok_and(|v| v.trim() == "1"))
}

/// Effect `key`'s switch: Battery saver turns the [`BATTERY_SAVER_OFF`] set off, else `own`.
#[must_use]
pub fn with_battery_saver(key: &str, own: Override, saver: bool) -> Override {
    if saver && BATTERY_SAVER_OFF.contains(&key) {
        Override::Off
    } else {
        own
    }
}

/// Each [`FEATURES`] row's own switch, read from the environment once, with Battery saver.
fn overrides() -> &'static [Override] {
    static O: OnceLock<Vec<Override>> = OnceLock::new();
    O.get_or_init(|| {
        let saver = battery_saver();
        FEATURES
            .iter()
            .map(|f| {
                let own = Override::parse(aphelion_settings::env(&env_name(f.key)).as_deref());
                with_battery_saver(f.key, own, saver)
            })
            .collect()
    })
}

/// `f`'s row in [`FEATURES`], by key: `&CONST` gives no stable address (each use of a
/// `const` item may be its own copy), so the table's reference and a caller's can differ.
fn row(f: &Feature) -> Option<usize> {
    FEATURES.iter().position(|g| g.key == f.key)
}

/// Effects whose own default is off that the Remastered look turns on anyway. Empty for the
/// release candidate: volumetric fog, both motion blurs, depth of field and RT shadows were here,
/// and came out when the 2x Zolar timing run (2026-12-17) put Remastered with them at 72 ms a
/// frame. Each keeps its setting. Classic is unaffected either way.
pub const REMASTERED_ON: &[&str] = &[];

/// Effects whose own default is on that the Remastered look leaves off, so it holds 60 FPS at
/// 2x on Zolar: with these and the [`REMASTERED_ON`] set off the frame mean was 16.1 ms, against
/// 17.6 ms with only RT, fog, blur and depth of field off (2026-12-17). Each keeps its setting.
pub const REMASTERED_OFF: &[&str] = &[
    "ssr",
    "ambient_occlusion",
    "contact_shadows",
    "soft_shadows",
    "fog_scatter",
];

/// `f`'s default in the Remastered look: its own, on when [`REMASTERED_ON`] lists it, off when
/// [`REMASTERED_OFF`] does.
#[must_use]
pub fn remastered_default(f: &Feature) -> bool {
    (f.remastered || REMASTERED_ON.contains(&f.key)) && !REMASTERED_OFF.contains(&f.key)
}

fn own(f: &Feature) -> Override {
    row(f).map_or(Override::Auto, |i| overrides()[i])
}

/// Whether effect `f`'s own switch is off (`APH_REMASTER_<KEY>=0`), whatever the look: for
/// settings read once at startup, before the look is known.
#[must_use]
pub fn switched_off(f: &Feature) -> bool {
    own(f) == Override::Off
}

/// Whether effect `f`'s own switch is on (`APH_REMASTER_<KEY>=1`), whatever the look: for
/// settings read once at startup, before the look is known.
#[must_use]
pub fn switched_on(f: &Feature) -> bool {
    own(f) == Override::On
}

/// Whether effect `f` runs this frame. An effect missing from [`FEATURES`] follows the look
/// and its default, without its own switch. Automatic (cooler) turns the look's effects off
/// as the device heats up ([`crate::thermal`]), never one switched on by hand.
#[must_use]
pub fn on(f: &Feature) -> bool {
    match look() {
        // Only the anti-aliasing the player chose (Settings > Graphics > Smooth edges).
        Look::Classic => crate::smooth_edges::now().runs(f.key),
        l => {
            let own = own(f);
            decide(l, own, remastered_default(f))
                && (own == Override::On
                    || !(crate::thermal::classic_now() || crate::thermal::sheds_now(f.key)))
        }
    }
}

fn log_look(l: Look, why: &str) {
    let mut line = format!("[remaster] look {} ({why})", l.name());
    if l == Look::Remastered {
        let rt = &crate::shaders::RT_SHADOWS;
        let rt = decide(l, own(rt), remastered_default(rt));
        let on: Vec<&str> = FEATURES
            .iter()
            .filter(|f| in_look(f, own(f), remastered_default(f), rt))
            .map(|f| f.key)
            .collect();
        line += &if on.is_empty() {
            ": no remaster effects yet".to_string()
        } else {
            format!(": {}", on.join(", "))
        };
    }
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// F4 in the host menu (Perihelion's rsx_host_ui.c, every platform): flips the look. Does
/// nothing while the release hides the Remastered look (`aphelion_settings::hidden`).
#[unsafe(no_mangle)]
pub extern "C" fn aph_look_key() {
    if aphelion_settings::hidden("APH_LOOK") {
        return;
    }
    toggle("F4");
}

/// The look for C: 0 Classic, 1 Remastered.
#[unsafe(no_mangle)]
pub extern "C" fn aph_remaster_look() -> i32 {
    i32::from(look() == Look::Remastered)
}

/// Whether the effect named `key` runs, for C callers: 1 or 0. Unknown keys are off.
///
/// # Safety
/// `key` is null or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_remaster_on(key: *const std::ffi::c_char) -> i32 {
    if key.is_null() {
        return 0;
    }
    // SAFETY: the caller's contract.
    let key = unsafe { std::ffi::CStr::from_ptr(key) }.to_string_lossy();
    FEATURES
        .iter()
        .find(|f| f.key == key)
        .is_some_and(|f| on(f))
        .into()
}

/// The runtime settings ray-traced lighting runs with in this game, each applied unless the
/// player's environment sets it (any value there wins, `PH_RT_GI=0` turning the bounce light
/// off): rays traced after the frame, each light draw keeping its visibility bit from frame to
/// frame by its program and place (`PH_RT_LATE=2`, so a point light coming into view doesn't
/// make the others read its shadows for a frame), sun GI (`PH_RT_GI`), only rigid meshes
/// in the scene (`PH_RT_WORLD_STATIC`), and traced reflections where the screen-space ones find
/// nothing (`PH_RT_REFLECT`; `PH_RT_REFLECT=0` leaves screen-space reflections alone).
pub const RT_ENV: [(&str, &str); 4] = [
    ("PH_RT_LATE", "2"),
    ("PH_RT_GI", "1"),
    ("PH_RT_WORLD_STATIC", "1"),
    ("PH_RT_REFLECT", "1"),
];
/// The game's vertex constants: the view-projection's first row (c8) and each draw's model
/// matrix (c32), for capturing the scene in world space.
pub const RT_WORLD_VP: u32 = 8;
pub const RT_MODEL: u32 = 32;

/// Whether the ray-traced lighting's settings go in: its switch on, or left alone where its
/// Remastered default (`default_on`) is on. Not by look, since F4 flips it at run time and
/// capture follows [`on`] each frame. These settings start the tracer itself (the late trace,
/// GI and the reflections trace run at every present once `PH_RT_LATE` is set, whatever the
/// light shaders do), so with ray-traced lighting off by default they must stay out: round 6.12
/// set them on Auto and still traced every frame, with a black Remastered frame at Zolar.
#[must_use]
pub const fn rt_defaults_wanted(own: Override, default_on: bool) -> bool {
    match own {
        Override::On => true,
        Override::Off => false,
        Override::Auto => default_on,
    }
}

/// The effects that only run on the tracer, so are off whenever ray-traced lighting is.
pub const RT_RIDERS: [&Feature; 4] = [
    &crate::shaders::RT_REFLECTIONS,
    &crate::shaders::RT_AMBIENT_OCCLUSION,
    &crate::shaders::RT_POINT_SHADOWS,
    &crate::shaders::RT_WATER_REFLECT,
];

/// Whether `f` is in the Remastered look with ray-traced lighting `rt` on or off: a rider
/// ([`RT_RIDERS`]) only with it.
#[must_use]
pub fn in_look(f: &Feature, own: Override, default_on: bool, rt: bool) -> bool {
    decide(Look::Remastered, own, default_on) && (rt || !RT_RIDERS.iter().any(|r| r.key == f.key))
}

/// [`RT_ENV`]'s value for `k`, with the reflections' own switch: `APH_REMASTER_RT_REFLECTIONS=0`
/// leaves `PH_RT_REFLECT` off (screen-space reflections alone, the look before them).
#[must_use]
pub fn rt_env_value(k: &str, v: &'static str, reflections: Override) -> &'static str {
    if k == "PH_RT_REFLECT" && matches!(reflections, Override::Off) {
        "0"
    } else {
        v
    }
}

/// Once, before the first frame end turns capture on: [`RT_ENV`] into the runtime's
/// environment table (what its C and Rust readers see) and the world-capture registers.
fn rt_defaults() {
    let rt = &crate::shaders::RT_SHADOWS;
    if !rt_defaults_wanted(own(rt), remastered_default(rt)) {
        return;
    }
    let refl = own(&crate::shaders::RT_REFLECTIONS);
    for (k, v) in RT_ENV {
        let v = rt_env_value(k, v, refl);
        perihelion_runtime::env::set(k.as_bytes(), Some(v.as_bytes()), false);
    }
    perihelion_runtime::rsx::rt::set_world_vp(Some(RT_WORLD_VP));
    perihelion_runtime::rsx::rt::set_model(Some(RT_MODEL));
}

/// The main thread at its frame end (crates/engine/src/acit `aph_frame_limit`, once a
/// frame): reads the look the first time, then reads the light list
/// when something wants it ([`crate::lights`]). `toc` is the game's r2.
pub fn aph_remaster_frame(toc: u32) {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = look();
        rt_defaults();
        crate::texpack::install();
        crate::sunprobe::install();
        crate::shaders::install();
        crate::meshpack::install();
        crate::wind::install();
        crate::menu_rows::install();
    });
    crate::limit::frame_end();
    crate::thermal::frame_end(crate::limit::cap());
    crate::lights::frame_end(toc);
    crate::sunprobe::frame_end();
    crate::shaders::frame_end();
    crate::wind::frame_end();
    crate::fur::frame_end();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_feature_finds_its_own_switch_through_any_reference() {
        // Copies at other addresses, as `&RT_SHADOWS` in another table can be: each one's
        // switch (APH_REMASTER_<KEY>) must still apply, or a default-off effect never turns on.
        for (i, f) in FEATURES.iter().enumerate() {
            let copy = Feature { ..**f };
            assert_eq!(row(&copy), Some(i), "{}", f.key);
        }
    }

    #[test]
    fn the_remastered_set_names_real_effects_and_leaves_classic_alone() {
        // Keys whose effect is on a branch not merged to main yet (the integration build has
        // them). Take a key out of here once its effect merges.
        const PENDING: &[&str] = &["volumetric_fog", "object_motion_blur"];
        for k in REMASTERED_ON {
            // A misspelled or renamed key fails here instead of silently staying off.
            let Some(f) = FEATURES.iter().find(|f| f.key == *k) else {
                assert!(PENDING.contains(k), "{k} is not an effect key");
                continue;
            };
            assert!(remastered_default(f), "{k}");
            assert!(decide(
                Look::Remastered,
                Override::Auto,
                remastered_default(f)
            ));
            assert!(!decide(
                Look::Remastered,
                Override::Off,
                remastered_default(f)
            ));
            assert!(!decide(
                Look::Classic,
                Override::Auto,
                remastered_default(f)
            ));
            assert!(!decide(Look::Classic, Override::On, remastered_default(f)));
        }
    }

    #[test]
    fn the_remastered_off_set_names_real_effects_and_keeps_their_switches() {
        for k in REMASTERED_OFF {
            let f = FEATURES
                .iter()
                .find(|f| f.key == *k)
                .unwrap_or_else(|| panic!("{k} is not an effect key"));
            assert!(!remastered_default(f), "{k}");
            assert!(!decide(
                Look::Remastered,
                Override::Auto,
                remastered_default(f)
            ));
            assert!(decide(
                Look::Remastered,
                Override::On,
                remastered_default(f)
            ));
            assert!(!decide(
                Look::Classic,
                Override::Auto,
                remastered_default(f)
            ));
        }
        let rt = FEATURES
            .iter()
            .find(|f| f.key == "rt_shadows")
            .expect("rt_shadows");
        assert!(
            !remastered_default(rt),
            "RT is opt-in while 6.11's black captures are open"
        );
    }

    #[test]
    fn rt_lighting_is_opt_in_with_its_switch() {
        // Opt-in while round 6.11's ray-traced Remastered captures come out black.
        const { assert!(!crate::shaders::RT_SHADOWS.remastered) };
        assert!(!decide(
            Look::Remastered,
            Override::Auto,
            crate::shaders::RT_SHADOWS.remastered
        ));
        // The setting's values: `0` keeps the raster Remastered look, `1` turns it on.
        assert_eq!(Override::parse(Some("1")), Override::On);
        assert!(!decide(
            Look::Remastered,
            Override::parse(Some("0")),
            crate::shaders::RT_SHADOWS.remastered
        ));
        // APH_REMASTER_RT_SHADOWS=1 forces it.
        assert!(decide(
            Look::Remastered,
            Override::On,
            crate::shaders::RT_SHADOWS.remastered
        ));
        assert!(!decide(
            Look::Classic,
            Override::Auto,
            crate::shaders::RT_SHADOWS.remastered
        ));
        // APH_REMASTER_RT_SHADOWS=0: neither the effect nor the runtime settings.
        assert!(!decide(Look::Remastered, Override::Off, true));
        assert!(!rt_defaults_wanted(Override::parse(Some("0")), true));
        assert!(
            rt_defaults_wanted(Override::Auto, true) && rt_defaults_wanted(Override::On, false)
        );
        // Off by default (round 6.13): left alone, the tracer's settings stay out, so nothing
        // traces; only its switch turns them on.
        assert!(!rt_defaults_wanted(Override::Auto, false));
        assert!(!rt_defaults_wanted(
            Override::Auto,
            crate::shaders::RT_SHADOWS.remastered
        ));
        // Its riders leave the look with it, and come back with it.
        for r in RT_RIDERS {
            assert!(!in_look(r, Override::On, true, false), "{}", r.key);
            assert!(in_look(r, Override::Auto, true, true), "{}", r.key);
        }
        assert!(in_look(
            &crate::shaders::SOFT_PARTICLES,
            Override::Auto,
            true,
            false
        ));
    }

    #[test]
    fn rt_reflections_switch_off_leaves_screen_space_alone() {
        assert_eq!(rt_env_value("PH_RT_REFLECT", "1", Override::Auto), "1");
        assert_eq!(rt_env_value("PH_RT_REFLECT", "1", Override::On), "1");
        assert_eq!(
            rt_env_value("PH_RT_REFLECT", "1", Override::parse(Some("0"))),
            "0"
        );
        assert_eq!(
            rt_env_value("PH_RT_GI", "1", Override::parse(Some("0"))),
            "1"
        );
        assert!(FEATURES.iter().any(|f| f.key == "rt_reflections"));
    }

    #[test]
    fn rt_settings_leave_the_players_own_values() {
        // The runtime table keeps a value already there (overwrite false), as rt_defaults
        // relies on for PH_RT_GI=0.
        let k = b"PH_RT_TEST_DEFAULT_KEEPS";
        perihelion_runtime::env::set(k, Some(b"0"), true);
        perihelion_runtime::env::set(k, Some(b"1"), false);
        // SAFETY: the table hands out NUL-terminated values that live for the process.
        let v = unsafe { std::ffi::CStr::from_ptr(perihelion_runtime::env::get(k)) };
        assert_eq!(v.to_bytes(), b"0");
        assert!(RT_ENV.iter().any(|&(k, v)| k == "PH_RT_GI" && v == "1"));
        // Traced reflections ride with GI (the screen-space ones stay the fallback).
        assert!(
            RT_ENV
                .iter()
                .any(|&(k, v)| k == "PH_RT_REFLECT" && v == "1")
        );
    }

    #[test]
    fn classic_is_the_default_and_runs_nothing() {
        for t in ["", "classic", "Classic", "nonsense", "1"] {
            assert_eq!(Look::parse(t), Look::Classic, "{t:?}");
        }
        assert_eq!(Look::parse(" Remastered\n"), Look::Remastered);
        for own in [Override::Auto, Override::On, Override::Off] {
            for d in [false, true] {
                assert!(!decide(Look::Classic, own, d), "{own:?} {d}");
            }
        }
    }

    #[test]
    fn remastered_follows_each_effects_switch_then_its_default() {
        assert!(decide(Look::Remastered, Override::Auto, true));
        assert!(!decide(Look::Remastered, Override::Auto, false));
        assert!(decide(Look::Remastered, Override::On, false));
        assert!(!decide(Look::Remastered, Override::Off, true));
        assert_eq!(Override::parse(Some(" ON ")), Override::On);
        assert_eq!(Override::parse(Some("0")), Override::Off);
        assert_eq!(Override::parse(Some("auto")), Override::Auto);
        assert_eq!(Override::parse(None), Override::Auto);
        assert_eq!(env_name("rt_shadows"), "APH_REMASTER_RT_SHADOWS");
    }

    #[test]
    fn the_table_keys_are_unique_and_switchable() {
        let mut seen = std::collections::HashSet::new();
        for f in FEATURES {
            assert!(seen.insert(f.key), "{} twice", f.key);
            assert!(
                !f.key.is_empty()
                    && f.key
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                "{}: keys are [a-z0-9_]",
                f.key
            );
            assert!(!f.label.is_empty() && !f.help.is_empty(), "{}", f.key);
        }
    }

    #[test]
    fn battery_saver_turns_the_heavy_set_off_and_leaves_the_rest() {
        for k in BATTERY_SAVER_OFF {
            assert!(
                FEATURES.iter().any(|f| f.key == *k),
                "{k} is not a remaster effect"
            );
            assert_eq!(with_battery_saver(k, Override::On, true), Override::Off);
            assert_eq!(with_battery_saver(k, Override::On, false), Override::On);
        }
        // What is too costly for a hot device is too costly for a battery.
        for k in crate::thermal::SHED {
            assert!(BATTERY_SAVER_OFF.contains(k), "{k} stays on");
        }
        // One anti-aliasing stays: the cheap one.
        assert!(BATTERY_SAVER_OFF.contains(&crate::shaders::TAA.key));
        assert!(!BATTERY_SAVER_OFF.contains(&crate::shaders::FXAA.key));
        assert!(BATTERY_SAVER_OFF.contains(&crate::shaders::RT_SHADOWS.key));
        assert!(!rt_defaults_wanted(
            with_battery_saver("rt_shadows", Override::On, true),
            true
        ));
        assert_eq!(
            with_battery_saver("tonemap", Override::Auto, true),
            Override::Auto
        );
    }

    #[test]
    fn toggling_flips_and_sets() {
        set_look(Look::Classic, "test");
        assert_eq!(look(), Look::Classic);
        assert_eq!(aph_remaster_look(), 0);
        assert_eq!(toggle("test"), Look::Remastered);
        assert_eq!(aph_remaster_look(), 1);
        // Unknown keys are off whatever the look.
        assert_eq!(unsafe { aph_remaster_on(c"nothing".as_ptr()) }, 0);
        assert_eq!(toggle("test"), Look::Classic);
    }
}
