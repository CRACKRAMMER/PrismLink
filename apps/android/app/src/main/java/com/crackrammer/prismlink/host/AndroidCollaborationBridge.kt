package com.crackrammer.prismlink.host

import android.content.ComponentName
import android.graphics.Bitmap
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.session.MediaController
import android.media.session.MediaSession
import android.media.session.MediaSessionManager
import android.media.session.PlaybackState
import android.os.SystemClock
import uniffi.prismlink_client_ffi.AndroidCollaborationCallback
import uniffi.prismlink_client_ffi.AndroidPlayer
import java.io.ByteArrayOutputStream
import java.util.UUID
import kotlin.math.roundToInt

/** Access to playback via a notification listener is separate from forwarding notifications. */
internal object AndroidCollaborationBridge : AndroidCollaborationCallback {
    private val sessionIds = mutableMapOf<MediaSession.Token, String>()
    private val artwork = mutableMapOf<String, Pair<Int, ByteArray>>()

    private fun players(listener: PrismLinkNotificationListener): Map<String, MediaController> {
        val manager = listener.getSystemService(MediaSessionManager::class.java)
        val component = ComponentName(listener, PrismLinkNotificationListener::class.java)
        val active = manager.getActiveSessions(component).filterNot { it.packageName == listener.packageName }.take(12)
        sessionIds.keys.retainAll(active.map { it.sessionToken }.toSet())
        artwork.keys.retainAll(sessionIds.values.toSet())
        return active.associateBy { sessionIds.getOrPut(it.sessionToken) { UUID.randomUUID().toString() } }
    }

    private fun artwork(id: String, bitmap: Bitmap?): ByteArray {
        if (bitmap == null || bitmap.isRecycled) return byteArrayOf()
        val generation = bitmap.generationId
        artwork[id]?.takeIf { it.first == generation }?.let { return it.second }
        val thumb = Bitmap.createScaledBitmap(bitmap, 128, 128, true)
        val data = ByteArrayOutputStream().use {
            thumb.compress(Bitmap.CompressFormat.JPEG, 76, it)
            it.toByteArray().takeIf { bytes -> bytes.size <= 32 * 1024 } ?: byteArrayOf()
        }
        if (thumb !== bitmap) thumb.recycle()
        artwork[id] = generation to data
        return data
    }

    // Local players share the system's media stream. Never adjust another session's volume.
    private fun canAdjust(info: MediaController.PlaybackInfo?, active: Collection<MediaController>): Boolean =
        info != null && info.volumeControl == android.media.VolumeProvider.VOLUME_CONTROL_ABSOLUTE &&
            info.maxVolume > 0 && (info.playbackType != MediaController.PlaybackInfo.PLAYBACK_TYPE_LOCAL ||
                active.count { it.playbackInfo?.playbackType == MediaController.PlaybackInfo.PLAYBACK_TYPE_LOCAL } == 1)

    @Synchronized
    override fun activePlayers(): List<AndroidPlayer>? {
        val listener = PrismLinkNotificationListener.instance ?: run {
            sessionIds.clear()
            artwork.clear()
            return null
        }
        return runCatching {
            val audio = listener.getSystemService(AudioManager::class.java)
            val active = players(listener)
            active.mapNotNull { (id, controller) ->
                runCatching {
                    val state = controller.playbackState
                    val meta = controller.metadata
                    val playing = state?.state == PlaybackState.STATE_PLAYING
                    val actions = state?.actions ?: 0L
                    fun supports(mask: Long) = actions and mask != 0L
                    val duration = meta?.getLong(MediaMetadata.METADATA_KEY_DURATION)?.coerceAtLeast(0L) ?: 0L
                    val elapsed = if (playing && state.lastPositionUpdateTime > 0L) {
                        ((SystemClock.elapsedRealtime() - state.lastPositionUpdateTime) * state.playbackSpeed).toLong()
                    } else 0L
                    val position = ((state?.position ?: 0L) + elapsed).coerceIn(0L, duration.takeIf { it > 0 } ?: Long.MAX_VALUE)
                    val info = controller.playbackInfo
                    val canVolume = canAdjust(info, active.values)
                    val maxVol = info?.maxVolume ?: 0
                    val curVol = info?.currentVolume ?: 0
                    val muted = info?.playbackType == MediaController.PlaybackInfo.PLAYBACK_TYPE_LOCAL &&
                        audio.isStreamMute(AudioManager.STREAM_MUSIC)
                    val name = runCatching {
                        listener.packageManager.getApplicationLabel(
                            listener.packageManager.getApplicationInfo(controller.packageName, 0),
                        ).toString()
                    }.getOrDefault(controller.packageName)
                    val title = meta?.getString(MediaMetadata.METADATA_KEY_TITLE).orEmpty()
                    val artist = meta?.getString(MediaMetadata.METADATA_KEY_ARTIST).orEmpty()
                    val track = meta?.getString(MediaMetadata.METADATA_KEY_MEDIA_ID)?.takeIf { it.isNotBlank() }
                        ?: "$title/$artist/$duration"
                    AndroidPlayer(
                        deviceId = "", playerId = id, playerName = name, title = title, artist = artist,
                        album = meta?.getString(MediaMetadata.METADATA_KEY_ALBUM).orEmpty(),
                        playing = playing, positionMs = position.toULong(), durationMs = duration.toULong(),
                        volumePct = if (canVolume && maxVol > 0) (100f * curVol / maxVol).roundToInt().coerceIn(0, 100).toUInt() else 0u,
                        volumeSteps = maxVol.coerceAtLeast(0).toUInt(), muted = muted,
                        canPlayPause = supports(PlaybackState.ACTION_PLAY_PAUSE or (if (playing) PlaybackState.ACTION_PAUSE else PlaybackState.ACTION_PLAY)),
                        canNext = supports(PlaybackState.ACTION_SKIP_TO_NEXT),
                        canPrevious = supports(PlaybackState.ACTION_SKIP_TO_PREVIOUS),
                        canSeek = duration > 0 && supports(PlaybackState.ACTION_SEEK_TO),
                        canVolume = canVolume, canMute = canVolume && info?.playbackType == MediaController.PlaybackInfo.PLAYBACK_TYPE_LOCAL,
                        cover = artwork(id, meta?.description?.iconBitmap),
                        errorCode = "", trackId = track.take(200),
                    )
                }.getOrNull()
            }
        }.getOrNull()
    }

    @Synchronized
    override fun controlPlayer(playerId: String, command: String, value: ULong): String {
        val listener = PrismLinkNotificationListener.instance ?: return "permission_denied"
        return runCatching {
            val active = players(listener)
            val player = active[playerId] ?: return "player_unavailable"
            if (command == "set_volume" || command == "mute" || command == "unmute" || command == "toggle_mute") {
                val info = player.playbackInfo
                if (!canAdjust(info, active.values)) return "unsupported"
                if (command != "set_volume" && info?.playbackType != MediaController.PlaybackInfo.PLAYBACK_TYPE_LOCAL) {
                    return "unsupported"
                }
            }
            val controls = player.transportControls
            when (command) {
                "play" -> controls.play()
                "pause" -> controls.pause()
                "play_pause" -> {
                    if (player.playbackState?.state == PlaybackState.STATE_PLAYING) {
                        controls.pause()
                    } else {
                        controls.play()
                    }
                }
                "next" -> controls.skipToNext()
                "previous" -> controls.skipToPrevious()
                "seek" -> controls.seekTo(value.toLong().coerceAtLeast(0L))
                "set_volume" -> {
                    val max = player.playbackInfo?.maxVolume ?: return "unsupported"
                    player.setVolumeTo((max * value.coerceAtMost(100uL).toFloat() / 100f).roundToInt(), 0)
                }
                "mute" -> player.adjustVolume(AudioManager.ADJUST_MUTE, 0)
                "unmute" -> player.adjustVolume(AudioManager.ADJUST_UNMUTE, 0)
                "toggle_mute" -> player.adjustVolume(AudioManager.ADJUST_TOGGLE_MUTE, 0)
                else -> return "unsupported"
            }
            ""
        }.getOrElse { if (it is SecurityException) "permission_denied" else "execution_failed" }
    }

    override fun writeClipboardText(text: String): Boolean = PrismLinkPeerService.writeClipboard(text, null)

    override fun writeClipboardPng(bytes: ByteArray): Boolean = PrismLinkPeerService.writeClipboard(null, bytes)

    override fun dismissNotification(key: String) {
        PrismLinkNotificationListener.instance?.dismissRemoteNotification(key)
    }

    override fun replyNotification(key: String, actionId: String, body: String): Boolean =
        runCatching { PrismLinkNotificationListener.instance?.sendInlineReply(key, body, actionId) == true }.getOrDefault(false)

    override fun openRemoteNotification(notifKey: String, packageName: String, preferVirtualDisplay: Boolean) {
        PrismLinkPeerService.openRemoteNotificationDeepLink(notifKey, packageName, preferVirtualDisplay)
    }
}
