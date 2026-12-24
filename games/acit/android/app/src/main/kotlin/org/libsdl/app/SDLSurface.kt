// Kotlin port of SDL 3.4.22's Android Java glue (zlib license), with Aphelion's pointer capture changes.
@file:Suppress("DEPRECATION") // WindowManager.defaultDisplay: the surface's display before API 30.

package org.libsdl.app

import android.content.Context
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.os.Build
import android.util.DisplayMetrics
import android.util.Log
import android.view.Display
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.PointerIcon
import android.view.ScaleGestureDetector
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.WindowInsets
import android.view.WindowManager

/**
 * What SDL draws on. The SDL thread starts once this surface exists, so its lifecycle
 * drives the native state machine in SDLActivity.
 */
open class SDLSurface(context: Context) :
    SurfaceView(context),
    SurfaceHolder.Callback,
    View.OnApplyWindowInsetsListener,
    View.OnKeyListener,
    View.OnTouchListener,
    SensorEventListener,
    ScaleGestureDetector.OnScaleGestureListener {

    private val mSensorManager = context.getSystemService(Context.SENSOR_SERVICE) as SensorManager
    private val mDisplay: Display = (context.getSystemService(Context.WINDOW_SERVICE) as WindowManager).defaultDisplay

    // The surface size, to normalize touch events. Arbitrary defaults avoid a division by zero.
    private var mWidth = 1.0f
    private var mHeight = 1.0f

    /** Whether the SurfaceView is ready for rendering. */
    @Volatile internal var mIsSurfaceReady = false

    /** Whether the on-screen keyboard is visible. */
    private var mKeyboardVisible = false

    private val scaleGestureDetector = ScaleGestureDetector(context, this)

    init {
        holder.addCallback(this)
        isFocusable = true
        isFocusableInTouchMode = true
        requestFocus()
        setOnApplyWindowInsetsListener(this)
        setOnKeyListener(this)
        setOnTouchListener(this)
        setOnGenericMotionListener(SDLActivity.motionListener)
        // CapturedPointerListener avoids many shenanigans and problems with relative mice.
        setOnCapturedPointerListener(SDLActivity.motionListener)
    }

    internal fun handlePause() {
        SDLActivity.motionListener.onWindowFocusLost()
        enableSensor(Sensor.TYPE_ACCELEROMETER, false)
    }

    internal fun handleResume() {
        isFocusable = true
        isFocusableInTouchMode = true
        requestFocus()
        setOnApplyWindowInsetsListener(this)
        setOnKeyListener(this)
        setOnTouchListener(this)
        enableSensor(Sensor.TYPE_ACCELEROMETER, true)
    }

    internal fun getNativeSurface(): Surface = holder.surface

    override fun surfaceCreated(holder: SurfaceHolder) {
        Log.v("SDL", "surfaceCreated()")
        SDLActivity.onNativeSurfaceCreated()
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        Log.v("SDL", "surfaceDestroyed()")
        // Transition to pause, if needed.
        SDLActivity.mNextNativeState = SDLActivity.NativeState.PAUSED
        SDLActivity.handleNativeState()
        mIsSurfaceReady = false
        SDLActivity.onNativeSurfaceDestroyed()
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        Log.v("SDL", "surfaceChanged()")
        if (SDLActivity.mSingleton == null) return

        mWidth = width.toFloat()
        mHeight = height.toFloat()
        var deviceWidth = width
        var deviceHeight = height
        var density = 1.0f
        try {
            val realMetrics = DisplayMetrics()
            mDisplay.getRealMetrics(realMetrics)
            deviceWidth = realMetrics.widthPixels
            deviceHeight = realMetrics.heightPixels
            // densityDpi matches the UI scale more closely than density.
            density = realMetrics.densityDpi / 160.0f
        } catch (_: Exception) {
        }

        // A window style change may be waiting for this size change.
        SDLActivity.notifySurfaceResized()

        Log.v("SDL", "Window size: ${width}x$height")
        Log.v("SDL", "Device size: ${deviceWidth}x$deviceHeight")
        SDLActivity.nativeSetScreenResolution(width, height, deviceWidth, deviceHeight, density, mDisplay.refreshRate)
        SDLActivity.onNativeResize()

        // Upstream skips a surface whose aspect contradicts the requested orientation (a landscape
        // device resuming a portrait app), but never from Android 7 on, where the window may be
        // multi-window or under a popup. minSdk is 29, so the surface is always ready here.

        // If the surface was destroyed by onNativeSurfaceDestroyed, recreate it here.
        SDLActivity.onNativeSurfaceChanged()
        mIsSurfaceReady = true

        SDLActivity.mNextNativeState = SDLActivity.NativeState.RESUMED
        SDLActivity.handleNativeState()
    }

    override fun onApplyWindowInsets(v: View, insets: WindowInsets): WindowInsets {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val combined = insets.getInsets(
                WindowInsets.Type.systemBars() or
                    WindowInsets.Type.systemGestures() or
                    WindowInsets.Type.mandatorySystemGestures() or
                    WindowInsets.Type.tappableElement() or
                    WindowInsets.Type.displayCutout(),
            )
            SDLActivity.onNativeInsetsChanged(combined.left, combined.right, combined.top, combined.bottom)

            val imeVisible = insets.isVisible(WindowInsets.Type.ime())
            if (imeVisible != mKeyboardVisible) {
                mKeyboardVisible = imeVisible
                if (imeVisible) SDLActivity.onNativeScreenKeyboardShown() else SDLActivity.onNativeScreenKeyboardHidden()
            }
        }
        // Pass these to any child views in case they need them.
        return insets
    }

    override fun onKey(v: View, keyCode: Int, event: KeyEvent): Boolean = SDLActivity.handleKeyEvent(v, keyCode, event, null)

    private fun normalizedX(x: Float): Float = if (mWidth <= 1) 0.5f else x / (mWidth - 1)

    private fun normalizedY(y: Float): Float = if (mHeight <= 1) 0.5f else y / (mHeight - 1)

    override fun onTouch(v: View, event: MotionEvent): Boolean {
        // https://developer.android.com/training/gestures/multi.html
        val touchDevId = event.deviceId
        val pointerCount = event.pointerCount
        val action = event.actionMasked
        val nonPrimary = action == MotionEvent.ACTION_POINTER_UP || action == MotionEvent.ACTION_POINTER_DOWN
        var i = if (nonPrimary) event.actionIndex else 0

        do {
            when (val toolType = event.getToolType(i)) {
                MotionEvent.TOOL_TYPE_MOUSE -> {
                    val listener = SDLActivity.motionListener
                    // Aphelion: ordinary SOURCE_MOUSE coordinates stay absolute while a capture
                    // request is pending (or when a touchpad emits absolute events).
                    SDLActivity.onNativeMouse(event.buttonState, action, listener.getEventX(event, i), listener.getEventY(event, i), false)
                }
                MotionEvent.TOOL_TYPE_STYLUS, MotionEvent.TOOL_TYPE_ERASER -> {
                    val listener = SDLActivity.motionListener
                    SDLActivity.onNativePen(
                        event.getPointerId(i),
                        listener.getPenDeviceType(event.device),
                        SDLGenericMotionListener.penButtons(event, toolType),
                        action,
                        event.getX(i),
                        event.getY(i),
                        // May be larger than 1.0 on some devices (see MotionEvent.getPressure).
                        event.getPressure(i).coerceAtMost(1.0f),
                    )
                }
                else -> { // TOOL_TYPE_FINGER or TOOL_TYPE_UNKNOWN
                    SDLActivity.onNativeTouch(
                        touchDevId,
                        event.getPointerId(i),
                        action,
                        normalizedX(event.getX(i)),
                        normalizedY(event.getY(i)),
                        event.getPressure(i).coerceAtMost(1.0f),
                    )
                }
            }
            // A non-primary pointer going up or down reports only that pointer.
            if (nonPrimary) break
        } while (++i < pointerCount)

        scaleGestureDetector.onTouchEvent(event)
        return true
    }

    internal fun enableSensor(sensorType: Int, enabled: Boolean) {
        // TODO (upstream): getDefaultSensor picks one accelerometer when there are several.
        val sensor = mSensorManager.getDefaultSensor(sensorType)
        if (enabled) {
            SDLSensorManager.registerListener(mSensorManager, this, sensor, SensorManager.SENSOR_DELAY_GAME)
        } else {
            SDLSensorManager.unregisterListener(mSensorManager, this, sensor)
        }
    }

    override fun onAccuracyChanged(sensor: Sensor, accuracy: Int) {}

    override fun onSensorChanged(event: SensorEvent) {
        if (event.sensor.type != Sensor.TYPE_ACCELEROMETER) return
        val v = event.values
        // With an orientation set there are no onConfigurationChanged events, so check the rotation here.
        val (x, y, rotation) = when (mDisplay.rotation) {
            Surface.ROTATION_90 -> Triple(-v[1], v[0], 90)
            Surface.ROTATION_180 -> Triple(-v[0], -v[1], 180)
            Surface.ROTATION_270 -> Triple(v[1], -v[0], 270)
            else -> Triple(v[0], v[1], 0)
        }
        if (rotation != SDLActivity.mCurrentRotation) {
            SDLActivity.mCurrentRotation = rotation
            SDLActivity.onNativeRotationChanged(rotation)
        }
        SDLActivity.onNativeAccel(-x / SensorManager.GRAVITY_EARTH, y / SensorManager.GRAVITY_EARTH, v[2] / SensorManager.GRAVITY_EARTH)
    }

    // Works around an Android-internal NullPointerException (SDL issue 13306).
    override fun onResolvePointerIcon(event: MotionEvent, pointerIndex: Int): PointerIcon? =
        try {
            super.onResolvePointerIcon(event, pointerIndex)
        } catch (_: NullPointerException) {
            null
        }

    override fun onPointerCaptureChange(hasCapture: Boolean) {
        super.onPointerCaptureChange(hasCapture)
        SDLActivity.motionListener.onPointerCaptureChanged(hasCapture)
    }

    // Aphelion: the motion listener's onCapturedPointer takes the captured events it wants.
    // The rest are not absolute positions, so they must not reach onGenericMotion as mouse moves.
    override fun onCapturedPointerEvent(event: MotionEvent): Boolean = false

    override fun onScale(detector: ScaleGestureDetector): Boolean {
        SDLActivity.onNativePinchUpdate(detector.scaleFactor)
        return true
    }

    override fun onScaleBegin(detector: ScaleGestureDetector): Boolean {
        SDLActivity.onNativePinchStart()
        return true
    }

    override fun onScaleEnd(detector: ScaleGestureDetector) {
        SDLActivity.onNativePinchEnd()
    }
}
