package dev.aphelion.acit

import java.util.Date
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class ResetTest {
    @Test fun aResetKeepsACopyAndWhatIsNotTheGames() {
        val s = Store(RuntimeEnvironment.getApplication())
        assertNull("nothing to reset", s.resetGameSettings())
        s.putSettings(mapOf("APH_RES_SCALE" to "4", "APH_BIND_R2" to "F", "APH_UNKNOWN_KEY" to "1", "GAME" to "/storage/card/game",
            "APH_MONITOR" to "2", "APH_MODS_ENABLED" to "a,b", "APH_SAVESYNC_DIR" to "/x"))
        val before = s.settingsFile().readText()
        val kept = s.resetGameSettings(Date(0))!!
        assertEquals(before, kept.readText())
        assertEquals(mapOf("GAME" to "/storage/card/game", "APH_MONITOR" to "2", "APH_MODS_ENABLED" to "a,b", "APH_SAVESYNC_DIR" to "/x"), s.settings().toMap())
    }

    @Test fun savedValuesOfHiddenSettingsStay() {
        val s = Store(RuntimeEnvironment.getApplication())
        s.putSettings(mapOf("APH_TOUCH_SIZE" to "120", "SOMETHING_ELSE" to "x"))
        s.putSetting("APH_MONITOR", "1")
        assertEquals("120", s.setting("APH_TOUCH_SIZE", "")); assertEquals("x", s.setting("SOMETHING_ELSE", ""))
    }
}
