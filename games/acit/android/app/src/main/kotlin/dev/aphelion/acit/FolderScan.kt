package dev.aphelion.acit

/**
 * What a picked folder holds for the game, and what to tell the player about it. Importer.scan
 * walks the folder; this sorts what it saw and words the result. No Android here, so the
 * launcher's tests check it on the JVM.
 */
internal object FolderScan {
    /** One item in the picked folder: [path] is relative to the pick ("" for the pick itself).
     *  [update] marks a folder holding PARAM.SFO and USRDIR, the way the PS3 installs an update. */
    class Entry(val id: String, val path: String, val name: String, val dir: Boolean, val size: Long, var update: Boolean = false)

    class Found(
        val game: Entry?,
        val update: Entry?,
        val zips: List<Entry>,
        val isos: List<Entry>,
        val eboots: List<Entry>,
        val encrypted: List<Entry>,
        val dkeys: List<Entry>,
        val packed: List<Entry>,
        /** The update as Sony sends it. */
        val packages: List<Entry>,
    ) {
        fun nothing() = game == null && update == null && zips.isEmpty() && isos.isEmpty() && eboots.isEmpty() && encrypted.isEmpty() && packages.isEmpty()
    }

    /** How deep below the pick the search goes: "<pick>/<a>/<b>/<c>/PS3_GAME" is still found. */
    const val DEPTH = 4

    /** Hidden files are skipped: macOS leaves "._name" copies beside files it copies to a card. */
    fun skipped(name: String) = name.startsWith(".")

    /**
     * Searches a pick, up to [DEPTH] folders down, given how to list a folder ([list] returns
     * entries with only their own name as the path). PS3_GAME folders are noted, not searched
     * inside, and an update folder (PARAM.SFO and USRDIR) is noted without what it holds.
     */
    fun search(rootId: String, rootName: String, list: (String) -> List<Entry>): Found {
        if (rootName.endsWith("PS3_GAME")) return sort(listOf(Entry(rootId, "", "PS3_GAME", true, 0)))
        val out = ArrayList<Entry>()
        fun walk(id: String, path: String, depth: Int): Boolean {
            val kids = list(id)
            for (k in kids) {
                if (skipped(k.name)) continue
                val e = Entry(k.id, if (path.isEmpty()) k.name else "$path/${k.name}", k.name, k.dir, k.size)
                out.add(e)
                if (e.dir && e.name != "PS3_GAME" && depth < DEPTH) {
                    e.update = walk(e.id, e.path, depth + 1)
                    if (e.update) out.removeAll { it.path.startsWith(e.path + "/") }
                }
            }
            return kids.any { !it.dir && it.name == "PARAM.SFO" } && kids.any { it.dir && it.name == "USRDIR" }
        }
        if (walk(rootId, "", 1)) return sort(listOf(Entry(rootId, "", rootName, true, 0, update = true)))
        return sort(out)
    }

    /** The .dkey inside a zip (Redump ships each disc key zipped), its first 256 bytes as text,
     *  or null when the zip holds none or isn't a zip. */
    fun keyInZip(input: java.io.InputStream): String? = try {
        java.util.zip.ZipInputStream(input).use { zip ->
            generateSequence { zip.nextEntry }.firstOrNull { !it.isDirectory && it.name.endsWith(".dkey", ignoreCase = true) }
                ?.let { String(Store.readAll(zip, 256), Charsets.US_ASCII) }
        }
    } catch (_: java.io.IOException) { null }

    /** What a picked file is by its first bytes, where that matters: null for a disc image or anything else.
     *  [KEY]: a small zip with a disc key in it, which the head alone does not tell. [PACKAGE]: the update as Sony
     *  sends it; [LOCKED]: its program out of it, still encrypted; [PROGRAM]: decrypted. */
    enum class Kind { ZIP, KEY, SEVEN_ZIP, RAR, PACKAGE, LOCKED, PROGRAM }

    fun kind(head: ByteArray): Kind? {
        fun starts(vararg b: Int) = head.size >= b.size && b.indices.all { head[it].toInt() and 0xFF == b[it] }
        return when {
            /* A local file header, or the end record of an empty zip. */
            starts(0x50, 0x4B, 3, 4) || starts(0x50, 0x4B, 5, 6) -> Kind.ZIP
            starts(0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C) -> Kind.SEVEN_ZIP
            starts(0x52, 0x61, 0x72, 0x21, 0x1A, 0x07) -> Kind.RAR
            starts(0x7F, 0x50, 0x4B, 0x47) -> Kind.PACKAGE
            starts(0x53, 0x43, 0x45, 0) -> Kind.LOCKED
            starts(0x7F, 0x45, 0x4C, 0x46) -> Kind.PROGRAM
            else -> null
        }
    }

    /** For an EBOOT.BIN on its own. */
    const val LOCKED = "That is the program still locked, and on its own it doesn't say which version it is. Choose the update's .pkg instead, or its whole BCUS98124 folder: Aphelion opens either."

    /** What to do with an archive Aphelion does not read. */
    fun unpackFirst(kind: Kind?): String = "This is a ${if (kind == Kind.RAR) ".rar" else ".7z"} archive, which Aphelion can't read. Unpack it on this device with an app " +
        "that opens ${if (kind == Kind.RAR) ".rar" else ".7z"} files, then choose the .iso or the folder that comes out. You need room for both while it unpacks; delete the archive afterwards."

    fun sort(entries: List<Entry>): Found {
        val byDepth = entries.sortedBy { it.path.count { c -> c == '/' } }
        fun files(ext: String) = byDepth.filter { !it.dir && it.name.endsWith(ext, ignoreCase = true) }
        return Found(
            game = byDepth.firstOrNull { it.dir && it.name == "PS3_GAME" },
            update = byDepth.firstOrNull { it.dir && it.update && it.name != "PS3_GAME" },
            zips = files(".zip"),
            isos = files(".iso"),
            eboots = files(".elf"),
            encrypted = byDepth.filter { !it.dir && it.name.equals("EBOOT.BIN", ignoreCase = true) },
            dkeys = files(".dkey"),
            packages = files(".pkg"),
            packed = byDepth.filter { !it.dir && (it.name.endsWith(".7z", ignoreCase = true) || it.name.endsWith(".rar", ignoreCase = true)) },
        )
    }

    /** What version the game copy is (PARAM.SFO's APP_VER), and whether that still needs the update. Null for a [game] without one. */
    fun versionLine(appVer: String?, updateInstalled: Boolean, game: GamesTable.Game = GamesTable.GAMES.first()): String? = if (game.update == null) null else when (appVer) {
        null -> null
        "01.20" -> "Your game copy already has update 1.20 in it, so it doesn't need the update separately."
        "01.00" -> if (updateInstalled) "Your game copy is the disc's version 1.00, and update 1.20 is added, so that part is covered."
                   else "Your game copy is the disc's version 1.00, so it still needs update 1.20."
        else -> "Your game copy is version " + appVer.removePrefix("0") + ". Aphelion plays update 1.20" +
            if (updateInstalled) ", which is added." else ", so it still needs it."
    }

    /** How the update gets here: with Get the update, already under way, or added by the player (an app without the button). */
    enum class Way { BUTTON, COMING, BY_HAND }

    /** What is left before the game plays, for a [playStatus]. */
    fun stillNeeded(status: String, way: Way): String = when {
        status == "ok" -> "Ready to play."
        /* No update to get: the program is the disc's, added by hand. */
        status == Store.EBOOT_MISSING_DISC -> "Still needed: EBOOT.elf, the disc's decrypted program. Put it in the folder and import it again."
        status == Store.EBOOT_NOT_THE_DISCS -> "Still needed: the disc's decrypted EBOOT.elf. $status"
        Store.nextStep(status) == Store.NextStep.ADD_FILE -> "Still needed: your game file. $status"
        Store.nextStep(status) != Store.NextStep.NONE && way != Way.BY_HAND ->
            if (way == Way.COMING) "Update 1.20 is on its way."
            else (if (Store.nextStep(status) == Store.NextStep.ADD_UPDATE) "Still needed: update 1.20." else "Still needed: update 1.20's program.") +
                " Get the update brings it, ready to use."
        Store.nextStep(status) == Store.NextStep.ADD_UPDATE ->
            "Still needed: update 1.20. Put its BCUS98124 folder (PARAM.SFO and USRDIR) or its .zip in the folder and import it again."
        status == Store.EBOOT_MISSING ->
            "Still needed: EBOOT.elf, update 1.20's decrypted program. Put it in the folder and import it again."
        Store.nextStep(status) == Store.NextStep.ADD_EBOOT -> "Still needed: update 1.20's decrypted EBOOT.elf. $status"
        else -> "Still needed: the game. $status"
    }

    /** The message after a folder import: what was imported, anything worth knowing, the
     *  game's version, and what is still needed. */
    fun report(done: List<String>, notes: List<String>, version: String?, status: String, way: Way): String {
        val parts = ArrayList<String>()
        if (done.isNotEmpty()) parts.add(done.joinToString("\n"))
        if (notes.isNotEmpty()) parts.add(notes.joinToString("\n"))
        if (version != null) parts.add(version)
        parts.add(stillNeeded(status, way))
        return parts.joinToString("\n\n")
    }
}
