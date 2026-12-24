package dev.aphelion.acit

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import java.io.File
import java.io.IOException

/**
 * A level's map for the companion: its navigation polygons as circles coloured by height, read in
 * Rust (crates/game-files level_map.rs) and drawn here. [x0], [z0] and [scale] turn world
 * coordinates into the bitmap's pixels.
 */
internal class LevelMap private constructor(val level: Int, val image: Bitmap, val x0: Float, val z0: Float, val scale: Float) {
    companion object {
        private val FOLDERS = arrayOf("", "great_clock_a", "zolar_forest", "space_sector_1", "galacton_ship",
            "great_clock_b", "space_sector_2", "molonoth", "axiom_city", "great_clock_c", "space_sector_3", "krell_canyon",
            "agorian_arena", "tombli", "great_clock_d", "space_sector_4", "valkyrie_fleet", "nefarious_station",
            "space_sector_5", "gimlick_valley", "great_clock_e", "insomniac_museum")
        private val NAMES = arrayOf("", "THE GREAT CLOCK", "ZOLAR FOREST", "SPACE", "VORSELON'S SHIP",
            "THE GREAT CLOCK", "SPACE", "MOLONOTH FIELDS", "AXIOM CITY", "THE GREAT CLOCK", "SPACE", "KRELL CANYON",
            "AGORIAN BATTLEPLEX", "TOMBLI OUTPOST", "THE GREAT CLOCK", "SPACE", "VALKYRIE FLEET", "NEFARIOUS STATION",
            "SPACE", "GIMLICK VALLEY", "THE GREAT CLOCK", "INSOMNIAC MUSEUM")
        private const val EDGE = 0xFF101A30.toInt()

        fun name(level: Int) = if (level > 0 && level < NAMES.size) NAMES[level] else ""

        @Throws(IOException::class)
        fun load(gameRoot: File, level: Int): LevelMap {
            if (level <= 0 || level >= FOLDERS.size) throw IOException("no level $level")
            val d = GameFiles.levelMap(gameRoot.path, FOLDERS[level])
            val b = Bitmap.createBitmap(d[3].toInt(), d[4].toInt(), Bitmap.Config.ARGB_8888)
            val c = Canvas(b)
            val edge = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = EDGE }
            val fill = Paint(Paint.ANTI_ALIAS_FLAG)
            var i = 5
            while (i + 3 < d.size) { c.drawCircle(d[i], d[i + 1], d[i + 2] + 1.5f, edge); i += 4 }
            i = 5
            while (i + 3 < d.size) { fill.color = d[i + 3].toRawBits(); c.drawCircle(d[i], d[i + 1], d[i + 2], fill); i += 4 }
            return LevelMap(level, b, d[0], d[1], d[2])
        }
    }
}
