package dev.aphelion.acit

import android.content.Context
import android.content.res.AssetManager
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.Typeface
import android.util.TypedValue
import android.widget.TextView
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.sin

/**
 * The launcher's look, shared with the desktop launcher (its design note: "Aphelion launcher
 * design"): night and cream, and amber only for what to do next or how much is done.
 */
internal object Look {
    const val NIGHT = 0xFF081A20.toInt()
    const val TEAL = 0xFF17454F.toInt()
    const val SHELF = 0xFF0F2E36.toInt()
    const val CREAM = 0xFFF3EAD7.toInt()
    const val MIST = 0xFFA9BDBB.toInt()
    const val AMBER = 0xFFF2A33C.toInt()
    const val CORAL = 0xFFFF8F73.toInt()

    /** Sizes in sp. */
    const val PLAY = 56f; const val TITLE = 40f; const val ROW = 22f; const val BODY = 18f; const val SMALL = 16f

    enum class Face(val file: String, val fallback: String) {
        TITLE("BarlowCondensed-Bold.ttf", "sans-serif-condensed"), ROW("BarlowCondensed-SemiBold.ttf", "sans-serif-condensed"), BODY("Barlow-Regular.ttf", "sans-serif")
    }

    private val faces = arrayOfNulls<Typeface>(Face.entries.size)
    fun face(c: Context, f: Face): Typeface = faces[f.ordinal] ?: load(c.assets, f).also { faces[f.ordinal] = it }
    private fun load(a: AssetManager, f: Face) = try { Typeface.createFromAsset(a, "fonts/" + f.file) } catch (_: RuntimeException) { Typeface.create(f.fallback, Typeface.NORMAL) }

    fun dp(c: Context, v: Float) = v * c.resources.displayMetrics.density

    fun text(c: Context, s: CharSequence?, size: Float, color: Int = CREAM, face: Face = Face.BODY) = TextView(c).apply {
        text = s; setTextColor(color); setTextSize(TypedValue.COMPLEX_UNIT_SP, size); typeface = face(c, face); includeFontPadding = false
        setLineSpacing(0f, if (face == Face.BODY) 1.2f else 1f)
    }

    /** Larger words on a tablet or an unfolded phone, which is held further away. */
    fun scale(c: Context) = if (c.resources.configuration.smallestScreenWidthDp >= 600) 1.3f else 1f

    /** The word on the sun: [PLAY] big, or as the sun's size asks, and always inside it. */
    fun fit(p: Paint, word: String, sunR: Float, c: Context) {
        p.textSize = maxOf(dp(c, PLAY), sunR * 0.72f).coerceAtMost(sunR * 0.8f)
        p.textSize *= min(1f, sunR * 1.55f / p.measureText(word))
    }

    /** The glow behind the ring: deep teal at the ring's centre fading to night. */
    fun ground(w: Int, h: Int, o: Orbit): Paint = Paint(Paint.DITHER_FLAG).apply {
        shader = RadialGradient(o.cx, o.cy, maxOf(o.r * 2.6f, min(w, h) * 0.9f), TEAL, NIGHT, Shader.TileMode.CLAMP)
    }

    /**
     * Where the ring sits on a screen of [w] by [h] pixels: on the left with room for text beside it when
     * wider than high; else the ring and the text below it are one group a little under the middle, where a thumb reaches. The home screen and the starting
     * screen share it, so the sun stays put when Play is pressed.
     */
    fun orbit(w: Int, h: Int, density: Float): Orbit {
        if (w > h) return min(h * 0.35f, w * 0.2f).let { r -> Orbit(maxOf(w * 0.27f, r * 1.3f), h * 0.55f, r) }
        val words = 190 * density   /* the gap, the name and two lines */
        val r = min(w * 0.38f, (h - words - 100 * density) / 2)
        return Orbit(w * 0.5f, (h * 0.56f - words / 2).coerceIn(r + 80 * density, maxOf(r + 80 * density, h - words - r)), r)
    }
}

/** The ring's centre and radius, in pixels. */
internal class Orbit(val cx: Float, val cy: Float, val r: Float) {
    /** The sun is off the ring's centre, away from where the ship rests, as in the emblem. */
    val sunX = cx - r * 0.13f * cos(REST)
    val sunY = cy - r * 0.13f * sin(REST)
    val sunR = r * 0.56f

    companion object {
        /** The ship's place when the ring is complete: up and to the right. */
        const val REST_DEG = -38f
        private val REST = Math.toRadians(REST_DEG.toDouble()).toFloat()
    }
}

/** Draws the emblem's ring, ship and sun at any size. Not thread safe; one per view. */
internal class OrbitPainter {
    private val ring = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE; strokeCap = Paint.Cap.BUTT }
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG)
    private val box = RectF()

    /**
     * [done] of the ring closed (0 to 1), with the ship at its end; [turn] moves the ship round a
     * complete ring instead (0 to 1, once round).
     */
    fun ring(c: Canvas, o: Orbit, done: Float, turn: Float = 0f) {
        box.set(o.cx - o.r, o.cy - o.r, o.cx + o.r, o.cy + o.r)
        ring.strokeWidth = o.r * 0.055f
        val whole = done >= 1f
        val ship = Orbit.REST_DEG - 360f * (if (whole) turn else done)
        /* the ship flies anticlockwise and has a little sky around it */
        val span = 360f - 2 * GAP
        val closed = if (whole) span else (360f * done - GAP).coerceIn(0f, span)
        ring.color = Look.CREAM
        c.drawArc(box, ship + GAP, closed, false, ring)
        if (!whole && span > closed) {
            ring.color = Look.MIST; ring.alpha = 0x48
            c.drawArc(box, ship + GAP + closed, span - closed, false, ring)
        }
        c.save()
        c.translate(o.cx, o.cy); c.rotate(ship); c.translate(o.r, 0f)
        val s = o.r * 0.00092f
        c.scale(s, s)
        fill.color = 0xFFFFFFFF.toInt()
        c.drawPath(SHIP, fill)
        c.restore()
    }

    fun sun(c: Canvas, o: Orbit, color: Int = Look.AMBER) { fill.color = color; c.drawCircle(o.sunX, o.sunY, o.sunR, fill) }

    /** The small emblem, with the heavier ring and smaller sun it has as an icon; [r] is its outer radius. */
    fun emblem(c: Canvas, cx: Float, cy: Float, r: Float) {
        val u = r / 400f
        c.save(); c.translate(cx, cy); c.rotate(Orbit.REST_DEG); c.scale(u, u)
        box.set(-334f, -334f, 334f, 334f)
        ring.color = Look.CREAM; ring.strokeWidth = 56f
        c.drawArc(box, 32f, 296f, false, ring)
        fill.color = Look.AMBER; c.drawCircle(-114f, 0f, 108f, fill)
        c.translate(334f, 0f); c.scale(0.76f, 0.76f)
        fill.color = 0xFFFFFFFF.toInt(); c.drawPath(SHIP, fill)
        c.restore()
    }

    companion object {
        private const val GAP = 11f
        /* the emblem's ship (launcher/assets/emblem.svg) */
        private val SHIP = Path().apply {
            moveTo(0f, -168f)
            cubicTo(17f, -118f, 30f, -62f, 35f, -8f)
            lineTo(132f, 84f); lineTo(132f, 122f); lineTo(50f, 98f); lineTo(30f, 134f)
            lineTo(-30f, 134f); lineTo(-50f, 98f); lineTo(-132f, 122f); lineTo(-132f, 84f); lineTo(-35f, -8f)
            cubicTo(-30f, -62f, -17f, -118f, 0f, -168f)
            close()
        }
    }
}
