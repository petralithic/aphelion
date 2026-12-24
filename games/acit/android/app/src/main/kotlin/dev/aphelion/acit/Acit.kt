package dev.aphelion.acit

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BlurMaskFilter
import android.graphics.Canvas
import android.graphics.ColorFilter
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PixelFormat
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.Typeface
import android.graphics.drawable.Drawable
import android.os.SystemClock
import android.util.TypedValue
import java.util.Calendar
import java.util.Locale
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sin

/**
 * A Crack in Time's look, for the companion screen (the launcher has its own, Look): colours taken
 * from the game's key art (PIC1) -- the Great Clock's teal lightning, the amber
 * sun, deep blue-green space -- panels with thin glowing edges and cut
 * corners, hexagons for bullets and slots, amber for what is focused or
 * pressed, condensed bold capitals for titles (the game's HUD and menus).
 */
internal object Acit {
    const val BG_TOP = 0xFF06141A.toInt(); const val BG_BOTTOM = 0xFF0B2228.toInt()
    /* Panels nearly opaque (text over the key art read poorly), unfocused edges muted so a grid of
     * tiles is not a wall of bright outlines; the bright teal edge and amber stay for focus and the primary action. */
    const val PANEL = 0xEE0B1D24.toInt(); const val PANEL_DARK = 0xE8081519.toInt(); const val PANEL_HOT = 0xF2173C44.toInt()
    const val EDGE_MUTE = 0xFF3C8892.toInt()
    const val EDGE = 0xFF6FE6F0.toInt(); const val EDGE_DIM = 0xFF2E6B74.toInt(); const val GLOW = 0x806FE6F0.toInt()
    const val ORANGE = 0xFFFFB43C.toInt(); const val ORANGE_GLOW = 0xA0FFB43C.toInt(); const val ORANGE_SOFT = 0xFFFFCD8C.toInt()
    const val TEXT = 0xFFF4FBFF.toInt(); const val TEXT_DIM = 0xFFA7C6CC.toInt(); const val TEXT_BAD = 0xFFFF7A5C.toInt(); const val TEXT_GOOD = 0xFF8EF0D0.toInt()
    const val TEXT_OFF = 0xFF557A80.toInt()
    /* The launcher's secondary text, brighter than the companion's (readable on a phone in daylight). */
    const val LTEXT_DIM = 0xFFD3E5E9.toInt(); const val LTEXT_OFF = 0xFF89A7AD.toInt()

    fun titleFace(): Typeface = Typeface.create("sans-serif-condensed", Typeface.BOLD)
    fun bodyFace(): Typeface = Typeface.create("sans-serif-condensed", Typeface.NORMAL)

    fun dp(c: Context, v: Float) = v * c.resources.displayMetrics.density
    /** v sp in pixels: follows the system font size (non-linearly from Android 14, as TextView does). */
    fun sp(c: Context, v: Float) = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, v, c.resources.displayMetrics)

    /** A rectangle with its top-left and bottom-right corners cut off. */
    fun chamfer(r: RectF, cut: Float) = Path().apply {
        moveTo(r.left + cut, r.top)
        lineTo(r.right, r.top)
        lineTo(r.right, r.bottom - cut)
        lineTo(r.right - cut, r.bottom)
        lineTo(r.left, r.bottom)
        lineTo(r.left, r.top + cut)
        close()
    }

    /** A pointy-top hexagon centred at (cx, cy) with circumradius r. */
    fun hexagon(cx: Float, cy: Float, r: Float) = Path().apply {
        for (i in 0 until 6) {
            val a = Math.toRadians(60.0 * i - 90)
            val x = cx + (r * cos(a)).toFloat(); val y = cy + (r * sin(a)).toFloat()
            if (i == 0) moveTo(x, y) else lineTo(x, y)
        }
        close()
    }

    fun fill(color: Int) = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.FILL; this.color = color }

    fun stroke(color: Int, width: Float) = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE; strokeWidth = width; this.color = color; strokeJoin = Paint.Join.MITER
    }

    fun glow(color: Int, width: Float, blur: Float) = stroke(color, width).apply { maskFilter = BlurMaskFilter(blur, BlurMaskFilter.Blur.NORMAL) }

    fun text(color: Int, size: Float, face: Typeface) = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        this.color = color; textSize = size; typeface = face; textAlign = Paint.Align.CENTER
    }

    /** color with its alpha scaled by a (0..1). */
    fun alpha(color: Int, a: Float) = ((color ushr 24) * max(0f, min(1f, a))).roundToInt() shl 24 or (color and 0xFFFFFF)

    /** The baseline that centres one line of p's text vertically on cy. */
    fun mid(p: Paint, cy: Float) = cy - (p.ascent() + p.descent()) / 2

    /** Draws s shortened with an ellipsis to fit max px (p's alignment is kept). */
    fun fitText(c: Canvas, s: String, x: Float, y: Float, max: Float, p: Paint) {
        var t = s
        if (p.measureText(t) > max) {
            val n = p.breakText(t, true, max(0f, max - p.measureText("...")), null)
            t = t.substring(0, max(0, n)).trim() + "..."
        }
        c.drawText(t, x, y, p)
    }

    /** The focus pulse, 0.3..1. */
    fun pulse() = 0.65f + 0.35f * sin(SystemClock.uptimeMillis() / 260.0).toFloat()

    /**
     * The screen background: a blue-green gradient, and over it the game's own
     * key art at full strength on the right, darkened where the text sits.
     * Composed once per size into a bitmap.
     */
    class Background(private var art: Bitmap?) : Drawable() {
        private var done: Bitmap? = null
        private var cacheUnavailable = false

        fun setArt(a: Bitmap?) { if (a !== art) { art = a; done = null; invalidateSelf() } }

        override fun onBoundsChange(bounds: Rect) { done = null; cacheUnavailable = false }

        override fun draw(c: Canvas) {
            val b = bounds
            if (b.width() <= 0 || b.height() <= 0) return
            val cached = done
            if (!cacheUnavailable && (cached == null || cached.width != b.width() || cached.height != b.height())) {
                done = try { compose(b.width(), b.height(), art, true) }
                       catch (_: OutOfMemoryError) { cacheUnavailable = true; null }
            }
            val d = done
            if (d != null) c.drawBitmap(d, b.left.toFloat(), b.top.toFloat(), null)
            else { val save = c.save(); c.translate(b.left.toFloat(), b.top.toFloat()); paint(c, b.width(), b.height(), art, true); c.restoreToCount(save) }
        }

        override fun setAlpha(a: Int) {}
        override fun setColorFilter(f: ColorFilter?) {}
        @Deprecated("Deprecated in Java")
        override fun getOpacity() = PixelFormat.OPAQUE

        companion object {
            /** The background at w x h; side: the art darkened towards the left (the launcher), else evenly (the companion). */
            fun compose(w: Int, h: Int, art: Bitmap?, side: Boolean): Bitmap {
                val out = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
                paint(Canvas(out), w, h, art, side)
                return out
            }

            fun paint(c: Canvas, w: Int, h: Int, art: Bitmap?, side: Boolean) {
                val wf = w.toFloat(); val hf = h.toFloat()
                val g = Paint()
                g.shader = LinearGradient(0f, 0f, 0f, hf, BG_TOP, BG_BOTTOM, Shader.TileMode.CLAMP)
                c.drawRect(0f, 0f, wf, hf, g)
                if (art != null) {
                    /* cover: fill the screen, crop the overflow evenly */
                    val s = max(wf / art.width, hf / art.height)
                    val aw = art.width * s; val ah = art.height * s
                    c.drawBitmap(art, null, RectF((wf - aw) / 2, (hf - ah) / 2, (wf + aw) / 2, (hf + ah) / 2), Paint(Paint.FILTER_BITMAP_FLAG))
                    if (side) {
                        /* text can sit anywhere on any screen shape (a narrow one-column layout too): never lighter than ~70% */
                        g.shader = LinearGradient(0f, 0f, wf, 0f, 0xE806141A.toInt(), 0xB406141A.toInt(), Shader.TileMode.CLAMP)
                    } else {
                        g.shader = null; g.color = 0xB806141A.toInt()
                    }
                    c.drawRect(0f, 0f, wf, hf, g)
                    val top = hf * 0.16f; val bottom = hf * 0.12f
                    g.shader = LinearGradient(0f, 0f, 0f, top, 0xA006141A.toInt(), 0x0006141A, Shader.TileMode.CLAMP)
                    c.drawRect(0f, 0f, wf, top, g)
                    g.shader = LinearGradient(0f, hf - bottom, 0f, hf, 0x0006141A, 0xD006141A.toInt(), Shader.TileMode.CLAMP)
                    c.drawRect(0f, hf - bottom, wf, hf, g)
                }
            }
        }
    }

    /**
     * The time as the Great Clock keeps it: a brass hexagon face with Zoni-teal
     * marks, hour, minute and a second hand that ticks each second. Drawn by GreatClock and the companion.
     */
    class ClockFace(c: Context) {
        private val d = c.resources.displayMetrics.density
        private val face = fill(0xB0081519.toInt())
        private val rim = stroke(ORANGE, 2 * d)
        private val ring1 = stroke(0xA0FFB43C.toInt(), 1.2f * d)
        private val ring2 = stroke(0x506FE6F0, 1 * d)
        private val tick = stroke(ORANGE, 1f).apply { strokeCap = Paint.Cap.ROUND }
        private val hand = stroke(TEXT, 3 * d).apply { strokeCap = Paint.Cap.ROUND }
        private val sec = stroke(EDGE, 1.6f * d).apply { strokeCap = Paint.Cap.ROUND }
        private val hub = fill(ORANGE)
        private val digits = text(TEXT_DIM, 13 * d, titleFace())

        /** The face centred on (cx, cy), radius R; with digitsSize > 0 the HH:MM:SS line under it. */
        fun draw(c: Canvas, cx: Float, cy: Float, R: Float, digitsSize: Float) {
            val t = Calendar.getInstance()
            val k = max(1f, R / (46 * d))   /* thicker lines on a big face */
            c.drawPath(hexagon(cx, cy, R * 1.08f), face)
            rim.strokeWidth = 2 * d * k; c.drawPath(hexagon(cx, cy, R * 1.08f), rim)
            c.drawCircle(cx, cy, R * 0.94f, ring1)
            c.drawCircle(cx, cy, R * 0.80f, ring2)
            for (i in 0 until 60) {
                val a = i * PI * 2 / 60 - PI / 2
                val big = i % 5 == 0
                val r0 = R * (if (big) 0.76f else 0.85f); val r1 = R * 0.92f
                tick.color = if (big) ORANGE else 0x906FE6F0.toInt(); tick.strokeWidth = (if (big) 2.2f else 1f) * d * k
                c.drawLine(cx + cos(a).toFloat() * r0, cy + sin(a).toFloat() * r0,
                           cx + cos(a).toFloat() * r1, cy + sin(a).toFloat() * r1, tick)
            }
            val s = t.get(Calendar.SECOND).toFloat(); val m = t.get(Calendar.MINUTE) + s / 60f; val h = t.get(Calendar.HOUR) + m / 60f
            hand.strokeWidth = 4.5f * d * k; line(c, cx, cy, h / 12f, R * 0.48f, R * 0.08f, hand)
            hand.strokeWidth = 3 * d * k; line(c, cx, cy, m / 60f, R * 0.70f, R * 0.10f, hand)
            sec.strokeWidth = 1.6f * d * k; line(c, cx, cy, s / 60f, R * 0.84f, R * 0.18f, sec)
            c.drawPath(hexagon(cx, cy, R * 0.07f), hub)
            if (digitsSize > 0) {
                digits.textSize = digitsSize
                c.drawText(String.format(Locale.US, "%02d:%02d:%02d", t.get(Calendar.HOUR_OF_DAY), t.get(Calendar.MINUTE), s.toInt()),
                           cx, cy + R * 1.12f + digitsSize, digits)
            }
        }

        companion object {
            private fun line(c: Canvas, cx: Float, cy: Float, turns: Float, len: Float, back: Float, p: Paint) {
                val a = turns * PI * 2 - PI / 2
                val dx = cos(a).toFloat(); val dy = sin(a).toFloat()
                c.drawLine(cx - dx * back, cy - dy * back, cx + dx * len, cy + dy * len, p)
            }

            /** Milliseconds to the next whole second (for the next tick). */
            fun untilNextSecond() = 1000 - System.currentTimeMillis() % 1000 + 5
        }
    }

}
