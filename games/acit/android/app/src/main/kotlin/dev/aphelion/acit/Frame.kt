package dev.aphelion.acit

import android.animation.ValueAnimator
import android.app.ActivityManager
import android.content.Context
import android.graphics.Bitmap
import android.hardware.display.DisplayManager
import android.text.TextUtils
import android.view.Display
import android.view.Gravity
import android.view.InputDevice
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import java.text.DateFormat
import java.util.Date
import java.util.Locale
import kotlin.math.max
import kotlin.math.min

/* What every screen is made of (Look and Kit draw it): a title with Back, a list, and what goes with
 * it beside or under it; dialogs; the hints along the bottom while keys or a controller are in use. */

internal val DIM = Look.MIST

/** What the player pressed last: the hints name those buttons, and a finger needs none. */
internal enum class Input { TOUCH, KEYS, PAD }

internal fun Context.dp(v: Float) = Look.dp(this, v).toInt()

internal fun Context.text(s: String?, size: Float = Look.BODY, color: Int = Look.CREAM, face: Look.Face = Look.Face.BODY): TextView =
    Look.text(this, s, size, color, face)

/** Room under a heading or between blocks. */
internal fun Context.below(v: Float, w: Int = ViewGroup.LayoutParams.MATCH_PARENT) =
    LinearLayout.LayoutParams(w, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = dp(v) }

/**
 * One line of a list: a name, what it is under it, a value at the right (under them when space is
 * tight). Plain words on the background; the focused one has a plate. [accent] makes it the
 * screen's one amber button.
 */
internal open class Item(c: Context, label: String, sub: String?, @JvmField var action: Runnable?) : LinearLayout(c) {
    private val name = c.text(label, Look.ROW, face = Look.Face.ROW)
    private val about = c.text(sub, Look.SMALL, Look.MIST)
    private val shown = c.text("", Look.BODY, Look.CREAM)
    private val words = LinearLayout(c).apply { orientation = VERTICAL; addView(name); addView(about, c.below(3f)) }

    var label: String get() = name.text.toString(); set(v) { name.text = v }
    var sub: String? get() = about.text.toString(); set(v) { about.text = v.orEmpty(); about.visibility = if (v.isNullOrEmpty()) GONE else VISIBLE }
    var value: String? = null
        set(v) { field = v; shown.text = v.orEmpty(); shown.visibility = if (v == null) GONE else VISIBLE; arrange() }
    /** The next thing to do; one on a screen at most. */
    var accent = false
        set(v) {
            field = v
            background = if (v) Plate(context, Look.AMBER, Look.AMBER, 26f) else Plate(context, 0, Look.TEAL, 12f)
            name.setTextColor(if (v) Look.NIGHT else Look.CREAM); about.setTextColor(if (v) Look.NIGHT else Look.MIST)
            val m = layoutParams as? MarginLayoutParams
            if (v && m != null) m.leftMargin = context.dp(14f)
        }
    /** Where this one is on: the section or choice in use. */
    var chosen = false
        set(v) { field = v; if (!accent) background = Plate(context, if (v) Look.SHELF else 0, Look.TEAL, 12f) }
    @JvmField var longAction: Runnable? = null
    /** Its stable id for UI tests, from the label unless set. */
    var testId: String? = null

    init {
        val x = context.dp(20f); val y = context.dp(16f)
        setPadding(x, y, x, y)
        minimumHeight = context.dp(48f + 2 * Plate.INSET)
        gravity = Gravity.CENTER_VERTICAL
        addView(words); addView(shown)
        this.sub = sub; value = null; accent = false
        isFocusable = true; isClickable = true; defaultFocusHighlightEnabled = false   /* the ring shows focus */
        setOnClickListener { action?.run() }
        setOnLongClickListener { val l = longAction; if (l == null) false else { l.run(); true } }
        accessibilityDelegate = object : View.AccessibilityDelegate() {
            override fun onInitializeAccessibilityNodeInfo(host: View, info: android.view.accessibility.AccessibilityNodeInfo) {
                super.onInitializeAccessibilityNodeInfo(host, info)
                info.className = android.widget.Button::class.java.name
                info.contentDescription = Named.describe(label, this@Item.sub, if (android.os.Build.VERSION.SDK_INT >= 30) null else value)
                if (android.os.Build.VERSION.SDK_INT >= 30) info.stateDescription = value
                info.viewIdResourceName = context.packageName + ":id/" + (testId ?: Named.id(label))
            }
        }
    }

    private fun arrange() {
        val tight = tight(context)
        orientation = if (tight) VERTICAL else HORIZONTAL
        words.layoutParams = if (tight) LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT) else LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f)
        shown.layoutParams = LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT).apply { if (tight) topMargin = context.dp(4f) else leftMargin = context.dp(20f) }
        shown.gravity = if (tight) Gravity.START else Gravity.END
        if (!tight) shown.maxWidth = context.dp(220f)
    }

    override fun setEnabled(e: Boolean) { super.setEnabled(e); isClickable = e; isFocusable = e; name.setTextColor(if (e) Look.CREAM else Look.MIST) }
}

internal fun LauncherActivity.button(label: String, sub: String?, r: Runnable?): Item =
    Item(this, label, sub, r).apply { layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT) }

internal fun LauncherActivity.fontScale() = max(1f, resources.configuration.fontScale)
internal fun LauncherActivity.glyph(cp: Int): Bitmap? = Glyphs.get(store.glyphs(), cp)

/** Room for the list and what goes with it side by side. */
internal fun LauncherActivity.wide() = usableWidthDp() / fontScale() >= 700

/** What a list is laid out by: side by side or not, values beside their names or under them, short titles on a low screen. */
internal fun LauncherActivity.shape(): Int = (if (wide()) 1 else 0) + (if (tight(this)) 2 else 0) + (if (resources.configuration.screenHeightDp < 480) 4 else 0)

/** Too narrow for a value beside its name. */
internal fun tight(c: Context) = c.resources.configuration.let { it.screenWidthDp / it.fontScale < 480 }

/** The width the launcher has, in dp, inside the cutout and corner padding. */
internal fun LauncherActivity.usableWidthDp(): Float =
    (if (root.width > 0) root.width - root.paddingLeft - root.paddingRight else resources.displayMetrics.widthPixels) / resources.displayMetrics.density

/**
 * A screen: the title with Back, then its list and what goes with it, side by side when [wide], else
 * the list first. A new screen fades in; the same one built again (a setting changed) keeps
 * the focused row. Returns { what goes with the list, the list }.
 */
internal fun LauncherActivity.screen(subtitle: String?, title: String, onBack: Runnable?): Array<LinearLayout> {
    val same = openScreen(title + "\n" + subtitle, onBack)
    val wide = wide()
    val page = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    val side = max(4f, (usableWidthDp() - 1120) / 2)

    val head = LinearLayout(this).apply { gravity = Gravity.CENTER_VERTICAL; setPadding(dp(side), dp(10f), dp(side + 20), 0) }
    if (onBack != null) {
        val b = PillButton(this, "Back", PillButton.Kind.QUIET) { back?.run() }
        b.isFocusable = false   /* keys and controllers have their own Back; the D-pad stays in the list */
        head.addView(b)
    } else head.setPadding(dp(side + 20), dp(16f), dp(side + 20), 0)
    val names = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    names.addView(text(title, if (resources.configuration.screenHeightDp < 480) 32f else Look.TITLE, face = Look.Face.TITLE))
    if (!subtitle.isNullOrEmpty()) names.addView(text(subtitle, Look.SMALL, Look.MIST), below(2f))
    head.addView(names, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply { leftMargin = dp(if (onBack != null) 6f else 0f) })
    page.addView(head)

    fun scroller(v: View) = ScrollView(this).apply {
        isVerticalScrollBarEnabled = false; isFocusable = false; isVerticalFadingEdgeEnabled = true; setFadingEdgeLength(dp(16f)); clipToPadding = false
        addView(v)
    }
    val col = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(0, dp(4f), 0, dp(16f)) }
    val info = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(dp(20f), dp(8f), dp(20f), dp(16f)) }
    val rest = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f).apply { topMargin = dp(4f); leftMargin = dp(side); rightMargin = dp(side) }
    if (wide) page.addView(LinearLayout(this).apply {
        addView(scroller(col), LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1.15f))
        addView(scroller(info), LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 0.85f).apply { leftMargin = dp(12f) })
    }, rest) else page.addView(scroller(LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; addView(col); addView(info) }), rest)
    column = col
    show(page, onBack != null, same)
    return arrayOf(info, col)
}

/** Clears what the last screen left; true when this is the same one built again. */
internal fun LauncherActivity.openScreen(key: String, onBack: Runnable?): Boolean {
    val same = key == screenKey && column != null
    keepFocus = -1
    if (same) column?.let { col -> val f = currentFocus; for (i in 0 until col.childCount) if (f != null && col.getChildAt(i) === f) keepFocus = i }
    screenKey = key
    modal = null
    back = onBack; prevTab = null; nextTab = null; tester = null; padScreen = null; displayScreen = null
    root.removeAllViews()
    redraw = null; builtWide = wide(); builtShape = shape(); atHome = false
    working = null; window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    column = null
    return same
}

/** Puts [page] on the screen with the hints under it. */
internal fun LauncherActivity.show(page: View, canBack: Boolean, same: Boolean) {
    val all = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    all.addView(page, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
    val bar = text("", Look.SMALL, Look.MIST).apply { setPadding(dp(24f), dp(6f), dp(24f), dp(10f)); importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO }
    all.addView(bar)
    hintBar = bar; hintBack = canBack
    showHints()
    root.addView(all)
    if (!same && ValueAnimator.areAnimatorsEnabled()) { all.alpha = 0f; all.animate().alpha(1f).setDuration(120).start() }
}

/** What the buttons do here, by their names on the keyboard or controller used last. */
internal fun LauncherActivity.showHints() {
    val bar = hintBar ?: return
    val keys = lastInput
    bar.visibility = if (keys == Input.TOUCH) View.GONE else View.VISIBLE
    bar.text = hints(keys, padIsSony, hintBack, atHome, prevTab != null)
}

internal fun hints(by: Input, sony: Boolean, canBack: Boolean, home: Boolean, tabs: Boolean): String {
    val pad = by == Input.PAD
    val out = ArrayList<String>()
    out.add((if (!pad) "Enter" else if (sony) "Cross" else "A") + "  Select")
    if (canBack) out.add((if (!pad) "Esc" else if (sony) "Circle" else "B") + "  Back")
    if (tabs && pad) out.add((if (sony) "L1 / R1" else "LB / RB") + "  Section")
    if (home && pad) out.add((if (sony) "Options" else "Start") + "  Play")
    return out.joinToString("      ")
}

/** Remembers what is being used, for the hints. */
internal fun LauncherActivity.used(e: KeyEvent) {
    val pad = KeyEvent.isGamepadButton(e.keyCode) || (e.source and InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD
    val sony = pad && e.device?.vendorId == 0x054c
    val now = if (pad) Input.PAD else Input.KEYS
    if (now != lastInput || sony != padIsSony) { lastInput = now; padIsSony = sony; showHints() }
}

internal fun LauncherActivity.version(): String = try { packageManager.getPackageInfo(packageName, 0).versionName ?: "?" } catch (_: Exception) { "?" }

/** A fact: its name, and what it is under it. Returns the text that says it. */
internal fun LauncherActivity.infoLine(info: LinearLayout, label: String, value: String?, color: Int = Look.CREAM): TextView {
    if (label.isNotEmpty()) info.addView(text(label, Look.ROW, face = Look.Face.ROW), below(if (info.childCount == 0) 0f else 20f))
    val v = text(value, if (color == Look.MIST) Look.SMALL else Look.BODY, color)
    info.addView(v, below(4f))
    return v
}

/** Names the lines under it. */
internal fun LauncherActivity.heading(col: LinearLayout, s: String) {
    col.addView(text(s, Look.BODY, Look.MIST), below(if (col.childCount == 0) 4f else 24f).apply { leftMargin = dp(20f); bottomMargin = dp(2f) })
}

/** Focus the first row of [col], or after a rebuild of the same screen, the row that had it. */
internal fun LauncherActivity.focusFirst(col: LinearLayout) {
    if (col === column && keepFocus >= 0 && keepFocus < col.childCount && col.getChildAt(keepFocus).isFocusable) {
        col.getChildAt(keepFocus).requestFocus(); keepFocus = -1; return
    }
    val all = (0 until col.childCount).map { col.getChildAt(it) }.filter { it.isFocusable }
    (all.firstOrNull { (it as? Item)?.accent == true } ?: all.firstOrNull())?.requestFocus()
}

internal fun LauncherActivity.gone() = isFinishing || isDestroyed

internal fun LauncherActivity.canChangeGameFiles(): Boolean {
    val manager = getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager?
    if (manager?.runningAppProcesses?.any { it.processName == "$packageName:game" } != true) return true
    toast("The game is still running", "Quit it first, then try again.")
    return false
}

/** A message; nothing once the launcher is closing (a worker thread may finish after it). */
internal fun LauncherActivity.toast(title: String, msg: String?) = dialog(title, msg, arrayOf("OK"), arrayOf(null))

/**
 * A message over the screen: a title, a short text, and buttons, or with more than three choices a
 * list to pick from. Focus stays in it, Back closes it. [focus]: the choice to start on (a
 * setting's list opens on its value); the first button is the one to press next.
 */
internal fun LauncherActivity.dialog(title: String, msg: String?, labels: Array<String>, actions: Array<Runnable?>, focus: Int = -1) {
    if (gone()) return
    closeDialog()
    (root.getChildAt(0) as? ViewGroup)?.descendantFocusability = ViewGroup.FOCUS_BLOCK_DESCENDANTS
    modalBack = back; modalPrev = prevTab; modalNext = nextTab
    prevTab = null; nextTab = null
    back = Runnable { closeDialog() }

    val shade = FrameLayout(this).apply { setBackgroundColor(0xCC081A20.toInt()); isClickable = true }   /* nothing under it takes a tap */
    val box = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        background = android.graphics.drawable.GradientDrawable().apply { setColor(Look.SHELF); cornerRadius = Look.dp(this@dialog, 24f) }
        setPadding(dp(14f), dp(24f), dp(14f), dp(12f))
    }
    val inner = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    inner.addView(text(title, 28f, face = Look.Face.TITLE), below(0f).apply { leftMargin = dp(12f); rightMargin = dp(12f) })
    if (!msg.isNullOrEmpty()) inner.addView(text(msg), below(10f).apply { leftMargin = dp(12f); rightMargin = dp(12f); bottomMargin = dp(12f) })
    val list = labels.size > 3 || focus >= 0
    var first: View? = null
    val flow = if (list) null else Flow(this)
    for (i in labels.indices) {
        val run = Runnable { closeDialog(); actions[i]?.run() }
        val b: View = if (list) button(labels[i], null, run).apply { if (i == focus) { chosen = true; value = "In use" }; testId = "dialog_" + Named.id(labels[i]) }
            else PillButton(this, labels[i], if (i == 0 && labels.size > 1) PillButton.Kind.NEXT else PillButton.Kind.QUIET, "dialog_") { run.run() }
        if (first == null || i == focus) first = b
        if (flow != null) flow.addView(b) else inner.addView(b)
    }
    if (flow != null) inner.addView(flow)
    box.addView(ScrollView(this).apply { isVerticalScrollBarEnabled = false; isFocusable = false; addView(inner) })
    val lp = FrameLayout.LayoutParams(min(dp(560f), (usableWidthDp() * 0.94f * resources.displayMetrics.density).toInt()), ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.CENTER)
    lp.topMargin = dp(16f); lp.bottomMargin = dp(16f)
    shade.addView(box, lp)
    modal = shade
    root.addView(shade)
    if (ValueAnimator.areAnimatorsEnabled()) { shade.alpha = 0f; shade.animate().alpha(1f).setDuration(120).start() }
    first?.requestFocus()
}

internal fun LauncherActivity.closeDialog() {
    val m = modal ?: return
    root.removeView(m)
    modal = null
    back = modalBack; prevTab = modalPrev; nextTab = modalNext
    (root.getChildAt(0) as? ViewGroup)?.descendantFocusability = ViewGroup.FOCUS_AFTER_DESCENDANTS
    if (currentFocus == null) column?.let { focusFirst(it) }
}

internal fun LauncherActivity.secondDisplay(): Boolean {
    val dm = getSystemService(Context.DISPLAY_SERVICE) as DisplayManager? ?: return false
    return dm.displays.any { it.displayId != Display.DEFAULT_DISPLAY }
}

/** One line that names a long path or file without wrapping. */
internal fun TextView.oneLine() = apply { isSingleLine = true; ellipsize = TextUtils.TruncateAt.MIDDLE }

/** "just now", "12 min ago", "3 h ago", "yesterday", else the date. */
internal fun ago(t: Long): String {
    val s = (System.currentTimeMillis() - t) / 1000
    return when {
        s < 90 -> "just now"
        s < 3600 -> "${s / 60} min ago"
        s < 86400 -> "${s / 3600} h ago"
        s < 2 * 86400 -> "yesterday"
        else -> DateFormat.getDateInstance(DateFormat.MEDIUM).format(Date(t))
    }
}
internal fun mins(ms: Long): String {
    val m = (ms + 30000) / 60000
    return if (m < 1) "less than a minute" else if (m == 1L) "1 minute" else if (m < 90) "$m minutes" else String.format(Locale.US, "%.1f hours", m / 60f)
}
