package com.crackrammer.prismlink.daemon.compat

import android.os.Build
import android.os.IBinder

/**
 * Controls physical panel power mode (`POWER_MODE_OFF` = 0, `POWER_MODE_NORMAL` = 2) so users
 * can interact with an independent `VirtualDisplay` while keeping the phone's OLED panel off.
 * Isolates Android 12–13 (`SurfaceControl`) vs Android 14–16 (`DisplayControl`).
 */
object PowerCompat {
    const val POWER_MODE_OFF = 0
    const val POWER_MODE_NORMAL = 2

    fun setPhysicalDisplayPowerMode(mode: Int, sdkInt: Int = Build.VERSION.SDK_INT): Boolean {
        HiddenApiCompat.exemptAll()
        val safeMode = if (mode == POWER_MODE_OFF) POWER_MODE_OFF else POWER_MODE_NORMAL
        val token = getInternalDisplayToken(sdkInt) ?: return false
        return runCatching {
            val scClass = Class.forName("android.view.SurfaceControl")
            val setPower = scClass.getMethod(
                "setDisplayPowerMode",
                IBinder::class.java,
                Int::class.javaPrimitiveType,
            )
            setPower.invoke(null, token, safeMode)
            true
        }.getOrDefault(false)
    }

    private fun getInternalDisplayToken(sdkInt: Int): IBinder? {
        if (sdkInt >= 34) {
            // Android 14–16 moved DisplayControl into /system/framework/services.jar (not boot classpath)
            val token = runCatching {
                val dcClass = runCatching {
                    val loader = dalvik.system.PathClassLoader(
                        "/system/framework/services.jar",
                        ClassLoader.getSystemClassLoader(),
                    )
                    loader.loadClass("com.android.server.display.DisplayControl")
                }.getOrElse {
                    Class.forName("com.android.server.display.DisplayControl")
                }
                val getIds = dcClass.getMethod("getPhysicalDisplayIds")
                val ids = getIds.invoke(null) as? LongArray ?: return@runCatching null
                if (ids.isEmpty()) return@runCatching null
                val getToken = dcClass.getMethod("getPhysicalDisplayToken", Long::class.javaPrimitiveType)
                getToken.invoke(null, ids[0]) as? IBinder
            }.getOrNull()
            if (token != null) return token
        }
        // Android 12–13: SurfaceControl.getPhysicalDisplayIds() + getPhysicalDisplayToken(long)
        val scPhysical = runCatching {
            val scClass = Class.forName("android.view.SurfaceControl")
            val getIds = scClass.getMethod("getPhysicalDisplayIds")
            val ids = getIds.invoke(null) as? LongArray ?: return@runCatching null
            if (ids.isEmpty()) return@runCatching null
            val getToken = scClass.getMethod("getPhysicalDisplayToken", Long::class.javaPrimitiveType)
            getToken.invoke(null, ids[0]) as? IBinder
        }.getOrNull()
        if (scPhysical != null) return scPhysical

        // Android 10–11 fallback
        return runCatching {
            val scClass = Class.forName("android.view.SurfaceControl")
            val getInternal = scClass.getMethod("getInternalDisplayToken")
            getInternal.invoke(null) as? IBinder
        }.getOrNull()
    }
}
