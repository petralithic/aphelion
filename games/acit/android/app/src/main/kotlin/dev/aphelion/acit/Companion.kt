package dev.aphelion.acit

import android.app.Activity
import android.app.Presentation
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Bitmap
import android.graphics.BlurMaskFilter
import android.graphics.Canvas
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Shader
import android.hardware.display.DisplayManager
import android.os.BatteryManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.Display
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityManager
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityNodeProvider
import java.io.File
import java.io.IOException
import java.lang.ref.WeakReference
import java.text.DateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * The dual-screen companion: the game on the main screen, this on the
 * second one (the AYN Thor's lower screen), in A Crack in Time's look over the
 * game's own key art, with the game's button icons. Four pages, tabs along
 * the top, and a strip along the bottom on every page (the time, the battery
 * and its heat, the frame rate, how long this session has run):
 *
 *   QUICK SELECT  the game's own ring: your weapons where it puts them, with
 *                 its icons. A tap equips; the side buttons change ring. The
 *                 d-pad in the four corners and the wrench throw (R2) below
 *                 the ring are held while a finger is down, with the controller
 *   ACTIONS       Map, Pause, Confirm, Back, L1, R1, the Settings menu
 *   STATUS        frame rate and its low over 10 s, a 60 s graph, the busiest
 *                 threads, clocks, GPU, heat
 *   CLOCK         the Great Clock, the date, the session time: a calm page
 *
 * It runs in the game's process, so it costs as little as it can: everything
 * that does not change is drawn once into a bitmap (the "chrome", rebuilt on
 * a tab change), and each tick only puts that back and draws the numbers --
 * once a second, twice on the Status page. After a while without a touch it
 * dims (APH_COMPANION_DIM seconds; a touch only wakes it).
 * The window never takes key focus, so the controller always drives the game.
 */
internal class Companion(private val act: Activity, private val preview: Boolean = false) : DisplayManager.DisplayListener {
    private val store = Store(act)
    private val dm = act.getSystemService(Context.DISPLAY_SERVICE) as DisplayManager?
    private var started = false
    private val sessionStarted = SystemClock.elapsedRealtime()
    private var pres: Presentation? = null
    private var view: View? = null
    private val ui = Handler(Looper.getMainLooper())

    fun start() {
        if (dm == null || started) return
        started = true
        dm.registerDisplayListener(this, ui)
        show()
    }

    fun stop() {
        if (dm != null && started) dm.unregisterDisplayListener(this)
        started = false
        hide()
    }

    fun isShowing() = pres?.isShowing == true

    private fun nativeActive(active: Boolean) {
        if (preview) return
        try { NativeBridge.setActive(active); if (!active) NativeBridge.cancel() }
        catch (_: UnsatisfiedLinkError) { /* Preview/launcher never loads the game. */ }
    }

    private fun usable(d: Display, game: Int) =
        d.isValid && d.displayId != Display.DEFAULT_DISPLAY && d.displayId != game && d.state != Display.STATE_OFF

    @Suppress("DEPRECATION")
    private fun gameDisplayId(): Int =
        if (Build.VERSION.SDK_INT >= 30) {
            act.display?.displayId ?: Display.DEFAULT_DISPLAY
        } else {
            act.windowManager.defaultDisplay.displayId
        }

    /** A second screen that is not the game's: a Presentation is a window above
     *  the activity, so on the game's own screen it would hide the game. None
     *  (no companion) when the game is on the only screen that could take it. */
    private fun pick(): Display? {
        val game = gameDisplayId()
        dm!!.getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION).firstOrNull { usable(it, game) }?.let { return it }
        return dm.displays.firstOrNull { usable(it, game) && (it.flags and Display.FLAG_PRIVATE) == 0 }
    }

    private fun show() {
        if (!started || pres != null || act.isFinishing || act.isDestroyed) return
        val d = pick() ?: return
        try {
            val next = object : Presentation(act, d, android.R.style.Theme_Material_NoActionBar_Fullscreen) {
                override fun onCreate(b: Bundle?) {
                    super.onCreate(b)
                    view = Page(context, store, preview, sessionStarted).also { setContentView(it) }
                }
            }
            next.window?.addFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            next.setOnDismissListener {
                if (pres === next) {
                    nativeActive(false)
                    pres = null; view = null
                    // Android cancels presentations when display metrics change.
                    // Recreate once with the new display context, while still visible.
                    if (started) ui.post { show() }
                }
            }
            pres = next
            next.show()
            nativeActive(next.isShowing)
        } catch (_: WindowManager.InvalidDisplayException) {
            nativeActive(false); pres = null; view = null
        } catch (_: SecurityException) {
            nativeActive(false); pres = null; view = null
        }
    }

    private fun hide() {
        nativeActive(false)
        val previous = pres
        pres = null; view = null
        previous?.dismiss()
    }

    override fun onDisplayAdded(id: Int) = show()
    override fun onDisplayRemoved(id: Int) { if (pres?.display?.displayId == id) hide(); show() }
    override fun onDisplayChanged(id: Int) {
        val p = pres
        if (p != null && p.display.displayId == id && !usable(p.display, gameDisplayId())) hide()
        show()
    }

    /** At most one asset worker and one pending recipient for the process.
     *  Display recreation replaces a weak recipient rather than queuing more
     *  decodes or retaining detached Views. Art/Glyphs own the bitmap caches. */
    private object ArtLoader {
        private val lock = Any()
        private var running = false
        private var recipient = WeakReference<Page>(null)
        private val main = Handler(Looper.getMainLooper())

        fun request(page: Page) {
            synchronized(lock) {
                recipient = WeakReference(page)
                if (running) return
                running = true
            }
            val source = page.store   // Store holds paths, not an Activity.
            Thread({
                var art: Bitmap? = null
                val icons = arrayOfNulls<Bitmap>(Page.glyphCodes.size)
                try {
                    art = Art.keyArt(source, 1280)
                    val glyphs = source.glyphs()
                    for (i in icons.indices) icons[i] = Glyphs.get(glyphs, Page.glyphCodes[i])
                } catch (_: RuntimeException) { /* Draw the vector/text fallback. */ }
                catch (_: OutOfMemoryError) { }
                val weapons = try { WeaponIcons.load(source.gameRoot()) }
                              catch (_: IOException) { null /* The ring shows names instead. */ }
                              catch (_: RuntimeException) { null }
                              catch (_: OutOfMemoryError) { null }
                main.post {
                    val target: Page?
                    synchronized(lock) { target = recipient.get(); recipient.clear(); running = false }
                    if (target == null || !target.attached) return@post
                    if (target.store.base != source.base) { request(target); return@post }
                    target.art = art; target.glyphImages = icons; target.weaponIcons = weapons
                    target.chrome = null; target.invalidate()
                }
            }, "companion art").start()
        }

        fun cancel(page: Page) {
            synchronized(lock) { if (recipient.get() === page) recipient.clear() }
        }
    }

    /* ---- the page ------------------------------------------------------------ */

    class Page(c: Context, val store: Store, private val preview: Boolean, private val started: Long) : View(c) {
        private val accessibility = c.getSystemService(Context.ACCESSIBILITY_SERVICE) as AccessibilityManager?
        var attached = false
        private var cacheUnavailable = false
        private var tab: Int
        private var hotSlot = -1
        private var hotAction = -1
        private var hotUntil = 0L
        private var pressed = NONE
        private var pointerId = -1
        private var ringPage = 0
        private var wheelSeen = 0
        private var hoveredNode = NONE
        private var accessibilityFocus = NONE
        private var waking = false
        private var inputHint = ""
        private val pageLeft = RectF()
        private val pageRight = RectF()
        private val wheelBounds = RectF()
        private val wheelInner = RectF()
        private val gameRect = arrayOfNulls<RectF>(GAME_N)
        private val gamePointer = intArrayOf(-1, -1, -1, -1, -1)   /* the finger holding each, or -1 */
        private val hexes = arrayOfNulls<Path>(8)
        private val hexFill = arrayOfNulls<Paint>(8)
        private val hexGlow = arrayOfNulls<Paint>(8)
        private val iconPaint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
        private val radialLine = Acit.stroke(Acit.EDGE_DIM, 1f)
        private val radialAccent = Acit.stroke(Acit.ORANGE, 2f)
        private val bitmapPaint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
        private val bitmapRect = RectF()
        var glyphImages: Array<Bitmap?> = arrayOfNulls(glyphCodes.size)
        /** by weapon id; null if the game's copy could not be read */
        var weaponIcons: Array<Bitmap?>? = null

        /* layout, from the size (layout()) */
        private var u = 0f                          /* 1% of the shorter side */
        private val tabRect = arrayOfNulls<RectF>(TABS.size)
        private val body = RectF()
        private val strip = RectF()
        private val slot = Array(8) { FloatArray(2) }
        private var ringR = 0f
        private var slotR = 0f
        private val actRect = arrayOfNulls<RectF>(ACTIONS.size)
        private val fpsBox = RectF()
        private val graph = RectF()
        private val threads = RectF()
        private val facts = RectF()

        var art: Bitmap? = null
        var chrome: Bitmap? = null
        private var chromeTab = -1
        private val edge = Acit.stroke(Acit.EDGE, 2f)
        private val edgeHot = Acit.stroke(Acit.ORANGE, 3f)
        private val glow = Acit.glow(Acit.GLOW, 4f, 6f)
        private val glowHot = Acit.glow(Acit.ORANGE_GLOW, 5f, 8f)
        private val panel = Acit.fill(Acit.PANEL)
        private val panelHot = Acit.fill(Acit.PANEL_HOT)
        private val panelDark = Acit.fill(Acit.PANEL_DARK)
        private val title = Acit.text(Acit.TEXT, 20f, Acit.titleFace())
        private val label = Acit.text(Acit.TEXT, 18f, Acit.titleFace())
        private val small = Acit.text(Acit.TEXT_DIM, 14f, Acit.bodyFace())
        private val smallL = Acit.text(Acit.TEXT_DIM, 14f, Acit.bodyFace()).apply { textAlign = Paint.Align.LEFT }
        private val big = Acit.text(Acit.ORANGE, 64f, Acit.titleFace())
        private val dimP = Acit.fill(0xFF000000.toInt())
        private val line = Acit.stroke(Acit.ORANGE, 3f).apply { strokeJoin = Paint.Join.ROUND }
        private val area = Acit.fill(0)
        private val clock = Acit.ClockFace(c)

        /* status */
        private var bridge = false
        private var fps = 0f
        private var frameMs = 0f
        private val hist = FloatArray(120)   /* 2 a second: the last 60 s */
        private var histN = 0
        private var battery = -1
        private var batteryC = Float.NaN
        private var charging = false
        private val telemetry = CompanionTelemetry(c, store.base, preview, store.setting("APH_PERF_LOG", "0") == "1")
        private var status = telemetry.snapshot()
        private var ticks = 0

        /* dimming */
        private val dimAfter: Long
        private var lastTouch = SystemClock.uptimeMillis()
        private var dim = 0f                         /* 0 awake .. 1 dimmed */
        private var fadeTo = 0f

        init {
            importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_YES
            isFocusable = false; isClickable = true
            tab = when (store.setting("APH_COMPANION_PAGE", "quick")) {
                "map" -> T_MAP; "actions" -> T_ACTIONS; "status" -> T_STATUS; "clock" -> T_CLOCK; else -> T_QUICK
            }
            val d = store.setting("APH_COMPANION_DIM", "120").toLongOrNull() ?: 120
            dimAfter = min(86400, max(0, d)) * 1000
        }

        private fun loadArt() = ArtLoader.request(this)

        /* Read an immutable worker snapshot; the UI does no native polling,
         * filesystem profiling, or log writes. Idle pages redraw at 1 Hz. */
        private val tick = object : Runnable {
            override fun run() {
                if (!attached) return
                val s = telemetry.snapshot()
                status = s
                bridge = s.bridge; fps = s.fps; frameMs = s.frameMs
                histN = min(hist.size, s.historySize())
                for (i in 0 until histN) hist[i] = s.historyAt(s.historySize() - histN + i)
                if (ticks % 20 == 0) battery()
                ticks++
                updateDim()
                val wheel = s.quickSlots.contentHashCode() * 31 + s.weapon.toInt()
                if (tab == T_STATUS || (ticks and 1) == 0 || (tab == T_QUICK && wheel != wheelSeen)) invalidate()
                wheelSeen = wheel
                postDelayed(this, 500 - System.currentTimeMillis() % 500 + 5)
            }
        }

        private fun battery() {
            val b = context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED)) ?: return
            val lv = b.getIntExtra(BatteryManager.EXTRA_LEVEL, -1); val sc = b.getIntExtra(BatteryManager.EXTRA_SCALE, 100)
            battery = if (lv >= 0 && sc > 0) lv * 100 / sc else -1
            val t = b.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, Int.MIN_VALUE)
            batteryC = if (t == Int.MIN_VALUE) Float.NaN else t / 10f
            val st = b.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
            charging = st == BatteryManager.BATTERY_STATUS_CHARGING || st == BatteryManager.BATTERY_STATUS_FULL
        }

        /** Dims after dimAfter ms without a touch; the fade runs at about 20 frames a second for half a second. */
        private fun updateDim() {
            val want = dimAfter > 0 && SystemClock.uptimeMillis() - lastTouch > dimAfter
            if (want && dim < 1) fade(1f) else if (!want && dim > 0) fade(0f)
        }

        private fun fade(to: Float) {
            removeCallbacks(fader)
            fadeTo = to; post(fader)
        }

        private val fader = object : Runnable {
            override fun run() {
                dim = if (fadeTo > dim) min(fadeTo, dim + 0.1f) else max(fadeTo, dim - 0.25f)
                invalidate()
                if (dim != fadeTo) postDelayed(this, 50)
            }
        }

        private fun glyph(cp: Int): Bitmap? {
            val i = glyphCodes.indexOf(cp)
            return if (i >= 0) glyphImages[i] else null
        }

        /* ---- layout and the chrome ------------------------------------------- */

        override fun onSizeChanged(w: Int, h: Int, ow: Int, oh: Int) { chrome = null; cacheUnavailable = false; layout(w, h) }

        private fun layout(w: Int, h: Int) {
            u = min(w, h) / 100f
            val pad = 2.6f * u; val gap = 1.4f * u
            val tabH = max(8.5f * u, min(Acit.dp(context, 48f), h * 0.15f)); val stripH = 6.5f * u
            val tw = (w - pad * 2 - gap * (TABS.size - 1)) / TABS.size
            for (i in TABS.indices) tabRect[i] = RectF(pad + i * (tw + gap), pad * 0.7f, pad + i * (tw + gap) + tw, pad * 0.7f + tabH)
            strip.set(pad, h - pad * 0.6f - stripH, w - pad, h - pad * 0.6f)
            body.set(pad, pad * 0.7f + tabH + gap * 1.6f, w - pad, strip.top - gap * 1.6f)
            title.textSize = 3.0f * u; label.textSize = 2.9f * u; small.textSize = 2.2f * u; smallL.textSize = 2.2f * u
            big.textSize = 11 * u
            val sw = 0.28f * u
            edge.strokeWidth = sw; edgeHot.strokeWidth = sw * 1.3f; line.strokeWidth = sw * 1.3f
            glow.strokeWidth = sw * 2; glow.maskFilter = BlurMaskFilter(0.9f * u, BlurMaskFilter.Blur.NORMAL)
            glowHot.strokeWidth = sw * 2.4f; glowHot.maskFilter = BlurMaskFilter(1.2f * u, BlurMaskFilter.Blur.NORMAL)

            /* The game's quick select ring: eight hexes, one ring at a time, as big as the page
             * leaves room for. Around it the gameplay buttons: the d-pad in the four corners and
             * the wrench throw below; ring paging at the sides; the ring number and hints above. */
            val qGap = 1.6f * u
            val corner = max(8 * u, min(body.width() * 0.19f, body.height() * 0.26f))
            val throwH = max(7.5f * u, min(Acit.dp(context, 56f), body.height() * 0.14f))
            val wheelTop = body.top + small.textSize * 1.9f; val wheelBottom = body.bottom - throwH - qGap
            val sideFree = body.width() - 2 * (corner + qGap)
            val cx = body.centerX(); val cy = (wheelTop + wheelBottom) / 2
            /* the hexes reach 0.98 of ringR from the middle */
            ringR = max(u * 5, min(sideFree / 2, (wheelBottom - wheelTop) / 2) / 0.98f); slotR = ringR * 0.28f
            gameRect[0] = RectF(body.left, body.top, body.left + corner, body.top + corner)
            gameRect[1] = RectF(body.right - corner, body.top, body.right, body.top + corner)
            gameRect[2] = RectF(body.right - corner, body.bottom - corner, body.right, body.bottom)
            gameRect[3] = RectF(body.left, body.bottom - corner, body.left + corner, body.bottom)
            val throwW = min(sideFree, max(ringR * 1.3f, 30 * u))
            gameRect[G_WRENCH] = RectF(cx - throwW / 2, body.bottom - throwH, cx + throwW / 2, body.bottom)
            wheelBounds.set(cx - ringR, cy - ringR, cx + ringR, cy + ringR)
            val inner = ringR * 0.43f
            wheelInner.set(cx - inner, cy - inner, cx + inner, cy + inner)
            for (i in 0 until 8) {
                val a = Math.toRadians(-90.0 + 45 * i)
                val x = cx + (ringR * 0.7f * kotlin.math.cos(a)).toFloat(); val y = cy + (ringR * 0.7f * kotlin.math.sin(a)).toFloat(); val r = hexR(i)
                slot[i][0] = x; slot[i][1] = y
                hexes[i] = Acit.hexagon(x, y, r)
                hexFill[i] = Paint(Paint.ANTI_ALIAS_FLAG).apply {
                    shader = RadialGradient(x, y, r, intArrayOf(HEX_INNER, HEX_OUTER), floatArrayOf(88 / 255f, 1f), Shader.TileMode.CLAMP)
                }
                hexGlow[i] = Paint(Paint.ANTI_ALIAS_FLAG).apply {
                    shader = RadialGradient(x, y, r * 1.45f, intArrayOf(0xB0E08E16.toInt(), 0x00D88A16), null, Shader.TileMode.CLAMP)
                }
            }
            radialLine.strokeWidth = max(1f, u * 0.22f); radialAccent.strokeWidth = max(2f, u * 0.34f)
            /* Ring paging at the sides, between the corners. */
            val sideTop = body.top + corner + qGap; val sideBottom = body.bottom - corner - qGap
            val pageH = min(sideBottom - sideTop, max(corner * 0.8f, 12 * u)); val midY = (sideTop + sideBottom) / 2
            pageLeft.set(body.left, midY - pageH / 2, body.left + corner, midY + pageH / 2)
            pageRight.set(body.right - corner, midY - pageH / 2, body.right, midY + pageH / 2)
            mapView.set(body.left, body.top + title.textSize * 1.7f, body.right, body.bottom - small.textSize * 2.4f)
            arrowEdge.strokeWidth = max(1f, u * 0.3f)
            /* actions: two columns, four rows, the last one across both */
            val rows = 4
            val cg = body.width() * 0.03f; val rg = body.height() * 0.035f
            val gw = (body.width() - cg) / 2f; val gh = (body.height() - rg * (rows - 1) - 5 * u) / rows
            for (i in ACTIONS.indices) {
                val col = i % 2; val row = i / 2
                val l = body.left + col * (gw + cg); val t = body.top + row * (gh + rg)
                actRect[i] = if (i == ACTIONS.size - 1) RectF(body.left, t, body.right, t + gh) else RectF(l, t, l + gw, t + gh)
            }
            /* status: frame rate box top left, the graph beside it, threads, then the facts */
            val th = body.height()
            fpsBox.set(body.left, body.top, body.left + body.width() * 0.34f, body.top + th * 0.30f)
            graph.set(fpsBox.right + gap * 1.5f, body.top, body.right, fpsBox.bottom)
            threads.set(body.left, fpsBox.bottom + gap * 1.5f, body.right, body.top + th * 0.72f)
            facts.set(body.left, threads.bottom + gap * 1.5f, body.right, body.bottom)
        }

        /** Everything that does not change on this tab, drawn once (software: the glows blur). */
        private fun buildChrome(w: Int, h: Int): Bitmap {
            val b = Acit.Background.compose(w, h, art, false)
            drawChrome(Canvas(b))
            return b
        }

        private fun drawChrome(c: Canvas) {
            for (i in TABS.indices) {
                val r = tabRect[i]!!
                val p = Acit.chamfer(r, r.height() * 0.3f)
                val on = i == tab
                c.drawPath(p, if (on) glowHot else glow); c.drawPath(p, if (on) panelHot else panel); c.drawPath(p, if (on) edgeHot else edge)
                title.color = if (on) Acit.ORANGE else Acit.TEXT_DIM
                Acit.fitText(c, TABS[i], r.centerX(), Acit.mid(title, r.centerY()), r.width() - 2 * u, title)
            }
            title.color = Acit.TEXT
            val sp = Acit.chamfer(strip, strip.height() * 0.3f)
            c.drawPath(sp, panelDark); c.drawPath(sp, Acit.stroke(Acit.EDGE_DIM, edge.strokeWidth * 0.7f))
            when (tab) {
                T_QUICK -> quickChrome(c)
                T_MAP -> mapChrome(c)
                T_ACTIONS -> for (i in ACTIONS.indices) actionTile(c, i, false)
                T_STATUS -> statusChrome(c)
                else -> clockChrome(c)
            }
            chromeTab = tab
        }

        override fun onDraw(c: Canvas) {
            val w = width; val h = height
            if (w <= 0 || h <= 0) return
            val ch = chrome
            if (ch == null || chromeTab != tab || ch.width != w || ch.height != h) {
                if (u == 0f) layout(w, h)
                if (!cacheUnavailable) {
                    chrome = try { buildChrome(w, h) } catch (_: OutOfMemoryError) { cacheUnavailable = true; null }
                }
            }
            val drawn = chrome
            if (drawn != null) c.drawBitmap(drawn, 0f, 0f, null)
            else { Acit.Background.paint(c, w, h, art, false); drawChrome(c) }
            when (tab) {
                T_QUICK -> quickLive(c); T_MAP -> mapLive(c); T_ACTIONS -> actionsLive(c)
                T_STATUS -> statusLive(c); else -> clockLive(c)
            }
            stripLive(c)
            if (accessibilityFocus != NONE) nodeBounds(accessibilityFocus)?.let { c.drawRoundRect(it, u, u, radialAccent) }
            if (dim > 0) { dimP.alpha = (dim * 0xA8).roundToInt(); c.drawRect(0f, 0f, w.toFloat(), h.toFloat(), dimP) }
        }

        private fun hot(now: Long) = now < hotUntil

        /* ---- quick select ----------------------------------------------------- */

        private fun quickChrome(c: Canvas) {
            for (i in 0 until 8) { c.drawPath(hexes[i]!!, hexFill[i]!!); c.drawPath(hexes[i]!!, radialLine) }
            sideZone(c, pageLeft, GlyphCore.L1, "PREV RING", false)
            sideZone(c, pageRight, GlyphCore.R1, "NEXT RING", false)
            for (i in 0 until GAME_N) { c.drawPath(gamePath(i), glow); gameButton(c, i, false) }
        }

        private fun gamePath(i: Int): Path { val r = gameRect[i]!!; return Acit.chamfer(r, min(r.width(), r.height()) * 0.16f) }

        /** A gameplay button: a d-pad with its arm lit for the corners, R2 and words for the wrench throw. */
        private fun gameButton(c: Canvas, i: Int, active: Boolean) {
            val r = gameRect[i]!!
            val p = gamePath(i)
            c.drawPath(p, if (active) panelHot else panelDark); c.drawPath(p, if (active) edgeHot else edge)
            small.color = if (active) Acit.ORANGE else Acit.TEXT_DIM
            if (i < 4) {
                val s = min(r.width(), r.height())
                dpad(c, r.centerX(), r.top + r.height() * 0.43f, s * 0.5f, i, active)
                Acit.fitText(c, GAME_LABEL[i], r.centerX(), r.bottom - s * 0.1f, r.width() - 2 * u, small)
            } else {
                val icon = glyph(GlyphCore.R2)
                val h = r.height() * 0.46f; val w = if (icon != null) h * icon.width / max(1, icon.height) else 0f
                label.color = if (active) Acit.ORANGE else Acit.TEXT
                val tw = min(label.measureText(GAME_LABEL[i]), r.width() - w - 5 * u)
                var x = r.centerX() - (w + 1.5f * u + tw) / 2
                if (icon != null) {
                    bitmapRect.set(x, r.centerY() - h / 2, x + w, r.centerY() + h / 2)
                    c.drawBitmap(icon, null, bitmapRect, bitmapPaint)
                    x += w + 1.5f * u
                } else x = r.centerX() - tw / 2
                label.textAlign = Paint.Align.LEFT
                Acit.fitText(c, GAME_LABEL[i], x, Acit.mid(label, r.centerY()), tw, label)
                label.textAlign = Paint.Align.CENTER; label.color = Acit.TEXT
            }
            small.color = Acit.TEXT_DIM
        }

        /** A d-pad at (x, y), s across, with arm `dir` (0 up, 1 right, 2 down, 3 left) lit. */
        private fun dpad(c: Canvas, x: Float, y: Float, s: Float, dir: Int, active: Boolean) {
            val w = s * 0.36f; val h = s / 2; val rr = w * 0.18f
            val base = Acit.fill(if (active) 0xFF24434A.toInt() else 0xFF14272C.toInt())
            val lit = Acit.fill(if (active) Acit.ORANGE else QS_ORANGE)
            c.drawRoundRect(x - w / 2, y - h, x + w / 2, y + h, rr, rr, base)
            c.drawRoundRect(x - h, y - w / 2, x + h, y + w / 2, rr, rr, base)
            val dx = if (dir == 1) 1f else if (dir == 3) -1f else 0f; val dy = if (dir == 0) -1f else if (dir == 2) 1f else 0f
            /* the lit arm: from just off the middle to its end */
            val ax = x + dx * (w / 2 + h) / 2; val ay = y + dy * (w / 2 + h) / 2
            val hw = if (dx != 0f) (h - w / 2) / 2 else w / 2; val hh = if (dy != 0f) (h - w / 2) / 2 else w / 2
            c.drawRoundRect(ax - hw, ay - hh, ax + hw, ay + hh, rr, rr, lit)
            /* an arrow in it, pointing out */
            val t = w * 0.26f
            val a = Path().apply {
                moveTo(ax + dx * t, ay + dy * t)
                lineTo(ax - dx * t * 0.6f - dy * t, ay - dy * t * 0.6f + dx * t)
                lineTo(ax - dx * t * 0.6f + dy * t, ay - dy * t * 0.6f - dx * t)
                close()
            }
            c.drawPath(a, Acit.fill(0xE0081519.toInt()))
        }

        /** Ring paging at a side: the shoulder button's icon above its words. */
        private fun sideZone(c: Canvas, r: RectF, code: Int, text: String, active: Boolean) {
            c.drawRoundRect(r, u * 0.7f, u * 0.7f, if (active) panelHot else panelDark)
            c.drawLine(r.left, r.bottom, r.right, r.bottom, if (active) radialAccent else radialLine)
            val icon = glyph(code)
            var textY = r.bottom - r.height() * 0.2f
            if (icon != null) {
                val height = min(r.height() * 0.34f, r.width() * 0.3f); val width = height * icon.width / max(1, icon.height)
                val mid = r.top + r.height() * 0.4f
                bitmapRect.set(r.centerX() - width / 2, mid - height / 2, r.centerX() + width / 2, mid + height / 2)
                c.drawBitmap(icon, null, bitmapRect, bitmapPaint)
            } else textY = Acit.mid(small, r.centerY())
            small.color = if (active) Acit.ORANGE else Acit.TEXT_DIM
            Acit.fitText(c, text, r.centerX(), textY, r.width() - 2 * u, small)
            small.color = Acit.TEXT_DIM
        }

        /** Index into the game's table for a direction, clockwise from the top. Its ring
         *  puts a slot at angle (hexIndex + 3) / 4 pi, hexIndex = 7 - slot: slot 2 is on top. */
        private fun ringSlot(direction: Int) = ringPage * 8 + ((direction + 2) and 7)
        private fun ringWeapon(direction: Int) = status.quickSlots[ringSlot(direction)]
        /** A hex's size: the diagonals are the game's odd slots, shown at 75% (oddScale). */
        private fun hexR(direction: Int) = slotR * (if ((direction and 1) != 0) 0.75f else 1f)

        private fun drawWeapon(c: Canvas, weapon: Int, x: Float, y: Float, r: Float, color: Int) {
            val icon = weaponIcons?.getOrNull(weapon)
            if (icon == null) {
                small.color = color
                Acit.fitText(c, WeaponIcons.name(weapon), x, Acit.mid(small, y), r * 2, small)
                return
            }
            bitmapRect.set(x - r, y - r, x + r, y + r)
            iconPaint.color = color
            c.drawBitmap(icon, null, bitmapRect, iconPaint)
        }

        private fun quickLive(c: Canvas) {
            val cx = wheelBounds.centerX(); val cy = wheelBounds.centerY()
            val equipped = status.weapon.toInt()
            var any = false
            for (i in 0 until 8) {
                val weapon = ringWeapon(i)
                val active = weapon >= 0 && weapon == equipped || i == hotSlot
                if (active) {
                    c.drawCircle(slot[i][0], slot[i][1], hexR(i) * 1.45f, hexGlow[i]!!)
                    c.drawPath(hexes[i]!!, hexFill[i]!!); c.drawPath(hexes[i]!!, radialAccent)
                }
                if (weapon < 0) continue
                any = true
                drawWeapon(c, weapon, slot[i][0], slot[i][1], hexR(i) * 0.62f, if (active) QS_ORANGE else 0xFFFFFFFF.toInt())
            }
            if (pressed == PAGE_LEFT) sideZone(c, pageLeft, GlyphCore.L1, "PREV RING", true)
            else if (pressed == PAGE_RIGHT) sideZone(c, pageRight, GlyphCore.R1, "NEXT RING", true)
            for (i in 0 until GAME_N) if (gamePointer[i] >= 0) gameButton(c, i, true)
            if (equipped >= 0) drawWeapon(c, equipped, cx, cy, ringR * 0.26f, 0xFFFFFFFF.toInt())
            /* above the ring, between the top corners: the ring, then what the last touch did */
            val lineW = gameRect[1]!!.left - gameRect[0]!!.right - 2 * u; val lineY = body.top + small.textSize * 1.1f
            val hint = when {
                inputHint.isNotEmpty() && hot(SystemClock.uptimeMillis()) -> inputHint
                preview -> "PREVIEW · GAME INPUT DISABLED"
                any -> "Tap a weapon to equip it"
                else -> "Your weapons appear during Ratchet gameplay"
            }
            small.color = Acit.ORANGE_SOFT
            Acit.fitText(c, "RING ${ringPage + 1} OF $RINGS  ·  $hint", cx, lineY, lineW, small)
            small.color = Acit.TEXT_DIM
        }

        /* ---- map ---------------------------------------------------------------- */

        /* The player, read from the bridge ten times a second while this page shows;
         * the level's walkable ground from LevelMap, loaded when the level changes. */
        private var heroKnown = false
        private var mapFull = false
        private var mapLoading = false
        private var heroX = 0f
        private var heroZ = 0f
        private var heroFx = 0f
        private var heroFz = 0f
        private var heroLevel = -1
        private var mapWanted = -1
        private var levelMap: LevelMap? = null
        private val mapView = RectF()
        private val mapPaint = Paint(Paint.FILTER_BITMAP_FLAG)
        private val arrowPaint = Acit.fill(QS_ORANGE)
        private val arrowEdge = Acit.stroke(0xFF101A30.toInt(), 2f)

        private val mapTick = object : Runnable {
            override fun run() {
                if (!attached || tab != T_MAP) return
                if (!preview) try {
                    val v = NativeBridge.stats()
                    if (v != null && v.size > NativeBridge.HERO + 5) {
                        heroKnown = v[NativeBridge.HERO] == 1L; heroLevel = v[NativeBridge.LEVEL_ID].toInt()
                        heroX = heroBits(v, 1); heroZ = heroBits(v, 3); heroFx = heroBits(v, 4); heroFz = heroBits(v, 5)
                    }
                } catch (_: UnsatisfiedLinkError) { heroKnown = false }
                if (heroLevel > 0 && heroLevel != mapWanted) loadMap(heroLevel)
                invalidate()
                postDelayed(this, 100)
            }
        }

        private fun loadMap(level: Int) {
            mapWanted = level
            if (levelMap?.level == level) return
            levelMap = null; mapLoading = true
            val root = store.gameRoot()
            Thread({
                val loaded = try { LevelMap.load(root, level) }
                             catch (_: IOException) { null /* "No map" */ }
                             catch (_: RuntimeException) { null }
                             catch (_: OutOfMemoryError) { null }
                post { if (mapWanted == level) { levelMap = loaded; mapLoading = false; invalidate() } }
            }, "companion map").start()
        }

        private fun mapChrome(c: Canvas) {
            val p = Acit.chamfer(mapView, u * 1.5f)
            c.drawPath(p, panelDark); c.drawPath(p, radialLine)
        }

        private fun mapLive(c: Canvas) {
            val name = LevelMap.name(heroLevel)
            title.color = Acit.TEXT
            Acit.fitText(c, name.ifEmpty { "MAP" }, body.centerX(), body.top + title.textSize, body.width() - 2 * u, title)
            val m = levelMap
            val hint: String
            if (m == null) {
                hint = if (preview || heroLevel <= 0) "The map appears during gameplay" else if (mapLoading) "Loading the map" else "No map for this place"
            } else {
                val w = m.image.width / m.scale; val h = m.image.height / m.scale   /* the picture in world units */
                val s: Float; val ox: Float; val oz: Float                          /* pixels a unit; the world point at the centre */
                if (mapFull || !heroKnown) { s = min(mapView.width() / w, mapView.height() / h) * 0.96f; ox = m.x0 + w / 2; oz = m.z0 + h / 2 }
                else { s = min(mapView.width(), mapView.height()) / 2 / MAP_RADIUS; ox = heroX; oz = heroZ }
                val cx = mapView.centerX(); val cy = mapView.centerY()
                c.save()
                c.clipRect(mapView.left + u * 0.4f, mapView.top + u * 0.4f, mapView.right - u * 0.4f, mapView.bottom - u * 0.4f)
                bitmapRect.set(cx + (m.x0 - ox) * s, cy + (m.z0 - oz) * s, cx + (m.x0 - ox + w) * s, cy + (m.z0 - oz + h) * s)
                c.drawBitmap(m.image, null, bitmapRect, mapPaint)
                if (heroKnown) heroArrow(c, cx + (heroX - ox) * s, cy + (heroZ - oz) * s)
                c.restore()
                hint = if (mapFull) "Tap for the area around you" else "Tap for the whole level"
            }
            small.color = Acit.TEXT_DIM
            Acit.fitText(c, hint, body.centerX(), body.bottom - u, body.width() - 2 * u, small)
        }

        /** An arrowhead at x, y pointing where the player faces (x right, z down, as the picture). */
        private fun heroArrow(c: Canvas, x: Float, y: Float) {
            val len = hypot(heroFx, heroFz)
            val fx = if (len > 0) heroFx / len else 0f; val fz = if (len > 0) heroFz / len else 1f; val l = u * 3.2f
            val p = Path().apply {
                moveTo(x + fx * l, y + fz * l)
                lineTo(x - fx * l * 0.6f - fz * l * 0.55f, y - fz * l * 0.6f + fx * l * 0.55f)
                lineTo(x - fx * l * 0.25f, y - fz * l * 0.25f)
                lineTo(x - fx * l * 0.6f + fz * l * 0.55f, y - fz * l * 0.6f - fx * l * 0.55f)
                close()
            }
            c.drawPath(p, arrowPaint); c.drawPath(p, arrowEdge)
        }

        /* ---- actions ---------------------------------------------------------- */

        private fun actionTile(c: Canvas, i: Int, on: Boolean) {
            val r = actRect[i]!!
            val p = Acit.chamfer(r, min(r.height(), r.width()) * 0.2f)
            c.drawPath(p, if (on) glowHot else glow); c.drawPath(p, if (on) panelHot else panel); c.drawPath(p, if (on) edgeHot else edge)
            val g = if (ACTION_GLYPH[i] != 0) glyph(ACTION_GLYPH[i]) else null
            var x = r.left + r.height() * 0.28f; val cy = r.centerY()
            if (g != null) {
                val ih = r.height() * 0.40f; val iw = ih * g.width / max(1, g.height)
                c.drawBitmap(g, null, RectF(x, cy - ih / 2, x + iw, cy + ih / 2), null)
                x += iw + r.height() * 0.2f
            } else {
                val h = Acit.hexagon(x + r.height() * 0.13f, cy, r.height() * 0.15f)
                c.drawPath(h, Acit.stroke(if (on) Acit.ORANGE else Acit.EDGE, edge.strokeWidth))
                x += r.height() * 0.46f
            }
            label.textAlign = Paint.Align.LEFT
            label.color = if (on) Acit.ORANGE else Acit.TEXT
            val right = r.right - r.height() * 0.2f
            Acit.fitText(c, ACTIONS[i][0], x, cy - label.textSize * 0.12f, right - x, label)
            smallL.color = if (on) Acit.ORANGE_SOFT else Acit.TEXT_DIM
            Acit.fitText(c, ACTIONS[i][1], x, cy + smallL.textSize * 1.15f, right - x, smallL)
            label.textAlign = Paint.Align.CENTER; label.color = Acit.TEXT
            smallL.color = Acit.TEXT_DIM
        }

        private fun actionsLive(c: Canvas) {
            if (hotAction >= 0 && hot(SystemClock.uptimeMillis())) actionTile(c, hotAction, true)
            small.color = Acit.ORANGE_SOFT
            c.drawText(if (preview) "PREVIEW · GAME INPUT DISABLED" else if (hot(SystemClock.uptimeMillis())) inputHint else "Touch and release to send a command",
                body.centerX(), body.bottom - u, small)
            small.color = Acit.TEXT_DIM
        }

        /* ---- status ----------------------------------------------------------- */

        private fun box(c: Canvas, r: RectF, head: String?) {
            val p = Acit.chamfer(r, min(r.height(), r.width()) * 0.08f)
            c.drawPath(p, panelDark); c.drawPath(p, Acit.stroke(Acit.EDGE_DIM, edge.strokeWidth * 0.7f))
            if (head != null) {
                val hp = Acit.text(Acit.EDGE, small.textSize * 0.9f, Acit.titleFace()).apply { textAlign = Paint.Align.LEFT; letterSpacing = 0.08f }
                c.drawText(head, r.left + 2 * u, r.top + 3 * u, hp)
            }
        }

        private fun statusChrome(c: Canvas) {
            box(c, fpsBox, "FRAME RATE")
            box(c, graph, "THE LAST 60 SECONDS")
            box(c, threads, "BUSIEST THREADS  (% OF ONE CORE)")
            box(c, facts, null)
            val g = plot()
            val ref = Acit.stroke(Acit.alpha(Acit.EDGE_DIM, 0.8f), edge.strokeWidth * 0.6f)
            val y60 = g.bottom - g.height() * 60f / 70f; val y30 = g.bottom - g.height() * 30f / 70f
            c.drawLine(g.left, y60, g.right, y60, ref); c.drawLine(g.left, y30, g.right, y30, ref)
            smallL.color = Acit.TEXT_OFF
            c.drawText("60", g.left + u * 0.5f, y60 - u * 0.6f, smallL); c.drawText("30", g.left + u * 0.5f, y30 - u * 0.6f, smallL)
            smallL.color = Acit.TEXT_DIM
        }

        private fun plot() = RectF(graph.left + 2 * u, graph.top + 4.5f * u, graph.right - 2 * u, graph.bottom - 2 * u)

        private fun fpsColor(f: Float) = if (f >= 55) Acit.TEXT_GOOD else if (f >= 40) Acit.ORANGE else Acit.TEXT_BAD

        private fun statusLive(c: Canvas) {
            val live = status.hasFrameSample
            /* the frame rate, a gauge around it (a full arc is 60) */
            val cx = fpsBox.centerX(); val cy = fpsBox.top + fpsBox.height() * 0.56f; val R = min(fpsBox.width(), fpsBox.height()) * 0.36f
            val arc = RectF(cx - R, cy - R, cx + R, cy + R)
            val ring = Acit.stroke(Acit.alpha(Acit.EDGE_DIM, 0.6f), u * 1.1f).apply { strokeCap = Paint.Cap.ROUND }
            c.drawArc(arc, 135f, 270f, false, ring)
            if (live) {
                ring.color = fpsColor(fps)
                c.drawArc(arc, 135f, 270 * min(1f, fps / 60f), false, ring)
            }
            big.textSize = R * 0.78f; big.color = if (live) Acit.TEXT else Acit.TEXT_OFF
            c.drawText(if (live) String.format(Locale.US, "%.0f", fps) else "--", cx, Acit.mid(big, cy), big)
            small.color = Acit.TEXT_DIM
            c.drawText(if (live && frameMs > 0) String.format(Locale.US, "%.1f ms avg", frameMs) else if (preview) "preview" else "waiting", cx, cy + R * 0.62f, small)
            if (status.sampleLowFps10s.isFinite()) c.drawText(String.format(Locale.US, "sample low %.0f / 10 s", status.sampleLowFps10s), cx, fpsBox.bottom - u * 1.4f, small)

            /* the graph: a filled line */
            val g = plot()
            val n = min(histN, hist.size)
            if (n > 1) {
                val p = Path(); val fillPath = Path()
                for (i in 0 until n) {
                    val v = hist[(histN - n + i) % hist.size]
                    val px = g.right - g.width() * min(1f, status.historyAgeMs(status.historySize() - n + i) / 60000f)
                    val py = g.bottom - g.height() * min(v, 70f) / 70f
                    if (i == 0) { p.moveTo(px, py); fillPath.moveTo(px, g.bottom) }
                    p.lineTo(px, py); fillPath.lineTo(px, py)
                    if (i == n - 1) fillPath.lineTo(px, g.bottom)
                }
                fillPath.close()
                area.shader = LinearGradient(0f, g.top, 0f, g.bottom, 0x70FFB43C, 0x00FFB43C, Shader.TileMode.CLAMP)
                c.drawPath(fillPath, area)
                c.drawPath(p, line)
            }

            /* threads */
            val row = (threads.height() - 5 * u) / 5.4f; val ty = threads.top + 5.5f * u + row * 0.4f
            val barL = threads.left + threads.width() * 0.36f; val barR = threads.right - threads.width() * 0.12f
            val barBg = Acit.fill(0x60081519); val barFg = Acit.fill(Acit.ORANGE); val barCyan = Acit.fill(Acit.EDGE)
            val barWait = Acit.fill(0xB0081519.toInt())
            smallL.color = Acit.TEXT_DIM
            if (status.top.isEmpty()) c.drawText(if (bridge) "Measuring threads..." else "", threads.left + 2 * u, ty, smallL)
            for (i in 0 until min(5, status.top.size)) {
                val t = status.top[i]
                val ry = ty + i * row; val pct = min(t.pct, 100f); val bh = min(row * 0.5f, 2.4f * u)
                Acit.fitText(c, t.name, threads.left + 2 * u, ry, barL - threads.left - 3.5f * u, smallL)
                val bar = RectF(barL, ry - bh, barR, ry)
                c.drawRect(bar, barBg)
                bar.right = barL + (barR - barL) * pct / 100f
                c.drawRect(bar, if (pct >= 90f) barFg else barCyan)
                /* the PPU main thread: the end of its bar that was its SPU job wait, dimmed */
                if (t.wait.isFinite() && t.wait > 0f) {
                    val w = RectF(bar); w.left = max(bar.left, bar.right - (barR - barL) * min(t.wait, pct) / 100f)
                    c.drawRect(w, barWait)
                }
                c.drawText(String.format(Locale.US, "%3.0f%%", t.pct), barR + 1.5f * u, ry, smallL)
            }

            /* the facts: CPU, GPU, heat, resolution */
            val fy = facts.top + facts.height() * 0.38f; val fy2 = facts.top + facts.height() * 0.78f; val fx = facts.left + 2 * u
            val gpu = if (status.gpuBusy >= 0) "GPU ${status.gpuBusy}%" + (if (status.gpuMhz > 0) " at ${status.gpuMhz} MHz" else "") else "GPU load not readable here"
            smallL.color = Acit.TEXT
            if (preview) {
                Acit.fitText(c, "Game telemetry appears when playing", fx, fy, facts.width() - 4 * u, smallL)
                smallL.color = Acit.TEXT_DIM
                Acit.fitText(c, "Configured resolution ${resolution()} · No game input in preview", fx, fy2, facts.width() - 4 * u, smallL)
                return
            }
            Acit.fitText(c, when {
                status.processPct.isFinite() -> String.format(Locale.US, "Game %.0f%% of a core   ·   CPU %s", status.processPct, status.clocks)
                status.hasPerfSample -> "CPU activity unavailable"
                else -> "Measuring CPU activity..."
            }, fx, fy, facts.width() - 4 * u, smallL)
            val heat = "Heat: " + status.thermalName() + if (status.headroom.isNaN()) "" else String.format(Locale.US, " (headroom %.2f)", status.headroom)
            smallL.color = if (status.thermal >= 3) Acit.TEXT_BAD else if (status.thermal >= 2) Acit.ORANGE else Acit.TEXT_DIM
            val ab = abLine()
            if (ab != null) { smallL.color = Acit.ORANGE; Acit.fitText(c, "$ab   ·   $heat", fx, fy2, facts.width() - 4 * u, smallL) }
            else Acit.fitText(c, "$heat   ·   $gpu   ·   Resolution ${resolution()}", fx, fy2, facts.width() - 4 * u, smallL)
            smallL.color = Acit.TEXT_DIM
        }

        /** The core swap A/B test's running totals (APH_AB, main.cpp), or null when it is off. */
        private fun abLine(): String? {
            val v = try { NativeBridge.stats() } catch (_: UnsatisfiedLinkError) { return null }
            if (v == null || v.size < NativeBridge.AB + 6 || v[NativeBridge.AB] == 0L) return null
            val k = NativeBridge.AB
            return String.format(Locale.US, "A/B now %s · swap off %.1f fps (%d) · on %.1f fps (%d)",
                if (v[k + 1] != 0L) "ON" else "OFF", v[k + 3] / 100f, v[k + 2], v[k + 5] / 100f, v[k + 4])
        }

        private fun resolution(): String {
            val r = store.setting("APH_RES_SCALE", "1")
            return r.toFloatOrNull()?.let { "${(it * 100).roundToInt()}%" } ?: r
        }

        /* ---- clock ------------------------------------------------------------- */

        private fun clockR() = min(body.width() / 3.0f, (body.height() - title.textSize * 5.5f) / 2.85f)

        private fun clockChrome(c: Canvas) {
            val R = clockR(); val cx = body.centerX(); val cy = body.top + R * 1.38f
            c.drawCircle(cx, cy, R * 1.35f, Acit.glow(Acit.alpha(Acit.EDGE, 0.35f), u * 0.6f, u * 3))
        }

        private fun clockLive(c: Canvas) {
            val R = clockR(); val cx = body.centerX(); val cy = body.top + R * 1.38f
            clock.draw(c, cx, cy, R, 0f)
            val t = Calendar.getInstance()
            val y = cy + R * 1.42f + title.textSize * 0.6f
            big.textSize = title.textSize * 2.1f; big.color = Acit.TEXT
            c.drawText(String.format(Locale.US, "%02d:%02d", t.get(Calendar.HOUR_OF_DAY), t.get(Calendar.MINUTE)), cx, y + big.textSize * 0.35f, big)
            small.color = Acit.TEXT_DIM
            val y2 = y + big.textSize * 0.35f + small.textSize * 1.8f
            c.drawText(DateFormat.getDateInstance(DateFormat.FULL).format(Date()), cx, y2, small)
            small.color = Acit.ORANGE_SOFT
            c.drawText((if (preview) "Preview · " else "Playing for ") + session(), cx, y2 + small.textSize * 1.5f, small)
            small.color = Acit.TEXT_DIM
        }

        private fun session(): String {
            val m = (SystemClock.elapsedRealtime() - started) / 60000
            return if (m < 1) "less than a minute" else if (m < 60) "$m min" else "${m / 60} h ${m % 60} min"
        }

        /* ---- the strip --------------------------------------------------------- */

        private fun stripLive(c: Canvas) {
            val cy = strip.centerY(); var x = strip.left + 2.2f * u
            val t = Calendar.getInstance()
            smallL.color = Acit.TEXT
            val time = String.format(Locale.US, "%02d:%02d", t.get(Calendar.HOUR_OF_DAY), t.get(Calendar.MINUTE))
            c.drawText(time, x, Acit.mid(smallL, cy), smallL)
            x += smallL.measureText(time) + 3 * u
            if (battery >= 0) {   /* a battery: its level filled, amber when low, a bolt when charging */
                val bw = 4.2f * u; val bh = 2.1f * u
                val b = RectF(x, cy - bh / 2, x + bw, cy + bh / 2)
                val o = Acit.stroke(Acit.TEXT_DIM, u * 0.25f)
                c.drawRect(b, o); c.drawRect(b.right, cy - bh * 0.22f, b.right + u * 0.45f, cy + bh * 0.22f, Acit.fill(Acit.TEXT_DIM))
                val lv = RectF(b.left + u * 0.4f, b.top + u * 0.4f, b.left + u * 0.4f + (bw - u * 0.8f) * battery / 100f, b.bottom - u * 0.4f)
                c.drawRect(lv, Acit.fill(if (battery <= 15 && !charging) Acit.TEXT_BAD else if (charging) Acit.TEXT_GOOD else Acit.TEXT_DIM))
                x = b.right + 1.6f * u
                val bt = "$battery%" + (if (charging) " charging" else "") + if (batteryC.isNaN()) "" else String.format(Locale.US, "  %.0f°C", batteryC)
                smallL.color = if (!batteryC.isNaN() && batteryC >= 45) Acit.ORANGE else Acit.TEXT_DIM
                c.drawText(bt, x, Acit.mid(smallL, cy), smallL)
            }
            val r = Acit.text(Acit.TEXT_DIM, smallL.textSize, Acit.bodyFace()).apply { textAlign = Paint.Align.RIGHT }
            var rx = strip.right - 2.2f * u
            val ses = if (preview) "COMPANION PREVIEW" else "Playing " + session()
            c.drawText(ses, rx, Acit.mid(r, cy), r)
            rx -= r.measureText(ses) + 3 * u
            val live = status.hasFrameSample
            r.typeface = Acit.titleFace(); r.color = if (live) fpsColor(fps) else Acit.TEXT_OFF
            c.drawText(if (live) String.format(Locale.US, "%.0f FPS", fps) else "-- FPS", rx, Acit.mid(r, cy), r)
            smallL.color = Acit.TEXT_DIM
        }

        /* ---- touch ------------------------------------------------------------- */

        override fun onTouchEvent(e: MotionEvent): Boolean {
            val action = e.actionMasked
            if (action == MotionEvent.ACTION_CANCEL) { releaseGame(); cancelPress(); return true }
            if (action == MotionEvent.ACTION_DOWN) releaseGame()   /* no finger was down: nothing can be held */
            /* The gameplay buttons: each finger on its own, held until it lifts, even on a dimmed page. */
            if (action == MotionEvent.ACTION_DOWN || action == MotionEvent.ACTION_POINTER_DOWN) {
                val index = e.actionIndex; val g = gameAt(e.getX(index), e.getY(index))
                if (g >= 0) { gameDown(g, e.getPointerId(index)); return true }
                /* a second finger beside a press cancels it, as before */
                if (action == MotionEvent.ACTION_POINTER_DOWN && pointerId >= 0) { cancelPress(); return true }
                cancelPress()
                pointerId = e.getPointerId(index); lastTouch = SystemClock.uptimeMillis()
                waking = dim > 0.05f
                if (waking) { fade(0f); return true }
                pressed = hit(e.getX(index), e.getY(index))
                if (pressed >= ACTION && pressed < ACTION + ACTIONS.size) { hotAction = pressed - ACTION; hotUntil = Long.MAX_VALUE }
                if (pressed >= DIRECTION && pressed < DIRECTION + 8) hotSlot = pressed - DIRECTION
                invalidate(); return true
            }
            if ((action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_POINTER_UP) && gameUp(e.getPointerId(e.actionIndex))) return true
            if (pointerId < 0) return true
            val pointer = e.findPointerIndex(pointerId)
            if (pointer < 0) { cancelPress(); return true }
            /* the press's own finger lifting, also while another holds a gameplay button */
            val lifted = action == MotionEvent.ACTION_UP ||
                action == MotionEvent.ACTION_POINTER_UP && e.getPointerId(e.actionIndex) == pointerId
            if (action == MotionEvent.ACTION_POINTER_UP && !lifted) return true
            if (waking) { if (lifted) cancelPress(); return true }
            lastTouch = SystemClock.uptimeMillis()
            val over = pressed != NONE && pressed == hit(e.getX(pointer), e.getY(pointer))
            if (action == MotionEvent.ACTION_MOVE) {
                if (pressed >= ACTION && pressed < ACTION + ACTIONS.size) hotAction = if (over) pressed - ACTION else -1
                if (pressed >= DIRECTION && pressed < DIRECTION + 8) hotSlot = if (over) pressed - DIRECTION else -1
            }
            if (lifted) {
                if (over) activate(pressed) else hotAction = -1
                hotSlot = -1; pointerId = -1; pressed = NONE; performClick()
            }
            invalidate()
            return true
        }

        private fun gameAt(x: Float, y: Float): Int {
            if (tab != T_QUICK) return -1
            for (i in 0 until GAME_N) if (gameRect[i]?.contains(x, y) == true) return i
            return -1
        }

        private fun gameHold(g: Int, down: Boolean) {
            if (preview) return
            try {
                val r = NativeBridge.hold(GAME_MASK[g], down)
                /* A hold is refused for the host Settings or a movie only, never for the controller. */
                if (down && r == NativeBridge.CONTEXT) {
                    inputHint = if ((status.flags and NativeBridge.FLAG_HOST_MODAL) != 0) "Close Settings, then try again" else "Available after the movie"
                    hotUntil = SystemClock.uptimeMillis() + 2400; announceForAccessibility(inputHint)
                } else if (down && r != NativeBridge.OK) feedback(r, "")
            } catch (_: UnsatisfiedLinkError) { if (down) feedback(NativeBridge.NOT_READY, "") }
        }

        private fun gameDown(g: Int, pid: Int) {
            lastTouch = SystemClock.uptimeMillis()
            if (dim > 0) fade(0f)
            if (gamePointer[g] >= 0) return   /* another finger has it */
            gamePointer[g] = pid
            gameHold(g, true)
            performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
            invalidate()
        }

        /** The gameplay button this finger held, let go; false if it held none. */
        private fun gameUp(pid: Int): Boolean {
            for (g in 0 until GAME_N) if (gamePointer[g] == pid) {
                gamePointer[g] = -1; gameHold(g, false); lastTouch = SystemClock.uptimeMillis(); invalidate()
                return true
            }
            return false
        }

        private fun releaseGame() {
            for (g in 0 until GAME_N) if (gamePointer[g] >= 0) { gamePointer[g] = -1; gameHold(g, false); invalidate() }
        }

        override fun performClick(): Boolean { super.performClick(); return true }

        private fun hit(x: Float, y: Float): Int {
            for (i in TABS.indices) if (tabRect[i]?.contains(x, y) == true) return TAB + i
            when (tab) {
                T_ACTIONS -> for (i in ACTIONS.indices) if (actRect[i]?.contains(x, y) == true) return ACTION + i
                T_MAP -> if (mapView.contains(x, y)) return MAP_VIEW
                T_QUICK -> {
                    val g = gameAt(x, y)
                    if (g >= 0) return GAME + g
                    if (pageLeft.contains(x, y)) return PAGE_LEFT
                    if (pageRight.contains(x, y)) return PAGE_RIGHT
                    val sector = CompanionRadial.direction(x - wheelBounds.centerX(), y - wheelBounds.centerY(), ringR * 0.43f, ringR * 1.06f)
                    if (sector >= 0) return DIRECTION + sector
                }
            }
            return NONE
        }

        private fun cancelPress() {
            waking = false; pointerId = -1; pressed = NONE; hotSlot = -1; hotAction = -1
            invalidate()
        }

        private fun feedback(result: Int, accepted: String) {
            inputHint = when (result) {
                NativeBridge.OK -> accepted
                NativeBridge.BUSY -> "Finish the current input first"
                NativeBridge.CONTEXT -> when {
                    (status.flags and NativeBridge.FLAG_PHYSICAL_INPUT) != 0 -> "Release the controller, then try again"
                    (status.flags and NativeBridge.FLAG_HOST_MODAL) != 0 -> "Close Settings, then try again"
                    (status.flags and NativeBridge.FLAG_MOVIE) != 0 -> "Available after the movie"
                    tab == T_QUICK -> "Available during Ratchet gameplay"
                    else -> "Finish the game menu, then try again"
                }
                NativeBridge.STALLED -> "Waiting for the game to respond"
                else -> "Waiting for gameplay"
            }
            hotUntil = SystemClock.uptimeMillis() + 2400
            if (inputHint.isNotEmpty()) announceForAccessibility(inputHint)
            invalidate()
        }

        private fun activate(target: Int) {
            lastTouch = SystemClock.uptimeMillis()
            if (dim > 0.05f) { fade(0f); return }
            if (target >= TAB && target < TAB + TABS.size) {
                if (accessibilityFocus >= ACTION) { virtualEvent(accessibilityFocus, AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUS_CLEARED); accessibilityFocus = NONE }
                hoveredNode = NONE
                releaseGame(); cancelPress(); tab = target - TAB; telemetry.setStatusVisible(tab == T_STATUS); chrome = null; invalidate()
                removeCallbacks(mapTick); if (tab == T_MAP) post(mapTick)
                sendAccessibilityEvent(AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED); return
            }
            if (target >= ACTION && target < ACTION + ACTIONS.size) {
                val i = target - ACTION; hotAction = i; hotUntil = SystemClock.uptimeMillis() + 300
                if (!preview) try {
                    if (ACTION_MASK[i] != 0) feedback(NativeBridge.press(ACTION_MASK[i], 6), "Input sent")
                    else { NativeBridge.openMenu(); feedback(NativeBridge.OK, "Settings requested") }
                } catch (_: UnsatisfiedLinkError) { feedback(NativeBridge.NOT_READY, "") }
            } else if (target >= DIRECTION && target < DIRECTION + 8) {
                val weapon = ringWeapon(target - DIRECTION)
                if (weapon < 0) feedback(NativeBridge.OK, "This slot is empty")
                else if (!preview) try { feedback(NativeBridge.equip(weapon), WeaponIcons.name(weapon)) }
                    catch (_: UnsatisfiedLinkError) { feedback(NativeBridge.NOT_READY, "") }
            } else if (target >= GAME && target < GAME + GAME_N) {
                /* from accessibility: a tap (the native side keeps it down for a few flips) */
                val g = target - GAME
                if (gamePointer[g] < 0) { gameHold(g, true); gameHold(g, false) }
            } else if (target == MAP_VIEW) {
                mapFull = !mapFull
            } else if (target == PAGE_LEFT || target == PAGE_RIGHT) {
                ringPage = (ringPage + (if (target == PAGE_LEFT) RINGS - 1 else 1)) % RINGS
            }
            performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY); invalidate()
        }

        private fun nodeBounds(id: Int): RectF? {
            if (id >= TAB && id < TAB + TABS.size) return tabRect[id - TAB]
            if (tab == T_ACTIONS && id >= ACTION && id < ACTION + ACTIONS.size) return actRect[id - ACTION]
            if (tab == T_MAP && id == MAP_VIEW) return mapView
            if (tab == T_QUICK) {
                if (id >= GAME && id < GAME + GAME_N) return gameRect[id - GAME]
                if (id == PAGE_LEFT) return pageLeft
                if (id == PAGE_RIGHT) return pageRight
                if (id >= DIRECTION && id < DIRECTION + 8) {
                    val i = id - DIRECTION
                    val r = max(slotR, min(Acit.dp(context, 24f), ringR * 0.26f))
                    return RectF(slot[i][0] - r, slot[i][1] - r, slot[i][0] + r, slot[i][1] + r)
                }
            }
            return if (id == 500 && tab >= T_STATUS) body else null
        }

        private fun nodeLabel(id: Int): String {
            if (id >= TAB && id < TAB + TABS.size) return TABS[id - TAB] + " page"
            if (id >= ACTION && id < ACTION + ACTIONS.size) return ACTIONS[id - ACTION][0] + ". " + ACTIONS[id - ACTION][1]
            if (id >= DIRECTION && id < DIRECTION + 8) {
                val weapon = ringWeapon(id - DIRECTION)
                return if (weapon >= 0) "Equip " + WeaponIcons.name(weapon) else "Empty slot, " + DIRECTIONS[id - DIRECTION]
            }
            if (id >= GAME && id < GAME + GAME_N) return GAME_SPOKEN[id - GAME]
            if (id == PAGE_LEFT) return "Previous quick select ring"
            if (id == PAGE_RIGHT) return "Next quick select ring"
            if (id == MAP_VIEW) return if (mapFull) "Whole level map. Activate for the area around you." else "Map around you. Activate for the whole level."
            if (id == 500 && tab == T_STATUS) return when {
                preview -> "Performance preview. Live readings appear during gameplay."
                status.hasFrameSample -> String.format(Locale.US, "Sampled game frame rate %.0f FPS. %s", fps,
                    if (status.processPct.isFinite()) String.format(Locale.US, "Process CPU %.0f percent of one core. Thermal state %s.", status.processPct, status.thermalName()) else "CPU readings unavailable.")
                else -> "Waiting for gameplay performance readings."
            }
            if (id == 500) return DateFormat.getDateTimeInstance().format(Date()) + ". Session " + session()
            return ""
        }

        private fun virtualEvent(id: Int, type: Int) {
            val parent = parent
            if (id == NONE || parent == null) return
            @Suppress("DEPRECATION")
            val event = AccessibilityEvent.obtain(type)
            event.setSource(this, id); event.className = "android.widget.Button"
            event.packageName = context.packageName; event.contentDescription = nodeLabel(id)
            parent.requestSendAccessibilityEvent(this, event)
        }

        private val nodes = object : AccessibilityNodeProvider() {
            @Suppress("DEPRECATION")
            override fun createAccessibilityNodeInfo(id: Int): AccessibilityNodeInfo? {
                val page = this@Page
                if (id == NO_ID) {
                    val host = AccessibilityNodeInfo.obtain(page)
                    page.onInitializeAccessibilityNodeInfo(host)
                    host.className = "android.view.ViewGroup"
                    host.contentDescription = if (preview) "Companion preview. No game input." else "Dual-screen companion"
                    for (i in TABS.indices) host.addChild(page, TAB + i)
                    when (tab) {
                        T_QUICK -> {
                            for (i in 0 until 8) host.addChild(page, DIRECTION + i)
                            host.addChild(page, PAGE_LEFT); host.addChild(page, PAGE_RIGHT)
                            for (i in 0 until GAME_N) host.addChild(page, GAME + i)
                        }
                        T_MAP -> host.addChild(page, MAP_VIEW)
                        T_ACTIONS -> for (i in ACTIONS.indices) host.addChild(page, ACTION + i)
                        else -> host.addChild(page, 500)
                    }
                    return host
                }
                val bounds = nodeBounds(id) ?: return null
                val node = AccessibilityNodeInfo.obtain()
                node.setSource(page, id); node.setParent(page)
                node.className = if (id == 500) "android.widget.TextView" else "android.widget.Button"
                node.packageName = context.packageName; node.contentDescription = nodeLabel(id)
                node.isEnabled = true; node.isVisibleToUser = isShown; node.isFocusable = true
                node.isSelected = id >= TAB && id < TAB + TABS.size && id - TAB == tab
                node.isAccessibilityFocused = accessibilityFocus == id
                node.addAction(if (accessibilityFocus == id) AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS else AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS)
                if (id != 500) { node.isClickable = true; node.addAction(AccessibilityNodeInfo.ACTION_CLICK) }
                val rect = Rect(); bounds.roundOut(rect); node.setBoundsInParent(rect)
                val location = IntArray(2); getLocationOnScreen(location); rect.offset(location[0], location[1]); node.setBoundsInScreen(rect)
                return node
            }

            override fun findFocus(focus: Int): AccessibilityNodeInfo? =
                if (accessibilityFocus == NONE) null else createAccessibilityNodeInfo(accessibilityFocus)

            override fun performAction(id: Int, action: Int, arguments: Bundle?): Boolean {
                if (nodeBounds(id) == null) return false
                if (action == AccessibilityNodeInfo.ACTION_CLICK && id != 500) {
                    activate(id); virtualEvent(id, AccessibilityEvent.TYPE_VIEW_CLICKED); return true
                }
                if (action == AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS) {
                    if (accessibilityFocus != NONE) virtualEvent(accessibilityFocus, AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUS_CLEARED)
                    accessibilityFocus = id; virtualEvent(id, AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUSED); invalidate(); return true
                }
                if (action == AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS && accessibilityFocus == id) {
                    accessibilityFocus = NONE; virtualEvent(id, AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUS_CLEARED); invalidate(); return true
                }
                return false
            }
        }

        override fun getAccessibilityNodeProvider(): AccessibilityNodeProvider = nodes

        override fun onHoverEvent(event: MotionEvent): Boolean {
            if (accessibility == null || !accessibility.isTouchExplorationEnabled) return super.onHoverEvent(event)
            val target = if (event.actionMasked == MotionEvent.ACTION_HOVER_EXIT) NONE else hit(event.x, event.y)
            if (target != hoveredNode) {
                virtualEvent(hoveredNode, AccessibilityEvent.TYPE_VIEW_HOVER_EXIT); hoveredNode = target
                virtualEvent(hoveredNode, AccessibilityEvent.TYPE_VIEW_HOVER_ENTER)
            }
            return target != NONE || super.onHoverEvent(event)
        }

        override fun onAttachedToWindow() {
            super.onAttachedToWindow()
            attached = true
            loadArt(); telemetry.setStatusVisible(tab == T_STATUS); telemetry.start()
            if (tab == T_MAP) post(mapTick)
            removeCallbacks(tick); post(tick)
        }

        override fun onDetachedFromWindow() {
            releaseGame()
            attached = false
            ArtLoader.cancel(this)
            telemetry.stop()
            super.onDetachedFromWindow()
            removeCallbacks(tick); removeCallbacks(fader); removeCallbacks(mapTick)
            chrome = null
        }

        override fun onWindowFocusChanged(focused: Boolean) {
            super.onWindowFocusChanged(focused)
            if (!focused) cancelPress()
        }

        companion object {
            private val TABS = arrayOf("SELECT", "MAP", "ACTIONS", "STATUS", "CLOCK")
            private const val T_QUICK = 0; private const val T_MAP = 1; private const val T_ACTIONS = 2
            private const val T_STATUS = 3; private const val T_CLOCK = 4
            private val ACTIONS = arrayOf(arrayOf("MAP", "The map"), arrayOf("PAUSE", "The pause menu"), arrayOf("CONFIRM", "Cross"),
                arrayOf("BACK", "Circle"), arrayOf("PREVIOUS", "L1"), arrayOf("NEXT", "R1"),
                arrayOf("GRAPHICS", "The game's Settings menu: resolution, filtering, controls"))
            /* mask 0: not a pad button -- GRAPHICS opens the in-game Settings menu */
            private val ACTION_MASK = intArrayOf(NativeBridge.SELECT, NativeBridge.START, NativeBridge.CROSS,
                NativeBridge.CIRCLE, NativeBridge.L1, NativeBridge.R1, 0)
            private val ACTION_GLYPH = intArrayOf(GlyphCore.SELECT, GlyphCore.START, GlyphCore.CROSS,
                GlyphCore.CIRCLE, GlyphCore.L1, GlyphCore.R1, 0)
            private const val NONE = -1; private const val TAB = 100; private const val ACTION = 200; private const val DIRECTION = 300
            private const val PAGE_LEFT = 400; private const val PAGE_RIGHT = 401; private const val MAP_VIEW = 402
            private const val RINGS = NativeBridge.QUICK_SLOT_COUNT / 8
            private val DIRECTIONS = arrayOf("up", "upper right", "right", "lower right", "down", "lower left", "left", "upper left")
            /* The quick select page's gameplay buttons, held while a finger is down and pressed along
             * with the controller (NativeBridge.hold): the d-pad in the corners, turned an eighth
             * (up top left, right top right, down bottom right, left bottom left), and the wrench
             * throw (the game's R2) below the ring. */
            private const val GAME = 600; private const val GAME_N = 5; private const val G_WRENCH = 4
            private val GAME_MASK = intArrayOf(NativeBridge.UP, NativeBridge.RIGHT, NativeBridge.DOWN, NativeBridge.LEFT, NativeBridge.R2)
            private val GAME_LABEL = arrayOf("UP", "RIGHT", "DOWN", "LEFT", "WRENCH THROW")
            private val GAME_SPOKEN = arrayOf("D-pad up", "D-pad right", "D-pad down", "D-pad left", "Wrench throw, R2")
            /* The game's ring (pausemenu.swf): quick_hex tiles, a radial navy fill;
             * the chosen one gets an orange glow and an orange icon (iconOrangeTransform). */
            private const val HEX_INNER = 0x803E5097.toInt(); private const val HEX_OUTER = 0xFF1B2032.toInt(); private const val QS_ORANGE = 0xFFE08E16.toInt()
            val glyphCodes = intArrayOf(GlyphCore.SELECT, GlyphCore.START, GlyphCore.CROSS, GlyphCore.CIRCLE, GlyphCore.L1, GlyphCore.R1, GlyphCore.R2)
            private const val MAP_RADIUS = 45f   /* world units from the player to the view's edge */

            private fun heroBits(v: LongArray, k: Int) = java.lang.Float.intBitsToFloat(v[NativeBridge.HERO + k].toInt())
        }
    }
}
