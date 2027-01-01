package dev.aphelion.acit

import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.StandardCopyOption

/** The decrypted EBOOT.elf: checked and staged in Rust (crates/game-files eboot.rs). */
internal object EbootFile {
    /** The program [game]'s lift is built from, the only version Aphelion plays: its SHA-256. */
    fun wanted(game: GamesTable.Game): String = GameFiles.programSha256(game.id)

    class Candidate(val file: File, val sha256: String) : AutoCloseable {
        fun known(game: GamesTable.Game) = sha256 == wanted(game)
        @Throws(IOException::class)
        fun install(target: File) {
            Files.move(file.toPath(), target.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
        }
        override fun close() { file.delete() }
    }

    /** Copies the program from [fd] (owned) into [directory] and checks it. */
    @Throws(IOException::class)
    fun stage(fd: Int, directory: File): Candidate {
        val (path, hash) = GameFiles.ebootStage(fd, directory.path).split('\n', limit = 2)
        return Candidate(File(path), hash)
    }

    @Throws(IOException::class)
    fun validate(file: File) = GameFiles.ebootValidate(file.path)

    private var hashed: Triple<String, Long, Long>? = null
    private var hash = ""
    /** Where the last answer is kept across starts (Store), so the 27 MB are read once per file. */
    @Volatile var kept: File? = null

    /** True if [file] is the program [game] plays. Hashed once per path, size and time (27 MB). */
    @Synchronized
    fun isKnown(file: File, game: GamesTable.Game): Boolean {
        val wanted = wanted(game)
        val key = Triple(file.path, file.length(), file.lastModified())
        val line = key.toString()
        if (hashed == null) try { kept?.readLines()?.let { if (it.size == 2 && it[0] == line) { hashed = key; hash = it[1] } } } catch (_: IOException) { }
        if (key != hashed) {
            hash = try {
                val md = java.security.MessageDigest.getInstance("SHA-256")
                java.io.FileInputStream(file).use { input ->
                    val buf = ByteArray(1 shl 20)
                    while (true) { val n = input.read(buf); if (n < 0) break; md.update(buf, 0, n) }
                }
                md.digest().joinToString("") { "%02x".format(it) }
            } catch (_: IOException) { "" }
            hashed = key
            if (hash == wanted) try { kept?.let { Store.writeText(it, line + "\n" + hash) } } catch (_: IOException) { }
        }
        return hash == wanted
    }
}
