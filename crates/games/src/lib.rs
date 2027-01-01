//! What every launcher needs to know about each game, written once: its discs, the version it
//! plays, the program it is built from, its levels, and the names of its folders and saves.
//!
//! Data only. The checks that use it are in `aphelion-game-files`, and what the translator
//! needs is in the game's own folder (`games/<id>`).
//!
//! The phone launchers read copies of it in their own language ([`tables`]): after a change,
//! run `cargo run -p aphelion-games --bin gen-games`. The tests fail while they are out of date.

mod levels;
pub mod tables;

pub use levels::ACIT_LEVELS;

/// How far a game is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    /// No launcher offers it.
    Hidden,
    /// Offered, and marked as early.
    Early,
    Ready,
}

/// One disc a game is built from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Disc {
    /// `PARAM.SFO`'s `TITLE_ID`, also printed on the disc.
    pub title_id: &'static str,
    pub region: &'static str,
    /// SHA-256 of the disc's own program, opened (`EBOOT.elf`).
    pub program_sha256: &'static str,
}

/// An update a game needs on top of its disc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Update {
    pub title_id: &'static str,
    /// `PARAM.SFO`'s `APP_VER`.
    pub app_ver: &'static str,
    /// Where the PS3 installs it, under `dev_hdd0`.
    pub install_dir: &'static str,
    /// The size of Sony's `.pkg`.
    pub package_size: u64,
}

/// A level folder and, for the disc's levels, the disc copy's size and SHA-256.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    /// As the disc spells it. Compare without case: some copies change it.
    pub name: &'static str,
    /// Of its `level_cached.psarc`.
    pub disc: Option<(u64, &'static str)>,
}

/// Which of the settings (`aphelion-settings`) a game has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settings {
    All,
    /// The ones every game reads (`aphelion_settings::SHARED`).
    Shared,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Game {
    /// Never changes: folders and commands use it.
    pub id: &'static str,
    pub name: &'static str,
    pub full_name: &'static str,
    /// The first one is the one its name on screen and its builds come from.
    pub discs: &'static [Disc],
    /// The update it plays, or `None` when it plays the disc as it is.
    pub update: Option<Update>,
    /// SHA-256 of the program its builds are made from: the update's, else the disc's.
    pub program_sha256: &'static str,
    pub levels: &'static [Level],
    /// Whether it needs the PS3's own `libsre.prx`.
    pub system_library: bool,
    /// Its folder in the launcher's. A Crack in Time's is empty: it lives in the launcher's
    /// folder itself, where players already have it.
    pub folder: &'static str,
    /// What its save folders' names start with.
    pub save_ids: &'static [&'static str],
    /// Its program's name in a build, without `.exe`.
    pub exe: &'static str,
    /// The room its disc's files take.
    pub disc_bytes: u64,
    pub settings: Settings,
    pub readiness: Readiness,
}

impl Game {
    /// Its disc's title id.
    #[must_use]
    pub const fn title_id(&self) -> &'static str {
        self.discs[0].title_id
    }
}

/// A Crack in Time's update 1.20.
pub const ACIT_UPDATE: Update = Update {
    title_id: "BCUS98124",
    app_ver: "01.20",
    install_dir: "game/BCUS98124",
    package_size: 14_615_824,
};

pub const ACIT: Game = Game {
    id: "acit",
    name: "A Crack in Time",
    full_name: "Ratchet & Clank Future: A Crack in Time",
    discs: &[Disc {
        title_id: "BCUS98124",
        region: "USA",
        program_sha256: "406bded328d9dbdfa9684ed392554ca34c76f4ed95aa21685f622d3ab2b04592",
    }],
    update: Some(ACIT_UPDATE),
    program_sha256: "dd304912f85cb9afc344f4a0d4e071d05a08b2af8de216d458b26060417549ad",
    levels: &ACIT_LEVELS,
    system_library: true,
    folder: "",
    save_ids: &["BCUS98124", "BCES00511"],
    exe: "ACIT",
    disc_bytes: 25_000_000_000,
    settings: Settings::All,
    readiness: Readiness::Ready,
};

pub const NEXUS: Game = Game {
    id: "nexus",
    name: "Into the Nexus",
    full_name: "Ratchet & Clank: Into the Nexus",
    discs: &[Disc {
        title_id: "BCUS99245",
        region: "USA",
        program_sha256: "ca1a1a293d211095fc834eaaa10cd5fa9248b0e0328919fdeadeed1675c52c3f",
    }],
    // Sony has 1.01 for it. Its builds are made from the disc's 1.00.
    update: None,
    program_sha256: "ca1a1a293d211095fc834eaaa10cd5fa9248b0e0328919fdeadeed1675c52c3f",
    levels: &levels::NEXUS_LEVELS,
    system_library: false,
    folder: "nexus",
    // The disc's game saves under the download's id.
    save_ids: &["BCUS99245", "NPUA80908"],
    exe: "NEXUS",
    disc_bytes: 8_900_000_000,
    settings: Settings::Shared,
    readiness: Readiness::Early,
};

pub const TOD: Game = Game {
    id: "tod",
    name: "Tools of Destruction",
    full_name: "Ratchet & Clank Future: Tools of Destruction",
    discs: &[Disc {
        title_id: "BCUS98127",
        region: "USA",
        program_sha256: "0ee9a8414c8fc182bc19fa2a523e6d050d0be76138b3733ae515798d77d2468c",
    }],
    update: None,
    program_sha256: "0ee9a8414c8fc182bc19fa2a523e6d050d0be76138b3733ae515798d77d2468c",
    levels: &levels::TOD_LEVELS,
    system_library: false,
    folder: "tod",
    save_ids: &["BCUS98127"],
    exe: "TOD",
    disc_bytes: 23_000_000_000,
    settings: Settings::Shared,
    readiness: Readiness::Early,
};

pub const QFB: Game = Game {
    id: "qfb",
    name: "Quest for Booty",
    full_name: "Ratchet & Clank: Quest for Booty",
    discs: &[Disc {
        title_id: "BCES00301",
        region: "Europe",
        program_sha256: "4d35a01d5154d2ca301b813bf293965f96e44e0f964a67a0496b0256c1bf04f1",
    }],
    update: None,
    program_sha256: "4d35a01d5154d2ca301b813bf293965f96e44e0f964a67a0496b0256c1bf04f1",
    levels: &levels::QFB_LEVELS,
    system_library: false,
    folder: "qfb",
    save_ids: &["BCES00301"],
    exe: "QFB",
    disc_bytes: 4_900_000_000,
    settings: Settings::Shared,
    readiness: Readiness::Early,
};

/// Every game, in the order the launchers list them.
pub static GAMES: [Game; 4] = [ACIT, NEXUS, TOD, QFB];

#[must_use]
pub fn by_id(id: &str) -> Option<&'static Game> {
    GAMES.iter().find(|g| g.id == id)
}

/// The game built from the disc `title_id`.
#[must_use]
pub fn by_title_id(title_id: &str) -> Option<&'static Game> {
    GAMES
        .iter()
        .find(|g| g.discs.iter().any(|d| d.title_id == title_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_sha256(s: &str) -> bool {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    /// Players' folders hang on these. A change here loses their game, settings and saves.
    #[test]
    fn ids_and_folders_never_change() {
        let now: Vec<_> = GAMES.iter().map(|g| (g.id, g.folder)).collect();
        assert_eq!(
            now,
            [
                ("acit", ""),
                ("nexus", "nexus"),
                ("tod", "tod"),
                ("qfb", "qfb")
            ]
        );
    }

    #[test]
    fn no_two_games_share_a_disc_a_save_name_or_a_program() {
        for (i, a) in GAMES.iter().enumerate() {
            for b in &GAMES[i + 1..] {
                assert!(a.discs.iter().all(|d| by_title_id(d.title_id) == Some(a)));
                assert!(a.save_ids.iter().all(|s| !b.save_ids.contains(s)));
                assert_ne!(a.program_sha256, b.program_sha256);
                assert_ne!(a.exe, b.exe);
            }
        }
        assert!(by_title_id("BCES00511").is_none() && by_id("").is_none());
    }

    #[test]
    fn every_entry_is_whole() {
        for g in &GAMES {
            assert_eq!(by_id(g.id), Some(g));
            assert!(is_sha256(g.program_sha256), "{}", g.id);
            assert!(g.discs.iter().all(|d| is_sha256(d.program_sha256)));
            match g.update {
                Some(u) => {
                    assert_eq!(u.title_id, g.title_id());
                    assert_eq!(u.install_dir, format!("game/{}", u.title_id));
                }
                None => assert_eq!(g.program_sha256, g.discs[0].program_sha256),
            }
            for (i, l) in g.levels.iter().enumerate() {
                let (size, sha256) = l.disc.expect("the disc's copy");
                assert!(size > 1 << 20 && is_sha256(sha256), "{} {}", g.id, l.name);
                assert!(g.levels[i + 1..].iter().all(|m| m.name != l.name));
            }
        }
        assert_eq!(GAMES.each_ref().map(|g| g.levels.len()), [22, 8, 20, 5]);
    }

    /// The translator's own list of versions agrees.
    #[test]
    fn acit_is_what_its_builds_are_made_from() {
        let profiles = include_str!("../../../games/acit/versions/profiles.json");
        assert!(profiles.contains(ACIT.program_sha256));
        assert!(profiles.contains(ACIT.discs[0].program_sha256));
    }
}
