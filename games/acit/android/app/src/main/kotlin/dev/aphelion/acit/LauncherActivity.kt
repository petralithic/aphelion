package dev.aphelion.acit

import android.app.Activity
import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.hardware.display.DisplayManager
import android.hardware.input.InputManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.Display
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import java.io.File
import java.util.Locale
import kotlin.math.abs
import kotlin.math.max

/**
 * The launcher: Home with the sun to press (set up, then Play: RecompActivity, in its own process),
 * and the screens beside it, one file each (HomeScreen, SetupScreen, ImportScreen, SettingsScreen,
 * ControlsScreen, SavesScreen, ModsScreen, ShadersScreen, LogsScreen, HelpScreen, MoveScreen) on what
 * Frame.kt, Kit.kt and Look.kt draw. Here: the window, input, and going into the game and back.
 * Everything works by touch, controller and keyboard:
 *   D-pad, stick, arrows  move     Cross / A, Enter  select     Circle / B, Esc  back
 *   left/right on a setting  change it     L1 / R1  previous/next section     Start  Play (home)
 */
class LauncherActivity : Activity() {
    internal var pendingMigration: LauncherMigration.Preview? = null
    internal var companionPreview: dev.aphelion.acit.Companion? = null

    internal lateinit var store: Store
    internal lateinit var root: FrameLayout
    internal val ui = Handler(Looper.getMainLooper())
    internal var flow: PlayFlow? = null         /* Play was pressed: the preparations before the game opens */
    internal var starting: StartingView? = null /* covers the launcher from Play until the game's window does */
    private var again = false                  /* Play was pressed again while a cancelled start winds down */
    internal var resumed = false
    private var justMade = true
    internal var gameDrew = false              /* the game started last has shown a picture */
    internal var startedAt = 0L
    internal lateinit var sync: SyncGate
    internal lateinit var levels: LevelCheck
    internal var back: Runnable? = null        /* B / Back on this screen; null on the home screen */
    internal var prevTab: Runnable? = null     /* L1 / R1 on this screen */
    internal var nextTab: Runnable? = null
    internal var tester: TextView? = null      /* the controls page's live readout */
    internal lateinit var backdrop: Backdrop
    internal var atHome = false
    internal var homeShown: HomeState? = null
    internal var facts: Facts? = null          /* what the files said last */
    internal var factsTurn = 0
    internal var screenKey: String? = null     /* the screen on show: the same one rebuilt keeps its focus, no slide-in */
    internal var column: LinearLayout? = null  /* its column of buttons */
    internal var keepFocus = -1                /* the column row to focus after a rebuild */
    internal var modal: FrameLayout? = null    /* an open dialog, over the screen */
    internal var modalBack: Runnable? = null   /* the screen's keys while it is open */
    internal var modalPrev: Runnable? = null
    internal var modalNext: Runnable? = null
    internal var pendingEboot: EbootFile.Candidate? = null
    internal var pendingIso: Uri? = null
    /* The screen to rebuild when a controller connects or disconnects (home and controls show them); null elsewhere. */
    internal var padScreen: Runnable? = null
    internal var padListener: InputManager.InputDeviceListener? = null
    internal val padRefresh = Runnable { if (padScreen != null && modal == null && !gone()) padScreen!!.run() }
    /* The screen to rebuild when an external display (HDMI/USB-C) connects or disconnects. */
    internal var displayScreen: Runnable? = null
    internal var displayListener: DisplayManager.DisplayListener? = null
    internal val displayRefresh = Runnable { if (displayScreen != null && modal == null && !gone()) displayScreen!!.run() }

    /* The screen on show, rebuilt when the window changes size class (a foldable opened, split screen, another
     * display): set by each screen that can be rebuilt as it is; null on progress screens (a copy running). */
    internal var redraw: Runnable? = null
    internal var working: StartingView? = null   /* the progress screen of a copy */
    internal var updateLine: TextView? = null    /* Set up: how far the update is, and what was last drawn of it */
    internal var updateBar: Bar? = null
    internal var updateShown: Any? = null
    private val updateLater = Runnable { carryOnWithUpdate() }
    internal val updateRedraw = Runnable { updateChanged() }
    internal var builtWide = false
    internal var builtShape = 0

    /* The hints along the bottom, and what they go by. */
    internal var hintBar: TextView? = null
    internal var hintBack = false
    internal var lastInput = Input.TOUCH
    internal var padIsSony = false

    /* ---- settings: what they are and what they do ---------------------------- */

    class Def(val cat: String, val key: String, val label: String, val def: String, val help: String, vararg choices: String) {
        val values: Array<String>
        val labels: Array<String>

        init {
            values = Array(choices.size) { i ->
                var c = choices[i].indexOf('=')   /* value=label, for values with a colon */
                if (c < 0) c = choices[i].indexOf(':')
                choices[i].substring(0, c)
            }
            labels = Array(choices.size) { i ->
                var c = choices[i].indexOf('=')
                if (c < 0) c = choices[i].indexOf(':')
                choices[i].substring(c + 1)
            }
        }

        fun labelOf(v: String?): String? { val i = values.indexOf(v); return if (i >= 0) labels[i] else v }
        fun indexOf(v: String?): Int { val i = values.indexOf(v); return if (i >= 0) i else max(0, indexOfDef()) }
        internal fun indexOfDef(): Int { val i = values.indexOf(def); return if (i >= 0) i else 0 }
    }

    override fun onCreate(b: Bundle?) {
        super.onCreate(b)
        b?.getString("pendingIso")?.let { pendingIso = Uri.parse(it) }
        store = Store(this)
        sync = gate(this)
        levels = levelCheck(this)
        sync.onState = { ui.post { syncSaid(it) } }
        Thread { store.repairFolderModes() }.start()   /* a save import once left savedata private */
        root = FrameLayout(this)
        val dm = resources.displayMetrics
        val side = max(dm.widthPixels, dm.heightPixels).coerceAtMost(1280)   /* it is only ever a dim background */
        backdrop = Backdrop(Art.cachedKeyArt(), resources.displayMetrics.density)
        root.background = backdrop
        root.setOnApplyWindowInsetsListener { v, ins -> applySafeInsets(v, ins); ins }
        setContentView(root)
        immersive()
        Thread({
            // Decode from slow storage after the first interactive frame. A
            // recreated Activity can immediately use the existing cached art.
            if (!Art.present(store) && store.gameStatus() == "ok") Art.refresh(store)
            val a = Art.keyArt(store, side)
            ui.post { if (!isDestroyed) backdrop.art = a }
        }, "launcher-art").start()
        showHome()
        if (!busy) Thread({ Importer.cleanupInterruptedCopy(store.base) { busy } }, "launcher-import-cleanup").start()
        now = this
        CopyProgress.current?.show(this)   /* a copy that outlived the launcher before this one */
        later?.let { later = null; it() }
        if (b == null) relaunchIfAsked(intent)   /* made again later, it still has the intent of a restart long done */
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        relaunchIfAsked(intent)
    }

    /* Restart Game (RecompActivity.requestRestart): wait for the old game process to exit (its
     * saves are flushed before it asks), then start the game as Play does. Gives up after 10 s
     * rather than start a second game beside a stuck one. */
    internal fun relaunchIfAsked(intent: Intent?) {
        val pid = intent?.getIntExtra(EXTRA_RELAUNCH_AFTER_PID, 0) ?: 0
        if (pid <= 0) return
        intent?.removeExtra(EXTRA_RELAUNCH_AFTER_PID)
        Thread({
            val proc = File("/proc/$pid")
            var i = 0
            while (i < 200 && proc.exists()) { Thread.sleep(50); i++ }
            if (!proc.exists()) ui.post { if (!gone()) { hideStarting(); sync.release(); pushAfterPlay = false; play() } }
        }, "launcher-relaunch").start()
    }

    /**
     * Pads the launcher clear of a camera cutout and of rounded screen corners, on any phone: from Android 15 an app
     * targeting it is drawn edge to edge, under both. The key art behind still fills the screen.
     */
    internal fun applySafeInsets(v: View, ins: WindowInsets) {
        /* what a corner of that radius cuts off near the page's own padding */
        val s = SafeArea.of(ins, 0.3f, 0.15f)
        val l = s[0]; val t = s[1]; val r = s[2]; val b = s[3]
        if (v.paddingLeft != l || v.paddingTop != t || v.paddingRight != r || v.paddingBottom != b) {
            v.setPadding(l, t, r, b)
            ui.post { relayoutIfNeeded() }
        }
    }

    override fun onConfigurationChanged(c: Configuration) {
        super.onConfigurationChanged(c)
        ui.post { relayoutIfNeeded() }
    }

    /** The window has another shape (turned, unfolded, split) and no dialog is open: build the screen again for it. */
    internal fun relayoutIfNeeded() {
        val r = redraw
        if (!gone() && r != null && modal == null && shape() != builtShape) r.run()
    }

    override fun onWindowFocusChanged(f: Boolean) { super.onWindowFocusChanged(f); if (f) immersive() }

    internal fun immersive() {
        if (Build.VERSION.SDK_INT >= 30) {
            window.insetsController?.let {
                it.hide(WindowInsets.Type.systemBars()); it.systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            }
        } else {
            @Suppress("DEPRECATION")
            window.decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_FULLSCREEN or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or
                View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or View.SYSTEM_UI_FLAG_LAYOUT_STABLE
        }
    }

    /* ---- play --------------------------------------------------------------- */

    /** The home screen's Play. The screen changes at once; the work happens on a thread ([PlayFlow]). */
    internal fun play(anyway: Boolean = false) {
        if (busy || starting != null) return   /* a second press of the same Play */
        if (flow != null) {   /* pressed again after Back, before the first try has wound down: start once it has */
            showStarting(store.game.name, "Checking your game"); again = true
            return
        }
        LaunchTrace.begin("tap")
        levels.stop()
        if (gameRunning()) { openGame(Intent(this, RecompActivity::class.java)); return }
        afterGame()
        val view = showStarting(store.game.name, "Checking your game")
        val f = PlayFlow(object : PlayFlow.Steps {
            override fun oldGameGone() = waitForOldGame { ui.post { view.say("The last game is still saving") } }
            override fun status() = playStatus()
            override fun check() = GameCheck.cached(this@LauncherActivity, store.gameRoot(), store.eboot(), store.update())
            override fun settleSync(): SyncGate.State {
                /* Looking for a new device is nothing to wait for. */
                val said = sync.settle(if (SaveSync.enabled(store)) SYNC_WAIT_MS else 0)
                return if (said == SyncGate.State.STUCK || SaveSync.enabled(store)) said else SyncGate.State.OFF
            }
            override fun backUp() = store.backUpForPlay()
            override fun bringIn() = SaveSync.applyFetched(store)
            override fun writeEnv() {
                store.writeLaunchEnv()
                try { Store.writeText(lastPlayFile(), System.currentTimeMillis().toString()) } catch (_: Exception) { }
            }
        }) { line -> ui.post { view.say(line) } }
        flow = f
        Thread({ val r = f.run(anyway); ui.post { if (flow === f) played(r, f.cancelled) } }, "launcher-play").start()
    }

    /** The preparations for a start ended: open the game, or say why not. */
    internal fun played(r: PlayFlow.Result, cancelled: Boolean) {
        flow = null
        if (again) { again = false; hideStarting(); sync.release(); if (resumed) play(anyway = false); return }
        if (r is PlayFlow.Result.Ready && resumed && !cancelled) { startGame(false, r.note); return }
        /* not starting (also when the player left meanwhile: a game must not open over another app) */
        hideStarting(); sync.release()
        if (gone() || cancelled) return
        when (r) {
            is PlayFlow.Result.NotReady -> showSetup()
            is PlayFlow.Result.Missing -> dialog("Game files missing",
                r.check.line() + " Copy them in from a complete copy.",
                arrayOf("Copy the missing files", "Play anyway", "Cancel"), arrayOf(Runnable { showCheck() }, Runnable { play(anyway = true) }, null))
            is PlayFlow.Result.Failed -> toast("Could not start", r.message)
            else -> {}
        }
    }

    /** Covers the launcher until the game's own window does. */
    internal fun showStarting(heading: String, line: String): StartingView {
        val v = StartingView(this, heading, line)
        starting = v
        (root.getChildAt(0) as? ViewGroup)?.descendantFocusability = ViewGroup.FOCUS_BLOCK_DESCENDANTS
        addContentView(v, ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        v.viewTreeObserver.addOnPreDrawListener(object : android.view.ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw(): Boolean {
                v.viewTreeObserver.removeOnPreDrawListener(this)
                LaunchTrace.mark("starting screen drawn")
                return true
            }
        })
        return v
    }

    internal fun hideStarting() {
        val v = starting ?: return
        starting = null
        (v.parent as? ViewGroup)?.removeView(v)
        (root.getChildAt(0) as? ViewGroup)?.descendantFocusability = ViewGroup.FOCUS_AFTER_DESCENDANTS
        column?.let { if (currentFocus == null) focusFirst(it) }
    }

    /** The game's process is up with its screen: Play then goes back to it and touches nothing it may be writing. */
    internal fun gameRunning(): Boolean {
        val am = getSystemService(ACTIVITY_SERVICE) as ActivityManager? ?: return false
        if (am.runningAppProcesses?.any { it.processName == "$packageName:game" } != true) return false
        return am.appTasks.any { t ->
            try { t.taskInfo.let { it.numActivities > 0 && it.baseActivity?.className == RecompActivity::class.java.name } }
            catch (_: IllegalArgumentException) { false }   /* the task went meanwhile */
        }
    }

    /** A game that has left the screen may still be writing its last save: waits for its process to end, and ends
     *  one that doesn't within 5 s (a new game in the same process would only quit). */
    private fun waitForOldGame(waiting: () -> Unit) {
        repeat(6) { if (gamePid() == null) return; Thread.sleep(50) }
        waiting()
        if (oldGameEnds()) return
        gamePid()?.let { android.os.Process.killProcess(it) }
        repeat(20) { if (gamePid() == null) return; Thread.sleep(50) }
    }

    private fun gamePid(): Int? = (getSystemService(ACTIVITY_SERVICE) as ActivityManager?)
        ?.runningAppProcesses?.firstOrNull { it.processName == "$packageName:game" }?.pid

    /** Waits up to 5 s for the game's process to end; false if it is still there. */
    internal fun oldGameEnds(): Boolean {
        repeat(100) { if (gamePid() == null) return true; Thread.sleep(50) }
        return false
    }

    /** A game that was just quit can take a moment to go: look again for a while. */
    private var looks = 0
    private val lookAgain = Runnable { if (resumed && flow == null && starting == null) comeBack() }

    /** Back on the launcher: with the game still running it only offers to go back to it, else its saves are
     *  sent and the other devices asked for theirs. */
    private fun comeBack() {
        if (flow != null) return   /* Play is preparing and holds the sync; played() lets it go */
        val running = backFromGame()
        if (!running) lookForDevices()
        if (running && looks++ < 15) ui.postDelayed(lookAgain, 1000)
        else if (!running && looks > 0) { looks = 0; if (atHome && !busy) showHome() }
    }

    /** Hears from the game's process: its window is up, its first frame is on screen. */
    internal val gameSays = object : android.os.ResultReceiver(ui) {
        override fun onReceiveResult(code: Int, data: Bundle?) {
            if (code == RecompActivity.SAID_FIRST_FRAME) { gameDrew = true; hideStarting() }
        }
    }

    internal fun startGame(prepare: Boolean, note: String? = null) {
        val intent = Intent(this, RecompActivity::class.java)
        intent.putExtra(LaunchTrace.EXTRA, LaunchTrace.tapAt)
        intent.putExtra(RecompActivity.EXTRA_SAYS, gameSays)
        intent.putExtra(RecompActivity.EXTRA_NOTE, note)
        starting?.note(note)
        starting?.say(if (prepare) "Starting the renderer" else "Loading the game")
        if (prepare) intent.putExtra(RecompActivity.EXTRA_PREPARE, true)
        else { pushAfterPlay = true; gameDrew = false; startedAt = android.os.SystemClock.elapsedRealtime() }
        LaunchTrace.mark("startActivity")
        openGame(intent.addFlags(Intent.FLAG_ACTIVITY_CLEAR_TASK), prepare)
    }

    /** Starts the game's screen, or brings the running one forward. */
    internal fun openGame(intent: Intent, prepare: Boolean = false) {
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NO_ANIMATION)
        /* By default the game goes on the main screen (the Thor's top one) even when
         * a frontend opened this launcher on the second screen, so the companion gets
         * the other one. When Monitor selects a connected external display (HDMI/USB-C),
         * launch there instead, falling back to DEFAULT_DISPLAY if disconnected. */
        val dm = getSystemService(DISPLAY_SERVICE) as DisplayManager?
        val targetDisplay = if (prepare) Display.DEFAULT_DISPLAY
            else DisplayPicker.resolveDisplayId(store.setting("APH_MONITOR", ""), DisplayPicker.externalDisplays(dm)).displayId
        startActivity(intent, android.app.ActivityOptions.makeCustomAnimation(this, 0, 0).setLaunchDisplayId(targetDisplay).toBundle())
    }

    /** The game has gone: syncing may go on, and its saves are sent. True the first time after each game. */
    private fun afterGame(): Boolean {
        sync.release()
        if (!pushAfterPlay) return false
        pushAfterPlay = false
        sync.later { if (oldGameEnds()) SaveSync.pushNow(store) }
        return true
    }

    /** Back on the launcher: whether the game still runs, and what is left to do after it. */
    internal fun backFromGame(): Boolean {
        val running = gameRunning()
        if (starting != null && flow == null) hideStarting()
        if (running) return true
        if (afterGame()) {
            if (!gameDrew && android.os.SystemClock.elapsedRealtime() - startedAt < 120_000)
                ui.post { if (!gone()) dialog("The game closed while starting",
                    "It stopped before its first picture. If it happens again, a setting may be too much for this device, or the log says why.",
                    arrayOf("Try again", "Reset game settings", "Show the log"), arrayOf(Runnable { play() }, Runnable { askReset() }, Runnable { showGameLog() })) }
        }
        return false
    }

    internal fun prepareShaders() {
        if (busy || flow != null || starting != null) return
        if (!canChangeGameFiles()) return
        levels.stop()
        val view = showStarting("Preparing graphics", "Starting the renderer")
        val tag = version()
        Thread {
            val error = try { store.writeLaunchEnvPrepare(tag); null } catch (e: Exception) { e.message ?: e.toString() }
            ui.post {
                if (starting !== view) return@post
                if (error == null && resumed) startGame(true)
                else { hideStarting(); if (error != null && !gone()) toast("Could not start", error) }
            }
        }.start()
    }

    /* ---- shaders ------------------------------------------------------------ */

    internal var onShaders = false   /* back from a prepare: show its result (onResume) */
    internal var pushAfterPlay = false   /* back from a game: push its saves (onResume, SaveSync) */

    /* ---- results, keys ------------------------------------------------------ */

    /** A picked document's stream, on a worker thread, then [after] on the UI thread with what to tell. Nothing else
     *  starts meanwhile: an import that is still reading must not swap the saves under a game. */
    internal fun withDocument(title: String, after: () -> Unit, work: () -> String) {
        if (busy) return
        busy = true
        Thread {
            val m = try { work() } catch (e: Exception) { e.message ?: e.toString() }
            ui.post { busy = false; if (!gone()) { after(); toast(title, m) } }
        }.start()
    }

    /** The notification long work is followed and cancelled by: asked for once, when there first is some. */
    internal fun askToNotify() {
        if (Build.VERSION.SDK_INT < 33 || checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) == android.content.pm.PackageManager.PERMISSION_GRANTED) return
        val asked = getPreferences(MODE_PRIVATE)
        if (asked.getBoolean("notify", false)) return
        asked.edit().putBoolean("notify", true).apply()
        requestPermissions(arrayOf(android.Manifest.permission.POST_NOTIFICATIONS), REQ_NOTIFY)
    }

    @Deprecated("Activity result API")
    @Suppress("DEPRECATION")
    override fun onActivityResult(req: Int, res: Int, data: Intent?) {
        super.onActivityResult(req, res, data)
        val u = data?.data
        if (res != RESULT_OK || u == null) return
        if (busy || !canChangeGameFiles()) return
        when (req) {
            REQ_MIGRATION -> readMigration(u)
            REQ_COPY, REQ_GAME_UPDATE -> runFolderImport(u)
            REQ_NEW_GAME -> runFolderImport(u, Step.GAME)
            REQ_NEW_UPDATE -> runFolderImport(u, Step.UPDATE)
            REQ_PLACE -> usePlace(u)
            REQ_REPAIR -> runRepair(u)
            REQ_EBOOT -> importEboot(u)
            REQ_GAME_FILE -> importGameFile(u)
            REQ_ISO -> {
                try { contentResolver.takePersistableUriPermission(u, data.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION) } catch (_: Exception) { }
                /* Peeked off the UI thread: a cloud provider can be slow to open. */
                Thread {
                    val kind = kindOf(u)
                    ui.post {
                        if (gone()) return@post
                        when (kind) {
                            FolderScan.Kind.ZIP -> runZip(u)
                            FolderScan.Kind.KEY -> toast("That is only the disc's key", "Choose the disc image first, the .iso. If it needs the key, Aphelion asks for it then, and this .zip will do.")
                            FolderScan.Kind.SEVEN_ZIP, FolderScan.Kind.RAR -> toast("Unpack it first", FolderScan.unpackFirst(kind))
                            FolderScan.Kind.PACKAGE -> runPackage(u)
                            FolderScan.Kind.PROGRAM -> importEboot(u)
                            FolderScan.Kind.LOCKED -> toast("That file is locked", FolderScan.LOCKED)
                            null -> runIso(u, null)
                        }
                    }
                }.start()
            }
            REQ_DKEY -> {
                val iso = pendingIso
                if (iso == null) toast("Select the ISO again", "The previous ISO selection is no longer available.") else runIso(iso, u)
            }
            REQ_MOD -> withDocument("Mods", { showMods() }) {
                try { "Installed " + contentResolver.openInputStream(u)!!.use { store.installModZip(it) } + ". Turn it on in the list." }
                catch (e: Exception) { "Could not install the mod: " + e.message }
            }
            REQ_SAVE_OUT -> withDocument("Saves", { }) {
                try { contentResolver.openOutputStream(u)!!.use { store.exportSaves(it) }; "Saves exported." }
                catch (e: Exception) { "Export failed: " + e.message }
            }
            REQ_CLOUD, REQ_CLOUD_NEW -> changeCloudCopy(u)
            REQ_SAVE_IN -> withDocument("Saves", { showSaves() }) {
                try { contentResolver.openInputStream(u)!!.use { store.importSaves(it) }; "Saves imported. Your previous saves were backed up first." }
                catch (e: Exception) { "Import failed: " + e.message }
            }
        }
    }

    override fun dispatchKeyEvent(e: KeyEvent): Boolean {
        if (e.action == KeyEvent.ACTION_DOWN) used(e)
        val code = e.keyCode
        if (starting != null) {   /* only Back means something while the game opens */
            val leave = code == KeyEvent.KEYCODE_BUTTON_B || code == KeyEvent.KEYCODE_BACK
            if (leave && e.action == KeyEvent.ACTION_UP) flow?.let { it.cancelled = true; again = false; hideStarting() }
            return leave || super.dispatchKeyEvent(e)
        }
        val t = tester
        if (t != null && e.action == KeyEvent.ACTION_DOWN && e.repeatCount == 0 &&
            (KeyEvent.isGamepadButton(code) || code == KeyEvent.KEYCODE_DPAD_UP || code == KeyEvent.KEYCODE_DPAD_DOWN ||
                code == KeyEvent.KEYCODE_DPAD_LEFT || code == KeyEvent.KEYCODE_DPAD_RIGHT)) {
            val d = e.device
            t.text = "Pressed: " + keyName(code) + if (d != null) "   (" + d.name + ")" else ""
        }
        val mine = code == KeyEvent.KEYCODE_BUTTON_A || code == KeyEvent.KEYCODE_BUTTON_B || code == KeyEvent.KEYCODE_BUTTON_L1 ||
            code == KeyEvent.KEYCODE_BUTTON_R1 || code == KeyEvent.KEYCODE_BUTTON_START || code == KeyEvent.KEYCODE_BUTTON_SELECT ||
            code == KeyEvent.KEYCODE_BUTTON_Y
        if (!mine) return super.dispatchKeyEvent(e)
        if (e.action != KeyEvent.ACTION_UP) return true
        when (code) {
            KeyEvent.KEYCODE_BUTTON_A -> currentFocus?.performClick()
            KeyEvent.KEYCODE_BUTTON_B -> back?.run()
            KeyEvent.KEYCODE_BUTTON_L1 -> prevTab?.run()
            KeyEvent.KEYCODE_BUTTON_R1 -> nextTab?.run()
            KeyEvent.KEYCODE_BUTTON_START -> if (atHome && modal == null) homeSun()
            KeyEvent.KEYCODE_BUTTON_SELECT -> if (!busy && modal == null) showHelp()
            KeyEvent.KEYCODE_BUTTON_Y -> { val f = currentFocus; if (modal == null && f is SettingRow) f.choose() }
        }
        return true
    }

    override fun dispatchGenericMotionEvent(e: MotionEvent): Boolean {
        val t = tester
        if (t != null && e.source and InputDevice.SOURCE_JOYSTICK == InputDevice.SOURCE_JOYSTICK && e.action == MotionEvent.ACTION_MOVE) {
            val lx = e.getAxisValue(MotionEvent.AXIS_X); val ly = e.getAxisValue(MotionEvent.AXIS_Y)
            val rx = e.getAxisValue(MotionEvent.AXIS_Z); val ry = e.getAxisValue(MotionEvent.AXIS_RZ)
            val lt = max(e.getAxisValue(MotionEvent.AXIS_LTRIGGER), e.getAxisValue(MotionEvent.AXIS_BRAKE))
            val rt = max(e.getAxisValue(MotionEvent.AXIS_RTRIGGER), e.getAxisValue(MotionEvent.AXIS_GAS))
            if (abs(lx) + abs(ly) + abs(rx) + abs(ry) + lt + rt > 0.15f)
                t.text = String.format(Locale.US, "Left stick %+.2f %+.2f   Right stick %+.2f %+.2f\nL2 %.2f   R2 %.2f", lx, ly, rx, ry, lt, rt)
        }
        return super.dispatchGenericMotionEvent(e)
    }

    override fun dispatchTouchEvent(e: MotionEvent): Boolean {
        if (e.actionMasked == MotionEvent.ACTION_DOWN && lastInput != Input.TOUCH) { lastInput = Input.TOUCH; showHints() }
        return super.dispatchTouchEvent(e)
    }

    @Deprecated("Back handling")
    @Suppress("DEPRECATION")
    override fun onBackPressed() {
        flow?.let { it.cancelled = true; again = false; hideStarting(); return }   /* Back while it prepares: not now after all */
        if (starting != null) return
        val b = back; if (b != null) b.run() else if (!busy) super.onBackPressed()
    }

    override fun onStop() {
        stopCompanionPreview()
        flow?.let { it.cancelled = true; again = false }   /* the player left before the game opened */
        super.onStop()
    }
    override fun onDestroy() { stopCompanionPreview(); discardEboot(); if (!busy) discardMigration(); if (now === this) now = null; super.onDestroy() }

    override fun onSaveInstanceState(state: Bundle) {
        pendingIso?.let { state.putString("pendingIso", it.toString()) }
        super.onSaveInstanceState(state)
    }

    override fun onResume() {
        super.onResume()
        SaveSync.attach(this)
        val im = getSystemService(INPUT_SERVICE) as InputManager?
        if (im != null && padListener == null) {
            val l = object : InputManager.InputDeviceListener {
                override fun onInputDeviceAdded(id: Int) = padChanged()
                override fun onInputDeviceRemoved(id: Int) = padChanged()
                override fun onInputDeviceChanged(id: Int) { }
            }
            padListener = l
            im.registerInputDeviceListener(l, ui)
        }
        val dm = getSystemService(DISPLAY_SERVICE) as DisplayManager?
        if (dm != null && displayListener == null) {
            val l = object : DisplayManager.DisplayListener {
                override fun onDisplayAdded(id: Int) = displayChanged()
                override fun onDisplayRemoved(id: Int) = displayChanged()
                override fun onDisplayChanged(id: Int) = displayChanged()
            }
            displayListener = l
            dm.registerDisplayListener(l, ui)
        }
        resumed = true
        Works.ensure(this)
        carryOnWithUpdate()
        looks = 0
        comeBack()
        if (justMade) justMade = false   /* onCreate has shown Home and is reading the files */
        else if (atHome && !busy) showHome()
        else if (onShaders && !busy) showShaders()
    }

    /** On a second screen the launcher stays resumed beside the game: this is how it hears that the game has gone. */
    override fun onTopResumedActivityChanged(top: Boolean) { super.onTopResumedActivityChanged(top); if (top && resumed) comeBack() }

    /** An update that was cut short goes on while the launcher is open, now or when GitHub's pause is over. */
    internal fun carryOnWithUpdate() {
        ui.removeCallbacks(updateLater)
        if (resumed && !gone()) GetUpdate.carryOn(this)?.let { ui.postDelayed(updateLater, it + 500) }
    }

    override fun onPause() {
        resumed = false
        ui.removeCallbacks(updateLater)
        levels.stop()
        ui.removeCallbacks(lookAgain)
        if (flow == null && !SaveSync.enabled(store)) sync.rest()
        val im = getSystemService(INPUT_SERVICE) as InputManager?
        padListener?.let { im?.unregisterInputDeviceListener(it) }
        padListener = null
        ui.removeCallbacks(padRefresh)
        val dm = getSystemService(DISPLAY_SERVICE) as DisplayManager?
        displayListener?.let { dm?.unregisterDisplayListener(it) }
        displayListener = null
        ui.removeCallbacks(displayRefresh)
        super.onPause()
    }

    /** A controller connected or went: the screen that lists them, once things settle (a Bluetooth pad adds several devices). */
    internal fun padChanged() {
        ui.removeCallbacks(padRefresh)
        ui.postDelayed(padRefresh, 400)
    }

    /** An external display connected or went: refresh screens that depend on it. */
    internal fun displayChanged() {
        ui.removeCallbacks(displayRefresh)
        ui.postDelayed(displayRefresh, 400)
    }

    companion object {
        /** The launcher there is, if any: long work may outlive the one that started it. The main thread sets it. */
        @Volatile internal var now: LauncherActivity? = null
        private var later: (LauncherActivity.() -> Unit)? = null

        /** What long work ended on: for the launcher there is, or the next one opened. Call on the main thread. */
        internal fun report(act: LauncherActivity.() -> Unit) {
            val a = now
            if (a != null && !a.gone()) a.act() else later = act
        }

        /** Restart Game: the game process's pid; the game starts again once it has exited. */
        const val EXTRA_RELAUNCH_AFTER_PID = "relaunchAfterPid"

        /** Another game was chosen: the next launcher makes these for it. */
        internal fun forgetGame() { levelCheck = null; gate = null }

        /* One each for the process: a recreated launcher must not sync, or read the levels, beside the one before it. */
        private var levelCheck: LevelCheck? = null
        private fun levelCheck(c: Activity) = levelCheck ?: c.applicationContext.let { LevelCheck.of(it, Store(it)) }.also { levelCheck = it }
        private var gate: SyncGate? = null
        @Synchronized internal fun gate(c: Context): SyncGate = gate ?: Store(c.applicationContext).let { s ->
            SyncGate({ fetchAndSend(s) }, { SaveSync.hurryUp(it) }, { android.os.SystemClock.elapsedRealtime() }).also { gate = it }
        }
    }
}

/** The longest Play waits for another device's saves. */
private const val SYNC_WAIT_MS = 1000L

internal const val REQ_COPY = 1; internal const val REQ_PLACE = 2; internal const val REQ_MOD = 3
internal const val REQ_SAVE_OUT = 4; internal const val REQ_SAVE_IN = 5; internal const val REQ_REPAIR = 6
internal const val REQ_EBOOT = 7; internal const val REQ_ISO = 8; internal const val REQ_DKEY = 9
internal const val REQ_MIGRATION = 10; internal const val REQ_GAME_UPDATE = 13
internal const val REQ_NEW_GAME = 14; internal const val REQ_NEW_UPDATE = 15; internal const val REQ_GAME_FILE = 16
private const val REQ_NOTIFY = 17
internal const val REQ_CLOUD = 18; internal const val REQ_CLOUD_NEW = 19

/* A copy into the app is running (static: it outlives a recreated launcher in
 * this process). Its screen has no way out but Stop: Start, Back and a
 * return to the launcher leave it alone, and a leftover PS3_GAME.incoming is
 * only cleared while none runs. */
@Volatile internal var busy = false
/** Stop was pressed on that copy. */
@Volatile internal var cancel = false
