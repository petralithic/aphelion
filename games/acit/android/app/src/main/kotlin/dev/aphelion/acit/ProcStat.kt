package dev.aphelion.acit

/** Small bounded parser for proc stat fields 14, 15, 22; handles spaces/parentheses in comm. */
internal class ProcStat(val name: String, val ticks: Long, val started: Long) {
    companion object {
        fun parse(text: String?): ProcStat? {
            if (text == null) return null
            val open = text.indexOf('('); val close = text.lastIndexOf(')')
            if (open < 0 || close <= open) return null
            var user = -1L; var kernel = -1L; var start = -1L; var position = close + 1
            for (field in 3..22) {
                while (position < text.length && text[position].isWhitespace()) position++
                val begin = position
                while (position < text.length && !text[position].isWhitespace()) position++
                if (begin == position) return null
                val value = { text.substring(begin, position).toLongOrNull() }
                when (field) {
                    14 -> user = value() ?: return null
                    15 -> kernel = value() ?: return null
                    22 -> start = value() ?: return null
                }
            }
            if (user < 0 || kernel < 0 || start < 0 || user > Long.MAX_VALUE - kernel) return null
            return ProcStat(text.substring(open + 1, close), user + kernel, start)
        }

        fun percent(now: ProcStat?, previous: ProcStat?, elapsedMs: Long, ticksPerSecond: Long): Float {
            if (now == null || previous == null || now.started != previous.started || now.ticks < previous.ticks ||
                elapsedMs <= 0 || ticksPerSecond <= 0) return Float.NaN
            val percent = (now.ticks - previous.ticks) * 100000.0 / (elapsedMs * ticksPerSecond.toDouble())
            return if (percent.isFinite() && percent <= Float.MAX_VALUE) percent.toFloat() else Float.NaN
        }
    }
}
