//! The phone launchers' copies of [`GAMES`]: the Android one in Kotlin, the iOS one in Swift.
//!
//! They have what a screen and a folder need. Hashes and levels stay out: the shells pass a
//! game's id to the Rust checks.

use crate::{GAMES, Game, Readiness, Settings};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// A file, and what makes its text.
pub type File = (&'static str, fn() -> String);

pub const FILES: [File; 2] = [
    (
        "games/acit/android/app/src/main/kotlin/dev/aphelion/acit/GamesTable.kt",
        kotlin,
    ),
    ("games/acit/ios/shell/GamesTable.swift", swift),
];

/// The repository root.
#[must_use]
pub fn root() -> PathBuf {
    // Read when it runs, not built in: env! would put the builder's folder into every program
    // that links this crate.
    let here = std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| "crates/games".into());
    Path::new(&here).join("../..")
}

const HEAD: &str = "\
// Generated from crates/games/src/lib.rs by `cargo run -p aphelion-games --bin gen-games`.
// Do not edit: the games tests fail when this file and the list differ.
";

/// A string both languages read. No game's text has a character either would take as its own.
fn text(s: &str) -> String {
    assert!(!s.contains(['"', '\\', '$', '\n']), "{s}");
    format!("\"{s}\"")
}

fn texts(all: impl Iterator<Item = &'static str>) -> String {
    all.map(text).collect::<Vec<_>>().join(", ")
}

const fn readiness(g: &Game) -> &'static str {
    match g.readiness {
        Readiness::Hidden => "HIDDEN",
        Readiness::Early => "EARLY",
        Readiness::Ready => "READY",
    }
}

fn all_settings(g: &Game) -> bool {
    g.settings == Settings::All
}

/// `GamesTable.GAMES` for the Android launcher.
#[must_use]
pub fn kotlin() -> String {
    let mut o = format!("{HEAD}package dev.aphelion.acit\n");
    o.push_str(
        "
object GamesTable {
    /** HIDDEN: not offered. EARLY: offered, and marked as early. */
    enum class Readiness { HIDDEN, EARLY, READY }

    /** The update a game needs on top of its disc. */
    data class Update(val titleId: String, val appVer: String, val packageSize: Long)

    /**
     * [folder] is empty for the game that lives in the launcher's own folder. [allSettings]: false
     * shows only SettingsTable.SHARED. [systemLibrary]: it needs the PS3's libsre.prx.
     */
    data class Game(
        val id: String,
        val name: String,
        val fullName: String,
        val titleIds: List<String>,
        val region: String,
        val update: Update?,
        val systemLibrary: Boolean,
        val folder: String,
        val saveIds: List<String>,
        val exe: String,
        val discBytes: Long,
        val allSettings: Boolean,
        val readiness: Readiness,
    )

    /** In the order the launcher lists them. */
    val GAMES: List<Game> = listOf(
",
    );
    for g in &GAMES {
        let update = g.update.map_or_else(
            || "null".into(),
            |u| {
                let (id, ver) = (text(u.title_id), text(u.app_ver));
                format!("Update({id}, {ver}, {}L)", u.package_size)
            },
        );
        let _ = write!(
            o,
            "        Game(
            id = {},
            name = {},
            fullName = {},
            titleIds = listOf({}),
            region = {},
            update = {update},
            systemLibrary = {},
            folder = {},
            saveIds = listOf({}),
            exe = {},
            discBytes = {}L,
            allSettings = {},
            readiness = Readiness.{},
        ),
",
            text(g.id),
            text(g.name),
            text(g.full_name),
            texts(g.discs.iter().map(|d| d.title_id)),
            text(g.discs[0].region),
            g.system_library,
            text(g.folder),
            texts(g.save_ids.iter().copied()),
            text(g.exe),
            g.disc_bytes,
            all_settings(g),
            readiness(g),
        );
    }
    o.push_str("    )\n}\n");
    o
}

/// `GamesTable.games` for the iOS launcher.
#[must_use]
pub fn swift() -> String {
    let mut o = String::from(HEAD);
    o.push_str(
        "
enum GamesTable {
    /// hidden: not offered. early: offered, and marked as early.
    enum Readiness: Sendable { case hidden, early, ready }

    /// The update a game needs on top of its disc.
    struct Update: Sendable {
        let titleId: String
        let appVer: String
        let packageSize: Int64
    }

    struct Game: Sendable {
        let id: String
        let name: String
        let fullName: String
        let titleIds: [String]
        let region: String
        let update: Update?
        /// It needs the PS3's libsre.prx.
        let systemLibrary: Bool
        /// Empty for the game that lives in the launcher's own folder.
        let folder: String
        let saveIds: [String]
        let exe: String
        let discBytes: Int64
        /// false: only the settings every game reads.
        let allSettings: Bool
        let readiness: Readiness
    }

    /// In the order the launcher lists them.
    static let games: [Game] = [
",
    );
    for g in &GAMES {
        let update = g.update.map_or_else(
            || "nil".into(),
            |u| {
                format!(
                    "Update(titleId: {}, appVer: {}, packageSize: {})",
                    text(u.title_id),
                    text(u.app_ver),
                    u.package_size
                )
            },
        );
        let _ = write!(
            o,
            "        Game(
            id: {},
            name: {},
            fullName: {},
            titleIds: [{}],
            region: {},
            update: {update},
            systemLibrary: {},
            folder: {},
            saveIds: [{}],
            exe: {},
            discBytes: {},
            allSettings: {},
            readiness: .{}
        ),
",
            text(g.id),
            text(g.name),
            text(g.full_name),
            texts(g.discs.iter().map(|d| d.title_id)),
            text(g.discs[0].region),
            g.system_library,
            text(g.folder),
            texts(g.save_ids.iter().copied()),
            text(g.exe),
            g.disc_bytes,
            all_settings(g),
            readiness(g).to_ascii_lowercase(),
        );
    }
    o.push_str("    ]\n}\n");
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_phones_files_match_the_list() {
        for (path, text) in FILES {
            // Git may check the file out with Windows line endings.
            let have = std::fs::read_to_string(root().join(path))
                .unwrap_or_default()
                .replace("\r\n", "\n");
            assert!(
                have == text(),
                "{path} is out of date: run `cargo run -p aphelion-games --bin gen-games`"
            );
        }
    }
}
