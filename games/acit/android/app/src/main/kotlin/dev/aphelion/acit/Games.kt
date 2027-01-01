package dev.aphelion.acit

import android.content.Context
import java.io.File
import java.io.IOException

/** Which game the launcher and the game's process are on: the only one offered, or the player's pick among them. */
internal object Games {
    /** Every game that isn't hidden; never empty, since A Crack in Time is ready. */
    private val shown = GamesTable.GAMES.filter { it.readiness != GamesTable.Readiness.HIDDEN }

    /** The games this app can start. One with a program inside it plays that one only. */
    fun offered(c: Context): List<GamesTable.Game> =
        if (shown.size < 2 || GameProgram.wanted(c.assets) == null) shown.take(1) else shown

    fun pick(id: String, from: List<GamesTable.Game>): GamesTable.Game = from.firstOrNull { it.id == id } ?: from.first()

    fun chosen(c: Context): GamesTable.Game {
        val from = offered(c)
        if (from.size < 2) return from.first()
        return pick(try { file(c).readText().trim() } catch (_: IOException) { "" }, from)
    }

    @Throws(IOException::class)
    fun choose(c: Context, game: GamesTable.Game) = Store.writeText(file(c), game.id)

    private fun file(c: Context) = File(c.filesDir, "chosen-game")
}

/** The list of games, when there is more than one. */
internal fun LauncherActivity.showGames() {
    val col = screen("", "Games") { showHome() }[1]
    redraw = Runnable { showGames() }
    for (game in Games.offered(this)) {
        val early = if (game.readiness == GamesTable.Readiness.EARLY) "Early: expect faults." else null
        col.addView(button(game.name, early) { openGame(game) }.apply { if (game.id == store.game.id) value = "Open now" })
    }
    focusFirst(col)
}

private fun LauncherActivity.openGame(game: GamesTable.Game) {
    if (game.id == store.game.id) { showHome(); return }
    if (busy) { toast("Still copying", "Let the copy finish or stop it, then change games."); return }
    if (gameRunning()) { toast("${store.game.name} is running", "Quit it, then change games."); return }
    try { Games.choose(this, game) } catch (e: IOException) { toast("Could not change games", e.message ?: "Storage can't be written."); return }
    LauncherActivity.forgetGame()
    recreate()
}
