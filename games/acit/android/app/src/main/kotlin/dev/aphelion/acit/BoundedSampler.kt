package dev.aphelion.acit

import java.util.concurrent.ScheduledFuture
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.TimeUnit

/** One process-wide worker, one pending task per attached view, no UI waits or stale publication. */
internal class BoundedSampler<T>(private val factory: () -> Session<T>, private val empty: T, private val delayMs: Long) {
    interface Session<T> { fun sample(): T; fun close() }

    @Volatile private var latest: T = empty
    private var active: Run? = null

    init { require(delayMs >= 1) { "Positive sample delay required" } }

    @Synchronized fun start() {
        if (active != null) return
        val run = Run(); active = run
        run.future = WORKER.scheduleWithFixedDelay(run, 0, delayMs, TimeUnit.MILLISECONDS)
    }

    fun stop() {
        val run: Run
        synchronized(this) {
            run = active ?: run { latest = empty; return }
            active = null; latest = empty
            run.future?.cancel(false)
        }
        // Cleanup is ordered after an in-flight sample on the same worker. Never close a
        // stream concurrently with its writer or block the Android lifecycle thread.
        if (run.session != null) WORKER.execute(run::close)
    }

    fun snapshot(): T = latest

    private inner class Run : Runnable {
        var future: ScheduledFuture<*>? = null
        @Volatile var session: Session<T>? = null

        override fun run() {
            synchronized(this@BoundedSampler) { if (active !== this) return }
            val value: T = try {
                (session ?: factory().also { session = it }).sample()
            } catch (_: RuntimeException) { close(); empty }
            val stopped: Boolean
            synchronized(this@BoundedSampler) { stopped = active !== this; if (!stopped) latest = value }
            if (stopped) close()
        }

        fun close() {
            val previous = session; session = null
            // A diagnostic cleanup failure must not cancel the recurring sampler or
            // leave a stale session installed. All cleanup still runs on the worker.
            try { previous?.close() } catch (_: RuntimeException) { }
        }
    }

    private companion object {
        val WORKER = ScheduledThreadPoolExecutor(1) { runnable ->
            Thread(runnable, "companion-telemetry").apply { isDaemon = true }
        }.apply { removeOnCancelPolicy = true }
    }
}
