package dev.aphelion.acit

import java.io.File
import java.nio.file.Files
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CloudCopyTest {
    private val dir: File = Files.createTempDirectory("cloud-copy").toFile()
    @After fun clean() { dir.deleteRecursively() }

    /** A storage app's document. */
    private class Doc(@Volatile var holds: String) : CloudCopy.Document {
        @Volatile var gone = false; @Volatile var hangs = false; @Volatile var full = false
        @Volatile var reads = 0; @Volatile var writes = 0
        val asked = CountDownLatch(1)
        override fun read(): ByteArray {
            reads++; asked.countDown()
            if (hangs) Thread.sleep(60_000)
            if (gone) throw java.io.IOException("no network")
            return holds.toByteArray()
        }
        override fun write(bytes: ByteArray) { if (full) throw java.io.IOException("full"); writes++; holds = String(bytes) }
    }

    @Test fun theSyncSeesTheDocumentAndItsChangeGoesBack() {
        val doc = Doc("pc"); val c = CloudCopy(dir, doc)
        val (said, there) = c.during { val had = c.file.readText(); c.file.writeText("$had+phone"); had }
        assertEquals("pc", said); assertTrue(there); assertEquals("pc+phone", doc.holds)
        /* the push right after: the same document, and nothing new to upload */
        assertTrue(c.during { assertEquals("pc+phone", c.file.readText()) }.second)
        assertEquals(1, doc.reads); assertEquals(1, doc.writes)
    }

    @Test fun aNewDocumentIsEmpty() {
        val doc = Doc(""); val c = CloudCopy(dir, doc)
        c.during { assertEquals(0L, c.file.length()); assertTrue(c.file.isFile); c.file.writeText("phone") }
        assertEquals("phone", doc.holds)
    }

    /** Out of reach is never an empty copy, and never overwritten. */
    @Test fun aDocumentThatCantBeReadLeavesNoFolder() {
        val doc = Doc("pc"); val c = CloudCopy(dir, doc)
        c.during { }
        val again = CloudCopy(dir, doc)
        doc.gone = true
        again.during { assertFalse(again.file.parentFile!!.exists()) }
        assertEquals("pc", doc.holds); assertEquals(0, doc.writes)
    }

    @Test fun aChangeThatDidntArriveIsSaidAndSentTheNextTime() {
        val doc = Doc("pc").apply { full = true }; val c = CloudCopy(dir, doc)
        assertFalse(c.during { c.file.writeText("phone") }.second)
        doc.full = false
        assertTrue(c.during { assertEquals("read anew", "pc", c.file.readText()); c.file.writeText("phone") }.second)
        assertEquals("phone", doc.holds)
    }

    @Test fun playDoesntWaitForASlowDocument() {
        val doc = Doc("pc").apply { hangs = true }; val c = CloudCopy(dir, doc)
        val ran = CountDownLatch(1)
        val t = Thread { c.during { ran.countDown() } }.apply { start() }
        assertTrue(doc.asked.await(2, TimeUnit.SECONDS))
        c.hurryUp(true)
        assertTrue(ran.await(2, TimeUnit.SECONDS)); t.join(2000)
        c.during { }
        assertEquals("none starts", 1, doc.reads)
        c.hurryUp(false); doc.hangs = false
        c.during { assertEquals("pc", c.file.readText()) }
    }
}
