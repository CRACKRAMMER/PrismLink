package com.crackrammer.prismlink.host

import android.content.Context
import android.net.Uri
import android.os.Binder
import android.os.Bundle
import android.os.IBinder
import android.os.Parcel
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

/**
 * Pure offline, zero-Maven-dependency Shizuku v11–v13 / Sui Binder bridge.
 *
 * Implements the standard `moe.shizuku.server.IShizukuService` and
 * `moe.shizuku.server.IShizukuApplication` AIDL wire transactions directly so PrismLink
 * can detect Shizuku, request runtime authorization, and launch `:privileged-daemon`
 * (`PrivilegedMain`) under UID 2000 (or UID 0 if Shizuku runs as Root).
 */
internal object ShizukuBridge {
    private const val SHIZUKU_PROVIDER_AUTHORITY = "moe.shizuku.privileged.api.shizuku"
    private const val SERVICE_DESCRIPTOR = "moe.shizuku.server.IShizukuService"
    private const val APP_DESCRIPTOR = "moe.shizuku.server.IShizukuApplication"

    // Official RikkaApps/Shizuku-API IShizukuService.aidl transaction codes (FIRST_CALL_TRANSACTION = 1)
    internal const val TX_GET_VERSION = IBinder.FIRST_CALL_TRANSACTION + 2 // 3
    internal const val TX_GET_UID = IBinder.FIRST_CALL_TRANSACTION + 3 // 4
    internal const val TX_NEW_PROCESS = IBinder.FIRST_CALL_TRANSACTION + 7 // 8
    internal const val TX_ATTACH_APPLICATION_V11 = IBinder.FIRST_CALL_TRANSACTION + 13 // 14
    internal const val TX_REQUEST_PERMISSION = IBinder.FIRST_CALL_TRANSACTION + 14 // 15
    internal const val TX_CHECK_SELF_PERMISSION = IBinder.FIRST_CALL_TRANSACTION + 15 // 16
    internal const val TX_ATTACH_APPLICATION_V13 = IBinder.FIRST_CALL_TRANSACTION + 17 // 18

    // Official IShizukuApplication.aidl callback transaction codes
    private const val APP_TX_BIND_APPLICATION = IBinder.FIRST_CALL_TRANSACTION + 1 // 2
    private const val APP_TX_DISPATCH_PERMISSION_RESULT = IBinder.FIRST_CALL_TRANSACTION + 2 // 3

    private const val SHIZUKU_API_VERSION = 13
    private const val ATTACH_ARG_API_VERSION = "shizuku:attach-api-version"
    private const val ATTACH_ARG_PACKAGE_NAME = "shizuku:attach-package-name"
    private const val REPLY_PERMISSION_GRANTED = "shizuku:attach-reply-permission-granted"
    private const val REPLY_REQUEST_ALLOWED = "shizuku:request-permission-reply-allowed"

    private val cachedBinder = AtomicReference<IBinder?>(null)
    private val attached = AtomicBoolean(false)
    private val permissionGrantedFromCallback = AtomicBoolean(false)
    private val requestCodeCounter = AtomicInteger(4890)
    private val pendingPermissionLatch = AtomicReference<Pair<Int, CountDownLatch>?>(null)

    private val appCallbackBinder = object : Binder() {
        override fun onTransact(code: Int, data: Parcel, reply: Parcel?, flags: Int): Boolean {
            return when (code) {
                INTERFACE_TRANSACTION -> {
                    reply?.writeString(APP_DESCRIPTOR)
                    true
                }
                APP_TX_BIND_APPLICATION -> {
                    data.enforceInterface(APP_DESCRIPTOR)
                    val bundle = if (data.readInt() != 0) Bundle.CREATOR.createFromParcel(data) else null
                    if (bundle?.getBoolean(REPLY_PERMISSION_GRANTED, false) == true) {
                        permissionGrantedFromCallback.set(true)
                    }
                    reply?.writeNoException()
                    true
                }
                APP_TX_DISPATCH_PERMISSION_RESULT -> {
                    data.enforceInterface(APP_DESCRIPTOR)
                    val reqCode = data.readInt()
                    val bundle = if (data.readInt() != 0) Bundle.CREATOR.createFromParcel(data) else null
                    val allowed = bundle?.getBoolean(REPLY_REQUEST_ALLOWED, false) == true
                    if (allowed) {
                        permissionGrantedFromCallback.set(true)
                    }
                    val pending = pendingPermissionLatch.get()
                    if (pending != null && pending.first == reqCode) {
                        pending.second.countDown()
                    }
                    reply?.writeNoException()
                    true
                }
                else -> super.onTransact(code, data, reply, flags)
            }
        }
    }

    internal fun onBinderReceived(binder: IBinder) {
        if (!binder.pingBinder()) return
        val prev = cachedBinder.getAndSet(binder)
        if (prev !== binder) {
            attached.set(false)
            permissionGrantedFromCallback.set(false)
            runCatching {
                binder.linkToDeath({
                    if (cachedBinder.compareAndSet(binder, null)) {
                        attached.set(false)
                        permissionGrantedFromCallback.set(false)
                    }
                }, 0)
            }
        }
    }

    fun acquireBinder(context: Context): IBinder? {
        cachedBinder.get()?.takeIf { it.isBinderAlive && it.pingBinder() }?.let { return it }
        val uri = Uri.parse("content://$SHIZUKU_PROVIDER_AUTHORITY")
        for (method in listOf("sendBinder", "getBinder")) {
            val reply = runCatching {
                val args = Bundle().apply { putString("packageName", context.packageName) }
                context.contentResolver.call(uri, method, null, args)
            }.getOrNull()
            val binder = PrismLinkShizukuProvider.extractBinderFromBundle(reply)
            if (binder != null && binder.pingBinder()) {
                onBinderReceived(binder)
                return binder
            }
        }
        return cachedBinder.get()?.takeIf { it.isBinderAlive && it.pingBinder() }
    }

    fun isAvailable(context: Context): Boolean = acquireBinder(context) != null

    fun getServerVersion(binder: IBinder): Int {
        val data = Parcel.obtain()
        val reply = Parcel.obtain()
        return try {
            data.writeInterfaceToken(SERVICE_DESCRIPTOR)
            if (!binder.transact(TX_GET_VERSION, data, reply, 0)) return -1
            reply.readException()
            reply.readInt()
        } catch (_: Throwable) {
            -1
        } finally {
            data.recycle()
            reply.recycle()
        }
    }

    fun getServerUid(binder: IBinder): Int {
        val data = Parcel.obtain()
        val reply = Parcel.obtain()
        return try {
            data.writeInterfaceToken(SERVICE_DESCRIPTOR)
            if (!binder.transact(TX_GET_UID, data, reply, 0)) return -1
            reply.readException()
            reply.readInt()
        } catch (_: Throwable) {
            -1
        } finally {
            data.recycle()
            reply.recycle()
        }
    }

    private fun ensureAttached(context: Context, binder: IBinder): Boolean {
        if (attached.get() && cachedBinder.get() === binder) return true
        // Prefer Shizuku v13 attachApplication(IShizukuApplication, Bundle), fallback to v11 (String).
        val v13Ok = runCatching {
            val data = Parcel.obtain()
            val reply = Parcel.obtain()
            try {
                data.writeInterfaceToken(SERVICE_DESCRIPTOR)
                data.writeStrongBinder(appCallbackBinder)
                val args = Bundle().apply {
                    putInt(ATTACH_ARG_API_VERSION, SHIZUKU_API_VERSION)
                    putString(ATTACH_ARG_PACKAGE_NAME, context.packageName)
                }
                data.writeInt(1)
                args.writeToParcel(data, 0)
                val ok = binder.transact(TX_ATTACH_APPLICATION_V13, data, reply, 0)
                if (ok) reply.readException()
                ok
            } finally {
                data.recycle()
                reply.recycle()
            }
        }.getOrDefault(false)
        if (v13Ok) {
            attached.set(true)
            return true
        }
        val v11Ok = runCatching {
            val data = Parcel.obtain()
            val reply = Parcel.obtain()
            try {
                data.writeInterfaceToken(SERVICE_DESCRIPTOR)
                data.writeStrongBinder(appCallbackBinder)
                data.writeString(context.packageName)
                val ok = binder.transact(TX_ATTACH_APPLICATION_V11, data, reply, 0)
                if (ok) reply.readException()
                ok
            } finally {
                data.recycle()
                reply.recycle()
            }
        }.getOrDefault(false)
        if (v11Ok) attached.set(true)
        return v11Ok
    }

    fun checkSelfPermission(binder: IBinder): Boolean {
        if (permissionGrantedFromCallback.get()) return true
        val data = Parcel.obtain()
        val reply = Parcel.obtain()
        return try {
            data.writeInterfaceToken(SERVICE_DESCRIPTOR)
            if (!binder.transact(TX_CHECK_SELF_PERMISSION, data, reply, 0)) return false
            reply.readException()
            reply.readInt() != 0
        } catch (_: Throwable) {
            false
        } finally {
            data.recycle()
            reply.recycle()
        }
    }

    fun requestPermissionAndAwait(context: Context, binder: IBinder, timeoutMs: Long): Boolean {
        ensureAttached(context, binder)
        if (checkSelfPermission(binder)) return true
        val code = requestCodeCounter.incrementAndGet()
        val latch = CountDownLatch(1)
        pendingPermissionLatch.set(code to latch)
        try {
            val sent = runCatching {
                val data = Parcel.obtain()
                val reply = Parcel.obtain()
                try {
                    data.writeInterfaceToken(SERVICE_DESCRIPTOR)
                    data.writeInt(code)
                    val ok = binder.transact(TX_REQUEST_PERMISSION, data, reply, 0)
                    if (ok) reply.readException()
                    ok
                } finally {
                    data.recycle()
                    reply.recycle()
                }
            }.getOrDefault(false)
            if (!sent) return false
            val deadline = System.currentTimeMillis() + timeoutMs.coerceIn(1_000L, 30_000L)
            while (System.currentTimeMillis() < deadline) {
                if (latch.await(300L, TimeUnit.MILLISECONDS)) {
                    return permissionGrantedFromCallback.get() || checkSelfPermission(binder)
                }
                if (checkSelfPermission(binder)) return true
            }
            return checkSelfPermission(binder)
        } finally {
            pendingPermissionLatch.compareAndSet(code to latch, null)
        }
    }

    /**
     * Launch a detached shell command under Shizuku's UID (2000/0) via `IShizukuService.newProcess`.
     */
    fun launchShellCommand(context: Context, command: String, timeoutMs: Long = 15_000L): Result<Int> {
        val binder = acquireBinder(context)
            ?: return Result.failure(IllegalStateException("Shizuku service not running"))
        if (!requestPermissionAndAwait(context, binder, timeoutMs)) {
            return Result.failure(SecurityException("Shizuku permission denied or timed out"))
        }
        val uid = getServerUid(binder)
        val data = Parcel.obtain()
        val reply = Parcel.obtain()
        return try {
            data.writeInterfaceToken(SERVICE_DESCRIPTOR)
            data.writeStringArray(arrayOf("/system/bin/sh", "-c", command))
            data.writeStringArray(null)
            data.writeString(null)
            if (!binder.transact(TX_NEW_PROCESS, data, reply, 0)) {
                return Result.failure(IllegalStateException("Shizuku newProcess transaction failed"))
            }
            reply.readException()
            val remoteProc = reply.readStrongBinder()
                ?: return Result.failure(IllegalStateException("Shizuku newProcess returned null handle"))
            if (!remoteProc.pingBinder()) {
                return Result.failure(IllegalStateException("Shizuku remote process binder died"))
            }
            Result.success(uid)
        } catch (t: Throwable) {
            Result.failure(t)
        } finally {
            data.recycle()
            reply.recycle()
        }
    }
}
