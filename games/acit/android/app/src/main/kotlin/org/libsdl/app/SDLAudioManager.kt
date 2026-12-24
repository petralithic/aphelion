// Kotlin port of SDL 3.4.22's Android Java glue (zlib license).
package org.libsdl.app

import android.content.Context
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Process
import android.util.Log

/**
 * Audio device hotplug and audio thread setup. SDL_android.c registers the natives on this
 * class and calls registerAudioDeviceCallback, unregisterAudioDeviceCallback and
 * audioSetThreadPriority as static methods, so they stay @JvmStatic.
 */
internal object SDLAudioManager {
    private const val TAG = "SDLAudio"

    private var mContext: Context? = null
    private var mAudioDeviceCallback: AudioDeviceCallback? = null

    // The audio manager the device callback is registered with: the context may be cleared before it's unregistered.
    private var mAudioDeviceCallbackManager: AudioManager? = null

    @JvmStatic
    fun initialize() {
        mAudioDeviceCallback = object : AudioDeviceCallback() {
            override fun onAudioDevicesAdded(addedDevices: Array<AudioDeviceInfo>) {
                for (info in addedDevices) nativeAddAudioDevice(info.isSink, info.productName.toString(), info.id)
            }

            override fun onAudioDevicesRemoved(removedDevices: Array<AudioDeviceInfo>) {
                for (info in removedDevices) nativeRemoveAudioDevice(info.isSink, info.id)
            }
        }
    }

    @JvmStatic
    fun setContext(context: Context?) {
        mContext = context
    }

    /** Called by SDL through JNI. */
    @JvmStatic
    fun registerAudioDeviceCallback() {
        val audioManager = mContext?.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
        // The initial list, before hotplug callbacks fire.
        for (dev in audioManager.getDevices(AudioManager.GET_DEVICES_OUTPUTS)) {
            if (dev.type == AudioDeviceInfo.TYPE_TELEPHONY) continue // cannot be opened
            nativeAddAudioDevice(dev.isSink, dev.productName.toString(), dev.id)
        }
        for (dev in audioManager.getDevices(AudioManager.GET_DEVICES_INPUTS)) {
            nativeAddAudioDevice(dev.isSink, dev.productName.toString(), dev.id)
        }
        audioManager.registerAudioDeviceCallback(mAudioDeviceCallback, null)
        mAudioDeviceCallbackManager = audioManager
    }

    /** Called by SDL through JNI. */
    @JvmStatic
    fun unregisterAudioDeviceCallback() {
        val manager = mAudioDeviceCallbackManager ?: return
        manager.unregisterAudioDeviceCallback(mAudioDeviceCallback)
        mAudioDeviceCallbackManager = null
    }

    /** Called by SDL through JNI on each audio thread it starts. */
    @JvmStatic
    fun audioSetThreadPriority(recording: Boolean, deviceId: Int) {
        try {
            Thread.currentThread().name = (if (recording) "SDLAudioC" else "SDLAudioP") + deviceId
            Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
        } catch (e: Exception) {
            Log.v(TAG, "modify thread properties failed $e")
        }
    }

    @JvmStatic external fun nativeSetupJNI()

    @JvmStatic external fun nativeRemoveAudioDevice(recording: Boolean, deviceId: Int)

    @JvmStatic external fun nativeAddAudioDevice(recording: Boolean, name: String, deviceId: Int)
}
