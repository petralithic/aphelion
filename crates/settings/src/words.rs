//! The in-game menu in the game's other languages.
//!
//! `words/<code>.tsv` has a line for each text: the English, a tab and the translation. `{}` is
//! where the menu fills something in. The menu looks each text up as it shows it (Perihelion's
//! `host_ui::words`), and what isn't here stays English; the test below fails for a row of
//! [`crate::menu`] with no words.

use std::collections::HashMap;
use std::sync::LazyLock;

type Words = HashMap<&'static str, &'static str>;

fn read(tsv: &'static str) -> Words {
    tsv.lines().filter_map(|l| l.split_once('\t')).collect()
}

/// A lookup from the English to one language.
pub type Lookup = fn(&str) -> Option<&'static str>;

macro_rules! languages {
    ($($lang:ident $file:literal),* $(,)?) => {
        $(fn $lang(s: &str) -> Option<&'static str> {
            static WORDS: LazyLock<Words> = LazyLock::new(|| read(include_str!($file)));
            WORDS.get(s).copied()
        })*

        /// The lookup for a language's code; `None` for English and the ones the game hasn't.
        #[must_use]
        pub fn lookup(code: &str) -> Option<Lookup> {
            match code {
                $(stringify!($lang) => Some($lang),)*
                _ => None,
            }
        }

        #[cfg(test)]
        const ALL: &[(&str, &str)] = &[$((stringify!($lang), include_str!($file)),)*];
    };
}

languages!(
    fr "words/fr.tsv",
    es "words/es.tsv",
    de "words/de.tsv",
    it "words/it.tsv",
    nl "words/nl.tsv",
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::{Does, in_build};

    /// The rows' texts that need words: not numbers, sizes, buttons or a language's own name.
    fn texts() -> Vec<&'static str> {
        let same = |s: &str| {
            !s.chars().any(char::is_alphabetic) || s.split(" x ").all(|n| n.parse::<u32>().is_ok())
        };
        let mut all = Vec::new();
        for r in in_build() {
            all.extend([r.page, r.sub, r.label, r.help]);
            if let Does::Rows(name) = r.does {
                all.push(name);
            }
            if r.key != "APH_LANGUAGE" {
                all.extend(r.choices.iter().map(|c| c.1));
            }
        }
        all.push("Your system's");
        all.retain(|s| !same(s) && !["R1", "R2", "DualSense", "VSync"].contains(s));
        all
    }

    #[test]
    fn every_row_has_words_in_every_language() {
        for (code, tsv) in ALL {
            let words = read(tsv);
            let missing: Vec<_> = texts()
                .into_iter()
                .filter(|s| !words.contains_key(s))
                .collect();
            assert!(missing.is_empty(), "{code}: {missing:#?}");
        }
    }

    #[test]
    fn words_are_whole_and_the_menu_has_their_letters() {
        let places = |s: &str| s.matches("{}").count();
        let english = |tsv: &'static str| tsv.lines().map(|l| l.split('\t').next());
        for (code, tsv) in ALL {
            assert!(english(tsv).eq(english(ALL[0].1)), "{code}: other lines");
            for l in tsv.lines() {
                let (en, w) = l.split_once('\t').expect(l);
                assert!(
                    !w.is_empty() && w.trim() == w && !w.contains('\t'),
                    "{code}: {l}"
                );
                assert_eq!(places(en), places(w), "{code}: {l}");
                let has = |c: char| matches!(c, ' '..='~' | '\u{a1}'..='\u{ff}');
                assert!(w.chars().all(has), "{code}: {l}");
            }
        }
    }

    /// The tip about an uneven frame rate shows each of these on one line of its box, which cuts
    /// a longer one off.
    #[test]
    fn the_frame_rate_tip_fits_its_box() {
        const FITS: usize = 63;
        let tip = [
            "Even frame pacing, in Settings under Advanced, can even it out.",
            "It can lower the frame rate when the GPU is busy.",
        ];
        for (code, tsv) in ALL {
            let words = read(tsv);
            for line in tip {
                let w = words[line];
                let n = w.chars().count();
                assert!(n <= FITS && line.len() <= FITS, "{code}: {n} letters: {w}");
            }
        }
    }
}
