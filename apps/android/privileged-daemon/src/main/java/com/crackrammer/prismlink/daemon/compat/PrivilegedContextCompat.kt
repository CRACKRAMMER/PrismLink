package com.crackrammer.prismlink.daemon.compat

import android.content.AttributionSource
import android.content.Context
import android.content.ContextWrapper
import android.os.Build
import android.os.Process

/**
 * Provides a valid `Context` with `com.android.shell` (UID 2000) or `android` (UID 0)
 * package/attribution identity inside standalone `app_process` where no Activity exists.
 *
 * Required on Android 12–16 (API 31–36) by both:
 * - `DisplayManagerGlobal.createVirtualDisplay(Context, ...)` (for independent VirtualDisplay)
 * - `AudioRecord.Builder.setContext(Context)` (for `CAPTURE_AUDIO_OUTPUT` AttributionSource checks)
 */
object PrivilegedContextCompat {
    @Volatile
    private var cachedContext: Context? = null

    fun shellPackageName(uid: Int = Process.myUid()): String {
        return if (uid == 2000) "com.android.shell" else "android"
    }

    @Synchronized
    fun getOrCreateShellContext(): Context? {
        cachedContext?.let { return it }
        HiddenApiCompat.exemptAll()
        val base = obtainSystemContext() ?: return null
        val pkg = shellPackageName()
        val wrapped = object : ContextWrapper(base) {
            override fun getPackageName(): String = pkg

            override fun getOpPackageName(): String = pkg

            override fun getAttributionSource(): AttributionSource {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    return AttributionSource.Builder(Process.myUid())
                        .setPackageName(pkg)
                        .build()
                }
                return super.getAttributionSource()
            }

            override fun getApplicationContext(): Context = this
        }
        cachedContext = wrapped
        return wrapped
    }

    private fun obtainSystemContext(): Context? {
        return runCatching {
            val atClass = Class.forName("android.app.ActivityThread")
            var thread = runCatching {
                atClass.getMethod("currentActivityThread").invoke(null)
            }.getOrNull()
            if (thread == null) {
                thread = runCatching {
                    atClass.getMethod("systemMain").invoke(null)
                }.getOrNull()
            }
            if (thread == null) return@runCatching null
            atClass.getMethod("getSystemContext").invoke(thread) as? Context
        }.getOrNull()
    }
}
