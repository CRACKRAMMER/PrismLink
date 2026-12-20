package com.crackrammer.prismlink

import android.content.Context

internal const val PRISMLINK_NOTIF_CHANNEL_ID = "prismlink_events"
private const val ACCESS_HANDLED = "system_notifications_handled"

internal fun Context.notificationAccessHandled() =
    getSharedPreferences("prismlink_settings", Context.MODE_PRIVATE).getBoolean(ACCESS_HANDLED, false)

internal fun Context.rememberNotificationChoice() {
    getSharedPreferences("prismlink_settings", Context.MODE_PRIVATE)
        .edit().putBoolean(ACCESS_HANDLED, true).apply()
}

internal enum class NotificationPrompt { SKIP, RECORD_CHOICE, REQUEST_ONCE }

internal fun notificationPrompt(
    settings: AndroidClientSettings,
    handled: Boolean,
    granted: Boolean,
    previouslyDenied: Boolean,
): NotificationPrompt = when {
    handled -> NotificationPrompt.SKIP
    // Respect decisions made before the app stored its own prompt history.
    granted || previouslyDenied -> NotificationPrompt.RECORD_CHOICE
    !settings.notificationsEnabled -> NotificationPrompt.SKIP
    !settings.notifyOnChat && !settings.notifyOnFileTransfer && !settings.notifyOnDisconnect ->
        NotificationPrompt.SKIP
    else -> NotificationPrompt.REQUEST_ONCE
}
