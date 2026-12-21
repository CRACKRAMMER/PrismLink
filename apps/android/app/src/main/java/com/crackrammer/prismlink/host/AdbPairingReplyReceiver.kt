package com.crackrammer.prismlink.host

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import androidx.core.app.RemoteInput

/**
 * Handles the 6-digit Wireless Debugging pairing code submitted directly from the Android
 * notification shade without switching away from Developer Options.
 */
class AdbPairingReplyReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val reply = RemoteInput.getResultsFromIntent(intent)
            ?.getCharSequence(PrivilegeManager.KEY_PAIRING_CODE_REPLY)
            ?.toString()
            ?.trim()
            .orEmpty()
        val host = intent.getStringExtra(PrivilegeManager.EXTRA_PAIRING_HOST).orEmpty()
        val port = intent.getIntExtra(PrivilegeManager.EXTRA_PAIRING_PORT, 0)
        if (reply.isEmpty() || host.isEmpty() || port <= 0) return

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
