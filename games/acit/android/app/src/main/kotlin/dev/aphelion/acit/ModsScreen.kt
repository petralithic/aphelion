package dev.aphelion.acit

internal fun LauncherActivity.showMods() {
    val s = screen(null, "Mods") { showSettings() }
    redraw = Runnable { showMods() }
    val info = s[0]; val col = s[1]
    for (m in store.mods()) {
        val on = store.modEnabled(m)
        col.addView(button(m.name, m.problem ?: m.description.ifEmpty { listOf(m.version, m.author).filter { it.isNotEmpty() }.joinToString(", ") }) {
            try { store.setModEnabled(m, !on) } catch (e: Exception) { toast("Mods", e.message); return@button }
            showMods()
        }.apply { value = if (on) "On" else "Off" })
    }
    col.addView(button("Add a mod", "From a .zip") { chooseDocument("application/zip", REQ_MOD, guard = false) })
    infoLine(info, "What a mod does", "It replaces some of the game's files while it's on, and can bring settings of its own. Your game and your settings stay as they are. " +
        "It counts from the next start; the one turned on last wins.")
    infoLine(info, "Making one", "A folder in mods with a mod.json, and files laid out like the game (PS3_GAME/USRDIR and so on).", Look.MIST)
    focusFirst(col)
}
