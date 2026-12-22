import java.io.File
import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

val keystoreProperties = Properties().apply {
    listOf(
        file("../keystore.properties"),
        file("../../../keystore/keystore.properties"),
    ).firstOrNull { it.isFile }?.let { propFile ->
        propFile.inputStream().use { load(it) }
        putIfAbsent("__baseDir", propFile.parentFile.absolutePath)
    }
}

fun resolveReleaseSigning(): Map<String, String>? {
    val envPath = System.getenv("ANDROID_KEYSTORE_PATH")?.trim().orEmpty()
    val envStorePass = System.getenv("ANDROID_KEYSTORE_PASSWORD").orEmpty()
    val envAlias = System.getenv("ANDROID_KEY_ALIAS")?.trim().orEmpty()
    val envKeyPass = System.getenv("ANDROID_KEY_PASSWORD").orEmpty()
    if (envPath.isNotEmpty() && envStorePass.isNotEmpty() && envAlias.isNotEmpty()) {
        val f = File(envPath)
        if (f.isFile) {
            return mapOf(
                "storeFile" to f.absolutePath,
                "storePassword" to envStorePass,
                "keyAlias" to envAlias,
                "keyPassword" to envKeyPass.ifEmpty { envStorePass },
            )
        }
    }
    val propPath = keystoreProperties.getProperty("storeFile", "").trim()
    val propStorePass = keystoreProperties.getProperty("storePassword", "").trim()
    val propAlias = keystoreProperties.getProperty("keyAlias", "").trim()
    val propKeyPass = keystoreProperties.getProperty("keyPassword", "").trim()
    if (propPath.isNotEmpty() && propStorePass.isNotEmpty() && propAlias.isNotEmpty()) {
        val baseDir = keystoreProperties.getProperty("__baseDir", projectDir.absolutePath)
        val f = File(propPath).let { if (it.isAbsolute) it else File(baseDir, propPath) }
        if (f.isFile) {
            return mapOf(
                "storeFile" to f.canonicalPath,
                "storePassword" to propStorePass,
                "keyAlias" to propAlias,
                "keyPassword" to propKeyPass.ifEmpty { propStorePass },
            )
        }
    }
    return null
}

fun computeMonotonicVersionCode(verName: String, localSeq: Int?): Int {
    val parts = verName.split("-", limit = 2)[0].split(".")
    val major = parts.getOrNull(0)?.toIntOrNull() ?: 0
    val minor = parts.getOrNull(1)?.toIntOrNull() ?: 1
    val patch = parts.getOrNull(2)?.toIntOrNull() ?: 0
    val offset = localSeq ?: 999
    return major * 10_000_000 + minor * 100_000 + patch * 1_000 + offset
}

android {
    namespace = "com.crackrammer.prismlink"
    compileSdk = 36
    ndkVersion = "29.0.14206865"

    val baseVersionName = (project.findProperty("prismlinkVersionName") as String?)
        ?.trim()
        ?.takeIf { it.isNotEmpty() }
        ?: "0.3.0"
    val localBuildSeq = (project.findProperty("prismlinkLocalSeq") as String?)
        ?.trim()
        ?.toIntOrNull()
        ?.takeIf { it in 1..998 }
        ?: System.getenv("PRISMLINK_ANDROID_LOCAL_BUILD_SEQ")
            ?.trim()
            ?.toIntOrNull()
            ?.takeIf { it in 1..998 }
    val explicitVersionCode = (project.findProperty("prismlinkVersionCode") as String?)
        ?.trim()
        ?.toIntOrNull()
    val resolvedVersionCode = explicitVersionCode ?: computeMonotonicVersionCode(baseVersionName, localBuildSeq)
    val resolvedVersionName = if (localBuildSeq != null && !baseVersionName.contains("-local.")) {
        "$baseVersionName-local.$localBuildSeq"
    } else {
        baseVersionName
    }
    val requestedAbis = (project.findProperty("prismlinkAbis") as String?)
        ?.split(",")
        ?.map { it.trim() }
        ?.filter { it.isNotEmpty() }
        ?.takeIf { it.isNotEmpty() }
        ?: listOf("arm64-v8a", "x86_64")

    val releaseSigning = resolveReleaseSigning()

    defaultConfig {
        applicationId = "com.crackrammer.prismlink"
        minSdk = 29
        targetSdk = 36
        versionCode = resolvedVersionCode
        versionName = resolvedVersionName

        ndk {
            abiFilters.clear()
            abiFilters.addAll(requestedAbis)
        }
    }

    signingConfigs {
        if (releaseSigning != null) {
            create("release") {
                storeFile = file(releaseSigning.getValue("storeFile"))
                storePassword = releaseSigning.getValue("storePassword")
                keyAlias = releaseSigning.getValue("keyAlias")
                keyPassword = releaseSigning.getValue("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            if (releaseSigning != null) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_21
        targetCompatibility = JavaVersion.VERSION_21
    }

    kotlinOptions {
        jvmTarget = "21"
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    testOptions {
        unitTests.isReturnDefaultValues = true
    }

    // Native `.so` libraries (`libprismlink_client_ffi.so` + `libprismlink_aaudio.so`) are built
    // from a single source of truth by `scripts/build-android.sh` with 16 KB ELF page alignment
    // and placed under `src/main/jniLibs/{arm64-v8a,x86_64}` (avoids duplicate `.so` collisions).
    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }
}

dependencies {
    implementation(project(":privileged-daemon"))

    val composeBom = platform("androidx.compose:compose-bom:2025.02.00")
    implementation(composeBom)
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-graphics")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")

    // JNA required by UniFFI Kotlin bindings
    implementation("net.java.dev.jna:jna:5.16.0@aar")

    // CameraX + ZXing pure open-source QR scanner for `prismlink://pair`
    val cameraXVersion = "1.4.2"
    implementation("androidx.camera:camera-core:$cameraXVersion")
    implementation("androidx.camera:camera-camera2:$cameraXVersion")
    implementation("androidx.camera:camera-lifecycle:$cameraXVersion")
    implementation("androidx.camera:camera-view:$cameraXVersion")
    implementation("com.google.zxing:core:3.5.3")

    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
}
