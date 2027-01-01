package dev.aphelion.acit

import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** Where each game's things are: A Crack in Time's must stay where players have them. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class StoreGamesTest {
    @Test fun aGameThatIsGoneFallsBackToTheFirst() {
        val all = GamesTable.GAMES
        assertEquals("tod", Games.pick("tod", all).id)
        assertEquals("acit", Games.pick("", all).id)
        assertEquals("a game taken back to hidden", "acit", Games.pick("qfb", all.take(2)).id)
        val files = java.io.File("/f")
        assertEquals(listOf("/f/game-program", "/f/nexus/game-program"), all.take(2).map { GameProgram.folder(files, it).path })
    }

    private val app = RuntimeEnvironment.getApplication()
    private val root = app.getExternalFilesDir(null)!!

    @Test fun aCrackInTimeStaysInTheFolderItself() {
        val s = Store(app)
        assertEquals("acit", s.game.id)
        assertEquals(root, s.base)
        assertEquals(root.resolve("dev_hdd0/game/BCUS98124"), s.update())
        assertEquals(root.resolve("dev_hdd0/home/00000001/savedata"), s.saves())
        assertEquals(root.resolve("settings/settings.txt"), s.settingsFile())
        assertEquals(app.filesDir.resolve("vfs"), s.vfs())
    }

    @Test fun everyOtherGameHasItsOwnFolderAndSaves() {
        val slot = "BCUS98127-SLOT1"
        for (g in GamesTable.GAMES.drop(1)) {
            val s = Store(app, g)
            assertEquals(root.resolve(g.id), s.base)
            assertEquals(app.filesDir.resolve(g.id).resolve("vfs"), s.vfs())
            assertEquals(s.base.resolve("program/EBOOT.elf"), s.eboot())
            s.saves().resolve(slot).mkdirs()
            assertEquals(if (g.id == "tod") listOf(slot) else emptyList<String>(), s.saveSlots().map { it.name })
        }
        assertEquals(emptyList<String>(), Store(app).saveSlots().map { it.name })
    }
}
