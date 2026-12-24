package dev.aphelion.acit

import java.io.File
import java.io.IOException
import java.nio.file.Files
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Test

class BundledTest {
    @Test fun theProgramInTheAppIsPutInPlaceWholeOrNotAtAll() {
        val d = Files.createTempDirectory("bundled").toFile()
        try {
            val target = File(d, "program/EBOOT.elf")
            assertThrows(IOException::class.java) { Bundled.program("abd".byteInputStream(), target, ABC) }
            assertFalse(target.exists())
            Bundled.program("abc".byteInputStream(), target, ABC)
            assertEquals("abc", target.readText())
            assertEquals("no leftovers", listOf("EBOOT.elf"), target.parentFile!!.list()!!.toList())
        } finally { Store.deleteTree(d) }
    }

    private companion object { const val ABC = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" }
}
