# Only the Kotlin library is shrunk. SDL and the game find our classes and their members by name (JNI),
# so all of those stay as written.
-keep class org.libsdl.app.** { *; }
-keep class dev.aphelion.acit.** { *; }
-dontobfuscate
