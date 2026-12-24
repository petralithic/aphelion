package dev.aphelion.acit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DisplayPickerTest {
    private val hdmi = DisplayPicker.ExternalDisplay(
        displayId = 2,
        name = "XGIMI HORIZON Ultra",
        width = 3840,
        height = 2160,
    )

    @Test
    fun hidesMonitorWhenNoExternalDisplayConnected() {
        assertFalse(DisplayPicker.shouldShowMonitorSetting(emptyList()))
        assertTrue(DisplayPicker.shouldShowMonitorSetting(listOf(hdmi)))
    }

    @Test
    fun parsesMainMonitorValues() {
        for (v in listOf(null, "", "  ", "main", "Main display", "DEFAULT", "primary", "0")) {
            assertTrue("expected main for $v", DisplayPicker.isMainMonitor(v))
        }
        assertFalse(DisplayPicker.isMainMonitor("XGIMI HORIZON Ultra"))
    }

    @Test
    fun resolvesExternalDisplayAndFallsBackWhenMissing() {
        val externals = listOf(hdmi)

        assertEquals(
            DisplayPicker.Resolution(DisplayPicker.DEFAULT_DISPLAY_ID, fellBack = false),
            DisplayPicker.resolveDisplayId("", externals)
        )
        assertEquals(
            DisplayPicker.Resolution(2, fellBack = false),
            DisplayPicker.resolveDisplayId("XGIMI HORIZON Ultra", externals)
        )
        assertEquals(
            DisplayPicker.Resolution(2, fellBack = false),
            DisplayPicker.resolveDisplayId("xgimi horizon ultra", externals)
        )
        assertEquals(
            DisplayPicker.Resolution(2, fellBack = false),
            DisplayPicker.resolveDisplayId("XGIMI HORIZON Ultra (3840x2160)", externals)
        )
        assertEquals(
            DisplayPicker.Resolution(DisplayPicker.DEFAULT_DISPLAY_ID, fellBack = true),
            DisplayPicker.resolveDisplayId("Disconnected TV", externals)
        )
        assertEquals(
            DisplayPicker.Resolution(DisplayPicker.DEFAULT_DISPLAY_ID, fellBack = true),
            DisplayPicker.resolveDisplayId("XGIMI HORIZON Ultra", emptyList())
        )
    }

    @Test
    fun disambiguatesDuplicateExternalDisplayNames() {
        val externals = listOf(
            DisplayPicker.ExternalDisplay(2, "USB-C Monitor", 2560, 1440),
            DisplayPicker.ExternalDisplay(3, "USB-C Monitor", 2560, 1440),
        )
        val choices = DisplayPicker.choices(externals)
        assertEquals(
            listOf(
                DisplayPicker.Choice("", "Main display"),
                DisplayPicker.Choice("USB-C Monitor [1]", "USB-C Monitor [1] (2560x1440)"),
                DisplayPicker.Choice("USB-C Monitor [2]", "USB-C Monitor [2] (2560x1440)"),
            ),
            choices
        )
        assertEquals(
            DisplayPicker.Resolution(3, fellBack = false),
            DisplayPicker.resolveDisplayId("USB-C Monitor [2]", externals)
        )
        assertEquals(
            "Disconnected TV (not connected)",
            DisplayPicker.labelForSaved("Disconnected TV", externals)
        )
    }

    @Test
    fun picksBestModeAtNativeResolutionAndHighestRefresh() {
        val modes = listOf(
            DisplayPicker.ModeInfo(1, 1920, 1080, 60f),
            DisplayPicker.ModeInfo(2, 1920, 1080, 240f),
            DisplayPicker.ModeInfo(3, 3840, 2160, 60f),
            DisplayPicker.ModeInfo(4, 3840, 2160, 120f),
        )
        // XGIMI projector advertising 1080p60 as current/preferred while supporting 4K120.
        assertEquals(modes[3], DisplayPicker.pickBestMode(modes, modes[0]))
        assertEquals(modes[3], DisplayPicker.pickBestMode(modes, modes[2]))
        // Already at 4K@119.88 Hz: within 0.5 Hz of 120 Hz, no switch needed.
        assertNull(
            DisplayPicker.pickBestMode(
                modes,
                DisplayPicker.ModeInfo(5, 3840, 2160, 119.88f)
            )
        )
        // Existing APH_REFRESH behavior stays at current resolution.
        assertEquals(modes[1], DisplayPicker.pickFastestAtCurrentSize(modes, modes[0]))
    }

    @Test
    fun parsesBestModeSetting() {
        for (v in listOf("1", "on", "ON", "true", "Yes", " 1 ")) {
            assertTrue("expected on for $v", DisplayPicker.parseBestMode(v))
        }
        for (v in listOf(null, "", "0", "off", "false", "no")) {
            assertFalse("expected off for $v", DisplayPicker.parseBestMode(v))
        }
    }
}
