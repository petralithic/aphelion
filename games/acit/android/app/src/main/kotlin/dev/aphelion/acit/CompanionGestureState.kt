package dev.aphelion.acit

/** UI transaction lifetime only; the native controller separately validates gameplay. */
internal class CompanionGestureState {
    var choosing = false
    var latched = false
    var pointerId = -1
    private var deadline = 0L

    fun canContinue(radialTarget: Boolean) = choosing && latched && radialTarget
    fun begin(now: Long) { choosing = true; latched = false; deadline = now + 10000 }
    fun pointer(id: Int) { pointerId = id; latched = false }
    fun release(id: Int, pageZone: Boolean, validDirection: Boolean): Int {
        if (!choosing || pointerId != id) { reset(); return CANCEL }
        pointerId = -1
        if (pageZone) { latched = true; return KEEP_OPEN }
        reset(); return if (validDirection) COMMIT else CANCEL
    }
    fun latch() { if (choosing) { latched = true; pointerId = -1 } }
    fun expired(now: Long) = choosing && now >= deadline
    fun reset() { choosing = false; latched = false; pointerId = -1; deadline = 0 }

    companion object { const val CANCEL = 0; const val COMMIT = 1; const val KEEP_OPEN = 2 }
}
