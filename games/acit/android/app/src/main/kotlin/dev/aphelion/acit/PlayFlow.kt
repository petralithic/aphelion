package dev.aphelion.acit

import java.util.concurrent.ExecutionException
import java.util.concurrent.FutureTask

/**
 * What happens between Play and the game, on a worker thread: the game's files are checked, the
 * saves backed up while sync settles, the other devices' saves brought in, launch.env written.
 * Everything that touches a save is done before [run] returns [Result.Ready], so the game never
 * writes one that isn't backed up.
 */
internal class PlayFlow(private val steps: Steps, private val say: (String) -> Unit) {
    interface Steps {
        /** Returns once no earlier game can still be writing a save. */
        fun oldGameGone()
        /** "ok" or what is wrong with the game (Store.gameStatus). */
        fun status(): String
        fun check(): GameCheck
        fun settleSync(): SyncGate.State
        fun backUp()
        /** Brings in what sync fetched: one line per slot that changed, empty when none did. */
        fun bringIn(): String
        fun writeEnv()
    }

    sealed interface Result {
        /** The game can't start: what is wrong with it. */
        class NotReady(val status: String) : Result
        class Missing(val check: GameCheck) : Result
        class Failed(val message: String) : Result
        data object Cancelled : Result
        /** Start the game; [note] is worth telling the player (what sync did, or that it was skipped). */
        class Ready(val note: String?) : Result
    }

    @Volatile var cancelled = false

    /** [anyway]: start although files are missing. */
    fun run(anyway: Boolean): Result {
        steps.oldGameGone()
        if (!anyway) {
            say("Checking your game")
            val st = steps.status()
            if (st != "ok") return Result.NotReady(st)
            val c = steps.check()
            LaunchTrace.mark("game files checked")
            if (c.known() && !c.complete()) return Result.Missing(c)
        }
        if (cancelled) return Result.Cancelled
        say("Getting your saves ready")
        val backup = FutureTask { steps.backUp(); LaunchTrace.mark("saves backed up") }
        Thread(backup, "launcher-backup").start()
        val sync = steps.settleSync()
        LaunchTrace.mark("save sync settled ($sync)")
        try {
            try { backup.get() } catch (e: ExecutionException) {
                val c = e.cause ?: e
                return Result.Failed("Your saves could not be backed up, so the game was not started. " + (c.message ?: c.toString()))
            }
            if (cancelled) return Result.Cancelled
            val moved = if (sync == SyncGate.State.STUCK) "" else steps.bringIn()
            steps.writeEnv()
            LaunchTrace.mark("saves and launch.env in place")
            return if (cancelled) Result.Cancelled else Result.Ready(note(sync, moved))
        } catch (e: Exception) {
            return Result.Failed(e.message ?: e.toString())
        }
    }

    companion object {
        /** What the player hears about save sync: nothing when it had nothing to do. */
        fun note(sync: SyncGate.State, moved: String): String? = when {
            moved.isNotEmpty() -> moved
            else -> when (sync) {
                SyncGate.State.OFF, SyncGate.State.ASKS, SyncGate.State.SYNCED, SyncGate.State.CLOUD -> null
                SyncGate.State.NO_CLOUD -> "Your cloud copy can't be reached. It is tried again after you play."
                SyncGate.State.MISSED -> "Your other device is off or out of reach. Saves sync the next time both are on."
                SyncGate.State.SKIPPED, SyncGate.State.STUCK -> "Your other device was slow to answer, so save sync was skipped. It runs again after you play."
                SyncGate.State.FAILED -> "Save sync didn't work this time. It runs again after you play."
            }
        }
    }
}
