package dev.aphelion.acit

import android.app.ActivityManager
import android.hardware.display.DisplayManager
import android.provider.Settings
import android.view.Display
import android.view.KeyEvent
import android.view.View
import android.widget.LinearLayout
import java.io.File
import kotlin.math.max
import dev.aphelion.acit.LauncherActivity.Def

/* The settings the game reads while it runs. They move into the game's own menu; this file, ControlsScreen.kt
 * and the "Game settings" row go when that has landed. Values stay in settings.txt either way. */


internal fun LauncherActivity.presetName(): String {
    val cur = store.settings()
    for (p in PRESETS) {
        var all = true
        var i = 2
        while (i < p.size && all) {
            val k = p[i].substring(0, p[i].indexOf('=')); val v = p[i].substring(p[i].indexOf('=') + 1)
            val have = cur[k] ?: def(k)?.def
            all = v == have || !reads(store.game, k)
            i++
        }
        if (all) return p[0]
    }
    return "Custom"
}

/** The place in [PRESETS] for this phone: what the game picked at its first start, when it also asked the
 *  graphics chip (engine boot/suits.rs), and before that what the memory and the cores say. */
internal fun LauncherActivity.recommendedPreset(): Int {
    picked(try { File(store.settingsFile().parentFile, "suits.txt").readText() } catch (_: Exception) { "" })?.let { return it }
    val mi = ActivityManager.MemoryInfo()
    (getSystemService(android.content.Context.ACTIVITY_SERVICE) as ActivityManager?)?.getMemoryInfo(mi)
    var top = 0L; var fast = 0
    val cap = LongArray(32)
    for (c in cap.indices) {
        try {
            cap[c] = File("/sys/devices/system/cpu/cpu$c/cpu_capacity").bufferedReader().use { it.readLine().trim().toLong() }
            top = max(top, cap[c])
        } catch (_: Exception) { break }
    }
    for (v in cap) if (v * 2 >= top && v > 0) fast++
    return presetFor(mi.totalMem, if (top == 0L) null else fast)
}

/** The place in [PRESETS] of the preset the game wrote down. */
internal fun picked(said: String): Int? = PRESETS.indexOfFirst { it[0].equals(said.trim(), ignoreCase = true) }.takeIf { it >= 0 }

/** Minimum with fewer than four [fast] cores (a Helio G99 has two; null when Android doesn't say),
 *  Medium with four and the [memory] for it, Low otherwise. */
internal fun presetFor(memory: Long, fast: Int?): Int = when {
    fast != null && fast < 4 -> 0
    memory >= 5500L shl 20 -> 2
    else -> 1
}

/** Whether [game] reads setting [key]: all of them, or the ones every game does. */
internal fun reads(game: GamesTable.Game, key: String) = game.allSettings || key in SettingsTable.SHARED

/** The settings of the game shown. */
internal fun LauncherActivity.gameSettings(): List<Def> = SETTINGS.filter { reads(store.game, it.key) }

internal fun LauncherActivity.value(d: Def): String = store.settings()[d.key] ?: d.def

internal fun LauncherActivity.applyPreset(p: Array<String>) {
    try {
        val changes = LinkedHashMap<String, String?>()
        for (i in 2 until p.size) {
            val eq = p[i].indexOf('=')
            val v = p[i].substring(eq + 1); val k = p[i].substring(0, eq)
            if (reads(store.game, k)) changes[k] = v.ifEmpty { null }
        }
        store.putSettings(changes)
    } catch (e: Exception) { toast("Settings", e.message) }
}

/* ---- settings ----------------------------------------------------------- */

/** Effective shoulder swap flags matching cellPad.c / rsx_host_ui.c (ds_plus_mask). */
internal fun LauncherActivity.effectiveFireOnR2(): Boolean =
    def("APH_DUALSENSE_PLUS")?.let { value(it) } == "1" && value(def("APH_DS_SWAP")!!) != "0"

/** A DualSense Plus setting while Plus is off (or hidden in this release): no row, as on desktop (settings_ui ds_plus_only). */
internal fun LauncherActivity.plusOnlyOff(key: String): Boolean =
    key.startsWith("APH_DS_") && key != "APH_DS_RUMBLE" && def("APH_DUALSENSE_PLUS")?.let { value(it) } != "1"

internal fun LauncherActivity.effectiveSwapShoulders(): Boolean = value(def("APH_SWAP_SHOULDERS")!!) == "1"

/** Display label for a setting, naming the physical shoulder button after swaps. */
internal fun LauncherActivity.settingLabel(d: Def): String {
    val fireR2 = effectiveFireOnR2()
    val swapSh = effectiveSwapShoulders()
    val l1 = if (swapSh) "L2" else "L1"
    val l2 = if (swapSh) "L1" else "L2"
    val r1 = if (fireR2 != swapSh) "R2" else "R1"
    val r2 = if (fireR2 != swapSh) "R1" else "R2"
    return when (d.key) {
        "APH_AIM_MODE" -> "Aim ($l2): hold or toggle"
        "APH_L1_MODE" -> "$l1 (Look): hold or toggle"
        "APH_R1_MODE" -> "$r1 (Fire): hold or toggle"
        "APH_R2_MODE" -> "$r2 (Wrench): hold or toggle"
        else -> d.label
    }
}

/** The sections this device shows: Dual screen only with a second display, and none that this release empties (SettingsTable.HIDDEN). */
internal fun LauncherActivity.cats(): Array<String> = gameSettings().let { all ->
    CATS.filter { c -> (secondDisplay() || c != "Dual screen") && all.any { it.cat == c } }.toTypedArray()
}

/** What each section is about, for the list of them. */
private val CAT_ABOUT = mapOf("Graphics" to "Presets, resolution, filtering", "Display" to "Screen, frame rate, shape", "Performance" to "Heat, battery, processor",
    "Audio" to "Volume and sound", "Memory" to "How much the renderer keeps", "Controls" to "Controller, touch, keyboard", "DualSense" to "Triggers, light, speaker",
    "Gameplay" to "Help while you play", "Dual screen" to "The lower screen")

/**
 * Settings. With room, the sections stay on the left of the open one ([cat]); without, they are a
 * list first ([cat] below 0) and Back from a section returns to it.
 */
internal fun LauncherActivity.showGameSettings(cat: Int) {
    val cats = cats()
    val wide = wide()
    if (cat < 0 && !wide) {
        val s = screen(null, "Game settings") { showSettings() }
        redraw = Runnable { showGameSettings(-1) }
        for (i in cats.indices) s[1].addView(button(cats[i], CAT_ABOUT[cats[i]]) { openSection(cats, i) })
        focusFirst(s[1])
        return
    }
    val c = max(0, cat)
    val s = screen(null, if (wide) "Game settings" else cats[c]) { if (wide) showSettings() else showGameSettings(-1) }
    redraw = Runnable { showGameSettings(c) }
    displayScreen = Runnable { showGameSettings(c) }
    prevTab = Runnable { openSection(cats, (c + cats.size - 1) % cats.size) }; nextTab = Runnable { openSection(cats, (c + 1) % cats.size) }
    /* the list is the wider column, on the right: the sections take the other one, put first */
    val col = s[1]
    if (wide) {
        val side = s[0]
        side.setPadding(0, dp(4f), 0, dp(16f))
        sectionsFirst(col, side)
        for (i in cats.indices) side.addView(button(cats[i], null) { openSection(cats, i) }.apply { chosen = i == c })
        heading(col, cats[c])
    }
    fillSection(col, cats[c], c)
    val first = (0 until col.childCount).map { col.getChildAt(it) }.firstOrNull { it is SettingRow }
    if (keepFocus < 0 && first != null) keepFocus = col.indexOfChild(first)
    focusFirst(col)
}

private fun LauncherActivity.openSection(cats: Array<String>, i: Int) { if (cats[i] == "Controls") showControls() else showGameSettings(i) }

/** Moves the narrower column (what usually goes beside the list) to the left. */
private fun sectionsFirst(col: LinearLayout, side: LinearLayout) {
    val right = col.parent as View; val left = side.parent as View
    val row = right.parent as LinearLayout
    row.removeAllViews()
    row.addView(left, LinearLayout.LayoutParams(0, android.view.ViewGroup.LayoutParams.MATCH_PARENT, 0.62f))
    row.addView(right, LinearLayout.LayoutParams(0, android.view.ViewGroup.LayoutParams.MATCH_PARENT, 1.38f).apply { leftMargin = col.context.dp(12f) })
}

private fun LauncherActivity.fillSection(col: LinearLayout, name: String, c: Int) {
    if (name == "Graphics") {
        heading(col, "Presets")
        val rec = recommendedPreset(); val now = presetName()
        for (i in PRESETS.indices) {
            val p = PRESETS[i]
            col.addView(button(p[0], p[1]) { applyPreset(p); showGameSettings(c) }.apply {
                if (p[0] == now) { chosen = true; value = "In use" } else if (i == rec) value = "Suits this device"
            })
        }
        heading(col, "One by one")
    }
    if (name == "Memory") {
        heading(col, "Profiles")
        for (p in MEMORY_PRESETS) col.addView(button(p[0], p[1]) { applyPreset(p); showGameSettings(c) })
        heading(col, "One by one, from the next start")
    }
    if (name == "Dual screen") col.addView(button("Preview the lower screen", "What it shows while you play") { previewCompanion() })
    val dm = getSystemService(android.content.Context.DISPLAY_SERVICE) as DisplayManager?
    val externals = if (name == "Display") DisplayPicker.externalDisplays(dm) else emptyList()
    for (d in gameSettings()) {
        if (d.cat != name || plusOnlyOff(d.key)) continue
        col.addView(if (d.key == "APH_MONITOR") {
            if (!DisplayPicker.shouldShowMonitorSetting(externals)) continue
            val choices = DisplayPicker.choices(externals)
            SettingRow(this, d, choices.map { it.value }.toTypedArray(), choices.map { it.label }.toTypedArray(),
                { v -> DisplayPicker.labelForSaved(v, externals) }, { v -> DisplayPicker.choiceIndexForSaved(v, externals) })
        } else SettingRow(this, d))
    }
    if (name == "Graphics" || name == "Display" || name == "Performance") heading(col, "These are in the game too: press Start, then choose Settings.")
    col.addView(button("Reset $name", "Every setting here back to how it came") {
        dialog("Reset $name?", "Every setting here goes back to how it came.", arrayOf("Reset", "Cancel"), arrayOf(Runnable {
            try { store.putSettings(gameSettings().filter { it.cat == name }.associateTo(LinkedHashMap<String, String?>()) { it.key to null }) }
            catch (e: Exception) { toast("Settings", e.message) }
            showGameSettings(c)
        }, null))
    })
}

/** The first sentence of a setting's help, for its row; the rest is in its list of values. */
internal fun firstSentence(s: String): String {
    val at = Regex("[.:;](?= [A-Z0-9(]|$)").find(s)?.range?.first ?: return s
    return s.substring(0, at).trim() + "."
}

/**
 * One setting: its name, what it does, its value. A tap flips a two-way one and lists the values of
 * others with the whole help; left and right step through them.
 */
internal open class SettingRow(
    private val host: LauncherActivity, val d: Def,
    private val customValues: Array<String>? = null, private val customLabels: Array<String>? = null,
    private val customLabelOf: ((String) -> String)? = null, private val customIndexOf: ((String) -> Int)? = null,
) : Item(host, host.settingLabel(d), firstSentence(d.help), null) {
    init {
        layoutParams = LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT)
        action = Runnable { if (values().size == 2) step(1) else choose() }
        longAction = Runnable { choose() }
        refresh()
    }

    private fun values(): Array<String> = customValues ?: d.values
    private fun labelFor(v: String): String = customLabelOf?.invoke(v) ?: (d.labelOf(v) ?: v)
    private fun indexFor(v: String): Int = customIndexOf?.invoke(v) ?: d.indexOf(v)

    fun refresh() { value = labelFor(host.value(d)) }

    /** After a change: whatever else the screen shows from it. */
    open fun changed() { }

    fun set(v: String) {
        try { host.store.putSetting(d.key, v) } catch (e: Exception) { host.toast("Settings", e.message); return }
        refresh(); changed()
    }

    fun step(dir: Int) {
        val all = values(); val n = all.size
        if (n == 0) return
        val i = indexFor(host.value(d))
        set(all[if (i >= 0) ((i + dir) % n + n) % n else if (dir < 0) n - 1 else 0])
    }

    /** Its values to pick from, under all of its help. */
    fun choose() {
        val all = values(); val names = customLabels ?: d.labels
        val at = max(0, indexFor(host.value(d)))
        host.dialog(host.settingLabel(d), d.help, Array(all.size) { i -> names[i] + if (all[i] == d.def) "  (as it came)" else "" },
            Array(all.size) { i -> Runnable { set(all[i]); requestFocus() } }, at)
    }

    override fun onKeyDown(code: Int, e: KeyEvent): Boolean = when (code) {
        KeyEvent.KEYCODE_DPAD_LEFT -> { step(-1); true }
        KeyEvent.KEYCODE_DPAD_RIGHT -> { step(1); true }
        else -> super.onKeyDown(code, e)
    }
}

internal val CATS = arrayOf("Graphics", "Display", "Performance", "Audio", "Memory", "Controls", "DualSense", "Gameplay", "Dual screen")
internal fun def(key: String): Def? = SETTINGS.firstOrNull { it.key == key }
/* Every setting comes from the shared table (crates/settings/src/table.rs), which the
 * desktop launcher reads too; regenerate with `cargo run -p aphelion-settings --bin gen-settings`. */
internal val SETTINGS = SettingsTable.SETTINGS
/* Graphics presets, as in the in-game menu: name, what it is, key=value pairs. */
internal val PRESETS = arrayOf(
    arrayOf("Minimum", "Half the PS3's resolution, low textures, no glow. For older phones, such as those with a Helio or an older Mali chip.",
      "APH_RES_SCALE=0.5", "APH_ANISO=0", "APH_TRILINEAR=0", "APH_TEX_QUALITY=low", "APH_BLOOM=off", "APH_FAR_DETAIL=least"),
    arrayOf("Low", "75% resolution, plain filtering, lower texture detail. A conservative starting point for older GPUs and long sessions.",
      "APH_RES_SCALE=0.75", "APH_ANISO=0", "APH_TRILINEAR=0", "APH_TEX_QUALITY=low", "APH_BLOOM=on", "APH_FAR_DETAIL=less"),    arrayOf("Medium", "The PS3's resolution with 2x filtering and medium textures. Balanced image quality and memory use.",
      "APH_RES_SCALE=1", "APH_ANISO=2", "APH_TRILINEAR=1", "APH_TEX_QUALITY=medium", "APH_BLOOM=on", "APH_FAR_DETAIL=full"),
    arrayOf("High", "150% resolution, 4x filtering, full textures. Needs a strong GPU.",
      "APH_RES_SCALE=1.5", "APH_ANISO=4", "APH_TRILINEAR=1", "APH_TEX_QUALITY=high", "APH_BLOOM=on", "APH_FAR_DETAIL=full"),
    arrayOf("Ultra", "200% resolution, 16x filtering, full textures. The sharpest picture; a very strong GPU only.",
      "APH_RES_SCALE=2", "APH_ANISO=16", "APH_TRILINEAR=1", "APH_TEX_QUALITY=high", "APH_BLOOM=on", "APH_FAR_DETAIL=full"),
    arrayOf("Original (PS3)", "Exactly the PS3's image: 960x704, plain filtering, every texture level.",
      "APH_RES_SCALE=1", "APH_ANISO=0", "APH_TRILINEAR=0", "APH_TEX_QUALITY=high", "APH_BLOOM=on", "APH_FAR_DETAIL=full"),
)
// Explicit selections only: never overwrite saved custom budgets when the app starts.
internal val MEMORY_PRESETS = arrayOf(
    arrayOf("Experimental conservative", "256 MB texture/color/depth targets; 64 MB released-image pool. Untested reductions can cause stalls or rendering errors.",
      "RSX_ENG_TEX_MB=256", "RSX_ENG_RT_MB=256", "RSX_ENG_Z_MB=256", "RSX_VK_RECYCLE_MB=64"),
    arrayOf("Experimental balanced", "384 MB texture/color/depth targets; 128 MB released-image pool. Check demanding scenes for rendering errors.",
      "RSX_ENG_TEX_MB=384", "RSX_ENG_RT_MB=384", "RSX_ENG_Z_MB=384", "RSX_VK_RECYCLE_MB=128"),
    arrayOf("High", "640 MB texture, 768 MB color/depth targets; 256 MB reuse pool. More retention for devices with memory to spare.",
      "RSX_ENG_TEX_MB=640", "RSX_ENG_RT_MB=768", "RSX_ENG_Z_MB=768", "RSX_VK_RECYCLE_MB=256"),
    arrayOf("Native defaults", "Remove these four overrides and let the runtime choose its default targets. Keeps graphics and shadow choices.",
      "RSX_ENG_TEX_MB=", "RSX_ENG_RT_MB=", "RSX_ENG_Z_MB=", "RSX_VK_RECYCLE_MB="),
)    
