package dev.aphelion.acit

import android.content.Intent
import android.net.Uri

/* Saves and settings from another device, in a .zip. */

/** A document picker; [guard] keeps it closed while game files are changing. */
internal fun LauncherActivity.chooseDocument(mime: String, request: Int, guard: Boolean = true) {
    if (guard && (busy || !canChangeGameFiles())) return
    startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType(mime), request)
}

internal fun LauncherActivity.discardMigration() {
    pendingMigration?.close(); pendingMigration = null
}

internal fun LauncherActivity.previewCompanion() {
    stopCompanionPreview()
    val c = dev.aphelion.acit.Companion(this, true)
    companionPreview = c
    c.start()
    if (!c.isShowing()) {
        stopCompanionPreview()
        toast("No second screen", "Turn on the lower screen, or connect one, to see what it shows.")
    }
}

internal fun LauncherActivity.stopCompanionPreview() {
    companionPreview?.stop(); companionPreview = null
}

internal fun LauncherActivity.leaveMigration() { if (!busy) { discardMigration(); showHelp() } }

internal fun LauncherActivity.showMigration() {
    val s = screen(null, "Move from another device") { leaveMigration() }
    redraw = Runnable { showMigration() }
    infoLine(s[0], "What to put in the .zip", "The folder with Aphelion's data from the computer works as it is. Or just settings.txt and the savedata folder with your saves (BCUS98124 and so on).")
    infoLine(s[0], "What comes over", "Your saves, and the settings that make sense here. You see what was found before anything changes. Graphics settings from a computer may be too much for a phone.", Look.MIST)
    val preview = pendingMigration
    if (preview != null) {
        infoLine(s[0], "Found", preview.slots.toString() + (if (preview.slots == 1) " save, " else " saves, ") + preview.settings.size + (if (preview.settings.size == 1) " setting" else " settings"))
        if (preview.settings.isNotEmpty())
            infoLine(s[0], "The settings", preview.settings.entries.joinToString("") { it.key + " = " + it.value + "\n" }, Look.MIST)
        if (preview.slots > 0) s[1].addView(button("Bring in the saves", "One in the same slot is replaced. Your own are backed up first.") { applyMigration(false) }.apply { accent = true })
        if (preview.settings.isNotEmpty()) s[1].addView(button("Bring in the settings", "They replace yours. A copy of yours is kept.") { applyMigration(true) })
    }
    s[1].addView(button(if (preview == null) "Choose the .zip" else "Choose another .zip", null) { chooseDocument("application/zip", REQ_MIGRATION) }.apply { accent = preview == null })
    focusFirst(s[1])
}

internal fun LauncherActivity.readMigration(uri: Uri) {
    if (busy) return
    discardMigration(); busy = true
    working("Looking in the .zip", "Nothing of yours has changed.", stops = false)
    Thread({
        try {
            val preview = contentResolver.openInputStream(uri)!!.use { LauncherMigration.read(it, cacheDir, ::portableValue) }
            ui.post { busy = false; if (gone()) { preview.close(); return@post }; pendingMigration = preview; showMigration() }
        } catch (error: Exception) {
            ui.post { busy = false; if (!gone()) { showMigration(); toast("That .zip can't be used", error.message) } }
        }
    }, "launcher-migration-review").start()
}

internal fun LauncherActivity.applyMigration(settings: Boolean) {
    val preview = pendingMigration
    if (preview == null || busy || !canChangeGameFiles()) return
    dialog(if (settings) "Bring in these settings?" else "Bring in these saves?", if (settings)
        "They replace the ones here. A copy of yours is kept in settings/before-migration.txt." else
        "One in the same slot is replaced. Your own are backed up first.",
        arrayOf("Bring them in", "Cancel"), arrayOf(Runnable {
            if (busy || !canChangeGameFiles()) return@Runnable
            busy = true
            working("Bringing them in", "Keep the app open.", stops = false)
            Thread({
                val result = try {
                    if (settings) preview.importSettings(store) else preview.importSaves(store)
                    if (settings) "The settings are in. Look over Graphics before you play." else "The saves are in. Yours from before are backed up."
                } catch (error: Exception) { "That didn't work. " + error.message }
                ui.post { busy = false; if (gone()) { preview.close(); return@post }; showMigration(); toast("Move from another device", result) }
            }, "launcher-migration-apply").start()
        }, null))
}

internal fun portableValue(key: String, value: String): String? {
    for (binding in KeyboardBindings.ALL) if (key == "APH_BIND_" + binding[0]) {
        return try { if (value.matches(Regex("[A-Za-z0-9 ,.+_\\-]+"))) KeyboardBindings.normalize(value) else null }
               catch (_: IllegalArgumentException) { null }
    }
    // Only settings presented by this Android launcher may migrate. Never copy paths,
    // launch commands, mod activation, desktop window state or driver/cache overrides.
    val setting = SETTINGS.firstOrNull { it.key == key } ?: return null
    if (value in setting.values) return value
    if (key == "APH_RES_SCALE" || key == "APH_SHADOW_RES" || key == "APH_MOUSE_SENS") {
        val min = if (key == "APH_MOUSE_SENS") 0.1 else 0.5
        val max = if (key == "APH_MOUSE_SENS") 5.0 else 4.0
        val n = value.toDoubleOrNull()
        if (n != null && n.isFinite() && n >= min && n <= max) return value
    }
    return null
}
