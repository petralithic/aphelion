package dev.aphelion.acit

import android.content.Intent
import android.view.WindowManager
import android.widget.TextView
import java.io.File

/** Sync now: the other devices' saves in, then ours out. */
internal fun LauncherActivity.syncBothWays(): String {
    val asked = SaveSync.fetchNow(store)
    val moved = (SaveSync.applyFetched(store) + "\n" + SaveSync.pushNow(store)).trim()
    val missed = asked.startsWith("missed")
    return when {
        asked.startsWith("error") -> "Save sync didn't work: " + asked.removePrefix("error: ")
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
        SyncGate.State.SYNCED -> infoLine(info, "Other devices", "In step.", Look.MIST)
        SyncGate.State.MISSED -> infoLine(info, "Other devices", "Off or out of reach. Saves sync the next time both are on.", Look.MIST)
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
    col.addView(button("Pair a device", if (SaveSync.enabled(store)) "Add one more device to keep in step" else "Play on two devices with the same saves") { pairDevice() })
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
