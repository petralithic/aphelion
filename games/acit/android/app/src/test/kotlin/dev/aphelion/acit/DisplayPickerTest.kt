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

        /* a 165 Hz phone shows 40, 30 and 60 unevenly: 120 Hz is the fastest that doesn't */
        val phone = listOf(60f, 90f, 120f, 144f, 165f).mapIndexed { i, hz -> DisplayPicker.ModeInfo(i + 1, 2772, 1272, hz) }
        for (cap in listOf(30, 40, 60, -3)) assertEquals("cap $cap", phone[2], DisplayPicker.pickFitting(phone, phone[4], cap))
        for (cap in listOf(-2, -1, 120)) assertEquals("cap $cap", phone[4], DisplayPicker.pickFitting(phone, phone[2], cap))
        /* nothing fits 40 on 60 and 90 Hz: the game falls back to 30 by itself */
        assertEquals(phone[1], DisplayPicker.pickFitting(phone.take(2), phone[0], 40))
        assertEquals(phone[1], DisplayPicker.pickFitting(phone.take(2), phone[0], 30))   /* 90 is three times 30 */
        assertEquals(phone[1], DisplayPicker.pickFitting(phone.take(2), phone[0], -3))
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
