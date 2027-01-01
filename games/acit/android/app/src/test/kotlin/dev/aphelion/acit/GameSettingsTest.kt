package dev.aphelion.acit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Which settings each game's pages show. */
class GameSettingsTest {
    private fun shown(id: String) = SETTINGS.filter { d -> reads(GamesTable.GAMES.first { it.id == id }, d.key) }.map { it.key }

    @Test fun aCrackInTimeHasThemAll() = assertEquals(SETTINGS.map { it.key }, shown("acit"))

    @Test fun homeNamesTheGameAndItsUpdate() {
        val ready = Facts(emptyMap(), emptyMap(), 0L, 1, false)
        val (acit, nexus) = GamesTable.GAMES
        homeState(ready, acit, false, null).let { assertEquals("A Crack in Time", it.title); assertEquals(listOf("Update 1.20, 1 mod on"), it.lines) }
        homeState(ready, nexus, false, null).let { assertEquals("Into the Nexus", it.title); assertEquals(listOf("1 mod on"), it.lines) }
        assertEquals("25 GB", acit.gigabytes()); assertEquals("9 GB", nexus.gigabytes())
    }

    @Test fun aPhoneStartsWithThePresetItCanCarry() {
        fun name(gigabytes: Long, fast: Int?) = PRESETS[presetFor(gigabytes shl 30, fast)][0]
        assertEquals("Minimum", name(8, 2)) // a Helio G99: two fast cores, whatever its memory
        assertEquals("Low", name(4, 4))
        assertEquals("Medium", name(8, 4))
        assertEquals("Medium", name(12, 8))
        assertEquals("Medium", name(8, null))
    }

    @Test fun theGamesPickIsOneOfThePresets() {
        for ((i, said) in listOf("minimum", "low", "medium", "high\n", "ultra").withIndex()) assertEquals(i, picked(said))
        assertEquals(null, picked(""))
    }

    @Test fun everyPresetSetsTheSameSettingsToRealChoices() {
        val keys = PRESETS.map { p -> p.drop(2).map { it.substringBefore('=') } }
        assertEquals(1, keys.distinct().size)
        for (p in PRESETS) for (s in p.drop(2)) {
            val d = def(s.substringBefore('='))!!
            assertTrue(s, s.substringAfter('=') in d.values)
        }
    }

    @Test fun theOthersHaveOnlyWhatEveryGameReads() {
        for (g in GamesTable.GAMES.filter { !it.allSettings }) {
            val keys = shown(g.id)
            assertTrue("APH_RES_SCALE" in keys)
            assertTrue("APH_AIM_ASSIST" !in keys)
            assertEquals(keys, keys.filter { it in SettingsTable.SHARED })
        }
    }
}
