package dev.aphelion.acit

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import java.io.File
import java.io.IOException

/**
 * Update 1.20 on the phone itself (crates/get-update, libaphelion_update.so): downloaded from Sony's
 * server, opened with keys read from RPCS3's public source code, checked and put in place. One
 * [UpdateJob] for the process: it outlives a recreated launcher.
 */
internal object GetUpdate {
    /** For the button; crates/game-prep has the exact size. */
    const val SIZE = "14.6 MB"

    /** Set by tests, which have no native library. */
    @Volatile var forced: Boolean? = null
    private val loaded by lazy { try { System.loadLibrary("aphelion_update"); true } catch (_: LinkageError) { false } }

    /** False in an app packed without the library: the update's files are then asked for, as before. */
    val available: Boolean get() = forced ?: loaded

    /** Runs to the end on this thread: "done|stopped|again|wait|hand", seconds, and the folder or what to show, a line each. */
    @JvmStatic external fun run(work: String, installed: String, freeBytes: Long, progress: GameFiles.Progress): String

    /** Takes Sony's package from [fd], detached, into [work]: empty, or what is wrong with it. */
    @JvmStatic private external fun give(fd: Int, name: String, work: String): String

    /** The player's own .pkg, checked, where the download would be: the job then fetches only its keys. Null when it was
     *  taken, else why not. Not on the main thread. */
    fun give(c: Context, uri: android.net.Uri, name: String): String? = try {
        val fd = c.contentResolver.openFileDescriptor(uri, "r") ?: throw IOException()
        give(fd.detachFd(), name, folder(Store(c.applicationContext)).path).ifEmpty { null }
    } catch (_: Exception) { "$name couldn't be opened." }

    private var made: UpdateJob? = null
    @Volatile private var shown: Work? = null

    @Synchronized fun job(c: Context): UpdateJob = made ?: c.applicationContext.let { app ->
        val store = Store(app)
        val work = folder(store)
        UpdateJob(work, Phone(app, store, work))
    }.also { job ->
        made = job
        job.changed = {
            (job.state as? UpdateJob.State.Going)?.let { shown?.say(it.line, it.part) }
            LauncherActivity.now?.let { a -> a.ui.post { a.updateChanged() } }
        }
    }

    /** Beside the game's folders, so what is ready goes in place by a rename. */
    private fun folder(store: Store) = File(store.base, "update-1.20.getting")

    /** Starts it, or carries on, unless it is under way. [anyNetwork]: one that may cost money too. Call on the main thread. */
    fun start(c: Context, anyNetwork: Boolean) {
        val app = c.applicationContext
        val job = job(app)
        if (!job.begin()) return
        val w = Work("Getting update 1.20") { job.stop() }
        shown = w
        Works.begin(app, w)
        Thread({ try { job.go(anyNetwork) } finally { Works.end(w) } }, "launcher-update").start()
    }

    /** The launcher is open: carries on with what a closed app, a lost connection or GitHub's pause cut short.
     *  Returns how long until there is something to do, or null when there is nothing to wait for. */
    fun carryOn(c: Context): Long? {
        if (!available) return null
        val job = job(c)
        val left = job.left() ?: return null
        val wait = left.until - System.currentTimeMillis()
        if (wait > 0) { job.waitUntil(left.until); return wait }
        if (Phone.online(manager(c), left.anyNetwork)) start(c, left.anyNetwork)
        return null
    }

    /** The files came another way: what was downloaded isn't needed any more. */
    fun tidy(c: Context) { if (available) job(c).tidy() }

    private fun manager(c: Context) = c.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager?

    /** The connection in use may cost money. */
    fun metered(c: Context): Boolean = manager(c).let { Phone.online(it, true) && !Phone.online(it, false) }

    /** The phone's side of the job: the native half, the connection, and the files. */
    private class Phone(c: Context, private val store: Store, private val work: File) : UpdateJob.Io {
        private val manager = manager(c)
        @Volatile private var lost = 0
        private val watch = object : ConnectivityManager.NetworkCallback() {
            override fun onLost(network: Network) { lost++ }
        }

        override fun around(all: () -> Unit) {
            val watching = try { manager?.registerDefaultNetworkCallback(watch); manager != null } catch (_: RuntimeException) { false }
            try { all() } finally { if (watching) manager?.unregisterNetworkCallback(watch) }
        }
        override fun run(progress: GameFiles.Progress) = GetUpdate.run(work.path, store.update().path, store.base.usableSpace, progress)
        override fun online(anyNetwork: Boolean) = online(manager, anyNetwork)
        override fun drops() = lost
        override fun pause(ms: Long) = Thread.sleep(ms)
        override fun now() = System.currentTimeMillis()
        override fun needed() = !store.updateInstalled() || !programGood()
        override fun put(ready: File) = place(ready, store.update(), store.privateEboot(), store::updateInstalled, ::programGood)

        private fun programGood() = store.eboot().let { it.isFile && EbootFile.isKnown(it, store.game) }

        companion object {
            fun online(m: ConnectivityManager?, anyNetwork: Boolean): Boolean {
                val now = try { m?.getNetworkCapabilities(m.activeNetwork) } catch (_: SecurityException) { null } ?: return false
                return now.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) &&
                    (anyNetwork || now.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED))
            }
        }
    }

    /** Moves the update's files from [ready] to where the game reads them: only what is missing or wrong there. */
    @Throws(IOException::class)
    fun place(ready: File, update: File, program: File, updateGood: () -> Boolean, programGood: () -> Boolean) {
        /* The program lives apart from the update's folder, as when the player adds it. */
        val elf = File(ready.parentFile, "EBOOT.elf")
        elf.delete()
        if (!File(ready, "USRDIR/EBOOT.elf").renameTo(elf)) throw IOException("cannot move EBOOT.elf")
        if (!updateGood()) {
            Importer.updateIncoming(update)   /* makes the folder it goes in */
            Importer.installUpdate(ready, update)
        }
        /* Asked after the update: the one it replaced may have had a program in it. */
        if (!programGood()) {
            val dir = program.parentFile!!
            if (!dir.isDirectory && !dir.mkdirs()) throw IOException("cannot create $dir")
            if (!elf.renameTo(program)) throw IOException("cannot create $program")
        }
    }
}

/**
 * Getting the update, from the button to the files in place. What is downloaded stays in [work] until
 * then, so stopping, closing the app or losing the connection costs nothing. A note in [work] says it
 * was under way, so the app carries on when it is next open. No Android here: the tests run it.
 */
internal class UpdateJob(private val work: File, private val io: Io) {
    interface Io {
        /** Around a whole run: the connection is watched meanwhile. */
        fun around(all: () -> Unit)
        fun run(progress: GameFiles.Progress): String
        /** There is a connection it may use: [anyNetwork], one that may cost money too. */
        fun online(anyNetwork: Boolean): Boolean
        /** How many times the connection was lost so far. */
        fun drops(): Int
        fun pause(ms: Long)
        fun now(): Long
        /** The update or its program is missing or wrong. */
        fun needed(): Boolean
        fun put(ready: File)
    }

    sealed interface State {
        data object Off : State
        /** [part]: 0 to 1. */
        class Going(val line: String, val part: Float) : State
        /** GitHub asked for a pause until then. */
        class Waiting(val until: Long) : State
        /** [byHand]: again won't help. [problem]: it is one, not the player's own Stop. */
        class Ended(val said: String, val byHand: Boolean = false, val problem: Boolean = true) : State
        data object Done : State
    }

    /** What was under way when the app was closed or gave up waiting for a connection. */
    class Left(val anyNetwork: Boolean, val until: Long)

    @Volatile var state: State = State.Off
        internal set
    /** Told on the job's thread. */
    @Volatile var changed: () -> Unit = {}
    @Volatile private var stopped = false
    private val note = File(work, "going")
    private var told = 0L
    private var toldKind = ""

    /** Some of it is here already. */
    fun begun() = work.list()?.any { it != note.name && it != "ready" } == true

    /** False when it is under way. Else it counts as under way from here, and [go] has to follow. */
    @Synchronized fun begin(): Boolean {
        if (state is State.Going) return false
        stopped = false
        state = State.Going(STARTING, 0f)
        return true
    }

    /** The player's Stop; also of a pause. */
    @Synchronized fun stop() {
        stopped = true
        if (state is State.Waiting) { note.delete(); state = State.Ended(STOPPED, problem = false); changed() }
    }

    @Synchronized fun waitUntil(until: Long) { if (state !is State.Going) state = State.Waiting(until) }

    /** null while it is under way, or when nothing was. */
    fun left(): Left? {
        if (state is State.Going) return null
        val kept = Store.keyValues(note)
        if (kept.isEmpty()) return null
        /* A clock set back must not make it wait for longer than GitHub can ask for. */
        val until = (kept["until"]?.toLongOrNull() ?: 0L).let { if (it > io.now() + DAY_MS) 0L else it }
        return Left(kept["any"] == "1", until)
    }

    @Synchronized fun tidy() { if (state !is State.Going && work.exists()) { Store.deleteTree(work); state = State.Off } }

    /** To the end, on a worker thread. */
    fun go(anyNetwork: Boolean) = io.around {
        val end = try { toTheEnd(anyNetwork) } catch (_: IOException) { State.Ended(NO_ROOM) }
        synchronized(this) { state = end }
        changed()
    }

    private fun toTheEnd(anyNetwork: Boolean): State {
        remember(anyNetwork, 0)
        var more = 0
        while (true) {
            if (!io.needed()) return done()
            val drops = io.drops()
            /* Whatever breaks in there: the player reads a sentence, not a stack trace. */
            val told = try { io.run(::progress) } catch (_: Exception) { "again\n0\n$BROKEN" } catch (_: LinkageError) { "again\n0\n$BROKEN" }
            val (kind, seconds, said) = (told.split('\n', limit = 3) + listOf("", "", "")).take(3)
            if (kind == "done") return try { io.put(File(said)); done() } catch (_: IOException) { note.delete(); State.Ended(NOT_PUT) }
            if (stopped || kind == "stopped") { note.delete(); return State.Ended(STOPPED, problem = false) }
            if (kind == "wait") {
                val until = io.now() + (seconds.toLongOrNull() ?: 0L).coerceIn(10, DAY_MS / 1000) * 1000
                remember(anyNetwork, until)
                return State.Waiting(until)
            }
            if (kind == "hand") { note.delete(); return State.Ended(said, byHand = true) }
            /* The connection went: not worth a question. It can take a moment to work once it is back. */
            if (io.drops() != drops || !io.online(anyNetwork)) more = 3
            else if (more-- <= 0) { note.delete(); return State.Ended(said.ifEmpty { BROKEN }) }
            if (!connected(anyNetwork))
                return if (stopped) { note.delete(); State.Ended(STOPPED, problem = false) } else State.Ended(said)
        }
    }

    private fun done(): State { Store.deleteTree(work); return State.Done }

    /** Waits up to ten minutes for a connection that has been there for three seconds. */
    private fun connected(anyNetwork: Boolean): Boolean {
        var there = 0
        repeat(600) {
            if (stopped) return false
            there = if (io.online(anyNetwork)) there + 1 else 0
            if (there > 3) return true
            progress(if (!anyNetwork && io.online(true)) FOR_WIFI else FOR_NETWORK, ((state as? State.Going)?.part?.times(1000) ?: 0f).toLong(), 1000)
            io.pause(1000)
        }
        return false
    }

    private fun progress(line: String, at: Long, of: Long): Boolean {
        if (stopped) return false
        state = State.Going(line, at.toFloat() / of)
        val kind = line.takeWhile { !it.isDigit() }
        if (kind != toldKind || io.now() - told !in 0..200) { toldKind = kind; told = io.now(); changed() }
        return true
    }

    private fun remember(anyNetwork: Boolean, until: Long) {
        if (!work.isDirectory && !work.mkdirs()) throw IOException("cannot create $work")
        Store.writeText(note, "any=${if (anyNetwork) 1 else 0}\nuntil=$until\n")
    }

    companion object {
        private const val DAY_MS = 86_400_000L
        const val STARTING = "Starting"
        const val STOPPED = "Stopped. What was downloaded is kept."
        const val FOR_NETWORK = "Waiting for a connection. It carries on by itself"
        const val FOR_WIFI = "Waiting for Wi-Fi. To use mobile data, stop and then carry on"
        const val BROKEN = "Something went wrong while getting the update. Try again, or add the files yourself."
        const val NOT_PUT = "The update is downloaded, but it couldn't be put in place. Restart the device and try again."
        const val NO_ROOM = "The app's storage can't be written to. Free some space, then try again."
    }
}
