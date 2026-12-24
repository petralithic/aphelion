package dev.aphelion.acit

import android.os.Build

/* Help: common problems first, then logs, and which version this is. */

internal fun LauncherActivity.showHelp() {
    val s = screen(null, "Help") { showHome() }
    redraw = Runnable { showHelp() }
    val info = s[0]; val col = s[1]
    for (h in HELP) col.addView(button(h[0], null) { toast(h[0], h[1]) })
    heading(col, "When something is wrong")
    col.addView(button("Last game log", "What the game wrote the last time it ran. View it or send it") { showGameLog() })
    col.addView(button("Diagnostics", "Logging and measurements") { showLogs { showHelp() } })
    col.addView(button("Move from another device", "Saves and settings from a computer, as a .zip") { showMigration() })
    infoLine(info, "Aphelion " + version(), Build.MANUFACTURER + " " + Build.MODEL + ", Android " + Build.VERSION.RELEASE +
        if (Build.VERSION.SDK_INT >= 31) ", " + Build.SOC_MODEL else "", Look.MIST)
    infoLine(info, "Reporting a problem", "Say what you did and what happened, and add the last game log. Never add game files, keys or saves.")
    infoLine(info, "Credits", "Aphelion is built on the work of others. They are named in CREDITS.md, in the project's source.")
    focusFirst(col)
}

private val HELP = arrayOf(
    arrayOf("The first start is slow", "The first start prepares the game's graphics at the title screen. Give it a few minutes; later starts are quick.\n\n" +
        "The first visit to a new place can still stutter for a moment. Prepare graphics, in Settings, does that work ahead for places you have been."),
    arrayOf("It runs hot or slow", "Pick a lower preset in Settings, Graphics. The resolution matters most.\n\nA hot phone slows itself down: take it out of its case, " +
        "and off the charger if it gets very warm. Battery saver, in Settings, Performance, keeps it cooler for long sessions."),
    arrayOf("My controller does nothing", "Open Settings, Controls and press its buttons. If they show up there, they work in the game too.\n\n" +
        "With no controller connected, the game shows its own touch controls."),
    arrayOf("The game says files are missing", "Open Settings, Game files and choose Check the files. It names what is missing and copies in only that, from a complete copy."),
    arrayOf("Changing settings while playing", "Press Start, then choose Settings. It is on the game's main menu too. Changes stay for next time."),
    arrayOf("Two screens", "On a device with two screens the game opens on the upper one and the lower one shows quick select, the map and how the game is running. " +
        "Hold a finger on the ring, slide towards a weapon and let go to pick it. Settings, Dual screen has a preview."),
    arrayOf("Where things are kept", "Everything is in this app's own folder (Android/data, in the folder named after the app): PS3_GAME is the game, dev_hdd0 has your saves, " +
        "backups has a copy of them from each of the last 8 starts, and mods has your mods."),
)
