// Kotlin port of SDL 3.4.22's Android Java glue (android-project/app/src/main/java/org/libsdl/app, zlib license).
package org.libsdl.app

import android.app.Activity
import android.content.Context

/** SDL library initialization. */
object SDL {
    private var mContext: Activity? = null

    /** Called first: sets up the native code so it can call into the Java classes. */
    @JvmStatic
    fun setupJNI() {
        SDLActivity.nativeSetupJNI()
        SDLAudioManager.nativeSetupJNI()
        SDLControllerManager.nativeSetupJNI()
    }

    /** Called each time the activity is started. */
    @JvmStatic
    fun initialize() {
        setContext(null)
        SDLActivity.initialize()
        SDLAudioManager.initialize()
        SDLControllerManager.initialize()
    }

    /** Stores the current activity (SDL or not). */
    @JvmStatic
    fun setContext(context: Activity?) {
        SDLAudioManager.setContext(context)
        mContext = context
    }

    @JvmStatic
    fun getContext(): Activity? = mContext

    /**
     * Loads [libraryName] through ReLinker when the app bundles it (it works around
     * loader bugs with many native libraries), otherwise through System.loadLibrary.
     */
    @JvmStatic
    fun loadLibrary(libraryName: String, context: Context) {
        try {
            val loader = context.classLoader
            val relinkClass = loader.loadClass("com.getkeepsafe.relinker.ReLinker")
            val relinkListenerClass = loader.loadClass("com.getkeepsafe.relinker.ReLinker\$LoadListener")
            val contextClass = loader.loadClass("android.content.Context")
            val stringClass = loader.loadClass("java.lang.String")
            // A 'force' instance reinstalls libraries that changed during an update.
            val relinkInstance = relinkClass.getDeclaredMethod("force").invoke(null)
            relinkInstance.javaClass
                .getDeclaredMethod("loadLibrary", contextClass, stringClass, stringClass, relinkListenerClass)
                .invoke(relinkInstance, context, libraryName, null, null)
        } catch (_: Throwable) {
            System.loadLibrary(libraryName)
        }
    }
}
