package com.crackrammer.prismlink.host

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.net.Uri
import android.os.Binder
import android.os.Bundle
import android.os.SystemClock
import com.crackrammer.prismlink.daemon.IPrismLinkPrivileged
import com.crackrammer.prismlink.daemon.PrismLinkPrivilegedService
import java.security.MessageDigest
import java.util.concurrent.atomic.AtomicReference

/**
 * Receives the privileged daemon's `IPrismLinkPrivileged` Binder from Tier 1 (`app_process`,
 * UID 2000) or Tier 2 (Root/KernelSU, UID 0).
 *
 * Security invariants:
 * - Strictly rejects any caller whose kernel-verified `Binder.getCallingUid()` is not `0` or `2000`.
 * - Strictly requires a constant-time match against an atomic, single-use, TTL-bounded 256-bit token
 *   consumed via `compareAndSet`.
 */
class PrismLinkBinderProvider : ContentProvider() {
    override fun onCreate(): Boolean = true

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle? {
        if (method != PrismLinkPrivilegedService.BINDER_METHOD_REGISTER) {
            return null
        }
        // SECURITY (P0-2): Reject untrusted callers and invalid/unarmed tokens BEFORE touching
        // `extras` so third-party apps can NEVER trigger `Bundle.unparcel()` in our process.
        val callingUid = Binder.getCallingUid()
        val nowMs = SystemClock.elapsedRealtime()
        if (PrismLinkPrivilegedService.classifyPrivilegeTier(callingUid) <= 0 ||
            !peekMatchesToken(callingUid, arg, nowMs)
        ) {
            return null
        }
        val rawBinder = extras?.getBinder(PrismLinkPrivilegedService.BINDER_EXTRA_SERVICE)
            ?: return Bundle().apply { putBoolean("accepted", false) }
        val service = IPrismLinkPrivileged.Stub.asInterface(rawBinder)
            ?: return Bundle().apply { putBoolean("accepted", false) }

        if (!validateAndConsumeToken(callingUid, arg, nowMs)) {
            return Bundle().apply { putBoolean("accepted", false) }
        }

        PrivilegeManager.onPrivilegedBinderRegistered(service, callingUid)
        return Bundle().apply {
            putBoolean("accepted", true)
            // Return an app-process Binder token so `privileged-daemon` can linkToDeath() on our
            // process and immediately restore physical screen power + release displays on crash!
            putBinder(PrismLinkPrivilegedService.BINDER_EXTRA_CLIENT_TOKEN, clientLivenessToken)
        }
    }

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?,
    ): Cursor? = null

    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0
    override fun update(
        uri: Uri,
        values: ContentValues?,
        selection: String?,
        selectionArgs: Array<out String>?,
    ): Int = 0

    companion object {
        const val TOKEN_TTL_MS: Long = 120_000L
        private val clientLivenessToken = Binder()

        internal data class ArmedToken(
            val token: String,
            val expiresAtMs: Long,
        )

        private val armedToken = AtomicReference<ArmedToken?>(null)

        fun armExpectedToken(
            token: String,
            nowMs: Long = SystemClock.elapsedRealtime(),
            ttlMs: Long = TOKEN_TTL_MS,
        ) {
            armedToken.set(ArmedToken(token = token, expiresAtMs = nowMs + ttlMs))
        }

        fun activeTokenRemainingSecs(nowMs: Long = SystemClock.elapsedRealtime()): Int {
            val current = armedToken.get() ?: return 0
            val remMs = current.expiresAtMs - nowMs
            return if (remMs <= 0L) 0 else ((remMs + 999L) / 1000L).toInt()
        }

        fun clearExpectedToken() {
            armedToken.set(null)
        }

        internal fun peekMatchesToken(
            callingUid: Int,
            providedToken: String?,
            nowMs: Long,
        ): Boolean {
            if (PrismLinkPrivilegedService.classifyPrivilegeTier(callingUid) <= 0) {
                return false
            }
            if (providedToken.isNullOrEmpty()) {
                return false
            }
            val current = armedToken.get() ?: return false
            if (nowMs > current.expiresAtMs) {
                armedToken.compareAndSet(current, null)
                return false
            }
            return MessageDigest.isEqual(
                providedToken.toByteArray(Charsets.UTF_8),
                current.token.toByteArray(Charsets.UTF_8),
            )
        }

        internal fun validateAndConsumeToken(
            callingUid: Int,
            providedToken: String?,
            nowMs: Long,
        ): Boolean {
            if (PrismLinkPrivilegedService.classifyPrivilegeTier(callingUid) <= 0) {
                return false
            }
            if (providedToken.isNullOrEmpty()) {
                return false
            }
            val current = armedToken.get() ?: return false
            if (nowMs > current.expiresAtMs) {
                armedToken.compareAndSet(current, null)
                return false
            }
            if (!MessageDigest.isEqual(
                    providedToken.toByteArray(Charsets.UTF_8),
                    current.token.toByteArray(Charsets.UTF_8),
                )
            ) {
                return false
            }
            // Atomic CAS ensures at most one concurrent caller can consume the single-use token.
            return armedToken.compareAndSet(current, null)
        }

        internal fun validateIncomingRegistration(
            callingUid: Int,
            providedToken: String?,
            activeToken: String?,
        ): Boolean {
            if (PrismLinkPrivilegedService.classifyPrivilegeTier(callingUid) <= 0) {
                return false
            }
            if (providedToken.isNullOrEmpty() || activeToken.isNullOrEmpty()) {
                return false
            }
            return MessageDigest.isEqual(
                providedToken.toByteArray(Charsets.UTF_8),
                activeToken.toByteArray(Charsets.UTF_8),
            )
        }
    }
}
