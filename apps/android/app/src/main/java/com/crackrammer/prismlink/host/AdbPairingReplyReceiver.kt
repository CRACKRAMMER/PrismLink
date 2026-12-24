package com.crackrammer.prismlink.host

import android.app.NotificationManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import androidx.core.app.NotificationCompat
import androidx.core.app.RemoteInput
import com.crackrammer.prismlink.R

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
        val zh = PrivilegeManager.isZhLocale(context)
        val reply = RemoteInput.getResultsFromIntent(intent)
            ?.getCharSequence(PrivilegeManager.KEY_PAIRING_CODE_REPLY)
            ?.toString()
            ?.trim()
            .orEmpty()
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
        fun updateStatus(title: String, body: String, ongoing: Boolean = false) {
            if (nm == null) return
            val notif = NotificationCompat.Builder(context, PrivilegeManager.PAIRING_NOTIFICATION_CHANNEL)
                .setSmallIcon(R.drawable.ic_stat_prismlink)
                .setContentTitle(title)
                .setContentText(body)
                .setOngoing(ongoing)
                .setAutoCancel(!ongoing)
                .build()
            runCatching { nm.notify(PrivilegeManager.PAIRING_NOTIFICATION_ID, notif) }
        }

        if (reply.length != 6 || !reply.all(Char::isDigit)) {
            updateStatus(
                if (zh) "配对码格式无效" else "Invalid pairing code",
                if (zh) "请输入 6 位数字配对码后重试" else "Please enter a 6-digit pairing code and retry",
            )
            return
        }
        val (host, port) = PrivilegeManager.consumePendingPairingTarget() ?: run {
            updateStatus(
                if (zh) "配对会话已过期" else "Pairing session expired",
                if (zh) "请回到 PrismLink「被控」页重新监听配对" else "Return to PrismLink Host tab to listen again",
            )
            return
        }

        updateStatus(
            if (zh) "正在完成无线 ADB 配对…" else "Pairing Wireless ADB…",
            "$host:$port",
            ongoing = true,
        )

        val pending = goAsync()
        Thread({
            try {
                val res = PrivilegeManager.completeWirelessAdbPairing(context, host, port, reply)
                if (res.isSuccess) {
                    var status = PrivilegeManager.status()
                    // Android Wireless Debugging sometimes advertises `_adb-tls-connect._tcp` 1–2s after pairing.
                    for (attempt in 0 until 3) {
                        status = PrivilegeManager.tryAutoReconnectWirelessAdb(context)
                        if (status.active) break
                        if (attempt < 2) {
                            runCatching { Thread.sleep(1_500L) }
                        }
                    }
                    if (status.active) {
                        PrismLinkPeerService.startAndSyncHost(context, enableHost = true)
                        updateStatus(
                            if (zh) "无线 ADB 激活成功，被控已就绪" else "Wireless ADB active & Host ready",
                            if (zh) "已在后台启动本机被控 (UID ${status.uid})" else "Android Host started (UID ${status.uid})",
                        )
                    } else {
                        updateStatus(
                            if (zh) "无线 ADB 配对成功" else "Wireless ADB paired",
                            if (zh) "请回到 PrismLink 点击「一键无线 ADB 激活」" else "Return to PrismLink and tap Auto-Activate",
                        )
                    }
                } else {
                    val err = res.exceptionOrNull()?.message.orEmpty().take(100)
                    updateStatus(
                        if (zh) "无线 ADB 配对失败" else "Wireless ADB pairing failed",
                        err.ifBlank { if (zh) "请核对 6 位配对码后重试" else "Verify the 6-digit code and retry" },
                    )
                }
            } finally {
                pending.finish()
            }
        }, "prismlink-adb-pair").start()
    }
}
