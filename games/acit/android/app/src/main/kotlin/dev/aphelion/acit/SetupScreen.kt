package dev.aphelion.acit

import android.view.ViewGroup
import android.widget.LinearLayout

/* Set up: the three things to add, one open at a time, worked out from the files. */

/** What each step is, in the player's words, and where it comes from. */
private class About(val what: String, val how: String)

private val ABOUT = mapOf(
    Step.FILE to About("The file ending in .aphgame that Aphelion on your computer makes from your own copy of the game.",
        "On your computer, get Aphelion, add your disc and build the game. Then press Help, Make the game file for Android. Copy the file it makes to this device " +
            "and choose it here.\n\nIt holds the game's program, made for phones from your own copy, and update 1.20. It's a program this app runs, so only add one you made yourself, " +
            "and don't pass yours on."),
    Step.GAME to About("Your own copy of the USA disc: a disc image (.iso), a .zip, or a folder you dumped. It's about 25 GB.",
        "Aphelion plays the USA disc of A Crack in Time (BCUS98124). Copy it from your own disc on a computer or a PS3, then " +
            "put it on this device over USB or on a card.\n\nThree forms work: an .iso (with its .dkey beside it if it is encrypted), a .zip of the disc, " +
            "or the disc's folder, the one with PS3_GAME in it.\n\nAphelion comes with none of the game's files."),
    Step.UPDATE to About("The folder BCUS98124, which the update installs into. A .zip of it works too.",
        "Aphelion plays version 1.20. Let your PS3 download the update for the disc, then copy the folder BCUS98124 from " +
            "dev_hdd0/game. It has PARAM.SFO and USRDIR in it.\n\nIf your copy of the game already has the update in it, this step is done for you."),
    Step.PROGRAM to About("EBOOT.elf, made from the update's EBOOT.BIN with RPCS3.",
        "The update's program is EBOOT.BIN, in the USRDIR folder of BCUS98124, and it is encrypted. On a computer, open RPCS3 and pick Utilities, then " +
            "Decrypt PS3 Binaries, and choose that file. Copy the EBOOT.elf it makes to this device.\n\nThe disc has an EBOOT.BIN too, but that one is version 1.00 and doesn't work."),
)

/** [open]: the step to show in full; null for the first that isn't done. */
internal fun LauncherActivity.showSetup(open: Step? = null) {
    drawSetup(facts ?: Facts.guess(store, steps()), open)
    refreshFacts { if (screenKey == SETUP_KEY && modal == null) drawSetup(it, open) }
}

private const val SETUP_KEY = "Set up\n"

internal fun LauncherActivity.drawSetup(f: Facts, asked: Step?) {
    val s = screen("", "Set up") { showHome() }
    redraw = Runnable { showSetup(asked) }
    val col = s[1]; val info = s[0]
    val open = asked ?: f.next
    val fresh = f.done == 0 && asked == null && f.problems.values.none { it.wrong }

    if (f.ready) {
        col.addView(text("Everything is here.", Look.BODY), below(4f).apply { leftMargin = dp(20f); bottomMargin = dp(10f) })
        col.addView(button("Play", null) { showHome(); play() }.apply { accent = true })
    } else {
        /* The amber button is this one while nothing is here yet, then the open step's, which then comes first. */
        if (fresh && f.steps == Step.OWN) col.addView(button("Add everything at once", "Pick the folder it's all in. Aphelion finds each part and says what is missing.") { pickTree(REQ_COPY) }.apply { accent = true })
    }
    var next: PillButton? = null
    for (step in f.steps) {
        val p = f.problems[step]
        if (step == open) next = openStep(col, step, p, amber = !(fresh && f.steps == Step.OWN) && !f.ready)
        else col.addView(button(step.title, if (p == null) f.found[step] else if (p.wrong) p.said else null) { showSetup(step) }.apply { if (p == null) value = "✓ Done" })
    }
    if (!fresh && !f.ready && f.steps == Step.OWN) col.addView(button("Add everything at once", "Pick a folder with the parts that are missing.") { pickTree(REQ_COPY) })

    infoLine(info, "What you need", if (Bundled.inside(assets)) "A copy of A Crack in Time from your own USA disc. Update 1.20 came with this app: the computer that made it put your copy in, so keep the app to yourself."
        else if (f.steps != Step.OWN) "Two things: the game file Aphelion on your computer makes, and a copy of A Crack in Time from your own USA disc. Aphelion has nothing from the game in it."
        else "A copy of A Crack in Time from your own USA disc, with update 1.20. Aphelion comes with none of the game's files.")
    infoLine(info, "Room for it", "Adding the game copies about 25 GB into this app. To save the space, open The game and choose Use it where it is.")
    if (f.problems[Step.GAME]?.said != Store.NO_GAME) {
        heading(col, "The game's files")
        col.addView(button("Check the files", "Is every one of them there? Copies in the ones that aren't.") { showCheck() })
        col.addView(button("Take the button icons and art again", null) { refreshGlyphs() })
    }
    val amber = next
    if (amber != null) amber.requestFocus() else focusFirst(col)
}

/** The step in full: what it is, where to find it, and its buttons. Returns the amber one, if there is one. */
private fun LauncherActivity.openStep(col: LinearLayout, step: Step, p: Facts.Problem?, amber: Boolean): PillButton? {
    var first: PillButton? = null
    val about = ABOUT.getValue(step)
    fun words(s: String, color: Int, top: Float) = col.addView(text(s, Look.BODY, color), below(top).apply { leftMargin = dp(20f); rightMargin = dp(20f) })
    col.addView(text(step.title, 28f, face = Look.Face.TITLE), below(16f).apply { leftMargin = dp(20f) })
    if (p?.wrong == true) words(p.said, Look.CORAL, 6f)
    words(about.what, Look.MIST, 6f)
    val row = Flow(this)
    fun add(label: String, next: Boolean, act: () -> Unit) { val b = PillButton(this, label, if (next) PillButton.Kind.NEXT else PillButton.Kind.PLAIN, act = act); if (next) first = b; row.addView(b) }
    val replace = p == null
    when (step) {
        Step.FILE -> add(if (replace) "Replace" else "Choose file", amber && !replace) { pickGameFile() }
        Step.GAME -> {
            add(if (replace) "Replace with a file" else "Choose file", amber && !replace) { pickIso() }
            add(if (replace) "Replace with a folder" else "Choose folder", false) { pickTree(if (replace) REQ_NEW_GAME else REQ_COPY) }
            add("Use it where it is", false) { useInPlace() }
        }
        Step.UPDATE -> {
            add(if (replace) "Replace" else "Choose folder", amber && !replace) { pickTree(if (replace) REQ_NEW_UPDATE else REQ_GAME_UPDATE) }
            add("Choose file", false) { pickIso() }
        }
        Step.PROGRAM -> add(if (replace) "Replace" else "Choose EBOOT.elf", amber && !replace) { pickEboot() }
    }
    row.addView(PillButton(this, "How do I get this?", PillButton.Kind.QUIET) { toast(step.title, about.how) })
    col.addView(row, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
        topMargin = dp(8f); bottomMargin = dp(12f); leftMargin = dp(20f - Plate.INSET)
    })
    return first
}
