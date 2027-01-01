package dev.aphelion.acit

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.Settings
import android.view.View
import java.io.File
import kotlin.math.max

/* ---- import ------------------------------------------------------------- */

internal fun LauncherActivity.useInPlace() {
    if (Build.VERSION.SDK_INT >= 30 && !Environment.isExternalStorageManager()) {
        toast("Android has to allow this", "On the next screen, let Aphelion use all files. Then come back and choose the folder again.")
        try { startActivity(Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, Uri.parse("package:$packageName"))) }
        catch (_: Exception) { startActivity(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION)) }
        return
    }
    pickTree(REQ_PLACE)
}

internal fun LauncherActivity.openDocument(req: Int, persistable: Boolean) {
    val i = Intent(Intent.ACTION_OPEN_DOCUMENT)
    i.addCategory(Intent.CATEGORY_OPENABLE)
    i.type = "*/*"
    i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or if (persistable) Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION else 0)
    @Suppress("DEPRECATION")
    startActivityForResult(i, req)
}

internal fun LauncherActivity.pickEboot() {
    if (busy || !canChangeGameFiles()) return
    openDocument(REQ_EBOOT, false)
}

internal fun LauncherActivity.pickGameFile() {
    if (busy || !canChangeGameFiles()) return
    openDocument(REQ_GAME_FILE, false)
}

/** Takes the player's game file (GameProgram), then says what is still missing. */
internal fun LauncherActivity.importGameFile(uri: Uri) {
    val wanted = GameProgram.wanted(assets)
    if (busy || wanted == null) return
    busy = true
    working("Adding your game file", "Checking it", stops = false)
    Thread {
        val message = try {
            val from = contentResolver.openInputStream(uri) ?: throw java.io.IOException("The file couldn't be opened.")
            from.use { GameProgram.install(it, GameProgram.folder(filesDir, store.game), wanted, store.game) { dir -> GameProgram.bringUpdate(dir, store) } }
            null
        } catch (e: Exception) { e.message ?: e.toString() }
        ui.post {
            busy = false
            if (gone()) return@post
            facts = null; showSetup()
            if (message != null) toast("The game file wasn't added", message)
        }
    }.start()
}

internal fun LauncherActivity.pickIso() {
    if (busy || !canChangeGameFiles()) return
    openDocument(REQ_ISO, true)
}

internal fun LauncherActivity.pickDiscKey() {
    if (pendingIso == null) { toast("Choose the disc image again", "Then its .dkey when asked."); return }
    openDocument(REQ_DKEY, false)
}

/** Full-file descriptors only: pipes/cloud streams cannot provide random-access disc sectors. */
internal fun LauncherActivity.openSeekable(uri: Uri, what: String): Int {
    val descriptor = contentResolver.openFileDescriptor(uri, "r") ?: throw java.io.IOException("Could not open the selected $what.")
    if (descriptor.statSize < 0) {
        descriptor.close()
        throw java.io.IOException("The selected provider cannot seek this $what. Save it to local device storage first.")
    }
    return descriptor.detachFd()
}

internal fun LauncherActivity.openIso(uri: Uri): IsoImage = IsoImage.open(openSeekable(uri, "ISO"))

/** The zip is read in place through its descriptor, never copied into the app first. */
internal fun LauncherActivity.openZip(uri: Uri): GameZip = GameZip.open(openSeekable(uri, "zip"))

/** What the picked file is by its first bytes ([FolderScan.kind]); a small zip is looked into for a disc key. */
internal fun LauncherActivity.kindOf(uri: Uri): FolderScan.Kind? = try {
    val kind = contentResolver.openInputStream(uri)?.use { FolderScan.kind(Store.readHead(it, 6)) }
    val size = contentResolver.openFileDescriptor(uri, "r")?.use { it.statSize } ?: -1L
    if (kind == FolderScan.Kind.ZIP && size in 0..65536 && keyInZip(uri) != null) FolderScan.Kind.KEY else kind
} catch (_: Exception) { null }

/** Checks a staged game (from an ISO or a zip) and swaps it in as the app's game. */
internal fun LauncherActivity.commitStaged(staged: File, kind: String) {
    try {
        val elf = if (store.privateEboot().isFile) store.privateEboot() else File(staged, "PS3_GAME/USRDIR/EBOOT.elf")
        if (elf.isFile) EbootFile.validate(elf)
        val check = GameCheck.run(this, staged, elf)
        if (!check.known()) throw java.io.IOException("Could not validate the extracted game against this build's file list.")
        for (missing in check.missing) {
            if (missing != "PS3_GAME/USRDIR/EBOOT.elf") throw java.io.IOException("The $kind is incomplete for this build: missing $missing")
        }
        if (cancel) throw java.io.IOException("Import cancelled.")
        GameFiles.isoCommit(store.base.path, staged.path)
    } finally { Store.deleteTree(staged) }
    store.putSetting("GAME", null)
}

/** After a game import: how much, which version it is (does it still need the update),
 *  what is still needed, and the icons and art taken from it. */
internal fun LauncherActivity.importedMessage(copied: Long, progress: CopyProgress): String {
    val levels = checkNewLevels(progress)
    val status = playStatus()
    val version = FolderScan.versionLine(store.gameVersion(), store.updateInstalled(), store.game)
    return "Imported " + Store.size(copied) + ".\n\n" + (if (version != null) version + "\n\n" else "") +
        FolderScan.stillNeeded(status, updateWay()) + levels + "\n" + gameExtras()
}

/** The new copy's level files against the disc's, while the player waits for the import anyway; Stop skips it
 *  and keeps the game ([LevelCheck] then does it in the background). Starts a new paragraph, or is empty. */
internal fun LauncherActivity.checkNewLevels(progress: CopyProgress): String {
    progress.next("Checking the copy. ", "The game is added. If you stop now, this check runs by itself later.")
    val said = levels.now { path, done, total -> progress.update(path, done, total); !cancel }
    return if (said.isEmpty()) "" else "\n\n" + said
}

/** Button icons and key art from a newly imported game (a worker thread). */
internal fun LauncherActivity.gameExtras(): String {
    var result = try { Glyphs.extract(store.gameRoot(), store.glyphs()).toString() + " button icons taken from your game." } catch (_: Exception) { "" }
    result += (if (result.isEmpty()) "" else "\n") + takeArt()
    return result
}

/** Extracts an ISO and makes it the app's game. Throws GameFiles.KeyRequired when the image
 *  needs its .dkey. Returns the bytes copied. */
internal fun LauncherActivity.importIsoNow(uri: Uri, discKey: String?, progress: Importer.Progress): Long = openIso(uri).use { image ->
    if (discKey != null) image.setDiscKey(discKey)
    var copied = 0L
    val staged = image.stage(store.game, store.base) { path, done, total ->
        copied = done
        progress.update(path, done, total)
        !cancel
    }
    commitStaged(staged, "ISO")
    copied
}

/** Imports a zip of the game or of update 1.20 (which one is found in the zip). Returns
 *  whether it was the update, and the bytes copied. */
internal fun LauncherActivity.importZipNow(uri: Uri, progress: Importer.Progress): Pair<Boolean, Long> = openZip(uri).use { zip ->
    var copied = 0L
    val report = GameFiles.Progress { path, done, total ->
        copied = done
        progress.update(path, done, total)
        !cancel
    }
    val update = zip.isUpdate()
    if (update) {
        val dest = store.update()
        val incoming = Importer.updateIncoming(dest)
        zip.stageUpdate(incoming, report)
        if (cancel) { Store.deleteTree(incoming); throw java.io.IOException("Import cancelled.") }
        Importer.installUpdate(incoming, dest)
    } else commitStaged(zip.stage(store.game, store.base, report), "zip")
    update to copied
}

/** A .dkey's text (32 hex digits), at most 256 bytes, also out of the .zip it came in. */
internal fun LauncherActivity.readKey(uri: Uri): String =
    if (kindOf(uri).let { it == FolderScan.Kind.ZIP || it == FolderScan.Kind.KEY }) keyInZip(uri) ?: throw java.io.IOException("There is no .dkey in that .zip.")
    else (contentResolver.openInputStream(uri) ?: throw java.io.IOException("Could not read the selected .dkey."))
        .use { String(Store.readAll(it, 256), Charsets.US_ASCII) }

/** The .dkey inside a small zip (Redump's disc keys come zipped), or null. */
internal fun LauncherActivity.keyInZip(uri: Uri): String? = try {
    (contentResolver.openInputStream(uri) ?: return null).use { FolderScan.keyInZip(it) }
} catch (_: Exception) { null }

/** The game version an ISO holds ("01.00" on the disc), read without its key; null if unreadable. */
internal fun LauncherActivity.isoVersion(uri: Uri): String? = try { openIso(uri).use { it.appVersion() } } catch (_: Exception) { null }

internal fun LauncherActivity.ebootReady(): Boolean = store.eboot().isFile && EbootFile.isKnown(store.eboot(), store.game)

/** Adds an EBOOT.elf found in a picked folder. Null when it was added, else why not. */
internal fun LauncherActivity.addEbootNow(uri: Uri): String? {
    val descriptor = contentResolver.openFileDescriptor(uri, "r") ?: return "could not be opened"
    EbootFile.stage(descriptor.detachFd(), store.privateEboot().parentFile!!).use { candidate ->
        if (!candidate.known(store.game)) return "is not update 1.20's decrypted program (SHA-256 " + candidate.sha256.take(16) + "...)"
        candidate.install(store.privateEboot())
    }
    return null
}

/**
 * Imports from one folder holding whatever the player has: the game (its PS3_GAME folder, a
 * .iso or a .zip), update 1.20 (its folder or .zip, or already merged into the game copy) and
 * EBOOT.elf. Each piece the app still needs is imported, then the player is told what was
 * done, which version the game is, and what is still missing.
 * A part that is already there is left alone unless it is the one to [replace].
 */
internal fun LauncherActivity.runFolderImport(tree: Uri, replace: Step? = null) {
    copying("Adding from your folder") { progress ->
        val done = ArrayList<String>(); val notes = ArrayList<String>()
        val isoVersions = ArrayList<String>()
        var gameAdded = false; var given = false; var locked = false
        try {
            val im = Importer(this, tree)
            val found = im.scan(progress)
            if (found.nothing() && found.packed.isEmpty()) notes.add("Nothing for the game was found in this folder or the folders in it: no PS3_GAME folder, " +
                ".iso, .zip, .pkg, update folder (PARAM.SFO and USRDIR) or EBOOT.elf.")
            val gameZips = ArrayList<FolderScan.Entry>(); val updateZips = ArrayList<FolderScan.Entry>()
            val keys = ArrayList<Pair<FolderScan.Entry, String>>()
            for (k in found.dkeys) try { keys.add(k to readKey(im.uri(k))) } catch (e: Exception) { notes.add(k.path + " was not used: " + e.message) }
            for (z in found.zips) {
                if (z.size in 1..65536) keyInZip(im.uri(z))?.let { keys.add(z to it); continue }
                try { if (openZip(im.uri(z)).use { it.isUpdate() }) updateZips.add(z) else gameZips.add(z) }
                catch (e: Exception) { notes.add(z.path + " was not used: " + e.message) }
            }
            if (store.gameDataStatus() == "ok" && replace != Step.GAME) {
                if (found.game != null || gameZips.isNotEmpty() || found.isos.isNotEmpty())
                    notes.add("A game is already imported, so the game in this folder was not copied again.")
            } else gameAdded = importGameFrom(im, found, gameZips, keys, progress, done, notes, isoVersions)
            if (!cancel && (!store.updateInstalled() || replace == Step.UPDATE)) {
                if (replace != Step.UPDATE && store.adoptMergedUpdate()) done.add("Update 1.20 taken from your game copy, which already has it.")
                else importUpdateFrom(im, found, updateZips, progress, done, notes)
            }
            /* The program is in it too. */
            if (!cancel && (!store.updateInstalled() || !ebootReady())) given = givePackage(found.packages.map { it.path to im.uri(it) }, done, notes)
            if (!cancel && !given && !ebootReady()) {
                for (e in found.eboots) {
                    val why = try { addEbootNow(im.uri(e)) } catch (failure: Exception) { failure.message }
                    if (why == null) { done.add("EBOOT.elf added from " + e.path + "."); break }
                    notes.add(e.path + " " + why)
                }
                locked = GetUpdate.available && !ebootReady() && store.updateInstalled()
                if (found.eboots.isEmpty() && found.encrypted.isNotEmpty() && !locked)
                    notes.add(found.encrypted[0].path + " is encrypted, so it was not used. " + if (GetUpdate.available) "Get the update brings one that is ready."
                        else "Aphelion needs update 1.20's program decrypted, as EBOOT.elf.")
            }
            if (store.gameDataStatus() != "ok") for (p in found.packed.take(1)) notes.add(p.path + " was not used. " + FolderScan.unpackFirst(if (p.name.endsWith(".rar", ignoreCase = true)) FolderScan.Kind.RAR else FolderScan.Kind.SEVEN_ZIP))
        } catch (failure: Exception) {
            notes.add(if (cancel) "Stopped. What was added before that is still here." else "Stopped: " + failure.message)
        }
        val version = store.gameVersion() ?: isoVersions.firstOrNull()
        var message = FolderScan.report(done, notes, FolderScan.versionLine(version, store.updateInstalled(), store.game), playStatus(), updateWay())
        if (gameAdded) message += "\n" + gameExtras() + if (cancel) "" else checkNewLevels(progress)
        then {
            /* An installed update that is still locked is opened too. When it isn't whole it is downloaded, so that asks about
             * mobile data. */
            if (given || locked) GetUpdate.start(this, anyNetwork = given)
            afterImport(message)
        }
    }
}

/** Sony's own package among [files], for the job to open. True when one was taken. */
private fun LauncherActivity.givePackage(files: List<Pair<String, Uri>>, done: MutableList<String>, notes: MutableList<String>): Boolean {
    if (!GetUpdate.available) return false
    val wrong = ArrayList<String>()
    for ((name, uri) in files) {
        val why = GetUpdate.give(this, uri, name)
        if (why == null) { done.add("Update 1.20 added from $name. Aphelion is opening it."); return true }
        wrong.add(why)
    }
    notes.addAll(wrong)
    return false
}

/** The update as Sony sends it, a .pkg, picked as a file: only its keys are fetched, so any connection will do. */
internal fun LauncherActivity.runPackage(uri: Uri) {
    if (!GetUpdate.available) { toast("This app can't open a .pkg", "Add the folder it installs into, BCUS98124, instead."); return }
    copying("Adding the update") {
        val why = GetUpdate.give(this, uri, "That .pkg")
        then {
            if (why == null) GetUpdate.start(this, anyNetwork = true)
            showSetup()
            if (why != null) toast("The update wasn't added", why)
        }
    }
}

/** The game from a folder import: its PS3_GAME folder, else a zip of it, else a .iso (with a
 *  .dkey from the same folder when the image needs one). True when one was imported. */
internal fun LauncherActivity.importGameFrom(im: Importer, found: FolderScan.Found, zips: List<FolderScan.Entry>,
                           keys: List<Pair<FolderScan.Entry, String>>, progress: Importer.Progress,
                           done: MutableList<String>, notes: MutableList<String>, versions: MutableList<String>): Boolean {
    found.game?.let { g ->
        try {
            val n = im.copyInto(store.base, progress, g.id)
            store.putSetting("GAME", null)
            done.add("Game copied from " + g.path.ifEmpty { "the folder you picked" } + " (" + Store.size(n) + ").")
            val check = GameCheck.run(this, store.gameRoot(), store.eboot(), store.update())
            if (check.known() && !check.complete())
                notes.add("That copy is not complete: " + check.line() + " Check the files copies in just the ones that are missing.")
            return true
        } catch (failure: Exception) {
            if (cancel) throw failure
            notes.add(g.path.ifEmpty { "PS3_GAME" } + " was not used: " + failure.message)
        }
    }
    for (z in zips) {
        try {
            val n = importZipNow(im.uri(z), progress).second
            done.add("Game imported from " + z.path + " (" + Store.size(n) + ").")
            return true
        } catch (failure: Exception) {
            if (cancel) throw failure
            notes.add(z.path + " was not used: " + failure.message)
        }
    }
    for (iso in found.isos) {
        val stem = iso.name.substringBeforeLast('.')
        val key = (keys.firstOrNull { it.first.name.substringBeforeLast('.').equals(stem, ignoreCase = true) } ?: keys.firstOrNull())?.second
        isoVersion(im.uri(iso))?.let { versions.add(it) }
        try {
            val n = importIsoNow(im.uri(iso), key, progress)
            done.add("Game imported from " + iso.path + " (" + Store.size(n) + ").")
            return true
        } catch (_: GameFiles.KeyRequired) {
            notes.add(iso.path + if (key == null) " needs its disc key: put its .dkey file (or the .zip it came in) in the same folder and import it again."
                else " did not open with the .dkey found beside it. Check it is the key for this exact disc.")
        } catch (failure: Exception) {
            if (cancel) throw failure
            notes.add(iso.path + " was not used: " + failure.message)
        }
    }
    return false
}

/** Update 1.20 from a folder import: its BCUS98124 folder, else a zip of it. */
internal fun LauncherActivity.importUpdateFrom(im: Importer, found: FolderScan.Found, zips: List<FolderScan.Entry>, progress: Importer.Progress,
                             done: MutableList<String>, notes: MutableList<String>) {
    found.update?.let { u ->
        try {
            im.copyUpdateInto(store.update(), progress, u.id)
            done.add("Update 1.20 copied from " + u.path.ifEmpty { "the folder you picked" } + ".")
            return
        } catch (failure: Exception) {
            if (cancel) throw failure
            notes.add(u.path.ifEmpty { "The folder you picked" } + " was not used as the update: " + failure.message)
        }
    }
    for (z in zips) {
        try {
            importZipNow(im.uri(z), progress)
            done.add("Update 1.20 imported from " + z.path + ".")
            return
        } catch (failure: Exception) {
            if (cancel) throw failure
            notes.add(z.path + " was not used: " + failure.message)
        }
    }
}

internal fun LauncherActivity.runIso(uri: Uri, discKey: Uri?) {
    if (busy) return
    pendingIso = uri
    copying("Copying the game") { progress ->
        try {
            val message = importedMessage(importIsoNow(uri, discKey?.let { readKey(it) }, progress), progress)
            then { pendingIso = null; afterImport(message) }
        } catch (_: GameFiles.KeyRequired) {
            val version = FolderScan.versionLine(isoVersion(uri), store.updateInstalled(), store.game)
            then {
                pendingIso = uri
                showSetup()
                dialog("This disc image is locked", "It needs its disc key, a small .dkey file made when the disc was copied. The .zip it came in works too. The key is used once and not kept." + (if (version != null) "\n\n" + version else ""), arrayOf("Choose the .dkey", "Cancel"),
                    arrayOf(Runnable { pickDiscKey() }, Runnable { pendingIso = null }))
            }
        } catch (failure: Exception) {
            val message = if (cancel) "Stopped. What you had before is still here." else "The disc image couldn't be added. " + failure.message
            then { afterImport(message) }
        }
    }
}

/**
 * Imports a zip of the game (the disc folder, or PS3_GAME at its root, at any depth) or of
 * update 1.20 (PARAM.SFO and USRDIR): which one is found in the zip. Read in place, staged and
 * checked before it replaces anything.
 */
internal fun LauncherActivity.runZip(uri: Uri) {
    copying("Copying from your .zip") { progress ->
        val message = try {
            val (update, copied) = importZipNow(uri, progress)
            if (update) {
                "Update 1.20 imported (" + Store.size(copied) + ").\n\n" + FolderScan.stillNeeded(playStatus(), updateWay())
            } else importedMessage(copied, progress)
        } catch (failure: Exception) {
            if (cancel) "Stopped. What you had before is still here." else "The .zip couldn't be added. " + failure.message
        }
        then { afterImport(message) }
    }
}

internal fun LauncherActivity.importEboot(uri: Uri) {
    if (busy) return
    discardEboot(); busy = true
    Thread {
        try {
            val descriptor = contentResolver.openFileDescriptor(uri, "r") ?: throw java.io.IOException("The selected program could not be opened.")
            val candidate = EbootFile.stage(descriptor.detachFd(), store.privateEboot().parentFile!!)
            ui.post {
                busy = false
                if (gone()) { candidate.close(); return@post }
                pendingEboot = candidate
                if (candidate.known(store.game)) installEboot(candidate)
                else {
                    discardEboot()
                    dialog("This isn't update 1.20's program", "It is a PS3 program, but not the one from update 1.20 of the USA disc. The disc's own is version 1.00 and doesn't work.",
                        if (GetUpdate.available) arrayOf("Get the update", "Choose another file", "Cancel") else arrayOf("Choose another file", "Cancel"),
                        if (GetUpdate.available) arrayOf(Runnable { getUpdate() }, Runnable { pickEboot() }, null) else arrayOf(Runnable { pickEboot() }, null))
                }
            }
        } catch (e: Exception) {
            ui.post { busy = false; if (!gone()) toast("Could not add EBOOT.elf", e.message) }
        }
    }.start()
}

internal fun LauncherActivity.installEboot(candidate: EbootFile.Candidate) {
    busy = true
    Thread {
        val message = try {
            candidate.install(store.privateEboot())
            (if (store.game.update == null) "The game's program is added. " else "The update's program is added. ") + FolderScan.stillNeeded(playStatus(), updateWay())
        } catch (e: Exception) { "Could not install EBOOT.elf: " + e.message }
        finally { candidate.close() }
        ui.post { pendingEboot = null; busy = false; if (!gone()) afterImport(message) }
    }.start()
}

internal fun LauncherActivity.discardEboot() { pendingEboot?.close(); pendingEboot = null }

internal fun LauncherActivity.pickTree(req: Int) {
    if (busy || !canChangeGameFiles()) return
    val i = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
    i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
    @Suppress("DEPRECATION")
    startActivityForResult(i, req)
}

internal fun LauncherActivity.refreshGlyphs() {
    Thread {
        val msg = try { Glyphs.extract(store.gameRoot(), store.glyphs()).toString() + " button icons taken from the game." }
                  catch (e: Exception) { "Could not read the game's font: " + e.message }
        val m = msg + "\n" + takeArt()
        ui.post { showSetup(); toast("Icons and art", m) }
    }.start()
}

/** The game's key art and tile into assets/art, and onto the background (a worker thread). */
internal fun LauncherActivity.takeArt(): String {
    val r = Art.refresh(store)
    val dm = resources.displayMetrics
    val a = Art.keyArt(store, max(dm.widthPixels, dm.heightPixels))
    ui.post { if (!isDestroyed) backdrop.art = a }
    return r
}

/** After an import: the checklist, with what happened; the next missing part is one button away. */
internal fun LauncherActivity.afterImport(result: String?) {
    showSetup()
    val status = playStatus()
    val step = Store.nextStep(status)
    if (GetUpdate.available && store.game.update != null && (step == Store.NextStep.ADD_UPDATE || step == Store.NextStep.ADD_EBOOT)) {
        if (updateWay() == FolderScan.Way.COMING) toast("Set up", result)
        else dialog("Next: update 1.20", result, arrayOf("Get the update", "Later"), arrayOf(Runnable { getUpdate() }, null))
        return
    }
    when (step) {
        Store.NextStep.ADD_UPDATE -> dialog("Next: update 1.20", result, arrayOf("Choose folder", "Later"), arrayOf(Runnable { pickTree(REQ_GAME_UPDATE) }, null))
        Store.NextStep.ADD_EBOOT -> dialog(if (store.game.update == null) "Next: the game's program" else "Next: the update's program", result, arrayOf("Choose EBOOT.elf", "Later"), arrayOf(Runnable { pickEboot() }, null))
        Store.NextStep.ADD_FILE -> dialog("Next: your game file", result, arrayOf("Choose file", "Later"), arrayOf(Runnable { pickGameFile() }, null))
        Store.NextStep.NONE -> if (status == "ok") dialog("Ready to play", result, arrayOf("Play", "Later"), arrayOf(Runnable { showHome(); play() }, Runnable { showHome() }))
            else toast("Set up", result)
    }
}

/**
 * Copies on a thread of its own, with the screen off too ([WorkService]). What [work] returns is run by the
 * launcher there is at the end, or by the next one opened: this one may be closed meanwhile.
 */
private fun LauncherActivity.copying(what: String, work: (CopyProgress) -> (LauncherActivity.() -> Unit)) {
    if (busy) return
    busy = true; cancel = false
    val progress = CopyProgress(what)
    progress.show(this)
    Works.begin(this, progress.work)
    askToNotify()
    Thread {
        val then = work(progress)
        ui.post { progress.end(); busy = false; LauncherActivity.report(then) }
    }.start()
}

/** What a copy ends on, for [copying]. */
private fun then(act: LauncherActivity.() -> Unit) = act

/** A copy under way, over the whole screen: the ring closes by how much is copied, the sun says how
 *  much, and Stop is the only way out. It goes away with the next screen. */
internal class CopyProgress(private val what: String) : Importer.Progress {
    val work = Work(what) { cancel = true; LauncherActivity.now?.let { a -> a.ui.post { a.working?.say("Stopping") } } }
    private var t0 = System.currentTimeMillis()
    private var lastUi = 0L
    private var doing = ""
    @Volatile private var note = "You can use other apps or turn the screen off meanwhile. Nothing you had before is lost if you stop."

    /** On this launcher's screen: the one that began it, or one opened later. */
    fun show(host: LauncherActivity) { current = this; host.working(what); if (work.part >= 0) draw(host) }
    fun end() { current = null; Works.end(work) }

    private fun draw(host: LauncherActivity) { host.working?.progress(work.part, work.line, note) }

    /** The work goes on with something else, counted from the start again. */
    fun next(doing: String, note: String) { this.doing = doing; this.note = note; t0 = System.currentTimeMillis(); lastUi = 0 }

    override fun update(what: String, done: Long, total: Long) {
        val now = System.currentTimeMillis()
        if (total <= 0 || now - lastUi < 250 && done < total) return
        lastUi = now
        val spent = now - t0
        val left = if (done > 0 && spent > 4000 && done < total) ", about " + mins(((total - done) * spent.toDouble() / done).toLong()) + " left" else ""
        work.say(doing + Store.size(done) + " of " + Store.size(total) + left, done.toFloat() / total)
        LauncherActivity.now?.let { a -> a.ui.post { if (current === this) draw(a) } }
    }

    override fun cancelled() = cancel

    companion object {
        /** The main thread's. */
        var current: CopyProgress? = null
            private set
    }
}

/** The whole screen for one piece of work, with Stop when it [stops]. */
internal fun LauncherActivity.working(what: String, line: String = "Looking at the files", stops: Boolean = true): StartingView {
    openScreen(what, null)
    if (!stops) window.addFlags(android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)   /* a copy goes on without it */
    val v = StartingView(this, what, line, null, "Wait") { cancel = true; working?.say("Stopping") }.also { if (!stops) it.stopButton?.visibility = View.GONE }
    working = v
    show(v, false, false)
    if (stops) v.stopButton?.requestFocus()
    return v
}

internal fun LauncherActivity.usePlace(tree: Uri) {
    Thread {
        var result: String?
        try {
            val path = Importer(this, tree).folderPath() ?: throw Exception("That folder isn't on this device, so the game can't be read from it. Copy it in with Choose folder.")
            val previous = store.settings()["GAME"]
            store.putSetting("GAME", path)
            val dataStatus = store.gameDataStatus()
            if (dataStatus != "ok") { store.putSetting("GAME", previous); throw Exception(dataStatus) }
            val st = store.gameStatus()
            var r = "Using the game at\n$path"
            if (st == "ok") {
                r += try { "\n\n" + Glyphs.extract(store.gameRoot(), store.glyphs()) + " button icons taken from the game's font." }
                     catch (e: Exception) { "\n\nButton icons: " + e.message }
                r += "\n" + takeArt()
            }
            result = r + "\n\n" + FolderScan.stillNeeded(playStatus(), updateWay())
        } catch (e: Exception) { result = e.message }
        val r = result
        ui.post { afterImport(r) }
    }.start()
}

/** Every file of the game there? The list, and a repair that copies only what is missing. */
internal fun LauncherActivity.showCheck() {
    val s = screen(null, "The game's files") { showSetup() }
    redraw = Runnable { showCheck() }   /* rebuilt as it is when the window changes size */
    val info = s[0]; val col = s[1]
    val t = infoLine(info, "", "Checking")
    col.addView(button("Copy the missing files", "Pick a complete copy. Only what isn't here is copied.") { pickTree(REQ_REPAIR) })
    col.addView(button("Check again", null) { showCheck() })
    focusFirst(col)
    val gameRoot = store.gameRoot()
    Thread {
        val c = GameCheck.run(this, gameRoot, store.eboot(), store.update())
        ui.post {
            t.text = c.report(40); t.setTextColor(if (c.known() && !c.complete()) Look.CORAL else Look.CREAM)
            val odd = levels.odd
            if (odd == null) infoLine(info, "Level files", "Not all compared with the disc's yet. That runs by itself while Aphelion is open.")
            else if (odd.isNotEmpty()) infoLine(info, "Level files", LevelCheck.said(odd))
        }
    }.start()
}

/** Copies from a complete copy only the files this one lacks (or has at another size). */
internal fun LauncherActivity.runRepair(tree: Uri) {
    val gameRoot = store.gameRoot()
    copying("Copying the missing files") { pr ->
        val result = try {
            val n = Importer(this, tree).repairInto(gameRoot, pr)
            val c = GameCheck.run(this, gameRoot, store.eboot(), store.update())
            if (n > 0 && c.complete()) {
                try { Glyphs.extract(gameRoot, store.glyphs()) } catch (_: Exception) { }
            }
            (if (n == 0L) "Nothing to copy: the folder you picked has no file this copy lacks."
             else "Copied " + Store.size(n) + " of missing files.") + "\n\n" + c.line()
        } catch (e: Exception) { if (cancel) "Stopped. The files copied so far are here." else "The files couldn't be copied. " + e.message }
        then { showCheck(); toast("Game files", result) }
    }
}
