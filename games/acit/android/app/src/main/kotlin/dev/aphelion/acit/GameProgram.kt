package dev.aphelion.acit

import android.content.Context
import android.content.res.AssetManager
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.security.DigestInputStream
import java.security.MessageDigest
import java.util.zip.ZipInputStream

/**
 * The game's program (libmain.so): inside an app the player built on their computer, or, for the
 * public app, in the game file their computer makes from their own copy (android-build --game-file:
 * a zip with a list of its parts and their SHA-256, libmain.so and update 1.20).
 *
 * The game file is code this app runs, so it lives in the app's private files, read-only once in
 * place, and Set up says to add only one made by the player.
 */
internal object GameProgram {
    const val LIB = "libmain.so"
    private const val LIST = "aphelion-game.txt"
    private const val FORMAT = "1"
    private const val SFO = "PARAM.SFO"
    private const val EBOOT = "USRDIR/EBOOT.elf"
    /** Far above any real one (about 140 MB): a file that isn't ours can't fill the phone. */
    private const val MOST = 1L shl 30

    /** What the public app says it fits (android-build's fit), or null when this app has the program inside. */
    fun wanted(assets: AssetManager): String? =
        try { assets.open("game-file.txt").use { String(Store.readAll(it, 64)).trim() }.ifEmpty { null } } catch (_: IOException) { null }

    fun folder(files: File, game: GamesTable.Game) = File(if (game.folder.isEmpty()) files else File(files, game.folder), "game-program")

    /** The library to load, or null when it is inside the app. */
    fun library(c: Context): File? = if (wanted(c.assets) == null) null else File(folder(c.filesDir, Games.chosen(c)), LIB)

    /** null when the game file here fits this app, "" when there is none, else what is wrong with it. */
    fun problem(folder: File, wanted: String): String? {
        val list = Store.keyValues(File(folder, LIST))
        if (list.isEmpty() || !File(folder, LIB).isFile) return ""
        return if (list["fit"] == wanted) null else OTHER_VERSION
    }

    /** Which version of Aphelion made the one here. */
    fun version(folder: File): String? = Store.keyValues(File(folder, LIST))["version"]

    /**
     * Takes a game file: every part is checked against its list before anything here changes, and the
     * one it replaces stays until then. [update] is given the folder with the update's two files, when
     * they came with it. Call on a worker thread.
     */
    @Throws(IOException::class)
    @Synchronized
    fun install(from: InputStream, folder: File, wanted: String, game: GamesTable.Game, update: (File) -> Unit) {
        val incoming = File(folder.path + ".new"); val old = File(folder.path + ".old")
        Store.deleteTree(incoming)
        if (!File(incoming, "USRDIR").mkdirs()) throw IOException("Can't write to this app's storage.")
        try {
            unpack(from, incoming, wanted, game)
            if (File(incoming, SFO).isFile && File(incoming, EBOOT).isFile) update(incoming)
            Store.deleteTree(File(incoming, "USRDIR")); File(incoming, SFO).delete()
            File(incoming, LIB).setReadOnly()
            Store.deleteTree(old)
            if (folder.exists() && !folder.renameTo(old)) throw IOException("The game file here couldn't be replaced.")
            if (!incoming.renameTo(folder)) { old.renameTo(folder); throw IOException("The game file couldn't be put in place.") }
            Store.deleteTree(old)
        } finally { Store.deleteTree(incoming) }
    }

    /** The game file's update, put where the player's own would be, when they have none. */
    @Throws(IOException::class)
    fun bringUpdate(from: File, store: Store) {
        if (!store.updateInstalled()) File(from, SFO).inputStream().use { Bundled.update(it, store) }
        if (!store.eboot().exists()) File(from, EBOOT).inputStream().use { Bundled.program(it, store.privateEboot(), EbootFile.wanted(store.game)) }
    }

    /** Unpacks the parts this app knows into [into] and checks them all. */
    private fun unpack(from: InputStream, into: File, wanted: String, game: GamesTable.Game) {
        val list = HashMap<String, String>(); val sums = HashMap<String, String>()
        var left = MOST
        ZipInputStream(from.buffered(1 shl 16)).use { zip ->
            while (true) {
                val e = zip.nextEntry ?: break
                val name = e.name
                if (list.isEmpty()) {   /* the list comes first; anything else isn't a game file */
                    if (name != LIST) throw IOException(NOT_ONE)
                    val text = String(Store.readAll(zip, 1 shl 14))
                    text.lineSequence().filter { '=' in it }.forEach { list[it.substringBefore('=')] = it.substringAfter('=').trim() }
                    if (list["format"] == null) throw IOException(NOT_ONE)
                    if (list["format"] != FORMAT || list["fit"] != wanted) throw IOException(OTHER_VERSION)
                    /* A list without a name is A Crack in Time's, the first there was. */
                    if ((list["game"] ?: GamesTable.GAMES.first().id) != game.id) throw IOException("This game file is for another game, not ${game.name}.")
                    Store.writeText(File(into, LIST), text)
                    continue
                }
                if (name != LIB && name != SFO && name != EBOOT) continue
                val md = MessageDigest.getInstance("SHA-256")
                File(into, name).outputStream().use { out ->
                    val b = ByteArray(1 shl 16); val s = DigestInputStream(zip, md)
                    while (true) {
                        val n = s.read(b); if (n < 0) break
                        left -= n; if (left < 0) throw IOException(NOT_ONE)
                        out.write(b, 0, n)
                    }
                    out.fd.sync()
                }
                sums[name] = md.digest().joinToString("") { "%02x".format(it) }
            }
        }
        if (list.isEmpty()) throw IOException(NOT_ONE)
        for (name in listOf(LIB, SFO, EBOOT)) {
            val want = list[name] ?: if (name == LIB) throw IOException(NOT_ONE) else continue
            if (sums[name] != want) throw IOException("This game file is damaged. Copy it from your computer again.")
        }
    }

    const val NOT_ADDED = "The game file isn't added yet."
    const val NOT_ONE = "This isn't a game file for Aphelion. It ends in .aphgame, and Aphelion on your computer makes it."
    const val OTHER_VERSION = "This game file doesn't fit this version of the app. Update Aphelion on your computer and on this device, then make the game file again."
}
