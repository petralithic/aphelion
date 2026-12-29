package dev.aphelion.acit

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.ColorFilter
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.drawable.Drawable
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.accessibility.AccessibilityNodeInfo
import android.widget.TextView
import java.util.Locale
import kotlin.math.max

/** Behind everything: the glow round the ring's place, over the player's own key art, very dim, when they have added the game. */
internal class Backdrop(art: Bitmap?, private val density: Float) : Drawable() {
    var art: Bitmap? = art
        set(v) { if (field !== v) { field = v; invalidateSelf() } }
    private var ground = Paint()
    private val pic = Paint(Paint.FILTER_BITMAP_FLAG).apply { alpha = 0x2E }   /* text over its brightest spot still has 4.5:1 */
    private val to = RectF()

    override fun onBoundsChange(b: Rect) { ground = Look.ground(b.width(), b.height(), Look.orbit(b.width(), b.height(), density)) }

    override fun draw(c: Canvas) {
        val b = bounds
        c.drawRect(b, ground)
        val a = art ?: return
        val s = max(b.width().toFloat() / a.width, b.height().toFloat() / a.height)
        val w = a.width * s; val h = a.height * s
        to.set((b.width() - w) / 2, (b.height() - h) / 2, (b.width() + w) / 2, (b.height() + h) / 2)
        c.drawBitmap(a, null, to, pic)
    }

    override fun setAlpha(a: Int) {}
    override fun setColorFilter(f: ColorFilter?) {}
    @Deprecated("Deprecated in Java")
    override fun getOpacity() = PixelFormat.OPAQUE
}

/**
 * A control's plate, 6 dp inside its view: [fill] always, or [focused] while it has the focus or a
 * finger. Focus is a cream outline just outside the plate. [radius] in dp, below 0 for a pill.
 */
internal class Plate(c: Context, private val fill: Int, private val focused: Int, private val radius: Float) : Drawable() {
    private val d = c.resources.displayMetrics.density
    private val p = Paint(Paint.ANTI_ALIAS_FLAG)
    private val line = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE; strokeWidth = 3 * d; color = Look.CREAM }
    private val r = RectF()
    private var hot = false
    private var pressed = false

    override fun isStateful() = true
    override fun onStateChange(s: IntArray): Boolean {
        val h = android.R.attr.state_focused in s; val pr = android.R.attr.state_pressed in s
        if (h == hot && pr == pressed) return false
        hot = h; pressed = pr; invalidateSelf(); return true
    }

    override fun draw(c: Canvas) {
        r.set(bounds); r.inset(INSET * d, INSET * d)
        val rad = if (radius < 0) r.height() / 2 else radius * d
        val color = if (hot || pressed) focused else fill
        if (color != 0) { p.color = color; c.drawRoundRect(r, rad, rad, p) }
        if (hot) { r.inset(-4.5f * d, -4.5f * d); c.drawRoundRect(r, rad + 4.5f * d, rad + 4.5f * d, line) }
    }

    override fun setAlpha(a: Int) {}
    override fun setColorFilter(f: ColorFilter?) {}
    @Deprecated("Deprecated in Java")
    override fun getOpacity() = PixelFormat.TRANSLUCENT

    companion object { const val INSET = 6f }
}

/** A button. Three kinds, so the one to press next stands out: [Kind.NEXT] amber, one on a screen at most; [Kind.PLAIN]; [Kind.QUIET] words only. */
internal class PillButton(c: Context, label: String, private val kind: Kind, idPrefix: String = "", private val act: () -> Unit) : TextView(c) {
    enum class Kind { NEXT, PLAIN, QUIET }

    init {
        text = label
        typeface = Look.face(c, Look.Face.ROW)
        setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, Look.ROW)
        setTextColor(if (kind == Kind.NEXT) Look.NIGHT else Look.CREAM)
        includeFontPadding = false
        gravity = Gravity.CENTER
        val x = Look.dp(c, if (kind == Kind.QUIET) 14f else 28f).toInt(); val y = Look.dp(c, 12f).toInt()
        setPadding(x, y, x, y)
        minHeight = Look.dp(c, 48f + 2 * Plate.INSET).toInt()
        background = when (kind) {
            Kind.NEXT -> Plate(c, Look.AMBER, Look.AMBER, -1f)
            Kind.PLAIN -> Plate(c, Look.SHELF, Look.TEAL, -1f)
            Kind.QUIET -> Plate(c, 0, Look.TEAL, -1f)
        }
        isFocusable = true; isClickable = true; defaultFocusHighlightEnabled = false   /* the ring shows focus */
        setOnClickListener { act() }
        accessibilityDelegate = Named(idPrefix + label, android.widget.Button::class.java)
    }
}

/** What screen readers and UI tests see: the control's class, and a stable id from its label. */
internal class Named(private val label: String, private val of: Class<*>) : View.AccessibilityDelegate() {
    override fun onInitializeAccessibilityNodeInfo(host: View, info: AccessibilityNodeInfo) {
        super.onInitializeAccessibilityNodeInfo(host, info)
        info.className = of.name
        info.viewIdResourceName = host.context.packageName + ":id/" + id(label)
    }

    companion object {
        /** What a screen reader says for a list line: its name, its second line and (before Android 11, which has a separate state) its value. */
        fun describe(label: String, sub: String?, value: String?): String = listOf(label, sub, value).filterNot { it.isNullOrBlank() }.joinToString(", ")

        /** "Import a .iso or .zip" -> "import_a_iso_or_zip". */
        fun id(label: String) = label.lowercase(Locale.US).replace(Regex("[^a-z0-9]+"), "_").trim('_').ifEmpty { "button" }
    }
}

/** Children in lines, left to right, each line as high as its tallest; a new line when one is full. */
internal class Flow(c: Context) : ViewGroup(c) {
    private fun place(width: Int, put: Boolean): Int {
        var x = 0; var y = 0; var line = 0
        for (i in 0 until childCount) {
            val v = getChildAt(i)
            if (v.visibility == GONE) continue
            if (x > 0 && x + v.measuredWidth > width) { x = 0; y += line; line = 0 }
            if (put) v.layout(x, y, x + v.measuredWidth, y + v.measuredHeight)
            x += v.measuredWidth; line = max(line, v.measuredHeight)
        }
        return y + line
    }

    override fun onMeasure(ws: Int, hs: Int) {
        val w = MeasureSpec.getSize(ws)
        measureChildren(MeasureSpec.makeMeasureSpec(w, MeasureSpec.AT_MOST), MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED))
        var wide = 0
        for (i in 0 until childCount) wide += getChildAt(i).measuredWidth
        setMeasuredDimension(if (MeasureSpec.getMode(ws) == MeasureSpec.EXACTLY) w else minOf(w, wide), place(w, false))
    }

    override fun onLayout(ch: Boolean, l: Int, t: Int, r: Int, b: Int) { place(r - l, true) }
}

/** How much of something is done, as a line that fills. The words beside it say the same. */
internal class Bar(c: Context) : View(c) {
    /** 0 to 1. */
    var part = 0f
        set(v) { field = v.coerceIn(0f, 1f); invalidate() }
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)

    init { importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO }

    override fun onDraw(c: Canvas) {
        val r = height / 2f
        paint.color = Look.TEAL
        c.drawRoundRect(0f, 0f, width.toFloat(), height.toFloat(), r, r, paint)
        paint.color = Look.AMBER
        if (part > 0) c.drawRoundRect(0f, 0f, maxOf(height.toFloat(), width * part), height.toFloat(), r, r, paint)
    }
}
