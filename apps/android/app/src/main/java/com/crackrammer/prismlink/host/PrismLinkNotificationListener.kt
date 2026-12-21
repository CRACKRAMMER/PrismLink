package com.crackrammer.prismlink.host

import android.app.ActivityOptions
import android.app.KeyguardManager
import android.app.Notification
import android.app.PendingIntent
import android.app.RemoteInput
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.media.MediaMetadata
import android.media.session.MediaController
import android.media.session.MediaSessionManager
import android.media.session.PlaybackState
import android.os.Bundle
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import java.util.concurrent.ConcurrentHashMap

enum class NotificationLaunchResult {
    LAUNCHED,
    LOCKED_NEEDS_PHYSICAL_UNLOCK,
    NOT_FOUND_OR_NO_INTENT,
    FAILED,
}

/**
 * Android P0 Notification Sync (`core.notification`), Media Control (`core.media`), and
 * Desktop-to-Phone Notification Deep-Link (`ActivityOptions.setLaunchDisplayId(virtualDisplayId)`).
 */
class PrismLinkNotificationListener : NotificationListenerService() {
    private val activeNotificationsMap = ConcurrentHashMap<String, StatusBarNotification>()

    override fun onListenerConnected() {
        super.onListenerConnected()
        instance = this
        runCatching {
            activeNotifications?.forEach { sbn ->
                activeNotificationsMap[sbn.key] = sbn
                forwardNotification(sbn)
            }
        }
        syncActiveMediaSession()
    }

    override fun onListenerDisconnected() {
        if (instance === this) {
            instance = null
        }
        activeNotificationsMap.clear()
        super.onListenerDisconnected()
    }

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        activeNotificationsMap[sbn.key] = sbn
        forwardNotification(sbn)
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification) {
        activeNotificationsMap.remove(sbn.key)
    }

    private fun forwardNotification(sbn: StatusBarNotification) {
        if (sbn.packageName == packageName) return
        val notif = sbn.notification ?: return
        if (shouldSkipNotification(notif.flags, notif.visibility)) return
        val extras = notif.extras ?: return
        val title = extras.getCharSequence(Notification.EXTRA_TITLE)?.toString().orEmpty()
        val body = extras.getCharSequence(Notification.EXTRA_TEXT)?.toString().orEmpty()
        if (title.isEmpty() && body.isEmpty()) return

        val appName = runCatching {
            val ai = packageManager.getApplicationInfo(sbn.packageName, 0)
            packageManager.getApplicationLabel(ai).toString()
        }.getOrDefault(sbn.packageName)

        val replyAction = findReplyAction(sbn.notification)
        runCatching {
            PrismLinkPeerService.activeDaemon?.broadcastAndroidNotification(
                notifKey = sbn.key,
                packageName = sbn.packageName,
                appName = appName,
                title = title,
                body = body,
                postTimeMs = sbn.postTime.coerceAtLeast(0L).toULong(),
                iconPng = ByteArray(0),
                replyActionId = replyAction?.second?.resultKey,
                hasContentIntent = sbn.notification.contentIntent != null,
            )
        }
    }

    fun dismissRemoteNotification(notificationKey: String): Boolean {
        val removed = activeNotificationsMap.remove(notificationKey)
        return runCatching {
            cancelNotification(notificationKey)
            removed != null
        }.getOrDefault(false)
    }

    fun sendInlineReply(notificationKey: String, replyText: String): Boolean {
        val sbn = activeNotificationsMap[notificationKey] ?: return false
        val (action, remoteInput) = findReplyAction(sbn.notification) ?: return false
        return runCatching {
            val fillIn = Intent()
            val bundle = Bundle().apply {
                putCharSequence(remoteInput.resultKey, replyText)
            }
            RemoteInput.addResultsToIntent(arrayOf(remoteInput), fillIn, bundle)
            action.actionIntent.send(this, 0, fillIn)
            true
        }.getOrDefault(false)
    }

    /**
     * Launch the notification's target App directly onto an independent `VirtualDisplay`.
     * Enforces RFC Risk #2 lock-screen safeguard: if the device is credential-locked, returns
     * `LOCKED_NEEDS_PHYSICAL_UNLOCK` so Desktop prompts unlocking via physical mirror first.
     */
    fun launchNotificationOnVirtualDisplay(
        notificationKey: String,
        virtualDisplayId: Int,
    ): NotificationLaunchResult {
        val km = getSystemService(Context.KEYGUARD_SERVICE) as? KeyguardManager
        val isLocked = km?.isDeviceLocked == true
        val contentIntent = activeNotificationsMap[notificationKey]?.notification?.contentIntent
        val precheck = evaluateDeepLinkLaunch(
            isDeviceLocked = isLocked,
            independentVirtualDisplay = virtualDisplayId > 0,
            hasContentIntent = contentIntent != null,
        )
        if (precheck != NotificationLaunchResult.LAUNCHED) {
            return precheck
        }
        val pi: PendingIntent = contentIntent ?: return NotificationLaunchResult.NOT_FOUND_OR_NO_INTENT
        return runCatching {
            val opts = ActivityOptions.makeBasic()
                .setLaunchDisplayId(virtualDisplayId)
                .toBundle()
            pi.send(this, 0, null, null, null, null, opts)
            NotificationLaunchResult.LAUNCHED
        }.getOrDefault(NotificationLaunchResult.FAILED)
    }

    fun syncActiveMediaSession() {
        val msm = getSystemService(Context.MEDIA_SESSION_SERVICE) as? MediaSessionManager ?: return
        val component = ComponentName(this, PrismLinkNotificationListener::class.java)
        val controller: MediaController = runCatching {
            msm.getActiveSessions(component).firstOrNull()
        }.getOrNull() ?: return

        val meta = controller.metadata
        val playback = controller.playbackState
        val title = meta?.getString(MediaMetadata.METADATA_KEY_TITLE).orEmpty()
        val artist = meta?.getString(MediaMetadata.METADATA_KEY_ARTIST).orEmpty()
        val durationMs = meta?.getLong(MediaMetadata.METADATA_KEY_DURATION)?.coerceAtLeast(0L) ?: 0L
        val positionMs = playback?.position?.coerceAtLeast(0L) ?: 0L
        val isPlaying = playback?.state == PlaybackState.STATE_PLAYING

        val album = meta?.getString(MediaMetadata.METADATA_KEY_ALBUM).orEmpty()
        runCatching {
            PrismLinkPeerService.activeDaemon?.broadcastMediaState(
                playerName = controller.packageName,
                title = title,
                artist = artist,
                album = album,
                playing = isPlaying,
                positionMs = positionMs.toULong(),
                durationMs = durationMs.toULong(),
                volumePct = 100u,
                muted = false,
            )
        }
    }

    fun dispatchMediaControl(action: String, seekPositionMs: Long = 0L): Boolean {
        val msm = getSystemService(Context.MEDIA_SESSION_SERVICE) as? MediaSessionManager ?: return false
        val component = ComponentName(this, PrismLinkNotificationListener::class.java)
        val controller = runCatching {
            msm.getActiveSessions(component).firstOrNull()
        }.getOrNull() ?: return false

        val controls = controller.transportControls
        when (action.lowercase()) {
            "play" -> controls.play()
            "pause" -> controls.pause()
            "play_pause" -> {
                if (controller.playbackState?.state == PlaybackState.STATE_PLAYING) {
                    controls.pause()
                } else {
                    controls.play()
                }
            }
            "next" -> controls.skipToNext()
            "previous" -> controls.skipToPrevious()
            "seek" -> controls.seekTo(seekPositionMs.coerceAtLeast(0L))
            else -> return false
        }
        return true
    }

    private fun findReplyAction(notification: Notification): Pair<Notification.Action, RemoteInput>? {
        val actions = notification.actions ?: return null
        for (act in actions) {
            val ri = act.remoteInputs?.firstOrNull()
            if (ri != null) {
                return act to ri
            }
        }
        return null
    }

    companion object {
        @Volatile
        var instance: PrismLinkNotificationListener? = null
            private set

        /**
         * Privacy filter: skip local-only notifications (`FLAG_LOCAL_ONLY`) and secret lock-screen
         * notifications (`VISIBILITY_SECRET`) such as 2FA / banking / private messaging alerts.
         */
        internal fun shouldSkipNotification(flags: Int, visibility: Int): Boolean {
            if ((flags and Notification.FLAG_LOCAL_ONLY) != 0) return true
            if (visibility == Notification.VISIBILITY_SECRET) return true
            return false
        }

        /**
         * Pure decision guard for RFC Risk #2:
         * Launching a notification PendingIntent onto an independent VirtualDisplay while the
         * device is credential-locked fails on Android 12–16 and MUST explicitly signal
         * `LOCKED_NEEDS_PHYSICAL_UNLOCK`.
         */
        fun evaluateDeepLinkLaunch(
            isDeviceLocked: Boolean,
            independentVirtualDisplay: Boolean,
            hasContentIntent: Boolean,
        ): NotificationLaunchResult {
            if (isDeviceLocked && independentVirtualDisplay) {
                return NotificationLaunchResult.LOCKED_NEEDS_PHYSICAL_UNLOCK
            }
            if (!hasContentIntent) {
                return NotificationLaunchResult.NOT_FOUND_OR_NO_INTENT
            }
            return NotificationLaunchResult.LAUNCHED
        }
    }
}
