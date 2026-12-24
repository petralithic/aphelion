package dev.aphelion.acit

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.os.SystemClock
import android.view.MotionEvent
import android.view.ViewGroup
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import kotlin.math.max
import kotlin.math.min

/**
 * Something is under way: the home screen's ring and sun, and beside them what is happening. From the
 * tap on Play to the game's first frame the sun says "Starting"; the launcher shows that at once, and
 * the game's window (another process) opens on the same view, so the change between the two
 * doesn't show, and takes it away when the game has drawn. An import closes the ring by how much is
 * copied ([progress]) and can be stopped ([stop]).
 */
internal class StartingView(c: Context, heading: String, line: String, note: String? = null, private var word: String = "Starting", stop: (() -> Unit)? = null) : ViewGroup(c) {
    private val painter = OrbitPainter()
    private var orbit = Orbit(0f, 0f, 1f)
    private var ground = Paint()
    private val label = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Look.NIGHT; typeface = Look.face(c, Look.Face.TITLE); textAlign = Paint.Align.CENTER }
    private val moving = ValueAnimator.areAnimatorsEnabled()
    private val col = LinearLayout(c).apply { orientation = LinearLayout.VERTICAL }
    private val scroll = ScrollView(c).apply { isFocusable = false; isVerticalScrollBarEnabled = false; addView(col) }
    private val lineView: TextView
    private val noteView: TextView
    private var next: String? = null
    private val showNext = Runnable { next?.let { lineView.text = it }; next = null }
    private var done = -1f   /* how much of it; below 0 while there is no telling */
    val stopButton: PillButton?

    init {
        setWillNotDraw(false)
        isClickable = true   /* nothing under it takes a tap */
        col.addView(Look.text(c, heading, Look.TITLE * Look.scale(c), face = Look.Face.TITLE))
        lineView = Look.text(c, line, Look.BODY * Look.scale(c), Look.MIST)
        lineView.accessibilityLiveRegion = ACCESSIBILITY_LIVE_REGION_POLITE
        col.addView(lineView, c.below(8f))
        noteView = Look.text(c, "", Look.SMALL)
        col.addView(noteView, c.below(16f))
        stopButton = stop?.let { PillButton(c, "Stop", PillButton.Kind.PLAIN, act = it) }
        if (stopButton != null) col.addView(stopButton, c.below(16f, LayoutParams.WRAP_CONTENT).apply { leftMargin = -c.dp(Plate.INSET) })
        addView(scroll)
        note(note)
    }

    private fun dp(v: Float) = context.dp(v)

    /** What is happening now. A step over in a moment isn't shown: the line would only flicker. */
    fun say(line: String) {
        /* Said again and again while it lasts: the wait starts once, or it would never show. */
        if (line == (next ?: lineView.text.toString())) return
        next = line
        removeCallbacks(showNext)
        postDelayed(showNext, 250)
    }

    /** Something worth knowing, under the line; null for nothing. */
    fun note(s: String?) { noteView.text = s.orEmpty(); noteView.visibility = if (s.isNullOrEmpty()) GONE else VISIBLE }

    /** How much is done, 0 to 1. */
    fun progress(part: Float, line: String, small: String?) {
        next = null; removeCallbacks(showNext)
        done = part.coerceIn(0f, 1f)
        word = "${(done * 100).toInt()}%"
        lineView.text = line; note(small)
        Look.fit(label, word, orbit.sunR, context)
        invalidate()
    }

    override fun onMeasure(ws: Int, hs: Int) {
        val w = MeasureSpec.getSize(ws); val h = MeasureSpec.getSize(hs)
        setMeasuredDimension(w, h)
        orbit = Look.orbit(w, h, resources.displayMetrics.density)
        val room = if (w > h) h - 2 * dp(16f) else h - below() - dp(16f)
        scroll.measure(MeasureSpec.makeMeasureSpec(max(0, min(w - left(w, h) - dp(24f), dp(480f))), MeasureSpec.EXACTLY),
            MeasureSpec.makeMeasureSpec(max(0, room), MeasureSpec.AT_MOST))
    }

    private fun left(w: Int, h: Int) = (if (w > h) orbit.cx + orbit.r * 1.35f else max(dp(24f).toFloat(), orbit.cx - orbit.r)).toInt()
    private fun below() = (orbit.cy + orbit.r + dp(40f)).toInt()

    override fun onLayout(ch: Boolean, l: Int, t: Int, r: Int, b: Int) {
        val w = r - l; val h = b - t
        val x = left(w, h)
        val y = if (w > h) (orbit.cy - scroll.measuredHeight / 2).toInt().coerceAtMost(h - dp(16f) - scroll.measuredHeight) else below()
        scroll.layout(x, y, x + scroll.measuredWidth, y + scroll.measuredHeight)
        ground = Look.ground(w, h, orbit)
        Look.fit(label, word, orbit.sunR, context)
    }

    override fun onDraw(c: Canvas) {
        c.drawPaint(ground)
        /* The ship goes round while there is no telling how long it takes. Its place follows the clock,
         * so the launcher's and the game's are at the same point. */
        val turning = done < 0 && moving
        painter.ring(c, orbit, if (done < 0) 1f else done, if (turning) SystemClock.uptimeMillis() % TURN_MS / TURN_MS.toFloat() else 0f)
        painter.sun(c, orbit)
        c.drawText(word, orbit.sunX, orbit.sunY - (label.ascent() + label.descent()) / 2, label)
        if (turning) postInvalidateOnAnimation()
    }

    @Suppress("ClickableViewAccessibility")
    override fun onTouchEvent(e: MotionEvent) = true

    private companion object { const val TURN_MS = 3600L }
}
