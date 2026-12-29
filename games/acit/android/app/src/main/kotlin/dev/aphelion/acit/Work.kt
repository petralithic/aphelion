package dev.aphelion.acit

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger

/** Something long that goes on with the screen off or another app in front: the notification says how far it is. */
internal class Work(val title: String, val stop: () -> Unit) {
    val id = ids.incrementAndGet()
    @Volatile var line = ""
        private set
    /** 0 to 1, or below 0 while there is no telling. */
    @Volatile var part = -1f
        private set
    private var shown = 0L

    fun say(line: String, part: Float) {
        this.line = line; this.part = part
        val now = System.nanoTime()
        if (now - shown < 500_000_000L && shown != 0L) return   /* Android drops notifications that change faster */
        shown = now
        Works.changed()
    }

    private companion object { val ids = AtomicInteger() }
}

/** What is under way. [WorkService] runs as long as there is any, and only then. */
internal object Works {
    private val going = CopyOnWriteArrayList<Work>()
    private val main by lazy { Handler(Looper.getMainLooper()) }
    internal var service: WorkService? = null   /* the main thread's */

    /** The one the notification is about. */
    fun latest(): Work? = going.lastOrNull()
    fun find(id: Int): Work? = going.firstOrNull { it.id == id }

    /** Call on the main thread, with the launcher on screen. */
    fun begin(c: Context, w: Work) { going.add(w); if (service == null) startService(c) else changed() }

    fun end(w: Work) { going.remove(w); changed() }

    /** The launcher is on screen again: a service Android refused or ended is started again. */
    fun ensure(c: Context) { if (service == null && latest() != null) startService(c) }

    fun changed() { main.post { service?.refresh() } }

    private fun startService(c: Context) {
        /* Refused with the app in the background: the work goes on without it for as long as Android lets it. */
        try { c.applicationContext.startService(Intent(c.applicationContext, WorkService::class.java)) }
        catch (e: IllegalStateException) { android.util.Log.w("acit", "work service: $e") }
    }
}

/** Keeps the app and the processor going while there is [Work], with a notification to follow and cancel it. */
class WorkService : Service() {
    private var lock: PowerManager.WakeLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        Works.service = this
        manager()?.createNotificationChannel(NotificationChannel(CHANNEL, "Adding the game and the update", NotificationManager.IMPORTANCE_LOW))
        lock = (getSystemService(Context.POWER_SERVICE) as PowerManager?)?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "aphelion:work")
            ?.apply { setReferenceCounted(false); acquire(LONGEST_MS) }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == CANCEL) Works.find(intent.getIntExtra(CANCEL, 0))?.stop?.invoke()
        val w = Works.latest()
        if (w == null) { leave(); return START_NOT_STICKY }
        try {
            if (Build.VERSION.SDK_INT >= 29) startForeground(NOTE, notification(w), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
            else startForeground(NOTE, notification(w))
        } catch (e: RuntimeException) { android.util.Log.w("acit", "work service not in front: $e") }   /* the player left meanwhile */
        return START_NOT_STICKY
    }

    /** How far the work is, or the end of it. */
    internal fun refresh() {
        val w = Works.latest()
        if (w == null) leave() else manager()?.notify(NOTE, notification(w))
    }

    /** Work that begins before [onDestroy] starts a new one. */
    private fun leave() { Works.service = null; stopSelf() }

    /** Android's six hours a day for this are over: it goes on as an app without a service does. */
    override fun onTimeout(startId: Int, fgsType: Int) = leave()

    override fun onDestroy() {
        if (Works.service === this) Works.service = null
        lock?.let { if (it.isHeld) it.release() }
        stopForeground(STOP_FOREGROUND_REMOVE)
        manager()?.cancel(NOTE)
        super.onDestroy()
    }

    private fun manager() = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager?

    private fun notification(w: Work): Notification {
        val open = Intent(this, LauncherActivity::class.java).setAction(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        val cancel = Intent(this, WorkService::class.java).setAction(CANCEL).putExtra(CANCEL, w.id)
        val b = Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_launcher_fg).setContentTitle(w.title).setContentText(w.line)
            .setProgress(1000, (w.part.coerceIn(0f, 1f) * 1000).toInt(), w.part < 0)
            .setOngoing(true).setOnlyAlertOnce(true).setCategory(Notification.CATEGORY_PROGRESS)
            .setContentIntent(PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE))
            .addAction(Notification.Action.Builder(null, "Cancel", PendingIntent.getService(this, w.id, cancel, PendingIntent.FLAG_IMMUTABLE)).build())
        if (Build.VERSION.SDK_INT >= 31) b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        return b.build()
    }

    private companion object {
        const val CHANNEL = "work"
        const val NOTE = 1
        const val CANCEL = "dev.aphelion.acit.CANCEL"
        const val LONGEST_MS = 6 * 3_600_000L
    }
}
