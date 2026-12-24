package dev.aphelion.acit

internal fun LauncherActivity.leaveShaders() { onShaders = false; showSettings() }

internal fun LauncherActivity.showShaders() {
    val s = screen(null, "Prepare graphics") { leaveShaders() }
    onShaders = true
    redraw = Runnable { showShaders() }
    val info = s[0]; val col = s[1]
    val st = store.shaderStatus(version()); val n = store.shaderVariants()
    infoLine(info, "Now", when (st) {
        0 -> "Ready. Everything the game has drawn so far is prepared for this device."
        1 -> "Nothing to prepare yet. Play for a while first: the game remembers what it draws."
        2 -> "Not done on this device yet. Places you have been may stutter the first time until it is."
        3 -> "This device's graphics driver has changed, so it needs doing again."
        else -> "Aphelion has been updated since. Do it again to be sure."
    })
    val stamp = store.shaderStamp()
    if (stamp.isNotEmpty()) infoLine(info, "Last time", "It took " + stamp["seconds"] + " seconds.", Look.MIST)
    infoLine(info, "What it does", "Does the work now that otherwise happens the first time something is on screen. From a few seconds to a few minutes; the screen shows how far it is.", Look.MIST)
    if (n > 0) col.addView(button("Prepare", if (st == 0) "Again, although it's ready" else null) { prepareShaders() }.apply { accent = st != 0 })
    focusFirst(col)
}
