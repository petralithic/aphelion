// Kotlin port of SDL 3.4.22's Android Java glue (zlib license), with Aphelion's pointer capture changes.
// The system UI visibility flags, onBackPressed, onActivityResult, Configuration.locale and
// WindowManager.defaultDisplay are what upstream uses on every API level this app supports.
@file:Suppress("DEPRECATION", "OVERRIDE_DEPRECATION")

package org.libsdl.app

import android.app.Activity
import android.app.AlertDialog
import android.app.UiModeManager
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.PorterDuff
import android.hardware.Sensor
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.LocaleList
import android.os.Looper
import android.os.Message
import android.os.Process
import android.util.DisplayMetrics
import android.util.Log
import android.util.SparseArray
import android.view.Gravity
import android.view.InputDevice
import android.view.KeyEvent
import android.view.PointerIcon
import android.view.Surface
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import android.webkit.MimeTypeMap
import android.widget.Button
import android.widget.LinearLayout
import android.widget.RelativeLayout
import android.widget.TextView
import android.widget.Toast
import java.io.FileNotFoundException
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock
import kotlin.math.sqrt
import kotlin.system.exitProcess

/**
 * The SDL activity. SDL_android.c registers this class's static natives and calls its static
 * methods (and messageboxShowMessageBox on the instance) by name and signature, so those stay
 * @JvmStatic in the companion with the same parameter and return types.
 */
open class SDLActivity : Activity(), View.OnSystemUiVisibilityChangeListener {
    /** The state of the native layer. */
    enum class NativeState { INIT, RESUMED, PAUSED }

    // Messages from the SDLMain thread run on the main thread.
    private val commandHandler: Handler = SDLCommandHandler()

    // The open messagebox's result, and the latch its caller blocks on.
    private val messageboxSelection = AtomicInteger(-1)
    private var messageboxDone: CountDownLatch? = null

    /** One message box at a time: a second thread's waits for the first to close. Never taken on the UI thread. */
    private val messageboxLock = Any()

    /**
     * The application entry point, on the SDLThread. By default it runs getMainFunction()
     * from getMainSharedObject(). Subclasses may override it.
     */
    protected open fun main() {
        val library = getMainSharedObject()
        val function = getMainFunction()
        Log.v("SDL", "Running main function $function from library $library")
        nativeRunMain(library, function, getArguments())
        Log.v("SDL", "Finished main function")
    }

    internal fun runMain() = main()

    /** The shared object with the application entry point: by default the last of getLibraries(). */
    protected open fun getMainSharedObject(): String {
        val library = getLibraries().lastOrNull()?.let { "lib$it.so" } ?: "libmain.so"
        return applicationInfo.nativeLibraryDir + "/" + library
    }

    /** The application entry point's name. */
    protected open fun getMainFunction(): String = "SDL_main"

    /**
     * The shared libraries to load, in order, before the native thread starts. A replacement must
     * at least contain "SDL3".
     */
    protected open fun getLibraries(): Array<String> = arrayOf("SDL3", "main")

    open fun loadLibraries() {
        for (lib in getLibraries()) SDL.loadLibrary(lib, this)
    }

    /** The arguments after the application name. */
    protected open fun getArguments(): Array<String> = emptyArray()

    protected open fun createSDLSurface(context: Context): SDLSurface = SDLSurface(context)

    override fun onCreate(savedInstanceState: Bundle?) {
        Log.v(TAG, "Manufacturer: " + Build.MANUFACTURER)
        Log.v(TAG, "Device: " + Build.DEVICE)
        Log.v(TAG, "Model: " + Build.MODEL)
        Log.v(TAG, "onCreate()")
        super.onCreate(savedInstanceState)

        // Activity re-creation.
        // Not after a failed load (mBrokenLibraries is still that attempt's): there is no native to ask, and the load is tried again.
        if (!mBrokenLibraries && (mSDLMainFinished || mActivityCreated)) {
            val allowRecreate = nativeAllowRecreateActivity()
            if (mSDLMainFinished) Log.v(TAG, "SDL main() finished")
            if (!allowRecreate) {
                Log.v(TAG, "activity finished")
                exitProcess(0)
            }
            Log.v(TAG, "activity re-created")
        }
        mActivityCreated = true

        try {
            Thread.currentThread().name = "SDLActivity"
        } catch (e: Exception) {
            Log.v(TAG, "modify thread properties failed $e")
        }

        var errorMsgBrokenLib: String? = ""
        try {
            loadLibraries()
            mBrokenLibraries = false
        } catch (e: UnsatisfiedLinkError) {
            System.err.println(e.message)
            mBrokenLibraries = true
            errorMsgBrokenLib = e.message
        } catch (e: Exception) {
            System.err.println(e.message)
            mBrokenLibraries = true
            errorMsgBrokenLib = e.message
        }

        if (!mBrokenLibraries) {
            val expectedVersion = "$SDL_MAJOR_VERSION.$SDL_MINOR_VERSION.$SDL_MICRO_VERSION"
            val version = nativeGetVersion()
            if (version != expectedVersion) {
                mBrokenLibraries = true
                errorMsgBrokenLib = "SDL C/Java version mismatch (expected $expectedVersion, got $version)"
            }
        }

        if (mBrokenLibraries) {
            mSingleton = this
            val separator = System.lineSeparator()
            AlertDialog.Builder(this)
                .setMessage(
                    "An error occurred while trying to start the application. Please try again and/or reinstall." +
                        separator + separator + "Error: " + errorMsgBrokenLib,
                )
                .setTitle("SDL Error")
                .setPositiveButton("Exit") { _, _ -> mSingleton?.finish() }
                .setCancelable(false)
                .create()
                .show()
            return
        }

        // The native code must run for the first time here (the Activity may have been reset without it).
        val runCount = nativeCheckSDLThreadCounter() // gets and increments a native counter
        if (runCount != 0) {
            if (!nativeAllowRecreateActivity()) {
                Log.v(TAG, "activity finished // run_count: $runCount")
                exitProcess(0)
            }
            Log.v(TAG, "activity re-created // run_count: $runCount")
        }

        SDL.setupJNI()
        SDL.initialize()

        // So static callbacks can reach the activity.
        mSingleton = this
        SDL.setContext(this)
        mClipboardHandler = SDLClipboardHandler(this)
        mHIDDeviceManager = HIDDeviceManager.acquire(this)

        val surface = createSDLSurface(this)
        mSurface = surface
        mLayout = RelativeLayout(this).apply { addView(surface) }

        // The current screen orientation goes down to the native side.
        nativeSetNaturalOrientation(getNaturalOrientation())
        mCurrentRotation = getCurrentRotation()
        onNativeRotationChanged(mCurrentRotation)

        try {
            mCurrentLocale = resources.configuration.locales.get(0)
        } catch (_: Exception) {
        }
        notifyDarkMode(resources.configuration)

        setContentView(mLayout)
        setWindowStyle(false)
        window.decorView.setOnSystemUiVisibilityChangeListener(this)

        // A file from another application's "Open with".
        intent?.data?.path?.let { filename ->
            Log.v(TAG, "Got filename: $filename")
            onNativeDropFile(filename)
        }
    }

    protected open fun pauseNativeThread() {
        mNextNativeState = NativeState.PAUSED
        mIsResumedCalled = false
        if (mBrokenLibraries) return
        handleNativeState()
    }

    protected open fun resumeNativeThread() {
        mNextNativeState = NativeState.RESUMED
        mIsResumedCalled = true
        if (mBrokenLibraries) return
        handleNativeState()
    }

    // Since Android 7 the activity may be visible while paused (multi-window), so the native
    // thread pauses and resumes with onStop/onStart, not onPause/onResume.

    override fun onPause() {
        Log.v(TAG, "onPause()")
        super.onPause()
        mHIDDeviceManager?.setFrozen(true)
    }

    override fun onResume() {
        Log.v(TAG, "onResume()")
        super.onResume()
        mHIDDeviceManager?.setFrozen(false)
    }

    override fun onStop() {
        Log.v(TAG, "onStop()")
        super.onStop()
        pauseNativeThread()
    }

    override fun onStart() {
        Log.v(TAG, "onStart()")
        super.onStart()
        resumeNativeThread()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        Log.v(TAG, "onWindowFocusChanged(): $hasFocus")
        if (mBrokenLibraries) return

        // Gaining focus may always reclaim USB devices. Losing it releases them unless background
        // events are allowed (for multi-window setups).
        if (hasFocus || !nativeGetHintBoolean("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", false)) {
            mHIDDeviceManager?.setFrozen(!hasFocus)
        }

        mHasFocus = hasFocus
        if (hasFocus) {
            // Aphelion: focus return alone does not reclaim relative mouse mode.
            mNextNativeState = NativeState.RESUMED
            handleNativeState()
            nativeFocusChanged(true)
        } else {
            motionListener.onWindowFocusLost()
            nativeFocusChanged(false)
        }
    }

    override fun onTrimMemory(level: Int) {
        Log.v(TAG, "onTrimMemory()")
        super.onTrimMemory(level)
        if (mBrokenLibraries) return
        nativeLowMemory()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        Log.v(TAG, "onConfigurationChanged()")
        super.onConfigurationChanged(newConfig)
        if (mBrokenLibraries) return

        val locale = newConfig.locale
        if (mCurrentLocale == null || mCurrentLocale != locale) {
            mCurrentLocale = locale
            onNativeLocaleChanged()
        }
        notifyDarkMode(newConfig)
    }

    override fun onDestroy() {
        Log.v(TAG, "onDestroy()")

        mHIDDeviceManager?.let { HIDDeviceManager.release(it) }
        mHIDDeviceManager = null

        if (mBrokenLibraries) {
            super.onDestroy()
            return
        }

        mSDLThread?.let { thread ->
            // Ask the SDLThread to quit, then wait for it. The timeout covers SDL_main having
            // started before SDL_Init, which discards the quit event and keeps running.
            nativeSendQuit()
            try {
                thread.join(1000)
            } catch (e: Exception) {
                Log.v(TAG, "Problem stopping SDLThread: $e")
            }
        }

        nativeQuit()
        super.onDestroy()
    }

    override fun onBackPressed() {
        if (mBrokenLibraries) {
            super.onBackPressed()
            return
        }
        // With SDL_ANDROID_TRAP_BACK_BUTTON the back button goes to the app (mouse right click)
        // instead of the system: people then leave with Home.
        if (nativeGetHintBoolean("SDL_ANDROID_TRAP_BACK_BUTTON", false)) return
        if (!isFinishing) super.onBackPressed()
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)

        val dialog = mFileDialogState ?: return
        if (dialog.requestCode != requestCode) return
        // One file in getData, several in getClipData, none when the user cancelled.
        val single = data?.data
        val files: Array<String> = when {
            data == null -> emptyArray()
            single != null -> arrayOf(single.toString())
            else -> data.clipData?.let { clip -> Array(clip.itemCount) { clip.getItemAt(it).uri.toString() } } ?: emptyArray()
        }
        // TODO (upstream): detect the file's MIME type and pass the filter accordingly.
        onNativeFileDialog(requestCode, files, -1)
        mFileDialogState = null
    }

    /** Presses the system back button on the main thread. */
    fun pressBackButton() {
        runOnUiThread {
            if (!isFinishing) superOnBackPressed()
        }
    }

    /** The system back behavior. */
    fun superOnBackPressed() {
        super.onBackPressed()
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (mBrokenLibraries) return false
        // Some special keys are left to Android.
        when (event.keyCode) {
            KeyEvent.KEYCODE_VOLUME_DOWN, KeyEvent.KEYCODE_VOLUME_UP, KeyEvent.KEYCODE_CAMERA,
            KeyEvent.KEYCODE_ZOOM_IN, KeyEvent.KEYCODE_ZOOM_OUT,
            -> return false
        }
        mDispatchingKeyEvent = true
        val result = super.dispatchKeyEvent(event)
        mDispatchingKeyEvent = false
        return result
    }

    /**
     * Called for a message SDL did not handle itself (an unsupported command).
     * @return whether an override handled it.
     */
    protected open fun onUnhandledMessage(command: Int, param: Any?): Boolean = false

    /** Handles messages from native SDL applications on the main thread, for the current activity. */
    protected class SDLCommandHandler : Handler(Looper.getMainLooper()) {
        override fun handleMessage(msg: Message) {
            val context = getContext()
            if (context == null) {
                Log.e(TAG, "error handling message, getContext() returned null")
                return
            }
            when (msg.arg1) {
                COMMAND_CHANGE_TITLE -> context.title = msg.obj as String?
                COMMAND_CHANGE_WINDOW_STYLE -> {
                    val window = context.window ?: return
                    if ((msg.obj as? Int ?: 0) != 0) {
                        window.decorView.systemUiVisibility = IMMERSIVE_UI_FLAGS
                        window.addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN)
                        window.clearFlags(WindowManager.LayoutParams.FLAG_FORCE_NOT_FULLSCREEN)
                        mFullscreenModeActive = true
                    } else {
                        window.decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_LAYOUT_STABLE or View.SYSTEM_UI_FLAG_VISIBLE
                        window.addFlags(WindowManager.LayoutParams.FLAG_FORCE_NOT_FULLSCREEN)
                        window.clearFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN)
                        mFullscreenModeActive = false
                    }
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        window.attributes.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) onNativeInsetsChanged(0, 0, 0, 0)
                    }
                }
                COMMAND_TEXTEDIT_HIDE -> {
                    val edit = mTextEdit ?: return
                    // GONE flickers in landscape on some devices; a 0x0 size doesn't. Showing the
                    // keyboard sets a real size again.
                    edit.layoutParams = RelativeLayout.LayoutParams(0, 0)
                    val imm = context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
                    imm.hideSoftInputFromWindow(edit.windowToken, 0)
                    onNativeScreenKeyboardHidden()
                    mSurface?.requestFocus()
                }
                COMMAND_SET_KEEP_SCREEN_ON -> {
                    val window = context.window ?: return
                    if ((msg.obj as? Int ?: 0) != 0) {
                        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    } else {
                        window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    }
                }
                else -> if (context is SDLActivity && !context.onUnhandledMessage(msg.arg1, msg.obj)) {
                    Log.e(TAG, "error handling message, command is ${msg.arg1}")
                }
            }
        }
    }

    /** Sends a message from the SDLMain thread. */
    protected open fun sendCommand(command: Int, data: Any?): Boolean {
        val msg = commandHandler.obtainMessage()
        msg.arg1 = command
        msg.obj = data
        val result = commandHandler.sendMessage(msg)

        if (command == COMMAND_CHANGE_WINDOW_STYLE && data is Int) {
            // Don't return until the resize has happened (or 500 ms have passed), so native code
            // reads the new size rather than one that still has the system bars.
            val realMetrics = DisplayMetrics()
            (getSystemService(Context.WINDOW_SERVICE) as WindowManager).defaultDisplay.getRealMetrics(realMetrics)
            val surface = mSurface
            val fullscreenLayout = surface != null &&
                realMetrics.widthPixels == surface.width &&
                realMetrics.heightPixels == surface.height
            // Going fullscreen changes the size unless the layout is already fullscreen; leaving
            // it changes the size only if it is. surfaceChanged may never come otherwise.
            val shouldWait = if (data == 1) !fullscreenLayout else fullscreenLayout
            if (shouldWait && getContext() != null) {
                // Some devices take surprisingly long to resize the surface: give up after half a second.
                try {
                    surfaceResizeLock.withLock { surfaceResized.await(500, TimeUnit.MILLISECONDS) }
                } catch (ie: InterruptedException) {
                    ie.printStackTrace()
                }
            }
        }
        return result
    }

    /** Overridable orientation handling behind setOrientation. */
    open fun setOrientationBis(w: Int, h: Int, resizable: Boolean, hint: String?) {
        // An invalid width or height: ignore the request.
        if (w <= 1 || h <= 1) return
        val hints = hint.orEmpty()

        // The hint "explicitly controls which UI orientations are allowed".
        val landscape = when {
            "LandscapeRight" in hints && "LandscapeLeft" in hints -> ActivityInfo.SCREEN_ORIENTATION_USER_LANDSCAPE
            "LandscapeLeft" in hints -> ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
            "LandscapeRight" in hints -> ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE
            else -> -1
        }
        // An exact "Portrait", as distinct from PortraitUpsideDown.
        val containsPortrait = "Portrait " in hints || hints.endsWith("Portrait")
        val portrait = when {
            containsPortrait && "PortraitUpsideDown" in hints -> ActivityInfo.SCREEN_ORIENTATION_USER_PORTRAIT
            containsPortrait -> ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
            "PortraitUpsideDown" in hints -> ActivityInfo.SCREEN_ORIENTATION_REVERSE_PORTRAIT
            else -> -1
        }
        val landscapeAllowed = landscape != -1
        val portraitAllowed = portrait != -1

        val req = when {
            // Nothing explicitly allowed: any orientation (respecting the user's lock) when
            // resizable, else the created window's shape.
            !portraitAllowed && !landscapeAllowed ->
                if (resizable) {
                    ActivityInfo.SCREEN_ORIENTATION_FULL_USER
                } else if (w > h) {
                    ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                } else {
                    ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                }
            // Both allowed: full user when resizable, else the window's shape picks one.
            portraitAllowed && landscapeAllowed ->
                if (resizable) ActivityInfo.SCREEN_ORIENTATION_FULL_USER else if (w > h) landscape else portrait
            // Only one allowed.
            landscapeAllowed -> landscape
            else -> portrait
        }

        Log.v(TAG, "setOrientation() requestedOrientation=$req width=$w height=$h resizable=$resizable hint=$hint")
        mSingleton?.requestedOrientation = req
    }

    /**
     * Called by SDL through JNI: shows a messagebox on the UI thread and blocks the calling thread
     * until it closes. buttonFlags, buttonIds and buttonTexts have the same length.
     * @param colors null for the default, or 5 colors.
     * @return the chosen button id, or -1.
     */
    fun messageboxShowMessageBox(
        flags: Int,
        title: String?,
        message: String?,
        buttonFlags: IntArray,
        buttonIds: IntArray,
        buttonTexts: Array<String>,
        colors: IntArray?,
    ): Int = synchronized(messageboxLock) { showMessageBox(flags, title, message, buttonFlags, buttonIds, buttonTexts, colors) }

    private fun showMessageBox(
        flags: Int,
        title: String?,
        message: String?,
        buttonFlags: IntArray,
        buttonIds: IntArray,
        buttonTexts: Array<String>,
        colors: IntArray?,
    ): Int {
        messageboxSelection.set(-1)
        // Upstream's sanity check (true only when all three lengths differ).
        if (buttonFlags.size != buttonIds.size && buttonIds.size != buttonTexts.size) return -1

        val args = Bundle().apply {
            putInt("flags", flags)
            putString("title", title)
            putString("message", message)
            putIntArray("buttonFlags", buttonFlags)
            putIntArray("buttonIds", buttonIds)
            putStringArray("buttonTexts", buttonTexts)
            putIntArray("colors", colors)
        }
        val done = CountDownLatch(1)
        messageboxDone = done
        runOnUiThread { messageboxCreateAndShow(args) }
        try {
            done.await()
        } catch (ex: InterruptedException) {
            ex.printStackTrace()
            return -1
        }
        return messageboxSelection.get()
    }

    protected open fun messageboxCreateAndShow(args: Bundle) {
        // TODO (upstream): apply "flags" to the dialog.
        val colors = args.getIntArray("colors")
        val backgroundColor = colors?.get(0) ?: Color.TRANSPARENT
        val textColor = colors?.get(1) ?: Color.TRANSPARENT
        // colors[2] (button border) and colors[4] (selected button) are not applied, as upstream.
        val buttonBackgroundColor = colors?.get(3) ?: Color.TRANSPARENT

        // The dismiss listener wakes the calling thread.
        val dialog = AlertDialog.Builder(this).create()
        dialog.setTitle(args.getString("title"))
        dialog.setCancelable(false)
        dialog.setOnDismissListener { messageboxDone?.countDown() }

        val message = TextView(this).apply {
            gravity = Gravity.CENTER
            text = args.getString("message")
            if (textColor != Color.TRANSPARENT) setTextColor(textColor)
        }

        val buttonFlags = args.getIntArray("buttonFlags") ?: IntArray(0)
        val buttonIds = args.getIntArray("buttonIds") ?: IntArray(0)
        val buttonTexts = args.getStringArray("buttonTexts") ?: emptyArray()
        val mapping = SparseArray<Button>()
        val buttons = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
        }
        for (i in buttonTexts.indices) {
            val id = buttonIds[i]
            val button = Button(this)
            button.setOnClickListener {
                messageboxSelection.set(id)
                dialog.dismiss()
            }
            // See SDL_messagebox.h: return key default, escape key default.
            if ((buttonFlags[i] and 0x00000001) != 0) mapping.put(KeyEvent.KEYCODE_ENTER, button)
            if ((buttonFlags[i] and 0x00000002) != 0) mapping.put(KeyEvent.KEYCODE_ESCAPE, button)
            button.text = buttonTexts[i]
            if (textColor != Color.TRANSPARENT) button.setTextColor(textColor)
            if (buttonBackgroundColor != Color.TRANSPARENT) {
                val drawable = button.background
                if (drawable == null) {
                    // This removes the style.
                    button.setBackgroundColor(buttonBackgroundColor)
                } else {
                    // This keeps the style (gradient, padding and so on).
                    drawable.setColorFilter(buttonBackgroundColor, PorterDuff.Mode.MULTIPLY)
                }
            }
            buttons.addView(button)
        }

        val content = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(message)
            addView(buttons)
            if (backgroundColor != Color.TRANSPARENT) setBackgroundColor(backgroundColor)
        }

        dialog.setView(content)
        dialog.setOnKeyListener { _, keyCode, event ->
            val button = mapping.get(keyCode) ?: return@setOnKeyListener false
            if (event.action == KeyEvent.ACTION_UP) button.performClick()
            true // also for ignored actions
        }
        dialog.show()
    }

    private val rehideSystemUi = Runnable { if (mFullscreenModeActive) window.decorView.systemUiVisibility = IMMERSIVE_UI_FLAGS }

    override fun onSystemUiVisibilityChange(visibility: Int) {
        if (mFullscreenModeActive &&
            ((visibility and View.SYSTEM_UI_FLAG_FULLSCREEN) == 0 || (visibility and View.SYSTEM_UI_FLAG_HIDE_NAVIGATION) == 0)
        ) {
            window.decorView.handler?.let {
                it.removeCallbacks(rehideSystemUi) // prevents a hide loop
                it.postDelayed(rehideSystemUi, 2000)
            }
        }
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        nativePermissionResult(requestCode, grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED)
    }

    /** Runs the next queued text input request on the main thread. */
    internal class ShowTextInputTask(private val inputType: Int, private val x: Int, private val y: Int, w: Int, h: Int) : Runnable {
        // At least 1 pixel, so it takes focus.
        private val w = if (w <= 0) 1 else w
        private val h = if (h + HEIGHT_PADDING <= 0) 1 - HEIGHT_PADDING else h

        override fun run() {
            val context = getContext() ?: return
            val params = RelativeLayout.LayoutParams(w, h + HEIGHT_PADDING).apply {
                leftMargin = x
                topMargin = y
            }
            var edit = mTextEdit
            if (edit == null) {
                edit = SDLDummyEdit(context)
                mTextEdit = edit
                mLayout?.addView(edit, params)
            } else {
                edit.layoutParams = params
            }
            edit.inputType = inputType
            edit.visibility = View.VISIBLE
            edit.requestFocus()

            val imm = context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
            imm.showSoftInput(edit, 0)
            if (imm.isAcceptingText) onNativeScreenKeyboardShown()
        }

        private companion object {
            // Keeps pan & scan a little above the input region's bottom edge, clear of the soft keyboard.
            const val HEIGHT_PADDING = 15
        }
    }

    /** Tracks the open file dialog. */
    private class SDLFileDialogState(val requestCode: Int, val multipleChoice: Boolean)

    companion object {
        private const val TAG = "SDL"
        private const val SDL_MAJOR_VERSION = 3
        private const val SDL_MINOR_VERSION = 4
        private const val SDL_MICRO_VERSION = 22

        // Cursor types (SDL_SystemCursor).
        private const val SDL_SYSTEM_CURSOR_ARROW = 0
        private const val SDL_SYSTEM_CURSOR_IBEAM = 1
        private const val SDL_SYSTEM_CURSOR_WAIT = 2
        private const val SDL_SYSTEM_CURSOR_CROSSHAIR = 3
        private const val SDL_SYSTEM_CURSOR_WAITARROW = 4
        private const val SDL_SYSTEM_CURSOR_SIZENWSE = 5
        private const val SDL_SYSTEM_CURSOR_SIZENESW = 6
        private const val SDL_SYSTEM_CURSOR_SIZEWE = 7
        private const val SDL_SYSTEM_CURSOR_SIZENS = 8
        private const val SDL_SYSTEM_CURSOR_SIZEALL = 9
        private const val SDL_SYSTEM_CURSOR_NO = 10
        private const val SDL_SYSTEM_CURSOR_HAND = 11
        private const val SDL_SYSTEM_CURSOR_WINDOW_TOPLEFT = 12
        private const val SDL_SYSTEM_CURSOR_WINDOW_TOP = 13
        private const val SDL_SYSTEM_CURSOR_WINDOW_TOPRIGHT = 14
        private const val SDL_SYSTEM_CURSOR_WINDOW_RIGHT = 15
        private const val SDL_SYSTEM_CURSOR_WINDOW_BOTTOMRIGHT = 16
        private const val SDL_SYSTEM_CURSOR_WINDOW_BOTTOM = 17
        private const val SDL_SYSTEM_CURSOR_WINDOW_BOTTOMLEFT = 18
        private const val SDL_SYSTEM_CURSOR_WINDOW_LEFT = 19

        private const val SDL_ORIENTATION_UNKNOWN = 0
        private const val SDL_ORIENTATION_LANDSCAPE = 1
        private const val SDL_ORIENTATION_PORTRAIT = 3

        // Commands from the SDLMain thread.
        const val COMMAND_CHANGE_TITLE = 1
        const val COMMAND_CHANGE_WINDOW_STYLE = 2
        const val COMMAND_TEXTEDIT_HIDE = 3
        const val COMMAND_SET_KEEP_SCREEN_ON = 5
        const val COMMAND_USER = 0x8000

        private const val IMMERSIVE_UI_FLAGS = View.SYSTEM_UI_FLAG_FULLSCREEN or
            View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or
            View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or
            View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or
            View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION or
            View.SYSTEM_UI_FLAG_LAYOUT_STABLE or
            View.INVISIBLE

        @JvmField var mIsResumedCalled = false

        @JvmField var mHasFocus = true

        @JvmField var mNextNativeState = NativeState.INIT

        @JvmField var mCurrentNativeState = NativeState.INIT

        /** Whether the shared libraries (SDL or the native application) failed to load. */
        @JvmField var mBrokenLibraries = true

        @JvmField internal var mCurrentRotation = 0
        private var mCurrentLocale: Locale? = null

        // Main components.
        @JvmField internal var mSingleton: SDLActivity? = null

        @JvmField internal var mSurface: SDLSurface? = null

        @JvmField internal var mTextEdit: SDLDummyEdit? = null
        private var mLayout: ViewGroup? = null
        private var mClipboardHandler: SDLClipboardHandler? = null
        private val mCursors = ConcurrentHashMap<Int, PointerIcon>()
        private var mLastCursorID = 0
        private var mHIDDeviceManager: HIDDeviceManager? = null

        /** Mouse, stylus and joystick motion, and pointer capture. */
        internal val motionListener = SDLGenericMotionListener()

        /** The thread SDL runs in: it calls SDL_main. */
        @JvmField internal var mSDLThread: Thread? = null

        @JvmField internal var mSDLMainFinished = false
        private var mActivityCreated = false
        private var mFileDialogState: SDLFileDialogState? = null
        private var mDispatchingKeyEvent = false
        private var mFullscreenModeActive = false

        // surfaceChanged wakes a window style change waiting for the new size.
        private val surfaceResizeLock = ReentrantLock()
        private val surfaceResized = surfaceResizeLock.newCondition()

        internal fun notifySurfaceResized() {
            surfaceResizeLock.withLock { surfaceResized.signalAll() }
        }

        /**
         * Resets the static state. The process keeps it when the app is exited and returned to,
         * so everything starts again here.
         */
        @JvmStatic
        fun initialize() {
            mSingleton = null
            mSurface = null
            mTextEdit = null
            mLayout = null
            mClipboardHandler = null
            mCursors.clear()
            mLastCursorID = 0
            mSDLThread = null
            mIsResumedCalled = false
            mHasFocus = true
            mNextNativeState = NativeState.INIT
            mCurrentNativeState = NativeState.INIT
        }

        private fun notifyDarkMode(config: Configuration) {
            when (config.uiMode and Configuration.UI_MODE_NIGHT_MASK) {
                Configuration.UI_MODE_NIGHT_NO -> onNativeDarkModeChanged(false)
                Configuration.UI_MODE_NIGHT_YES -> onNativeDarkModeChanged(true)
            }
        }

        @JvmStatic
        fun getNaturalOrientation(): Int {
            val activity = getContext() ?: return SDL_ORIENTATION_UNKNOWN
            val orientation = activity.resources.configuration.orientation
            val naturalLandscape = when (activity.windowManager.defaultDisplay.rotation) {
                Surface.ROTATION_0, Surface.ROTATION_180 -> orientation == Configuration.ORIENTATION_LANDSCAPE
                Surface.ROTATION_90, Surface.ROTATION_270 -> orientation == Configuration.ORIENTATION_PORTRAIT
                else -> false
            }
            return if (naturalLandscape) SDL_ORIENTATION_LANDSCAPE else SDL_ORIENTATION_PORTRAIT
        }

        @JvmStatic
        fun getCurrentRotation(): Int {
            val activity = getContext() ?: return 0
            return when (activity.windowManager.defaultDisplay.rotation) {
                Surface.ROTATION_90 -> 90
                Surface.ROTATION_180 -> 180
                Surface.ROTATION_270 -> 270
                else -> 0
            }
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun manualBackButton() {
            mSingleton?.pressBackButton()
        }

        @JvmStatic
        fun dispatchingKeyEvent(): Boolean = mDispatchingKeyEvent

        /** Moves the native side to mNextNativeState. */
        @JvmStatic
        fun handleNativeState() {
            if (mNextNativeState == mCurrentNativeState) return
            when (mNextNativeState) {
                NativeState.INIT -> mCurrentNativeState = mNextNativeState
                NativeState.PAUSED -> {
                    if (mSDLThread != null) nativePause()
                    mSurface?.handlePause()
                    mCurrentNativeState = mNextNativeState
                }
                NativeState.RESUMED -> {
                    // Focus is not required: since Android 7 the window may be multi-window.
                    val surface = mSurface ?: return
                    if (!surface.mIsSurfaceReady || !mIsResumedCalled) return
                    if (mSDLThread == null) {
                        // The C app's entry point: its thread starts, with sensor input on.
                        val thread = Thread(SDLMain(), "SDLThread")
                        mSDLThread = thread
                        surface.enableSensor(Sensor.TYPE_ACCELEROMETER, true)
                        thread.start()
                        // No nativeResume(): Android_ResumeSem is not signalled on the first start.
                    } else {
                        nativeResume()
                    }
                    surface.handleResume()
                    mCurrentNativeState = mNextNativeState
                }
            }
        }

        // C functions we call.
        @JvmStatic external fun nativeGetVersion(): String

        @JvmStatic external fun nativeSetupJNI()

        @JvmStatic external fun nativeInitMainThread()

        @JvmStatic external fun nativeCleanupMainThread()

        @JvmStatic external fun nativeRunMain(library: String, function: String, arguments: Any): Int

        @JvmStatic external fun nativeLowMemory()

        @JvmStatic external fun nativeSendQuit()

        @JvmStatic external fun nativeQuit()

        @JvmStatic external fun nativePause()

        @JvmStatic external fun nativeResume()

        @JvmStatic external fun nativeFocusChanged(hasFocus: Boolean)

        @JvmStatic external fun onNativeDropFile(filename: String)

        @JvmStatic external fun nativeSetScreenResolution(
            surfaceWidth: Int,
            surfaceHeight: Int,
            deviceWidth: Int,
            deviceHeight: Int,
            density: Float,
            rate: Float,
        )

        @JvmStatic external fun onNativeResize()

        @JvmStatic external fun onNativeKeyDown(keycode: Int)

        @JvmStatic external fun onNativeKeyUp(keycode: Int)

        @JvmStatic external fun onNativeSoftReturnKey(): Boolean

        @JvmStatic external fun onNativeKeyboardFocusLost()

        @JvmStatic external fun onNativeMouse(button: Int, action: Int, x: Float, y: Float, relative: Boolean)

        @JvmStatic external fun onNativeMouseCaptureChanged(captured: Boolean)

        @JvmStatic external fun onNativeTouch(touchDevId: Int, pointerFingerId: Int, action: Int, x: Float, y: Float, p: Float)

        @JvmStatic external fun onNativePen(penId: Int, deviceType: Int, button: Int, action: Int, x: Float, y: Float, p: Float)

        @JvmStatic external fun onNativeAccel(x: Float, y: Float, z: Float)

        @JvmStatic external fun onNativeClipboardChanged()

        @JvmStatic external fun onNativeSurfaceCreated()

        @JvmStatic external fun onNativeSurfaceChanged()

        @JvmStatic external fun onNativeSurfaceDestroyed()

        @JvmStatic external fun onNativeScreenKeyboardShown()

        @JvmStatic external fun onNativeScreenKeyboardHidden()

        @JvmStatic external fun nativeGetHint(name: String): String?

        @JvmStatic external fun nativeGetHintBoolean(name: String, defaultValue: Boolean): Boolean

        @JvmStatic external fun nativeSetenv(name: String, value: String)

        @JvmStatic external fun nativeSetNaturalOrientation(orientation: Int)

        @JvmStatic external fun onNativeRotationChanged(rotation: Int)

        @JvmStatic external fun onNativeInsetsChanged(left: Int, right: Int, top: Int, bottom: Int)

        @JvmStatic external fun nativeAddTouch(touchId: Int, name: String)

        @JvmStatic external fun nativePermissionResult(requestCode: Int, result: Boolean)

        @JvmStatic external fun onNativeLocaleChanged()

        @JvmStatic external fun onNativeDarkModeChanged(enabled: Boolean)

        @JvmStatic external fun nativeAllowRecreateActivity(): Boolean

        @JvmStatic external fun nativeCheckSDLThreadCounter(): Int

        @JvmStatic external fun onNativeFileDialog(requestCode: Int, filelist: Array<String>, filter: Int)

        @JvmStatic external fun onNativePinchStart()

        @JvmStatic external fun onNativePinchUpdate(scale: Float)

        @JvmStatic external fun onNativePinchEnd()

        // Java methods SDL calls through JNI. Its strings may be null, so reference parameters are nullable.

        /** Called by SDL through JNI from the SDLMain thread, which can't touch the view directly. */
        @JvmStatic
        fun setActivityTitle(title: String?): Boolean = mSingleton?.sendCommand(COMMAND_CHANGE_TITLE, title) ?: false

        /** Called by SDL through JNI from the SDLMain thread, which can't touch the view directly. */
        @JvmStatic
        fun setWindowStyle(fullscreen: Boolean) {
            mSingleton?.sendCommand(COMMAND_CHANGE_WINDOW_STYLE, if (fullscreen) 1 else 0)
        }

        /** Called by SDL through JNI. Static for JNI, it calls the overridable setOrientationBis. */
        @JvmStatic
        fun setOrientation(w: Int, h: Int, resizable: Boolean, hint: String?) {
            mSingleton?.setOrientationBis(w, h, resizable, hint)
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun minimizeWindow() {
            val activity = mSingleton ?: return
            val startMain = Intent(Intent.ACTION_MAIN)
                .addCategory(Intent.CATEGORY_HOME)
                .setFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            activity.startActivity(startMain)
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun shouldMinimizeOnFocusLoss(): Boolean = false

        /** Called by SDL through JNI. */
        @JvmStatic
        fun supportsRelativeMouse(): Boolean = motionListener.supportsRelativeMouse()

        /** Called by SDL through JNI. */
        @JvmStatic
        fun setRelativeMouseEnabled(enabled: Boolean): Boolean {
            if (enabled && !supportsRelativeMouse()) return false
            return motionListener.setRelativeMouseEnabled(enabled)
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun sendMessage(command: Int, param: Int): Boolean = mSingleton?.sendCommand(command, param) ?: false

        /** Called by SDL through JNI. */
        @JvmStatic
        fun getContext(): Activity? = SDL.getContext()

        /** Called by SDL through JNI. */
        @JvmStatic
        fun isAndroidTV(): Boolean {
            val uiModeManager = getContext()?.getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
            if (uiModeManager?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION) return true
            if (Build.MANUFACTURER == "MINIX" && Build.MODEL == "NEO-U1") return true
            return Build.MANUFACTURER == "Amlogic" && (Build.MODEL.startsWith("TV") || Build.MODEL == "X96-W" || Build.MODEL == "A95X-R1")
        }

        @JvmStatic
        fun isVRHeadset(): Boolean =
            (Build.MANUFACTURER == "Oculus" && Build.MODEL.startsWith("Quest")) || Build.MANUFACTURER == "Pico"

        @JvmStatic
        fun getDiagonal(): Double {
            val activity = getContext() ?: return 0.0
            val metrics = DisplayMetrics()
            activity.windowManager.defaultDisplay.getMetrics(metrics)
            val widthInches = metrics.widthPixels / metrics.xdpi.toDouble()
            val heightInches = metrics.heightPixels / metrics.ydpi.toDouble()
            return sqrt(widthInches * widthInches + heightInches * heightInches)
        }

        /** Called by SDL through JNI: seven inches or more across is a tablet. */
        @JvmStatic
        fun isTablet(): Boolean = getDiagonal() >= 7.0

        /** Called by SDL through JNI. */
        @JvmStatic
        fun isChromebook(): Boolean {
            // https://stackoverflow.com/questions/39784415/how-to-detect-programmatically-if-android-app-is-running-in-chrome-book-or-in
            val packageManager = getContext()?.packageManager
            if (packageManager != null &&
                (packageManager.hasSystemFeature("org.chromium.arc") || packageManager.hasSystemFeature("org.chromium.arc.device_management"))
            ) {
                return true
            }
            // The Chromebook AVD emulator.
            return Build.MODEL?.startsWith("sdk_gpc_") == true
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun isDeXMode(): Boolean = try {
            val config = getContext()!!.resources.configuration
            val configClass = config.javaClass
            configClass.getField("SEM_DESKTOP_MODE_ENABLED").getInt(null) == configClass.getField("semDesktopModeEnabled").getInt(config)
        } catch (_: Exception) {
            false
        }

        /** Called by SDL through JNI: sets the manifest's SDL_ENV.* meta-data as environment variables. */
        @JvmStatic
        fun getManifestEnvironmentVariables(): Boolean {
            try {
                val context = getContext() ?: return false
                val bundle = context.packageManager.getApplicationInfo(context.packageName, PackageManager.GET_META_DATA).metaData
                    ?: return false
                val prefix = "SDL_ENV."
                for (key in bundle.keySet()) {
                    if (!key.startsWith(prefix)) continue
                    val value = bundle.get(key) ?: continue
                    nativeSetenv(key.substring(prefix.length), value.toString())
                }
                return true
            } catch (e: Exception) {
                Log.v(TAG, "exception $e")
            }
            return false
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun showTextInput(inputType: Int, x: Int, y: Int, w: Int, h: Int): Boolean =
            // Runs on the main thread.
            mSingleton?.commandHandler?.post(ShowTextInputTask(inputType, x, y, w, h)) == true

        /** Ctrl+key goes to SDL as key down/up, not text input. */
        @JvmStatic
        fun isTextInputEvent(event: KeyEvent): Boolean =
            !event.isCtrlPressed && (event.isPrintingKey || event.keyCode == KeyEvent.KEYCODE_SPACE)

        @JvmStatic
        fun handleKeyEvent(v: View?, keyCode: Int, event: KeyEvent, ic: InputConnection?): Boolean {
            val deviceId = event.deviceId
            var source = event.source
            if (source == InputDevice.SOURCE_UNKNOWN) {
                InputDevice.getDevice(deviceId)?.let { source = it.sources }
            }

            // Joystick, D-pad and gamepad sources may also be keyboards, so they are tried as pads
            // first, checking all of the device's sources (a pad's keys may come from its keyboard source).
            if (SDLControllerManager.isDeviceSDLJoystick(deviceId)) {
                when (event.action) {
                    KeyEvent.ACTION_DOWN -> if (SDLControllerManager.onNativePadDown(deviceId, keyCode, event.scanCode)) return true
                    KeyEvent.ACTION_UP -> if (SDLControllerManager.onNativePadUp(deviceId, keyCode, event.scanCode)) return true
                }
            }

            // Some devices send key events for mouse BACK/FORWARD buttons: they are swallowed here
            // (sending them to SDL as mouse input is messy, and the system would call onBackPressed).
            // The Oculus Quest controller's back button arrives as a mouse source and stays a key.
            if ((source and InputDevice.SOURCE_MOUSE) == InputDevice.SOURCE_MOUSE && !isVRHeadset() &&
                (keyCode == KeyEvent.KEYCODE_BACK || keyCode == KeyEvent.KEYCODE_FORWARD) &&
                (event.action == KeyEvent.ACTION_DOWN || event.action == KeyEvent.ACTION_UP)
            ) {
                return true
            }

            when (event.action) {
                KeyEvent.ACTION_DOWN -> {
                    onNativeKeyDown(keyCode)
                    if (isTextInputEvent(event)) {
                        val text = event.unicodeChar.toChar().toString()
                        if (ic != null) ic.commitText(text, 1) else SDLInputConnection.nativeCommitText(text, 1)
                    }
                    return true
                }
                KeyEvent.ACTION_UP -> {
                    onNativeKeyUp(keyCode)
                    return true
                }
            }
            return false
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun getNativeSurface(): Surface? = mSurface?.getNativeSurface()

        /** Called by SDL through JNI. Touchscreens and virtual devices (which can send touchscreen events). */
        @JvmStatic
        fun initTouch() {
            for (id in InputDevice.getDeviceIds()) {
                val device = InputDevice.getDevice(id) ?: continue
                if ((device.sources and InputDevice.SOURCE_TOUCHSCREEN) == InputDevice.SOURCE_TOUCHSCREEN || device.isVirtual) {
                    nativeAddTouch(device.id, device.name)
                }
            }
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun clipboardHasText(): Boolean = mClipboardHandler?.clipboardHasText() ?: false

        /** Called by SDL through JNI. */
        @JvmStatic
        fun clipboardGetText(): String? = mClipboardHandler?.clipboardGetText()

        /** Called by SDL through JNI. */
        @JvmStatic
        fun clipboardSetText(string: String?) {
            mClipboardHandler?.clipboardSetText(string.orEmpty())
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun createCustomCursor(colors: IntArray?, width: Int, height: Int, hotSpotX: Int, hotSpotY: Int): Int {
            val bitmap = Bitmap.createBitmap(colors ?: return 0, width, height, Bitmap.Config.ARGB_8888)
            ++mLastCursorID
            try {
                mCursors[mLastCursorID] = PointerIcon.create(bitmap, hotSpotX.toFloat(), hotSpotY.toFloat())
            } catch (_: Exception) {
                return 0
            }
            return mLastCursorID
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun destroyCustomCursor(cursorID: Int) {
            mCursors.remove(cursorID)
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun setCustomCursor(cursorID: Int): Boolean = try {
            mSurface!!.pointerIcon = mCursors[cursorID]
            true
        } catch (_: Exception) {
            false
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun setSystemCursor(cursorID: Int): Boolean {
            val cursorType = when (cursorID) {
                SDL_SYSTEM_CURSOR_ARROW -> PointerIcon.TYPE_ARROW
                SDL_SYSTEM_CURSOR_IBEAM -> PointerIcon.TYPE_TEXT
                SDL_SYSTEM_CURSOR_WAIT, SDL_SYSTEM_CURSOR_WAITARROW -> PointerIcon.TYPE_WAIT
                SDL_SYSTEM_CURSOR_CROSSHAIR -> PointerIcon.TYPE_CROSSHAIR
                SDL_SYSTEM_CURSOR_SIZENWSE, SDL_SYSTEM_CURSOR_WINDOW_TOPLEFT, SDL_SYSTEM_CURSOR_WINDOW_BOTTOMRIGHT ->
                    PointerIcon.TYPE_TOP_LEFT_DIAGONAL_DOUBLE_ARROW
                SDL_SYSTEM_CURSOR_SIZENESW, SDL_SYSTEM_CURSOR_WINDOW_TOPRIGHT, SDL_SYSTEM_CURSOR_WINDOW_BOTTOMLEFT ->
                    PointerIcon.TYPE_TOP_RIGHT_DIAGONAL_DOUBLE_ARROW
                SDL_SYSTEM_CURSOR_SIZEWE, SDL_SYSTEM_CURSOR_WINDOW_RIGHT, SDL_SYSTEM_CURSOR_WINDOW_LEFT ->
                    PointerIcon.TYPE_HORIZONTAL_DOUBLE_ARROW
                SDL_SYSTEM_CURSOR_SIZENS, SDL_SYSTEM_CURSOR_WINDOW_TOP, SDL_SYSTEM_CURSOR_WINDOW_BOTTOM ->
                    PointerIcon.TYPE_VERTICAL_DOUBLE_ARROW
                SDL_SYSTEM_CURSOR_SIZEALL -> PointerIcon.TYPE_GRAB
                SDL_SYSTEM_CURSOR_NO -> PointerIcon.TYPE_NO_DROP
                SDL_SYSTEM_CURSOR_HAND -> PointerIcon.TYPE_HAND
                else -> PointerIcon.TYPE_NULL
            }
            return try {
                mSurface!!.pointerIcon = PointerIcon.getSystemIcon(getContext()!!, cursorType)
                true
            } catch (_: Exception) {
                false
            }
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun requestPermission(permission: String?, requestCode: Int) {
            val activity = getContext() ?: return
            if (permission == null) {
                nativePermissionResult(requestCode, false)
                return
            }
            if (activity.checkSelfPermission(permission) != PackageManager.PERMISSION_GRANTED) {
                activity.requestPermissions(arrayOf(permission), requestCode)
            } else {
                nativePermissionResult(requestCode, true)
            }
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun openURL(url: String?): Boolean = try {
            val i = Intent(Intent.ACTION_VIEW, Uri.parse(url))
                .addFlags(Intent.FLAG_ACTIVITY_NO_HISTORY or Intent.FLAG_ACTIVITY_MULTIPLE_TASK or Intent.FLAG_ACTIVITY_NEW_DOCUMENT)
            mSingleton!!.startActivity(i)
            true
        } catch (_: Exception) {
            false
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun showToast(message: String?, duration: Int, gravity: Int, xOffset: Int, yOffset: Int): Boolean {
            val activity = mSingleton ?: return false
            return try {
                activity.runOnUiThread {
                    try {
                        val toast = Toast.makeText(activity, message, duration)
                        if (gravity >= 0) toast.setGravity(gravity, xOffset, yOffset)
                        toast.show()
                    } catch (ex: Exception) {
                        Log.e(TAG, ex.message.orEmpty())
                    }
                }
                true
            } catch (_: Exception) {
                false
            }
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        @Throws(Exception::class)
        fun openFileDescriptor(uri: String, mode: String): Int {
            val activity = mSingleton ?: return -1
            return try {
                activity.contentResolver.openFileDescriptor(Uri.parse(uri), mode)?.detachFd() ?: -1
            } catch (e: FileNotFoundException) {
                e.printStackTrace()
                -1
            }
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun showFileDialog(filters: Array<String>?, allowMultiple: Boolean, forWrite: Boolean, requestCode: Int): Boolean {
            val activity = mSingleton ?: return false
            val multiple = allowMultiple && !forWrite

            // Extension lists ("png;jpg", or "*") as MIME types.
            val mimeTypeMap = MimeTypeMap.getSingleton()
            val mimes = ArrayList<String>()
            for (pattern in filters.orEmpty()) {
                val extensions = pattern.split(";")
                if (extensions.size == 1 && extensions[0] == "*") {
                    mimes.add("*/*")
                } else {
                    extensions.mapNotNullTo(mimes) { mimeTypeMap.getMimeTypeFromExtension(it) }
                }
            }

            val intent = Intent(if (forWrite) Intent.ACTION_CREATE_DOCUMENT else Intent.ACTION_OPEN_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, multiple)
            when (mimes.size) {
                0 -> intent.type = "*/*"
                1 -> intent.type = mimes[0]
                else -> {
                    intent.type = "*/*"
                    intent.putExtra(Intent.EXTRA_MIME_TYPES, mimes.toTypedArray())
                }
            }

            try {
                activity.startActivityForResult(intent, requestCode)
            } catch (e: ActivityNotFoundException) {
                Log.e(TAG, "Unable to open file dialog.", e)
                return false
            }
            mFileDialogState = SDLFileDialogState(requestCode, multiple)
            return true
        }

        /** Called by SDL through JNI. */
        @JvmStatic
        fun getPreferredLocales(): String {
            val locales = LocaleList.getAdjustedDefault()
            return (0 until locales.size()).joinToString(",") { formatLocale(locales[it]) }
        }

        @JvmStatic
        fun formatLocale(locale: Locale): String {
            val lang = when (locale.language) {
                // Indonesian is "id" in ISO 639.2 but "in" on Android, for Java backwards compatibility.
                "in" -> "id"
                // The language is never empty.
                "" -> "und"
                else -> locale.language
            }
            return if (locale.country.isEmpty()) lang else lang + "_" + locale.country
        }
    }
}

/** Runs the SDL application: SDLActivity.main() on the SDLThread. */
internal class SDLMain : Runnable {
    override fun run() {
        try {
            Process.setThreadPriority(Process.THREAD_PRIORITY_DISPLAY)
        } catch (e: Exception) {
            Log.v("SDL", "modify thread properties failed $e")
        }

        SDLActivity.nativeInitMainThread()
        SDLActivity.mSingleton?.runMain()
        SDLActivity.nativeCleanupMainThread()

        val activity = SDLActivity.mSingleton
        if (activity != null && !activity.isFinishing) {
            // Finish the Activity (otherwise it is already being destroyed).
            SDLActivity.mSDLThread = null
            SDLActivity.mSDLMainFinished = true
            activity.finish()
        }
    }
}

/** The system clipboard, reporting changes to SDL. */
internal class SDLClipboardHandler(context: Context) : ClipboardManager.OnPrimaryClipChangedListener {
    private val mClipMgr = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager

    init {
        mClipMgr.addPrimaryClipChangedListener(this)
    }

    fun clipboardHasText(): Boolean = mClipMgr.hasPrimaryClip()

    fun clipboardGetText(): String? = mClipMgr.primaryClip?.getItemAt(0)?.text?.toString()

    fun clipboardSetText(string: String) {
        mClipMgr.removePrimaryClipChangedListener(this)
        if (string.isEmpty()) mClipMgr.clearPrimaryClip() else mClipMgr.setPrimaryClip(ClipData.newPlainText(null, string))
        mClipMgr.addPrimaryClipChangedListener(this)
    }

    override fun onPrimaryClipChanged() {
        SDLActivity.onNativeClipboardChanged()
    }
}
