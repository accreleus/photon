// The APK around `libphoton_android.so` (ADR-0008). `scripts/build/photon-build.sh android` builds
// the library into `build/rust/jniLibs` first, then runs `assembleDebug` here.
//
// Debug only: signed with the debug key Gradle makes on each machine. There is no release variant
// until one is decided, so none can be built by accident.

plugins {
    id("com.android.application")
}

val repository = rootDir.resolve("../../../..")

// Photon's one version: core's.
val photonVersion: String = repository.resolve("core/Cargo.toml").readLines()
    .firstNotNullOf { Regex("^version = \"(.*)\"$").find(it)?.groupValues?.get(1) }

// The NDK the Rust build uses: the build script's.
val photonNdk: String = repository.resolve("scripts/build/photon-build.sh").readLines()
    .firstNotNullOf { Regex("^ANDROID_NDK=(.*)$").find(it)?.groupValues?.get(1) }

android {
    namespace = "dev.accreleus.photon"
    compileSdk = 35
    buildToolsVersion = "35.0.0"
    // Strips the library's debug information for the APK.
    ndkVersion = photonNdk

    defaultConfig {
        applicationId = "dev.accreleus.photon"
        minSdk = 28
        targetSdk = 35
        versionCode = System.getenv("BUILD_NUM")?.toIntOrNull() ?: 1
        versionName = photonVersion

        ndk {
            abiFilters += listOf("arm64-v8a")
        }

        manifestPlaceholders["nativeLibraryName"] = "photon_android"

        // The Keystore checks (src/androidTest): an Instrumentation of its own, no test library.
        testInstrumentationRunner = "dev.accreleus.photon.KeystoreChecks"
    }

    buildTypes {
        debug {
            // PHOTON_ANDROID_ID_SUFFIX (".two") installs a build beside another, with storage of
            // its own.
            applicationIdSuffix = ".debug" + (System.getenv("PHOTON_ANDROID_ID_SUFFIX") ?: "")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    sourceSets {
        getByName("main") {
            jniLibs.srcDirs("build/rust/jniLibs")
            // The vendored UI crates' licence texts, which photon-build.sh writes here and then
            // looks for in the APK (scripts/release/mobile_backend_licences.py).
            assets.srcDir("build/licences")
            // The toolkit's NativeActivity host, vendored with the Rust half of the same crate.
            java.srcDir(repository.resolve("third_party/gpui_android/android/src/main/java"))
        }
    }

    packaging {
        jniLibs {
            // Uncompressed and page-aligned in the APK, so it is mapped straight from it.
            useLegacyPackaging = false
            // GStreamer goes in as it was built and checked: nothing is taken out of it here.
            keepDebugSymbols += "**/libgstreamer_android.so"
        }
    }
}

androidComponents {
    beforeVariants(selector().withBuildType("release")) { it.enable = false }
}

// No APK without the licence texts (`assets` above), also when Gradle is run by hand.
tasks.configureEach {
    if (name == "preBuild") {
        val licences = project.file("build/licences/MOBILE-BACKEND-LICENCES.txt")
        doFirst {
            if (licences.length() == 0L) {
                throw GradleException("$licences is missing or empty: build with scripts/build/photon-build.sh android")
            }
        }
    }
}
