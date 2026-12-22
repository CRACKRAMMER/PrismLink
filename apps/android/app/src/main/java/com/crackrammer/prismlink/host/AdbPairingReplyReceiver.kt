package com.crackrammer.prismlink.host

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import androidx.core.app.RemoteInput

/**
 * Handles the 6-digit Wireless Debugging pairing code submitted directly from the Android
 * notification shade without switching away from Developer Options.
 *
 * Security invariant: reads `(host, port)` strictly from `PrivilegeManager.consumePendingPairingTarget()`
 * in-memory state instead of mutable `PendingIntent` extras (prevents third-party NotificationListener
 * `fillIn()` host/port redirect attacks).
 */
class AdbPairingReplyReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val reply = RemoteInput.getResultsFromIntent(intent)
            ?.getCharSequence(PrivilegeManager.KEY_PAIRING_CODE_REPLY)
            ?.toString()
            ?.trim()
            .orEmpty()
        if (reply.length != 6 || !reply.all(Char::isDigit)) return
        val (host, port) = PrivilegeManager.consumePendingPairingTarget() ?: return

        val pending = goAsync()
        Thread({
            try {
                val res = PrivilegeManager.completeWirelessAdbPairing(context, host, port, reply)
                if (res.isSuccess) {
                    PrivilegeManager.tryAutoReconnectWirelessAdb(context)
                }
            } finally {
                pending.finish()
            }
        }, "prismlink-adb-pair").start()
    }
}
