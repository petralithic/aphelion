// Kotlin port of SDL 3.4.22's Android Java glue (zlib license), with Aphelion's pointer capture changes.
@file:Suppress("DEPRECATION") // Vibrator.vibrate(long) and VIBRATOR_SERVICE: the fallbacks upstream keeps.

package org.libsdl.app

import android.content.Context
import android.graphics.Color
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.hardware.lights.Light
import android.hardware.lights.LightState
import android.hardware.lights.LightsManager
import android.hardware.lights.LightsRequest
import android.os.Build
import android.os.VibrationEffect
import android.os.Vibrator
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View

/**
 * Joysticks and haptics. SDL_android.c registers the natives on this class and calls
 * pollInputDevices, joystickSetLED, joystickSetSensorsEnabled, pollHapticDevices, hapticRun,
 * hapticRumble and hapticStop as static methods, so they stay @JvmStatic.
 */
object SDLControllerManager {
    @JvmStatic external fun nativeSetupJNI()

    @JvmStatic external fun nativeAddJoystick(
        deviceId: Int,
        name: String,
        desc: String,
        vendorId: Int,
        productId: Int,
        buttonMask: Int,
        naxes: Int,
        axisMask: Int,
        nhats: Int,
        canRumble: Boolean,
        hasRgbLed: Boolean,
        hasAccelerometer: Boolean,
        hasGyroscope: Boolean,
    )

    @JvmStatic external fun nativeRemoveJoystick(deviceId: Int)

    @JvmStatic external fun nativeAddHaptic(deviceId: Int, name: String)

    @JvmStatic external fun nativeRemoveHaptic(deviceId: Int)

    @JvmStatic external fun onNativePadDown(deviceId: Int, keycode: Int, scancode: Int): Boolean

    @JvmStatic external fun onNativePadUp(deviceId: Int, keycode: Int, scancode: Int): Boolean

    @JvmStatic external fun onNativeJoy(deviceId: Int, axis: Int, value: Float)

    @JvmStatic external fun onNativeHat(deviceId: Int, hatId: Int, x: Int, y: Int)

    @JvmStatic external fun onNativeJoySensor(deviceId: Int, sensorType: Int, sensorTimestamp: Long, x: Float, y: Float, z: Float)

    private var mJoystickHandler: SDLJoystickHandler? = null
    private var mHapticHandler: SDLHapticHandler? = null

    @JvmStatic
    fun initialize() {
        if (mJoystickHandler == null) mJoystickHandler = SDLJoystickHandler()
        if (mHapticHandler == null) {
            mHapticHandler = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) SDLHapticHandlerApi31() else SDLHapticHandler()
        }
    }

    @JvmStatic
    fun handleJoystickMotionEvent(event: MotionEvent): Boolean = mJoystickHandler?.handleMotionEvent(event) ?: false

    /** Called by SDL through JNI. */
    @JvmStatic
    fun pollInputDevices() {
        mJoystickHandler?.pollInputDevices()
    }

    /** Called by SDL through JNI. */
    @JvmStatic
    fun joystickSetLED(deviceId: Int, red: Int, green: Int, blue: Int) {
        mJoystickHandler?.setLED(deviceId, red, green, blue)
    }

    /** Called by SDL through JNI. */
    @JvmStatic
    fun joystickSetSensorsEnabled(deviceId: Int, enabled: Boolean) {
        mJoystickHandler?.setSensorsEnabled(deviceId, enabled)
    }

    /** Called by SDL through JNI. */
    @JvmStatic
    fun pollHapticDevices() {
        mHapticHandler?.pollHapticDevices()
    }

    /** Called by SDL through JNI. */
    @JvmStatic
    fun hapticRun(deviceId: Int, intensity: Float, length: Int) {
        mHapticHandler?.run(deviceId, intensity, length)
    }

    /** Called by SDL through JNI. */
    @JvmStatic
    fun hapticRumble(deviceId: Int, lowFrequencyIntensity: Float, highFrequencyIntensity: Float, length: Int) {
        mHapticHandler?.rumble(deviceId, lowFrequencyIntensity, highFrequencyIntensity, length)
    }

    /** Called by SDL through JNI. */
    @JvmStatic
    fun hapticStop(deviceId: Int) {
        mHapticHandler?.stop(deviceId)
    }

    /** Whether a device may be an SDL joystick. Called for every button press, so it doesn't log. */
    @JvmStatic
    fun isDeviceSDLJoystick(deviceId: Int): Boolean {
        // Only nonnegative ids: VIRTUAL_KEYBOARD is -1.
        if (deviceId < 0) return false
        val sources = InputDevice.getDevice(deviceId)?.sources ?: return false
        return (sources and InputDevice.SOURCE_CLASS_JOYSTICK) != 0 ||
            (sources and InputDevice.SOURCE_DPAD) == InputDevice.SOURCE_DPAD ||
            (sources and InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD
    }
}

/** Joystick devices: axes, hats, lights and motion sensors. */
internal class SDLJoystickHandler {
    private class SDLJoystick(
        val deviceId: Int,
        val name: String,
        val desc: String,
        val axes: List<InputDevice.MotionRange>,
        val hats: List<InputDevice.MotionRange>,
        val lights: List<Light>,
    ) {
        var lightsSession: LightsManager.LightsSession? = null
        var sensorManager: SensorManager? = null
        var sensorListener: SDLJoySensorListener? = null
        var accelerometerSensor: Sensor? = null
        var gyroscopeSensor: Sensor? = null
    }

    private val mJoysticks = ArrayList<SDLJoystick>()

    /** Adds and removes input devices. */
    @Synchronized
    fun pollInputDevices() {
        val deviceIds = InputDevice.getDeviceIds()

        for (deviceId in deviceIds) {
            if (!SDLControllerManager.isDeviceSDLJoystick(deviceId) || getJoystick(deviceId) != null) continue
            val device = InputDevice.getDevice(deviceId) ?: continue

            val axes = ArrayList<InputDevice.MotionRange>()
            val hats = ArrayList<InputDevice.MotionRange>()
            val seenAxes = HashSet<Int>()
            for (range in device.motionRanges.sortedWith(compareBy { axisSortKey(it.axis) })) {
                if ((range.source and InputDevice.SOURCE_CLASS_JOYSTICK) != 0 && seenAxes.add(range.axis)) {
                    if (range.axis == MotionEvent.AXIS_HAT_X || range.axis == MotionEvent.AXIS_HAT_Y) hats.add(range) else axes.add(range)
                }
            }

            var canRumble = false
            var hasRgbLed = false
            var hasAccelerometer = false
            var hasGyroscope = false
            val lights = ArrayList<Light>()
            var lightsSession: LightsManager.LightsSession? = null
            var sensorManager: SensorManager? = null
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                canRumble = device.vibratorManager.vibratorIds.isNotEmpty()
                val lightsManager = device.lightsManager
                lightsManager.lights.filterTo(lights) { it.hasRgbControl() }
                if (lights.isNotEmpty()) {
                    lightsSession = lightsManager.openSession()
                    hasRgbLed = true
                }
                sensorManager = device.sensorManager
            }

            val joystick = SDLJoystick(deviceId, device.name, joystickDescriptor(device), axes, hats, lights)
            joystick.lightsSession = lightsSession
            if (sensorManager != null) {
                joystick.sensorManager = sensorManager
                joystick.sensorListener = SDLJoySensorListener(deviceId)
                joystick.accelerometerSensor = sensorManager.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)
                joystick.gyroscopeSensor = sensorManager.getDefaultSensor(Sensor.TYPE_GYROSCOPE)
                hasAccelerometer = joystick.accelerometerSensor != null
                hasGyroscope = joystick.gyroscopeSensor != null
            }

            mJoysticks.add(joystick)
            SDLControllerManager.nativeAddJoystick(
                deviceId, joystick.name, joystick.desc, device.vendorId, device.productId,
                buttonMask(device), axes.size, axisMask(axes), hats.size / 2, canRumble, hasRgbLed,
                hasAccelerometer, hasGyroscope,
            )
        }

        // Removed devices.
        val present = deviceIds.toSet()
        val removed = mJoysticks.filter { it.deviceId !in present }
        for (joystick in removed) {
            SDLControllerManager.nativeRemoveJoystick(joystick.deviceId)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                try {
                    joystick.lightsSession?.close()
                } catch (_: Exception) {
                    // The session may already be unregistered when the device disconnects.
                }
                joystick.lightsSession = null
            }
            mJoysticks.remove(joystick)
        }
    }

    @Synchronized
    private fun getJoystick(deviceId: Int): SDLJoystick? = mJoysticks.firstOrNull { it.deviceId == deviceId }

    /** Handles [event]; always reports it processed. */
    fun handleMotionEvent(event: MotionEvent): Boolean {
        if (event.actionMasked != MotionEvent.ACTION_MOVE) return true
        val joystick = getJoystick(event.deviceId) ?: return true
        val pointerIndex = event.actionIndex
        joystick.axes.forEachIndexed { i, range ->
            // Normalize the value to -1...1.
            val value = (event.getAxisValue(range.axis, pointerIndex) - range.min) / range.range * 2.0f - 1.0f
            SDLControllerManager.onNativeJoy(joystick.deviceId, i, value)
        }
        for (i in 0 until joystick.hats.size / 2) {
            val hatX = Math.round(event.getAxisValue(joystick.hats[2 * i].axis, pointerIndex))
            val hatY = Math.round(event.getAxisValue(joystick.hats[2 * i + 1].axis, pointerIndex))
            SDLControllerManager.onNativeHat(joystick.deviceId, i, hatX, hatY)
        }
        return true
    }

    private fun joystickDescriptor(device: InputDevice): String = device.descriptor?.takeIf { it.isNotEmpty() } ?: device.name

    fun setLED(deviceId: Int, red: Int, green: Int, blue: Int) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        val joystick = getJoystick(deviceId) ?: return
        val session = joystick.lightsSession ?: return
        if (joystick.lights.isEmpty()) return
        val request = LightsRequest.Builder()
        val state = LightState.Builder().setColor(Color.rgb(red, green, blue)).build()
        for (light in joystick.lights) {
            if (light.hasRgbControl()) request.addLight(light, state)
        }
        session.requestLights(request.build())
    }

    fun setSensorsEnabled(deviceId: Int, enabled: Boolean) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        val joystick = getJoystick(deviceId) ?: return
        val manager = joystick.sensorManager ?: return
        val listener = joystick.sensorListener ?: return
        for (sensor in listOfNotNull(joystick.accelerometerSensor, joystick.gyroscopeSensor)) {
            if (enabled) {
                SDLSensorManager.registerListener(manager, listener, sensor, SensorManager.SENSOR_DELAY_GAME)
            } else {
                SDLSensorManager.unregisterListener(manager, listener, sensor)
            }
        }
    }

    private companion object {
        /**
         * Sort order for axes. Some controllers (the Moga Pro 2) report AXIS_GAS for the right trigger
         * and AXIS_BRAKE for the left, so those swap. AXIS_Z sorts between AXIS_RY and AXIS_RZ, giving
         * X/Y, RX/RY, Z/RZ: right for Xbox-like pads with the right stick on RX/RY and the triggers on
         * Z/RZ. Pads using AXIS_LTRIGGER/AXIS_RTRIGGER are unaffected.
         */
        fun axisSortKey(axis: Int): Int {
            val swapped = when (axis) {
                MotionEvent.AXIS_GAS -> MotionEvent.AXIS_BRAKE
                MotionEvent.AXIS_BRAKE -> MotionEvent.AXIS_GAS
                else -> axis
            }
            return when {
                swapped == MotionEvent.AXIS_Z -> MotionEvent.AXIS_RZ - 1
                swapped > MotionEvent.AXIS_Z && swapped < MotionEvent.AXIS_RZ -> swapped - 1
                else -> swapped
            }
        }

        /** The axis mask as SDL always computed it (2, 4 or 6 axes), plus a bit when axisSortKey reordered Z. */
        fun axisMask(ranges: List<InputDevice.MotionRange>): Int {
            var mask = 0
            if (ranges.size >= 2) mask = mask or 0x0003 // LEFTX | LEFTY
            if (ranges.size >= 4) mask = mask or 0x000c // RIGHTX | RIGHTY
            if (ranges.size >= 6) mask = mask or 0x0030 // LEFT_TRIGGER | RIGHT_TRIGGER
            // This bit disables outdated gamecontrollerdb.txt mappings.
            val haveZ = ranges.any { it.axis == MotionEvent.AXIS_Z }
            val havePastZBeforeRz = ranges.any { it.axis > MotionEvent.AXIS_Z && it.axis < MotionEvent.AXIS_RZ }
            if (haveZ && havePastZBeforeRz) mask = mask or 0x8000
            return mask
        }

        private val BUTTON_KEYS = intArrayOf(
            KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_BUTTON_B, KeyEvent.KEYCODE_BUTTON_X, KeyEvent.KEYCODE_BUTTON_Y,
            KeyEvent.KEYCODE_BACK, KeyEvent.KEYCODE_MENU, KeyEvent.KEYCODE_BUTTON_MODE, KeyEvent.KEYCODE_BUTTON_START,
            KeyEvent.KEYCODE_BUTTON_THUMBL, KeyEvent.KEYCODE_BUTTON_THUMBR, KeyEvent.KEYCODE_BUTTON_L1, KeyEvent.KEYCODE_BUTTON_R1,
            KeyEvent.KEYCODE_DPAD_UP, KeyEvent.KEYCODE_DPAD_DOWN, KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_DPAD_RIGHT,
            KeyEvent.KEYCODE_BUTTON_SELECT, KeyEvent.KEYCODE_DPAD_CENTER,
            // These don't map into any SDL controller buttons directly.
            KeyEvent.KEYCODE_BUTTON_L2, KeyEvent.KEYCODE_BUTTON_R2, KeyEvent.KEYCODE_BUTTON_C, KeyEvent.KEYCODE_BUTTON_Z,
            KeyEvent.KEYCODE_BUTTON_1, KeyEvent.KEYCODE_BUTTON_2, KeyEvent.KEYCODE_BUTTON_3, KeyEvent.KEYCODE_BUTTON_4,
            KeyEvent.KEYCODE_BUTTON_5, KeyEvent.KEYCODE_BUTTON_6, KeyEvent.KEYCODE_BUTTON_7, KeyEvent.KEYCODE_BUTTON_8,
            KeyEvent.KEYCODE_BUTTON_9, KeyEvent.KEYCODE_BUTTON_10, KeyEvent.KEYCODE_BUTTON_11, KeyEvent.KEYCODE_BUTTON_12,
            KeyEvent.KEYCODE_BUTTON_13, KeyEvent.KEYCODE_BUTTON_14, KeyEvent.KEYCODE_BUTTON_15, KeyEvent.KEYCODE_BUTTON_16,
        )

        /** SDL button bits for BUTTON_KEYS, in the same order. */
        private val BUTTON_MASKS = intArrayOf(
            1 shl 0, // A -> A
            1 shl 1, // B -> B
            1 shl 2, // X -> X
            1 shl 3, // Y -> Y
            1 shl 4, // BACK -> BACK
            1 shl 6, // MENU -> START
            1 shl 5, // MODE -> GUIDE
            1 shl 6, // START -> START
            1 shl 7, // THUMBL -> LEFTSTICK
            1 shl 8, // THUMBR -> RIGHTSTICK
            1 shl 9, // L1 -> LEFTSHOULDER
            1 shl 10, // R1 -> RIGHTSHOULDER
            1 shl 11, // DPAD_UP -> DPAD_UP
            1 shl 12, // DPAD_DOWN -> DPAD_DOWN
            1 shl 13, // DPAD_LEFT -> DPAD_LEFT
            1 shl 14, // DPAD_RIGHT -> DPAD_RIGHT
            1 shl 4, // SELECT -> BACK
            1 shl 0, // DPAD_CENTER -> A
            1 shl 15, // L2
            1 shl 16, // R2
            1 shl 17, // C
            1 shl 18, // Z
            1 shl 20, // 1
            1 shl 21, // 2
            1 shl 22, // 3
            1 shl 23, // 4
            1 shl 24, // 5
            1 shl 25, // 6
            1 shl 26, // 7
            1 shl 27, // 8
            1 shl 28, // 9
            1 shl 29, // 10
            1 shl 30, // 11
            1 shl 31, // 12
            // Out of room: 13 to 16 set every bit, as upstream does.
            -1, -1, -1, -1,
        )

        fun buttonMask(device: InputDevice): Int {
            val hasKeys = device.hasKeys(*BUTTON_KEYS)
            var mask = 0
            for (i in BUTTON_KEYS.indices) {
                if (hasKeys[i]) mask = mask or BUTTON_MASKS[i]
            }
            return mask
        }
    }
}

/**
 * Haptics through the system vibrator. The base class is the API 26 behavior (amplitude
 * one-shots); minSdk is 29, so upstream's pre-26 handler never ran.
 */
internal open class SDLHapticHandler {
    protected class SDLHaptic(val deviceId: Int, val name: String, val vib: Vibrator)

    private val mHaptics = ArrayList<SDLHaptic>()

    open fun run(deviceId: Int, intensity: Float, length: Int) {
        val haptic = getHaptic(deviceId) ?: return
        val amplitude = amplitudeOf(intensity)
        if (amplitude == 0) {
            stop(deviceId)
            return
        }
        vibrateOneShot(haptic.vib, length, amplitude)
    }

    open fun rumble(deviceId: Int, lowFrequencyIntensity: Float, highFrequencyIntensity: Float, length: Int) {
        // Not supported before API 31.
    }

    fun stop(deviceId: Int) {
        getHaptic(deviceId)?.vib?.cancel()
    }

    @Synchronized
    fun pollHapticDevices() {
        val vib = SDL.getContext()?.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
        val hasVibratorService = vib?.hasVibrator() == true
        if (vib != null && hasVibratorService && getHaptic(VIBRATOR_SERVICE_ID) == null) {
            val haptic = SDLHaptic(VIBRATOR_SERVICE_ID, "VIBRATOR_SERVICE", vib)
            mHaptics.add(haptic)
            SDLControllerManager.nativeAddHaptic(haptic.deviceId, haptic.name)
        }

        // Removed devices: everything but a still-present vibrator.
        val removed = mHaptics.filter { it.deviceId != VIBRATOR_SERVICE_ID || !hasVibratorService }
        for (haptic in removed) {
            SDLControllerManager.nativeRemoveHaptic(haptic.deviceId)
            mHaptics.remove(haptic)
        }
    }

    @Synchronized
    protected fun getHaptic(deviceId: Int): SDLHaptic? = mHaptics.firstOrNull { it.deviceId == deviceId }

    protected companion object {
        private const val VIBRATOR_SERVICE_ID = 999999

        /** A 0..1 intensity as a vibration amplitude in 1..255, or 0 to stop. */
        fun amplitudeOf(intensity: Float): Int {
            if (intensity == 0.0f) return 0
            val value = Math.round(intensity * 255).coerceAtMost(255)
            return if (value < 1) 0 else value
        }

        fun vibrateOneShot(vibrator: Vibrator, length: Int, amplitude: Int) {
            try {
                vibrator.vibrate(VibrationEffect.createOneShot(length.toLong(), amplitude))
            } catch (_: Exception) {
                // The generic method uses DEFAULT_AMPLITUDE but works even if the API 26 path failed.
                vibrator.vibrate(length.toLong())
            }
        }
    }
}

/** API 31: a controller's own vibrators, with two-motor rumble. */
internal class SDLHapticHandlerApi31 : SDLHapticHandler() {
    override fun run(deviceId: Int, intensity: Float, length: Int) {
        val haptic = getHaptic(deviceId) ?: return
        vibrate(haptic.vib, intensity, length)
    }

    override fun rumble(deviceId: Int, lowFrequencyIntensity: Float, highFrequencyIntensity: Float, length: Int) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        val manager = InputDevice.getDevice(deviceId)?.vibratorManager ?: return
        val vibrators = manager.vibratorIds
        if (vibrators.size >= 2) {
            vibrate(manager.getVibrator(vibrators[0]), lowFrequencyIntensity, length)
            vibrate(manager.getVibrator(vibrators[1]), highFrequencyIntensity, length)
        } else if (vibrators.size == 1) {
            vibrate(manager.getVibrator(vibrators[0]), lowFrequencyIntensity * 0.6f + highFrequencyIntensity * 0.4f, length)
        }
    }

    private fun vibrate(vibrator: Vibrator, intensity: Float, length: Int) {
        val amplitude = amplitudeOf(intensity)
        if (amplitude == 0) vibrator.cancel() else vibrateOneShot(vibrator, length, amplitude)
    }
}

/**
 * Generic motion (mouse hover, joystick, stylus) and captured pointer events. Upstream picks one
 * of four classes by API level; minSdk is 29, so this is its API 29 class with the API 14 to 26
 * parents folded in, plus Aphelion's asynchronous pointer capture.
 */
internal class SDLGenericMotionListener : View.OnGenericMotionListener, View.OnCapturedPointerListener {
    private val mCapture = SDLPointerCaptureState()

    override fun onGenericMotion(v: View, event: MotionEvent): Boolean {
        if (event.source == InputDevice.SOURCE_JOYSTICK) return SDLControllerManager.handleJoystickMotionEvent(event)

        val action = event.actionMasked
        var consumed = false
        for (i in 0 until event.pointerCount) {
            when (val toolType = event.getToolType(i)) {
                MotionEvent.TOOL_TYPE_MOUSE -> {
                    // Relative events go to onCapturedPointer instead.
                    if (checkRelativeEvent(event)) return false
                    when (action) {
                        MotionEvent.ACTION_SCROLL -> {
                            val x = event.getAxisValue(MotionEvent.AXIS_HSCROLL, i)
                            val y = event.getAxisValue(MotionEvent.AXIS_VSCROLL, i)
                            SDLActivity.onNativeMouse(event.buttonState, action, x, y, false)
                            consumed = true
                        }
                        MotionEvent.ACTION_HOVER_MOVE, // absolute mouse movement
                        MotionEvent.ACTION_MOVE,
                        MotionEvent.ACTION_BUTTON_PRESS,
                        MotionEvent.ACTION_BUTTON_RELEASE,
                        MotionEvent.ACTION_CANCEL, // mouse drag ended (button released)
                        MotionEvent.ACTION_HOVER_ENTER,
                        MotionEvent.ACTION_HOVER_EXIT,
                        -> {
                            SDLActivity.onNativeMouse(event.buttonState, action, getEventX(event, i), getEventY(event, i), false)
                            consumed = true
                        }
                    }
                }
                MotionEvent.TOOL_TYPE_STYLUS, MotionEvent.TOOL_TYPE_ERASER -> when (action) {
                    MotionEvent.ACTION_HOVER_ENTER, MotionEvent.ACTION_HOVER_MOVE, MotionEvent.ACTION_HOVER_EXIT -> {
                        SDLActivity.onNativePen(
                            event.getPointerId(i),
                            getPenDeviceType(event.device),
                            penButtons(event, toolType),
                            action,
                            event.getX(i),
                            event.getY(i),
                            // May be larger than 1.0 on some devices (see MotionEvent.getPressure).
                            event.getPressure(i).coerceAtMost(1.0f),
                        )
                        consumed = true
                    }
                }
            }
        }
        return consumed
    }

    fun supportsRelativeMouse(): Boolean = true

    fun inRelativeMode(): Boolean = mCapture.isCaptured()

    override fun onCapturedPointer(view: View, event: MotionEvent): Boolean {
        // Captured pointer events are always relative.
        if (!inRelativeMode() || !SDLRelativeMotion.isPointer(event)) return false
        val buttonState = event.buttonState
        val action = event.actionMasked

        // Aphelion: every coalesced sample counts. Captured mice put deltas in X/Y, captured
        // touchpads in AXIS_RELATIVE_X/Y. Button events are not new motion samples: reusing
        // their X/Y applies the last delta again on some devices.
        when (action) {
            MotionEvent.ACTION_SCROLL -> {
                val x = SDLRelativeMotion.sumAxis(event, MotionEvent.AXIS_HSCROLL)
                val y = SDLRelativeMotion.sumAxis(event, MotionEvent.AXIS_VSCROLL)
                SDLActivity.onNativeMouse(buttonState, action, x, y, false)
            }
            MotionEvent.ACTION_MOVE, MotionEvent.ACTION_HOVER_MOVE ->
                SDLActivity.onNativeMouse(buttonState, action, SDLRelativeMotion.x(event), SDLRelativeMotion.y(event), true)
            else -> SDLActivity.onNativeMouse(buttonState, action, 0f, 0f, true)
        }
        return true
    }

    fun setRelativeMouseEnabled(enabled: Boolean): Boolean {
        if (enabled && !supportsRelativeMouse()) return false
        val view = SDLActivity.mSurface ?: return false
        val token = mCapture.request(enabled)
        // Aphelion: SDL calls this from its render thread. Only the view's UI thread
        // may change pointer capture, and a later release must cancel a queued grab.
        val posted = view.post {
            if (!mCapture.isCurrent(token)) return@post
            if (!enabled) {
                view.releasePointerCapture()
                return@post
            }
            if (!view.hasWindowFocus() || !view.isAttachedToWindow) {
                onPointerCaptureChanged(false)
                return@post
            }
            view.requestFocus()
            // A rapid menu open/close can supersede the posted release while
            // Android still holds capture. No new OS callback occurs then.
            if (view.hasPointerCapture()) {
                onPointerCaptureChanged(true)
                return@post
            }
            view.requestPointerCapture()
            // Some OEMs deny capture without a callback. Clear the pending
            // request so the next physical click can retry instead of sticking.
            view.postDelayed({
                if (mCapture.isCurrent(token) && !view.hasPointerCapture()) onPointerCaptureChanged(false)
            }, 500)
        }
        if (!posted) mCapture.changed(false)
        return posted
    }

    // Aphelion: focus return alone must not grab the cursor (upstream reclaims it). Click the game to resume.

    fun onWindowFocusLost() {
        onPointerCaptureChanged(false)
        setRelativeMouseEnabled(false)
    }

    fun onPointerCaptureChanged(captured: Boolean) {
        val accepted = mCapture.changed(captured)
        if (captured && !accepted) SDLActivity.mSurface?.releasePointerCapture()
        SDLActivity.onNativeMouseCaptureChanged(accepted)
    }

    private fun checkRelativeEvent(event: MotionEvent): Boolean = event.source == InputDevice.SOURCE_MOUSE_RELATIVE

    // A captured relative mouse reports only relative X/Y, so these are absolute positions.
    fun getEventX(event: MotionEvent, pointerIndex: Int): Float = event.getX(pointerIndex)

    fun getEventY(event: MotionEvent, pointerIndex: Int): Float = event.getY(pointerIndex)

    fun getPenDeviceType(penDevice: InputDevice?): Int = when {
        penDevice == null -> SDL_PEN_DEVICE_TYPE_UNKNOWN
        penDevice.isExternal -> SDL_PEN_DEVICE_TYPE_INDIRECT
        else -> SDL_PEN_DEVICE_TYPE_DIRECT
    }

    companion object {
        private const val SDL_PEN_DEVICE_TYPE_UNKNOWN = 0
        private const val SDL_PEN_DEVICE_TYPE_DIRECT = 1
        private const val SDL_PEN_DEVICE_TYPE_INDIRECT = 2

        /**
         * SDL pen button bits: BUTTON_STYLUS_PRIMARY is 1 shl 5, so shift by 4, then
         * SDL_PEN_INPUT_DOWN or SDL_PEN_INPUT_ERASER_TIP, and 0x08 for the tertiary button.
         */
        fun penButtons(event: MotionEvent, toolType: Int): Int {
            var buttons = (event.buttonState shr 4) or (1 shl (if (toolType == MotionEvent.TOOL_TYPE_STYLUS) 0 else 30))
            if ((event.buttonState and MotionEvent.BUTTON_TERTIARY) != 0) buttons = buttons or 0x08
            return buttons
        }
    }
}

/** Forwards a controller's accelerometer and gyroscope to SDL. */
internal class SDLJoySensorListener(private val deviceId: Int) : SensorEventListener {
    override fun onAccuracyChanged(sensor: Sensor, accuracy: Int) {}

    override fun onSensorChanged(event: SensorEvent) {
        SDLControllerManager.onNativeJoySensor(deviceId, event.sensor.type, event.timestamp, event.values[0], event.values[1], event.values[2])
    }
}
