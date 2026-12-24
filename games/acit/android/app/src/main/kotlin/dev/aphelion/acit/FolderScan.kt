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
    ) {
        fun nothing() = game == null && update == null && zips.isEmpty() && isos.isEmpty() && eboots.isEmpty() && encrypted.isEmpty()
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
        )
    }

    /** What version the game copy is (PARAM.SFO's APP_VER), and whether that still needs the update. */
    fun versionLine(appVer: String?, updateInstalled: Boolean): String? = when (appVer) {
        null -> null
        "01.20" -> "Your game copy already has update 1.20 in it, so it doesn't need the update separately."
        "01.00" -> if (updateInstalled) "Your game copy is the disc's version 1.00, and update 1.20 is added, so that part is covered."
                   else "Your game copy is the disc's version 1.00, so it still needs update 1.20."
        else -> "Your game copy is version " + appVer.removePrefix("0") + ". Aphelion plays update 1.20" +
            if (updateInstalled) ", which is added." else ", so it still needs it."
    }

    /** What is left before the game plays, for a Store.gameStatus. */
    fun stillNeeded(status: String): String = when {
        status == "ok" -> "Ready to play."
        Store.nextStep(status) == Store.NextStep.ADD_UPDATE ->
            "Still needed: update 1.20. Put its BCUS98124 folder (PARAM.SFO and USRDIR) or its .zip in the folder and import it again."
        status == Store.EBOOT_MISSING ->
            "Still needed: EBOOT.elf, update 1.20's decrypted program. Put it in the folder and import it again."
        Store.nextStep(status) == Store.NextStep.ADD_EBOOT -> "Still needed: update 1.20's decrypted EBOOT.elf. $status"
        else -> "Still needed: the game. $status"
    }

    /** The message after a folder import: what was imported, anything worth knowing, the
     *  game's version, and what is still needed. */
    fun report(done: List<String>, notes: List<String>, version: String?, status: String): String {
        val parts = ArrayList<String>()
        if (done.isNotEmpty()) parts.add(done.joinToString("\n"))
        if (notes.isNotEmpty()) parts.add(notes.joinToString("\n"))
        if (version != null) parts.add(version)
        parts.add(stillNeeded(status))
        return parts.joinToString("\n\n")
    }
}
