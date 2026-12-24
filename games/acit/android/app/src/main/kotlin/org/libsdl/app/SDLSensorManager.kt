// Kotlin port of SDL 3.4.22's Android Java glue (zlib license).
package org.libsdl.app

import android.hardware.Sensor
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.util.Log

/**
 * Serializes sensor listener registration. Registering from several threads at once threw
 * ConcurrentModificationException on Android 16 (Samsung Tab S9 Ultra), so each call retries a few times.
 */
internal object SDLSensorManager {
    private const val RETRY_COUNT = 3

    @Synchronized
    fun registerListener(manager: SensorManager, listener: SensorEventListener, sensor: Sensor?, samplingPeriodUs: Int) {
        retrying("registering") { manager.registerListener(listener, sensor, samplingPeriodUs, null) }
    }

    @Synchronized
    fun unregisterListener(manager: SensorManager, listener: SensorEventListener, sensor: Sensor?) {
        retrying("unregistering") { manager.unregisterListener(listener, sensor) }
    }

    private inline fun retrying(what: String, op: () -> Unit) {
        repeat(RETRY_COUNT + 1) { attempt ->
            try {
                op()
                return
            } catch (_: ConcurrentModificationException) {
                if (attempt < RETRY_COUNT) {
                    try {
                        Thread.sleep(1)
                    } catch (_: InterruptedException) {
                    }
                }
            }
        }
        Log.v("SDL", "Multiple ConcurrentModificationException caught while $what sensor listener, canceling operation")
    }
}
