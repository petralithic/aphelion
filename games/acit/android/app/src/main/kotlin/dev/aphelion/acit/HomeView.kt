package dev.aphelion.acit

import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min

/**
 * What the home screen shows. [verb] is on the sun, the one thing to do next; [done] is how much of the
 * ring is closed; [lines] are short facts under the title; [problem] is something wrong, in words.
 */
internal class HomeState(val verb: String, val done: Float, val title: String, val lines: List<String>, val problem: String? = null)

/** The home screen: the ring with the sun to press, the game beside it, and three quiet ways elsewhere. */
internal class HomeView(c: Context, state: HomeState, go: () -> Unit, elsewhere: List<Pair<String, () -> Unit>>) : ViewGroup(c) {
    val sun = Sun(c, state, go)
    private val brand = Brand(c)
    private val links = Flow(c)
    private val facts = LinearLayout(c).apply { orientation = LinearLayout.VERTICAL }
    private val scroll = ScrollView(c).apply { isFocusable = false; isVerticalScrollBarEnabled = false; addView(facts) }
    private var orbit = Orbit(0f, 0f, 1f)
    /** The window this is in: its width and height, and where this view starts in it. The ring goes by
     *  the window, so that the starting screen, which covers all of it, has it in the same place. */
    var frame: (() -> IntArray)? = null

    init {
        facts.addView(Look.text(c, state.title, Look.TITLE * Look.scale(c), face = Look.Face.TITLE))
        for (l in state.lines) facts.addView(Look.text(c, l, Look.BODY * Look.scale(c), Look.MIST), below(8f))
        if (state.problem != null) facts.addView(Look.text(c, state.problem, Look.BODY, Look.CORAL), below(16f))
        for ((name, open) in elsewhere) links.addView(PillButton(c, name, PillButton.Kind.QUIET, act = open))
        addView(sun); addView(scroll); addView(brand); addView(links)
    }

    private fun dp(v: Float) = Look.dp(context, v).toInt()
    private fun below(v: Float) = LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { topMargin = dp(v) }
    private fun exactly(v: Int) = MeasureSpec.makeMeasureSpec(max(0, v), MeasureSpec.EXACTLY)
    private fun most(v: Int) = MeasureSpec.makeMeasureSpec(max(0, v), MeasureSpec.AT_MOST)

    private fun factsX() = (if (width() > height()) orbit.cx + orbit.r * 1.35f else max(dp(24f).toFloat(), orbit.cx - orbit.r)).toInt()
    private fun width() = measuredWidth
    private fun height() = measuredHeight

    override fun onMeasure(ws: Int, hs: Int) {
        val w = MeasureSpec.getSize(ws); val h = MeasureSpec.getSize(hs)
        setMeasuredDimension(w, h)
        orbit = Look.orbit(w, h, resources.displayMetrics.density)
        frame?.invoke()?.let { f -> if (f[0] > 0 && (f[0] > f[1]) == (w > h)) Look.orbit(f[0], f[1], resources.displayMetrics.density).let { orbit = Orbit(it.cx - f[2], it.cy - f[3], it.r) } }
        val margin = dp(24f)
        brand.measure(most(w), most(h))
        /* the name gives way before the ways elsewhere wrap; with big text they take a second line */
        links.measure(most(w - margin - dp(10f)), most(h))
        brand.word = brand.full + links.measuredWidth + margin + dp(26f) <= w
        links.measure(most(w - margin - brand.wide() - dp(10f)), most(h))
        scroll.measure(exactly(min(w - factsX() - margin, dp(480f))), most(h - links.measuredHeight - dp(16f)))
        val side = ((orbit.r) * 2.5f).toInt()
        sun.measure(exactly(side), exactly(side))
    }

    override fun onLayout(ch: Boolean, l: Int, t: Int, r: Int, b: Int) {
        val w = r - l; val h = b - t; val top = dp(12f)
        brand.layout(dp(24f), top, dp(24f) + brand.wide(), top + links.getChildAt(0).measuredHeight)
        links.layout(w - links.measuredWidth - dp(10f), top, w - dp(10f), top + links.measuredHeight)
        val half = sun.measuredWidth / 2
        sun.layout(orbit.cx.toInt() - half, orbit.cy.toInt() - half, orbit.cx.toInt() + half, orbit.cy.toInt() + half)
        val y = if (w > h) max(links.bottom + dp(4f), (orbit.cy - scroll.measuredHeight / 2).toInt()) else (orbit.cy + orbit.r + dp(40f)).toInt()
        scroll.layout(factsX(), y, factsX() + scroll.measuredWidth, min(h - dp(8f), y + scroll.measuredHeight))
    }

    /** The emblem and the name. */
    private class Brand(c: Context) : View(c) {
        var word = true
        private val painter = OrbitPainter()
        private val d = c.resources.displayMetrics.density
        private val p = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Look.CREAM; typeface = Look.face(c, Look.Face.ROW); textSize = android.util.TypedValue.applyDimension(android.util.TypedValue.COMPLEX_UNIT_SP, Look.ROW, c.resources.displayMetrics) }
        private val size = 32 * d
        val full = (size + 10 * d + p.measureText(NAME)).toInt()
        fun wide() = if (word) full else size.toInt()
        init { contentDescription = NAME }
        override fun onMeasure(ws: Int, hs: Int) = setMeasuredDimension(wide(), size.toInt())
        override fun onDraw(c: Canvas) {
            val cy = height / 2f
            painter.emblem(c, size / 2, cy, size / 2)
            if (word) c.drawText(NAME, size + 10 * d, cy - (p.ascent() + p.descent()) / 2, p)
        }
        private companion object { const val NAME = "Aphelion" }
    }

    /** The ring, the ship and the sun, which is the button. */
    internal class Sun(c: Context, private val state: HomeState, private val go: () -> Unit) : View(c) {
        private val painter = OrbitPainter()
        private var o = Orbit(0f, 0f, 1f)
        private val label = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Look.NIGHT; typeface = Look.face(c, Look.Face.TITLE); textAlign = Paint.Align.CENTER }
        private val outline = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE; color = Look.CREAM; strokeWidth = Look.dp(c, 3f) }

        init {
            isFocusable = true; isClickable = true
            defaultFocusHighlightEnabled = false
            contentDescription = state.verb
            setOnClickListener { go() }
            accessibilityDelegate = Named(state.verb, android.widget.Button::class.java)
        }

        override fun onSizeChanged(w: Int, h: Int, ow: Int, oh: Int) {
            o = Orbit(w / 2f, h / 2f, w / 2.5f)
            Look.fit(label, state.verb, o.sunR, context)
        }

        override fun onDraw(c: Canvas) {
            painter.ring(c, o, state.done)
            painter.sun(c, o, if (isPressed) Look.CREAM else Look.AMBER)
            if (isFocused) c.drawCircle(o.sunX, o.sunY, o.sunR + Look.dp(context, 4.5f), outline)
            c.drawText(state.verb, o.sunX, o.sunY - (label.ascent() + label.descent()) / 2, label)
        }

        /** The ring and what is in it take the tap, the corners of the view don't. */
        override fun onTouchEvent(e: MotionEvent): Boolean {
            if (e.actionMasked == MotionEvent.ACTION_DOWN && hypot(e.x - o.cx, e.y - o.cy) > o.r) return false
            return super.onTouchEvent(e)
        }

        override fun drawableStateChanged() { super.drawableStateChanged(); invalidate() }
    }
}
