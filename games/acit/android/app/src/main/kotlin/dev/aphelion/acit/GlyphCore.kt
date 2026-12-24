package dev.aphelion.acit

import java.io.File
import java.io.IOException

/** The game's button icons (its font's U+E001-E01F glyphs), decoded in Rust (crates/game-files font.rs). */
internal object GlyphCore {
    const val ARCHIVE = "PS3_GAME/USRDIR/packed/game/global_cached.psarc"

    class Image(val w: Int, val h: Int, val argb: IntArray)

    /** Every button glyph, by code point. */
    @Throws(IOException::class)
    fun extract(gameRoot: File): Map<Int, Image> {
        val d = GameFiles.fontGlyphs(gameRoot.path)
        val out = LinkedHashMap<Int, Image>()
        var at = 1
        repeat(d[0]) {
            val cp = d[at]; val w = d[at + 1]; val h = d[at + 2]
            out[cp] = Image(w, h, d.copyOfRange(at + 3, at + 3 + w * h))
            at += 3 + w * h
        }
        return out
    }

    fun fileName(cp: Int) = String.format("e%03x.png", cp and 0xFFF)

    const val CIRCLE = 0xE001; const val SQUARE = 0xE002; const val CROSS = 0xE003; const val TRIANGLE = 0xE004
    const val SELECT = 0xE005; const val START = 0xE006; const val L1 = 0xE007; const val L2 = 0xE008
    const val L3 = 0xE009; const val LSTICK = 0xE00A; const val R1 = 0xE00B; const val R2 = 0xE00C
    const val R3 = 0xE00D; const val RSTICK = 0xE00E
}
