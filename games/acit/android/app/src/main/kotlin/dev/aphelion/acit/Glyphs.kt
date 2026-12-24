package dev.aphelion.acit

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import java.io.File
import java.io.FileOutputStream
import java.io.IOException

/** The game's button icons as PNGs in assets/glyphs (GlyphCore extracts them at import). */
internal object Glyphs {
    private val cache = HashMap<Int, Bitmap?>()

    /** Extracts every button icon from the game into dir; returns how many. */
    @Throws(IOException::class)
    fun extract(gameRoot: File, dir: File): Int {
        val m = GlyphCore.extract(gameRoot)
        if (!dir.isDirectory && !dir.mkdirs()) throw IOException("cannot create $dir")
        for ((cp, im) in m) {
            val b = Bitmap.createBitmap(im.argb, im.w, im.h, Bitmap.Config.ARGB_8888)
            FileOutputStream(File(dir, GlyphCore.fileName(cp))).use { b.compress(Bitmap.CompressFormat.PNG, 100, it) }
            b.recycle()
        }
        synchronized(cache) { cache.clear() }
        return m.size
    }

    /** The icon for a button code point (GlyphCore.CROSS ...), or null before an import. */
    fun get(dir: File, cp: Int): Bitmap? = synchronized(cache) {
        cache.getOrPut(cp) {
            val f = File(dir, GlyphCore.fileName(cp))
            if (f.exists()) BitmapFactory.decodeFile(f.path) else null
        }
    }

    fun present(dir: File) = File(dir, GlyphCore.fileName(GlyphCore.CROSS)).exists()
}
