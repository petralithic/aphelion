package dev.aphelion.acit

import android.content.Context
import android.hardware.display.DisplayManager
import java.io.File
import java.io.IOException
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/* Settings: only what is needed before the game starts. The game's own menu has the rest. */

internal fun LauncherActivity.showSettings() {
    val s = screen(null, "Settings") { showHome() }
    redraw = Runnable { showSettings() }
    displayScreen = Runnable { showSettings() }
    val info = s[0]; val col = s[1]
    val externals = DisplayPicker.externalDisplays(getSystemService(Context.DISPLAY_SERVICE) as DisplayManager?)
    if (DisplayPicker.shouldShowMonitorSetting(externals)) def("APH_MONITOR")?.let { d ->
        val choices = DisplayPicker.choices(externals)
        col.addView(SettingRow(this, d, choices.map { it.value }.toTypedArray(), choices.map { it.label }.toTypedArray(),
            { v -> DisplayPicker.labelForSaved(v, externals) }, { v -> DisplayPicker.choiceIndexForSaved(v, externals) }))
    }
    col.addView(button("Game files", "What you added. Check it or replace it") { showSetup() })
    val mods = store.enabledMods().size
    col.addView(button("Mods", "Add one, or turn one on or off") { showMods() }.apply { if (mods > 0) value = "$mods on" })
    col.addView(button("Prepare graphics", "Fewer stutters in places you have been") { showShaders() })
    col.addView(button("Game settings", "Graphics, sound, controls") { showGameSettings(-1) })
    col.addView(button("Diagnostics", "Save or send the last game log, measure performance") { showLogs() }
        .apply { if (store.setting("APH_PROFILE", "0") == "1") value = "Measuring" })
    col.addView(button("Reset game settings", "Everything you can change in the game, back to how it came") { askReset() })
    infoLine(info, "", "These are in the game too: press Start, then choose Settings.")
    focusFirst(col)
}

/** Asks, then resets ([Store.resetGameSettings]). */
internal fun LauncherActivity.askReset() {
    if (!canChangeGameFiles()) return
    dialog("Reset game settings?", "The game's settings go back to how they came, keys included. A copy of yours is kept. Your saves, the game's files and your mods stay as they are.",
        arrayOf("Reset", "Cancel"), arrayOf(Runnable {
            val said = try { store.resetGameSettings(); applyPreset(PRESETS[recommendedPreset()]); "The game's settings are back to how they came." }
                       catch (e: IOException) { "They couldn't be reset, and nothing has changed. " + e.message }
            if (screenKey == "Settings\nnull") showSettings()
            toast("Reset game settings", said)
        }, null))
}

/** What a reset leaves: where the game is and shows, mods, and save sync. */
internal fun survivesReset(key: String) = key == "GAME" || key == "APH_MONITOR" || key == "APH_MODS_ENABLED" || key.startsWith("APH_SAVESYNC_")

/** Copies settings.txt to a dated file beside it, then removes every setting but those that [survivesReset]. */
@Throws(IOException::class)
internal fun Store.resetGameSettings(now: Date = Date()): File? {
    val f = settingsFile()
    if (!f.isFile) return null
    val kept = File(f.parentFile, "settings-" + SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(now) + ".txt")
    Store.writeText(kept, String(Store.readAll(f, 1 shl 20), Charsets.UTF_8))
    putSettings(settings().keys.filterNot(::survivesReset).associateWith { null })
    return kept
}
