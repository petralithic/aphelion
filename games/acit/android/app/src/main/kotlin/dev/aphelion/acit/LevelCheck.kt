package dev.aphelion.acit

import java.io.IOException
import java.util.concurrent.atomic.AtomicBoolean

/**
 * The full read of the game's level archives against the disc's (2.8 GB): once after an import,
 * where the player waits for the copy anyway, and otherwise in the background while the launcher is
 * open, for a game that was put in place by hand. What was read is written down as it goes, so no
 * archive is read twice. Play never waits for it: [stop] ends it within a megabyte.
 */
internal class LevelCheck(private val read: (GameFiles.Progress) -> String) {
    /** The archives that aren't the disc's, a line each; null while they have not all been read. */
    @Volatile var odd: List<String>? = null
        private set
    private var running: AtomicBoolean? = null   /* the background read's "go on" */

    /** Reads what hasn't been read yet on a thread of its own; [done] on that thread when all of it has been. */
    @Synchronized fun ahead(done: () -> Unit) {
        if (running != null) return
        val goOn = AtomicBoolean(true)
        running = goOn
        Thread({
            val all = attempt { _, _, _ -> goOn.get() }
            synchronized(this) { if (running === goOn) running = null }
            if (all) done()
        }, "launcher-levels").apply { priority = Thread.MIN_PRIORITY }.start()
    }

    /** Ends the background read; the next [ahead] carries on where it was. */
    @Synchronized fun stop() { running?.set(false); running = null }

    /** After an import, with [progress] on screen: what to tell the player, "" when all is well or it was stopped. */
    fun now(progress: GameFiles.Progress): String {
        stop()
        odd = null
        attempt(progress)
        return said(odd.orEmpty())
    }

    /** One read at a time. True when every archive has been read. */
    private fun attempt(progress: GameFiles.Progress): Boolean = synchronized(read) {
        try { odd = read(progress).lines().filter { it.isNotEmpty() }; true } catch (_: IOException) { false }
    }

    companion object {
        fun of(c: android.content.Context, store: Store) = LevelCheck { p ->
            GameFiles.levelsVerify(store.gameRoot().path, java.io.File(c.filesDir, "levels-read").path, p)
        }

        fun said(odd: List<String>): String = if (odd.isEmpty()) "" else
            (if (odd.size == 1) "One level file isn't" else "${odd.size} level files aren't") +
                " the same as on the disc. If a level doesn't load, add the game again from your disc image.\n" + odd.joinToString("\n")
    }
}
