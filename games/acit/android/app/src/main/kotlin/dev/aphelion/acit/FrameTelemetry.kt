package dev.aphelion.acit

import kotlin.math.min

/** Native counter deltas. These are interval averages, never individual frame-time measurements. */
internal class FrameTelemetry {
    private val values = FloatArray(CAPACITY)
    private val times = LongArray(CAPACITY)
    private var first = 0
    private var count = 0
    private var flips = -1L
    private var presents = -1L
    private var micros = 0L
    private var bridge = false
    private var valid = false
    private var fps = Float.NaN
    private var presentedFps = Float.NaN
    private var frameMs = Float.NaN
    private var weapon = -1L
    private var sampleWindowMs = 0L

    class Snapshot(val bridge: Boolean, val hasFrameSample: Boolean, val fps: Float, val presentedFps: Float,
                   val frameMs: Float, val weapon: Long, val sampleWindowMs: Long, val sampleLowFps10s: Float,
                   private val history: FloatArray, private val historyAgeMs: LongArray) {
        fun historySize() = history.size
        fun historyAt(index: Int) = history[index]
        fun historyAgeMs(index: Int) = historyAgeMs[index]
    }

    fun unavailable() { bridge = false; reset(); weapon = -1 }

    private fun reset() {
        valid = false; fps = Float.NaN; presentedFps = Float.NaN; frameMs = Float.NaN
        flips = -1; presents = -1; micros = 0; first = 0; count = 0; sampleWindowMs = 0
    }

    fun accept(counters: LongArray?) {
        if (counters == null || counters.size < 4 || counters[0] < 0 || counters[1] < 0 || counters[2] <= 0) { unavailable(); return }
        bridge = true; weapon = counters[3]
        // New native snapshots include readiness flags. JNI availability alone does
        // not mean guest rendering has started; do not invent a startup zero FPS.
        if (counters.size >= 13 && (counters[4] and 64L) == 0L) { reset(); weapon = -1; return }
        val dt = counters[2] - micros; val game = delta(counters[0], flips); val shown = delta(counters[1], presents)
        if (flips >= 0 && dt in 1..2500000 && game >= 0 && shown >= 0) {
            val rate = game * 1000000f / dt; val renderRate = shown * 1000000f / dt
            if (rate.isFinite() && rate <= 1000 && renderRate.isFinite() && renderRate <= 1000) {
                valid = true; fps = rate; presentedFps = renderRate; frameMs = if (game > 0) dt / (1000f * game) else Float.NaN
                sampleWindowMs = dt / 1000
                while (count > 0 && counters[2] - times[first] > 60000000) { first = (first + 1) % CAPACITY; count-- }
                if (count == CAPACITY) { first = (first + 1) % CAPACITY; count-- }
                val index = (first + count++) % CAPACITY; values[index] = fps; times[index] = counters[2]
            } else reset()
        } else reset()
        flips = counters[0]; presents = counters[1]; micros = counters[2]
    }

    fun snapshot(): Snapshot {
        val history = FloatArray(count); val ages = LongArray(count); var low = Float.NaN
        for (i in 0 until count) {
            val index = (first + i) % CAPACITY; history[i] = values[index]
            ages[i] = (micros - times[index]) / 1000
            if (micros - times[index] <= 10000000) low = if (low.isNaN()) values[index] else min(low, values[index])
        }
        return Snapshot(bridge, valid, fps, presentedFps, frameMs, weapon, sampleWindowMs, low, history, ages)
    }

    private companion object {
        const val CAPACITY = 120
        fun delta(current: Long, previous: Long): Long {
            if (previous < 0) return -1
            if (current >= previous) return current - previous
            // The game exposes unsigned 32-bit cumulative counters. Only treat an edge crossing as wrap.
            return if (previous in 0xf0000000L..0xffffffffL && current <= 0x0fffffffL) (current - previous) and 0xffffffffL else -1
        }
    }
}
