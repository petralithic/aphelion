package dev.aphelion.acit

import java.io.File
import java.nio.file.Files
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** From Play to the game: what may never happen in another order, and what may never be waited for. */
class PlayTest {
    private class Net(var answer: String = "ok") {
        @Volatile var hurried = false
        val asked = java.util.concurrent.atomic.AtomicInteger()
        /** While set, a fetch blocks as on a device that is off, until hurried. */
        @Volatile var off = false
        fun fetch(): String {
            asked.incrementAndGet()
            while (off && !hurried) Thread.sleep(5)
            return if (off) "missed 1" else answer
        }
    }

    private var clock = 0L
    private fun gate(n: Net) = SyncGate(n::fetch, { n.hurried = it }, { clock })
    private fun wait(what: String, f: () -> Boolean) { repeat(400) { if (f()) return; Thread.sleep(5) }; throw AssertionError(what) }

    private class Steps(val done: MutableList<String>, val sync: SyncGate.State = SyncGate.State.OFF, val moved: String = "") : PlayFlow.Steps {
        var status = "ok"; var filesMissing = false; var backupFails = false
        override fun oldGameGone() { done.add("old game gone") }
        override fun status() = status
        override fun check() = GameCheck().apply { expectedFiles = 1; if (filesMissing) missing.add("a") }
        override fun settleSync(): SyncGate.State { done.add("sync"); return sync }
        override fun backUp() { Thread.sleep(50); if (backupFails) throw java.io.IOException("disk full"); done.add("backup") }
        override fun bringIn(): String { done.add("bring in"); return moved }
        override fun writeEnv() { done.add("env") }
    }

    @Test fun savesAreBackedUpBeforeAnythingChangesThem() {
        val done = CopyOnWriteArrayList<String>()
        assertTrue(PlayFlow(Steps(done)) {}.run(false) is PlayFlow.Result.Ready)
        assertTrue(done.indexOf("backup") < done.indexOf("bring in"))
        assertEquals("old game gone", done.first())
        assertEquals("env", done.last())
    }

    @Test fun aFailedBackupStopsTheStart() {
        val done = CopyOnWriteArrayList<String>()
        val r = PlayFlow(Steps(done).apply { backupFails = true }) {}.run(false)
        assertTrue((r as PlayFlow.Result.Failed).message.let { "backed up" in it && "disk full" in it })
        assertFalse("bring in" in done || "env" in done)
    }

    @Test fun missingFilesAskFirstAndAnywayStarts() {
        val done = CopyOnWriteArrayList<String>()
        val s = Steps(done).apply { filesMissing = true }
        assertTrue(PlayFlow(s) {}.run(false) is PlayFlow.Result.Missing)
        assertEquals(listOf("old game gone"), done.distinct())
        assertTrue(PlayFlow(s) {}.run(true) is PlayFlow.Result.Ready)
        s.status = "No game added yet."
        assertTrue(PlayFlow(s) {}.run(false) is PlayFlow.Result.NotReady)
    }

    @Test fun leavingWhileItPreparesStartsNothing() {
        val done = CopyOnWriteArrayList<String>()
        val f = PlayFlow(Steps(done)) {}
        f.cancelled = true
        assertEquals(PlayFlow.Result.Cancelled, f.run(false))
        assertEquals(listOf("old game gone"), done.distinct())
    }

    @Test fun aSaveThatMightBeOpenElsewhereIsLeftAlone() {
        val done = CopyOnWriteArrayList<String>()
        val r = PlayFlow(Steps(done, SyncGate.State.STUCK)) {}.run(false) as PlayFlow.Result.Ready
        assertFalse("bring in" in done)
        assertTrue(r.note!!.contains("skipped"))
    }

    @Test fun theNoteSaysWhenSyncDidNothing() {
        assertEquals(null, PlayFlow.note(SyncGate.State.OFF, ""))
        assertEquals(null, PlayFlow.note(SyncGate.State.SYNCED, ""))
        assertTrue(PlayFlow.note(SyncGate.State.MISSED, "")!!.contains("out of reach"))
        assertTrue(PlayFlow.note(SyncGate.State.SKIPPED, "")!!.contains("skipped"))
        assertEquals("pull: slot 1", PlayFlow.note(SyncGate.State.SKIPPED, "pull: slot 1"))
    }

    @Test fun playNeverWaitsForADeviceThatIsOff() {
        val n = Net().apply { off = true }; val g = gate(n)
        g.ahead()
        wait("asked") { n.asked.get() == 1 }
        val t = System.nanoTime()
        assertEquals(SyncGate.State.SKIPPED, g.settle(100))
        assertTrue((System.nanoTime() - t) / 1_000_000 < 1000)
        /* nothing starts while the game may be running */
        g.ahead(); g.later { n.asked.addAndGet(100) }
        assertEquals("error: the game is starting", g.alone { "x" })
        Thread.sleep(50)
        assertEquals(1, n.asked.get())
        g.release()
        assertFalse(n.hurried)
    }

    @Test fun anAnswerFromTheHomeScreenIsUsed() {
        val n = Net(); val g = gate(n)
        g.ahead(); wait("answered") { g.state == SyncGate.State.SYNCED }
        assertEquals(SyncGate.State.SYNCED, g.settle(1000)); assertEquals(1, n.asked.get())
        g.release()
        clock += 30_000   /* the other device may have saved since */
        assertEquals(SyncGate.State.SYNCED, g.settle(1000)); assertEquals(2, n.asked.get())
        g.release()
        n.answer = "missed 1"; clock += 30_000
        assertEquals(SyncGate.State.MISSED, g.settle(1000)); g.release()
        clock += 30_000   /* off half a minute ago: not worth another second */
        assertEquals(SyncGate.State.MISSED, g.settle(1000)); assertEquals(3, n.asked.get())
        g.release()
    }

    @Test fun theCloudCopyAnswersForADeviceThatIsOff() {
        val n = Net("cloud 1"); val g = gate(n)
        assertEquals(SyncGate.State.CLOUD, g.settle(1000)); g.release()
        assertEquals(null, PlayFlow.note(SyncGate.State.CLOUD, ""))
        clock += 30_000; n.answer = "missed 0"
        assertEquals(SyncGate.State.NO_CLOUD, g.settle(1000)); g.release()
        assertTrue(PlayFlow.note(SyncGate.State.NO_CLOUD, "")!!.contains("cloud copy"))
    }

    @Test fun anAnswerThatWasCutShortIsAskedForAgain() {
        val n = Net().apply { off = true }; val g = gate(n)
        assertEquals(SyncGate.State.SKIPPED, g.settle(50))
        assertEquals("not known to be off", null, g.state)
        g.release()
        n.off = false   /* it was on, only slow */
        assertEquals(SyncGate.State.SYNCED, g.settle(1000))
        assertEquals(2, n.asked.get())
        g.release()
    }

    @Test fun aNewlyPairedDeviceIsAsked() {
        val n = Net("off"); val g = gate(n)
        assertEquals(SyncGate.State.OFF, g.settle(1000)); g.release()
        g.alone { n.answer = "ok"; "paired" }
        assertEquals(SyncGate.State.SYNCED, g.settle(1000))
        g.release()
    }

    @Test fun withNothingPairedItLooksOnUntilTheLauncherIsLeft() {
        val n = Net("off"); val g = gate(n)
        g.ahead(); wait("answered") { g.state == SyncGate.State.OFF }
        n.off = true
        wait("looks again") { g.ahead(); n.asked.get() == 2 }
        g.rest()
        wait("let go") { !n.hurried }
        assertEquals("x", g.alone { "x" })
    }

    @Test fun aDeviceWithSavesIsAskedAboutAndHoldsNothingUp() {
        val n = Net("ask\tab12\tPC"); val g = gate(n)
        assertEquals(SyncGate.State.ASKS, g.settle(1000))
        assertEquals(Pair("ab12", "PC"), g.asks)
        assertEquals(null, PlayFlow.note(SyncGate.State.ASKS, ""))
        g.release()
        n.answer = "ok"
        g.anew(); wait("asked again") { g.state == SyncGate.State.SYNCED }
        assertEquals(null, g.asks)
    }

    @Test fun aRunningPushEndsBeforeTheGameOpens() {
        val n = Net(); val g = gate(n); val started = CountDownLatch(1)
        val pushing = java.util.concurrent.atomic.AtomicBoolean()
        g.later { pushing.set(true); started.countDown(); while (!n.hurried) Thread.sleep(5); pushing.set(false) }
        started.await(2, TimeUnit.SECONDS)
        g.settle(50)
        assertFalse(pushing.get())
    }

    @Test fun aPairingRunsAloneAndReturnsItsResult() {
        val n = Net().apply { off = true }; val g = gate(n)
        g.ahead(); wait("asked") { n.asked.get() == 1 }
        assertEquals("paired", g.alone { "paired" })
        assertFalse(n.hurried)
        assertEquals("error: x", g.alone { throw IllegalStateException("x") })
    }

    @Test fun theCheckIsMadeAgainOnlyWhenAFolderChanged() {
        val d = Files.createTempDirectory("gamecheck").toFile()
        try {
            val sub = File(d, "USRDIR").apply { mkdir() }; val f = File(sub, "a").apply { writeText("x") }
            sub.setLastModified(1_000_000)
            val look = listOf(d, sub, File(d, "EBOOT.elf"))
            val was = GameCheck.stamp(1, look)
            assertEquals(was, GameCheck.stamp(1, look))
            assertNotEquals(was, GameCheck.stamp(2, look))
            f.delete()
            assertNotEquals("a file is gone", was, GameCheck.stamp(1, look))
        } finally { Store.deleteTree(d) }
    }
}
