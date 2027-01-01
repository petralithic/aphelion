package dev.aphelion.acit

import android.content.ClipData
import android.content.ContentValues
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.MediaStore
import android.view.View
import java.io.File
import java.io.IOException
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.math.max
import kotlin.math.min

/* ---- diagnostics -------------------------------------------------------- */

/** Opened from Settings or from Help: [back] returns there. */
internal fun LauncherActivity.showLogs(back: () -> Unit = { showSettings() }) {
    val s = screen(null, "Diagnostics", back)
    redraw = Runnable { showLogs(back) }
    val info = s[0]; val col = s[1]
    fun onOff(name: String, about: String, on: Boolean, set: (Boolean) -> Unit) = col.addView(button(name, about) {
        try { set(!on) } catch (e: Exception) { toast("Diagnostics", e.message) }
        showLogs(back)
    }.apply { value = if (on) "On" else "Off" })
    col.addView(button("Last game log", "See it, save it or send it") { showGameLog { showLogs(back) } })
    onOff("Send logs to my devices", "Each game's log goes to your paired devices by itself, away from home too. It has this device's model, your settings and where the time went in it",
        SaveSync.sendsLogs(store)) { SaveSync.sendLogs(store, it) }
    val pf = File(store.base, "profile.txt")
    if (pf.exists()) col.addView(button("Last measurements", "Where the game's time went") { showProfile { showLogs(back) } })
    heading(col, "From the next start of the game")
    onOff("Full log", "Writes everything to log.txt. A little slower", store.debugFlag().exists()) { if (it) store.debugFlag().mkdirs() else Store.deleteTree(store.debugFlag()) }
    /* off unless asked for: its sampler alone takes about 7% of the game's CPU time (crates/profiler) */
    onOff("Measure performance", "Notes where the time goes every 30 seconds. A little slower", store.setting("APH_PROFILE", "0") == "1") { store.putSetting("APH_PROFILE", if (it) "1" else "0") }
    onOff("Graphics waits", "Adds what the picture waited for to the log", store.setting("RSX_ENG_STATS", "0") == "1") { store.putSetting("RSX_ENG_STATS", if (it) "1" else null) }
    infoLine(info, "Finding a slow spot", "Turn on Measure performance, play the slow part for a minute, quit, then open Last measurements here.")
    val files = listOf(store.log(), File(store.base, "perf_log.csv"), pf).filter { it.exists() }
    infoLine(info, "Files", "Over USB: Android/data/" + packageName + "/files" + files.joinToString("") { "\n" + it.name + ", " + Store.size(it.length()) }, Look.MIST)
    focusFirst(col)
}

/** [text] as a new file in the device's Downloads, which needs no permission; its address there. */
private fun LauncherActivity.toDownloads(what: String, text: String): Pair<String, Uri> {
    val name = "aphelion-" + what + "-" + SimpleDateFormat("yyyy-MM-dd-HHmmss", Locale.US).format(Date()) + ".txt"
    val v = ContentValues()
    v.put(MediaStore.Downloads.DISPLAY_NAME, name)
    v.put(MediaStore.Downloads.MIME_TYPE, "text/plain")
    v.put(MediaStore.Downloads.IS_PENDING, 1)
    val uri = contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, v) ?: throw IOException("Downloads can't be written to")
    try {
        (contentResolver.openOutputStream(uri) ?: throw IOException("Downloads can't be written to")).use { it.write(text.toByteArray()) }
        v.clear()
        v.put(MediaStore.Downloads.IS_PENDING, 0)
        contentResolver.update(uri, v, null, null)
    } catch (e: Exception) {
        contentResolver.delete(uri, null, null)
        throw e
    }
    return name to uri
}

private fun LauncherActivity.saveText(what: String, text: String) =
    try { toast("Saved to Downloads", toDownloads(what, text).first) } catch (e: Exception) { toast("It wasn't saved", e.message) }

/** Sent as a file: apps that keep files refuse plain text. */
private fun LauncherActivity.sendText(what: String, text: String) {
    try {
        val (name, uri) = toDownloads(what, text)
        val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_SUBJECT, name).putExtra(Intent.EXTRA_STREAM, uri)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        send.clipData = ClipData.newRawUri(name, uri)
        startActivity(Intent.createChooser(send, "Send the $what"))
    } catch (e: Exception) { toast("It wasn't sent", e.message) }
}

/** The last run's log: a summary of what matters (device, GPU, errors, how far it got), then its end. */
internal fun LauncherActivity.showGameLog(back: () -> Unit = { showHelp() }) {
    val s = screen(null, "Last game log", back)
    redraw = Runnable { showGameLog(back) }   /* rebuilt as it is when the window changes size */
    val info = s[0]; val col = s[1]
    val t = text("Reading the log", 12f)
    t.typeface = android.graphics.Typeface.MONOSPACE
    t.setTextIsSelectable(true)
    info.addView(t)
    var share = ""
    col.addView(button("Save to Downloads", "As a text file") { if (share.isNotEmpty()) saveText("log", share) })
    col.addView(button("Send", "The same file, with the app you pick") { if (share.isNotEmpty()) sendText("log", share) })
    col.addView(button("Read it again", null) { showGameLog(back) })
    focusFirst(col)
    Thread {
        val runs = readRuns()
        /* With Logging on, the full log.txt is what was asked for: the run reports go first in what is shared. */
        val logOn = store.debugFlag().exists() && store.log().length() > 0
        if (runs != null && !logOn) {
            ui.post { share = runs; t.text = if (runs.length > 60000) runs.substring(0, 60000) + "\n..." else runs }
            return@Thread
        }
        val all = readGameLog()
        val sum = summarizeLog(all)
        val full = (if (runs != null) runs + "\n\n" else "") + sum + "\n\n---- the log's last part ----\n" + all.substring(max(0, all.length - 120000))
        ui.post { share = full; t.text = sum }
    }.start()
}

/** Android's log buffers ([args]: -b, -s), each line dated YYYY-MM-DD HH:mm:ss.mmm (the
 *  options before the filter specs), through [keep] until it returns false. logcat is
 *  stopped then: one left writing into a pipe nobody reads would never exit. */
internal fun LauncherActivity.crashBuffer(vararg args: String, keep: (String) -> Boolean) {
    val p = ProcessBuilder("logcat", "-d", "-v", "time", "-v", "year", *args).redirectErrorStream(true).start()
    try { p.inputStream.bufferedReader().useLines { lines -> for (l in lines) if (!keep(l)) break } }
    finally { p.destroy() }
}

/** The game's run logs (runs/run-YYYYMMDD-HHMMSS.txt, game/main.cpp: the 3 newest are kept),
 *  newest first, each as a diagnostic report: the start (device, driver, settings), every
 *  [perf] (FPS, lows, frame times, heat), audio and error line, and the end; then Android's
 *  crash entries from those runs. Null when the game has written none yet. */
internal fun LauncherActivity.readRuns(): String? {
    val fs = File(store.base, "runs").listFiles { _, n -> n.startsWith("run-") && n.endsWith(".txt") }
    if (fs.isNullOrEmpty()) return null
    fs.sortByDescending { it.name }
    val s = StringBuilder()
    s.append(deviceLines())
    s.append("\nRuns: ").append(min(3, fs.size)).append(", newest first\n")
    val key = Regex("\\[(perf|about|heat|place|limit|sched|gpu-time)\\]|\\[cellAudio\\]|\\[settings\\]|\\[thermal\\]|\\[cellSpurs\\] audio|rror|fail|FAIL|fatal|Fatal|abort|signal|lost|Out of memory|exiting|DIALOG")
    var oldest: String? = null
    for (r in 0 until min(3, fs.size)) {
        val name = fs[r].name
        val lines = try { fs[r].readText().split("\n") }
                    catch (e: Exception) { s.append("\n(").append(name).append(": ").append(e.message).append(")\n"); continue }
        val when_ = if (name.length >= 19) name.substring(4, 8) + "-" + name.substring(8, 10) + "-" + name.substring(10, 12) + " " +
            name.substring(13, 15) + ":" + name.substring(15, 17) + ":" + name.substring(17, 19) else name
        if (name.length >= 19) oldest = when_   /* YYYY-MM-DD HH:mm:ss, as crashBuffer dates its lines */
        val last = lines.lastOrNull()?.trim() ?: ""
        val secs = if (last.indexOf(' ') > 0) last.substring(0, last.indexOf(' ')) else "?"
        s.append("\n======== run ").append(r + 1).append(": started ").append(when_).append(", last line at ").append(secs).append(" s ========\n")
        s.append("---- start ----\n")
        val head = min(lines.size, 120)
        for (i in 0 until head) s.append(clip(lines[i])).append('\n')
        s.append("---- settings, performance, audio, errors ----\n")
        var n = 0
        for (i in head until lines.size) { if (n >= 2500) break; if (key.containsMatchIn(lines[i])) { s.append(clip(lines[i])).append('\n'); n++ } }
        s.append("---- end ----\n")
        for (i in max(head, lines.size - 40) until lines.size) s.append(clip(lines[i])).append('\n')
    }
    /* Android's crash buffer, only entries from these runs (dated YYYY-MM-DD HH:mm:ss, so a year's turn compares right). */
    try {
        val c = StringBuilder()
        val from = oldest
        crashBuffer("-b", "crash") { line ->
            if (from == null || (line.length >= 19 && line.substring(0, 19) >= from)) c.append(clip(line)).append('\n')
            c.length < 200000
        }
        s.append("\n======== Android's crash buffer, these runs only ========\n").append(if (c.isNotEmpty()) c else "(no crash)\n")
    } catch (e: Exception) { s.append("\n(crash buffer: ").append(e.message).append(")\n") }
    return if (s.length > 1500000) s.substring(0, 1500000) + "\n(cut at 1.5 MB)\n" else s.toString()
}

/** Device, screen and app version: the first lines of every report. */
internal fun LauncherActivity.deviceLines(): String {
    val s = StringBuilder()
    s.append("Device: ").append(Build.MANUFACTURER).append(' ').append(Build.MODEL).append(", Android ").append(Build.VERSION.RELEASE)
    if (Build.VERSION.SDK_INT >= 31) s.append(", ").append(Build.SOC_MANUFACTURER).append(' ').append(Build.SOC_MODEL)
    val dm = resources.displayMetrics
    s.append("\nScreen: ").append(dm.widthPixels).append('x').append(dm.heightPixels)
    s.append("\nApp: ").append(version())
    return s.toString()
}

/** The built-in profiler's report (crates/profiler): the last three 30 s windows, newest first. */
internal fun LauncherActivity.showProfile(back: () -> Unit = { showLogs() }) {
    val s = screen(null, "Last measurements", back)
    redraw = Runnable { showProfile(back) }   /* rebuilt as it is when the window changes size */
    val info = s[0]; val col = s[1]
    val pf = File(store.base, "profile.txt")
    val text = try { pf.readText() } catch (_: Exception) { "Nothing measured yet. Turn on Measure performance, play for a minute, quit, and come back." }
    val head = "Device: " + Build.MANUFACTURER + " " + Build.MODEL + ", Android " + Build.VERSION.RELEASE +
        (if (Build.VERSION.SDK_INT >= 31) ", " + Build.SOC_MODEL else "") + ", app " + version()
    val full = head + "\n" + presetName() + " preset, resolution " + value(def("APH_RES_SCALE")!!) + "x\n\n" + text
    val t = text(full, 12f)
    t.typeface = android.graphics.Typeface.MONOSPACE
    t.setTextIsSelectable(true)
    info.addView(t)
    col.addView(button("Save to Downloads", "As a text file") { saveText("measurements", full) })
    col.addView(button("Send", "The same file, with the app you pick") { sendText("measurements", full) })
    focusFirst(col)
}

/** log.txt when logging is on, else the game's own lines from logcat (an app may read its own). */
internal fun LauncherActivity.readGameLog(): String {
    val b = StringBuilder()
    val lf = store.log()
    if (store.debugFlag().exists() && lf.exists() && lf.length() > 0) {
        try {
            val buf = java.io.RandomAccessFile(lf, "r").use { r ->
                val start = max(0L, lf.length() - 600000)
                r.seek(start)
                ByteArray((lf.length() - start).toInt()).also { r.readFully(it) }
            }
            /* A native crash's backtrace is not in log.txt: Android's crash buffer
             * has it. First, dated, so the log's own end stays the last lines. */
            try {
                var first = true
                crashBuffer("-b", "crash") { line ->
                    if (first) { b.append("---- Android's crash buffer (dated; may be earlier runs) ----\n"); first = false }
                    b.append(line).append('\n')
                    b.length < 500000
                }
                if (!first) b.append("---- log.txt ----\n")
            } catch (_: Exception) { }
            b.append(String(buf, Charsets.UTF_8))
            return b.toString()
        } catch (e: Exception) { b.append("(log.txt: ").append(e.message).append(")\n") }
    }
    try {
        /* -b main,system,crash: a native crash's backtrace (DEBUG) is in the crash buffer */
        crashBuffer("-b", "main,system,crash", "-s", "acit:V", "SDL:V", "AndroidRuntime:E",
            "DEBUG:V", "libc:F", "vulkan:V", "Adreno:W", "mali:W") { line ->
            b.append(line).append('\n')
            if (b.length > 2000000) b.delete(0, 500000)
            true
        }
    } catch (e: Exception) { b.append("(logcat: ").append(e.message).append(")\n") }
    return b.toString()
}

internal fun LauncherActivity.summarizeLog(all: String): String {
    val s = StringBuilder(deviceLines())
    var lines = all.split("\n")
    /* Android's crash buffer keeps crashes for days: lines dated more than a day before the
     * newest line are from earlier runs, so they stay out of what follows (counted only).
     * By time, with the year (crashBuffer), so a run past midnight or New Year keeps its start. */
    val dated = Regex("^(\\d{4}-\\d\\d-\\d\\d \\d\\d:\\d\\d:\\d\\d)")
    val fmt = java.text.SimpleDateFormat("yyyy-MM-dd HH:mm:ss", java.util.Locale.US)
    val at = { l: String -> dated.find(l)?.groupValues?.get(1)?.let { d -> try { fmt.parse(d)?.time } catch (_: java.text.ParseException) { null } } }
    val newest = lines.mapNotNull(at).maxOrNull()
    if (newest != null) {
        val (keep, old) = lines.partition { l -> at(l).let { t -> t == null || newest - t <= 24L * 3600 * 1000 } }
        if (old.isNotEmpty()) s.append("\nEarlier runs: ").append(old.size).append(" lines from more than a day before the newest left out")
        lines = keep
    }
    s.append("\nLog lines: ").append(lines.size)
    if (lines.size < 3) { s.append("\n\nThe log is empty: start the game once, then come back here."); return s.toString() }
    val key = Regex("\\[android\\]|\\[RSX vulkan\\]|vulkan|Vulkan|\\[rsx\\]|error|Error|ERROR|fail|FAIL|fatal|FATAL|abort|signal |" +
        "DIALOG|Insufficient|not found|missing|exception|Exception|SIGSEGV|SIGABRT|backtrace|performance hints|\\[prof\\]|" +
        "\\[cellGame\\] title|\\[boot\\]|controller [0-9]|Out of memory|lost|exiting|\\[cellAudio\\] in the last")
    s.append("\n\n---- what matters ----\n")
    var n = 0; var lastStats: String? = null
    for (l in lines) {
        if (l.contains("[rsx-stats]")) { lastStats = l; continue }
        if (n < 80 && key.containsMatchIn(l)) { s.append(clip(l)).append('\n'); n++ }
    }
    if (lastStats != null) s.append("\n---- how far it got (the last frame counters) ----\n").append(clip(lastStats)).append('\n')
    s.append("\n---- the last lines ----\n")
    for (i in max(0, lines.size - 30) until lines.size) s.append(clip(lines[i])).append('\n')
    return s.toString()
}

internal fun clip(l: String) = if (l.length > 600) l.substring(0, 600) + "..." else l
