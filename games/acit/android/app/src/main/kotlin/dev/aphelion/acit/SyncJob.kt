package dev.aphelion.acit

import android.app.ActivityManager
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.Context

/**
 * After play, with the launcher closed: sends this phone's saves and brings in the other devices',
 * once there is a network. While a paired device can't be reached Android runs it again, each time
 * after a longer wait, so the saves arrive when that device is next on. The game asks for it as it
 * leaves the screen.
 */
class SyncJob : JobService() {
    @Volatile private var stopped = false

    override fun onStartJob(p: JobParameters): Boolean {
        SaveSync.attach(this)
        Thread({
            val again = try { sync() } catch (_: RuntimeException) { true }
            if (!stopped) jobFinished(p, again)
        }, "savesync-job").start()
        return true
    }

    /** True: the job is wanted again later. */
    private fun sync(): Boolean {
        val store = Store(applicationContext)
        if (!SaveSync.enabled(store)) return false
        if (playing(this)) return true   /* the game syncs while it runs */
        val said = LauncherActivity.gate(this).alone { if (playing(this)) "error: playing" else SaveSync.quietly(store) }
        return said != "ok" && !said.startsWith("cloud")
    }

    override fun onStopJob(p: JobParameters): Boolean { stopped = true; return true }

    companion object {
        private const val ID = 1

        fun ask(c: Context) {
            val job = JobInfo.Builder(ID, ComponentName(c, SyncJob::class.java))
                .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                .setMinimumLatency(5_000)
                .setBackoffCriteria(5 * 60_000L, JobInfo.BACKOFF_POLICY_EXPONENTIAL)
                .build()
            (c.getSystemService(Context.JOB_SCHEDULER_SERVICE) as JobScheduler?)?.schedule(job)
        }

        private fun playing(c: Context) = (c.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager?)
            ?.runningAppProcesses?.any { it.processName == c.packageName + ":game" } == true
    }
}
