package org.libsdl.app

/**
 * Aphelion: Android capture is asynchronous. A request is not a granted capture.
 * Kept free of Android dependencies so lifecycle races can be host tested.
 */
internal class SDLPointerCaptureState {
    private var generation = 0L
    private var requested = false
    private var captured = false

    @Synchronized
    fun request(enabled: Boolean): Long {
        requested = enabled
        if (!enabled) captured = false
        return ++generation
    }

    @Synchronized
    fun isCurrent(token: Long): Boolean = generation == token

    @Synchronized
    fun isRequested(): Boolean = requested

    @Synchronized
    fun isCaptured(): Boolean = captured

    @Synchronized
    fun changed(hasCapture: Boolean): Boolean {
        captured = requested && hasCapture
        if (!hasCapture) {
            requested = false
            ++generation // invalidate queued requests after focus/capture loss
        }
        return captured
    }
}
