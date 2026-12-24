package dev.aphelion.acit

import android.content.Context
import java.io.File
import kotlin.math.min

/**
 * Is the imported game complete? Compares it with the file list of the USA
 * release (assets/acit_bcus98124_files.txt: size and path of each of its 790
 * files, no game data). A missing file is a broken copy -- a phone once had
 * everything but packed/game/game.psarc and the game sat on a black screen,
 * while the launcher said "ready". A file of another size is only noted: a
 * different dump or region can differ. EBOOT.elf need only exist (its size
 * depends on the tool that decrypted it).
 */
internal class GameCheck {
    val missing = ArrayList<String>()
    val different = ArrayList<String>()
    var expectedBytes = 0L
    var missingBytes = 0L
    var expectedFiles = 0

    fun known() = expectedFiles > 0
    fun complete() = known() && missing.isEmpty()

    /** One line for the home screen. */
    fun line(): String = when {
        !known() -> "Could not check the game's files."
        complete() -> "All $expectedFiles game files present" + if (different.isEmpty()) "." else " (${different.size} of another size)."
        else -> "${missing.size} of $expectedFiles game files missing (${Store.size(missingBytes)}), e.g. " +
                "${shortPath(missing[0])}. The game cannot load without them."
    }

    /** The full report. */
    fun report(most: Int): String = buildString {
        append(line())
        if (missing.isNotEmpty()) {
            append("\n\nMissing:\n")
            for (i in 0 until min(most, missing.size)) append("  ").append(shortPath(missing[i])).append('\n')
            if (missing.size > most) append("  ... and ").append(missing.size - most).append(" more\n")
        }
        if (different.isNotEmpty()) {
            append("\nAnother size than the USA release (fine if your copy is another version):\n")
            for (i in 0 until min(most, different.size)) append("  ").append(shortPath(different[i])).append('\n')
            if (different.size > most) append("  ... and ").append(different.size - most).append(" more\n")
        }
    }

    companion object {
        private var last: Pair<String, GameCheck>? = null

        /**
         * [run], or its last answer when nothing it looks at has changed: every folder of the game is
         * asked for its time (81 instead of 790 files), which a file added, removed or renamed in it changes. A complete
         * answer is kept across starts of the app. A call while another runs waits for that one's.
         */
        @Synchronized
        fun cached(c: Context, root: File, program: File, update: File): GameCheck {
            val now = stamp(c, root, program, update)
            last?.let { if (it.first == now) return it.second }
            val kept = File(c.filesDir, "game-check")
            val g = read(kept, now) ?: run(c, root, program, update).also { fresh ->
                /* the folders again: a file that came or went while they were read makes the answer stale */
                if (fresh.complete() && stamp(c, root, program, update) == now)
                    try { Store.writeText(kept, now + "\n" + fresh.expectedFiles + "\n" + fresh.different.joinToString("\n")) } catch (_: java.io.IOException) { }
            }
            last = now to g
            return g
        }

        private fun read(kept: File, now: String): GameCheck? {
            val lines = try { kept.readLines() } catch (_: java.io.IOException) { return null }
            if (lines.size < 2 || lines[0] != now) return null
            return GameCheck().apply {
                expectedFiles = lines[1].toIntOrNull() ?: return null
                lines.drop(2).filterTo(different) { it.isNotEmpty() }
            }
        }

        /** The app's version (its file list), the paths, and the times of every folder and of the two loose files. */
        private fun stamp(c: Context, root: File, program: File, update: File): String {
            val folders = LinkedHashSet<String>()
            try {
                c.assets.open("acit_bcus98124_files.txt").bufferedReader().useLines { lines ->
                    for (line in lines) folders.add(line.substring(line.indexOf(' ') + 1).substringBeforeLast('/', ""))
                }
            } catch (_: Exception) { return "unread " + System.nanoTime() }
            return stamp(c.packageManager.getPackageInfo(c.packageName, 0).lastUpdateTime, folders.map { File(root, it) } +
                listOf(program, File(update, "PARAM.SFO"), File(update, "USRDIR")))
        }

        fun stamp(version: Long, looked: List<File>): String {
            val md = java.security.MessageDigest.getInstance("SHA-256")
            md.update(version.toString().toByteArray())
            for (f in looked) md.update((f.path + "|" + f.lastModified() + "|" + (if (f.isFile) f.length() else -1L) + "\n").toByteArray())
            return md.digest().joinToString("") { "%02x".format(it) }
        }

        /** [update]: update 1.20's BCUS98124 folder, which must hold PARAM.SFO and USRDIR. */
        fun run(c: Context, root: File, program: File? = null, update: File? = null): GameCheck {
            val g = GameCheck()
            try {
                c.assets.open("acit_bcus98124_files.txt").bufferedReader().useLines { lines ->
                    for (line in lines) {
                        val sp = line.indexOf(' ')
                        if (sp <= 0) continue
                        val size = line.substring(0, sp).toLong()
                        val path = line.substring(sp + 1)
                        g.expectedFiles++; g.expectedBytes += size
                        val f = if (program != null && path == "PS3_GAME/USRDIR/EBOOT.elf") program else File(root, path)
                        if (!f.isFile) { g.missing.add(path); g.missingBytes += size }
                        else if (f.length() != size && !path.endsWith("/EBOOT.elf")) g.different.add(path)
                    }
                }
            } catch (_: Exception) { g.expectedFiles = -1 }
            if (update != null && g.expectedFiles > 0) {
                g.expectedFiles += 2
                if (!File(update, "PARAM.SFO").isFile) g.missing.add("update 1.20: PARAM.SFO")
                if (!File(update, "USRDIR").isDirectory) g.missing.add("update 1.20: USRDIR")
            }
            return g
        }

        fun shortPath(p: String) = if (p.startsWith("PS3_GAME/USRDIR/")) p.substring(16) else p
    }
}
