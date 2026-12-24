package dev.aphelion.acit

import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.StandardCopyOption

/** The decrypted EBOOT.elf: checked and staged in Rust (crates/game-files eboot.rs). */
internal object EbootFile {
    /** USA BCUS98124 update 1.20's program, the one the lift is built from (the only version Aphelion plays). */
    const val KNOWN_SHA256 = "dd304912f85cb9afc344f4a0d4e071d05a08b2af8de216d458b26060417549ad"

    class Candidate(val file: File, val sha256: String) : AutoCloseable {
        fun known() = sha256 == KNOWN_SHA256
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
    private var hashedKnown = false
    /** Where the last answer is kept across starts (Store), so the 27 MB are read once per file. */
    @Volatile var kept: File? = null

    /** True if [file] is update 1.20's program. Hashed once per path, size and time (27 MB). */
    @Synchronized
    fun isKnown(file: File): Boolean {
        val key = Triple(file.path, file.length(), file.lastModified())
        val line = key.toString()
        if (hashed == null) try { kept?.readLines()?.let { if (it.size == 2 && it[0] == line) { hashed = key; hashedKnown = it[1] == KNOWN_SHA256 } } } catch (_: IOException) { }
        if (key != hashed) {
            hashedKnown = try {
                val md = java.security.MessageDigest.getInstance("SHA-256")
                java.io.FileInputStream(file).use { input ->
                    val buf = ByteArray(1 shl 20)
                    while (true) { val n = input.read(buf); if (n < 0) break; md.update(buf, 0, n) }
                }
                md.digest().joinToString("") { "%02x".format(it) } == KNOWN_SHA256
            } catch (_: IOException) { false }
            hashed = key
            if (hashedKnown) try { kept?.let { Store.writeText(it, line + "\n" + KNOWN_SHA256) } } catch (_: IOException) { }
        }
        return hashedKnown
    }
}
