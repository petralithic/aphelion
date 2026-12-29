package dev.aphelion.acit

import android.graphics.Rect
import android.os.Build
import android.view.RoundedCorner
import android.view.WindowInsets
import kotlin.math.max
import kotlin.math.roundToInt

/**
 * The part of the screen clear of a camera cutout, a curved (waterfall) edge and rounded corners:
 * left, top, right and bottom insets in pixels. From Android 15 an app targeting it is drawn edge
 * to edge, under all of them.
 */
internal object SafeArea {
    /** side and edge: how much of the largest corner radius to keep clear at the sides and at the top and bottom. */
    fun of(ins: WindowInsets, side: Float, edge: Float): IntArray {
        var l = 0; var t = 0; var r = 0; var b = 0
        if (Build.VERSION.SDK_INT >= 30) {
            val c = ins.getInsets(WindowInsets.Type.displayCutout())   /* includes waterfall edges */
            l = c.left; t = c.top; r = c.right; b = c.bottom
        } else ins.displayCutout?.let { c ->
            l = c.safeInsetLeft; t = c.safeInsetTop; r = c.safeInsetRight; b = c.safeInsetBottom
        }
        if (Build.VERSION.SDK_INT >= 31) {
            var rad = 0
            for (pos in intArrayOf(RoundedCorner.POSITION_TOP_LEFT, RoundedCorner.POSITION_TOP_RIGHT,
                    RoundedCorner.POSITION_BOTTOM_LEFT, RoundedCorner.POSITION_BOTTOM_RIGHT))
                ins.getRoundedCorner(pos)?.let { rad = max(rad, it.radius) }
            val s = (rad * side).roundToInt(); val e = (rad * edge).roundToInt()
            l = max(l, s); r = max(r, s); t = max(t, e); b = max(b, e)
        }
        return intArrayOf(l, t, r, b)
    }

    /** The cutout at the left and at the right side, in pixels of the window; empty where there is none. */
    fun sides(ins: WindowInsets): Array<Rect> {
        val c = ins.displayCutout ?: return arrayOf(Rect(), Rect())
        return arrayOf(c.boundingRectLeft, c.boundingRectRight)
    }
}
