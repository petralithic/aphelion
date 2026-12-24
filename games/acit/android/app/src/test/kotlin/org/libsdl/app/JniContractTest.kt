package org.libsdl.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.lang.reflect.Method
import java.lang.reflect.Modifier

/**
 * The JVM shape SDL's native code binds to: every method SDL 3.4.22's SDL_android.c and
 * hidapi/android/hid.cpp register (RegisterNatives) or look up (Get[Static]MethodID), by
 * class, name, descriptor, static or not and native or not. RegisterNatives fails the whole
 * class when one entry is missing, and a missing method ID silently disables a feature, so a
 * rename, a dropped @JvmStatic or a changed parameter type fails here instead of on a phone.
 */
class JniContractTest {
    private enum class Kind { STATIC_NATIVE, STATIC, NATIVE, INSTANCE }

    private class Entry(val cls: String, val name: String, val descriptor: String, val kind: Kind)

    private fun natives(cls: String, vararg sigs: Pair<String, String>) = sigs.map { Entry(cls, it.first, it.second, Kind.STATIC_NATIVE) }
    private fun statics(cls: String, vararg sigs: Pair<String, String>) = sigs.map { Entry(cls, it.first, it.second, Kind.STATIC) }

    private val activity = "org.libsdl.app.SDLActivity"
    private val controller = "org.libsdl.app.SDLControllerManager"
    private val audio = "org.libsdl.app.SDLAudioManager"
    private val hid = "org.libsdl.app.HIDDeviceManager"

    private val contract: List<Entry> =
        // SDL_android.c SDLActivity_tab (with Aphelion's onNativeMouseCaptureChanged, patches/sdl3-android.patch).
        natives(
            activity,
            "nativeGetVersion" to "()Ljava/lang/String;",
            "nativeSetupJNI" to "()V",
            "nativeInitMainThread" to "()V",
            "nativeCleanupMainThread" to "()V",
            "nativeRunMain" to "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/Object;)I",
            "onNativeDropFile" to "(Ljava/lang/String;)V",
            "nativeSetScreenResolution" to "(IIIIFF)V",
            "onNativeResize" to "()V",
            "onNativeSurfaceCreated" to "()V",
            "onNativeSurfaceChanged" to "()V",
            "onNativeSurfaceDestroyed" to "()V",
            "onNativeScreenKeyboardShown" to "()V",
            "onNativeScreenKeyboardHidden" to "()V",
            "onNativeKeyDown" to "(I)V",
            "onNativeKeyUp" to "(I)V",
            "onNativeSoftReturnKey" to "()Z",
            "onNativeKeyboardFocusLost" to "()V",
            "onNativeTouch" to "(IIIFFF)V",
            "onNativePinchStart" to "()V",
            "onNativePinchUpdate" to "(F)V",
            "onNativePinchEnd" to "()V",
            "onNativeMouse" to "(IIFFZ)V",
            "onNativeMouseCaptureChanged" to "(Z)V",
            "onNativePen" to "(IIIIFFF)V",
            "onNativeAccel" to "(FFF)V",
            "onNativeClipboardChanged" to "()V",
            "nativeLowMemory" to "()V",
            "onNativeLocaleChanged" to "()V",
            "onNativeDarkModeChanged" to "(Z)V",
            "nativeSendQuit" to "()V",
            "nativeQuit" to "()V",
            "nativePause" to "()V",
            "nativeResume" to "()V",
            "nativeFocusChanged" to "(Z)V",
            "nativeGetHint" to "(Ljava/lang/String;)Ljava/lang/String;",
            "nativeGetHintBoolean" to "(Ljava/lang/String;Z)Z",
            "nativeSetenv" to "(Ljava/lang/String;Ljava/lang/String;)V",
            "nativeSetNaturalOrientation" to "(I)V",
            "onNativeRotationChanged" to "(I)V",
            "onNativeInsetsChanged" to "(IIII)V",
            "nativeAddTouch" to "(ILjava/lang/String;)V",
            "nativePermissionResult" to "(IZ)V",
            "nativeAllowRecreateActivity" to "()Z",
            "nativeCheckSDLThreadCounter" to "()I",
            "onNativeFileDialog" to "(I[Ljava/lang/String;I)V",
        ) +
            // SDL_android.c nativeSetupJNI: the activity's static methods.
            statics(
                activity,
                "clipboardGetText" to "()Ljava/lang/String;",
                "clipboardHasText" to "()Z",
                "clipboardSetText" to "(Ljava/lang/String;)V",
                "createCustomCursor" to "([IIIII)I",
                "destroyCustomCursor" to "(I)V",
                "getContext" to "()Landroid/app/Activity;",
                "getManifestEnvironmentVariables" to "()Z",
                "getNativeSurface" to "()Landroid/view/Surface;",
                "initTouch" to "()V",
                "isAndroidTV" to "()Z",
                "isChromebook" to "()Z",
                "isDeXMode" to "()Z",
                "isTablet" to "()Z",
                "manualBackButton" to "()V",
                "minimizeWindow" to "()V",
                "openURL" to "(Ljava/lang/String;)Z",
                "requestPermission" to "(Ljava/lang/String;I)V",
                "showToast" to "(Ljava/lang/String;IIII)Z",
                "sendMessage" to "(II)Z",
                "setActivityTitle" to "(Ljava/lang/String;)Z",
                "setCustomCursor" to "(I)Z",
                "setOrientation" to "(IIZLjava/lang/String;)V",
                "setRelativeMouseEnabled" to "(Z)Z",
                "setSystemCursor" to "(I)Z",
                "setWindowStyle" to "(Z)V",
                "shouldMinimizeOnFocusLoss" to "()Z",
                "showTextInput" to "(IIIII)Z",
                "supportsRelativeMouse" to "()Z",
                "openFileDescriptor" to "(Ljava/lang/String;Ljava/lang/String;)I",
                "showFileDialog" to "([Ljava/lang/String;ZZI)Z",
                "getPreferredLocales" to "()Ljava/lang/String;",
            ) +
            // SDL_android.c Android_JNI_ShowMessageBox calls it on the activity.
            listOf(
                Entry(activity, "messageboxShowMessageBox", "(ILjava/lang/String;Ljava/lang/String;[I[I[Ljava/lang/String;[I)I", Kind.INSTANCE),
            ) +
            // SDLInputConnection_tab.
            natives(
                "org.libsdl.app.SDLInputConnection",
                "nativeCommitText" to "(Ljava/lang/String;I)V",
                "nativeGenerateScancodeForUnichar" to "(C)V",
            ) +
            // SDLAudioManager_tab and the audio nativeSetupJNI lookups.
            natives(
                audio,
                "nativeSetupJNI" to "()V",
                "nativeAddAudioDevice" to "(ZLjava/lang/String;I)V",
                "nativeRemoveAudioDevice" to "(ZI)V",
            ) +
            statics(
                audio,
                "registerAudioDeviceCallback" to "()V",
                "unregisterAudioDeviceCallback" to "()V",
                "audioSetThreadPriority" to "(ZI)V",
            ) +
            // SDLControllerManager_tab and the controller nativeSetupJNI lookups.
            natives(
                controller,
                "nativeSetupJNI" to "()V",
                "onNativePadDown" to "(III)Z",
                "onNativePadUp" to "(III)Z",
                "onNativeJoy" to "(IIF)V",
                "onNativeHat" to "(IIII)V",
                "onNativeJoySensor" to "(IIJFFF)V",
                "nativeAddJoystick" to "(ILjava/lang/String;Ljava/lang/String;IIIIIIZZZZ)V",
                "nativeRemoveJoystick" to "(I)V",
                "nativeAddHaptic" to "(ILjava/lang/String;)V",
                "nativeRemoveHaptic" to "(I)V",
            ) +
            statics(
                controller,
                "pollInputDevices" to "()V",
                "joystickSetLED" to "(IIII)V",
                "joystickSetSensorsEnabled" to "(IZ)V",
                "pollHapticDevices" to "()V",
                "hapticRun" to "(IFI)V",
                "hapticRumble" to "(IFFI)V",
                "hapticStop" to "(I)V",
            ) +
            // hid.cpp HIDDeviceManager_tab (instance natives) and its callback lookups.
            listOf(
                "HIDDeviceRegisterCallback" to "()V",
                "HIDDeviceReleaseCallback" to "()V",
                "HIDDeviceConnected" to "(ILjava/lang/String;IILjava/lang/String;ILjava/lang/String;Ljava/lang/String;IIIIZI)V",
                "HIDDeviceOpenPending" to "(I)V",
                "HIDDeviceOpenResult" to "(IZ)V",
                "HIDDeviceDisconnected" to "(I)V",
                "HIDDeviceInputReport" to "(I[B)V",
                "HIDDeviceReportResponse" to "(I[B)V",
            ).map { Entry(hid, it.first, it.second, Kind.NATIVE) } +
            listOf(
                "initialize" to "(ZZ)Z",
                "openDevice" to "(I)Z",
                "writeReport" to "(I[BZ)I",
                "readReport" to "(I[BZ)Z",
                "closeDevice" to "(I)V",
            ).map { Entry(hid, it.first, it.second, Kind.INSTANCE) }

    private fun descriptor(type: Class<*>): String = when {
        type.isArray -> "[" + descriptor(type.componentType!!)
        type == Void.TYPE -> "V"
        type == java.lang.Boolean.TYPE -> "Z"
        type == java.lang.Byte.TYPE -> "B"
        type == java.lang.Character.TYPE -> "C"
        type == java.lang.Short.TYPE -> "S"
        type == Integer.TYPE -> "I"
        type == java.lang.Long.TYPE -> "J"
        type == java.lang.Float.TYPE -> "F"
        type == java.lang.Double.TYPE -> "D"
        else -> "L" + type.name.replace('.', '/') + ";"
    }

    private fun descriptor(m: Method): String = m.parameterTypes.joinToString("", "(", ")") { descriptor(it) } + descriptor(m.returnType)

    @Test
    fun everyMethodSdlBindsHasItsNameDescriptorAndKind() {
        val loader = javaClass.classLoader
        val problems = contract.mapNotNull { e ->
            // initialize = false: no static initializer runs, so no Android stub is touched.
            val cls = Class.forName(e.cls, false, loader)
            val m = cls.declaredMethods.firstOrNull { it.name == e.name && descriptor(it) == e.descriptor }
                ?: return@mapNotNull "${e.cls}.${e.name}${e.descriptor}: missing"
            val static = Modifier.isStatic(m.modifiers)
            val native = Modifier.isNative(m.modifiers)
            val want = when (e.kind) {
                Kind.STATIC_NATIVE -> static && native
                Kind.STATIC -> static && !native
                Kind.NATIVE -> !static && native
                Kind.INSTANCE -> !static && !native
            }
            if (want) null else "${e.cls}.${e.name}${e.descriptor}: static=$static native=$native, want ${e.kind}"
        }
        assertEquals("JNI contract mismatches:\n" + problems.joinToString("\n"), 0, problems.size)
    }

    @Test
    fun theClassesSdlRegistersNativesOnKeepTheirNames() {
        // register_methods uses FindClass with these exact names.
        for (name in listOf("SDLActivity", "SDLInputConnection", "SDLAudioManager", "SDLControllerManager", "HIDDeviceManager")) {
            val cls = Class.forName("org.libsdl.app.$name", false, javaClass.classLoader)
            assertTrue("$name is not a top-level class", cls.enclosingClass == null)
        }
    }
}
