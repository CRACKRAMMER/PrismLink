package com.crackrammer.prismlink.ui

import android.graphics.BitmapFactory
import android.text.format.DateUtils
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.host.AndroidHostServiceSnapshot
import com.crackrammer.prismlink.host.PrismLinkPeerService
import com.crackrammer.prismlink.host.address
import com.crackrammer.prismlink.host.canControl
import com.crackrammer.prismlink.host.permits
import com.crackrammer.prismlink.host.supports
import kotlinx.coroutines.launch
import uniffi.prismlink_client_ffi.AndroidPairedPeer
import uniffi.prismlink_client_ffi.AndroidPlayer

private fun decodeCover(data: ByteArray) = runCatching {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(data, 0, data.size, bounds)
    if (bounds.outWidth in 1..512 && bounds.outHeight in 1..512) {
        BitmapFactory.decodeByteArray(data, 0, data.size)?.asImageBitmap()
    } else null
}.getOrNull()

@Composable
internal fun PlayerCard(
    zh: Boolean,
    peer: AndroidPairedPeer,
    snapshot: AndroidHostServiceSnapshot,
    notice: (String) -> Unit,
    details: (() -> Unit)?,
) {
    val colors = LocalPrismColors.current
    val players = snapshot.players.filter { it.deviceId == peer.deviceId }
    var selected by remember { mutableStateOf<String?>(null) }
    var showMenu by remember { mutableStateOf(false) }
    val player = if (selected == null) players.firstOrNull { it.playing } ?: players.firstOrNull()
        else players.find { it.playerId == selected }
    SyncCard {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(peer.displayName, Modifier.weight(1f), fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (details != null) TextButton(onClick = details) { Text(zh.tr("设备详情", "Device")) }
        }
        if (!peer.acl.permits("media.receive.state")) {
            SyncDetail(zh.tr("本机未允许读取曲目", "Player visibility is turned off"))
            return@SyncCard
        }
        if (players.size > 1 || selected != null) {
            Box {
                OutlinedButton({ showMenu = true }) {
                    Text(player?.playerName ?: zh.tr("选择播放器", "Select player"), modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Icon(PrismIcons.ArrowDown, null, modifier = Modifier.size(16.dp))
                }
                DropdownMenu(expanded = showMenu, onDismissRequest = { showMenu = false }) {
                    DropdownMenuItem(
                        text = { Text(zh.tr("自动选择正在播放的应用", "Follow active player")) },
                        onClick = { selected = null; showMenu = false },
                    )
                    players.filter { it.playerId.isNotEmpty() }.forEach { p ->
                        DropdownMenuItem(text = { Text("${p.playerName} · ${p.title}", maxLines = 2, overflow = TextOverflow.Ellipsis) },
                            onClick = { selected = p.playerId; showMenu = false })
                    }
                }
            }
        }
        if (player == null || player.playerId.isEmpty()) {
            SyncDetail(
                when {
                    selected != null -> zh.tr("选中的播放器已退出，请重新选择", "The selected player has closed")
                    !player?.errorCode.isNullOrEmpty() -> collaborationError(zh, player!!.errorCode)
                    else -> zh.tr("暂无可用播放器，请检查对方的曲目共享权限。", "No player available. Check sharing permissions on the peer.")
                },
            )
            return@SyncCard
        }
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            val cover = remember(player.cover.contentHashCode()) { decodeCover(player.cover) }
            val tile = Modifier.size(52.dp).clip(RoundedCornerShape(12.dp))
            if (cover != null) Image(cover, null, tile) else Box(tile.background(colors.accentSoft), contentAlignment = Alignment.Center) {
                Text("♫", fontSize = 23.sp, color = colors.accentPrimary)
            }
            Column(Modifier.weight(1f)) {
                Text(player.title.ifBlank { player.playerName }, fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis)
                SyncDetail(listOf(player.artist, player.playerName, if (player.playing) zh.tr("播放中", "Playing") else zh.tr("已暂停", "Paused"))
                    .filter(String::isNotBlank).joinToString(" · "))
            }
        }
        key(player.playerId, player.trackId) {
            PlaybackActions(zh, peer, player, snapshot.lockscreenTarget == player.address(), notice)
        }
    }
}

@Composable
private fun PlaybackActions(zh: Boolean, peer: AndroidPairedPeer, player: AndroidPlayer, pinned: Boolean, notice: (String) -> Unit) {
    val scope = rememberCoroutineScope()
    var waiting by remember { mutableStateOf(false) }
    fun enabled(cmd: String) = peer.acl.canControl(cmd) && player.supports(cmd)
    fun send(cmd: String, value: ULong = 0uL) {
        if (waiting || !enabled(cmd)) return
        waiting = true
        scope.launch {
            try {
                peerAction(zh, notice) { it.sendMediaControl(peer.deviceId, player.playerId, cmd, value) }
            } finally { waiting = false }
        }
    }
    val toggle = if (player.playing) "pause" else "play"
    if (player.durationMs > 0uL) {
        var seek by remember { mutableStateOf<Float?>(null) }
        var interpolatedMs by remember(player.playerId, player.trackId, player.positionMs, player.playing) {
            mutableLongStateOf(player.positionMs.toLong())
        }
        LaunchedEffect(player.playerId, player.trackId, player.positionMs, player.playing, player.durationMs) {
            interpolatedMs = player.positionMs.toLong()
            if (!player.playing) return@LaunchedEffect
            val maxMs = player.durationMs.toLong()
            while (interpolatedMs < maxMs) {
                kotlinx.coroutines.delay(1000)
                interpolatedMs = (interpolatedMs + 1000L).coerceAtMost(maxMs)
            }
        }
        val duration = player.durationMs.toFloat()
        val position = seek ?: (interpolatedMs.toFloat() / duration).coerceIn(0f, 1f)
        Slider(position, { seek = it }, enabled = enabled("seek") && !waiting, onValueChangeFinished = {
            seek?.let { send("seek", (it * duration).toULong()) }
            seek = null
        })
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            SyncDetail(DateUtils.formatElapsedTime((position * duration / 1000).toLong()))
            SyncDetail(DateUtils.formatElapsedTime((duration / 1000).toLong()))
        }
    }
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceEvenly) {
        TextButton({ send("previous") }, enabled = !waiting && enabled("previous")) { Text(zh.tr("上一曲", "Prev")) }
        Button({ send(toggle) }, enabled = !waiting && enabled(toggle)) {
            Text(if (player.playing) zh.tr("暂停", "Pause") else zh.tr("播放", "Play"))
        }
        TextButton({ send("next") }, enabled = !waiting && enabled("next")) { Text(zh.tr("下一曲", "Next")) }
    }
    if (waiting) SyncDetail(zh.tr("等待播放器确认…", "Waiting for confirmation…"))
    if (!enabled(toggle)) SyncDetail(zh.tr("该操作未获双方授权或播放器不支持。", "Access is limited or playback controls are unavailable."))
    if (player.canVolume || player.canMute) {
        var volume by remember { mutableStateOf<Float?>(null) }
        val mute = if (player.muted) "unmute" else "mute"
        Row(verticalAlignment = Alignment.CenterVertically) {
            TextButton({ send(mute) }, enabled = !waiting && enabled(mute)) {
                Text(if (player.muted) zh.tr("取消静音", "Unmute") else zh.tr("静音", "Mute"))
            }
            Slider(volume ?: player.volumePct.toFloat(), { volume = it }, modifier = Modifier.weight(1f),
                valueRange = 0f..100f, enabled = !waiting && enabled("set_volume"), onValueChangeFinished = {
                    volume?.let { send("set_volume", it.toULong()) }
                    volume = null
                })
            SyncDetail("${volume?.toInt() ?: player.volumePct.toInt()}%")
        }
    }
    if (enabled(toggle) || pinned) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(zh.tr("在锁屏上控制", "Show lock screen controls"), Modifier.weight(1f))
            Switch(pinned, { PrismLinkPeerService.selectLockscreenTarget(if (it) player.address() else null) })
        }
    }
}
