package dev.aphelion.acit

import android.content.res.AssetManager
import java.io.File
import java.io.IOException
import java.io.InputStream

/**
 * Update 1.20 inside the app: the computer that builds the player's APK already has it, so it puts
 * PARAM.SFO and the update's decrypted program under assets/update (such an APK is the player's own
 * and isn't for sharing). They are put in place when the player hasn't added their own, which always win. An
 * APK without them leaves both steps to the player.
 */
internal object Bundled {
    private const val SFO = "update/PARAM.SFO"
    private const val PROGRAM = "update/USRDIR/EBOOT.elf"

    /** This app was made with the player's update in it. */
    fun inside(assets: AssetManager): Boolean = open(assets, SFO)?.use { true } ?: false

    /** Puts in place what is missing. Quick when nothing is; call on a worker thread. */
    @Synchronized
    fun install(assets: AssetManager, store: Store, known: String? = null) {
        try {
            if (!store.updateInstalled()) open(assets, SFO)?.use { update(it, store) }
            if (!store.eboot().exists()) open(assets, PROGRAM)?.use { program(it, store.privateEboot(), known ?: EbootFile.wanted(store.game)) }
        } catch (e: IOException) { android.util.Log.w("acit", "the update in the app was not used: $e") }
    }

    /** Puts the update in place from its PARAM.SFO: its program is [program]. */
    @Throws(IOException::class)
    fun update(sfo: InputStream, store: Store) {
        val dest = store.update(); val incoming = Importer.updateIncoming(dest)
        Store.deleteTree(incoming)
        try {
            if (!File(incoming, "USRDIR").mkdirs()) throw IOException("cannot create $incoming")
            File(incoming, "PARAM.SFO").outputStream().use { Store.copy(sfo, it) }
            GameFiles.updateValidate(incoming.path)
            Importer.installUpdate(incoming, dest)
        } finally { Store.deleteTree(incoming) }
    }

    private fun open(assets: AssetManager, name: String): InputStream? = try { assets.open(name) } catch (_: IOException) { null }

    /** Copies the program to [target] whole and checked, or not at all. */
    @Throws(IOException::class)
    fun program(from: InputStream, target: File, known: String) {
        val dir = target.parentFile!!
        if (!dir.isDirectory && !dir.mkdirs()) throw IOException("cannot create $dir")
        val tmp = File.createTempFile(".bundled-", ".tmp", dir)
        try {
            val md = java.security.MessageDigest.getInstance("SHA-256")
            tmp.outputStream().use { out -> java.security.DigestInputStream(from, md).let { Store.copy(it, out) }; out.fd.sync() }
            if (md.digest().joinToString("") { "%02x".format(it) } != known) throw IOException("EBOOT.elf isn't update 1.20's")
            if (!tmp.renameTo(target)) throw IOException("cannot create $target")
        } finally { tmp.delete() }
    }
}
