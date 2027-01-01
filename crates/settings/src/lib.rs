//! Every launcher setting in one table, for both launchers: the desktop launcher
//! (`crates/launcher-gui`, macOS, Windows and Linux) reads [`SETTINGS`] directly, and the
//! Android launcher (`LauncherActivity.kt`) reads `SettingsTable.kt`, generated from it. Edit
//! `table.rs`, then `cargo run -p aphelion-settings --bin gen-settings`; the tests fail while the
//! Kotlin file is out of date, while a launcher defines a setting of its own, or while a setting
//! is on one platform without saying why.

pub mod menu;
pub mod suits;
mod table;
pub mod words;
pub use table::SETTINGS;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Which launchers show a setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Only {
    Both,
    /// The desktop launcher (Windows and macOS) only.
    Desktop,
    Android,
}

#[derive(Debug)]
pub struct Setting {
    pub key: &'static str,
    /// The section (desktop) or tab (Android) it shows under.
    pub group: &'static str,
    pub label: &'static str,
    pub default: &'static str,
    /// The macOS default, where it differs from Windows and Android.
    pub default_macos: Option<&'static str>,
    /// What it does (shown on Android).
    pub help: &'static str,
    /// (value, label); empty for a free value.
    pub choices: &'static [(&'static str, &'static str)],
    pub only: Only,
    /// Why a setting is on one platform only.
    pub why: &'static str,
}

/// The groups, in the order they show.
pub const GROUPS: &[&str] = &[
    "Display",
    "Graphics",
    "Performance",
    "Audio",
    "Memory",
    "Controls",
    "DualSense",
    "Gameplay",
    "Dual screen",
    "Updates",
];

/// The public release hides the features that aren't finished or verified yet.
///
/// Their rows leave every launcher (desktop, Android) and the in-game menu, and the game reads them as unset (their
/// defaults) whatever an old settings.txt says. `false` brings them all back (1.1). Perihelion's
/// `perihelion_runtime::release` holds the runtime's side of the same list.
pub const HIDE_UNFINISHED: bool = true;

/// The settings [`HIDE_UNFINISHED`] hides, with why. Every `APH_REMASTER_*` switch goes too
/// ([`HIDDEN_PREFIXES`]).
pub const HIDDEN_IN_RELEASE: &[(&str, &str)] = &[
    ("APH_LOOK", "Remastered look: not finished (1.1)"),
    (
        "APH_HDR",
        "HDR output: draft, never checked on an HDR display",
    ),
    ("APH_HDR_PAPER_WHITE", "HDR output: draft"),
    ("APH_HDR_PEAK", "HDR output: draft"),
    ("APH_COLL_FIBER", "labelled experimental"),
    (
        "APH_UPSCALER",
        "the makers' upscalers: the game's Perihelion can't use them yet",
    ),
    (
        "APH_SKIP_CLANK",
        "a replay and testing aid (the in-game row says testing)",
    ),
    ("APH_SPRINT", "nothing calls the engine's sprint yet"),
    ("APH_SPRINT_MODE", "nothing calls the engine's sprint yet"),
];

/// Key prefixes [`HIDE_UNFINISHED`] hides: each Remastered effect's own switch.
pub const HIDDEN_PREFIXES: &[&str] = &["APH_REMASTER_"];

/// Whether setting `key` is hidden in this release ([`HIDE_UNFINISHED`]).
#[must_use]
pub fn hidden(key: &str) -> bool {
    HIDE_UNFINISHED
        && (HIDDEN_IN_RELEASE.iter().any(|(k, _)| *k == key)
            || HIDDEN_PREFIXES.iter().any(|p| key.starts_with(p)))
}

/// The settings the launchers show: [`SETTINGS`] without the [`hidden`] ones.
pub fn shown() -> impl Iterator<Item = &'static Setting> {
    SETTINGS.iter().filter(|s| !hidden(s.key))
}

/// The settings every game reads: the runtime's, and the parts of the engine all games share.
///
/// Every other setting is A Crack in Time's alone. A new setting is too until it is added here, so
/// forgetting one hides a row and never shows a dead one.
pub const SHARED: &[&str] = &[
    "APH_PRESENT_MODE",
    "APH_REFRESH",
    "APH_FPS",
    "APH_DISPLAY_MODE",
    "APH_WINDOW_SIZE",
    "APH_MONITOR",
    "APH_BEST_MODE",
    "APH_RES_SCALE",
    "APH_UPSCALE",
    "APH_SHARPNESS",
    "APH_HDR",
    "APH_HDR_PAPER_WHITE",
    "APH_HDR_PEAK",
    "APH_TEX_QUALITY",
    "APH_ANISO",
    "APH_TRILINEAR",
    "APH_SHADOW_RES",
    "APH_SHADOW_MB",
    "APH_PRESENT_PACE",
    "APH_CPU_MODE",
    "APH_GPU_SUBMIT_DRAWS",
    "APH_FPS_CAP",
    "APH_GAME_BUILD",
    "RSX_ENG_TEX_MB",
    "RSX_ENG_RT_MB",
    "RSX_ENG_Z_MB",
    "APH_DS_SWAP",
    "APH_DS_RUMBLE",
    "APH_KBM",
    "APH_TRACKPAD",
    "APH_MOUSE_SENS",
    "APH_MOUSE_INVERT_Y",
    "APH_TOUCH",
    "APH_TOUCH_FIRE",
    "APH_TOUCH_LSTICK",
    "APH_TOUCH_RSTICK",
    "APH_TOUCH_DPAD",
    "APH_TOUCH_SHOULDERS",
    "APH_TOUCH_TRIGGERS_TOP",
    "APH_TOUCH_CLICKS",
    "APH_TOUCH_MENU",
    "APH_TOUCH_INSET",
    "APH_TOUCH_RAISE",
    "APH_TOUCH_SIZE",
    "APH_TOUCH_OPACITY",
    "APH_TOUCH_CAM_SENS",
    "APH_SWAP_SHOULDERS",
    "APH_AIM_MODE",
    "APH_L1_MODE",
    "APH_R1_MODE",
    "APH_R2_MODE",
];

/// Whether every game reads setting `key` ([`SHARED`]).
#[must_use]
pub fn shared(key: &str) -> bool {
    SHARED.contains(&key)
}

/// The settings the launchers keep, in the order they show: what has to be right before the game
/// has a picture. Every other setting is in the game's own Settings menu.
pub const IN_LAUNCHER: &[&str] = &["APH_MONITOR", "APH_DISPLAY_MODE"];

/// The settings a launcher shows, `android` or desktop. The other keys in a player's
/// settings.txt are the game's: a launcher leaves them as they are.
pub fn in_launcher(android: bool) -> impl Iterator<Item = &'static Setting> {
    let other = if android {
        Only::Desktop
    } else {
        Only::Android
    };
    IN_LAUNCHER
        .iter()
        .filter_map(|k| shown().find(|s| s.key == *k))
        .filter(move |s| s.only != other)
}

/// A saved value as the game takes it: `None` (the default) for a [`hidden`] setting.
#[must_use]
pub fn release_value<'a>(key: &str, saved: Option<&'a str>) -> Option<&'a str> {
    if hidden(key) { None } else { saved }
}

/// Setting `key` from the environment (where the launchers put settings.txt), or `None` when it
/// is unset or [`hidden`]: the one way the engine reads a setting that can be hidden.
#[must_use]
pub fn env(key: &str) -> Option<String> {
    if hidden(key) {
        None
    } else {
        std::env::var(key).ok()
    }
}

/// Battery saver's power preset (`APH_BATTERY_SAVER=1`).
///
/// What the engine sets over the player's own values as it starts, whichever launcher or restart
/// started it: even pacing (the GPU idles between frames instead of drawing ahead), the PS3's own resolution with plain upscaling and 1x
/// shadows, resting SPU workers, and one thread each for shader keys and pipeline prewarm. The
/// remaster effects it turns off are `remaster::BATTERY_SAVER_OFF`. The frame rate is the
/// player's own: [`saver_cap`].
pub const BATTERY_SAVER: &[(&str, &str)] = &[
    ("APH_PRESENT_PACE", "1"),
    ("APH_RES_SCALE", "1"),
    ("APH_SMOOTH_EDGES", "off"),
    ("APH_UPSCALE", "bilinear"),
    ("APH_SHADOW_RES", "1"),
    ("APH_CPU_MODE", "efficient"),
    ("RSX_SHADER_KEYS_THREADS", "1"),
    ("RSX_PIPELINE_PREWARM_THREADS", "1"),
];

/// The frame rate (`APH_FPS_CAP`'s text) with Battery saver on: the one the player `chose`, and
/// Automatic for none (No limit is none).
#[must_use]
pub fn saver_cap(chose: &str) -> &str {
    let t = chose.trim();
    let none = ["", "0", "unlocked", "off"];
    if none.iter().any(|n| t.eq_ignore_ascii_case(n)) {
        "auto"
    } else {
        t
    }
}

/// Whether a saved `APH_BATTERY_SAVER` value turns Battery saver on.
#[must_use]
pub fn battery_saver_on(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// The repository root.
#[must_use]
pub fn root() -> PathBuf {
    // Read when it runs (cargo sets it), not built in: env! would put the build folder, and with
    // it the builder's name, into every program that links this crate.
    let here = std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| "crates/settings".into());
    Path::new(&here).join("../..")
}

pub const KOTLIN_PATH: &str =
    "games/acit/android/app/src/main/kotlin/dev/aphelion/acit/SettingsTable.kt";

fn kt_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '$' => o.push_str("\\$"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// The Android launcher's table (`SettingsTable.SETTINGS`).
#[must_use]
pub fn kotlin() -> String {
    let mut o = String::from(
        "// Generated from crates/settings/src/table.rs by `cargo run -p aphelion-settings --bin gen-settings`.\n\
         // Do not edit: the settings tests fail when this file and the table differ.\n\
         package dev.aphelion.acit\n\n\
         object SettingsTable {\n    val SETTINGS = arrayOf(\n",
    );
    for s in shown().filter(|s| s.only != Only::Desktop) {
        let mut args = vec![
            kt_str(s.group),
            kt_str(s.key),
            kt_str(s.label),
            kt_str(s.default),
            kt_str(s.help),
        ];
        args.extend(s.choices.iter().map(|(v, l)| kt_str(&format!("{v}={l}"))));
        let _ = writeln!(o, "        LauncherActivity.Def({}),", args.join(", "));
    }
    o.push_str("    )\n\n    /** Settings hidden in this release (crates/settings HIDDEN_IN_RELEASE): no row, read as unset. */\n    val HIDDEN: Set<String> = setOf(\n");
    for (k, _) in HIDDEN_IN_RELEASE.iter().filter(|_| HIDE_UNFINISHED) {
        let _ = writeln!(o, "        {},", kt_str(k));
    }
    o.push_str("    )\n\n    /** The settings the launcher shows, in order (crates/settings IN_LAUNCHER); the rest are in the game's menu. */\n    val IN_LAUNCHER: List<String> = listOf(\n");
    for s in in_launcher(true) {
        let _ = writeln!(o, "        {},", kt_str(s.key));
    }
    o.push_str("    )\n\n    /** The settings every game reads (crates/settings SHARED); the others are A Crack in Time's alone. */\n    val SHARED: Set<String> = setOf(\n");
    for s in shown().filter(|s| s.only != Only::Desktop && shared(s.key)) {
        let _ = writeln!(o, "        {},", kt_str(s.key));
    }
    o.push_str("    )\n    val HIDDEN_PREFIXES: Array<String> = arrayOf(\n");
    for p in HIDDEN_PREFIXES.iter().filter(|_| HIDE_UNFINISHED) {
        let _ = writeln!(o, "        {},", kt_str(p));
    }
    o.push_str(
        "    )\n\n    fun hidden(key: String): Boolean = key in HIDDEN || HIDDEN_PREFIXES.any { key.startsWith(it) }\n}\n",
    );
    o
}

#[cfg(test)]
mod tests {
    use super::{
        BATTERY_SAVER, GROUPS, HIDDEN_IN_RELEASE, HIDE_UNFINISHED, IN_LAUNCHER, KOTLIN_PATH, Only,
        SETTINGS, SHARED, battery_saver_on, hidden, in_launcher, kotlin, release_value, root,
        shown,
    };
    use std::collections::HashSet;
    use std::fs;

    const GUI_SETTINGS: &str = "crates/launcher-gui/src/app/settings_ui.rs";

    #[test]
    fn generated_files_match_the_table() {
        // Git may check the file out with Windows line endings.
        let have = fs::read_to_string(root().join(KOTLIN_PATH))
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert!(
            have == kotlin(),
            "{KOTLIN_PATH} is out of date: run `cargo run -p aphelion-settings --bin gen-settings`"
        );
    }

    /// Battery saver is off by default on both, and its preset sets only real choices of
    /// table settings (or the shader thread counts, which have no setting).
    #[test]
    fn battery_saver_is_off_by_default_and_sets_real_choices() {
        let s = SETTINGS
            .iter()
            .find(|s| s.key == "APH_BATTERY_SAVER")
            .unwrap();
        assert_eq!((s.default, s.only), ("0", Only::Both));
        assert!(!battery_saver_on(Some(s.default)) && battery_saver_on(Some("1")));
        for (k, v) in BATTERY_SAVER {
            match SETTINGS.iter().find(|s| s.key == *k) {
                Some(s) => assert!(s.choices.iter().any(|(c, _)| c == v), "{k}={v}"),
                None => assert!(k.starts_with("RSX_") && k.ends_with("_THREADS"), "{k}"),
            }
        }
    }

    /// Each choice of the menu's row for heat is told apart from the others.
    #[test]
    fn the_heat_row_tells_its_choices_apart() {
        let row = crate::menu::MENU.iter().find(|r| r.key == "heat").unwrap();
        let shown = |have: &[(&str, &str)]| {
            let is = |(k, v): &(&str, &str)| have.iter().any(|h| h == &(*k, *v));
            row.bundle.iter().find(|b| b.1.iter().all(is)).map(|b| b.0)
        };
        let of = |saver, cap| {
            shown(&[
                ("APH_BATTERY_SAVER", saver),
                ("APH_FPS_CAP", cap),
                ("APH_CPU_MODE", "efficient"),
            ])
        };
        assert_eq!(of("0", "unlocked"), Some("full"));
        assert_eq!(of("0", "auto"), Some("cool"));
        assert_eq!(of("1", "40"), Some("cooler"));
        assert_eq!(of("1", "30"), Some("coolest"));
        // Battery saver from before the steps, with no rate of its own: Automatic, as it was.
        assert_eq!(of("1", "unlocked"), None);
        assert_eq!(super::saver_cap("unlocked"), "auto");
        assert_eq!(super::saver_cap(""), "auto");
        assert_eq!(super::saver_cap("40"), "40");
        assert_eq!(super::saver_cap("display"), "display");
        assert_eq!(of("0", "120"), None);
    }

    /// Ray-traced lighting: opt-in (`0` default, `1` on) while round 6.11's black ray-traced
    /// Remastered captures are open.
    /// Battery saver turns it off in the engine (`remaster::BATTERY_SAVER_OFF`).
    #[test]
    fn ray_traced_lighting_is_opt_in() {
        let s = SETTINGS
            .iter()
            .find(|s| s.key == "APH_REMASTER_RT_SHADOWS")
            .expect("the ray-traced lighting setting");
        assert_eq!((s.default, s.only, s.group), ("0", Only::Both, "Graphics"));
        let values: Vec<&str> = s.choices.iter().map(|c| c.0).collect();
        assert_eq!(values, ["0", "1"]);
    }

    /// `DualSense` Plus gates every `APH_DS_*` extra but Rumble. Android's launcher lists it from
    /// this table; the desktop launcher keeps only what the game needs before it has a picture, so
    /// there it is the in-game menu's row (`menu::MENU`, Controls, `DualSense`), on every platform.
    #[test]
    fn dualsense_plus_has_a_switch_on_every_platform() {
        let s = SETTINGS
            .iter()
            .find(|s| s.key == "APH_DUALSENSE_PLUS")
            .expect("the DualSense Plus switch");
        assert!(s.only == Only::Android && s.default == "0");
        assert!(s.why.contains("in-game menu"));
        assert!(!hidden(s.key), "felt on a controller (owner, 2026-12-23)");
        assert!(s.help.contains("Settings menu (Controls)"));
        for d in SETTINGS.iter().filter(|d| d.key.starts_with("APH_DS_")) {
            assert!(
                d.only == Only::Both && (d.group == "DualSense" || d.group == "Controls"),
                "{}: the extras DualSense Plus turns on list on both launchers",
                d.key
            );
        }
    }

    /// The release's hidden settings: each named key is in the table, none reaches a launcher's
    /// list, and the game reads each as unset, so its default (all off) is what plays.
    #[test]
    fn hidden_settings_leave_every_list_and_read_as_their_defaults() {
        if !HIDE_UNFINISHED {
            return;
        }
        let kt = kotlin();
        for (k, why) in HIDDEN_IN_RELEASE {
            assert!(!why.is_empty(), "{k}: say why it is hidden");
            let s = SETTINGS
                .iter()
                .find(|s| s.key == *k)
                .unwrap_or_else(|| panic!("{k} left the table"));
            assert!(hidden(k) && !shown().any(|s| s.key == *k), "{k}");
            assert!(
                !kt.contains(&format!("Def(\"{}\", \"{k}\"", s.group)),
                "{k} in SettingsTable.kt"
            );
            assert_eq!(release_value(k, Some("1")), None, "{k}");
        }
        assert!(hidden("APH_REMASTER_RT_SHADOWS") && hidden("APH_REMASTER_VECTOR_HUD"));
        assert!(!hidden("APH_DS_SWAP") && !hidden("APH_DS_RUMBLE") && !hidden("APH_FPS"));
        assert_eq!(release_value("APH_FPS", Some("1")), Some("1"));
        for (k, def) in [("APH_LOOK", "classic"), ("APH_HDR", "off")] {
            assert_eq!(
                SETTINGS.iter().find(|s| s.key == k).map(|s| s.default),
                Some(def),
                "{k}"
            );
        }
    }

    /// The other games' settings are all in the table, each once.
    #[test]
    fn the_shared_settings_are_in_the_table() {
        let mut seen = HashSet::new();
        for k in SHARED {
            assert!(SETTINGS.iter().any(|s| s.key == *k), "{k} isn't a setting");
            assert!(seen.insert(k), "{k} twice");
        }
    }

    /// What the launchers keep: each a shown setting, and a phone has no window to choose.
    #[test]
    fn the_launchers_keep_what_comes_before_the_picture() {
        let keys = |android| in_launcher(android).map(|s| s.key).collect::<Vec<_>>();
        assert_eq!(keys(false), IN_LAUNCHER);
        assert_eq!(keys(true), ["APH_MONITOR"]);
    }

    #[test]
    fn a_setting_on_one_platform_says_why() {
        let mut keys = HashSet::new();
        for s in SETTINGS {
            assert!(keys.insert(s.key), "{} twice", s.key);
            match s.only {
                Only::Both => {
                    assert!(s.why.is_empty(), "{} is on both: no reason needed", s.key);
                    assert!(
                        !s.help.is_empty(),
                        "{} shows on Android: it needs help text",
                        s.key
                    );
                }
                Only::Desktop | Only::Android => {
                    assert!(!s.why.is_empty(), "{} is on one platform: say why", s.key);
                }
            }
            assert!(
                s.choices.is_empty() || s.choices.iter().any(|c| c.0 == s.default),
                "{}: the default is not a choice",
                s.key
            );
        }
    }

    #[test]
    fn groups_are_known_and_in_order() {
        let at: Vec<usize> = SETTINGS
            .iter()
            .map(|s| {
                GROUPS
                    .iter()
                    .position(|g| *g == s.group)
                    .unwrap_or_else(|| panic!("{}: group {}", s.key, s.group))
            })
            .collect();
        assert!(
            at.windows(2).all(|w| w[0] <= w[1]),
            "settings of one group must be together"
        );
    }

    #[test]
    fn hold_or_toggle_covers_every_shoulder_button_on_both() {
        for k in ["APH_AIM_MODE", "APH_L1_MODE", "APH_R1_MODE", "APH_R2_MODE"] {
            let s = SETTINGS
                .iter()
                .find(|s| s.key == k)
                .unwrap_or_else(|| panic!("{k} missing"));
            assert_eq!(
                (s.only, s.group, s.default),
                (Only::Both, "Controls", "hold")
            );
        }
    }

    #[test]
    fn display_monitor_and_best_mode_are_on_both_platforms() {
        for (k, def) in [("APH_MONITOR", ""), ("APH_BEST_MODE", "0")] {
            let s = SETTINGS
                .iter()
                .find(|s| s.key == k)
                .unwrap_or_else(|| panic!("{k} missing"));
            assert_eq!((s.only, s.group, s.default), (Only::Both, "Display", def));
        }
    }

    /// Neither launcher defines settings of its own beside the generated table.
    #[test]
    fn the_launchers_read_only_the_table() {
        let app = fs::read_to_string(root().join(GUI_SETTINGS)).unwrap();
        assert!(
            app.contains("aphelion_settings::shown()"),
            "the desktop launcher reads the table"
        );
        for f in fs::read_dir(root().join("crates/launcher-gui/src/app"))
            .unwrap()
            .flatten()
        {
            let text = fs::read_to_string(f.path()).unwrap();
            assert!(
                !text.contains("Setting {"),
                "{} has settings of its own",
                f.path().display()
            );
        }
        let kt = root().join("games/acit/android/app/src/main/kotlin/dev/aphelion/acit");
        for f in fs::read_dir(&kt).unwrap().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if name == "SettingsTable.kt"
                || f.path()
                    .extension()
                    .is_none_or(|e| !e.eq_ignore_ascii_case("kt"))
            {
                continue;
            }
            let src = fs::read_to_string(f.path()).unwrap();
            assert!(
                !src.contains("Def(\""),
                "{name} defines a setting outside SettingsTable.kt"
            );
        }
    }
}

#[cfg(test)]
mod controls_page {
    use super::{Only, SETTINGS, root};

    /// Android's Controls page lists its rows by name: every Controls setting must be on it.
    #[test]
    fn the_android_controls_page_shows_every_controls_setting() {
        let page = std::fs::read_to_string(
            root()
                .join("games/acit/android/app/src/main/kotlin/dev/aphelion/acit/ControlsScreen.kt"),
        )
        .unwrap();
        for s in SETTINGS
            .iter()
            .filter(|s| s.group == "Controls" && s.only != Only::Desktop)
        {
            assert!(
                page.contains(&format!("\"{}\"", s.key)),
                "{} is not on the Controls page",
                s.key
            );
        }
    }
}
