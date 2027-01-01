package dev.aphelion.acit

import android.os.Build
import java.io.File

/**
 * Save sync with the other devices (docs/save-sync.md), in Rust (crates/savesync through
 * crates/game-files, libaphelion_files.so): pull before play, push after, and push each slot the
 * game saves while it runs. Off until this phone is paired with another device (by itself with one
 * on the same network, or with a one-time code; then direct sync over iroh with no account or
 * server) or Settings has APH_SAVESYNC_DIR. The calls do network and file work: never on the
 * UI thread. Each returns the lines to show, one per slot that changed, empty when nothing did.
 */
internal object SaveSync {
    /* false only in tests on a computer: sync is off there */
    private val loaded = try { System.loadLibrary("aphelion_files"); true } catch (_: UnsatisfiedLinkError) { false }

    @JvmStatic private external fun fetch(settings: String): String
    @JvmStatic private external fun apply(savedata: String, backups: String, settings: String): String
    @JvmStatic private external fun hurry(on: Boolean)
    @JvmStatic private external fun replaced(backups: String): String
    @JvmStatic private external fun restore(savedata: String, backups: String, from: String): String
    @JvmStatic private external fun saves(savedata: String): String
    @JvmStatic private external fun delete(savedata: String, backups: String, chosen: String): String
    @JvmStatic private external fun cameBack(savedata: String, names: String): String
    @JvmStatic private external fun push(savedata: String, settings: String): String
    @JvmStatic private external fun watchStart(savedata: String, settings: String): Boolean
    @JvmStatic private external fun watchPoll(): String
    @JvmStatic private external fun watchStop()
    @JvmStatic private external fun attachContext(context: android.content.Context)
    @JvmStatic private external fun pairStart(settings: String): String
    @JvmStatic private external fun pairPoll(ms: Int): String
    @JvmStatic private external fun pairCancel()
    @JvmStatic private external fun pairWith(settings: String, ticket: String): String
    @JvmStatic private external fun paired(settings: String): Boolean
    @JvmStatic private external fun answerDevice(settings: String, id: String, yes: Boolean): String
    @JvmStatic private external fun devices(settings: String): String
    @JvmStatic private external fun removeDevice(settings: String, id: String): String
    @JvmStatic private external fun auto(settings: String): Boolean
    @JvmStatic private external fun setAuto(settings: String, on: Boolean): String

    @JvmStatic private external fun cloud(settings: String): String
    @JvmStatic private external fun setCloud(settings: String, file: String): String

    /** A paired device. */
    class Device(val id: String, val name: String)

    /** The launcher's settings as KEY=value lines, with this phone's name for the manifest. New devices
     *  pair by themselves only while the app is [open]: nobody would see it, and the network may be a stranger's. */
    private fun settings(store: Store, open: Boolean = true): String {
        val s = store.settings()
        if (s["APH_SAVESYNC_DEVICE"].isNullOrEmpty()) s["APH_SAVESYNC_DEVICE"] = Build.MODEL ?: "android"
        s["APH_SAVESYNC_HOME"] = settingsHome(store).path
        if (s["APH_SAVESYNC_BACKUPS"].isNullOrEmpty()) s["APH_SAVESYNC_BACKUPS"] = File(store.backups().parentFile, "sync-backups/in-game").path
        s["APH_SAVESYNC_SAVEDATA"] = store.saves().path
        s["APH_SAVESYNC_LOOK"] = LOOK_S.toString()
        if (!open) s["APH_SAVESYNC_AUTO"] = "0"
        return s.entries.joinToString("\n") { it.key + "=" + it.value }
    }

    /* Whose logs are sent, for crates/savesync logs.rs: the folder's path in this file, or no file. */
    private fun logsFile(store: Store) = File(settingsHome(store), "send-logs")
    private fun settingsHome(store: Store) =
        store.settings()["APH_SAVESYNC_HOME"].let { if (it.isNullOrEmpty()) File(store.backups().parentFile, "sync") else File(it) }

    /** Whether this phone's game logs go to the paired devices. */
    fun sendsLogs(store: Store): Boolean = logsFile(store).exists()
    fun sendLogs(store: Store, on: Boolean) {
        val f = logsFile(store)
        if (!on) { f.delete(); return }
        f.parentFile?.mkdirs()
        f.writeText(File(store.base, "runs").path)
    }

    @Volatile private var attached = false
    @Volatile private var app: android.content.Context? = null

    /* The cloud copy's document, by the address in this file; the sync's own setting says whether it is used. */
    private fun addressFile(store: Store) = File(store.backups().parentFile, "sync-cloud.uri")
    private var copy: Pair<String, CloudCopy>? = null

    @Synchronized private fun cloudCopy(store: Store): CloudCopy? {
        val c = app ?: return null
        val at = try { addressFile(store).readText().trim() } catch (_: java.io.IOException) { "" }
        if (at.isEmpty()) return null
        copy?.takeIf { it.first == at }?.let { return it.second }
        return CloudCopy(store.backups().parentFile!!, PickedDocument(c, android.net.Uri.parse(at))).also { copy = Pair(at, it) }
    }

    /** The document the saves are also kept in, or null. */
    fun cloudDocument(store: Store): android.net.Uri? = if (!loaded || cloud(settings(store)).isEmpty()) null else
        try { addressFile(store).readText().trim().takeIf { it.isNotEmpty() }?.let(android.net.Uri::parse) } catch (_: java.io.IOException) { null }

    /** Keeps the saves in the document at [uri] too, or in none: the error, or nothing. */
    fun keepInCloud(store: Store, uri: android.net.Uri?): String {
        val c = app ?: return "error: not ready"
        val was = cloudDocument(store)
        if (uri == null) {
            val said = setCloud(settings(store), "")
            if (said.isEmpty()) { addressFile(store).delete(); was?.let { PickedDocument.letGo(c, it) } }
            return said
        }
        try { PickedDocument.keep(c, uri) } catch (_: SecurityException) { return "error: that app doesn't let the file be kept open. Try another storage" }
        val new = CloudCopy(store.backups().parentFile!!, PickedDocument(c, uri))
        /* nothing is changed before the document has been read and is one of ours, or new */
        val said = new.during { if (new.file.isFile) setCloud(settings(store), new.file.path) else "error: the file can't be read" }.first
        if (said.isNotEmpty()) { if (uri != was) PickedDocument.letGo(c, uri); return said }
        addressFile(store).writeText(uri.toString())
        if (was != null && was != uri) PickedDocument.letGo(c, was)
        return ""
    }
    /** Hands the app context to the Rust side (iroh reads the system DNS settings through it).
     *  Each activity calls it once before any sync call. */
    fun attach(context: android.content.Context) {
        if (attached || !loaded) return
        app = context.applicationContext
        attachContext(context.applicationContext); attached = true
    }

    fun enabled(store: Store): Boolean =
        loaded && (paired(settings(store)) || !store.setting("APH_SAVESYNC_DIR", "").isBlank())

    /** Devices on the same network pair by themselves. */
    fun pairsItself(store: Store): Boolean = loaded && auto(settings(store))
    fun pairItself(store: Store, on: Boolean): String = setAuto(settings(store), on)

    fun paired(store: Store): List<Device> = if (!loaded) emptyList() else
        devices(settings(store)).lines().mapNotNull { l -> l.split('\t').takeIf { it.size == 2 }?.let { Device(it[0], it[1]) } }

    /** Unpairs it for good: the error, or nothing. */
    fun remove(store: Store, id: String): String = removeDevice(settings(store), id)

    /** Whether the device a [fetchNow] asked about is the player's. */
    fun answer(store: Store, id: String, yes: Boolean): String = answerDevice(settings(store), id, yes)

    /** Ours out and theirs in, with the app closed: "ok", or what a later try is for. */
    fun quietly(store: Store): String {
        val said = fetchNow(store, open = false)
        applyFetched(store)
        val sent = pushNow(store, open = false)
        return if (sent.contains("failed")) sent else said
    }

    /** This phone's one-time pairing ticket (or "error: ..."); then [waitForPair]. */
    fun offerTicket(store: Store): String = pairStart(settings(store))
    /** Blocks until the ticket is used, [seconds] pass or [stop] says so: "paired", "" (stopped) or the error. */
    fun waitForPair(seconds: Int, stop: () -> Boolean): String {
        val until = System.nanoTime() + seconds * 1_000_000_000L
        while (!stop()) {
            val r = pairPoll(300)
            if (r != "waiting") return r
            if (System.nanoTime() > until) { pairCancel(); return "error: nobody used the code in time" }
        }
        pairCancel()
        return ""
    }
    /** Pairs with the device that showed [ticket]: "paired" or the error. */
    fun pairWithTicket(store: Store, ticket: String): String = pairWith(settings(store), ticket.trim())

    private fun log(store: Store, lines: String) {
        if (lines.isEmpty()) return
        try { File(store.backups().parentFile, "savesync.log").appendText(lines + "\n") } catch (_: Exception) { }
    }

    /** Asks the paired devices for their saves without touching ours: "off", "ok", "missed N" (that many
     *  devices not reached; 0: the cloud copy wasn't), "cloud N" (they weren't, the cloud copy was), "ask\tID\tNAME" (is that device the player's? [answer]) or "error: ...".
     *  [applyFetched] brings them in. It pairs with devices on this network first; with none paired
     *  it looks for [LOOK_S] seconds. */
    fun fetchNow(store: Store, open: Boolean = true): String {
        val c = cloudCopy(store) ?: return fetch(settings(store, open))
        val (said, there) = c.during { fetch(settings(store, open)) }
        return if (there || said.startsWith("ask")) said else "missed 0"
    }

    /** Brings in what the last [fetchNow] got, with no network. */
    fun applyFetched(store: Store): String {
        if (!enabled(store)) return ""
        val dir = File(store.backups().parentFile, "sync-backups/" + System.currentTimeMillis())
        return apply(store.saves().path, dir.path, settings(store)).also { log(store, it) }
    }

    /** A save here: its folder's name, place, minutes played (-1: unknown), when it was saved, and which version of it this is. */
    class Save(val name: String, val place: String, val minutes: Int, val savedAt: Long, val version: String) {
        val slot get() = name.substringAfterLast('_')
    }

    /** The saves here, the last saved first. */
    fun savesHere(store: Store): List<Save> = if (!loaded) emptyList() else
        saves(store.saves().path).lines().mapNotNull { l ->
            val f = l.split('\t')
            if (f.size != 5) null else Save(f[0], f[1], f[2].toIntOrNull() ?: -1, f[3].toLongOrNull() ?: 0L, f[4])
        }

    /** Deletes [all], here and, with the next push, on the other devices. They join [replacedSaves]. The error, or nothing. */
    fun delete(store: Store, all: List<Save>): String =
        delete(store.saves().path, File(syncBackups(store), System.currentTimeMillis().toString()).path, all.joinToString("\n") { it.name + "\t" + it.version })
            .also { log(store, "deleted: " + all.joinToString { "slot ${it.slot}, ${it.place}" } + " " + it) }

    /** The player put the slots [names] back: a delete from before now doesn't take them. */
    fun cameBack(store: Store, names: List<String>) {
        if (loaded) cameBack(store.saves().path, names.joinToString("\n")).let { if (it.isNotEmpty()) log(store, "imported: $it") }
    }

    /** A save a sync replaced, or that was [deleted]: its folder, slot number, place, minutes played (-1: unknown) and when it was saved. */
    class Replaced(val from: String, val slot: String, val place: String, val minutes: Int, val savedAt: Long, val deleted: Boolean)

    private fun syncBackups(store: Store) = File(store.backups().parentFile, "sync-backups")

    /** The saves syncs replaced and those that were deleted, the last saved first. */
    fun replacedSaves(store: Store): List<Replaced> = if (!loaded) emptyList() else
        replaced(syncBackups(store).path).lines().mapNotNull { l ->
            val f = l.split('\t')
            if (f.size != 6) null else Replaced(f[0], f[1].substringAfterLast('_'), f[2], f[3].toIntOrNull() ?: -1, f[4].toLongOrNull() ?: 0L, f[5] == "deleted")
        }

    /** Puts [r] back in its slot; the save there now joins the list. The error, or nothing. */
    fun putBack(store: Store, r: Replaced): String =
        restore(store.saves().path, File(syncBackups(store), System.currentTimeMillis().toString()).path, r.from)
            .also { log(store, "put back: slot ${r.slot}, ${r.place} " + it) }

    /** True: every network wait of this process ends now and none starts, until false. */
    fun hurryUp(on: Boolean) { if (loaded) { hurry(on); copy?.second?.hurryUp(on) } }

    fun pushNow(store: Store, open: Boolean = true): String {
        if (!enabled(store)) return ""
        val c = cloudCopy(store)
        val out = if (c == null) push(store.saves().path, settings(store, open)) else {
            val (said, there) = c.during { push(store.saves().path, settings(store, open)) }
            if (there) said else (said + "\nthe cloud copy: failed, and is tried again").trim()
        }
        log(store, out)
        return out
    }

    private const val LOOK_S = 60

    /** The running watcher thread; read and written under [watchLock]. */
    private var watcher: Thread? = null
    private val watchLock = Any()

    /** In the game's process: push each slot the game finishes saving (quiet for 3 s), polled every 2 s.
     *  It runs whether or not sync is on: the in-game menu's Saves page (Rust, through the same native
     *  watcher) can pair a device, and from then on the polls push. */
    fun startWatching(store: Store) {
        synchronized(watchLock) {
            if (watcher != null) return
            val t = Thread({
                val me = Thread.currentThread()
                watchStart(store.saves().path, settings(store))
                try {
                    while (!me.isInterrupted) {
                        Thread.sleep(2000)
                        log(store, watchPoll())
                    }
                } catch (_: InterruptedException) {
                } finally {
                    /* The native watcher is one per process: a stopped thread whose last poll
                     * ran long (a network push) must not stop the one a new start made since. */
                    /* A thread that died of an exception clears itself, so a later start can run. */
                    synchronized(watchLock) {
                        if (watcher === me) watcher = null
                        if (watcher == null) watchStop()
                    }
                }
            }, "savesync")
            t.isDaemon = true
            watcher = t
            t.start()
        }
    }

    fun stopWatching() { synchronized(watchLock) { watcher?.interrupt(); watcher = null } }
}
