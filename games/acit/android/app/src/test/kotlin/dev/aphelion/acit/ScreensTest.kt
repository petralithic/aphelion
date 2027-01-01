package dev.aphelion.acit

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.view.View
import android.view.View.MeasureSpec
import android.view.ViewGroup
import android.widget.TextView
import java.io.File
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.ParameterizedRobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowLooper

/**
 * The launcher's screens drawn on the shapes people play on (pictures in build/screens, to look
 * at), and checked for what a picture would show: nothing cut off, nothing on top of another
 * control, nothing too small to touch.
 */
@RunWith(ParameterizedRobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class)
class ScreensTest(private val name: String, private val qualifiers: String, private val font: Float) {
    private lateinit var c: Context

    private fun draw(screen: String, make: (Context) -> View) {
        RuntimeEnvironment.setQualifiers(qualifiers)
        RuntimeEnvironment.setFontScale(font)
        c = RuntimeEnvironment.getApplication()
        val dm = c.resources.displayMetrics
        val w = dm.widthPixels; val h = dm.heightPixels
        val v = make(c)
        v.measure(MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY))
        v.layout(0, 0, w, h)
        val b = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        val cv = Canvas(b)
        Backdrop(null, dm.density).apply { setBounds(0, 0, w, h) }.draw(cv)
        v.draw(cv)
        val out = File("build/screens/$screen-$name.png").apply { parentFile!!.mkdirs() }
        out.outputStream().use { b.compress(Bitmap.CompressFormat.PNG, 100, it) }
        check(v, w, h)
    }

    /** Every button at least 48 dp, inside its screen and clear of the others; no line of text cut. */
    private fun check(root: View, w: Int, h: Int) {
        val d = c.resources.displayMetrics.density
        val buttons = ArrayList<Pair<String, IntArray>>()
        fun walk(v: View, x: Int, y: Int, scrolls: Boolean) {
            if (v.visibility != View.VISIBLE) return
            val what = (v as? TextView)?.text?.toString() ?: v.contentDescription?.toString() ?: v.javaClass.simpleName
            if (v is TextView && v.layout != null)
                assertTrue("$name: \"$what\" is cut off", v.layout.height <= v.height && (0 until v.layout.lineCount).all { v.layout.getEllipsisCount(it) == 0 })
            if (v.isClickable && v !is ViewGroup) {
                assertTrue("$name: \"$what\" is too small: ${v.width / d} x ${v.height / d}", v.width >= 48 * d - 1 && v.height >= 48 * d - 1)
                if (!scrolls) {
                    assertTrue("$name: \"$what\" leaves the screen: $x,$y ${v.width}x${v.height} of $w x $h", x >= -v.width / 8 && y >= -v.height / 8 && x + v.width <= w + v.width / 8 && y + v.height <= h + v.height / 8)
                    /* the sun's view is a square round its circle: compare with what takes the tap */
                    val pad = if (v is HomeView.Sun) (v.width * 0.146f).toInt() else (Plate.INSET * d).toInt()
                    buttons.add(what to intArrayOf(x + pad, y + pad, x + v.width - pad, y + v.height - pad))
                }
            }
            if (v is ViewGroup) for (i in 0 until v.childCount) {
                val k = v.getChildAt(i)
                walk(k, x + k.left - v.scrollX, y + k.top - v.scrollY, scrolls || v is android.widget.ScrollView)
            }
        }
        walk(root, 0, 0, false)
        for (i in buttons.indices) for (j in 0 until i) {
            val (an, a) = buttons[i]; val (bn, b) = buttons[j]
            assertTrue("$name: \"$an\" overlaps \"$bn\"", a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1])
        }
    }

    private val elsewhere = listOf<Pair<String, () -> Unit>>("Settings" to {}, "Saves" to {}, "Help" to {})

    @Test fun homeReady() = draw("home-ready") { HomeView(it, HomeState("Play", 1f, "A Crack in Time", listOf("Update 1.20", "Last saved today at 21:04")), {}, elsewhere) }
    @Test fun homeNotSetUp() = draw("home-setup") { HomeView(it, HomeState("Set up", 1 / 3f, "A Crack in Time", listOf("Next: update 1.20", "1 of 3 steps done")), {}, elsewhere) }
    @Test fun starting() = draw("starting") { StartingView(it, "A Crack in Time", "Getting your saves ready", "Your other device is off or out of reach. Saves sync the next time both are on.") }

    /** The launcher itself with [facts] about the player's files, showing what [open] opens. */
    private fun app(screen: String, facts: Facts, open: LauncherActivity.() -> Unit) {
        RuntimeEnvironment.setQualifiers(qualifiers)
        RuntimeEnvironment.setFontScale(font)
        org.robolectric.Robolectric.buildActivity(LauncherActivity::class.java).use { made ->
            val a = made.setup().get()
            c = a
            a.factsTurn = 1_000_000   /* the files here are none: keep the test's facts */
            a.facts = facts; a.homeShown = null
            a.open()
            ShadowLooper.idleMainLooper(1, java.util.concurrent.TimeUnit.SECONDS)
            val dm = a.resources.displayMetrics; val w = dm.widthPixels; val h = dm.heightPixels
            val v = a.root
            v.measure(MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY)); v.layout(0, 0, w, h)
            val b = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
            v.draw(Canvas(b))
            File("build/screens/$screen-$name.png").apply { parentFile!!.mkdirs() }.outputStream().use { b.compress(Bitmap.CompressFormat.PNG, 100, it) }
            check(if (a.modal != null) a.modal!! else v, w, h)
        }
    }

    private val ready = Facts(emptyMap(), mapOf(Step.GAME to "The USA disc", Step.UPDATE to "Added", Step.PROGRAM to "Added"), 1_797_900_000_000L, 0, false)
    private val half = Facts(mapOf(Step.UPDATE to Facts.Problem("Not added yet.", false), Step.PROGRAM to Facts.Problem("Not added yet.", false)), mapOf(Step.GAME to "The USA disc"), 0L, 0, false)
    private val wrong = Facts(mapOf(Step.GAME to Facts.Problem("This is another disc (BCES00511). Aphelion 1.0 plays the USA disc (BCUS98124).", true),
        Step.UPDATE to Facts.Problem("Not added yet.", false), Step.PROGRAM to Facts.Problem("Not added yet.", false)), emptyMap(), 0L, 0, false)
    private val none = Facts(Step.OWN.associateWith { Facts.Problem(if (it == Step.GAME) Store.NO_GAME else "Not added yet.", false) }, emptyMap(), 0L, 0, false)

    @Test fun appHome() = app("app-home", ready) { showHome() }
    @Test fun appHomeProblem() = app("app-home-wrong", wrong) { showHome() }
    @Test fun setupNothing() = app("app-setup-nothing", none) { showSetup() }
    @Test fun setupHalf() = app("app-setup-half", half) { showSetup() }
    @Test fun setupWrong() = app("app-setup-wrong", wrong) { showSetup() }
    /* the public app, which takes the game's program from a game file */
    private val noFile = Facts(Step.PUBLIC.associateWith { Facts.Problem(if (it == Step.GAME) Store.NO_GAME else "Not added yet.", false) }, emptyMap(), 0L, 0, false, Step.PUBLIC)
    private val oldFile = Facts(mapOf(Step.FILE to Facts.Problem(GameProgram.OTHER_VERSION, true)), mapOf(Step.GAME to "The USA disc"), 0L, 0, false, Step.PUBLIC)
    private val fileOnly = Facts(mapOf(Step.GAME to Facts.Problem(Store.NO_GAME, false)), mapOf(Step.FILE to "Made by Aphelion 1.0.2"), 0L, 0, false, Step.PUBLIC)
    @Test fun publicHome() = app("public-home", noFile) { showHome() }
    @Test fun publicHomeOldFile() = app("public-home-old-file", oldFile) { showHome() }
    @Test fun publicSetup() = app("public-setup", noFile) { showSetup() }
    @Test fun publicSetupOldFile() = app("public-setup-old-file", oldFile) { showSetup() }
    @Test fun publicSetupFileDone() = app("public-setup-file-done", fileOnly) { showSetup() }
    /* an app that gets the update itself */
    private fun getting(screen: String, facts: Facts, state: UpdateJob.State) {
        GetUpdate.forced = true
        try { app(screen, facts) { GetUpdate.job(this).state = state; showSetup() } }
        finally { GetUpdate.job(RuntimeEnvironment.getApplication()).state = UpdateJob.State.Off; GetUpdate.forced = null }
    }
    private val fresh = Facts(mapOf(Step.UPDATE to Facts.Problem("Not added yet.", false), Step.FILE to Facts.Problem("Not added yet.", false), Step.GAME to Facts.Problem(Store.NO_GAME, false)),
        emptyMap(), 0L, 0, false, Step.order(public = true, get = true, bad = Step.entries.toSet()))
    @Test fun getUpdate() = getting("get-update", fresh, UpdateJob.State.Off)
    @Test fun getUpdateGoing() = getting("get-update-going", fresh, UpdateJob.State.Going("Downloading update 1.20, 9 of 15 MB", 0.37f))
    @Test fun getUpdateWaiting() = getting("get-update-waiting", fresh, UpdateJob.State.Waiting(System.currentTimeMillis() + 900_000))
    @Test fun getUpdateEnded() = getting("get-update-ended", fresh, UpdateJob.State.Ended("Couldn't reach Sony's servers. Check the connection, then carry on."))
    @Test fun setupReady() = app("app-setup-ready", ready) { showSetup() }
    @Test fun settings() = app("app-settings", ready) { showSettings() }
    @Test fun settingsGraphics() = app("app-settings-graphics", ready) { showGameSettings(0) }
    @Test fun controls() = app("app-controls", ready) { lastInput = Input.PAD; showControls() }
    @Test fun saves() = app("app-saves", ready) { showSaves() }
    private val manySaves = List(9) { SaveSync.Save("BCUS98124_SAVE_$it", if (it == 4) "" else "Great Clock, Sector Four", if (it == 4) -1 else 60 * it + 5, 1_797_900_000_000L - it * 86_400_000L, "v$it") }
    @Test fun deleteSaves() = app("app-delete-saves", ready) { showDeleteSaves(manySaves, allButTheNewest(manySaves)) }
    @Test fun help() = app("app-help", ready) { showHelp() }
    @Test fun helpPhoneOnly() { GetUpdate.forced = true; try { app("app-help-phone", ready) { showHelp() } } finally { GetUpdate.forced = null } }
    @Test fun helpTopic() = app("app-help-topic", ready) { showHelp(); toast("My controller does nothing", "Open Settings, Controls and press its buttons. If they show up there, they work in the game too.") }
    @Test fun mods() = app("app-mods", ready) { showMods() }
    @Test fun graphicsPrepare() = app("app-prepare", ready) { showShaders() }
    @Test fun move() = app("app-move", ready) { showMigration() }
    @Test fun diagnostics() = app("app-diagnostics", ready) { showLogs() }
    @Test fun values() = app("app-values", ready) { showGameSettings(0); (0 until column!!.childCount).map { column!!.getChildAt(it) }.filterIsInstance<SettingRow>().first().choose() }
    @Test fun question() = app("app-question", ready) { showHome(); dialog("Game files missing", "3 of 792 game files missing (1.2 GB), e.g. packed/game/game.psarc. The game cannot load without them.", arrayOf("Copy the missing files", "Play anyway", "Cancel"), arrayOf(null, null, null)) }
    @Test fun importing() = app("app-importing", none) { working("Copying the game").progress(0.42f, "10.4 GB of 24.8 GB, about 6 minutes left", "Keep the app open. Nothing you had before is lost if you stop.") }

    companion object {
        @JvmStatic
        @ParameterizedRobolectricTestRunner.Parameters(name = "{0}")
        fun shapes() = listOf(
            arrayOf<Any>("phone", "w915dp-h412dp-land-420dpi", 1f),
            arrayOf<Any>("phone-tall", "w412dp-h915dp-port-420dpi", 1f),
            arrayOf<Any>("phone-small", "w640dp-h360dp-land-xhdpi", 1f),
            arrayOf<Any>("phone-small-tall", "w360dp-h640dp-port-xhdpi", 1f),
            arrayOf<Any>("phone-big-text", "w915dp-h412dp-land-420dpi", 1.5f),
            arrayOf<Any>("phone-tall-big-text", "w412dp-h915dp-port-420dpi", 1.5f),
            arrayOf<Any>("fold", "w841dp-h701dp-land-xhdpi", 1f),
            arrayOf<Any>("tablet", "w1280dp-h800dp-land-hdpi", 1f),
            arrayOf<Any>("handheld", "w853dp-h480dp-land-xhdpi", 1f),
            arrayOf<Any>("handheld-lower", "w474dp-h413dp-land-420dpi", 1f),
        )
    }
}
