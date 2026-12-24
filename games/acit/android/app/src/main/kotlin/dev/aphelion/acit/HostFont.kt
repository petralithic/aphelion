package dev.aphelion.acit

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Typeface
import java.nio.ByteBuffer
import kotlin.math.ceil
import kotlin.math.roundToInt

/**
 * The font of the game's own overlays (the save/load screen, the settings
 * panel, the FPS counter), drawn by Android's text engine for the native side
 * (rsx_host_ui.c font_build_android, via android_companion.cpp). Laid out as
 * the Windows build lays out Segoe UI with GDI: printable ASCII in rows of a
 * 1024-wide alpha atlas, each glyph's cell with a little padding either side.
 */
internal object HostFont {
    /** meta: atlas w, h, line height, ascent, then x, y, w, h, xoff, advance
     *  for characters 32..126. Returns the atlas (w*h bytes of coverage).
     *  Called from native code by name and signature: (I[I)[B. */
    @JvmStatic
    fun build(px: Int, meta: IntArray): ByteArray {
        val p = Paint(Paint.ANTI_ALIAS_FLAG or Paint.SUBPIXEL_TEXT_FLAG).apply {
            typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
            textSize = px.toFloat()
            color = 0xFFFFFFFF.toInt()
        }
        val fm = p.fontMetrics
        val asc = ceil(-fm.ascent).toInt(); val lh = ceil(fm.descent - fm.ascent).toInt() + 2
        val pad = px / 6 + 2; val aw = 1024; val rowH = lh + 2
        var x = 8; var y = 0
        val gx = IntArray(95); val gy = IntArray(95); val gw = IntArray(95); val adv = IntArray(95)
        for (c in 0 until 95) {
            adv[c] = p.measureText((32 + c).toChar().toString()).roundToInt()
            val w = adv[c] + 2 * pad
            if (x + w > aw) { x = 8; y += rowH }
            gx[c] = x; gy[c] = y; gw[c] = w; x += w
        }
        val ah = y + rowH + 8
        val b = Bitmap.createBitmap(aw, ah, Bitmap.Config.ALPHA_8)
        val cv = Canvas(b)
        for (c in 0 until 95) {
            cv.drawText((32 + c).toChar().toString(), (gx[c] + pad).toFloat(), (gy[c] + 1 + asc).toFloat(), p)
            val o = 4 + c * 6
            meta[o] = gx[c]; meta[o + 1] = gy[c]; meta[o + 2] = gw[c]; meta[o + 3] = lh + 2
            meta[o + 4] = -pad; meta[o + 5] = adv[c]
        }
        meta[0] = aw; meta[1] = ah; meta[2] = lh + 2; meta[3] = asc + 1
        val out = ByteArray(aw * ah)
        if (b.rowBytes == aw) {
            b.copyPixelsToBuffer(ByteBuffer.wrap(out))
        } else {   /* padded rows: copy row by row */
            val buf = ByteBuffer.allocate(b.rowBytes * ah)
            b.copyPixelsToBuffer(buf)
            val all = buf.array()
            for (r in 0 until ah) System.arraycopy(all, r * b.rowBytes, out, r * aw, aw)
        }
        b.recycle()
        return out
    }
}
