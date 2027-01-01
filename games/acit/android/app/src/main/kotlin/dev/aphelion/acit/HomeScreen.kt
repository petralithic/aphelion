package dev.aphelion.acit

import java.io.File
import java.io.IOException
import java.text.DateFormat
import java.util.Calendar
import java.util.Date

/** What the player has to add, in order. */
internal enum class Step(val title: String) {
    FILE("Your game file"), GAME("The game"), UPDATE("Update 1.20"), PROGRAM("The update's program");

    companion object {
        /** An app with the game's program inside. */
        val OWN = listOf(GAME, UPDATE, PROGRAM)
        /** The public app: the game file brings the update too. */
        val PUBLIC = listOf(FILE, GAME)

        /**
         * The steps to show, in order. [get]: the app can get the update itself, so that comes first, as one step for
         * the update and its program; the program is a step of its own only when just that is missing. [updates]: the
         * game needs one; without, its program is the disc's.
         */
        fun order(public: Boolean, get: Boolean, bad: Set<Step>, updates: Boolean = true): List<Step> = when {
            !updates -> (if (public) PUBLIC else listOf(GAME)) + listOf(PROGRAM)
            get -> listOf(UPDATE) + (if (PROGRAM in bad && UPDATE !in bad) listOf(PROGRAM) else emptyList()) + (if (public) PUBLIC else listOf(GAME))
            !public -> OWN
            /* The game file brings the update: asked for on its own only when a file here came without it. */
            FILE in bad -> PUBLIC
            else -> PUBLIC + listOf(UPDATE, PROGRAM).filter { it in bad }
        }
    }
}

/**
 * Where things stand, worked out from the files each time, never remembered: for each step null when
 * it is done or what is missing or wrong, and what was found.
 */
internal class Facts(val problems: Map<Step, Problem>, val found: Map<Step, String>, val lastSave: Long, val mods: Int, val paired: Boolean,
                     val steps: List<Step> = Step.OWN) {
    /** [wrong]: it is there but not usable, as against not added yet. */
    class Problem(val said: String, val wrong: Boolean)

    val ready get() = problems.isEmpty()
    val next get() = steps.firstOrNull { it in problems }
    val done get() = steps.size - problems.size

    companion object {
        /** Reads the files: a second or so the first time, so on a worker thread. */
        fun read(c: LauncherActivity, store: Store): Facts {
            Bundled.install(c.assets, store)
            val bad = LinkedHashMap<Step, Problem>(); val found = HashMap<Step, String>()
            val wanted = GameProgram.wanted(c.assets)
            if (wanted != null) {
                val folder = GameProgram.folder(c.filesDir, store.game)
                val p = GameProgram.problem(folder, wanted)
                if (p != null) bad[Step.FILE] = Problem(p.ifEmpty { "Not added yet." }, p.isNotEmpty())
                else found[Step.FILE] = "Made by Aphelion " + (GameProgram.version(folder) ?: "")
            }
            val data = store.gameDataStatus()
            if (data != "ok") bad[Step.GAME] = Problem(data, data != Store.NO_GAME)
            else found[Step.GAME] = (if (store.game.region == "USA") "The USA disc" else "The ${store.game.region} disc") + if (store.gameRoot() != store.base) ", used from " + store.gameRoot().path else ""
            val updated = store.updateInstalled() || (data == "ok" && try { store.adoptMergedUpdate() } catch (_: IOException) { false })
            if (updated) found[Step.UPDATE] = "Added" else bad[Step.UPDATE] = Problem("Not added yet.", false)
            val elf = store.eboot()
            val why = if (!elf.exists()) "Not added yet." else try { EbootFile.validate(elf); if (EbootFile.isKnown(elf, store.game)) null else if (store.game.update == null) Store.EBOOT_NOT_THE_DISCS else Store.EBOOT_NOT_120 } catch (e: IOException) { Store.ebootInvalid(e.message) }
            if (why == null) found[Step.PROGRAM] = "Added" else bad[Step.PROGRAM] = Problem(why, elf.exists())
            if (bad.isEmpty()) GameCheck.cached(c, store.gameRoot(), elf, store.update()).let { if (it.known() && !it.complete()) bad[Step.GAME] = Problem(it.line(), true) }
            if (Step.UPDATE !in bad && Step.PROGRAM !in bad) GetUpdate.tidy(c)
            val steps = Step.order(wanted != null, GetUpdate.available, bad.keys, store.game.update != null)
            bad.keys.retainAll(steps.toSet())
            val saved = store.saveSlots().maxOfOrNull { File(it, "GAME.SAV").lastModified() } ?: 0L
            return Facts(bad, found, saved, store.enabledMods().size, SaveSync.enabled(store), steps)
        }

        /** What the last start ended on, to show until the files have been read. */
        fun guess(store: Store, steps: List<Step>): Facts {
            val ready = File(store.base, READY).exists()
            return Facts(if (ready) emptyMap() else steps.associateWith { Problem("", false) }, emptyMap(), 0L, 0, false, steps)
        }

        private const val READY = ".setup_done"

        fun keep(store: Store, f: Facts) {
            val flag = File(store.base, READY)
            try { if (f.ready) flag.createNewFile() else flag.delete() } catch (_: IOException) { }
        }
    }
}

/** The steps this app has while nothing is added. */
internal fun LauncherActivity.steps() = Step.order(GameProgram.wanted(assets) != null, GetUpdate.available, Step.entries.toSet(), store.game.update != null)

/** "ok", or what stands between the player and Play: the game first, then the public app's game file. */
internal fun LauncherActivity.playStatus(): String {
    val game = store.gameStatus()
    val wanted = GameProgram.wanted(assets)
    if (game != "ok" || wanted == null) return game
    return GameProgram.problem(GameProgram.folder(filesDir, store.game), wanted)?.ifEmpty { GameProgram.NOT_ADDED } ?: "ok"
}

internal fun LauncherActivity.lastPlayFile() = File(store.base, ".last_play")

/** "today at 21:04", "yesterday at 9:12", "on 3 Dec 2026 at 18:30". */
internal fun day(t: Long, now: Long = System.currentTimeMillis()): String {
    val at = " at " + DateFormat.getTimeInstance(DateFormat.SHORT).format(Date(t))
    fun dayOf(ms: Long) = Calendar.getInstance().apply { timeInMillis = ms }.let { it.get(Calendar.YEAR) * 1000 + it.get(Calendar.DAY_OF_YEAR) }
    return when (dayOf(t)) {
        dayOf(now) -> "today$at"
        dayOf(now - 86_400_000L) -> "yesterday$at"
        else -> "on " + DateFormat.getDateInstance(DateFormat.MEDIUM).format(Date(t)) + at
    }
}

/** What Home shows for [f]. */
internal fun homeState(f: Facts, game: GamesTable.Game, running: Boolean, sync: SyncGate.State?, oddLevels: Int = 0, now: Long = System.currentTimeMillis()): HomeState {
    val name = game.name
    if (running) return HomeState("Carry on", 1f, name, listOf("The game is still running."))
    val step = f.next
    if (step != null) {
        val p = f.problems.getValue(step)
        val count = if (f.done == 0) "Add your own copy of the game to start." else "${f.done} of ${f.steps.size} steps done"
        return HomeState("Set up", f.done / f.steps.size.toFloat(), name,
            if (f.done == 0) listOf(count) else listOf("Next: " + step.title.replaceFirstChar { if (step == Step.UPDATE) 'u' else it.lowercaseChar() }, count),
            if (p.wrong) p.said else null)
    }
    val lines = ArrayList<String>()
    val mods = if (f.mods == 0) null else if (f.mods == 1) "1 mod on" else "${f.mods} mods on"
    listOfNotNull(game.update?.let { "Update " + it.appVer.removePrefix("0") }, mods).joinToString(", ").let { if (it.isNotEmpty()) lines.add(it) }
    if (f.lastSave > 0) lines.add("Last saved " + day(f.lastSave, now))
    if (f.paired) when (sync) {
        SyncGate.State.SYNCED -> lines.add("You have the latest saves from your other device.")
        SyncGate.State.MISSED -> lines.add("Your other device can't be reached, so its latest save may not be here.")
        SyncGate.State.CLOUD -> lines.add("You have the latest saves from your cloud copy. Your other device can't be reached.")
        SyncGate.State.NO_CLOUD -> lines.add("Your cloud copy can't be reached, so your latest save may not be here.")
        null -> lines.add("Looking for newer saves...")
        else -> {}
    }
    if (oddLevels > 0) lines.add((if (oddLevels == 1) "One level file isn't" else "$oddLevels level files aren't") + " the disc's. Settings, Game files says which.")
    return HomeState("Play", 1f, name, lines)
}

/** Home: shown at once from what was last known, and again when the files have been read. */
internal fun LauncherActivity.showHome() {
    drawHome(facts ?: Facts.guess(store, steps()).also { facts = it })
    refreshFacts { if (atHome && modal == null && starting == null) drawHome(it) }
}

/** Reads the files on a worker, then tells [then] on the UI thread, when something changed or was asked for by a screen. */
internal fun LauncherActivity.refreshFacts(then: (Facts) -> Unit) {
    val turn = ++factsTurn
    Thread({
        val f = Facts.read(this, store)
        Facts.keep(store, f)
        ui.post {
            if (gone() || turn != factsTurn) return@post
            facts = f; then(f)
            if (f.ready) getAhead()
        }
    }, "launcher-facts").start()
}

/** With nothing else going on: the backup the next start needs, so Play doesn't wait for it, and the full check of
 *  the level files (a game put in place by hand gets it here). */
private fun LauncherActivity.getAhead() {
    if (!resumed || busy || flow != null || starting != null || gameRunning()) return
    Thread({ try { if (oldGameEnds()) store.backUpForPlay() } catch (_: java.io.IOException) { /* Play makes it, or says why not */ } }, "launcher-backup-ahead").start()
    levels.ahead { ui.post { if (!gone() && atHome && modal == null && starting == null) facts?.let { drawHome(it) } } }
}

internal fun LauncherActivity.drawHome(f: Facts) {
    val state = homeState(f, store.game, gameRunning(), sync.state, levels.odd?.size ?: 0)
    val was = homeShown
    if (atHome && was != null && was.same(state) && wide() == builtWide && root.childCount > 0) return
    val onSun = !atHome || (currentFocus is HomeView.Sun || currentFocus == null)
    val same = openScreen("home", null)
    atHome = true; homeShown = state
    redraw = Runnable { homeShown = null; showHome() }
    padScreen = null
    val v = HomeView(this, state, { homeSun() }, listOfNotNull(if (Games.offered(this).size > 1) "Games" to { showGames() } else null, "Settings" to { showSettings() }, "Saves" to { showSaves() }, "Help" to { showHelp() }))
    v.frame = { intArrayOf(root.width, root.height, root.paddingLeft, root.paddingTop) }
    show(v, false, same)
    if (onSun) v.sun.requestFocus()
}

/** The sun, or Start on a controller: play, or the step that is next. */
internal fun LauncherActivity.homeSun() { if (facts?.ready != false || gameRunning()) play() else showSetup() }

internal fun HomeState.same(o: HomeState) = verb == o.verb && done == o.done && title == o.title && lines == o.lines && problem == o.problem
