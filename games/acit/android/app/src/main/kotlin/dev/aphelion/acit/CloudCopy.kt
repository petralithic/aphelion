package dev.aphelion.acit

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.CancellationSignal
import java.io.File
import java.util.concurrent.Callable
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.Future
import java.util.concurrent.TimeUnit

/**
 * The copy of the saves in the player's own cloud storage, on a phone: a document of Google Drive or
 * the like, which only its app can open. The sync itself (crates/savesync, cloud.rs) reads and writes
 * the [file] here; around each sync the document is copied in, and out again when it changed.
 *
 * A document that can't be read leaves no folder for the file, which the sync takes as storage that
 * is out of reach, never as an empty copy.
 */
internal class CloudCopy(dir: File, private val doc: Document) {
    interface Document {
        /** The whole document, or an exception. Blocks on the network. */
        fun read(): ByteArray
        fun write(bytes: ByteArray)
        /** Ends a [read] that is under way. */
        fun stop() {}
    }

    private val folder = File(dir, "sync-cloud")
    val file = File(folder, NAME)

    /** What the document was last seen to hold, and until when that is taken as so. */
    private var known: ByteArray? = null
    private var knownUntil = 0L
    @Volatile private var hurried = false
    @Volatile private var reading: Future<ByteArray>? = null

    /** True: a read of the document ends now and none starts, until false. A write is let finish. */
    fun hurryUp(on: Boolean) {
        hurried = on
        if (on) { reading?.cancel(true); doc.stop() }
    }

    /** Runs [sync] with the document's content in [file], and brings what it changed to the document.
     *  False beside its answer: the change didn't get there. */
    @Synchronized fun <T> during(sync: () -> T): Pair<T, Boolean> {
        val before = bringIn()
        val said = sync()
        val after = if (before != null && file.isFile) file.readBytes() else return Pair(said, true)
        if (after.contentEquals(before)) return Pair(said, true)
        val there = try { pool.submit { doc.write(after) }.get(WAIT_S, TimeUnit.SECONDS); true } catch (_: Exception) { false }
        known = if (there) after else null
        return Pair(said, there)
    }

    private fun bringIn(): ByteArray? {
        known?.takeIf { System.nanoTime() < knownUntil }?.let { return it }
        val bytes = try {
            if (hurried) null else {
                val job = pool.submit(Callable { doc.read() })
                reading = job
                if (hurried) job.cancel(true)
                job.get(WAIT_S, TimeUnit.SECONDS)
            }
        } catch (_: Exception) { doc.stop(); null } finally { reading = null }
        known = bytes
        knownUntil = System.nanoTime() + KNOWN_S * 1_000_000_000L
        if (bytes == null) { file.delete(); folder.delete() }
        else { folder.mkdirs(); file.writeBytes(bytes) }
        return bytes
    }

    companion object {
        const val NAME = "Aphelion saves.aphsync"
        private const val WAIT_S = 20L
        /** A fetch and the push after it read the document once. */
        private const val KNOWN_S = 20L
        /* threads, not one: a storage app that hangs must not hold up the next try */
        private val pool: ExecutorService = Executors.newCachedThreadPool { r -> Thread(r, "savesync-cloud").apply { isDaemon = true } }
    }
}

/** The document the player picked, by its address. */
internal class PickedDocument(context: Context, private val uri: Uri) : CloudCopy.Document {
    private val files = context.applicationContext.contentResolver
    @Volatile private var signal: CancellationSignal? = null

    override fun read(): ByteArray {
        val s = CancellationSignal(); signal = s
        val fd = files.openFileDescriptor(uri, "r", s) ?: throw java.io.IOException("no such document")
        return android.os.ParcelFileDescriptor.AutoCloseInputStream(fd).use { it.readBytes() }
    }

    /* "wt": without the t a shorter content would leave the end of the longer one */
    override fun write(bytes: ByteArray) =
        (files.openOutputStream(uri, "wt") ?: throw java.io.IOException("no such document")).use { it.write(bytes) }

    override fun stop() { signal?.cancel() }

    companion object {
        private const val BOTH = Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION

        /** The player's pick stays open to the app after a restart. */
        fun keep(c: Context, uri: Uri) = c.contentResolver.takePersistableUriPermission(uri, BOTH)

        fun letGo(c: Context, uri: Uri) = try { c.contentResolver.releasePersistableUriPermission(uri, BOTH) } catch (_: SecurityException) { }

        /** Its name, for the player. */
        fun name(c: Context, uri: Uri): String = try {
            c.contentResolver.query(uri, arrayOf(android.provider.OpenableColumns.DISPLAY_NAME), null, null, null)?.use { if (it.moveToFirst()) it.getString(0) else null }
        } catch (_: RuntimeException) { null } ?: CloudCopy.NAME
    }
}
