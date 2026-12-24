package dev.aphelion.acit

import kotlin.math.PI
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.hypot
import kotlin.math.sin

/** Geometry only: directions are controller input, never inventory positions. */
internal object CompanionRadial {
    fun direction(x: Float, y: Float, innerRadius: Float, outerRadius: Float): Int {
        if (!x.isFinite() || !y.isFinite() || innerRadius < 0 || outerRadius <= innerRadius) return -1
        val distance = hypot(x.toDouble(), y.toDouble())
        if (distance < innerRadius || distance > outerRadius) return -1
        val angle = atan2(y.toDouble(), x.toDouble()) + PI / 2 + PI / 8
        return (floor(angle / (PI / 4)).toInt() + 8) and 7
    }
    fun x(direction: Int): Float = sin(direction * PI / 4).toFloat()
    fun y(direction: Int): Float = -cos(direction * PI / 4).toFloat()
}
