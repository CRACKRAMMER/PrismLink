package com.crackrammer.prismlink.host

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.media.MediaMetadata
import android.media.VolumeProvider
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Handler
import android.os.Looper
import com.crackrammer.prismlink.MainActivity
import uniffi.prismlink_client_ffi.AndroidPlayer
import java.util.concurrent.Executors

/** Opt-in remote playback controls. Do not request local audio focus or relay this session. */
internal class RemotePlayerSession(private val service: PrismLinkPeerService) {
    private val worker = Executors.newSingleThreadExecutor()
    private val main = Handler(Looper.getMainLooper())
    private val manager = service.getSystemService(NotificationManager::class.java)
    private var session: MediaSession? = null
    private var current: AndroidPlayer? = null
    private var lastActions: Long = -1L
    @Volatile var target: Pair<String, String>? = null
        private set

    @Synchronized
    fun select(next: Pair<String, String>?) {
        session?.release()
        session = null
        manager.cancel(ID)
        current = null
        lastActions = -1L
        target = next
    }

    @Synchronized
    fun close() {
        select(null)
        worker.shutdownNow()
    }

    private fun send(targetId: Pair<String, String>, command: String, value: ULong = 0uL) {
        if (target != targetId || worker.isShutdown) return
        worker.execute {
            val latest = PrismLinkPeerService.currentSnapshot()
            if (targetId != target || !latest.collaborationRunning) return@execute
            val player = latest.players.firstOrNull { it.address() == targetId } ?: return@execute
            val allowed = latest.pairedPeers.firstOrNull { it.deviceId == player.deviceId }
                ?.acl?.canControl(command) == true
            if (!allowed || !player.supports(command)) return@execute
            runCatching {
                PrismLinkPeerService.activeDaemon?.sendMediaControl(player.deviceId, player.playerId, command, value)
            }
            PrismLinkPeerService.refreshSnapshot()
        }
    }

    @Synchronized
    fun dispatch(intent: Intent) {
        val player = current ?: return
        if (intent.getStringExtra("device") != player.deviceId || intent.getStringExtra("player") != player.playerId) return
        send(player.address(), intent.getStringExtra("cmd") ?: return)
    }

    @Synchronized
    fun update(snapshot: AndroidHostServiceSnapshot) {
        val id = target ?: return
        val player = snapshot.players.firstOrNull { it.address() == id } ?: return select(null)
        val peer = snapshot.pairedPeers.firstOrNull { it.deviceId == id.first } ?: return select(null)
        fun allowed(action: String) = peer.acl.canControl(action) && player.supports(action)
        val toggle = if (player.playing) "pause" else "play"
        if (!allowed(toggle)) return select(null)
        val media = session ?: MediaSession(service, "PrismLink remote").also { new ->
            session = new
            new.setCallback(object : MediaSession.Callback() {
                override fun onPlay() = send(id, "play")
                override fun onPause() = send(id, "pause")
                override fun onSkipToNext() = send(id, "next")
                override fun onSkipToPrevious() = send(id, "previous")
                override fun onSeekTo(pos: Long) = send(id, "seek", pos.coerceAtLeast(0).toULong())
            }, main)
            new.setPlaybackToRemote(object : VolumeProvider(VolumeProvider.VOLUME_CONTROL_FIXED, 100, 100) {})
            new.isActive = true
        }
        val previous = current
        current = player
        val title = player.title.ifBlank { player.playerName }
        if (previous?.trackId != player.trackId || previous.title != player.title) {
            media.setMetadata(
                MediaMetadata.Builder()
                    .putString(MediaMetadata.METADATA_KEY_TITLE, title)
                    .putString(MediaMetadata.METADATA_KEY_ARTIST, player.artist.ifBlank { peer.displayName })
                    .putLong(MediaMetadata.METADATA_KEY_DURATION, player.durationMs.toLong())
                    .build(),
            )
        }
        val actions = PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PAUSE or PlaybackState.ACTION_PLAY_PAUSE or
            (if (allowed("next")) PlaybackState.ACTION_SKIP_TO_NEXT else 0L) or
            (if (allowed("previous")) PlaybackState.ACTION_SKIP_TO_PREVIOUS else 0L) or
            (if (allowed("seek")) PlaybackState.ACTION_SEEK_TO else 0L)
        val notificationChanged = previous == null ||
            previous.deviceId != player.deviceId ||
            previous.playerId != player.playerId ||
            previous.trackId != player.trackId ||
            previous.title != player.title ||
            previous.artist != player.artist ||
            previous.playing != player.playing ||
            lastActions != actions
        lastActions = actions
        media.setPlaybackState(
            PlaybackState.Builder().setActions(actions).setState(
                if (player.playing) PlaybackState.STATE_PLAYING else PlaybackState.STATE_PAUSED,
                player.positionMs.toLong(),
                if (player.playing) 1f else 0f,
            ).build(),
        )
        if (!notificationChanged) return
        // Reuse the service channel. Commands include their original device/session so an old
        // intent cannot accidentally target another player after a switch.
        val open = PendingIntent.getActivity(
            service, ID, Intent(service, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val builder = Notification.Builder(service, PrismLinkPeerService.SERVICE_CHANNEL_ID)
            .setContentTitle(title).setContentText(peer.displayName)
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setVisibility(Notification.VISIBILITY_PRIVATE).setOnlyAlertOnce(true)
            .setContentIntent(open)
        var count = 0
        fun action(cmd: String, icon: Int, label: String) {
            if (!allowed(cmd)) return
            val intent = Intent(service, PrismLinkPeerService::class.java)
                .setAction(PrismLinkPeerService.ACTION_PLAYER)
                .setIdentifier("${id.first}:${id.second}:$cmd")
                .putExtra("device", id.first).putExtra("player", id.second).putExtra("cmd", cmd)
            val pi = PendingIntent.getService(service, ID, intent, PendingIntent.FLAG_IMMUTABLE)
            builder.addAction(Notification.Action.Builder(android.graphics.drawable.Icon.createWithResource(service, icon), label, pi).build())
            count++
        }
        action("previous", android.R.drawable.ic_media_previous, service.localized("上一首", "Previous"))
        action(toggle, if (player.playing) android.R.drawable.ic_media_pause else android.R.drawable.ic_media_play,
            if (player.playing) service.localized("暂停", "Pause") else service.localized("播放", "Play"))
        action("next", android.R.drawable.ic_media_next, service.localized("下一首", "Next"))
        builder.setStyle(Notification.MediaStyle().setMediaSession(media.sessionToken).setShowActionsInCompactView(*IntArray(count) { it }))
        if (manager.areNotificationsEnabled()) runCatching { manager.notify(ID, builder.build()) }
    }

    private companion object { const val ID = 48992 }
}
