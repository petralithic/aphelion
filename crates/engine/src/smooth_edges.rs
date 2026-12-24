//! Smooth edges (`APH_SMOOTH_EDGES`, Settings > Graphics): anti-aliasing for the game's own look.
//!
//! The game has none of its own. FXAA and TAA live in the final pass's replacement
//! (crates/engine/shaders/post_final.hlsl), which is the game's own pass with every effect off
//! and runs before the HUD draws. The Remastered look has its own switches for them; this
//! setting turns one of the two on in Classic, and nothing else of the picture changes.

use crate::shaders::{FXAA, TAA};
use std::sync::OnceLock;

/// The setting's key.
pub const KEY: &str = "APH_SMOOTH_EDGES";

/// The setting's choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Edges {
    /// The game's picture as it is.
    #[default]
    Off,
    Fxaa,
    Taa,
}

impl Edges {
    /// The setting's text; anything unknown is off.
    #[must_use]
    pub fn parse(text: Option<&str>) -> Self {
        match text.map(|t| t.trim().to_ascii_lowercase()).as_deref() {
            Some("fxaa") => Self::Fxaa,
            Some("taa") => Self::Taa,
            _ => Self::Off,
        }
    }

    /// Whether the effect named `key` runs in the Classic look under this choice.
    #[must_use]
    pub fn runs(self, key: &str) -> bool {
        match self {
            Self::Off => false,
            Self::Fxaa => key == FXAA.key,
            Self::Taa => key == TAA.key,
        }
    }

    /// This choice while the scene is drawn at two samples a pixel (`msaa`, a switch of its own in
    /// the in-game menu): TAA steps aside. Its jitter and its depth copy are worked out for a scene
    /// target of the display's shape, and that one is twice as wide.
    #[must_use]
    pub const fn beside_msaa(self, msaa: bool) -> Self {
        match self {
            Self::Taa if msaa => Self::Off,
            e => e,
        }
    }
}

/// `saved` if the settings table (crates/settings) still offers it for [`KEY`]. Taking a choice
/// out of the table is all it takes to hide it: a value saved earlier then counts as off.
fn offered(saved: Option<&str>, choices: &[(&str, &str)]) -> Edges {
    let e = Edges::parse(saved);
    if choices.iter().any(|(v, _)| Edges::parse(Some(v)) == e) {
        e
    } else {
        Edges::Off
    }
}

/// The player's choice, read once: it takes effect when the game starts.
#[must_use]
pub fn chosen() -> Edges {
    static E: OnceLock<Edges> = OnceLock::new();
    *E.get_or_init(|| {
        let row = aphelion_settings::SETTINGS.iter().find(|s| s.key == KEY);
        offered(
            aphelion_settings::env(KEY).as_deref(),
            row.map_or(&[], |s| s.choices),
        )
    })
}

/// What runs this frame: [`chosen`], with the in-game menu's MSAA as it is now.
#[must_use]
pub fn now() -> Edges {
    chosen().beside_msaa(perihelion_runtime::rsx::msaa::active())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_choices_are_the_ones_the_engine_takes() {
        let s = aphelion_settings::SETTINGS
            .iter()
            .find(|s| s.key == KEY)
            .expect("the setting is in the table");
        assert_eq!(s.default, "off");
        // Off first, and every other choice a different effect the engine knows.
        let got: Vec<Edges> = s
            .choices
            .iter()
            .map(|(v, _)| Edges::parse(Some(v)))
            .collect();
        assert_eq!(got.first(), Some(&Edges::Off));
        assert!(got[1..].iter().all(|e| *e != Edges::Off));
        assert!((1..got.len()).all(|i| !got[..i].contains(&got[i])));
        assert_eq!(Edges::parse(None), Edges::Off);
        assert_eq!(Edges::parse(Some("8x")), Edges::Off);
    }

    /// Off is the game's own final pass by construction: no effect bit, so no key salt, and the
    /// hook hands back no program of ours. Every other program stays the game's under any choice.
    #[test]
    fn off_runs_the_games_own_programs_and_a_choice_replaces_only_the_final_pass() {
        use crate::shaders::{REPLACEMENTS, all_effects, effects_of, replacement, salt};
        const FINAL: u64 = 0xb096_1d4a_cc0a_003a;
        let bits = |e: Edges| {
            all_effects()
                .filter(|(_, f, _)| e.runs(f.key))
                .fold(0, |s, (b, _, _)| s | b)
        };
        assert_eq!((bits(Edges::Off), salt(0), effects_of(0)), (0, 0, 0));
        for r in REPLACEMENTS {
            assert!(replacement(r.hash, bits(Edges::Off)).is_none());
            for e in [Edges::Fxaa, Edges::Taa] {
                let ours = replacement(r.hash, bits(e)).is_some();
                assert_eq!(ours, r.hash == FINAL, "{:016x} {e:?}", r.hash);
            }
        }
    }

    #[test]
    fn taa_steps_aside_while_msaa_is_on() {
        assert_eq!(Edges::Taa.beside_msaa(true), Edges::Off);
        assert_eq!(Edges::Taa.beside_msaa(false), Edges::Taa);
        for e in [Edges::Off, Edges::Fxaa] {
            assert_eq!(e.beside_msaa(true), e);
        }
    }

    #[test]
    fn a_choice_taken_out_of_the_table_counts_as_off() {
        let all = [("off", ""), ("fxaa", ""), ("taa", "")];
        assert_eq!(offered(Some("taa"), &all), Edges::Taa);
        assert_eq!(offered(Some("taa"), &all[..2]), Edges::Off);
        assert_eq!(offered(Some("fxaa"), &all[..2]), Edges::Fxaa);
        assert_eq!(offered(None, &all), Edges::Off);
        assert_eq!(offered(Some("taa"), &[]), Edges::Off);
    }

    #[test]
    fn classic_gets_the_chosen_effect_and_no_other() {
        for (e, want) in [
            (Edges::Off, None),
            (Edges::Fxaa, Some("fxaa")),
            (Edges::Taa, Some("taa")),
        ] {
            let on: Vec<&str> = crate::remaster::FEATURES
                .iter()
                .map(|f| f.key)
                .filter(|k| e.runs(k))
                .collect();
            assert_eq!(on, want.into_iter().collect::<Vec<_>>());
        }
    }
}
