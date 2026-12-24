package org.libsdl.app

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Android's pointer capture arrives asynchronously: a request is not a granted capture. */
class SDLPointerCaptureStateTest {
    @Test
    fun aGrantAfterARequestCaptures() {
        val s = SDLPointerCaptureState()
        val token = s.request(true)
        assertTrue(s.isRequested())
        assertFalse(s.isCaptured())
        assertTrue(s.changed(true))
        assertTrue(s.isCaptured())
        assertTrue(s.isCurrent(token))
    }

    @Test
    fun aGrantNobodyAskedForIsRefused() {
        val s = SDLPointerCaptureState()
        assertFalse(s.changed(true))
        assertFalse(s.isCaptured())
    }

    @Test
    fun aLaterReleaseSupersedesAQueuedGrab() {
        val s = SDLPointerCaptureState()
        val grab = s.request(true)
        val release = s.request(false)
        assertFalse(s.isCurrent(grab))
        assertTrue(s.isCurrent(release))
        assertFalse(s.changed(true))
    }

    @Test
    fun losingCaptureInvalidatesQueuedRequests() {
        val s = SDLPointerCaptureState()
        val token = s.request(true)
        s.changed(true)
        assertFalse(s.changed(false))
        assertFalse(s.isRequested())
        assertFalse(s.isCurrent(token))
    }
}
