/*
 * The game library (libmain.so, the recompiled game and its runtime) is built
 * outside Gradle -- CMake + the NDK, see android-build in rust/acit-lift -- and copied into
 * src/main/jniLibs/arm64-v8a with libSDL2.so and libc++_shared.so. Gradle
 * only builds the launcher (Kotlin) and packages.
 */
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins { id("com.android.application") }

// android-build reads these three lines; keep each on one line.
val defaultAppId = "dev.aphelion"
val appVersionCode = 22000
val appVersionName = "1.1.0"

android {
    namespace = "dev.aphelion.acit"
    compileSdk = 36
    buildToolsVersion = "36.0.0"

    defaultConfig {
        // -PacitAppId=<id> (android-build --app-id): a copy that installs beside another.
        applicationId = (project.findProperty("acitAppId") as String?) ?: defaultAppId
        // -PacitAppName=<name> (android-build --app-name): the name under the icon.
        resValue("string", "app_name", (project.findProperty("acitAppName") as String?) ?: "Aphelion")
        minSdk = 29            // native thread-local storage (API 29); Vulkan, AAudio
        targetSdk = 36
        // -PacitVersionCode / -PacitVersionName (android-build): a build number on every release,
        // so each APK installs as an update and says which build it is.
        versionCode = (project.findProperty("acitVersionCode") as String?)?.toInt() ?: appVersionCode
        versionName = (project.findProperty("acitVersionName") as String?) ?: appVersionName
        ndk { abiFilters += "arm64-v8a" }
    }

    signingConfigs {
        create("dev") {
            storeFile = file((project.findProperty("acitKeystore") as String?) ?: "../acit-independent.keystore")
            storePassword = "android"
            keyAlias = "aphelion"
            keyPassword = "android"
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = signingConfigs.getByName("dev")
        }
        debug { signingConfig = signingConfigs.getByName("dev") }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    // Native libraries stored uncompressed and page-aligned: loaded straight
    // from the APK (a ~150 MB game library is not unpacked at install).
    packaging { jniLibs { useLegacyPackaging = false } }

    buildFeatures { resValues = true }

    // Two test processes: most of the suite is Robolectric drawing screens, one class after another.
    testOptions { unitTests { isIncludeAndroidResources = true; all { it.maxParallelForks = 2 } } }

    lint { abortOnError = false; checkReleaseBuilds = false }
}

kotlin { compilerOptions { jvmTarget = JvmTarget.JVM_17 } }

// JVM unit tests (src/test), no device needed: the launcher's logic, and its screens drawn by Robolectric.
dependencies {
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.robolectric:robolectric:4.18.1")
}
