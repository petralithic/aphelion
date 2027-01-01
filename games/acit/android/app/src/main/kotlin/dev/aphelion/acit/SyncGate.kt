package dev.aphelion.acit

import java.util.concurrent.Callable
import java.util.concurrent.ExecutionException
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.Future
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

/**
 * The launcher's save sync, one job at a time, so that Play never waits long for a device that is
 * off and nothing in the launcher still has the sync store open once the game opens it.
 *
 * [ahead] asks the other devices for their saves while the home screen is open. Play calls [settle],
 * which takes that answer or gives the devices a moment, ends whatever is still on the network, and
 * lets nothing new start until [release]. No job here touches a save slot except [later]'s push,
 * which only reads them; what [ahead] got is brought in by the caller after [settle].
 */
internal class SyncGate(
    /** Blocks on the network: "off", "ok", "missed N", "cloud N", "ask..." or "error: ..." (SaveSync.fetch). */
    private val fetch: () -> String,
    /** True ends every network wait now and lets none start (SaveSync.hurry). */
    private val setHurry: (Boolean) -> Unit,
    private val now: () -> Long,
) {
    enum class State {
        /** No other device is paired. */ OFF,
        /** A device on this network has saves too: is it the player's? */ ASKS,
        /** Every paired device answered. */ SYNCED,
        /** A paired device is off or out of reach. */ MISSED,
        /** A paired device is off, but the copy in the player's cloud storage is here. */ CLOUD,
        /** Only that copy couldn't be reached. */ NO_CLOUD,
        /** Play didn't wait for the answer. */ SKIPPED,
        FAILED,
        /** The last job didn't end: its store may still be open, so nothing is brought in. */ STUCK,
    }

    private val worker: ExecutorService = Executors.newSingleThreadExecutor { r -> Thread(r, "savesync-launcher").apply { isDaemon = true } }
    private var held = false
    /** Network waits are being ended: what a fetch says then is no answer. */
    @Volatile private var hurried = false
    private fun hurry(on: Boolean) { hurried = on; setHurry(on) }
    private var last: Future<State>? = null
    private var doneAt = 0L

    /** The last answer, null before the first. */
    @Volatile var state: State? = null
        private set

    /** The device asked about while [state] is ASKS: id and name. */
    @Volatile var asks: Pair<String, String>? = null
        private set

    /** Told on the worker thread when an answer arrives. */
    @Volatile var onState: ((State) -> Unit)? = null

    private fun start(): Future<State> = worker.submit(Callable {
        val said = try { fetch() } catch (e: RuntimeException) { "error: " + e.message }
        val s = when {
            said == "off" -> State.OFF
            said == "ok" -> State.SYNCED
            said == "missed 0" -> State.NO_CLOUD
            said.startsWith("cloud") -> State.CLOUD
            said.startsWith("missed") -> State.MISSED
            said.startsWith("ask\t") -> State.ASKS
            else -> State.FAILED
        }
        asks = if (s == State.ASKS) said.split('\t').let { Pair(it.getOrElse(1) { "" }, it.getOrElse(2) { "" }) } else null
        val cut = hurried && s != State.SYNCED && s != State.CLOUD && s != State.OFF
        synchronized(this) { if (cut) last = null else { state = s; doneAt = now() } }
        if (!cut) onState?.invoke(s)
        s
    }).also { last = it }

    private fun fresh(forMs: Long): Boolean { val l = last ?: return false; return !l.isDone || now() - doneAt < forMs }

    /** Asks the other devices for their saves, unless that is under way or was just done. With none paired it looks on. */
    @Synchronized fun ahead() { if (!held && !fresh(if (state == State.OFF) 0 else AGAIN_MS)) start() }

    /** [ahead], whatever was just done: something changed. */
    @Synchronized fun anew() { if (!held && last?.isDone != false) start() }

    /** The launcher left the screen: nothing looks for new devices any more. */
    @Synchronized fun rest() { if (!held) { hurry(true); worker.execute { synchronized(this) { if (!held) hurry(false) } } } }

    /** Runs [work] (the push after play) when nothing else is syncing. */
    @Synchronized fun later(work: () -> Unit) { if (!held) worker.execute { try { work() } catch (_: RuntimeException) { } } }

    /**
     * For Play: the other devices' answer, waiting at most [limitMs] for it. A device that answered
     * a few seconds ago, or was off a minute ago, isn't asked again. Afterwards nothing syncs here until [release].
     */
    fun settle(limitMs: Long): State {
        val answer = synchronized(this) {
            held = true
            if (fresh(if (state == State.SYNCED || state == State.CLOUD) RECENT_MS else AGAIN_MS)) last!! else start()
        }
        val said = try { answer.get(limitMs, TimeUnit.MILLISECONDS) }
                   catch (_: TimeoutException) { null }
                   catch (_: ExecutionException) { State.FAILED }
        hurry(true)
        try { worker.submit { }.get(END_MS, TimeUnit.MILLISECONDS) } catch (_: TimeoutException) { return State.STUCK }
        return said ?: State.SKIPPED
    }

    /** True from Play on: a job that can wait (a pairing) gives way. */
    val wanted: Boolean get() = synchronized(this) { held }

    /** Runs [work] on this thread's behalf with nothing else syncing, ending a fetch that is under way. Blocks. */
    fun alone(work: () -> String): String {
        synchronized(this) { if (held) return "error: the game is starting"; hurry(true) }
        val job = worker.submit(Callable { synchronized(this) { if (!held) hurry(false) }; work() })
        return try { job.get() } catch (e: ExecutionException) { "error: " + (e.cause?.message ?: e.message) }
            finally { synchronized(this) { last = null } }   /* a new device may be paired: ask again */
    }

    /** The game isn't running (or didn't start): syncing is allowed again. */
    @Synchronized fun release() { if (held) { held = false; hurry(false) } }

    companion object {
        private const val RECENT_MS = 10_000L
        private const val AGAIN_MS = 60_000L
        private const val END_MS = 3_000L
    }
}
