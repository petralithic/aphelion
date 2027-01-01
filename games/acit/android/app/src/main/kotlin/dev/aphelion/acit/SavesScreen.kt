package dev.aphelion.acit

import android.content.Intent
import android.view.WindowManager
import android.widget.TextView
import java.io.File

/** The other devices' saves; a device that was just paired gets the ones here. */
internal fun fetchAndSend(store: Store): String {
    val before = SaveSync.paired(store).mapTo(HashSet()) { it.id }
    val said = SaveSync.fetchNow(store)
    val new = SaveSync.paired(store).filter { it.id !in before }
    if (new.isNotEmpty()) { SaveSync.pushNow(store); justPaired = new.joinToString(" and ") { it.name } }
    return said
}

/** The devices a [fetchAndSend] paired, until the player has been told. */
@Volatile private var justPaired: String? = null

/** The devices the player was asked about since the app started: once is enough. */
private val askedAbout = HashSet<String>()

/** Looks for the player's other devices and their saves while the launcher is open. */
internal fun LauncherActivity.lookForDevices() {
    if (SaveSync.enabled(store) || SaveSync.pairsItself(store)) sync.ahead()
}

/** Save sync has an answer: Home shows it, and the player hears of a new device or is asked about one. */
internal fun LauncherActivity.syncSaid(s: SyncGate.State) {
    if (gone()) return
    val free = resumed && modal == null && starting == null && !busy
    val new = justPaired
    val asks = sync.asks
    if (free && new != null) {
        justPaired = null
        dialog("Your saves now sync with $new", "You can carry on on either device. If that isn't your device, remove it.", arrayOf("OK", "See devices"), arrayOf(null, Runnable { showDevices() }))
    } else if (free && s == SyncGate.State.ASKS && asks != null && askedAbout.add(asks.first)) {
        val answer = { yes: Boolean -> Runnable { Thread { sync.alone { SaveSync.answer(store, asks.first, yes) }; sync.anew() }.start() } }
        dialog("Is ${asks.second} yours?", "It is on this network and has saves of its own. If you say yes on both devices, their saves are put together and stay the same on both.",
            arrayOf("Yes, it's mine", "No", "Later"), arrayOf(answer(true), answer(false), null))
    } else if (free && atHome) facts?.let { drawHome(it) }
    if (s == SyncGate.State.OFF && resumed) lookForDevices()
}

/** The paired devices, and whether new ones pair by themselves. */
internal fun LauncherActivity.showDevices() {
    val paired = SaveSync.paired(store)
    val itself = SaveSync.pairsItself(store)
    val labels = ArrayList<String>(); val acts = ArrayList<Runnable?>()
    for (d in paired) { labels.add("Remove " + d.name); acts.add(Runnable { removeDevice(d) }) }
    labels.add(if (itself) "Stop pairing by itself" else "Pair by itself on this network")
    acts.add(Runnable { changeDevices { SaveSync.pairItself(store, !itself) } })
    labels.add("Pair with a code"); acts.add(Runnable { pairDevice() })
    labels.add("Close"); acts.add(null)
    dialog("Paired devices", (if (paired.isEmpty()) "None yet. " else "") +
        if (itself) "Devices with Aphelion open on the same network pair by themselves. When both have saves, both ask first."
        else "New devices pair only with a code. Devices you have paired still sync.",
        labels.toTypedArray(), acts.toTypedArray(), labels.size - 1)
}

private fun LauncherActivity.removeDevice(d: SaveSync.Device) =
    dialog("Remove ${d.name}?", "Your saves stop syncing with it. The saves on both devices stay as they are.",
        arrayOf("Keep it", "Remove it"), arrayOf(null, Runnable { changeDevices { SaveSync.remove(store, d.id) } }))

/** The copy in the player's own cloud storage: a file of an app such as Google Drive. */
private fun LauncherActivity.showCloudCopy() {
    val doc = SaveSync.cloudDocument(store)
    if (doc != null) {
        dialog("Cloud copy", "Your saves are also kept in " + PickedDocument.name(this, doc) + ". A device that uses the same file has your latest saves even when the others are off.",
            arrayOf("OK", "Stop using it"), arrayOf(null, Runnable { changeCloudCopy(null) }))
        return
    }
    val pick = { action: String, req: Int ->
        val i = Intent(action).addCategory(Intent.CATEGORY_OPENABLE).setType(if (req == REQ_CLOUD_NEW) "application/octet-stream" else "*/*")
        if (req == REQ_CLOUD_NEW) i.putExtra(Intent.EXTRA_TITLE, CloudCopy.NAME)
        try { startActivityForResult(i, req) } catch (_: android.content.ActivityNotFoundException) { toast("Cloud copy", "This device has no file picker.") }
    }
    dialog("Cloud copy", "Keep your saves in a file in your own Google Drive or other storage, so a device has the latest even when the others are off. If another device already made \"" + CloudCopy.NAME + "\", choose that file. Otherwise make a new one.",
        arrayOf("Choose the file", "Make a new one", "Cancel"),
        arrayOf(Runnable { pick(Intent.ACTION_OPEN_DOCUMENT, REQ_CLOUD) }, Runnable { pick(Intent.ACTION_CREATE_DOCUMENT, REQ_CLOUD_NEW) }, null))
}

/** Uses the document from now on, or none, and syncs with it. */
internal fun LauncherActivity.changeCloudCopy(uri: android.net.Uri?) = withDocument("Cloud copy", { showSaves() }) {
    val error = sync.alone { SaveSync.keepInCloud(store, uri) }
    when {
        error.isNotEmpty() -> "That didn't work: " + error.removePrefix("error: ") + "."
        uri == null -> "Your saves aren't copied there any more. The file stays where it is."
        else -> { val said = sync.alone { syncBothWays() }; if (said.startsWith("Already")) "Your saves are in it." else said }
    }
}

/** Changes something about the paired devices with the sync store closed, then shows them again. */
private fun LauncherActivity.changeDevices(work: () -> String) {
    Thread {
        val error = sync.alone(work)
        ui.post { if (!gone()) { if (error.isEmpty()) { showSaves(); showDevices() } else toast("Paired devices", error.removePrefix("error: ")) } }
    }.start()
}

/** Sync now: the other devices' saves in, then ours out. */
internal fun LauncherActivity.syncBothWays(): String {
    val asked = SaveSync.fetchNow(store)
    val moved = (SaveSync.applyFetched(store) + "\n" + SaveSync.pushNow(store)).trim()
    val missed = asked.startsWith("missed")
    return when {
        asked.startsWith("error") -> "Save sync didn't work: " + asked.removePrefix("error: ")
        asked == "missed 0" -> (moved + "\n\nYour cloud copy can't be reached. It is tried again after you play.").trim()
        missed && moved.isEmpty() -> "Your other device is off or out of reach. Open Aphelion on it and try again."
        missed -> moved + "\n\nA paired device is off or out of reach: it gets these the next time both are on."
        else -> moved.ifEmpty { "Already in step." }
    }
}

/** Save sync pairing (docs/save-sync.md): show this phone's ticket, or enter the other device's. */
internal fun LauncherActivity.pairDevice() {
    dialog("Pair a device", "One device shows a code, the other enters it. On a Mac, use the game's menu (F1, then Saves). After that your saves move by themselves.", arrayOf("Show a code", "Enter a code", "Cancel"),
        arrayOf(Runnable { showPairTicket() }, Runnable { enterPairTicket() }, null))
}

/** The code is good for 10 minutes, while this dialog is open; Play ends it too. */
internal fun LauncherActivity.showPairTicket() {
    if (busy) return
    val open = java.util.concurrent.atomic.AtomicBoolean(true)
    var box: android.app.AlertDialog? = null
    Thread {
        val result = sync.alone {
            val ticket = SaveSync.offerTicket(store)
            if (ticket.startsWith("error")) return@alone ticket
            ui.post {
                if (gone() || !open.get()) { open.set(false); return@post }
                val clip = getSystemService(android.content.Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager
                clip.setPrimaryClip(android.content.ClipData.newPlainText("Aphelion pairing code", ticket))
                val view = android.widget.TextView(this)
                view.text = ticket; view.setTextIsSelectable(true); view.setPadding(48, 24, 48, 0)
                box = android.app.AlertDialog.Builder(this).setTitle("Pairing code")
                    .setMessage("It's copied. Enter it on the other device within 10 minutes and keep this open until then. It works once.")
                    .setView(view).setNegativeButton("Cancel", null).setOnDismissListener { open.set(false) }.show()
            }
            SaveSync.waitForPair(600) { !open.get() || sync.wanted }
        }
        ui.post {
            box?.dismiss()
            if (!gone() && result.isNotEmpty()) { showSaves(); toast("Pairing", if (result == "paired") "Paired. Your saves are kept in step with that device now." else result) }
        }
    }.start()
}

internal fun LauncherActivity.enterPairTicket() {
    val input = android.widget.EditText(this)
    input.isSingleLine = true
    input.inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
    input.hint = "meld1..."
    val clip = (getSystemService(android.content.Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager).primaryClip
    val pasted = clip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.text?.toString()?.trim()
    if (pasted != null && pasted.startsWith("meld1")) input.setText(pasted)
    val editor = android.app.AlertDialog.Builder(this)
        .setTitle("Enter the code")
        .setMessage("The one your other device shows.")
        .setView(input).setPositiveButton("Pair", null).setNegativeButton("Cancel", null).create()
    editor.setOnShowListener {
        editor.getButton(android.app.AlertDialog.BUTTON_POSITIVE).setOnClickListener {
            val ticket = input.text.toString().trim()
            if (!ticket.startsWith("meld1")) { input.error = "A code starts with meld1"; return@setOnClickListener }
            editor.dismiss()
            busy = true
            Thread {
                val result = sync.alone { SaveSync.pairWithTicket(store, ticket) }
                ui.post { busy = false; if (!gone()) { showSaves(); toast("Pairing", if (result == "paired") "Paired. Your saves are kept in step with that device now." else result) } }
            }.start()
        }
    }
    editor.show()
    input.requestFocus()
    editor.window?.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_VISIBLE)
}

/* ---- saves -------------------------------------------------------------- */

internal fun LauncherActivity.showSaves() {
    val s = screen(null, "Saves") { showHome() }
    redraw = Runnable { showSaves() }   /* rebuilt as it is when the window changes size */
    val info = s[0]; val col = s[1]
    val slots = store.saveSlots()
    if (slots.isEmpty()) infoLine(info, "Your saves", "None yet. They show here once the game has saved.")
    else infoLine(info, "Your saves", slots.sortedByDescending { File(it, "GAME.SAV").lastModified() }.joinToString("\n") { "Slot " + it.name.substringAfterLast('_') + ", " + day(File(it, "GAME.SAV").lastModified()) })
    val bk = store.backupList()
    infoLine(info, "Backups", if (bk.isEmpty()) "One is made each time you press Play." else "The last " + bk.size + " are kept. The newest is from " + day(bk.last().lastModified()).removePrefix("on ") + ". One is made each time you press Play.", Look.MIST)
    if (SaveSync.enabled(store)) when (sync.state) {
        SyncGate.State.SYNCED -> infoLine(info, "Other devices", "You have the latest saves.", Look.MIST)
        SyncGate.State.MISSED -> infoLine(info, "Other devices", "Off or out of reach. Saves sync the next time both are on.", Look.MIST)
        SyncGate.State.CLOUD -> infoLine(info, "Other devices", "You have the latest saves from your cloud copy. Another device can't be reached.", Look.MIST)
        SyncGate.State.NO_CLOUD -> infoLine(info, "Cloud copy", "Out of reach. It is tried again after you play.", Look.MIST)
        else -> {}
    }
    col.addView(button("Export", "All of them, to a .zip where you like") {
        val i = Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("application/zip")
        i.putExtra(Intent.EXTRA_TITLE, "aphelion-saves.zip")
        startActivityForResult(i, REQ_SAVE_OUT)
    })
    col.addView(button("Import", "From a .zip. Yours are backed up first.") { chooseDocument("application/zip", REQ_SAVE_IN, guard = false) })
    col.addView(button("Back up", "Keep a copy on this device") {
        if (busy || !canChangeGameFiles()) return@button
        busy = true
        Thread {
            val message = try { val made = store.backupSaves("manual"); if (made == null) "There are no saves yet." else "Backed up." }
                          catch (e: Exception) { "The backup didn't work. " + e.message }
            ui.post { busy = false; if (!gone()) { showSaves(); toast("Saves", message) } }
        }.start()
    })
    if (bk.isNotEmpty()) col.addView(button("Restore", "Go back to an earlier backup") { chooseBackup() })
    if (slots.isNotEmpty()) col.addView(button("Delete saves", "Choose which. A copy is kept.") { if (!busy) showDeleteSaves(SaveSync.savesHere(store)) })
    val replaced = SaveSync.replacedSaves(store)
    if (replaced.isNotEmpty()) col.addView(button("Undo a sync", "Go back to a save that was replaced or deleted") { chooseReplaced(replaced) })
    col.addView(button("Paired devices", SaveSync.paired(store).joinToString { it.name }.ifEmpty { "Play on two devices with the same saves" }) { showDevices() })
    val doc = SaveSync.cloudDocument(store)
    col.addView(button("Cloud copy", if (doc == null) "Your saves, even when your other devices are off" else PickedDocument.name(this, doc)) { showCloudCopy() })
    if (SaveSync.enabled(store)) col.addView(button("Sync now", "Bring in the other device's saves and send yours") {
        if (busy || !canChangeGameFiles()) return@button
        busy = true
        Thread {
            val message = sync.alone { syncBothWays() }
            ui.post { busy = false; if (!gone()) { showSaves(); toast("Save sync", message) } }
        }.start()
    })
    focusFirst(col)
}

internal fun LauncherActivity.chooseBackup() {
    if (busy || !canChangeGameFiles()) return
    val bk = store.backupList()
    val newest = bk.reversed()   /* newest first */
    val names = Array(newest.size + 1) { i -> if (i < newest.size) day(newest[i].lastModified()).replaceFirstChar { it.uppercase() } else "Cancel" }
    val acts = Array<Runnable?>(newest.size + 1) { i ->
        if (i == newest.size) null else Runnable {
            if (busy || !canChangeGameFiles()) return@Runnable
            val f = newest[i]
            busy = true
            Thread {
                val m = try { java.io.FileInputStream(f).use { store.importSaves(it) }; "Restored. Your saves from before are backed up too." }
                        catch (e: Exception) { "The restore didn't work. " + e.message }
                ui.post { busy = false; if (!gone()) { showSaves(); toast("Saves", m) } }
            }.start()
        }
    }
    dialog("Restore which one?", "Your saves now are backed up first, so you can come back to them.", names, acts)
}

private fun played(minutes: Int) = if (minutes < 0) "" else "%d:%02d played".format(minutes / 60, minutes % 60)

/** A save in one line: its slot, place, play time and day. */
internal fun saveLine(s: SaveSync.Save) =
    listOf("Slot " + s.slot, s.place, played(s.minutes), day(s.savedAt)).filter { it.isNotBlank() }.joinToString(", ")

/** All but the save made last. */
internal fun allButTheNewest(all: List<SaveSync.Save>): Set<String> {
    val newest = all.maxByOrNull { it.savedAt }?.name
    return all.map { it.name }.filterTo(LinkedHashSet()) { it != newest }
}

/** Chooses among [all] the saves to delete; those in [marked] are chosen. */
internal fun LauncherActivity.showDeleteSaves(all: List<SaveSync.Save>, marked: Set<String> = emptySet()) {
    val s = screen(null, "Delete saves") { showSaves() }
    redraw = Runnable { showDeleteSaves(all, marked) }
    val info = s[0]; val col = s[1]
    infoLine(info, "What happens", "The saves you choose are deleted here" + (if (SaveSync.enabled(store)) " and on your paired devices" else "") + ". A save that is played on after that stays.")
    infoLine(info, "Changed your mind?", "A copy of each is kept: Saves, Undo a sync.", Look.MIST)
    val rest = allButTheNewest(all)
    if (rest.isNotEmpty()) {
        val on = marked == rest
        col.addView(button("All but the newest", if (rest.size == 1) "Chooses 1 save" else "Chooses ${rest.size} saves") { showDeleteSaves(all, if (on) emptySet() else rest) }.apply { chosen = on })
    }
    for (one in all) {
        val on = one.name in marked
        val about = listOf(played(one.minutes), day(one.savedAt)).filter { it.isNotBlank() }.joinToString(", ")
        col.addView(button(listOf("Slot " + one.slot, one.place).filter { it.isNotBlank() }.joinToString(", "), about) {
            showDeleteSaves(all, if (on) marked - one.name else marked + one.name)
        }.apply { chosen = on; value = if (on) "Delete" else "Keep"; testId = "save_" + one.slot })
    }
    val go = all.filter { it.name in marked }
    col.addView(button(if (go.size == 1) "Delete 1 save" else "Delete ${go.size} saves", if (go.isEmpty()) "Choose at least one" else null) { askToDelete(go) }.apply { testId = "delete"; isEnabled = go.isNotEmpty() })
    focusFirst(col)
}

private fun LauncherActivity.askToDelete(go: List<SaveSync.Save>) {
    if (busy || !canChangeGameFiles()) return
    dialog(if (go.size == 1) "Delete this save?" else "Delete these ${go.size} saves?",
        go.joinToString("\n") { saveLine(it) } + "\n\n" + (if (SaveSync.enabled(store)) "They go on your paired devices too. " else "") + "Your saves are backed up first.",
        arrayOf("Keep them", "Delete"), arrayOf(null, Runnable { deleteSaves(go) }))
}

private fun LauncherActivity.deleteSaves(go: List<SaveSync.Save>) {
    if (busy || !canChangeGameFiles()) return
    busy = true
    Thread {
        val error = try { store.backupSaves("before-delete"); sync.alone { SaveSync.delete(store, go) } }
                    catch (e: Exception) { "error: the backup didn't work, so nothing was deleted. " + e.message }
        ui.post {
            busy = false
            if (!gone()) { showSaves(); toast("Saves", if (error.isEmpty()) (if (go.size == 1) "Deleted." else "${go.size} saves deleted.") + " Undo a sync brings them back." else "That didn't work: " + error.removePrefix("error: ") + ".") }
        }
        /* The devices that are on hear of it now, the others with the next sync. */
        if (error.isEmpty()) sync.alone { SaveSync.pushNow(store) }
    }.start()
}

/** The saves that syncs replaced: puts the chosen one back. */
private fun LauncherActivity.chooseReplaced(all: List<SaveSync.Replaced>) {
    if (busy || !canChangeGameFiles()) return
    val names = all.map { r ->
        listOf("Slot " + r.slot, r.place, played(r.minutes), day(r.savedAt), if (r.deleted) "deleted" else "")
            .filter { it.isNotBlank() }.joinToString(", ")
    } + "Cancel"
    val acts = all.map { r ->
        Runnable {
            if (busy || !canChangeGameFiles()) return@Runnable
            busy = true
            Thread {
                val error = sync.alone { SaveSync.putBack(store, r) }
                ui.post {
                    busy = false
                    if (!gone()) { showSaves(); toast("Saves", if (error.isEmpty()) "That save is back in slot ${r.slot}. If another was there, it is in this list now." else "That didn't work: " + error.removePrefix("error: ") + ".") }
                }
            }.start()
        }
    } + null
    dialog("Go back to which save?", "It takes the place of the save in its slot, here and on your other devices.", names.toTypedArray(), acts.toTypedArray())
}
