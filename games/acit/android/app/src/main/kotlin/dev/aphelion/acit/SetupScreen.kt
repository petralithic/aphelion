package dev.aphelion.acit

import android.view.ViewGroup
import android.widget.LinearLayout

/* Set up: the three things to add, one open at a time, worked out from the files. */

private class About(val what: String, val how: String)

/** What each step is for [game], in the player's words, and where it comes from. */
private fun about(game: GamesTable.Game) = mapOf(
    Step.FILE to About("The file ending in .aphgame that Aphelion on your computer makes from your own copy of the game.",
        "On your computer, get Aphelion, add your disc and build the game. Then press Help, Make the game file for Android. Copy the file it makes to this device " +
            "and choose it here.\n\nIt holds the game's program, made for phones from your own copy, and update 1.20. It's a program this app runs, so only add one you made yourself, " +
            "and don't pass yours on."),
    Step.GAME to About("Your own copy of the ${game.region} disc: a disc image (.iso), a .zip, or a folder you dumped. It's about ${game.gigabytes()}.",
        "Aphelion plays the ${game.region} disc of ${game.name} (${game.titleIds.first()}). Copy it from your own disc on a computer or a PS3, then " +
            "put it on this device over USB or on a card.\n\nThree forms work: an .iso (with its .dkey beside it if it is encrypted), a .zip of the disc, " +
            "or the disc's folder, the one with PS3_GAME in it.\n\nAphelion comes with none of the game's files."),
    Step.UPDATE to About("The folder BCUS98124, which the update installs into. A .zip of it works too.",
        "Aphelion plays version 1.20. Let your PS3 download the update for the disc, then copy the folder BCUS98124 from " +
            "dev_hdd0/game. It has PARAM.SFO and USRDIR in it.\n\nIf your copy of the game already has the update in it, this step is done for you."),
    Step.PROGRAM to if (game.update == null) About("EBOOT.elf, made from the disc's EBOOT.BIN with RPCS3.",
        "The game's program is EBOOT.BIN, in PS3_GAME/USRDIR on the disc, and it is encrypted. On a computer, open RPCS3 and pick Utilities, then " +
            "Decrypt PS3 Binaries, and choose that file. Copy the EBOOT.elf it makes to this device.")
    else About("EBOOT.elf, made from the update's EBOOT.BIN with RPCS3.",
        "The update's program is EBOOT.BIN, in the USRDIR folder of BCUS98124, and it is encrypted. On a computer, open RPCS3 and pick Utilities, then " +
            "Decrypt PS3 Binaries, and choose that file. Copy the EBOOT.elf it makes to this device.\n\nThe disc has an EBOOT.BIN too, but that one is version 1.00 and doesn't work."),
)

/** "25 GB": the room its disc's files take. */
internal fun GamesTable.Game.gigabytes() = "${(discBytes + 999_999_999) / 1_000_000_000} GB"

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
    val public = Step.FILE in f.steps
    /* With the update one button away, that comes before a folder to look through. */
    val folderFirst = fresh && !public && !GetUpdate.available
    updateLine = null; updateBar = null; updateShown = updateKind()

    if (f.ready) {
        col.addView(text("Everything is here.", Look.BODY), below(4f).apply { leftMargin = dp(20f); bottomMargin = dp(10f) })
        col.addView(button("Play", null) { showHome(); play() }.apply { accent = true })
    } else {
        /* The amber button is this one while nothing is here yet, then the open step's, which then comes first. */
        if (folderFirst) col.addView(button("Add everything at once", "Pick the folder it's all in. Aphelion finds each part and says what is missing.") { pickTree(REQ_COPY) }.apply { accent = true })
    }
    var next: PillButton? = null
    for (step in f.steps) {
        val p = f.problems[step]
        if (step == open) next = openStep(col, step, p, amber = !folderFirst && !f.ready, public)
        else col.addView(button(step.title, if (p == null) f.found[step] else if (store.game.update != null && step.updates() && updateWay() == FolderScan.Way.COMING) "On its way" else if (p.wrong) p.said else null) { showSetup(step) }.apply { if (p == null) value = "✓ Done" })
    }
    if (!folderFirst && !f.ready && !public) col.addView(button("Add everything at once", "Pick a folder with the parts that are missing.") { pickTree(REQ_COPY) })

    val copy = "A copy of ${store.game.name} from your own ${store.game.region} disc"
    infoLine(info, "What you need", if (Bundled.inside(assets)) "$copy. Update 1.20 came with this app: the computer that made it put your copy in, so keep the app to yourself."
        else if (public) "Two things: the game file Aphelion on your computer makes, and a ${copy.drop(2)}. Aphelion has nothing from the game in it."
        else copy + (if (store.game.update != null) ", with update 1.20" else "") + ". Aphelion comes with none of the game's files.")
    infoLine(info, "Room for it", "Adding the game copies about ${store.game.gigabytes()} into this app, and " + Store.size(store.base.usableSpace) + " is free here. To save the space, open The game and choose Use it where it is.")
    if (f.problems[Step.GAME]?.said != Store.NO_GAME) {
        heading(col, "The game's files")
        col.addView(button("Check the files", "Is every one of them there? Copies in the ones that aren't.") { showCheck() })
        col.addView(button("Take the button icons and art again", null) { refreshGlyphs() })
    }
    val amber = next
    if (amber != null) amber.requestFocus() else focusFirst(col)
}

/** The step in full: what it is, where to find it, and its buttons. Returns the amber one, if there is one. */
private fun LauncherActivity.openStep(col: LinearLayout, step: Step, p: Facts.Problem?, amber: Boolean, public: Boolean): PillButton? {
    if (store.game.update != null && step.updates() && p != null && GetUpdate.available) return getStep(col, step, p, amber, public)
    var first: PillButton? = null
    val about = about(store.game).getValue(step)
    fun words(s: String, color: Int, top: Float) = col.addView(text(s, Look.BODY, color), below(top).apply { leftMargin = dp(20f); rightMargin = dp(20f) })
    col.addView(text(step.title, 28f, face = Look.Face.TITLE), below(16f).apply { leftMargin = dp(20f) })
    if (p?.wrong == true) words(p.said, Look.CORAL, 6f)
    words(about.what, Look.MIST, 6f)
    if (step == Step.GAME && p != null) {
        val free = store.base.usableSpace
        val short = (if (store.game.folder.isEmpty()) GAME_NEEDS else store.game.discBytes + (512L shl 20)) - free
        words("Copying it in needs about ${store.game.gigabytes()}, and " + Store.size(free) + " is free on this device." +
            if (short > 0) " Free " + Store.size(short) + " more, or use it where it is." else "", if (short > 0) Look.CORAL else Look.MIST, 6f)
        words("Is it in Download? Android doesn't let an app open the Download folder itself. Choose the file there, or move it into a folder of its own and choose that.", Look.MIST, 6f)
    }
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

/** What the update and its program are, where Get the update brings both. */
private const val GET_HOW = "Aphelion downloads update 1.20 from Sony's servers, the same file a PS3 gets, and opens it on this device. The keys for that aren't in the app: it reads them from " +
    "the public source code of RPCS3, the PS3 emulator, on GitHub, and doesn't keep them. Nothing about you is sent.\n\nYou can leave the app while it runs. If it is cut short, it carries on from where it was."

/** The disc's files (24.2 GB), and the half a gigabyte an import leaves free. */
private const val GAME_NEEDS = 24_163_130_338L + (512L shl 20)

/** The two steps Get the update does. */
private fun Step.updates() = this == Step.UPDATE || this == Step.PROGRAM

/** How the update gets here, for what the player is told about it. */
internal fun LauncherActivity.updateWay() = when {
    !GetUpdate.available -> FolderScan.Way.BY_HAND
    GetUpdate.job(this).state.let { it is UpdateJob.State.Going || it is UpdateJob.State.Waiting } -> FolderScan.Way.COMING
    else -> FolderScan.Way.BUTTON
}

/** The update's step: one button, then how far it is, or why it stopped. */
private fun LauncherActivity.getStep(col: LinearLayout, step: Step, p: Facts.Problem, amber: Boolean, public: Boolean): PillButton? {
    var first: PillButton? = null
    val job = GetUpdate.job(this)
    fun words(s: String, color: Int, top: Float = 6f) = text(s, Look.BODY, color).also { col.addView(it, below(top).apply { leftMargin = dp(20f); rightMargin = dp(20f) }) }
    val row = Flow(this)
    fun add(label: String, kind: PillButton.Kind, act: () -> Unit) { val b = PillButton(this, label, kind, act = act); if (first == null && kind != PillButton.Kind.QUIET) first = b; row.addView(b) }
    fun go(label: String) = add(label, if (amber) PillButton.Kind.NEXT else PillButton.Kind.PLAIN) { getUpdate() }
    col.addView(text(step.title, 28f, face = Look.Face.TITLE), below(16f).apply { leftMargin = dp(20f) })
    when (val now = job.state) {
        is UpdateJob.State.Going -> {
            updateLine = words(now.line, Look.CREAM).apply { accessibilityLiveRegion = android.view.View.ACCESSIBILITY_LIVE_REGION_POLITE }
            updateBar = Bar(this).also { it.part = now.part; col.addView(it, below(10f).apply { leftMargin = dp(20f); rightMargin = dp(20f); height = dp(6f) }) }
            words("You can leave the app meanwhile.", Look.MIST, 10f)
            add("Stop", PillButton.Kind.PLAIN) { job.stop() }
        }
        is UpdateJob.State.Waiting -> {
            words("GitHub, where RPCS3's public source code is, asked for a pause. Aphelion carries on by itself " + soon(now.until) + ", while it is open.", Look.CREAM)
            add("Stop", PillButton.Kind.PLAIN) { job.stop() }
        }
        else -> {
            val ended = now as? UpdateJob.State.Ended
            if (ended != null) words(ended.said, if (ended.problem) Look.CORAL else Look.CREAM) else if (p.wrong) words(p.said, Look.CORAL)
            if (ended == null) words((if (step == Step.UPDATE) "Aphelion plays version 1.20. It downloads the update from Sony's servers, " else "Update 1.20 is here without its program. Aphelion downloads both from Sony's servers, ") +
                GetUpdate.SIZE + ", and gets it ready here." + if (public) " Your game file brings it too." else "", Look.MIST)
            go(if (ended?.byHand == true) "Try again" else if (ended != null || job.begun()) "Carry on" else "Get the update")
            add("Add the files yourself", PillButton.Kind.QUIET) { addUpdateByHand() }
            add("How does this work?", PillButton.Kind.QUIET) { toast(step.title, GET_HOW) }
        }
    }
    col.addView(row, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
        topMargin = dp(8f); bottomMargin = dp(12f); leftMargin = dp(20f - Plate.INSET)
    })
    return first
}

/** For a player who has them already. */
private fun LauncherActivity.addUpdateByHand() = dialog("Add the files yourself", "Choose update 1.20 as Sony sends it: one .pkg file of 14.6 MB. Aphelion opens it here, and only reads the keys for it from GitHub.\n\n" +
    "The folder it installs into, BCUS98124, works too, and so does a .zip of it. If you have decrypted its program, EBOOT.elf, you can add that as well.", arrayOf("Choose file", "Choose folder"),
    arrayOf(Runnable { pickIso() }, Runnable { pickTree(REQ_GAME_UPDATE) }))

/** Get the update, also to carry on: asked first where the connection may cost money. */
internal fun LauncherActivity.getUpdate(anyNetwork: Boolean = false) {
    if (!canChangeGameFiles()) return
    if (!anyNetwork && GetUpdate.metered(this)) {
        dialog("Use this connection?", "The update is a download of " + GetUpdate.SIZE + ", and this connection may cost money, as mobile data does.", arrayOf("Download now", "Not now"),
            arrayOf(Runnable { getUpdate(anyNetwork = true) }, null))
        return
    }
    GetUpdate.start(this, anyNetwork)
    drawSetup(facts ?: Facts.guess(store, steps()), null)
    askToNotify()
}

/** What the update's step shows, but for how far it is: another kind means drawing it again. */
private fun LauncherActivity.updateKind(): Any? = if (GetUpdate.available) GetUpdate.job(this).state.let { if (it is UpdateJob.State.Going) "going" else it } else null

/** The update's download says something new: the screen follows. */
internal fun LauncherActivity.updateChanged() {
    if (gone()) return
    val now = GetUpdate.job(this).state
    if (now is UpdateJob.State.Waiting) carryOnWithUpdate()
    if (screenKey != SETUP_KEY) {
        if (now is UpdateJob.State.Done) refreshFacts { if (atHome && modal == null && starting == null) drawHome(it) }
        return
    }
    /* The same words set again are read out again by a screen reader. */
    if (now is UpdateJob.State.Going) { updateLine?.let { if (it.text.toString() != now.line) it.text = now.line }; updateBar?.part = now.part }
    if (updateKind() == updateShown) return
    if (modal != null) { ui.removeCallbacks(updateRedraw); ui.postDelayed(updateRedraw, 500); return }   /* once the message is closed */
    if (now is UpdateJob.State.Done) { updateShown = now; refreshFacts { if (screenKey == SETUP_KEY && modal == null) drawSetup(it, null) } }
    else drawSetup(facts ?: Facts.guess(store, steps()), null)
}

/** "at 21:04", "tomorrow at 9:12": within a day from now. */
internal fun soon(t: Long, now: Long = System.currentTimeMillis()): String {
    fun dayOf(ms: Long) = java.util.Calendar.getInstance().apply { timeInMillis = ms }.get(java.util.Calendar.DAY_OF_YEAR)
    return (if (dayOf(t) == dayOf(now)) "at " else "tomorrow at ") + java.text.DateFormat.getTimeInstance(java.text.DateFormat.SHORT).format(java.util.Date(t))
}
