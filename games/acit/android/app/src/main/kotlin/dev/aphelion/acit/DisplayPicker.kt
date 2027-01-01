package dev.aphelion.acit

import android.hardware.display.DisplayManager
import android.view.Display
import java.util.Locale

/**
 * Pure display-selection and best-mode helpers for Android parity with the desktop engine
 * (`crates/engine/src/display.rs`).
 *
 * - `APH_MONITOR`: picks an external display (HDMI or USB-C, discovered via Android's
 *   `DisplayManager` presentation/external display lists) when one is connected, and hides the
 *   setting otherwise. Missing or disconnected displays always fall back to `DEFAULT_DISPLAY_ID`.
 * - `APH_BEST_MODE`: picks the display mode with the highest refresh rate at native (largest
 *   pixel-area) resolution, restoring the previous mode on exit.
 */
internal object DisplayPicker {
    const val DEFAULT_DISPLAY_ID = 0
    const val MAIN_LABEL = "Main display"
    private const val REFRESH_TOLERANCE_HZ = 0.5f

    data class ExternalDisplay(
        val displayId: Int,
        val name: String,
        val width: Int,
        val height: Int,
    )

    data class ModeInfo(
        val modeId: Int,
        val width: Int,
        val height: Int,
        val refreshRate: Float,
    ) {
        fun pixels(): Long = width.toLong() * height.toLong()
    }

    data class Choice(val value: String, val label: String)

    data class Resolution(val displayId: Int, val fellBack: Boolean)

    fun isMainMonitor(saved: String?): Boolean {
        val t = saved?.trim()?.lowercase(Locale.US).orEmpty()
        return t.isEmpty() || t == "main" || t == "main display" || t == "default" || t == "primary" || t == "0"
    }

    fun shouldShowMonitorSetting(externals: List<ExternalDisplay>): Boolean = externals.isNotEmpty()

    private fun baseName(d: ExternalDisplay): String =
        d.name.trim().ifEmpty { "External display ${d.displayId}" }

    /** Canonical saved value for an external display; duplicates get `[1]`, `[2]`, ... */
    fun savedKey(display: ExternalDisplay, all: List<ExternalDisplay>): String {
        val name = baseName(display)
        val totalSame = all.count { baseName(it).equals(name, ignoreCase = true) }
        if (totalSame <= 1) return name
        var occ = 0
        for (item in all) {
            if (baseName(item).equals(name, ignoreCase = true)) {
                occ++
                if (item.displayId == display.displayId) break
            }
        }
        return "$name [$occ]"
    }

    fun displayLabel(display: ExternalDisplay, all: List<ExternalDisplay>): String {
        val key = savedKey(display, all)
        return if (display.width > 0 && display.height > 0) {
            "$key (${display.width}x${display.height})"
        } else {
            key
        }
    }

    fun choices(externals: List<ExternalDisplay>): List<Choice> {
        val out = ArrayList<Choice>(externals.size + 1)
        out.add(Choice("", MAIN_LABEL))
        for (d in externals) {
            out.add(Choice(savedKey(d, externals), displayLabel(d, externals)))
        }
        return out
    }

    private fun stripResolutionSuffix(name: String): String? {
        if (!name.endsWith(")")) return null
        val open = name.lastIndexOf(" (")
        if (open <= 0) return null
        val dims = name.substring(open + 2, name.length - 1).trim()
        val sep = dims.indexOf('x').let { if (it >= 0) it else dims.indexOf('X') }
        if (sep <= 0) return null
        val w = dims.substring(0, sep).trim().toIntOrNull() ?: return null
        val h = dims.substring(sep + 1).trim().toIntOrNull() ?: return null
        return if (w >= 320 && h >= 200) name.substring(0, open).trimEnd() else null
    }

    private fun normalizeHashSuffix(name: String): String? {
        val sep = name.lastIndexOf(" #")
        if (sep <= 0) return null
        val num = name.substring(sep + 2)
        return if (num.isNotEmpty() && num.all { it.isDigit() }) {
            "${name.substring(0, sep).trimEnd()} [$num]"
        } else {
            null
        }
    }

    private fun findExternalIndex(saved: String, externals: List<ExternalDisplay>): Int {
        if (externals.isEmpty()) return -1
        val query = saved.trim()
        val keys = externals.map { savedKey(it, externals) }
        fun matchKey(needle: String): Int {
            val exact = keys.indexOfFirst { it == needle }
            if (exact >= 0) return exact
            return keys.indexOfFirst { it.equals(needle, ignoreCase = true) }
        }
        matchKey(query).let { if (it >= 0) return it }
        normalizeHashSuffix(query)?.let { matchKey(it) }?.let { if (it >= 0) return it }
        stripResolutionSuffix(query)?.let { stripped ->
            matchKey(stripped).let { if (it >= 0) return it }
            normalizeHashSuffix(stripped)?.let { matchKey(it) }?.let { if (it >= 0) return it }
        }
        if (query.endsWith(" [1]")) {
            matchKey(query.removeSuffix(" [1]")).let { if (it >= 0) return it }
        }
        return -1
    }

    fun resolveDisplayId(saved: String?, externals: List<ExternalDisplay>): Resolution {
        if (isMainMonitor(saved)) return Resolution(DEFAULT_DISPLAY_ID, fellBack = false)
        val idx = findExternalIndex(saved!!, externals)
        return if (idx >= 0) {
            Resolution(externals[idx].displayId, fellBack = false)
        } else {
            Resolution(DEFAULT_DISPLAY_ID, fellBack = true)
        }
    }

    fun labelForSaved(saved: String?, externals: List<ExternalDisplay>): String {
        if (isMainMonitor(saved)) return MAIN_LABEL
        val trimmed = saved!!.trim()
        val idx = findExternalIndex(trimmed, externals)
        return if (idx >= 0) {
            displayLabel(externals[idx], externals)
        } else {
            "$trimmed (not connected)"
        }
    }

    fun choiceIndexForSaved(saved: String?, externals: List<ExternalDisplay>): Int {
        if (isMainMonitor(saved)) return 0
        val idx = findExternalIndex(saved!!, externals)
        return if (idx >= 0) idx + 1 else -1
    }

    fun parseBestMode(raw: String?): Boolean {
        val t = raw?.trim()?.lowercase(Locale.US).orEmpty()
        return t == "1" || t == "on" || t == "true" || t == "yes"
    }

    /**
     * Picks the highest refresh rate at the display's native (largest pixel area) resolution.
     * Returns `null` when [current] is already at that resolution and within 0.5 Hz of the best
     * refresh rate.
     */
    fun pickBestMode(modes: List<ModeInfo>, current: ModeInfo): ModeInfo? {
        var best: ModeInfo? = null
        for (m in modes) {
            if (m.width <= 0 || m.height <= 0) continue
            val prev = best
            if (prev == null ||
                m.pixels() > prev.pixels() ||
                (m.pixels() == prev.pixels() && m.width > prev.width) ||
                (m.pixels() == prev.pixels() && m.width == prev.width && m.height > prev.height) ||
                (m.width == prev.width && m.height == prev.height && m.refreshRate > prev.refreshRate)
            ) {
                best = m
            }
        }
        val chosen = best ?: return null
        if (chosen.width == current.width &&
            chosen.height == current.height &&
            chosen.refreshRate <= current.refreshRate + REFRESH_TOLERANCE_HZ
        ) {
            return null
        }
        return chosen
    }

    /** Picks the highest refresh rate at [current]'s physical size (existing `APH_REFRESH` behavior). */
    fun pickFastestAtCurrentSize(modes: List<ModeInfo>, current: ModeInfo): ModeInfo? {
        var best = current
        for (m in modes) {
            if (m.width == current.width &&
                m.height == current.height &&
                m.refreshRate > best.refreshRate + REFRESH_TOLERANCE_HZ
            ) {
                best = m
            }
        }
        return if (best.modeId == current.modeId) null else best
    }

    /** The rate to fit the screen to for frame rate [cap] (the engine's numbers: -3 is Automatic); 0 for any. */
    private fun rateToFit(cap: Int): Int = when (cap) { -3 -> 60; in 1..60 -> cap; else -> 0 }

    /**
     * The mode at [current]'s size that shows frame rate [cap] evenly: the fastest whose rate is a multiple of it
     * (40 on a 165 Hz phone: 120 Hz). The fastest of all for a rate above 60, or when none fits.
     */
    fun pickFitting(modes: List<ModeInfo>, current: ModeInfo, cap: Int): ModeInfo {
        val same = (modes + current).filter { it.width == current.width && it.height == current.height }
        val fastest = same.maxBy { it.refreshRate }
        val rate = rateToFit(cap)
        /* Automatic also shows 45 evenly at 90 or 180 Hz */
        if (rate == 0 || (cap == -3 && Math.round(fastest.refreshRate) % 45 == 0)) return fastest
        return same.filter { Math.round(it.refreshRate) % rate == 0 }.maxByOrNull { it.refreshRate } ?: fastest
    }

    /** Connected external (HDMI / USB-C presentation and non-private secondary) displays. */
    fun externalDisplays(dm: DisplayManager?): List<ExternalDisplay> {
        if (dm == null) return emptyList()
        val seen = LinkedHashSet<Int>()
        val out = ArrayList<ExternalDisplay>()
        fun addIfUsable(d: Display, requirePublic: Boolean) {
            if (!d.isValid || d.displayId == Display.DEFAULT_DISPLAY || d.state == Display.STATE_OFF) return
            if (requirePublic && (d.flags and Display.FLAG_PRIVATE) != 0) return
            if (!seen.add(d.displayId)) return
            val mode = d.mode
            out.add(
                ExternalDisplay(
                    displayId = d.displayId,
                    name = d.name?.trim().orEmpty().ifEmpty { "External display ${d.displayId}" },
                    width = mode?.physicalWidth ?: 0,
                    height = mode?.physicalHeight ?: 0,
                )
            )
        }
        for (d in dm.getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION)) addIfUsable(d, false)
        for (d in dm.displays) addIfUsable(d, true)
        return out
    }

    fun modeInfoOf(m: Display.Mode): ModeInfo =
        ModeInfo(m.modeId, m.physicalWidth, m.physicalHeight, m.refreshRate)
}
