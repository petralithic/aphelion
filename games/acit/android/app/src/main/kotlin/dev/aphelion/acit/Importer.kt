package dev.aphelion.acit

import android.content.ContentResolver
import android.content.Context
import android.net.Uri
import android.os.Environment
import android.os.StatFs
import android.provider.DocumentsContract
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream

/**
 * Brings the player's own copy of the game in: the folder that holds
 * PS3_GAME (a decrypted disc dump with PS3_GAME/USRDIR/EBOOT.elf), picked
 * with the system folder picker. Either copied into the app's folder, or
 * used where it is (needs "All files access"; the launcher then writes
 * GAME=<path> to settings.txt).
 */
internal class Importer(c: Context, private val tree: Uri, private val fileMove: (File, File) -> Boolean = { a, b -> a.renameTo(b) }) {
    interface Progress { fun update(what: String, done: Long, total: Long); fun cancelled(): Boolean }

    private class Doc(val id: String, val name: String, val mime: String?, val size: Long)

    private val cr: ContentResolver = c.contentResolver

    companion object {
        private val COMMIT_LOCK = Any()
        private const val PREVIOUS_GAME = ".folder-previous-game"

        @JvmStatic @Throws(IOException::class)
        fun recover(base: File) = recover(base) { a, b -> a.renameTo(b) }

        private fun recover(base: File, move: (File, File) -> Boolean) {
            synchronized(COMMIT_LOCK) {
                val previous = File(base, PREVIOUS_GAME); val current = File(base, "PS3_GAME")
                if (previous.exists() && !current.exists() && !move(previous, current))
                    throw IOException("Could not restore the previous game. It remains in $previous")
            }
        }

        /** Discard only a genuinely abandoned partial copy, never failed recovery data. */
        fun cleanupInterruptedCopy(base: File, importBusy: () -> Boolean) {
            synchronized(COMMIT_LOCK) {
                // Read the live guard here, not when the launcher queues the task.
                // A new copy sets busy before starting and takes this same lock in
                // recover() before it can touch staging; cleanup therefore finishes
                // first or observes that copy in progress. Do not try recovery here.
                if (importBusy() || File(base, PREVIOUS_GAME).exists()) return
                Store.deleteTree(File(base, "PS3_GAME.incoming"))
            }
        }

        /** Where a new update is put together before [installUpdate]: beside [dest] (dev_hdd0/game/BCUS98124). */
        fun updateIncoming(dest: File): File {
            val parent = dest.parentFile ?: throw IOException("bad update folder $dest")
            if (!parent.isDirectory && !parent.mkdirs()) throw IOException("cannot create $parent")
            return File(parent, dest.name + ".incoming")
        }

        /** Swaps a complete, validated [incoming] update in at [dest], keeping the update there until it succeeds. */
        fun installUpdate(incoming: File, dest: File, fileMove: (File, File) -> Boolean = { a, b -> a.renameTo(b) }) {
            val old = File(dest.parentFile, dest.name + ".old")
            synchronized(COMMIT_LOCK) {
                /* A failed earlier rollback left the installed update only as .old: put it back first. */
                if (!dest.exists() && old.exists() && !fileMove(old, dest))
                    throw IOException("Could not restore the earlier update from $old")
                Store.deleteTree(old)
                if (dest.exists() && !fileMove(dest, old)) throw IOException("Could not replace the update in $dest")
                if (!fileMove(incoming, dest)) { fileMove(old, dest); throw IOException("Could not move the new update into place; it remains in $incoming") }
                Store.deleteTree(old)
            }
        }

        private fun isDir(d: Doc) = DocumentsContract.Document.MIME_TYPE_DIR == d.mime

        /** "global_uncached.psarc.001": a piece of a split transfer, not a game file. */
        private val SPLIT = Regex(".*\\.psarc\\.\\d{3}$")
        private fun splitPiece(d: Doc) = SPLIT.matches(d.name)

        private fun copyBytes(input: InputStream, out: OutputStream, buf: ByteArray, name: String, total: Long, done: LongArray, p: Progress) {
            var last = done[0]
            while (true) {
                // Check each buffer, even for an unknown-length or slow provider.
                if (p.cancelled()) throw IOException("cancelled")
                val n = input.read(buf)
                if (n < 0) break
                if (n == 0) {
                    val one = input.read()
                    if (one < 0) break
                    out.write(one); done[0]++
                } else { out.write(buf, 0, n); done[0] += n.toLong() }
                if (done[0] - last > (32 shl 20)) { last = done[0]; p.update(name, done[0], total) }
            }
        }
    }

    private fun publish(base: File, incoming: File) {
        synchronized(COMMIT_LOCK) {
            val current = File(base, "PS3_GAME"); val previous = File(base, PREVIOUS_GAME)
            if (previous.exists()) throw IOException("An unresolved previous game remains in $previous")
            val hadPrevious = current.exists()
            if (hadPrevious && !fileMove(current, previous))
                throw IOException("Could not preserve the previous game. It is still in $current")
            var published = false
            var moveFailure: RuntimeException? = null
            try { published = fileMove(incoming, current) } catch (failure: RuntimeException) { moveFailure = failure }
            if (!published) {
                var restored = !hadPrevious
                try { if (hadPrevious) restored = fileMove(previous, current) }
                catch (failure: RuntimeException) { if (moveFailure == null) moveFailure = failure }
                if (!restored)
                    throw IOException("Import publication and recovery failed. Your previous game remains in " +
                        "$previous; the new copy remains in $incoming. Open the launcher again to retry recovery.", moveFailure)
                throw IOException("Could not publish the new copy. " + (if (hadPrevious) "The previous game was kept; " else "No installed game was changed; ") +
                    "the new copy remains in $incoming", moveFailure)
            }
            // Delete only after the complete incoming copy is at its final name.
            Store.deleteTree(previous)
        }
    }

    /** A document in the picked folder, to open (an image, a zip, an EBOOT.elf). */
    fun uri(e: FolderScan.Entry): Uri = DocumentsContract.buildDocumentUriUsingTree(tree, e.id)

    /**
     * Searches the pick, up to [FolderScan.DEPTH] folders down, for what the game needs: the
     * PS3_GAME folder, a .iso or .zip, the update folder, EBOOT.elf. The game and update folders
     * are noted, not searched inside, so a 25 GB game costs one listing.
     */
    @Throws(IOException::class)
    fun scan(p: Progress): FolderScan.Found {
        val rootId = DocumentsContract.getTreeDocumentId(tree)
        val rootName = rootId.substring(rootId.lastIndexOf('/') + 1).substringAfterLast(':')
        p.update("Searching the folder...", 0, 0)
        return FolderScan.search(rootId, rootName) { id ->
            if (p.cancelled()) throw IOException("cancelled")
            children(id).map { FolderScan.Entry(it.id, it.name, it.name, isDir(it), it.size) }
        }
    }

    private fun children(parentId: String): List<Doc> {
        val proj = arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID, DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_MIME_TYPE, DocumentsContract.Document.COLUMN_SIZE)
        val out = ArrayList<Doc>()
        (cr.query(DocumentsContract.buildChildDocumentsUriUsingTree(tree, parentId), proj, null, null, null)
            ?: throw IOException("the folder could not be listed")).use { c ->
            while (c.moveToNext()) out.add(Doc(c.getString(0), c.getString(1), c.getString(2), if (c.isNull(3)) 0 else c.getLong(3)))
        }
        return out
    }

    /** The PS3_GAME folder inside the pick (or the pick itself), or null. */
    private fun findPs3Game(): Doc? {
        val root = DocumentsContract.getTreeDocumentId(tree)
        val rootName = root.substring(root.lastIndexOf('/') + 1)
        if (rootName.endsWith("PS3_GAME")) return Doc(root, "PS3_GAME", DocumentsContract.Document.MIME_TYPE_DIR, 0)
        children(root).firstOrNull { isDir(it) && it.name == "PS3_GAME" }?.let { return it }
        /* one level further down: "<pick>/<game name>/PS3_GAME" */
        for (d in children(root)) if (isDir(d)) children(d.id).firstOrNull { isDir(it) && it.name == "PS3_GAME" }?.let { return it }
        return null
    }

    private fun measure(id: String, p: Progress): Long {
        var t = 0L
        for (d in children(id)) {
            if (p.cancelled()) throw IOException("cancelled")
            if (!isDir(d) && splitPiece(d)) continue
            t += if (isDir(d)) measure(d.id, p) else d.size
        }
        return t
    }

    /** Copies PS3_GAME into dest/PS3_GAME. Returns the bytes copied. */
    @Throws(IOException::class)
    fun copyInto(dest: File, p: Progress, gameId: String? = null): Long {
        recover(dest, fileMove)
        // Both names can remain after a successful commit interrupted during
        // cleanup. Recovery above never deletes a stranded previous install.
        val previous = File(dest, PREVIOUS_GAME)
        if (previous.exists()) {
            Store.deleteTree(previous)
            if (previous.exists()) throw IOException("Could not clear the previous completed import in $previous")
        }
        val g = gameId?.let { Doc(it, "PS3_GAME", DocumentsContract.Document.MIME_TYPE_DIR, 0) } ?: findPs3Game()
            ?: throw IOException("No PS3_GAME folder in the folder you picked. Pick the folder that contains PS3_GAME.")
        p.update("Measuring your copy...", 0, 0)
        val total = measure(g.id, p)
        val target = File(dest, "PS3_GAME.incoming")
        Store.deleteTree(target)   /* before measuring the free space: an earlier copy's leftovers */
        val free = StatFs(dest.path).availableBytes
        if (total + (512L shl 20) > free)
            throw IOException("Not enough space: the game needs " + Store.size(total) + ", " + Store.size(free) + " is free. " +
                "Free some space, or use the game where it is instead.")
        val done = longArrayOf(0)
        /* cancelled or failed: the part copied so far (up to 25 GB) goes, the game there before stays */
        // One transfer buffer for the entire operation, including nested folders.
        try {
            copyTree(g.id, target, total, done, p, ByteArray(4 shl 20))
            if (p.cancelled()) throw IOException("cancelled")
        } catch (e: Exception) { Store.deleteTree(target); throw e }
        publish(dest, target)
        return done[0]
    }

    /**
     * Copies into dest/PS3_GAME only what is missing there or of another size:
     * the repair of an incomplete copy, without copying 25 GB again. Returns
     * the bytes copied (0: nothing was missing).
     */
    @Throws(IOException::class)
    fun repairInto(dest: File, p: Progress): Long {
        recover(dest, fileMove)
        val g = findPs3Game() ?: throw IOException("No PS3_GAME folder in the folder you picked. Pick the folder that contains PS3_GAME.")
        p.update("Comparing your copy with the game here...", 0, 0)
        val todo = ArrayList<Pair<Doc, File>>()
        val total = collectMissing(g.id, File(dest, "PS3_GAME"), todo, p)
        if (todo.isEmpty()) return 0
        val free = StatFs(dest.path).availableBytes
        if (total + (256L shl 20) > free)
            throw IOException("Not enough space: the missing files need " + Store.size(total) + ", " + Store.size(free) + " is free.")
        val done = longArrayOf(0)
        val buf = ByteArray(4 shl 20)
        for ((d, f) in todo) {
            val parent = f.parentFile
            if (parent != null && !parent.isDirectory && !parent.mkdirs()) throw IOException("cannot create $parent")
            val part = File(f.path + ".part")
            try {
                (cr.openInputStream(DocumentsContract.buildDocumentUriUsingTree(tree, d.id)) ?: throw IOException("cannot read " + d.name)).use { input ->
                    FileOutputStream(part).use { out -> copyBytes(input, out, buf, d.name, total, done, p) }
                }
            } catch (e: Exception) { part.delete(); throw e }
            if (f.exists() && !f.delete()) throw IOException("cannot replace $f")
            if (!part.renameTo(f)) throw IOException("cannot move " + part.name + " into place")
            p.update(d.name, done[0], total)
        }
        return done[0]
    }

    private fun collectMissing(id: String, dst: File, todo: MutableList<Pair<Doc, File>>, p: Progress): Long {
        var t = 0L
        for (d in children(id)) {
            if (p.cancelled()) throw IOException("cancelled")
            val f = File(dst, d.name)
            if (isDir(d)) { t += collectMissing(d.id, f, todo, p); continue }
            if (splitPiece(d)) continue
            if (f.isFile && f.length() == d.size) continue
            todo.add(d to f)
            t += d.size
        }
        return t
    }

    private fun copyTree(id: String, dst: File, total: Long, done: LongArray, p: Progress, buf: ByteArray) {
        if (!dst.isDirectory && !dst.mkdirs()) throw IOException("cannot create $dst")
        for (d in children(id)) {
            if (p.cancelled()) throw IOException("cancelled")
            val f = File(dst, d.name)
            if (isDir(d)) { copyTree(d.id, f, total, done, p, buf); continue }
            if (splitPiece(d)) continue
            (cr.openInputStream(DocumentsContract.buildDocumentUriUsingTree(tree, d.id)) ?: throw IOException("cannot read " + d.name)).use { input ->
                FileOutputStream(f).use { out -> copyBytes(input, out, buf, d.name, total, done, p) }
            }
            p.update(d.name, done[0], total)
        }
    }

    /** The update folder in the pick: the one holding PARAM.SFO and USRDIR (the pick itself, or a
     *  folder named [id] up to two levels down, as the PS3 lays out /dev_hdd0/game/BCUS98124). */
    private fun findUpdate(id: String): Doc? {
        val root = DocumentsContract.getTreeDocumentId(tree)
        fun isUpdate(at: String) = children(at).let { c -> c.any { !isDir(it) && it.name == "PARAM.SFO" } && c.any { isDir(it) && it.name == "USRDIR" } }
        if (isUpdate(root)) return Doc(root, id, DocumentsContract.Document.MIME_TYPE_DIR, 0)
        for (d in children(root)) if (isDir(d)) {
            if (d.name == id && isUpdate(d.id)) return d
            children(d.id).firstOrNull { isDir(it) && it.name == id && isUpdate(it.id) }?.let { return it }
        }
        return null
    }

    /**
     * Copies the update's folder (PARAM.SFO and USRDIR) into [dest] (dev_hdd0/game/<its title id>),
     * replacing an update there before only once the new copy is complete and checked. Returns
     * the bytes copied.
     */
    @Throws(IOException::class)
    fun copyUpdateInto(dest: File, p: Progress, updateId: String? = null): Long {
        val id = dest.name
        val u = updateId?.let { Doc(it, id, DocumentsContract.Document.MIME_TYPE_DIR, 0) } ?: findUpdate(id) ?: throw IOException("No update in the folder you picked. Pick the $id folder " +
            "your PS3 installed update 1.20 to (it holds PARAM.SFO and USRDIR).")
        p.update("Measuring the update...", 0, 0)
        val total = measure(u.id, p)
        val incoming = updateIncoming(dest)
        Store.deleteTree(incoming)
        val free = StatFs(incoming.parent!!).availableBytes
        if (total + (256L shl 20) > free)
            throw IOException("Not enough space: the update needs " + Store.size(total) + ", " + Store.size(free) + " is free.")
        val done = longArrayOf(0)
        try {
            copyTree(u.id, incoming, total, done, p, ByteArray(4 shl 20))
            if (p.cancelled()) throw IOException("cancelled")
            GameFiles.updateValidate(incoming.path)
        } catch (e: Exception) { Store.deleteTree(incoming); throw e }
        installUpdate(incoming, dest, fileMove)
        return done[0]
    }

    /**
     * The real path of the picked folder (the one holding PS3_GAME), for
     * using it in place, or null when the provider is not local storage.
     */
    @Throws(IOException::class)
    fun folderPath(): String? {
        val g = findPs3Game() ?: throw IOException("No PS3_GAME folder in the folder you picked. Use where it is needs the unpacked game " +
            "folder. For a .iso or .zip, use Import a folder: it finds and extracts them.")
        val id = g.id                          /* e.g. "primary:Games/ACiT/PS3_GAME" */
        if (tree.authority != "com.android.externalstorage.documents") return null
        val colon = id.indexOf(':')
        if (colon < 0) return null
        val vol = id.substring(0, colon); val rel = id.substring(colon + 1)
        @Suppress("DEPRECATION")
        val base = if (vol == "primary") Environment.getExternalStorageDirectory().path else "/storage/$vol"
        return File(base, rel).parent
    }
}
