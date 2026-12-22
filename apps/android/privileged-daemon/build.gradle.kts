plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "com.crackrammer.prismlink.daemon"
    compileSdk = 36

    defaultConfig {
        minSdk = 29
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_21
        targetCompatibility = JavaVersion.VERSION_21
    }

    kotlinOptions {
        jvmTarget = "21"
    }

    buildFeatures {
        aidl = true
    }

    testOptions {
        unitTests.isReturnDefaultValues = true
    }

    lint {
        // `:privileged-daemon` intentionally runs inside UID 2000 (ADB/Shizuku) or UID 0 (Root)
        // `app_process` with HiddenApiCompat double-reflection; AGP's PrivateApiDetector also
        // crashes on `Array<Class<*>>::class.java` (`[Ljava.lang.Class;`) under JDK 21/24 UAST.
        disable += setOf(
            "BlockedPrivateApi",
            "DiscouragedPrivateApi",
            "PrivateApi",
            "SoonBlockedPrivateApi",
        )
    }
}

dependencies {
    testImplementation("junit:junit:4.13.2")
}
