package com.crackrammer.prismlink.daemon.compat

import java.lang.reflect.Method

/**
 * Isolates Android 9–16 hidden API exemption via standard meta-reflection on `VMRuntime`
 * with zero external library dependencies.
 */
object HiddenApiCompat {
    @Volatile
    private var exempted = false

    fun exemptAll(): Boolean {
        if (exempted) return true
        return try {
            val forName = Class::class.java.getDeclaredMethod("forName", String::class.java)
            val classArrayType = Class.forName("[Ljava.lang.Class;")
            val stringArrayType = Class.forName("[Ljava.lang.String;")
            val getDeclaredMethod = Class::class.java.getDeclaredMethod(
                "getDeclaredMethod",
                String::class.java,
                classArrayType,
            )
            val vmRuntimeClass = forName.invoke(null, "dalvik.system.VMRuntime") as Class<*>
            val getRuntime = getDeclaredMethod.invoke(
                vmRuntimeClass,
                "getRuntime",
                emptyArray<Class<*>>(),
            ) as Method
            val setHiddenApiExemptions = getDeclaredMethod.invoke(
                vmRuntimeClass,
                "setHiddenApiExemptions",
                arrayOf(stringArrayType),
            ) as Method
            val runtime = getRuntime.invoke(null)
            setHiddenApiExemptions.invoke(runtime, arrayOf("L"))
            exempted = true
            true
        } catch (_: Throwable) {
            false
        }
    }
}
