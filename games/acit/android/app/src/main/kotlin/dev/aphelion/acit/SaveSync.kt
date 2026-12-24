package dev.aphelion.acit

import android.os.Build
import java.io.File

/**
 * Save sync with the other devices (docs/save-sync.md), in Rust (crates/savesync through
 * crates/game-files, libaphelion_files.so): pull before play, push after, and push each slot the
 * game saves while it runs. Off until this phone is paired with another device (meld over iroh:
 * a one-time ticket, then direct sync with no account or server) or Settings has APH_SAVESYNC_DIR. The calls do network and file work: never on the
 * UI thread. Each returns the lines to show, one per slot that changed, empty when nothing did.
 */
internal object SaveSync {
    /* false only in tests on a computer: sync is off there */
    private val loaded = try { System.loadLibrary("aphelion_files"); true } catch (_: UnsatisfiedLinkError) { false }

    @JvmStatic private external fun fetch(settings: String): String
    @JvmStatic private external fun apply(savedata: String, backups: String, settings: String): String
    @JvmStatic private external fun hurry(on: Boolean)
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

    /** The launcher's settings as KEY=value lines, with this phone's name for the manifest. */
    private fun settings(store: Store): String {
        val s = store.settings()
        if (s["APH_SAVESYNC_DEVICE"].isNullOrEmpty()) s["APH_SAVESYNC_DEVICE"] = Build.MODEL ?: "android"
        if (s["APH_SAVESYNC_HOME"].isNullOrEmpty()) s["APH_SAVESYNC_HOME"] = File(store.backups().parentFile, "sync").path
        if (s["APH_SAVESYNC_BACKUPS"].isNullOrEmpty()) s["APH_SAVESYNC_BACKUPS"] = File(store.backups().parentFile, "sync-backups/in-game").path
        return s.entries.joinToString("\n") { it.key + "=" + it.value }
    }

    @Volatile private var attached = false

    /** Hands the app context to the Rust side (iroh reads the system DNS settings through it).
     *  Each activity calls it once before any sync call. */
    fun attach(context: android.content.Context) {
        if (attached || !loaded) return
        attachContext(context.applicationContext); attached = true
    }

    fun enabled(store: Store): Boolean =
        loaded && (paired(settings(store)) || !store.setting("APH_SAVESYNC_DIR", "").isBlank())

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
     *  devices not reached) or "error: ...". [applyFetched] brings them in. */
    fun fetchNow(store: Store): String = fetch(settings(store))

    /** Brings in what the last [fetchNow] got, with no network. */
    fun applyFetched(store: Store): String {
        if (!enabled(store)) return ""
        val dir = File(store.backups().parentFile, "sync-backups/" + System.currentTimeMillis())
        return apply(store.saves().path, dir.path, settings(store)).also { log(store, it) }
    }

    /** True: every network wait of this process ends now and none starts, until false. */
    fun hurryUp(on: Boolean) = hurry(on)

    fun pushNow(store: Store): String {
        if (!enabled(store)) return ""
        return push(store.saves().path, settings(store)).also { log(store, it) }
    }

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
