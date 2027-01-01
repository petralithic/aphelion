package dev.aphelion.acit

import android.graphics.Rect
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.ResultReceiver
import android.os.SystemClock
import android.util.Log
import android.view.View
import android.view.ViewGroup
import android.view.ViewTreeObserver
import android.view.WindowManager
import org.libsdl.app.SDLActivity
import kotlin.math.max

/**
 * The game: loads libSDL3.so, libSDL2.so (sdl2-compat) and the recompiled game (libmain.so) and runs
 * SDL_main, in its own process (":game") so the game's exit leaves the
 * launcher alone. With the dual-screen companion on, its page goes to the
 * second display (Companion).
 */
class RecompActivity : SDLActivity() {
    private var companion: dev.aphelion.acit.Companion? = null
    private var resumed = false
    private var safe: IntArray? = null
    private var cutouts = arrayOf(Rect(), Rect())
    private var previousDisplayModeId: Int? = null
    /** The player lets the game pick the refresh rate. */
    @Volatile private var screenIsOurs = false
    /** The mode asked for last, 0 for none. */
    @Volatile private var askedModeId = 0

    /** The game's program from the player's game file; null when it is inside this app. */
    private val program by lazy { GameProgram.library(this) }

    override fun getLibraries(): Array<String> =
        if (program == null) arrayOf("c++_shared", "SDL3", "SDL2", "main") else arrayOf("c++_shared", "SDL3", "SDL2")

    override fun loadLibraries() {
        super.loadLibraries()
        program?.let { System.load(it.path) }
    }

    override fun getMainSharedObject(): String = program?.path ?: super.getMainSharedObject()

    override fun onCreate(savedInstanceState: Bundle?) {
        LaunchTrace.tapAt = intent.getLongExtra(LaunchTrace.EXTRA, 0L)
        LaunchTrace.mark("game activity created")
        super.onCreate(savedInstanceState)
        LaunchTrace.mark("libraries loaded, SDL ready")
        if (mBrokenLibraries) return   /* SDL shows what is wrong; there is no game to wait for */
        if (!intent.getBooleanExtra(EXTRA_PREPARE, false)) coverUntilFirstFrame()
        val store = Store(this)
        /* Sustained performance: the clocks the device can hold for an hour,
         * not the peak it reaches for a minute before throttling. */
        if (store.setting("APH_SUSTAINED", "0") == "1") window.setSustainedPerformanceMode(true)
        applyPreferredDisplayMode(store)
        if (intent.getBooleanExtra(EXTRA_PREPARE, false)) prepareOverlay()
        else if (store.companionEnabled()) companion = dev.aphelion.acit.Companion(this)
        if (!intent.getBooleanExtra(EXTRA_PREPARE, false)) { SaveSync.attach(this); SaveSync.startWatching(store) }   /* push autosaves */
        /* The FPS counter's place clear of the corners and the cutout, as fractions of the window
         * (the game draws edge to edge over all of it), sent again on every insets change and
         * resize. A corner of radius R leaves a point 0.35 R in from both edges clear. */
        val decor = window.decorView
        decor.setOnApplyWindowInsetsListener { v, ins ->
            safe = SafeArea.of(ins, 0.35f, 0.35f)
            cutouts = SafeArea.sides(ins)
            pushSafeInset(v)
            v.onApplyWindowInsets(ins)
        }
        decor.addOnLayoutChangeListener { v, _, _, _, _, _, _, _, _ -> pushSafeInset(v) }
        /* Touch play: a swipe in from the side over the stick or the face
         * buttons is a thumb, not Android's back gesture (the system allows
         * 200 dp of each edge to be claimed). */
        decor.addOnLayoutChangeListener { v, l, t, r, bt, _, _, _, _ ->
            val h = bt - t; val w = r - l
            val density = resources.displayMetrics.density
            val claim = (200 * density).toInt(); val edge = (32 * density).toInt()
            v.systemGestureExclusionRects = listOf(
                Rect(0, max(0, h - claim), edge, h),
                Rect(w - edge, max(0, h - claim), w, h))
        }
    }

    /** The launcher's starting screen again over the still black game, until the game's first frame. */
    private fun coverUntilFirstFrame() {
        if (firstFrameShown) return   /* the activity made again while the game runs */
        val cover = StartingView(this, Store(this).game.name, "Loading the game", intent.getStringExtra(EXTRA_NOTE))
        addContentView(cover, ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        cover.viewTreeObserver.addOnPreDrawListener(object : ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw(): Boolean {
                cover.viewTreeObserver.removeOnPreDrawListener(this)
                LaunchTrace.mark("game screen up")
                return true
            }
        })
        val since = SystemClock.elapsedRealtime()
        val h = Handler(Looper.getMainLooper())
        h.post(object : Runnable {
            private var slow = false
            override fun run() {
                if (isDestroyed) return
                val shown = try { NativeBridge.stats()?.get(NativeBridge.PRESENTED) ?: 0L } catch (_: UnsatisfiedLinkError) { 0L }
                if (shown >= 1) {
                    firstFrameShown = true
                    LaunchTrace.mark("first game frame")
                    @Suppress("DEPRECATION") val launcher = intent.getParcelableExtra<ResultReceiver>(EXTRA_SAYS)
                    launcher?.send(SAID_FIRST_FRAME, null)
                    cover.animate().alpha(0f).setDuration(150).withEndAction { (cover.parent as? ViewGroup)?.removeView(cover) }.start()
                    return
                }
                if (!slow && SystemClock.elapsedRealtime() - since > 8000) { slow = true; cover.say("Still loading. The first start takes longer than the next ones.") }
                h.postDelayed(this, 16)
            }
        })
    }

    /** Restart Game, from the game's main loop (crates/engine/src/android_restart.rs): the
     *  launcher, in the app's main process, starts the game again once this process has exited. */
    @Suppress("unused")   /* called through JNI */
    fun requestRestart(): Boolean = try {
        startActivity(android.content.Intent(this, LauncherActivity::class.java)
            .addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK)
            .putExtra(LauncherActivity.EXTRA_RELAUNCH_AFTER_PID, android.os.Process.myPid()))
        true
    } catch (_: RuntimeException) { false }

    /** The battery for the game's log (crates/engine boot/android/power.rs calls this by name, from a thread of its own). */
    fun powerNow(): String = PowerNow.read(this)

    private fun pushSafeInset(v: View) {
        val s = safe ?: return
        val w = v.width; val h = v.height
        if (w <= 0 || h <= 0) return   /* before the first layout: the layout listener sends it */
        try {
            NativeBridge.setSafeInset(s[0].toFloat() / w, s[1].toFloat() / h)
            /* The touch controls move clear of a camera at the side. Turned the other way up, the
             * phone has it at the other side, and the insets change with it. */
            val (l, r) = cutouts
            NativeBridge.setCutouts(
                if (l.isEmpty) 0f else l.right.toFloat() / w, l.top.toFloat() / h, l.bottom.toFloat() / h,
                if (r.isEmpty) 0f else (w - r.left).toFloat() / w, r.top.toFloat() / h, r.bottom.toFloat() / h)
        } catch (_: UnsatisfiedLinkError) { /* libmain not loaded: the counter stays at the corner */ }
    }

    /** Prepare graphics: the ring closes by how much is built. The game's process ends when it is done. */
    private fun prepareOverlay() {
        val view = StartingView(this, "Preparing graphics", "Starting", null, "Wait")
        addContentView(view, ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        var stage = -1; var began = 0L
        val h = Handler(Looper.getMainLooper())
        h.post(object : Runnable {
            override fun run() {
                if (isDestroyed) return
                /* state, handled, total, failed, without their programs (NativeBridge.prepareProgress) */
                val p = try { NativeBridge.prepareProgress() } catch (_: UnsatisfiedLinkError) { null }
                if (p != null) {
                    val (state, done, total, failed) = p
                    if (state != stage) { stage = state; began = SystemClock.elapsedRealtime() }
                    val spent = SystemClock.elapsedRealtime() - began
                    /* only for the last step: before it there is another to come */
                    val left = if (state == 2 && done > 0 && spent > 4000) "About " + mins((total - done).toLong() * spent / done) + " left" else null
                    when (state) {
                        0 -> view.say("Starting the renderer")
                        1 -> view.say("Looking at what is needed")
                        5 -> if (total > 0) view.progress(done.toFloat() / total, "Step 1 of 2: $done of $total checked", null)
                        2 -> if (total > 0) view.progress(done.toFloat() / total, "Step 2 of 2: $done of $total ready", left)
                        3 -> { if (total == 0) view.say("Nothing to prepare yet. Play for a while first.") else view.progress(1f, "Done", if (failed > 0) "$failed couldn't be prepared. The game does those as it needs them." else null); return }
                        4 -> { view.say("That didn't work. The game log says why."); return }
                    }
                }
                h.postDelayed(this, 200)
            }
        })
    }

    /* Applies the chosen display mode on the game's display:
     * - APH_BEST_MODE=1: highest refresh rate at native (largest) resolution (e.g. an external
     *   projector advertising 1080p60 as preferred while supporting 3840x2160@120), restoring
     *   the previous mode on exit.
     * - Otherwise, unless APH_REFRESH=system: fastest refresh rate at the current resolution
     *   (e.g. 120 Hz on the AYN Thor while it idles at 60). */
    private fun applyPreferredDisplayMode(store: Store) {
        val bestMode = DisplayPicker.parseBestMode(store.setting("APH_BEST_MODE", "0"))
        if (!bestMode && store.setting("APH_REFRESH", "max") == "system") return
        screenIsOurs = true
        try {
            @Suppress("DEPRECATION")
            val d = (if (Build.VERSION.SDK_INT >= 30) display else windowManager.defaultDisplay) ?: return
            val cur = DisplayPicker.modeInfoOf(d.mode)
            val modes = d.supportedModes.map { DisplayPicker.modeInfoOf(it) }
            val target = if (bestMode) {
                DisplayPicker.pickBestMode(modes, cur)
            } else {
                DisplayPicker.pickFastestAtCurrentSize(modes, cur)
            } ?: return
            if (previousDisplayModeId == null) previousDisplayModeId = cur.modeId
            askedModeId = target.modeId
            window.attributes = window.attributes.apply { preferredDisplayModeId = target.modeId }
            Log.i(
                "acit",
                "display mode: asked for ${target.width}x${target.height}@${target.refreshRate} Hz " +
                    "(mode ${target.modeId}, was ${cur.width}x${cur.height}@${cur.refreshRate} Hz)"
            )
        } catch (e: RuntimeException) {
            Log.w("acit", "display mode: $e")
        }
    }

    /**
     * The game's frame rate changed (engine android_restart.rs, from the game's own thread): asks for the refresh rate
     * that shows it evenly, unless the player keeps the screen as it is. Returns the rate the screen runs at now, 0
     * when unknown; Android switches in its own time, so the game asks again.
     */
    fun fitScreen(cap: Int): Int = try {
        @Suppress("DEPRECATION")
        val d = if (Build.VERSION.SDK_INT >= 30) display else windowManager.defaultDisplay
        if (d == null) 0 else {
            val cur = DisplayPicker.modeInfoOf(d.mode)
            if (screenIsOurs) {
                val target = DisplayPicker.pickFitting(d.supportedModes.map { DisplayPicker.modeInfoOf(it) }, cur, cap)
                if (target.modeId != askedModeId && (askedModeId != 0 || target.modeId != cur.modeId)) {
                    askedModeId = target.modeId
                    runOnUiThread {
                        if (previousDisplayModeId == null) previousDisplayModeId = cur.modeId
                        window.attributes = window.attributes.apply { preferredDisplayModeId = target.modeId }
                        Log.i("acit", "display mode: asked for ${target.refreshRate} Hz to fit frame rate $cap")
                    }
                }
            }
            Math.round(cur.refreshRate)
        }
    } catch (e: RuntimeException) {
        Log.w("acit", "display mode: $e"); 0
    }

    private fun restoreDisplayMode() {
        val prev = previousDisplayModeId ?: return
        previousDisplayModeId = null
        try {
            window.attributes = window.attributes.apply { preferredDisplayModeId = prev }
            Log.i("acit", "display mode: restored previous mode $prev")
        } catch (e: RuntimeException) {
            Log.w("acit", "display mode restore: $e")
        }
    }

    override fun onResume() {
        super.onResume()
        resumed = true
        updateCompanion(window.decorView.hasWindowFocus())
    }

    override fun onPause() {
        resumed = false
        // A system dialog or task switch must release synthetic pad input even
        // when the game activity remains visible underneath it.
        companion?.stop()
        if (isFinishing) restoreDisplayMode()
        super.onPause()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        // Notification shade and system overlays can take focus without pause.
        // The non-focusable lower window cannot report game focus reliably.
        updateCompanion(hasFocus)
    }

    private fun updateCompanion(focused: Boolean) {
        val c = companion ?: return
        if (resumed && focused) c.start() else c.stop()
    }

    override fun onStop() {
        companion?.stop()
        /* the player may not come back: what is left to sync goes from the launcher's process */
        if (!intent.getBooleanExtra(EXTRA_PREPARE, false)) SyncJob.ask(this)
        super.onStop()
    }

    override fun onDestroy() {
        restoreDisplayMode()
        companion?.stop(); companion = null
        SaveSync.stopWatching()
        super.onDestroy()
    }

    companion object {
        /** Started by the launcher's Prepare shaders: launch.env holds APH_PREPARE=1. */
        const val EXTRA_PREPARE = "prepare"
        /** The launcher's ResultReceiver, told [SAID_FIRST_FRAME]. */
        const val EXTRA_SAYS = "says"
        /** A line for the starting screen (what save sync did). */
        const val EXTRA_NOTE = "note"
        const val SAID_FIRST_FRAME = 1
        private var firstFrameShown = false
    }
}
