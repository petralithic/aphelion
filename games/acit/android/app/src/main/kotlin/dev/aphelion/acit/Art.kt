package dev.aphelion.acit

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import kotlin.math.max
import kotlin.math.min

/**
 * The game's own art from PS3_GAME
 * (crates/launcher-gui store refresh_art): PIC1.PNG, the key art behind the
 * launcher and the companion, and ICON0.PNG, the game's tile. Copied into
 * assets/art at import (the game folder may move or be a card that is out),
 * decoded at the size of the screen, kept for the process.
 */
internal object Art {
    @Volatile private var pic1: Bitmap? = null
    @Volatile private var icon0: Bitmap? = null
    private var pic1Max = 0

    fun dir(s: Store) = File(s.base, "assets/art")

    // UI peeks must not take the decoder's monitor or touch storage. The full
    // resolution loaders below run on a worker and publish completed bitmaps.
    fun cachedKeyArt(): Bitmap? = pic1
    fun cachedIcon(): Bitmap? = icon0

    /** Copies PIC1.PNG and ICON0.PNG from the game into assets/art; a line for the import report. */
    fun refresh(s: Store): String {
        val pg = File(s.gameRoot(), "PS3_GAME"); val out = dir(s)
        var n = 0
        if (out.isDirectory || out.mkdirs()) {
            for ((from, to) in listOf("PIC1.PNG" to "pic1.png", "ICON0.PNG" to "icon0.png")) {
                val src = File(pg, from)
                if (!src.isFile) continue
                try {
                    FileInputStream(src).use { i -> FileOutputStream(File(out, to)).use { o -> Store.copy(i, o) } }
                    n++
                } catch (_: IOException) { }
            }
        }
        synchronized(this) { pic1 = null; icon0 = null }
        return if (n == 0) "The game folder has no PIC1.PNG / ICON0.PNG (no key art)." else "The game's key art and icon taken for the launcher."
    }

    /** True once the art is in assets/art, or there is none in the game to take. */
    fun present(s: Store) = File(dir(s), "pic1.png").isFile || !File(s.gameRoot(), "PS3_GAME/PIC1.PNG").isFile

    /** The key art, decoded no larger than about maxSide pixels on its longer side; null before an import. */
    @Synchronized fun keyArt(s: Store, maxSide: Int): Bitmap? {
        pic1?.let { if (pic1Max >= maxSide) return it }
        pic1 = decode(File(dir(s), "pic1.png"), maxSide)
        pic1Max = maxSide
        return pic1
    }

    /** The game's tile (ICON0, 320x176); null before an import. */
    @Synchronized fun icon(s: Store): Bitmap? {
        if (icon0 == null) icon0 = decode(File(dir(s), "icon0.png"), 640)
        return icon0
    }

    private fun decode(f: File, requested: Int): Bitmap? {
        if (!f.isFile) return null
        val maxSide = max(1, min(2048, requested))
        val o = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(f.path, o)
        if (o.outWidth <= 0 || o.outHeight <= 0 || o.outWidth > 32768 || o.outHeight > 32768) return null
        val side = max(o.outWidth, o.outHeight); var k = 1
        while (side / (k * 2) >= maxSide) k *= 2
        return try { BitmapFactory.decodeFile(f.path, BitmapFactory.Options().apply { inSampleSize = k }) } catch (_: OutOfMemoryError) { null }
    }
}
