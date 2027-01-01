package dev.aphelion.acit

import java.io.File
import java.nio.file.Files
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Get the update's order, stops and carrying on, with made-up answers for its native half. */
class UpdateJobTest {
    private val dir: File = Files.createTempDirectory("update").toFile()
    private val work = File(dir, "work")
    private var online = true
    private var lost = 0
    private var clock = 1_000_000L
    private var put = 0
    private val answers = ArrayDeque<() -> String>()

    private val job = UpdateJob(work, object : UpdateJob.Io {
        override fun around(all: () -> Unit) = all()
        override fun run(progress: GameFiles.Progress): String { progress.update("Downloading", 500, 1000); return answers.removeFirst()() }
        override fun online(anyNetwork: Boolean) = online
        override fun drops() = lost
        override fun pause(ms: Long) { clock += ms; paused() }
        override fun now() = clock
        override fun needed() = put == 0
        override fun put(ready: File) { put++ }
    })
    private var paused: () -> Unit = {}

    @After fun clear() = Store.deleteTree(dir)

    private fun go() { assertTrue(job.begin()); job.go(false) }
    private fun ended() = job.state as UpdateJob.State.Ended

    @Test fun whatIsReadyIsPutInPlaceAndTheFolderCleared() {
        answers.add { "done\n0\n$work/ready" }
        go()
        assertTrue(job.state is UpdateJob.State.Done)
        assertEquals(1, put); assertFalse(work.exists())
    }

    @Test fun aLostConnectionCarriesOnByItself() {
        answers.add { online = false; lost++; "again\n0\nno connection" }
        answers.add { "done\n0\nx" }
        var n = 0
        paused = { if (++n == 5) online = true }
        go()
        assertTrue(job.state is UpdateJob.State.Done)
    }

    @Test fun aConnectionThatStaysAwayIsLeftForTheNextStart() {
        answers.add { online = false; "again\n0\nno connection" }
        go()
        assertEquals("no connection", ended().said)
        assertEquals(0L, job.left()!!.until)
    }

    @Test fun aProblemWithTheConnectionFineIsTold() {
        answers.add { "again\n0\nThe disk is full." }
        go()
        assertEquals("The disk is full.", ended().said)
        assertNull("it doesn't start again by itself", job.left())
    }

    @Test fun aPauseIsKeptForLater() {
        answers.add { "wait\n60\n" }
        go()
        assertEquals(clock + 60_000, (job.state as UpdateJob.State.Waiting).until)
        assertEquals(clock + 60_000, job.left()!!.until)
        job.stop()
        assertNull(job.left()); assertFalse(ended().problem)
    }

    @Test fun stopKeepsWhatIsThereButNotTheWish() {
        answers.add { File(work, "update.pkg").writeText("half"); job.stop(); "stopped\n0\n" }
        go()
        assertEquals(UpdateJob.STOPPED, ended().said)
        assertTrue(job.begun()); assertNull(job.left())
    }

    @Test fun whatBreaksInsideIsNotShown() {
        answers.add { throw RuntimeException("panicked at src/lib.rs:1") }
        go()
        assertEquals(UpdateJob.BROKEN, ended().said)
    }

    @Test fun onlyOneAtATime() { assertTrue(job.begin()); assertFalse(job.begin()) }

    private fun ready() = File(dir, "work/ready").also { r ->
        File(r, "USRDIR").mkdirs(); File(r, "PARAM.SFO").writeText("new"); File(r, "USRDIR/EBOOT.elf").writeText("program")
    }
    private val update = File(dir, "dev_hdd0/game/BCUS98124")
    private val program = File(dir, "program/EBOOT.elf")

    @Test fun bothPartsGoWhereTheGameReadsThem() {
        GetUpdate.place(ready(), update, program, { false }, { false })
        assertEquals("new", File(update, "PARAM.SFO").readText()); assertEquals("program", program.readText())
        assertFalse(File(update, "USRDIR/EBOOT.elf").exists())
    }

    @Test fun whatIsGoodStays() {
        update.mkdirs(); File(update, "PARAM.SFO").writeText("the player's")
        GetUpdate.place(ready(), update, program, { true }, { false })
        assertEquals("the player's", File(update, "PARAM.SFO").readText()); assertEquals("program", program.readText())
    }

    @Test fun theStepsStartWithTheUpdateWhereTheAppGetsIt() {
        val all = Step.entries.toSet()
        assertEquals(listOf(Step.UPDATE, Step.FILE, Step.GAME), Step.order(public = true, get = true, bad = all))
        assertEquals(listOf(Step.UPDATE, Step.PROGRAM, Step.GAME), Step.order(public = false, get = true, bad = setOf(Step.PROGRAM)))
        assertEquals(Step.OWN, Step.order(public = false, get = false, bad = all))
        assertEquals(Step.PUBLIC, Step.order(public = true, get = false, bad = all))
        assertEquals("no update, none asked for", listOf(Step.GAME, Step.PROGRAM), Step.order(public = false, get = true, bad = all, updates = false))
    }

    @Test fun aGameFileIsAskedForBeforePlay() {
        assertEquals(Store.NextStep.ADD_FILE, Store.nextStep(GameProgram.NOT_ADDED))
        assertEquals(Store.NextStep.ADD_FILE, Store.nextStep(GameProgram.OTHER_VERSION))
        assertTrue(FolderScan.stillNeeded(GameProgram.NOT_ADDED, FolderScan.Way.BUTTON).startsWith("Still needed: your game file."))
        assertEquals("Still needed: update 1.20. Get the update brings it, ready to use.", FolderScan.stillNeeded(Store.updateMissing("x"), FolderScan.Way.BUTTON))
    }

    @Test fun archivesAreKnownByTheirFirstBytes() {
        fun head(vararg b: Int) = ByteArray(b.size) { b[it].toByte() }
        assertEquals(FolderScan.Kind.SEVEN_ZIP, FolderScan.kind(head(0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C)))
        assertEquals(FolderScan.Kind.RAR, FolderScan.kind(head(0x52, 0x61, 0x72, 0x21, 0x1A, 0x07)))
        assertEquals(FolderScan.Kind.ZIP, FolderScan.kind(head(0x50, 0x4B, 3, 4, 0, 0)))
        assertNull(FolderScan.kind(head(0, 0, 0)))
        /* Sony's own: the update, its program still locked, and the program decrypted. */
        assertEquals(FolderScan.Kind.PACKAGE, FolderScan.kind(head(0x7F, 0x50, 0x4B, 0x47, 0x80, 0)))
        assertEquals(FolderScan.Kind.LOCKED, FolderScan.kind(head(0x53, 0x43, 0x45, 0, 0, 0)))
        assertEquals(FolderScan.Kind.PROGRAM, FolderScan.kind(head(0x7F, 0x45, 0x4C, 0x46, 2, 2)))
    }

    @Test fun aPickedFileIsKnownWhateverItsSize() {
        for (size in listOf(4, 6, 20_000)) {
            val update = ByteArray(size).also { byteArrayOf(0x7F, 0x50, 0x4B, 0x47).copyInto(it) }
            assertEquals(FolderScan.Kind.PACKAGE, FolderScan.kind(Store.readHead(update.inputStream(), 6)))
        }
    }
}
