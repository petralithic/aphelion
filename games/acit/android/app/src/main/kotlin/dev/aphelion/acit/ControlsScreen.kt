package dev.aphelion.acit

import android.content.Intent
import android.os.Build
import android.provider.Settings
import android.view.Gravity
import android.view.InputDevice
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.ImageView
import android.widget.LinearLayout
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/** Connected game controllers, by name. */
internal fun LauncherActivity.controllers(): List<String> {
    val out = ArrayList<String>()
    for (id in InputDevice.getDeviceIds()) {
        val d = InputDevice.getDevice(id)
        if (d == null || d.isVirtual) continue
        val s = d.sources
        if ((s and InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD ||
            (s and InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK)
            if (d.name !in out) out.add(d.name)
    }
    return out
}

/* ---- controls ----------------------------------------------------------- */

/** The on-screen controls as the game draws them (touch_controls.c), at the chosen size and opacity. */
internal class TouchPreview(private val host: LauncherActivity) : View(host) {
    private fun dp(v: Float) = context.dp(v)
    /* x, y (fractions of the frame), radius (of the height), kind: 0 face, 1 d-pad, 2 pill, 3 stick */
    private val L = arrayOf(
        floatArrayOf(0.885f, 0.83f, 0.065f, 0f), floatArrayOf(0.950f, 0.69f, 0.065f, 0f), floatArrayOf(0.820f, 0.69f, 0.065f, 0f), floatArrayOf(0.885f, 0.55f, 0.065f, 0f),
        floatArrayOf(0.330f, 0.73f, 0.050f, 1f), floatArrayOf(0.330f, 0.91f, 0.050f, 1f), floatArrayOf(0.285f, 0.82f, 0.050f, 1f), floatArrayOf(0.375f, 0.82f, 0.050f, 1f),
        floatArrayOf(0.060f, 0.10f, 0.055f, 2f), floatArrayOf(0.060f, 0.26f, 0.055f, 2f), floatArrayOf(0.940f, 0.10f, 0.055f, 2f), floatArrayOf(0.940f, 0.26f, 0.055f, 2f),
        floatArrayOf(0.400f, 0.06f, 0.035f, 2f), floatArrayOf(0.600f, 0.06f, 0.035f, 2f),
        floatArrayOf(0.060f, 0.42f, 0.045f, 2f), floatArrayOf(0.940f, 0.42f, 0.045f, 2f),
        floatArrayOf(0.130f, 0.72f, 0.140f, 3f), floatArrayOf(0.715f, 0.52f, 0.080f, 4f), floatArrayOf(0.715f, 0.80f, 0.100f, 3f))
    private val FACE = intArrayOf(0xFF7DA8FF.toInt(), 0xFFFF6B6B.toInt(), 0xFFF29CE0.toInt(), 0xFF70E0B5.toInt())
    private var size = 0f
    private var opacity = 0f
    private var inset = 0f
    private var raise = 0f
    private var on = false
    private var always = false
    private var triggersTop = false
    private val hide = BooleanArray(19)

    init { refreshSettings() }

    fun refreshSettings() {
        val values = host.store.settings()
        size = previewPercent(values, "APH_TOUCH_SIZE")
        opacity = previewPercent(values, "APH_TOUCH_OPACITY")
        on = values["APH_TOUCH"] != "0"
        always = values["APH_TOUCH"] == "2"
        inset = previewPercent(values, "APH_TOUCH_INSET")
        raise = previewPercent(values, "APH_TOUCH_RAISE")
        triggersTop = values["APH_TOUCH_TRIGGERS_TOP"] != "0"
        /* the groups touch_controls.c hides: d-pad 4-7, shoulders 8-11, SELECT and START 12-13, stick clicks 14-15 */
        val dpad = values["APH_TOUCH_DPAD"] != "0"; val sh = values["APH_TOUCH_SHOULDERS"] != "0"
        val menu = values["APH_TOUCH_MENU"] != "0"; val clicks = values["APH_TOUCH_CLICKS"] != "0"
        val fire = values["APH_TOUCH_FIRE"] == "1"; val rstick = values["APH_TOUCH_RSTICK"] != "0"; val lstick = values["APH_TOUCH_LSTICK"] != "0"
        for (i in hide.indices)
            hide[i] = (i in 4..7 && !dpad) || (i in 8..11 && !sh) || (i in 12..13 && !menu) || (i in 14..15 && !clicks) || (i == 16 && !lstick) || (i == 17 && !fire) || (i == 18 && !rstick)
        invalidate()
    }

    private fun previewPercent(values: Map<String, String>, key: String): Float {
        val d = def(key)!!
        val percent = (values[key] ?: d.def).toFloatOrNull()
        if (percent != null && percent.isFinite() && percent >= 0 && percent <= 200) return percent / 100f
        return d.def.toFloat() / 100f
    }

    override fun onDraw(cv: android.graphics.Canvas) {
        /* a 16:9 frame that fits the view, centred, with a line for the caption under it */
        val room = (height - dp(24f)).toFloat()
        val w = min(width.toFloat(), room * 16f / 9f); val h = w * 9f / 16f; val left = (width - w) / 2; val top = (room - h) / 2
        val fr = android.graphics.RectF(left, top, left + w, top + h)
        cv.drawRect(fr, Acit.fill(0xFF1B2E48.toInt()))
        cv.drawRect(fr, Acit.stroke(Acit.EDGE_DIM, dp(1f).toFloat()))
        // Rendering consumes a settings snapshot; it must never reopen settings.txt.
        val op = opacity
        val a = ((if (on) 255 else 70) * op).roundToInt()
        for (i in L.indices) {
            if (hide[i]) continue
            var px = L[i][0]; var py = if (triggersTop && i in 8..11) L[i xor 1][1] else L[i][1]
            if (i < 12 || i >= 14) px += if (px < 0.5f) inset else -inset
            if (py > 0.5f) py -= raise
            val cx = left + px * w; val cy = top + py * h; val r = L[i][2] * h * size
            val kind = L[i][3].toInt()
            val fillP = Acit.fill(0x38000000); val edgeP = Acit.stroke(0x80FFFFFF.toInt(), dp(1.2f).toFloat())
            fillP.alpha = (0x38 * op * (if (on) 1f else 0.4f)).roundToInt(); edgeP.alpha = (0x80 * op * (if (on) 1f else 0.4f)).roundToInt()
            if (kind == 2) {
                val pr = android.graphics.RectF(cx - r * 1.7f, cy - r, cx + r * 1.7f, cy + r)
                cv.drawRoundRect(pr, r, r, fillP); cv.drawRoundRect(pr, r, r, edgeP)
            } else {
                cv.drawCircle(cx, cy, r, fillP); cv.drawCircle(cx, cy, r, edgeP)
                if (kind == 0) { val g = Acit.stroke(FACE[i], dp(1.5f).toFloat()); g.alpha = a; cv.drawCircle(cx, cy, r * 0.45f, g) }
                if (kind == 3) cv.drawCircle(cx, cy, r * 0.45f, edgeP)
                if (kind == 4) {   /* fire and look: an amber crosshair */
                    val fp = Acit.stroke(Look.CREAM, dp(1.6f).toFloat()); fp.alpha = a
                    cv.drawCircle(cx, cy, r * 0.55f, fp)
                    cv.drawLine(cx, cy - r * 0.85f, cx, cy - r * 0.35f, fp); cv.drawLine(cx, cy + r * 0.35f, cx, cy + r * 0.85f, fp)
                    cv.drawLine(cx - r * 0.85f, cy, cx - r * 0.35f, cy, fp); cv.drawLine(cx + r * 0.35f, cy, cx + r * 0.85f, cy, fp)
                }
            }
        }
        val t = Acit.text(Look.MIST, dp(14f).toFloat(), Acit.bodyFace())
        Acit.fitText(cv, if (!on) "On-screen controls are off" else if (always) "On-screen controls, always shown" else "On-screen controls (hidden while a controller is connected)",
            width / 2f, top + h + dp(18f), width.toFloat(), t)
    }
}

/**
 * The controllers connected now (tap one to test its rumble) and a button to pair
 * one, then the controller, touch and keyboard settings with the touch layout's preview. The detail
 * panel has the live button test and what each PS3 button is on your controller. Rebuilt when a
 * controller connects or goes (padListener).
 */
internal fun LauncherActivity.showControls() {
    val fireR2 = effectiveFireOnR2()
    val swapSh = effectiveSwapShoulders()
    val s = screen(null, "Controls") { showGameSettings(-1) }
    redraw = Runnable { showControls() }   /* rebuilt as it is when the window changes size */
    padScreen = Runnable { showControls() }
    val info = s[0]; val col = s[1]
    val pads = controllerDevices()

    heading(col, "Controllers")
    if (pads.isEmpty()) {
        col.addView(button("No controller connected", "The game shows its touch controls.", null).apply { isEnabled = false })
    } else for (d in pads) col.addView(button(d.name, padDetail(d)) { rumble(d) })
    col.addView(button("Pair a Bluetooth controller", "Opens Android's Bluetooth settings") { openBluetooth() })

    heading(col, "What the buttons do")
    addControlRows(col, "APH_DS_SWAP", "APH_SWAP_SHOULDERS", "APH_DS_RUMBLE", "APH_PROMPT_SWAP", "APH_AIM_ASSIST")
    heading(col, "Hold or press once")
    addControlRows(col, "APH_AIM_MODE", "APH_L1_MODE", "APH_R1_MODE", "APH_R2_MODE")
    heading(col, "Touch controls")
    addControlRows(col, "APH_TOUCH", "APH_TOUCH_SIZE", "APH_TOUCH_OPACITY", "APH_TOUCH_CAM_SENS",
        "APH_TOUCH_FIRE", "APH_TOUCH_LSTICK", "APH_TOUCH_BOOTS_PULL", "APH_TOUCH_RSTICK", "APH_TOUCH_INSET", "APH_TOUCH_RAISE", "APH_TOUCH_DPAD", "APH_TOUCH_SHOULDERS", "APH_TOUCH_TRIGGERS_TOP", "APH_TOUCH_CLICKS", "APH_TOUCH_MENU")
    val pv = TouchPreview(this)
    pv.tag = "preview"
    pv.isFocusable = false
    val pl = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(200f))
    pl.topMargin = dp(4f); pl.bottomMargin = dp(10f)
    col.addView(pv, pl)
    heading(col, "Keyboard and mouse")
    addControlRows(col, "APH_KBM", "APH_KBM_CLICK_ACTIONS", "APH_MOUSE_SENS", "APH_MOUSE_INVERT_Y")
    col.addView(button("Keys", "Which key does what") { showKeyboardBindings() })

    /* the detail panel: the button test and the map */
    tester = infoLine(info, "Test the buttons", if (pads.isEmpty()) "Connect a controller, then press any button or move a stick." else "Press any button or move a stick.")
    infoLine(info, "Where they are on your controller", "The names are a PlayStation controller's.", Look.MIST)
    for (i in PAD_ROWS.indices) {
        val r = LinearLayout(this)
        r.orientation = LinearLayout.HORIZONTAL
        r.gravity = Gravity.CENTER_VERTICAL
        r.setPadding(0, dp(4f), 0, dp(4f))
        val g = glyph(PAD_ROWS[i])
        if (g != null) {
            val iv = ImageView(this); iv.setImageBitmap(g)
            val h = dp(22f); r.addView(iv, LinearLayout.LayoutParams((h * g.width.toFloat() / max(1, g.height)).roundToInt(), h))
        }
        val a = text(PAD_TEXT[i][0], Look.BODY, face = Look.Face.ROW); a.setPadding(dp(8f), 0, 0, 0)
        r.addView(a, LinearLayout.LayoutParams(dp(104f), ViewGroup.LayoutParams.WRAP_CONTENT))
        val where = when (i) {
            4 -> if (swapSh) "Left trigger to look" else "Left bumper to look"
            5 -> if (fireR2 != swapSh) "Right trigger to fire" else "Right bumper to fire"
            6 -> if (swapSh) "Left bumper to strafe and aim" else "Left trigger to strafe and aim"
            7 -> if (fireR2 != swapSh) "Right bumper for the wrench and boost" else "Right trigger for the wrench and boost"
            else -> PAD_TEXT[i][1]
        }
        val w = text(where, Look.SMALL, Look.MIST)
        r.addView(w, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        info.addView(r)
    }
    info.addView(text("The left stick moves, the right one turns the camera. On a Nintendo controller go by the place, not the letter: the bottom button is Cross.", Look.SMALL, Look.MIST), below(12f))
    focusFirst(col)
}

/** The given Controls settings as rows; the fire layout redraws the map, the touch ones the preview. */
internal fun LauncherActivity.addControlRows(col: LinearLayout, vararg keys: String) {
    for (k in keys) {
        val d = def(k)?.takeIf { reads(store.game, k) } ?: continue
        if (plusOnlyOff(k)) continue
        col.addView(object : SettingRow(this, d) {
            override fun changed() {
                if (d.key == "APH_DS_SWAP" || d.key == "APH_SWAP_SHOULDERS") showControls()   /* the mapping table and button labels change */
                else (root.findViewWithTag<View>("preview") as? TouchPreview)?.refreshSettings()
            }
        })
    }
}

/** Connected game controllers. */
internal fun LauncherActivity.controllerDevices(): List<InputDevice> {
    val out = ArrayList<InputDevice>()
    val names = HashSet<String>()
    for (id in InputDevice.getDeviceIds()) {
        val d = InputDevice.getDevice(id) ?: continue
        if (d.isVirtual) continue
        val s = d.sources
        if ((s and InputDevice.SOURCE_GAMEPAD == InputDevice.SOURCE_GAMEPAD || s and InputDevice.SOURCE_JOYSTICK == InputDevice.SOURCE_JOYSTICK)
            && names.add(d.name)) out.add(d)
    }
    return out
}

/** "built-in controls, battery 80%, tap to test rumble", as far as Android tells (it does not say Bluetooth or USB). */
internal fun LauncherActivity.padDetail(d: InputDevice): String {
    val parts = ArrayList<String>()
    try { if (Build.VERSION.SDK_INT >= 29 && !d.isExternal) parts.add("built in") } catch (_: Throwable) { }
    try {
        if (Build.VERSION.SDK_INT >= 31) {
            val b = d.batteryState
            if (b.isPresent && !b.capacity.isNaN()) parts.add("battery " + (b.capacity * 100).roundToInt() + "%")
        }
    } catch (_: Throwable) { }
    parts.add(if (hasRumble(d)) "tap to test rumble" else if (noMotors(d)) "no rumble motors" else "no rumble reported")
    return parts.joinToString(", ")
}

@Suppress("DEPRECATION")
internal fun LauncherActivity.rumble(d: InputDevice) {
    try {
        val v = d.vibrator
        if (v.hasVibrator()) {
            v.vibrate(android.os.VibrationEffect.createOneShot(350, 255))
            tester?.text = "Rumble sent to " + d.name + "."
            return
        }
    } catch (_: Throwable) { }
    if (noMotors(d)) { toast(d.name, "This controller has no rumble motors."); return }
    toast(d.name, "Android reports no rumble motor for this controller. Some Bluetooth controllers rumble only in " +
        "the game, through its own driver.")
}

internal fun LauncherActivity.openBluetooth() {
    try { startActivity(Intent(Settings.ACTION_BLUETOOTH_SETTINGS)) }
    catch (_: Exception) {
        try { startActivity(Intent(Settings.ACTION_SETTINGS)) }
        catch (_: Exception) { toast("Bluetooth", "Open Android's Settings, Connected devices, to pair a controller.") }
    }
}

internal fun LauncherActivity.showKeyboardBindings() {
    val s = screen(null, "Keys") { showControls() }
    redraw = Runnable { showKeyboardBindings() }   /* rebuilt as it is when the window changes size */
    infoLine(s[0], "How to write them", "Up to four keys, with commas between them, such as Space,Return or Left Shift,F. Write none for no key. They count from the next start of the game.")
    infoLine(s[0], "Without a mouse", "Fire and strafe are mouse buttons at first. Give them keys here to play without one.", Look.MIST)
    infoLine(s[0], "With a mouse", "Click the game to turn the camera with the mouse; F1 lets go of it and opens the game's settings. Mouse1 to Mouse5, WheelUp and WheelDown work as keys too.", Look.MIST)
    for (row in KeyboardBindings.ALL) {
        val value = store.setting("APH_BIND_" + row[0], row[2])
        s[1].addView(button(row[1], value.ifEmpty { row[2] }) { editKeyboardBinding(row) })
    }
    s[1].addView(button("Reset the keys", "Every key back to how it came") {
        dialog("Reset the keys?", "Every key goes back to how it came.", arrayOf("Reset", "Cancel"), arrayOf(Runnable {
            try { store.putSettings(KeyboardBindings.defaults()); showKeyboardBindings() }
            catch (e: Exception) { toast("Keyboard bindings", e.message) }
        }, null))
    })
    focusFirst(s[1])
}

internal fun LauncherActivity.editKeyboardBinding(row: Array<String>) {
    val key = "APH_BIND_" + row[0]
    val input = android.widget.EditText(this)
    input.isSingleLine = true
    input.inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
    input.setText(store.setting(key, row[2]))
    input.setSelectAllOnFocus(true)
    val editor = android.app.AlertDialog.Builder(this)
        .setTitle(row[1])
        .setMessage("Up to four key names, separated by commas. Default: " + row[2] + ". Use none to unbind.")
        .setView(input).setPositiveButton("Save", null).setNegativeButton("Cancel", null)
        .setNeutralButton("Restore default") { _, _ ->
            try { store.putSetting(key, null); showKeyboardBindings() }
            catch (e: Exception) { toast("Keyboard bindings", e.message) }
        }.create()
    editor.setOnShowListener {
        editor.getButton(android.app.AlertDialog.BUTTON_POSITIVE).setOnClickListener {
            try {
                val value = KeyboardBindings.normalize(input.text.toString())
                store.putSetting(key, if (value != null && value == row[2]) null else value)
                editor.dismiss(); showKeyboardBindings()
            } catch (e: Exception) { input.error = e.message }
        }
    }
    editor.show()
    input.requestFocus()
    editor.window?.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_VISIBLE)
}

internal val PAD_ROWS = intArrayOf(GlyphCore.CROSS, GlyphCore.CIRCLE, GlyphCore.SQUARE, GlyphCore.TRIANGLE,
    GlyphCore.L1, GlyphCore.R1, GlyphCore.L2, GlyphCore.R2, GlyphCore.L3, GlyphCore.R3, GlyphCore.SELECT, GlyphCore.START)
internal val PAD_TEXT = arrayOf(
    arrayOf("Cross", "A (bottom)"), arrayOf("Circle", "B (right)"), arrayOf("Square", "X (left)"), arrayOf("Triangle", "Y (top), hold for quick select"),
    arrayOf("L1", "Left bumper"), arrayOf("R1", "Right bumper"), arrayOf("L2", "Left trigger"), arrayOf("R2", "Right trigger"),
    arrayOf("L3", "Press the left stick"), arrayOf("R3", "Press the right stick"), arrayOf("Select", "View / Back / Select, the map"),
    arrayOf("Start", "Menu / Start, pause or skip a scene"))
@Suppress("DEPRECATION")
internal fun hasRumble(d: InputDevice) = try { d.vibrator.hasVibrator() } catch (_: Throwable) { false }
/** Pads built without motors: the Xbox Nano Controller (USB 045e:0b4e, Bluetooth 045e:0b4f). */
internal fun noMotors(d: InputDevice) = d.vendorId == 0x045e && (d.productId == 0x0b4e || d.productId == 0x0b4f)
internal fun keyName(code: Int): String = when (code) {
    KeyEvent.KEYCODE_BUTTON_A -> "Cross (A)"
    KeyEvent.KEYCODE_BUTTON_B -> "Circle (B)"
    KeyEvent.KEYCODE_BUTTON_X -> "Square (X)"
    KeyEvent.KEYCODE_BUTTON_Y -> "Triangle (Y)"
    KeyEvent.KEYCODE_BUTTON_L1 -> "L1"
    KeyEvent.KEYCODE_BUTTON_R1 -> "R1"
    KeyEvent.KEYCODE_BUTTON_L2 -> "L2"
    KeyEvent.KEYCODE_BUTTON_R2 -> "R2"
    KeyEvent.KEYCODE_BUTTON_THUMBL -> "L3"
    KeyEvent.KEYCODE_BUTTON_THUMBR -> "R3"
    KeyEvent.KEYCODE_BUTTON_SELECT -> "Select"
    KeyEvent.KEYCODE_BUTTON_START -> "Start"
    KeyEvent.KEYCODE_BUTTON_MODE -> "Home / PS / Xbox (used by the system)"
    KeyEvent.KEYCODE_DPAD_UP -> "D-pad up"
    KeyEvent.KEYCODE_DPAD_DOWN -> "D-pad down"
    KeyEvent.KEYCODE_DPAD_LEFT -> "D-pad left"
    KeyEvent.KEYCODE_DPAD_RIGHT -> "D-pad right"
    else -> KeyEvent.keyCodeToString(code).replace("KEYCODE_", "")
}
