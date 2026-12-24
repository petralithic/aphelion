package dev.aphelion.acit

import android.content.Context
import android.os.Build
import android.os.PowerManager
import android.system.Os
import android.system.OsConstants
import java.io.BufferedWriter
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.OutputStreamWriter
import java.io.RandomAccessFile
import java.util.Locale
import kotlin.math.min
import kotlin.math.roundToInt

/** Worker-owned diagnostic sampling. No files are opened for logging unless profiling is enabled. */
internal class PerfProbe(context: Context, filesDir: File) {
    /** wait: of pct, the share spent waiting (the PPU main thread's SPU job waits); NaN = not known. */
    class Busy(val name: String, val pct: Float, val wait: Float = Float.NaN)

    class Snapshot(top: List<Busy>, val processPct: Float, val clocks: String, val gpuBusy: Int, val gpuMhz: Int,
                   val thermal: Int, val headroom: Float, val sampledAtMs: Long) {
        val top: List<Busy> = top.toList()
    }

    private val power = context.getSystemService(Context.POWER_SERVICE) as PowerManager?
    private val log = File(filesDir, "perf_log.csv")
    private val ticksPerSecond: Long = try { Os.sysconf(OsConstants._SC_CLK_TCK) } catch (_: Exception) { -1 }
    private val policies: List<File>
    private val readBuffer = ByteArray(2048)
    private var lastThreads = HashMap<Int, ProcStat>()
    private var nextThreads = HashMap<Int, ProcStat>()
    private var lastProcess: ProcStat? = null
    private var lastMainWaitUs = -1L
    private var lastAt = 0L
    private var writtenBytes = 0L
    private var lastFlush = 0L
    private var logFailed = false
    private var out: BufferedWriter? = null

    init {
        val entries = try { File("/sys/devices/system/cpu/cpufreq").listFiles { _, name -> name.startsWith("policy") } }
                      catch (_: SecurityException) { null }
        policies = entries.orEmpty().sortedBy { it.name }.take(32).map { File(it, "scaling_cur_freq") }
    }

    /** Reset interval baselines when Status closes and profiling is disabled. */
    fun pause() { lastAt = 0; lastProcess = null; lastThreads.clear(); nextThreads.clear(); lastMainWaitUs = -1 }

    /** The PPU main thread spins (WFE) in its SPU job waits on a core of its own, which counts as
     *  running: its row says how much of its share was that wait, from the native snapshot. */
    fun sample(now: Long, nativeState: LongArray? = null): Snapshot {
        val elapsed = if (lastAt > 0) now - lastAt else 0
        var mainTid = 0; var mainWaitUs = -1L
        if (nativeState != null && nativeState.size > NativeBridge.MAIN_TID) {
            mainTid = nativeState[NativeBridge.MAIN_TID].toInt(); mainWaitUs = nativeState[NativeBridge.MAIN_WAIT_US]
        }
        val mainWaitPct = if (lastMainWaitUs >= 0 && mainWaitUs >= lastMainWaitUs && elapsed > 0)
            (mainWaitUs - lastMainWaitUs) / 10f / elapsed else Float.NaN
        lastMainWaitUs = mainWaitUs
        val process = ProcStat.parse(read(File("/proc/self/stat")))
        val processPct = ProcStat.percent(process, lastProcess, elapsed, ticksPerSecond)
        lastProcess = process; lastAt = now
        val top = ArrayList<Busy>(6)
        nextThreads.clear()
        val tasks = try { File("/proc/self/task").listFiles() } catch (_: SecurityException) { null }
        if (tasks != null) for (i in 0 until min(256, tasks.size)) {
            val task = tasks[i]
            val id = task.name.toIntOrNull() ?: continue
            val stat = ProcStat.parse(read(File(task, "stat"))) ?: continue
            nextThreads[id] = stat
            val pct = ProcStat.percent(stat, lastThreads[id], elapsed, ticksPerSecond)
            if (!pct.isFinite()) continue
            var index = 0
            while (index < top.size && top[index].pct >= pct) index++
            val main = id == mainTid && mainTid != 0
            val busy = if (main) Busy("PPU main", pct, if (mainWaitPct.isFinite()) min(mainWaitPct, pct) else Float.NaN)
                       else Busy(stat.name, pct)
            if (index < 6) { top.add(index, busy); if (top.size > 6) top.removeAt(6) }
        }
        val previous = lastThreads; lastThreads = nextThreads; nextThreads = previous
        val clocks = policies.map { readLong(it) }.filter { it > 0 }.joinToString("/") { String.format(Locale.US, "%.1f", it / 1e6) }
        val busy = readLong(File("/sys/class/kgsl/kgsl-3d0/gpu_busy_percentage"))
        val hz = readLong(File("/sys/class/kgsl/kgsl-3d0/gpuclk"))
        val gpuBusy = if (busy in 0..100) busy.toInt() else -1
        val gpuMhz = if (hz > 0 && hz / 1000000 < Int.MAX_VALUE) (hz / 1000000).toInt() else -1
        var thermal = -1
        try {
            if (power != null && Build.VERSION.SDK_INT >= 29) thermal = power.currentThermalStatus
            // One process-wide worker owns this rate limit, including after presentation recreation.
            if (power != null && Build.VERSION.SDK_INT >= 30 && now - lastHeadroomAt >= 10000) {
                lastHeadroomAt = now; recentHeadroom = power.getThermalHeadroom(0)
            }
        } catch (_: RuntimeException) { thermal = -1; recentHeadroom = Float.NaN }
        return Snapshot(top, processPct, if (clocks.isEmpty()) "unavailable" else "$clocks GHz", gpuBusy, gpuMhz,
            thermal, recentHeadroom, now)
    }

    /** Optional bounded diagnostics, called only on the telemetry worker with real interval samples. */
    fun log(frames: FrameTelemetry.Snapshot, facts: Snapshot, now: Long) {
        if (logFailed || !frames.hasFrameSample) return
        try {
            val w = out ?: synchronized(initializedLogs) {
                val append = log.absolutePath in initializedLogs && log.length() > 0
                writtenBytes = if (append) log.length() else 0
                if (writtenBytes >= MAX_LOG_BYTES) { logFailed = true; return }
                val created = BufferedWriter(OutputStreamWriter(FileOutputStream(log, append), Charsets.UTF_8), 16384)
                if (!append) {
                    val header = "seconds,fps,frame_ms,process_pct,thermal,headroom,gpu_busy,gpu_mhz,cpu_ghz,top_threads\n"
                    created.write(header); writtenBytes += header.length
                }
                initializedLogs.add(log.absolutePath); lastFlush = now
                created.also { out = it }
            }
            val threads = facts.top.joinToString(";") { t ->
                t.name.replace(',', ' ').replace(';', ' ').replace('"', '\'').replace('\n', ' ').replace('\r', ' ') +
                    ":" + t.pct.roundToInt() + if (t.wait.isFinite()) " wait " + t.wait.roundToInt() else ""
            }
            val heat = THERMAL.getOrElse(facts.thermal) { "unavailable" }
            val row = String.format(Locale.US, "%d,%.1f,%.1f,%.0f,%s,%.2f,%d,%d,%s,%s\n", now / 1000,
                frames.fps, frames.frameMs, facts.processPct, heat, facts.headroom, facts.gpuBusy, facts.gpuMhz,
                facts.clocks.replace(" GHz", ""), threads)
            writtenBytes += row.toByteArray(Charsets.UTF_8).size
            if (writtenBytes > MAX_LOG_BYTES) { close(); logFailed = true; return }
            w.write(row)
            if (now - lastFlush >= 5000) { w.flush(); lastFlush = now }
        } catch (_: IOException) { close(); logFailed = true }
        catch (_: SecurityException) { close(); logFailed = true }
    }

    fun close() { try { out?.close() } catch (_: IOException) { }; out = null }

    private fun readLong(file: File): Long {
        val value = read(file)?.trim() ?: return -1
        var end = 0
        while (end < value.length && value[end].isDigit()) end++
        if (end == 0) return -1
        return value.substring(0, end).toLongOrNull() ?: -1
    }

    private fun read(file: File): String? = try {
        RandomAccessFile(file, "r").use { input ->
            val count = input.read(readBuffer)
            if (count > 0) String(readBuffer, 0, count, Charsets.UTF_8) else null
        }
    } catch (_: IOException) { null } catch (_: SecurityException) { null }

    companion object {
        val EMPTY = Snapshot(emptyList(), Float.NaN, "unavailable", -1, -1, -1, Float.NaN, 0)
        val THERMAL = arrayOf("none", "light", "moderate", "severe", "critical", "emergency", "shutdown")
        private const val MAX_LOG_BYTES = 32L shl 20
        private val initializedLogs = HashSet<String>()
        private var lastHeadroomAt = -10000L
        private var recentHeadroom = Float.NaN
    }
}
