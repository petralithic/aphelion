// Generated from crates/games/src/lib.rs by `cargo run -p aphelion-games --bin gen-games`.
// Do not edit: the games tests fail when this file and the list differ.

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
        Game(
            id: "acit",
            name: "A Crack in Time",
            fullName: "Ratchet & Clank Future: A Crack in Time",
            titleIds: ["BCUS98124"],
            region: "USA",
            update: Update(titleId: "BCUS98124", appVer: "01.20", packageSize: 14615824),
            systemLibrary: true,
            folder: "",
            saveIds: ["BCUS98124", "BCES00511"],
            exe: "ACIT",
            discBytes: 25000000000,
            allSettings: true,
            readiness: .ready
        ),
        Game(
            id: "nexus",
            name: "Into the Nexus",
            fullName: "Ratchet & Clank: Into the Nexus",
            titleIds: ["BCUS99245"],
            region: "USA",
            update: nil,
            systemLibrary: false,
            folder: "nexus",
            saveIds: ["BCUS99245", "NPUA80908"],
            exe: "NEXUS",
            discBytes: 8900000000,
            allSettings: false,
            readiness: .early
        ),
        Game(
            id: "tod",
            name: "Tools of Destruction",
            fullName: "Ratchet & Clank Future: Tools of Destruction",
            titleIds: ["BCUS98127"],
            region: "USA",
            update: nil,
            systemLibrary: false,
            folder: "tod",
            saveIds: ["BCUS98127"],
            exe: "TOD",
            discBytes: 23000000000,
            allSettings: false,
            readiness: .early
        ),
        Game(
            id: "qfb",
            name: "Quest for Booty",
            fullName: "Ratchet & Clank: Quest for Booty",
            titleIds: ["BCES00301"],
            region: "Europe",
            update: nil,
            systemLibrary: false,
            folder: "qfb",
            saveIds: ["BCES00301"],
            exe: "QFB",
            discBytes: 4900000000,
            allSettings: false,
            readiness: .early
        ),
    ]
}
