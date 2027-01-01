// Generated from crates/games/src/lib.rs by `cargo run -p aphelion-games --bin gen-games`.
// Do not edit: the games tests fail when this file and the list differ.
package dev.aphelion.acit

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
        Game(
            id = "acit",
            name = "A Crack in Time",
            fullName = "Ratchet & Clank Future: A Crack in Time",
            titleIds = listOf("BCUS98124"),
            region = "USA",
            update = Update("BCUS98124", "01.20", 14615824L),
            systemLibrary = true,
            folder = "",
            saveIds = listOf("BCUS98124", "BCES00511"),
            exe = "ACIT",
            discBytes = 25000000000L,
            allSettings = true,
            readiness = Readiness.READY,
        ),
        Game(
            id = "nexus",
            name = "Into the Nexus",
            fullName = "Ratchet & Clank: Into the Nexus",
            titleIds = listOf("BCUS99245"),
            region = "USA",
            update = null,
            systemLibrary = false,
            folder = "nexus",
            saveIds = listOf("BCUS99245", "NPUA80908"),
            exe = "NEXUS",
            discBytes = 8900000000L,
            allSettings = false,
            readiness = Readiness.EARLY,
        ),
        Game(
            id = "tod",
            name = "Tools of Destruction",
            fullName = "Ratchet & Clank Future: Tools of Destruction",
            titleIds = listOf("BCUS98127"),
            region = "USA",
            update = null,
            systemLibrary = false,
            folder = "tod",
            saveIds = listOf("BCUS98127"),
            exe = "TOD",
            discBytes = 23000000000L,
            allSettings = false,
            readiness = Readiness.EARLY,
        ),
        Game(
            id = "qfb",
            name = "Quest for Booty",
            fullName = "Ratchet & Clank: Quest for Booty",
            titleIds = listOf("BCES00301"),
            region = "Europe",
            update = null,
            systemLibrary = false,
            folder = "qfb",
            saveIds = listOf("BCES00301"),
            exe = "QFB",
            discBytes = 4900000000L,
            allSettings = false,
            readiness = Readiness.EARLY,
        ),
    )
}
