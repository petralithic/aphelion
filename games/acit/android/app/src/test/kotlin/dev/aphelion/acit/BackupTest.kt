package dev.aphelion.acit

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** Play starts from a backup of the saves as they are now, and makes a new one only when they changed. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class BackupTest {
    @Test fun unchangedSavesAreBackedUpOnce() {
        val s = Store(RuntimeEnvironment.getApplication())
        s.backUpForPlay()
        assertEquals("no saves, no backup", 0, s.backupList().size)
        val save = File(s.saves(), "BCUS98124_SAVE_1/GAME.SAV").apply { parentFile!!.mkdirs(); writeText("a"); setLastModified(1_000_000) }
        repeat(3) { s.backUpForPlay() }
        assertEquals("the same saves", 1, s.backupList().size)
        save.writeText("b"); save.setLastModified(2_000_000)
        s.backUpForPlay()
        assertEquals("a save changed", 2, s.backupList().size)
        s.backupList().last().delete()
        s.backUpForPlay()
        assertEquals("the backup is gone", 2, s.backupList().size)
    }
}
