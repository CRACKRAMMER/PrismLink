package com.crackrammer.prismlink.host

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import moe.shizuku.api.BinderContainer

/**
 * Minimal zero-dependency Shizuku client receiver provider (`${applicationId}.shizuku`).
 * Receives the `IShizukuService` Binder pushed by Shizuku Manager / Sui on app start or resume.
 */
class PrismLinkShizukuProvider : ContentProvider() {
    override fun onCreate(): Boolean = true

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle {
        if (method == "sendBinder" && extras != null) {
            extractBinderFromBundle(extras)?.let { binder ->
                ShizukuBridge.onBinderReceived(binder)
            }
        }
        return Bundle()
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
    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?): Int = 0

    companion object {
        const val EXTRA_BINDER = "moe.shizuku.privileged.api.intent.extra.BINDER"

        internal fun extractBinderFromBundle(bundle: Bundle?): IBinder? {
            if (bundle == null) return null
            bundle.classLoader = BinderContainer::class.java.classLoader
            val direct = runCatching { bundle.getBinder(EXTRA_BINDER) }.getOrNull()
            if (direct != null) return direct
            val container: BinderContainer? = runCatching {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    bundle.getParcelable(EXTRA_BINDER, BinderContainer::class.java)
                } else {
                    @Suppress("DEPRECATION")
                    bundle.getParcelable(EXTRA_BINDER)
                }
            }.getOrNull()
            return container?.binder
        }
    }
}
