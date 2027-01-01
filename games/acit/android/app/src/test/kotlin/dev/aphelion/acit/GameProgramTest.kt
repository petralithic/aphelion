package dev.aphelion.acit

import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.security.MessageDigest
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class GameProgramTest {
    private val dir: File = Files.createTempDirectory("game-program").toFile()
    private val folder = File(dir, "game-program")
    private val updates = ArrayList<String>()
    @After fun clean() = Store.deleteTree(dir)

    private fun sha(s: String) = MessageDigest.getInstance("SHA-256").digest(s.toByteArray()).joinToString("") { "%02x".format(it) }
    private fun zip(vararg parts: Pair<String, String>) = ByteArrayOutputStream().also { out ->
        ZipOutputStream(out).use { z -> for ((n, t) in parts) { z.putNextEntry(ZipEntry(n)); z.write(t.toByteArray()); z.closeEntry() } }
    }.toByteArray().inputStream()
    private fun list(fit: String = "f1", lib: String = "code", format: Int = 1) = "aphelion-game.txt" to "format=$format\nversion=1.0.2\nfit=$fit\nlibmain.so=${sha(lib)}\n"
    private fun install(from: java.io.InputStream) = GameProgram.install(from, folder, "f1", GamesTable.GAMES.first()) { updates.add(File(it, "PARAM.SFO").readText() + File(it, "USRDIR/EBOOT.elf").readText()) }
    private fun refused(from: java.io.InputStream) = assertThrows(IOException::class.java) { install(from) }.message

    @Test fun anotherGamesFileIsRefused() {
        val e = assertThrows(IOException::class.java) { GameProgram.install(zip(list()), folder, "f1", GamesTable.GAMES[1]) {} }
        assertEquals("This game file is for another game, not Into the Nexus.", e.message)
    }

    @Test fun aGameFileIsPutInPlaceReadOnly() {
        assertEquals("", GameProgram.problem(folder, "f1"))
        install(zip(list(), "libmain.so" to "code"))
        assertNull(GameProgram.problem(folder, "f1"))
        assertEquals("1.0.2", GameProgram.version(folder))
        assertEquals("code", File(folder, "libmain.so").readText())
        assertEquals("nothing else kept", listOf("aphelion-game.txt", "libmain.so"), folder.list()!!.sorted())
        assertEquals("no leftovers", setOf("game-program"), dir.list()!!.toSet())
    }

    @Test fun theUpdateInItIsHandedOnAndNotKept() {
        val all = "aphelion-game.txt" to list().second + "PARAM.SFO=${sha("sfo")}\nUSRDIR/EBOOT.elf=${sha("elf")}\n"
        install(zip(all, "libmain.so" to "code", "PARAM.SFO" to "sfo", "USRDIR/EBOOT.elf" to "elf"))
        assertEquals(listOf("sfoelf"), updates)
        assertEquals(listOf("aphelion-game.txt", "libmain.so"), folder.list()!!.sorted())
        assertTrue(refused(zip(all, "libmain.so" to "code", "PARAM.SFO" to "sfo"))!!.contains("damaged"))
        assertEquals(1, updates.size)
    }

    @Test fun aNewOneReplacesTheOld() {
        install(zip(list(), "libmain.so" to "code"))
        install(zip(list(lib = "newer"), "libmain.so" to "newer"))
        assertEquals("newer", File(folder, "libmain.so").readText())
    }

    @Test fun aBadOneChangesNothing() {
        install(zip(list(), "libmain.so" to "code"))
        assertTrue(refused(zip(list(), "libmain.so" to "c0de"))!!.contains("damaged"))
        assertTrue(refused(zip(list()))!!.contains("damaged"))
        assertEquals(GameProgram.OTHER_VERSION, refused(zip(list(fit = "f2"), "libmain.so" to "code")))
        assertEquals(GameProgram.OTHER_VERSION, refused(zip(list(format = 2), "libmain.so" to "code")))
        assertEquals("another zip", GameProgram.NOT_ONE, refused(zip("PS3_GAME/PARAM.SFO" to "x")))
        assertEquals("no zip at all", GameProgram.NOT_ONE, refused("hello".byteInputStream()))
        assertEquals("code", File(folder, "libmain.so").readText())
        assertNull(GameProgram.problem(folder, "f1"))
    }

    @Test fun namesThatLeaveTheFolderAreNotUnpacked() {
        install(zip(list(), "../evil" to "x", "/evil" to "x", "libmain.so" to "code"))
        assertFalse(File(dir, "evil").exists())
        assertEquals(listOf("aphelion-game.txt", "libmain.so"), folder.list()!!.sorted())
    }

    @Test fun anUpdatedAppSaysTheFileIsOld() {
        install(zip(list(), "libmain.so" to "code"))
        assertEquals(GameProgram.OTHER_VERSION, GameProgram.problem(folder, "f9"))
    }
}
