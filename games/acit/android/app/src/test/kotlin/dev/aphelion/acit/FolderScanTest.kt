package dev.aphelion.acit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/** A folder import's search results and what it tells the player, checked without a device. */
class FolderScanTest {
    private fun e(path: String, dir: Boolean = false, update: Boolean = false) =
        FolderScan.Entry(path, path, path.substringAfterLast('/'), dir, 0, update)

    @Test fun aFolderWithAnIsoAZipAndAnEbootFindsEachOfThem() {
        val found = FolderScan.sort(listOf(
            e("ACiT", dir = true), e("ACiT/Ratchet.iso"), e("ACiT/Ratchet.dkey"),
            e("BCUS98124.zip"), e("EBOOT.elf"), e("notes.txt"),
        ))
        assertNull(found.game)
        assertEquals(listOf("ACiT/Ratchet.iso"), found.isos.map { it.path })
        assertEquals(listOf("BCUS98124.zip"), found.zips.map { it.path })
        assertEquals(listOf("EBOOT.elf"), found.eboots.map { it.path })
        assertEquals(listOf("ACiT/Ratchet.dkey"), found.dkeys.map { it.path })
        assertTrue(!found.nothing())
    }

    @Test fun theShallowestGameAndUpdateFoldersWin() {
        val found = FolderScan.sort(listOf(
            e("old/copy/PS3_GAME", dir = true), e("disc/PS3_GAME", dir = true),
            e("hdd/game/BCUS98124", dir = true, update = true), e("BCUS98124", dir = true, update = true),
            e("UPPER.ELF"), e("hdd/EBOOT.BIN"),
        ))
        assertEquals("disc/PS3_GAME", found.game!!.path)
        assertEquals("BCUS98124", found.update!!.path)
        assertEquals(listOf("UPPER.ELF"), found.eboots.map { it.path })
        assertEquals(listOf("hdd/EBOOT.BIN"), found.encrypted.map { it.path })
    }

    @Test fun theUpdateAsSonySendsItIsSomethingToImport() {
        val found = FolderScan.sort(listOf(e("Update/UP9000-BCUS98124_00-A0120-V0101-PE.PKG")))
        assertEquals(1, found.packages.size)
        assertTrue(!found.nothing())
    }

    @Test fun aGameFolderIsNeverTakenAsTheUpdate() {
        // PS3_GAME also holds PARAM.SFO and USRDIR, the shape of an update folder.
        val found = FolderScan.sort(listOf(e("PS3_GAME", dir = true, update = true)))
        assertEquals("PS3_GAME", found.game!!.path)
        assertNull(found.update)
    }

    /** A folder tree from paths (a trailing "/" marks a folder), listed the way Importer lists one. */
    private fun tree(vararg paths: String): (String) -> List<FolderScan.Entry> = { id ->
        val prefix = if (id == "root") "" else "$id/"
        paths.map { it.removeSuffix("/") }.filter { it.startsWith(prefix) && !it.removePrefix(prefix).contains('/') }
            .map { p -> val name = p.substringAfterLast('/'); FolderScan.Entry(p, name, name, paths.contains("$p/"), 0) }
    }

    @Test fun theSearchFindsTheOwnersFolderOfAZipAndAnEboot() {
        val found = FolderScan.search("root", "ACiT", tree("BCUS98124.zip", "EBOOT.elf", "._BCUS98124.zip", "Ratchet.iso"))
        assertEquals(listOf("BCUS98124.zip"), found.zips.map { it.path })
        assertEquals(listOf("Ratchet.iso"), found.isos.map { it.path })
        assertEquals(listOf("EBOOT.elf"), found.eboots.map { it.path })
        assertNull(found.game)
    }

    @Test fun theSearchTakesTheGameAndUpdateFoldersWholeAndStopsFourDown() {
        val found = FolderScan.search("root", "Games", tree(
            "a/", "a/b/", "a/b/c/", "a/b/c/PS3_GAME/", "a/b/c/PS3_GAME/USRDIR/", "a/b/c/PS3_GAME/USRDIR/EBOOT.BIN",
            "hdd/", "hdd/game/", "hdd/game/BCUS98124/", "hdd/game/BCUS98124/PARAM.SFO", "hdd/game/BCUS98124/USRDIR/",
            "hdd/game/BCUS98124/USRDIR/EBOOT.BIN",
            "x/", "x/y/", "x/y/z/", "x/y/z/w/", "x/y/z/w/PS3_GAME/",
        ))
        assertEquals("a/b/c/PS3_GAME", found.game!!.path)
        assertEquals("hdd/game/BCUS98124", found.update!!.path)
        assertTrue("nothing inside the game or update is listed", found.encrypted.isEmpty())
    }

    @Test fun pickingTheUpdateOrGameFolderItselfWorks() {
        val update = FolderScan.search("root", "BCUS98124", tree("PARAM.SFO", "USRDIR/", "USRDIR/EBOOT.BIN"))
        assertEquals("", update.update!!.path)
        assertNull(update.game)
        assertEquals("root", FolderScan.search("root", "PS3_GAME", tree()).game!!.id)
    }

    private fun zip(vararg files: Pair<String, String>): java.io.InputStream {
        val out = java.io.ByteArrayOutputStream()
        java.util.zip.ZipOutputStream(out).use { z -> for ((n, d) in files) { z.putNextEntry(java.util.zip.ZipEntry(n)); z.write(d.toByteArray()); z.closeEntry() } }
        return java.io.ByteArrayInputStream(out.toByteArray())
    }

    @Test fun aDiscKeyIsReadFromTheZipItCameIn() {
        val key = "0123456789ABCDEF0123456789ABCDEF"
        assertEquals(key, FolderScan.keyInZip(zip("Ratchet & Clank Future - A Crack in Time (USA) (En,Fr,Es).dkey" to key)))
        assertEquals(key, FolderScan.keyInZip(zip("readme.txt" to "hi", "keys/game.DKEY" to key)))
        assertNull(FolderScan.keyInZip(zip("BCUS98124/PARAM.SFO" to "x")))
        assertNull(FolderScan.keyInZip(java.io.ByteArrayInputStream("not a zip".toByteArray())))
    }

    @Test fun macCopiesAndOtherHiddenFilesAreSkipped() {
        assertTrue(FolderScan.skipped("._BCUS98124.zip"))
        assertTrue(FolderScan.skipped(".Trashes"))
        assertTrue(!FolderScan.skipped("BCUS98124.zip"))
    }

    @Test fun anEmptyFolderFindsNothing() {
        assertTrue(FolderScan.sort(listOf(e("photo.jpg"), e("Music", dir = true))).nothing())
    }

    @Test fun theVersionSaysWhetherTheUpdateIsStillNeeded() {
        assertEquals("Your game copy is the disc's version 1.00, so it still needs update 1.20.", FolderScan.versionLine("01.00", false))
        assertTrue(FolderScan.versionLine("01.00", true)!!.contains("update 1.20 is added"))
        assertEquals("Your game copy already has update 1.20 in it, so it doesn't need the update separately.", FolderScan.versionLine("01.20", false))
        assertTrue(FolderScan.versionLine("01.10", false)!!.startsWith("Your game copy is version 1.10."))
        assertNull(FolderScan.versionLine(null, false))
        assertNull("no update to need", FolderScan.versionLine("01.00", false, GamesTable.GAMES[1]))
    }

    @Test fun theReportEndsWithWhatIsStillNeeded() {
        assertEquals("Ready to play.", FolderScan.stillNeeded("ok", FolderScan.Way.BY_HAND))
        for (way in FolderScan.Way.entries) for (s in listOf(Store.EBOOT_MISSING_DISC, Store.EBOOT_NOT_THE_DISCS))
            assertTrue(FolderScan.stillNeeded(s, way).let { "update" !in it && "EBOOT.elf" in it })
        assertTrue(FolderScan.stillNeeded(Store.updateMissing("no PARAM.SFO"), FolderScan.Way.BY_HAND).startsWith("Still needed: update 1.20."))
        assertTrue(FolderScan.stillNeeded(Store.EBOOT_MISSING, FolderScan.Way.BY_HAND).startsWith("Still needed: EBOOT.elf"))
        assertTrue(FolderScan.stillNeeded(Store.EBOOT_NOT_120, FolderScan.Way.BY_HAND).startsWith("Still needed: update 1.20's decrypted EBOOT.elf."))
        assertTrue(FolderScan.stillNeeded("No game added yet.", FolderScan.Way.BY_HAND).startsWith("Still needed: the game."))
        assertEquals("Game copied.\n\nA note.\n\nVersion line.\n\nReady to play.",
            FolderScan.report(listOf("Game copied."), listOf("A note."), "Version line.", "ok", FolderScan.Way.BY_HAND))
        assertEquals("Ready to play.", FolderScan.report(emptyList(), emptyList(), null, "ok", FolderScan.Way.BY_HAND))
    }

    /** A PARAM.SFO with the given text fields, laid out as the PS3 writes it. */
    private fun sfo(fields: List<Pair<String, String>>): ByteArray {
        val keys = java.io.ByteArrayOutputStream(); val data = java.io.ByteArrayOutputStream()
        val index = java.nio.ByteBuffer.allocate(16 * fields.size).order(java.nio.ByteOrder.LITTLE_ENDIAN)
        for ((k, v) in fields) {
            val value = v.toByteArray() + 0
            index.putShort(keys.size().toShort()).putShort(0x0204).putInt(value.size).putInt(value.size).putInt(data.size())
            keys.write(k.toByteArray() + 0); data.write(value)
        }
        val keyTab = 20 + 16 * fields.size
        val head = java.nio.ByteBuffer.allocate(20).order(java.nio.ByteOrder.LITTLE_ENDIAN)
        head.put(byteArrayOf(0, 'P'.code.toByte(), 'S'.code.toByte(), 'F'.code.toByte())).putInt(0x101)
            .putInt(keyTab).putInt(keyTab + keys.size()).putInt(fields.size)
        return head.array() + index.array() + keys.toByteArray() + data.toByteArray()
    }

    @Test fun theGamesVersionIsReadFromItsParamSfo() {
        val f = File.createTempFile("PARAM", ".SFO")
        try {
            f.writeBytes(sfo(listOf("APP_VER" to "01.20", "TITLE_ID" to "BCUS98124")))
            assertEquals("01.20", Store.sfoField(f, "APP_VER"))
            assertEquals("BCUS98124", Store.titleId(f))
            assertNull(Store.sfoField(f, "VERSION"))
        } finally { f.delete() }
    }
}
