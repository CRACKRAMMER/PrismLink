package com.crackrammer.prismlink.daemon

import android.os.Binder
import android.os.Bundle
import android.os.IBinder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.Process
import android.view.Surface
import com.crackrammer.prismlink.daemon.compat.AudioCaptureCompat
import com.crackrammer.prismlink.daemon.compat.DisplayCompat
import com.crackrammer.prismlink.daemon.compat.HiddenApiCompat
import com.crackrammer.prismlink.daemon.compat.InputCompat
import com.crackrammer.prismlink.daemon.compat.PowerCompat
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.system.exitProcess

/**
 * Thin privileged Binder service running either under Tier 1 (Wireless ADB `app_process` /
 * Shizuku `UserService`, UID 2000) or Tier 2 (Root / KernelSU `su`, UID 0).
 *
 * Security invariant: when `allowedCallerUid >= 0` (always enforced in production `PrivilegedMain`),
 * EVERY AIDL entrypoint verifies kernel-enforced `Binder.getCallingUid()` matches `allowedCallerUid`
 * (or the daemon's own UID for local calls), rejecting any other app with `SecurityException`.
 */
class PrismLinkPrivilegedService(
    private val uidProvider: () -> Int = { Process.myUid() },
    private val onShutdown: () -> Unit = { exitProcess(0) },
    private val allowedCallerUid: Int = -1,
    private val callingUidProvider: () -> Int = { Binder.getCallingUid() },
) : IPrismLinkPrivileged.Stub() {

    private val physicalScreenDimmed = AtomicBoolean(false)

    internal fun restorePhysicalDisplayIfDimmed() {
        if (physicalScreenDimmed.getAndSet(false)) {
            runCatching { PowerCompat.setPhysicalDisplayPowerMode(PowerCompat.POWER_MODE_NORMAL) }
        }
    }

    internal fun requireAuthorizedCaller() {
        if (allowedCallerUid >= 0) {
            val caller = callingUidProvider()
            if (caller != allowedCallerUid && caller != uidProvider()) {
                throw SecurityException(
                    "PrismLinkPrivilegedService rejected unauthorized caller uid=$caller (expected $allowedCallerUid)",
                )
            }
        }
    }

    override fun getUid(): Int {
        requireAuthorizedCaller()
        return uidProvider()
    }

    override fun getPrivilegeTier(): Int {
        requireAuthorizedCaller()
        return classifyPrivilegeTier(uidProvider())
    }

    override fun createVirtualDisplay(
        name: String,
        width: Int,
        height: Int,
        densityDpi: Int,
        surface: Surface,
        independentVirtual: Boolean,
    ): Int {
        requireAuthorizedCaller()
        val tier = classifyPrivilegeTier(uidProvider())
        if (tier <= 0) return -1
        return DisplayCompat.createDisplay(
            name = name,
            width = width,
            height = height,
            densityDpi = densityDpi,
            surface = surface,
            independentVirtual = independentVirtual,
            isRootUid = tier == 2,
        )
    }

    override fun resizeVirtualDisplay(displayId: Int, width: Int, height: Int, densityDpi: Int) {
        requireAuthorizedCaller()
        DisplayCompat.resizeDisplay(displayId, width, height, densityDpi)
    }

    override fun releaseVirtualDisplay(displayId: Int) {
        requireAuthorizedCaller()
        DisplayCompat.releaseDisplay(displayId)
    }

    override fun setPhysicalDisplayPowerMode(mode: Int): Boolean {
        requireAuthorizedCaller()
        if (classifyPrivilegeTier(uidProvider()) <= 0) return false
        val ok = PowerCompat.setPhysicalDisplayPowerMode(mode)
        if (ok) {
            physicalScreenDimmed.set(mode == PowerCompat.POWER_MODE_OFF)
        }
        return ok
    }

    override fun injectKeyEvent(keyCode: Int, action: Int, metaState: Int, displayId: Int): Boolean {
        requireAuthorizedCaller()
        if (classifyPrivilegeTier(uidProvider()) <= 0) return false
        return InputCompat.injectKeyEvent(keyCode, action, metaState, displayId)
    }

    override fun injectMotionEvent(
        action: Int,
        x: Float,
        y: Float,
        buttonState: Int,
        displayId: Int,
    ): Boolean {
        requireAuthorizedCaller()
        if (classifyPrivilegeTier(uidProvider()) <= 0) return false
        return InputCompat.injectMotionEvent(action, x, y, buttonState, displayId)
    }

    override fun injectScrollEvent(
        x: Float,
        y: Float,
        hScroll: Float,
        vScroll: Float,
        displayId: Int,
    ): Boolean {
        requireAuthorizedCaller()
        if (classifyPrivilegeTier(uidProvider()) <= 0) return false
        return InputCompat.injectScrollEvent(x, y, hScroll, vScroll, displayId)
    }

    override fun startAudioCapture(
        writeFd: ParcelFileDescriptor,
        sampleRateHz: Int,
        frameDurationMs: Int,
    ): Boolean {
        try {
            requireAuthorizedCaller()
        } catch (e: SecurityException) {
            runCatching { writeFd.close() }
            throw e
        }
        if (classifyPrivilegeTier(uidProvider()) <= 0) {
            runCatching { writeFd.close() }
            return false
        }
        return AudioCaptureCompat.start(writeFd, sampleRateHz, frameDurationMs)
    }

    override fun stopAudioCapture() {
        requireAuthorizedCaller()
        AudioCaptureCompat.stop()
    }

    override fun shutdown() {
        requireAuthorizedCaller()
        cleanupAndRestore()
        onShutdown()
    }

    internal fun cleanupAndRestore() {
        runCatching { AudioCaptureCompat.stop() }
        runCatching { DisplayCompat.releaseAll() }
        restorePhysicalDisplayIfDimmed()
    }

    companion object {
        const val ALLOWED_PACKAGE_NAME = "com.crackrammer.prismlink"
        const val BINDER_METHOD_REGISTER = "register_privileged_binder"
        const val BINDER_EXTRA_SERVICE = "privileged_binder"
        const val BINDER_EXTRA_UID = "privileged_uid"
        const val BINDER_EXTRA_CLIENT_TOKEN = "client_liveness_binder"

        /**
         * Strictly classify UID into supported privileged tiers:
         * - `0` (Root / KernelSU) -> Tier 2
         * - `2000` (Shell / ADB / Shizuku) -> Tier 1
         * - Any other unprivileged UID -> `0` (rejected)
         */
        fun classifyPrivilegeTier(uid: Int): Int = when (uid) {
            0 -> 2
            2000 -> 1
            else -> 0
        }
    }
}

/**
 * `app_process` / `su` entrypoint invoked by Tier 1 Wireless ADB or Tier 2 Root:
 * `CLASSPATH=<apk> app_process /system/bin com.crackrammer.prismlink.daemon.PrivilegedMain --package <pkg> --token <tok>`
 */
object PrivilegedMain {
    @JvmStatic
    fun main(args: Array<String>) {
        val parsed = parseArgs(args)
        val packageName = parsed["package"] ?: PrismLinkPrivilegedService.ALLOWED_PACKAGE_NAME
        val token = parsed["token"] ?: ""

        // Strictly refuse binding to any third-party package name even if invoked with custom args.
        if (packageName != PrismLinkPrivilegedService.ALLOWED_PACKAGE_NAME) {
            System.err.println("PrismLink PrivilegedMain rejected unsupported package=$packageName")
            exitProcess(4)
        }

        HiddenApiCompat.exemptAll()
        if (Looper.getMainLooper() == null) {
            @Suppress("DEPRECATION")
            Looper.prepareMainLooper()
        }

        val myUid = Process.myUid()
        val myTier = PrismLinkPrivilegedService.classifyPrivilegeTier(myUid)
        if (myTier <= 0) {
            System.err.println("PrismLink PrivilegedMain rejected unprivileged uid=$myUid")
            exitProcess(1)
        }
        val allowedAppUid = resolvePackageUid(packageName)
        if (allowedAppUid < 0) {
            System.err.println("PrismLink PrivilegedMain could not resolve UID for package=$packageName")
            exitProcess(3)
        }
        val service = PrismLinkPrivilegedService(allowedCallerUid = allowedAppUid)

        val delivery = deliverBinderToApp(packageName, token, service.asBinder(), myUid)
        if (!delivery.accepted) {
            System.err.println("PrismLink PrivilegedMain failed to deliver Binder to $packageName")
            exitProcess(2)
        }
        // Register kernel Binder death recipient on the app's liveness token so if the PrismLink
        // app ever crashes, OOMs, or is force-stopped while physical screen-off mode is active,
        // the physical display is IMMEDIATELY restored to POWER_MODE_NORMAL and resources freed!
        // Fail closed if the token is missing or the app already died before linkToDeath().
        val clientToken = delivery.clientLivenessToken
        if (clientToken == null) {
            System.err.println("PrismLink PrivilegedMain missing client liveness token; exiting")
            service.cleanupAndRestore()
            exitProcess(5)
        }
        try {
            clientToken.linkToDeath(
                {
                    service.cleanupAndRestore()
                    exitProcess(0)
                },
                0,
            )
        } catch (t: Throwable) {
            System.err.println("PrismLink PrivilegedMain linkToDeath failed (${t.message}); exiting")
            service.cleanupAndRestore()
            exitProcess(5)
        }
        println("PRISMLINK_PRIVILEGED_READY uid=$myUid tier=$myTier appUid=$allowedAppUid")
        Looper.loop()
    }

    internal fun parseArgs(args: Array<String>): Map<String, String> {
        val out = mutableMapOf<String, String>()
        var i = 0
        while (i + 1 < args.size) {
            when (args[i]) {
                "--package" -> {
                    out["package"] = args[i + 1].trim()
                    i += 2
                }
                "--token" -> {
                    out["token"] = args[i + 1].trim()
                    i += 2
                }
                else -> i += 1
            }
        }
        // Positional fallback (`PrivilegedMain <package> <token>`)
        if ("package" !in out && "token" !in out && args.size >= 2 && !args[0].startsWith("--")) {
            out["package"] = args[0].trim()
            out["token"] = args[1].trim()
        }
        return out
    }

    private fun resolveActiveUserId(): Int {
        return runCatching {
            val amClass = Class.forName("android.app.ActivityManager")
            val getCurrentUser = amClass.getMethod("getCurrentUser")
            (getCurrentUser.invoke(null) as? Int)?.takeIf { it >= 0 } ?: 0
        }.getOrDefault(0)
    }

    private fun resolvePackageUid(packageName: String, userId: Int = resolveActiveUserId()): Int {
        return runCatching {
            val smClass = Class.forName("android.os.ServiceManager")
            val getService = smClass.getMethod("getService", String::class.java)
            val pmBinder = getService.invoke(null, "package") as? IBinder ?: return@runCatching -1
            val stubClass = Class.forName("android.content.pm.IPackageManager\$Stub")
            val asInterface = stubClass.getMethod("asInterface", IBinder::class.java)
            val pm = asInterface.invoke(null, pmBinder) ?: return@runCatching -1

            // API 33+: getPackageUid(String, long, int); API 24-32: getPackageUid(String, int, int)
            val mLong = pm.javaClass.methods.firstOrNull {
                it.name == "getPackageUid" &&
                    it.parameterTypes.size == 3 &&
                    it.parameterTypes[1] == Long::class.javaPrimitiveType
            }
            if (mLong != null) {
                val uid = (mLong.invoke(pm, packageName, 0L, userId) as? Int) ?: -1
                if (uid >= 0 || userId == 0) return@runCatching uid
                return@runCatching (mLong.invoke(pm, packageName, 0L, 0) as? Int) ?: -1
            }
            val mInt = pm.javaClass.methods.firstOrNull {
                it.name == "getPackageUid" &&
                    it.parameterTypes.size == 3 &&
                    it.parameterTypes[1] == Int::class.javaPrimitiveType
            }
            if (mInt != null) {
                val uid = (mInt.invoke(pm, packageName, 0, userId) as? Int) ?: -1
                if (uid >= 0 || userId == 0) return@runCatching uid
                return@runCatching (mInt.invoke(pm, packageName, 0, 0) as? Int) ?: -1
            }
            -1
        }.getOrDefault(-1)
    }

    private data class BinderDeliveryResult(
        val accepted: Boolean,
        val clientLivenessToken: IBinder? = null,
    )

    private fun deliverBinderToApp(
        packageName: String,
        token: String,
        binder: IBinder,
        uid: Int,
    ): BinderDeliveryResult {
        return runCatching {
            val amClass = Class.forName("android.app.ActivityManager")
            val getService = amClass.getMethod("getService")
            val am = getService.invoke(null) ?: return@runCatching BinderDeliveryResult(false)

            val authority = "$packageName.binder"
            val dummyToken = Binder()
            val holder = invokeGetContentProviderExternal(am, authority, dummyToken)
                ?: return@runCatching BinderDeliveryResult(false)
            try {
                val provider = holder.javaClass.getField("provider").get(holder)
                    ?: return@runCatching BinderDeliveryResult(false)

                val extras = Bundle().apply {
                    putBinder(PrismLinkPrivilegedService.BINDER_EXTRA_SERVICE, binder)
                    putInt(PrismLinkPrivilegedService.BINDER_EXTRA_UID, uid)
                }
                val callMethods = provider.javaClass.methods.filter {
                    it.name == "call" && it.parameterTypes.size >= 5
                }
                val attrCall = callMethods.firstOrNull {
                    it.parameterTypes[0].name == "android.content.AttributionSource"
                }
                val reply: Any? = when {
                    // Android 12–16: call(AttributionSource, authority, method, arg, extras)
                    attrCall != null -> {
                        val attrSource = buildAttributionSource(uid, packageName)
                        attrCall.invoke(
                            provider,
                            attrSource,
                            authority,
                            PrismLinkPrivilegedService.BINDER_METHOD_REGISTER,
                            token,
                            extras,
                        )
                    }
                    // Android 11: call(callingPkg, featureId, authority, method, arg, extras)
                    callMethods.any { it.parameterTypes.size == 6 } -> {
                        val m6 = callMethods.first { it.parameterTypes.size == 6 }
                        m6.invoke(
                            provider,
                            "com.android.shell",
                            null,
                            authority,
                            PrismLinkPrivilegedService.BINDER_METHOD_REGISTER,
                            token,
                            extras,
                        )
                    }
                    // Android 10: call(callingPkg, authority, method, arg, extras)
                    callMethods.any { it.parameterTypes.size == 5 } -> {
                        val m5 = callMethods.first { it.parameterTypes.size == 5 }
                        m5.invoke(
                            provider,
                            "com.android.shell",
                            authority,
                            PrismLinkPrivilegedService.BINDER_METHOD_REGISTER,
                            token,
                            extras,
                        )
                    }
                    else -> return@runCatching BinderDeliveryResult(false)
                }
                val replyBundle = reply as? Bundle
                val accepted = replyBundle?.getBoolean("accepted", false) == true
                val clientToken = replyBundle?.getBinder(PrismLinkPrivilegedService.BINDER_EXTRA_CLIENT_TOKEN)
                BinderDeliveryResult(accepted = accepted, clientLivenessToken = clientToken)
            } finally {
                invokeRemoveContentProviderExternal(am, authority, dummyToken)
            }
        }.getOrDefault(BinderDeliveryResult(false))
    }

    private fun invokeGetContentProviderExternal(am: Any, authority: String, token: IBinder): Any? {
        val userId = resolveActiveUserId()
        // Android 11–16 (API 30–36): getContentProviderExternal(String, int, IBinder, String tag)
        val m4 = am.javaClass.methods.firstOrNull {
            it.name == "getContentProviderExternal" && it.parameterTypes.size == 4
        }
        if (m4 != null) {
            return m4.invoke(am, authority, userId, token, "*prismlink*")
                ?: if (userId != 0) m4.invoke(am, authority, 0, token, "*prismlink*") else null
        }
        // Android 10 (API 29): getContentProviderExternal(String, int, IBinder)
        val m3 = am.javaClass.methods.firstOrNull {
            it.name == "getContentProviderExternal" && it.parameterTypes.size == 3
        } ?: return null
        return m3.invoke(am, authority, userId, token)
            ?: if (userId != 0) m3.invoke(am, authority, 0, token) else null
    }

    private fun invokeRemoveContentProviderExternal(am: Any, authority: String, token: IBinder) {
        runCatching {
            val m = am.javaClass.methods.firstOrNull {
                it.name == "removeContentProviderExternal" && it.parameterTypes.size == 2
            } ?: return@runCatching
            m.invoke(am, authority, token)
        }
    }

    private fun buildAttributionSource(uid: Int, packageName: String): Any? {
        return runCatching {
            val builderCls = Class.forName("android.content.AttributionSource\$Builder")
            val ctor = builderCls.getConstructor(Int::class.javaPrimitiveType)
            val builder = ctor.newInstance(uid)
            val setPkg = builderCls.getMethod("setPackageName", String::class.java)
            setPkg.invoke(builder, if (uid == 2000) "com.android.shell" else packageName)
            builderCls.getMethod("build").invoke(builder)
        }.getOrNull()
    }
}
