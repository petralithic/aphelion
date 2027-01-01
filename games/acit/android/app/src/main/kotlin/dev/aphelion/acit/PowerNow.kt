package dev.aphelion.acit

import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager

/** The battery as Android gives it, one `name=number` each; what this phone does not give is left out. */
internal object PowerNow {
    fun read(context: Context): String = try {
        val b = context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        val extra = { key: String -> b?.getIntExtra(key, Int.MIN_VALUE)?.takeIf { it != Int.MIN_VALUE } }
        val scale = extra(BatteryManager.EXTRA_SCALE) ?: 100
        val current = (context.getSystemService(Context.BATTERY_SERVICE) as BatteryManager?)
            ?.getLongProperty(BatteryManager.BATTERY_PROPERTY_CURRENT_NOW)
        text(extra(BatteryManager.EXTRA_TEMPERATURE), extra(BatteryManager.EXTRA_VOLTAGE),
            extra(BatteryManager.EXTRA_LEVEL)?.takeIf { scale > 0 }?.let { it * 100 / scale },
            extra(BatteryManager.EXTRA_PLUGGED), current)
    } catch (_: RuntimeException) { "" }

    /** Android gives the lowest number for a property a phone lacks. Some give the voltage in volts or microvolts. */
    fun text(temp: Int?, voltage: Int?, percent: Int?, plugged: Int?, current: Long?): String {
        val mv = voltage?.let { if (it in 1..99) it * 1000 else if (it > 100_000) it / 1000 else it }?.takeIf { it > 0 }
        val now = current?.takeIf { it != Long.MIN_VALUE && it != Int.MIN_VALUE.toLong() }
        return listOf("temp" to temp, "mv" to mv, "percent" to percent, "plugged" to plugged, "current" to now)
            .filter { it.second != null }.joinToString(" ") { "${it.first}=${it.second}" }
    }
}
