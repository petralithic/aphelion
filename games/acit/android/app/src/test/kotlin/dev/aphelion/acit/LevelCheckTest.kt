package dev.aphelion.acit

import java.io.IOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The full read of the level archives never holds up Play and never runs twice at once. */
class LevelCheckTest {
    /** Reads for ever, until told to stop. */
    private class Slow { val began = CountDownLatch(1); val ended = CountDownLatch(1); val at = AtomicInteger(); val most = AtomicInteger()
        fun read(p: GameFiles.Progress): String {
            most.accumulateAndGet(at.incrementAndGet(), ::maxOf)
            began.countDown()
            try { while (p.update("alpha", 1, 2)) Thread.sleep(2); throw IOException("cancelled") }
            finally { at.decrementAndGet(); ended.countDown() }
        }
    }

    @Test fun playStopsTheBackgroundReadAtOnce() {
        val s = Slow(); val c = LevelCheck(s::read)
        c.ahead { throw AssertionError("not all read") }
        assertTrue(s.began.await(2, TimeUnit.SECONDS))
        val t = System.nanoTime()
        c.stop()
        assertTrue("stop() itself waits for nothing", System.nanoTime() - t < 50_000_000)
        assertTrue(s.ended.await(1, TimeUnit.SECONDS))
        assertNull(c.odd)
    }

    @Test fun onlyOneReadsAtATime() {
        val s = Slow(); val c = LevelCheck(s::read)
        repeat(5) { c.ahead { } }
        assertTrue(s.began.await(2, TimeUnit.SECONDS))
        c.stop(); c.ahead { }
        assertEquals("", c.now { _, _, _ -> false })
        c.stop()
        assertEquals(1, s.most.get())
    }

    @Test fun theImportHearsWhatDiffers() {
        val c = LevelCheck { "zolar_forest: is 5 bytes, the disc's is 178673804\n" }
        val said = c.now { _, _, _ -> true }
        assertTrue(said, said.startsWith("One level file") && "zolar_forest" in said)
        assertEquals(1, c.odd!!.size)
        assertEquals("", LevelCheck { "" }.now { _, _, _ -> true })
        assertFalse(LevelCheck { throw IOException("unreadable") }.now { _, _, _ -> true }.isNotEmpty())
    }
}
