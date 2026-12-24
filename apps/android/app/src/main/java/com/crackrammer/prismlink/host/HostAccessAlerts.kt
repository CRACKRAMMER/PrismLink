package com.crackrammer.prismlink.host

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import androidx.core.app.NotificationCompat
import com.crackrammer.prismlink.MainActivity
import uniffi.prismlink_client_ffi.AndroidPairingAttempt

internal const val OPEN_HOST_REQUESTS = "com.crackrammer.prismlink.OPEN_HOST_REQUESTS"

data class AccessAlert(val key: String, val title: String, val detail: String, val expires: Long)

// Polling the same snapshot must never repeat the sound or revive an obsolete code request.
internal class HostAccessAlerts {
    private val seen = mutableSetOf<String>()
    private var shown: String? = null

    fun next(
        requests: List<AccessAlert>,
        attempts: List<AccessAlert>,
        sessions: Int,
        connected: AccessAlert,
    ): AccessAlert? {
        val current = requests + attempts + listOfNotNull(connected.takeIf { sessions > 0 })
        val ids = current.mapTo(mutableSetOf()) { it.key }
        seen.retainAll(ids)
        val alert = requests.lastOrNull { it.key !in seen }
            ?: requests.find { it.key == shown }
            ?: requests.lastOrNull()
            ?: connected.takeIf { sessions > 0 && it.key !in seen && requests.isEmpty() }
            ?: attempts.lastOrNull { it.key !in seen && requests.isEmpty() }
            ?: current.find { it.key == shown }
        // Defer the connected notice if a new approval is still pending.
        seen.addAll(ids.filterNot { it == connected.key && requests.isNotEmpty() })
        shown = alert?.key
        return alert
    }
}

private fun sanitizeAlertText(raw: String, maxChars: Int): String =
    raw.replace(Regex("[\\u0000-\\u001F\\u007F-\\u009F\\u202A-\\u202E\\u2066-\\u2069]"), "")
        .trim()
        .take(maxChars)

internal fun PrismLinkPeerService.accessAlert(
    tracker: HostAccessAlerts,
    snapshot: AndroidHostServiceSnapshot,
    attempts: List<AndroidPairingAttempt>,
): AccessAlert? {
    val approvals = snapshot.pendingApprovals.map {
        AccessAlert(it.requestId, localized("收到远控请求", "Remote access requested"),
            sanitizeAlertText(it.clientName, 48).ifEmpty { "Unknown" } + localized(" 请求控制本机，点按审核", " wants control. Tap to review."),
            it.remainingSecs.toLong().coerceIn(1, 30))
    }
    val pairing = attempts.map {
        AccessAlert("${it.clientId}:${it.requestedAtUnix}", localized("收到配对请求", "Pairing requested"),
            sanitizeAlertText(it.peerAddr, 64) + localized(" 尝试连接。确认设备后再生成配对码。", " wants to connect. Verify the device before issuing a code."), 30)
    }
    val count = snapshot.activeSessionCount
    return tracker.next(approvals, pairing, count, AccessAlert("active-$count",
        localized("远控已连接", "Remote control connected"),
        localized("当前有 ${count} 路远控会话", "Active sessions: $count"), 6))
}

internal fun PrismLinkPeerService.notifyAccess(alert: AccessAlert?) {
    val manager = getSystemService(NotificationManager::class.java)
    val id = 48993
    if (alert == null) {
        manager.cancel(id)
        return
    }
    if (!manager.areNotificationsEnabled()) return
    val channel = "prismlink_host_requests"
    manager.createNotificationChannel(NotificationChannel(channel,
        localized("远控请求与连接", "Remote access and pairing"), NotificationManager.IMPORTANCE_HIGH))
    val open = Intent(this, MainActivity::class.java).setAction(OPEN_HOST_REQUESTS)
        .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
    val content = PendingIntent.getActivity(this, id, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    manager.notify(id, NotificationCompat.Builder(this, channel)
        .setSmallIcon(com.crackrammer.prismlink.R.drawable.ic_stat_prismlink)
        .setContentTitle(alert.title)
        .setContentText(alert.detail)
        .setStyle(NotificationCompat.BigTextStyle().bigText(alert.detail))
        .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
        .setContentIntent(content)
        .setTimeoutAfter(alert.expires * 1000L)
        .setAutoCancel(true)
        .build())
}
