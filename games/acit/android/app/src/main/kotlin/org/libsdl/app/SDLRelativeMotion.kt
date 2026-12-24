package org.libsdl.app

import android.view.InputDevice
import android.view.MotionEvent

/**
 * Aphelion: consume every relative sample in a coalesced Android event without
 * allocating or making a JNI call for every historical mouse report.
 */
internal object SDLRelativeMotion {
    fun isPointer(event: MotionEvent): Boolean =
        event.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE) ||
            event.isFromSource(InputDevice.SOURCE_MOUSE) ||
            event.isFromSource(InputDevice.SOURCE_TOUCHPAD)

    fun x(event: MotionEvent): Float =
        sumAxis(event, if (event.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE)) MotionEvent.AXIS_X else MotionEvent.AXIS_RELATIVE_X)

    fun y(event: MotionEvent): Float =
        sumAxis(event, if (event.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE)) MotionEvent.AXIS_Y else MotionEvent.AXIS_RELATIVE_Y)

    fun sumAxis(event: MotionEvent, axis: Int): Float {
        var sum = 0.0
        for (i in 0 until event.historySize) {
            val sample = event.getHistoricalAxisValue(axis, 0, i)
            if (sample.isFinite()) sum += sample
        }
        val current = event.getAxisValue(axis, 0)
        if (current.isFinite()) sum += current
        return sum.coerceIn(-32768.0, 32768.0).toFloat()
    }
}
