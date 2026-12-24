package dev.aphelion.acit

import android.graphics.Bitmap
import java.io.File
import java.io.IOException
import java.nio.ByteBuffer
import kotlin.math.max

/**
 * The quick select's own icons, read from the player's copy of the game. The
 * menu asks for img://icon_<id>; those are 64x64 DXT1 pictures, white on black
 * for the game to tint, in one texture pack in global_cached.psarc. Kept here
 * as alpha masks, so a Paint's colour does the same job.
 */
internal object WeaponIcons {
    private const val PACK = "/built/tuids/340/34068c590791cf44/"
    /** Weapon id -> row of the pack's texture table (the game's item records, +4, through its image table). */
    private val ROWS = intArrayOf(26, 117, 45, 21, 23, 116, 22, 112, 118, 109, 111, 107, 119, 114, 24, 110,
                                  113, 108, 115, 25, 121, 120, 196)
    /** The US names, at level 1. WPN_BOOPER's name is not known; it was not seen on a quick select. */
    private val NAMES = arrayOf("OMNIWRENCH", "TIME BOMB", "MR. ZURKON", "BUZZ BLADES", "NEGOTIATOR", "SONIC ERUPTOR",
        "MAG-NET LAUNCHER", "CRYOMINE GLOVE", "PLASMA STRIKER", "DYNAMO OF DOOM", "RIFT INDUCER 5000", "TESLA SPIKES",
        "GROOVITRON GLOVE", "CHIMP-O-MATIC", "RYNO V", "SPIRAL OF DEATH", "CONSTRUCTO PISTOL", "CONSTRUCTO BOMB",
        "CONSTRUCTO SHOTGUN", "SWINGSHOT", "OMNISOAKER", "HOVERBOOTS", "BOOPER")

    fun name(weapon: Int): String = NAMES.getOrElse(weapon) { "" }

    /** One mask per weapon id, null where a picture could not be read. */
    @Throws(IOException::class)
    fun load(gameRoot: File): Array<Bitmap?> {
        val d = GameFiles.weaponIcons(gameRoot.path, PACK, ROWS)
        var at = 0
        return Array(ROWS.size) {
            val w = d[at]; val h = d[at + 1]
            val im = if (w == 0 || h == 0) null else GlyphCore.Image(w, h, d.copyOfRange(at + 2, at + 2 + w * h))
            at += 2 + w * h
            im?.let { mask(it) }
        }
    }

    private fun mask(im: GlyphCore.Image): Bitmap {
        val a = ByteArray(im.w * im.h) { i ->
            val c = im.argb[i]
            max(c shr 16 and 0xFF, max(c shr 8 and 0xFF, c and 0xFF)).toByte()
        }
        val b = Bitmap.createBitmap(im.w, im.h, Bitmap.Config.ALPHA_8)
        b.copyPixelsFromBuffer(ByteBuffer.wrap(a))
        return b
    }
}
