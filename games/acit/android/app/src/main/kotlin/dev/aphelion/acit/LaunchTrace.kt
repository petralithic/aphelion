package dev.aphelion.acit

import android.os.SystemClock
import android.util.Log

/**
 * How long each step from Play to the game's first frame takes, one log line per step
 * (`adb logcat -s acit-launch`). The launcher and the game are two processes: the time of the tap
 * goes along in the intent ([EXTRA]), on the clock both share.
 */
internal object LaunchTrace {
    const val EXTRA = "launchTapAt"
    private const val TAG = "acit-launch"

    /** When Play was pressed (SystemClock.elapsedRealtime), 0 before that. */
    @Volatile var tapAt = 0L

    fun begin(what: String) { tapAt = SystemClock.elapsedRealtime(); Log.i(TAG, "$what +0 ms") }

    fun mark(what: String) {
        val t = tapAt
        if (t > 0) Log.i(TAG, "$what +${SystemClock.elapsedRealtime() - t} ms")
    }
}
