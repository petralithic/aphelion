package dev.aphelion.acit

import android.content.Context
import android.os.SystemClock
import java.io.File

/** A view reads immutable snapshots; all native polling, proc/sys IO and logging stays on one worker. */
internal class CompanionTelemetry(context: Context, filesDir: File, preview: Boolean, loggingEnabled: Boolean) {
    class Snapshot(private val frames: FrameTelemetry.Snapshot, facts: PerfProbe.Snapshot, now: Long, requested: Boolean, nativeState: LongArray?) {
        val bridge = frames.bridge
        val hasFrameSample = frames.hasFrameSample
        val fps = frames.fps
        val frameMs = frames.frameMs
        val presentedFps = frames.presentedFps
        val weapon = frames.weapon
        val sampleWindowMs = frames.sampleWindowMs
        val sampleLowFps10s = frames.sampleLowFps10s
        val sampledAtMs = now
        val hasPerfSample = requested && facts.sampledAtMs > 0
        val perfSampledAtMs = facts.sampledAtMs
        val processPct = facts.processPct
        val clocks: String? = facts.clocks
        val gpuBusy = facts.gpuBusy
        val gpuMhz = facts.gpuMhz
        val thermal = facts.thermal
        val headroom = facts.headroom
        val top: List<PerfProbe.Busy> = facts.top
        private val complete = nativeState != null && nativeState.size >= 13
        val flags = if (complete) nativeState!![4].toInt() else 0
        val levelId = if (complete) nativeState!![5].toInt() else -1
        val inputPhase = if (complete) nativeState!![6].toInt() else 0
        val inputStatus = if (complete) nativeState!![7].toInt() else 0
        val generation = if (complete) nativeState!![8] else 0L
        val snapshotAgeUs = if (complete) nativeState!![9] else -1L
        val transactionFrames = if (complete) nativeState!![10] else 0L
        val wheelPage = if (complete) nativeState!![11].toInt() else -1
        val wheelSlot = if (complete) nativeState!![12].toInt() else -1
        val guestReady = (flags and 64) != 0
        val snapshotFresh = (flags and 2) != 0
        /** weapon ids, -1 empty or unknown */
        val quickSlots = IntArray(NativeBridge.QUICK_SLOT_COUNT).also { slots ->
            val have = nativeState != null && nativeState.size >= NativeBridge.QUICK_SLOTS + slots.size
            for (i in slots.indices) slots[i] = if (have) nativeState!![NativeBridge.QUICK_SLOTS + i].toInt() else -1
        }

        fun historySize() = frames.historySize()
        fun historyAt(index: Int) = frames.historyAt(index)
        fun historyAgeMs(index: Int) = frames.historyAgeMs(index)
        fun thermalName(): String = PerfProbe.THERMAL.getOrElse(thermal) { "unavailable" }
    }

    private val sampler: BoundedSampler<Snapshot>?
    @Volatile private var statusVisible = false

    init {
        // A preview cannot construct a probe, invoke native code, create a worker session or touch logs.
        sampler = if (preview) null else {
            val application = context.applicationContext
            BoundedSampler({
                object : BoundedSampler.Session<Snapshot> {
                    val frames = FrameTelemetry()
                    var probe: PerfProbe? = null
                    var facts = PerfProbe.EMPTY
                    var lastFactsAt = 0L
                    var collecting = false

                    override fun sample(): Snapshot {
                        val now = SystemClock.elapsedRealtime()
                        var nativeState: LongArray? = null
                        try { nativeState = NativeBridge.stats(); frames.accept(nativeState) }
                        catch (_: UnsatisfiedLinkError) { frames.unavailable() }
                        val frame = frames.snapshot()
                        val needed = statusVisible || loggingEnabled
                        if (needed && (!collecting || now - lastFactsAt >= 1000)) {
                            val p = probe ?: PerfProbe(application, filesDir).also { probe = it }
                            facts = p.sample(now, nativeState); lastFactsAt = now
                            if (loggingEnabled) p.log(frame, facts, now)
                        } else if (!needed && collecting) {
                            probe?.pause()
                            facts = PerfProbe.EMPTY
                        }
                        collecting = needed
                        return Snapshot(frame, facts, now, needed, nativeState)
                    }

                    override fun close() { probe?.close() }
                }
            }, EMPTY, 500)
        }
    }

    fun start() { sampler?.start() }
    fun stop() { sampler?.stop() }
    fun setStatusVisible(visible: Boolean) { statusVisible = visible }
    fun snapshot(): Snapshot = sampler?.snapshot() ?: EMPTY

    private companion object {
        val EMPTY = Snapshot(FrameTelemetry().snapshot(), PerfProbe.EMPTY, 0, false, null)
    }
}
